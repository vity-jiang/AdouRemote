//! Low-latency media and input over the already authenticated direct connection.
use super::*;

pub(super) const PROBE_VERSION: &[u8] = b"ADP2";
const VIEWER_SPACE: u64 = 1 << 63;
const PROBE_TIMEOUT: Duration = Duration::from_secs(7);
const PUNCH_INTERVAL: Duration = Duration::from_millis(160);
const KEEP_INTERVAL: Duration = Duration::from_millis(450);
const SHAPE: usize = UDP_PACKET_MAX - UDP_HEADER - UDP_TAG;
const TOKEN: usize = 16;

pub(super) fn endpoint_allowed(addr: SocketAddr, relay: SocketAddr) -> bool {
    if addr == relay || addr.port() < 1024 {
        return false;
    }
    if relay.ip().is_loopback() {
        return addr.ip().is_loopback();
    }
    let ip = addr.ip();
    // The matching server can be IPv4-only even when the two endpoints
    // have native IPv6 connectivity. Only public unicast may cross families.
    if addr.is_ipv4() != relay.is_ipv4() {
        return matches!(addr, SocketAddr::V6(a) if a.scope_id()==0 && public_v6(*a.ip()));
    }
    if ip.is_unspecified()
        || ip.is_multicast()
        || ip.is_loopback()
        || (!identity::is_private(relay.ip()) && identity::is_private(ip))
    {
        return false;
    }
    match ip {
        IpAddr::V4(v) => !v.is_link_local() && v.octets()[0] != 0 && v.octets()[0] < 224,
        IpAddr::V6(v) => {
            public_v6(v)
                || (identity::is_private(relay.ip()) && (v.segments()[0] & 0xfe00) == 0xfc00)
        }
    }
}
pub(super) fn public_v6(ip: Ipv6Addr) -> bool {
    let [first, second, ..] = ip.segments();
    first & 0xe000 == 0x2000
        && first != 0x2002
        && !(first == 0x2001 && (second < 0x200 || second == 0xdb8))
        && first != 0x3fff
}
pub(super) fn parse_endpoint(bytes: &[u8], relay: SocketAddr) -> Option<SocketAddr> {
    if bytes.len() > 64 {
        return None;
    }
    std::str::from_utf8(bytes)
        .ok()?
        .parse()
        .ok()
        .filter(|addr| endpoint_allowed(*addr, relay))
}

#[derive(Default)]
struct Route {
    sender: Option<Arc<P2pSender>>,
    stopped: bool,
    mapped: Option<SocketAddr>,
    ready: bool,
    // Only a token actually received over UDP and echoed inside the paired
    // TLS connection can select the destination for a new client.
    probes: Vec<(SocketAddr, [u8; TOKEN])>,
    verified: Option<SocketAddr>,
    retry: Option<ProbeSeries>,
    active_since: Option<Instant>,
    cooldown: u64,
    video_paused: bool,
}

