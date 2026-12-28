//! Opt-in transport-only load check. No desktop capture, sockets outside
//! loopback, live relay, system configuration or saved identity.
use super::*;

const FPS: usize = 60;
const SECONDS: usize = 6;
const FRAMES: usize = FPS * SECONDS;
const BYTES: usize = 30_000_000 / 8 / FPS;
const DATAGRAMS: usize = BYTES.div_ceil(FRAG_CHUNK) + 1; // data + XOR repair

fn wait_until(target: Instant) {
    // Pace against absolute deadlines, not one rounded sleep per frame.
    while let Some(left) = target.checked_duration_since(Instant::now()) {
        if left > Duration::from_millis(1) {
            thread::sleep(left - Duration::from_millis(1));
        } else {
            thread::yield_now();
        }
    }
}

fn measure<const FPS: usize>(drop_one: bool) -> (usize, usize, usize, usize) {
    let frames=FPS*SECONDS;
    let bytes=30_000_000/8/FPS;
    let datagrams=bytes.div_ceil(FRAG_CHUNK)+1;
    let (host, viewer, _) = udp_path::tests::quic_pair();
    let tx = host.datagrams().unwrap();
    let rx = viewer.channel.datagrams().unwrap();
    let source = rx.peer();
    let dest = tx.peer();
    assert_ne!(source.port(), dest.port());
    let key: [u8; 32] = rand::random();
    let sender = Arc::new(P2pSender::new(tx, dest, key));
    let mut output = VideoPipeline::default();
    let mut data: Vec<u8> = (0..bytes).map(|n| ((n * 37) % 251) as u8).collect();
    let expected = data.clone();
    let (done, finished) = mpsc::channel::<()>();
    let reader = thread::spawn(move || {
        let mut receiver = FrameReceiver::new(key);
        let mut buf = [0u8; 2048];
        let mut received = vec![None; frames];
        let mut dropped = vec![false; frames];
        let (mut packets, mut duplicates, mut loss_events) = (0usize, 0usize, 0usize);
        let deadline = Instant::now() + Duration::from_secs(SECONDS as u64 + 5);
        while packets < datagrams * frames && Instant::now() < deadline {
            let n = match rx.read(&mut buf, Duration::from_millis(250)) {
                Ok((n, from)) if from == source => n,
                Ok(_) => continue,
                Err(e)
                    if matches!(
                        e.kind(),
                        std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock
                    ) =>
                {
                    if finished.try_recv() != Err(mpsc::TryRecvError::Empty) {
                        break;
                    }
                    continue;
                }
                Err(e) => panic!("loopback receive failed: {e}"),
            };
            packets += 1;
            if drop_one {
                // This dedicated sender starts at 1 and emits only fixed-size
                // frames. Use its wire sequence, not arrival order, to discard
                // the third data fragment of every frame before ingest().
                let serial = u64::from_le_bytes(buf[..8].try_into().unwrap()) as usize;
                let index = serial - 1;
                if index % datagrams == 2 {
                    dropped[index / datagrams] = true;
                    continue;
                }
            }
            let mut valid = false;
            let frame = receiver.ingest_mut(&mut buf[..n], &mut valid);
            let completed = Instant::now();
            loss_events += usize::from(receiver.take_lost());
            if let Some((cap, stamp, payload)) = frame {
                assert_eq!(cap, FPS as i32);
                assert_eq!(payload.len(), bytes);
                assert_eq!(&payload[..4], &stamp.to_le_bytes());
                assert!(
                    payload[4..] == expected[4..],
                    "payload mismatch at frame {stamp}"
                );
                let slot = &mut received[stamp as usize];
                if slot.is_some() {
                    duplicates += 1;
                } else {
                    *slot = Some(completed);
                }
            }
        }
        (received, dropped, packets, duplicates, loss_events)
    });
    let mut sent = Vec::with_capacity(frames);
    let start = Instant::now();
    for i in 0..frames {
        wait_until(start + Duration::from_secs_f64(i as f64 / FPS as f64));
        data[..4].copy_from_slice(&(i as i32).to_le_bytes());
        sent.push(Instant::now());
        output
            .send(&sender, FPS as i32, i as i32, &data, 30_000_000)
            .unwrap();
        if i % 30 == 0 {
            send_msg(&viewer.channel, C_PING, &(i as u32).to_le_bytes());
            send_msg(&host, H_AUDIO, &[0; 256]);
        }
    }
    output.finish().unwrap();
    let send_end = Instant::now();
    let _ = done.send(());
    let (rx_times, dropped, packets, duplicates, loss_events) = reader.join().unwrap();
    for i in (0..frames).step_by(30) {
        assert_eq!(
            host.read_exact_timeout(12, Some(Duration::from_secs(2)))
                .unwrap()[8..],
            (i as u32).to_le_bytes()
        );
        assert_eq!(
            viewer
                .channel
                .read_exact_timeout(264, Some(Duration::from_secs(2)))
                .unwrap()[8..],
            [0; 256]
        );
    }
    // Include the last frame period, but exclude socket timeout/drain time.
    let end = rx_times
        .iter()
        .flatten()
        .copied()
        .max()
        .unwrap_or(send_end)
        .max(send_end)
        .max(start + Duration::from_secs(SECONDS as u64));
    let seconds = end.duration_since(start).as_secs_f64();
    let mut delays = Vec::with_capacity(frames);
    let mut recovered = 0;
    for (i, t) in rx_times.into_iter().enumerate() {
        if let Some(t) = t {
            delays.push(t.duration_since(sent[i]));
            recovered += usize::from(dropped[i]);
        }
    }
    delays.sort_unstable();
    let complete = delays.len();
    let percentile_ms = |p: usize| {
        let rank = (complete * p).div_ceil(100).saturating_sub(1);
        delays
            .get(rank)
            .map_or(f64::NAN, |d| d.as_secs_f64() * 1000.)
    };
    let injected = dropped.into_iter().filter(|&x| x).count();
    println!(
        "loopback drop_one={drop_one} duration={seconds:.3}s complete={complete}/{frames} fps={:.2} payload={:.3}Mbit/s reassembly_p50={:.3}ms reassembly_p95={:.3}ms duplicates={duplicates} missing_frames={} receiver_loss_events={loss_events} missing_datagrams={} injected_drops={injected} recovered_frames={recovered}",
        complete as f64 / seconds,
        (complete * bytes * 8) as f64 / seconds / 1_000_000.,
        percentile_ms(50), percentile_ms(95), frames - complete, datagrams * frames - packets,
    );
    (complete, duplicates, injected, recovered)
}


