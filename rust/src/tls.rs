#![allow(dead_code)]
use crate::identity::{device_code, sha256_hex};
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer, ServerName, UnixTime};
use rustls::server::danger::{ClientCertVerified, ClientCertVerifier};
use rustls::{
    ClientConfig, ClientConnection, DigitallySignedStruct, DistinguishedName, IoState,
    ServerConfig, ServerConnection, SignatureScheme,
};
use std::collections::VecDeque;
use std::io::{self, Read, Write};
use std::net::{IpAddr, Shutdown, SocketAddr, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant};

pub trait ShutdownHandle: Send + Sync {
    fn shutdown(&self);
}
pub trait RawIo: Send {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize>;
    fn write(&mut self, buf: &[u8]) -> io::Result<usize>;
    fn shutdown(&self);
    fn shutdown_handle(&self) -> Arc<dyn ShutdownHandle>;
    fn termination(&self) -> Arc<OnceLock<String>> {
        Arc::default()
    }
}

// Avoid recording peer-provided reason strings, TLS payloads, or endpoints.
fn io_reason(stage: &str, err: &io::Error) -> String {
    match err.raw_os_error() {
        Some(code) => format!("{stage}-{:?}-{code}", err.kind()),
        None => format!("{stage}-{:?}", err.kind()),
    }
}
struct TcpShutdown(TcpStream);
impl ShutdownHandle for TcpShutdown {
    fn shutdown(&self) {
        let _ = self.0.shutdown(Shutdown::Both);
    }
}
struct NoopShutdown;
impl ShutdownHandle for NoopShutdown {
    fn shutdown(&self) {}
}
impl RawIo for TcpStream {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        Read::read(self, buf)
    }
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        Write::write(self, buf)
    }
    fn shutdown(&self) {
        let _ = TcpStream::shutdown(self, Shutdown::Both);
    }
    fn shutdown_handle(&self) -> Arc<dyn ShutdownHandle> {
        match self.try_clone() {
            Ok(s) => Arc::new(TcpShutdown(s)),
            Err(_) => Arc::new(NoopShutdown),
        }
    }
}

fn b64(data: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    let mut i = 0;
    while i + 3 <= data.len() {
        let n = ((data[i] as u32) << 16) | ((data[i + 1] as u32) << 8) | data[i + 2] as u32;
        out.push(T[((n >> 18) & 63) as usize] as char);
        out.push(T[((n >> 12) & 63) as usize] as char);
        out.push(T[((n >> 6) & 63) as usize] as char);
        out.push(T[(n & 63) as usize] as char);
        i += 3;
    }
    let rem = data.len() - i;
    if rem == 1 {
        let n = (data[i] as u32) << 16;
        out.push(T[((n >> 18) & 63) as usize] as char);
        out.push(T[((n >> 12) & 63) as usize] as char);
        out.push('=');
        out.push('=');
    } else if rem == 2 {
        let n = ((data[i] as u32) << 16) | ((data[i + 1] as u32) << 8);
        out.push(T[((n >> 18) & 63) as usize] as char);
        out.push(T[((n >> 12) & 63) as usize] as char);
        out.push(T[((n >> 6) & 63) as usize] as char);
        out.push('=');
    }
    out
}

struct WsState {
    to_ws: Mutex<VecDeque<u8>>,
    to_cv: Condvar,
    from_ws: Mutex<VecDeque<u8>>,
    closed: AtomicBool,
    reason: Arc<OnceLock<String>>,
    sock: TcpStream,
    write_lock: Mutex<()>,
}
impl WsState {
    fn finish(&self, reason: String) {
        // The state change and the writer's check-before-wait must use the
        // same mutex. Atomics alone can lose the final wake-up.
        let mut pending = self.to_ws.lock().unwrap_or_else(|e| e.into_inner());
        if self.closed.load(Ordering::Relaxed) {
            return;
        }
        let local = reason == "local-close";
        let _ = self.reason.set(reason);
        self.closed.store(true, Ordering::Release);
        pending.clear();
        self.to_cv.notify_all();
        drop(pending);
        // Matching ends normally as soon as QUIC is ready. Don't make the
        // WebSocket gateway report a failed session for every handoff.
        if local {
            if let (Ok(_guard), Ok(mut writer)) =
                (self.write_lock.try_lock(), self.sock.try_clone())
            {
                if writer
                    .set_write_timeout(Some(Duration::from_millis(100)))
                    .is_ok()
                {
                    let _ = ws_write_frame(&mut writer, 0x8, &1000u16.to_be_bytes());
                }
            }
        }
        let _ = self.sock.shutdown(Shutdown::Both);
    }
}
struct WsShutdown(Arc<WsState>);
impl ShutdownHandle for WsShutdown {
    fn shutdown(&self) {
        self.0.finish("local-close".into());
    }
}
struct WsIo {
    state: Arc<WsState>,
}
impl Drop for WsIo {
    fn drop(&mut self) {
        // Also handles an abandoned relay/TLS handshake before Channel::spawn.
        self.state.finish("local-close".into());
    }
}
impl RawIo for WsIo {
    fn termination(&self) -> Arc<OnceLock<String>> {
        self.state.reason.clone()
    }
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let mut g = self.state.from_ws.lock().unwrap();
        if g.is_empty() {
            if self.state.closed.load(Ordering::Acquire) {
                return Ok(0);
            }
            return Err(io::Error::new(io::ErrorKind::WouldBlock, "ws would block"));
        }
        let mut n = 0;
        while n < buf.len() {
            match g.pop_front() {
                Some(b) => {
                    buf[n] = b;
                    n += 1;
                }
                None => break,
            }
        }
        Ok(n)
    }
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let mut g = self.state.to_ws.lock().unwrap();
        if self.state.closed.load(Ordering::Relaxed) {
            return Err(io::Error::new(io::ErrorKind::BrokenPipe, "ws closed"));
        }
        let room = (4 * 1024 * 1024usize).saturating_sub(g.len());
        if room == 0 {
            return Err(io::Error::new(io::ErrorKind::WouldBlock, "ws queue full"));
        }
        let n = room.min(buf.len());
        g.extend(buf[..n].iter().copied());
        self.state.to_cv.notify_one();
        Ok(n)
    }
    fn shutdown(&self) {
        WsShutdown(self.state.clone()).shutdown();
    }
    fn shutdown_handle(&self) -> Arc<dyn ShutdownHandle> {
        Arc::new(WsShutdown(self.state.clone()))
    }
}

