#![allow(dead_code)]
use std::ffi::c_void;
use std::ptr;

pub type HWND = isize;
pub type HINSTANCE = isize;
pub type WPARAM = usize;
pub type LPARAM = isize;
pub type LRESULT = isize;
pub type UINT = u32;
pub type DWORD = u32;
pub type BOOL = i32;
pub type HBRUSH = isize;
pub type HFONT = isize;
pub type HDC = isize;
pub type HMENU = isize;
pub type HICON = isize;
pub type HCURSOR = isize;
pub type HGDIOBJ = isize;
pub type HGLOBAL = isize;

pub type WNDPROC = unsafe extern "system" fn(HWND, UINT, WPARAM, LPARAM) -> LRESULT;

pub const WM_CREATE: UINT = 0x0001;
pub const WM_DESTROY: UINT = 0x0002;
pub const WM_SIZE: UINT = 0x0005;
pub const WM_PAINT: UINT = 0x000F;
pub const WM_CLOSE: UINT = 0x0010;
pub const WM_QUIT: UINT = 0x0012;
pub const WM_ERASEBKGND: UINT = 0x0014;
pub const WM_DRAWITEM: UINT = 0x002B;
pub const WM_SETFONT: UINT = 0x0030;
pub const WM_SETICON: UINT = 0x0080;
pub const WM_KEYDOWN: UINT = 0x0100;
pub const WM_KEYUP: UINT = 0x0101;
pub const WM_CHAR: UINT = 0x0102;
pub const WM_SYSKEYDOWN: UINT = 0x0104;
pub const WM_SYSKEYUP: UINT = 0x0105;
pub const WM_SYSCHAR: UINT = 0x0106;
pub const WM_UNICHAR: UINT = 0x0109;
pub const WM_IME_CHAR: UINT = 0x0286;
pub const WM_MOUSEMOVE: UINT = 0x0200;
pub const WM_LBUTTONDOWN: UINT = 0x0201;
pub const WM_LBUTTONUP: UINT = 0x0202;
pub const WM_RBUTTONDOWN: UINT = 0x0204;
pub const WM_RBUTTONUP: UINT = 0x0205;
pub const WM_MBUTTONDOWN: UINT = 0x0207;
pub const WM_MBUTTONUP: UINT = 0x0208;
pub const WM_MOUSEWHEEL: UINT = 0x020A;
pub const WM_XBUTTONDOWN: UINT = 0x020B;
pub const WM_XBUTTONUP: UINT = 0x020C;
pub const WM_DROPFILES: UINT = 0x0233;
pub const WM_HOTKEY: UINT = 0x0312;
pub const WM_CLIPBOARDUPDATE: UINT = 0x031D;
pub const WM_CTLCOLOREDIT: UINT = 0x0133;
pub const WM_CTLCOLORSTATIC: UINT = 0x0138;
pub const WM_COMMAND: UINT = 0x0111;
pub const WM_TIMER: UINT = 0x0113;
pub const WM_ACTIVATE: UINT = 0x0006;
pub const WM_SETFOCUS: UINT = 0x0007;
pub const WM_KILLFOCUS: UINT = 0x0008;
pub const WM_MOVE: UINT = 0x0003;
pub const WM_SHOWWINDOW: UINT = 0x0018;
pub const WM_APP: UINT = 0x8000;
pub const WM_APP1: UINT = WM_APP + 1;
pub const WM_APP2: UINT = WM_APP + 2;
pub const WM_APP3: UINT = WM_APP + 3;
pub const WM_APP4: UINT = WM_APP + 4;
pub const WM_APP5: UINT = WM_APP + 5;
pub const WM_APP6: UINT = WM_APP + 6;
pub const WM_APP7: UINT = WM_APP + 7;
pub const WM_NCDESTROY: UINT = 0x0082;

