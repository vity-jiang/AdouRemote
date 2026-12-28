use super::*;
use crate::identity::Invitation;
use std::path::PathBuf;
use std::sync::atomic::AtomicBool;

pub(super) const KEYS: [(&str, &[i32]); 6] = [
    ("Ctrl + C", &[17, 67]),
    ("Ctrl + V", &[17, 86]),
    ("Alt + Tab", &[18, 9]),
    ("Ctrl + 空格", &[17, 32]),
    ("Ctrl + Shift", &[17, 16]),
    ("Esc", &[27]),
];
fn flip(flag: &AtomicBool) -> bool {
    !flag.fetch_xor(true, Ordering::Relaxed)
}
impl Home {
    pub(super) fn notify(&mut self, text: impl Into<String>) {
        self.notice = text.into();
        self.notice_until = Instant::now() + Duration::from_secs(4);
        self.redraw();
    }
    fn persist(&mut self) {
        if devices::save(&self.devices).is_err() {
            self.notify("无法保存设备列表，请检查本地数据目录。")
        }
    }
    unsafe fn copy(&mut self, value: String, what: &str) {
        if win::clipboard_set_text(&value) {
            self.skip_clip = GetClipboardSequenceNumber();
            self.notify(format!("已复制{what}"));
        } else {
            self.notify("剪贴板不可用，请稍后重试")
        }
    }
    pub(super) unsafe fn clipboard(&self) {
        if !session::SYNC_CLIP.load(Ordering::Relaxed)
            || self.skip_clip == GetClipboardSequenceNumber()
        {
            return;
        }
        let host = session::HOST_CTX.lock().unwrap().clone();
        let viewer = if self.control
            && self.armed
            && self.page == Page::Main
            && session::FOCUS.load(Ordering::Acquire) == self.id()
        {
            self.ctx()
        } else {
            None
        };
        if host.is_none() && viewer.is_none() {
            return;
        }
        if let Some(text) = win::clipboard_get_text().filter(|s| s.len() <= 1024 * 1024) {
            let hash = clipboard_hash(&text);
            if let Some(ctx) = host {
                if ctx.last_clip.swap(hash, Ordering::Relaxed) != hash {
                    tls::send_msg(&ctx.channel, crate::proto::H_CLIP, text.as_bytes());
                }
            }
            if let Some(ctx) = viewer {
                if ctx.last_clip.swap(hash, Ordering::Relaxed) != hash {
                    tls::send_msg(&ctx.channel, crate::proto::C_CLIP, text.as_bytes());
                }
            }
        }
    }
    unsafe fn connect_sheet(&mut self, id: &str) {
        win::set_text(self.fields[1], &format_code(id));
        self.page(Page::Connect);
    }
    unsafe fn send(&mut self) {
        if self.sharing {
            return;
        }
        let peer = win::get_window_text(self.fields[1]);
        let id = match Invitation::parse(&peer) {
            Ok(inv) => inv.id,
            Err(e) => {
                self.error = e;
                SetFocus(self.fields[1]);
                self.redraw();
                return;
            }
        };
        if self.panes().any(|p| p.current == id) {
            self.error = "此设备已连接或正在连接".into();
            self.redraw();
            return;
        }
        let pin = win::get_window_text(self.fields[2]);
        if self.host.is_some() {
            self.resume_host = true;
            self.stop_host();
        }
        match session::start_viewer(
            self.identity.clone(),
            self.relay.clone(),
            peer,
            pin,
            session::video_options::quality(),
        ) {
            Ok(handle) => {
                self.connection_result = None;
                let pane = Pane {
                    viewer: Some(handle.clone()),
                    current: id,
                    ..Pane::empty()
                };
                let old = std::mem::replace(&mut self.active, pane);
                if old.viewer.is_some() {
                    self.others.insert(old.id(), old);
                }
                self.chosen = self.current.clone();
                self.preview = session::peers::preview(&self.identity.digest, &self.chosen);
                self.armed = true;
                self.page(Page::Main);
            }
            Err(e) => {
                self.restore_host();
                self.error = e;
                SetFocus(self.fields[2]);
                self.redraw()
            }
        }
    }
    unsafe fn restore_host(&mut self) {
        if self.viewer.is_none() && std::mem::take(&mut self.resume_host) && self.host.is_none() {
            self.act(Action::ToggleHost);
        }
    }
    pub(super) unsafe fn stop_host(&mut self) {
        if let Some(h) = self.host.take() {
            h.stop();
        }
        if self.strip != 0 {
            DestroyWindow(self.strip);
            self.strip = 0;
        }
        if self.sharing {
            ShowWindow(self.hwnd, SW_SHOW);
            SetForegroundWindow(self.hwnd);
        }
        if self.sharing {
            self.reload();
        }
        self.sharing = false;
        self.file_busy = false;
        self.file_progress = None;
        self.redraw();
    }
    unsafe fn choose_device(&mut self, i: usize) {
        let Some(device) = self.devices.get(i) else {
            return;
        };
        let target = self.panes().find(|p| p.current == device.id).map(Pane::id);
        if let Some(id) = target {
            self.select_pane(id);
            return;
        }
        self.chosen = device.id.clone();
        self.preview = session::peers::preview(&self.identity.digest, &self.chosen);
        self.animate();
        self.armed = false;
        self.page(Page::Main);
    }
    pub(super) unsafe fn act(&mut self, a: Action) {
        match a {
            Action::None => {
                if self.page == Page::Main {
                    SetFocus(self.hwnd);
                }
            }
            Action::Quit => {
                PostMessageW(self.hwnd, WM_CLOSE, 0, 0);
            }
            Action::Min => {
                ShowWindow(self.hwnd, 6);
            }
            Action::Zoom => {
                ShowWindow(
                    self.hwnd,
                    if IsZoomed(self.hwnd) != 0 {
                        SW_RESTORE
                    } else {
                        3
                    },
                );
            }
            Action::Side => {
                if !self.live() {
                    self.slide = Some((Instant::now(), self.dims().0.side));
                    SetTimer(self.hwnd, 2, 16, ptr::null_mut());
                }
                self.side_hidden = !self.side_hidden;
                SetFocus(self.hwnd);
                self.layout();
            }
            Action::New => {
                if self.page == Page::Connect {
                    return;
                }
                self.connect_sheet("")
            }
            Action::Return => self.select_pane(self.id()),
            Action::CopyPeer => self.copy(self.chosen.clone(), "设备码"),
            Action::Wallpaper => {
                self.expanded = !self.expanded;
                self.layout();
                SetFocus(self.hwnd);
            }
            Action::LocalIme => {
                if self.control {
                    watch::use_local_ime(self.watch, !watch::local_ime(self.watch));
                    self.page(Page::Main);
                }
            }
            Action::Revoke(i) => {
                if let Some((key, _)) = self.bindings.get(i) {
                    if session::peers::revoke(&self.identity.digest, key) {
                        self.reload();
                        self.page(Page::Main);
                        self.notify("此设备下次访问本机时需重新申请");
                    } else {
                        self.error = "解绑未保存，请关闭协助后重试".into();
                    }
                }
            }
            Action::Host => self.page(Page::Host),
            Action::Close => self.page(Page::Main),
            Action::CopyDevice => self.copy(self.identity.code.clone(), "本机设备码"),
            Action::CopyInvite => {
                if let Some(h) = &self.host {
                    self.copy(h.invitation.clone(), "完整邀请")
                }
            }
            Action::CopyPin => {
                if let Some(h) = &self.host {
                    self.copy(h.gate.state().0, "临时密码")
                }
            }
            Action::Rotate => {
                if let Some(h) = &self.host {
                    h.gate.refresh();
                    self.notify("已刷新临时密码")
                }
            }
            Action::ToggleHost if self.viewer.is_some() => {
                self.error = "请先结束控制端会话，再开启共享。".into();
            }
            Action::ToggleHost => {
                self.error.clear();
                if self.host.is_some() {
                    crate::identity::log_event("host.local_stop", "settings");
                    self.stop_host();
                    self.notify("协助已关闭")
                } else {
                    match session::start_host(self.identity.clone(), self.relay.clone()) {
                        Ok(handle) => self.host = Some(handle),
                        Err(e) => self.error = e,
                    }
                }
            }
            Action::Pick(i) => self.choose_device(i),
            Action::Edit(i) => {
                if let Some(device) = self.devices.get(i) {
                    self.bindings = session::peers::list(&self.identity.digest, true);
                    win::set_text(self.fields[3], &device.name);
                    self.page(Page::Rename(i));
                }
            }
            Action::Save(i) => {
                let name = devices::clean_name(&win::get_window_text(self.fields[3]));
                if name.is_empty() {
                    self.error = "请输入设备名称，请勿使用密码或邀请。".into();
                    self.redraw();
                    return;
                }
                if let Some(device) = self.devices.get_mut(i) {
                    device.name = name;
                    self.page(Page::Main);
                    self.persist();
                }
            }
            Action::Clear => {
                self.filter.clear();
                self.offset = 0;
                set_text(self.fields[0], "");
                self.search_open = false;
                self.layout();
                SetFocus(self.hwnd);
            }
            Action::Search => {
                self.search_open = true;
                self.layout();
                SetFocus(self.fields[0]);
            }
            Action::Input(i) => {
                SetFocus(self.fields[i]);
            }
            Action::Reveal => {
                self.show_pin = !self.show_pin;
                let ed = self.fields[2];
                SendMessageW(
                    ed,
                    EM_SETPASSWORDCHAR,
                    if self.show_pin { 0 } else { 0x25cf },
                    0,
                );
                InvalidateRect(ed, ptr::null(), 1);
                SetFocus(ed);
            }
            Action::Send if self.page == Page::Connect => self.send(),
            Action::Send => {
                self.connect_sheet(&self.chosen.clone());
                if !self.chosen.is_empty() && self.page == Page::Connect {
                    self.send();
                }
            }
            Action::Stop => {
                if let Some(v) = self.viewer.clone() {
                    self.closing = true;
                    v.stop();
                }
            }
            Action::Prefs => self.page(Page::Preferences),
            Action::Sound => {
                let on = flip(&session::PLAY_AUDIO);
                if self.page == Page::Main {
                    self.notify(if on {
                        "已开启远程声音"
                    } else {
                        "已静音"
                    });
                    watch::focus(self.watch)
                }
            }
            Action::Clip => {
                flip(&session::SYNC_CLIP);
            }
            Action::Stats => self.show_stats = !self.show_stats,
            Action::Video(_, _) | Action::ResetVideo => {
                use session::video_options;
                let mut values = video_options::DEFAULT;
                if let Action::Video(field, value) = a {
                    values = video_options::get();
                    values[field] = value;
                    if field == 0 && value == 0 {
                        values[2] = 0;
                    }
                }
                if video_options::set(values).is_err() {
                    self.notify("未能保存画面设置，仅本次运行有效");
                } else if a == Action::ResetVideo {
                    self.notify("已恢复原生分辨率、60 FPS、H.264 和 SDR");
                } else {
                    self.notice.clear();
                }
            }
            Action::Ethernet => {
                let on = !session::direct::UDP_ETHERNET.load(Ordering::Acquire);
                self.notify(if session::direct::set_preference(on).is_err() {
                    "已切换，但未能保存设置，仅本次运行有效"
                } else if on {
                    "下次连接的 UDP 将优先使用有线网卡，没有有线时自动使用 Wi-Fi"
                } else {
                    "下次连接的 UDP 将使用系统默认路由"
                });
            }
            Action::Keys | Action::Key(_) | Action::Mode
                if watch::display_label(self.watch).as_deref() == Some("多屏预览") =>
            {
                self.notify("预览仅供查看，点击一块屏幕可切换到单屏")
            }
            Action::Keys if self.control => self.page(Page::Keys),
            Action::Key(i) if self.control => {
                if let Some(ctx) = self.ctx() {
                    let codes = KEYS[i].1;
                    for &code in codes {
                        ctx.send_cmd(EventKind::KeyDown, code, 0)
                    }
                    for &code in codes.iter().rev() {
                        ctx.send_cmd(EventKind::KeyUp, code, 0)
                    }
                }
                self.page(Page::Main);
            }
            Action::Files => {
                PostMessageW(self.hwnd, WM_FILE_PICK, FILE_PICK_FILES, self.id() as isize);
            }
            Action::FileFolder => {
                PostMessageW(
                    self.hwnd,
                    WM_FILE_PICK,
                    FILE_PICK_FOLDER,
                    self.id() as isize,
                );
            }
            Action::FileRequest => {
                if let Some(h) = file_bridge_handle(self) {
                    h.request_files();
                    self.notify("已向对方发送文件请求，等待对方选择文件…");
                } else {
                    self.notify("当前没有进行中的远程会话，无法请求文件。");
                }
            }
            Action::FileCancel => {
                if let Some(h) = file_bridge_handle(self) {
                    h.cancel();
                }
            }
            Action::FileOpenDir => {
                open_receive_dir(self);
            }
            Action::Keys | Action::Key(_) => self.notify("仅查看模式下不能发送按键。"),
            Action::Mode if self.armed && self.grant => {
                self.control = !self.control;
                watch::set_control(self.watch, self.control);
                watch::focus(self.watch);
                self.notify(if self.control {
                    "已恢复远程控制"
                } else {
                    "已切换为仅查看"
                });
            }
            Action::Mode => self.notify("对方仅授予查看权限。"),
            Action::Size => {
                self.actual = !self.actual;
                watch::set_actual_size(self.watch, self.actual);
                watch::focus(self.watch);
                if self.actual {
                    self.notify("原始大小 · 按住 Ctrl 和鼠标左键拖动画面")
                }
            }
            Action::Screens => watch::show_displays(self.watch),
            Action::Full => watch::toggle_fullscreen(self.watch),
            Action::More => self.page(Page::Details),
            Action::Logs => {
                match std::fs::read_to_string(crate::identity::app_home().join("debug.log")) {
                    Ok(log) => self.copy(log, "本次运行日志"),
                    Err(_) => self.notify("当前没有可用日志"),
                }
            }
        }
        self.redraw();
    }
    pub(super) unsafe fn event(&mut self, ev: UiEvent) {
        match ev {
            UiEvent::WallpaperSaved(id) => {
                let owner = &self.identity.digest;
                if let Some(data) = session::peers::preview(owner, &id) {
                    if self.chosen == id {
                        self.preview = Some(data.clone());
                    }
                    if self.devices.iter().take(32).any(|d| d.id == id) {
                        self.pictures.insert(id.clone(), data);
                    }
                    let (label, when) = session::peers::metadata(owner, &id);
                    self.meta.insert(id.clone(), (label, when, session::peers::grant_for(owner, &id)));
                }
            }
            UiEvent::Routed(id, ev) => {
                if self.id() == id {
                    self.event(*ev);
                    return;
                }
                let Some(mut p) = self.others.remove(&id) else {
                    return;
                };
                let mut layout = false;
                match *ev {
                    UiEvent::ViewerDone => {
                        if p.watch != 0 {
                            DestroyWindow(p.watch);
                        }
                        self.layout();
                        return;
                    }
                    UiEvent::ViewerOpen {
                        ctx,
                        width,
                        height,
                        fps,
                        bits,
                        grant,
                        reply,
                    } => {
                        if p.closing || p.watch != 0 {
                            ctx.close();
                            let _ = reply.send(0);
                        } else {
                            let (watch, picture) = watch::create_watch(
                                self.hwnd,
                                0,
                                0,
                                320,
                                180,
                                ctx.clone(),
                                width,
                                height,
                                fps,
                                bits,
                                grant,
                            );
                            watch::configure(watch, false, false);
                            if reply.send(picture).is_err() || picture == 0 {
                                ctx.close();
                                if watch != 0 {
                                    DestroyWindow(watch);
                                }
                            } else {
                                p.connection.clear();
                                p.watch = watch;
                                p.grant = grant == GRANT_CONTROL;
                                p.control = p.grant;
                                p.started = Instant::now();
                                p.resolution = format!("{width} × {height} · {fps} FPS · {}",session::video_options::label(ctx.video_mode));
                                devices::remember(&mut self.devices, &p.current);
                                self.persist();
                                layout = true;
                            }
                        }
                    }
                    UiEvent::ViewerStats(t) => p.stats = t,
                    UiEvent::ViewerStatus(t) if !p.closing => p.connection = t,
                    UiEvent::FileTransfer(ev) => {
                        use crate::file_transfer::FileEvent::*;
                        match ev {
                            Status { text, busy } => {
                                p.file_text = text;
                                p.file_busy = busy;
                            }
                            Progress {
                                done_bytes,
                                total_bytes,
                                ..
                            } => {
                                p.file_busy = true;
                                p.file_progress =
                                    Some(done_bytes as f32 / total_bytes.max(1) as f32);
                                p.file_text = format!("已传输 {done_bytes} / {total_bytes} 字节");
                            }
                            Finished {
                                text, saved_dir, ..
                            } => {
                                p.file_text = text;
                                p.file_busy = false;
                                p.file_progress = None;
                                p.file_saved_dir = saved_dir;
                            }
                            PeerRequestedFiles => self.notify(format!(
                                "{} 请求文件，请切换至该设备发送",
                                format_code(&p.current)
                            )),
                        }
                    }
                    _ => {}
                }
                self.others.insert(id, p);
                if layout {
                    self.layout();
                }
            }
            UiEvent::Clipboard(text) => {
                if self.armed
                    && self.page == Page::Main
                    && self.control
                    && session::FOCUS.load(Ordering::Acquire) == self.id()
                    && session::SYNC_CLIP.load(Ordering::Acquire)
                    && win::clipboard_set_text(&text)
                {
                    self.skip_clip = GetClipboardSequenceNumber();
                }
            }
            UiEvent::HostSharing { owner, text, reply } => {
                if !self.host.as_ref().is_some_and(|h| Arc::ptr_eq(h, &owner))
                    || owner.stop.load(Ordering::Acquire)
                {
                    let _ = reply.send(None);
                    return;
                }
                if self.strip == 0 || IsWindow(self.strip) == 0 {
                    self.strip = create_strip(self.hwnd, text);
                }
                if self.strip == 0 {
                    let _ = reply.send(None);
                    return;
                }
                self.sharing = true;
                self.page(Page::Main);
                ShowWindow(self.hwnd, SW_HIDE);
                DwmFlush();
                let _ = reply.send((IsWindowVisible(self.hwnd) == 0).then_some(self.strip));
            }
            UiEvent::HostFinished(owner) => {
                if self.sharing && self.host.as_ref().is_some_and(|h| Arc::ptr_eq(h, &owner)) {
                    self.sharing = false;
                    if self.strip != 0 {
                        DestroyWindow(self.strip);
                        self.strip = 0;
                    }
                    self.file_busy = false;
                    self.file_progress = None;
                    self.reload();
                    ShowWindow(self.hwnd, SW_SHOW);
                    SetForegroundWindow(self.hwnd);
                }
            }
            UiEvent::HostStatus(s) => {
                if self.host.is_some() {
                    self.notify(s)
                }
            }
            UiEvent::ViewerOpen {
                ctx,
                width,
                height,
                fps,
                bits,
                grant,
                reply,
            } => {
                if self.viewer.is_none() || self.closing || self.live() {
                    ctx.close();
                    let _ = reply.send(0);
                    return;
                }
                let m = self.dims().0;
                let (x, y, w, h) = m.stage().native(m.scale);
                let (watch, picture) = watch::create_watch(
                    self.hwnd,
                    x,
                    y,
                    w,
                    h,
                    ctx.clone(),
                    width,
                    height,
                    fps,
                    bits,
                    grant,
                );
                if picture == 0 || watch == 0 || reply.send(picture).is_err() {
                    ctx.close();
                    if watch != 0 {
                        DestroyWindow(watch);
                    }
                    if picture == 0 || watch == 0 {
                        let _ = reply.send(0);
                    }
                    self.connection = "无法创建远程桌面。".into();
                    return;
                }
                self.connection.clear();
                self.watch = watch;
                self.grant = grant == GRANT_CONTROL;
                self.control = self.grant;
                self.actual = false;
                self.started = Instant::now();
                self.resolution = format!("{width} × {height} · {fps} FPS · {}",session::video_options::label(ctx.video_mode));
                self.filter.clear();
                set_text(self.fields[0], "");
                self.offset = 0;
                let keep_preview = self.previewing();
                devices::remember(&mut self.devices, &self.active.current);
                if !keep_preview {
                    self.chosen = self.current.clone();
                    self.armed = true;
                }
                if self.page == Page::Main {
                    self.page(Page::Main)
                } else {
                    self.layout()
                }
                self.persist();
            }
            UiEvent::ViewerStats(s) => self.stats = s,
            UiEvent::ViewerStatus(s) => {
                if self.viewer.is_some() && !self.closing {
                    self.connection = s;
                }
            }
            UiEvent::ViewerDone => {
                let live = self.live();
                if live {
                    DestroyWindow(self.watch);
                    self.watch = 0;
                }
                let message = std::mem::take(&mut self.connection);
                let result = if !self.closing && !message.is_empty() {
                    message
                } else if live {
                    "连接已断开".into()
                } else {
                    "连接已取消".into()
                };
                if self.chosen == self.current {
                    self.connection_result = Some((
                        self.current.clone(), result, Instant::now() + Duration::from_secs(7),
                    ));
                }
                if let Some((_, p)) = self.others.pop_first() {
                    self.active = p;
                    self.armed = false;
                    // Keep the selected device preview and its result visible.
                    self.preview = session::peers::preview(&self.identity.digest, &self.chosen);
                    if matches!(self.page, Page::Details | Page::Keys) {
                        self.page = Page::Main;
                    }
                    self.page(self.page);

                    return;
                }
                self.armed = true;
                self.viewer = None;
                self.current.clear();
                self.reload();
                self.preview = session::peers::preview(&self.identity.digest, &self.chosen);
                self.animate();
                self.restore_host();
                self.grant = false;
                self.control = false;
                self.file_busy = false;
                self.file_progress = None;
                self.file_text.clear();
                if matches!(self.page, Page::Details | Page::Keys) {
                    self.page(Page::Main);
                }
                self.closing = false;
                self.layout();
            }
            UiEvent::FileTransfer(ev) => {
                use crate::file_transfer::{format_size, Direction, FileEvent};
                update_strip_file(self.strip, &ev);
                match &ev {
                    FileEvent::Status { text, busy } => {
                        self.file_text = text.clone();
                        self.file_busy = *busy;
                        if !busy {
                            self.file_progress = None;
                        }
                        self.notify(text.clone());
                    }
                    FileEvent::Progress {
                        direction,
                        done_bytes,
                        total_bytes,
                        files_done,
                        files_total,
                    } => {
                        self.file_busy = true;
                        self.file_progress = Some(if *total_bytes > 0 {
                            (*done_bytes as f32 / *total_bytes as f32).clamp(0.0, 1.0)
                        } else {
                            1.0
                        });
                        let verb = if *direction == Direction::Send {
                            "正在发送"
                        } else {
                            "正在接收"
                        };
                        self.file_text = format!(
                            "{} · {:.0}%（{} / {}，第 {}/{} 个）",
                            verb,
                            self.file_progress.unwrap_or(0.0) * 100.0,
                            format_size(*done_bytes),
                            format_size(*total_bytes),
                            (*files_done).min(*files_total),
                            files_total
                        );
                        if self.page == Page::Main {
                            self.notice = self.file_text.clone();
                            self.notice_until = Instant::now() + Duration::from_secs(2);
                        }
                    }
                    FileEvent::Finished {
                        ok,
                        text,
                        saved_dir,
                        ..
                    } => {
                        self.file_busy = false;
                        self.file_progress = None;
                        self.file_text = text.clone();
                        if *ok {
                            if let Some(dir) = saved_dir {
                                self.file_saved_dir = Some(dir.clone());
                            }
                        }
                        self.notify(text.clone());
                    }
                    FileEvent::PeerRequestedFiles if self.viewer.is_some() && !self.armed => {
                        self.notify(format!(
                            "{} 请求文件，请选中后发送",
                            format_code(&self.current)
                        ));
                    }
                    FileEvent::PeerRequestedFiles => {
                        self.file_text = "对方请求接收文件，请选择要发给对方的文件".into();
                        self.notify(
                            "对方请求接收文件，请在弹出的窗口中选择要发送的文件（取消则不发送）",
                        );
                        PostMessageW(self.hwnd, WM_FILE_PICK, FILE_PICK_PEER, self.id() as isize);
                    }
                }
            }
            UiEvent::HostStarted { .. } => {}
        }
    }
}