fn ws_read_full(sock: &mut TcpStream, buf: &mut [u8]) -> io::Result<()> {
    let mut off = 0;
    while off < buf.len() {
        match Read::read(sock, &mut buf[off..]) {
            Ok(0) => return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "ws eof")),
            Ok(n) => off += n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

fn ws_write_frame(sock: &mut TcpStream, opcode: u8, payload: &[u8]) -> io::Result<()> {
    let mut frame = Vec::with_capacity(14 + payload.len());
    frame.push(0x80 | (opcode & 0x0f));
    let len = payload.len();
    if len <= 125 {
        frame.push(0x80 | len as u8);
    } else if len <= 65535 {
        frame.push(0x80 | 126);
        frame.extend_from_slice(&(len as u16).to_be_bytes());
    } else {
        frame.push(0x80 | 127);
        frame.extend_from_slice(&(len as u64).to_be_bytes());
    }
    let rb = crate::identity::random_bytes(4);
    let mask = [rb[0], rb[1], rb[2], rb[3]];
    frame.extend_from_slice(&mask);
    for (i, b) in payload.iter().enumerate() {
        frame.push(b ^ mask[i % 4]);
    }
    sock.write_all(&frame)
}

fn ws_reader_loop(mut sock: TcpStream, st: Arc<WsState>) {
    let reason = match ws_read_frames(&mut sock, &st) {
        Ok(reason) => reason,
        Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => "peer-eof".into(),
        Err(e) => io_reason("ws-read", &e),
    };
    st.finish(reason);
}

fn ws_read_frames(sock: &mut TcpStream, st: &WsState) -> io::Result<String> {
    loop {
        let mut h = [0u8; 2];
        ws_read_full(sock, &mut h)?;
        let opcode = h[0] & 0x0f;
        let masked = h[1] & 0x80 != 0;
        let mut len = (h[1] & 0x7f) as u64;
        if len == 126 {
            let mut b = [0u8; 2];
            ws_read_full(sock, &mut b)?;
            len = u16::from_be_bytes(b) as u64;
        } else if len == 127 {
            let mut b = [0u8; 8];
            ws_read_full(sock, &mut b)?;
            len = u64::from_be_bytes(b);
        }
        let mask = if masked {
            let mut m = [0u8; 4];
            ws_read_full(sock, &mut m)?;
            m
        } else {
            [0u8; 4]
        };
        if len > 16 * 1024 * 1024 {
            return Ok("ws-oversize".into());
        }
        let mut payload = vec![0u8; len as usize];
        ws_read_full(sock, &mut payload)?;
        if masked {
            for (i, b) in payload.iter_mut().enumerate() {
                *b ^= mask[i % 4];
            }
        }
        match opcode {
            0x1 | 0x2 | 0x0 => {
                if !payload.is_empty() {
                    let mut g = st.from_ws.lock().unwrap();
                    g.extend(payload.iter().copied());
                }
            }
            0x9 => {
                // Ping -> Pong (serialize with the writer thread).
                let _guard = st.write_lock.lock().unwrap();
                if let Err(e) = ws_write_frame(sock, 0xA, &payload) {
                    return Ok(io_reason("ws-pong-write", &e));
                }
            }
            0x8 => {
                return Ok(match payload.get(..2) {
                    Some(code) => format!("ws-close-{}", u16::from_be_bytes([code[0], code[1]])),
                    None => "ws-close".into(),
                })
            }
            _ => {}
        }
    }
}

fn ws_writer_loop(mut sock: TcpStream, st: Arc<WsState>) {
    loop {
        let mut g = st.to_ws.lock().unwrap();
        while g.is_empty() && !st.closed.load(Ordering::Relaxed) {
            g = st.to_cv.wait(g).unwrap();
        }
        if st.closed.load(Ordering::Relaxed) {
            return;
        }
        let take = g.len().min(32768);
        let payload: Vec<u8> = g.drain(..take).collect();
        drop(g);
        let _guard = st.write_lock.lock().unwrap();
        if st.closed.load(Ordering::Acquire) {
            return;
        }
        if let Err(e) = ws_write_frame(&mut sock, 0x2, &payload) {
            st.finish(io_reason("ws-write", &e));
            return;
        }
    }
}

impl WsIo {
    fn connect(ip: IpAddr, port: u16, path: &str) -> Result<WsIo, String> {
        Self::connect_with_timeout(ip, port, path, Duration::from_secs(8))
    }
    fn connect_with_timeout(
        ip: IpAddr,
        port: u16,
        path: &str,
        timeout: Duration,
    ) -> Result<WsIo, String> {
        let addr = SocketAddr::new(ip, port);
        let mut sock = TcpStream::connect_timeout(&addr, Duration::from_secs(4))
            .map_err(|e| format!("ws 连接失败: {}", e))?;
        let _ = sock.set_nodelay(true);
        let key = b64(&crate::identity::random_bytes(16));
        let req = format!(
            "GET {} HTTP/1.1\r\nHost: {}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: {}\r\nSec-WebSocket-Version: 13\r\n\r\n",
            path, ip, key
        );
        // One deadline covers the entire HTTP upgrade, including peers that
        // accept TCP and then stall or drip individual bytes indefinitely.
        let deadline = Instant::now() + timeout;
        sock.set_nonblocking(true).map_err(|e| e.to_string())?;
        let mut pending = VecDeque::from(req.into_bytes());
        let mut resp = Vec::new();
        let mut b = [0u8; 1];
        loop {
            if Instant::now() >= deadline {
                return Err("ws 握手超时".into());
            }
            if !pending.is_empty() {
                if !write_some(&mut sock, &mut pending)
                    .map_err(|e| io_reason("ws-upgrade-write", &e))?
                {
                    return Err("ws 握手关闭".into());
                }
                if !pending.is_empty() {
                    thread::sleep(Duration::from_millis(1));
                    continue;
                }
            }
            match read_sock(&mut sock, &mut b) {
                Ok(0) => return Err("ws 握手关闭".into()),
                Ok(_) => {
                    resp.push(b[0]);
                    if resp.len() > 8192 {
                        return Err("ws 响应过大".into());
                    }
                    if resp.ends_with(b"\r\n\r\n") {
                        break;
                    }
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(1))
                }
                Err(e) => return Err(io_reason("ws-upgrade-read", &e)),
            }
        }
        let head = String::from_utf8_lossy(&resp);
        if !head.starts_with("HTTP/1.1 101") && !head.starts_with("HTTP/1.0 101") {
            return Err("ws 握手失败".into());
        }
        sock.set_nonblocking(false).map_err(|e| e.to_string())?;
        let sock_r = sock.try_clone().map_err(|e| e.to_string())?;
        let sock_w = sock.try_clone().map_err(|e| e.to_string())?;
        let state = Arc::new(WsState {
            to_ws: Mutex::new(VecDeque::new()),
            to_cv: Condvar::new(),
            from_ws: Mutex::new(VecDeque::new()),
            closed: AtomicBool::new(false),
            reason: Arc::default(),
            sock,
            write_lock: Mutex::new(()),
        });
        let st_r = state.clone();
        let st_w = state.clone();
        let io = WsIo { state };
        thread::Builder::new()
            .name("ws-reader".into())
            .spawn(move || ws_reader_loop(sock_r, st_r))
            .map_err(|e| io_reason("ws-reader-start", &e))?;
        thread::Builder::new()
            .name("ws-writer".into())
            .spawn(move || ws_writer_loop(sock_w, st_w))
            .map_err(|e| io_reason("ws-writer-start", &e))?;
        Ok(io)
    }
}

fn provider() -> Arc<rustls::crypto::CryptoProvider> {
    Arc::new(rustls::crypto::ring::default_provider())
}

#[derive(Clone)]
pub enum PinMode {
    Exact(String),
    Identity(String),
    AcceptAny,
}
impl PinMode {
    fn accepts(&self, digest: &str) -> bool {
        match self {
            Self::Exact(pin) => digest.eq_ignore_ascii_case(pin),
            Self::Identity(id) => device_code(digest) == *id,
            Self::AcceptAny => true,
        }
    }
}

struct PinnedServer {
    mode: PinMode,
}
impl std::fmt::Debug for PinnedServer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("PinnedServer")
    }
}
impl ServerCertVerifier for PinnedServer {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        let digest = sha256_hex(end_entity.as_ref());
        if self.mode.accepts(&digest) {
            Ok(ServerCertVerified::assertion())
        } else {
            Err(rustls::Error::General("certificate pin mismatch".into()))
        }
    }
    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        let p = provider();
        rustls::crypto::verify_tls12_signature(
            message,
            cert,
            dss,
            &p.signature_verification_algorithms,
        )
    }
    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        let p = provider();
        rustls::crypto::verify_tls13_signature(
            message,
            cert,
            dss,
            &p.signature_verification_algorithms,
        )
    }
    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        provider()
            .signature_verification_algorithms
            .supported_schemes()
    }
}

struct AcceptAnyClient {
    hints: Vec<DistinguishedName>,
}
impl std::fmt::Debug for AcceptAnyClient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("AcceptAnyClient")
    }
}
impl ClientCertVerifier for AcceptAnyClient {
    fn root_hint_subjects(&self) -> &[DistinguishedName] {
        &self.hints
    }
    fn verify_client_cert(
        &self,
        _end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _now: UnixTime,
    ) -> Result<ClientCertVerified, rustls::Error> {
        Ok(ClientCertVerified::assertion())
    }
    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        let p = provider();
        rustls::crypto::verify_tls12_signature(
            message,
            cert,
            dss,
            &p.signature_verification_algorithms,
        )
    }
    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        let p = provider();
        rustls::crypto::verify_tls13_signature(
            message,
            cert,
            dss,
            &p.signature_verification_algorithms,
        )
    }
    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        provider()
            .signature_verification_algorithms
            .supported_schemes()
    }
    fn client_auth_mandatory(&self) -> bool {
        true
    }
}

#[derive(Clone)]
pub struct TlsIdentity {
    pub cert: Vec<u8>,
    pub key: Vec<u8>,
}

fn client_config(identity: &TlsIdentity, pin: PinMode) -> Result<Arc<ClientConfig>, String> {
    let cert = CertificateDer::from(identity.cert.clone());
    let key = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(identity.key.clone()));
    let cfg = ClientConfig::builder_with_provider(provider())
        .with_protocol_versions(&[&rustls::version::TLS12, &rustls::version::TLS13])
        .map_err(|e| e.to_string())?
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(PinnedServer { mode: pin }))
        .with_client_auth_cert(vec![cert], key)
        .map_err(|e| e.to_string())?;
    Ok(Arc::new(cfg))
}

