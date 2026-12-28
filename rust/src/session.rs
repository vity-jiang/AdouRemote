#![allow(dead_code)]
#[path = "screens.rs"]
pub mod screens;
#[cfg(windows)]
#[path="video_options.rs"]
pub(crate) mod video_options;
#[path="peers.rs"] pub mod peers;
#[path="wallpaper.rs"] pub mod wallpaper;
use crate::audio;
use crate::control::{clipboard_hash, is_text_key, InputSink};
use crate::file_transfer::{self, FileEvent};
use crate::identity::{self, Identity, Invitation};
use crate::media::Media;
use crate::proto::*;
use crate::tls::{self, send_msg, Channel, PinMode, TlsIdentity};
use crate::win;
use aes_gcm::aead::generic_array::GenericArray;
use aes_gcm::aead::{Aead, AeadInPlace};
use aes_gcm::{Aes256Gcm, KeyInit};
use hmac::{Hmac, Mac};
use sha2::Sha256;
use std::collections::{HashMap, VecDeque};
use std::fs;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, TcpListener, TcpStream, UdpSocket};
#[cfg(windows)]
use std::os::windows::io::AsRawSocket;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicIsize, AtomicU32, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant};

pub const GRANT_REJECT: u8 = 0;
pub const GRANT_WATCH: u8 = 1;
pub const GRANT_CONTROL: u8 = 2;

#[derive(Clone, Debug)]
pub struct RelayConfig {
    pub addr: SocketAddr,
    pub fingerprint: String,
    pub use_udp: bool,
    pub use_websocket: bool,
}

const EMBEDDED_RELAY: &str = include_str!("../../relay.txt");

fn parse_relay(text: &str) -> Option<RelayConfig> {
    let lines: Vec<&str> = text
        .lines()
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .collect();
    if lines.len() < 3 || lines.len() > 5 {
        return None;
    }
    let ip: IpAddr = lines[0].parse().ok()?;
    let port: u16 = lines[1].parse().ok()?;
    let fp = lines[2].to_uppercase();
    if fp.len() != 64 || !fp.chars().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    let flags: Vec<String> = lines[3..].iter().map(|s| s.to_lowercase()).collect();
    if flags.iter().any(|f| f != "p2p" && f != "ws") {
        return None;
    }
    Some(RelayConfig {
        addr: SocketAddr::new(ip, port),
        fingerprint: fp,
        use_udp: flags.iter().any(|f| f == "p2p"),
        use_websocket: flags.iter().any(|f| f == "ws"),
    })
}

pub fn load_relay() -> Option<RelayConfig> {
    let mut texts = Vec::new();
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            if let Ok(text) = fs::read_to_string(dir.join("relay.txt")) {
                texts.push(text);
            }
        }
    }
    texts.push(EMBEDDED_RELAY.to_string());
    if let Ok(text) = fs::read_to_string(identity::app_home().join("relay.txt")) {
        texts.push(text);
    }
    texts.iter().find_map(|t| parse_relay(t))
}

pub enum UiEvent {
    #[cfg(windows)]
    WallpaperSaved(String),
    Routed(u64, Box<UiEvent>),
    Clipboard(String),
    HostStarted {
        handle: Arc<HostHandle>,
        invitation: String,
    },
    HostSharing {
        owner: Arc<HostHandle>,
        text: &'static str,
        reply: Sender<Option<win::HWND>>,
    },
    HostFinished(Arc<HostHandle>),
    HostStatus(String),
    ViewerOpen {
        ctx: Arc<ViewerCtx>,
        width: i32,
        height: i32,
        fps: i32,
        bits: i32,
        grant: u8,
        reply: Sender<isize>,
    },
    ViewerStats(String),
    ViewerStatus(String),
    ViewerDone,
    FileTransfer(FileEvent),
}

static UI_TX: Mutex<Option<Sender<UiEvent>>> = Mutex::new(None);
pub static HOME_HWND: AtomicIsize = AtomicIsize::new(0);

pub fn init_ui_channel() -> Receiver<UiEvent> {
    let (tx, rx) = mpsc::channel();
    *UI_TX.lock().unwrap() = Some(tx);
    rx
}

pub fn post(ev: UiEvent) {
    let sent = if let Ok(g) = UI_TX.lock() {
        if let Some(tx) = g.as_ref() {
            tx.send(ev).is_ok()
        } else {
            false
        }
    } else {
        false
    };
    if sent {
        #[cfg(windows)]
        let h = HOME_HWND.load(Ordering::Relaxed);
        #[cfg(windows)]
        if h != 0 {
            unsafe {
                win::PostMessageW(h, win::WM_APP + 1, 0, 0);
            }
        }
    }
}

pub struct Gate {
    inner: Mutex<GateInner>,
}
struct GateInner {
    code: String,
    born: Instant,
    failures: u32,
    retry_after: Instant,
}
impl Gate {
    pub fn refresh(&self) {
        Self::rotate(&mut self.inner.lock().unwrap());
    }
    pub fn new() -> Self {
        Gate {
            inner: Mutex::new(GateInner {
                code: identity::random_pin(),
                born: Instant::now(),
                failures: 0,
                retry_after: Instant::now(),
            }),
        }
    }
    fn rotate(g: &mut GateInner) {
        g.code = identity::random_pin();
        g.born = Instant::now();
    }
    pub fn state(&self) -> (String, u32) {
        let mut g = self.inner.lock().unwrap();
        if g.born.elapsed().as_secs() >= 300 {
            Self::rotate(&mut g);
        }
        let remain = 300u64.saturating_sub(g.born.elapsed().as_secs());
        (g.code.clone(), remain as u32)
    }
    pub fn consume(&self, input: &str) -> bool {
        let mut g = self.inner.lock().unwrap();
        if g.born.elapsed().as_secs() >= 300 {
            Self::rotate(&mut g);
            return false;
        }
        if Instant::now() < g.retry_after {return false;}
        if input == g.code {
            g.failures = 0;
            Self::rotate(&mut g);
            true
        } else {
            g.failures += 1;
            if g.failures >= 5 {
                g.retry_after=Instant::now()+Duration::from_secs(30);
                g.failures=0;
                Self::rotate(&mut g);
            }
            false
        }
    }
}

pub struct HostHandle {
    pub gate: Arc<Gate>,
    pub stop: Arc<AtomicBool>,
    pub invitation: String,
    channel: Mutex<Option<Arc<Channel>>>,
    pub files: Mutex<Option<file_transfer::FileHandle>>,
}
impl HostHandle {
    #[cfg(test)]
    pub(crate) fn test_only() -> Self {
        Self {
            gate: Arc::new(Gate::new()),
            stop: Arc::new(AtomicBool::new(false)),
            invitation: String::new(),
            channel: Mutex::new(None),
            files: Mutex::new(None),
        }
    }
    pub fn stop(&self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Ok(mut g) = self.files.lock() {
            if let Some(f) = g.take() {
                f.shutdown();
            }
        }
        if let Ok(g) = self.channel.lock() {
            if let Some(ch) = g.as_ref() {
                ch.close();
            }
        }
    }
}

pub struct HostCtx {
    pub channel: Arc<Channel>,
    input: Arc<udp_input::HostInput>,
    pub last_clip: AtomicU64,
    pub force_key: AtomicBool,
    pub stop: Arc<AtomicBool>,
}

// Disconnects and unwinding must both release keys, stop capture and wake
// the transport. This runs on the input thread after its lock guards unwind.
struct InputCleanup(Arc<HostCtx>);
impl Drop for InputCleanup {
    fn drop(&mut self) {
        let ctx = &self.0;
        ctx.stop.store(true, Ordering::Release);
        ctx.channel.close();
        ctx.input.set_enabled(false);
        if thread::panicking() {
            identity::log_event("host.input", "worker-panic");
        }
    }
}

#[cfg(test)]
pub(crate) fn new_viewer_input(channel: Arc<Channel>) -> Arc<udp_input::InputTx> {
    Arc::new(udp_input::InputTx::new(channel))
}

pub struct ViewerCtx {
    #[cfg(windows)] pub video_mode:u8,
    pub views: screens::Views,
    pub channel: Arc<Channel>,
    pub control: bool,
    pub(crate) input: Arc<udp_input::InputTx>,
    pub(crate) pointer: AtomicU64,
    pub closed: AtomicBool,
    pub last_clip: AtomicU64,
    pub audio: Mutex<Option<Sender<Vec<u8>>>>,
    pub files: Mutex<Option<file_transfer::FileHandle>>,
}
impl ViewerCtx {
    pub fn choose_display(&self, i: usize) {
        if self.closed.load(Ordering::Acquire) {
            return;
        }
        self.send_cmd(EventKind::Reset, 0, 0);
        if self.views.change(i) {
            // A static desktop may not produce another frame after a switch.
            #[cfg(windows)]
            {
                let channel = self.channel.clone();
                thread::spawn(move || {
                    send_msg(&channel, C_KEYFRAME, &[]);
                });
            }
        }
    }
    pub fn send_cmd(&self, kind: EventKind, x: i32, y: i32) {
        if (!self.control
            || self.views.overview()
            || (cfg!(windows) && self.views.index() != self.views.shown.load(Ordering::Acquire)))
            && kind != EventKind::Reset
        {
            return;
        }
        if self.closed.load(Ordering::Relaxed) {
            return;
        }
        if kind == EventKind::Move {
            let (wx, wy) = self.views.wire(x, y);
            self.pointer.store(
                ((wx as u32 as u64) << 32) | (wy as u32 as u64),
                Ordering::Relaxed,
            );
            self.input.start_move(wx, wy);
            return;
        }
        let (px, py) = if matches!(kind, EventKind::Press | EventKind::Release | EventKind::Scroll) {
            let v = self.pointer.load(Ordering::Relaxed);
            ((v >> 32) as u32 as i32, v as u32 as i32)
        } else {
            (0, 0)
        };
        let ev = InputEvent::new(kind, x, px, py);
        self.input
            .send_batch(crate::proto::encode_input_batch(&[ev]));
    }
    pub fn send_files(&self, paths: Vec<PathBuf>) {
        if let Some(h) = self.files.lock().unwrap_or_else(|e| e.into_inner()).clone() {
            h.send_paths(paths);
        }
    }
    pub fn request_files(&self) {
        if let Some(h) = self.files.lock().unwrap_or_else(|e| e.into_inner()).clone() {
            h.request_files();
        }
    }
    pub fn close(&self) {
        self.closed.store(true, Ordering::Relaxed);
        if let Ok(mut g) = self.files.lock() {
            if let Some(f) = g.take() {
                f.shutdown();
            }
        }
        self.channel.close();
    }
}

fn file_confirm_cb(
) -> Arc<dyn Fn(file_transfer::IncomingOffer, file_transfer::FileHandle) + Send + Sync> {
    Arc::new(|offer, handle| crate::ui::show_file_offer(offer, handle))
}

fn file_sink_cb() -> Arc<dyn Fn(FileEvent) + Send + Sync> {
    Arc::new(|ev| post(UiEvent::FileTransfer(ev)))
}

pub static HOST_CTX: Mutex<Option<Arc<HostCtx>>> = Mutex::new(None);
// LAN and Internet listeners serve the same desktop. Only its current owner can
// publish or tear down the session, including while the prompt is displayed.
static HOST_SLOT: Mutex<()> = Mutex::new(());
static NEXT_VIEWER: AtomicU64 = AtomicU64::new(1);
pub static FOCUS: AtomicU64 = AtomicU64::new(0);
fn routed(id: u64, ev: UiEvent) {
    post(UiEvent::Routed(id, Box::new(ev)))
}
pub static PLAY_AUDIO: AtomicBool = AtomicBool::new(true);
pub static SYNC_CLIP: AtomicBool = AtomicBool::new(true);


fn profile_for(quality: Quality) -> (i32, i32, i32, i32) {
    let mut w = 1920;
    let mut h = 1080;
    let fps = 60;
    let mut bits = 6_000_000;
    match quality {
        Quality::Auto => {}
        Quality::Smooth => {
            w = 1280;
            h = 720;
            bits = 4_000_000;
        }
        Quality::Hd => {
            bits = 8_000_000;
        }
        Quality::Ultra => {
            bits = 14_000_000;
        }
        Quality::Uhd4k => {
            w = 3840;
            h = 2160;
            bits = 30_000_000;
        }
    }
    (w, h, fps, bits)
}

// ================= P2P UDP video =================
// Leave room for QUIC DATAGRAM framing on the minimum 1200-byte path.
const UDP_PACKET_MAX: usize = 1120;
const UDP_HEADER: usize = 12;
const UDP_TAG: usize = 16;
const FRAG_HDR: usize = 20;
const FRAG_CHUNK: usize = UDP_PACKET_MAX - UDP_HEADER - UDP_TAG - FRAG_HDR;

#[cfg(windows)]
#[link(name = "ws2_32")]
extern "system" {
    fn setsockopt(s: usize, level: i32, optname: i32, optval: *const u8, optlen: i32) -> i32;
}

const PACE_TICK: Duration = Duration::from_millis(4);
const PACE_MAX_SPAN: Duration = Duration::from_millis(24);

// Spread a multi-fragment frame over ~1 frame interval at the current target
// bitrate, capped so a large IDR never delays completion toward the 80 ms
// reorder window. Small frames go out immediately.
fn pace_span(frame_len: usize, packets: usize, target_bps: i32, _cap: i32) -> Duration {
    if packets < 8 {
        return Duration::ZERO;
    }
    // Token-bucket budget: spread fragments at <= 1.5x target rate instead of
    // squeezing a large IDR into one display interval (which burst at >100 Mbps
    // and overflowed the QUIC datagram queue).
    let denom = (target_bps.max(500_000) as u64).saturating_mul(3) / 2;
    let span_us = (frame_len as u64).saturating_mul(8_000_000) / denom.max(1);
    Duration::from_micros(span_us)
        .max(Duration::from_millis(3))
        .min(Duration::from_millis(120))
}

#[cfg(windows)]
fn tune_udp(sock: &UdpSocket) {
    unsafe {
        let size: i32 = 4 * 1024 * 1024;
        let fd = sock.as_raw_socket() as usize;
        setsockopt(fd, 0xffff, 0x1001, &size as *const i32 as *const u8, 4);
        setsockopt(fd, 0xffff, 0x1002, &size as *const i32 as *const u8, 4);
    }
}

#[cfg(any(target_os = "macos", target_os = "android"))]
fn tune_udp(sock: &UdpSocket) {
    use std::os::fd::AsRawFd;
    for opt in [libc::SO_SNDBUF, libc::SO_RCVBUF] {
        for size in [4_194_304i32, 1_048_576, 524_288] {
            if unsafe {
                libc::setsockopt(
                    sock.as_raw_fd(),
                    libc::SOL_SOCKET,
                    opt,
                    (&size as *const i32).cast(),
                    std::mem::size_of_val(&size) as _,
                )
            } == 0
            {
                break;
            }
        }
    }
}

