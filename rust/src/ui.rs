#![allow(dead_code)]
use crate::control::clipboard_hash;
use crate::identity::Identity;
use crate::proto::EventKind;
use crate::session::{
    self, HostHandle, RelayConfig, UiEvent, ViewerCtx, ViewerHandle, GRANT_CONTROL, GRANT_REJECT,
    GRANT_WATCH,
};
use crate::tls;
use crate::win::{self, *};
use std::ffi::c_void;
use std::ptr;
use std::sync::atomic::Ordering;
use std::sync::{Arc, OnceLock};

use std::cell::RefCell;
use std::time::{Duration, Instant};
mod devices;
mod paint;
mod tray;
mod watch;
mod workspace;
pub use workspace::run;

extern "system" {
    fn LoadImageW(
        instance: HINSTANCE,
        name: *const u16,
        kind: u32,
        width: i32,
        height: i32,
        flags: u32,
    ) -> isize;
    fn DrawIconEx(
        dc: HDC,
        x: i32,
        y: i32,
        icon: HICON,
        w: i32,
        h: i32,
        step: u32,
        background: HBRUSH,
        flags: u32,
    ) -> BOOL;
}
// Shared resource handles are owned and cached by USER32.
fn app_icon(size: i32) -> HICON {
    unsafe {
        LoadImageW(
            GetModuleHandleW(ptr::null()),
            101usize as *const u16,
            1,
            size,
            size,
            0x8000,
        )
    }
}

fn bgr(r: u8, g: u8, b: u8) -> u32 {
    win::rgb(r, g, b)
}
fn col_bg() -> u32 {
    bgr(245, 245, 247)
}
fn col_card() -> u32 {
    bgr(255, 255, 255)
}
fn col_card2() -> u32 {
    bgr(245, 245, 247)
}
fn col_input() -> u32 {
    col_card()
}
fn col_border() -> u32 {
    bgr(226, 226, 230)
}
fn col_border_soft() -> u32 {
    bgr(236, 236, 240)
}
fn col_accent() -> u32 {
    bgr(18, 184, 134)
}
fn col_accent_text() -> u32 {
    bgr(11, 122, 94)
}
fn col_text() -> u32 {
    bgr(29, 29, 31)
}
fn col_sub() -> u32 {
    bgr(110, 110, 115)
}
fn col_muted() -> u32 {
    bgr(142, 142, 147)
}
fn col_danger() -> u32 {
    bgr(217, 58, 63)
}
fn col_danger_bg() -> u32 {
    bgr(255, 255, 255)
}
fn col_danger_border() -> u32 {
    bgr(235, 190, 192)
}
fn col_secondary() -> u32 {
    bgr(245, 245, 247)
}
fn col_disabled() -> u32 {
    bgr(240, 240, 242)
}
fn col_primary() -> u32 {
    bgr(0, 122, 245)
}
fn col_on_primary() -> u32 {
    bgr(255, 255, 255)
}
fn col_stage() -> u32 {
    bgr(28, 28, 30)
}

struct Fonts {
    brand: HFONT,
    heading: HFONT,
    code: HFONT,
    code_small: HFONT,
    normal: HFONT,
    small: HFONT,
    small_bold: HFONT,
    mono: HFONT,
    mono_small: HFONT,
    edit: HFONT,
    button: HFONT,
    button_small: HFONT,
    logo: HFONT,
}
unsafe impl Send for Fonts {}
unsafe impl Sync for Fonts {}
static FONTS: OnceLock<Fonts> = OnceLock::new();
static EDIT_BRUSH: OnceLock<isize> = OnceLock::new();

fn make_font(px: i32, weight: i32, face: &str) -> HFONT {
    let face = win::wide(face);
    unsafe { win::CreateFontW(-px, 0, 0, 0, weight, 0, 0, 0, 1, 0, 0, 5, 0, face.as_ptr()) }
}

fn init_fonts() {
    let _ = FONTS.get_or_init(|| Fonts {
        brand: make_font(16, 600, "Microsoft YaHei UI"),
        heading: make_font(16, 600, "Microsoft YaHei UI"),
        code: make_font(20, 700, "Consolas"),
        code_small: make_font(13, 700, "Consolas"),
        normal: make_font(14, 400, "Microsoft YaHei UI"),
        small: make_font(12, 400, "Microsoft YaHei UI"),
        small_bold: make_font(12, 600, "Microsoft YaHei UI"),
        mono: make_font(13, 400, "Consolas"),
        mono_small: make_font(12, 400, "Consolas"),
        edit: make_font(14, 400, "Microsoft YaHei UI"),
        button: make_font(14, 500, "Microsoft YaHei UI"),
        button_small: make_font(12, 500, "Microsoft YaHei UI"),
        logo: make_font(14, 700, "Microsoft YaHei UI"),
    });
}

fn fonts() -> &'static Fonts {
    FONTS.get().unwrap()
}

fn fill_rect(hdc: HDC, x: i32, y: i32, w: i32, h: i32, color: u32) {
    unsafe {
        let brush = win::CreateSolidBrush(color);
        let rc = RECT {
            left: x,
            top: y,
            right: x + w,
            bottom: y + h,
        };
        win::FillRect(hdc, &rc, brush);
        win::DeleteObject(brush);
    }
}

fn draw_text(
    hdc: HDC,
    text: &str,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    color: u32,
    font: HFONT,
    format: u32,
) {
    let wt = win::wide(text);
    unsafe {
        win::SelectObject(hdc, font);
        win::SetBkMode(hdc, win::TRANSPARENT);
        win::SetTextColor(hdc, color);
        let mut rc = RECT {
            left: x,
            top: y,
            right: x + w,
            bottom: y + h,
        };
        win::DrawTextW(hdc, wt.as_ptr(), -1, &mut rc, format | win::DT_NOPREFIX);
    }
}