fn server_config(identity: &TlsIdentity) -> Result<Arc<ServerConfig>, String> {
    let cert = CertificateDer::from(identity.cert.clone());
    let key = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(identity.key.clone()));
    let verifier = AcceptAnyClient { hints: Vec::new() };
    let cfg = ServerConfig::builder_with_provider(provider())
        .with_protocol_versions(&[&rustls::version::TLS12, &rustls::version::TLS13])
        .map_err(|e| e.to_string())?
        .with_client_cert_verifier(Arc::new(verifier))
        .with_single_cert(vec![cert], key)
        .map_err(|e| e.to_string())?;
    Ok(Arc::new(cfg))
}

enum Conn {
    Client(ClientConnection),
    Server(ServerConnection),
}
impl Conn {
    fn read_tls(&mut self, rd: &mut dyn Read) -> io::Result<usize> {
        match self {
            Conn::Client(c) => c.read_tls(rd),
            Conn::Server(c) => c.read_tls(rd),
        }
    }
    fn write_tls(&mut self, wr: &mut dyn Write) -> io::Result<usize> {
        match self {
            Conn::Client(c) => c.write_tls(wr),
            Conn::Server(c) => c.write_tls(wr),
        }
    }
    fn process_new_packets(&mut self) -> Result<IoState, rustls::Error> {
        match self {
            Conn::Client(c) => c.process_new_packets(),
            Conn::Server(c) => c.process_new_packets(),
        }
    }
    fn is_handshaking(&self) -> bool {
        match self {
            Conn::Client(c) => c.is_handshaking(),
            Conn::Server(c) => c.is_handshaking(),
        }
    }
    fn wants_write(&self) -> bool {
        match self {
            Conn::Client(c) => c.wants_write(),
            Conn::Server(c) => c.wants_write(),
        }
    }
    fn write_plain(&mut self, data: &[u8]) -> io::Result<()> {
        match self {
            Conn::Client(c) => c.writer().write_all(data),
            Conn::Server(c) => c.writer().write_all(data),
        }
    }
    fn write_plain_partial(&mut self, data: &[u8]) -> io::Result<usize> {
        match self {
            Conn::Client(c) => c.writer().write(data),
            Conn::Server(c) => c.writer().write(data),
        }
    }
    fn read_plain(&mut self, out: &mut Vec<u8>) -> io::Result<bool> {
        let mut buf = [0u8; 32768];
        loop {
            let r = match self {
                Conn::Client(c) => c.reader().read(&mut buf),
                Conn::Server(c) => c.reader().read(&mut buf),
            };
            match r {
                Ok(0) => return Ok(false),
                Ok(n) => {
                    out.extend_from_slice(&buf[..n]);
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => return Ok(true),
                Err(e) => return Err(e),
            }
        }
    }
    fn flush_tls(&mut self, out: &mut Vec<u8>) -> io::Result<()> {
        let mut buf = [0u8; 32768];
        loop {
            let mut slice = &mut buf[..];
            match self.write_tls(&mut slice) {
                Ok(0) => return Ok(()),
                Ok(n) => out.extend_from_slice(&buf[..n]),
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => return Ok(()),
                Err(e) => return Err(e),
            }
        }
    }
}

fn pump_bytes(conn: &mut Conn, mut data: &[u8], sink: &mut Vec<u8>) -> io::Result<()> {
    while !data.is_empty() {
        let n = conn.read_tls(&mut data)?;
        if n == 0 {
            break;
        }
        conn.process_new_packets()
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e.to_string()))?;
        conn.read_plain(sink)?;
    }
    Ok(())
}

fn pump_layered_bytes(
    outer: &mut Conn,
    inner: &mut Conn,
    mut data: &[u8],
    sink: &mut Vec<u8>,
) -> io::Result<()> {
    while !data.is_empty() {
        let n = outer.read_tls(&mut data)?;
        if n == 0 {
            break;
        }
        outer
            .process_new_packets()
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e.to_string()))?;
        let mut mid = Vec::new();
        outer.read_plain(&mut mid)?;
        let mut ms: &[u8] = &mid;
        while !ms.is_empty() {
            let m = inner.read_tls(&mut ms)?;
            if m == 0 {
                break;
            }
            inner
                .process_new_packets()
                .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e.to_string()))?;
            inner.read_plain(sink)?;
        }
    }
    Ok(())
}

fn feed_bytes(conn: &mut Conn, data: &[u8]) -> io::Result<()> {
    let mut slice = data;
    while !slice.is_empty() {
        let n = conn.read_tls(&mut slice)?;
        if n == 0 {
            break;
        }
        conn.process_new_packets()
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e.to_string()))?;
    }
    Ok(())
}

fn write_some(sock: &mut dyn RawIo, out: &mut VecDeque<u8>) -> io::Result<bool> {
    while !out.is_empty() {
        let (front, _) = out.as_slices();
        match sock.write(front) {
            Ok(0) => return Ok(false),
            Ok(n) => {
                out.drain(..n);
            }
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => return Ok(true),
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        }
    }
    Ok(true)
}

/// Write all inner TLS bytes into the outer TLS layer, draining the outer
/// layer into `out` whenever its bounded send buffer fills up.
fn write_outer_all(outer: &mut Conn, mut data: &[u8], out: &mut VecDeque<u8>) -> io::Result<()> {
    while !data.is_empty() {
        match outer.write_plain_partial(data)? {
            0 => {
                let mut flushed = Vec::new();
                outer.flush_tls(&mut flushed)?;
                if flushed.is_empty() {
                    return Err(io::Error::new(io::ErrorKind::WriteZero, "TLS 发送缓冲已满"));
                }
                out.extend(flushed);
            }
            n => data = &data[n..],
        }
    }
    Ok(())
}

fn read_sock(sock: &mut dyn RawIo, buf: &mut [u8]) -> io::Result<usize> {
    loop {
        match sock.read(buf) {
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            other => return other,
        }
    }
}

/// Handshake a single TLS layer directly over a nonblocking TCP socket.
fn handshake_direct(sock: &mut dyn RawIo, conn: &mut Conn) -> Result<(), String> {
    let mut out: VecDeque<u8> = VecDeque::new();
    let deadline = std::time::Instant::now() + Duration::from_secs(8);
    loop {
        if std::time::Instant::now() > deadline {
            return Err("TLS 握手超时".into());
        }
        let mut buf = [0u8; 32768];
        match read_sock(sock, &mut buf) {
            Ok(0) => return Err("TLS 连接已关闭".into()),
            Ok(n) => {
                feed_bytes(conn, &buf[..n]).map_err(|e| e.to_string())?;
            }
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => {}
            Err(e) => return Err(e.to_string()),
        }
        let mut tls = Vec::new();
        conn.flush_tls(&mut tls).map_err(|e| e.to_string())?;
        out.extend(tls);
        if !write_some(sock, &mut out).map_err(|e| e.to_string())? {
            return Err("TLS 写入失败".into());
        }
        if !conn.is_handshaking() && !conn.wants_write() && out.is_empty() {
            return Ok(());
        }
        thread::sleep(Duration::from_millis(1));
    }
}

/// Pump one step of layered TLS (outer carries inner). Returns (progressed, plaintext_from_inner).
fn pump_layered(
    sock: &mut dyn RawIo,
    outer: &mut Conn,
    inner: &mut Conn,
    out: &mut VecDeque<u8>,
    plaintext: &mut Vec<u8>,
) -> Result<bool, String> {
    let mut progress = false;
    let mut buf = [0u8; 32768];
    match read_sock(sock, &mut buf) {
        Ok(0) => return Err("连接已关闭".into()),
        Ok(n) => {
            feed_bytes(outer, &buf[..n]).map_err(|e| e.to_string())?;
            progress = true;
        }
        Err(e) if e.kind() == io::ErrorKind::WouldBlock => {}
        Err(e) => return Err(e.to_string()),
    }
    // outer plaintext -> inner TLS records
    let mut from_outer = Vec::new();
    outer
        .read_plain(&mut from_outer)
        .map_err(|e| e.to_string())?;
    if !from_outer.is_empty() {
        progress = true;
        feed_bytes(inner, &from_outer).map_err(|e| e.to_string())?;
    }
    // inner plaintext -> application
    let before = plaintext.len();
    let ok = inner.read_plain(plaintext).map_err(|e| e.to_string())?;
    if !ok && plaintext.len() == before {
        return Err("连接已关闭".into());
    }
    if plaintext.len() != before {
        progress = true;
    }
    // flush inner into outer
    let mut inner_tls = Vec::new();
    inner.flush_tls(&mut inner_tls).map_err(|e| e.to_string())?;
    if !inner_tls.is_empty() {
        progress = true;
        write_outer_all(outer, &inner_tls, out).map_err(|e| e.to_string())?;
    }
    // flush outer into socket
    let mut outer_tls = Vec::new();
    outer.flush_tls(&mut outer_tls).map_err(|e| e.to_string())?;
    if !outer_tls.is_empty() {
        progress = true;
        out.extend(outer_tls);
    }
    if !write_some(sock, out).map_err(|e| e.to_string())? {
        return Err("连接写入失败".into());
    }
    Ok(progress)
}

