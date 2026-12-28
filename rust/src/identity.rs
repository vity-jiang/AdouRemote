#[cfg(windows)]
use crate::win;
use rand::RngCore;
use sha2::{Digest, Sha256};
use std::fs;
use std::fs::OpenOptions;
use std::io::Write as IoWrite;
use std::net::{IpAddr, Ipv4Addr};
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

pub fn timestamp() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    let days = secs.div_euclid(86400);
    let sod = secs.rem_euclid(86400);
    let z = days + 719468;
    let era = if z >= 0 { z } else { z - 146096 } / 146097;
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = mp + if mp < 10 { 3 } else { -9 };
    let y = y + if m <= 2 { 1 } else { 0 };
    format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}Z",
        y,
        m,
        d,
        sod / 3600,
        (sod % 3600) / 60,
        sod % 60
    )
}

static LOG_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

// Only rotate our own logs. If the old file is busy, append a new run marker
// instead of truncating the only copy of the previous session's last events.
fn rotate(dir: &std::path::Path, name: &str, threshold: u64) {
    let path = dir.join(format!("{name}.log"));
    if fs::metadata(&path).is_ok_and(|m| m.len() > threshold) {
        let _ = fs::rename(path, dir.join(format!("{name}.previous.log")));
    }
}

pub fn start_diagnostics() {
    let dir = app_home();
    let _ = fs::create_dir_all(&dir);
    rotate(&dir, "debug", 0);
    rotate(&dir, "crash", 128 * 1024);
    let crashes = dir.join("crash.log");
    crate::media::install_crash_log(&crashes);
    std::panic::set_hook(Box::new(move |info| {
        // Never format the panic payload, command line, keys or clipboard.
        // The panic may have interrupted log_event itself. Avoid LOG_LOCK.
        if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(&crashes) {
            let thread = std::thread::current();
            let (file, line) = info.location().map_or(("unknown", 0), |loc| {
                (
                    loc.file().rsplit(['/', '\\']).next().unwrap_or("?"),
                    loc.line(),
                )
            });
            let _ = writeln!(
                f,
                "{} rust.panic pid={} thread={} at={}:{}",
                timestamp(),
                std::process::id(),
                thread.name().unwrap_or("worker"),
                file,
                line
            );
        }
    }));
    log_event(
        "startup",
        &format!("阿斗远程 native pid={}", std::process::id()),
    );
}

pub fn log_event(phase: &str, detail: &str) {
    let _g = LOG_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let dir = app_home();
    let _ = fs::create_dir_all(&dir);
    rotate(&dir, "debug", 1024 * 1024);
    let path = dir.join("debug.log");
    if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(&path) {
        let line = detail.replace(['\r', '\n'], " ");
        let _ = writeln!(f, "{} {} {}", timestamp(), phase, line);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn previous_log_and_sanitized_panic_survive_restart() {
        // The hook and LOCALAPPDATA are process-global. Never install the
        // test hook or touch the user's logs in the parent test process.
        if std::env::var_os("ADOU_DIAGNOSTICS_TEST").is_some() {
            start_diagnostics();
            log_event("host.end", "test-event");
            let caught = std::panic::catch_unwind(|| panic!("payload-must-never-be-logged"));
            assert!(caught.is_err());
            return;
        }
        let base = std::env::temp_dir().join(format!("Adou-log-test-{}", rand::random::<u64>()));
        let here = std::env::current_exe().unwrap();
        for _ in 0..3 {
            let out = std::process::Command::new(&here)
                .env("LOCALAPPDATA", &base)
                .env("ADOU_DIAGNOSTICS_TEST", "1")
                .args([
                    "--exact",
                    "identity::tests::previous_log_and_sanitized_panic_survive_restart",
                ])
                .output()
                .unwrap();
            assert!(out.status.success());
        }
        let dir = base.join("DeskLabCandidate");
        let old = fs::read_to_string(dir.join("debug.previous.log")).unwrap();
        let current = fs::read_to_string(dir.join("debug.log")).unwrap();
        assert!(old.contains("host.end test-event") && current.contains("startup"));
        assert_ne!(old, current);
        let failures = fs::read_to_string(dir.join("crash.log")).unwrap();
        assert_eq!(failures.matches("rust.panic").count(), 3);
        assert!(!failures.contains("payload-must-never-be-logged"));
    }
}

pub fn hex_upper(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        s.push_str(&format!("{:02X}", b));
    }
    s
}

