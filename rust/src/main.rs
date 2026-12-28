#![allow(non_snake_case)]
#![windows_subsystem = "windows"]

mod audio;
mod control;
mod cursor;
mod file_transfer;
mod identity;
mod media;
mod netcfg;
mod proto;
mod session;
mod tls;
mod ui;
mod win;

use std::ptr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

unsafe extern "system" fn test_proc(
    hwnd: win::HWND,
    msg: u32,
    wparam: usize,
    lparam: isize,
) -> isize {
    win::DefWindowProcW(hwnd, msg, wparam, lparam)
}

fn create_test_window() -> win::HWND {
    unsafe {
        let cls = win::wide("DeskLabSelfTest");
        let wc = win::WNDCLASSEXW {
            cbSize: std::mem::size_of::<win::WNDCLASSEXW>() as u32,
            style: 0,
            lpfnWndProc: Some(test_proc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: win::GetModuleHandleW(ptr::null()),
            hIcon: 0,
            hCursor: 0,
            hbrBackground: 0,
            lpszMenuName: ptr::null(),
            lpszClassName: cls.as_ptr(),
            hIconSm: 0,
        };
        win::RegisterClassExW(&wc);
        let title = win::wide("selftest");
        let hwnd = win::CreateWindowExW(
            0,
            cls.as_ptr(),
            title.as_ptr(),
            win::WS_OVERLAPPEDWINDOW,
            -2000,
            -2000,
            960,
            540,
            0,
            0,
            win::GetModuleHandleW(ptr::null()),
            ptr::null_mut(),
        );
        if hwnd != 0 {
            win::MoveWindow(hwnd, -2000, -2000, 960, 540, 0);
        }
        hwnd
    }
}

fn selftest(identity: Arc<identity::Identity>) -> i32 {
    let log = Arc::new(Mutex::new(String::new()));
    let rx = session::init_ui_channel();
    let hwnd = create_test_window();
    let log2 = log.clone();
    let t0 = std::time::Instant::now();
    std::thread::spawn(move || {
        while let Ok(ev) = rx.recv() {
            let ms = t0.elapsed().as_millis();
            match if let session::UiEvent::Routed(_,inner)=ev{*inner}else{ev} {
                session::UiEvent::HostSharing { reply, .. } => {
                    let _ = reply.send(Some(0)); // Only the explicit local self-test has no home.
                }
                session::UiEvent::ViewerOpen {
                    reply,
                    width,
                    height,
                    ..
                } => {
                    log2.lock()
                        .unwrap()
                        .push_str(&format!("[{}] open {}x{}\n", ms, width, height));
                    let _ = reply.send(hwnd);
                }
                session::UiEvent::ViewerStats(s) => {
                    log2.lock()
                        .unwrap()
                        .push_str(&format!("[{}] stats {}\n", ms, s));
                }
                session::UiEvent::ViewerStatus(s) => {
                    log2.lock()
                        .unwrap()
                        .push_str(&format!("[{}] status {}\n", ms, s));
                }
                session::UiEvent::ViewerDone => {
                    log2.lock().unwrap().push_str(&format!("[{}] done\n", ms));
                }
                session::UiEvent::HostStatus(s) => {
                    log2.lock()
                        .unwrap()
                        .push_str(&format!("[{}] host {}\n", ms, s));
                }
                _ => {}
            }
        }
    });
    let relay = if std::env::var("DESKLAB_SELFTEST_RELAY").is_ok() {
        session::load_relay()
    } else {
        None
    };
    let host = match session::start_host(identity.clone(), relay.clone()) {
        Ok(h) => h,
        Err(e) => {
            log.lock()
                .unwrap()
                .push_str(&format!("host start failed: {}\n", e));
            write_selftest_log(&log.lock().unwrap());
            return 1;
        }
    };
    std::thread::sleep(Duration::from_millis(400));
    let pin = host.gate.state().0;
    let invitation = host.invitation.clone();
    let viewer_identity = match identity::Identity::ephemeral() {
        Ok(i) => Arc::new(i),
        Err(e) => {
            log.lock()
                .unwrap()
                .push_str(&format!("viewer identity failed: {}\n", e));
            host.stop();
            write_selftest_log(&log.lock().unwrap());
            return 1;
        }
    };
    let viewer = match session::start_viewer(
        viewer_identity,
        relay,
        invitation,
        pin,
        proto::Quality::Smooth,
    ) {
        Ok(v) => v,
        Err(e) => {
            log.lock()
                .unwrap()
                .push_str(&format!("viewer start failed: {}\n", e));
            host.stop();
            write_selftest_log(&log.lock().unwrap());
            return 1;
        }
    };
    std::thread::sleep(Duration::from_secs(8));
    viewer.stop();
    host.stop();
    std::thread::sleep(Duration::from_millis(800));
    let text = log.lock().unwrap().clone();
    write_selftest_log(&text);
    let ok = text.contains("open 1280x720")
        && text
            .lines()
            .any(|l| l.contains("stats ") && l.contains("FPS") && !l.contains(" 0 FPS"));
    if ok {
        0
    } else {
        1
    }
}

fn write_selftest_log(text: &str) {
    let dir = identity::app_home();
    let _ = std::fs::create_dir_all(&dir);
    let _ = std::fs::write(dir.join("selftest.log"), text);
}

fn main() {
    identity::start_diagnostics();
    let _ = rustls::crypto::ring::default_provider().install_default();
    unsafe {
        win::SetProcessDpiAwarenessContext(-4);
    }
    let identity = match identity::Identity::load_or_create() {
        Ok(i) => Arc::new(i),
        Err(e) => {
            let text = win::wide(&format!("设备身份初始化失败。\n\n{}", e));
            let cap = win::wide("阿斗远程");
            unsafe {
                win::MessageBoxW(
                    0,
                    text.as_ptr(),
                    cap.as_ptr(),
                    win::MB_OK | win::MB_ICONERROR,
                );
            }
            return;
        }
    };
    if std::env::args().any(|a| a == "--selftest") {
        let code = selftest(identity);
        identity::log_event("shutdown", &format!("selftest code={code}"));
        std::process::exit(code);
    }
    session::direct::load_preference(std::env::args().any(|a| a == "--udp-ethernet"));
    netcfg::startup_setup();
    let relay = session::load_relay();
    if let Err(e) = ui::run(identity, relay) {
        let text = win::wide(&format!("初始化失败。\n\n{}", e));
        let cap = win::wide("DeskLab");
        unsafe {
            win::MessageBoxW(
                0,
                text.as_ptr(),
                cap.as_ptr(),
                win::MB_OK | win::MB_ICONERROR,
            );
        }
    }
    identity::log_event("shutdown", "ui.exit");
}
