//! Wallpaper only. No access to the decoded video or capture surfaces.
//! Fixed-size BGRA avoids invoking file decoders on peer-controlled input.
use super::*;
pub const SIZE: usize = 640 * 360 * 4;
const CHUNK: usize = 15360;

fn legacy(name: &str, extension: &str) -> bool {
    let Some(pair) = name
        .strip_prefix("desktop-")
        .and_then(|s| s.strip_suffix(extension))
    else {
        return false;
    };
    let Some((owner, peer)) = pair.split_once('-') else {
        return false;
    };
    [owner, peer]
        .iter()
        .all(|s| s.len() == 64 && s.bytes().all(|c| c.is_ascii_hexdigit()))
}
pub fn purge_legacy() {
    let dir = identity::app_home();
    if fs::symlink_metadata(&dir).map_or(true, |m| !m.is_dir()) {
        return;
    }
    let Ok(entries) = fs::read_dir(&dir) else {
        return;
    };
    let ext = if cfg!(windows) { ".bin" } else { ".jpg" };
    for entry in entries.flatten() {
        if entry.file_type().is_ok_and(|t| t.is_file())
            && entry.file_name().to_str().is_some_and(|n| legacy(n, ext))
        {
            let _ = fs::remove_file(entry.path());
        }
    }
}
pub fn offer(ch: Arc<Channel>, stop: Arc<AtomicBool>, primary: bool) {
    if !primary {
        return;
    }
    thread::spawn(move || {
        if stop.load(Ordering::Acquire) || ch.is_closed() {
            return;
        }
        let mut bg = vec![0u8; SIZE];
        #[cfg(not(target_os = "android"))]
        let ok = unsafe {
            extern "C" {
                fn AdWallpaper(out: *mut u8) -> i32;
            }
            AdWallpaper(bg.as_mut_ptr()) == 1
        };
        #[cfg(target_os = "android")]
        let ok = crate::bytes(24, 0, bg.as_mut_ptr(), SIZE) == 1;
        if !ok {
            #[cfg(windows)]
            identity::log_event("wallpaper.offer", "unavailable");
            return;
        }
        // Limit burst size on the control stream. A dropped session never commits a partial image.
        for (i, chunk) in bg.chunks(CHUNK).enumerate() {
            if stop.load(Ordering::Acquire) || ch.is_closed() {
                return;
            }
            let mut packet = Vec::with_capacity(CHUNK + 1);
            packet.push(i as u8);
            packet.extend_from_slice(chunk);
            send_msg(&ch, H_WALLPAPER, &packet);
            thread::sleep(Duration::from_millis(24));
        }
        #[cfg(windows)]
        identity::log_event("wallpaper.offer", "sent");
    });
}
#[derive(Default)]
pub struct Receiver {
    pixels: Vec<u8>,
    finished: bool,
}
impl Receiver {
    pub fn accept(&mut self, b: &[u8]) -> Option<Vec<u8>> {
        if self.finished {
            return None;
        }
        if b.len() != CHUNK + 1 || usize::from(b[0]) * CHUNK != self.pixels.len() {
            self.finished = true;
            return None;
        }
        self.pixels.extend_from_slice(&b[1..]);
        if self.pixels.len() != SIZE {
            return None;
        }
        self.finished = true;
        Some(std::mem::take(&mut self.pixels))
    }
}
pub fn store(owner: &str, key: &str, pixels: Vec<u8>) {
    if pixels.len() != SIZE || key.len() != 64 || !key.bytes().all(|c| c.is_ascii_hexdigit()) {
        return;
    }
    let file = peers::wallpaper_path(owner, key);
    #[cfg(windows)]
    let id = identity::device_code(key);
    thread::spawn(move || {
        if write_cache(&file, &pixels).is_err() {
            #[cfg(windows)]
            identity::log_event("wallpaper.cache", "failed");
            return;
        }
        #[cfg(windows)]
        {
            identity::log_event("wallpaper.cache", "saved");
            // The view may have closed while the worker was encrypting the file.
            post(UiEvent::WallpaperSaved(id));
        }
    });
}
fn write_cache(file: &std::path::Path, pixels: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    #[cfg(windows)]
    let pixels = win::dpapi_protect(pixels).ok_or_else(|| std::io::Error::other("DPAPI"))?;
    let tmp = file.with_extension(format!("{}.tmp", rand::random::<u64>()));
    let mut opts = fs::OpenOptions::new();
    opts.create_new(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut f = opts.open(&tmp)?;
    let result = f.write_all(&pixels);
    drop(f);
    let result = result.and_then(|_| fs::rename(&tmp, file));
    if result.is_err() {
        let _ = fs::remove_file(tmp);
    }
    result
}
#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(windows)]
    #[test]
    #[ignore = "requires a configured Windows wallpaper"]
    fn windows_background_decodes() {
        extern "C" {
            fn AdWallpaper(out: *mut u8) -> i32;
        }
        let mut data = vec![0; SIZE];
        assert_eq!(unsafe { AdWallpaper(data.as_mut_ptr()) }, 1);
        assert!(data.chunks_exact(4).any(|p| p[..3] != data[..3]));

        // Two temporary identities over in-memory TLS. No desktop capture,
        // external traffic or persisted copy of the user's wallpaper.
        let host = Identity::ephemeral().unwrap();
        let viewer = Identity::ephemeral().unwrap();
        let tls_id = |i: &Identity| TlsIdentity {
            cert: i.cert_der.clone(),
            key: i.key_der.clone(),
        };
        let (client, server) =
            Channel::ui_pair(tls_id(&host), tls_id(&viewer), PinMode::Exact(host.digest));
        let server = Arc::new(server);
        let stop = Arc::new(AtomicBool::new(false));
        offer(server.clone(), stop.clone(), false);
        assert_eq!(
            client
                .read_exact_timeout(1, Some(Duration::from_millis(100)))
                .unwrap_err()
                .kind(),
            std::io::ErrorKind::TimedOut
        );
        offer(server.clone(), stop, true);
        let mut receiver = Receiver::default();
        for index in 0..SIZE / CHUNK {
            let packet = client
                .read_exact_timeout(8 + CHUNK + 1, Some(Duration::from_secs(5)))
                .unwrap();
            assert_eq!(&packet[..4], &H_WALLPAPER.to_le_bytes());
            assert_eq!(&packet[4..8], &((CHUNK + 1) as u32).to_le_bytes());
            let arrived = receiver.accept(&packet[8..]);
            if index + 1 == SIZE / CHUNK {
                assert!(arrived.as_deref() == Some(data.as_slice()));
            } else {
                assert!(arrived.is_none());
            }
        }
        client.close();
    }
    #[test]
    fn only_legacy_frame_cache_matches() {
        let key = "a".repeat(64);
        for ext in [".jpg", ".bin"] {
            let name = format!("desktop-{key}-{key}{ext}");
            assert!(legacy(&name, ext));
            for other in [
                format!("{name}.bak"),
                format!("desktop-foo-{key}{ext}"),
                format!("wallpaper-{key}-{key}{ext}"),
                format!("desktop-{key}-{key}.tsv"),
            ] {
                assert!(!legacy(&other, ext));
            }
        }
    }
    #[test]
    fn requires_exactly_one_complete_ordered_wallpaper() {
        let mut r = Receiver::default();
        let mut data = vec![42u8; CHUNK + 1];
        for i in 0..SIZE / CHUNK {
            data[0] = i as u8;
            let pixels = r.accept(&data);
            if i + 1 == SIZE / CHUNK {
                assert_eq!(pixels.unwrap(), vec![42; SIZE]);
            } else {
                assert!(pixels.is_none())
            }
        }
        data[0] = 0;
        assert!(r.accept(&data).is_none() && r.pixels.is_empty());
        let mut bad = Receiver::default();
        bad.accept(&data);
        bad.accept(&data);
        assert!(bad.finished && bad.pixels.len() == CHUNK);
        assert!(Receiver::default().accept(&[]).is_none());
    }
}

