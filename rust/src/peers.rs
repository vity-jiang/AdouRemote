//! Peer identity comes exclusively from the mutually authenticated channel.
use super::*;
use screens::Screen;
use std::sync::{LazyLock, Weak};
const REQUEST: &[u8; 8] = b"REQUEST1";
#[cfg(target_os = "android")]
static WATCH_ONLY: AtomicBool = AtomicBool::new(false);
#[cfg(target_os = "android")]
pub fn downgrade(owner: &str) -> bool {
    let _lock = FILES.lock().unwrap();
    WATCH_ONLY.store(true, Ordering::Release);
    let Some(key) = active() else { return false };
    let p = path(owner, true);
    let mut rows = read(&p);
    if let Some((_, value)) = rows.iter_mut().find(|(k, _)| k == &key) {
        value.replace_range(..1, "1");
        return write(&p, &rows).is_ok();
    }
    true
}
static FILES: Mutex<()> = Mutex::new(());
static ACTIVE: Mutex<Option<Weak<Channel>>> = Mutex::new(None);
static STATUS: LazyLock<Mutex<HashMap<String, (Instant, &'static str)>>> =
    LazyLock::new(Default::default);
fn valid(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit())
}
fn path(owner: &str, inbound: bool) -> PathBuf {
    identity::app_home().join(format!(
        "{}-{owner}.tsv",
        if inbound { "bindings" } else { "history" }
    ))
}
fn read(p: &PathBuf) -> Vec<(String, String)> {
    fs::read_to_string(p)
        .unwrap_or_default()
        .lines()
        .filter_map(|line| {
            let (key, value) = line.split_once('\t')?;
            (valid(key) && matches!(value.split(':').next(), Some("1" | "2")))
                .then(|| (key.to_owned(), value.to_owned()))
        })
        .collect()
}
fn write(p: &PathBuf, rows: &[(String, String)]) -> std::io::Result<()> {
    fs::create_dir_all(p.parent().unwrap())?;
    let tmp = p.with_extension(format!("{}.tmp", std::process::id()));
    fs::write(
        &tmp,
        rows.iter()
            .map(|(k, v)| format!("{k}\t{v}\n"))
            .collect::<String>(),
    )?;
    fs::rename(tmp, p)
}
fn save(owner: &str, key: &str, value: String, inbound: bool) {
    let p = path(owner, inbound);
    let mut rows = read(&p);
    rows.retain(|(k, _)| {
        k != key && (inbound || identity::device_code(k) != identity::device_code(key))
    });
    rows.insert(0, (key.to_owned(), value));
    if write(&p, &rows).is_err() {
        identity::log_event("devices.save", "failed");
    }
}
pub fn save_meta(owner: &str, key: &str, platform: &str, w: i32, h: i32) {
    if !valid(key) {
        return;
    }
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    let _ = fs::write(
        wallpaper_path(owner, key).with_extension("info"),
        format!("{platform} · {w} × {h}\n{now}"),
    );
}
pub fn metadata(owner: &str, id: &str) -> (String, String) {
    let raw = known(owner, id)
        .and_then(|k| fs::read_to_string(wallpaper_path(owner, &k).with_extension("info")).ok())
        .unwrap_or_default();
    let Some((device, stamp)) = raw.split_once('\n') else {
        return (String::new(), String::new());
    };
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    let mins = now.saturating_sub(stamp.parse().unwrap_or_default()) / 60;
    let when = match mins {
        0 => "刚刚".into(),
        1..=59 => format!("{mins} 分钟前"),
        60..=1439 => format!("{} 小时前", mins / 60),
        _ => format!("{} 天前", mins / 1440),
    };
    (device.to_string(), when)
}
pub fn wallpaper_path(owner: &str, key: &str) -> PathBuf {
    identity::app_home().join(format!("wallpaper-{owner}-{key}.bgra"))
}
pub fn grant_for(owner: &str, id: &str) -> u8 {
    read(&path(owner, false))
        .into_iter()
        .find(|(k, _)| identity::device_code(k) == id)
        .map_or(0, |(_, v)| if v.starts_with('2') { 2 } else { 1 })
}
// Inbound-only peers must remain reachable for revocation, even without a viewing history.
pub fn recent(owner: &str) -> Vec<(String, String)> {
    let mut rows = list(owner, false);
    for (key, _) in list(owner, true) {
        if !rows.iter().any(|(k, _)| *k == key) {
            let id = identity::device_code(&key);
            rows.push((key, format!("{} · {}", id, status(&id))));
        }
    }
    rows
}
#[cfg(windows)]
pub fn preview(owner: &str, id: &str) -> Option<Vec<u8>> {
    let path = wallpaper_path(owner, &known(owner, id)?);
    if fs::metadata(&path).ok()?.len() > 1_000_000 {
        return None;
    }
    let data = win::dpapi_unprotect(&fs::read(path).ok()?)?;
    (data.len() == wallpaper::SIZE).then_some(data)
}
pub fn remember(owner: &str, ch: &Channel, grant: u8) {
    let _lock = FILES.lock().unwrap();
    let key = ch.matched_peer();
    if valid(key) {
        save(owner, key, grant.to_string(), false);
    }
}
pub fn known(owner: &str, id: &str) -> Option<String> {
    read(&path(owner, false))
        .into_iter()
        .find(|(k, _)| identity::device_code(k) == id)
        .map(|x| x.0)
}
pub fn list(owner: &str, inbound: bool) -> Vec<(String, String)> {
    read(&path(owner, inbound))
        .into_iter()
        .map(|(key, value)| {
            let id = identity::device_code(&key);
            let label = if inbound {
                format!(
                    "{} · {} · {}",
                    id,
                    if value.starts_with('2') {
                        "允许控制"
                    } else {
                        "仅查看"
                    },
                    &key[14..22]
                )
            } else {
                format!("{} · {}", id, status(&id))
            };
            (key, label)
        })
        .collect()
}
pub fn active() -> Option<String> {
    ACTIVE
        .lock()
        .unwrap()
        .as_ref()?
        .upgrade()
        .map(|ch| ch.matched_peer().to_string())
}
pub fn revoke(owner: &str, key: &str) -> bool {
    let _lock = FILES.lock().unwrap();
    let mut active = ACTIVE.lock().unwrap();
    if let Some(ch) = active
        .as_ref()
        .and_then(Weak::upgrade)
        .filter(|c| c.matched_peer() == key)
    {
        active.take();
        ch.close();
    }
    let p = path(owner, true);
    let mut rows = read(&p);
    rows.retain(|(k, _)| k != key);
    write(&p, &rows).is_ok()
}
fn encode(grant: u8, displays: &[Screen]) -> String {
    let mut s = grant.to_string();
    for d in displays {
        s.push_str(&format!(":{}@{},{}x{}x{}", d.id, d.x, d.y, d.pw, d.ph));
    }
    s
}
fn restore(value: &str, all: &[Screen]) -> Option<(u8, Vec<Screen>)> {
    let mut parts = value.split(':');
    let grant = match parts.next()? {
        "1" => 1,
        "2" => 2,
        _ => return None,
    };
    let mut selected = vec![];
    for token in parts {
        let d = all.iter().find(|d| encode(grant, &[**d])[2..] == *token)?;
        if selected.contains(d) {
            return None;
        }
        selected.push(*d);
    }
    (!selected.is_empty()).then_some((grant, selected))
}
fn route(gate: &Gate, hello: &[u8], saved: Option<&str>, screens: &mut Vec<Screen>) -> Option<u8> {
    if hello == REQUEST {
        if let Some((grant, selected)) = saved.and_then(|s| restore(s, screens)) {
            *screens = selected;
            return Some(grant);
        }
        return Some(0);
    }
    if hello.len() == 8
        && hello.iter().all(u8::is_ascii_digit)
        && gate.consume(std::str::from_utf8(hello).ok()?)
    {
        screens.truncate(1);
        return Some(GRANT_CONTROL);
    }
    None
}
pub fn authorize(
    owner: &str,
    ch: &Arc<Channel>,
    gate: &Gate,
    hello: &[u8],
    origin: &str,
    displays: &mut Vec<Screen>,
) -> u8 {
    let key = ch.matched_peer();
    if !valid(key) {
        return 0;
    }
    let preset = {
        let _lock = FILES.lock().unwrap();
        let saved = read(&path(owner, true)).into_iter().find(|(k, _)| k == key);
        let Some(mode) = route(gate, hello, saved.as_ref().map(|x| x.1.as_str()), displays) else {
            return 0;
        };
        #[cfg(target_os = "android")]
        WATCH_ONLY.store(false, Ordering::Release);
        *ACTIVE.lock().unwrap() = Some(Arc::downgrade(ch));
        mode
    };
    let source = format!("{} · {}", identity::device_code(key), origin);
    if preset == 0 {
        return crate::ui::ask_grant(&source, key, displays);
    }
    #[cfg(windows)]
    {
        preset
    }
    #[cfg(target_os = "android")]
    {
        crate::ui::automatic(&source, preset, displays).min(preset)
    }
    #[cfg(target_os = "macos")]
    {
        unsafe { crate::MacAutomatic(preset) }.min(preset)
    }
}
pub fn commit(
    owner: &str,
    ch: &Arc<Channel>,
    grant: u8,
    displays: &[Screen],
) -> Result<(), String> {
    let _lock = FILES.lock().unwrap();
    if ch.is_closed()
        || !ACTIVE
            .lock()
            .unwrap()
            .as_ref()
            .is_some_and(|w| w.ptr_eq(&Arc::downgrade(ch)))
    {
        return Err("连接已撤销".into());
    }
    #[cfg(target_os = "android")]
    let grant = if WATCH_ONLY.load(Ordering::Acquire) {
        GRANT_WATCH
    } else {
        grant
    };
    save(owner, ch.matched_peer(), encode(grant, displays), true);
    Ok(())
}
pub fn hello(pin: &str) -> &[u8] {
    if pin.is_empty() {
        REQUEST
    } else {
        pin.as_bytes()
    }
}
pub fn status(id: &str) -> &'static str {
    STATUS
        .lock()
        .unwrap()
        .get(id)
        .filter(|(at, _)| at.elapsed() < Duration::from_secs(50))
        .map_or("未知", |x| x.1)
}
pub fn monitor(owner: Arc<Identity>, cfg: Option<RelayConfig>) {
    thread::spawn(move || {
        let tls = TlsIdentity {
            cert: owner.cert_der.clone(),
            key: owner.key_der.clone(),
        };
        loop {
            let rows = read(&path(&owner.digest, false));
            for batch in rows.chunks(128) {
                let keys: Vec<_> = batch.iter().map(|x| x.0.as_str()).collect();
                let remote = cfg.as_ref().and_then(|c| {
                    Channel::presence(c.addr, &tls, &c.fingerprint, c.use_websocket, &keys).ok()
                });
                let sock = UdpSocket::bind("0.0.0.0:0").ok();
                let mut probes = HashMap::new();
                if let Some(s) = sock.as_ref() {
                    let _ = s.set_broadcast(true);
                    let _ = s.set_read_timeout(Some(Duration::from_millis(100)));
                    for k in &keys {
                        let id = identity::device_code(k);
                        let mut pkt = format!("DESK-LAB-01 {id}").into_bytes();
                        pkt.extend_from_slice(&identity::random_bytes(16));
                        let _ = s.send_to(&pkt, "255.255.255.255:46371");
                        probes.insert(pkt, id);
                    }
                }
                let mut lan = std::collections::HashSet::new();
                if let Some(s) = sock {
                    let start = Instant::now();
                    let mut buf = [0; 128];
                    while start.elapsed() < Duration::from_millis(400) {
                        if let Ok((n, addr)) = s.recv_from(&mut buf) {
                            if addr.port() == 46371 && identity::is_private(addr.ip()) {
                                if let Some(id) = probes.get(&buf[..n]) {
                                    lan.insert(id.clone());
                                }
                            }
                        }
                    }
                }
                let mut map = STATUS.lock().unwrap();
                for (i, key) in keys.iter().enumerate() {
                    let id = identity::device_code(key);
                    let label = if lan.contains(&id) {
                        "在线"
                    } else {
                        match remote.as_ref().map(|r| r[i]) {
                            Some(1) => "在线",
                            Some(0) => "离线",
                            _ => "未知",
                        }
                    };
                    map.insert(id, (Instant::now(), label));
                }
            }
            thread::sleep(Duration::from_secs(15));
        }
    });
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn verified_pair_reconnect_and_revoke() {
        let host = Identity::ephemeral().unwrap();
        let viewer = Identity::ephemeral().unwrap();
        let tls = |id: &Identity| TlsIdentity {
            cert: id.cert_der.clone(),
            key: id.key_der.clone(),
        };
        let pair = || {
            Channel::ui_pair(
                tls(&host),
                tls(&viewer),
                PinMode::Exact(host.digest.clone()),
            )
        };
        let (client, server) = pair();
        let server = Arc::new(server);
        let mut screens = vec![Screen {
            id: 1,
            ..Default::default()
        }];
        let gate = Gate::new();
        let pin = gate.state().0;
        assert_eq!(
            authorize(
                &host.digest,
                &server,
                &gate,
                hello(&pin),
                "local",
                &mut screens
            ),
            2
        );
        assert!(list(&host.digest, true).is_empty());
        commit(&host.digest, &server, 1, &screens).unwrap();
        remember(&viewer.digest, &client, 1);
        assert_eq!(known(&viewer.digest, &host.code), Some(host.digest.clone()));
        server.close();
        let (_client, server) = pair();
        let server = Arc::new(server);
        assert_eq!(
            authorize(
                &host.digest,
                &server,
                &gate,
                hello(""),
                "local",
                &mut screens
            ),
            1
        );
        assert_eq!(active(), Some(viewer.digest.clone()));
        assert!(revoke(&host.digest, &viewer.digest));
        assert!(server.is_closed());
        assert!(commit(&host.digest, &server, 1, &screens).is_err());
        assert!(list(&host.digest, true).is_empty());
        assert_eq!(route(&gate, hello(""), None, &mut screens), Some(0));
    }
    #[test]
    fn routes_and_permissions() {
        let gate = Gate::new();
        let pin = gate.state().0;
        let a = Screen {
            id: 10,
            ..Default::default()
        };
        let b = Screen {
            id: 11,
            ..Default::default()
        };
        let mut v = vec![a, b];
        let saved = encode(1, &[b]);
        assert_eq!(route(&gate, hello(""), None, &mut v), Some(0));
        assert_eq!(route(&gate, b"BADINPUT", Some(&saved), &mut v), None);
        assert_eq!(route(&gate, hello(""), Some(&saved), &mut v), Some(1));
        assert_eq!(v, vec![b]);
        assert!(restore(&saved, &[a]).is_none());
        assert_eq!(route(&gate, hello(&pin), None, &mut v), Some(2));
        assert_eq!(route(&gate, hello(&pin), Some(&saved), &mut v), None);
    }
}
