//! Short-lived matching, UDP mapping and authenticated peer checks.
//! No user credentials or session bytes are passed to the matching channel.
use super::*;
use udp_path::{endpoint_allowed, parse_endpoint};

const HELLO: &[u8; 4] = b"ADQ1";
const READY: &[u8; 4] = b"QGO1";
const TAG: &[u8; 4] = b"AP02";
const PUNCH_SIZE: usize = 1200;
const OPEN_SIZE: usize = 96;
const VIEWER: u64 = 1 << 63;
const CANCELLED: &str = "连接已取消";
const NO_TICKET: &str = "匹配服务未下发 UDP 打洞凭据";
const OFFER_CLOSED: &str = "直连参数交换中断，请确认对端已开启协助";
const OLD_PEER: &str = "对端不支持当前直连协议，请更新两端客户端";
const NO_MAPPING: &str = "匹配成功，未收到 UDP 地址验证回包";
const NO_ADDRESS: &str = "本机已收到 UDP 验证包，未取得对端地址";
const NO_PEER: &str = "UDP 地址已验证，未收到对端探测包";
const SMALL_ONLY: &str = "仅小包通过，1200 字节直连探测未通过";
const ONE_WAY: &str = "已收到对端探测，双向确认未完成";
const SIGNAL_LOST: &str = "打洞期间对端或匹配连接已关闭";
const BIND_ERROR: &str = "无法准备直连端口，请检查本机网络";
const ROUTE_ERROR: &str = "无法发送 UDP 探测，请检查可用网卡";
const ROUND_LIMIT: [u64; 3] = [6, 7, 8];

pub(crate) static UDP_ETHERNET: AtomicBool = AtomicBool::new(true);
const ROUTE_SETTING: &str = "udp-ethernet";

fn read_preference(dir: &std::path::Path) -> bool {
    match fs::read(dir.join(ROUTE_SETTING)) {
        Ok(data) => data == b"1",
        Err(e) => e.kind() == std::io::ErrorKind::NotFound,
    }
}

pub(crate) fn load_preference(force_on: bool) -> bool {
    let on = force_on || read_preference(&identity::app_home());
    UDP_ETHERNET.store(on, Ordering::Release);
    on
}

fn save_preference(dir: &std::path::Path, on: bool) -> std::io::Result<()> {
    fs::create_dir_all(dir)?;
    let temp = dir.join(format!("{ROUTE_SETTING}.{}.tmp", std::process::id()));
    fs::write(&temp, if on { b"1" } else { b"0" })?;
    fs::rename(temp, dir.join(ROUTE_SETTING))
}

pub(crate) fn set_preference(on: bool) -> std::io::Result<()> {
    UDP_ETHERNET.store(on, Ordering::Release);
    save_preference(&identity::app_home(), on)
}