fn handshake_layered(
    sock: &mut dyn RawIo,
    outer: &mut Conn,
    inner: &mut Conn,
) -> Result<Vec<u8>, String> {
    let mut out = VecDeque::new();
    let mut early = Vec::new();
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    loop {
        if std::time::Instant::now() > deadline {
            return Err("TLS 握手超时".into());
        }
        let p = pump_layered(sock, outer, inner, &mut out, &mut early)?;
        if !outer.is_handshaking()
            && !inner.is_handshaking()
            && !inner.wants_write()
            && !outer.wants_write()
            && out.is_empty()
        {
            return Ok(early);
        }
        if !p {
            thread::sleep(Duration::from_millis(1));
        }
    }
}

/// Status 3 is a matching-only hub. Status 2 is the deployed hub, which
/// requires a nested TLS handshake for the same short setup exchange.
fn relay_hello(
    sock: &mut dyn RawIo,
    outer: &mut Conn,
    hello: &[u8],
    stop: &AtomicBool,
) -> Result<(Vec<u8>, Option<String>, Vec<u8>), String> {
    let mut out = VecDeque::new();
    outer.write_plain(hello).map_err(|e| e.to_string())?;
    let mut tls = Vec::new();
    outer.flush_tls(&mut tls).map_err(|e| e.to_string())?;
    out.extend(tls);
    write_some(sock, &mut out).map_err(|e| e.to_string())?;
    let mut plain = Vec::new();
    let deadline = std::time::Instant::now() + Duration::from_secs(25);
    loop {
        if stop.load(Ordering::Acquire) {
            return Err("连接已取消".into());
        }
        if std::time::Instant::now() > deadline {
            return Err("设备匹配超时".into());
        }
        let mut buf = [0u8; 32768];
        match read_sock(sock, &mut buf) {
            Ok(0) => return Err("匹配连接已关闭".into()),
            Ok(n) => feed_bytes(outer, &buf[..n]).map_err(|e| e.to_string())?,
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => {}
            Err(e) => return Err(e.to_string()),
        }
        outer.read_plain(&mut plain).map_err(|e| e.to_string())?;
        let mut tls = Vec::new();
        outer.flush_tls(&mut tls).map_err(|e| e.to_string())?;
        if !tls.is_empty() {
            out.extend(tls);
        }
        if !out.is_empty() && !write_some(sock, &mut out).map_err(|e| e.to_string())? {
            return Err("匹配请求发送失败".into());
        }
        if !plain.is_empty() {
            match plain[0] {
                2 if plain.len() >= 49 => {
                    return Ok((plain[1..49].to_vec(), None, plain[49..].to_vec()))
                }
                3 if plain.len() >= 113 => {
                    let digest = &plain[49..113];
                    if !digest.iter().all(u8::is_ascii_hexdigit) {
                        return Err("匹配设备证书指纹无效".into());
                    }
                    let pin = String::from_utf8_lossy(digest).to_ascii_uppercase();
                    return Ok((plain[1..49].to_vec(), Some(pin), plain[113..].to_vec()));
                }
                2 | 3 => {}
                _ => return Err("未获得 UDP 打洞凭据".into()),
            }
        }
        thread::sleep(Duration::from_millis(1));
    }
}

struct SharedIn {
    chunks: VecDeque<Vec<u8>>,
    front: usize,
    total: usize,
    closed: bool,
}

// A worker may now unwind without taking down the whole app. Always wake
// blocking readers so the session can release input and restore the home UI.
fn new_shared_in() -> Arc<(Mutex<SharedIn>, Condvar)> {
    Arc::new((
        Mutex::new(SharedIn {
            chunks: VecDeque::new(),
            front: 0,
            total: 0,
            closed: false,
        }),
        Condvar::new(),
    ))
}

fn close_shared(q: &Arc<(Mutex<SharedIn>, Condvar)>) {
    let (lock, cv) = &**q;
    let mut g = lock.lock().unwrap_or_else(|e| e.into_inner());
    g.closed = true;
    cv.notify_all();
}

fn read_shared(
    q: &Arc<(Mutex<SharedIn>, Condvar)>,
    n: usize,
    timeout: Option<Duration>,
) -> io::Result<Vec<u8>> {
    let start = Instant::now();
    let (lock, cv) = &**q;
    let mut g = lock.lock().unwrap();
    loop {
        if g.total >= n {
            let mut out = Vec::with_capacity(n);
            while out.len() < n {
                let front = g.chunks.pop_front().unwrap();
                let start = g.front;
                let take = std::cmp::min(n - out.len(), front.len() - start);
                out.extend_from_slice(&front[start..start + take]);
                g.total -= take;
                if start + take == front.len() {
                    g.front = 0;
                } else {
                    g.front = start + take;
                    g.chunks.push_front(front);
                }
            }
            return Ok(out);
        }
        if g.closed {
            return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "连接已关闭"));
        }
        match timeout {
            Some(d) => {
                let remaining = d.saturating_sub(start.elapsed());
                if remaining.is_zero() {
                    return Err(io::Error::new(io::ErrorKind::TimedOut, "读取超时"));
                }
                let (ng, res) = cv.wait_timeout(g, remaining).unwrap();
                g = ng;
                if res.timed_out() && g.total < n {
                    return Err(io::Error::new(io::ErrorKind::TimedOut, "读取超时"));
                }
            }
            None => {
                g = cv.wait(g).unwrap();
            }
        }
    }
}

struct ChannelEnd {
    incoming: Arc<(Mutex<SharedIn>, Condvar)>,
    file_in: Arc<(Mutex<SharedIn>, Condvar)>,
    closed: Arc<AtomicBool>,
    reason: Arc<OnceLock<String>>,
}
impl Drop for ChannelEnd {
    fn drop(&mut self) {
        if thread::panicking() {
            let _ = self.reason.set("tls-worker-panic".into());
        }
        self.closed.store(true, Ordering::Release);
        close_shared(&self.incoming);
        close_shared(&self.file_in);
    }
}

#[path = "quic.rs"]
mod quic;
pub(crate) use quic::Datagrams;

enum Outbound {
    Tls(Sender<Vec<u8>>),
    Direct(quic::Streams),
}

pub struct Channel {
    out: Outbound,
    peer_digest: String,
    incoming: Arc<(Mutex<SharedIn>, Condvar)>,
    file_in: Arc<(Mutex<SharedIn>, Condvar)>,
    closed: Arc<AtomicBool>,
    shut: Arc<dyn ShutdownHandle>,
    reason: Arc<OnceLock<String>>,
}

impl Drop for Channel {
    fn drop(&mut self) {
        self.close();
    }
}

impl Channel {
    // For native UI tests on desktops that disallow TCP loopback. The two
    // endpoints still perform the normal mutual TLS handshake and pin check.
    #[cfg(test)]
    pub(crate) fn ui_pair(host:TlsIdentity, viewer:TlsIdentity, pin:PinMode) -> (Self,Self) {
        #[derive(Default)]
        struct Pipe {
            read: Arc<Mutex<VecDeque<u8>>>,
            write: Arc<Mutex<VecDeque<u8>>>,
            done: Arc<AtomicBool>,
        }
        impl ShutdownHandle for Pipe {
            fn shutdown(&self){self.done.store(true,Ordering::Release);}
        }
        impl RawIo for Pipe {
            fn read(&mut self, buf:&mut [u8])->io::Result<usize>{
                let mut q=self.read.lock().unwrap();
                if !q.is_empty(){return Read::read(&mut *q,buf)}
                if self.done.load(Ordering::Acquire){Ok(0)}else{Err(io::ErrorKind::WouldBlock.into())}
            }
            fn write(&mut self,buf:&[u8])->io::Result<usize>{
                self.write.lock().unwrap().extend(buf.iter().copied());
                Ok(buf.len())
            }
            fn shutdown(&self){ShutdownHandle::shutdown(self)}
            fn shutdown_handle(&self)->Arc<dyn ShutdownHandle>{
                Arc::new(Pipe{done:self.done.clone(),..Default::default()})
            }
        }
        let mut a=Pipe::default();
        let mut b=Pipe{read:a.write.clone(),write:a.read.clone(),done:a.done.clone()};
        let t=thread::spawn(move||{
            let mut conn=Conn::Server(ServerConnection::new(server_config(&host).unwrap()).unwrap());
            handshake_direct(&mut a,&mut conn).unwrap();
            Self::spawn(Box::new(a),vec![conn],vec![]).unwrap()
        });
        let mut conn=Conn::Client(ClientConnection::new(client_config(&viewer,pin).unwrap(),ServerName::try_from("DeskLab").unwrap()).unwrap());
        handshake_direct(&mut b,&mut conn).unwrap();
        let client=Self::spawn(Box::new(b),vec![conn],vec![]).unwrap();
        (client,t.join().unwrap())
    }

