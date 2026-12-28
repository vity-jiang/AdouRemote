//! macOS adapters. The wire format, consent gate, authentication and QUIC
//! sessions are shared with the Windows client.
#![allow(dead_code, non_snake_case)]
#[path = "../rust/src/file_transfer.rs"]
mod file_transfer;
#[path = "../rust/src/identity.rs"]
mod identity;
mod latency;
#[path = "../rust/src/media.rs"]
mod media;
#[path = "../rust/src/proto.rs"]
mod proto;
#[path = "../rust/src/session.rs"]
mod session;
#[path = "../rust/src/tls.rs"]
mod tls;
use identity::Identity;
use session::{HostHandle, UiEvent, ViewerHandle};
use std::{
    ffi::{c_char, CStr, CString},
    sync::{atomic::Ordering, mpsc, Arc, Mutex, OnceLock},
};

extern "C" {
    fn MacAutomatic(mode:u8)->u8;
    fn MacGrant(
        origin: *const c_char,
        list: *const session::screens::Screen,
        n: i32,
        selected: *mut u32,
    ) -> u8;
    fn MacReport(event: i32, value: *const c_char);
    fn MacRoute(id: u64);
    fn MacOpen(
        id: u64,
        peer: *const c_char,
        w: i32,
        h: i32,
        grant: i32,
        list: *const session::screens::Screen,
        n: i32,
    ) -> isize;
    fn MacSharing(text: *const c_char) -> isize;
    fn MacPin(pin: *const c_char, seconds: u32);
    fn MacClipboard(text: *const c_char);
    fn MacInject(kind: i32, x: i32, y: i32);
    fn MacOffer(id: u64, text: *const c_char);
    fn MacCancelOffer(id: u64);
    fn MacLoadIdentity(out: *mut u8, capacity: i32) -> i32;
    fn MacSaveIdentity(data: *const u8, n: i32) -> i32;
    fn MacPlay(data: *const i16, frames: i32);
}
// One replaceable report, scoped to the exact host session. The main thread
// does all AppKit updates and never presents statistics from a previous call.
static FEEDBACK: Mutex<Option<(std::sync::Weak<session::HostCtx>, String)>> = Mutex::new(None);
fn host_feedback(ctx: &Arc<session::HostCtx>, text: String) {
    *FEEDBACK.lock().unwrap() = Some((Arc::downgrade(ctx), text));
}
fn strz(s: &str) -> CString {
    CString::new(s.replace('\0', "")).unwrap()
}
unsafe fn string(s: *const c_char) -> String {
    if s.is_null() {
        String::new()
    } else {
        CStr::from_ptr(s).to_string_lossy().into_owned()
    }
}
fn report(k: i32, s: &str) {
    unsafe { MacReport(k, strz(s).as_ptr()) }
}
fn load_mac_identity() -> Result<Identity, String> {
    let mut buf = vec![0; 65536];
    let n = unsafe { MacLoadIdentity(buf.as_mut_ptr(), buf.len() as i32) };
    if n == 0 {
        let id = Identity::ephemeral()?;
        let mut data = (id.cert_der.len() as u32).to_le_bytes().to_vec();
        data.extend_from_slice(&id.cert_der);
        data.extend_from_slice(&id.key_der);
        if unsafe { MacSaveIdentity(data.as_ptr(), data.len() as i32) } != 1 {
            return Err("无法在钥匙串保存设备身份，请检查钥匙串权限并重新打开。".into());
        }
        return Ok(id);
    }
    if n <= 4 || n as usize > buf.len() {
        return Err("无法读取钥匙串中的设备身份。".into());
    }
    let len = u32::from_le_bytes(buf[..4].try_into().unwrap()) as usize;
    if len == 0 || len + 4 >= n as usize {
        return Err("设备身份数据不完整。".into());
    }
    let cert_der = buf[4..4 + len].to_vec();
    let key_der = buf[4 + len..n as usize].to_vec();
    let digest = identity::sha256_hex(&cert_der);
    let code = identity::device_code(&digest);
    Ok(Identity {
        cert_der,
        key_der,
        digest,
        code,
    })
}
mod netcfg {
    use crate::session::direct::{preferred_route, UDP_ETHERNET};
    use std::{
        io,
        net::{Ipv4Addr, SocketAddr, UdpSocket},
        os::fd::AsRawFd,
        sync::{atomic::Ordering, Arc},
    };
    extern "C" {
        fn MacPhysicalRoutes(wired: *mut u32, wifi: *mut u32);
    }
    fn bind_interface(sock: &UdpSocket, index: u32, ipv6: bool) -> io::Result<()> {
        let (level, opt) = if ipv6 {
            (libc::IPPROTO_IPV6, libc::IPV6_BOUND_IF)
        } else {
            (libc::IPPROTO_IP, libc::IP_BOUND_IF)
        };
        let rc = unsafe {
            libc::setsockopt(
                sock.as_raw_fd(), level, opt, (&index as *const u32).cast(),
                std::mem::size_of::<u32>() as libc::socklen_t,
            )
        };
        if rc == 0 { Ok(()) } else { Err(io::Error::last_os_error()) }
    }
    pub fn lan_sources() -> Vec<Ipv4Addr> {
        crate::identity::local_addresses()
            .into_iter()
            .filter_map(|ip| match ip {
                std::net::IpAddr::V4(a) if !a.is_loopback() => Some(a),
                _ => None,
            })
            .collect()
    }
    pub struct PunchSocket {
        pub socket: Arc<UdpSocket>,
        pub mapped: Option<SocketAddr>,
        pub interface: Option<u32>,
    }
    pub fn punch_socket(hub: SocketAddr, round: usize) -> io::Result<PunchSocket> {
        let sock = UdpSocket::bind(if hub.is_ipv4() { "0.0.0.0:0" } else { "[::]:0" })?;
        let mut chosen = None;
        if UDP_ETHERNET.load(Ordering::Acquire) && hub.is_ipv4() && !hub.ip().is_loopback() && round < 2 {
            let (mut wired, mut wifi) = (0, 0);
            unsafe { MacPhysicalRoutes(&mut wired, &mut wifi) };
            let routes: Vec<_> = [(wired, "ethernet"), (wifi, "wifi")]
                .into_iter().filter(|(idx, _)| *idx != 0).collect();
            chosen = preferred_route(&routes, round)
                .filter(|&(idx, _)| bind_interface(&sock, idx, false).is_ok());
        }
        crate::identity::log_event("p2p.interface", &format!(
            "{} round={}", chosen.map_or("system", |p| p.1), round + 1
        ));
        Ok(PunchSocket {
            socket: Arc::new(sock),
            mapped: None,
            interface: chosen.map(|p| p.0),
        })
    }
    pub fn ipv6_socket(index: Option<u32>) -> Option<Arc<UdpSocket>> {
        let probe = UdpSocket::bind("[::]:0").ok()?;
        if let Some(idx) = index {
            bind_interface(&probe, idx, true).ok()?;
        }
        probe.connect("[2001:4860:4860::8888]:80").ok()?;
        let sock = UdpSocket::bind((probe.local_addr().ok()?.ip(), 0)).ok()?;
        if let Some(idx) = index {
            bind_interface(&sock, idx, true).ok()?;
        }
        Some(Arc::new(sock))
    }
}
#[no_mangle]
pub extern "C" fn ad_load_ethernet() -> i32 {
    session::direct::load_preference(false) as i32
}
#[no_mangle]
pub extern "C" fn ad_set_ethernet(on: i32) -> i32 {
    session::direct::set_preference(on != 0).is_ok() as i32
}
mod win {
    pub type HWND = isize;
    pub fn tick() -> i64 {
        let mut ts = libc::timespec {
            tv_sec: 0,
            tv_nsec: 0,
        };
        unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut ts) };
        ts.tv_sec * 1_000_000_000 + ts.tv_nsec
    }
    pub fn freq() -> i64 {
        1_000_000_000
    }
    pub fn now_ms() -> i32 {
        (tick() / 1_000_000) as i32
    }
    pub fn clipboard_set_text(s: &str) {
        unsafe { super::MacClipboard(super::strz(s).as_ptr()) }
    }
}
mod control {
    use crate::proto::{InputEvent, EventKind::*};
    use std::collections::HashSet;
    pub fn clipboard_hash(s: &str) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        s.hash(&mut h);
        h.finish()
    }
    pub fn is_text_key(v: i32) -> bool {
        matches!(v,32|48..=57|65..=90|96..=111|186..=192|219..=222|226)
    }
    pub struct InputSink {
        pub plan: crate::session::screens::Plan,
        positioned: bool,
        enabled: bool,
        keys: HashSet<i32>,
        buttons: HashSet<i32>,
    }
    impl InputSink {
        pub fn new(enabled: bool, _: isize) -> Self {
            Self {
                enabled,
                plan: Default::default(),
                positioned: false,
                keys: HashSet::new(),
                buttons: HashSet::new(),
            }
        }
        pub fn set_enabled(&mut self, e: bool) {
            if !e { self.release_all(); }
            self.enabled = e;
        }
        pub fn release_all(&mut self) {
            self.positioned = false;
            unsafe { super::MacInject(Reset as i32, 0, 0) }
            for k in self.keys.drain() { unsafe { super::MacInject(KeyUp as i32, k, 0) } }
            for b in self.buttons.drain() { unsafe { super::MacInject(Release as i32, b, 0) } }
        }
        pub fn apply_move(&mut self, x: i32, y: i32) {
            if !self.enabled { return; }
            if let Some((px, py)) = self.plan.point(x, y) {
                self.positioned = true;
                unsafe { super::MacInject(Move as i32, px, py) }
            }
        }
        pub fn apply_events(&mut self, events: &[InputEvent]) {
            if !self.enabled { return; }
            for ev in events {
                match ev.kind {
                    Move => self.apply_move(ev.x, ev.y),
                    Press => {
                        if let Some((px, py)) = self.plan.point(ev.x, ev.y) {
                            self.positioned = true;
                            unsafe { super::MacInject(Move as i32, px, py) }
                        }
                        if (0..=2).contains(&ev.code) && self.positioned && self.buttons.insert(ev.code) {
                            unsafe { super::MacInject(Press as i32, ev.code, 0) }
                        }
                    }
                    Release => {
                        if let Some((px, py)) = self.plan.point(ev.x, ev.y) {
                            unsafe { super::MacInject(Move as i32, px, py) }
                        }
                        if self.buttons.remove(&ev.code) {
                            unsafe { super::MacInject(Release as i32, ev.code, 0) }
                        }
                    }
                    Scroll => {
                        if (-2400..=2400).contains(&ev.code) && self.positioned {
                            unsafe { super::MacInject(Scroll as i32, ev.code, 0) }
                        }
                    }
                    KeyDown if (8..=222).contains(&ev.code) && !matches!(ev.code, 91 | 92 | 123) => {
                        if self.keys.insert(ev.code) { unsafe { super::MacInject(KeyDown as i32, ev.code, 0) } }
                    }
                    KeyUp => {
                        if self.keys.remove(&ev.code) { unsafe { super::MacInject(KeyUp as i32, ev.code, 0) } }
                    }
                    Text if (32..=65535).contains(&ev.code) && ev.code != 127 => {
                        unsafe { super::MacInject(Text as i32, ev.code, 0) }
                    }
                    Reset => self.release_all(),
                    _ => {}
                }
            }
        }
    }
}
mod audio {
    use opus::{Application, Bitrate, Channels, Decoder, Encoder};
    use std::{
        sync::{
            atomic::{AtomicBool, Ordering},
            mpsc, Arc, Mutex,
        },
        thread,
        time::Duration,
    };
    static CAP: Mutex<Option<mpsc::SyncSender<Vec<i16>>>> = Mutex::new(None);
    #[no_mangle]
    pub unsafe extern "C" fn ad_audio(data: *const i16, count: i32) {
        if data.is_null() || count <= 0 || count > 32768 {
            return;
        }
        if let Ok(g) = CAP.try_lock() {
            if let Some(tx) = g.as_ref() {
                let _ = tx.try_send(std::slice::from_raw_parts(data, count as usize).to_vec());
            }
        }
    }
    pub fn capture_loopback<F: Fn(Vec<u8>) + Send + 'static>(stop: Arc<AtomicBool>, send: F) {
        let (tx, rx) = mpsc::sync_channel::<Vec<i16>>(8);
        *CAP.lock().unwrap() = Some(tx);
        thread::spawn(move || {
            let Ok(mut enc) = Encoder::new(48000, Channels::Stereo, Application::LowDelay) else {
                return;
            };
            let _ = enc.set_bitrate(Bitrate::Bits(96000));
            let mut pcm = Vec::new();
            while !stop.load(Ordering::Acquire) {
                match rx.recv_timeout(Duration::from_millis(60)) {
                    Ok(v) => pcm.extend_from_slice(&v),
                    Err(mpsc::RecvTimeoutError::Timeout) => continue,
                    Err(_) => break,
                }
                while pcm.len() >= 1920 {
                    if let Ok(bytes) = enc.encode_vec(&pcm[..1920], 400) {
                        send(bytes)
                    }
                    pcm.drain(..1920);
                }
            }
        });
    }
    pub fn start_player(id: u64) -> mpsc::Sender<Vec<u8>> {
        let (tx, rx) = mpsc::channel::<Vec<u8>>();
        thread::spawn(move || {
            let Ok(mut decoder) = Decoder::new(48000, Channels::Stereo) else {
                return;
            };
            let mut pcm = [0i16; 11520];
            for pkt in rx {
                if crate::session::FOCUS.load(Ordering::Acquire) != id {
                    continue;
                }
                if let Ok(n) = decoder.decode(&pkt, &mut pcm, false) {
                    unsafe { super::MacPlay(pcm.as_ptr(), n as i32) }
                }
            }
        });
        tx
    }
}
mod ui {
    use super::*;
    pub fn ask_grant(origin: &str, _: &str, displays: &mut Vec<session::screens::Screen>) -> u8 {
        let mut mask = 0;
        let grant = unsafe {
            MacGrant(
                strz(origin).as_ptr(),
                displays.as_ptr(),
                displays.len() as i32,
                &mut mask,
            )
        };
        session::screens::select(displays, mask);
        if displays.is_empty() {
            0
        } else {
            grant
        }
    }
    pub fn show_file_offer(offer: file_transfer::IncomingOffer, h: file_transfer::FileHandle) {
        let id = offer.transfer_id;
        let token = TOKEN.fetch_add(1, Ordering::Relaxed);
        OFFERS.lock().unwrap().push((token, id, h.clone()));
        if !h.attach_prompt(id, token as isize) {
            OFFERS.lock().unwrap().retain(|v| v.0 != token);
            return;
        }
        let names = offer
            .files
            .iter()
            .take(4)
            .map(|f| f.0.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        let msg = format!(
            "共 {} 个文件 · {}\n{}\n保存到 {}",
            offer.files.len(),
            file_transfer::format_size(offer.total_size),
            names,
            offer.save_root.display()
        );
        let msg = if let Some(peer) = offer.peer {
            format!("来自设备 {peer}\n{msg}")
        } else {
            msg
        };
        unsafe { MacOffer(token, strz(&msg).as_ptr()) }
    }
    pub fn cancel_offer(id: isize) {
        OFFERS.lock().unwrap().retain(|v| v.0 != id as u64);
        unsafe { MacCancelOffer(id as u64) }
    }
}

static ID: OnceLock<Arc<Identity>> = OnceLock::new();
static EVENTS: Mutex<Option<mpsc::Receiver<UiEvent>>> = Mutex::new(None);
static HOST: Mutex<Option<Arc<HostHandle>>> = Mutex::new(None);
static VIEWS: Mutex<Vec<Arc<ViewerHandle>>> = Mutex::new(Vec::new());
static OFFERS: Mutex<Vec<(u64, u64, file_transfer::FileHandle)>> = Mutex::new(Vec::new());
static TOKEN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
thread_local! {pub static RENDER_ID:std::cell::Cell<u64>=const{std::cell::Cell::new(0)};}
fn find(id: u64) -> Option<Arc<ViewerHandle>> {
    VIEWS.lock().unwrap().iter().find(|v| v.id == id).cloned()
}
fn context() -> Option<Arc<session::ViewerCtx>> {
    viewer()?.context()
}
fn session_files(sid: u64) -> Option<file_transfer::FileHandle> {
    if sid == 0 {
        return host()?.files.lock().unwrap().clone();
    }
    find(sid)?.context()?.files.lock().unwrap().clone()
}
#[no_mangle]
pub extern "C" fn ad_focus(id: u64) {
    session::FOCUS.store(id, Ordering::Release);
}
#[no_mangle]
pub extern "C" fn ad_end(id: u64) {
    if let Some(v) = find(id) {
        v.stop()
    }
}
fn host() -> Option<Arc<HostHandle>> {
    HOST.lock().unwrap().clone()
}
fn viewer() -> Option<Arc<ViewerHandle>> {
    find(session::FOCUS.load(Ordering::Acquire))
}
#[no_mangle]
pub extern "C" fn ad_boot() -> i32 {
    identity::start_diagnostics();
    let _ = rustls::crypto::ring::default_provider().install_default();
    session::SYNC_CLIP.store(false, Ordering::Release);
    *EVENTS.lock().unwrap() = Some(session::init_ui_channel());
    match Identity::load_or_create() {
        Ok(id) => {
            report(1, &id.code);
            let _ = ID.set(Arc::new(id));
            session::wallpaper::purge_legacy();
            session::peers::monitor(ID.get().unwrap().clone(),session::load_relay());
            1
        }
        Err(e) => {
            report(2, &e);
            0
        }
    }
}
#[no_mangle]
pub unsafe extern "C" fn ad_preview_path(code:*const c_char)->*mut c_char {
    let path=ID.get().and_then(|id|{
        let key=session::peers::known(&id.digest,&string(code))?;
        Some(session::peers::wallpaper_path(&id.digest,&key))
    }).unwrap_or_default();
    strz(&path.to_string_lossy()).into_raw()
}
#[no_mangle]
pub extern "C" fn ad_devices(inbound:i32)->*mut c_char {
    let mut data=String::new();
    if let Some(id)=ID.get(){
        let rows=if inbound==0{session::peers::recent(&id.digest)}else{session::peers::list(&id.digest,true)};
        for (key,label) in rows{
            data.push_str(&format!("{key}\t{label}\n"));
        }
    }
    strz(&data).into_raw()
}
#[no_mangle]
pub extern "C" fn ad_placeholder()->*const u8 {session::wallpaper::placeholder().as_ptr()}
#[no_mangle]
pub unsafe extern "C" fn ad_summary(code:*const c_char)->*mut c_char {
    let mut text=String::new();
    if let Some(id)=ID.get(){
        let code=string(code);
        let (device,when)=session::peers::metadata(&id.digest,&code);
        let mode=match session::peers::grant_for(&id.digest,&code){1=>"上次仅查看",2=>"上次允许控制",_=>"连接时核验权限"};
        text=format!("{mode}\t{device}\t{when}");
    }
    strz(&text).into_raw()
}
#[no_mangle]
pub unsafe extern "C" fn ad_release_list(data:*mut c_char){drop(CString::from_raw(data))}
#[no_mangle]
pub unsafe extern "C" fn ad_revoke(key:*const c_char)->i32{
    let Some(id)=ID.get() else{return 0};
    let key=if key.is_null(){session::peers::active().unwrap_or_default()}else{string(key)};
    (!key.is_empty() && session::peers::revoke(&id.digest,&key)) as i32
}
#[no_mangle]
pub extern "C" fn ad_start() -> i32 {
    let Some(id) = ID.get() else { return 0 };
    if host().is_some() || !VIEWS.lock().unwrap().is_empty() {
        return 0;
    }
    match session::start_host(id.clone(), session::load_relay()) {
        Ok(h) => {
            *HOST.lock().unwrap() = Some(h);
            1
        }
        Err(e) => {
            report(2, &e);
            0
        }
    }
}
#[no_mangle]
pub unsafe extern "C" fn ad_connect(code: *const c_char, pin: *const c_char, quality: u8) -> u64 {
    let Some(id) = ID.get() else { return 0 };
    if host().is_some() {
        return 0;
    }
    if let Ok(inv) = identity::Invitation::parse(&string(code)) {
        if VIEWS.lock().unwrap().iter().any(|v| v.peer == inv.id) {
            report(2, "该设备已连接");
            return 0;
        }
    }
    match session::start_viewer(
        id.clone(),
        session::load_relay(),
        string(code),
        string(pin),
        proto::Quality::from_u8(quality).unwrap_or(proto::Quality::Auto),
    ) {
        Ok(v) => {
            let id = v.id;
            VIEWS.lock().unwrap().push(v);
            id
        }
        Err(e) => {
            report(2, &e);
            0
        }
    }
}
#[no_mangle]
pub extern "C" fn ad_stop() {
    if let Some(h) = HOST.lock().unwrap().take() {
        h.stop()
    }
    for v in VIEWS.lock().unwrap().clone() {
        v.stop()
    }
}
#[no_mangle]
pub extern "C" fn ad_refresh() {
    if let Some(h) = host() {
        h.gate.refresh()
    }
}
#[no_mangle]
pub extern "C" fn ad_copy() {
    if let Some(h) = host() {
        report(7, &h.invitation)
    }
}
#[no_mangle]
pub extern "C" fn ad_poll() {
    let update = FEEDBACK.lock().unwrap().take();
    if let Some((owner, text)) = update {
        if owner.upgrade().is_some_and(|o| {
            !o.stop.load(Ordering::Acquire)
                && session::HOST_CTX
                    .lock()
                    .unwrap()
                    .as_ref()
                    .is_some_and(|c| Arc::ptr_eq(c, &o))
        }) {
            report(9, &text);
        }
    }
    for _ in 0..64 {
        let event = EVENTS
            .lock()
            .unwrap()
            .as_ref()
            .and_then(|q| q.try_recv().ok());
        let (sid, event) = match event {
            Some(UiEvent::Routed(id, ev)) => (id, Some(*ev)),
            other => (0, other),
        };
        unsafe { MacRoute(sid) }
        match event {
            None => break,
            Some(UiEvent::HostStatus(s)) => {
                if viewer().is_none() {
                    report(2, &s)
                }
            }
            Some(UiEvent::HostSharing { owner, text, reply }) => {
                let ptr = if host().is_some_and(|h| Arc::ptr_eq(&h, &owner)) {
                    unsafe { MacSharing(strz(text).as_ptr()) }
                } else {
                    0
                };
                let _ = reply.send((ptr != 0).then_some(ptr));
            }
            Some(UiEvent::HostFinished(h)) => {
                if host().is_some_and(|cur| Arc::ptr_eq(&cur, &h)) {
                    ad_stop();
                    report(3, "本次共享已结束")
                }
            }
            Some(UiEvent::ViewerStatus(s)) => report(2, &s),
            Some(UiEvent::Clipboard(text)) if session::FOCUS.load(Ordering::Acquire) == sid => {
                report(10, &text)
            }
            Some(UiEvent::ViewerStats(s)) => report(4, &latency::viewer_stats(&s)),
            Some(UiEvent::ViewerDone) => {
                VIEWS.lock().unwrap().retain(|v| v.id != sid);
                report(5, "");
            }
            Some(UiEvent::ViewerOpen {
                ctx,
                width,
                height,
                grant,
                reply,
                ..
            }) => {
                let ptr = if let Some(v) = find(sid).filter(|v| !v.stop.load(Ordering::Acquire)) {
                    unsafe {
                        MacOpen(
                            sid,
                            strz(&v.peer).as_ptr(),
                            width,
                            height,
                            grant as i32,
                            ctx.views.items.as_ptr(),
                            ctx.views.items.len() as i32,
                        )
                    }
                } else {
                    0
                };
                let _ = reply.send(ptr);
            }
            Some(UiEvent::FileTransfer(ev)) => {
                use file_transfer::FileEvent::*;
                match ev {
                    Status { text, .. } | Finished { text, .. } => report(6, &text),
                    PeerRequestedFiles => report(8, "对方请求你发送文件"),
                    Progress {
                        done_bytes,
                        total_bytes,
                        ..
                    } => report(
                        6,
                        &format!(
                            "已传输 {} / {}",
                            file_transfer::format_size(done_bytes),
                            file_transfer::format_size(total_bytes)
                        ),
                    ),
                }
            }
            _ => {}
        }
    }
    if let Some(h) = host() {
        let (pin, seconds) = h.gate.state();
        unsafe { MacPin(strz(&pin).as_ptr(), seconds) }
    }
}
#[no_mangle]
pub extern "C" fn ad_display(i: i32, x: i32, y: i32) -> i32 {
    let ctx = context();
    if let Some(ctx) = ctx {
        if !ctx.closed.load(Ordering::Acquire) && ctx.views.items.len() > 1 {
            let target = if i < 0 {
                ctx.views.hit(x, y)
            } else {
                Some(i as usize)
            };
            if let Some(index) = target.filter(|v| *v <= ctx.views.items.len()) {
                ctx.choose_display(index);
                return index as i32;
            }
        }
    }
    -1
}
#[no_mangle]
pub extern "C" fn ad_event(sid: u64, kind: u8, x: i32, y: i32) {
    if let Some(kind) = proto::EventKind::from_u8(kind) {
        if sid != session::FOCUS.load(Ordering::Acquire) {
            return;
        }
        let ctx = context();
        if let Some(ctx) = ctx {
            ctx.send_cmd(kind, x, y)
        }
    }
}
#[no_mangle]
pub extern "C" fn ad_options(clip: i32, sound: i32) {
    session::SYNC_CLIP.store(clip != 0, Ordering::Release);
    session::PLAY_AUDIO.store(sound != 0, Ordering::Release);
}
#[no_mangle]
pub unsafe extern "C" fn ad_clip(text: *const c_char) {
    if !session::SYNC_CLIP.load(Ordering::Acquire) {
        return;
    }
    let s = string(text);
    if s.is_empty() || s.len() > 2 * 1024 * 1024 {
        return;
    }
    let h = control::clipboard_hash(&s);
    if let Some(c) = session::HOST_CTX.lock().unwrap().as_ref() {
        if c.last_clip.swap(h, Ordering::Relaxed) != h {
            tls::send_msg(&c.channel, proto::H_CLIP, s.as_bytes())
        }
    }
    if let Some(c) = context().filter(|c| c.control) {
        if c.last_clip.swap(h, Ordering::Relaxed) != h {
            tls::send_msg(&c.channel, proto::C_CLIP, s.as_bytes())
        }
    }
}
#[no_mangle]
pub unsafe extern "C" fn ad_files(sid: u64, paths: *const *const c_char, n: usize) {
    if paths.is_null() || n == 0 || n > 10000 {
        return;
    }
    let items = std::slice::from_raw_parts(paths, n)
        .iter()
        .map(|&p| std::path::PathBuf::from(string(p)))
        .collect();
    if let Some(h) = session_files(sid) {
        h.send_paths(items)
    } else {
        report(6, "文件通道尚未就绪")
    }
}
#[no_mangle]
pub extern "C" fn ad_file_action(kind: i32, id: u64) {
    if kind <= 1 {
        let found = {
            let mut list = OFFERS.lock().unwrap();
            list.iter()
                .position(|v| v.0 == id)
                .map(|i| list.swap_remove(i))
        };
        if let Some((token, transfer, h)) = found {
            h.detach_prompt(transfer, token as isize);
            h.respond(transfer, kind == 1);
        }
    } else if let Some(h) = session_files(id) {
        if kind == 2 {
            h.request_files()
        } else if kind == 3 {
            h.cancel()
        }
    }
}
#[no_mangle]
pub extern "C" fn ad_request_idr() {
    if let Some(c) = RENDER_ID.with(|i| {
        if i.get() == 0 {
            context()
        } else {
            find(i.get())?.context()
        }
    }) {
        tls::send_msg(&c.channel, proto::C_KEYFRAME, &[])
    }
}
