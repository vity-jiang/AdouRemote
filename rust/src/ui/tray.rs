//! Windows system tray icon and the close-button choice dialog.
//! "后台运行" hides the main window to the notification area while keeping
//! assistance listening and active sessions alive. "退出程序" performs a full
//! shutdown. Tray menu "退出程序" always exits immediately without prompting.
use super::paint::{palette::*, Canvas};
use crate::win::{self, HWND, LPARAM, LRESULT, UINT, WPARAM};
use std::ffi::c_void;
use std::ptr;

pub(crate) const WM_TRAY: u32 = win::WM_APP + 60;
pub(crate) const WM_TRAY_RESTORE: u32 = win::WM_APP + 61;

const TRAY_OPEN: usize = 9001;
const TRAY_EXIT: usize = 9002;

const NIM_ADD: u32 = 0;
const NIM_MODIFY: u32 = 1;
const NIM_DELETE: u32 = 2;
const NIF_MESSAGE: u32 = 0x01;
const NIF_ICON: u32 = 0x02;
const NIF_TIP: u32 = 0x04;

const WM_LBUTTONUP: u32 = 0x0202;
const WM_LBUTTONDBLCLK: u32 = 0x0203;
const WM_RBUTTONUP: u32 = 0x0205;
const WM_CONTEXTMENU: u32 = 0x007b;

const MF_STRING: u32 = 0x0000;
const MF_SEPARATOR: u32 = 0x0800;
const TPM_RIGHTBUTTON: u32 = 0x0002;
const TPM_NONOTIFY: u32 = 0x0080;
const TPM_RETURNCMD: u32 = 0x0100;

const SW_HIDE: i32 = 0;
const SW_SHOW: i32 = 5;
const SW_RESTORE: i32 = 9;

const WS_POPUP: u32 = 0x8000_0000;
const WS_EX_CONTROLPARENT: u32 = 0x0001_0000;

const WM_CREATE: u32 = 0x0001;
const WM_COMMAND: u32 = 0x0111;
const WM_CLOSE: u32 = 0x0010;
const WM_NULL: u32 = 0x0000;

const CW_USEDEFAULT: i32 = 0x8000_0000u32 as i32;
const GWLP_USERDATA: i32 = -21;

const BTN_BACKGROUND: u32 = 101;
const BTN_EXIT: u32 = 102;
const IDCANCEL_ID: u32 = 2;

#[repr(C)]
struct NotifyIconDataW {
    cbSize: u32,
    hWnd: HWND,
    uID: u32,
    uFlags: u32,
    uCallbackMessage: u32,
    hIcon: isize,
    szTip: [u16; 128],
    dwState: u32,
    dwStateMask: u32,
    szInfo: [u16; 256],
    uTimeout: u32,
    szInfoTitle: [u16; 64],
    dwInfoFlags: u32,
    guidItem: [u8; 16],
    hBalloonIcon: isize,
}

#[repr(C)]
struct CreateStructW {
    lpCreateParams: *mut c_void,
    hInstance: isize,
    hMenu: isize,
    hwndParent: HWND,
    cy: i32,
    cx: i32,
    y: i32,
    x: i32,
    style: i32,
    lpszName: *const u16,
    lpszClass: *const u16,
    dwExStyle: u32,
}

#[repr(C)]
struct WndClassW {
    style: u32,
    lpfnWndProc: *mut c_void,
    cbClsExtra: i32,
    cbWndExtra: i32,
    hInstance: isize,
    hIcon: isize,
    hCursor: isize,
    hbrBackground: isize,
    lpszMenuName: *const u16,
    lpszClassName: *const u16,
}