#[test]
#[ignore="120 FPS synthetic loopback, with and without one lost fragment per frame"]
fn video_120fps(){
    let n=120*SECONDS;
    assert_eq!(measure::<120>(false),(n,0,0,0));
    assert_eq!(measure::<120>(true),(n,0,n,n));
}

#[test]
#[ignore = "12s synthetic 127.0.0.1 UDP load; run in release mode with --nocapture"]
fn loopback_video_load() {
    let clean = measure::<60>(false);
    let impaired = measure::<60>(true);
    assert_eq!(clean, (FRAMES, 0, 0, 0));
    assert_eq!(impaired, (FRAMES, 0, FRAMES, FRAMES));
}

// ---- Gray-scale congestion controller A/B: Cubic vs BBR ----
// Runs on 127.0.0.1 only. A user-space UDP proxy adds fixed propagation delay
// and shapes host->viewer traffic with a token bucket and a bounded tail-drop
// queue, so congestion control sees real RTT, queueing and loss.

#[derive(Clone, Copy, Default)]
struct ProxySummary {
    dropped_packets: usize,
    peak_queue_bytes: usize,
    mean_sojourn_ms: f64,
}

struct QueuedUdp {
    enqueued: Instant,
    ready: Instant,
    dst: SocketAddr,
    bytes: Vec<u8>,
}

struct Shaper {
    addr: SocketAddr,
    rate_bps: Arc<AtomicU64>,
    stop: Arc<AtomicBool>,
    summary: Arc<Mutex<ProxySummary>>,
    join: Option<thread::JoinHandle<()>>,
}