struct Ticket {
    token: [u8; 48],
}
impl Ticket {
    fn new(bytes: &[u8]) -> Option<Self> {
        if bytes.len() != 48 {
            return None;
        }
        let mut token = [0u8; 48];
        token.copy_from_slice(bytes);
        Some(Ticket { token })
    }
    fn mac(&self, data: &[u8]) -> [u8; 32] {
        let mut mac = <Hmac<Sha256> as Mac>::new_from_slice(&self.token[16..48]).unwrap();
        mac.update(&data[..49]);
        let out = mac.finalize().into_bytes();
        let mut r = [0u8; 32];
        r.copy_from_slice(&out);
        r
    }
    fn packet(&self, kind: u8, body: &[u8]) -> [u8; 81] {
        let mut p = [0u8; 81];
        p[..16].copy_from_slice(&self.token[..16]);
        p[16] = kind;
        let n = body.len().min(32);
        p[17..17 + n].copy_from_slice(&body[..n]);
        let mac = self.mac(&p);
        p[49..81].copy_from_slice(&mac);
        p
    }
    fn valid(&self, data: &[u8]) -> bool {
        if data.len() != 81 || data[..16] != self.token[..16] {
            return false;
        }
        let mac = self.mac(data);
        let mut diff = 0u8;
        for i in 0..32 {
            diff |= mac[i] ^ data[49 + i];
        }
        diff == 0
    }
    fn read_endpoint(body: &[u8], hub: SocketAddr) -> Option<SocketAddr> {
        if body.len() < 32 {
            return None;
        }
        let alen = body[0] as usize;
        if alen != 4 && alen != 16 {
            return None;
        }
        let ip = if alen == 4 {
            IpAddr::V4(Ipv4Addr::new(body[1], body[2], body[3], body[4]))
        } else {
            let mut a = [0u8; 16];
            a.copy_from_slice(&body[1..17]);
            IpAddr::V6(Ipv6Addr::from(a))
        };
        let port = ((body[17] as u16) << 8) | body[18] as u16;
        let hub_ip = hub.ip();
        if port < 1024 || hub_ip.is_ipv4() != ip.is_ipv4() {
            return None;
        }
        if hub_ip.is_loopback() {
            if !ip.is_loopback() {
                return None;
            }
        } else {
            if ip.is_loopback() || ip.is_unspecified() || ip.is_multicast() {
                return None;
            }
            if let IpAddr::V6(v6) = ip {
                if (v6.segments()[0] & 0xffc0) == 0xfe80 {
                    return None;
                }
            }
            if !identity::is_private(hub_ip) && identity::is_private(ip) {
                return None;
            }
            if let IpAddr::V4(v4) = ip {
                let o = v4.octets();
                if o[0] == 0 || o[0] >= 224 || (o[0] == 169 && o[1] == 254) {
                    return None;
                }
            }
        }
        let addr = SocketAddr::new(ip, port);
        if addr == hub {
            return None;
        }
        Some(addr)
    }
}

#[cfg(test)]
fn run_meeting(
    ticket: Ticket,
    relay: SocketAddr,
    stop: &AtomicBool,
    prebound: Option<Arc<UdpSocket>>,
) -> Result<(Arc<UdpSocket>, SocketAddr), String> {
    let socket = prebound.unwrap_or_else(|| Arc::new(UdpSocket::bind("127.0.0.1:0").unwrap()));
    let mut lookup = direct::Lookup::new(ticket, relay);
    socket
        .set_read_timeout(Some(Duration::from_millis(60)))
        .unwrap();
    let end = Instant::now() + Duration::from_secs(5);
    let mut buf = [0; 1500];
    while !stop.load(Ordering::Acquire) && Instant::now() < end {
        lookup.tick(&socket, Instant::now());
        if let Ok((n, src)) = socket.recv_from(&mut buf) {
            if let Some(peer) = lookup.receive(src, &buf[..n]) {
                return Ok((socket, peer));
            }
        }
    }
    Err("mapping timeout".into())
}

struct PacketBox {
    cipher: Aes256Gcm,
}
impl PacketBox {
    fn new(key: [u8; 32]) -> Self {
        Self {
            cipher: Aes256Gcm::new((&key).into()),
        }
    }
    fn seal(&self, serial: u64, plain: &[u8]) -> Option<Vec<u8>> {
        self.seal_parts(serial, &[], plain)
    }
    // Keep the existing wire format. The same allocation goes to QUIC.
    fn seal_parts(&self, serial: u64, header: &[u8], body: &[u8]) -> Option<Vec<u8>> {
        let mut out = Vec::with_capacity(UDP_HEADER + header.len() + body.len() + UDP_TAG);
        out.extend_from_slice(&serial.to_le_bytes());
        out.extend_from_slice(&[0; 4]);
        out.extend_from_slice(header);
        out.extend_from_slice(body);
        let (nonce, data) = out.split_at_mut(UDP_HEADER);
        let tag = self
            .cipher
            .encrypt_in_place_detached(GenericArray::from_slice(nonce), &[], data)
            .ok()?;
        out.extend_from_slice(&tag);
        Some(out)
    }
    fn open(&self, packet: &[u8]) -> Option<(u64, Vec<u8>)> {
        if packet.len() < UDP_HEADER + UDP_TAG || packet[8..12] != [0; 4] {
            return None;
        }
        let serial = u64::from_le_bytes(packet[..8].try_into().ok()?);
        if serial == 0 {
            return None;
        }
        let nonce = GenericArray::from_slice(&packet[..UDP_HEADER]);
        Some((
            serial,
            self.cipher.decrypt(nonce, &packet[UDP_HEADER..]).ok()?,
        ))
    }
    fn open_mut<'a>(&self, packet: &'a mut [u8]) -> Option<(u64, &'a [u8])> {
        if packet.len() < UDP_HEADER + UDP_TAG || packet[8..12] != [0, 0, 0, 0] {
            return None;
        }
        let serial = u64::from_le_bytes(packet[..8].try_into().ok()?);
        if serial == 0 {
            return None;
        }
        let (nonce, rest) = packet.split_at_mut(UDP_HEADER);
        let (data, tag) = rest.split_at_mut(rest.len() - UDP_TAG);
        self.cipher
            .decrypt_in_place_detached(
                GenericArray::from_slice(nonce),
                &[],
                data,
                GenericArray::from_slice(tag),
            )
            .ok()?;
        Some((serial, data))
    }
}

struct ReplayWindow {
    init: bool,
    max: u64,
    bits: [u64; 128],
}
impl ReplayWindow {
    fn new() -> Self {
        ReplayWindow {
            init: false,
            max: 0,
            bits: [0; 128],
        }
    }
    fn shift(&mut self, mut n: u64) {
        while n >= 64 {
            for i in (1..128).rev() {
                self.bits[i] = self.bits[i - 1];
            }
            self.bits[0] = 0;
            n -= 64;
        }
        if n > 0 {
            let n = n as u32;
            for i in (1..128).rev() {
                self.bits[i] = (self.bits[i] << n) | (self.bits[i - 1] >> (64 - n));
            }
            self.bits[0] <<= n;
        }
    }
    fn accept(&mut self, serial: u64) -> bool {
        if serial == 0 {
            return false;
        }
        if !self.init {
            self.init = true;
            self.max = serial;
            self.bits = [0; 128];
            self.bits[0] = 1;
            return true;
        }
        if serial > self.max {
            let diff = serial - self.max;
            if diff >= 8192 {
                self.bits = [0; 128];
            } else {
                self.shift(diff);
            }
            self.max = serial;
            self.bits[0] |= 1;
            true
        } else {
            let diff = (self.max - serial) as usize;
            if diff >= 8192 {
                return false;
            }
            let word = diff / 64;
            let bit = diff % 64;
            if self.bits[word] & (1u64 << bit) != 0 {
                return false;
            }
            self.bits[word] |= 1u64 << bit;
            true
        }
    }
}

fn xor_fragment(dst: &mut [u8], src: &[u8]) {
    for (out, byte) in dst.iter_mut().zip(src) {
        *out ^= *byte;
    }
}

#[path = "fec.rs"]
mod fec;

struct Assembly {
    data_count: usize,
    frame_len: usize,
    cap: i32,
    stamp: i32,
    data: Vec<u8>,
    present: Vec<bool>,
    parity: Option<Vec<u8>>,
    repair: fec::Recovery,
    received: usize,
}
struct FrameReceiver {
    boxed: PacketBox,
    replay: ReplayWindow,
    frames: HashMap<u32, Assembly>,
    order: VecDeque<u32>,
    max_fid: Option<u32>,
    // Bit 0 is max_fid. A late parity packet has its own packet serial, so
    // packet-level replay protection alone cannot prevent duplicate frames.
    delivered: u128,
    completed: u32,
    announced: Option<u32>,
    probe: Option<[u8; 16]>,
    lost: bool,
}
impl FrameReceiver {
    fn new(key: [u8; 32]) -> Self {
        FrameReceiver {
            boxed: PacketBox::new(key),
            replay: ReplayWindow::new(),
            frames: HashMap::new(),
            order: VecDeque::new(),
            max_fid: None,
            delivered: 0,
            completed: 0,
            announced: None,
            probe: None,
            lost: false,
        }
    }
    fn take_lost(&mut self) -> bool {
        std::mem::replace(&mut self.lost, false)
    }
    #[cfg(test)]
    fn ingest(&mut self, packet: &[u8], valid: &mut bool) -> Option<(i32, i32, Vec<u8>)> {
        self.ingest_mut(&mut packet.to_vec(), valid)
    }
    fn ingest_mut(&mut self, packet: &mut [u8], valid: &mut bool) -> Option<(i32, i32, Vec<u8>)> {
        let (serial, plain) = self.boxed.open_mut(packet)?;
        if !self.replay.accept(serial) {
            return None;
        }
        *valid = true;
        if plain.len() < FRAG_HDR {
            return None;
        }
        let fid = u32::from_le_bytes(plain[0..4].try_into().ok()?);
        let fidx = u16::from_le_bytes(plain[4..6].try_into().ok()?);
        let count = u16::from_le_bytes(plain[6..8].try_into().ok()?);
        let flen = u32::from_le_bytes(plain[8..12].try_into().ok()?);
        let cap = i32::from_le_bytes(plain[12..16].try_into().ok()?);
        let stamp = i32::from_le_bytes(plain[16..20].try_into().ok()?);
        if count == 0 {
            if plain.len() == UDP_PACKET_MAX - UDP_TAG - UDP_HEADER
                && &plain[FRAG_HDR..FRAG_HDR + 4] == PROBE_VERSION
            {
                self.probe = plain[FRAG_HDR + 4..FRAG_HDR + 20].try_into().ok();
            } else if plain.len() == FRAG_HDR {
                self.announced = Some(fid);
            }
            return None;
        }
        let data_count = count as usize;
        let frame_len = flen as usize;
        if frame_len == 0 || frame_len > 4 * 1024 * 1024 {
            return None;
        }
        if data_count != (frame_len + FRAG_CHUNK - 1) / FRAG_CHUNK {
            return None;
        }
        let payload = &plain[FRAG_HDR..];
        let idx = fidx as usize;
        let parity = fidx == u16::MAX;
        let repair = fec::index(fidx, data_count);
        if parity || repair.is_some() {
            if payload.len() != FRAG_CHUNK {
                return None;
            }
        } else if idx >= data_count
            || payload.len() != (frame_len - idx * FRAG_CHUNK).min(FRAG_CHUNK)
        {
            return None;
        }
        self.announced = Some(fid);
        let highest = self.max_fid.get_or_insert(fid);
        let advance = fid.wrapping_sub(*highest);
        if (advance as i32) > 0 {
            // Only OrderedFrames can declare an expired gap. New fragments
            // may arrive before any fragment of the preceding frame.
            self.delivered = self.delivered.checked_shl(advance).unwrap_or(0);
            *highest = fid;
        }
        // Never recreate an assembly for a delivered or expired frame. This
        // also covers originals arriving after successful parity recovery.
        let bit = 1u128.checked_shl(highest.wrapping_sub(fid))?;
        if self.delivered & bit != 0 {
            return None;
        }
        // The duplicate parity of a one-fragment frame is also self sufficient.
        if data_count == 1 {
            self.delivered |= bit;
            self.completed = fid;
            return Some((cap, stamp, payload[..frame_len].to_vec()));
        }
        if !self.frames.contains_key(&fid) {
            if self.frames.len() >= 16 {
                if let Some(old) = self.order.pop_front() {
                    self.frames.remove(&old);
                }
            }
            self.frames.insert(
                fid,
                Assembly {
                    data_count,
                    frame_len,
                    cap,
                    stamp,
                    // Grow on demand. In-order fragments append directly into the
                    // final frame allocation, even when parity arrives last.
                    data: Vec::with_capacity(frame_len),
                    present: vec![false; data_count],
                    parity: None,
                    repair: fec::Recovery::default(),
                    received: 0,
                },
            );
            self.order.push_back(fid);
        }
        let a = self.frames.get_mut(&fid)?;
        if (a.data_count, a.frame_len, a.cap, a.stamp) != (data_count, frame_len, cap, stamp) {
            return None;
        }
        if let Some(row) = repair {
            a.repair.store(row, data_count, payload);
        } else if parity {
            if a.parity.is_none() {
                a.parity = Some(payload.to_vec());
            }
        } else if !a.present[idx] {
            let start = idx * FRAG_CHUNK;
            if start == a.data.len() {
                a.data.extend_from_slice(payload);
            } else {
                let end = start + payload.len();
                if end > a.data.len() {
                    a.data.resize(end, 0);
                }
                a.data[start..end].copy_from_slice(payload);
            }
            a.present[idx] = true;
            a.received += 1;
        }
        if a.received < data_count && a.parity.is_none() {
            if !a.repair.recover(&mut a.data, &a.present, frame_len, data_count - a.received) {
                return None;
            }
        } else if a.received < data_count {
            if a.received + 1 != data_count {
                return None;
            }
            let mut recovered = a.parity.take()?;
            let missing = a.present.iter().position(|&got| !got)?;
            for (i, part) in a.data.chunks(FRAG_CHUNK).enumerate() {
                if i != missing {
                    xor_fragment(&mut recovered, part);
                }
            }
            let start = missing * FRAG_CHUNK;
            let n = (frame_len - start).min(FRAG_CHUNK);
            a.data.resize(frame_len, 0);
            a.data[start..start + n].copy_from_slice(&recovered[..n]);
        }
        let a = self.frames.remove(&fid)?;
        self.order.retain(|x| *x != fid);
        debug_assert_eq!(a.data.len(), frame_len);
        self.delivered |= bit;
        self.completed = fid;
        Some((a.cap, a.stamp, a.data))
    }
}

#[cfg(test)]
mod frame_delivery_tests {
    use super::*;

    struct Stream {
        sender: P2pSender,
        socket: UdpSocket,
        receiver: FrameReceiver,
    }

    impl Stream {
        fn new() -> Self {
            let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
            socket
                .set_read_timeout(Some(Duration::from_secs(1)))
                .unwrap();
            let tx = Arc::new(UdpSocket::bind("127.0.0.1:0").unwrap());
            let key = [23; 32];
            let sender = P2pSender::new(tx, socket.local_addr().unwrap(), key);
            Self {
                sender,
                socket,
                receiver: FrameReceiver::new(key),
            }
        }

        fn packets(&self, data: &[u8]) -> Vec<Vec<u8>> {
            self.sender.send_frame(60, 123, data, 30_000_000).unwrap();
            (0..=data.len().div_ceil(FRAG_CHUNK))
                .map(|_| {
                    let mut buf = [0; UDP_PACKET_MAX];
                    let n = self.socket.recv_from(&mut buf).unwrap().0;
                    buf[..n].to_vec()
                })
                .collect()
        }

        fn ingest(&mut self, packet: &[u8]) -> Option<Vec<u8>> {
            let mut valid = false;
            let frame = self.receiver.ingest(packet, &mut valid);
            assert!(valid);
            assert!(!self.receiver.take_lost());
            frame.map(|(_, _, data)| data)
        }
    }