pub const WS_OVERLAPPEDWINDOW: u32 = 0x00CF0000;
pub const WS_POPUP: u32 = 0x80000000;
pub const WS_VISIBLE: u32 = 0x10000000;
pub const WS_CHILD: u32 = 0x40000000;
pub const WS_TABSTOP: u32 = 0x00010000;
pub const WS_CLIPCHILDREN: u32 = 0x02000000;
pub const WS_CLIPSIBLINGS: u32 = 0x04000000;
pub const WS_BORDER: u32 = 0x00800000;
pub const WS_CAPTION: u32 = 0x00C00000;
pub const WS_SYSMENU: u32 = 0x00080000;
pub const WS_MINIMIZEBOX: u32 = 0x00020000;
pub const WS_MAXIMIZEBOX: u32 = 0x00010000;
pub const WS_EX_TOPMOST: u32 = 0x00000008;
pub const WS_EX_NOACTIVATE: u32 = 0x08000000;
pub const WS_EX_APPWINDOW: u32 = 0x00040000;

pub const SW_SHOW: i32 = 5;
pub const SW_HIDE: i32 = 0;
pub const SW_SHOWNOACTIVATE: i32 = 4;
pub const SW_RESTORE: i32 = 9;

pub const BS_OWNERDRAW: u32 = 0x0000000B;
pub const BS_PUSHBUTTON: u32 = 0x00000000;
pub const ES_AUTOHSCROLL: u32 = 0x0080;
pub const ES_PASSWORD: u32 = 0x0020;
pub const ES_LEFT: u32 = 0x0000;
pub const CBS_DROPDOWNLIST: u32 = 0x0003;
pub const CBS_HASSTRINGS: u32 = 0x0200;
pub const SS_LEFT: u32 = 0x00000000;
pub const SS_CENTER: u32 = 0x00000001;
pub const SS_NOPREFIX: u32 = 0x00000080;

pub const GWLP_USERDATA: i32 = -21;
pub const GWL_STYLE: i32 = -16;
pub const GWL_EXSTYLE: i32 = -20;

pub const COLOR_WINDOW: i32 = 5;
pub const TRANSPARENT: i32 = 1;
pub const DT_LEFT: u32 = 0x00000000;
pub const DT_CENTER: u32 = 0x00000001;
pub const DT_RIGHT: u32 = 0x00000002;
pub const DT_VCENTER: u32 = 0x00000004;
pub const DT_SINGLELINE: u32 = 0x00000020;
pub const DT_NOPREFIX: u32 = 0x00000800;
pub const DT_WORDBREAK: u32 = 0x00000010;
pub const DT_END_ELLIPSIS: u32 = 0x00008000;

pub const CF_UNICODETEXT: u32 = 13;
pub const GMEM_MOVEABLE: u32 = 0x0002;
pub const GMEM_ZEROINIT: u32 = 0x0040;

pub const VK_SHIFT: i32 = 0x10;
pub const VK_CONTROL: i32 = 0x11;
pub const VK_MENU: i32 = 0x12;
pub const VK_RETURN: i32 = 0x0D;
pub const VK_F4: i32 = 0x73;
pub const VK_F11: i32 = 0x7A;
pub const VK_F12: i32 = 0x7B;

pub const KEYEVENTF_KEYUP: u32 = 0x0002;
pub const KEYEVENTF_EXTENDEDKEY: u32 = 0x0001;
pub const KEYEVENTF_SCANCODE: u32 = 0x0008;
pub const KEYEVENTF_UNICODE: u32 = 0x0004;
pub const INPUT_KEYBOARD: u32 = 1;
pub const INPUT_MOUSE: u32 = 0;
pub const MOUSEEVENTF_MOVE: u32 = 0x0001;
pub const MOUSEEVENTF_ABSOLUTE: u32 = 0x8000;
pub const MOUSEEVENTF_VIRTUALDESK: u32 = 0x4000;
pub const MOUSEEVENTF_LEFTDOWN: u32 = 0x0002;
pub const MOUSEEVENTF_LEFTUP: u32 = 0x0004;
pub const MOUSEEVENTF_RIGHTDOWN: u32 = 0x0008;
pub const MOUSEEVENTF_RIGHTUP: u32 = 0x0010;
pub const MOUSEEVENTF_MIDDLEDOWN: u32 = 0x0020;
pub const MOUSEEVENTF_MIDDLEUP: u32 = 0x0040;
pub const MOUSEEVENTF_XDOWN: u32 = 0x0080;
pub const MOUSEEVENTF_XUP: u32 = 0x0100;
pub const MOUSEEVENTF_WHEEL: u32 = 0x0800;

