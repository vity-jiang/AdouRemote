use super::*;
use std::thread;
extern "system" {
    fn GetDlgItem(hwnd: HWND, id: i32) -> HWND;
    fn GetWindowDisplayAffinity(hwnd: HWND, affinity: *mut DWORD) -> BOOL;
    fn CreateDesktopW(
        name: *const u16,
        device: *const u16,
        mode: *const c_void,
        flags: u32,
        access: u32,
        security: *const c_void,
    ) -> isize;
    fn SetThreadDesktop(desk: isize) -> i32;
    fn CloseDesktop(desk: isize) -> i32;
    fn GetDIBits(
        dc: HDC,
        bmp: HGDIOBJ,
        start: u32,
        count: u32,
        data: *mut u8,
        info: *mut i32,
        usage: u32,
    ) -> i32;
    fn SetViewportOrgEx(dc: HDC, x: i32, y: i32, prev: *mut POINT) -> i32;
}
#[test]
fn layout_at_common_scales() {
    for dpi in [96, 120, 144, 192] {
        for (w, h) in [
            (800, 548),
            (1024, 690),
            (1366, 768),
            (1920, 1080),
            (3840, 2160),
        ] {
            let l = Layout::new(w, h, dpi, false);
            assert!(l.stage().w > 520);
            for page in [
                Page::Host,
                Page::Connect,
                Page::Rename(0),
                Page::Preferences,
            ] {
                let a = l.sheet(page);
                assert!(a.x > 0 && a.y > 0);
                for f in l.fields(page).into_iter().flatten() {
                    assert!(a.has(f.x, f.y) && a.has(f.x + f.w, f.y + f.h));
                }
            }
            assert!(l.row_count() as i32 * l.row_height() + l.search_y() + 42 <= l.h - 78);
            let collapsed = Layout::new(w, h, dpi, true);
            assert!(collapsed.stage().w > l.stage().w);
            for m in [l, collapsed] {
                let stage = m.stage();
                assert_eq!(stage.y, 46);
                assert_eq!(m.h - stage.y - stage.h, 36);
                let (_, y, _, height) = stage.native(m.scale);
                assert!((y as f32 - 46. * m.scale).abs() <= 1.);
                assert!(((h - y - height) as f32 - 36. * m.scale).abs() <= 1.);
            }
        }
    }
}