// Authenticate each recovery sample separately. Replaying the first reply,
// or a late reply from a previous round, cannot switch the video path.
struct ProbeSeries {
    next: Instant,
    pending: Option<([u8; TOKEN], Instant)>,
    required: u8,
    good: u8,
}
impl ProbeSeries {
    fn new(next: Instant, required: u8) -> Self {
        Self {
            next,
            pending: None,
            required,
            good: 0,
        }
    }
    fn poll(&mut self, now: Instant) -> Option<[u8; SHAPE]> {
        if self.good >= self.required || now < self.next {
            return None;
        }
        if self.pending.is_some() {
            self.good = 0;
        }
        let token: [u8; TOKEN] = rand::random();
        self.pending = Some((token, now));
        self.next = now + Duration::from_millis(420);
        let mut b = [0; SHAPE];
        b[FRAG_HDR..FRAG_HDR + 4].copy_from_slice(PROBE_VERSION);
        b[FRAG_HDR + 4..FRAG_HDR + 4 + TOKEN].copy_from_slice(&token);
        Some(b)
    }
    fn acknowledge(&mut self, body: &[u8], now: Instant) {
        if let Some((token, stamp)) = self.pending {
            if body == token && now.duration_since(stamp) < Duration::from_millis(400) {
                self.pending = None;
                self.good += 1;
            }
        }
    }
    fn ready(&self) -> bool {
        self.good >= self.required
    }
}
impl Route {
    fn probe(&mut self, addr: SocketAddr) -> [u8; SHAPE] {
        let token = match self.probes.iter().find(|(ep, _)| *ep == addr) {
            Some((_, token)) => *token,
            None => {
                if self.probes.len() >= 6 {
                    self.probes.remove(0);
                }
                let token = rand::random();
                self.probes.push((addr, token));
                token
            }
        };
        let mut packet = [0; SHAPE];
        packet[FRAG_HDR..FRAG_HDR + 4].copy_from_slice(PROBE_VERSION);
        packet[FRAG_HDR + 4..FRAG_HDR + 4 + TOKEN].copy_from_slice(&token);
        packet
    }
    fn acknowledge(&mut self, body: &[u8]) {
        if self.stopped || self.sender.is_some() {
            return;
        }
        if body.is_empty() {
            self.ready = true;
            return;
        }
        if let Some((addr, _)) = self.probes.iter().find(|(_, t)| body == t) {
            self.verified = Some(*addr);
        }
    }
}