impl Shaper {
    fn start(
        h_addr: SocketAddr,
        v_addr: SocketAddr,
        sink_addr: SocketAddr,
        one_way: Duration,
        queue_limit: usize,
        initial_bps: u64,
    ) -> Self {
        let sock = UdpSocket::bind("127.0.0.1:0").unwrap();
        sock.set_nonblocking(true).unwrap();
        let addr = sock.local_addr().unwrap();
        let rate_bps = Arc::new(AtomicU64::new(initial_bps));
        let stop = Arc::new(AtomicBool::new(false));
        let summary = Arc::new(Mutex::new(ProxySummary::default()));
        let thread_rate = rate_bps.clone();
        let thread_stop = stop.clone();
        let thread_summary = summary.clone();
        let join = thread::spawn(move || {
            let mut up: VecDeque<QueuedUdp> = VecDeque::new();
            let mut down: VecDeque<QueuedUdp> = VecDeque::new();
            let mut up_bytes = 0usize;
            let burst = 64.0 * 1024.0;
            let mut tokens = burst;
            let mut last = Instant::now();
            let (mut dropped, mut peak_bytes) = (0usize, 0usize);
            let (mut sojourn_ms, mut sojourn_count) = (0.0f64, 0usize);
            let mut buf = [0u8; 4096];
            while !thread_stop.load(Ordering::Acquire) {
                let now = Instant::now();
                let dt = now.saturating_duration_since(last).as_secs_f64();
                last = now;
                let rate = thread_rate.load(Ordering::Relaxed) as f64 / 8.0;
                tokens = (tokens + dt * rate).min(burst);

                for _ in 0..512 {
                    let Ok((n, src)) = sock.recv_from(&mut buf) else {
                        break;
                    };
                    if src == v_addr {
                        down.push_back(QueuedUdp {
                            enqueued: now,
                            ready: now + one_way,
                            dst: h_addr,
                            bytes: buf[..n].to_vec(),
                        });
                    } else {
                        if up_bytes + n > queue_limit {
                            dropped += 1;
                            continue;
                        }
                        let dst = if src == h_addr { v_addr } else { sink_addr };
                        up.push_back(QueuedUdp {
                            enqueued: now,
                            ready: now + one_way,
                            dst,
                            bytes: buf[..n].to_vec(),
                        });
                        up_bytes += n;
                        peak_bytes = peak_bytes.max(up_bytes);
                    }
                }

                while let Some(front) = up.front() {
                    if now < front.ready || tokens < front.bytes.len() as f64 {
                        break;
                    }
                    let item = up.pop_front().unwrap();
                    tokens -= item.bytes.len() as f64;
                    up_bytes -= item.bytes.len();
                    sojourn_ms +=
                        now.saturating_duration_since(item.enqueued).as_secs_f64() * 1000.0;
                    sojourn_count += 1;
                    let _ = sock.send_to(&item.bytes, item.dst);
                }
                while down.front().is_some_and(|f| now >= f.ready) {
                    let item = down.pop_front().unwrap();
                    let _ = sock.send_to(&item.bytes, item.dst);
                }
                thread::sleep(Duration::from_micros(500));
            }
            *thread_summary.lock().unwrap() = ProxySummary {
                dropped_packets: dropped,
                peak_queue_bytes: peak_bytes,
                mean_sojourn_ms: if sojourn_count > 0 {
                    sojourn_ms / sojourn_count as f64
                } else {
                    0.0
                },
            };
        });
        Self {
            addr,
            rate_bps,
            stop,
            summary,
            join: Some(join),
        }
    }

    fn addr(&self) -> SocketAddr {
        self.addr
    }

    fn set_bps(&self, bps: u64) {
        self.rate_bps.store(bps, Ordering::Relaxed);
    }

    fn finish(mut self) -> ProxySummary {
        self.stop.store(true, Ordering::Release);
        if let Some(j) = self.join.take() {
            let _ = j.join();
        }
        *self.summary.lock().unwrap()
    }
}