/// Local illustration for missing or restricted backgrounds, never a display capture.
pub fn placeholder() -> &'static [u8] {
    static BG: std::sync::OnceLock<Vec<u8>> = std::sync::OnceLock::new();
    BG.get_or_init(|| {
        let mut out = Vec::with_capacity(SIZE);
        for y in 0..360 {
            for x in 0..640 {
                let u = x as f32 / 640.;
                let v = y as f32 / 360.;
                let k = (v * 2.1).min(1.);
                let mut rgb = [
                    (255. - k * 78.) as u8,
                    (221. - k * 49.) as u8,
                    (178. + k * 50.) as u8,
                ];
                for (i, c) in [
                    [125, 158, 202],
                    [76, 132, 189],
                    [47, 98, 163],
                    [27, 75, 136],
                    [20, 59, 117],
                ]
                .into_iter()
                .enumerate()
                {
                    let n = i as f32;
                    let h = 0.38
                        + n * 0.099
                        + 0.076 * (u * 5. + n * 2.8).sin()
                        + 0.027 * (u * 17. + n * 3.7).sin()
                        + 0.005 * (u * 92. + n).cos();
                    if v > h {
                        rgb = c;
                    }
                }
                out.extend_from_slice(&[rgb[2], rgb[1], rgb[0], 255]);
            }
        }
        out
    })
}