pub(super) struct P2pShared {
    key: [u8; 32],
    relay: SocketAddr,
    ch: Arc<Channel>,
    route: Mutex<Route>,
    started: AtomicBool,
    stop: Arc<AtomicBool>,
    input: Option<Arc<udp_input::HostInput>>,
    pub(super) adaptive: AtomicBool,
    protection: Arc<AtomicU32>,
    pub(super) rate: Mutex<adaptive::Rate>,
}
impl P2pShared {
    pub(super) fn new(
        key: [u8; 32],
        relay: SocketAddr,
        ch: Arc<Channel>,
        stop: Arc<AtomicBool>,
        input: Option<Arc<udp_input::HostInput>>,
    ) -> Self {
        Self {
            key,
            relay,
            ch,
            stop,
            input,
            adaptive: AtomicBool::new(false),
            protection: Arc::default(),
            rate: Mutex::new(adaptive::Rate::new(30_000_000, Instant::now())),
            route: Mutex::default(),
            started: AtomicBool::new(false),
        }
    }
    pub(super) fn sender(&self) -> Option<Arc<P2pSender>> {
        let route = self.route.lock().unwrap();
        if route.video_paused {
            None
        } else {
            route.sender.clone()
        }
    }
    pub(super) fn fallback(&self, why: &str) {
        let mut route = self.route.lock().unwrap();
        if route.stopped {
            return;
        }
        if self.adaptive.load(Ordering::Acquire) {
            if route.retry.is_some() {
                return;
            }
            route.cooldown = if route
                .active_since
                .is_some_and(|t| t.elapsed() < Duration::from_secs(15))
            {
                (route.cooldown * 2).clamp(2, 16)
            } else {
                2
            };
            route.retry = Some(ProbeSeries::new(
                Instant::now() + Duration::from_secs(route.cooldown),
                3,
            ));
            self.rate.lock().unwrap().pressure(Instant::now());
            route.video_paused = true;
        } else {
            route.stopped = true;
        }
        if !self.adaptive.load(Ordering::Acquire) {
            route.sender = None;
        }
        drop(route);
        if !self.adaptive.load(Ordering::Acquire) {
            send_msg(&self.ch, H_UDP_STOP, &[]);
        }
        identity::log_event("p2p.fallback", why);
    }
    pub(super) fn receive(self: &Arc<Self>, kind: u32, body: &[u8]) {
        match kind {
            C_ADAPTIVE
                if body == adaptive::VERSION
                    && self.ch.datagrams().is_some()
                    && !self.adaptive.swap(true, Ordering::AcqRel) =>
            {
                identity::log_event("host.p2p.adaptive", "split video and input");
            }
            // A new viewer advertises support by requesting a bounded level.
            // Older senders ignore this optional C_ADAPTIVE payload.
            C_ADAPTIVE if self.adaptive.load(Ordering::Acquire) && body.len()==5
                && &body[..4]==fec::FEEDBACK && body[4]<=4 => {
                self.protection.store(body[4] as u32, Ordering::Relaxed);
            }
            C_UDP_ACCEPT if !self.started.swap(true, Ordering::AcqRel) => {
                let me = self.clone();
                let upgraded = body == PROBE_VERSION;
                thread::spawn(move || {
                    if let Some(sock) = me.ch.datagrams() {
                        let peer = sock.peer();
                        identity::log_event("host.p2p.probing", "direct datagrams");
                        me.probe_loop(sock, peer, upgraded, PROBE_TIMEOUT);
                    }
                });
            }
            C_UDP_READY => {
                let mut route = self.route.lock().unwrap();
                if self.adaptive.load(Ordering::Acquire) {
                    if let Some(series) = &mut route.retry {
                        series.acknowledge(body, Instant::now());
                    }
                } else {
                    route.acknowledge(body);
                }
            }
            C_UDP_ENDPOINT => {
                if let Some(addr) = parse_endpoint(body, self.relay) {
                    self.route.lock().unwrap().mapped = Some(addr);
                }
            }
            _ => {}
        }
    }
    fn probe_loop(
        &self,
        sock: Arc<dyn PacketIo>,
        meeting: SocketAddr,
        upgraded: bool,
        timeout: Duration,
    ) {
        if !endpoint_allowed(meeting, self.relay) {
            self.fallback("unsupported meeting address");
            return;
        }
        let mut sender = P2pSender::new(sock.clone(), meeting, self.key);
        sender.protection = self.protection.clone();
        let sender = Arc::new(sender);
        if self.adaptive.load(Ordering::Acquire) && upgraded {
            self.adaptive_loop(sock, sender, meeting);
            return;
        }
        // Old viewers reserve 1..=3 for their initial punches. New viewers
        // always use the upper half of the sequence space for their direction.
        sender.serial.store(3, Ordering::Relaxed);
        let start = Instant::now();
        let mut next = start;
        let mut active = false;
        let mut learned = None;
        let mut last_serial = 0;
        let mut input_replay = ReplayWindow::new();
        let mut buf = [0u8; 2048];
        while !self.stop.load(Ordering::Relaxed) && !self.ch.is_closed() {
            let now = Instant::now();
            let mut route = self.route.lock().unwrap();
            if route.stopped {
                break;
            }
            if !active {
                let dest = if upgraded {
                    route.verified
                } else if route.ready
                    && (learned.is_some() || start.elapsed() > Duration::from_millis(420))
                {
                    Some(learned.or(route.mapped).unwrap_or(meeting))
                } else {
                    None
                };
                if let Some(addr) = dest {
                    sender.set_peer(addr);
                    route.sender = Some(sender.clone());
                    active = true;
                    next = now;
                    identity::log_event(
                        if upgraded {
                            "p2p.verified"
                        } else {
                            "p2p.legacy"
                        },
                        &format!(
                            "elapsed_ms={} learned={} mapped={}",
                            start.elapsed().as_millis(),
                            learned == Some(addr),
                            route.mapped == Some(addr)
                        ),
                    );
                } else if start.elapsed() >= timeout {
                    drop(route);
                    self.fallback(if learned.is_some() {
                        "probe timeout after inbound punch; direct stream retained"
                    } else {
                        "probe timeout without inbound punch; direct stream retained"
                    });
                    return;
                }
            }
            if now >= next {
                if active {
                    drop(route);
                    let mut keep = [0u8; FRAG_HDR];
                    keep[..4]
                        .copy_from_slice(&sender.frame_id.load(Ordering::Relaxed).to_le_bytes());
                    let _ = sender.send_plain(&keep);
                    next = now + KEEP_INTERVAL;
                } else {
                    let mut candidates = vec![meeting];
                    for addr in [route.mapped, learned].into_iter().flatten() {
                        if !candidates.contains(&addr) {
                            candidates.push(addr)
                        }
                    }
                    let packets: Vec<_> = candidates
                        .into_iter()
                        .map(|addr| (addr, route.probe(addr)))
                        .collect();
                    drop(route);
                    for (addr, probe) in packets {
                        let data = if upgraded {
                            &probe[..]
                        } else {
                            &[0u8; FRAG_HDR][..]
                        };
                        let _ = sender.send_to(data, addr);
                    }
                    next = now + PUNCH_INTERVAL;
                }
            } else {
                drop(route)
            }
            match sock.receive_packet(&mut buf, Duration::from_millis(45)) {
                Ok((n, src))
                    if n == UDP_HEADER + FRAG_HDR + UDP_TAG
                        && endpoint_allowed(src, self.relay) =>
                {
                    if let Some((serial, plain)) = sender.boxed.open(&buf[..n]) {
                        if serial <= last_serial
                            || plain != [0u8; FRAG_HDR]
                            || (upgraded && serial < VIEWER_SPACE)
                        {
                            continue;
                        }
                        last_serial = serial;
                        if learned != Some(src) {
                            learned = Some(src);
                            if !active {
                                next = Instant::now();
                            } else if !upgraded {
                                sender.set_peer(src);
                            }
                        }
                    }
                }
                Ok((n, src))
                    if active
                        && upgraded
                        && n <= UDP_PACKET_MAX
                        && Some(src) == self.route.lock().unwrap().verified =>
                {
                    let Some(input) = &self.input else { continue };
                    let Some((serial, plain)) = sender.boxed.open(&buf[..n]) else {
                        continue;
                    };
                    if serial < VIEWER_SPACE || !input_replay.accept(serial) {
                        continue;
                    }
                    if self.stop.load(Ordering::Acquire)
                        || self.ch.is_closed()
                        || self.route.lock().unwrap().stopped
                    {
                        break;
                    }
                    input.apply_datagram(&plain);
                }
                Err(e)
                    if !matches!(
                        e.kind(),
                        std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                    ) =>
                {
                    thread::sleep(Duration::from_millis(10))
                }
                _ => {}
            }
        }
    }

