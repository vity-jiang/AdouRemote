//! Per-session video feedback and a bounded video presentation queue.
use super::*;

pub(super) const VERSION: &[u8; 4] = b"ADP3";
const REORDER: Duration = Duration::from_millis(15);
const REORDER_CAP: usize = 4;
const FLOOR: i32 = 2_000_000;
const CONTROL_PERIOD: Duration = Duration::from_millis(850);
const MAX_AGE: Duration = Duration::from_millis(100);
const MAX_QUEUE: usize = 3;

/// Reassembly and display order are separate. A higher frame ID is evidence
/// of a possible gap, not proof of loss. Compare frame IDs modulo 2^32.
pub(super) struct OrderedFrames {
    next: u32,
    newest: Option<u32>,
    gap: Option<Instant>,
    complete: HashMap<u32, RenderFrame>,
}
impl OrderedFrames {
    pub(super) fn new(first: u32) -> Self {
        Self {
            next: first,
            newest: None,
            gap: None,
            complete: HashMap::new(),
        }
    }
    pub(super) fn announce(&mut self, fid: u32, now: Instant) {
        if (fid.wrapping_sub(self.next) as i32) < 0 {
            return;
        }
        if self
            .newest
            .is_none_or(|old| (fid.wrapping_sub(old) as i32) > 0)
        {
            self.newest = Some(fid);
        }
        if fid != self.next {
            self.gap.get_or_insert(now);
        }
    }
    pub(super) fn insert(&mut self, fid: u32, frame: RenderFrame, now: Instant) {
        if (fid.wrapping_sub(self.next) as i32) < 0 {
            return;
        }
        self.announce(fid, now);
        self.complete.entry(fid).or_insert(frame);
    }
    pub(super) fn pop(&mut self) -> Option<RenderFrame> {
        let f = self.complete.remove(&self.next)?;
        self.next = self.next.wrapping_add(1);
        if self
            .newest
            .is_none_or(|last| (last.wrapping_sub(self.next) as i32) <= 0)
        {
            self.gap = None;
        }
        Some(f)
    }
    // A missing last frame has no successor. A later keep-alive announces
    // the encoder's last sent ID even when the screen has become static.
    pub(super) fn heartbeat(&mut self, fid: u32, now: Instant) {
        self.announce(fid, now);
        if fid == self.next {
            self.gap.get_or_insert(now);
        }
    }
    pub(super) fn wait_budget(&self, now: Instant, idle: Duration) -> Duration {
        self.gap.map_or(idle, |since| {
            REORDER.saturating_sub(now.saturating_duration_since(since))
                .clamp(Duration::from_millis(1), idle)
        })
    }
    pub(super) fn expire(&mut self, now: Instant) -> bool {
        if self.complete.contains_key(&self.next)
            || (self.complete.len() < REORDER_CAP
                && !self.gap.is_some_and(|t| now.duration_since(t) >= REORDER))
        {
            return false;
        }
        let Some(last) = self.newest else {
            return false;
        };
        self.next = self
            .complete
            .keys()
            .copied()
            .min_by_key(|id| id.wrapping_sub(self.next))
            .unwrap_or_else(|| last.wrapping_add(1));
        self.gap = None;
        true
    }
    pub(super) fn expected(&self) -> u32 {
        self.next
    }
}