    #[test]
    fn reordered_fragments_recover_every_position_and_short_tail() {
        let mut stream = Stream::new();
        for len in [
            1,
            FRAG_CHUNK,
            FRAG_CHUNK + 1,
            FRAG_CHUNK * 4,
            FRAG_CHUNK * 5 - 1,
        ] {
            let data: Vec<u8> = (0..len).map(|n| (n % 251) as u8).collect();
            for lost in 0..=len.div_ceil(FRAG_CHUNK) {
                let packets = stream.packets(&data);
                let out: Vec<_> = packets
                    .iter()
                    .enumerate()
                    .rev()
                    .filter(|(i, _)| *i != lost)
                    .filter_map(|(_, p)| stream.ingest(p))
                    .collect();
                assert_eq!(out, [data.clone()]);
                assert!(stream.ingest(&packets[lost]).is_none());
                assert!(stream.receiver.frames.is_empty());
            }
        }
    }

    #[test]
    fn wire_matches_legacy_peer() {
        let mut stream = Stream::new();
        let frame = vec![0x59; FRAG_CHUNK + 57];
        let packets = stream.packets(&frame);
        let cipher = Aes256Gcm::new((&[23; 32]).into());
        for (i, packet) in packets.iter().enumerate() {
            let mut plain = Vec::new();
            plain.extend_from_slice(&1u32.to_le_bytes());
            plain.extend_from_slice(&[0u16, 1, u16::MAX][i].to_le_bytes());
            plain.extend_from_slice(&2u16.to_le_bytes());
            plain.extend_from_slice(&(frame.len() as u32).to_le_bytes());
            plain.extend_from_slice(&60i32.to_le_bytes());
            plain.extend_from_slice(&123i32.to_le_bytes());
            match i {
                0 => plain.extend_from_slice(&frame[..FRAG_CHUNK]),
                1 => plain.extend_from_slice(&frame[FRAG_CHUNK..]),
                _ => {
                    plain.extend_from_slice(&[0; 57]);
                    plain.extend_from_slice(&frame[57..FRAG_CHUNK]);
                }
            }
            let mut old = vec![0u8; UDP_HEADER];
            old[..8].copy_from_slice(&(i as u64 + 1).to_le_bytes());
            let sealed = cipher
                .encrypt(GenericArray::from_slice(&old), plain.as_slice())
                .unwrap();
            old.extend_from_slice(&sealed);
            assert_eq!(packet, &old);
            let got = stream.ingest(&old);
            if i == 1 {
                assert_eq!(got.unwrap(), frame);
            } else {
                assert!(got.is_none());
            }
        }
    }

    #[test]
    fn single_fragment_delivered_once_in_either_order() {
        let mut stream = Stream::new();
        for first in [0, 1] {
            let data = b"single fragment";
            let packets = stream.packets(data);
            assert_eq!(stream.ingest(&packets[first]).unwrap(), data);
            assert!(stream.ingest(&packets[1 - first]).is_none());
            assert!(stream.receiver.frames.is_empty());
        }
    }

    #[test]
    fn late_original_does_not_reopen_recovered_frame() {
        let mut stream = Stream::new();
        let data: Vec<_> = (0..FRAG_CHUNK * 2 + 37).map(|n| n as u8).collect();
        let packets = stream.packets(&data);
        for i in [0, 2] {
            assert!(stream.ingest(&packets[i]).is_none());
        }
        assert_eq!(stream.ingest(&packets[3]).unwrap(), data);
        assert!(stream.ingest(&packets[1]).is_none());
        assert!(stream.receiver.frames.is_empty());
    }

    #[test]
    fn unfinished_frame_can_still_complete_after_a_newer_one() {
        let mut stream = Stream::new();
        let data = vec![7; FRAG_CHUNK + 1];
        let first = stream.packets(&data);
        let second = stream.packets(b"second");
        assert!(stream.ingest(&first[0]).is_none());
        assert_eq!(stream.ingest(&second[0]).unwrap(), b"second");
        assert_eq!(stream.ingest(&first[1]).unwrap(), data);
        assert!(stream.ingest(&first[2]).is_none());
        assert!(stream.ingest(&second[1]).is_none());
        assert!(stream.receiver.frames.is_empty());
    }

    #[test]
    fn delayed_parity_does_not_trigger_false_loss_or_duplicate_frames() {
        let mut stream = Stream::new();
        let mut delayed = Vec::new();
        for index in 0..160 {
            let data = vec![index; FRAG_CHUNK + 19];
            let mut packets = stream.packets(&data);
            delayed.push(packets.pop().unwrap());
            assert!(stream.ingest(&packets[0]).is_none());
            assert_eq!(stream.ingest(&packets[1]).unwrap(), data);
        }
        for packet in delayed.iter().rev() {
            assert!(stream.ingest(packet).is_none());
        }
        assert!(stream.receiver.frames.is_empty());
        assert!(stream.receiver.order.is_empty());
    }
}

trait PacketIo: Send + Sync {
    fn timing(&self) -> Option<(quinn::PathStats, usize)> {
        None
    }
    fn emit(&self, packet: Vec<u8>, peer: SocketAddr) -> std::io::Result<()>;
    fn receive_packet(
        &self,
        buf: &mut [u8],
        timeout: Duration,
    ) -> std::io::Result<(usize, SocketAddr)>;
}
impl PacketIo for tls::Datagrams {
    fn timing(&self) -> Option<(quinn::PathStats, usize)> {
        Some((self.stats().path, self.backlog()))
    }
    fn emit(&self, packet: Vec<u8>, peer: SocketAddr) -> std::io::Result<()> {
        self.send(packet, peer)
    }
    fn receive_packet(
        &self,
        buf: &mut [u8],
        timeout: Duration,
    ) -> std::io::Result<(usize, SocketAddr)> {
        self.read(buf, timeout)
    }
}
#[cfg(test)]
impl PacketIo for UdpSocket {
    fn emit(&self, packet: Vec<u8>, peer: SocketAddr) -> std::io::Result<()> {
        self.send_to(&packet, peer).map(|_| ())
    }
    fn receive_packet(
        &self,
        buf: &mut [u8],
        timeout: Duration,
    ) -> std::io::Result<(usize, SocketAddr)> {
        self.set_read_timeout(Some(timeout))?;
        self.recv_from(buf)
    }
}

// Change pacing only after observing sustained headroom, never because the
// endpoint is local or because a single ping was quick. No codec/peer changes.
#[derive(Default)]
struct PaceGuard {
    last: Option<Instant>,
    losses: u64,
    congestion: u64,
    stable: u8,
    blocked_until: Option<Instant>,
}
impl PaceGuard {
    fn observe(&mut self, now: Instant, path: quinn::PathStats, backlog: usize) -> bool {
        let stale = self
            .last
            .is_none_or(|t| now.duration_since(t) > Duration::from_millis(250));
        self.last = Some(now);
        let loss = path.lost_packets != self.losses || path.congestion_events != self.congestion;
        self.losses = path.lost_packets;
        self.congestion = path.congestion_events;
        if stale {
            self.stable = 0;
        }
        if loss || backlog > 12 * 1024 || path.rtt > path.min_rtt + Duration::from_millis(4) {
            self.blocked_until = Some(now + Duration::from_secs(2));
            self.stable = 0;
            return false;
        }
        if path.rtt.is_zero()
            || path.rtt > Duration::from_millis(12)
            || path.cwnd < 12_000
            || path.sent_packets < 128
            || self.blocked_until.is_some_and(|until| now < until)
        {
            self.stable = 0;
            return false;
        }
        self.stable = self.stable.saturating_add(1);
        self.stable >= 12
    }
}

#[derive(Clone, Copy)]
struct FrameSchedule {
    span: Duration,
    tick: Duration,
}

struct P2pSender {
    sock: Arc<dyn PacketIo>,
    peer: Mutex<SocketAddr>,
    boxed: PacketBox,
    serial: AtomicU64,
    frame_id: AtomicU32,
    pace: Mutex<PaceGuard>,
    protection: Arc<AtomicU32>,
}
impl P2pSender {
    fn new(sock: Arc<dyn PacketIo>, peer: SocketAddr, key: [u8; 32]) -> Self {
        P2pSender {
            sock,
            peer: Mutex::new(peer),
            boxed: PacketBox::new(key),
            serial: AtomicU64::new(0),
            frame_id: AtomicU32::new(0),
            pace: Mutex::default(),
            protection: Arc::default(),
        }
    }
    fn set_peer(&self, addr: SocketAddr) -> bool {
        let mut g = self.peer.lock().unwrap();
        if *g == addr {
            false
        } else {
            *g = addr;
            true
        }
    }
    fn datagram_backlog(&self) -> usize {
        self.sock.timing().map(|(_, b)| b).unwrap_or(0)
    }
    fn send_plain(&self, plain: &[u8]) -> Result<(), String> {
        let peer = *self.peer.lock().unwrap();
        self.send_to(plain, peer)
    }
    fn send_to(&self, plain: &[u8], peer: SocketAddr) -> Result<(), String> {
        let serial = self.serial.fetch_add(1, Ordering::Relaxed) + 1;
        let pkt = self.boxed.seal(serial, plain).ok_or("UDP 加密失败")?;
        if pkt.len() > UDP_PACKET_MAX {
            return Err("UDP 包过大".into());
        }
        self.sock.emit(pkt, peer).map_err(|e| e.to_string())?;
        Ok(())
    }
    fn schedule(&self, len: usize, bps: i32, cap: i32) -> FrameSchedule {
        let span = pace_span(len, len.div_ceil(FRAG_CHUNK) + 1, bps, cap);
        #[cfg(target_os = "macos")]
        if let Some((span, tick)) = crate::latency::pacing(len, span) {
            return FrameSchedule { span, tick };
        }
        #[cfg(windows)]
        if cap>60 && len<=80*1024 && !span.is_zero(){
            return FrameSchedule{span,tick:Duration::from_millis(2)}
        }
        let normal = FrameSchedule {
            span,
            tick: PACE_TICK,
        };
        if span < Duration::from_millis(5) || len > 80 * 1024 || bps < 6_000_000 {
            return normal;
        }
        if let Some((path, backlog)) = self.sock.timing() {
            if self
                .pace
                .lock()
                .unwrap()
                .observe(Instant::now(), path, backlog)
            {
                return FrameSchedule {
                    span: span.min(Duration::from_millis(7)),
                    tick: Duration::from_micros(1500),
                };
            }
        }
        normal
    }

    fn send_frame(&self, cap: i32, stamp: i32, frame: &[u8], bps: i32) -> Result<(), String> {
        self.send_scheduled(cap, stamp, frame, self.schedule(frame.len(), bps, cap))
    }

    fn send_scheduled(
        &self,
        cap: i32,
        stamp: i32,
        frame: &[u8],
        plan: FrameSchedule,
    ) -> Result<(), String> {
        if frame.is_empty() || frame.len() > 4 * 1024 * 1024 {
            return Err("视频帧大小异常".into());
        }
        let data_count = frame.len().div_ceil(FRAG_CHUNK);
        let fid = self
            .frame_id
            .fetch_add(1, Ordering::Relaxed)
            .wrapping_add(1);
        let peer = *self.peer.lock().unwrap();
        let mut header = [0u8; FRAG_HDR];
        header[..4].copy_from_slice(&fid.to_le_bytes());
        header[6..8].copy_from_slice(&(data_count as u16).to_le_bytes());
        header[8..12].copy_from_slice(&(frame.len() as u32).to_le_bytes());
        header[12..16].copy_from_slice(&cap.to_le_bytes());
        header[16..20].copy_from_slice(&stamp.to_le_bytes());
        let mut parity = [0u8; FRAG_CHUNK];
        let level = self.protection.load(Ordering::Relaxed);
        let repairs = fec::repairs(data_count, level);
        let packets = data_count + repairs;
        let start = Instant::now();
        let span_us = plan.span.as_micros() as u64;
        let tick_us = plan.tick.as_micros() as u64;
        let mut batch = 0;
        // Stream from the encoded frame. No vector of plaintext fragments or
        // per-packet peer lock. A late wake never accumulates drift.
        for index in 0..packets {
            if span_us > 0 {
                let due = span_us * index as u64 / packets as u64 / tick_us;
                if due > batch {
                    batch = due;
                    let wake = start + Duration::from_micros(batch * tick_us);
                    while let Some(left) = wake.checked_duration_since(Instant::now()) {
                        let us = left.as_micros() as i32;
                        Media::pace_us(if us > 500 { us - 300 } else { us.max(1) });
                    }
                }
            }
            let (id, chunk) = if index < data_count {
                let from = index * FRAG_CHUNK;
                let chunk = &frame[from..(from + FRAG_CHUNK).min(frame.len())];
                if repairs == 1 {
                    xor_fragment(&mut parity, chunk);
                }
                (index as u16, chunk)
            } else if repairs > 1 {
                let id = fec::repair(frame, index - data_count, &mut parity);
                (id, parity.as_slice())
            } else {
                (u16::MAX, parity.as_slice())
            };
            header[4..6].copy_from_slice(&id.to_le_bytes());
            let serial = self.serial.fetch_add(1, Ordering::Relaxed) + 1;
            let packet = self
                .boxed
                .seal_parts(serial, &header, chunk)
                .ok_or("UDP 加密失败")?;
            self.sock.emit(packet, peer).map_err(|e| e.to_string())?;
        }
        Ok(())
    }
}

// Only the worker owns the encoded bytes during a paced send. Allow the
// desktop and hardware encoder to produce ONE subsequent frame, never queue
// multiple GOP-dependent frames or let either path overtake the previous one.
struct OutgoingFrame {
    sender: Arc<P2pSender>,
    cap: i32,
    stamp: i32,
    data: Vec<u8>,
    plan: FrameSchedule,
}
struct VideoWorker {
    input: Option<mpsc::SyncSender<OutgoingFrame>>,
    done: Receiver<(Vec<u8>, Result<(), String>)>,
    thread: Option<thread::JoinHandle<()>>,
}
impl VideoWorker {
    fn start() -> Option<Self> {
        let (input, jobs) = mpsc::sync_channel::<OutgoingFrame>(1);
        let (results, done) = mpsc::sync_channel(1);
        let thread = thread::Builder::new()
            .name("video-pace".into())
            .spawn(move || {
                while let Ok(f) = jobs.recv() {
                    let result = f.sender.send_scheduled(f.cap, f.stamp, &f.data, f.plan);
                    if results.send((f.data, result)).is_err() {
                        break;
                    }
                }
            })
            .ok()?;
        Some(Self {
            input: Some(input),
            done,
            thread: Some(thread),
        })
    }
}
impl Drop for VideoWorker {
    fn drop(&mut self) {
        self.input.take();
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
    }
}
#[derive(Default)]
struct VideoPipeline {
    worker: Option<VideoWorker>,
    buffer: Vec<u8>,
    pending: bool,
    unavailable: bool,
}
impl VideoPipeline {
    fn finish(&mut self) -> Result<(), String> {
        if !std::mem::take(&mut self.pending) {
            return Ok(());
        }
        let result = self.worker.as_ref().unwrap().done.recv();
        match result {
            Ok((buffer, status)) => {
                self.buffer = buffer;
                status
            }
            Err(_) => {
                self.unavailable = true;
                self.worker = None;
                Err("视频发送线程已停止".into())
            }
        }
    }
    fn send(
        &mut self,
        sender: &Arc<P2pSender>,
        cap: i32,
        stamp: i32,
        data: &[u8],
        bps: i32,
    ) -> Result<(), String> {
        self.finish()?;
        let plan = sender.schedule(data.len(), bps, cap);
        // Small frames, recovery paths and constrained links retain the
        // synchronous, borrowed-slice path. Thread creation is optional.
        if plan.tick < PACE_TICK && !self.unavailable {
            if self.worker.is_none() {
                self.worker = VideoWorker::start();
                self.unavailable = self.worker.is_none();
            }
            if let Some(worker) = &self.worker {
                self.buffer.clear();
                self.buffer.extend_from_slice(data);
                let job = OutgoingFrame {
                    sender: sender.clone(),
                    cap,
                    stamp,
                    data: std::mem::take(&mut self.buffer),
                    plan,
                };
                if worker.input.as_ref().unwrap().send(job).is_ok() {
                    self.pending = true;
                    return Ok(());
                }
                self.unavailable = true;
                self.worker = None;
            }
        }
        sender.send_scheduled(cap, stamp, data, plan)
    }
}