pub const MOD_ALT: u32 = 1;
pub const MOD_CONTROL: u32 = 2;
pub const MOD_NOREPEAT: u32 = 0x4000;

pub const MB_OK: u32 = 0;
pub const MB_YESNO: u32 = 4;
pub const MB_ICONQUESTION: u32 = 0x20;
pub const MB_ICONERROR: u32 = 0x10;
pub const MB_TOPMOST: u32 = 0x40000;
pub const MB_SETFOREGROUND: u32 = 0x10000;
pub const IDYES: i32 = 6;

pub const ODS_SELECTED: u32 = 0x0001;

pub const SWP_NOSIZE: u32 = 0x0001;
pub const SWP_NOMOVE: u32 = 0x0002;
pub const SWP_NOZORDER: u32 = 0x0004;
pub const SWP_NOACTIVATE: u32 = 0x0010;
pub const SWP_FRAMECHANGED: u32 = 0x0020;
pub const SWP_SHOWWINDOW: u32 = 0x0040;
pub const HWND_TOP: isize = 0;
pub const HWND_TOPMOST: isize = -1;
pub const HWND_NOTOPMOST: isize = -2;
pub const WM_MOUSELEAVE: u32 = 0x02A3;
pub const TME_LEAVE: u32 = 0x0002;
pub const CB_ADDSTRING: u32 = 0x0143;
pub const CB_SETCURSEL: u32 = 0x014E;
pub const CB_GETCURSEL: u32 = 0x0147;
pub const WHITE_BRUSH: i32 = 0;
pub const SRCCOPY: u32 = 0x00CC0020;
pub const CS_IME: u32 = 0x00010000;
pub const CS_DROPSHADOW: u32 = 0x00020000;
pub const IACE_DEFAULT: u32 = 0x0010;
pub const WS_OVERLAPPED: u32 = 0x00000000;
pub const WS_CLIPSIBLINGS_CHILD: u32 = 0x04000000;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct POINT {
    pub x: i32,
    pub y: i32,
}
#[repr(C)]
#[derive(Clone, Copy)]
pub struct RECT {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}
#[repr(C)]
pub struct MSG {
    pub hwnd: HWND,
    pub message: UINT,
    pub wparam: WPARAM,
    pub lparam: LPARAM,
    pub time: u32,
    pub pt: POINT,
}
#[repr(C)]
pub struct WNDCLASSEXW {
    pub cbSize: u32,
    pub style: u32,
    pub lpfnWndProc: Option<WNDPROC>,
    pub cbClsExtra: i32,
    pub cbWndExtra: i32,
    pub hInstance: HINSTANCE,
    pub hIcon: HICON,
    pub hCursor: HCURSOR,
    pub hbrBackground: HBRUSH,
    pub lpszMenuName: *const u16,
    pub lpszClassName: *const u16,
    pub hIconSm: HICON,
}
#[repr(C)]
pub struct PAINTSTRUCT {
    pub hdc: HDC,
    pub fErase: BOOL,
    pub rcPaint: RECT,
    pub fRestore: BOOL,
    pub fIncUpdate: BOOL,
    pub rgbReserved: [u8; 32],
}
#[repr(C)]
pub struct DRAWITEMSTRUCT {
    pub CtlType: u32,
    pub CtlID: u32,
    pub itemID: u32,
    pub itemAction: u32,
    pub itemState: u32,
    pub hwndItem: HWND,
    pub hDC: HDC,
    pub rcItem: RECT,
    pub itemData: usize,
}
#[repr(C)]
pub struct CREATESTRUCTW {
    pub lpCreateParams: *mut c_void,
    pub hInstance: HINSTANCE,
    pub hMenu: HMENU,
    pub hwndParent: HWND,
    pub cy: i32,
    pub cx: i32,
    pub y: i32,
    pub x: i32,
    pub style: i32,
    pub lpszName: *const u16,
    pub lpszClass: *const u16,
    pub dwExStyle: u32,
}