pub(crate) fn preferred_route(routes: &[(u32, &'static str)], round: usize) -> Option<(u32, &'static str)> {
    match round {
        0 => routes.first().copied(),
        1 => routes.get(1).or_else(|| routes.first()).copied(),
        _ => None,
    }
}

#[test]
fn ethernet_defaults_on_and_remembers_both_choices() {
    let dir = std::env::temp_dir().join(format!("AdouRoute-{}", rand::random::<u64>()));
    assert!(read_preference(&dir));
    for on in [false, true] {
        save_preference(&dir, on).unwrap();
        assert_eq!(read_preference(&dir), on);
    }
    fs::remove_file(dir.join(ROUTE_SETTING)).unwrap();
    fs::remove_dir(dir).unwrap();
}

pub(super) fn next_round(
    last: &Option<(String, usize, Instant)>,
    peer: &str,
    now: Instant,
) -> usize {
    match last {
        Some((who, round, at))
            if who == peer
                && now.duration_since(*at) < Duration::from_secs(30)
                && *round + 1 < ROUND_LIMIT.len() =>
        {
            round + 1
        }
        _ => 0,
    }
}

pub(super) fn dial(
    cfg: &RelayConfig,
    id: &str,
    tls: &TlsIdentity,
    pin: PinMode,
    stop: &AtomicBool,
    session_id: u64,
) -> Result<Channel, String> {
    let start = Instant::now();
    let mut last = None;
    for round in 0..ROUND_LIMIT.len() {
        if stop.load(Ordering::Acquire) {
            return Err(CANCELLED.into());
        }
        if round > 0 {
            if start.elapsed() >= Duration::from_secs(30) {
                break;
            }
            super::routed(
                session_id,
                UiEvent::ViewerStatus("正在重新选择连接线路…".into()),
            );
            // The listener first needs to see the previous signal close
            // and register again. Never reuse a ticket on another socket.
            for _ in 0..(18 + round * 6) {
                if stop.load(Ordering::Acquire) {
                    return Err(CANCELLED.into());
                }
                thread::sleep(Duration::from_millis(50));
            }
        }
        let matched = Channel::connect_match(
            cfg.addr,
            tls,
            &cfg.fingerprint,
            false,
            id,
            cfg.use_websocket,
            pin.clone(),
            stop,
        );
        let (signal, ticket) = match matched {
            Ok(m) => m,
            Err(e) => {
                if stop.load(Ordering::Acquire) {
                    return Err(CANCELLED.into());
                }
                if e.contains("证书") || e.contains("邀请不一致") || e.contains("pin mismatch")
                {
                    return Err("匹配身份验证失败，请核对设备和服务证书".into());
                }
                if e.contains("打洞凭据") {
                    return Err(NO_TICKET.into());
                }
                if round + 1 < ROUND_LIMIT.len() && start.elapsed() < Duration::from_secs(24) {
                    // The request may have crossed a host registration refresh.
                    continue;
                }
                if last.is_none() {
                    return Err("未能匹配设备，请确认对方已开启协助".into());
                }
                continue;
            }
        };
        match connect_round(signal, ticket, cfg.addr, tls, false, stop, round) {
            Ok(ch) => return Ok(ch),
            Err(e) if retryable(&e) => {
                identity::log_event("p2p.retry", &format!("round={} {e}", round + 1));
                last = Some(e);
            }
            Err(e) => return Err(e),
        }
    }
    Err(last.unwrap_or_else(|| "匹配失败，请确认对方已开启协助".into()))
}

pub(super) fn retryable(reason: &str) -> bool {
    matches!(
        reason,
        NO_MAPPING
            | NO_ADDRESS
            | NO_PEER
            | SMALL_ONLY
            | ONE_WAY
            | SIGNAL_LOST
            | ROUTE_ERROR
            | BIND_ERROR
            | "P2P 直连握手超时"
            | "P2P 直连握手失败"
    )
}

pub(crate) fn connect(
    signal: Channel,
    ticket: Option<Vec<u8>>,
    hub: SocketAddr,
    identity: &TlsIdentity,
    host: bool,
    stop: &AtomicBool,
) -> Result<Channel, String> {
    connect_round(signal, ticket, hub, identity, host, stop, 0)
}

pub(super) fn connect_round(
    signal: Channel,
    ticket: Option<Vec<u8>>,
    hub: SocketAddr,
    identity: &TlsIdentity,
    host: bool,
    stop: &AtomicBool,
    round: usize,
) -> Result<Channel, String> {
    if stop.load(Ordering::Acquire) {
        return Err(CANCELLED.into());
    }
    let ticket = ticket.as_deref().and_then(Ticket::new).ok_or(NO_TICKET)?;
    let bound = crate::netcfg::punch_socket(hub, round).map_err(|_| BIND_ERROR)?;
    let v6 = if hub.is_ipv4() && !hub.ip().is_loopback() {
        crate::netcfg::ipv6_socket(bound.interface)
            .filter(|s| s.local_addr().is_ok_and(|a| endpoint_allowed(a, hub)))
    } else {
        None
    };
    let candidates = Sockets {
        primary: bound.socket,
        mapped: bound.mapped,
        v6,
    };
    establish(signal, ticket, hub, identity, host, stop, candidates, round)
}

#[cfg(test)]
pub(super) fn negotiate(
    signal: Channel,
    ticket: Ticket,
    hub: SocketAddr,
    identity: &TlsIdentity,
    host: bool,
    stop: &AtomicBool,
    socket: Option<Arc<UdpSocket>>,
    mapped: Option<SocketAddr>,
) -> Result<Channel, String> {
    let sockets = Sockets {
        primary: socket.unwrap(),
        mapped,
        v6: None,
    };
    establish(signal, ticket, hub, identity, host, stop, sockets, 0)
}

pub(super) struct Sockets {
    pub primary: Arc<UdpSocket>,
    pub mapped: Option<SocketAddr>,
    pub v6: Option<Arc<UdpSocket>>,
}
impl Sockets {
    // The deployed server accepts exactly one optional numeric address.
    // The observed IPv4 endpoint always comes from UDP mapping separately.
    fn offer(&self, hub: SocketAddr, round: usize) -> Option<SocketAddr> {
        let v6 = self
            .v6
            .as_ref()
            .and_then(|s| s.local_addr().ok())
            .filter(|a| endpoint_allowed(*a, hub));
        let mapped = self.mapped.filter(|a| endpoint_allowed(*a, hub));
        if round == 0 {
            mapped.or(v6)
        } else {
            v6.or(mapped)
        }
    }
}

pub(super) fn establish(
    signal: Channel,
    ticket: Ticket,
    hub: SocketAddr,
    identity: &TlsIdentity,
    host: bool,
    stop: &AtomicBool,
    sockets: Sockets,
    round: usize,
) -> Result<Channel, String> {
    if stop.load(Ordering::Acquire) {
        return Err(CANCELLED.into());
    }
    let mine: [u8; 32] = rand::random();
    let mut offer = [0; 100];
    offer[..4].copy_from_slice(HELLO);
    offer[4..36].copy_from_slice(&mine);
    if let Some(ep) = sockets.offer(hub, round) {
        let addr = ep.to_string();
        if addr.len() <= 64 {
            offer[36..36 + addr.len()].copy_from_slice(addr.as_bytes());
        }
    }
    signal.send(&offer);
    let end = Instant::now() + Duration::from_secs(5);
    let response = loop {
        if stop.load(Ordering::Acquire) {
            return Err(CANCELLED.into());
        }
        match signal.read_exact_timeout(offer.len(), Some(Duration::from_millis(80))) {
            Ok(msg) => break msg,
            Err(e) if e.kind() == std::io::ErrorKind::TimedOut && Instant::now() < end => continue,
            Err(_) => return Err(OFFER_CLOSED.into()),
        }
    };
    if &response[..4] != HELLO {
        return Err(OLD_PEER.into());
    }
    let theirs: [u8; 32] = response[4..36].try_into().unwrap();
    let addr = response[36..].split(|&b| b == 0).next().unwrap_or_default();
    let alternate = parse_endpoint(addr, hub);
    let mut probes = Checks::new(
        sockets,
        hub,
        host,
        if host { mine } else { theirs },
        alternate,
    )?;
    let mut lookup = Lookup::new(ticket, hub);
    let start = Instant::now();
    let timeout = Duration::from_secs(ROUND_LIMIT[round.min(ROUND_LIMIT.len() - 1)]);
    let outcome = probes.run(&mut lookup, &signal, stop, timeout);
    let s = &probes.stats;
    identity::log_event(
        "p2p.check",
        &format!(
            concat!(
                "round={} ms={} mapping={} map_tx={} map_errors={} v6={} ",
                "tx={} errors={} small_rx={} full_rx={} learned={} invalid={} result={}"
            ),
            round + 1,
            start.elapsed().as_millis(),
            lookup.stage(),
            lookup.sent,
            lookup.errors,
            probes.routes.len() > 1,
            s.sent,
            s.errors,
            s.small,
            s.full,
            s.learned,
            s.invalid,
            if outcome.is_ok() {
                "verified"
            } else {
                "failed"
            }
        ),
    );
    let (route, peer) = outcome?;
    let sock = probes.routes[route].socket.clone();
    drop(probes);
    if stop.load(Ordering::Acquire) {
        return Err(CANCELLED.into());
    }
    let direct = signal.direct(sock, peer, host, identity, mine, theirs, stop)?;
    signal.close();
    identity::log_event(
        "p2p.session",
        if peer.is_ipv6() {
            "QUIC IPv6 verified; signaling closed"
        } else {
            "QUIC IPv4 verified; signaling closed"
        },
    );
    Ok(direct)
}

// Drive the server's existing authenticated 81-byte exchange alongside
// peer probes. An IPv4 mapping timeout never blocks an available IPv6 path.
pub(super) struct Lookup {
    ticket: Ticket,
    hub: SocketAddr,
    challenge: Option<[u8; 32]>,
    next: Instant,
    mapped: bool,
    sent: usize,
    errors: usize,
}
impl Lookup {
    pub(super) fn new(ticket: Ticket, hub: SocketAddr) -> Self {
        Self {
            ticket,
            hub,
            challenge: None,
            next: Instant::now(),
            mapped: false,
            sent: 0,
            errors: 0,
        }
    }
    pub(super) fn tick(&mut self, sock: &UdpSocket, now: Instant) {
        if self.mapped || now < self.next || self.sent + self.errors >= 40 {
            return;
        }
        let packet = match &self.challenge {
            Some(bytes) => self.ticket.packet(3, bytes),
            None => self.ticket.packet(1, &[]),
        };
        if sock.send_to(&packet, self.hub).is_ok() {
            self.sent += 1;
        } else {
            self.errors += 1;
        }
        self.next = now + Duration::from_millis(250);
    }
    pub(super) fn receive(&mut self, src: SocketAddr, bytes: &[u8]) -> Option<SocketAddr> {
        if self.mapped || src != self.hub || !self.ticket.valid(bytes) {
            return None;
        }
        match bytes[16] {
            2 if self.challenge.is_none() => {
                self.challenge = Some(bytes[17..49].try_into().unwrap());
                self.next = Instant::now();
                None
            }
            4 if self.challenge.is_some() => {
                let peer = Ticket::read_endpoint(&bytes[17..49], self.hub)?;
                if !endpoint_allowed(peer, self.hub) {
                    return None;
                }
                self.mapped = true;
                Some(peer)
            }
            _ => None,
        }
    }
    fn stage(&self) -> &'static str {
        if self.mapped {
            "verified"
        } else if self.challenge.is_some() {
            "challenge"
        } else {
            "pending"
        }
    }
}

#[derive(Default)]
struct Counts {
    sent: usize,
    errors: usize,
    small: usize,
    full: usize,
    learned: usize,
    invalid: usize,
}
struct Route {
    socket: Arc<UdpSocket>,
    proof: [u8; 16],
    targets: Vec<SocketAddr>,
}

struct Checks {
    routes: Vec<Route>,
    hub: SocketAddr,
    host: bool,
    crypto: PacketBox,
    // One counter and one replay window across every address family.
    serial: u64,
    replay: ReplayWindow,
    stats: Counts,
    selected: Option<(usize, SocketAddr, [u8; 16])>,
}
impl Checks {
    fn new(
        sockets: Sockets,
        hub: SocketAddr,
        host: bool,
        key: [u8; 32],
        alternate: Option<SocketAddr>,
    ) -> Result<Self, String> {
        let mut routes = Vec::new();
        for socket in std::iter::once(sockets.primary).chain(sockets.v6) {
            if socket.set_nonblocking(true).is_err() {
                if routes.is_empty() {
                    return Err(BIND_ERROR.into());
                }
                continue;
            }
            tune_udp(&socket);
            let mut targets = Vec::new();
            if let Some(ep) = alternate.filter(|a| {
                endpoint_allowed(*a, hub)
                    && socket
                        .local_addr()
                        .is_ok_and(|local| local.is_ipv4() == a.is_ipv4())
            }) {
                targets.push(ep);
            }
            routes.push(Route {
                socket,
                proof: rand::random(),
                targets,
            });
        }
        Ok(Self {
            routes,
            hub,
            host,
            crypto: PacketBox::new(key),
            serial: if host { 0 } else { VIEWER },
            replay: ReplayWindow::new(),
            stats: Counts::default(),
            selected: None,
        })
    }
    fn send(&mut self, index: usize, peer: SocketAddr, kind: u8, echo: [u8; 16]) {
        if self.stats.sent + self.stats.errors >= 512 {
            return;
        }
        let size = if kind == 4 { OPEN_SIZE } else { PUNCH_SIZE };
        let mut data = [0; PUNCH_SIZE - UDP_HEADER - UDP_TAG];
        data[0] = kind;
        data[1..5].copy_from_slice(TAG);
        data[5..21].copy_from_slice(&self.routes[index].proof);
        data[21..37].copy_from_slice(&echo);
        self.serial += 1;
        if let Some(p) = self
            .crypto
            .seal(self.serial, &data[..size - UDP_HEADER - UDP_TAG])
        {
            if self.routes[index].socket.send_to(&p, peer).is_ok() {
                self.stats.sent += 1;
            } else {
                self.stats.errors += 1;
            }
        }
    }
    fn probe(&mut self, index: usize, peer: SocketAddr) {
        // A small opening packet can create the NAT mapping. Only a
        // full-sized, authenticated return path can carry the QUIC handshake.
        self.send(index, peer, 4, [0; 16]);
        self.send(index, peer, if self.host { 2 } else { 1 }, [0; 16]);
    }
    fn check(&mut self, index: usize, src: SocketAddr, bytes: &[u8]) -> bool {
        if !matches!(bytes.len(), PUNCH_SIZE | OPEN_SIZE) || !endpoint_allowed(src, self.hub) {
            return false;
        }
        let Some((id, data)) = self.crypto.open(bytes) else {
            self.stats.invalid += 1;
            return false;
        };
        if (id & VIEWER != 0) != self.host || !self.replay.accept(id) {
            self.stats.invalid += 1;
            return false;
        }
        let modern = &data[1..5] == TAG;
        let kind = data[0];
        if (bytes.len() == OPEN_SIZE) != (kind == 4)
            || !matches!((self.host, kind), (true, 1 | 3 | 4) | (false, 2 | 4))
            || (!modern && (kind == 4 || data[1..].iter().any(|b| *b != 0)))
        {
            self.stats.invalid += 1;
            return false;
        }
        let proof: [u8; 16] = data[5..21].try_into().unwrap();
        let echo = &data[21..37];
        let route = &mut self.routes[index];
        // Learn translated ports ONLY from authenticated session packets.
        // Keep talking to the advertised candidates until round trip proof.
        if !route.targets.contains(&src) {
            if route.targets.len() == 4 {
                route.targets.remove(2);
            }
            route.targets.push(src);
            self.stats.learned += 1;
        }
        if kind == 4 {
            self.stats.small += 1;
            return false;
        }
        self.stats.full += 1;
        let confirmed = echo == route.proof;
        match (self.host, kind) {
            (true, 1) => self.send(index, src, 2, proof),
            (false, 2) if self.selected.is_none() => {
                // Original ADQ1 peers use zero padding. They still complete
                // the original 1/2/3 handshake and pinned QUIC verification.
                if confirmed || !modern {
                    self.selected = Some((index, src, proof));
                    self.send(index, src, 3, proof);
                } else {
                    self.send(index, src, 1, [0; 16]);
                }
            }
            (true, 3) if confirmed || !modern => return true,
            _ => {}
        }
        false
    }

    fn failure(&self, lookup: &Lookup) -> &'static str {
        if self.stats.full > 0 {
            ONE_WAY
        } else if self.stats.small > 0 {
            SMALL_ONLY
        } else if (lookup.sent == 0 && lookup.errors > 0)
            || (self.stats.sent == 0 && self.stats.errors > 0)
        {
            ROUTE_ERROR
        } else if !lookup.mapped && lookup.challenge.is_some() {
            NO_ADDRESS
        } else if !lookup.mapped {
            NO_MAPPING
        } else {
            NO_PEER
        }
    }

    fn run(
        &mut self,
        lookup: &mut Lookup,
        signal: &Channel,
        stop: &AtomicBool,
        timeout: Duration,
    ) -> Result<(usize, SocketAddr), String> {
        let start = Instant::now();
        let mut next = start;
        let mut buf = [0; 1500];
        #[cfg(target_os = "macos")]
        let mut mapped_at = None;
        while start.elapsed() < timeout {
            if stop.load(Ordering::Acquire) {
                return Err(CANCELLED.into());
            }
            if let Some((index, addr, _)) = self.selected {
                match signal.read_exact_timeout(4, Some(Duration::ZERO)) {
                    Ok(b) if b == READY => return Ok((index, addr)),
                    Err(e) if e.kind() == std::io::ErrorKind::TimedOut => {}
                    _ => return Err(SIGNAL_LOST.into()),
                }
            }
            if signal.is_closed() {
                return Err(SIGNAL_LOST.into());
            }
            let now = Instant::now();
            #[cfg(target_os = "macos")]
            if lookup.mapped
                && crate::latency::silent_first_round(
                    timeout == Duration::from_secs(ROUND_LIMIT[0]),
                    now.duration_since(start),
                    now.duration_since(*mapped_at.get_or_insert(now)),
                    self.stats.sent,
                    self.stats.small != 0 || self.stats.full != 0,
                )
            {
                return Err(NO_PEER.into());
            }
            lookup.tick(&self.routes[0].socket, now);
            if now >= next {
                if let Some((index, peer, proof)) = self.selected {
                    self.send(index, peer, 3, proof);
                } else {
                    for index in 0..self.routes.len() {
                        for peer in self.routes[index].targets.clone() {
                            self.probe(index, peer);
                        }
                    }
                }
                // Start quickly, then slow down. Jitter avoids always probing
                // at the same moment on both sides of a pair of NATs.
                let pace = if start.elapsed() < Duration::from_millis(600) {
                    85
                } else {
                    245
                };
                next = now + Duration::from_millis(pace + rand::random::<u64>() % 35);
            }
            for index in 0..self.routes.len() {
                // Budget each socket independently so blocked/unrelated
                // traffic can't starve a valid reply on another interface.
                for _ in 0..16 {
                    let Ok((n, src)) = self.routes[index].socket.recv_from(&mut buf) else {
                        break;
                    };
                    if src == self.hub {
                        if index == 0 {
                            if let Some(peer) = lookup.receive(src, &buf[..n]) {
                                let targets = &mut self.routes[0].targets;
                                if !targets.contains(&peer) {
                                    targets.insert(0, peer);
                                    targets.truncate(4);
                                }
                                self.probe(0, peer);
                            }
                        }
                        continue;
                    }
                    if self.check(index, src, &buf[..n]) {
                        signal.send(READY);
                        return Ok((index, src));
                    }
                }
            }
            thread::sleep(Duration::from_millis(5));
        }
        Err(self.failure(lookup).into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn local() -> Arc<UdpSocket> {
        Arc::new(UdpSocket::bind("127.0.0.1:0").unwrap())
    }
    fn checks(host: bool, hub: SocketAddr, alt: Option<SocketAddr>) -> Checks {
        Checks::new(
            Sockets {
                primary: local(),
                mapped: None,
                v6: None,
            },
            hub,
            host,
            [18; 32],
            alt,
        )
        .unwrap()
    }
    fn next(c: &Checks) -> (SocketAddr, Vec<u8>) {
        let end = Instant::now() + Duration::from_secs(1);
        let mut b = [0; 1500];
        while Instant::now() < end {
            if let Ok((n, src)) = c.routes[0].socket.recv_from(&mut b) {
                return (src, b[..n].to_vec());
            }
            thread::sleep(Duration::from_millis(2));
        }
        panic!("missing loopback probe")
    }
    #[test]
    fn authenticated_port_change_is_learned_and_small_packets_never_select_a_path() {
        let listener = local();
        let stale = local();
        let hub = listener.local_addr().unwrap();
        let mut host = checks(true, hub, Some(stale.local_addr().unwrap()));
        let mut viewer = checks(false, hub, None);
        let destination = host.routes[0].socket.local_addr().unwrap();
        let actual = viewer.routes[0].socket.local_addr().unwrap();
        let mut lookup = Lookup::new(Ticket::new(&[22; 48]).unwrap(), hub);
        assert_eq!(host.failure(&lookup), NO_MAPPING);
        lookup.mapped = true;
        assert_eq!(host.failure(&lookup), NO_PEER);
        viewer.probe(0, destination);
        let (addr, small) = next(&host);
        let mut damaged = small.clone();
        damaged[20] ^= 1;
        assert!(!host.check(0, addr, &damaged));
        assert!(!host.routes[0].targets.contains(&actual));
        assert!(!host.check(0, addr, &small));
        assert_eq!(host.failure(&lookup), SMALL_ONLY);
        assert!(host.routes[0].targets.contains(&actual));
        assert!(!host.check(0, addr, &small));
        assert_eq!(host.stats.small, 1);
        let (addr, request) = next(&host);
        assert!(!host.check(0, addr, &request));
        assert_eq!(host.failure(&lookup), ONE_WAY);
        let (addr, answer) = next(&viewer);
        assert!(!viewer.check(0, addr, &answer));
        assert_eq!(viewer.selected.unwrap().1, destination);
        let (addr, confirm) = next(&host);
        assert_eq!(addr, actual);
        assert!(host.check(0, addr, &confirm));
        assert!(!host.check(0, addr, &confirm));
        assert_eq!(host.stats.learned, 1);
    }
    #[test]
    fn one_way_first_candidate_does_not_win_before_a_full_echo() {
        let hub = local();
        let mut viewer = checks(false, hub.local_addr().unwrap(), None);
        let mut host = checks(true, hub.local_addr().unwrap(), None);
        let dst = viewer.routes[0].socket.local_addr().unwrap();
        host.send(0, dst, 2, [0; 16]);
        let (src, offer) = next(&viewer);
        assert!(!viewer.check(0, src, &offer));
        assert!(viewer.selected.is_none());
        let (src, p) = next(&host);
        host.check(0, src, &p);
        let (src, answer) = next(&viewer);
        assert!(!viewer.check(0, src, &answer));
        assert!(viewer.selected.is_some());
    }
    #[test]
    fn previous_protocol_can_still_select_a_verified_peer() {
        let hub = local();
        let mut viewer = checks(false, hub.local_addr().unwrap(), None);
        let mut host = checks(true, hub.local_addr().unwrap(), None);
        let mut data = [0; PUNCH_SIZE - UDP_HEADER - UDP_TAG];
        data[0] = 2;
        let message = PacketBox::new([18; 32]).seal(1, &data).unwrap();
        let from = host.routes[0].socket.local_addr().unwrap();
        assert!(!viewer.check(0, from, &message));
        assert_eq!(viewer.selected.unwrap().1, from);
        data[0] = 3;
        let message = PacketBox::new([18; 32]).seal(VIEWER + 2, &data).unwrap();
        assert!(host.check(0, viewer.routes[0].socket.local_addr().unwrap(), &message));
    }
    #[test]
    fn fresh_tickets_are_bounded_by_peer_and_time() {
        let now = Instant::now();
        let prev = Some(("same".into(), 0, now));
        assert_eq!(next_round(&prev, "same", now), 1);
        assert_eq!(next_round(&prev, "other", now), 0);
        assert_eq!(next_round(&prev, "same", now + Duration::from_secs(31)), 0);
        assert_eq!(next_round(&Some(("same".into(), 2, now)), "same", now), 0);
        assert!(retryable(NO_PEER) && retryable(SMALL_ONLY));
        assert!(!retryable("直连设备身份不匹配") && !retryable(CANCELLED) && !retryable(NO_TICKET));
    }

    #[test]
    #[ignore = "requires a long-running loopback DeskHub in DESKLAB_TEST_RELAY"]
    fn automatic_rematch_recovers_when_the_first_mapping_fails() {
        let spec = std::env::var("DESKLAB_TEST_RELAY").unwrap();
        let (addr, fp) = spec.rsplit_once(':').unwrap();
        let addr: SocketAddr = addr.parse().unwrap();
        assert!(addr.ip().is_loopback());
        let cfg = RelayConfig {
            addr,
            fingerprint: fp.into(),
            use_udp: true,
            use_websocket: false,
        };
        let a = Identity::ephemeral().unwrap();
        let b = Identity::ephemeral().unwrap();
        let host = TlsIdentity {
            cert: a.cert_der,
            key: a.key_der,
        };
        let viewer = TlsIdentity {
            cert: b.cert_der,
            key: b.key_der,
        };
        let id = a.code.clone();
        let pin = cfg.fingerprint.clone();
        let worker = thread::spawn(move || {
            let stop = AtomicBool::new(false);
            let register = || {
                Channel::connect_match(
                    addr,
                    &host,
                    &pin,
                    true,
                    &id,
                    false,
                    PinMode::AcceptAny,
                    &stop,
                )
                .unwrap()
            };
            let (signal, first) = register();
            // Suppress only the first host's UDP exchange. No production
            // server, firewall or device identity participates in this test.
            let silent = local();
            let err = connect_round(
                signal,
                first.clone(),
                silent.local_addr().unwrap(),
                &host,
                true,
                &stop,
                0,
            )
            .err()
            .unwrap();
            assert!(retryable(&err));
            thread::sleep(Duration::from_millis(150));
            let (signal, second) = register();
            assert!(first != second);
            connect_round(signal, second, addr, &host, true, &stop, 1).unwrap()
        });
        thread::sleep(Duration::from_millis(300));
        let client = dial(
            &cfg,
            &a.code,
            &viewer,
            PinMode::Exact(a.digest),
            &AtomicBool::new(false),
            0,
        )
        .unwrap();
        let host = worker.join().unwrap();
        assert!(client.datagrams().is_some() && host.datagrams().is_some());
        client.send(b"direct");
        assert_eq!(
            host.read_exact_timeout(6, Some(Duration::from_secs(2)))
                .unwrap(),
            b"direct"
        );
    }
}
