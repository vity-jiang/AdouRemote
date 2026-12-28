//! macOS scheduling policy. Does not change the peer's wire format.
use std::time::{Duration, Instant};

// Give a verified mapping time to deliver a peer packet. Only shorten a
// completely silent first attempt. Keep the normal budget for slow signaling,
// one-way traffic, port changes and the remaining two rounds.
pub fn silent_first_round(
    first: bool,
    elapsed: Duration,
    mapped_for: Duration,
    sent: usize,
    received: bool,
) -> bool {
    first
        && !received
        && sent >= 12
        && elapsed >= Duration::from_millis(2400)
        && mapped_for >= Duration::from_millis(1600)
}

// Avoid sending an entire high-resolution key frame as a few very large
// bursts. Let the existing one-frame sender overlap the paced send with VT.
pub fn pacing(bytes: usize, span: Duration) -> Option<(Duration, Duration)> {
    if span < Duration::from_millis(3) {
        return None;
    }
    let min_us = (bytes / 10).min(32_000) as u64;
    Some((
        span.max(Duration::from_micros(min_us)),
        Duration::from_micros(1500),
    ))
}

pub fn backlog_limit(bps: i32) -> usize {
    // Gate new captures, never discard an already encoded reference.
    ((bps.max(0) as usize * 60) / 8000).clamp(96 * 1024, 320 * 1024)
}

// An isolated key-frame request can be a screen switch. Apply extra pressure
// only when a repeat coincides with actual QUIC loss or a video backlog.
#[derive(Default)]
pub struct Delivery {
    last_request: Option<(Instant, u64)>,
}
impl Delivery {
    pub fn congested(&mut self, now: Instant, lost: u64, backlog: usize) -> bool {
        let Some((last, previous)) = self.last_request.replace((now, lost)) else {
            return false;
        };
        now.duration_since(last) <= Duration::from_millis(1800)
            && (lost > previous || backlog >= 96 * 1024)
    }
}

pub fn host_stats(fps100: i32, rtt: i32, latency: i32, kbps: i32, frames: i32) -> String {
    let activity = if frames > 0 {
        format!("{} FPS", (fps100 + 50) / 100)
    } else if kbps == 0 {
        "无新画面".to_string()
    } else {
        "等待解码".to_string()
    };
    let ms = |v| {
        if v < 0 {
            "—".to_owned()
        } else {
            format!("{v} ms")
        }
    };
    format!(
        "{activity}  ·  画面延迟 {}  ·  控制往返 {}",
        ms(latency),
        ms(rtt)
    )
}

pub fn viewer_stats(stats: &str) -> String {
    // Separate the two measurements even when the video sample is absent.
    let mut fields: Vec<_> = stats.split("    ").map(str::to_string).collect();
    if fields.len() < 4 {
        return stats.into();
    }
    if fields[1] == "0 FPS" {
        fields[1] = if fields.last().is_some_and(|s| s == "0 kbps") {
            "无新画面".into()
        } else {
            "等待解码".into()
        };
    }
    if fields[2].starts_with("延迟 ") {
        fields[2].insert_str(0, "画面");
    } else {
        fields.insert(2, "画面延迟 —".into());
    }
    fields.join("  ·  ")
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn retry_only_verified_and_silent() {
        let t = Duration::from_millis;
        assert!(silent_first_round(true, t(2400), t(1600), 12, false));
        assert!(!silent_first_round(true, t(2399), t(1900), 12, false));
        assert!(!silent_first_round(true, t(4000), t(1599), 30, false));
        assert!(!silent_first_round(true, t(5000), t(4800), 12, true));
        assert!(!silent_first_round(false, t(5000), t(4800), 12, false));
        assert!(!silent_first_round(true, t(5000), t(4800), 0, false));
    }
    #[test]
    fn no_extra_delay_for_small_frames_and_bounded_idr() {
        assert!(pacing(1200, Duration::ZERO).is_none());
        let (span, tick) = pacing(600_000, Duration::from_millis(20)).unwrap();
        assert_eq!(span, Duration::from_millis(32));
        assert!(tick < Duration::from_millis(4));
        assert_eq!(backlog_limit(30_000_000), 225_000);
        assert_eq!(backlog_limit(2_000_000), 96 * 1024);
    }
    #[test]
    fn sustained_loss_only() {
        let mut d = Delivery::default();
        let t = Instant::now();
        assert!(!d.congested(t, 1, 0));
        assert!(!d.congested(t + Duration::from_millis(500), 1, 0));
        assert!(d.congested(t + Duration::from_secs(1), 2, 0));
        assert!(!d.congested(t + Duration::from_secs(4), 4, 0));
    }
    #[test]
    fn idle_is_not_zero_latency() {
        assert_eq!(
            host_stats(0, 12, -1, 0, 0),
            "无新画面  ·  画面延迟 —  ·  控制往返 12 ms"
        );
        assert!(host_stats(0, 12, -1, 230, 0).contains("等待解码"));
        assert!(host_stats(5997, 14, 39, 900, 60).contains("60 FPS  ·  画面延迟 39 ms"));
        let idle = viewer_stats("视频P2P    0 FPS    键鼠P2P往返 12 ms    0 kbps");
        assert!(idle.contains("无新画面  ·  画面延迟 —  ·  键鼠P2P往返 12 ms"));
        let active =
            viewer_stats("视频P2P    39 FPS    延迟 43 ms    键鼠P2P往返 12 ms    695 kbps");
        assert!(active.contains("画面延迟 43 ms  ·  键鼠P2P往返 12 ms"));
    }
}
