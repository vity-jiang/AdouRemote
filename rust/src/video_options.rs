//! Optional Windows video negotiation. Quality remains the first byte.
// An old host ignores the following framed message. An old viewer never
// sends it and receives exactly the original H_INFO and H.264 stream.
use super::*;
const OFFER: u32 = 21;
const REQUEST: u32 = 21;
const REPLY: u32 = 22;
const FILE: &str = "video-v1";
pub const DEFAULT: [u8; 4] = [0, 60, 0, 0]; // codec, FPS, HDR, size
static SETTINGS: std::sync::LazyLock<Mutex<[u8; 4]>> = std::sync::LazyLock::new(|| {
    Mutex::new(
        fs::read(identity::app_home().join(FILE))
            .ok()
            .and_then(|v| v.try_into().ok())
            .filter(valid)
            .unwrap_or(DEFAULT),
    )
});
pub const CODECS: [&str; 4] = ["H.264", "H.265", "AV1", "自动"];
pub const RATES: [u8; 4] = [30, 60, 90, 120];
pub const HDR: [&str; 3] = ["关闭", "自动", "优先开启"];
pub const SIZES: [&str; 5] = ["原生", "720p", "1080p", "1440p", "4K"];
fn valid(v: &[u8; 4]) -> bool {
    v[0] < 4 && RATES.contains(&v[1]) && v[2] < 3 && v[3] < 5 && (v[0] != 0 || v[2] == 0)
}
pub fn get() -> [u8; 4] {
    *SETTINGS.lock().unwrap()
}
pub fn set(mut v: [u8; 4]) -> std::io::Result<()> {
    if v[2] != 0 && v[0] == 0 {
        v[0] = 3;
    }
    if !valid(&v) {
        return Err(std::io::ErrorKind::InvalidInput.into());
    }
    let mut guard = SETTINGS.lock().unwrap();
    *guard = v;
    // Native UI tests exercise the real controls without persisting test choices.
    if cfg!(test) {
        return Ok(());
    }
    let dir = identity::app_home();
    fs::create_dir_all(&dir)?;
    let tmp = dir.join(format!("{FILE}.{}.tmp", std::process::id()));
    fs::write(&tmp, v)?;
    fs::rename(tmp, dir.join(FILE))
}
pub fn quality() -> Quality {
    match get()[3] {
        1 => Quality::Smooth,
        2 => Quality::Ultra,
        _ => Quality::Uhd4k,
    }
}
pub fn label(mode: u8) -> String {
    format!(
        "{} · {}",
        CODECS[(mode & 3) as usize],
        if mode & 4 != 0 { "HDR10" } else { "SDR" }
    )
}
fn modes([codec, _, hdr, _]: [u8; 4]) -> Vec<u8> {
    let base: &[u8] = match codec {
        1 => &[1],
        2 => &[2, 1],
        3 => &[2, 1],
        _ => &[],
    };
    let mut list = Vec::new();
    // Automatic HDR keeps the preferred codec first. HDR priority tries
    // every allowed ten-bit codec before considering SDR.
    if hdr == 1 {
        for &m in base {
            list.extend([m | 4, m]);
        }
        list.push(0);
        return list;
    }
    if hdr != 0 {
        list.extend(base.iter().map(|m| m | 4));
    }
    list.extend_from_slice(base);
    list.push(0);
    list
}
fn request(quality: Quality, v: [u8; 4]) -> Vec<u8> {
    let mut bytes = vec![quality as u8];
    if v != DEFAULT {
        bytes.extend(REQUEST.to_le_bytes());
        bytes.extend(8u32.to_le_bytes());
        bytes.extend(b"VID1");
        bytes.extend(v);
    }
    bytes
}
fn parse_request(b: &[u8]) -> Option<[u8; 4]> {
    if b.len() != 16
        || b[..4] != REQUEST.to_le_bytes()
        || b[4..8] != 8u32.to_le_bytes()
        || &b[8..12] != b"VID1"
    {
        return None;
    }
    let v = b[12..].try_into().ok()?;
    valid(&v).then_some(v)
}
pub fn host_request(ch: &Channel) -> Result<[u8; 4], String> {
    // The request is coalesced with quality. Never block legacy viewers;
    // if the optional message arrives late the normal loop skips it.
    if !ch.starts_with_byte(REQUEST as u8) {
        return Ok(DEFAULT);
    }
    let b = ch
        .read_exact_timeout(16, Some(Duration::from_secs(3)))
        .map_err(|_| "画面设置接收超时")?;
    parse_request(&b).ok_or_else(|| "无效画面设置".into())
}
fn params_bytes(p: [i32; 4]) -> Vec<u8> {
    p.into_iter().flat_map(i32::to_le_bytes).collect()
}
fn offer(ch: &Channel, p: [i32; 4], mode: u8, packet: &[u8]) -> Result<bool, String> {
    let mut data = params_bytes(p);
    data.push(mode);
    data.extend(packet);
    send_msg(ch, OFFER, &data);
    let reply = ch
        .read_exact_timeout(9, Some(Duration::from_secs(10)))
        .map_err(|_| "视频协商超时")?;
    if reply[..4] != REPLY.to_le_bytes() || reply[4..8] != 1u32.to_le_bytes() || reply[8] > 1 {
        return Err("无效视频确认".into());
    }
    Ok(reply[8] == 1)
}
pub fn host(
    ch: &Channel,
    plan: &screens::Plan,
    v: [u8; 4],
    bits: i32,
    stop: &AtomicBool,
) -> Result<(Media, u8), String> {
    if v == DEFAULT {
        let hz = if plan.items.len() > 1 { 30 } else { 60 };
        return Media::start_displays(plan, hz, bits).map(|m| (m, 0));
    }
    let monitor = plan.items[0].id;
    let hz = if plan.items.len() > 1 {
        30
    } else if v[1] > 60 {
        (v[1] as i32).min(Media::display_rate(monitor).max(60))
    } else {
        v[1] as i32
    };
    let mut choices = modes(v);
    if plan.items.len() != 1 {
        choices.retain(|m| *m < 4);
    }
    for rate in [hz, 60] {
        if rate == 60 && hz == 30 {
            break;
        }
        let target = if rate > 60 {
            (bits as i64 * rate as i64 / 60).min(50_000_000) as i32
        } else {
            bits
        };
        let p = [plan.w, plan.h, rate, target];
        for &mode in &choices {
            if stop.load(Ordering::Acquire) || ch.is_closed() {
                return Err("已断开".into());
            }
            if mode == 0 && rate <= 60 {
                return Media::start_displays(plan, rate, target).map(|m| (m, 0));
            }
            let mut packet = Vec::new();
            if let Err(e) = Media::probe(monitor, p, mode, &mut packet, true) {
                identity::log_event("video.encoder.skip", &format!("mode={mode} fps={rate} {e}"));
                continue;
            }
            let Ok(media) = Media::start_mode(plan, rate, target, mode) else {
                continue;
            };
            if offer(ch, p, mode, &packet)? {
                return Ok((media, mode));
            }
        }
    }
    Err("无法启用视频编码".into())
}
pub fn viewer(ch: &Channel, q: Quality) -> Result<(u32, Vec<u8>, u8), String> {
    receive(ch, q, get())
}
fn receive(ch: &Channel, q: Quality, v: [u8; 4]) -> Result<(u32, Vec<u8>, u8), String> {
    ch.send(&request(q, v));
    let mut selected: Option<(Vec<u8>, u8)> = None;
    let mut attempts = 0;
    loop {
        let (kind, info) = tls::recv_msg(ch).map_err(|e| e.to_string())?;
        if kind != OFFER {
            if let Some((params, mode)) = selected {
                if !info.starts_with(&params) {
                    return Err("协商参数已改变".into());
                }
                return Ok((kind, info, mode));
            }
            return Ok((kind, info, 0));
        }
        attempts += 1;
        if selected.is_some()
            || attempts > 10
            || v == DEFAULT
            || !(18..=262161).contains(&info.len())
        {
            return Err("无效视频协商".into());
        }
        let p: [i32; 4] =
            std::array::from_fn(|i| i32::from_le_bytes(info[i * 4..i * 4 + 4].try_into().unwrap()));
        let [w, h, hz, bits] = p;
        let mode = info[16];
        if !(160..=3840).contains(&w)
            || !(90..=2160).contains(&h)
            || w % 2 != 0
            || h % 2 != 0
            || !(24..=i32::from(v[1])).contains(&hz)
            || !(200000..=50000000).contains(&bits)
            || !modes(v).contains(&mode)
        {
            return Err("视频探测参数无效".into());
        }
        let ok = match Media::probe(0, p, mode, &mut info[17..].to_vec(), false) {
            Ok(()) => true,
            Err(e) => {
                identity::log_event("video.decoder.skip", &format!("mode={mode} fps={hz} {e}"));
                false
            }
        };
        send_msg(ch, REPLY, &[ok as u8]);
        if ok {
            selected = Some((params_bytes(p), mode));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn request_and_legacy_fallback() {
        for quic in [false, true] {
            let (host, viewer) = if quic {
                let (a, b, _) = udp_path::tests::quic_pair();
                (a, b.channel.clone())
            } else {
                let (a, b, _, _) = udp_path::tests::signaling_pair();
                (Arc::new(a), Arc::new(b))
            };
            for settings in [DEFAULT, [3, 120, 2, 0], [1, 90, 0, 2]] {
                let ch = viewer.clone();
                let task = thread::spawn(move || receive(&ch, Quality::Ultra, settings));
                assert_eq!(host.read_u8().unwrap(), Quality::Ultra as u8);
                if settings[1] == 90 {
                    // Emulate an old host that ignores the new framed request.
                    let (kind, payload) = tls::recv_msg(&host).unwrap();
                    assert_eq!(kind, REQUEST);
                    assert_eq!(payload.len(), 8);
                } else {
                    assert_eq!(host_request(&host).unwrap(), settings);
                }
                let info = params_bytes([1920, 1080, 60, 14_000_000]);
                send_msg(&host, H_INFO, &info);
                assert_eq!(task.join().unwrap().unwrap(), (H_INFO, info, 0));
            }
        }
    }
    #[test]
    #[ignore = "Uses hardware codecs with synthetic frames over local TLS only"]
    fn gpu_negotiation() {
        let (host, viewer, _, _) = udp_path::tests::signaling_pair();
        let v = [3, 120, 0, 0];
        let worker = thread::spawn(move || receive(&viewer, Quality::Uhd4k, v));
        assert_eq!(host.read_u8().unwrap(), 4);
        assert_eq!(host_request(&host).unwrap(), v);
        let p = [1920, 1080, 120, 30_000_000];
        let mut data = Vec::new();
        let mut chosen = None;
        for mode in [2, 1, 0] {
            if Media::probe(0, p, mode, &mut data, true).is_ok()
                && offer(&host, p, mode, &data).unwrap()
            {
                chosen = Some(mode);
                break;
            }
        }
        let info = params_bytes(p);
        send_msg(&host, H_INFO, &info);
        let mode = chosen.expect("No working hardware codec");
        eprintln!("Negotiated {}", label(mode));
        assert_eq!(worker.join().unwrap().unwrap(), (H_INFO, info, mode));
    }
    #[test]
    fn legacy_and_wire_settings() {
        assert_eq!(request(Quality::Uhd4k, DEFAULT), [4]);
        for hz in RATES {
            for codec in 0..4 {
                let v = [codec, hz, 0, 2];
                let b = request(Quality::Ultra, v);
                assert_eq!(parse_request(&b[1..]), Some(v));
                assert_eq!(parse_request(&b[..14]), None);
            }
        }
        assert!(!valid(&[0, 120, 1, 0]));
        assert!(!valid(&[1, 121, 0, 0]));
        assert_eq!(modes([3, 120, 1, 0]), [6, 2, 5, 1, 0]);
        assert_eq!(modes([3, 120, 2, 0]), [6, 5, 2, 1, 0]);
        assert_eq!(modes([1, 90, 0, 0]), [1, 0]);
    }
}