#[path = "adaptive.rs"]
mod adaptive;
use adaptive::{OrderedFrames, RenderQueue};
#[path = "direct.rs"]
pub(crate) mod direct;
#[path = "udp_input.rs"]
mod udp_input;
#[path = "udp_path.rs"]
mod udp_path;
use udp_path::{spawn_viewer_p2p, P2pShared, ViewerPath, PROBE_VERSION};
#[cfg(test)]
#[path = "udp_bench.rs"]
mod udp_bench;

struct RenderFrame {
    cap: i32,
    stamp: i32,
    data: Vec<u8>,
    p2p: bool,
}

pub fn start_host(
    identity: Arc<Identity>,
    relay: Option<RelayConfig>,
) -> Result<Arc<HostHandle>, String> {
    let local = identity::local_addresses();
    let invitation = identity.invitation(&local);
    let relay = relay.filter(|cfg| cfg.use_udp);
    identity::log_event("host.start", &format!("matching={}", relay.is_some()));
    let gate = Arc::new(Gate::new());
    let stop = Arc::new(AtomicBool::new(false));
    let handle = Arc::new(HostHandle {
        gate: gate.clone(),
        stop: stop.clone(),
        invitation: invitation.clone(),
        channel: Mutex::new(None),
        files: Mutex::new(None),
    });
    let tls_id = TlsIdentity {
        cert: identity.cert_der.clone(),
        key: identity.key_der.clone(),
    };
    let mut listener_ok = false;
    match TcpListener::bind("0.0.0.0:46371") {
        Ok(listener) => {
            let _ = listener.set_nonblocking(true);
            listener_ok = true;
            let stop2 = stop.clone();
            let gate2 = gate.clone();
            let id2 = identity.clone();
            let tls2 = tls_id.clone();
            let handle2 = handle.clone();
            thread::spawn(move || {
                let busy = Arc::new(AtomicBool::new(false));
                while !stop2.load(Ordering::Relaxed) {
                    match listener.accept() {
                        Ok((sock, addr)) => {
                            if !identity::is_private(addr.ip()) {
                                continue;
                            }
                            if busy.swap(true, Ordering::SeqCst) {
                                continue;
                            }
                            let _ = sock.set_nodelay(true);
                            let stop3 = stop2.clone();
                            let gate3 = gate2.clone();
                            let id3 = id2.clone();
                            let tls3 = tls2.clone();
                            let handle3 = handle2.clone();
                            let busy3 = busy.clone();
                            thread::spawn(move || {
                                let origin = addr.ip().to_string();
                                if let Ok(ch) = Channel::accept(sock, &tls3) {
                                    run_host_session(ch, origin, gate3, id3, stop3, handle3, None);
                                }
                                busy3.store(false, Ordering::SeqCst);
                            });
                        }
                        Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                            thread::sleep(Duration::from_millis(20));
                        }
                        Err(_) => break,
                    }
                }
            });
        }
        Err(_) => {}
    }
    if !listener_ok && relay.is_none() {
        return Err("没有可用的本地私网地址，或协助端口已占用".into());
    }
    // UDP discovery responder.
    if listener_ok {
        let stop_udp = stop.clone();
        let code = identity.code.clone();
        thread::spawn(move || {
            if let Ok(sock) = UdpSocket::bind("0.0.0.0:46371") {
                let _ = sock.set_read_timeout(Some(Duration::from_millis(50)));
                let expected = format!("DESK-LAB-01 {}", code).into_bytes();
                let mut last = Instant::now() - Duration::from_secs(1);
                let mut buf = [0u8; 128];
                while !stop_udp.load(Ordering::Relaxed) {
                    match sock.recv_from(&mut buf) {
                        Ok((n, src)) => {
                            if !identity::is_private(src.ip()) {
                                continue;
                            }
                            if n == expected.len() + 16
                                && &buf[..expected.len()] == expected.as_slice()
                                && last.elapsed() >= Duration::from_millis(100)
                            {
                                last = Instant::now();
                                let _ = sock.send_to(&buf[..n], src);
                            }
                        }
                        Err(_) => {}
                    }
                }
            }
        });
    }
    if let Some(cfg) = relay {
        let stop_r = stop.clone();
        let gate_r = gate.clone();
        let id_r = identity.clone();
        let tls_r = tls_id.clone();
        let handle_r = handle.clone();
        thread::spawn(move || {
            let mut last_msg = String::new();
            let mut last_log = Instant::now() - Duration::from_secs(10);
            let mut previous = None;
            while !stop_r.load(Ordering::Relaxed) {
                let mut retry = false;
                match Channel::connect_match(
                    cfg.addr,
                    &tls_r,
                    &cfg.fingerprint,
                    true,
                    &id_r.code,
                    cfg.use_websocket,
                    PinMode::AcceptAny,
                    &stop_r,
                )
                .and_then(|(signal, ticket)| {
                    // Change local ports only on a fresh match for the same
                    // certificate. Never inherit a different viewer's retries.
                    let round =
                        direct::next_round(&previous, signal.matched_peer(), Instant::now());
                    let peer = signal.matched_peer().to_owned();
                    let result = direct::connect_round(
                        signal, ticket, cfg.addr, &tls_r, true, &stop_r, round,
                    );
                    retry = result.as_ref().is_err_and(|e| direct::retryable(e));
                    previous = retry.then(|| (peer, round, Instant::now()));
                    result
                }) {
                    Ok(ch) => {
                        run_host_session(
                            ch,
                            "已匹配的 P2P 直连设备".into(),
                            gate_r.clone(),
                            id_r.clone(),
                            stop_r.clone(),
                            handle_r.clone(),
                            Some(cfg.addr),
                        );
                    }
                    Err(e) => {
                        if stop_r.load(Ordering::Acquire) {
                            break;
                        }
                        if last_msg != e || last_log.elapsed() >= Duration::from_secs(10) {
                            identity::log_event("host.match.fail", &e);
                            last_msg = e;
                            last_log = Instant::now();
                        }
                        thread::sleep(Duration::from_millis(if retry { 150 } else { 750 }));
                    }
                }
            }
        });
    }
    Ok(handle)
}

// A recreated encoder that immediately fails again must not reset the budget.
// Count a recovery only after its first frame, then require 10 stable seconds.
#[derive(Default)]
struct CaptureRecovery {
    attempts: usize,
    first_due: Option<Instant>,
    healthy_since: Option<Instant>,
}
impl CaptureRecovery {
    fn frame_ready(&mut self, now: Instant) -> bool {
        if self.first_due.take().is_some() {
            self.healthy_since = Some(now);
            return true;
        }
        if self
            .healthy_since
            .is_some_and(|t| now.saturating_duration_since(t) >= Duration::from_secs(10))
        {
            *self = Self::default();
        }
        false
    }

    fn restart<T>(
        &mut self,
        mut last_error: String,
        mut wait: impl FnMut(Duration) -> bool,
        mut open: impl FnMut() -> Result<T, String>,
    ) -> Result<Option<T>, String> {
        const DELAYS: [u64; 5] = [150, 350, 700, 1400, 2400];
        self.healthy_since = None;
        while let Some(&ms) = DELAYS.get(self.attempts) {
            self.attempts += 1;
            identity::log_event(
                "host.video.retry",
                &format!("attempt={} wait_ms={ms} error={last_error}", self.attempts),
            );
            if !wait(Duration::from_millis(ms)) {
                return Ok(None);
            }
            match open() {
                Ok(next) => {
                    self.first_due = Some(Instant::now() + Duration::from_secs(3));
                    return Ok(Some(next));
                }
                Err(e) => last_error = e,
            }
        }
        Err(format!("视频采集恢复失败 · {last_error}"))
    }
}

#[cfg(test)]
mod recovery_tests {
    use super::*;

    #[test]
    fn retry_keeps_the_budget_until_real_frames_are_stable() {
        let mut state = CaptureRecovery::default();
        let mut tries = 0;
        let mut waits = Vec::new();
        let restored = state
            .restart(
                "access lost".into(),
                |delay| {
                    waits.push(delay.as_millis());
                    true
                },
                || {
                    tries += 1;
                    if tries < 3 {
                        Err("device unavailable".into())
                    } else {
                        Ok(7)
                    }
                },
            )
            .unwrap();
        assert_eq!(restored, Some(7));
        assert_eq!(waits, [150, 350, 700]);
        let now = Instant::now();
        assert!(state.frame_ready(now));
        assert!(!state.frame_ready(now + Duration::from_secs(3)));
        assert_eq!(state.attempts, 3);
        assert!(!state.frame_ready(now + Duration::from_secs(10)));
        assert_eq!(state.attempts, 0);
    }

    #[test]
    fn capture_recovery_honours_disconnect_and_does_not_loop_forever() {
        let mut state = CaptureRecovery::default();
        let aborted = state.restart::<()>("lost".into(), |_| false, || panic!("opened after stop"));
        assert_eq!(aborted.unwrap(), None);
        let mut state = CaptureRecovery::default();
        let mut tries = 0;
        let err = state
            .restart::<()>(
                "lost".into(),
                |_| true,
                || {
                    tries += 1;
                    Err("busy".into())
                },
            )
            .unwrap_err();
        assert!(err.contains("busy"));
        assert_eq!(tries, 5);
        assert!(state
            .restart::<()>("lost".into(), |_| true, || panic!("exceeded limit"))
            .is_err());
    }

    #[test]
    fn repeated_first_frame_failure_is_bounded() {
        let mut state = CaptureRecovery::default();
        for _ in 0..5 {
            assert_eq!(
                state.restart("timeout".into(), |_| true, || Ok(1)).unwrap(),
                Some(1)
            );
            assert!(state.first_due.is_some());
        }
        assert!(state.restart("timeout".into(), |_| true, || Ok(1)).is_err());
    }
}