pub(super) struct Rate {
    ceiling: i32,
    target: i32,
    last_change: Instant,
    healthy: u8,
    baseline_ms: i32,
    in_flight: usize,
    window: usize,
    feedback: bool,
    valid_reports: u8,
}
impl Rate {
    pub(super) fn new(ceiling: i32, now: Instant) -> Self {
        Self {
            ceiling,
            target: ceiling,
            last_change: now - CONTROL_PERIOD,
            healthy: 0,
            baseline_ms: i32::MAX,
            in_flight: 0,
            window: 5,
            feedback: false,
            valid_reports: 0,
        }
    }
    pub(super) fn target(&self) -> i32 {
        self.target
    }
    pub(super) fn pressure(&mut self, now: Instant) {
        if !self.feedback {
            return;
        }
        self.healthy = 0;
        if now.duration_since(self.last_change) < CONTROL_PERIOD {
            return;
        }
        self.last_change = now;
        self.target = (self.target * 7 / 10).max(FLOOR.min(self.ceiling));
    }
    // Only queueing-delay evidence lowers bitrate. Throughput (kbps) is not
    // required to recover: desktop content often compresses far below target.
    pub(super) fn report(&mut self, now: Instant, rtt: i32, latency: i32) {
        if rtt >= 0 {
            // Follow a lower floor immediately, drift up slowly (~1 ms/s) so a
            // route change does not masquerade as permanent congestion.
            self.baseline_ms = if self.baseline_ms == i32::MAX {
                rtt
            } else {
                rtt.min(self.baseline_ms + 1)
            };
            self.window = (3 + rtt as usize * 60 / 1000).clamp(3, 10);
        }
        if rtt < 0 || latency < 0 {
            // Idle desktop or missing timing sample: keep accumulated credit.
            return;
        }
        self.valid_reports = self.valid_reports.saturating_add(1);
        if self.valid_reports >= 2 {
            self.feedback = true;
        }
        let extra = rtt.saturating_sub(self.baseline_ms);
        let budget = self.baseline_ms.min(250) / 2;
        if extra > 65 || latency > budget + 115 {
            self.pressure(now);
        } else if extra < 30
            && (0..=budget + 70).contains(&latency)
            && now.duration_since(self.last_change) >= CONTROL_PERIOD
        {
            self.healthy += 1;
            if self.healthy >= 2 {
                self.target = (self.target + (self.target / 4).max(500_000)).min(self.ceiling);
                self.last_change = now;
                self.healthy = 0;
            }
        } else {
            self.healthy = 0;
        }
    }
    pub(super) fn sent(&mut self) {
        self.in_flight += 1;
    }
    pub(super) fn acknowledged(&mut self) {
        self.in_flight = self.in_flight.saturating_sub(1);
    }
    // Hold off *before* capture when the sender queue backs up, without also
    // cutting target bitrate here (a second cut loop would double-penalize a
    // single IDR burst). Never discard encoded P-frames mid-GOP.
    pub(super) fn congested(&self, datagrams: bool, backlog: usize) -> bool {
        if !datagrams {
            return self.in_flight >= self.window;
        }
        // ~150 ms of target throughput, at least 256 KiB so one IDR fits.
        let limit = (((self.target as u64) * 150) / 8_000).clamp(256 * 1024, 768 * 1024) as usize;
        backlog > limit
    }
}

// HEVC BLA/IDR/CRA and AV1 random-access temporal units.
fn independent(mode:u8,frame:&[u8])->bool{
    match mode&3 {
        0=>is_idr(frame),
        1=>{
            let irap=|byte:u8| (16..=21).contains(&((byte>>1)&63));
            if frame.windows(5).any(|s|s[..3]==[0,0,1]&&irap(s[3])){return true}
            let mut b=frame;
            while b.len()>=6{
                let n=u32::from_be_bytes(b[..4].try_into().unwrap()) as usize;
                if n<2||n>b.len()-4{return false}
                if irap(b[4]){return true}
                b=&b[4+n..];
            }
            false
        }
        2=>{
            let mut b=frame;
            while let Some((&header,rest))=b.split_first(){
                if header&0x81!=0{return false}
                let kind=(header>>3)&15;
                let Some(payload)=rest.get(((header>>2)&1) as usize..) else{return false};
                b=payload;
                let mut n=0usize;
                if header&2!=0{
                    for shift in (0..28).step_by(7){
                        let Some((&byte,tail))=b.split_first() else{return false};
                        b=tail;
                        n|=((byte&127) as usize)<<shift;
                        if byte<128{break}
                        if shift==21{return false}
                    }
                }else{n=b.len()}
                if n>b.len(){return false}
                if kind==3||kind==6{return n>0 && b[0]&0xe0==0}
                b=&b[n..];
            }
            false
        }
        _=>false
    }
}
#[test]
fn video_recovery_points(){
    assert!(independent(5,&[0,0,0,1,38,1]));
    assert!(!independent(1,&[0,0,1,2,1]));
    assert!(independent(6,&[0x12,0,0x0a,1,2,0x32,1,0x10]));
    assert!(!independent(2,&[0x32,1,0x30]));
    assert!(!independent(2,&[0x32,0xff,0xff,0xff,0xff]));
}
// Detect IDRs in both Annex B and length-prefixed Media Foundation output.
pub(super) fn is_idr(frame: &[u8]) -> bool {
    if frame
        .windows(4)
        .any(|n| n[..3] == [0, 0, 1] && n[3] & 31 == 5)
    {
        return true;
    }
    let mut data = frame;
    while data.len() > 4 {
        let n = u32::from_be_bytes(data[..4].try_into().unwrap()) as usize;
        if n == 0 || n > data.len() - 4 {
            return false;
        }
        if data[4] & 31 == 5 {
            return true;
        }
        data = &data[n + 4..];
    }
    false
}