fn round_rect(hdc: HDC, x: i32, y: i32, w: i32, h: i32, r: i32, fill: u32, border: u32) {
    unsafe {
        let brush = win::CreateSolidBrush(fill);
        let pen = win::CreatePen(0, 1, if border == 0 { fill } else { border });
        let ob = win::SelectObject(hdc, brush);
        let op = win::SelectObject(hdc, pen);
        win::RoundRect(hdc, x, y, x + w, y + h, r * 2, r * 2);
        win::SelectObject(hdc, ob);
        win::SelectObject(hdc, op);
        win::DeleteObject(brush);
        win::DeleteObject(pen);
    }
}

fn edit_brush() -> isize {
    *EDIT_BRUSH.get_or_init(|| unsafe { win::CreateSolidBrush(col_input()) })
}

fn paint_buffered<F: FnOnce(HDC)>(hdc: HDC, w: i32, h: i32, draw: F) {
    if w <= 0 || h <= 0 {
        return;
    }
    unsafe {
        let mem = win::CreateCompatibleDC(hdc);
        let bmp = win::CreateCompatibleBitmap(hdc, w, h);
        let old = win::SelectObject(mem, bmp);
        draw(mem);
        win::BitBlt(hdc, 0, 0, w, h, mem, 0, 0, win::SRCCOPY);
        win::SelectObject(mem, old);
        win::DeleteObject(bmp);
        win::DeleteDC(mem);
    }
}

fn make_button(parent: HWND, text: &str, x: i32, y: i32, w: i32, h: i32, id: i32) -> HWND {
    let cls = win::wide("BUTTON");
    let txt = win::wide(text);
    unsafe {
        let hwnd = win::CreateWindowExW(
            0,
            cls.as_ptr(),
            txt.as_ptr(),
            win::WS_CHILD | win::WS_VISIBLE | win::BS_OWNERDRAW | win::WS_TABSTOP,
            x,
            y,
            w,
            h,
            parent,
            id as isize,
            win::GetModuleHandleW(ptr::null()),
            ptr::null_mut(),
        );
        win::SendMessageW(hwnd, win::WM_SETFONT, fonts().button as usize, 1);
        hwnd
    }
}

fn darken(c: u32, d: u32) -> u32 {
    let r = ((c & 0xff) as u32).saturating_sub(d);
    let g = (((c >> 8) & 0xff) as u32).saturating_sub(d);
    let b = (((c >> 16) & 0xff) as u32).saturating_sub(d);
    r | (g << 8) | (b << 16)
}

fn lighten(c: u32, d: u32) -> u32 {
    let r = ((c & 0xff) as u32 + d).min(255);
    let g = (((c >> 8) & 0xff) as u32 + d).min(255);
    let b = (((c >> 16) & 0xff) as u32 + d).min(255);
    r | (g << 8) | (b << 16)
}

fn shade(c: u32) -> u32 {
    let lum = ((c & 0xff) + ((c >> 8) & 0xff) + ((c >> 16) & 0xff)) / 3;
    if lum > 128 {
        darken(c, 16)
    } else {
        lighten(c, 26)
    }
}

fn format_digest(code: &str) -> String {
    let mut out = String::new();
    for (i, ch) in code.chars().enumerate() {
        if i > 0 && i % 4 == 0 {
            out.push(' ');
        }
        out.push(ch);
    }
    out
}

unsafe fn draw_owner_button(dis: &DRAWITEMSTRUCT) {
    let id = dis.CtlID as i32;
    let enabled = win::IsWindowEnabled(dis.hwndItem) != 0;
    let text = win::get_window_text(dis.hwndItem);
    let small = matches!(
        id,
        1003 | 1004 | 1006 | 2001 | 2002 | 4001 | 4002 | 4003 | 4004 | 4005 | 4006
    );
    let danger_text = text == "关闭协助" || text == "取消连接";
    let (mut bg, mut border, fg) = if !enabled {
        (col_disabled(), col_disabled(), col_muted())
    } else if id == 4001 {
        (col_card(), col_border(), col_danger())
    } else if danger_text || id == 2002 {
        (col_danger_bg(), col_danger_border(), col_danger())
    } else if matches!(id, 1001 | 1005 | 3003 | 4002 | 5102) {
        (col_primary(), col_primary(), col_on_primary())
    } else if matches!(id, 1002 | 3002 | 2001) {
        (col_secondary(), col_secondary(), col_text())
    } else if id == 3001 {
        (col_card(), col_border(), col_sub())
    } else if id == 1006 {
        (col_bg(), col_border(), col_sub())
    } else if matches!(id, 1003 | 1004) {
        (col_card2(), col_card2(), col_text())
    } else {
        (col_secondary(), col_border(), col_text())
    };
    if enabled && dis.itemState & win::ODS_SELECTED != 0 {
        let old = bg;
        bg = shade(bg);
        if border == old {
            border = bg;
        }
    }
    let rc = dis.rcItem;
    round_rect(
        dis.hDC,
        rc.left,
        rc.top,
        rc.right - rc.left,
        rc.bottom - rc.top,
        8,
        bg,
        border,
    );
    let wt = win::wide(&text);
    win::SelectObject(
        dis.hDC,
        if small {
            fonts().button_small
        } else {
            fonts().button
        },
    );
    win::SetBkMode(dis.hDC, win::TRANSPARENT);
    win::SetTextColor(dis.hDC, fg);
    let mut trc = rc;
    win::DrawTextW(
        dis.hDC,
        wt.as_ptr(),
        -1,
        &mut trc,
        win::DT_CENTER | win::DT_VCENTER | win::DT_SINGLELINE | win::DT_NOPREFIX,
    );
}