    fn adaptive_loop(&self, sock: Arc<dyn PacketIo>, sender: Arc<P2pSender>, peer: SocketAddr) {
        // The QUIC peer is already pinned by the matching handshake. Keep
        // this input receiver and both nonce counters alive across switches.
        self.route.lock().unwrap().retry = Some(ProbeSeries::new(Instant::now(), 1));
        let mut replay = ReplayWindow::new();
        let mut keep = Instant::now();
        let mut buf = [0; UDP_PACKET_MAX];
        while !self.stop.load(Ordering::Acquire) && !self.ch.is_closed() {
            let now = Instant::now();
            let mut route = self.route.lock().unwrap();
            if route.retry.as_ref().is_some_and(ProbeSeries::ready) {
                route.retry = None;
                route.sender = Some(sender.clone());
                route.video_paused = false;
                route.active_since = Some(now);
                identity::log_event("p2p.verified", "video datagrams ready");
            }
            let probe = route.retry.as_mut().and_then(|p| p.poll(now));
            let active = route.sender.is_some();
            drop(route);
            if let Some(packet) = probe {
                let _ = sender.send_plain(&packet);
            } else if active && now >= keep {
                let mut heartbeat = [0; FRAG_HDR];
                heartbeat[..4]
                    .copy_from_slice(&sender.frame_id.load(Ordering::Acquire).to_le_bytes());
                let _ = sender.send_plain(&heartbeat);
                keep = now + KEEP_INTERVAL;
            }
            let Ok((n, src)) = sock.receive_packet(&mut buf, Duration::from_millis(30)) else {
                continue;
            };
            if src != peer || n < UDP_HEADER + UDP_TAG + udp_input::MOVE_PLAIN {
                continue;
            }
            let Some((serial, plain)) = sender.boxed.open(&buf[..n]) else {
                continue;
            };
            if serial < VIEWER_SPACE || !replay.accept(serial) {
                continue;
            }
            if self.stop.load(Ordering::Acquire) || self.ch.is_closed() {
                break;
            }
            if let Some(input) = &self.input {
                input.apply_datagram(&plain);
            }
        }
    }
}