fn shaped_pair(
    bbr: bool,
    proxy: SocketAddr,
    h_sock: Arc<UdpSocket>,
    v_sock: Arc<UdpSocket>,
) -> (Arc<Channel>, Arc<Channel>) {
    let (host_sig, viewer_sig, host_id, viewer_id) = udp_path::tests::signaling_pair();
    tune_udp(&h_sock);
    tune_udp(&v_sock);
    let mine_h: [u8; 32] = rand::random();
    let mine_v: [u8; 32] = rand::random();
    let stop = Arc::new(AtomicBool::new(false));

    if bbr {
        std::env::set_var("DESKLAB_QUIC_CC", "bbr");
    } else {
        std::env::remove_var("DESKLAB_QUIC_CC");
    }
    let (host_tx, host_rx) = mpsc::channel();
    let host_thread = {
        let h_sock = h_sock.clone();
        let stop = stop.clone();
        thread::spawn(move || {
            let res = host_sig.direct(h_sock, proxy, true, &host_id, mine_h, mine_v, &stop);
            host_sig.close();
            let _ = host_tx.send(res);
        })
    };
    let viewer_res = viewer_sig.direct(v_sock.clone(), proxy, false, &viewer_id, mine_v, mine_h, &stop);
    viewer_sig.close();
    let host_res = host_rx.recv_timeout(Duration::from_secs(15));
    let _ = host_thread.join();
    std::env::remove_var("DESKLAB_QUIC_CC");

    (
        Arc::new(host_res.expect("host direct timeout").unwrap()),
        Arc::new(viewer_res.unwrap()),
    )
}

#[derive(Clone, Copy)]
enum Scenario {
    StepOverload,
    CrossBursts,
    FastLink,
    NearDrop,
}
impl Scenario {
    fn name(self) -> &'static str {
        match self {
            Self::FastLink => "near(30M offer: 100M)",
            Self::NearDrop => "near_drop(30M offer: 100M->18M->100M)",
            Self::StepOverload => "step_overload(30M offer: 45M->18M->45M)",
            Self::CrossBursts => "cross_bursts(20M offer: 30M pipe + 24M bursts)",
        }
    }
    fn fps(self) -> usize {
        match self {
            Self::FastLink => 60,
            Self::NearDrop => 60,
            Self::StepOverload => 60,
            Self::CrossBursts => 40,
        }
    }
    fn tail_start(self) -> f64 {
        match self {
            Self::FastLink => 8.0,
            Self::NearDrop => 8.0,
            Self::StepOverload => 8.0,
            Self::CrossBursts => 7.0,
        }
    }
    fn queue_limit(self) -> usize {
        match self {
            Self::FastLink => 128 * 1024,
            Self::NearDrop => 128 * 1024,
            Self::StepOverload => 128 * 1024,
            Self::CrossBursts => 256 * 1024,
        }
    }
    fn rate_bps(self, t: f64) -> u64 {
        match self {
            Self::FastLink => 100_000_000,
            Self::NearDrop => if (2.5..7.5).contains(&t) { 18_000_000 } else { 100_000_000 },
            Self::StepOverload if t < 2.5 => 45_000_000,
            Self::StepOverload if t < 7.5 => 18_000_000,
            Self::StepOverload => 45_000_000,
            Self::CrossBursts => 30_000_000,
        }
    }
}

fn mean(values: &[f64]) -> f64 {
    if values.is_empty() {
        -1.0
    } else {
        values.iter().sum::<f64>() / values.len() as f64
    }
}

#[derive(Clone, Copy, Debug)]
enum Admission { FixedLoad, Previous, Current }