pub unsafe fn create_param(lparam: LPARAM) -> isize {
    if lparam == 0 {
        return 0;
    }
    let cs = &*(lparam as *const CREATESTRUCTW);
    cs.lpCreateParams as isize
}

#[repr(C)]
pub struct TRACKMOUSEEVENT {
    pub cbSize: u32,
    pub dwFlags: u32,
    pub hwndTrack: HWND,
    pub dwHoverTime: u32,
}
#[repr(C)]
pub struct INPUT {
    pub r#type: u32,
    pub u: INPUT_UNION,
}
#[repr(C)]
#[derive(Clone, Copy)]
pub union INPUT_UNION {
    pub mi: MOUSEINPUT,
    pub ki: KEYBDINPUT,
}
#[repr(C)]
#[derive(Clone, Copy)]
pub struct MOUSEINPUT {
    pub dx: i32,
    pub dy: i32,
    pub mouseData: u32,
    pub dwFlags: u32,
    pub time: u32,
    pub dwExtraInfo: usize,
}
#[repr(C)]
#[derive(Clone, Copy)]
pub struct KEYBDINPUT {
    pub wVk: u16,
    pub wScan: u16,
    pub dwFlags: u32,
    pub time: u32,
    pub dwExtraInfo: usize,
}
#[repr(C)]
pub struct DATA_BLOB {
    pub cbData: u32,
    pub pbData: *mut u8,
}