pub fn sha256_hex(data: &[u8]) -> String {
    let mut h = Sha256::new();
    h.update(data);
    hex_upper(&h.finalize())
}

pub fn device_code(digest: &str) -> String {
    let prefix = &digest[..14];
    let v = u64::from_str_radix(prefix, 16).unwrap_or(0);
    format!("{:09}", v % 900_000_000 + 100_000_000)
}

pub fn random_pin() -> String {
    let mut rng = rand::thread_rng();
    loop {
        let mut b = [0u8; 4];
        rng.fill_bytes(&mut b);
        let n = u32::from_le_bytes(b);
        if n < 4_200_000_000 {
            return format!("{:08}", n % 100_000_000);
        }
    }
}

pub fn random_bytes(n: usize) -> Vec<u8> {
    let mut b = vec![0u8; n];
    rand::thread_rng().fill_bytes(&mut b);
    b
}

pub fn is_private(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            let o = v4.octets();
            v4.is_loopback()
                || o[0] == 10
                || (o[0] == 172 && (16..=31).contains(&o[1]))
                || (o[0] == 192 && o[1] == 168)
                || (o[0] == 100 && (64..=127).contains(&o[1]))
        }
        IpAddr::V6(v6) => {
            v6.is_loopback()
                || (v6.segments()[0] & 0xfe00) == 0xfc00
                || (v6.segments()[0] & 0xffc0) == 0xfe80
        }
    }
}

pub fn local_addresses() -> Vec<IpAddr> {
    let mut out = Vec::new();
    // Primary route address; UDP connect does not send any packet.
    for target in ["8.8.8.8:80", "[2001:4860:4860::8888]:80"] {
        if let Ok(sock) = std::net::UdpSocket::bind(if target.starts_with('[') {
            "[::]:0"
        } else {
            "0.0.0.0:0"
        }) {
            if sock.connect(target).is_ok() {
                if let Ok(addr) = sock.local_addr() {
                    let ip = addr.ip();
                    if is_private(ip) && !out.contains(&ip) {
                        out.push(ip);
                    }
                }
            }
        }
    }
    let lo = IpAddr::V4(Ipv4Addr::LOCALHOST);
    if !out.contains(&lo) {
        out.push(lo);
    }
    out
}

pub struct Identity {
    pub cert_der: Vec<u8>,
    pub key_der: Vec<u8>,
    pub digest: String,
    pub code: String,
}

#[cfg(windows)]
pub fn app_home() -> PathBuf {
    let base = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    base.join("DeskLabCandidate")
}

#[cfg(target_os = "macos")]
pub fn app_home() -> PathBuf {
    std::env::var_os("HOME").map(PathBuf::from).unwrap_or_else(std::env::temp_dir)
        .join("Library/Application Support/AdouRemote")
}

impl Identity {
    #[cfg(target_os = "macos")]
    pub fn load_or_create() -> Result<Self, String> {
        crate::load_mac_identity()
    }
    #[cfg(windows)]
    pub fn load_or_create() -> Result<Self, String> {
        let dir = app_home();
        let _ = fs::create_dir_all(&dir);
        let path = dir.join("identity-rust.dat");
        if let Ok(enc) = fs::read(&path) {
            if let Some(raw) = win::dpapi_unprotect(&enc) {
                if raw.len() > 4 {
                    let n = u32::from_le_bytes([raw[0], raw[1], raw[2], raw[3]]) as usize;
                    if raw.len() > 4 + n {
                        let cert = raw[4..4 + n].to_vec();
                        let key = raw[4 + n..].to_vec();
                        let digest = sha256_hex(&cert);
                        let code = device_code(&digest);
                        return Ok(Identity {
                            cert_der: cert,
                            key_der: key,
                            digest,
                            code,
                        });
                    }
                }
            }
        }
        let (cert, key) = generate()?;
        let mut raw = Vec::new();
        raw.extend_from_slice(&(cert.len() as u32).to_le_bytes());
        raw.extend_from_slice(&cert);
        raw.extend_from_slice(&key);
        if let Some(enc) = win::dpapi_protect(&raw) {
            let _ = fs::write(&path, enc);
        }
        let digest = sha256_hex(&cert);
        let code = device_code(&digest);
        Ok(Identity {
            cert_der: cert,
            key_der: key,
            digest,
            code,
        })
    }