    fn spawn(
        sock: Box<dyn RawIo>,
        mut layers: Vec<Conn>,
        early: Vec<u8>,
    ) -> Result<Channel, String> {
        let shut = sock.shutdown_handle();
        let reason = sock.termination();
        let certs = match layers.last().ok_or("缺少 TLS 认证")? {
            Conn::Server(c) => c.peer_certificates(),
            Conn::Client(c) => c.peer_certificates(),
        };
        let peer_digest = certs
            .and_then(|certs| certs.first())
            .map(|cert| sha256_hex(cert.as_ref()))
            .ok_or("缺少对端证书")?;
        let (tx, rx): (Sender<Vec<u8>>, Receiver<Vec<u8>>) = mpsc::channel();
        let mut seed = early;
        {
            if layers.len() > 1 {
                let (a, b) = layers.split_at_mut(1);
                let mut mid = Vec::new();
                a[0].read_plain(&mut mid)
                    .map_err(|e| io_reason("outer-tls-start", &e))?;
                if !mid.is_empty() {
                    feed_bytes(&mut b[0], &mid).map_err(|e| io_reason("inner-tls-start", &e))?;
                }
            }
            let mut more = Vec::new();
            layers
                .last_mut()
                .unwrap()
                .read_plain(&mut more)
                .map_err(|e| io_reason("tls-plaintext-start", &e))?;
            seed.extend(more);
        }
        let mut initial = SharedIn {
            chunks: VecDeque::new(),
            front: 0,
            total: 0,
            closed: false,
        };
        if !seed.is_empty() {
            initial.total = seed.len();
            initial.chunks.push_back(seed);
        }
        let incoming = Arc::new((Mutex::new(initial), Condvar::new()));
        let file_in = new_shared_in();
        let closed = Arc::new(AtomicBool::new(false));
        let inc2 = incoming.clone();
        let fin2 = file_in.clone();
        let closed2 = closed.clone();
        let worker_reason = reason.clone();
        thread::Builder::new()
            .name("tls-channel".into())
            .spawn(move || {
                let mut sock = sock;
                let _end = ChannelEnd {
                    incoming: inc2.clone(),
                    file_in: fin2,
                    closed: closed2.clone(),
                    reason: worker_reason.clone(),
                };
                let mut out: VecDeque<u8> = VecDeque::new();
                let layered = layers.len() > 1;
                let mut current: Option<(Vec<u8>, usize)> = None;
                let end = 'pump: loop {
                    if closed2.load(Ordering::Relaxed) {
                        break "local-close".to_owned();
                    }
                    let mut progress = false;
                    let mut buf = [0u8; 32768];
                    let mut sink = Vec::new();
                    match read_sock(sock.as_mut(), &mut buf) {
                        Ok(0) => break "peer-eof".into(),
                        Ok(n) => {
                            progress = true;
                            let r = if layered {
                                let (a, b) = layers.split_at_mut(1);
                                pump_layered_bytes(&mut a[0], &mut b[0], &buf[..n], &mut sink)
                            } else {
                                pump_bytes(&mut layers[0], &buf[..n], &mut sink)
                            };
                            if let Err(e) = r {
                                break io_reason(
                                    if layered {
                                        "layered-tls-read"
                                    } else {
                                        "tls-read"
                                    },
                                    &e,
                                );
                            }
                        }
                        Err(e) if e.kind() == io::ErrorKind::WouldBlock => {}
                        Err(e) => break io_reason("read", &e),
                    }
                    if !sink.is_empty() {
                        let (lock, cv) = &*inc2;
                        let mut g = lock.lock().unwrap();
                        g.total += sink.len();
                        g.chunks.push_back(sink);
                        cv.notify_all();
                    }
                    // Outgoing plaintext, honouring rustls buffer limits with
                    // partial writes instead of failing the whole connection.
                    // Stop staging more ciphertext when the socket is backed up.
                    // Inbound messages and shutdown must still make progress.
                    while out.len() < 256 * 1024 {
                        if current.is_none() {
                            match rx.try_recv() {
                                Ok(d) => {
                                    if d.is_empty() {
                                        continue;
                                    }
                                    current = Some((d, 0));
                                }
                                Err(_) => break,
                            }
                        }
                        let (data, off) = current.take().unwrap();
                        let inner = layers.last_mut().unwrap();
                        match inner.write_plain_partial(&data[off..]) {
                            Ok(0) => {
                                current = Some((data, off));
                                break;
                            }
                            Ok(n) => {
                                progress = true;
                                if off + n < data.len() {
                                    current = Some((data, off + n));
                                    break;
                                }
                            }
                            Err(e) => break 'pump io_reason("tls-write", &e),
                        }
                    }
                    // Flush innermost TLS into outer (if layered) or socket.
                    let inner_idx = layers.len() - 1;
                    let mut tls_bytes = Vec::new();
                    if let Err(e) = layers[inner_idx].flush_tls(&mut tls_bytes) {
                        break io_reason("tls-flush", &e);
                    }
                    if !tls_bytes.is_empty() {
                        progress = true;
                        if layered {
                            if let Err(e) = write_outer_all(&mut layers[0], &tls_bytes, &mut out) {
                                break io_reason("outer-tls-write", &e);
                            }
                        } else {
                            out.extend(tls_bytes);
                        }
                    }
                    if layered {
                        let mut outer_bytes = Vec::new();
                        if let Err(e) = layers[0].flush_tls(&mut outer_bytes) {
                            break io_reason("outer-tls-flush", &e);
                        }
                        if !outer_bytes.is_empty() {
                            progress = true;
                            out.extend(outer_bytes);
                        }
                    }
                    if !out.is_empty() {
                        let before = out.len();
                        match write_some(sock.as_mut(), &mut out) {
                            Ok(true) => progress |= out.len() < before,
                            Ok(false) => break "write-WriteZero".into(),
                            Err(e) => break io_reason("write", &e),
                        }
                    }
                    if !progress {
                        thread::sleep(Duration::from_millis(1));
                    }
                };
                let _ = worker_reason.set(end);
                sock.shutdown();
            })
            .map_err(|e| io_reason("channel-start", &e))?;
        Ok(Channel {
            out: Outbound::Tls(tx),
            peer_digest,
            incoming,
            file_in,
            closed,
            shut,
            reason,
        })
    }

    pub fn accept(sock: TcpStream, tls: &TlsIdentity) -> Result<Channel, String> {
        let mut sock = sock;
        sock.set_nonblocking(true).map_err(|e| e.to_string())?;
        let cfg = server_config(tls)?;
        let mut conn = Conn::Server(ServerConnection::new(cfg).map_err(|e| e.to_string())?);
        handshake_direct(&mut sock, &mut conn)?;
        Self::spawn(Box::new(sock), vec![conn], Vec::new())
    }

    pub fn connect(sock: TcpStream, tls: &TlsIdentity, pin: PinMode) -> Result<Channel, String> {
        let mut sock = sock;
        sock.set_nonblocking(true).map_err(|e| e.to_string())?;
        let cfg = client_config(tls, pin)?;
        let name = ServerName::try_from("DeskLab").map_err(|e| e.to_string())?;
        let mut conn = Conn::Client(ClientConnection::new(cfg, name).map_err(|e| e.to_string())?);
        handshake_direct(&mut sock, &mut conn)?;
        Self::spawn(Box::new(sock), vec![conn], Vec::new())
    }

    pub fn presence(addr: SocketAddr, tls: &TlsIdentity, pin: &str, ws: bool, keys: &[&str]) -> Result<Vec<u8>,String> {
        let mut io: Box<dyn RawIo> = if ws {
            Box::new(WsIo::connect(addr.ip(), if addr.port()==443 {443}else{80}, "/desklab/")?)
        } else {
            let sock=TcpStream::connect_timeout(&addr, Duration::from_secs(4)).map_err(|e|e.to_string())?;
            sock.set_nonblocking(true).map_err(|e|e.to_string())?;
            Box::new(sock)
        };
        let name=ServerName::try_from("DeskLabHub").map_err(|e|e.to_string())?;
        let cfg=client_config(tls,PinMode::Exact(pin.to_string()))?;
        let mut conn=Conn::Client(ClientConnection::new(cfg,name).map_err(|e|e.to_string())?);
        handshake_direct(io.as_mut(),&mut conn)?;
        let ch=Self::spawn(io,vec![conn],vec![])?;
        let mut packet=vec![5,keys.len() as u8];
        for key in keys {packet.extend_from_slice(key.as_bytes());}
        ch.send(&packet);
        ch.read_exact_timeout(keys.len(),Some(Duration::from_secs(5))).map_err(|e|e.to_string())
    }

    pub fn connect_match(
        addr: SocketAddr,
        tls: &TlsIdentity,
        relay_pin: &str,
        host_mode: bool,
        target: &str,
        use_websocket: bool,
        viewer_pin: PinMode,
        stop: &AtomicBool,
    ) -> Result<(Channel, Option<Vec<u8>>), String> {
        let mut last = String::new();
        let order: [u8; 2] = if use_websocket { [1, 0] } else { [0, 1] };
        for mode in order {
            if stop.load(Ordering::Acquire) {
                return Err("连接已取消".into());
            }
            let began = Instant::now();
            let r = if mode == 0 {
                TcpStream::connect_timeout(&addr, Duration::from_secs(4))
                    .map_err(|e| format!("tcp 连接失败: {}", e))
                    .and_then(|sock| {
                        let _ = sock.set_nodelay(true);
                        sock.set_nonblocking(true).map_err(|e| e.to_string())?;
                        Self::finish_match(
                            Box::new(sock),
                            tls,
                            relay_pin,
                            host_mode,
                            target,
                            viewer_pin.clone(),
                            stop,
                        )
                    })
            } else {
                let ws_port = if addr.port() == 443 { 443 } else { 80 };
                WsIo::connect(addr.ip(), ws_port, "/desklab/").and_then(|io| {
                    Self::finish_match(
                        Box::new(io),
                        tls,
                        relay_pin,
                        host_mode,
                        target,
                        viewer_pin.clone(),
                        stop,
                    )
                })
            };
            match r {
                Ok(v) => {
                    crate::identity::log_event(
                        if mode == 0 {
                            "match.tcp.connected"
                        } else {
                            "match.ws.connected"
                        },
                        if host_mode { "host" } else { "viewer" },
                    );
                    return Ok(v);
                }
                Err(e) => {
                    crate::identity::log_event(
                        if mode == 0 {
                            "match.tcp.fail"
                        } else {
                            "match.ws.fail"
                        },
                        &e,
                    );
                    if e.contains("证书")
                        || e.contains("邀请不一致")
                        || e.contains("pin mismatch")
                        || e.contains("打洞凭据")
                        || (host_mode && began.elapsed() >= Duration::from_secs(18))
                    {
                        return Err(e);
                    }
                    last = e;
                }
            }
        }
        Err(if last.is_empty() {
            "匹配服务连接失败".into()
        } else {
            last
        })
    }

    fn finish_match(
        mut io: Box<dyn RawIo>,
        tls: &TlsIdentity,
        relay_pin: &str,
        host_mode: bool,
        target: &str,
        viewer_pin: PinMode,
        stop: &AtomicBool,
    ) -> Result<(Channel, Option<Vec<u8>>), String> {
        let outer_cfg = client_config(tls, PinMode::Exact(relay_pin.to_string()))?;
        let name = ServerName::try_from("DeskLabHub").map_err(|e| e.to_string())?;
        let mut outer =
            Conn::Client(ClientConnection::new(outer_cfg, name).map_err(|e| e.to_string())?);
        handshake_direct(io.as_mut(), &mut outer)?;
        let kind: u8 = if host_mode { 3 } else { 4 };
        let mut hello = Vec::with_capacity(10);
        hello.push(kind);
        hello.extend_from_slice(target.as_bytes());
        let (ticket, peer, leftover) = relay_hello(io.as_mut(), &mut outer, &hello, stop)?;
        if let Some(pin) = peer {
            // The hub reports the matched client's mTLS fingerprint. Enforce
            // the invitation here and match the actual QUIC certificate again.
            if !viewer_pin.accepts(&pin) {
                return Err("匹配设备与邀请不一致".into());
            }
            let mut signal = Self::spawn(io, vec![outer], leftover)?;
            signal.peer_digest = pin;
            return Ok((signal, Some(ticket)));
        }
        let mut inner = if host_mode {
            let cfg = server_config(tls)?;
            Conn::Server(ServerConnection::new(cfg).map_err(|e| e.to_string())?)
        } else {
            let cfg = client_config(tls, viewer_pin)?;
            let n = ServerName::try_from("DeskLab").map_err(|e| e.to_string())?;
            Conn::Client(ClientConnection::new(cfg, n).map_err(|e| e.to_string())?)
        };
        if !leftover.is_empty() {
            feed_bytes(&mut inner, &leftover).map_err(|e| e.to_string())?;
        }
        let early = handshake_layered(io.as_mut(), &mut outer, &mut inner)?;
        let ch = Self::spawn(io, vec![outer, inner], early)?;
        Ok((ch, Some(ticket)))
    }

    pub fn send(&self, data: &[u8]) {
        match &self.out {
            Outbound::Tls(tx) => {
                let _ = tx.send(data.to_vec());
            }
            Outbound::Direct(direct) => direct.send_control(data.to_vec()),
        }
    }

    pub(crate) fn datagrams(&self) -> Option<Arc<Datagrams>> {
        match &self.out {
            Outbound::Direct(direct) => Some(direct.packets.clone()),
            Outbound::Tls(_) => None,
        }
    }
    pub(crate) fn matched_peer(&self) -> &str {
        &self.peer_digest
    }

    #[cfg(windows)]
    pub(crate) fn starts_with_byte(&self, byte:u8)->bool {
        let g=self.incoming.0.lock().unwrap();
        g.chunks.front().and_then(|part|part.get(g.front))==Some(&byte)
    }
    pub fn read_exact(&self, n: usize) -> io::Result<Vec<u8>> {
        self.read_exact_timeout(n, None)
    }

    pub fn read_exact_timeout(&self, n: usize, timeout: Option<Duration>) -> io::Result<Vec<u8>> {
        read_shared(&self.incoming, n, timeout)
    }

    pub fn read_file_exact_timeout(&self, n: usize, timeout: Option<Duration>) -> io::Result<Vec<u8>> {
        read_shared(&self.file_in, n, timeout)
    }

    pub fn send_file_msg(&self, kind: u32, payload: &[u8]) -> io::Result<()> {
        if self.is_closed() {
            return Err(io::Error::new(io::ErrorKind::BrokenPipe, "连接已关闭"));
        }
        let mut buf = Vec::with_capacity(8 + payload.len());
        buf.extend_from_slice(&kind.to_le_bytes());
        buf.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        buf.extend_from_slice(payload);
        match &self.out {
            Outbound::Direct(direct) => direct.send_file(buf),
            Outbound::Tls(tx) => tx
                .send(buf)
                .map_err(|_| io::Error::new(io::ErrorKind::BrokenPipe, "连接已关闭")),
        }
    }

    pub fn is_closed(&self) -> bool {
        self.closed.load(Ordering::Acquire)
    }

    /// First terminal event wins, including a WebSocket close received before
    /// the TLS worker encountered EOF. The return value contains no peer text.
    pub fn close_reason(&self) -> String {
        self.reason.get().cloned().unwrap_or_else(|| "open".into())
    }

    pub fn close(&self) {
        let _ = self.reason.set("local-close".into());
        self.closed.store(true, Ordering::Release);
        self.shut.shutdown();
        close_shared(&self.incoming);
        close_shared(&self.file_in);
    }

    pub fn write_u8(&self, v: u8) {
        self.send(&[v]);
    }
    pub fn write_i32(&self, v: i32) {
        self.send(&v.to_le_bytes());
    }
    pub fn write_u32(&self, v: u32) {
        self.send(&v.to_le_bytes());
    }
    pub fn read_u8(&self) -> io::Result<u8> {
        Ok(self.read_exact(1)?[0])
    }
    pub fn read_i32(&self) -> io::Result<i32> {
        let b = self.read_exact(4)?;
        Ok(i32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }
    pub fn read_u32(&self) -> io::Result<u32> {
        let b = self.read_exact(4)?;
        Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }
}