#[derive(Default)]
struct Pending {
    mode:u8,
    frames: VecDeque<(Instant, RenderFrame)>,
    need_idr: bool,
    requested: Option<Instant>,
    closed: bool,
    discarded: u32,
}
impl Pending {
    fn reset(&mut self) {
        self.discarded += self.frames.len() as u32;
        self.frames.clear();
        self.need_idr = true;
    }
    fn too_old(&self, now: Instant) -> bool {
        self.frames
            .front()
            .is_some_and(|(t, _)| now.duration_since(*t) > MAX_AGE)
    }
    fn request(&mut self, now: Instant) -> bool {
        if self
            .requested
            .is_some_and(|t| now.duration_since(t) < Duration::from_millis(250))
        {
            return false;
        }
        self.requested = Some(now);
        true
    }
    fn push(&mut self, now: Instant, f: RenderFrame) -> bool {
        if self.frames.len() >= MAX_QUEUE || self.too_old(now) {
            self.reset();
        }
        if self.need_idr {
            if !independent(self.mode,&f.data) {
                self.discarded += 1;
                return self.request(now);
            }
            self.need_idr = false;
        }
        self.frames.push_back((now, f));
        false
    }
}

pub(super) struct RenderQueue {
    inner: Mutex<Pending>,
    wake: Condvar,
    ch: Arc<Channel>,
}

#[cfg(test)]
mod tests {
    use super::*;
    fn frame(id: u32) -> RenderFrame {
        RenderFrame {
            cap: 60,
            stamp: id as i32,
            data: vec![id as u8],
            p2p: true,
        }
    }
    #[test]
    #[ignore = "requires local desktop session and hardware H.264 encoder"]
    fn force_keyframe_produces_idr_on_static_desktop() {
        let mut m = crate::media::Media::start_capture(1920, 1080, 60, 30_000_000).unwrap();
        let mut first = None;
        let deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < deadline {
            if let Some((data, _)) = m.next_frame().unwrap() {
                first = Some(is_idr(data));
                break;
            }
        }
        let first = first.expect("initial desktop frame");
        assert!(first, "initial encoded frame must be IDR");
        for i in 0..12 {
            m.force_keyframe();
            let mut got = None;
            let d = Instant::now() + Duration::from_millis(500);
            while Instant::now() < d {
                if let Some((data, _)) = m.next_frame().unwrap() {
                    got = Some((is_idr(data), data.len()));
                    break;
                }
            }
            let f = got.unwrap_or_else(|| panic!("forced keyframe #{i} produced no frame"));
            assert!(f.0, "forced keyframe #{i} was not IDR (len={})", f.1);
            std::thread::sleep(Duration::from_millis(80));
        }
    }