fn file_bridge_handle(st: &Home) -> Option<crate::file_transfer::FileHandle> {
    if st.live() && st.armed {
        if let Some(ctx) = st.ctx() {
            if let Some(h) = ctx.files.lock().unwrap_or_else(|e| e.into_inner()).clone() {
                return Some(h);
            }
        }
    }
    if let Some(host) = &st.host {
        if let Some(h) = host.files.lock().unwrap_or_else(|e| e.into_inner()).clone() {
            return Some(h);
        }
    }
    None
}

fn open_receive_dir(st: &Home) {
    let dir = st
        .file_saved_dir
        .clone()
        .unwrap_or_else(crate::file_transfer::default_save_root);
    let _ = std::fs::create_dir_all(&dir);
    crate::file_transfer::open_folder(&dir);
}

pub(super) unsafe fn handle_file_cmd(_hwnd: HWND, state: &RefCell<Home>, cmd: WPARAM) {
    match cmd {
        FILE_CMD_CANCEL => {
            if let Some(h) = file_bridge_handle(&state.borrow()) {
                h.cancel();
            }
        }
        FILE_CMD_REQUEST => {
            if let Some(h) = file_bridge_handle(&state.borrow()) {
                h.request_files();
            }
        }
        FILE_CMD_OPEN_DIR => {
            open_receive_dir(&state.borrow());
        }
        _ => {}
    }
}