    pub fn ephemeral() -> Result<Self, String> {
        let (cert, key) = generate()?;
        let digest = sha256_hex(&cert);
        let code = device_code(&digest);
        Ok(Identity {
            cert_der: cert,
            key_der: key,
            digest,
            code,
        })
    }

    pub fn invitation(&self, addresses: &[IpAddr]) -> String {
        let list = if addresses.is_empty() {
            "-".to_string()
        } else {
            addresses
                .iter()
                .map(|a| a.to_string())
                .collect::<Vec<_>>()
                .join(",")
        };
        format!("{}/{}/{}", self.code, self.digest, list)
    }
}

fn generate() -> Result<(Vec<u8>, Vec<u8>), String> {
    let key = rcgen::KeyPair::generate().map_err(|e| format!("key: {}", e))?;
    let mut params = rcgen::CertificateParams::new(Vec::<String>::new())
        .map_err(|e| format!("params: {}", e))?;
    params
        .distinguished_name
        .push(rcgen::DnType::CommonName, "阿斗远程");
    params.is_ca = rcgen::IsCa::NoCa;
    params.not_before = rcgen::date_time_ymd(2026, 1, 1);
    params.not_after = rcgen::date_time_ymd(2035, 1, 1);
    params.key_usages = vec![rcgen::KeyUsagePurpose::DigitalSignature];
    params.extended_key_usages = vec![
        rcgen::ExtendedKeyUsagePurpose::ServerAuth,
        rcgen::ExtendedKeyUsagePurpose::ClientAuth,
    ];
    let cert = params
        .self_signed(&key)
        .map_err(|e| format!("cert: {}", e))?;
    Ok((cert.der().to_vec(), key.serialize_der()))
}

#[derive(Clone, Debug)]
pub struct Invitation {
    pub id: String,
    pub pin_hash: Option<String>,
    pub addresses: Option<Vec<IpAddr>>,
}

impl Invitation {
    pub fn parse(text: &str) -> Result<Self, String> {
        let parts: Vec<&str> = text.trim().split('/').collect();
        if parts.len() != 1 && parts.len() != 3 {
            return Err("邀请格式无效".into());
        }
        let id = parts[0].replace(' ', "");
        if id.len() != 9 || !id.chars().all(|c| c.is_ascii_digit()) {
            return Err("设备码格式无效".into());
        }
        if parts.len() == 1 {
            return Ok(Invitation {
                id,
                pin_hash: None,
                addresses: None,
            });
        }
        let pin_hash = parts[1].to_uppercase();
        if pin_hash.len() != 64 || !pin_hash.chars().all(|c| c.is_ascii_hexdigit()) {
            return Err("证书指纹格式无效".into());
        }
        if device_code(&pin_hash) != id {
            return Err("设备码与证书指纹不匹配".into());
        }
        if parts[2] == "-" {
            return Ok(Invitation {
                id,
                pin_hash: Some(pin_hash),
                addresses: Some(Vec::new()),
            });
        }
        let mut addresses = Vec::new();
        for s in parts[2].split(',') {
            let ip: IpAddr = s.parse().map_err(|_| "地址格式无效".to_string())?;
            if !is_private(ip) {
                return Err("邀请地址必须是私网地址".into());
            }
            if !addresses.contains(&ip) {
                addresses.push(ip);
            }
        }
        if addresses.is_empty() || addresses.len() > 12 {
            return Err("邀请地址数量无效".into());
        }
        Ok(Invitation {
            id,
            pin_hash: Some(pin_hash),
            addresses: Some(addresses),
        })
    }
}