fn make_edit(parent: HWND, x: i32, y: i32, w: i32, h: i32, password: bool) -> HWND {
    let cls = win::wide("EDIT");
    let empty = win::wide("");
    let mut style = win::WS_CHILD | win::WS_VISIBLE | win::ES_AUTOHSCROLL;
    if password {
        style |= win::ES_PASSWORD;
    }
    unsafe {
        let hwnd = win::CreateWindowExW(
            0,
            cls.as_ptr(),
            empty.as_ptr(),
            style,
            x,
            y,
            w,
            h,
            parent,
            0,
            win::GetModuleHandleW(ptr::null()),
            ptr::null_mut(),
        );
        win::SendMessageW(hwnd, win::WM_SETFONT, fonts().edit as usize, 1);
        win::SendMessageW(hwnd, 0x00D3, 3, 2 | (2 << 16));
        hwnd
    }
}

const STRIP_W: i32 = 792;
const STRIP_H: i32 = 52;

// Custom messages delivered to the main window so file dialogs and commands run
// outside `Home`'s RefCell borrow (common dialogs pump messages recursively).
pub(crate) const WM_FILE_PICK: UINT = WM_APP + 30;
pub(crate) const WM_FILE_CMD: UINT = WM_APP + 31;
const FILE_PICK_FILES: WPARAM = 0;
const FILE_PICK_FOLDER: WPARAM = 1;
const FILE_PICK_PEER: WPARAM = 2;
const FILE_CMD_CANCEL: WPARAM = 0;
const FILE_CMD_OPEN_DIR: WPARAM = 1;
const FILE_CMD_REQUEST: WPARAM = 2;

struct StripState {
    home: HWND,
    base_title: String,
    status: String,
    progress: Option<f32>,
    busy: bool,
    recv_dir: bool,
    btn_file: HWND,
    btn_folder: HWND,
    btn_request: HWND,
    btn_cancel: HWND,
    drag: std::cell::Cell<Option<(i32, i32)>>,
}

fn dropped_paths(hdrop: isize) -> Vec<std::path::PathBuf> {
    let mut paths = Vec::new();
    unsafe {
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
    }
    paths
}

const WDA_EXCLUDEFROMCAPTURE: DWORD = 0x11;
const WM_CLEAR_REMOTE_CLICK: UINT = WM_APP + 21;
extern "system" {
    fn SetWindowDisplayAffinity(hwnd: HWND, affinity: DWORD) -> BOOL;
    fn SendMessageTimeoutW(
        hwnd: HWND,
        msg: UINT,
        w: WPARAM,
        l: LPARAM,
        flags: UINT,
        ms: UINT,
        result: *mut usize,
    ) -> LRESULT;
    fn GetCapture() -> HWND;
    fn DwmFlush() -> i32;
}

// Capture exclusion does not exclude a window from Win32 mouse hit testing.
// Keep the local stop control visible and move it only for a remote press
// underneath it. A busy UI or a local drag must never cause a blind click.
pub(crate) fn clear_remote_click(strip: HWND) -> bool {
    if strip == 0 {
        return true; // Local self-test, without a sharing UI.
    }
    unsafe {
        let mut r: RECT = std::mem::zeroed();
        let mut p = POINT { x: 0, y: 0 };
        if GetWindowRect(strip, &mut r) == 0 || GetCursorPos(&mut p) == 0 {
            return false;
        }
        if p.x < r.left || p.x >= r.right || p.y < r.top || p.y >= r.bottom {
            return true;
        }
        let mut moved = 0;
        SendMessageTimeoutW(
            strip,
            WM_CLEAR_REMOTE_CLICK,
            p.y as usize,
            0,
            0x0003,
            100,
            &mut moved,
        ) != 0
            && moved == 1
    }
}

fn format_code(code: &str) -> String {
    if code.len() == 9 {
        format!("{} {} {}", &code[..3], &code[3..6], &code[6..])
    } else {
        code.to_string()
    }
}

fn create_strip(home: HWND, text: &str) -> HWND {
    unsafe {
        let cls = win::wide("DeskLabStrip");
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            style: 0,
            lpfnWndProc: Some(strip_proc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: win::GetModuleHandleW(ptr::null()),
            hIcon: app_icon(48),
            hCursor: win::LoadCursorW(0, 32512usize as *const u16),
            hbrBackground: 0,
            lpszMenuName: ptr::null(),
            lpszClassName: cls.as_ptr(),
            hIconSm: app_icon(20),
        };
        win::RegisterClassExW(&wc);
        let title = win::wide("桌面共享中");
        let (sw, _) = win::screen_size();
        let hwnd = win::CreateWindowExW(
            win::WS_EX_TOPMOST | win::WS_EX_NOACTIVATE,
            cls.as_ptr(),
            title.as_ptr(),
            win::WS_POPUP | win::WS_CLIPCHILDREN,
            (sw - STRIP_W) / 2,
            12,
            STRIP_W,
            STRIP_H,
            0,
            0,
            win::GetModuleHandleW(ptr::null()),
            ptr::null_mut(),
        );
        if hwnd == 0 {
            return 0;
        }
        // Apply to this top-level host window before its first visible frame.
        // Even if unsupported, never hide the local sharing indicator.
        if SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE) == 0 {
            let code = std::io::Error::last_os_error().raw_os_error().unwrap_or(0);
            crate::identity::log_event(
                "host.strip",
                &format!("capture-exclusion-failed win32={code}"),
            );
        }
        win::set_round_region(hwnd, STRIP_W, STRIP_H, 26);
        win::DragAcceptFiles(hwnd, 1);
        let btn_file = make_button(hwnd, "发文件", 342, 8, 66, 36, 4002);
        let btn_folder = make_button(hwnd, "文件夹", 414, 8, 66, 36, 4005);
        let btn_request = make_button(hwnd, "要文件", 486, 8, 66, 36, 4003);
        let btn_cancel = make_button(hwnd, "取消", 558, 8, 52, 36, 4004);
        make_button(hwnd,"解绑断开",698,8,84,36,4006);
        let btn_stop = make_button(hwnd, "立即断开", 616, 8, 76, 36, 4001);
        win::EnableWindow(btn_cancel, 0);
        let state = Box::new(StripState {
            home,
            base_title: text.to_string(),
            status: "拖文件或文件夹到此发送".to_string(),
            progress: None,
            busy: false,
            recv_dir: false,
            btn_file,
            btn_folder,
            btn_request,
            btn_cancel,
            drag: std::cell::Cell::new(None),
        });
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, Box::into_raw(state) as isize);
        if btn_file == 0 || btn_stop == 0 || win::SetWindowPos(
            hwnd,
            win::HWND_TOPMOST,
            0,
            0,
            0,
            0,
            win::SWP_NOMOVE | win::SWP_NOSIZE | win::SWP_SHOWWINDOW | win::SWP_NOACTIVATE,
        ) == 0 || IsWindowVisible(hwnd) == 0 {
            DestroyWindow(hwnd);
            return 0;
        }
        hwnd
    }
}