fn run_host_session(
    ch: Channel,
    origin: String,
    gate: Arc<Gate>,
    identity: Arc<Identity>,
    stop: Arc<AtomicBool>,
    handle: Arc<HostHandle>,
    relay_addr: Option<SocketAddr>,
) {
    let ch = Arc::new(ch);
    let session_stop = Arc::new(AtomicBool::new(false));
    let mut slot = None;
    let mut requested_strip = false;
    let run = || -> Result<(), String> {
        // QUIC keep-alives must not let an idle, unauthorised match hold
        // the listener indefinitely. Human approval itself has no new limit.
        let hello = ch
            .read_exact_timeout(12, Some(Duration::from_secs(10)))
            .map_err(|_| "未收到直连授权请求".to_string())?;
        let ver = u32::from_le_bytes(hello[..4].try_into().unwrap());
        if ver != VERSION {
            return Err("协议版本不匹配".into());
        }
        if !stop.load(Ordering::Acquire) {
            slot = HOST_SLOT.try_lock().ok();
        }
        let mut displays = if slot.is_some() {
            screens::list()
        } else {
            Vec::new()
        };
        let grant = if !displays.is_empty() {
            peers::authorize(&identity.digest, &ch, &gate, &hello[4..], &origin, &mut displays)
        } else {
            GRANT_REJECT
        };
        let grant = if displays.is_empty() || stop.load(Ordering::Acquire) {
            GRANT_REJECT
        } else {
            grant
        };
        identity::log_event(
            "host.grant",
            &format!(
                "direct=true quic={} grant={}",
                ch.datagrams().is_some(),
                grant
            ),
        );
        ch.write_u8(grant);
        if grant != GRANT_WATCH && grant != GRANT_CONTROL {
            // The writer is asynchronous. Let the peer consume the denial
            // before the Android listener tears down its transport.
            #[cfg(target_os = "android")]
            let _ = ch.read_exact_timeout(1, Some(Duration::from_millis(350)));
            return Err("未授权，未共享桌面".into());
        }
        {
            let mut active = handle.channel.lock().unwrap_or_else(|e| e.into_inner());
            if stop.load(Ordering::Acquire) {
                return Err("协助已关闭".into());
            }
            *active = Some(ch.clone());
        }
        // Android starts a projection service before granting access. Even
        // if the peer leaves before sending quality, it needs HostFinished.
        #[cfg(target_os = "android")]
        { requested_strip = true; }
        let quality = ch
            .read_exact_timeout(1, Some(Duration::from_secs(10)))
            .map_err(|_| "未收到画质参数".to_string())?;
        let quality = Quality::from_u8(quality[0]).ok_or("画质参数无效")?;
        let (ready_tx, ready_rx) = mpsc::channel();
        #[cfg(not(target_os = "android"))]
        { requested_strip = true; }
        post(UiEvent::HostSharing {
            owner: handle.clone(),
            text: if grant == GRANT_CONTROL {
                "对方正在控制共享屏幕"
            } else {
                "对方正在查看共享屏幕"
            },
            reply: ready_tx,
        });
        let strip = ready_rx
            .recv_timeout(Duration::from_secs(5))
            .ok()
            .flatten()
            .ok_or("未能显示本机共享提示，已取消连接")?;
        if stop.load(Ordering::Acquire) || ch.is_closed() {
            return Err("连接已取消".into());
        }
        let (w, h, _fps, bits) = profile_for(quality);
        #[cfg(windows)]
        let options=video_options::host_request(&ch)?;
        #[cfg(windows)]
        let (w,h,bits)=if options[3]==3{(2560,1440,20_000_000)}else{(w,h,bits)};
        #[cfg(target_os = "android")]
        let (w,h) = if displays[0].ph > displays[0].pw { (h, w) } else { (w,h) };
        let plan = screens::Plan::new(displays.clone(), w, h)?;
        #[cfg(windows)]
        let (media,video_mode)=video_options::host(&ch,&plan,options,bits,&stop)
            .map_err(|e|format!("视频不可用 · {e}"))?;
        #[cfg(windows)]
        let (fps,bits)=(media.hz,media.bits);
        #[cfg(windows)]
        identity::log_event("host.codec",&video_options::label(video_mode));
        #[cfg(not(windows))]
        let fps = if plan.items.len() > 1 { 30 } else { _fps };
        #[cfg(not(windows))]
        let media =
            Media::start_displays(&plan, fps, bits).map_err(|e| format!("视频不可用 · {}", e))?;
        identity::log_event(
            "host.video",
            &format!(
                "quality={:?} {}x{}@{} {}kbps",
                quality,
                media.width,
                media.height,
                media.hz,
                media.bits / 1000
            ),
        );
        let mut info = Vec::with_capacity(16);
        info.extend_from_slice(&media.width.to_le_bytes());
        info.extend_from_slice(&media.height.to_le_bytes());
        info.extend_from_slice(&media.hz.to_le_bytes());
        info.extend_from_slice(&media.bits.to_le_bytes());
        plan.write(&mut info);
        peers::commit(&identity.digest, &ch, grant, &displays)?;
        send_msg(&ch, H_INFO, &info);
        let input = Arc::new(udp_input::HostInput::new(
            grant == GRANT_CONTROL,
            strip,
        ));
        input.set_displays(plan.clone());
        let p2p: Option<Arc<P2pShared>> = match relay_addr {
            Some(relay) if ch.datagrams().is_some() => {
                let key_vec = identity::random_bytes(32);
                let mut key = [0u8; 32];
                key.copy_from_slice(&key_vec);
                let mut offer = key_vec;
                offer.extend_from_slice(PROBE_VERSION);
                let capability: &[u8] = if grant == GRANT_CONTROL {
                    udp_input::VERSION
                } else {
                    &[]
                };
                send_msg(&ch, H_ADAPTIVE, capability);
                send_msg(&ch, H_UDP_KEY, &offer);
                let path = Arc::new(P2pShared::new(
                    key,
                    relay,
                    ch.clone(),
                    session_stop.clone(),
                    (grant == GRANT_CONTROL).then(|| input.clone()),
                ));
                *path.rate.lock().unwrap() = adaptive::Rate::new(bits, Instant::now());
                Some(path)
            }
            _ => None,
        };
        let ctx = Arc::new(HostCtx {
            channel: ch.clone(),
            input,
            last_clip: AtomicU64::new(0),
            force_key: AtomicBool::new(false),
            stop: session_stop.clone(),
        });
        *HOST_CTX.lock().unwrap() = Some(ctx.clone());
        let files = file_transfer::start(
            ch.clone(),
            true,
            file_transfer::BridgeConfig::default(),
            file_confirm_cb(),
            file_sink_cb(),
        );
        if let Ok(mut slot_f) = handle.files.lock() {
            *slot_f = Some(files.clone());
        }
        // Audio loopback capture.
        let stop_a = session_stop.clone();
        let ch_a = ch.clone();
        audio::capture_loopback(stop_a, move |opus| {
                send_msg(&ch_a, H_AUDIO, &opus);
        });
        // Input / clipboard / file signalling.
        let stop_i = session_stop.clone();
        let ctx_i = ctx.clone();
        let ch_i = ch.clone();
        let p2p_i = p2p.clone();
        let files_i = files.clone();
        let primary=displays.first().is_some_and(|s|s.number==1);
        #[cfg(windows)]
        let mut cursor_shape_started = false;
        let receive_input = move || {
            let mut features_sent=false;
            let _cleanup = InputCleanup(ctx_i.clone());
            #[cfg(target_os = "macos")]
            let mut delivery = crate::latency::Delivery::default();
            let mut last_report = Instant::now() - Duration::from_secs(1);
            loop {
                if stop_i.load(Ordering::Relaxed) {
                    break;
                }
                let msg = match tls::recv_msg(&ch_i) {
                    Ok(m) => m,
                    Err(e) => {
                        identity::log_event(
                            "host.input.end",
                            &format!("kind={:?} reason={}", e.kind(), ch_i.close_reason()),
                        );
                        break;
                    }
                };
                if stop_i.load(Ordering::Acquire) || ch_i.is_closed() {
                    break;
                }
                match msg.0 {
                    C_DESKTOP_FEATURES if !features_sent && msg.1==b"WALL1" => {
                        features_sent=true;
                        send_msg(&ch_i,H_DESKTOP_FEATURES,if cfg!(windows){b"WIN"}else if cfg!(target_os="macos"){b"MAC"}else{b"AND"});
                        wallpaper::offer(ch_i.clone(),stop_i.clone(),primary);
                        #[cfg(windows)]
                        if !cursor_shape_started {
                            cursor_shape_started = true;
                            crate::cursor::start_host_sender(ch_i.clone(), stop_i.clone());
                        }
                    }
                    C_CMD if grant == GRANT_CONTROL => {
                        ctx_i.input.apply_batch(&msg.1);
                    }
                    C_MOVE if grant == GRANT_CONTROL => {
                        ctx_i.input.apply_move_message(&msg.1);
                    }
                    C_PING => {
                        if msg.1.len() >= 4 {
                            let sent = i32::from_le_bytes([msg.1[0], msg.1[1], msg.1[2], msg.1[3]]);
                            let mut p = Vec::with_capacity(8);
                            p.extend_from_slice(&sent.to_le_bytes());
                            p.extend_from_slice(&win::now_ms().to_le_bytes());
                            send_msg(&ch_i, H_PING, &p);
                        }
                    }
                    C_CLIP if SYNC_CLIP.load(Ordering::Relaxed) => {
                        if let Ok(text) = String::from_utf8(msg.1) {
                            if text.len() <= 2 * 1024 * 1024 {
                                ctx_i
                                    .last_clip
                                    .store(clipboard_hash(&text), Ordering::Relaxed);
                                win::clipboard_set_text(&text);
                            }
                        }
                    }
                    kind if is_file_msg(kind) => {
                        // Non-blocking forward to the dedicated file worker.
                        // Even on LAN TLS where chunks share this stream, we only
                        // enqueue bytes and never touch disk or UI prompts here.
                        files_i.forward_net(kind, msg.1);
                    }
                    C_ADAPTIVE | C_UDP_ACCEPT | C_UDP_READY | C_UDP_ENDPOINT => {
                        if let Some(path) = &p2p_i {
                            path.receive(msg.0, &msg.1);
                        }
                    }
                    C_PRESENTED if msg.1.is_empty() => {
                        if let Some(path) = &p2p_i {
                            path.rate.lock().unwrap().acknowledged();
                        }
                    }
                    C_VIDEO_STATS if last_report.elapsed() >= Duration::from_millis(700) => {
                        if let Some(line) = video_report(&msg.1) {
                            if let Some(path) = &p2p_i {
                                let field = |offset: usize| {
                                    i32::from_le_bytes(
                                        msg.1[offset..offset + 4].try_into().unwrap(),
                                    )
                                };
                                path.rate.lock().unwrap().report(
                                    Instant::now(),
                                    field(4),
                                    field(8),
                                );
                                #[cfg(target_os = "macos")]
                                crate::host_feedback(
                                    &ctx_i,
                                    crate::latency::host_stats(
                                        field(0),
                                        field(4),
                                        field(8),
                                        field(16),
                                        field(20),
                                    ),
                                );
                            }
                            identity::log_event("viewer.metrics", &line);
                            last_report = Instant::now();
                        }
                    }
                    C_UDP_FALLBACK => {
                        if let Some(path) = &p2p_i {
                            let reason = match msg.1.as_slice() {
                                b"loss" => "loss",
                                b"no-frames" => "no-frames",
                                b"handshake-timeout" => "handshake-timeout",
                                _ => "viewer requested direct stream",
                            };
                            path.fallback(reason);
                        }
                        ctx_i.force_key.store(true, Ordering::Relaxed);
                    }
                    C_KEYFRAME => {
                        #[cfg(target_os = "macos")]
                        if let (Some(path), Some(socket)) = (&p2p_i, ch_i.datagrams()) {
                            let now = Instant::now();
                            if delivery.congested(
                                now,
                                socket.stats().path.lost_packets,
                                socket.backlog(),
                            ) {
                                path.rate.lock().unwrap().pressure(now);
                            }
                        }
                        // An isolated IDR request is not congestion evidence.
                        ctx_i.force_key.store(true, Ordering::Relaxed);
                    }
                    _ => {}
                }
            }
        };
        let input_thread = thread::Builder::new()
            .name("host-input".into())
            .spawn(receive_input)
            .map_err(|_| "无法启动输入线程")?;
        // Switch only between captures: the first packet on either path
        // must be independently decodable, even after fallback.
        let size = (media.width, media.height);
        let mut media = media;
        let mut recovery = CaptureRecovery::default();
        let mut result = Ok(());
        let mut on_udp = false;
        let mut output = VideoPipeline::default();
        let mut last_target = bits;
        let mut last_force = Instant::now() - Duration::from_secs(1);
        let packets = ch.datagrams();
        let mut stream_ready = Instant::now();
        let cancelled = || {
            stop.load(Ordering::Acquire) || session_stop.load(Ordering::Acquire) || ch.is_closed()
        };
        let mut validate_at = Instant::now();
        while !cancelled() {
            if Instant::now() >= validate_at {
                if !plan.valid() {
                    result = Err("共享屏幕配置已改变，请重新连接并授权".into());
                    break;
                }
                validate_at = Instant::now() + Duration::from_millis(350);
            }
            let sender = p2p.as_ref().and_then(|p| p.sender());
            let transition = sender.is_some() != on_udp;
            let adaptive = p2p
                .as_ref()
                .is_some_and(|p| p.adaptive.load(Ordering::Acquire));
            if let (Some(path), Some(socket)) = (&p2p, &packets) {
                let now = Instant::now();
                let (target, busy) = {
                    let rate = path.rate.lock().unwrap();
                    let backlog = socket.backlog();
                    let busy = rate.congested(sender.is_some(), backlog)
                        || (sender.is_some() && backlog > (rate.target() as usize * 60 / 8000)
                            .clamp(96 * 1024, 320 * 1024));
                    #[cfg(target_os = "macos")]
                    let busy = busy
                        || (sender.is_some()
                            && socket.backlog() > crate::latency::backlog_limit(rate.target()));
                    // Leave room for repair traffic inside the sustained
                    // video budget. The legacy XOR path keeps its target.
                    let protection = sender.as_ref().map_or(0, |s| s.protection.load(Ordering::Relaxed));
                    let percent = match protection { 0 => 100, 1 => 92, 2 => 86, 3 => 80, _ => 74 };
                    let target = (rate.target() / 100 * percent).max(200_000);
                    (target, busy)
                };
                if target != last_target {
                    let applied = media.set_bitrate(target);
                    last_target = target;
                    identity::log_event(
                        "host.video.rate",
                        &format!(
                            "target_kbps={} live={applied} backlog_kb={}",
                            target / 1000,
                            socket.backlog() / 1024
                        ),
                    );
                }
                if (busy || now < stream_ready) && recovery.first_due.is_none() {
                    thread::sleep(Duration::from_millis(2));
                    continue;
                }
            }
            #[cfg(target_os = "macos")]
            let keyframe_interval = Duration::from_millis(100);
            #[cfg(not(target_os = "macos"))]
            let keyframe_interval = Duration::from_millis(200);
            if transition
                || (last_force.elapsed() >= keyframe_interval
                    && ctx.force_key.swap(false, Ordering::Relaxed))
            {
                // The new path always begins on an IDR. Consume a pending
                // request now rather than sending a second large frame later.
                #[cfg(target_os = "macos")]
                if transition {
                    ctx.force_key.swap(false, Ordering::Relaxed);
                }
                last_force = Instant::now();
                media.force_keyframe();
            }
            // Overlap only a scheduled worker send with one capture. Never
            // queue multiple reference frames or cross a transport transition.
            let overlap = adaptive && sender.is_some() && !transition && output.pending;
            if !overlap && output.finish().is_err() {
                if let Some(path) = &p2p {
                    path.fallback("UDP send failed");
                }
                ctx.force_key.store(true, Ordering::Relaxed);
                continue;
            }
            let (capture_hz, capture_bps) = (media.hz, media.bits);
            let frame = match media.next_frame() {
                Ok(None) if recovery.first_due.is_some_and(|due| Instant::now() >= due) => {
                    Err("恢复后等待首帧超时".to_string())
                }
                other => other,
            };
            if overlap && output.finish().is_err() {
                if let Some(path)=&p2p {path.fallback("UDP send failed");}
                ctx.force_key.store(true,Ordering::Relaxed);
                if frame.is_ok(){continue;}
            }
            match frame {
                Ok(Some((frame, stamp))) => {
                    if cancelled() {
                        break;
                    }
                    if recovery.frame_ready(Instant::now()) {
                        ctx.input.set_enabled(grant == GRANT_CONTROL);
                        identity::log_event("host.video.recovered", "first frame ready");
                    }
                    // A driver may decline live updates. Pace before the next
                    // capture in that case, never discard encoded references.
                    if capture_bps != last_target {
                        let us = (frame.len() as u64 * 8_000_000 / last_target as u64).min(125_000);
                        stream_ready = Instant::now() + Duration::from_micros(us);
                    }
                    if let Some(s) = sender {
                        if !on_udp {
                            // Authorize the optional fast path only for control sessions.
                            let capability: &[u8] = if grant == GRANT_CONTROL {
                                udp_input::VERSION
                            } else {
                                &[]
                            };
                            if adaptive {
                                let first = s.frame_id.load(Ordering::Acquire).wrapping_add(1);
                                send_msg(&ch, H_UDP_READY, &first.to_le_bytes());
                            } else {
                                send_msg(&ch, H_UDP_READY, capability);
                            }
                            on_udp = true;
                        }
                        let sent = if adaptive && !transition {
                            output.send(&s, capture_hz, stamp, frame, last_target)
                        } else {
                            s.send_frame(capture_hz, stamp, frame, last_target)
                        };
                        match sent {
                            Ok(()) => {
                                if transition {
                                    identity::log_event("p2p.transmit", "first video frame sent");
                                }
                                continue;
                            }
                            Err(_) => {
                                if let Some(path) = &p2p {
                                    path.fallback("UDP send failed");
                                }
                                ctx.force_key.store(true, Ordering::Relaxed);
                                if adaptive {
                                    // A partial datagram frame isn't a safe stream boundary.
                                    // Force an independent frame on the next iteration.
                                    continue;
                                }
                            }
                        }
                    }
                    on_udp = false;
                    let mut payload = Vec::with_capacity(8 + frame.len());
                    payload.extend_from_slice(&capture_hz.to_le_bytes());
                    payload.extend_from_slice(&stamp.to_le_bytes());
                    payload.extend_from_slice(frame);
                    if adaptive {
                        if let Some(path) = &p2p {
                            path.rate.lock().unwrap().sent();
                        }
                        send_msg(&ch, H_VIDEO_STREAM, &payload);
                    } else {
                        send_msg(&ch, H_VIDEO, &payload);
                    }
                }
                Ok(None) => {}
                Err(e) => {
                    // No remote input over a stale picture. The control channel
                    // and heartbeats stay live during bounded GPU recovery.
                    ctx.input.set_enabled(false);
                    drop(media);
                    let next = recovery.restart(
                        e,
                        |delay| {
                            let until = Instant::now() + delay;
                            while !cancelled() {
                                let left = until.saturating_duration_since(Instant::now());
                                if left.is_zero() {
                                    return true;
                                }
                                thread::sleep(left.min(Duration::from_millis(40)));
                            }
                            false
                        },
                        || {
                            #[cfg(windows)]
                            let mut next = Media::start_mode(&plan,fps,last_target,video_mode)?;
                            #[cfg(not(windows))]
                            let mut next = Media::start_displays(
                                &plan, fps,
                                last_target,
                            )?;
                            if (next.width, next.height) != size {
                                return Err("屏幕分辨率已改变，请重新连接".into());
                            }
                            next.force_keyframe();
                            Ok(next)
                        },
                    );
                    match next {
                        Ok(Some(next)) => {media=next;},
                        Ok(None) => break,
                        Err(e) => {
                            result = Err(e);
                            break;
                        }
                    }
                }
            }
        }
        session_stop.store(true, Ordering::Relaxed);
        ch.close();
        drop(output);
        if input_thread.join().is_err() {
            return Err("输入处理异常，已结束本次共享".into());
        }
        result
    };
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(run))
        .unwrap_or_else(|_| Err("本次共享发生异常，已安全结束，可重新发起协助".into()));
    session_stop.store(true, Ordering::Relaxed);
    ch.close();
    if let Ok(mut sf) = handle.files.lock() {
        if let Some(f) = sf.take() {
            f.shutdown();
        }
    }
    if slot.is_some() {
        *HOST_CTX.lock().unwrap_or_else(|e| e.into_inner()) = None;
        *handle.channel.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }
    let end_text = match &result {
        Ok(()) => "closed".to_string(),
        Err(e) => e.clone(),
    };
    identity::log_event(
        "host.end",
        &format!("{} reason={}", end_text, ch.close_reason()),
    );
    if requested_strip {
        post(UiEvent::HostFinished(handle));
    }
    post(UiEvent::HostStatus(match result {
        Ok(()) => "连接已结束".into(),
        Err(e) => e,
    }));
}