extern "system" {
    pub fn GetModuleHandleW(name: *const u16) -> HINSTANCE;
    pub fn RegisterClassExW(class: *const WNDCLASSEXW) -> u16;
    pub fn UnregisterClassW(name: *const u16, instance: HINSTANCE) -> BOOL;
    pub fn CreateWindowExW(
        exstyle: u32,
        class: *const u16,
        title: *const u16,
        style: u32,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        parent: HWND,
        menu: HMENU,
        instance: HINSTANCE,
        param: *mut c_void,
    ) -> HWND;
    pub fn DefWindowProcW(hwnd: HWND, msg: UINT, w: WPARAM, l: LPARAM) -> LRESULT;
    pub fn DestroyWindow(hwnd: HWND) -> BOOL;
    pub fn ShowWindow(hwnd: HWND, cmd: i32) -> BOOL;
    pub fn UpdateWindow(hwnd: HWND) -> BOOL;
    pub fn GetMessageW(msg: *mut MSG, hwnd: HWND, min: UINT, max: UINT) -> BOOL;
    pub fn TranslateMessage(msg: *const MSG) -> BOOL;
    pub fn DispatchMessageW(msg: *const MSG) -> LRESULT;
    pub fn PostQuitMessage(code: i32);
    pub fn PostMessageW(hwnd: HWND, msg: UINT, w: WPARAM, l: LPARAM) -> BOOL;
    pub fn SendMessageW(hwnd: HWND, msg: UINT, w: WPARAM, l: LPARAM) -> LRESULT;
    pub fn SetWindowTextW(hwnd: HWND, text: *const u16) -> BOOL;
    pub fn GetWindowTextW(hwnd: HWND, buf: *mut u16, max: i32) -> i32;
    pub fn GetWindowTextLengthW(hwnd: HWND) -> i32;
    pub fn SetWindowPos(
        hwnd: HWND,
        after: HWND,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        flags: u32,
    ) -> BOOL;
    pub fn DwmSetWindowAttribute(hwnd: HWND, attr: u32, value: *const c_void, size: u32) -> i32;
    pub fn MoveWindow(hwnd: HWND, x: i32, y: i32, w: i32, h: i32, repaint: BOOL) -> BOOL;
    pub fn GetClientRect(hwnd: HWND, rect: *mut RECT) -> BOOL;
    pub fn GetWindowRect(hwnd: HWND, rect: *mut RECT) -> BOOL;
    pub fn SetWindowLongPtrW(hwnd: HWND, index: i32, value: isize) -> isize;
    pub fn GetWindowLongPtrW(hwnd: HWND, index: i32) -> isize;
    pub fn SetFocus(hwnd: HWND) -> HWND;
    pub fn GetFocus() -> HWND;
    pub fn SetForegroundWindow(hwnd: HWND) -> BOOL;
    pub fn GetForegroundWindow() -> HWND;
    pub fn EnableWindow(hwnd: HWND, enable: BOOL) -> BOOL;
    pub fn IsWindowVisible(hwnd: HWND) -> BOOL;
    pub fn IsWindowEnabled(hwnd: HWND) -> BOOL;
    pub fn InvalidateRect(hwnd: HWND, rect: *const RECT, erase: BOOL) -> BOOL;
    pub fn BeginPaint(hwnd: HWND, ps: *mut PAINTSTRUCT) -> HDC;
    pub fn EndPaint(hwnd: HWND, ps: *const PAINTSTRUCT) -> BOOL;
    pub fn GetDC(hwnd: HWND) -> HDC;
    pub fn ReleaseDC(hwnd: HWND, hdc: HDC) -> i32;
    pub fn CreateCompatibleDC(hdc: HDC) -> HDC;
    pub fn CreateCompatibleBitmap(hdc: HDC, w: i32, h: i32) -> HGDIOBJ;
    pub fn BitBlt(
        dst: HDC,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        src: HDC,
        sx: i32,
        sy: i32,
        rop: u32,
    ) -> BOOL;
    pub fn DeleteDC(hdc: HDC) -> BOOL;
    pub fn FillRect(hdc: HDC, rect: *const RECT, brush: HBRUSH) -> i32;
    pub fn DrawTextW(hdc: HDC, text: *const u16, len: i32, rect: *mut RECT, format: u32) -> i32;
    pub fn CreateSolidBrush(color: u32) -> HBRUSH;
    pub fn CreatePen(style: i32, width: i32, color: u32) -> HGDIOBJ;
    pub fn RoundRect(
        hdc: HDC,
        left: i32,
        top: i32,
        right: i32,
        bottom: i32,
        width: i32,
        height: i32,
    ) -> BOOL;
    pub fn DeleteObject(obj: HGDIOBJ) -> BOOL;
    pub fn CreateFontW(
        height: i32,
        width: i32,
        escapement: i32,
        orientation: i32,
        weight: i32,
        italic: u32,
        underline: u32,
        strikeout: u32,
        charset: u32,
        outprec: u32,
        clipprec: u32,
        quality: u32,
        pitch: u32,
        face: *const u16,
    ) -> HFONT;
    pub fn SelectObject(hdc: HDC, obj: HGDIOBJ) -> HGDIOBJ;
    pub fn SetBkMode(hdc: HDC, mode: i32) -> i32;
    pub fn SetTextColor(hdc: HDC, color: u32) -> u32;
    pub fn SetBkColor(hdc: HDC, color: u32) -> u32;
    pub fn GetStockObject(index: i32) -> HGDIOBJ;
    pub fn SetTimer(hwnd: HWND, id: usize, ms: u32, proc: *mut c_void) -> usize;
    pub fn KillTimer(hwnd: HWND, id: usize) -> BOOL;
    pub fn MessageBoxW(hwnd: HWND, text: *const u16, caption: *const u16, flags: u32) -> i32;
    pub fn SetProcessDpiAwarenessContext(ctx: isize) -> BOOL;
    pub fn RegisterHotKey(hwnd: HWND, id: i32, mods: u32, vk: u32) -> BOOL;
    pub fn UnregisterHotKey(hwnd: HWND, id: i32) -> BOOL;
    pub fn LoadCursorW(instance: HINSTANCE, name: *const u16) -> HCURSOR;
    pub fn SetCursor(cursor: HCURSOR) -> HCURSOR;
    pub fn GetCursorPos(pt: *mut POINT) -> BOOL;
    pub fn ScreenToClient(hwnd: HWND, pt: *mut POINT) -> BOOL;
    pub fn SetCapture(hwnd: HWND) -> HWND;
    pub fn ReleaseCapture() -> BOOL;
    pub fn GetKeyState(vk: i32) -> i16;
    pub fn SetCursorPos(x: i32, y: i32) -> BOOL;
    pub fn MapVirtualKeyW(code: u32, map: u32) -> u32;
    pub fn SendInput(count: u32, inputs: *const INPUT, size: i32) -> u32;
    pub fn OpenClipboard(hwnd: HWND) -> BOOL;
    pub fn CloseClipboard() -> BOOL;
    pub fn EmptyClipboard() -> BOOL;
    pub fn GetClipboardData(format: u32) -> HGLOBAL;
    pub fn SetClipboardData(format: u32, mem: HGLOBAL) -> HGLOBAL;
    pub fn IsClipboardFormatAvailable(format: u32) -> BOOL;
    pub fn AddClipboardFormatListener(hwnd: HWND) -> BOOL;
    pub fn RemoveClipboardFormatListener(hwnd: HWND) -> BOOL;
    pub fn GlobalAlloc(flags: u32, bytes: usize) -> HGLOBAL;
    pub fn GlobalLock(mem: HGLOBAL) -> *mut c_void;
    pub fn GlobalUnlock(mem: HGLOBAL) -> BOOL;
    pub fn GlobalFree(mem: HGLOBAL) -> HGLOBAL;
    pub fn GlobalSize(mem: HGLOBAL) -> usize;
    pub fn DragAcceptFiles(hwnd: HWND, accept: BOOL);
    pub fn DragQueryFileW(hdrop: isize, index: u32, buf: *mut u16, max: u32) -> u32;
    pub fn DragFinish(hdrop: isize);
    pub fn GetDiskFreeSpaceExW(
        dir: *const u16,
        free_to_caller: *mut u64,
        total_bytes: *mut u64,
        total_free: *mut u64,
    ) -> BOOL;
    pub fn GetWindowThreadProcessId(hwnd: HWND, pid: *mut u32) -> u32;
    pub fn GetSystemMetrics(index: i32) -> i32;
    pub fn AdjustWindowRect(rect: *mut RECT, style: u32, menu: BOOL) -> BOOL;
    pub fn GetParent(hwnd: HWND) -> HWND;
    pub fn IsWindow(hwnd: HWND) -> BOOL;
    pub fn TrackMouseEvent(tme: *mut TRACKMOUSEEVENT) -> BOOL;
    pub fn CreateRoundRectRgn(
        left: i32,
        top: i32,
        right: i32,
        bottom: i32,
        w: i32,
        h: i32,
    ) -> isize;
    pub fn SetWindowRgn(hwnd: HWND, rgn: isize, redraw: BOOL) -> i32;
    pub fn ImmAssociateContextEx(hwnd: HWND, context: isize, flags: u32) -> BOOL;
    pub fn QueryPerformanceCounter(counter: *mut i64) -> BOOL;
    pub fn QueryPerformanceFrequency(freq: *mut i64) -> BOOL;
    pub fn LocalFree(mem: isize) -> isize;
    pub fn CryptProtectData(
        input: *const DATA_BLOB,
        desc: *const u16,
        entropy: *const DATA_BLOB,
        reserved: *mut c_void,
        prompt: *mut c_void,
        flags: u32,
        output: *mut DATA_BLOB,
    ) -> BOOL;
    pub fn CryptUnprotectData(
        input: *const DATA_BLOB,
        desc: *mut *mut u16,
        entropy: *const DATA_BLOB,
        reserved: *mut c_void,
        prompt: *mut c_void,
        flags: u32,
        output: *mut DATA_BLOB,
    ) -> BOOL;
}