unsafe fn check_session_bars(state: &RefCell<Home>) {
    let hwnd = state.borrow().hwnd;
    InvalidateRect(hwnd, ptr::null(), 0);
    UpdateWindow(hwnd);
    let s = state.borrow();
    let m = s.dims().0;
    let stage = m.stage();
    let area = |action| s.hits.iter().find(|(_, a)| *a == action).unwrap().0;
    for action in [
        Action::Quit,
        Action::Min,
        Action::Zoom,
        Action::Side,
        Action::Sound,
        Action::Keys,
        Action::Files,
        Action::More,
        Action::Stop,
    ] {
        let a = area(action);
        assert_eq!(a.y + a.h / 2, m.top / 2);
        assert!(a.y >= 5 && a.y + a.h <= stage.y);
        assert_eq!(s.hit(a.x + a.w / 2, m.top / 2), action);
    }
    for action in [Action::Mode, Action::Size, Action::Full] {
        let a = area(action);
        assert_eq!(a.y + a.h / 2, m.h - m.foot / 2);
        assert!(a.y >= stage.y + stage.h && a.y + a.h <= m.h - 5);
        assert_eq!(s.hit(a.x + a.w / 2, m.h - m.foot / 2), action);
    }
}
unsafe fn snapshot(state: &RefCell<Home>, name: &str) {
    let st = state.borrow();
    let (m, w, h) = st.dims();
    render_snapshot(st.hwnd, name, w, h, |buf| {
        view::draw(buf, m, &st);
        for (i, a) in m.fields(st.page).into_iter().enumerate() {
            if let Some(a) = a {
                let (x, y, _, _) = a.native(m.scale);
                SetViewportOrgEx(buf, x, y, ptr::null_mut());
                SendMessageW(st.fields[i], 0x0318, buf as usize, 0xC);
                SetViewportOrgEx(buf, 0, 0, ptr::null_mut());
            }
        }
    });
}
unsafe fn render_snapshot(hwnd: HWND, name: &str, w: i32, h: i32, draw: impl FnOnce(HDC)) {
    let Ok(out) = std::env::var("ADOU_UI_SNAPSHOTS") else {
        return;
    };
    let dc = GetDC(hwnd);
    let buf = CreateCompatibleDC(dc);
    let bmp = CreateCompatibleBitmap(dc, w, h);
    let old = SelectObject(buf, bmp);
    draw(buf);
    SelectObject(buf, old);
    let mut raw = vec![0u8; (w * h * 4) as usize];
    let mut info = [40, w, h, 0x200001, 0, w * h * 4, 0, 0, 0, 0, 0];
    assert_eq!(
        GetDIBits(dc, bmp, 0, h as u32, raw.as_mut_ptr(), info.as_mut_ptr(), 0),
        h
    );
    let mut bytes = b"BM".to_vec();
    bytes.extend_from_slice(&(54 + raw.len() as i32).to_le_bytes());
    bytes.extend_from_slice(&[0, 0, 0, 0, 54, 0, 0, 0]);
    for v in info.iter().take(10) {
        bytes.extend_from_slice(&v.to_le_bytes())
    }
    bytes.extend_from_slice(&raw);
    std::fs::write(
        std::path::Path::new(&out).join(format!("{name}.bmp")),
        bytes,
    )
    .unwrap();
    DeleteObject(bmp);
    DeleteDC(buf);
    ReleaseDC(hwnd, dc);
}
unsafe fn click(state: &RefCell<Home>, a: Action) {
    let hwnd = state.borrow().hwnd;
    InvalidateRect(hwnd, ptr::null(), 0);
    UpdateWindow(hwnd);
    let pos = {
        let s = state.borrow();
        let r = s
            .hits
            .iter()
            .rev()
            .find(|(_, act)| *act == a)
            .unwrap_or_else(|| panic!("missing {:?}", a))
            .0;
        let (x, y, w, h) = r.native(s.scale);
        (x + w / 2 + (y + h / 2) * 65536) as isize
    };
    SendMessageW(hwnd, WM_LBUTTONDOWN, 1, pos);
    SendMessageW(hwnd, WM_LBUTTONUP, 0, pos);
}
#[test]
#[ignore = "uses the global UI queue, run separately with isolated LOCALAPPDATA"]
fn wallpaper_recent_device_refresh() {
    let viewer = Arc::new(Identity::ephemeral().unwrap());
    let host = Identity::ephemeral().unwrap();
    let tls_id = |i: &Identity| tls::TlsIdentity {
        cert: i.cert_der.clone(),
        key: i.key_der.clone(),
    };
    let (client, _server) = tls::Channel::ui_pair(
        tls_id(&host), tls_id(&viewer), tls::PinMode::Exact(host.digest.clone()),
    );
    session::peers::remember(&viewer.digest, &client, GRANT_WATCH);
    let mut home = Home::new(viewer.clone(), None);
    home.reload();
    home.chosen = host.code.clone();
    assert!(home.pictures.is_empty() && home.preview.is_none());
    for value in [37, 92] {
        let pixels = vec![value; session::wallpaper::SIZE];
        session::wallpaper::store(&viewer.digest, client.matched_peer(), pixels.clone());
        let ev = home.rx.recv_timeout(Duration::from_secs(5)).unwrap();
        assert!(matches!(&ev, UiEvent::WallpaperSaved(id) if id == &host.code));
        unsafe { home.event(ev); }
        assert!(home.preview.as_ref() == Some(&pixels));
        assert!(home.pictures.get(&host.code) == Some(&pixels));
        let file = session::peers::wallpaper_path(&viewer.digest, &host.digest);
        assert!(std::fs::read(file).unwrap() != pixels);
        assert!(session::peers::preview(&host.digest, &viewer.code).is_none());
    }
    let mut reopened = Home::new(viewer, None);
    reopened.reload();
    assert!(reopened.pictures.get(&host.code) == home.preview.as_ref());
}
#[test]
#[ignore = "uses a private Win32 desktop"]
fn native_workbench() {
    unsafe {
        let desk = CreateDesktopW(
            wide(&format!("AdouUiTest-{}", std::process::id())).as_ptr(),
            ptr::null(),
            ptr::null(),
            0,
            0x83,
            ptr::null(),
        );
        assert_ne!(desk, 0);
        let result = thread::spawn(move || {
            assert_ne!(SetThreadDesktop(desk), 0);
            init_fonts();
            let _graphics = paint::initialize().unwrap();
            let mut id = Identity::ephemeral().unwrap();
            id.code = "582416937".into();
            let state = RefCell::new(Home::new(Arc::new(id), None));
            let hwnd = window(&state).unwrap();
            assert_ne!(app_icon(48), 0);
            for pct in [100, 125, 150, 200] {
                render_snapshot(hwnd, &format!("exit-{pct}"), 420*pct/100, (202*pct+50)/100,
                    |dc| tray::preview_prompt(dc, pct as f32 / 100.));
            }
            MoveWindow(hwnd, 0, 0, 1220, 756, 0);
            ShowWindow(hwnd, SW_SHOW);
            UpdateWindow(hwnd);
            let owner = Arc::new(HostHandle::test_only());
            state.borrow_mut().host = Some(owner.clone());
            for text in ["对方正在控制主屏幕", "对方正在查看主屏幕"] {
                let (reply, rx) = std::sync::mpsc::channel();
                state.borrow_mut().event(UiEvent::HostSharing {
                    owner: owner.clone(),
                    text,
                    reply,
                });
                let strip = rx.recv().unwrap().unwrap();
                assert_ne!(strip, 0);
                assert_ne!(IsWindowVisible(strip), 0);
                assert_eq!(IsWindowVisible(hwnd), 0);
                let mut affinity = 0;
                assert_ne!(GetWindowDisplayAffinity(strip, &mut affinity), 0);
                assert_eq!(affinity, WDA_EXCLUDEFROMCAPTURE);
                assert_eq!(SendMessageW(strip, WM_CLEAR_REMOTE_CLICK, 32, 0), 1);
                let mut r: RECT = std::mem::zeroed();
                GetWindowRect(strip, &mut r);
                assert!(r.top > 32);
                assert_eq!(IsWindowVisible(strip), 1);
                let mut sr: RECT = std::mem::zeroed();
                GetWindowRect(strip, &mut sr);
                assert_eq!(sr.right - sr.left, STRIP_W);
                for id in [4001, 4002, 4003, 4004, 4005, 4006] {
                    let btn = GetDlgItem(strip, id);
                    assert_ne!(btn, 0, "strip button {id} must exist");
                    assert_ne!(IsWindowVisible(btn), 0, "strip button {id} must be visible");
                }
                assert_eq!(win::IsWindowEnabled(GetDlgItem(strip, 4004)), 0);
                assert_ne!(win::IsWindowEnabled(GetDlgItem(strip, 4001)), 0);
                update_strip_file(
                    strip,
                    &crate::file_transfer::FileEvent::Progress {
                        direction: crate::file_transfer::Direction::Send,
                        done_bytes: 512,
                        total_bytes: 1024,
                        files_done: 1,
                        files_total: 2,
                    },
                );
                assert_ne!(win::IsWindowEnabled(GetDlgItem(strip, 4004)), 0);
                assert_eq!(win::IsWindowEnabled(GetDlgItem(strip, 4002)), 0);
                assert_ne!(win::IsWindowEnabled(GetDlgItem(strip, 4001)), 0);
                UpdateWindow(strip);
                state
                    .borrow_mut()
                    .event(UiEvent::HostFinished(owner.clone()));
                assert_eq!(IsWindow(strip), 0);
                assert_ne!(IsWindowVisible(hwnd), 0);
            }
            state.borrow_mut().host = None;
            snapshot(&state, "idle");
            click(&state, Action::New);
            assert_eq!(state.borrow().page, Page::Connect);
            snapshot(&state, "connect");
            let fields = state.borrow().fields;
            set_text(fields[1], "582 416 937");
            set_text(fields[2], "12345678");
            click(&state, Action::Reveal);
            assert!(state.borrow().show_pin);
            click(&state, Action::Send);
            assert!(state.borrow().viewer.is_none() && !state.borrow().error.is_empty());
            click(&state, Action::Host);
            assert_eq!(get_window_text(fields[2]), "");
            assert_eq!(state.borrow().page, Page::Host);
            snapshot(&state, "host");
            click(&state, Action::Close);
            click(&state, Action::Prefs);
            InvalidateRect(hwnd,ptr::null(),0);
            UpdateWindow(hwnd);
            snapshot(&state, "settings");
            {
                let s=state.borrow();
                for action in [Action::Sound, Action::Clip, Action::Stats, Action::Logs, Action::Ethernet, Action::ResetVideo]{
                    let r=s.hits.iter().find(|(_,a)|*a==action).unwrap().0;
                    assert_eq!(s.hit(r.x+r.w/2,r.y+r.h/2),action);
                }
            }
            let saved = session::video_options::get();
            for (w, h) in [(800, 548), (1220, 756)] {
                MoveWindow(hwnd, 0, 0, w, h, 1);
                state.borrow_mut().layout();
                InvalidateRect(hwnd, ptr::null(), 0);
                UpdateWindow(hwnd);
                let s = state.borrow();
                let sheet = s.dims().0.sheet(Page::Preferences);
                let options: Vec<_> = s.hits.iter().filter(|(_, a)| matches!(a, Action::Video(..))).collect();
                assert_eq!(options.len(), 16);
                for (r, action) in options {
                    assert!(sheet.has(r.x, r.y) && sheet.has(r.x+r.w-1, r.y+r.h-1));
                    assert_eq!(s.hit(r.x+r.w/2, r.y+r.h/2), *action);
                }
            }
            click(&state, Action::ResetVideo);
            assert_eq!(session::video_options::get(), session::video_options::DEFAULT);
            for action in [Action::Video(3,3), Action::Video(1,120), Action::Video(2,1), Action::Video(0,1)] {
                click(&state, action);
                assert_eq!(state.borrow().page, Page::Preferences);
            }
            assert_eq!(session::video_options::get(), [1,120,1,3]);
            snapshot(&state, "settings-changed");
            click(&state, Action::Video(0,0));
            assert_eq!(session::video_options::get(), [0,120,0,3]);
            session::video_options::set(saved).unwrap();
            click(&state, Action::Close);
            for (id, name) in [
                ("368521904", "办公室电脑"),
                ("742185036", "我的笔记本"),
                ("105638272", "家里的电脑"),
                ("896314725", "小林的电脑"),
                ("273940816", "会议室主机"),
            ] {
                state.borrow_mut().devices.push(Device {
                    id: id.into(),
                    name: name.into(),
                });
            }
            click(&state, Action::Edit(0));
            assert_eq!(state.borrow().page, Page::Rename(0));
            click(&state, Action::Close);
            click(&state, Action::Search);
            set_text(fields[0], "办公室");
            assert_eq!(state.borrow().filter, "办公室");
            click(&state, Action::Clear);
            click(&state, Action::Pick(0));
            assert!(state.borrow().viewer.is_none());
            assert!(state.borrow().previewing());
            state.borrow_mut().fade = Instant::now() - Duration::from_secs(1);
            snapshot(&state, "selected");
            for (w, h, name) in [(800, 548, "compact"), (1920, 1080, "wide")] {
                MoveWindow(hwnd, 0, 0, w, h, 1);
                state.borrow_mut().layout();
                snapshot(&state, name);
                InvalidateRect(hwnd, ptr::null(), 0);
                UpdateWindow(hwnd);
                let s = state.borrow();
                for action in [
                    Action::Side,
                    Action::Prefs,
                    Action::CopyDevice,
                    Action::Pick(0),
                    Action::Send,
                    Action::Wallpaper,
                ] {
                    let a = s.hits.iter().find(|(_, x)| *x == action).unwrap().0;
                    assert_eq!(s.hit(a.x + a.w / 2, a.y + a.h / 2), action);
                }
            }
            MoveWindow(hwnd, 0, 0, 1220, 756, 1);
            state.borrow_mut().layout();
            state.borrow_mut().preview = Some(session::wallpaper::placeholder().to_vec());
            click(&state, Action::Wallpaper);
            assert!(state.borrow().expanded);
            click(&state, Action::Wallpaper);
            snapshot(&state, "preview");
            click(&state, Action::Pick(1));
            assert!(state.borrow().preview.is_none() && state.borrow().viewer.is_none());
            click(&state, Action::Pick(0));
            click(&state, Action::Send);
            assert_eq!(state.borrow().page, Page::Main);
            assert_eq!(state.borrow().current, "368521904");
            state.borrow().viewer.as_ref().unwrap().stop();
            let id = state.borrow().id();
            let update = |text: &str| {
                state.borrow_mut().event(UiEvent::Routed(id, Box::new(UiEvent::ViewerStatus(text.into()))));
                assert!(state.borrow().notice.is_empty());
                assert_eq!(state.borrow().connection, text);
            };
            update("正在重新选择连接线路…");
            snapshot(&state, "connecting");
            update("未获授权，请确认密码或重新申请");
            state.borrow_mut().event(UiEvent::Routed(id, Box::new(UiEvent::ViewerDone)));
            assert!(state.borrow().notice.is_empty());
            assert_eq!(state.borrow().preview_result(), Some("未获授权，请确认密码或重新申请"));
            state.borrow_mut().fade = Instant::now() - Duration::from_secs(1);
            snapshot(&state, "connection-result");
            click(&state, Action::Pick(1));
            assert!(state.borrow().preview_result().is_none());
            click(&state, Action::Pick(0));
            state.borrow_mut().connection_result = None;
            click(&state, Action::Side);
            assert!(state.borrow().side_hidden);
            state.borrow_mut().slide = None;
            click(&state, Action::Side);
            state.borrow_mut().slide = None;
            let (ctx, _peer) = watch::native_tests::loopback(true);
            let (watch, _) = watch::create_watch(
                hwnd,
                260,
                74,
                940,
                630,
                ctx.clone(),
                1920,
                1080,
                60,
                30_000_000,
                GRANT_CONTROL,
            );
            assert_ne!(watch, 0);
            {
                let mut s = state.borrow_mut();
                s.watch = watch;
                // This fixture creates a live pane directly after preview navigation.
                // Match the foreground selection made by Home::send.
                s.armed = true;
                s.grant = true;
                s.control = true;
                s.current = s.chosen.clone();
                s.stats = "直连    60 FPS    延迟 18 ms    控制往返 24 ms    12800 kbps".into();
                s.resolution = "1920 × 1080".into();
                s.layout();
            }
            check_session_bars(&state);
            snapshot(&state, "session");
            click(&state, Action::Side);
            check_session_bars(&state);
            snapshot(&state, "session_collapsed");
            click(&state, Action::Side);
            click(&state, Action::More);
            assert_eq!(state.borrow().page, Page::Details);
            assert_eq!(IsWindowVisible(watch), 0);
            {
                InvalidateRect(hwnd, ptr::null(), 0);
                UpdateWindow(hwnd);
                let s = state.borrow();
                for a in [
                    Action::Files,
                    Action::FileFolder,
                    Action::FileRequest,
                    Action::FileCancel,
                    Action::FileOpenDir,
                ] {
                    let r = s.hits.iter().find(|(_, x)| *x == a).unwrap().0;
                    assert_eq!(s.hit(r.x + r.w / 2, r.y + r.h / 2), a);
                }
            }
            click(&state, Action::Close);
            click(&state, Action::Mode);
            assert!(!state.borrow().control);
            click(&state, Action::Mode);
            assert_ne!(IsWindowVisible(watch), 0);
            click(&state, Action::Full);
            assert_ne!(GetParent(watch), hwnd);
            watch::toggle_fullscreen(watch);
            assert_eq!(GetParent(watch), hwnd);
            state.borrow_mut().event(UiEvent::ViewerDone);
            assert_eq!(IsWindow(watch), 0);
            // Exercise native controls and keyboard dispatch in the modal loop.
            let run_real_dialog = |msg_id: u32, cmd_id: u32| {
                use std::sync::atomic::Ordering::Relaxed;
                assert_eq!(crate::ui::tray::LAST_DIALOG_HWND.load(Relaxed), 0);
                let helper = std::thread::spawn(move || {
                    let deadline = std::time::Instant::now() + Duration::from_secs(4);
                    let mut dlg = 0;
                    while std::time::Instant::now() < deadline {
                        dlg = crate::ui::tray::LAST_DIALOG_HWND.load(Relaxed);
                        if dlg != 0 { break; }
                        std::thread::sleep(Duration::from_millis(5));
                    }
                    assert_ne!(dlg, 0, "modal dialog window never appeared");
                    std::thread::sleep(Duration::from_millis(30));
                    if msg_id == WM_CLOSE {
                        SendMessageW(dlg, WM_CLOSE, 0, 0);
                    } else if msg_id == WM_KEYDOWN {
                        PostMessageW(dlg, WM_KEYDOWN, cmd_id as usize, 0);
                    } else {
                        let button = GetDlgItem(dlg, cmd_id as i32);
                        if button == 0 {
                            PostMessageW(dlg, WM_CLOSE, 0, 0);
                            panic!("missing prompt button");
                        }
                        SendMessageW(button, 0x00f5, 0, 0); // BM_CLICK
                    }
                });
                SendMessageW(hwnd, WM_CLOSE, 0, 0);
                helper.join().unwrap();
            };
            // Override-mode coverage runs first while window is alive.
            let tr = &crate::ui::tray::TEST_NEXT_CHOICE;
            tr.store(3, std::sync::atomic::Ordering::SeqCst);
            SendMessageW(hwnd, WM_CLOSE, 0, 0);
            assert_ne!(IsWindowVisible(hwnd), 0);
            tr.store(1, std::sync::atomic::Ordering::SeqCst);
            SendMessageW(hwnd, WM_CLOSE, 0, 0);
            assert_eq!(IsWindowVisible(hwnd), 0);
            SendMessageW(hwnd, crate::ui::tray::WM_TRAY_RESTORE, 0, 0);
            assert_ne!(IsWindowVisible(hwnd), 0);

            // A late save must still refresh the selection inside the modal loop.
            let key = ctx.channel.matched_peer();
            let owner = state.borrow().identity.digest.clone();
            session::peers::remember(&owner, &ctx.channel, GRANT_WATCH);
            state.borrow_mut().chosen = crate::identity::device_code(key);
            state.borrow_mut().preview = None;
            session::wallpaper::store(&owner, key, vec![84; session::wallpaper::SIZE]);
            let deadline = Instant::now() + Duration::from_secs(5);
            while !session::peers::wallpaper_path(&owner, key).is_file() {
                assert!(Instant::now() < deadline);
                thread::sleep(Duration::from_millis(5));
            }
            run_real_dialog(WM_CLOSE, 0);
            assert_eq!(state.borrow().preview.as_ref().map(|p| p[0]), Some(84));
            assert_ne!(IsWindowVisible(hwnd), 0);
            run_real_dialog(WM_COMMAND, 2);
            assert_ne!(IsWindowVisible(hwnd), 0);
            run_real_dialog(WM_KEYDOWN, 27);
            assert_ne!(IsWindowVisible(hwnd), 0);
            run_real_dialog(WM_KEYDOWN, 13);
            assert_eq!(IsWindowVisible(hwnd), 0);
            SendMessageW(hwnd, crate::ui::tray::WM_TRAY_RESTORE, 0, 0);

            // Choose real button 101 (后台运行) on modal dialog -> hides to tray.
            run_real_dialog(WM_COMMAND, 101);
            assert_eq!(IsWindowVisible(hwnd), 0);
            assert!(state.borrow().tray.in_tray_mode());

            SendMessageW(hwnd, crate::ui::tray::WM_TRAY_RESTORE, 0, 0);
            assert_ne!(IsWindowVisible(hwnd), 0);

            // Choose real button 102 (退出程序) on modal dialog -> full exit.
            run_real_dialog(WM_COMMAND, 102);
            assert_eq!(IsWindow(hwnd), 0);
            assert_eq!(session::HOME_HWND.load(Ordering::Relaxed), 0);

            DeleteObject(state.borrow().edit_font);
        })
        .join();
        CloseDesktop(desk);
        result.unwrap();
    }
}