pub fn send_msg(ch: &Channel, kind: u32, payload: &[u8]) {
    let mut buf = Vec::with_capacity(8 + payload.len());
    buf.extend_from_slice(&kind.to_le_bytes());
    buf.extend_from_slice(&(payload.len() as u32).to_le_bytes());
    buf.extend_from_slice(payload);
    if let Outbound::Direct(direct) = &ch.out {
        direct.send_message(kind, buf);
    } else {
        ch.send(&buf);
    }
}

pub fn recv_msg(ch: &Channel) -> io::Result<(u32, Vec<u8>)> {
    let head = ch.read_exact(8)?;
    let kind = u32::from_le_bytes([head[0], head[1], head[2], head[3]]);
    let len = u32::from_le_bytes([head[4], head[5], head[6], head[7]]) as usize;
    if len > 16 * 1024 * 1024 {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "消息过大"));
    }
    let payload = if len > 0 {
        ch.read_exact(len)?
    } else {
        Vec::new()
    };
    Ok((kind, payload))
}

// Bulk file stream receiver (QUIC low-priority directional file lanes only).
// On LAN TLS, bulk records arrive in recv_msg's stream and are forwarded to the
// file engine directly by the session loop.
pub fn recv_file_msg(ch: &Channel, timeout: Option<Duration>) -> io::Result<(u32, Vec<u8>)> {
    let head = ch.read_file_exact_timeout(8, timeout)?;
    let kind = u32::from_le_bytes([head[0], head[1], head[2], head[3]]);
    let len = u32::from_le_bytes([head[4], head[5], head[6], head[7]]) as usize;
    if len > 16 * 1024 * 1024 {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "消息过大"));
    }
    let payload = if len > 0 {
        ch.read_file_exact_timeout(len, timeout)?
    } else {
        Vec::new()
    };
    Ok((kind, payload))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::identity::Identity;
    use std::net::TcpListener;

    #[test]
    fn worker_unwind_marks_the_transport_closed() {
        let incoming = Arc::new((
            Mutex::new(SharedIn {
                chunks: VecDeque::new(),
                front: 0,
                total: 0,
                closed: false,
            }),
            Condvar::new(),
        ));
        let reason: Arc<OnceLock<String>> = Arc::default();
        let closed = Arc::new(AtomicBool::new(false));
        let guard = ChannelEnd {
            incoming: incoming.clone(),
            file_in: new_shared_in(),
            reason: reason.clone(),
            closed: closed.clone(),
        };
        let worker = thread::spawn(move || {
            let _end = guard;
            panic!("synthetic transport failure")
        });
        assert!(worker.join().is_err());
        assert!(closed.load(Ordering::Acquire));
        assert!(incoming.0.lock().unwrap().closed);
        assert_eq!(reason.get().unwrap(), "tls-worker-panic");
    }

    #[test]
    fn direct_tls_roundtrip() {
        let host = Identity::ephemeral().unwrap();
        let viewer = Identity::ephemeral().unwrap();
        let ht = TlsIdentity {
            cert: host.cert_der.clone(),
            key: host.key_der.clone(),
        };
        let vt = TlsIdentity {
            cert: viewer.cert_der.clone(),
            key: viewer.key_der.clone(),
        };
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let pin = host.digest.clone();
        let t = thread::spawn(move || {
            let (sock, _) = listener.accept().unwrap();
            let ch = Channel::accept(sock, &ht).unwrap();
            let msg = ch.read_exact(5).unwrap();
            assert_eq!(&msg, b"hello");
            ch.send(b"world");
            thread::sleep(Duration::from_millis(100));
        });
        let sock = TcpStream::connect(addr).unwrap();
        let ch = Channel::connect(sock, &vt, PinMode::Exact(pin)).unwrap();
        ch.send(b"hello");
        let r = ch
            .read_exact_timeout(5, Some(Duration::from_secs(3)))
            .unwrap();
        assert_eq!(&r, b"world");
        t.join().unwrap();
    }

    #[test]
    fn async_bidirectional() {
        let host = Identity::ephemeral().unwrap();
        let viewer = Identity::ephemeral().unwrap();
        let ht = TlsIdentity {
            cert: host.cert_der.clone(),
            key: host.key_der.clone(),
        };
        let vt = TlsIdentity {
            cert: viewer.cert_der.clone(),
            key: viewer.key_der.clone(),
        };
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let pin = host.digest.clone();
        let t = thread::spawn(move || {
            let (sock, _) = listener.accept().unwrap();
            let ch = Channel::accept(sock, &ht).unwrap();
            let a = ch
                .read_exact_timeout(1, Some(Duration::from_secs(2)))
                .unwrap();
            let _ = &ch;
            assert_eq!(&a, b"a");
            thread::sleep(Duration::from_millis(150));
            ch.send(b"x");
            let b = ch
                .read_exact_timeout(1, Some(Duration::from_secs(2)))
                .unwrap();
            assert_eq!(&b, b"b");
            thread::sleep(Duration::from_millis(100));
        });
        let sock = TcpStream::connect(addr).unwrap();
        let ch = Channel::connect(sock, &vt, PinMode::Exact(pin)).unwrap();
        thread::sleep(Duration::from_millis(50));
        ch.send(b"a");
        let x = ch
            .read_exact_timeout(1, Some(Duration::from_secs(2)))
            .unwrap();
        assert_eq!(&x, b"x");
        thread::sleep(Duration::from_millis(100));
        ch.send(b"b");
        t.join().unwrap();
    }

    #[test]
    fn ws_echo_roundtrip() {
        use std::net::{Ipv4Addr, TcpListener};
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let t = thread::spawn(move || {
            let (mut s, _) = listener.accept().unwrap();
            let mut req = Vec::new();
            let mut b = [0u8; 1];
            while !req.ends_with(b"\r\n\r\n") {
                let n = Read::read(&mut s, &mut b).unwrap();
                if n == 0 {
                    return;
                }
                req.push(b[0]);
            }
            s.write_all(b"HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: dummy\r\n\r\n").unwrap();
            let mut h = [0u8; 2];
            s.read_exact(&mut h).unwrap();
            let len = (h[1] & 0x7f) as usize;
            assert_ne!(h[1] & 0x80, 0);
            let mut mask = [0u8; 4];
            s.read_exact(&mut mask).unwrap();
            let mut payload = vec![0u8; len];
            s.read_exact(&mut payload).unwrap();
            for (i, v) in payload.iter_mut().enumerate() {
                *v ^= mask[i % 4];
            }
            let mut out = Vec::new();
            out.push(0x82);
            out.push(len as u8);
            out.extend_from_slice(&payload);
            s.write_all(&out).unwrap();
            thread::sleep(Duration::from_millis(200));
        });
        let mut io =
            WsIo::connect(IpAddr::V4(Ipv4Addr::LOCALHOST), addr.port(), "/desklab/").unwrap();
        RawIo::write(&mut io, b"hello").unwrap();
        let mut buf = [0u8; 5];
        let deadline = std::time::Instant::now() + Duration::from_secs(3);
        loop {
            match RawIo::read(&mut io, &mut buf) {
                Ok(5) => break,
                Ok(_) => {}
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {}
                Err(e) => panic!("ws read: {}", e),
            }
            assert!(std::time::Instant::now() < deadline, "ws echo timeout");
            thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(&buf, b"hello");
        t.join().unwrap();
    }

    #[test]
    fn ws_relay_tls() {
        let spec = match std::env::var("DESKLAB_TEST_WS_RELAY") {
            Ok(s) => s,
            Err(_) => return,
        };
        let parts: Vec<&str> = spec.split(':').collect();
        if parts.len() != 2 {
            return;
        }
        let ip: IpAddr = parts[0].parse().unwrap();
        let fp = parts[1].to_string();
        let id = Identity::ephemeral().unwrap();
        let tls = TlsIdentity {
            cert: id.cert_der.clone(),
            key: id.key_der.clone(),
        };
        let port = std::env::var("DESKLAB_TEST_WS_PORT")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(80);
        let mut io = WsIo::connect(ip, port, "/desklab/").unwrap();
        let cfg = client_config(&tls, PinMode::Exact(fp)).unwrap();
        let name = ServerName::try_from("DeskLabHub").unwrap();
        let mut outer = Conn::Client(ClientConnection::new(cfg, name).unwrap());
        handshake_direct(&mut io, &mut outer).unwrap();
        io.shutdown();
    }

    #[test]
    fn match_server_direct_roundtrip() {
        fn match_signal(
            addr: SocketAddr,
            tls: &TlsIdentity,
            fp: &str,
            host: bool,
            code: &str,
            pin: PinMode,
        ) -> (Channel, Option<Vec<u8>>) {
            if let Ok(port) = std::env::var("DESKLAB_TEST_WS_PORT") {
                let ws = WsIo::connect(addr.ip(), port.parse().unwrap(), "/desklab/").unwrap();
                Channel::finish_match(
                    Box::new(ws),
                    tls,
                    fp,
                    host,
                    code,
                    pin,
                    &AtomicBool::new(false),
                )
                .unwrap()
            } else {
                Channel::connect_match(
                    addr,
                    tls,
                    fp,
                    host,
                    code,
                    false,
                    pin,
                    &AtomicBool::new(false),
                )
                .unwrap()
            }
        }
        let spec = match std::env::var("DESKLAB_TEST_RELAY") {
            Ok(s) => s,
            Err(_) => return,
        };
        let parts: Vec<&str> = spec.split(':').collect();
        if parts.len() != 3 {
            return;
        }
        let addr: SocketAddr = format!("{}:{}", parts[0], parts[1]).parse().unwrap();
        if std::env::var_os("DESKLAB_TEST_LOCAL").is_some() {
            assert!(addr.ip().is_loopback());
        }
        let fp = parts[2].to_string();
        let host = Identity::ephemeral().unwrap();
        let viewer = Identity::ephemeral().unwrap();
        let ht = TlsIdentity {
            cert: host.cert_der.clone(),
            key: host.key_der.clone(),
        };
        let vt = TlsIdentity {
            cert: viewer.cert_der.clone(),
            key: viewer.key_der.clone(),
        };
        let code = host.code.clone();
        let hcode = code.clone();
        let hfp = fp.clone();
        let t = thread::spawn(move || {
            let (signal, ticket) = match_signal(addr, &ht, &hfp, true, &hcode, PinMode::AcceptAny);
            let ch = crate::session::direct::connect(
                signal,
                ticket,
                addr,
                &ht,
                true,
                &AtomicBool::new(false),
            )
            .unwrap();
            assert!(ch.datagrams().is_some());
            let a = ch
                .read_exact_timeout(5, Some(Duration::from_secs(5)))
                .unwrap();
            assert_eq!(&a, b"hello");
            ch.send(b"world");
            thread::sleep(Duration::from_millis(100));
        });
        thread::sleep(Duration::from_millis(300));
        let (signal, ticket) = match_signal(
            addr,
            &vt,
            &fp,
            false,
            &code,
            PinMode::Exact(host.digest.clone()),
        );
        let ch = crate::session::direct::connect(
            signal,
            ticket,
            addr,
            &vt,
            false,
            &AtomicBool::new(false),
        )
        .unwrap();
        assert!(ch.datagrams().is_some());
        // For the local harness, wait for the matching service itself to
        // stop before testing peer traffic. No production endpoint is used.
        if std::env::var_os("DESKLAB_TEST_HUB_EXIT").is_some() {
            thread::sleep(Duration::from_secs(1));
            let deadline = Instant::now() + Duration::from_secs(3);
            while TcpStream::connect_timeout(&addr, Duration::from_millis(100)).is_ok() {
                assert!(Instant::now() < deadline, "test hub did not stop");
                thread::sleep(Duration::from_millis(50));
            }
        }
        ch.send(b"hello");
        let r = ch
            .read_exact_timeout(5, Some(Duration::from_secs(5)))
            .unwrap();
        assert_eq!(&r, b"world");
        t.join().unwrap();
    }

    #[test]
    fn layered_tls_large_message() {
        let host = Identity::ephemeral().unwrap();
        let viewer = Identity::ephemeral().unwrap();
        let ht = TlsIdentity {
            cert: host.cert_der.clone(),
            key: host.key_der.clone(),
        };
        let vt = TlsIdentity {
            cert: viewer.cert_der.clone(),
            key: viewer.key_der.clone(),
        };
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let pin = host.digest.clone();
        let t = thread::spawn(move || {
            let (mut sock, _) = listener.accept().unwrap();
            sock.set_nonblocking(true).unwrap();
            let scfg = server_config(&ht).unwrap();
            let mut outer = Conn::Server(ServerConnection::new(scfg).unwrap());
            handshake_direct(&mut sock, &mut outer).unwrap();
            let scfg2 = server_config(&ht).unwrap();
            let mut inner = Conn::Server(ServerConnection::new(scfg2).unwrap());
            let early = handshake_layered(&mut sock, &mut outer, &mut inner).unwrap();
            let ch = Channel::spawn(Box::new(sock), vec![outer, inner], early).unwrap();
            let msg = ch
                .read_exact_timeout(200_000, Some(Duration::from_secs(5)))
                .unwrap();
            assert_eq!(msg.len(), 200_000);
            assert!(msg.iter().all(|b| *b == 0x5A));
            ch.send(b"ok");
            thread::sleep(Duration::from_millis(100));
        });
        let mut sock = TcpStream::connect(addr).unwrap();
        sock.set_nonblocking(true).unwrap();
        let ocfg = client_config(&vt, PinMode::Exact(pin.clone())).unwrap();
        let name = ServerName::try_from("DeskLab").unwrap();
        let mut outer = Conn::Client(ClientConnection::new(ocfg, name.clone()).unwrap());
        handshake_direct(&mut sock, &mut outer).unwrap();
        let icfg = client_config(&vt, PinMode::Exact(pin)).unwrap();
        let mut inner = Conn::Client(ClientConnection::new(icfg, name).unwrap());
        let early = handshake_layered(&mut sock, &mut outer, &mut inner).unwrap();
        let ch = Channel::spawn(Box::new(sock), vec![outer, inner], early).unwrap();
        ch.send(&vec![0x5Au8; 200_000]);
        let r = ch
            .read_exact_timeout(2, Some(Duration::from_secs(5)))
            .unwrap();
        assert_eq!(&r, b"ok");
        t.join().unwrap();
    }

    #[test]
    fn layered_tls_roundtrip() {
        let host = Identity::ephemeral().unwrap();
        let viewer = Identity::ephemeral().unwrap();
        let ht = TlsIdentity {
            cert: host.cert_der.clone(),
            key: host.key_der.clone(),
        };
        let vt = TlsIdentity {
            cert: viewer.cert_der.clone(),
            key: viewer.key_der.clone(),
        };
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let pin = host.digest.clone();
        let t = thread::spawn(move || {
            let (mut sock, _) = listener.accept().unwrap();
            sock.set_nonblocking(true).unwrap();
            let scfg = server_config(&ht).unwrap();
            let mut outer = Conn::Server(ServerConnection::new(scfg).unwrap());
            handshake_direct(&mut sock, &mut outer).unwrap();
            let scfg2 = server_config(&ht).unwrap();
            let mut inner = Conn::Server(ServerConnection::new(scfg2).unwrap());
            let early = handshake_layered(&mut sock, &mut outer, &mut inner).unwrap();
            let ch = Channel::spawn(Box::new(sock), vec![outer, inner], early).unwrap();
            let msg = ch
                .read_exact_timeout(5, Some(Duration::from_secs(3)))
                .unwrap();
            assert_eq!(&msg, b"hello");
            ch.send(b"world");
            thread::sleep(Duration::from_millis(100));
        });
        let mut sock = TcpStream::connect(addr).unwrap();
        sock.set_nonblocking(true).unwrap();
        let ocfg = client_config(&vt, PinMode::Exact(pin.clone())).unwrap();
        let name = ServerName::try_from("DeskLab").unwrap();
        let mut outer = Conn::Client(ClientConnection::new(ocfg, name.clone()).unwrap());
        handshake_direct(&mut sock, &mut outer).unwrap();
        let icfg = client_config(&vt, PinMode::Exact(pin)).unwrap();
        let mut inner = Conn::Client(ClientConnection::new(icfg, name).unwrap());
        let early = handshake_layered(&mut sock, &mut outer, &mut inner).unwrap();
        let ch = Channel::spawn(Box::new(sock), vec![outer, inner], early).unwrap();
        ch.send(b"hello");
        let r = ch
            .read_exact_timeout(5, Some(Duration::from_secs(3)))
            .unwrap();
        assert_eq!(&r, b"world");
        t.join().unwrap();
    }
}