pub fn screen_size() -> (i32, i32) {
    unsafe {
        let w = GetSystemMetrics(0);
        let h = GetSystemMetrics(1);
        if w <= 0 || h <= 0 {
            (1920, 1080)
        } else {
            (w, h)
        }
    }
}

pub fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

pub fn rgb(r: u8, g: u8, b: u8) -> u32 {
    (r as u32) | ((g as u32) << 8) | ((b as u32) << 16)
}

pub fn light_title(hwnd: HWND) {
    unsafe {
        let off: i32 = 0;
        DwmSetWindowAttribute(hwnd, 20, &off as *const i32 as *const c_void, 4);
        DwmSetWindowAttribute(hwnd, 19, &off as *const i32 as *const c_void, 4);
        let caption: u32 = 0x00F5F5F7;
        DwmSetWindowAttribute(hwnd, 35, &caption as *const u32 as *const c_void, 4);
        let text: u32 = 0x001F1D1D;
        DwmSetWindowAttribute(hwnd, 36, &text as *const u32 as *const c_void, 4);
        let border: u32 = 0x00E6E2E2;
        DwmSetWindowAttribute(hwnd, 34, &border as *const u32 as *const c_void, 4);
    }
}

pub fn set_round_region(hwnd: HWND, w: i32, h: i32, r: i32) {
    unsafe {
        let rgn = CreateRoundRectRgn(0, 0, w + 1, h + 1, r * 2, r * 2);
        if rgn != 0 && SetWindowRgn(hwnd, rgn, 1) == 0 {
            DeleteObject(rgn);
        }
    }
}