fn run_cc_case(scenario: Scenario, bbr: bool, admission: Admission) -> String {
    let fps = scenario.fps();
    let seconds = 10usize;
    let total = fps * seconds;
    let tail_start_s = scenario.tail_start();

    let h_sock = Arc::new(UdpSocket::bind("127.0.0.1:0").unwrap());
    let v_sock = Arc::new(UdpSocket::bind("127.0.0.1:0").unwrap());
    let sink = UdpSocket::bind("127.0.0.1:0").unwrap();
    let shaper = Shaper::start(
        h_sock.local_addr().unwrap(),
        v_sock.local_addr().unwrap(),
        sink.local_addr().unwrap(),
        Duration::from_millis(if matches!(scenario, Scenario::FastLink | Scenario::NearDrop) { 2 } else { 10 }),
        scenario.queue_limit(),
        scenario.rate_bps(0.0),
    );
    let (host, viewer) = shaped_pair(bbr, shaper.addr(), h_sock.clone(), v_sock.clone());
    let tx = host.datagrams().unwrap();
    let rx = viewer.datagrams().unwrap();
    let key: [u8; 32] = rand::random();
    let sender = Arc::new(P2pSender::new(tx.clone(), tx.peer(), key));
    let mut output = VideoPipeline::default();

    let mut data: Vec<u8> = (0..BYTES).map(|n| ((n * 37) % 251) as u8).collect();
    let expected = data.clone();
    let (done, finished) = mpsc::channel::<Instant>();
    let reader = thread::spawn(move || {
        let mut receiver = FrameReceiver::new(key);
        let mut buf = [0u8; 2048];
        let mut received = vec![None; total];
        let mut loss_events = 0usize;
        let hard_deadline = Instant::now() + Duration::from_secs(seconds as u64 + 10);
        let mut drain_until = None;
        while Instant::now() < hard_deadline {
            if let Some(d) = drain_until {
                if Instant::now() >= d {
                    break;
                }
            } else if let Ok(send_end) = finished.try_recv() {
                drain_until = Some(send_end + Duration::from_millis(1200));
            }
            let n = match rx.read(&mut buf, Duration::from_millis(50)) {
                Ok((n, _)) => n,
                Err(e)
                    if matches!(
                        e.kind(),
                        std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock
                    ) =>
                {
                    continue;
                }
                Err(e) => panic!("bottleneck receive failed: {e}"),
            };
            let mut valid = false;
            let frame = receiver.ingest_mut(&mut buf[..n], &mut valid);
            let completed = Instant::now();
            loss_events += usize::from(receiver.take_lost());
            if let Some((cap, stamp, payload)) = frame {
                assert_eq!(cap, fps as i32);
                assert_eq!(payload.len(), BYTES);
                assert_eq!(&payload[..4], &stamp.to_le_bytes());
                assert_eq!(payload[4..], expected[4..], "payload mismatch at {stamp}");
                if (stamp as usize) < received.len() {
                    received[stamp as usize].get_or_insert(completed);
                }
            }
        }
        (received, loss_events)
    });

    let start = Instant::now();
    let cross_join = if matches!(scenario, Scenario::CrossBursts) {
        let cross_sock = UdpSocket::bind("127.0.0.1:0").unwrap();
        let target = shaper.addr();
        Some(thread::spawn(move || {
            let pkt = [0x5Au8; 1100];
            for burst_at in [1.5f64, 3.5, 5.5] {
                let burst_start = start + Duration::from_secs_f64(burst_at);
                let burst_end = start + Duration::from_secs_f64(burst_at + 0.5);
                wait_until(burst_start);
                let mut tick = burst_start;
                let mut credit = 0usize;
                while Instant::now() < burst_end {
                    wait_until(tick);
                    tick += Duration::from_millis(5);
                    credit += 15_000; // 24 Mbit/s = 15,000 B per 5 ms
                    while credit >= pkt.len() {
                        let _ = cross_sock.send_to(&pkt, target);
                        credit -= pkt.len();
                    }
                }
            }
        }))
    } else {
        None
    };

    let bps = BYTES as i32 * 8 * fps as i32;
    let rate = adaptive::Rate::new(bps, Instant::now());
    let mut withheld = 0;
    let start_stats = tx.stats().path;
    let mut sent = Vec::with_capacity(total);
    let mut ctrl_tags = Vec::new();
    let mut rtt_samples: Vec<(f64, f64, f64)> = Vec::new();
    let mut last_stat = Instant::now() - Duration::from_secs(1);
    for i in 0..total {
        let target = start + Duration::from_secs_f64(i as f64 / fps as f64);
        wait_until(target);
        let elapsed = target.duration_since(start).as_secs_f64();
        shaper.set_bps(scenario.rate_bps(elapsed));
        data[..4].copy_from_slice(&(i as i32).to_le_bytes());
        sent.push(Instant::now());
        // Hold back source updates before encoding, never drop part of a frame.
        let backlog = tx.backlog();
        // Mirror the production capture gate including the tighter bound
        // for the current scheduler. Keep Previous at the old 150 ms limit.
        let busy = !matches!(admission, Admission::FixedLoad)
            && (rate.congested(true, backlog)
                || (matches!(admission, Admission::Current)
                    && backlog > (rate.target() as usize * 60 / 8000)
                        .clamp(96 * 1024, 320 * 1024)));
        if busy {
            withheld += 1;
        } else if matches!(admission, Admission::Previous) {
            let plan = FrameSchedule {
                span: pace_span(data.len(), DATAGRAMS, bps, fps as i32),
                tick: PACE_TICK,
            };
            sender.send_scheduled(fps as i32, i as i32, &data, plan).unwrap();
        } else {
            output.send(&sender, fps as i32, i as i32, &data, bps).unwrap();
        }
        if i % fps == 0 {
            let tag = i as u32;
            send_msg(&viewer, C_PING, &tag.to_le_bytes());
            send_msg(&host, H_AUDIO, &[0; 256]);
            ctrl_tags.push(tag);
        }
        if last_stat.elapsed() >= Duration::from_millis(50) {
            last_stat = Instant::now();
            let p = tx.stats().path;
            rtt_samples.push((
                elapsed,
                p.rtt.as_secs_f64() * 1000.0,
                p.cwnd as f64 / 1024.0,
            ));
        }
    }
    output.finish().unwrap();
    let send_end = Instant::now();
    let _ = done.send(send_end);
    let (rx_times, loss_events) = reader.join().unwrap();
    for tag in &ctrl_tags {
        let got = host
            .read_exact_timeout(12, Some(Duration::from_secs(5)))
            .unwrap();
        assert_eq!(&got[8..], &tag.to_le_bytes());
        let audio = viewer
            .read_exact_timeout(264, Some(Duration::from_secs(5)))
            .unwrap();
        assert_eq!(&audio[8..], &[0u8; 256]);
    }
    let end_stats = tx.stats().path;

    let mut delays = Vec::new();
    let mut tail_delays = Vec::new();
    for (i, t) in rx_times.iter().enumerate() {
        if let Some(t) = t {
            let d = t.duration_since(sent[i]).as_secs_f64() * 1000.0;
            delays.push(d);
            if sent[i].duration_since(start).as_secs_f64() >= tail_start_s {
                tail_delays.push(d);
            }
        }
    }
    delays.sort_unstable_by(|a, b| a.partial_cmp(b).unwrap());
    let pct = |p: usize| {
        if delays.is_empty() {
            -1.0
        } else {
            delays[(delays.len() * p).div_ceil(100).saturating_sub(1).min(delays.len() - 1)]
        }
    };
    let complete = delays.len();
    let tail_secs = seconds as f64 - tail_start_s;
    let tail_rtss: Vec<f64> = rtt_samples
        .iter()
        .filter(|s| s.0 >= tail_start_s)
        .map(|s| s.1)
        .collect();
    let rtt_max = rtt_samples
        .iter()
        .map(|s| s.1)
        .fold(0.0f64, f64::max);
    let cwnd_min = rtt_samples
        .iter()
        .map(|s| s.2)
        .fold(f64::INFINITY, f64::min);
    let cwnd_max = rtt_samples
        .iter()
        .map(|s| s.2)
        .fold(0.0f64, f64::max);
    let ctrl_ok = ctrl_tags.len();

    host.close();
    viewer.close();
    drop(sender);
    drop(tx);
    drop(viewer);
    drop(host);
    if let Some(j) = cross_join {
        let _ = j.join();
    }
    let proxy = shaper.finish();
    drop(sink);

    let cc = if bbr { "bbr  " } else { "cubic" };
    format!(
        "{cc} | {} {admission:?} withheld={withheld} | complete={}/{} fps={:.2} goodput={:.2}Mbit/s | reasm p50={:.2}ms p95={:.2}ms max={:.2}ms | tail({:.0}-{:.0}s) fps={:.2} delay={:.2}ms rtt={:.2}ms | rtt_max={:.1}ms cwnd={:.0}-{:.0}KB lost_pkts={} cc_events={} | proxy_drop={} peak_q={:.1}KB sojourn={:.1}ms loss_ev={} ctrl={}/{}",
        scenario.name(),
        complete,
        total,
        complete as f64 / seconds as f64,
        (complete * BYTES * 8) as f64 / seconds as f64 / 1_000_000.0,
        pct(50),
        pct(95),
        delays.last().copied().unwrap_or(-1.0),
        tail_start_s,
        seconds,
        tail_delays.len() as f64 / tail_secs,
        mean(&tail_delays),
        mean(&tail_rtss),
        rtt_max,
        cwnd_min,
        cwnd_max,
        end_stats.lost_packets.saturating_sub(start_stats.lost_packets),
        end_stats
            .congestion_events
            .saturating_sub(start_stats.congestion_events),
        proxy.dropped_packets,
        proxy.peak_queue_bytes as f64 / 1024.0,
        proxy.mean_sojourn_ms,
        loss_events,
        ctrl_ok,
        ctrl_ok,
    )
}

