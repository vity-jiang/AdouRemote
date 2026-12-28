#![allow(dead_code, unused_imports, non_snake_case)]
use std::{
    ffi::{c_char, CStr, CString},
    sync::{
        atomic::{AtomicBool, AtomicI32, Ordering::*},
        mpsc, Arc, Mutex, OnceLock,
    },
    thread,
    time::Duration,
};
#[path = "../../rust/src/file_transfer.rs"]
mod file_transfer;
#[path = "../../rust/src/proto.rs"]
mod proto;
#[path = "../../rust/src/session.rs"]
mod session;
#[path = "../../rust/src/tls.rs"]
mod tls;
mod identity {
    include!("../../rust/src/identity.rs");
    pub fn app_home() -> PathBuf {
        super::HOME.get().unwrap().clone().into()
    }
    pub fn load() -> Result<Identity, String> {
        let p = app_home().join("device.der");
        if !p.exists() {
            let id = Identity::ephemeral()?;
            let mut data = (id.cert_der.len() as u32).to_le_bytes().to_vec();
            data.extend(id.cert_der);
            data.extend(id.key_der);
            let tmp = p.with_extension("new");
            fs::write(&tmp, data)
                .and_then(|_| fs::rename(tmp, &p))
                .map_err(|_| "设备标识保存失败")?;
        }
        let data = fs::read(p).map_err(|_| "设备标识读取失败")?;
        let len =
            u32::from_le_bytes(data.get(..4).ok_or("设备标识损坏")?.try_into().unwrap()) as usize;
        if len < 32 || len + 4 >= data.len() {
            return Err("设备标识损坏".into());
        }
        let cert_der = data[4..4 + len].to_vec();
        let digest = sha256_hex(&cert_der);
        Ok(Identity {
            code: device_code(&digest),
            cert_der,
            key_der: data[4 + len..].to_vec(),
            digest,
        })
    }
}
use session::{screens::Screen, UiEvent::*};
static HOME: OnceLock<String> = OnceLock::new();
static ID: OnceLock<Arc<identity::Identity>> = OnceLock::new();
static HOST: Mutex<Option<Arc<session::HostHandle>>> = Mutex::new(None);
static VIEW: Mutex<Option<Arc<session::ViewerHandle>>> = Mutex::new(None);
static GRANT: Mutex<Option<(i32, mpsc::Sender<u8>)>> = Mutex::new(None);
static SERIAL: AtomicI32 = AtomicI32::new(1);
static LOCAL: AtomicBool = AtomicBool::new(false);
extern "C" {
    fn java_call(
        op: i32,
        a: i32,
        b: i32,
        c: i32,
        d: i32,
        buf: *mut u8,
        len: i32,
        text: *const c_char,
    ) -> i32;
}
fn call(op: i32, a: i32, b: i32, c: i32, d: i32, t: &str) -> i32 {
    let t = CString::new(t).unwrap_or_default();
    unsafe { java_call(op, a, b, c, d, std::ptr::null_mut(), 0, t.as_ptr()) }
}
fn bytes(op: i32, id: i32, p: *mut u8, n: usize) -> i32 {
    unsafe { java_call(op, id, 0, 0, 0, p, n as i32, std::ptr::null()) }
}
fn viewer() -> Option<Arc<session::ViewerHandle>> {
    VIEW.lock().unwrap().clone()
}
fn host() -> Option<Arc<session::HostHandle>> {
    HOST.lock().unwrap().clone()
}
fn handle_event(event: session::UiEvent) {
    match event {
        Routed(id, ev) => {
            let Some(_v) = viewer().filter(|v| v.id == id) else {
                return;
            };
            match *ev {
                ViewerOpen {
                    width,
                    height,
                    grant,
                    reply,
                    ctx,
                    ..
                } => {
                    let layout = ctx
                        .views
                        .items
                        .iter()
                        .map(|s| format!("{},{},{},{}", s.left, s.top, s.width, s.height))
                        .collect::<Vec<_>>()
                        .join(";");
                    let ok = call(1, id as i32, width, height, grant as i32, &layout);
                    let _ = reply.send(if ok > 0 { id as isize } else { 0 });
                }
                ViewerStatus(t) => {
                    call(2, id as i32, 0, 0, 0, &t);
                }
                ViewerStats(t) => {
                    call(3, id as i32, 0, 0, 0, &t);
                }
                ViewerDone => {
                    call(4, id as i32, 0, 0, 0, "");
                }
                _ => (),
            }
        }
        HostSharing { owner, reply, .. } => {
            let active =
                host().is_some_and(|h| Arc::ptr_eq(&h, &owner)) && call(6, 0, 0, 0, 0, "") == 1;
            let _ = reply.send(active.then_some(1));
        }
        HostFinished(h) => {
            if host().is_some_and(|x| Arc::ptr_eq(&h, &x)) {
                call(7, 0, 0, 0, 0, "");
            }
        }
        HostStatus(t) => {
            if host().is_some() {
                call(8, 0, 0, 0, 0, &t);
            }
        }
        _ => (),
    }
}
fn relay() -> Option<session::RelayConfig> {
    if LOCAL.load(Acquire) {
        None
    } else {
        session::load_relay()
    }
}
fn action(op: i32, a: i32, b: i32, _c: i32, s: &str) -> Result<String, String> {
    if op == 0 {
        if ID.get().is_none() {
            HOME.set(s.to_owned()).ok();
            LOCAL.store(a != 0, Release);
            let id = identity::load()?;
            ID.set(Arc::new(id)).ok();
            session::wallpaper::purge_legacy();
            if !LOCAL.load(Acquire){session::peers::monitor(ID.get().unwrap().clone(),relay());}
            session::SYNC_CLIP.store(false, Release);
            let rx = session::init_ui_channel();
            thread::spawn(move || {
                for ev in rx {
                    handle_event(ev)
                }
            });
        }
        return Ok(ID.get().unwrap().code.clone());
    }
    let id = ID.get().ok_or("初始化失败")?.clone();
    match op {
        1 => {
            let (pin, invite) = s.split_once('|').ok_or("缺少邀请")?;
            let mut lock = VIEW.lock().unwrap();
            if lock.is_some() || host().is_some() {
                return Err("请先断开连接".into());
            }
            let v = session::start_viewer(
                id,
                relay(),
                invite.to_string(),
                pin.to_string(),
                proto::Quality::from_u8(a as u8).unwrap_or(proto::Quality::Auto),
            )?;
            let n = v.id;
            session::FOCUS.store(n, Release);
            *lock = Some(v);
            return Ok(n.to_string());
        }
        2 => {
            if viewer().is_some() || host().is_some() {
                return Err("请先断开连接".into());
            }
            let h = session::start_host(id, relay())?;
            let invite = h.invitation.clone();
            *HOST.lock().unwrap() = Some(h);
            return Ok(invite);
        }
        3 => {
            if let Some(h) = host() {
                if a != 0 {
                    h.gate.refresh()
                }
                let (pin, ttl) = h.gate.state();
                return Ok(format!("{pin}/{ttl}"));
            }
        }
        4 => {
            let mut g = GRANT.lock().unwrap();
            if g.as_ref().is_some_and(|(n, _)| *n == a) {
                let _ = g.take().unwrap().1.send(b as u8);
            } else {
                return Err("请求已失效".into());
            }
        }
        5 => {
            let h = HOST.lock().unwrap().take();
            let v = VIEW.lock().unwrap().take();
            GRANT.lock().unwrap().take();
            if let Some(h) = h {
                h.stop()
            }
            if let Some(v) = v {
                v.stop()
            }
        }
        6 => {
            if let Some(ctx) = viewer().and_then(|v| v.context()) {
                ctx.choose_display(a as usize)
            }
        }
        12 => if !session::peers::downgrade(&id.digest){return Err("权限未保存，请解除绑定".into())},
        13 => return Ok(session::peers::known(&id.digest,s).map(|key|format!("wallpaper-{}-{key}.bgra",id.digest)).unwrap_or_default()),
        14 => return Ok(session::peers::grant_for(&id.digest,s).to_string()),
        15 => return Ok(session::peers::metadata(&id.digest,s).0),
        9 => return Ok(session::peers::status(s).into()),
        10 => return Ok(session::peers::list(&id.digest,true).into_iter().map(|(key,label)|format!("{key}\t{label}")).collect::<Vec<_>>().join("\n")),
        11 => {
            let key=if s.is_empty(){session::peers::active().ok_or("没有活动连接")?}else{s.to_owned()};
            if !session::peers::revoke(&id.digest,&key){return Err("解绑未保存，请关闭共享并重试".into())}
        }
        7 => session::PLAY_AUDIO.store(a != 0, Release),
        8 => {
            if let Some(ctx) = viewer().and_then(|v| v.context()) {
                tls::send_msg(&ctx.channel, proto::C_KEYFRAME, &[]);
            }
        }
        _ => (),
    }
    Ok(String::new())
}
#[no_mangle]
pub unsafe extern "C" fn ad_action(
    op: i32,
    a: i32,
    b: i32,
    c: i32,
    s: *const c_char,
) -> *mut c_char {
    let input = CStr::from_ptr(s).to_string_lossy();
    let out = action(op, a, b, c, &input).unwrap_or_else(|e| format!("!{e}"));
    CString::new(out).unwrap_or_default().into_raw()
}
#[no_mangle]
pub unsafe extern "C" fn ad_free(s: *mut c_char) {
    drop(CString::from_raw(s))
}
#[no_mangle]
pub extern "C" fn ad_input(id: i32, k: i32, x: i32, y: i32) {
    if let Some(ctx) = viewer()
        .filter(|v| v.id as i32 == id)
        .and_then(|v| v.context())
    {
        if let Some(kind) = proto::EventKind::from_u8(k as u8) {
            ctx.send_cmd(kind, x, y)
        }
    }
}
#[no_mangle]
pub unsafe extern "C" fn ListDisplays(s: *mut Screen, n: i32) -> i32 {
    let size = call(9, 0, 0, 0, 0, "");
    if n < 1 || size <= 0 {
        return 0;
    }
    let (w, h) = (size >> 16, size & 65535);
    *s = Screen {
        id: 1,
        w,
        h,
        pw: w,
        ph: h,
        number: 1,
        ..Default::default()
    };
    1
}
#[no_mangle]
pub unsafe extern "C" fn DisplaysValid(s: *const Screen, n: i32) -> i32 {
    (n == 1 && call(9, 0, 0, 0, 0, "") == ((*s).w << 16 | (*s).h)) as i32
}
mod ui {
    use super::*;
    pub fn ask_grant(origin: &str, _: &str, displays: &mut Vec<Screen>) -> u8 {
        automatic(origin,0,displays)
    }
    pub fn automatic(origin:&str,preset:u8,displays:&mut Vec<Screen>)->u8{
        let (tx, rx) = mpsc::channel();
        let serial = SERIAL.fetch_add(1, Relaxed);
        if host().is_none() {
            return 0;
        }
        *GRANT.lock().unwrap() = Some((serial, tx));
        call(5, serial, preset as i32, 0, 0, origin);
        let answer = rx.recv_timeout(Duration::from_secs(90)).unwrap_or(0);
        GRANT.lock().unwrap().take();
        *displays = session::screens::list();
        answer
    }
    pub fn show_file_offer(o: file_transfer::IncomingOffer, h: file_transfer::FileHandle) {
        h.respond(o.transfer_id, false)
    }
    pub fn cancel_offer(_: isize) {}
}
mod netcfg {
    use std::{io, net::*, sync::Arc};
    pub struct PunchSocket {
        pub socket: Arc<UdpSocket>,
        pub mapped: Option<SocketAddr>,
        pub interface: Option<u32>,
    }
    pub fn lan_sources() -> Vec<Ipv4Addr> {
        crate::identity::local_addresses()
            .into_iter()
            .filter_map(|i| match i {
                IpAddr::V4(v) if !v.is_loopback() => Some(v),
                _ => None,
            })
            .collect()
    }
    pub fn punch_socket(addr: SocketAddr, _: usize) -> io::Result<PunchSocket> {
        Ok(PunchSocket {
            socket: Arc::new(UdpSocket::bind(if addr.is_ipv4() {
                "0.0.0.0:0"
            } else {
                "[::]:0"
            })?),
            mapped: None,
            interface: None,
        })
    }
    pub fn ipv6_socket(_: Option<u32>) -> Option<Arc<UdpSocket>> {
        UdpSocket::bind("[::]:0").ok().map(Arc::new)
    }
}
mod win {
    pub type HWND = isize;
    pub fn tick() -> i64 {
        let mut t = unsafe { std::mem::zeroed::<libc::timespec>() };
        unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut t) };
        t.tv_sec * 1_000_000_000 + t.tv_nsec
    }
    pub fn freq() -> i64 {
        1_000_000_000
    }
    pub fn now_ms() -> i32 {
        (tick() / 1_000_000) as i32
    }
    pub fn clipboard_set_text(_: &str) {}
}
mod control {
    use super::*;
    use proto::EventKind::*;
    pub fn clipboard_hash(s: &str) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        s.hash(&mut h);
        h.finish()
    }
    pub fn is_text_key(k: i32) -> bool {
        matches!(k,32|48..=57|65..=90)
    }
    pub struct InputSink {
        pub plan: session::screens::Plan,
        enabled: bool,
        positioned: bool,
    }
    impl InputSink {
        pub fn new(enabled: bool, _: isize) -> Self {
            Self { plan: Default::default(), enabled, positioned: false }
        }
        pub fn set_enabled(&mut self, v: bool) {
            self.enabled = v;
            if !v { self.release_all(); }
        }
        pub fn release_all(&mut self) {
            self.positioned = false;
            call(10, 7, 0, 0, 0, "");
        }
        pub fn apply_move(&mut self, x: i32, y: i32) {
            if !self.enabled { return; }
            if let Some((u, v)) = self.plan.point(x, y) {
                self.positioned = true;
                call(10, 1, u, v, 0, "");
            }
        }
        pub fn apply_events(&mut self, events: &[proto::InputEvent]) {
            if !self.enabled { return; }
            for ev in events {
                match ev.kind {
                    Move => self.apply_move(ev.x, ev.y),
                    Press | proto::EventKind::Release | Scroll => {
                        if let Some((px, py)) = self.plan.point(ev.x, ev.y) {
                            call(10, 1, px, py, 0, "");
                            self.positioned = true;
                        }
                        if !self.positioned { continue; }
                        let valid = match ev.kind {
                            Press | proto::EventKind::Release => (0..=4).contains(&ev.code),
                            _ => (-2400..=2400).contains(&ev.code),
                        };
                        if valid { call(10, ev.kind as i32, ev.code, 0, 0, ""); }
                    }
                    Reset => self.release_all(),
                    _ => { call(10, ev.kind as i32, ev.code, 0, 0, ""); }
                }
            }
        }
    }
}
mod audio {
    use super::*;
    pub fn capture_loopback<F: Fn(Vec<u8>) + Send + 'static>(_: Arc<AtomicBool>, _: F) {}
    pub fn start_player(id: u64) -> mpsc::Sender<Vec<u8>> {
        let (tx, rx) = mpsc::channel::<Vec<u8>>();
        thread::spawn(move || {
            for mut pkt in rx {
                if session::PLAY_AUDIO.load(Acquire) {
                    bytes(20, id as i32, pkt.as_mut_ptr(), pkt.len());
                }
            }
        });
        tx
    }
}
mod media {
    use super::*;
    pub fn install_crash_log(_: &std::path::Path) {}
    pub struct Media {
        pub width: i32,
        pub height: i32,
        pub hz: i32,
        pub bits: i32,
        id: i32,
        buf: Vec<u8>,
    }
    impl Media {
        pub fn start_displays(
            p: &session::screens::Plan,
            fps: i32,
            bits: i32,
        ) -> Result<Self, String> {
            if !p.valid() || call(11, p.w, p.h, fps, bits, "") != 1 {
                return Err("无法启动屏幕编码器".into());
            }
            Ok(Self {
                width: p.w,
                height: p.h,
                hz: fps,
                bits,
                id: 0,
                buf: vec![0; 8 * 1024 * 1024],
            })
        }
        pub fn start_view(
            hwnd: isize,
            w: i32,
            h: i32,
            fps: i32,
            bits: i32,
        ) -> Result<Self, String> {
            let id = hwnd as i32;
            if call(12, id, w, h, fps, "") != 1 {
                return Err("无法启动 H.264 解码器".into());
            }
            Ok(Self {
                width: w,
                height: h,
                hz: fps,
                bits,
                id,
                buf: vec![],
            })
        }
        pub fn next_frame(&mut self) -> Result<Option<(&[u8], i32)>, String> {
            let n = bytes(13, 0, self.buf.as_mut_ptr(), self.buf.len());
            if n < 0 || n as usize > self.buf.len() {
                return Err("共享已停止".into());
            }
            if n == 0 {
                return Ok(None);
            }
            Ok(Some((&self.buf[..n as usize], win::now_ms())))
        }
        pub fn present(&mut self, data: &[u8]) -> bool {
            bytes(14, self.id, data.as_ptr() as *mut _, data.len()) > 0
        }
        pub fn force_keyframe(&mut self) {
            call(15, 0, 0, 0, 0, "");
        }
        pub fn set_bitrate(&mut self, bps: i32) -> bool {
            if self.bits == bps {
                return true;
            }
            if call(16, bps, 0, 0, 0, "") == 1 {
                self.bits = bps;
                true
            } else {
                false
            }
        }
        pub fn pace_us(us: i32) {
            if us > 0 {
                thread::sleep(Duration::from_micros(us as u64))
            }
        }
    }
    impl Drop for Media {
        fn drop(&mut self) {
            call(17, self.id, 0, 0, 0, "");
        }
    }
}