    #[test]
    fn reordered_complete_frames_wait_for_the_missing_id() {
        let now = Instant::now();
        let mut q = OrderedFrames::new(1);
        q.insert(1, frame(1), now);
        assert_eq!(q.pop().unwrap().stamp, 1);
        q.insert(3, frame(3), now);
        assert!(q.pop().is_none());
        q.insert(2, frame(2), now);
        assert_eq!(q.pop().unwrap().stamp, 2);
        assert_eq!(q.pop().unwrap().stamp, 3);
    }
    #[test]
    fn a_real_gap_expires_only_after_reorder_grace() {
        let now = Instant::now();
        let mut q = OrderedFrames::new(10);
        q.insert(10, frame(10), now);
        assert_eq!(q.pop().unwrap().stamp, 10);
        q.insert(12, frame(12), now);
        assert!(!q.expire(now + Duration::from_millis(14)));
        assert!(q.expire(now + Duration::from_millis(16)));
        assert_eq!(q.pop().unwrap().stamp, 12);
    }
    #[test]
    fn rate_pressure_has_a_floor_and_recovers_without_throughput_gate() {
        let now = Instant::now();
        let mut r = Rate::new(30_000_000, now);
        r.pressure(now + Duration::from_secs(1));
        assert_eq!(r.target(), 30_000_000);
        r.report(now + Duration::from_secs(2), 5, 10);
        r.report(now + Duration::from_secs(3), 5, 10);
        r.pressure(now + Duration::from_secs(4));
        assert!(r.target() < 30_000_000);
        // Force down to the floor, then recover with low-payload latency-only reports.
        for n in 0..20 {
            r.pressure(now + Duration::from_secs(10 + n));
        }
        assert_eq!(r.target(), FLOOR);
        for n in 0..120 {
            r.report(
                now + Duration::from_secs(40 + n / 2),
                5,
                18,
            );
            if r.target() == 30_000_000 {
                break;
            }
        }
        assert_eq!(r.target(), 30_000_000, "must recover to ceiling on healthy delay");
    }

    #[test]
    fn idle_and_unsampled_windows_keep_healthy_progress() {
        let now = Instant::now();
        let mut r = Rate::new(30_000_000, now);
        r.report(now + Duration::from_secs(1), 6, 15);
        r.report(now + Duration::from_secs(2), 6, 15);
        r.pressure(now + Duration::from_secs(4));
        let low = r.target();
        assert!(low < 30_000_000);
        r.report(now + Duration::from_secs(6), 6, 16); // healthy #1
        for n in 0..5 {
            r.report(now + Duration::from_secs(8 + n), 6, -1); // idle window, latency=-1
        }
        r.report(now + Duration::from_secs(15), 6, 16); // healthy #2 -> step up
        assert!(r.target() > low);
    }

    #[test]
    fn rtt_baseline_drifts_up_for_route_changes_and_backpressure_never_cuts_rate() {
        let now = Instant::now();
        let mut r = Rate::new(30_000_000, now);
        for n in 0..2 {
            r.report(now + Duration::from_secs(1 + n), 5, 15);
        }
        // Route RTT moves from 5 ms to 35 ms (+30 ms extra would otherwise
        // block `extra < 30` forever once baseline rises by 1 ms per report).
        for n in 0..40 {
            r.report(now + Duration::from_secs(5 + n * 2), 35, 45);
        }
        let target = r.target();
        assert_eq!(target, 30_000_000);
        // Large backlog engages capture hold-off but never changes target.
        assert!(r.congested(true, 600 * 1024));
        assert!(!r.congested(true, 64 * 1024));
        assert!(!r.congested(false, 0));
        assert_eq!(r.target(), target);
    }

    // Deterministic 100 ms-step link plant: queueing delay feeds report(),
    // backpressure gates capture, and target_bps shapes offered load. Runs in
    // microseconds with no real timers.
    struct SimRow {
        t: u32,
        target: i32,
        peak_queue: f64,
    }
    fn simulate_link(
        seconds: u32,
        link_bps: impl Fn(u32) -> f64,
        demand_bps: impl Fn(u32) -> f64,
    ) -> Vec<SimRow> {
        let now = Instant::now();
        let mut r = Rate::new(30_000_000, now);
        let mut queue = 0.0f64;
        let (mut rtt_sum, mut lat_sum) = (0.0f64, 0.0f64);
        let mut peak = 0.0f64;
        let mut rows = Vec::new();
        for step in 0..seconds * 10 {
            let t = step / 10;
            let link = link_bps(t);
            let target = r.target() as f64;
            let busy = r.congested(true, queue as usize);
            if !busy {
                queue += demand_bps(t).min(target) * 0.1 / 8.0;
            }
            let capacity = link * 0.1 / 8.0;
            queue = (queue - capacity).max(0.0);
            peak = peak.max(queue);
            let sojourn_ms = queue / (link / 8.0) * 1000.0;
            rtt_sum += 6.0 + sojourn_ms;
            lat_sum += 20.0 + sojourn_ms;
            if step % 10 == 9 {
                let stamp = now + Duration::from_millis((step + 1) as u64 * 100);
                r.report(stamp, (rtt_sum / 10.0).round() as i32, (lat_sum / 10.0).round() as i32);
                rtt_sum = 0.0;
                lat_sum = 0.0;
                rows.push(SimRow {
                    t,
                    target: r.target(),
                    peak_queue: peak,
                });
                peak = 0.0;
            }
        }
        rows
    }