#[derive(Default)]
pub(super) struct ViewerPath {
    pub(super) switched: AtomicBool,
    pub(super) input_capable: AtomicBool,
    pub(super) stopped: AtomicBool,
    pub(super) received: AtomicBool,
    pub(super) adaptive: AtomicBool,
    pub(super) paused: AtomicBool,
    pub(super) first_fid: AtomicU32,
    pub(super) generation: AtomicU32,
    pub(super) gaps: AtomicU32,
    pub(super) mapped: Mutex<Option<SocketAddr>>,
}
impl ViewerPath {
    pub(super) fn pause(&self) {
        self.paused.store(true, Ordering::Release);
        self.received.store(false, Ordering::Release);
        self.switched.store(false, Ordering::Release);
    }
    pub(super) fn begin(&self, first: u32) {
        self.first_fid.store(first, Ordering::Release);
        self.generation.fetch_add(1, Ordering::AcqRel);
        self.paused.store(false, Ordering::Release);
        self.switched.store(true, Ordering::Release);
    }
    pub(super) fn endpoint(&self, body: &[u8], relay: SocketAddr) {
        if let Some(addr) = parse_endpoint(body, relay) {
            *self.mapped.lock().unwrap() = Some(addr)
        }
    }
}
struct Progress {
    last_packet: Instant,
    waiting: Option<Instant>,
    first: bool,
    last_complete: u32,
}
impl Progress {
    fn new(now: Instant) -> Self {
        Self {
            last_packet: now,
            waiting: None,
            first: true,
            last_complete: 0,
        }
    }
    fn complete(&mut self, now: Instant, fid: u32) {
        self.last_packet = now;
        self.first = false;
        self.waiting = None;
        self.last_complete = fid;
    }
    fn announced(&mut self, now: Instant, fid: u32) {
        if (fid.wrapping_sub(self.last_complete) as i32) > 0 {
            self.waiting.get_or_insert(now);
        }
    }
    fn stalled(&self, now: Instant) -> bool {
        let limit = if self.first {
            Duration::from_secs(5)
        } else {
            Duration::from_secs(2)
        };
        now.duration_since(self.last_packet) >= limit
            || self.waiting.is_some_and(|t| now.duration_since(t) >= limit)
    }
}