fn update_strip_file(strip: HWND, ev: &crate::file_transfer::FileEvent) {
    use crate::file_transfer::{format_size, Direction, FileEvent};
    if strip == 0 {
        return;
    }
    unsafe {
        if IsWindow(strip) == 0 {
            return;
        }
        let p = GetWindowLongPtrW(strip, GWLP_USERDATA) as *mut StripState;
        if p.is_null() {
            return;
        }
        let st = &mut *p;
        match ev {
            FileEvent::Status { text, busy } => {
                st.busy = *busy;
                st.status = text.clone();
                if !busy {
                    st.progress = None;
                }
            }
            FileEvent::Progress {
                direction,
                done_bytes,
                total_bytes,
                files_done,
                files_total,
            } => {
                st.busy = true;
                st.recv_dir = *direction == Direction::Receive;
                st.progress = if *total_bytes > 0 {
                    Some((*done_bytes as f32 / *total_bytes as f32).clamp(0.0, 1.0))
                } else {
                    Some(1.0)
                };
                let pct = st.progress.unwrap_or(0.0) * 100.0;
                st.status = format!(
                    "{:.0}%  {} / {}  (第 {}/{} 个)",
                    pct,
                    format_size(*done_bytes),
                    format_size(*total_bytes),
                    (*files_done).min(*files_total),
                    files_total
                );
            }
            FileEvent::Finished { direction, ok, text, .. } => {
                st.recv_dir = *direction == Direction::Receive;
                st.busy = false;
                st.progress = None;
                st.status = if *ok {
                    format!("已完成：{}", short_file_text(text))
                } else {
                    short_file_text(text)
                };
            }
            FileEvent::PeerRequestedFiles => {
                st.status = "对方请求接收文件，正在等待你选择…".to_string();
            }
        }
        let can_start = if st.busy { 0 } else { 1 };
        win::EnableWindow(st.btn_file, can_start);
        win::EnableWindow(st.btn_folder, can_start);
        win::EnableWindow(st.btn_request, can_start);
        win::EnableWindow(st.btn_cancel, if st.busy { 1 } else { 0 });
        win::InvalidateRect(strip, ptr::null(), 0);
    }
}

fn short_file_text(text: &str) -> String {
    // Keep long directory paths from crowding out the strip buttons.
    const MAX_CHARS: usize = 26;
    if text.chars().count() > MAX_CHARS {
        let head: String = text.chars().take(MAX_CHARS).collect();
        format!("{head}…")
    } else {
        text.to_string()
    }
}

