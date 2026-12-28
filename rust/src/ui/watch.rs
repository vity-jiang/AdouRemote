//! A session keeps the same DeskLabPicture HWND for the lifetime of its D3D
//! swap chain. Full screen only changes the parent of the surrounding pane.
use super::*;
use std::cell::Cell;
use std::rc::Rc;

const WM_CAPTURECHANGED: UINT = 0x0215;
const WM_CANCELMODE: UINT = 0x001f;
const WM_DISPLAYCHANGE: UINT = 0x007e;
const MK_CONTROL: usize = 8;
const TIMER_TOOLBAR: usize = 1;
const TAB_W: i32 = 110;
const TAB_H: i32 = 24;
const BAR_W: i32 = 284;
const MULTI_W: i32 = 423;
const DISPLAY_MENU: UINT = win::WM_APP + 40;
const BAR_H: i32 = 46;
const BAR_Y: i32 = TAB_H + 4;
const INTRO: Duration = Duration::from_secs(3);
const LINGER: Duration = Duration::from_millis(260);
const CHILD: u32 = win::WS_CHILD | win::WS_CLIPSIBLINGS;

#[repr(C)]
struct MonitorInfo {
    size: u32,
    monitor: RECT,
    work: RECT,
    flags: u32,
}

extern "system" {
    fn CreatePopupMenu() -> isize;
    fn AppendMenuW(menu: isize, flags: u32, id: usize, title: *const u16) -> BOOL;
    fn TrackPopupMenu(
        menu: isize,
        flags: u32,
        x: i32,
        y: i32,
        reserved: i32,
        owner: HWND,
        rect: *const RECT,
    ) -> i32;
    fn DestroyMenu(menu: isize) -> BOOL;
    fn SetParent(hwnd: HWND, parent: HWND) -> HWND;
    fn GetCapture() -> HWND;
    fn MonitorFromWindow(hwnd: HWND, flags: u32) -> isize;
    fn GetMonitorInfoW(monitor: isize, info: *mut MonitorInfo) -> BOOL;
    fn GetDpiForWindow(hwnd: HWND) -> u32;
    fn GetDlgItem(hwnd: HWND, id: i32) -> HWND;
}

fn scaled(value: i32, dpi: u32) -> i32 {
    (value * dpi.max(96) as i32 + 48) / 96
}