#[test]
#[ignore = "~45s loopback bottleneck A/B for Cubic vs BBR; run in release with --nocapture --test-threads=1"]
fn bottleneck_cc_compare() {
    for scenario in [Scenario::StepOverload, Scenario::CrossBursts] {
        for bbr in [false, true] {
            println!("{}", run_cc_case(scenario, bbr, Admission::FixedLoad));
        }
    }
}


#[test]
#[ignore = "Synthetic 127.0.0.1 short-RTT paths, one with a bandwidth collapse"]
fn nearby_link_compare() {
    for scenario in [Scenario::FastLink, Scenario::NearDrop] {
        println!("{}", run_cc_case(scenario, false, Admission::FixedLoad));
    }
}

// Timer-independent work per frame, including fragmentation and reassembly.
// No actual sockets, desktop or persistent identity.
#[test]
#[ignore = "Run in release mode with --nocapture"]
fn packet_cpu_load() {
    struct Sink(Mutex<(FrameReceiver, usize)>);
    impl PacketIo for Sink {
        fn emit(&self, mut packet: Vec<u8>, _: SocketAddr) -> std::io::Result<()> {
            let mut guard = self.0.lock().unwrap();
            let mut valid = false;
            if let Some((_, _, data)) = guard.0.ingest_mut(&mut packet, &mut valid) {
                guard.1 += std::hint::black_box(data).len();
            }
            assert!(valid);
            Ok(())
        }
        fn receive_packet(&self, _: &mut [u8], _: Duration) -> std::io::Result<(usize, SocketAddr)> {
            unreachable!()
        }
    }
    for size in [1_500, 62_500, 256_000] {
        let key = rand::random();
        let sink = Arc::new(Sink(Mutex::new((FrameReceiver::new(key), 0))));
        let sender = P2pSender::new(sink.clone(), "127.0.0.1:12345".parse().unwrap(), key);
        let data = (0..size).map(|i| (i % 251) as u8).collect::<Vec<_>>();
        let count = 16_000_000 / size;
        let mut samples = Vec::new();
        for _ in 0..7 {
            let now = Instant::now();
            for _ in 0..count {
                // At this nominal rate all payloads fit below the pacing threshold.
                sender.send_frame(60, 0, &data, i32::MAX).unwrap();
            }
            samples.push(now.elapsed().as_secs_f64() * 1e6 / count as f64);
        }
        assert_eq!(sink.0.lock().unwrap().1, 7 * count * size);
        samples.sort_unstable_by(f64::total_cmp);
        println!("packet cpu size={size} median_us={:.2}", samples[3]);
    }
}