#[repr(C)]
struct BrowseInfoW {
    owner: HWND,
    pidl_root: *const c_void,
    display: *mut u16,
    title: *const u16,
    flags: u32,
    callback: *const c_void,
    param: isize,
    image: i32,
}

extern "system" {
    fn SHBrowseForFolderW(info: *mut BrowseInfoW) -> *mut c_void;
    fn SHGetPathFromIDListW(pidl: *const c_void, path: *mut u16) -> BOOL;
    fn CoTaskMemFree(pv: *mut c_void);
}

unsafe fn dialog_owner(hwnd: HWND) -> HWND {
    if IsWindowVisible(hwnd) != 0 {
        hwnd
    } else {
        0
    }
}

unsafe fn pick_folder_path(hwnd: HWND) -> Option<PathBuf> {
    let title = wide("选择要发送的文件夹");
    let mut display = vec![0u16; 260];
    let mut info = BrowseInfoW {
        owner: dialog_owner(hwnd),
        pidl_root: ptr::null(),
        display: display.as_mut_ptr(),
        title: title.as_ptr(),
        flags: 0x0040 | 0x0001, // BIF_NEWDIALOGSTYLE | BIF_RETURNONLYFSDIRS
        callback: ptr::null(),
        param: 0,
        image: 0,
    };
    let pidl = SHBrowseForFolderW(&mut info);
    if pidl.is_null() {
        return None;
    }
    let mut buf = vec![0u16; 32768];
    let ok = SHGetPathFromIDListW(pidl, buf.as_mut_ptr()) != 0;
    CoTaskMemFree(pidl);
    if !ok {
        return None;
    }
    let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    if len == 0 {
        return None;
    }
    use std::os::windows::ffi::OsStringExt;
    Some(PathBuf::from(std::ffi::OsString::from_wide(&buf[..len])))
}