fn over_tools(p: POINT, width: i32, dpi: u32, open: bool) -> bool {
    if p.x < 0 || p.x >= width || p.y < 0 {
        return false;
    }
    // Keep the original top-edge gesture, including over letterboxing.
    let (w, h) = if open {
        (MULTI_W + 24, BAR_Y + BAR_H + 8)
    } else {
        (TAB_W, TAB_H)
    };
    p.y < scaled(5, dpi) || ((2 * p.x - width).abs() <= scaled(w, dpi) && p.y < scaled(h, dpi))
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Bounds {
    x: i32,
    y: i32,
    w: i32,
    h: i32,
}

impl Bounds {
    unsafe fn apply(self, hwnd: HWND) {
        win::MoveWindow(hwnd, self.x, self.y, self.w, self.h, 1);
    }
}

unsafe fn monitor_bounds(hwnd: HWND) -> Bounds {
    let mut info: MonitorInfo = std::mem::zeroed();
    info.size = std::mem::size_of::<MonitorInfo>() as u32;
    if GetMonitorInfoW(MonitorFromWindow(hwnd, 2), &mut info) != 0 {
        let r = info.monitor;
        Bounds {
            x: r.left,
            y: r.top,
            w: r.right - r.left,
            h: r.bottom - r.top,
        }
    } else {
        let (w, h) = win::screen_size();
        Bounds { x: 0, y: 0, w, h }
    }
}

fn picture_bounds(source: (i32, i32), client: (i32, i32), pan: Option<(i32, i32)>) -> Bounds {
    let (sw, sh) = source;
    let (w, h) = client;
    if let Some((x, y)) = pan {
        let offset = |frame: i32, image: i32, delta: i32| {
            if image > frame {
                delta.clamp(frame - image, 0)
            } else {
                (frame - image) / 2
            }
        };
        return Bounds {
            x: offset(w, sw, x),
            y: offset(h, sh, y),
            w: sw,
            h: sh,
        };
    }
    // Use even dimensions to match Output::fit in the native video pipeline.
    let k = (w as f64 / sw as f64).min(h as f64 / sh as f64);
    let vw = ((sw as f64 * k).round() as i32 & !1).max(2);
    let vh = ((sh as f64 * k).round() as i32 & !1).max(2);
    Bounds {
        x: (w - vw) / 2,
        y: (h - vh) / 2,
        w: vw,
        h: vh,
    }
}

fn normalize(pos: i32, size: i32) -> i32 {
    let end = (size - 1).max(1);
    ((pos.clamp(0, end) as i64 * 65535 + end as i64 - 1) / end as i64) as i32
}

// User32 can synchronously re-enter other window procedures during layout,
// focus changes and teardown. Hold a reference across each such dispatch.
struct WatchState {
    ctx: Arc<ViewerCtx>,
    home: HWND,
    picture: HWND,
    toolbar: HWND,
    tab: HWND,
    selected: Cell<bool>,
    cursor_icon: Cell<isize>,
    local_ime: Cell<bool>,
    introduced: Cell<bool>,
    keep_until: Cell<Option<Instant>>,
    slide: Cell<Option<Instant>>,
    source: (i32, i32),
    grant_control: bool,
    control: Cell<bool>,
    embedded: Cell<Bounds>,
    clip: Cell<(i32, i32, i32)>,
    fullscreen: Cell<HWND>,
    pan: Cell<Option<(i32, i32)>>,
    pan_start: Cell<Option<POINT>>,
    buttons: Cell<u8>,
}

unsafe fn state(hwnd: HWND) -> Option<Rc<WatchState>> {
    if hwnd == 0 {
        return None;
    }
    let p = win::GetWindowLongPtrW(hwnd, win::GWLP_USERDATA) as *const WatchState;
    if p.is_null() {
        return None;
    }
    Rc::increment_strong_count(p);
    Some(Rc::from_raw(p))
}

impl WatchState {
    unsafe fn apply_local_cursor(&self, picture: HWND, only_inside: bool) {
        let c = self.cursor_icon.get();
        if c == -1 {
            return;
        }
        if only_inside {
            let mut p: POINT = std::mem::zeroed();
            if win::GetCursorPos(&mut p) == 0 || win::ScreenToClient(picture, &mut p) == 0 {
                return;
            }
            let mut r: RECT = std::mem::zeroed();
            if win::GetClientRect(picture, &mut r) == 0
                || p.x < r.left
                || p.x >= r.right
                || p.y < r.top
                || p.y >= r.bottom
            {
                return;
            }
        }
        win::SetCursor(if c == 0 { 0 } else { c });
    }

    fn bar_width(&self) -> i32 {
        if self.ctx.views.items.len() > 1 {
            MULTI_W
        } else {
            BAR_W
        }
    }
    unsafe fn choose_screen(&self, watch: HWND) {
        let views = &self.ctx.views;
        if views.items.len() < 2 {
            return;
        }
        self.reset_input();
        let menu = CreatePopupMenu();
        if menu == 0 {
            return;
        }
        for i in 0..=views.items.len() {
            let title = views
                .items
                .get(i)
                .map(|s| s.title())
                .unwrap_or_else(|| "多屏预览（仅查看）".into());
            AppendMenuW(
                menu,
                if views.index() == i { 8 } else { 0 },
                i + 1,
                win::wide(&title).as_ptr(),
            );
        }
        let mut pt = POINT { x: 0, y: 0 };
        GetCursorPos(&mut pt);
        let chosen = TrackPopupMenu(menu, 0x100 | 0x80 | 2, pt.x, pt.y, 0, watch, ptr::null());
        DestroyMenu(menu);
        if self.ctx.closed.load(Ordering::Acquire) {
            return;
        }
        if chosen > 0 {
            self.show_screen(watch, chosen as usize - 1);
        }
        focus(watch);
    }
    unsafe fn show_screen(&self, watch: HWND, selected: usize) {
        self.reset_input();
        self.ctx.choose_display(selected);
        if self.pan.get().is_some() {
            self.pan.set(Some((0, 0)))
        }
        self.layout(watch);
        InvalidateRect(self.toolbar, ptr::null(), 1);
        InvalidateRect(GetDlgItem(self.toolbar, 2003), ptr::null(), 1);
        InvalidateRect(self.home, ptr::null(), 0);
    }
    unsafe fn layout(&self, watch: HWND) {
        let mut rc: RECT = std::mem::zeroed();
        if win::GetClientRect(watch, &mut rc) == 0 || rc.right < 2 || rc.bottom < 2 {
            return;
        }
        let full = self.fullscreen.get() != 0;
        let pan = if full { None } else { self.pan.get() };
        let [_, _, w, h] = self.ctx.views.crop();
        let size = if self.ctx.views.items.len() > 1 {
            (w, h)
        } else {
            self.source
        };
        let bounds = picture_bounds(size, (rc.right, rc.bottom), pan);
        if pan.is_some() {
            self.pan.set(Some((bounds.x, bounds.y)));
        }
        bounds.apply(self.picture);
        if full {
            let dpi = GetDpiForWindow(watch);
            let px = |v| scaled(v, dpi);
            for (hwnd, w, h, y, r) in [
                (self.toolbar, self.bar_width(), BAR_H, BAR_Y, 14),
                (self.tab, TAB_W, TAB_H, 0, 10),
            ] {
                SetWindowPos(
                    hwnd,
                    HWND_TOP,
                    (rc.right - px(w)) / 2,
                    px(y),
                    px(w),
                    px(h),
                    SWP_NOACTIVATE,
                );
                win::set_round_region(hwnd, px(w), px(h), px(r));
            }
            let offset = self.bar_width() - BAR_W;
            for (id, x) in [(2003, 6), (2001, 6 + offset), (2002, 145 + offset)] {
                if id == 2003 && offset == 0 {
                    continue;
                }
                let btn = GetDlgItem(self.toolbar, id);
                MoveWindow(btn, px(x), px(6), px(x + 133) - px(x), px(40) - px(6), 1);
            }
            ShowWindow(self.tab, SW_SHOWNOACTIVATE);
        } else {
            let radius = (13 * GetDpiForWindow(watch).max(96) as i32 + 48) / 96;
            let clip = (rc.right, rc.bottom, radius);
            if self.clip.replace(clip) != clip {
                win::set_round_region(watch, rc.right, rc.bottom, radius);
            }
        }
        win::InvalidateRect(watch, ptr::null(), 0);
    }

    unsafe fn reveal(&self, now: Instant, hold: Duration) {
        if self.fullscreen.get() == 0 {
            return;
        }
        let until = now + hold;
        self.keep_until.set(Some(
            self.keep_until.get().map_or(until, |old| old.max(until)),
        ));
        if IsWindowVisible(self.toolbar) == 0 {
            self.slide.set(Some(now));
            self.animate(now);
            ShowWindow(self.toolbar, SW_SHOWNOACTIVATE);
            InvalidateRect(self.tab, ptr::null(), 0);
        }
    }

    unsafe fn animate(&self, now: Instant) {
        let Some(start) = self.slide.get() else {
            return;
        };
        let part = (now.saturating_duration_since(start).as_secs_f32() / 0.14).min(1.);
        let dpi = GetDpiForWindow(self.fullscreen.get());
        let y = scaled(BAR_Y, dpi) - ((1. - part).powi(2) * scaled(10, dpi) as f32).round() as i32;
        let mut r: RECT = std::mem::zeroed();
        GetClientRect(self.fullscreen.get(), &mut r);
        SetWindowPos(
            self.toolbar,
            self.tab,
            (r.right - scaled(self.bar_width(), dpi)) / 2,
            y,
            0,
            0,
            SWP_NOSIZE | SWP_NOACTIVATE,
        );
        if part >= 1. {
            self.slide.set(None);
        }
    }

    unsafe fn update_tools(&self, now: Instant, hovering: bool) {
        if hovering {
            self.reveal(now, LINGER);
        }
        if self.keep_until.get().is_some_and(|d| now >= d) && GetCapture() == 0 {
            self.keep_until.set(None);
            self.slide.set(None);
            ShowWindow(self.toolbar, SW_HIDE);
            InvalidateRect(self.tab, ptr::null(), 0);
        }
        self.animate(now);
    }

    unsafe fn reset_input(&self) {
        self.pan_start.set(None);
        self.buttons.set(0);
        if GetCapture() == self.picture {
            win::ReleaseCapture();
        }
        if self.control.get() {
            self.ctx.send_cmd(EventKind::Reset, 0, 0);
        }
    }

    unsafe fn move_pointer(&self, pos: LPARAM) {
        let mut rc: RECT = std::mem::zeroed();
        if win::GetClientRect(self.picture, &mut rc) != 0 {
            let u = normalize(pos as i16 as i32, rc.right);
            let v = normalize((pos >> 16) as i16 as i32, rc.bottom);
            self.ctx.send_cmd(EventKind::Move, u, v);
        }
    }
}

pub(super) fn create_watch(
    home: HWND,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    ctx: Arc<ViewerCtx>,
    width: i32,
    height: i32,
    _fps: i32,
    _bits: i32,
    grant: u8,
) -> (HWND, HWND) {
    unsafe {
        register_watch_classes();
        let control = grant == GRANT_CONTROL && ctx.control;
        let title = if control {
            "阿斗远程   /   远程控制"
        } else {
            "阿斗远程   /   仅查看"
        };
        let instance = win::GetModuleHandleW(ptr::null());
        let watch = win::CreateWindowExW(
            0,
            win::wide("DeskLabWatch").as_ptr(),
            win::wide(title).as_ptr(),
            CHILD | win::WS_CLIPCHILDREN,
            x,
            y,
            w,
            h,
            home,
            0,
            instance,
            ptr::null_mut(),
        );
        if watch == 0 {
            ctx.close();
            return (0, 0);
        }
        let tab = win::CreateWindowExW(
            0,
            win::wide("DeskLabToolTab").as_ptr(),
            win::wide("远程工具").as_ptr(),
            CHILD,
            0,
            0,
            TAB_W,
            TAB_H,
            watch,
            0,
            instance,
            ptr::null_mut(),
        );
        let toolbar = win::CreateWindowExW(
            0,
            win::wide("DeskLabToolbar").as_ptr(),
            ptr::null(),
            CHILD | win::WS_CLIPCHILDREN,
            0,
            0,
            BAR_W,
            BAR_H,
            watch,
            0,
            instance,
            ptr::null_mut(),
        );
        let picture = win::CreateWindowExW(
            0,
            win::wide("DeskLabPicture").as_ptr(),
            ptr::null(),
            CHILD | win::WS_VISIBLE | win::WS_TABSTOP,
            0,
            0,
            w,
            h,
            watch,
            0,
            instance,
            ptr::null_mut(),
        );
        if tab == 0
            || toolbar == 0
            || picture == 0
            || (ctx.views.items.len() > 1
                && make_button(toolbar, "切换屏幕", 6, 6, 133, 34, 2003) == 0)
            || make_button(toolbar, "退出全屏  F11", 6, 6, 133, 34, 2001) == 0
            || make_button(toolbar, "断开连接  F12", 145, 6, 133, 34, 2002) == 0
        {
            win::DestroyWindow(watch);
            ctx.close();
            return (0, 0);
        }
        let st = Rc::new(WatchState {
            ctx,
            home,
            picture,
            toolbar,
            tab,
            selected: Cell::new(true),
            cursor_icon: Cell::new(-1),
            local_ime: Cell::new(false),
            introduced: Cell::new(false),
            keep_until: Cell::new(None),
            slide: Cell::new(None),
            source: (width.max(2), height.max(2)),
            grant_control: control,
            control: Cell::new(control),
            embedded: Cell::new(Bounds { x, y, w, h }),
            fullscreen: Cell::new(0),
            clip: Cell::new((0, 0, 0)),
            pan: Cell::new(None),
            pan_start: Cell::new(None),
            buttons: Cell::new(0),
        });
        win::SetWindowLongPtrW(watch, win::GWLP_USERDATA, Rc::into_raw(st.clone()) as isize);
        win::DragAcceptFiles(picture, 1);
        // Detach only the video child from the local IME. The application's
        // search, rename and connection fields retain their own contexts.
        win::ImmAssociateContextEx(picture, 0, 0);
        st.layout(watch);
        win::ShowWindow(watch, win::SW_SHOWNOACTIVATE);
        win::UpdateWindow(watch);
        (watch, picture)
    }
}

unsafe fn register_watch_classes() {
    let classes: [(&str, Option<win::WNDPROC>); 5] = [
        ("DeskLabWatch", Some(watch_proc)),
        ("DeskLabToolbar", Some(toolbar_proc)),
        ("DeskLabToolTab", Some(tab_proc)),
        ("DeskLabPicture", Some(picture_proc)),
        ("DeskLabFullscreen", Some(fullscreen_proc)),
    ];
    for (name, proc) in classes {
        let mut wc: WNDCLASSEXW = std::mem::zeroed();
        let cls = win::wide(name);
        wc.cbSize = std::mem::size_of::<WNDCLASSEXW>() as u32;
        wc.lpfnWndProc = proc;
        wc.hInstance = win::GetModuleHandleW(ptr::null());
        wc.hIcon = app_icon(32);
        wc.hIconSm = app_icon(16);
        wc.hCursor = win::LoadCursorW(0, 32512usize as *const u16);
        wc.lpszClassName = cls.as_ptr();
        win::RegisterClassExW(&wc);
    }
}

pub(super) unsafe fn place(watch: HWND, x: i32, y: i32, w: i32, h: i32) {
    if let Some(st) = state(watch) {
        let bounds = Bounds { x, y, w, h };
        let previous = st.embedded.replace(bounds);
        if st.fullscreen.get() == 0 && previous != bounds {
            bounds.apply(watch);
        }
    }
}

pub(super) unsafe fn configure(watch: HWND, selected: bool, control: bool) {
    if let Some(st) = state(watch) {
        st.selected.set(selected);
        set_control(watch, selected && control);
    }
}
pub(super) unsafe fn set_control(watch: HWND, enabled: bool) {
    if let Some(st) = state(watch) {
        let next = enabled && st.grant_control;
        if next != st.control.get() {
            st.reset_input();
            st.control.set(next);
        }
    }
}

pub(super) unsafe fn local_ime(watch: HWND) -> bool {
    state(watch).is_some_and(|st| st.local_ime.get())
}
pub(super) unsafe fn use_local_ime(watch: HWND, local: bool) {
    if let Some(st) = state(watch) {
        st.reset_input();
        st.local_ime.set(local);
        win::ImmAssociateContextEx(st.picture, 0, if local { win::IACE_DEFAULT } else { 0 });
    }
}
pub(super) fn display_label(watch: HWND) -> Option<String> {
    if watch == 0 {
        return None;
    }
    let st = unsafe { state(watch) }?;
    let v = &st.ctx.views;
    if v.items.len() < 2 {
        return None;
    }
    Some(match v.items.get(v.index()) {
        Some(s) if s.number == 1 => "主屏".into(),
        Some(s) => format!("屏幕 {}", s.number),
        None => "多屏预览".into(),
    })
}
pub(super) unsafe fn show_displays(watch: HWND) {
    if watch != 0 {
        PostMessageW(watch, DISPLAY_MENU, 0, 0);
    }
}
pub(super) unsafe fn set_actual_size(watch: HWND, actual: bool) {
    if let Some(st) = state(watch) {
        st.reset_input();
        st.pan.set(actual.then_some((0, 0)));
        st.layout(watch);
    }
}

pub(super) unsafe fn focus(watch: HWND) {
    if let Some(st) = state(watch) {
        if win::IsWindowVisible(st.picture) != 0 {
            win::SetFocus(st.picture);
        }
    }
}

pub(super) unsafe fn toggle_fullscreen(watch: HWND) {
    let Some(st) = state(watch) else { return };
    st.reset_input();
    let full = st.fullscreen.get();
    if full == 0 {
        let area = monitor_bounds(watch);
        let holder = win::CreateWindowExW(
            0,
            win::wide("DeskLabFullscreen").as_ptr(),
            win::wide("阿斗远程").as_ptr(),
            win::WS_POPUP | win::WS_CLIPCHILDREN,
            area.x,
            area.y,
            area.w,
            area.h,
            st.home,
            0,
            win::GetModuleHandleW(ptr::null()),
            ptr::null_mut(),
        );
        if holder == 0 {
            return;
        }
        if SetParent(watch, holder) == 0 {
            win::DestroyWindow(holder);
            return;
        }
        st.fullscreen.set(holder);
        win::SetWindowLongPtrW(holder, win::GWLP_USERDATA, watch);
        st.clip.set((0, 0, 0));
        win::clear_region(watch);
        win::MoveWindow(watch, 0, 0, area.w, area.h, 1);
        st.layout(watch);
        win::SetWindowPos(
            holder,
            win::HWND_TOPMOST,
            area.x,
            area.y,
            area.w,
            area.h,
            win::SWP_SHOWWINDOW,
        );
        win::SetTimer(holder, TIMER_TOOLBAR, 30, ptr::null_mut());
        if !st.introduced.replace(true) {
            st.reveal(Instant::now(), INTRO);
        }
    } else {
        if win::IsWindow(st.home) == 0 || SetParent(watch, st.home) == 0 {
            return;
        }
        st.fullscreen.set(0);
        st.keep_until.set(None);
        st.slide.set(None);
        win::ShowWindow(st.tab, win::SW_HIDE);
        win::ShowWindow(st.toolbar, win::SW_HIDE);
        win::SetWindowLongPtrW(full, win::GWLP_USERDATA, 0);
        win::DestroyWindow(full);
        st.embedded.get().apply(watch);
        st.layout(watch);
        win::SetForegroundWindow(st.home);
    }
    focus(watch);
}

unsafe extern "system" fn fullscreen_proc(
    hwnd: HWND,
    msg: UINT,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let watch = win::GetWindowLongPtrW(hwnd, win::GWLP_USERDATA);
    if msg == win::WM_DESTROY {
        win::SetWindowLongPtrW(hwnd, win::GWLP_USERDATA, 0);
        win::KillTimer(hwnd, TIMER_TOOLBAR);
        return 0;
    }
    if watch == 0 {
        return win::DefWindowProcW(hwnd, msg, wparam, lparam);
    }
    match msg {
        win::WM_ERASEBKGND => 1,
        win::WM_SIZE => {
            if wparam != 1 {
                let mut r: RECT = std::mem::zeroed();
                win::GetClientRect(hwnd, &mut r);
                win::MoveWindow(watch, 0, 0, r.right, r.bottom, 1);
            }
            0
        }
        WM_DISPLAYCHANGE => {
            monitor_bounds(hwnd).apply(hwnd);
            0
        }
        win::WM_ACTIVATE => {
            let active = wparam & 0xffff != 0;
            let order = if active {
                win::HWND_TOPMOST
            } else {
                win::HWND_NOTOPMOST
            };
            win::SetWindowPos(
                hwnd,
                order,
                0,
                0,
                0,
                0,
                win::SWP_NOMOVE | win::SWP_NOSIZE | win::SWP_NOACTIVATE,
            );
            if active {
                focus(watch);
            } else if let Some(st) = state(watch) {
                st.reset_input();
            }
            0
        }
        win::WM_SETFOCUS => {
            focus(watch);
            0
        }
        win::WM_TIMER if wparam == TIMER_TOOLBAR => {
            // Poll in the container's coordinates so the toolbar is reachable
            // above the letterbox, even when the video is much wider than the display.
            let Some(st) = state(watch) else { return 0 };
            let mut pt = POINT { x: 0, y: 0 };
            let mut r: RECT = std::mem::zeroed();
            win::GetClientRect(hwnd, &mut r);
            let shown = win::IsWindowVisible(st.toolbar) != 0;
            let hover = win::GetForegroundWindow() == hwnd
                && win::GetCursorPos(&mut pt) != 0
                && win::ScreenToClient(hwnd, &mut pt) != 0
                && over_tools(pt, r.right, GetDpiForWindow(hwnd), shown);
            st.update_tools(Instant::now(), hover);
            0
        }
        win::WM_CLOSE => {
            win::PostMessageW(watch, win::WM_APP3, 0, 0);
            0
        }
        _ => win::DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

unsafe extern "system" fn watch_proc(
    hwnd: HWND,
    msg: UINT,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == win::WM_NCDESTROY {
        // Balance the one reference owned by GWLP_USERDATA. Owned popup
        // destruction may already be in progress when home is closed.
        let p = win::SetWindowLongPtrW(hwnd, win::GWLP_USERDATA, 0) as *const WatchState;
        if !p.is_null() {
            let st = Rc::from_raw(p);
            let holder = st.fullscreen.get();
            if holder != 0 && win::GetWindowLongPtrW(holder, win::GWLP_USERDATA) == hwnd {
                win::SetWindowLongPtrW(holder, win::GWLP_USERDATA, 0);
                win::ShowWindow(holder, win::SW_HIDE);
                win::PostMessageW(holder, win::WM_CLOSE, 0, 0);
            }
        }
        return win::DefWindowProcW(hwnd, msg, wparam, lparam);
    }
    let Some(st) = state(hwnd) else {
        return win::DefWindowProcW(hwnd, msg, wparam, lparam);
    };
    match msg {
        win::WM_ERASEBKGND => 1,
        win::WM_PAINT => {
            let mut ps: PAINTSTRUCT = std::mem::zeroed();
            let hdc = win::BeginPaint(hwnd, &mut ps);
            let r = ps.rcPaint;
            let color = if st.fullscreen.get() == 0 {
                win::rgb(242, 245, 249)
            } else {
                0
            };
            fill_rect(
                hdc,
                r.left,
                r.top,
                r.right - r.left,
                r.bottom - r.top,
                color,
            );
            win::EndPaint(hwnd, &ps);
            0
        }
        win::WM_SIZE => {
            st.layout(hwnd);
            0
        }
        win::WM_SETFOCUS | win::WM_LBUTTONDOWN => {
            if !st.selected.get() {
                return 0;
            }
            focus(hwnd);
            0
        }
        DISPLAY_MENU => {
            st.choose_screen(hwnd);
            0
        }
        win::WM_APP4 => {
            toggle_fullscreen(hwnd);
            0
        }
        win::WM_CLOSE | win::WM_APP3 => {
            // The viewer thread still owns the swap chain until ViewerDone.
            // Close the session, but leave final HWND destruction to the UI.
            st.reset_input();
            st.ctx.close();
            if st.fullscreen.get() != 0 {
                toggle_fullscreen(hwnd);
            }
            0
        }
        win::WM_DESTROY => {
            st.reset_input();
            st.ctx.close();
            0
        }
        _ => win::DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

unsafe extern "system" fn tab_proc(hwnd: HWND, msg: UINT, w: WPARAM, l: LPARAM) -> LRESULT {
    let watch = GetParent(hwnd);
    match msg {
        WM_ERASEBKGND => 1,
        WM_PAINT => {
            let mut ps: PAINTSTRUCT = std::mem::zeroed();
            let dc = BeginPaint(hwnd, &mut ps);
            let dpi = GetDpiForWindow(hwnd).max(96);
            let open = state(watch).is_some_and(|st| IsWindowVisible(st.toolbar) != 0);
            paint_buffered(dc, scaled(TAB_W,dpi), scaled(TAB_H,dpi), |mem| {
                let c = paint::Canvas::new(mem, dpi as f32/96.);
                let bg = bgr(29,37,50);
                fill_rect(mem,0,0,scaled(TAB_W,dpi),scaled(TAB_H,dpi),bg);
                c.rect(0,0,TAB_W,TAB_H,10,bg,bgr(84,95,110));
                c.dot(15,12,3,bgr(55,211,158));
                c.text("远程工具",22,0,60,TAB_H,13,true,col_card(),1);
                if open {
                    c.line(87,14,91,10,1.6,col_card());
                    c.line(91,10,95,14,1.6,col_card());
                } else {
                    c.icon("down",82,3,18,col_card());
                }
            });
            EndPaint(hwnd, &ps);
            0
        }
        WM_MOUSEMOVE | WM_LBUTTONDOWN => {
            if let Some(st) = state(watch) {
                st.reveal(Instant::now(), if msg == WM_LBUTTONDOWN { INTRO } else { LINGER });
            }
            0
        }
        0x0020 /* WM_SETCURSOR */ => {
            SetCursor(LoadCursorW(0,32649usize as *const u16));
            1
        }
        _ => DefWindowProcW(hwnd,msg,w,l),
    }
}

unsafe fn tool_button(dis: &DRAWITEMSTRUCT) {
    let stop = dis.CtlID == 2002;
    let pressed = dis.itemState & ODS_SELECTED != 0;
    let (ink, bg) = if stop {
        (bgr(190, 45, 54), bgr(255, 239, 240))
    } else {
        (bgr(35, 51, 72), bgr(239, 244, 249))
    };
    let dpi = GetDpiForWindow(dis.hwndItem).max(96);
    let c = paint::Canvas::new(dis.hDC, dpi as f32 / 96.);
    fill_rect(
        dis.hDC,
        0,
        0,
        dis.rcItem.right,
        dis.rcItem.bottom,
        col_card(),
    );
    c.rect(
        0,
        0,
        133,
        34,
        9,
        if pressed { darken(bg, 16) } else { bg },
        0,
    );
    if dis.CtlID == 2003 {
        let label =
            display_label(GetParent(GetParent(dis.hwndItem))).unwrap_or_else(|| "屏幕".into());
        c.icon("pc", 10, 8, 18, ink);
        c.text(&format!("{label}  ▾"), 30, 0, 96, 34, 13, true, ink, 1);
        return;
    }
    c.icon(if stop { "power" } else { "shrink" }, 9, 8, 18, ink);
    c.text(
        if stop { "断开连接" } else { "退出全屏" },
        30,
        0,
        60,
        34,
        13,
        true,
        ink,
        1,
    );
    c.rect(94, 7, 31, 20, 5, col_card(), 0);
    c.text(
        if stop { "F12" } else { "F11" },
        94,
        7,
        31,
        20,
        11,
        true,
        ink,
        1,
    );
}

unsafe extern "system" fn toolbar_proc(
    hwnd: HWND,
    msg: UINT,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        win::WM_ERASEBKGND => 1,
        win::WM_PAINT => {
            let mut ps: PAINTSTRUCT = std::mem::zeroed();
            let hdc = win::BeginPaint(hwnd, &mut ps);
            let dpi = GetDpiForWindow(hwnd).max(96);
            let bar = if GetDlgItem(hwnd, 2003) != 0 {
                MULTI_W
            } else {
                BAR_W
            };
            let (w, h) = (scaled(bar, dpi), scaled(BAR_H, dpi));
            paint_buffered(hdc, w, h, |mem| {
                fill_rect(mem, 0, 0, w, h, col_card());
                let c = paint::Canvas::new(mem, dpi as f32 / 96.);
                c.rect(0, 0, bar, BAR_H, 14, col_card(), col_border());
            });
            win::EndPaint(hwnd, &ps);
            0
        }
        win::WM_DRAWITEM => {
            tool_button(&*(lparam as *const DRAWITEMSTRUCT));
            1
        }
        win::WM_COMMAND => {
            let action = match wparam & 0xffff {
                2003 => DISPLAY_MENU,
                2001 => win::WM_APP4,
                2002 => win::WM_APP3,
                _ => return 0,
            };
            win::PostMessageW(win::GetParent(hwnd), action, 0, 0);
            0
        }
        _ => win::DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

unsafe fn drop_files(st: &WatchState, hdrop: isize) {
    let mut paths = Vec::new();
    let count = win::DragQueryFileW(hdrop, 0xffff_ffff, ptr::null_mut(), 0);
    for i in 0..count {
        let len = win::DragQueryFileW(hdrop, i, ptr::null_mut(), 0);
        if len == 0 {
            continue;
        }
        let mut buf = vec![0u16; len as usize + 1];
        let got = win::DragQueryFileW(hdrop, i, buf.as_mut_ptr(), len + 1);
        if got > 0 {
            paths.push(std::path::PathBuf::from(String::from_utf16_lossy(
                &buf[..got as usize],
            )));
        }
    }
    win::DragFinish(hdrop);
    if !paths.is_empty() {
        st.ctx.send_files(paths);
    }
}

unsafe extern "system" fn picture_proc(
    hwnd: HWND,
    msg: UINT,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let watch = win::GetParent(hwnd);
    let Some(st) = state(watch) else {
        return win::DefWindowProcW(hwnd, msg, wparam, lparam);
    };
    match msg {
        m if m == crate::cursor::WM_CURSOR_SHAPE_MSG => {
            st.cursor_icon.set(lparam as isize);
            st.apply_local_cursor(hwnd, true);
            0
        }
        m if m == win::WM_APP + 48 => {
            use_local_ime(watch, true);
            0
        }
        0x0020
            if st.cursor_icon.get() != -1
                && st.selected.get()
                && !st.ctx.views.overview()
                && st.pan_start.get().is_none()
                && (lparam & 0xffff) == 1 =>
        {
            // Local hardware cursor renders shape/hidden state with 0 network lag.
            st.apply_local_cursor(hwnd, false);
            1
        }
        win::WM_ERASEBKGND => 1,
        win::WM_PAINT => {
            let mut ps: PAINTSTRUCT = std::mem::zeroed();
            win::BeginPaint(hwnd, &mut ps);
            win::EndPaint(hwnd, &ps);
            0
        }
        win::WM_MOUSEMOVE => {
            if let Some(mut start) = st.pan_start.get() {
                let mut now = POINT { x: 0, y: 0 };
                if win::GetCursorPos(&mut now) != 0 {
                    start.x = now.x - start.x;
                    start.y = now.y - start.y;
                    st.pan.set(Some((start.x, start.y)));
                    st.layout(watch);
                }
            } else if st.control.get() {
                st.move_pointer(lparam);
            }
            0
        }
        win::WM_LBUTTONDOWN
        | win::WM_RBUTTONDOWN
        | win::WM_MBUTTONDOWN
        | win::WM_LBUTTONUP
        | win::WM_RBUTTONUP
        | win::WM_MBUTTONUP
        | win::WM_XBUTTONDOWN
        | win::WM_XBUTTONUP => {
            let down = matches!(
                msg,
                win::WM_LBUTTONDOWN
                    | win::WM_RBUTTONDOWN
                    | win::WM_MBUTTONDOWN
                    | win::WM_XBUTTONDOWN
            );
            if !st.selected.get() {
                return 0;
            }
            if down {
                win::SetFocus(hwnd);
            }
            if st.ctx.views.overview() {
                if msg == win::WM_LBUTTONDOWN
                    && st.ctx.views.shown.load(Ordering::Acquire) == st.ctx.views.index()
                {
                    let mut r: RECT = std::mem::zeroed();
                    if GetClientRect(hwnd, &mut r) != 0 {
                        let x = normalize(lparam as i16 as i32, r.right);
                        let y = normalize((lparam >> 16) as i16 as i32, r.bottom);
                        if let Some(i) = st.ctx.views.hit(x, y) {
                            st.show_screen(watch, i)
                        }
                    }
                }
                return 0;
            }
            // Local Ctrl+drag pans a 1:1 view. Use screen coordinates because
            // the picture HWND moves beneath the cursor during the gesture.
            if st.pan_start.get().is_some() {
                if msg == win::WM_LBUTTONUP {
                    st.reset_input();
                }
                return 0;
            }
            if msg == win::WM_LBUTTONDOWN && wparam & MK_CONTROL != 0 && st.fullscreen.get() == 0 {
                if let Some((x, y)) = st.pan.get() {
                    let mut cursor = POINT { x: 0, y: 0 };
                    if win::GetCursorPos(&mut cursor) != 0 {
                        st.reset_input();
                        win::SetCapture(hwnd);
                        st.pan_start.set(Some(POINT {
                            x: cursor.x - x,
                            y: cursor.y - y,
                        }));
                    }
                    return 0;
                }
            }
            if !st.control.get() {
                return 0;
            }
            let button = match msg {
                win::WM_LBUTTONDOWN | win::WM_LBUTTONUP => 0,
                win::WM_RBUTTONDOWN | win::WM_RBUTTONUP => 1,
                win::WM_XBUTTONDOWN | win::WM_XBUTTONUP => match wparam >> 16 {
                    1 => 3,
                    2 => 4,
                    _ => return 0,
                },
                _ => 2,
            };
            if !down && st.buttons.get() & (1 << button) == 0 {
                return 0;
            }
            st.move_pointer(lparam);
            if down {
                win::SetCapture(hwnd);
                st.buttons.set(st.buttons.get() | (1 << button));
                st.ctx.send_cmd(EventKind::Press, button, 0);
            } else {
                st.ctx.send_cmd(EventKind::Release, button, 0);
                st.buttons.set(st.buttons.get() & !(1 << button));
                if st.buttons.get() == 0 && GetCapture() == hwnd {
                    win::ReleaseCapture();
                }
            }
            matches!(msg, win::WM_XBUTTONDOWN | win::WM_XBUTTONUP) as isize
        }
        win::WM_MOUSEWHEEL => {
            if st.control.get() && st.pan_start.get().is_none() {
                let mut pt = POINT {
                    x: lparam as i16 as i32,
                    y: (lparam >> 16) as i16 as i32,
                };
                if ScreenToClient(hwnd, &mut pt) != 0 {
                    let mut r: RECT = std::mem::zeroed();
                    if GetClientRect(hwnd, &mut r) == 0
                        || pt.x < 0
                        || pt.y < 0
                        || pt.x >= r.right
                        || pt.y >= r.bottom
                    {
                        return 0;
                    }
                    st.move_pointer(((pt.y as isize & 0xffff) << 16) | (pt.x as isize & 0xffff));
                }
                st.ctx
                    .send_cmd(EventKind::Scroll, (wparam >> 16) as i16 as i32, 0);
            }
            0
        }
        win::WM_KEYDOWN | win::WM_SYSKEYDOWN | win::WM_KEYUP | win::WM_SYSKEYUP => {
            let vk = wparam as i32;
            let down = matches!(msg, win::WM_KEYDOWN | win::WM_SYSKEYDOWN);
            if vk == win::VK_F11 || vk == win::VK_F12 {
                if down && lparam & (1 << 30) == 0 {
                    let action = if vk == win::VK_F11 {
                        win::WM_APP4
                    } else {
                        win::WM_APP3
                    };
                    win::PostMessageW(watch, action, 0, 0);
                }
                return 0;
            }
            if !st.control.get() || st.pan_start.get().is_some() {
                return 0;
            }
            if st.local_ime.get()
                && crate::control::is_text_key(vk)
                && win::GetKeyState(win::VK_CONTROL) >= 0
                && win::GetKeyState(win::VK_MENU) >= 0
            {
                return win::DefWindowProcW(hwnd, msg, wparam, lparam);
            }
            if vk == 0xe5 || vk == 0xe7 {
                return win::DefWindowProcW(hwnd, msg, wparam, lparam);
            }
            st.ctx.send_cmd(
                if down {
                    EventKind::KeyDown
                } else {
                    EventKind::KeyUp
                },
                vk,
                0,
            );
            0
        }
        win::WM_CHAR
            if st.local_ime.get()
                && wparam >= 32
                && wparam != 127
                && st.control.get()
                && st.pan_start.get().is_none()
                && win::GetKeyState(win::VK_CONTROL) >= 0 =>
        {
            st.ctx.send_cmd(EventKind::Text, wparam as u16 as i32, 0);
            0
        }
        win::WM_CHAR | win::WM_SYSCHAR => 0,
        win::WM_IME_CHAR | win::WM_UNICHAR => {
            if msg == win::WM_UNICHAR && wparam == 0xffff {
                return 1;
            }
            if st.local_ime.get()
                && st.control.get()
                && st.pan_start.get().is_none()
                && wparam >= 0x20
                && wparam != 0x7f
            {
                if msg == win::WM_UNICHAR {
                    if let Some(ch) = char::from_u32(wparam as u32) {
                        for unit in ch.encode_utf16(&mut [0; 2]) {
                            st.ctx.send_cmd(EventKind::Text, *unit as i32, 0);
                        }
                    }
                } else {
                    st.ctx.send_cmd(EventKind::Text, wparam as u16 as i32, 0);
                }
            }
            0
        }
        win::WM_KILLFOCUS | WM_CANCELMODE => {
            st.reset_input();
            0
        }
        WM_CAPTURECHANGED => {
            if st.buttons.get() != 0 || st.pan_start.get().is_some() {
                st.reset_input();
            }
            0
        }
        win::WM_DROPFILES => {
            drop_files(&st, wparam as isize);
            0
        }
        _ => win::DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn tool_strip_reachable_with_dpi_and_letterboxing() {
        for (width, dpi) in [(1366, 96), (1920, 120), (2560, 144), (3840, 192)] {
            let at = |x, y, open| over_tools(POINT { x, y }, width, dpi, open);
            assert!(at(7, 1, false));
            assert!(at(width / 2, scaled(22, dpi), false));
            assert!(!at(width / 2 - 200, scaled(22, dpi), false));
            assert!(at(width / 2 + scaled(134, dpi), scaled(69, dpi), true));
            assert!(!at(width / 2, scaled(90, dpi), true));
            assert!(!at(width, 0, true));
            assert!(!at(4, -1, true));
        }
    }
    #[test]
    fn fit_even_centered() {
        assert_eq!(
            picture_bounds((1920, 1080), (960, 700), None),
            Bounds {
                x: 0,
                y: 80,
                w: 960,
                h: 540
            }
        );
        assert_eq!(
            picture_bounds((1080, 1920), (960, 640), None),
            Bounds {
                x: 300,
                y: 0,
                w: 360,
                h: 640
            }
        );
        let b = picture_bounds((3840, 2160), (999, 601), None);
        assert_eq!((b.w % 2, b.h % 2), (0, 0));
        assert!(b.w <= 999 && b.h <= 601 && b.x >= 0 && b.y >= 0);
    }
    #[test]
    fn actual_pixels_clamp_pan() {
        assert_eq!(
            picture_bounds((1920, 1080), (960, 700), Some((-4000, 10))),
            Bounds {
                x: -960,
                y: 0,
                w: 1920,
                h: 1080
            }
        );
        assert_eq!(
            picture_bounds((1280, 720), (1600, 480), Some((-25, -60))),
            Bounds {
                x: 160,
                y: -60,
                w: 1280,
                h: 720
            }
        );
    }
    #[test]
    fn pointer_roundtrip_at_native_size() {
        for n in [720, 1080, 1920, 3840, 4096] {
            assert_eq!(normalize(-1, n), 0);
            assert_eq!(normalize(n, n), 65535);
            for pos in 0..n {
                assert_eq!(normalize(pos, n) * (n - 1) / 65535, pos);
            }
        }
    }
}

#[cfg(test)]
pub(super) mod native_tests {
    use super::*;
    use crate::tls::{Channel, PinMode, TlsIdentity};
    use std::net::{TcpListener, TcpStream};
    use std::sync::atomic::{AtomicBool, AtomicU64};
    use std::sync::Mutex;
    use std::thread;

    extern "system" {
        fn CreateDesktopW(
            name: *const u16,
            device: *const u16,
            mode: *const c_void,
            flags: u32,
            access: u32,
            security: *const c_void,
        ) -> isize;
        fn SetThreadDesktop(desktop: isize) -> BOOL;
        fn CloseDesktop(desktop: isize) -> BOOL;
        fn PeekMessageW(msg: *mut MSG, hwnd: HWND, first: UINT, last: UINT, remove: UINT) -> BOOL;
    }

    // No real device credentials, discovery, relay, screen capture or InputSink.
    // The server end only holds an authenticated loopback connection.
    pub(in crate::ui) fn loopback(control: bool) -> (Arc<ViewerCtx>, Channel) {
        let host = Identity::ephemeral().unwrap();
        let viewer = Identity::ephemeral().unwrap();
        let ht = TlsIdentity {
            cert: host.cert_der,
            key: host.key_der,
        };
        let vt = TlsIdentity {
            cert: viewer.cert_der,
            key: viewer.key_der,
        };
        let (channel, peer) = if std::env::var_os("ADOU_UI_IN_MEMORY").is_some() {
            Channel::ui_pair(ht, vt, PinMode::Exact(host.digest))
        } else {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let client = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
            let (server, addr) = listener.accept().unwrap();
            assert_eq!(addr, client.local_addr().unwrap());
            drop(listener);
            let accept = thread::spawn(move || Channel::accept(server, &ht).unwrap());
            let channel = Channel::connect(client, &vt, PinMode::Exact(host.digest)).unwrap();
            (channel, accept.join().unwrap())
        };
        let channel = Arc::new(channel);
        let ctx = Arc::new(ViewerCtx {
            #[cfg(windows)] video_mode:0,
            views: Default::default(),
            input: crate::session::new_viewer_input(channel.clone()),
            pointer: AtomicU64::new(0),
            channel,
            control,
            closed: AtomicBool::new(false),
            last_clip: AtomicU64::new(0),
            audio: Mutex::new(None),
            files: Mutex::new(None),
        });
        (ctx, peer)
    }

    unsafe fn bounds(child: HWND, parent: HWND) -> Bounds {
        assert_eq!(win::GetParent(child), parent);
        let mut r: RECT = std::mem::zeroed();
        assert_ne!(win::GetWindowRect(child, &mut r), 0);
        let mut p = POINT {
            x: r.left,
            y: r.top,
        };
        assert_ne!(win::ScreenToClient(parent, &mut p), 0);
        Bounds {
            x: p.x,
            y: p.y,
            w: r.right - r.left,
            h: r.bottom - r.top,
        }
    }

    // Dispatch only the messages posted by watch procedures. Never pump real
    // mouse or keyboard messages, even if the test desktop receives one.
    pub(in crate::ui) unsafe fn dispatch_posted(hwnd: HWND, kind: UINT) {
        let mut msg: MSG = std::mem::zeroed();
        assert_ne!(PeekMessageW(&mut msg, hwnd, kind, kind, 1), 0);
        assert_eq!((msg.hwnd, msg.message), (hwnd, kind));
        win::DispatchMessageW(&msg);
    }

    unsafe fn check_displays(home: HWND) {
        use crate::session::screens::{Plan, Screen, Views};
        let (mut ctx, peer) = loopback(false);
        let main = Screen {
            w: 1920,
            h: 1080,
            pw: 1920,
            ph: 1080,
            number: 1,
            ..Default::default()
        };
        let vertical = Screen {
            w: 1080,
            h: 1920,
            pw: 1080,
            ph: 1920,
            number: 2,
            ..Default::default()
        };
        let p = Plan::new(vec![main, vertical], 1920, 1080).unwrap();
        let mut msg = Vec::new();
        p.write(&mut msg);
        Arc::get_mut(&mut ctx).unwrap().views = Views::read(p.w, p.h, &msg).unwrap();
        let (watch, picture) = create_watch(
            home,
            0,
            0,
            960,
            540,
            ctx.clone(),
            p.w,
            p.h,
            30,
            6000000,
            GRANT_WATCH,
        );
        let st = state(watch).unwrap();
        assert_ne!(GetDlgItem(st.toolbar, 2003), 0);
        assert_eq!(display_label(watch).as_deref(), Some("主屏"));
        ctx.views.change(1);
        st.layout(watch);
        assert_eq!(display_label(watch).as_deref(), Some("屏幕 2"));
        let b = bounds(picture, watch);
        assert!(b.w < b.h);
        toggle_fullscreen(watch);
        assert!(IsWindowVisible(GetDlgItem(st.toolbar, 2003)) != 0);
        ctx.views.change(2);
        st.layout(watch);
        assert_eq!(display_label(watch).as_deref(), Some("多屏预览"));
        ctx.views.shown.store(2, Ordering::Release);
        let area = bounds(picture, watch);
        SendMessageW(
            picture,
            WM_LBUTTONDOWN,
            1,
            ((area.h / 2 * 65536) + (area.w * 9 / 10)) as isize,
        );
        assert_eq!(ctx.views.index(), 1);
        set_control(watch, true);
        assert!(!st.control.get());
        toggle_fullscreen(watch);
        DestroyWindow(watch);
        peer.close();
    }

    unsafe fn check_session(home: HWND, grant: u8, stop_button: bool) {
        let control = grant == GRANT_CONTROL;
        let (ctx, peer) = loopback(control);
        let (watch, picture) = create_watch(
            home,
            200,
            60,
            960,
            600,
            ctx.clone(),
            1920,
            1080,
            60,
            30_000_000,
            grant,
        );
        assert_ne!(watch, 0);
        assert_ne!(picture, 0);
        // A printable key must yield a real down/up pair, without a duplicate
        // character. The explicit IME commit stays a single Unicode event.
        win::SendMessageW(picture, win::WM_KEYDOWN, 65, 0);
        win::SendMessageW(picture, win::WM_CHAR, 97, 0);
        win::SendMessageW(picture, win::WM_KEYUP, 65, 0);
        assert!(!local_ime(watch));
        win::SendMessageW(picture, crate::cursor::WM_CURSOR_SHAPE_MSG, 0, 12345);
        assert_eq!(state(watch).unwrap().cursor_icon.get(), 12345);
        win::SendMessageW(picture, crate::cursor::WM_CURSOR_SHAPE_MSG, 0, 0);
        assert_eq!(state(watch).unwrap().cursor_icon.get(), 0);
        win::SendMessageW(picture, crate::cursor::WM_CURSOR_SHAPE_MSG, 0, -1);
        win::SendMessageW(picture, win::WM_IME_CHAR, 0x4e2d, 0); // ignored in remote mode
        use_local_ime(watch, true);
        win::SendMessageW(picture, win::WM_IME_CHAR, 0x4e2d, 0);
        use_local_ime(watch, false);
        win::SendMessageW(picture, win::WM_MOUSEMOVE, 0, 100 | (100 << 16));
        // Discrete batches and coalesced moves are written by the input worker
        // thread. Give it one tick before placing the barrier keyframe.
        std::thread::sleep(std::time::Duration::from_millis(60));
        crate::tls::send_msg(&ctx.channel, crate::proto::C_KEYFRAME, &[]);
        let mut events = vec![];
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
        while std::time::Instant::now() < deadline {
            let (kind, data) = crate::tls::recv_msg(&peer).unwrap();
            if kind == crate::proto::C_KEYFRAME {
                break;
            }
            if kind == crate::proto::C_CMD {
                for ev in crate::proto::decode_input_batch(&data).unwrap() {
                    if ev.kind != EventKind::Reset {
                        events.push((ev.kind, ev.code));
                    }
                }
            } else if kind == crate::proto::C_MOVE {
                events.push((EventKind::Move, 0));
            }
        }
        if control {
            assert_eq!(events.len(), 4);
            assert_eq!(
                events[..3],
                [
                    (EventKind::KeyDown, 65),
                    (EventKind::KeyUp, 65),
                    (EventKind::Text, 0x4e2d)
                ]
            );
            assert_eq!(events[3].0, EventKind::Move);
        } else {
            assert!(events.is_empty());
        }
        let weak = Rc::downgrade(&state(watch).unwrap());
        assert_ne!(
            win::GetWindowLongPtrW(watch, win::GWL_STYLE) as u32 & win::WS_CHILD,
            0
        );
        assert_eq!(
            bounds(watch, home),
            Bounds {
                x: 200,
                y: 60,
                w: 960,
                h: 600
            }
        );
        assert_eq!(
            bounds(picture, watch),
            Bounds {
                x: 0,
                y: 30,
                w: 960,
                h: 540
            }
        );
        let toolbar = state(watch).unwrap().toolbar;
        let tab = state(watch).unwrap().tab;
        assert_eq!(IsWindowVisible(tab), 0);
        assert_eq!(win::IsWindowVisible(toolbar), 0);
        set_control(watch, false);
        assert!(!state(watch).unwrap().control.get());
        set_control(watch, true);
        assert_eq!(state(watch).unwrap().control.get(), control);
        place(watch, 100, 50, 800, 450);
        assert_eq!(
            bounds(watch, home),
            Bounds {
                x: 100,
                y: 50,
                w: 800,
                h: 450
            }
        );
        set_actual_size(watch, true);
        assert_eq!(
            bounds(picture, watch),
            Bounds {
                x: 0,
                y: 0,
                w: 1920,
                h: 1080
            }
        );
        set_actual_size(watch, false);
        assert_eq!(
            bounds(picture, watch),
            Bounds {
                x: 0,
                y: 0,
                w: 800,
                h: 450
            }
        );

        // Exercise the actual F11 routing locally, without synthesizing OS input.
        win::SendMessageW(picture, win::WM_KEYDOWN, win::VK_F11 as usize, 0);
        dispatch_posted(watch, win::WM_APP4);
        let holder = win::GetParent(watch);
        assert_ne!(holder, home);
        assert_eq!(holder, state(watch).unwrap().fullscreen.get());
        assert_ne!(win::IsWindow(holder), 0);
        assert_eq!(win::GetParent(picture), watch);
        let area = monitor_bounds(holder);
        {
            let s = state(watch).unwrap();
            assert_ne!(IsWindowVisible(tab), 0);
            assert_ne!(IsWindowVisible(toolbar), 0);
            let t = s.keep_until.get().unwrap();
            assert!(t.saturating_duration_since(Instant::now()) > Duration::from_secs(2));
            s.update_tools(t - Duration::from_millis(1), false);
            assert_ne!(IsWindowVisible(toolbar), 0);
            let b = bounds(tab, watch);
            assert_eq!(b.y, 0);
            assert!((b.x * 2 + b.w - area.w).abs() <= 1);
            assert!(bounds(toolbar, watch).y >= b.h);
            assert_eq!(get_window_text(GetDlgItem(toolbar, 2001)), "退出全屏  F11");
            assert_eq!(get_window_text(GetDlgItem(toolbar, 2002)), "断开连接  F12");
            UpdateWindow(tab);
            UpdateWindow(toolbar);
            s.update_tools(t, false);
            assert_eq!(IsWindowVisible(toolbar), 0);
            assert_ne!(IsWindowVisible(tab), 0);
            SendMessageW(tab, WM_MOUSEMOVE, 0, 0);
            assert_ne!(IsWindowVisible(toolbar), 0);
            s.update_tools(t, true);
            assert_ne!(IsWindowVisible(toolbar), 0);
            s.update_tools(t + LINGER, false);
            assert_eq!(IsWindowVisible(toolbar), 0);
            SendMessageW(tab, WM_LBUTTONDOWN, 1, 0);
            assert_ne!(IsWindowVisible(toolbar), 0);
        }
        assert_eq!(
            bounds(watch, holder),
            Bounds {
                x: 0,
                y: 0,
                w: area.w,
                h: area.h
            }
        );
        place(watch, 120, 54, 960, 580);
        SendMessageW(GetDlgItem(toolbar, 2001), 0x00f5 /* BM_CLICK */, 0, 0);
        dispatch_posted(watch, WM_APP4);
        assert_eq!(win::IsWindow(holder), 0);
        assert_eq!(IsWindowVisible(tab), 0);
        assert_eq!(IsWindowVisible(toolbar), 0);
        assert!(!ctx.closed.load(Ordering::Relaxed));
        assert_eq!(
            bounds(watch, home),
            Bounds {
                x: 120,
                y: 54,
                w: 960,
                h: 580
            }
        );
        assert_eq!(
            bounds(picture, watch),
            Bounds {
                x: 0,
                y: 20,
                w: 960,
                h: 540
            }
        );
        toggle_fullscreen(watch);
        let holder = state(watch).unwrap().fullscreen.get();
        assert_ne!(holder, 0);
        assert_ne!(IsWindowVisible(tab), 0);
        assert_eq!(IsWindowVisible(toolbar), 0);
        if control || stop_button {
            if stop_button {
                SendMessageW(tab, WM_LBUTTONDOWN, 1, 0);
                SendMessageW(GetDlgItem(toolbar, 2002), 0x00f5 /* BM_CLICK */, 0, 0);
            } else {
                win::SendMessageW(picture, win::WM_KEYDOWN, win::VK_F12 as usize, 0);
            }
            dispatch_posted(watch, win::WM_APP3);
            assert!(ctx.closed.load(Ordering::Relaxed));
            assert_eq!(win::IsWindow(holder), 0);
            assert_ne!(win::IsWindow(picture), 0); // Renderer owns it until ViewerDone.
            win::DestroyWindow(watch);
        } else {
            // Remote disconnect: ViewerDone destroys the pane itself while
            // fullscreen, with no local exit or close command beforehand.
            peer.close();
            win::DestroyWindow(watch);
            assert_eq!(win::IsWindowVisible(holder), 0);
            if win::IsWindow(holder) != 0 {
                dispatch_posted(holder, win::WM_CLOSE);
            }
            assert_eq!(win::IsWindow(holder), 0);
        }
        for window in [watch, picture, toolbar, tab] {
            assert_eq!(win::IsWindow(window), 0);
        }
        assert!(weak.upgrade().is_none());
        assert!(ctx.closed.load(Ordering::Relaxed));
        assert!(ctx.channel.is_closed());
        peer.close();
    }

    #[test]
    #[ignore = "requires Win32 desktop creation and loopback TLS"]
    fn embedded_watch_lifecycle() {
        // Never switch the interactive desktop. Its foreground window and any
        // live sessions remain untouched, including when an assertion fails.
        let name = win::wide(&format!("DeskLabWatchTest-{}", std::process::id()));
        let access = 0x0001 | 0x0002 | 0x0080; // READOBJECTS | CREATEWINDOW | WRITEOBJECTS
        unsafe {
            let desk = CreateDesktopW(
                name.as_ptr(),
                ptr::null(),
                ptr::null(),
                0,
                access,
                ptr::null(),
            );
            assert_ne!(
                desk,
                0,
                "CreateDesktopW: {}",
                std::io::Error::last_os_error()
            );
            let outcome = thread::spawn(move || {
                assert_ne!(
                    SetThreadDesktop(desk),
                    0,
                    "SetThreadDesktop: {}",
                    std::io::Error::last_os_error()
                );
                init_fonts();
                let _graphics = paint::initialize().unwrap();
                let home = win::CreateWindowExW(
                    0,
                    win::wide("STATIC").as_ptr(),
                    ptr::null(),
                    win::WS_POPUP | win::WS_VISIBLE | win::WS_CLIPCHILDREN,
                    0,
                    0,
                    1200,
                    750,
                    0,
                    0,
                    win::GetModuleHandleW(ptr::null()),
                    ptr::null_mut(),
                );
                assert_ne!(home, 0);
                check_displays(home);
                check_session(home, GRANT_WATCH, false);
                check_session(home, GRANT_WATCH, true);
                check_session(home, GRANT_CONTROL, false);
                check_session(home, GRANT_CONTROL, true);
                assert_ne!(win::DestroyWindow(home), 0);
            })
            .join();
            let closed = CloseDesktop(desk);
            if let Err(panic) = outcome {
                std::panic::resume_unwind(panic);
            }
            assert_ne!(closed, 0);
        }
    }
}