pub struct ViewerHandle {
    pub id: u64,
    pub peer: String,
    ctx: Mutex<std::sync::Weak<ViewerCtx>>,
    pub stop: Arc<AtomicBool>,
    pub channel: Mutex<Option<Arc<Channel>>>,
}
impl ViewerHandle {
    fn new(id: u64, peer: String) -> Arc<Self> {
        Arc::new(Self {
            id,
            peer,
            ctx: Mutex::default(),
            stop: Arc::new(AtomicBool::new(false)),
            channel: Mutex::new(None),
        })
    }
    #[cfg(test)]
    pub fn simulated(id: u64, ctx: &Arc<ViewerCtx>) -> Arc<Self> {
        let h = Self::new(id, format!("{:09}", 100000000 + id));
        *h.ctx.lock().unwrap() = Arc::downgrade(ctx);
        h
    }

    pub fn context(&self) -> Option<Arc<ViewerCtx>> {
        self.ctx
            .lock()
            .unwrap()
            .upgrade()
            .filter(|c| !c.closed.load(Ordering::Acquire))
    }
    pub fn stop(&self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Ok(g) = self.channel.lock() {
            if let Some(ch) = g.as_ref() {
                ch.close();
            }
        }
        if let Some(ctx) = self.context() {
            ctx.close();
        }
    }
}

// The ping midpoint is on the viewer's clock. Add this offset to a viewer
// timestamp to express it on the host clock used by CaptureStamp.
fn clock_sample(sent: i32, recv: i32, host_now: i32) -> Option<(i32, i32)> {
    let rtt = recv.wrapping_sub(sent);
    if !(0..=60_000).contains(&rtt) {
        return None;
    }
    let midpoint = sent.wrapping_add(rtt / 2);
    Some((rtt, host_now.wrapping_sub(midpoint)))
}

fn frame_latency(rendered_at: i32, host_offset: i32, captured_at: i32) -> i32 {
    rendered_at
        .wrapping_add(host_offset)
        .wrapping_sub(captured_at)
}

#[test]
fn video_clock_handles_skew_and_timestamp_wrap() {
    for (viewer, host) in [
        (1000, 91_000),
        (91_000, 1000),
        (i32::MAX - 5, i32::MIN + 4),
        (-5, 2),
    ] {
        let (rtt, offset) = clock_sample(viewer, viewer.wrapping_add(20), host).unwrap();
        assert_eq!(rtt, 20);
        assert_eq!(
            frame_latency(viewer.wrapping_add(30), offset, host.wrapping_sub(12)),
            32
        );
    }
    assert_eq!(clock_sample(80, 79, 200), None);
    assert_eq!(clock_sample(0, 60_001, 200), None);
}

struct ClockSync {
    rtt: [i32; 5],
    offset: [i32; 5],
    count: usize,
    index: usize,
    pub offset_value: i32,
    pub synced: bool,
}
impl ClockSync {
    fn new() -> Self {
        ClockSync {
            rtt: [0; 5],
            offset: [0; 5],
            count: 0,
            index: 0,
            offset_value: 0,
            synced: false,
        }
    }
    fn sample(&mut self, round_trip: i32, value: i32) {
        self.rtt[self.index] = round_trip;
        self.offset[self.index] = value;
        self.index = (self.index + 1) % 5;
        if self.count < 5 {
            self.count += 1;
        }
        let mut best = 0;
        for i in 1..self.count {
            if self.rtt[i] < self.rtt[best] {
                best = i;
            }
        }
        self.offset_value = self.offset[best];
        if self.count >= 2 {
            self.synced = true;
        }
    }
}

struct Metrics {
    start: Instant,
    bytes: u64,
    count: u32,
    cost: f64,
    lat_sum: i64,
    lat_count: u32,
    p2p_count: u32,
}
impl Metrics {
    fn new() -> Self {
        Metrics {
            start: Instant::now(),
            bytes: 0,
            count: 0,
            cost: 0.0,
            lat_sum: 0,
            lat_count: 0,
            p2p_count: 0,
        }
    }
    fn frame(&mut self, len: usize, elapsed_ms: f64, rendered: bool, latency: i32, p2p: bool) {
        self.bytes += len as u64;
        if rendered {
            self.count += 1;
            if p2p {
                self.p2p_count += 1;
            }
            self.cost += elapsed_ms;
            if latency >= 0 && latency <= 5000 {
                self.lat_sum += latency as i64;
                self.lat_count += 1;
            }
        }
    }
    fn update(
        &mut self,
        quic: bool,
        echo: i32,
        video_direct: bool,
        input_rtt: Option<i32>,
        report: Option<&Channel>,
    ) -> Option<String> {
        let ms = self.start.elapsed().as_secs_f64() * 1000.0;
        if ms < 1000.0 {
            return None;
        }
        let fps = self.count as f64 * 1000.0 / ms;
        let kbps = (8.0 * self.bytes as f64 / ms) as i64;
        let e2e = if self.lat_count > 0 {
            self.lat_sum as f64 / self.lat_count as f64
        } else {
            -1.0
        };
        if let Some(ch) = report {
            // This heartbeat also travels directly, on the reliable stream.
            let payload = self.encode_report(fps, echo, e2e, kbps);
            send_msg(ch, C_VIDEO_STATS, &payload);
        }
        let route = if video_direct {
            "视频P2P"
        } else if quic {
            "P2P可靠流"
        } else {
            "局域网直连"
        };
        let control = if let Some(ms) = input_rtt {
            format!("键鼠P2P往返 {ms} ms")
        } else if echo < 0 {
            "控制往返 … ms".to_string()
        } else {
            format!("控制往返 {echo} ms")
        };
        let latency = if e2e >= 0.0 {
            format!("延迟 {e2e:.0} ms    ")
        } else {
            String::new()
        };
        let text = format!("{route}    {fps:.0} FPS    {latency}{control}    {kbps} kbps");
        self.start = Instant::now();
        self.bytes = 0;
        self.count = 0;
        self.cost = 0.0;
        self.lat_sum = 0;
        self.lat_count = 0;
        self.p2p_count = 0;
        Some(text)
    }

    // Six little-endian i32s. Send both frame counts rather than a rounded
    // percentage so that mixed transport windows remain distinguishable.
    fn encode_report(&self, fps: f64, echo: i32, e2e: f64, kbps: i64) -> [u8; 24] {
        let fields = [
            (fps * 100.).round() as i32,
            if (0..=60_000).contains(&echo) {
                echo
            } else {
                -1
            },
            if (0.0..=5000.0).contains(&e2e) {
                e2e.round() as i32
            } else {
                -1
            },
            self.p2p_count as i32,
            i32::try_from(kbps).unwrap_or(-1),
            self.count as i32,
        ];
        let mut bytes = [0u8; 24];
        for (dst, value) in bytes.chunks_exact_mut(4).zip(fields) {
            dst.copy_from_slice(&value.to_le_bytes());
        }
        bytes
    }
}

// Never log peer-supplied text. Reject unknown layouts, invalid counters
// and out-of-range values before constructing the diagnostic line.
fn video_report(bytes: &[u8]) -> Option<String> {
    let bytes: &[u8; 24] = bytes.try_into().ok()?;
    let mut fields = [0i32; 6];
    for (field, src) in fields.iter_mut().zip(bytes.chunks_exact(4)) {
        *field = i32::from_le_bytes(src.try_into().ok()?);
    }
    let [fps100, rtt, latency, udp, kbps, frames] = fields;
    if !(0..=100_000).contains(&fps100)
        || !(-1..=60_000).contains(&rtt)
        || !(-1..=5000).contains(&latency)
        || !(0..=1_000_000).contains(&kbps)
        || !(0..=1_000_000).contains(&frames)
        || !(0..=frames).contains(&udp)
        || (frames == 0 && (latency != -1 || fps100 != 0))
    {
        return None;
    }
    let pct = if frames == 0 {
        -1
    } else {
        (udp * 100 + frames / 2) / frames
    };
    Some(format!(
        "fps={:.2} rtt_ms={rtt} latency_ms={latency} udp_pct={pct} kbps={kbps} frames={frames} udp_frames={udp}",
        fps100 as f64 / 100.
    ))
}

#[cfg(test)]
mod pacing_tests {
    use super::*;

    #[test]
    fn fast_pacing_needs_headroom_and_withdraws_on_pressure() {
        let t = Instant::now();
        let mut guard = PaceGuard::default();
        let mut path = quinn::PathStats::default();
        path.rtt = Duration::from_millis(6);
        path.min_rtt = Duration::from_millis(5);
        path.cwnd = 48 * 1024;
        path.sent_packets = 800;
        for i in 0..12 {
            assert_eq!(
                guard.observe(t + Duration::from_millis(16 * i), path, 0),
                i == 11
            );
        }
        path.lost_packets += 1;
        assert!(!guard.observe(t + Duration::from_millis(192), path, 0));
        for i in 13..110 {
            assert!(!guard.observe(t + Duration::from_millis(16 * i), path, 0));
        }
        for i in 0..12 {
            assert_eq!(
                guard.observe(t + Duration::from_millis(2300 + 16 * i), path, 0),
                i == 11
            );
        }
        assert!(!guard.observe(t + Duration::from_millis(2500), path, 64 * 1024));
        path.rtt = Duration::from_millis(30);
        for i in 0..32 {
            assert!(!guard.observe(t + Duration::from_millis(5000 + 16 * i), path, 0));
        }
    }

    #[test]
    fn pipeline_serializes_sends_and_reports_worker_errors() {
        struct MockPath {
            seen: AtomicU32,
            fail: AtomicBool,
        }
        impl PacketIo for MockPath {
            fn timing(&self) -> Option<(quinn::PathStats, usize)> {
                let mut path = quinn::PathStats::default();
                path.rtt = Duration::from_millis(5);
                path.min_rtt = path.rtt;
                path.cwnd = 64 * 1024;
                path.sent_packets = 1024;
                Some((path, 0))
            }
            fn emit(&self, _: Vec<u8>, _: SocketAddr) -> std::io::Result<()> {
                self.seen.fetch_add(1, Ordering::Relaxed);
                if self.fail.load(Ordering::Relaxed) {
                    Err(std::io::ErrorKind::BrokenPipe.into())
                } else {
                    Ok(())
                }
            }
            fn receive_packet(
                &self,
                _: &mut [u8],
                _: Duration,
            ) -> std::io::Result<(usize, SocketAddr)> {
                unreachable!()
            }
        }
        let io = Arc::new(MockPath {
            seen: AtomicU32::new(0),
            fail: AtomicBool::new(false),
        });
        let sender = Arc::new(P2pSender::new(
            io.clone(),
            "127.0.0.1:12345".parse().unwrap(),
            [17; 32],
        ));
        let data = vec![42; 62_500];
        for _ in 0..12 {
            sender.schedule(data.len(), 30_000_000, 60);
        }
        let mut output = VideoPipeline::default();
        output.send(&sender, 60, 1, &data, 30_000_000).unwrap();
        assert!(output.pending);
        output.send(&sender, 60, 2, &[1; 64], 30_000_000).unwrap();
        assert!(!output.pending);
        assert_eq!(
            io.seen.load(Ordering::Relaxed) as usize,
            data.len().div_ceil(FRAG_CHUNK) + 3
        );
        io.fail.store(true, Ordering::Relaxed);
        output.send(&sender, 60, 3, &data, 30_000_000).unwrap();
        assert!(output.finish().is_err());
        assert!(!output.pending);
    }

    #[test]
    fn pace_span_bounds_small_p_frame_and_idr() {
        assert_eq!(pace_span(100, 1, 30_000_000, 60), Duration::ZERO);
        assert_eq!(pace_span(5_000, 6, 30_000_000, 60), Duration::ZERO);
        let normal = pace_span(62_500, 59, 30_000_000, 60);
        assert!(normal >= Duration::from_millis(11) && normal <= Duration::from_millis(12));
        let idr_60 = pace_span(500_000, 467, 30_000_000, 60);
        assert!(idr_60 > Duration::from_millis(85) && idr_60 <= Duration::from_millis(90));
        // Never squeeze a big IDR into one display tick: span respects target rate.
        assert!(pace_span(500_000, 467, 30_000_000, 60) >= Duration::from_millis(80));
    }

    #[test]
    fn paced_frame_emits_in_order_within_bounded_span() {
        let key = [9u8; 32];
        let rx = UdpSocket::bind("127.0.0.1:0").unwrap();
        let tx = Arc::new(UdpSocket::bind("127.0.0.1:0").unwrap());
        tune_udp(&rx);
        tune_udp(&tx);
        rx.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
        let rx_addr = rx.local_addr().unwrap();
        let sender = P2pSender::new(tx, rx_addr, key);
        let frame: Vec<u8> = (0..62_500).map(|i| ((i * 37) % 251) as u8).collect();
        let t0 = Instant::now();
        sender.send_frame(60, 123, &frame, 30_000_000).unwrap();
        let elapsed = t0.elapsed();
        assert!(
            elapsed >= Duration::from_millis(6),
            "pacing too short: {elapsed:?}"
        );
        assert!(
            elapsed < Duration::from_millis(80),
            "pacing took too long: {elapsed:?}"
        );

        let data_count = frame.len().div_ceil(FRAG_CHUNK);
        let total_packets = data_count + 1;
        let mut receiver = FrameReceiver::new(key);
        let mut buf = [0u8; 2048];
        let mut completed = 0;
        let mut prev_serial = 0u64;
        for _ in 0..total_packets {
            let (n, _) = rx.recv_from(&mut buf).unwrap();
            let serial = u64::from_le_bytes(buf[..8].try_into().unwrap());
            assert_eq!(serial, prev_serial + 1, "serial order broken");
            prev_serial = serial;
            let mut valid = false;
            if let Some((cap, stamp, payload)) = receiver.ingest(&buf[..n], &mut valid) {
                assert_eq!(cap, 60);
                assert_eq!(stamp, 123);
                assert_eq!(payload, frame);
                completed += 1;
            }
        }
        assert_eq!(completed, 1);
    }
}

#[cfg(test)]
mod report_tests {
    use super::*;
    #[test]
    fn details_distinguish_keyboard_ack_from_tls_heartbeat() {
        let mut metrics = Metrics::new();
        metrics.start -= Duration::from_secs(2);
        metrics.frame(200, 0.1, true, 19, true);
        let text = metrics.update(true, 70, true, Some(8), None).unwrap();
        assert!(text.starts_with("视频P2P"));
        assert!(text.contains("延迟 19 ms    键鼠P2P往返 8 ms"));
        metrics.start -= Duration::from_secs(2);
        let text = metrics.update(true, 70, true, None, None).unwrap();
        assert!(text.starts_with("视频P2P"));
        assert!(text.contains("控制往返 70 ms"));
    }

