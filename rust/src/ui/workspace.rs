//! Main window. The picture is a native child HWND; the sheet and sidebar never
//! sit on the video thread. No browser runtime or network-loaded assets.
use super::*;
use devices::Device;
use paint::Canvas;
#[path = "actions.rs"]
mod actions;
#[path = "view.rs"]
mod view;

const HOME_STYLE: u32 =
    WS_POPUP | WS_CLIPCHILDREN | WS_SYSMENU | WS_MAXIMIZEBOX | WS_MINIMIZEBOX | 0x00040000;
const WM_NCCALCSIZE: u32 = 0x83;
const WM_NCHITTEST: u32 = 0x84;
const WM_GETMINMAXINFO: u32 = 0x24;
const WM_DPICHANGED: u32 = 0x02e0;
const WM_FILES: u32 = WM_APP + 18;
const WM_RELAYOUT: u32 = WM_APP + 19;
const EM_SETPASSWORDCHAR: u32 = 0xcc;
const EM_SETCUEBANNER: u32 = 0x1501;

#[repr(C)]
struct MonitorArea {
    size: u32,
    monitor: RECT,
    work: RECT,
    flags: u32,
}
#[repr(C)]
struct Limits {
    reserved: POINT,
    max_size: POINT,
    max_position: POINT,
    min_track: POINT,
    max_track: POINT,
}
extern "system" {
    fn GetDpiForWindow(hwnd: HWND) -> u32;
    fn GetDpiForSystem() -> u32;
    fn IsZoomed(hwnd: HWND) -> BOOL;
    fn IsIconic(hwnd: HWND) -> BOOL;
    fn MonitorFromWindow(hwnd: HWND, flags: u32) -> isize;
    fn GetMonitorInfoW(monitor: isize, info: *mut MonitorArea) -> BOOL;
    fn GetClipboardSequenceNumber() -> u32;
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Page {
    Main,
    Connect,
    Host,
    Rename(usize),
    Preferences,
    Keys,
    Details,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Action {
    None,
    Quit,
    Min,
    Zoom,
    Side,
    New,
    Revoke(usize),
    LocalIme,
    Return,
    Host,
    Close,
    CopyPeer,
    Wallpaper,
    ToggleHost,
    CopyDevice,
    CopyInvite,
    CopyPin,
    Rotate,
    Pick(usize),
    Edit(usize),
    Save(usize),
    Clear,
    Search,
    Input(usize),
    Reveal,
    Send,
    Stop,
    Prefs,
    Sound,
    Clip,
    Stats,
    Ethernet,
    Video(usize, u8),
    ResetVideo,
    Keys,
    Key(usize),
    Files,
    FileFolder,
    FileRequest,
    FileCancel,
    FileOpenDir,
    More,
    Mode,
    Size,
    Screens,
    Full,
    Logs,
}
#[derive(Clone, Copy)]
struct Area {
    x: i32,
    y: i32,
    w: i32,
    h: i32,
}
impl Area {
    fn has(self, x: i32, y: i32) -> bool {
        x >= self.x && y >= self.y && x < self.x + self.w && y < self.y + self.h
    }
    fn native(self, s: f32) -> (i32, i32, i32, i32) {
        let p = |v: i32| (v as f32 * s).round() as i32;
        (
            p(self.x),
            p(self.y),
            p(self.x + self.w) - p(self.x),
            p(self.y + self.h) - p(self.y),
        )
    }
}
#[derive(Clone, Copy)]
struct Layout {
    w: i32,
    h: i32,
    side: i32,
    pad: i32,
    top: i32,
    foot: i32,
    scale: f32,
}
impl Layout {
    fn new(pw: i32, ph: i32, dpi: u32, hidden: bool) -> Self {
        // A compact scale also keeps the full sheet usable on low resolution displays.
        let scale = (dpi.max(96) as f32 / 96.)
            .min(pw as f32 / 792.)
            .min(ph as f32 / 540.)
            .max(0.65);
        let w = (pw as f32 / scale).round() as i32;
        let h = (ph as f32 / scale).round() as i32;
        Self {
            w,
            h,
            scale,
            side: if hidden { 0 } else { (w / 5).clamp(206, 284) },
            // Keep chrome at its logical size, even in a maximized window.
            pad: (w / 100).clamp(10, 14),
            top: 46,
            foot: 36,
        }
    }
    fn stage(self) -> Area {
        Area {
            x: self.side + self.pad,
            y: self.top,
            w: self.w - self.side - 2 * self.pad,
            h: self.h - self.top - self.foot,
        }
    }
    fn sheet(self, page: Page) -> Area {
        let h = match page {
            Page::Host => 466,
            Page::Connect => 432,
            Page::Rename(_) => 386,
            Page::Keys => 282,
            Page::Details => 524,
            Page::Preferences => 480,
            _ => 435,
        };
        let w = if page == Page::Preferences { 744 } else { 444 };
        Area {
            x: (self.w - w) / 2,
            y: (self.h - h) / 2,
            w,
            h,
        }
    }
    fn search_y(self) -> i32 {
        self.top + if self.h < 650 { 106 } else { 130 }
    }
    fn fields(self, page: Page) -> [Option<Area>; 4] {
        let mut a = [None; 4];
        let sheet = self.sheet(page);
        match page {
            Page::Main if self.side > 0 => {
                a[0] = Some(Area {
                    x: 46,
                    y: self.search_y() + 7,
                    w: self.side - 92,
                    h: 22,
                })
            }
            Page::Connect => {
                for i in 0..2 {
                    a[1 + i] = Some(Area {
                        x: sheet.x + 39,
                        y: sheet.y + 175 + 92 * i as i32,
                        w: if i == 0 { 366 } else { 326 },
                        h: 23,
                    })
                }
            }
            Page::Rename(_) => {
                a[3] = Some(Area {
                    x: sheet.x + 39,
                    y: sheet.y + 103,
                    w: 366,
                    h: 23,
                })
            }
            _ => {}
        }
        a
    }
    fn row_height(self) -> i32 {
        (self.h / 11).clamp(55, 76)
    }
    fn row_count(self) -> usize {
        ((self.h - self.search_y() - 120) / self.row_height()).max(1) as usize
    }
}
struct Pane {
    viewer: Option<Arc<ViewerHandle>>,
    watch: HWND,
    current: String,
    grant: bool,
    control: bool,
    actual: bool,
    stats: String,
    connection: String,
    resolution: String,
    started: Instant,
    closing: bool,
    file_text: String,
    file_busy: bool,
    file_progress: Option<f32>,
    file_saved_dir: Option<std::path::PathBuf>,
}
impl Pane {
    fn empty() -> Self {
        Self {
            viewer: None,
            watch: 0,
            current: String::new(),
            grant: false,
            control: false,
            actual: false,
            stats: String::new(),
            connection: String::new(),
            resolution: String::new(),
            started: Instant::now(),
            closing: false,
            file_text: String::new(),
            file_busy: false,
            file_progress: None,
            file_saved_dir: None,
        }
    }
    fn id(&self) -> u64 {
        self.viewer.as_ref().map_or(0, |v| v.id)
    }
    fn ctx(&self) -> Option<Arc<ViewerCtx>> {
        self.viewer.as_ref()?.context()
    }
}
impl std::ops::Deref for Home {
    type Target = Pane;
    fn deref(&self) -> &Pane {
        &self.active
    }
}
impl std::ops::DerefMut for Home {
    fn deref_mut(&mut self) -> &mut Pane {
        &mut self.active
    }
}
struct Home {
    active: Pane,
    others: std::collections::BTreeMap<u64, Pane>,
    resume_host: bool,
    preview: Option<Vec<u8>>,
    bindings: Vec<(String, String)>,
    pictures: std::collections::HashMap<String, Vec<u8>>,
    meta: std::collections::HashMap<String, (String, String, u8)>,
    expanded: bool,
    fade: Instant,
    slide: Option<(Instant, i32)>,
    search_open: bool,
    armed: bool,

    hwnd: HWND,
    identity: Arc<Identity>,
    relay: Option<RelayConfig>,
    rx: std::sync::mpsc::Receiver<UiEvent>,
    host: Option<Arc<HostHandle>>,
    strip: HWND,
    page: Page,
    fields: [HWND; 4],
    edit_font: HFONT,
    scale: f32,
    side_hidden: bool,
    devices: Vec<Device>,
    chosen: String,
    offset: usize,
    filter: String,
    hits: Vec<(Area, Action)>,
    hover: Action,
    pressed: Action,
    show_pin: bool,
    error: String,
    connection_result: Option<(String, String, Instant)>,
    notice: String,
    notice_until: Instant,
    sharing: bool,
    show_stats: bool,
    skip_clip: u32,
    tray: tray::TrayIcon,
}
impl Home {
    fn new(identity: Arc<Identity>, relay: Option<RelayConfig>) -> Self {
        Self {
            active: Pane::empty(),
            others: Default::default(),
            armed: true,
            resume_host: false,
            preview: None,
            bindings: vec![],
            pictures: Default::default(),
            meta: Default::default(),
            slide: None,
            expanded: false,
            fade: Instant::now() - Duration::from_secs(1),
            search_open: false,
            hwnd: 0,
            identity,
            relay,
            rx: session::init_ui_channel(),
            host: None,
            strip: 0,
            page: Page::Main,
            fields: [0; 4],
            edit_font: 0,
            scale: 0.,
            side_hidden: false,
            devices: Vec::new(),
            chosen: String::new(),
            offset: 0,
            filter: String::new(),
            hits: Vec::new(),
            hover: Action::None,
            pressed: Action::None,
            show_pin: false,
            error: String::new(),
            connection_result: None,
            notice: String::new(),
            notice_until: Instant::now(),
            sharing: false,
            show_stats: true,
            skip_clip: 0,
            tray: tray::TrayIcon::new(),
        }
    }
    fn reload(&mut self) {
        let owner = &self.identity.digest;
        self.bindings = session::peers::list(owner, true);
        for (k, _) in session::peers::recent(owner) {
            let id = crate::identity::device_code(&k);
            if !self.devices.iter().any(|d| d.id == id) {
                self.devices.push(Device::new(&id));
            }
        }
        self.meta.clear();
        self.pictures.clear();
        for (i, d) in self.devices.iter().enumerate() {
            let (label, when) = session::peers::metadata(owner, &d.id);
            let grant = session::peers::grant_for(owner, &d.id);
            self.meta.insert(d.id.clone(), (label, when, grant));
            if i < 32 {
                if let Some(data) = session::peers::preview(owner, &d.id) {
                    self.pictures.insert(d.id.clone(), data);
                }
            }
        }
    }
    fn animate(&mut self) {
        self.fade = Instant::now();
        unsafe {
            SetTimer(self.hwnd, 2, 16, ptr::null_mut());
        }
    }
    fn panes(&self) -> impl Iterator<Item = &Pane> {
        std::iter::once(&self.active)
            .chain(self.others.values())
            .filter(|p| p.viewer.is_some() || p.watch != 0)
    }
    fn preview_result(&self) -> Option<&str> {
        let (id, message, until) = self.connection_result.as_ref()?;
        (id == &self.chosen && Instant::now() < *until).then_some(message.as_str())
    }
    fn previewing(&self) -> bool {
        !self.chosen.is_empty() && self.chosen != self.current
    }
    unsafe fn select_pane(&mut self, id: u64) {
        if id != self.id() {
            let Some(p) = self.others.remove(&id) else {
                return;
            };
            let old = std::mem::replace(&mut self.active, p);
            self.others.insert(old.id(), old);
        }
        self.armed = self.live();
        self.chosen = self.current.clone();
        self.skip_clip = GetClipboardSequenceNumber();
        self.page(Page::Main);
    }
    fn live(&self) -> bool {
        self.watch != 0
    }
    fn name(&self, id: &str) -> String {
        self.devices
            .iter()
            .find(|d| d.id == id)
            .map(|d| d.name.clone())
            .unwrap_or_else(|| "远程设备".into())
    }
    fn redraw(&self) {
        unsafe {
            InvalidateRect(self.hwnd, ptr::null(), 0);
        }
    }
    fn hit(&self, x: i32, y: i32) -> Action {
        self.hits
            .iter()
            .rev()
            .find_map(|(a, b)| a.has(x, y).then_some(*b))
            .unwrap_or(Action::None)
    }
    fn dims(&self) -> (Layout, i32, i32) {
        unsafe {
            let mut rc: RECT = std::mem::zeroed();
            GetClientRect(self.hwnd, &mut rc);
            (
                Layout::new(
                    rc.right,
                    rc.bottom,
                    GetDpiForWindow(self.hwnd),
                    self.side_hidden,
                ),
                rc.right,
                rc.bottom,
            )
        }
    }
    unsafe fn init_edits(&mut self) {
        for (i, hint) in [
            "搜索设备",
            "输入 9 位设备码或完整邀请",
            "选填，留空申请连接",
            "输入设备备注",
        ]
        .iter()
        .enumerate()
        {
            let edit = make_edit(self.hwnd, 0, 0, 1, 1, i == 2);
            self.fields[i] = edit;
            ShowWindow(edit, SW_HIDE);
            SendMessageW(edit, EM_SETCUEBANNER, 1, wide(hint).as_ptr() as isize);
            SendMessageW(edit, 0xc5, [64, 1024, 8, 48][i], 0);
        }
        self.layout();
    }
    unsafe fn layout(&mut self) {
        if self.fields[0] == 0 || IsIconic(self.hwnd) != 0 {
            return;
        }
        let (m, w, h) = self.dims();
        if w <= 0 || h <= 0 {
            return;
        }
        let old = self.edit_font;
        if self.scale != m.scale {
            self.scale = m.scale;
            self.edit_font = make_font((15. * m.scale).round() as i32, 400, "Microsoft YaHei UI");
            for ed in self.fields {
                SendMessageW(ed, WM_SETFONT, self.edit_font as usize, 1);
            }
            if old != 0 {
                DeleteObject(old);
            }
        }
        for (i, area) in m.fields(self.page).into_iter().enumerate() {
            let ed = self.fields[i];
            if let Some(a) = area
                .filter(|_| i != 0 || (self.search_open && !self.expanded && self.slide.is_none()))
            {
                let (x, y, w, h) = a.native(m.scale);
                MoveWindow(ed, x, y, w, h, 1);
                ShowWindow(ed, SW_SHOWNOACTIVATE);
            } else {
                ShowWindow(ed, SW_HIDE);
            }
        }
        let active = if self.armed && self.live() && self.page == Page::Main {
            self.id()
        } else {
            0
        };
        session::FOCUS.store(active, Ordering::Release);
        for p in self.panes() {
            let show = !self.previewing() && p.id() == self.id() && self.page == Page::Main;
            let selected = self.armed && show;
            if p.watch == 0 {
                continue;
            }
            watch::configure(p.watch, selected, p.control);
            if show {
                let (x, y, w, h) = m.stage().native(m.scale);
                watch::place(p.watch, x, y, w, h);
            }
            ShowWindow(p.watch, if show { SW_SHOWNOACTIVATE } else { SW_HIDE });
        }
        self.redraw();
    }
    unsafe fn page(&mut self, page: Page) {
        if self.page == Page::Connect && page != Page::Connect {
            win::set_text(self.fields[2], "");
            win::set_text(self.fields[1], "");
        }
        self.page = page;
        self.error.clear();
        self.notice.clear();
        self.show_pin = false;
        SendMessageW(self.fields[2], EM_SETPASSWORDCHAR, 0x25cf, 0);
        self.hover = Action::None;
        self.hits.clear();
        self.layout();
        match page {
            Page::Connect => {
                SetFocus(if win::get_window_text(self.fields[1]).is_empty() {
                    self.fields[1]
                } else {
                    self.fields[2]
                });
            }
            Page::Rename(_) => {
                SetFocus(self.fields[3]);
                SendMessageW(self.fields[3], 0xb1, 0, -1);
            }
            Page::Main if self.live() && self.armed => watch::focus(self.watch),
            _ => {
                SetFocus(self.hwnd);
            }
        }
    }
    unsafe fn resized(&mut self) {
        let (_, w, h) = self.dims();
        if IsIconic(self.hwnd) != 0 || w <= 0 || h <= 0 {
            session::FOCUS.store(0, Ordering::Release);
            return;
        }
        if IsZoomed(self.hwnd) != 0 {
            clear_region(self.hwnd)
        } else {
            set_round_region(self.hwnd, w, h, (17. * self.scale.max(1.)) as i32)
        }
        self.layout();
    }
    unsafe fn paint(&mut self) {
        let mut ps: PAINTSTRUCT = std::mem::zeroed();
        let dc = BeginPaint(self.hwnd, &mut ps);
        let (m, w, h) = self.dims();
        if w > 0 && h > 0 && IsIconic(self.hwnd) == 0 {
            paint_buffered(dc, w, h, |buf| {
                self.hits = view::draw(buf, m, self);
            });
        }
        EndPaint(self.hwnd, &ps);
    }
    unsafe fn local_key(&mut self, msg: &MSG) -> bool {
        if msg.message != WM_KEYDOWN || (msg.hwnd != self.hwnd && !self.fields.contains(&msg.hwnd))
        {
            return false;
        }
        let key = msg.wparam as i32;
        if key == 27 {
            if self.expanded {
                self.act(Action::Wallpaper)
            } else if self.page != Page::Main {
                self.page(Page::Main)
            } else if msg.hwnd == self.fields[0] {
                self.act(Action::Clear);
                SetFocus(self.hwnd);
            }
            return true;
        }
        if key == 9 && self.page == Page::Connect {
            SetFocus(if msg.hwnd == self.fields[1] {
                self.fields[2]
            } else {
                self.fields[1]
            });
            return true;
        }
        if key == VK_RETURN {
            match self.page {
                Page::Connect if msg.hwnd == self.fields[1] => {
                    SetFocus(self.fields[2]);
                }
                Page::Connect => self.act(Action::Send),
                Page::Rename(i) => self.act(Action::Save(i)),
                Page::Main if msg.hwnd == self.fields[0] => {
                    if let Some(i) = self.devices.iter().position(|d| d.matches(&self.filter)) {
                        self.act(Action::Pick(i))
                    }
                }
                _ => {}
            }
            return true;
        }
        if key == 75 && GetKeyState(VK_CONTROL) < 0 {
            self.act(Action::New);
            return true;
        }
        if key == 65 && GetKeyState(VK_CONTROL) < 0 && self.fields.contains(&msg.hwnd) {
            SendMessageW(msg.hwnd, 0xb1, 0, -1);
            return true;
        }
        false
    }
}
unsafe fn maximize_limits(hwnd: HWND, lim: &mut Limits) {
    let mut info: MonitorArea = std::mem::zeroed();
    info.size = std::mem::size_of::<MonitorArea>() as u32;
    let s = GetDpiForWindow(hwnd).max(96) as f32 / 96.;
    lim.min_track = POINT {
        x: (800. * s) as i32,
        y: (548. * s) as i32,
    };
    if GetMonitorInfoW(MonitorFromWindow(hwnd, 2), &mut info) != 0 {
        lim.max_position = POINT {
            x: info.work.left - info.monitor.left,
            y: info.work.top - info.monitor.top,
        };
        lim.max_size = POINT {
            x: info.work.right - info.work.left,
            y: info.work.bottom - info.work.top,
        };
        lim.min_track.x = lim.min_track.x.min(lim.max_size.x);
        lim.min_track.y = lim.min_track.y.min(lim.max_size.y);
    }
}
unsafe fn test_hit(st: &Home, l: LPARAM) -> isize {
    let mut pt = POINT {
        x: l as i16 as i32,
        y: (l >> 16) as i16 as i32,
    };
    ScreenToClient(st.hwnd, &mut pt);
    let (m, w, h) = st.dims();
    let edge = (5. * m.scale) as i32;
    if IsZoomed(st.hwnd) == 0 {
        match (pt.x < edge, pt.y < edge, pt.x >= w - edge, pt.y >= h - edge) {
            (true, true, _, _) => return 13,
            (_, true, true, _) => return 14,
            (true, _, _, true) => return 16,
            (_, _, true, true) => return 17,
            (true, _, _, _) => return 10,
            (_, true, _, _) => return 12,
            (_, _, true, _) => return 11,
            (_, _, _, true) => return 15,
            _ => {}
        }
    }
    let x = (pt.x as f32 / m.scale) as i32;
    let y = (pt.y as f32 / m.scale) as i32;
    if st.page == Page::Main && y < m.top && st.hit(x, y) == Action::None {
        2
    } else {
        1
    }
}
unsafe extern "system" fn procedure(hwnd: HWND, msg: UINT, w: WPARAM, l: LPARAM) -> LRESULT {
    match msg {
        WM_NCCALCSIZE => return 0,
        WM_CREATE => {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, create_param(l));
            return 0;
        }
        WM_GETMINMAXINFO => {
            maximize_limits(hwnd, &mut *(l as *mut Limits));
            return 0;
        }
        WM_ERASEBKGND => return 1,
        WM_DPICHANGED => {
            let r = *(l as *const RECT);
            SetWindowPos(
                hwnd,
                0,
                r.left,
                r.top,
                r.right - r.left,
                r.bottom - r.top,
                SWP_NOZORDER | SWP_NOACTIVATE,
            );
            PostMessageW(hwnd, WM_RELAYOUT, 0, 0);
            return 0;
        }
        WM_CTLCOLOREDIT => {
            SetBkColor(w as HDC, col_input());
            SetTextColor(w as HDC, col_text());
            return edit_brush();
        }
        WM_DESTROY => {
            KillTimer(hwnd, 1);
            RemoveClipboardFormatListener(hwnd);
            session::HOME_HWND.store(0, Ordering::Relaxed);
            PostQuitMessage(0);
            return 0;
        }
        WM_NCDESTROY => {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
            return DefWindowProcW(hwnd, msg, w, l);
        }
        _ => {}
    }
    let p = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const RefCell<Home>;
    if p.is_null() {
        return DefWindowProcW(hwnd, msg, w, l);
    }
    let state = &*p;
    if msg == WM_FILES || msg == WM_FILE_PICK {
        if msg == WM_FILE_PICK && state.try_borrow().map_or(true, |s| s.id() != l as u64) {
            return 0;
        }
        let mode = if msg == WM_FILES { 0 } else { w };
        actions::handle_file_pick(hwnd, state, mode);
        return 0;
    }
    if msg == WM_FILE_CMD {
        actions::handle_file_cmd(hwnd, state, w);
        return 0;
    }
    if msg == tray::WM_TRAY {
        tray::handle_tray_message(hwnd, l);
        return 0;
    }
    let Ok(mut st) = state.try_borrow_mut() else {
        if matches!(msg, WM_SIZE | WM_CLOSE | WM_APP1) {
            PostMessageW(hwnd, if msg == WM_SIZE { WM_RELAYOUT } else { msg }, w, l);
            // In particular, DefWindowProc would destroy the window now on
            // WM_CLOSE and bypass the deferred session shutdown.
            return 0;
        }
        if msg == WM_PAINT {
            return 0;
        }
        return DefWindowProcW(hwnd, msg, w, l);
    };
    match msg {
        WM_NCHITTEST => return test_hit(&st, l),
        WM_SIZE | WM_RELAYOUT => st.resized(),
        WM_PAINT => st.paint(),
        WM_MOUSEMOVE | WM_LBUTTONDOWN | WM_LBUTTONUP => {
            let x = (l as i16 as f32 / st.scale) as i32;
            let y = ((l >> 16) as i16 as f32 / st.scale) as i32;
            let action = st.hit(x, y);
            if action != Action::None {
                SetCursor(LoadCursorW(0, 32649usize as *const u16));
            }
            if msg == WM_MOUSEMOVE {
                if st.hover != action {
                    st.hover = action;
                    st.redraw();
                    let mut track = TRACKMOUSEEVENT {
                        cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                        dwFlags: TME_LEAVE,
                        hwndTrack: hwnd,
                        dwHoverTime: 0,
                    };
                    TrackMouseEvent(&mut track);
                }
            } else if msg == WM_LBUTTONDOWN {
                st.pressed = action;
                SetCapture(hwnd);
                st.redraw();
            } else {
                let clicked = st.pressed == action;
                st.pressed = Action::None;
                ReleaseCapture();
                if clicked {
                    st.act(action)
                }
                st.redraw();
            }
        }
        WM_MOUSELEAVE => {
            st.hover = Action::None;
            st.redraw();
        }
        WM_MOUSEWHEEL if st.page == Page::Main => {
            let up = (w >> 16) as i16 > 0;
            st.offset = if up {
                st.offset.saturating_sub(2)
            } else {
                (st.offset + 2).min(st.max_scroll())
            };
            st.redraw();
        }
        WM_COMMAND => {
            if w == 1003 && l == 0 {
                if let Some(key) = session::peers::active() {
                    if !session::peers::revoke(&st.identity.digest, &key) {
                        st.error = "解绑未保存，请关闭共享并重试".into();
                    }
                }
                st.stop_host();
            } else if w & 65535 == 1001 && l == 0 {
                if st.host.is_some() {
                    crate::identity::log_event("host.local_stop", "strip");
                    st.stop_host()
                }
            } else if l == st.fields[0] && (w >> 16) == 0x300 {
                st.filter = get_window_text(st.fields[0]);
                st.offset = 0;
            } else if (w >> 16) == 0x300 {
                st.error.clear();
            }
            st.redraw();
        }
        WM_HOTKEY if w == 17 => st.stop_host(),
        WM_CLIPBOARDUPDATE => st.clipboard(),
        WM_TIMER if IsWindowVisible(hwnd) == 0 => { st.tray.retry(); }
        WM_TIMER if w == 2 => {
            if st
                .slide
                .is_some_and(|(at, _)| at.elapsed() >= Duration::from_millis(280))
            {
                st.slide = None;
                st.layout();
            }
            if st.slide.is_none() && st.fade.elapsed() >= Duration::from_millis(320) {
                KillTimer(hwnd, 2);
            }
            st.redraw();
        }
        WM_TIMER => {
            st.tray.retry();
            if st.connection_result.as_ref().is_some_and(|(_, _, until)| Instant::now() >= *until) {
                st.connection_result = None;
                st.redraw();
            }
            if !st.notice.is_empty() && Instant::now() >= st.notice_until {
                st.notice.clear();
                st.redraw();
            }
            if !st.devices.is_empty() || st.live() || st.page == Page::Host && st.host.is_some() {
                st.redraw()
            }
        }
        WM_APP1 => {
            while let Ok(ev) = st.rx.try_recv() {
                st.event(ev)
            }
            st.redraw();
        }
        tray::WM_TRAY_RESTORE => {
            st.tray.leave_tray();
            tray::restore_window(hwnd);
            st.layout();
            st.redraw();
        }
        m if tray::is_taskbar_created(m) => {
            if st.tray.is_added() {
                st.tray.sync(hwnd);
            }
        }
        WM_CLOSE => {
            // wparam != 0 is an explicit confirmed close (tray menu, tests, code).
            // wparam == 0 is a user close action (title-bar X, Alt+F4, sysmenu).
            if w == 0 {
                if IsWindowEnabled(hwnd) == 0 {
                    return 0;
                }
                // The modal loop dispatches session and wallpaper notifications too.
                // Let them update Home instead of repeatedly re-queuing WM_APP1.
                drop(st);
                let choice = tray::prompt_close(hwnd);
                if IsWindow(hwnd) == 0 {
                    return 0;
                }
                st = state.borrow_mut();
                match choice {
                    tray::CloseChoice::Background => {
                        st.tray.sync(hwnd);
                        tray::hide_window(hwnd);
                        crate::identity::log_event("ui.background", "tray");
                        return 0;
                    }
                    tray::CloseChoice::Cancel => return 0,
                    tray::CloseChoice::Exit => {}
                }
            }
            crate::identity::log_event("ui.close", "home");
            st.tray.remove();
            st.stop_host();
            for p in st.others.values() {
                if let Some(v) = &p.viewer {
                    v.stop()
                }
            }
            if let Some(v) = st.viewer.take() {
                v.stop()
            }
            if st.live() {
                DestroyWindow(st.watch);
                st.watch = 0;
            }
            drop(st);
            DestroyWindow(hwnd);
        }
        _ => {
            drop(st);
            return DefWindowProcW(hwnd, msg, w, l);
        }
    }
    0
}
pub fn run(identity: Arc<Identity>, relay: Option<RelayConfig>) -> Result<(), String> {
    init_fonts();
    let _graphics = paint::initialize()?;
    session::wallpaper::purge_legacy();
    session::peers::monitor(identity.clone(), relay.clone());
    let state = Box::new(RefCell::new(Home::new(identity, relay)));
    unsafe {
        state.borrow_mut().devices = devices::load();
        state.borrow_mut().reload();
        let hwnd = window(&state)?;
        state.borrow_mut().act(Action::ToggleHost);
        if !state.borrow().devices.is_empty() {
            state.borrow_mut().act(Action::Pick(0));
        }
        AddClipboardFormatListener(hwnd);
        SetTimer(hwnd, 1, 500, ptr::null_mut());
        ShowWindow(hwnd, SW_SHOW);
        UpdateWindow(hwnd);
        let mut msg: MSG = std::mem::zeroed();
        while GetMessageW(&mut msg, 0, 0, 0) > 0 {
            if state.borrow_mut().local_key(&msg) {
                continue;
            }
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        if state.borrow().edit_font != 0 {
            DeleteObject(state.borrow().edit_font);
        }
    }
    Ok(())
}

unsafe fn window(state: &RefCell<Home>) -> Result<HWND, String> {
    let cls = wide("DeskLabHome");
    let h = GetModuleHandleW(ptr::null());
    let wc = WNDCLASSEXW {
        cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
        style: CS_DROPSHADOW,
        lpfnWndProc: Some(procedure),
        cbClsExtra: 0,
        cbWndExtra: 0,
        hInstance: h,
        hIcon: app_icon(48),
        hIconSm: app_icon(20),
        hCursor: LoadCursorW(0, 32512usize as *const u16),
        hbrBackground: 0,
        lpszMenuName: ptr::null(),
        lpszClassName: cls.as_ptr(),
    };
    RegisterClassExW(&wc);
    let s = GetDpiForSystem().max(96) as f32 / 96.;
    let mut limits: Limits = std::mem::zeroed();
    maximize_limits(0, &mut limits);
    let (sw, sh) = if limits.max_size.x > 0 {
        (limits.max_size.x, limits.max_size.y)
    } else {
        screen_size()
    };
    let width = ((1220. * s) as i32).min(sw - (sw / 18));
    let height = ((756. * s) as i32).min(sh - (sh / 14));
    let hwnd = CreateWindowExW(
        WS_EX_APPWINDOW,
        cls.as_ptr(),
        wide("阿斗远程").as_ptr(),
        HOME_STYLE,
        (sw - width) / 2,
        (sh - height) / 2,
        width,
        height,
        0,
        0,
        h,
        (state as *const RefCell<Home>) as *mut c_void,
    );
    if hwnd == 0 {
        return Err("无法创建阿斗远程工作台".into());
    }
    light_title(hwnd);
    session::HOME_HWND.store(hwnd, Ordering::Relaxed);
    {
        let mut st = state.borrow_mut();
        st.hwnd = hwnd;
        st.init_edits();
        st.resized();
    }

    Ok(hwnd)
}
#[cfg(test)]
#[path = "workspace_tests.rs"]
mod tests;