pub(super) fn spawn_viewer_p2p(
    ch: Arc<Channel>,
    relay: SocketAddr,
    key: [u8; 32],
    ctx: Arc<ViewerCtx>,
    render_tx: Arc<RenderQueue>,
    path: Arc<ViewerPath>,
    upgraded: bool,
) {
    thread::spawn(move || {
        let Some(sock) = ch.datagrams() else {
            return;
        };
        if upgraded && path.adaptive.load(Ordering::Acquire) {
            send_msg(&ch, C_ADAPTIVE, adaptive::VERSION);
        }
        send_msg(
            &ch,
            C_UDP_ACCEPT,
            if upgraded { PROBE_VERSION } else { &[] },
        );
        let peer = sock.peer();
        identity::log_event("viewer.p2p.probing", "direct datagrams");
        receive_video(sock, peer, relay, key, &ctx, &render_tx, &path, upgraded);
    });
}
fn receive_video(
    sock: Arc<dyn PacketIo>,
    peer: SocketAddr,
    relay: SocketAddr,
    key: [u8; 32],
    ctx: &ViewerCtx,
    tx: &RenderQueue,
    path: &ViewerPath,
    upgraded: bool,
) {
    let ch = &ctx.channel;
    // Punches and input share one nonce counter in the viewer half-space.
    let sender = Arc::new(P2pSender::new(sock.clone(), peer, key));
    sender.serial.store(VIEWER_SPACE, Ordering::Relaxed);
    let mut receiver = FrameReceiver::new(key);
    let mut loss_monitor = fec::Monitor::default();
    let adaptive = upgraded && path.adaptive.load(Ordering::Acquire);
    let mut ordered = OrderedFrames::new(1);
    let mut generation = 0;
    let mut early = VecDeque::new();
    let mut buf = [0u8; 2048];
    let mut next = Instant::now();
    let mut losses = VecDeque::new();
    let mut progress = Progress::new(next);
    let mut switched = false;
    let mut frame_source = None;
    let mut learned = None;
    let start = next;
    let read_timeout = Duration::from_millis(20);
    let fallback = |why: &'static str| {
        if adaptive {
            path.pause();
            send_msg(ch, C_UDP_FALLBACK, why.as_bytes());
            identity::log_event("p2p.video.stream", why);
        } else if !path.stopped.swap(true, Ordering::AcqRel) {
            send_msg(ch, C_UDP_FALLBACK, why.as_bytes());
            identity::log_event("p2p.fallback", why);
        }
    };
    if adaptive && ctx.control && path.input_capable.load(Ordering::Acquire) {
        ctx.input.set_direct(Some(sender.clone()));
    } else if !upgraded {
        send_msg(ch, C_UDP_READY, &[]);
    }
    while !ctx.closed.load(Ordering::Relaxed)
        && !path.stopped.load(Ordering::Acquire)
        && !ch.is_closed()
    {
        let now = Instant::now();
        if adaptive {
            if path.paused.load(Ordering::Acquire) {
                switched = false;
            }
            let id = path.generation.load(Ordering::Acquire);
            if generation != id && path.switched.load(Ordering::Acquire) {
                generation = id;
                switched = true;
                losses.clear();
                progress = Progress::new(now);
                progress.waiting = Some(now);
                let first = path.first_fid.load(Ordering::Acquire);
                progress.last_complete = first.wrapping_sub(1);
                ordered = OrderedFrames::new(first);
                for (fid, f) in early.drain(..) {
                    ordered.insert(fid, f, now);
                }
            }
        } else if !switched && path.switched.load(Ordering::Acquire) {
            switched = true;
            progress.last_packet = now;
            // The host announces when it actually has media for the new path.
            // Do not overwrite success if the first UDP frame beat the TLS message.
            if progress.first {
                progress.waiting = Some(now);
            }
        }
        if switched && progress.stalled(now) {
            fallback("no-frames");
            if !adaptive {
                break;
            }
            switched = false;
        }
        if ctx.control && path.input_capable.load(Ordering::Acquire) {
            let direct_ok = !path.stopped.load(Ordering::Acquire)
                && (!adaptive || !path.paused.load(Ordering::Acquire))
                && (adaptive || (switched && frame_source.is_some()));
            if direct_ok {
                if !adaptive {
                    if let Some(addr) = frame_source {
                        sender.set_peer(addr);
                    }
                }
                ctx.input.set_direct(Some(sender.clone()));
            } else {
                ctx.input.set_direct(None);
            }
        } else {
            ctx.input.set_direct(None);
        }
        // A fully static desktop can produce no captures at all. Liveness
        // before H_UDP_READY differs from waiting for an announced frame.
        if !adaptive
            && !switched
            && start.elapsed() >= Duration::from_secs(14)
            && progress.last_packet.elapsed() >= Duration::from_secs(3)
        {
            fallback("handshake-timeout");
            break;
        }
        if !adaptive && now >= next {
            let mut targets = vec![if switched {
                learned.unwrap_or(peer)
            } else {
                peer
            }];
            for addr in [
                if switched {
                    None
                } else {
                    *path.mapped.lock().unwrap()
                },
                learned,
            ]
            .into_iter()
            .flatten()
            {
                if !targets.contains(&addr) {
                    targets.push(addr)
                }
            }
            for addr in targets {
                let _ = sender.send_to(&[0; FRAG_HDR], addr);
            }
            next = now
                + if progress.first && start.elapsed() < PROBE_TIMEOUT {
                    PUNCH_INTERVAL
                } else {
                    Duration::from_secs(2)
                };
        }
        if !adaptive || switched {
            // Timers run even when no further datagrams are arriving.
            if ordered.expire(now) {
                path.gaps.fetch_add(1, Ordering::Relaxed);
                tx.reset(true);
                losses.push_back(now);
                while losses
                    .front()
                    .is_some_and(|t| now.duration_since(*t) > Duration::from_secs(3))
                {
                    losses.pop_front();
                }
                if losses.len() >= 4 {
                    fallback("loss");
                    if !adaptive {
                        break;
                    }
                    switched = false;
                    continue;
                }
            }
            while let Some(f) = ordered.pop() {
                if path.paused.load(Ordering::Acquire) {
                    break;
                }
                if !path.received.swap(true, Ordering::AcqRel) {
                    identity::log_event("p2p.first_frame", "complete");
                }
                progress.complete(now, ordered.expected().wrapping_sub(1));
                if tx.send(f).is_err() {
                    return;
                }
            }
        }
        let wait = ordered.wait_budget(Instant::now(), read_timeout);
        let (n, src) = match sock.receive_packet(&mut buf, wait) {
            Ok(pair) => pair,
            Err(e)
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock
                ) =>
            {
                continue
            }
            Err(_) => {
                thread::sleep(Duration::from_millis(10));
                continue;
            }
        };
        if !endpoint_allowed(src, relay)
            || n < UDP_TAG + UDP_HEADER + udp_input::MOVE_PLAIN
            || n > UDP_PACKET_MAX
        {
            continue;
        }
        let serial = u64::from_le_bytes(buf[..8].try_into().unwrap());
        if serial >= VIEWER_SPACE {
            continue;
        }
        let mut valid = false;
        let frame = receiver.ingest_mut(&mut buf[..n], &mut valid);
        if !valid {
            continue;
        }

        let now = Instant::now();
        progress.last_packet = now;
        if adaptive {
            if let Some(level) = loss_monitor.observe(&receiver.replay, now) {
                let mut report = [0;5];
                report[..4].copy_from_slice(fec::FEEDBACK);
                report[4] = level;
                send_msg(ch, C_ADAPTIVE, &report);
            }
        }
        if learned != Some(src) {
            learned = Some(src);
            next = now;
        }
        if let Some(token) = receiver.probe.take() {
            if upgraded && (adaptive || !switched) {
                send_msg(ch, C_UDP_READY, &token);
            }
            continue;
        }
        let before_marker = adaptive
            && (!switched
                || path.paused.load(Ordering::Acquire)
                || generation != path.generation.load(Ordering::Acquire));
        if let Some(fid) = receiver.announced.take() {
            if !before_marker {
                progress.announced(now, fid);
                if n == UDP_HEADER + FRAG_HDR + UDP_TAG {
                    ordered.heartbeat(fid, now);
                } else {
                    ordered.announce(fid, now);
                }
            }
        }
        if let Some((cap, stamp, data)) = frame {
            if !(10..=120).contains(&cap) {
                continue;
            }
            if path.stopped.load(Ordering::Acquire) {
                break;
            }
            frame_source = Some(src);
            let f = RenderFrame {
                cap,
                stamp,
                data,
                p2p: true,
            };
            if before_marker {
                if early.len() >= 8 {
                    early.pop_front();
                }
                early.push_back((receiver.completed, f));
            } else {
                ordered.insert(receiver.completed, f, now);
            }
        }
    }
    ctx.input.set_direct(None);
}

#[cfg(test)]
#[path = "udp_path_tests.rs"]
pub(super) mod tests;