    #[test]
    fn recovers_from_2m_floor_when_content_bitrate_is_low() {
        let rows = simulate_link(
            70,
            |t| if t < 12 { 1_500_000.0 } else { 15_000_000.0 },
            |t| if t < 12 { 4_000_000.0 } else { 1_200_000.0 },
        );
        // Real congestion on the narrow 1.5 Mbps pipe drives target to the floor.
        assert_eq!(rows[10].target, FLOOR);
        // After link recovery, 1.2 Mbps desktop content never reaches 25% of
        // target, yet delay-based health must climb all the way to 30 Mbps.
        assert_eq!(rows.last().map(|r| r.target), Some(30_000_000));
    }

    #[test]
    fn narrow_congested_link_stays_off_floor_with_bounded_queue() {
        let rows = simulate_link(
            80,
            |t| if t < 35 { 10_000_000.0 } else { 40_000_000.0 },
            |_| 25_000_000.0,
        );
        let steady: Vec<&SimRow> = rows.iter().filter(|r| (20..35).contains(&r.t)).collect();
        let avg_target: i32 =
            steady.iter().map(|r| r.target).sum::<i32>() / steady.len() as i32;
        let min_target = steady.iter().map(|r| r.target).min().unwrap();
        let max_queue = steady.iter().map(|r| r.peak_queue).fold(0.0f64, f64::max);
        assert!(
            (4_000_000..=14_000_000).contains(&avg_target),
            "avg target {avg_target} should sit near 10 Mbps capacity"
        );
        assert!(min_target >= 3_000_000, "should not ratchet down to floor: {min_target}");
        assert!(max_queue < 700_000.0, "backpressure must bound queue: {max_queue}");
        // Bandwidth upgrade restores full rate without getting stuck.
        assert_eq!(rows[50].target, 30_000_000);
    }
}
impl RenderQueue {
    pub(super) fn new(ch: Arc<Channel>) -> Arc<Self> {
        Arc::new(Self {
            inner: Mutex::default(),
            wake: Condvar::new(),
            ch,
        })
    }
    pub(super) fn set_mode(&self,mode:u8){self.inner.lock().unwrap().mode=mode;}
    pub(super) fn send(&self, frame: RenderFrame) -> Result<(), ()> {
        let mut g = self.inner.lock().unwrap();
        if g.closed {
            return Err(());
        }
        if g.push(Instant::now(), frame) {
            send_msg(&self.ch, C_KEYFRAME, &[]);
        }
        self.wake.notify_one();
        Ok(())
    }
    pub(super) fn reset(&self, request: bool) {
        let mut g = self.inner.lock().unwrap();
        g.reset();
        if request && g.request(Instant::now()) {
            send_msg(&self.ch, C_KEYFRAME, &[]);
        }
    }
    pub(super) fn discarded(&self) -> u32 {
        std::mem::take(&mut self.inner.lock().unwrap().discarded)
    }
    pub(super) fn recv_timeout(&self, wait: Duration) -> Result<RenderFrame, RecvTimeoutError> {
        let g = self.inner.lock().unwrap();
        let (mut g, _) = self
            .wake
            .wait_timeout_while(g, wait, |v| !v.closed && v.frames.is_empty())
            .unwrap();
        if g.closed {
            return Err(RecvTimeoutError::Disconnected);
        }
        let now = Instant::now();
        if g.too_old(now) {
            g.reset();
        }
        if g.need_idr && g.request(now) {
            send_msg(&self.ch, C_KEYFRAME, &[]);
        }
        g.frames
            .pop_front()
            .map(|(_, f)| f)
            .ok_or(RecvTimeoutError::Timeout)
    }
    pub(super) fn close(&self) {
        self.inner.lock().unwrap().closed = true;
        self.wake.notify_all();
    }
}