#[test]
#[ignore = "Compare pacing with identical CUBIC, capture backpressure and fixed-rate source"]
fn capture_pacing_compare() {
    for scenario in [Scenario::FastLink, Scenario::NearDrop, Scenario::StepOverload, Scenario::CrossBursts] {
        for admission in [Admission::Previous, Admission::Current] {
            println!("{}", run_cc_case(scenario, false, admission));
        }
    }
}

// Repeatable uniform 5% loss after QUIC delivery, before video reassembly.
// Both modes receive the same loss positions in each block of 100 packets.
// Feedback travels through the original reliable control channel.
#[test]
#[ignore="Local 36 s paired 5% loss test at three fixed video payload rates"]
fn adaptive_fec_loopback() {
    use rand::{seq::SliceRandom,SeedableRng};
    for rate in [1_100_000,8_000_000,30_000_000]{
        for enabled in [false,true]{
            let (host,viewer,_)=udp_path::tests::quic_pair();
            let tx=host.datagrams().unwrap();
            let rx=viewer.channel.datagrams().unwrap();
            let key=rand::random();
            let sender=Arc::new(P2pSender::new(tx.clone(),tx.peer(),key));
            let bytes=rate/8/60;
            let expected:Vec<u8>=(0..bytes).map(|i|(i*53%251)as u8).collect();
            let mut payload=expected.clone();
            let (done,finished)=mpsc::channel();
            let reader=thread::spawn(move||{
                let mut rng=rand::rngs::StdRng::seed_from_u64(4469);
                let mut mask=[false;100];
                mask[..5].fill(true);
                let mut receiver=FrameReceiver::new(key);
                let mut monitor=fec::Monitor::default();
                let mut buf=[0;2048];
                let (mut packets,mut lost)=(0,0);
                let mut completed=vec![None;FRAMES];
                let deadline=Instant::now()+Duration::from_secs(14);
                while Instant::now()<deadline{
                    let Ok((n,_))=rx.read(&mut buf,Duration::from_millis(100)) else{
                        if finished.try_recv()!=Err(mpsc::TryRecvError::Empty){break}
                        continue;
                    };
                    if packets%100==0{mask.shuffle(&mut rng);}
                    packets+=1;
                    if mask[(packets-1)%100]{lost+=1;continue}
                    let mut valid=false;
                    let f=receiver.ingest_mut(&mut buf[..n],&mut valid);
                    assert!(valid);
                    if enabled {
                        if let Some(level)=monitor.observe(&receiver.replay,Instant::now()){
                            let mut data=*b"FEC1\x00";
                            data[4]=level;
                            send_msg(&viewer.channel,C_ADAPTIVE,&data);
                        }
                    }
                    if let Some((_,stamp,data))=f{
                        assert_eq!(data[..4],stamp.to_le_bytes());
                        assert!(data[4..]==expected[4..]);
                        assert!(completed[stamp as usize].replace(Instant::now()).is_none());
                    }
                }
                (packets,lost,completed)
            });
            let mut sent=Vec::new();
            let start=Instant::now();
            let mut output=VideoPipeline::default();
            for i in 0..FRAMES{
                wait_until(start+Duration::from_secs_f64(i as f64/60.));
                while let Ok(msg)=host.read_exact_timeout(13,Some(Duration::ZERO)){
                    assert_eq!(msg[..4],C_ADAPTIVE.to_le_bytes());
                    assert_eq!(&msg[8..12],fec::FEEDBACK);
                    sender.protection.store(msg[12] as u32,Ordering::Relaxed);
                }
                payload[..4].copy_from_slice(&(i as i32).to_le_bytes());
                sent.push(Instant::now());
                output.send(&sender,60,i as i32,&payload,rate as i32).unwrap();
            }
            output.finish().unwrap();
            done.send(()).unwrap();
            let (packets,lost,frames)=reader.join().unwrap();
            let mut times:Vec<_>=frames.iter().zip(sent).filter_map(|(t,s)|t.map(|v|v.duration_since(s).as_secs_f64()*1000.)).collect();
            times.sort_by(f64::total_cmp);
            let duration=frames.iter().flatten().max().unwrap().duration_since(start).as_secs_f64().max(6.);
            let n=times.len();
            println!("rate={rate} fec={enabled} dropped={lost}/{packets} frames={n}/360 fps={:.2} p50={:.2}ms p95={:.2}ms",n as f64/duration,times[n/2],times[n*95/100]);
            if enabled {assert!(n>=330,"too many unrecovered frames at {rate}");}
        }
    }
}