pub fn clear_region(hwnd: HWND) {
    unsafe {
        SetWindowRgn(hwnd, 0, 1);
    }
}

// Capture and ping timestamps both carry the low 32 bits of QPC milliseconds.
fn qpc_millis(counter: i64, frequency: i64) -> i32 {
    (i128::from(counter) * 1000 / i128::from(frequency)) as i32
}

pub fn now_ms() -> i32 {
    qpc_millis(tick(), freq())
}

#[test]
fn qpc_millis_keeps_ticking_past_signed_and_unsigned_wrap() {
    let hz = 10_000_000;
    for ms in [i32::MAX as i64, u32::MAX as i64, 2 * u32::MAX as i64] {
        let ticks = ms * (hz / 1000);
        assert_eq!(qpc_millis(ticks + 9999, hz), ms as i32);
        assert_eq!(qpc_millis(ticks + 10_000, hz), (ms + 1) as i32);
    }
}

pub fn tick() -> i64 {
    unsafe {
        let mut counter: i64 = 0;
        QueryPerformanceCounter(&mut counter);
        counter
    }
}

pub fn freq() -> i64 {
    unsafe {
        let mut f: i64 = 0;
        QueryPerformanceFrequency(&mut f);
        f
    }
}

pub fn precise_until(due: i64) {
    while tick() < due {
        std::thread::sleep(std::time::Duration::from_micros(200));
    }
}

pub fn precise_ms(ms: i32) {
    if ms <= 0 {
        return;
    }
    precise_until(tick() + (ms as i64) * freq() / 1000);
}

pub fn get_window_text(hwnd: HWND) -> String {
    unsafe {
        let n = GetWindowTextLengthW(hwnd);
        if n <= 0 {
            return String::new();
        }
        let mut buf = vec![0u16; (n + 1) as usize];
        let got = GetWindowTextW(hwnd, buf.as_mut_ptr(), n + 1);
        String::from_utf16_lossy(&buf[..got.max(0) as usize])
    }
}