    #[test]
    fn video_stats_mixed_paths_and_missing_samples() {
        let mut m = Metrics::new();
        m.frame(500, 0.1, true, 19, true);
        m.frame(250, 0.1, true, 21, false);
        m.frame(250, 0.1, false, 7000, true);
        let encoded = m.encode_report(1.98, 37, 20., 8);
        assert_eq!(
            video_report(&encoded).as_deref(),
            Some("fps=1.98 rtt_ms=37 latency_ms=20 udp_pct=50 kbps=8 frames=2 udp_frames=1"),
        );
        let empty = Metrics::new().encode_report(0., -2, f64::NAN, 0);
        assert_eq!(
            video_report(&empty).as_deref(),
            Some("fps=0.00 rtt_ms=-1 latency_ms=-1 udp_pct=-1 kbps=0 frames=0 udp_frames=0"),
        );
    }

    #[test]
    fn video_stats_reject_invalid_reports() {
        assert!(video_report(&[0; 23]).is_none());
        assert!(video_report(&[0; 25]).is_none());
        let mut m = Metrics::new();
        m.frame(500, 0.2, true, 22, true);
        for (field, value) in [
            (0, -1i32),
            (0, 100_001),
            (1, -2),
            (1, 60_001),
            (2, -2),
            (2, 5001),
            (3, -1),
            (3, 2),
            (4, -1),
            (4, 1_000_001),
            (5, -1),
            (5, 0),
        ] {
            let mut encoded = m.encode_report(1., 42, 22., 4);
            encoded[field * 4..field * 4 + 4].copy_from_slice(&value.to_le_bytes());
            assert!(video_report(&encoded).is_none());
        }
    }
}

pub fn start_viewer(
    identity: Arc<Identity>,
    relay: Option<RelayConfig>,
    invite_text: String,
    pin: String,
    quality: Quality,
) -> Result<Arc<ViewerHandle>, String> {
    let invite = Invitation::parse(&invite_text)?;
    if !pin.is_empty() && (pin.len() != 8 || !pin.chars().all(|c| c.is_ascii_digit())) {
        return Err("请填写 8 位临时密码".into());
    }
    if invite.id == identity.code {
        return Err("不能连接本机".into());
    }
    let id = NEXT_VIEWER.fetch_add(1, Ordering::Relaxed);
    let handle = ViewerHandle::new(id, invite.id.clone());
    let handle2 = handle.clone();
    let tls_id = TlsIdentity {
        cert: identity.cert_der.clone(),
        key: identity.key_der.clone(),
    };
    thread::spawn(move || {
        let res = run_viewer(
            identity,
            tls_id,
            relay,
            invite,
            pin,
            quality,
            handle2.clone(),
        );
        match res {
            Ok(()) => identity::log_event("viewer.closed", "closed"),
            Err(e) => {
                identity::log_event("viewer.fail", &e);
                routed(id, UiEvent::ViewerStatus(e));
            }
        }
        routed(id, UiEvent::ViewerDone);
    });
    Ok(handle)
}

fn resolve_lan(id: &str, stop: &AtomicBool) -> Option<IpAddr> {
    let mut packet = format!("DESK-LAB-01 {id}").into_bytes();
    packet.extend_from_slice(&identity::random_bytes(16));
    let mut sources = vec![Ipv4Addr::UNSPECIFIED];
    if direct::UDP_ETHERNET.load(Ordering::Acquire) {
        sources.extend(crate::netcfg::lan_sources());
    }
    let sockets: Vec<_> = sources
        .into_iter()
        .filter_map(|ip| {
            let s = UdpSocket::bind((ip, 0)).ok()?;
            s.set_nonblocking(true).ok()?;
            s.set_broadcast(true).ok()?;
            Some(s)
        })
        .collect();
    // Avoid WAN hairpinning when two PCs can already reach each other
    // directly. A discovery response is only a hint; TLS still pins the peer.
    for _ in 0..3 {
        if stop.load(Ordering::Acquire) || sockets.is_empty() {
            break;
        }
        for s in &sockets {
            let _ = s.send_to(&packet, "255.255.255.255:46371");
        }
        let end = Instant::now() + Duration::from_millis(160);
        while Instant::now() < end && !stop.load(Ordering::Acquire) {
            for s in &sockets {
                let mut buf = [0; 128];
                if let Ok((n, addr)) = s.recv_from(&mut buf) {
                    if addr.port() == 46371 && buf[..n] == packet && identity::is_private(addr.ip())
                    {
                        return Some(addr.ip());
                    }
                }
            }
            thread::sleep(Duration::from_millis(5));
        }
    }
    None
}

fn lan_channel(
    invite: &Invitation,
    tls: &TlsIdentity,
    pin: &PinMode,
    stop: &AtomicBool,
) -> Option<Channel> {
    // Only cache verified paths. Recheck TLS even when the address matches.
    static LAN: std::sync::LazyLock<Mutex<HashMap<String, (IpAddr,Instant)>>> =
        std::sync::LazyLock::new(Default::default);
    let cached = LAN.lock().unwrap().get(&invite.id).copied()
        .filter(|(_,at)| at.elapsed() < Duration::from_secs(1800)).map(|(ip,_)|ip);
    let addresses = invite.addresses.clone().unwrap_or_default();
    let end = Instant::now() + Duration::from_millis(3000);
    let mut tried = std::collections::HashSet::new();
    for ip in cached.into_iter().chain(addresses)
        .chain(std::iter::once_with(|| resolve_lan(&invite.id,stop)).flatten()) {
        if !tried.insert(ip){continue;}
        if stop.load(Ordering::Acquire) || Instant::now() >= end {
            break;
        }
        if !identity::is_private(ip) {
            continue;
        }
        let addr = SocketAddr::new(ip, 46371);
        if let Ok(sock) = TcpStream::connect_timeout(&addr, Duration::from_millis(600)) {
            let _ = sock.set_nodelay(true);
            if let Ok(ch) = Channel::connect(sock, tls, pin.clone()) {
                LAN.lock().unwrap().insert(invite.id.clone(),(ip,Instant::now()));
                identity::log_event("p2p.lan", "verified TLS direct");
                return Some(ch);
            }
        }
    }
    None
}

fn run_viewer(
    identity: Arc<Identity>,
    tls_id: TlsIdentity,
    relay: Option<RelayConfig>,
    invite: Invitation,
    pin: String,
    quality: Quality,
    handle: Arc<ViewerHandle>,
) -> Result<(), String> {
    let id = handle.id;
    let pin_mode = match &invite.pin_hash {
        Some(p) => PinMode::Exact(p.clone()),
        None => peers::known(&identity.digest,&invite.id).map(PinMode::Exact).unwrap_or_else(||PinMode::Identity(invite.id.clone())),
    };
    let ch = if let Some(ch) = lan_channel(&invite, &tls_id, &pin_mode, &handle.stop) {
        ch
    } else if let Some(cfg) = relay.as_ref().filter(|cfg| cfg.use_udp) {
        direct::dial(cfg, &invite.id, &tls_id, pin_mode, &handle.stop, id).inspect_err(|e| {
            identity::log_event("viewer.match.fail", e);
        })?
    } else {
        return Err("局域网未发现设备，请检查匹配服务的 UDP 配置".into());
    };
    let ch = Arc::new(ch);
    let quic = ch.datagrams().is_some();
    identity::log_event("viewer.connected", &format!("direct=true quic={quic}"));
    if let Ok(mut g) = handle.channel.lock() {
        *g = Some(ch.clone());
    }
    if handle.stop.load(Ordering::Relaxed) {
        return Err("连接已取消".into());
    }
    // Handshake.
    let mut hs = Vec::with_capacity(12);
    hs.extend_from_slice(&VERSION.to_le_bytes());
    hs.extend_from_slice(peers::hello(&pin));
    ch.send(&hs);
    let grant = ch.read_u8().map_err(|e| e.to_string())?;
    if grant != GRANT_WATCH && grant != GRANT_CONTROL {
        return Err("未获授权，请确认密码或重新申请".into());
    }
    #[cfg(windows)]
    let (kind,info,video_mode)=video_options::viewer(&ch,quality)?;
    #[cfg(windows)]
    identity::log_event("viewer.codec",&video_options::label(video_mode));
    #[cfg(not(windows))]
    let (kind,info)={
        ch.write_u8(quality as u8);
        tls::recv_msg(&ch).map_err(|e| e.to_string())?
    };
    if kind != H_INFO || info.len() < 16 {
        return Err("视频参数无效".into());
    }
    let width = i32::from_le_bytes([info[0], info[1], info[2], info[3]]);
    let height = i32::from_le_bytes([info[4], info[5], info[6], info[7]]);
    let fps = i32::from_le_bytes([info[8], info[9], info[10], info[11]]);
    let bits = i32::from_le_bytes([info[12], info[13], info[14], info[15]]);
    if !(160..=3840).contains(&width)
        || !(90..=2160).contains(&height)
        || !(24..=120).contains(&fps)
        || !(200_000..=50_000_000).contains(&bits)
    {
        return Err("视频参数无效".into());
    }
    identity::log_event(
        "viewer.video",
        &format!(
            "quality={:?} {}x{}@{} {}kbps",
            quality,
            width,
            height,
            fps,
            bits / 1000
        ),
    );
    let ctx = Arc::new(ViewerCtx {
        #[cfg(windows)] video_mode,
        views: screens::Views::read(width, height, &info[16..])?,
        channel: ch.clone(),
        control: grant == GRANT_CONTROL,
        input: Arc::new(udp_input::InputTx::new(ch.clone())),
        pointer: AtomicU64::new(0),
        closed: AtomicBool::new(false),
        last_clip: AtomicU64::new(0),
        audio: Mutex::new(None),
        files: Mutex::new(None),
    });
    peers::remember(&identity.digest, &ch, grant);
    *handle.ctx.lock().unwrap() = Arc::downgrade(&ctx);
    let (reply_tx, reply_rx) = mpsc::channel();
    routed(
        id,
        UiEvent::ViewerOpen {
            ctx: ctx.clone(),
            width,
            height,
            fps,
            bits,
            grant,
            reply: reply_tx,
        },
    );
    let hwnd = reply_rx
        .recv_timeout(Duration::from_secs(15))
        .map_err(|_| "远程窗口未能打开".to_string())?;
    if hwnd == 0 {
        return Err("远程窗口未能打开".into());
    }
    let audio_tx = audio::start_player(id);
    *ctx.audio.lock().unwrap() = Some(audio_tx.clone());
    // Heartbeat thread.
    let hb_ch = ch.clone();
    let ctx_hb = ctx.clone();
    thread::spawn(move || loop {
        if ctx_hb.closed.load(Ordering::Relaxed) || hb_ch.is_closed() {
            break;
        }
        send_msg(&hb_ch, C_PING, &win::now_ms().to_le_bytes());
        thread::sleep(Duration::from_millis(500));
    });
    let clock_offset = Arc::new(AtomicI32::new(0));
    let clock_synced = Arc::new(AtomicBool::new(false));
    let delay_arc = Arc::new(AtomicI32::new(-1));
    let path = Arc::new(ViewerPath::default());
    let display_path = path.clone();
    let render_tx = RenderQueue::new(ch.clone());
    #[cfg(windows)]
    render_tx.set_mode(video_mode);
    let render_rx = render_tx.clone();
    let (init_tx, init_rx) = mpsc::channel::<Result<(), String>>();
    let render_ctx = ctx.clone();
    let render_offset = clock_offset.clone();
    let render_synced = clock_synced.clone();
    let render_delay = delay_arc.clone();
    let render_thread = thread::spawn(move || {

        #[cfg(target_os = "macos")]
        crate::RENDER_ID.with(|v| v.set(id));
        #[cfg(windows)]
        let player=Media::view_mode(hwnd,width,height,fps,bits,video_mode);
        #[cfg(not(windows))]
        let player=Media::start_view(hwnd,width,height,fps,bits);
        let mut player = match player {
            Ok(p) => {
                let _ = init_tx.send(Ok(()));
                p
            }
            Err(e) => {
                let _ = init_tx.send(Err(format!("视频不可用 · {}", e)));
                return;
            }
        };
        let mut metrics = Metrics::new();
        loop {
            match render_rx.recv_timeout(Duration::from_millis(250)) {
                Ok(f) => {
                    if f.p2p
                        && (display_path.stopped.load(Ordering::Acquire)
                            || display_path.paused.load(Ordering::Acquire))
                    {
                        continue;
                    }
                    let t0 = win::tick();
                    #[cfg(windows)]
                    let selected = render_ctx.views.index();
                    #[cfg(windows)]
                    if render_ctx.views.items.len() > 1 {
                        let views = &render_ctx.views;
                        player.set_crop(views.items.get(selected).map(screens::Screen::rect)
                            .unwrap_or([0,0,width,height]));
                    }
                    #[cfg(windows)]
                    let rendered = if video_mode!=0 {
                        match player.present_checked(&f.data){
                            Ok(shown)=>shown,
                            Err(e)=>{
                                identity::log_event("viewer.render.fail",&e);
                                routed(id,UiEvent::ViewerStatus("视频设备已改变，请重连或恢复兼容设置".into()));
                                render_ctx.close();
                                break;
                            }
                        }
                    }else{player.present(&f.data)};
                    #[cfg(not(windows))]
                    let rendered=player.present(&f.data);
                    #[cfg(windows)]
                    if rendered {
                        render_ctx.views.shown.store(selected, Ordering::Release);
                    }
                    let elapsed = (win::tick() - t0) as f64 * 1000.0 / win::freq() as f64;
                    let latency = if render_synced.load(Ordering::Acquire) {
                        frame_latency(
                            win::now_ms(),
                            render_offset.load(Ordering::Relaxed),
                            f.stamp,
                        )
                    } else {
                        -1
                    };
                    metrics.frame(f.data.len(), elapsed, rendered, latency, f.p2p);
                }
                Err(RecvTimeoutError::Timeout) => {
                    if render_ctx.closed.load(Ordering::Relaxed) {
                        break;
                    }
                }
                Err(RecvTimeoutError::Disconnected) => break,
            }
            if let Some(text) = metrics.update(
                quic,
                render_delay.load(Ordering::Relaxed),
                display_path.received.load(Ordering::Acquire)
                    && !display_path.stopped.load(Ordering::Acquire)
                    && !display_path.paused.load(Ordering::Acquire),
                None,
                if quic {
                    Some(&render_ctx.channel)
                } else {
                    None
                },
            ) {
                let discarded = render_rx.discarded();
                if quic {
                    let gaps = display_path.gaps.swap(0, Ordering::Relaxed);
                    identity::log_event(
                        "viewer.playback",
                        &format!("{text} gaps={gaps} discarded={discarded}"),
                    );
                }
                routed(id, UiEvent::ViewerStats(text));
            }
        }
        drop(player);
    });
    match init_rx.recv_timeout(Duration::from_secs(10)) {
        Ok(Ok(())) => {}
        Ok(Err(e)) => return Err(e),
        Err(_) => return Err("视频不可用 · 初始化超时".into()),
    }
    let mut clock = ClockSync::new();
    let mut result = Ok(());
    let mut p2p_started = false;
    let files = file_transfer::start(
        ch.clone(),
        false,
        file_transfer::BridgeConfig::default(),
        {
            let peer = handle.peer.clone();
            Arc::new(move |mut offer, h| {
                offer.peer = Some(peer.clone());
                crate::ui::show_file_offer(offer, h)
            })
        },
        Arc::new(move |ev| routed(id, UiEvent::FileTransfer(ev))),
    );
    *ctx.files.lock().unwrap_or_else(|e| e.into_inner()) = Some(files.clone());
    let mut background=wallpaper::Receiver::default();
    send_msg(&ch,C_DESKTOP_FEATURES,b"WALL1");
    loop {
        if ctx.closed.load(Ordering::Relaxed) || handle.stop.load(Ordering::Relaxed) {
            break;
        }
        let msg = match tls::recv_msg(&ch) {
            Ok(m) => m,
            Err(e) => {
                identity::log_event("viewer.io.end", &e.to_string());
                break;
            }
        };
        match msg.0 {
            H_WALLPAPER => {
                if let Some(pixels)=background.accept(&msg.1){
                    wallpaper::store(&identity.digest,ch.matched_peer(),pixels);
                }
            }
            H_DESKTOP_FEATURES if matches!(&msg.1[..],b"WIN"|b"MAC"|b"AND") => {
                let platform=if msg.1==b"WIN"{"Windows"}else if msg.1==b"MAC"{"macOS"}else{"Android"};
                peers::save_meta(&identity.digest,ch.matched_peer(),platform,width,height);
                #[cfg(windows)]
                if msg.1==b"AND"{unsafe{win::PostMessageW(hwnd,win::WM_APP+48,0,0);}}
                #[cfg(target_os="macos")]
                if msg.1==b"AND"{extern "C" {fn MacTextInput(id:u64);} unsafe{MacTextInput(id);}}
            }
            #[cfg(windows)]
            H_CURSOR_SHAPE => {
                crate::cursor::handle_viewer_shape(hwnd, &msg.1);
            }
            H_VIDEO | H_VIDEO_STREAM => {
                if msg.0 == H_VIDEO_STREAM {
                    if !quic || !path.adaptive.load(Ordering::Acquire) {
                        continue;
                    }
                    send_msg(&ch, C_PRESENTED, &[]);
                }
                if msg.1.len() < 8 {
                    continue;
                }
                let cap = i32::from_le_bytes([msg.1[0], msg.1[1], msg.1[2], msg.1[3]]);
                let stamp = i32::from_le_bytes([msg.1[4], msg.1[5], msg.1[6], msg.1[7]]);
                if cap < 10 || cap > fps {
                    result = Err("视频参数异常".into());
                    break;
                }
                let _ = render_tx.send(RenderFrame {
                    cap,
                    stamp,
                    data: msg.1[8..].to_vec(),
                    p2p: false,
                });
            }
            H_PING => {
                if msg.1.len() >= 8 {
                    let sent = i32::from_le_bytes([msg.1[0], msg.1[1], msg.1[2], msg.1[3]]);
                    let host_now = i32::from_le_bytes([msg.1[4], msg.1[5], msg.1[6], msg.1[7]]);
                    if let Some((rtt, offset)) = clock_sample(sent, win::now_ms(), host_now) {
                        delay_arc.store(rtt, Ordering::Relaxed);
                        clock.sample(rtt, offset);
                        clock_offset.store(clock.offset_value, Ordering::Relaxed);
                        clock_synced.store(clock.synced, Ordering::Release);
                    }
                }
            }
            H_AUDIO
                if FOCUS.load(Ordering::Acquire) == id && PLAY_AUDIO.load(Ordering::Relaxed) =>
            {
                let _ = audio_tx.send(msg.1);
            }
            H_CLIP
                if ctx.control
                    && FOCUS.load(Ordering::Acquire) == id
                    && SYNC_CLIP.load(Ordering::Relaxed) =>
            {
                if let Ok(text) = String::from_utf8(msg.1) {
                    if text.len() <= 2 * 1024 * 1024 {
                        ctx.last_clip
                            .store(clipboard_hash(&text), Ordering::Relaxed);
                        routed(id, UiEvent::Clipboard(text));
                    }
                }
            }
            kind if is_file_msg(kind) => {
                // QUIC bulk chunks arrive on file_in via file-bulk-rx; on LAN TLS
                // they come through here. Both land in the file worker queue.
                files.forward_net(kind, msg.1);
            }
            H_ADAPTIVE if quic && !p2p_started => {
                path.adaptive.store(true, Ordering::Release);
                if ctx.control && msg.1 == udp_input::VERSION {
                    path.input_capable.store(true, Ordering::Release);
                }
            }
            H_UDP_KEY => {
                if quic && msg.1.len() >= 32 && !p2p_started {
                    if let Some(cfg) = relay.as_ref() {
                        p2p_started = true;
                        let mut key = [0u8; 32];
                        key.copy_from_slice(&msg.1[..32]);
                        spawn_viewer_p2p(
                            ch.clone(),
                            cfg.addr,
                            key,
                            ctx.clone(),
                            render_tx.clone(),
                            path.clone(),
                            &msg.1[32..] == PROBE_VERSION,
                        );
                    }
                }
            }
            H_UDP_READY if p2p_started => {
                if path.adaptive.load(Ordering::Acquire) {
                    if let Ok(first) = msg.1.as_slice().try_into() {
                        render_tx.reset(false);
                        path.begin(u32::from_le_bytes(first));
                    }
                    continue;
                }
                if ctx.control && msg.1 == udp_input::VERSION {
                    path.input_capable.store(true, Ordering::Release);
                }
                path.switched.store(true, Ordering::Release);
            }
            H_UDP_ENDPOINT if p2p_started => {
                if let Some(cfg) = &relay {
                    path.endpoint(&msg.1, cfg.addr);
                }
            }
            H_UDP_STOP => {
                if path.adaptive.load(Ordering::Acquire) {
                    path.pause();
                    render_tx.reset(false);
                    continue;
                }
                path.stopped.store(true, Ordering::Release);
                ctx.input.set_direct(None);
            }
            _ => {}
        }
    }
    // Wake the renderer even if the datagram worker still holds the queue.
    path.stopped.store(true, Ordering::Release);
    let close_reason = ch.close_reason();
    ctx.close();
    files.shutdown();
    identity::log_event("viewer.io.end", &format!("reason={}", close_reason));
    render_tx.close();
    let _ = render_thread.join();
    *ctx.audio.lock().unwrap() = None;
    *handle.ctx.lock().unwrap() = std::sync::Weak::new();
    if let Ok(mut g) = handle.channel.lock() {
        *g = None;
    }
    result
}