unsafe extern "system" fn strip_proc(
    hwnd: HWND,
    msg: UINT,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let p = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut StripState;
    if p.is_null() {
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }
    if msg == WM_NCDESTROY {
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
        drop(Box::from_raw(p));
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }
    let st = &*p;
    match msg {
        WM_CLEAR_REMOTE_CLICK => {
            if GetCapture() != 0 || st.drag.get().is_some() {
                return 0;
            }
            let (w,h) = win::screen_size();
            let y = if (wparam as i32) < h / 2 { h - 64 } else { 12 };
            if h < 130 { return 0; }
            SetWindowPos(hwnd, HWND_TOPMOST, (w-STRIP_W).max(0)/2, y, 0, 0, SWP_NOSIZE | SWP_NOACTIVATE) as isize
        }
        win::WM_ERASEBKGND => 1,
        win::WM_PAINT => {
            let mut ps: PAINTSTRUCT = std::mem::zeroed();
            let hdc = win::BeginPaint(hwnd, &mut ps);
            paint_buffered(hdc, STRIP_W, STRIP_H, |hdc| {
                fill_rect(hdc, 0, 0, STRIP_W, STRIP_H, col_card());
                round_rect(hdc, 0, 0, STRIP_W, STRIP_H, 26, col_card(), col_border());
                round_rect(
                    hdc,
                    18,
                    22,
                    8,
                    8,
                    4,
                    if st.busy { col_primary() } else { col_accent() },
                    0,
                );
                let title = if st.busy {
                    if st.recv_dir { "正在接收文件" } else { "正在发送文件" }
                } else {
                    st.base_title.as_str()
                };
                draw_text(
                    hdc,
                    title,
                    36,
                    5,
                    296,
                    20,
                    col_text(),
                    fonts().small_bold,
                    win::DT_LEFT | win::DT_VCENTER | win::DT_SINGLELINE | win::DT_END_ELLIPSIS,
                );
                draw_text(
                    hdc,
                    &st.status,
                    36,
                    24,
                    296,
                    18,
                    if st.busy { col_accent_text() } else { col_sub() },
                    fonts().small,
                    win::DT_LEFT | win::DT_VCENTER | win::DT_SINGLELINE | win::DT_END_ELLIPSIS,
                );
                if let Some(frac) = st.progress {
                    round_rect(hdc, 36, 44, 294, 3, 1, col_border_soft(), 0);
                    let fw = (294.0 * frac) as i32;
                    if fw > 0 {
                        round_rect(hdc, 36, 44, fw.max(2), 3, 1, col_primary(), 0);
                    }
                }
            });
            win::EndPaint(hwnd, &ps);
            0
        }
        win::WM_DRAWITEM => {
            let dis = &*(lparam as *const DRAWITEMSTRUCT);
            draw_owner_button(dis);
            1
        }
        win::WM_COMMAND => {
            match wparam & 0xffff {
                4006 => {win::PostMessageW(st.home,win::WM_COMMAND,1003,0);}
                4001 => {
                    win::PostMessageW(st.home, win::WM_COMMAND, 1001, 0);
                }
                4002 => {
                    win::PostMessageW(st.home, WM_FILE_PICK, FILE_PICK_FILES, 0);
                }
                4005 => {
                    win::PostMessageW(st.home, WM_FILE_PICK, FILE_PICK_FOLDER, 0);
                }
                4003 => {
                    win::PostMessageW(st.home, WM_FILE_CMD, FILE_CMD_REQUEST, 0);
                }
                4004 => {
                    win::PostMessageW(st.home, WM_FILE_CMD, FILE_CMD_CANCEL, 0);
                }
                _ => {}
            }
            0
        }
        win::WM_DROPFILES => {
            let paths = dropped_paths(wparam as isize);
            if !paths.is_empty() {
                crate::file_transfer::send_active(paths);
            }
            0
        }
        win::WM_CLOSE => {
            win::PostMessageW(st.home, win::WM_COMMAND, 1001, 0);
            0
        }
        win::WM_LBUTTONDOWN => {
            let mut pt = POINT { x: 0, y: 0 };
            win::GetCursorPos(&mut pt);
            let mut rc = RECT {
                left: 0,
                top: 0,
                right: 0,
                bottom: 0,
            };
            win::GetWindowRect(hwnd, &mut rc);
            st.drag.set(Some((pt.x - rc.left, pt.y - rc.top)));
            win::SetCapture(hwnd);
            0
        }
        win::WM_MOUSEMOVE => {
            if let Some((dx,dy)) = st.drag.get() {
                let mut pt = POINT { x: 0, y: 0 };
                win::GetCursorPos(&mut pt);
                let (w,h) = win::screen_size();
                win::MoveWindow(hwnd, (pt.x - dx).clamp(0,(w-STRIP_W).max(0)), (pt.y - dy).clamp(0,(h-STRIP_H).max(0)), STRIP_W, STRIP_H, 1);
            }
            0
        }
        win::WM_LBUTTONUP | 0x0215 /* WM_CAPTURECHANGED */ => {
            st.drag.set(None);
            if GetCapture() == hwnd {
                win::ReleaseCapture();
            }
            0
        }
        _ => win::DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

pub fn ask_grant(origin: &str, digest: &str, screens:&mut Vec<session::screens::Screen>) -> u8 {
    let deadline = win::tick() + win::freq() * 32;
    let extra=28*((screens.len() as i32+1)/2);
    let state = Box::new(PromptState {
        extra, boxes:Vec::new(), selected:0,
        origin: origin.to_string(),
        digest: digest.to_string(),
        result: GRANT_REJECT,
        hwnd: 0,
        deadline,
    });
    let ptr = Box::into_raw(state);
    unsafe {
        let cls = win::wide("DeskLabPrompt");
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            style: 0,
            lpfnWndProc: Some(prompt_proc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: win::GetModuleHandleW(ptr::null()),
            hIcon: app_icon(48),
            hCursor: win::LoadCursorW(0, 32512usize as *const u16),
            hbrBackground: 0,
            lpszMenuName: ptr::null(),
            lpszClassName: cls.as_ptr(),
            hIconSm: app_icon(20),
        };
        win::RegisterClassExW(&wc);
        let title = win::wide("有人申请远程协助");
        let style = win::WS_OVERLAPPED | win::WS_CAPTION | win::WS_SYSMENU | win::WS_CLIPCHILDREN;
        let mut rc = RECT {
            left: 0,
            top: 0,
            right: 460,
            bottom: 334+extra,
        };
        win::AdjustWindowRect(&mut rc, style, 0);
        let w = rc.right - rc.left;
        let h = rc.bottom - rc.top;
        let (sw, sh) = win::screen_size();
        let hwnd = win::CreateWindowExW(
            win::WS_EX_TOPMOST,
            cls.as_ptr(),
            title.as_ptr(),
            style,
            (sw - w) / 2,
            (sh - h) / 2,
            w,
            h,
            0,
            0,
            win::GetModuleHandleW(ptr::null()),
            ptr as *mut c_void,
        );
        if hwnd == 0 {
            drop(Box::from_raw(ptr));
            return GRANT_REJECT;
        }
        win::light_title(hwnd);
        let st = &mut *ptr;
        st.hwnd = hwnd;
        for (index,display) in screens.iter().enumerate(){
            let i=index as i32;
            let child=win::CreateWindowExW(0,win::wide("BUTTON").as_ptr(),win::wide(&display.title()).as_ptr(),
                win::WS_CHILD|win::WS_VISIBLE|win::WS_TABSTOP|3,
                24+(i%2)*208,218+28*(i/2),204,26,hwnd,3100+i as isize,
                win::GetModuleHandleW(ptr::null()),ptr::null_mut());
            win::SendMessageW(child,win::WM_SETFONT,fonts().normal as usize,1);
            win::SendMessageW(child,0xf1,usize::from(display.number==1),0);
            st.boxes.push(child);
        }
        make_button(hwnd, "拒绝", 24, 228+extra, 132, 36, 3001);
        make_button(hwnd, "仅查看", 164, 228+extra, 132, 36, 3002);
        make_button(hwnd, "允许控制", 304, 228+extra, 132, 36, 3003);
        win::SetTimer(hwnd, 1, 32000, ptr::null_mut());
        win::SetTimer(hwnd, 2, 200, ptr::null_mut());
        win::ShowWindow(hwnd, win::SW_SHOW);
        win::SetForegroundWindow(hwnd);
        let mut msg: MSG = std::mem::zeroed();
        while win::GetMessageW(&mut msg, 0, 0, 0) > 0 {
            win::TranslateMessage(&msg);
            win::DispatchMessageW(&msg);
        }
        let done=Box::from_raw(ptr);
        session::screens::select(screens,done.selected);
        done.result
    }
}

struct PromptState {
    extra:i32, boxes:Vec<HWND>,selected:u32,
    origin: String,
    digest: String,
    result: u8,
    hwnd: HWND,
    deadline: i64,
}

unsafe extern "system" fn prompt_proc(
    hwnd: HWND,
    msg: UINT,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        win::WM_CREATE => {
            win::SetWindowLongPtrW(hwnd, win::GWLP_USERDATA, win::create_param(lparam));
            0
        }
        win::WM_ERASEBKGND => 1,
        win::WM_PAINT => {
            let st = &*(win::GetWindowLongPtrW(hwnd, win::GWLP_USERDATA) as *const PromptState);
            let mut ps: PAINTSTRUCT = std::mem::zeroed();
            let hdc = win::BeginPaint(hwnd, &mut ps);
            let mut rc = RECT {
                left: 0,
                top: 0,
                right: 0,
                bottom: 0,
            };
            win::GetClientRect(hwnd, &mut rc);
            paint_buffered(hdc, rc.right, rc.bottom, |hdc| {
                fill_rect(hdc, 0, 0, rc.right, rc.bottom, col_card());
                DrawIconEx(hdc, 24, 18, app_icon(48), 48, 48, 0, 0, 3);
                draw_text(
                    hdc,
                    "阿斗远程",
                    83,
                    20,
                    300,
                    44,
                    col_text(),
                    fonts().brand,
                    win::DT_LEFT | win::DT_VCENTER | win::DT_SINGLELINE,
                );
                draw_text(
                    hdc,
                    "允许对方控制这台电脑？",
                    24,
                    76,
                    412,
                    24,
                    col_text(),
                    fonts().heading,
                    win::DT_LEFT | win::DT_VCENTER | win::DT_SINGLELINE,
                );
                draw_text(
                    hdc,
                    &format!("请求来自 {}", st.origin),
                    24,
                    104,
                    412,
                    20,
                    col_sub(),
                    fonts().normal,
                    win::DT_LEFT | win::DT_VCENTER | win::DT_SINGLELINE,
                );
                round_rect(hdc, 24, 136, 248, 28, 8, col_card2(), 0);
                draw_text(
                    hdc,
                    "核对码",
                    36,
                    136,
                    44,
                    28,
                    col_sub(),
                    fonts().small,
                    win::DT_LEFT | win::DT_VCENTER | win::DT_SINGLELINE,
                );
                let digest_txt = format_digest(st.digest.get(14..26).unwrap_or("—"));
                draw_text(
                    hdc,
                    &digest_txt,
                    82,
                    136,
                    180,
                    28,
                    col_text(),
                    fonts().code_small,
                    win::DT_LEFT | win::DT_VCENTER | win::DT_SINGLELINE,
                );
                draw_text(hdc, "同意后自动绑定，下次开启共享时可按所选权限重连。可在管理绑定设备中解除。", 24, 176, 412, 40, col_sub(), fonts().small, win::DT_LEFT | win::DT_WORDBREAK);
                let remain = (st.deadline - win::tick()) as f64 / win::freq() as f64;
                let frac = (remain / 32.0).clamp(0.0, 1.0);
                round_rect(
                    hdc,
                    24,
                    286+st.extra,
                    412,
                    2,
                    1,
                    col_border_soft(),
                    col_border_soft(),
                );
                let fw = (412.0 * frac) as i32;
                if fw > 0 {
                    round_rect(hdc, 24, 286+st.extra, fw.max(2), 2, 1, col_muted(), col_muted());
                }
                draw_text(
                    hdc,
                    &format!("{} 秒后自动拒绝", remain.ceil().max(0.0) as i32),
                    24,
                    294+st.extra,
                    412,
                    18,
                    col_sub(),
                    fonts().small,
                    win::DT_LEFT | win::DT_VCENTER | win::DT_SINGLELINE,
                );
            });
            win::EndPaint(hwnd, &ps);
            0
        }
        win::WM_DRAWITEM => {
            let dis = &*(lparam as *const DRAWITEMSTRUCT);
            draw_owner_button(dis);
            1
        }
        win::WM_COMMAND => {
            let id = (wparam & 0xFFFF) as i32;
            let st = &mut *(win::GetWindowLongPtrW(hwnd, win::GWLP_USERDATA) as *mut PromptState);
            match id {
                3001 => st.result = GRANT_REJECT,
                3002 => st.result = GRANT_WATCH,
                3003 => st.result = GRANT_CONTROL,
                _ => return 0,
            }
            st.selected=0;
            for (i,&b) in st.boxes.iter().enumerate(){
                if win::SendMessageW(b,0xf0,0,0)==1 {st.selected|=1<<i}
            }
            if st.result!=GRANT_REJECT && st.selected==0 {
                st.result=GRANT_REJECT;
                win::SetWindowTextW(hwnd,win::wide("请至少勾选一块屏幕").as_ptr());
                return 0;
            }
            win::DestroyWindow(hwnd);
            0
        }
        win::WM_TIMER => {
            if wparam == 2 {
                win::InvalidateRect(hwnd, ptr::null(), 0);
                return 0;
            }
            let st = &mut *(win::GetWindowLongPtrW(hwnd, win::GWLP_USERDATA) as *mut PromptState);
            st.result = GRANT_REJECT;
            win::DestroyWindow(hwnd);
            0
        }
        win::WM_CLOSE => {
            let st = &mut *(win::GetWindowLongPtrW(hwnd, win::GWLP_USERDATA) as *mut PromptState);
            st.result = GRANT_REJECT;
            win::DestroyWindow(hwnd);
            0
        }
        win::WM_DESTROY => {
            win::KillTimer(hwnd, 1);
            win::KillTimer(hwnd, 2);
            let p = win::GetWindowLongPtrW(hwnd, win::GWLP_USERDATA) as *mut PromptState;
            if !p.is_null() {
                win::SetWindowLongPtrW(hwnd, win::GWLP_USERDATA, 0);
                // Do not free here: ask_grant reads result after loop.
            }
            win::PostQuitMessage(0);
            0
        }
        _ => win::DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

// ---------------- Incoming file offer prompt ----------------
// Runs in its own thread and Win32 message loop. It is never a child of the main
// window, never blocks the file bridge thread, and is excluded from screen
// capture so a remote controller cannot click its own offer's consent dialog.

const FILE_PROMPT_SECS: i64 = 120;

struct FilePromptState {
    id: u64,
    handle: crate::file_transfer::FileHandle,
    items: Vec<(String, u64)>,
    total: u64,
    save_root: std::path::PathBuf,
    deadline: i64,
    hard_deadline: i64,
    decided: bool,
}

pub(crate) fn show_file_offer(
    offer: crate::file_transfer::IncomingOffer,
    handle: crate::file_transfer::FileHandle,
) {
    let _ = std::thread::Builder::new()
        .name("file-prompt".into())
        .spawn(move || unsafe { run_file_prompt(offer, handle) });
}

unsafe fn run_file_prompt(
    offer: crate::file_transfer::IncomingOffer,
    handle: crate::file_transfer::FileHandle,
) {
    init_fonts();
    let cls = win::wide("DeskLabFilePrompt");
    let wc = WNDCLASSEXW {
        cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
        style: 0,
        lpfnWndProc: Some(file_prompt_proc),
        cbClsExtra: 0,
        cbWndExtra: 0,
        hInstance: win::GetModuleHandleW(ptr::null()),
        hIcon: app_icon(48),
        hCursor: win::LoadCursorW(0, 32512usize as *const u16),
        hbrBackground: 0,
        lpszMenuName: ptr::null(),
        lpszClassName: cls.as_ptr(),
        hIconSm: app_icon(20),
    };
    win::RegisterClassExW(&wc);
    let style = win::WS_OVERLAPPED | win::WS_CAPTION | win::WS_SYSMENU | win::WS_CLIPCHILDREN;
    let mut rc = RECT {
        left: 0,
        top: 0,
        right: 480,
        bottom: 448,
    };
    win::AdjustWindowRect(&mut rc, style, 0);
    let w = rc.right - rc.left;
    let h = rc.bottom - rc.top;
    let (sw, sh) = win::screen_size();
    let now = win::tick();
    let freq = win::freq();
    let state = Box::new(FilePromptState {
        id: offer.transfer_id,
        handle: handle.clone(),
        items: offer.files,
        total: offer.total_size,
        save_root: offer.save_root,
        deadline: now + FILE_PROMPT_SECS * freq,
        hard_deadline: now + (FILE_PROMPT_SECS + 4) * freq,
        decided: false,
    });
    let ptr = Box::into_raw(state);
    let title = win::wide(&offer.peer.map(|peer|format!("收到来自 {} 的文件 - 阿斗远程",format_code(&peer))).unwrap_or_else(||"收到文件传输请求 - 阿斗远程".into()));
    let hwnd = win::CreateWindowExW(
        win::WS_EX_TOPMOST,
        cls.as_ptr(),
        title.as_ptr(),
        style,
        ((sw - w) / 2).max(0),
        ((sh - h) / 2).max(0),
        w,
        h,
        0,
        0,
        win::GetModuleHandleW(ptr::null()),
        ptr as *mut c_void,
    );
    if hwnd == 0 {
        drop(Box::from_raw(ptr));
        return;
    }
    win::light_title(hwnd);
    let _ = SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE);
    make_button(hwnd, "拒绝", 228, 398, 108, 36, 5101);
    make_button(hwnd, "接收并保存", 348, 398, 108, 36, 5102);
    if !handle.attach_prompt(offer.transfer_id, hwnd) {
        // Offer was cancelled or timed out before this window was ready.
        win::SetWindowLongPtrW(hwnd, win::GWLP_USERDATA, 0);
        DestroyWindow(hwnd);
        drop(Box::from_raw(ptr));
        return;
    }
    win::SetTimer(hwnd, 1, 250, ptr::null_mut());
    ShowWindow(hwnd, win::SW_SHOW);
    win::SetForegroundWindow(hwnd);
    let mut msg: MSG = std::mem::zeroed();
    while win::GetMessageW(&mut msg, 0, 0, 0) > 0 {
        win::TranslateMessage(&msg);
        win::DispatchMessageW(&msg);
    }
    handle.detach_prompt(offer.transfer_id, hwnd);
    drop(Box::from_raw(ptr));
}

unsafe fn close_file_prompt(hwnd: HWND, accept: bool) {
    let p = win::GetWindowLongPtrW(hwnd, win::GWLP_USERDATA) as *mut FilePromptState;
    if !p.is_null() {
        let st = &mut *p;
        if !st.decided {
            st.decided = true;
            st.handle.respond(st.id, accept);
        }
    }
    win::DestroyWindow(hwnd);
}

unsafe extern "system" fn file_prompt_proc(
    hwnd: HWND,
    msg: UINT,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        win::WM_CREATE => {
            win::SetWindowLongPtrW(hwnd, win::GWLP_USERDATA, win::create_param(lparam));
            0
        }
        win::WM_ERASEBKGND => 1,
        win::WM_PAINT => {
            let p = win::GetWindowLongPtrW(hwnd, win::GWLP_USERDATA) as *const FilePromptState;
            let mut ps: PAINTSTRUCT = std::mem::zeroed();
            let hdc = win::BeginPaint(hwnd, &mut ps);
            if !p.is_null() {
                let st = &*p;
                paint_buffered(hdc, 480, 448, |hdc| {
                    use crate::file_transfer::format_size;
                    fill_rect(hdc, 0, 0, 480, 448, col_card());
                    DrawIconEx(hdc, 24, 16, app_icon(48), 42, 42, 0, 0, 3);
                    draw_text(
                        hdc,
                        "阿斗远程",
                        76,
                        16,
                        300,
                        42,
                        col_text(),
                        fonts().brand,
                        win::DT_LEFT | win::DT_VCENTER | win::DT_SINGLELINE,
                    );
                    draw_text(
                        hdc,
                        "对方想向你发送文件",
                        24,
                        68,
                        432,
                        26,
                        col_text(),
                        fonts().heading,
                        win::DT_LEFT | win::DT_VCENTER | win::DT_SINGLELINE,
                    );
                    draw_text(
                        hdc,
                        &format!(
                            "共 {} 个文件，总大小 {}",
                            st.items.len(),
                            format_size(st.total)
                        ),
                        24,
                        98,
                        432,
                        20,
                        col_sub(),
                        fonts().normal,
                        win::DT_LEFT | win::DT_VCENTER | win::DT_SINGLELINE,
                    );
                    round_rect(hdc, 24, 126, 432, 152, 10, col_card2(), col_border_soft());
                    let shown = st.items.len().min(5);
                    for (i, (rel, size)) in st.items.iter().take(shown).enumerate() {
                        let row_y = 133 + i as i32 * 28;
                        draw_text(
                            hdc,
                            rel,
                            36,
                            row_y,
                            314,
                            26,
                            col_text(),
                            fonts().small,
                            win::DT_LEFT | win::DT_VCENTER | win::DT_SINGLELINE | win::DT_END_ELLIPSIS,
                        );
                        draw_text(
                            hdc,
                            &format_size(*size),
                            352,
                            row_y,
                            92,
                            26,
                            col_sub(),
                            fonts().small,
                            win::DT_RIGHT | win::DT_VCENTER | win::DT_SINGLELINE,
                        );
                    }
                    if st.items.len() > shown {
                        draw_text(
                            hdc,
                            &format!("… 其余 {} 个文件将在接收后一并保存", st.items.len() - shown),
                            36,
                            133 + shown as i32 * 28,
                            408,
                            24,
                            col_sub(),
                            fonts().small,
                            win::DT_LEFT | win::DT_VCENTER | win::DT_SINGLELINE,
                        );
                    }
                    draw_text(
                        hdc,
                        &format!("保存位置：{}", st.save_root.display()),
                        24,
                        286,
                        432,
                        20,
                        col_text(),
                        fonts().small,
                        win::DT_LEFT | win::DT_VCENTER | win::DT_SINGLELINE | win::DT_END_ELLIPSIS,
                    );
                    draw_text(
                        hdc,
                        "确认后会在该目录下新建独立文件夹保存。传输完成自动校验完整性，不影响远程画面和操作。",
                        24,
                        310,
                        432,
                        40,
                        col_sub(),
                        fonts().small,
                        win::DT_LEFT | win::DT_WORDBREAK,
                    );
                    let remain = ((st.deadline - win::tick()) as f64 / win::freq() as f64).max(0.0);
                    let frac = (remain / FILE_PROMPT_SECS as f64).clamp(0.0, 1.0);
                    round_rect(hdc, 24, 362, 432, 3, 1, col_border_soft(), 0);
                    let fw = (432.0 * frac) as i32;
                    if fw > 0 {
                        round_rect(hdc, 24, 362, fw.max(2), 3, 1, col_muted(), 0);
                    }
                    draw_text(
                        hdc,
                        &format!("{} 秒后自动拒绝", remain.ceil() as i32),
                        24,
                        370,
                        432,
                        20,
                        col_sub(),
                        fonts().small,
                        win::DT_LEFT | win::DT_VCENTER | win::DT_SINGLELINE,
                    );
                });
            }
            win::EndPaint(hwnd, &ps);
            0
        }
        win::WM_DRAWITEM => {
            let dis = &*(lparam as *const DRAWITEMSTRUCT);
            draw_owner_button(dis);
            1
        }
        win::WM_COMMAND => {
            match wparam & 0xffff {
                5101 => close_file_prompt(hwnd, false),
                5102 => close_file_prompt(hwnd, true),
                _ => return 0,
            }
            0
        }
        win::WM_TIMER => {
            let p = win::GetWindowLongPtrW(hwnd, win::GWLP_USERDATA) as *const FilePromptState;
            if !p.is_null() {
                let now = win::tick();
                if now >= (*p).hard_deadline {
                    close_file_prompt(hwnd, false);
                    return 0;
                }
            }
            win::InvalidateRect(hwnd, ptr::null(), 0);
            0
        }
        win::WM_CLOSE => {
            close_file_prompt(hwnd, false);
            0
        }
        win::WM_DESTROY => {
            win::KillTimer(hwnd, 1);
            let p = win::GetWindowLongPtrW(hwnd, win::GWLP_USERDATA) as *mut FilePromptState;
            if !p.is_null() {
                let st = &mut *p;
                if !st.decided {
                    st.decided = true;
                    st.handle.respond(st.id, false);
                }
                st.handle.detach_prompt(st.id, hwnd);
            }
            win::PostQuitMessage(0);
            0
        }
        _ => win::DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}