extern "system" {
    fn Shell_NotifyIconW(msg: u32, data: *mut NotifyIconDataW) -> win::BOOL;
    fn LoadIconW(instance: isize, name: *const u16) -> isize;
    fn CreatePopupMenu() -> isize;
    fn AppendMenuW(menu: isize, flags: u32, id: usize, text: *const u16) -> win::BOOL;
    fn TrackPopupMenu(
        menu: isize,
        flags: u32,
        x: i32,
        y: i32,
        reserve: i32,
        hwnd: HWND,
        rect: *const win::RECT,
    ) -> i32;
    fn DestroyMenu(menu: isize) -> win::BOOL;
    fn SetForegroundWindow(hwnd: HWND) -> win::BOOL;
    fn RegisterClassW(wc: *const WndClassW) -> u16;
    fn CreateWindowExW(
        ex_style: u32,
        class: *const u16,
        title: *const u16,
        style: u32,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        parent: HWND,
        menu: isize,
        instance: isize,
        param: *mut c_void,
    ) -> HWND;
    fn GetModuleHandleW(module: *const u16) -> isize;
    fn RegisterWindowMessageW(name: *const u16) -> u32;
    fn GetDlgItem(hwnd: HWND, id: i32) -> HWND;
    fn EnableWindow(hwnd: HWND, enable: win::BOOL) -> win::BOOL;
    fn GetWindowRect(hwnd: HWND, rect: *mut win::RECT) -> win::BOOL;
    fn GetDpiForWindow(hwnd: HWND) -> u32;
    fn IsWindowVisible(hwnd: HWND) -> win::BOOL;
    fn IsWindow(hwnd: HWND) -> win::BOOL;
    fn GetMessageW(msg: *mut win::MSG, hwnd: HWND, min: u32, max: u32) -> i32;
    fn TranslateMessage(msg: *const win::MSG) -> win::BOOL;
    fn DispatchMessageW(msg: *const win::MSG) -> LRESULT;
    fn IsDialogMessageW(dlg: HWND, msg: *mut win::MSG) -> win::BOOL;
    fn DestroyWindow(hwnd: HWND) -> win::BOOL;
    fn PostQuitMessage(exit_code: i32);
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn taskbar_created_msg() -> u32 {
    static MSG_ID: std::sync::OnceLock<u32> = std::sync::OnceLock::new();
    *MSG_ID.get_or_init(|| unsafe { RegisterWindowMessageW(wide("TaskbarCreated").as_ptr()) })
}

pub(crate) fn is_taskbar_created(msg: u32) -> bool {
    msg != 0 && msg == taskbar_created_msg()
}

pub(crate) struct TrayIcon {
    // Logical state: window is currently hidden to tray-background mode.
    in_tray: bool,
    // Last Shell_NotifyIconW registration result (false on shell-less desktops).
    added: bool,
    hicon: isize,
    hwnd: HWND,
}

impl TrayIcon {
    pub(crate) fn new() -> Self {
        let hicon = unsafe { LoadIconW(GetModuleHandleW(ptr::null()), 101usize as *const u16) };
        Self {
            in_tray: false,
            added: false,
            hicon,
            hwnd: 0,
        }
    }

    pub(crate) fn is_added(&self) -> bool {
        self.added
    }

    pub(crate) fn in_tray_mode(&self) -> bool {
        self.in_tray
    }

    pub(crate) fn leave_tray(&mut self) {
        self.in_tray = false;
    }

    // Retry shell registration when Explorer was unavailable at first hide
    // (e.g. Explorer restart / shell-less session). Checked on periodic timer.
    pub(crate) fn retry(&mut self) {
        if self.in_tray && !self.added && self.hwnd != 0 {
            if self.notify(NIM_ADD) {
                self.added = true;
            }
        }
    }

    fn notify(&self, action: u32) -> bool {
        let mut nid: NotifyIconDataW = unsafe { std::mem::zeroed() };
        nid.cbSize = std::mem::size_of::<NotifyIconDataW>() as u32;
        nid.hWnd = self.hwnd;
        nid.uID = 1;
        nid.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
        nid.uCallbackMessage = WM_TRAY;
        nid.hIcon = self.hicon;
        for (i, unit) in wide("阿斗远程").into_iter().take(127).enumerate() {
            nid.szTip[i] = unit;
        }
        unsafe { Shell_NotifyIconW(action, &mut nid) != 0 }
    }

    pub(crate) fn sync(&mut self, hwnd: HWND) {
        self.hwnd = hwnd;
        if self.hicon == 0 {
            return;
        }
        let ok = self.notify(if self.added { NIM_MODIFY } else { NIM_ADD });
        self.in_tray = true;
        if ok {
            self.added = true;
        }
    }

    pub(crate) fn remove(&mut self) {
        if self.added {
            let mut nid: NotifyIconDataW = unsafe { std::mem::zeroed() };
            nid.cbSize = std::mem::size_of::<NotifyIconDataW>() as u32;
            nid.hWnd = self.hwnd;
            nid.uID = 1;
            unsafe { Shell_NotifyIconW(NIM_DELETE, &mut nid) };
            self.added = false;
        }
        self.in_tray = false;
    }
}

impl Default for TrayIcon {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for TrayIcon {
    fn drop(&mut self) {
        self.remove();
    }
}

pub(crate) unsafe fn hide_window(hwnd: HWND) {
    win::ShowWindow(hwnd, SW_HIDE);
}

pub(crate) unsafe fn restore_window(hwnd: HWND) {
    win::ShowWindow(hwnd, SW_RESTORE);
    win::ShowWindow(hwnd, SW_SHOW);
    SetForegroundWindow(hwnd);
}

// Called from home_proc on WM_TRAY. Returns a command to execute, if any.
pub(crate) unsafe fn handle_tray_message(hwnd: HWND, lparam: LPARAM) {
    match lparam as u32 {
        WM_LBUTTONUP | WM_LBUTTONDBLCLK => {
            win::PostMessageW(hwnd, WM_TRAY_RESTORE, 0, 0);
        }
        WM_RBUTTONUP | WM_CONTEXTMENU => {
            let menu = CreatePopupMenu();
            if menu == 0 {
                return;
            }
            AppendMenuW(menu, MF_STRING, TRAY_OPEN, wide("打开主窗口").as_ptr());
            AppendMenuW(menu, MF_SEPARATOR, 0, ptr::null());
            AppendMenuW(menu, MF_STRING, TRAY_EXIT, wide("退出程序").as_ptr());
            let mut pt = win::POINT { x: 0, y: 0 };
            win::GetCursorPos(&mut pt);
            SetForegroundWindow(hwnd);
            let cmd = TrackPopupMenu(
                menu,
                TPM_RETURNCMD | TPM_NONOTIFY | TPM_RIGHTBUTTON,
                pt.x,
                pt.y,
                0,
                hwnd,
                ptr::null(),
            );
            win::PostMessageW(hwnd, WM_NULL, 0, 0);
            DestroyMenu(menu);
            if cmd as usize == TRAY_OPEN {
                win::PostMessageW(hwnd, WM_TRAY_RESTORE, 0, 0);
            } else if cmd as usize == TRAY_EXIT {
                // Explicit tray "退出程序" exits directly without asking again.
                win::PostMessageW(hwnd, WM_CLOSE, 1, 0);
            }
        }
        _ => {}
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum CloseChoice {
    Background,
    Exit,
    Cancel,
}

#[cfg(test)]
pub(crate) static TEST_NEXT_CHOICE: std::sync::atomic::AtomicI32 =
    std::sync::atomic::AtomicI32::new(0);
#[cfg(test)]
pub(crate) static LAST_DIALOG_HWND: std::sync::atomic::AtomicIsize =
    std::sync::atomic::AtomicIsize::new(0);

struct PromptState {
    choice: CloseChoice,
    done: bool,
}

const WIDTH: i32 = 420;
const HEIGHT: i32 = 202;
const BUTTONS: [(u32, &str, i32, i32, i32, i32); 3] = [
    (BTN_BACKGROUND, "后台运行", 26, 134, 178, 42),
    (BTN_EXIT, "退出程序", 216, 134, 178, 42),
    (IDCANCEL_ID, "取消", 366, 22, 30, 30),
];

fn draw_prompt(dc: win::HDC, scale: f32) {
    let c = Canvas::new(dc, scale);
    let px = |v: i32| (v as f32 * scale).round() as i32;
    super::fill_rect(dc, 0, 0, px(WIDTH), px(HEIGHT), WHITE);
    c.rect(0, 0, WIDTH, HEIGHT, 18, WHITE, LINE);
    unsafe {
        let size = px(32);
        super::DrawIconEx(
            dc,
            px(26),
            px(21),
            super::app_icon(size),
            size,
            size,
            0,
            0,
            3,
        );
    }
    c.text("关闭阿斗远程", 69, 18, 280, 38, 19, true, INK, 0);
    c.text(
        "后台运行会保留当前连接，可从系统托盘重新打开。",
        26,
        65,
        368,
        24,
        14,
        false,
        DARK,
        0,
    );
    c.text(
        "退出程序会断开所有连接，并停止接收协助请求。",
        26,
        90,
        368,
        24,
        14,
        false,
        DARK,
        0,
    );
}

fn draw_button(item: &win::DRAWITEMSTRUCT, scale: f32) {
    let Some(&(id, label, _, _, w, h)) = BUTTONS.iter().find(|b| b.0 == item.CtlID) else {
        return;
    };
    let pressed = item.itemState & win::ODS_SELECTED != 0;
    let focus = item.itemState & 0x10 != 0 && item.itemState & 0x200 == 0;
    let (bw, bh) = (item.rcItem.right, item.rcItem.bottom);
    super::paint_buffered(item.hDC, bw, bh, |dc| {
        super::fill_rect(dc, 0, 0, bw, bh, WHITE);
        let c = Canvas::new(dc, scale);
        let primary = id == BTN_BACKGROUND;
        let bg = if primary { BLUE } else { WHITE };
        let border = match id {
            BTN_EXIT => LINE,
            _ => 0,
        };
        c.rect(
            0,
            0,
            w,
            h,
            10,
            if pressed { super::darken(bg, 15) } else { bg },
            border,
        );
        if focus {
            let color = if primary { WHITE } else { BLUE };
            c.line(12, h - 5, w - 12, h - 5, 1., color);
        }
        if id == IDCANCEL_ID {
            c.icon("x", 6, 6, 18, DIM);
        } else {
            c.text(
                label,
                0,
                0,
                w,
                h,
                14,
                primary,
                if primary { WHITE } else { INK },
                1,
            );
        }
    });
}

#[cfg(test)]
pub(super) unsafe fn preview_prompt(dc: win::HDC, scale: f32) {
    extern "system" {
        fn SetViewportOrgEx(dc: win::HDC, x: i32, y: i32, prev: *mut win::POINT) -> i32;
    }
    let px = |v: i32| (v as f32 * scale).round() as i32;
    draw_prompt(dc, scale);
    for (id, _, x, y, w, h) in BUTTONS {
        assert!(x + w < WIDTH && y + h < HEIGHT);
        let mut item: win::DRAWITEMSTRUCT = std::mem::zeroed();
        item.CtlID = id;
        item.hDC = dc;
        item.rcItem.right = px(w);
        item.rcItem.bottom = px(h);
        SetViewportOrgEx(dc, px(x), px(y), ptr::null_mut());
        draw_button(&item, scale);
    }
    SetViewportOrgEx(dc, 0, 0, ptr::null_mut());
}

unsafe fn dialog_state(dlg: HWND) -> Option<&'static mut PromptState> {
    let ptr = win::GetWindowLongPtrW(dlg, GWLP_USERDATA) as *mut PromptState;
    ptr.as_mut()
}

unsafe extern "system" fn dialog_proc(
    hwnd: HWND,
    msg: UINT,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_CREATE => {
            let cs = lparam as *const CreateStructW;
            if !cs.is_null() {
                let data = (*cs).lpCreateParams as *mut PromptState;
                win::SetWindowLongPtrW(hwnd, GWLP_USERDATA, data as isize);
            }
            let dpi = GetDpiForWindow(hwnd) as i32;
            let px = |v: i32| (v * dpi + 48) / 96;
            for (id, label, x, y, w, h) in BUTTONS {
                if super::make_button(hwnd, label, px(x), px(y), px(w), px(h), id as i32) == 0 {
                    return -1;
                }
            }
            return 0;
        }
        win::WM_ERASEBKGND => return 1,
        win::WM_PAINT => {
            let mut ps = std::mem::zeroed();
            let dc = win::BeginPaint(hwnd, &mut ps);
            let mut r = std::mem::zeroed();
            win::GetClientRect(hwnd, &mut r);
            super::paint_buffered(dc, r.right, r.bottom, |buf| {
                draw_prompt(buf, GetDpiForWindow(hwnd) as f32 / 96.);
            });
            win::EndPaint(hwnd, &ps);
            return 0;
        }
        win::WM_DRAWITEM if lparam != 0 => {
            draw_button(
                &*(lparam as *const win::DRAWITEMSTRUCT),
                GetDpiForWindow(hwnd) as f32 / 96.,
            );
            return 1;
        }
        WM_COMMAND => {
            let id = (wparam & 0xffff) as u32;
            if let Some(st) = dialog_state(hwnd) {
                match id {
                    BTN_BACKGROUND => {
                        st.choice = CloseChoice::Background;
                        st.done = true;
                    }
                    BTN_EXIT => {
                        st.choice = CloseChoice::Exit;
                        st.done = true;
                    }
                    IDCANCEL_ID => {
                        st.choice = CloseChoice::Cancel;
                        st.done = true;
                    }
                    _ => return win::DefWindowProcW(hwnd, msg, wparam, lparam),
                }
                return 0;
            }
        }
        WM_CLOSE => {
            if let Some(st) = dialog_state(hwnd) {
                st.choice = CloseChoice::Cancel;
                st.done = true;
            }
            return 0;
        }
        _ => {}
    }
    win::DefWindowProcW(hwnd, msg, wparam, lparam)
}

pub(crate) fn prompt_close(owner: HWND) -> CloseChoice {
    #[cfg(test)]
    {
        let v = TEST_NEXT_CHOICE.swap(0, std::sync::atomic::Ordering::SeqCst);
        match v {
            1 => return CloseChoice::Background,
            2 => return CloseChoice::Exit,
            3 => return CloseChoice::Cancel,
            _ => {}
        }
    }

    unsafe {
        let class_name = wide("AdouCloseChoiceDlg");
        let mut wc: WndClassW = std::mem::zeroed();
        wc.style = win::CS_DROPSHADOW;
        wc.lpfnWndProc = dialog_proc as *mut c_void;
        wc.hInstance = GetModuleHandleW(ptr::null());
        wc.hCursor = win::LoadCursorW(0, 32512usize as *const u16);
        wc.lpszClassName = class_name.as_ptr();
        RegisterClassW(&wc); // Already-registered class is fine.

        let dpi = GetDpiForWindow(owner).max(72) as i32;
        let scale = |v: i32| (v * dpi + 48) / 96;
        let (w, h) = (scale(WIDTH), scale(HEIGHT));
        let mut rc: win::RECT = std::mem::zeroed();
        GetWindowRect(owner, &mut rc);
        let (mut x, mut y) = (
            rc.left + (rc.right - rc.left - w) / 2,
            rc.top + (rc.bottom - rc.top - h) / 2,
        );
        if IsWindow(owner) == 0 || rc.right <= rc.left {
            x = CW_USEDEFAULT;
            y = CW_USEDEFAULT;
        }

        let mut st = PromptState {
            choice: CloseChoice::Cancel,
            done: false,
        };
        let dlg = CreateWindowExW(
            WS_EX_CONTROLPARENT,
            class_name.as_ptr(),
            wide("关闭阿斗远程").as_ptr(),
            WS_POPUP | win::WS_CLIPCHILDREN,
            x,
            y,
            w,
            h,
            owner,
            0,
            GetModuleHandleW(ptr::null()),
            &mut st as *mut PromptState as *mut c_void,
        );
        if dlg == 0 {
            return CloseChoice::Cancel;
        }
        win::set_round_region(dlg, w, h, scale(18));
        #[cfg(test)]
        LAST_DIALOG_HWND.store(dlg, std::sync::atomic::Ordering::SeqCst);
        EnableWindow(owner, 0);
        win::ShowWindow(dlg, SW_SHOW);
        SetForegroundWindow(dlg);
        win::SetFocus(GetDlgItem(dlg, BTN_BACKGROUND as i32));

        let mut msg: win::MSG = std::mem::zeroed();
        while !st.done {
            let ret = GetMessageW(&mut msg, 0, 0, 0);
            if ret <= 0 {
                if ret == 0 {
                    PostQuitMessage(0);
                }
                break;
            }
            if msg.message == win::WM_KEYDOWN
                && (msg.hwnd == dlg || win::GetParent(msg.hwnd) == dlg)
            {
                match msg.wparam {
                    27 => break,
                    13 => {
                        let id = BUTTONS
                            .iter()
                            .find(|b| GetDlgItem(dlg, b.0 as i32) == msg.hwnd)
                            .map_or(BTN_BACKGROUND, |b| b.0);
                        win::SendMessageW(dlg, WM_COMMAND, id as usize, 0);
                        continue;
                    }
                    _ => {}
                }
            }
            if IsDialogMessageW(dlg, &mut msg) == 0 {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
        DestroyWindow(dlg);
        #[cfg(test)]
        LAST_DIALOG_HWND.store(0, std::sync::atomic::Ordering::SeqCst);
        if IsWindow(owner) != 0 {
            EnableWindow(owner, 1);
            SetForegroundWindow(owner);
        }
        st.choice
    }
}