pub fn text_key(vk: i32) -> bool {
    is_text_key(vk)
}

#[cfg(test)]
mod p2p_tests {
    use super::*;

    #[test]
    fn ticket_and_packetbox() {
        let token = identity::random_bytes(48);
        let t = Ticket::new(&token).unwrap();
        let p = t.packet(1, &[]);
        assert!(t.valid(&p));
        let mut bad = p;
        bad[20] ^= 1;
        assert!(!t.valid(&bad));
        let key = [9u8; 32];
        let b = PacketBox::new(key);
        let sealed = b.seal(7, b"hello p2p").unwrap();
        let (serial, plain) = b.open(&sealed).unwrap();
        assert_eq!(serial, 7);
        assert_eq!(plain, b"hello p2p");
        let mut tampered = sealed.clone();
        tampered[20] ^= 1;
        assert!(b.open(&tampered).is_none());
    }

    #[test]
    fn udp_fragment_parity_recovery() {
        let key = [5u8; 32];
        let rx = UdpSocket::bind("127.0.0.1:0").unwrap();
        let rx_addr = rx.local_addr().unwrap();
        let tx = Arc::new(UdpSocket::bind("127.0.0.1:0").unwrap());
        let sender = P2pSender::new(tx, rx_addr, key);
        let frame: Vec<u8> = (0..5000).map(|i| ((i * 37) % 251) as u8).collect();
        sender.send_frame(60, 12345, &frame, 30_000_000).unwrap();
        rx.set_read_timeout(Some(Duration::from_millis(500)))
            .unwrap();
        let mut packets = Vec::new();
        let mut buf = [0u8; 2048];
        while packets.len() < 6 {
            match rx.recv_from(&mut buf) {
                Ok((n, _)) => packets.push(buf[..n].to_vec()),
                Err(_) => break,
            }
        }
        assert_eq!(packets.len(), 6);
        let mut receiver = FrameReceiver::new(key);
        let mut got = None;
        let mut valid = false;
        for (i, p) in packets.iter().enumerate() {
            if i == 2 {
                continue;
            }
            if let Some(f) = receiver.ingest(p, &mut valid) {
                got = Some(f);
            }
        }
        let (cap, stamp, data) = got.expect("parity should recover one missing fragment");
        assert_eq!(cap, 60);
        assert_eq!(stamp, 12345);
        assert_eq!(data, frame);
        let mut replay_valid = false;
        assert!(receiver.ingest(&packets[0], &mut replay_valid).is_none());
        assert!(!replay_valid);
    }

    pub(super) fn mock_meeting() -> (SocketAddr, Vec<u8>, Vec<u8>, thread::JoinHandle<()>) {
        let relay = UdpSocket::bind("127.0.0.1:0").unwrap();
        let relay_addr = relay.local_addr().unwrap();
        let tok1 = identity::random_bytes(48);
        let tok2 = identity::random_bytes(48);
        let c1 = tok1.clone();
        let c2 = tok2.clone();
        let server = thread::spawn(move || {
            let relay = relay;
            relay
                .set_read_timeout(Some(Duration::from_millis(200)))
                .unwrap();
            let tk1 = Ticket::new(&c1).unwrap();
            let tk2 = Ticket::new(&c2).unwrap();
            let mut cand: [Option<SocketAddr>; 2] = [None, None];
            let mut ch: [[u8; 32]; 2] = [[0u8; 32], [0u8; 32]];
            for i in 0..2 {
                let r = identity::random_bytes(32);
                ch[i].copy_from_slice(&r);
            }
            let mut ver: [Option<SocketAddr>; 2] = [None, None];
            let mut buf = [0u8; 256];
            let deadline = Instant::now() + Duration::from_secs(5);
            while Instant::now() < deadline {
                let Ok((n, src)) = relay.recv_from(&mut buf) else {
                    continue;
                };
                if n != 81 {
                    continue;
                }
                for idx in 0..2 {
                    let tk = if idx == 0 { &tk1 } else { &tk2 };
                    if !tk.valid(&buf[..81]) {
                        continue;
                    }
                    let kind = buf[16];
                    if kind == 1 {
                        if cand[idx].is_none() {
                            cand[idx] = Some(src);
                        }
                        if cand[idx] == Some(src) {
                            let p = tk.packet(2, &ch[idx]);
                            let _ = relay.send_to(&p, src);
                        }
                    } else if kind == 3 {
                        if cand[idx] != Some(src) || &buf[17..49] != &ch[idx][..] {
                            continue;
                        }
                        ver[idx] = Some(src);
                        if let (Some(v0), Some(v1)) = (ver[0], ver[1]) {
                            if v0 != v1 {
                                let describe = |ep: SocketAddr| -> [u8; 32] {
                                    let mut b = [0u8; 32];
                                    match ep.ip() {
                                        IpAddr::V4(v4) => {
                                            b[0] = 4;
                                            b[1..5].copy_from_slice(&v4.octets());
                                        }
                                        IpAddr::V6(v6) => {
                                            b[0] = 16;
                                            b[1..17].copy_from_slice(&v6.octets());
                                        }
                                    }
                                    b[17] = (ep.port() >> 8) as u8;
                                    b[18] = (ep.port() & 0xff) as u8;
                                    b
                                };
                                let p1 = tk1.packet(4, &describe(v1));
                                let _ = relay.send_to(&p1, v0);
                                let p2 = tk2.packet(4, &describe(v0));
                                let _ = relay.send_to(&p2, v1);
                                return;
                            }
                        }
                    }
                }
            }
        });
        (relay_addr, tok1, tok2, server)
    }
    #[test]
    fn meeting_and_udp_roundtrip() {
        let (relay_addr, tok1, tok2, server) = mock_meeting();
        let stop = Arc::new(AtomicBool::new(false));
        let s1 = stop.clone();
        let t1 = tok1.clone();
        let prebound = Arc::new(UdpSocket::bind("127.0.0.1:0").unwrap());
        let prebound_port = prebound.local_addr().unwrap().port();
        let h1 = thread::spawn(move || {
            run_meeting(Ticket::new(&t1).unwrap(), relay_addr, &s1, Some(prebound)).unwrap()
        });
        let s2 = stop.clone();
        let t2 = tok2.clone();
        let h2 = thread::spawn(move || {
            run_meeting(Ticket::new(&t2).unwrap(), relay_addr, &s2, None).unwrap()
        });
        let (sock1, peer1) = h1.join().unwrap();
        let (sock2, peer2) = h2.join().unwrap();
        assert_eq!(sock1.local_addr().unwrap().port(), prebound_port);
        assert_eq!(peer1.port(), sock2.local_addr().unwrap().port());
        assert_eq!(peer2.port(), sock1.local_addr().unwrap().port());
        let key = [3u8; 32];
        let sender = P2pSender::new(sock1.clone(), peer1, key);
        let frame: Vec<u8> = (0..2000).map(|i| (i % 251) as u8).collect();
        sender.send_frame(60, 777, &frame, 30_000_000).unwrap();
        sock2
            .set_read_timeout(Some(Duration::from_millis(500)))
            .unwrap();
        let mut receiver = FrameReceiver::new(key);
        let mut buf = [0u8; 2048];
        let mut got = None;
        for _ in 0..20 {
            match sock2.recv_from(&mut buf) {
                Ok((n, _)) => {
                    let mut valid = false;
                    if let Some(f) = receiver.ingest(&buf[..n], &mut valid) {
                        got = Some(f);
                        break;
                    }
                }
                Err(_) => break,
            }
        }
        let (cap, stamp, data) = got.expect("P2P frame");
        assert_eq!(cap, 60);
        assert_eq!(stamp, 777);
        assert_eq!(data, frame);
        server.join().unwrap();
    }

    #[test]
    fn peer_reflexive_learning() {
        let host = UdpSocket::bind("127.0.0.1:0").unwrap();
        let viewer = UdpSocket::bind("127.0.0.1:0").unwrap();
        let dead = UdpSocket::bind("127.0.0.1:0").unwrap();
        let dead_addr = dead.local_addr().unwrap();
        drop(dead);
        let key = [7u8; 32];
        let sender = P2pSender::new(Arc::new(host.try_clone().unwrap()), dead_addr, key);
        let boxed = PacketBox::new(key);
        let punch = boxed.seal(1, &vec![0u8; FRAG_HDR]).unwrap();
        viewer.send_to(&punch, host.local_addr().unwrap()).unwrap();
        host.set_read_timeout(Some(Duration::from_millis(500)))
            .unwrap();
        let mut buf = [0u8; 2048];
        let (n, src) = host.recv_from(&mut buf).unwrap();
        assert!(boxed.open(&buf[..n]).is_some());
        assert!(sender.set_peer(src));
        assert!(!sender.set_peer(src));
        let frame = vec![1u8, 2, 3];
        sender.send_plain(&frame).unwrap();
        viewer
            .set_read_timeout(Some(Duration::from_millis(500)))
            .unwrap();
        let (m, from) = viewer.recv_from(&mut buf).unwrap();
        assert_eq!(from, host.local_addr().unwrap());
        let (_, plain) = boxed.open(&buf[..m]).unwrap();
        assert_eq!(plain, frame);
    }

    #[test]
    fn keepalive_is_not_a_video_frame() {
        let key = [11u8; 32];
        let boxed = PacketBox::new(key);
        let packet = boxed.seal(1, &vec![0u8; FRAG_HDR]).unwrap();
        let mut receiver = FrameReceiver::new(key);
        let mut valid = false;
        assert!(receiver.ingest(&packet, &mut valid).is_none());
        assert!(valid, "the packet is authenticated, but it is not a frame");
    }
}