// A common dialog pumps messages recursively. Call only without holding a borrow
// of Home. Keep the initiating engine even if focus changes during the dialog.
pub(super) unsafe fn handle_file_pick(hwnd: HWND, state: &RefCell<Home>, mode: WPARAM) {
    use std::os::windows::ffi::OsStringExt;
    use windows::core::{PCWSTR, PWSTR};
    use windows::Win32::UI::Controls::Dialogs::*;
    let Some(recipient) = file_bridge_handle(&state.borrow()) else {
        state
            .borrow_mut()
            .notify("当前没有进行中的远程会话，暂时无法传输文件。");
        return;
    };
    let paths = if mode == FILE_PICK_FOLDER {
        pick_folder_path(hwnd).into_iter().collect::<Vec<_>>()
    } else {
        let mut buf = vec![0u16; 32768];
        let caption = if mode == FILE_PICK_PEER {
            "对方请求接收文件，请选择要发送的文件"
        } else {
            "选择要发送的文件（可多选）"
        };
        let title = wide(caption);
        let mut ofn = OPENFILENAMEW {
            lStructSize: std::mem::size_of::<OPENFILENAMEW>() as u32,
            hwndOwner: windows::Win32::Foundation::HWND(dialog_owner(hwnd) as *mut c_void),
            lpstrTitle: PCWSTR(title.as_ptr()),
            lpstrFile: PWSTR(buf.as_mut_ptr()),
            nMaxFile: buf.len() as u32,
            Flags: OFN_FILEMUSTEXIST
                | OFN_NOCHANGEDIR
                | OFN_ALLOWMULTISELECT
                | OFN_EXPLORER
                | OFN_DONTADDTORECENT,
            ..Default::default()
        };
        let ok = GetOpenFileNameW(&mut ofn).as_bool();
        if !ok {
            return;
        }
        let mut parts = buf
            .split(|&c| c == 0)
            .take_while(|s| !s.is_empty())
            .map(|s| PathBuf::from(std::ffi::OsString::from_wide(s)));
        match parts.next() {
            Some(first) => {
                let mut files: Vec<_> = parts.map(|name| first.join(name)).collect();
                if files.is_empty() {
                    files.push(first);
                }
                files
            }
            None => Vec::new(),
        }
    };
    if paths.is_empty() {
        return;
    }
    recipient.send_paths(paths);
}