pub fn set_text(hwnd: HWND, s: &str) {
    let w = wide(s);
    unsafe {
        SetWindowTextW(hwnd, w.as_ptr());
    }
}

fn clipboard_text(units: &[u16]) -> Option<String> {
    let end = units.iter().position(|&v| v == 0)?;
    Some(String::from_utf16_lossy(&units[..end]))
}

#[test]
fn clipboard_text_requires_a_terminator_within_the_buffer() {
    assert_eq!(clipboard_text(&[]), None);
    assert_eq!(clipboard_text(&[65, 66]), None);
    assert_eq!(clipboard_text(&[65, 66, 0, 67]).as_deref(), Some("AB"));
    assert_eq!(clipboard_text(&[0]).as_deref(), Some(""));
}

pub fn clipboard_get_text() -> Option<String> {
    unsafe {
        for _ in 0..5 {
            if OpenClipboard(0) != 0 {
                let h = GetClipboardData(CF_UNICODETEXT);
                let mut out = None;
                if h != 0 {
                    let p = GlobalLock(h) as *const u16;
                    if !p.is_null() {
                        // Other applications own this allocation. Malformed
                        // CF_UNICODETEXT may have no terminating NUL.
                        let len = (GlobalSize(h) / 2).min(1_048_577);
                        out = clipboard_text(std::slice::from_raw_parts(p, len));
                        GlobalUnlock(h);
                    }
                }
                CloseClipboard();
                return out;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }
    None
}

pub fn clipboard_set_text(text: &str) -> bool {
    let w: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
    let bytes = w.len() * 2;
    unsafe {
        for _ in 0..5 {
            if OpenClipboard(crate::session::HOME_HWND.load(std::sync::atomic::Ordering::Relaxed))
                != 0
            {
                let mut ok = false;
                let mem = GlobalAlloc(GMEM_MOVEABLE | GMEM_ZEROINIT, bytes);
                if mem != 0 {
                    let dst = GlobalLock(mem) as *mut u16;
                    if !dst.is_null() {
                        ptr::copy_nonoverlapping(w.as_ptr(), dst, w.len());
                        GlobalUnlock(mem);
                        ok = EmptyClipboard() != 0 && SetClipboardData(CF_UNICODETEXT, mem) != 0;
                        if !ok {
                            GlobalFree(mem);
                        }
                    } else {
                        GlobalFree(mem);
                    }
                }
                CloseClipboard();
                return ok;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }
    false
}

pub fn dpapi_protect(data: &[u8]) -> Option<Vec<u8>> {
    unsafe {
        let input = DATA_BLOB {
            cbData: data.len() as u32,
            pbData: data.as_ptr() as *mut u8,
        };
        let mut output = DATA_BLOB {
            cbData: 0,
            pbData: ptr::null_mut(),
        };
        if CryptProtectData(
            &input,
            ptr::null(),
            ptr::null(),
            ptr::null_mut(),
            ptr::null_mut(),
            1,
            &mut output,
        ) == 0
        {
            return None;
        }
        let out = std::slice::from_raw_parts(output.pbData, output.cbData as usize).to_vec();
        LocalFree(output.pbData as isize);
        Some(out)
    }
}

pub fn dpapi_unprotect(data: &[u8]) -> Option<Vec<u8>> {
    unsafe {
        let input = DATA_BLOB {
            cbData: data.len() as u32,
            pbData: data.as_ptr() as *mut u8,
        };
        let mut output = DATA_BLOB {
            cbData: 0,
            pbData: ptr::null_mut(),
        };
        if CryptUnprotectData(
            &input,
            ptr::null_mut(),
            ptr::null(),
            ptr::null_mut(),
            ptr::null_mut(),
            1,
            &mut output,
        ) == 0
        {
            return None;
        }
        let out = std::slice::from_raw_parts(output.pbData, output.cbData as usize).to_vec();
        LocalFree(output.pbData as isize);
        Some(out)
    }
}
