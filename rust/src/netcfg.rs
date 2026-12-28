#![allow(dead_code)]
use crate::identity;
use std::io::{Read, Write};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpStream, UdpSocket};
use std::os::windows::process::CommandExt;
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

const P2P_PORT: u16 = 46372;
const CREATE_NO_WINDOW: u32 = 0x08000000;
const MAPPING_LEASE: u32 = 7200;
const MAPPING_REFRESH: u64 = 1800;

static P2P_SOCK: Mutex<Option<Arc<UdpSocket>>> = Mutex::new(None);
static P2P_EXTERNAL: Mutex<Option<SocketAddr>> = Mutex::new(None);

use crate::session::direct::{preferred_route, UDP_ETHERNET};

// Return a physical interface that has an active default route. Ethernet is
// preferred by the setting, with Wi-Fi as the normal laptop fallback. We do
// not change the route table, VPN, TCP sockets, or the LAN listener.
fn physical_routes() -> Vec<(u32, &'static str)> {
    use windows::Win32::NetworkManagement::IpHelper::{
        GetIfEntry2, IF_TYPE_ETHERNET_CSMACD, IF_TYPE_IEEE80211, MIB_IF_ROW2,
    };
    use windows::Win32::NetworkManagement::Ndis::IfOperStatusUp;
    let mut len = 0;
    unsafe {
        GetIpForwardTable(std::ptr::null_mut(), &mut len, 0);
    }
    if len < 4 {
        return Vec::new();
    }
    let mut table = vec![0u8; len as usize];
    if unsafe { GetIpForwardTable(table.as_mut_ptr(), &mut len, 0) } != 0 {
        return Vec::new();
    }
    let count = u32::from_ne_bytes(table[..4].try_into().unwrap()) as usize;
    let mut candidates: Vec<(u32, u32, u32)> = table[4..]
        .chunks_exact(56)
        .take(count)
        .filter_map(|r| {
            if r[..8] != [0; 8] || r[12..16] == [0; 4] {
                return None;
            }
            let idx = u32::from_ne_bytes(r[16..20].try_into().ok()?);
            let metric = u32::from_ne_bytes(r[36..40].try_into().ok()?);
            let mut row = MIB_IF_ROW2 {
                InterfaceIndex: idx,
                ..Default::default()
            };
            if unsafe { GetIfEntry2(&mut row) }.0 != 0
                || (row.Type != IF_TYPE_ETHERNET_CSMACD && row.Type != IF_TYPE_IEEE80211)
                || row.OperStatus != IfOperStatusUp
                || row.InterfaceAndOperStatusFlags._bitfield & 1 == 0
            {
                return None;
            }
            Some((metric, idx, row.Type))
        })
        .collect();
    candidates.sort_by_key(|(metric, idx, kind)| {
        let wired_rank = if *kind == IF_TYPE_ETHERNET_CSMACD {
            0
        } else if *kind == IF_TYPE_IEEE80211 {
            1
        } else {
            2
        };
        (wired_rank, *metric, *idx)
    });
    let mut routes = Vec::new();
    for (_, idx, kind) in candidates {
        if !routes.iter().any(|&(old, _)| old == idx) {
            routes.push((
                idx,
                if kind == IF_TYPE_ETHERNET_CSMACD {
                    "ethernet"
                } else {
                    "wifi"
                },
            ));
        }
    }
    routes
}

fn select_interface(sock: &UdpSocket, index: u32) -> std::io::Result<()> {
    use std::os::windows::io::AsRawSocket;
    const IP_UNICAST_IF: i32 = 31;
    // Unlike most Winsock integer options this index is in network byte order.
    let opt = index.to_be_bytes();
    let result = unsafe {
        setsockopt(
            sock.as_raw_socket() as usize,
            0,
            IP_UNICAST_IF,
            opt.as_ptr(),
            4,
        )
    };
    if result != 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(())
}

pub(crate) struct PunchSocket {
    pub socket: Arc<UdpSocket>,
    pub mapped: Option<SocketAddr>,
    pub interface: Option<u32>,
}

/// Lease the mapped port only on the first round. The server associates
/// the first validated source with a ticket, so a new port needs a new ticket.
pub(crate) fn punch_socket(relay: SocketAddr, round: usize) -> std::io::Result<PunchSocket> {
    let prefer_ethernet = UDP_ETHERNET.load(std::sync::atomic::Ordering::Acquire)
        && relay.is_ipv4()
        && !relay.ip().is_loopback();
    let guard = P2P_SOCK.lock().unwrap();
    let reusable = guard
        .as_ref()
        .filter(|s| {
            round == 0
                && Arc::strong_count(s) == 1
                && s.local_addr().is_ok_and(|a| a.is_ipv4() == relay.is_ipv4())
        })
        .cloned();
    drop(guard);
    let mut prebound = reusable.is_some();
    let bind = if relay.is_ipv4() {
        "0.0.0.0:0"
    } else {
        "[::]:0"
    };
    let mut sock = match reusable {
        Some(s) => s,
        None => Arc::new(UdpSocket::bind(bind)?),
    };
    let mut chosen = if prefer_ethernet {
        preferred_route(&physical_routes(), round)
    } else {
        None
    };
    if relay.is_ipv4() && select_interface(&sock, chosen.map_or(0, |p| p.0)).is_err() {
        // A stale interface option on the shared socket must not survive a
        // network change. Use an unpinned socket if the adapter disappeared.
        sock = Arc::new(UdpSocket::bind(bind)?);
        chosen = None;
        prebound = false;
    }
    identity::log_event(
        "p2p.interface",
        &format!(
            "{} round={} prebound={prebound}",
            chosen.map_or("system", |p| p.1),
            round + 1
        ),
    );
    Ok(PunchSocket {
        socket: sock,
        mapped: prebound.then(mapped_endpoint).flatten(),
        interface: chosen.map(|p| p.0),
    })
}

/// Discover an IPv6 route without transmitting any packet. Bind a separate
/// socket to the selected source so QUIC uses the address we actually offered.
pub(crate) fn ipv6_socket(index: Option<u32>) -> Option<Arc<UdpSocket>> {
    use std::os::windows::io::AsRawSocket;
    let route = UdpSocket::bind("[::]:0").ok()?;
    if let Some(i) = index {
        // IPV6_UNICAST_IF also expects the interface index in network byte order.
        let raw = i.to_be_bytes();
        if unsafe { setsockopt(route.as_raw_socket() as usize, 41, 31, raw.as_ptr(), 4) } != 0 {
            return None;
        }
    }
    route.connect("[2001:4860:4860::8888]:443").ok()?;
    let ip = route.local_addr().ok()?.ip();
    let socket = UdpSocket::bind(SocketAddr::new(ip, 0)).ok()?;
    Some(Arc::new(socket))
}

#[cfg(test)]
mod interface_tests {
    use super::*;
    #[test]
    fn rounds_cover_wired_wifi_and_then_system_routes() {
        let ports = [(3, "ethernet"), (4, "wifi")];
        assert_eq!(preferred_route(&ports, 0), Some(ports[0]));
        assert_eq!(preferred_route(&ports, 1), Some(ports[1]));
        assert_eq!(preferred_route(&ports, 2), None);
        assert_eq!(preferred_route(&ports[1..], 0), Some(ports[1]));
        assert_eq!(preferred_route(&ports[1..], 1), Some(ports[1]));
        assert_eq!(preferred_route(&[], 0), None);
    }

    #[test]
    fn fresh_matches_lease_separate_udp_sockets_without_stale_mappings() {
        let hub = "127.0.0.1:46371".parse().unwrap();
        let first = punch_socket(hub, 1).unwrap();
        let second = punch_socket(hub, 2).unwrap();
        assert_ne!(
            first.socket.local_addr().unwrap(),
            second.socket.local_addr().unwrap()
        );
        assert!(first.mapped.is_none() && second.mapped.is_none());
    }
    #[test]
    fn default_socket_can_reset_unicast_interface() {
        let s = UdpSocket::bind("0.0.0.0:0").unwrap();
        select_interface(&s, 0).unwrap();
    }

    #[test]
    fn p2p_socket_binds_a_fresh_port_when_startup_mapping_is_unavailable() {
        let previous = UDP_ETHERNET.swap(false, std::sync::atomic::Ordering::AcqRel);
        let result = punch_socket("203.0.113.10:46371".parse().unwrap(), 0).unwrap();
        UDP_ETHERNET.store(previous, std::sync::atomic::Ordering::Release);
        assert_eq!(result.interface, None);
        assert_ne!(result.socket.local_addr().unwrap().port(), 0);
        assert!(result.mapped.is_none());
    }

    #[test]
    #[ignore = "needs a physical Ethernet or Wi-Fi adapter with a default route"]
    fn physical_route_selection_prefers_an_available_adapter() {
        let (idx, kind) = physical_routes()
            .into_iter()
            .next()
            .expect("physical Ethernet or Wi-Fi route");
        let s = UdpSocket::bind("0.0.0.0:0").unwrap();
        select_interface(&s, idx).unwrap();
        assert!(kind == "ethernet" || kind == "wifi");
        // UDP connect asks the stack to select a route, without sending data.
        s.connect("203.0.113.1:46371").unwrap();
        let local = s.local_addr().unwrap().ip();
        let mut size = 0;
        unsafe {
            GetIpAddrTable(std::ptr::null_mut(), &mut size, 0);
        }
        let mut table = vec![0u8; size as usize];
        assert_eq!(
            unsafe { GetIpAddrTable(table.as_mut_ptr(), &mut size, 0) },
            0
        );
        assert!(table[4..].chunks_exact(24).any(|row| u32::from_ne_bytes(
            row[4..8].try_into().unwrap()
        ) == idx
            && local == IpAddr::V4(Ipv4Addr::new(row[0], row[1], row[2], row[3]))));
    }
}

pub fn mapped_endpoint() -> Option<SocketAddr> {
    *P2P_EXTERNAL.lock().unwrap()
}

/// Startup automation: allow the current exe through Windows Firewall (when
/// running elevated) and prepare a UDP socket with a router port mapping so
/// the peer can reach this machine directly even behind a strict NAT.
pub fn startup_setup() {
    thread::spawn(|| {
        let sock = match UdpSocket::bind(("0.0.0.0", P2P_PORT)) {
            Ok(s) => s,
            Err(_) => match UdpSocket::bind("0.0.0.0:0") {
                Ok(s) => s,
                Err(_) => return,
            },
        };
        let local_port = match sock.local_addr() {
            Ok(a) if a.port() != 0 => a.port(),
            _ => return,
        };
        *P2P_SOCK.lock().unwrap() = Some(Arc::new(sock));
        if let Ok(exe) = std::env::current_exe() {
            ensure_firewall(&exe);
        }

        let locals = local_ipv4s();
        let (locations, ssdp_src) = ssdp_discover(&locals);
        let gateway = best_gateway(&locals).or(ssdp_src);
        let local_ip = gateway.map(local_ip_toward).unwrap_or(Ipv4Addr::LOCALHOST);
        identity::log_event(
            "net.ssdp",
            &format!("locs={} gateway={}", locations.len(), gateway.is_some()),
        );

        let mut external: Option<SocketAddr> = None;
        let mut mapping: Option<Mapping> = None;
        for loc in &locations {
            let Some(svc) = upnp_service(loc) else {
                identity::log_event("net.upnp", "no-service");
                continue;
            };
            let Some(ip) = upnp_external_ip(&svc) else {
                identity::log_event("net.upnp", "no-ext-ip");
                continue;
            };
            let added = is_public_ip(ip)
                && upnp_add_mapping(&svc, local_ip, local_port, local_port, MAPPING_LEASE);
            identity::log_event(
                "net.upnp",
                &format!("public={} added={}", is_public_ip(ip), added),
            );
            if !added {
                continue;
            }
            external = Some(SocketAddr::new(ip, local_port));
            mapping = Some(Mapping::Upnp(svc));
            break;
        }
        if external.is_none() {
            if let Some(gw) = gateway {
                if let Some((ip, port)) = natpmp_map(gw, local_port, local_port, MAPPING_LEASE) {
                    if is_public_ip(IpAddr::V4(ip)) {
                        external = Some(SocketAddr::new(IpAddr::V4(ip), port));
                        mapping = Some(Mapping::NatPmp(gw));
                    }
                }
                if external.is_none() {
                    if let Some((ip, port)) =
                        pcp_map(gw, local_ip, local_port, local_port, MAPPING_LEASE)
                    {
                        if is_public_ip(IpAddr::V4(ip)) {
                            external = Some(SocketAddr::new(IpAddr::V4(ip), port));
                            mapping = Some(Mapping::Pcp(gw));
                        }
                    }
                }
            }
        }
        match external {
            Some(addr) => {
                *P2P_EXTERNAL.lock().unwrap() = Some(addr);
                identity::log_event("net.mapped", "ready");
            }
            None => identity::log_event("net.mapped", "none"),
        }
        if let Some(m) = mapping {
            loop {
                thread::sleep(Duration::from_secs(MAPPING_REFRESH));
                match &m {
                    Mapping::Upnp(svc) => {
                        let _ =
                            upnp_add_mapping(svc, local_ip, local_port, local_port, MAPPING_LEASE);
                    }
                    Mapping::NatPmp(gw) => {
                        let _ = natpmp_map(*gw, local_port, local_port, MAPPING_LEASE);
                    }
                    Mapping::Pcp(gw) => {
                        let _ = pcp_map(*gw, local_ip, local_port, local_port, MAPPING_LEASE);
                    }
                }
            }
        }
    });
}

enum Mapping {
    Upnp(UpnpService),
    NatPmp(Ipv4Addr),
    Pcp(Ipv4Addr),
}

fn ensure_firewall(exe: &std::path::Path) {
    let exe_str = exe.to_string_lossy().to_string();
    let digest = identity::sha256_hex(exe_str.as_bytes());
    let hash = &digest[..8];
    for proto in ["UDP", "TCP"] {
        let name = format!("AdouRemote-{}-{}", proto, hash);
        let found = Command::new("netsh")
            .args([
                "advfirewall",
                "firewall",
                "show",
                "rule",
                &format!("name={}", name),
            ])
            .creation_flags(CREATE_NO_WINDOW)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .map(|s| s.success())
            .unwrap_or(false);
        if found {
            continue;
        }
        let _ = Command::new("netsh")
            .args([
                "advfirewall",
                "firewall",
                "add",
                "rule",
                &format!("name={}", name),
                "dir=in",
                "action=allow",
                &format!("program={}", exe_str),
                "enable=yes",
                "profile=any",
                &format!("protocol={}", proto),
            ])
            .creation_flags(CREATE_NO_WINDOW)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
}

fn is_public_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            let o = v4.octets();
            !identity::is_private(ip)
                && !v4.is_unspecified()
                && !v4.is_loopback()
                && !v4.is_multicast()
                && !v4.is_broadcast()
                && o[0] != 0
                && !(o[0] == 169 && o[1] == 254)
        }
        IpAddr::V6(_) => false,
    }
}

#[link(name = "iphlpapi")]
extern "system" {
    fn GetIpAddrTable(table: *mut u8, size: *mut u32, order: i32) -> u32;
    fn GetIpForwardTable(table: *mut u8, size: *mut u32, order: i32) -> u32;
}

#[link(name = "ws2_32")]
extern "system" {
    fn setsockopt(s: usize, level: i32, optname: i32, optval: *const u8, optlen: i32) -> i32;
}

pub(crate) fn lan_sources() -> Vec<Ipv4Addr> {
    let mut sources = Vec::new();
    let rows = local_rows();
    for (idx, _) in physical_routes() {
        if let Some(ip) = rows
            .iter()
            .copied()
            .find_map(|(id, ip)| (id == idx && ip.is_private()).then_some(ip))
        {
            if !sources.contains(&ip) {
                sources.push(ip);
            }
        }
        if sources.len() == 3 {
            break;
        }
    }
    sources
}

fn local_ipv4s() -> Vec<Ipv4Addr> {
    let mut ips = Vec::new();
    for (_, ip) in local_rows() {
        if !ips.contains(&ip) {
            ips.push(ip);
        }
    }
    ips
}

fn local_rows() -> Vec<(u32, Ipv4Addr)> {
    let mut size = 0u32;
    unsafe {
        GetIpAddrTable(std::ptr::null_mut(), &mut size, 0);
    }
    if size == 0 {
        return Vec::new();
    }
    let mut buf = vec![0u8; size as usize];
    let r = unsafe { GetIpAddrTable(buf.as_mut_ptr(), &mut size, 0) };
    if r != 0 || buf.len() < 4 {
        return Vec::new();
    }
    let count = u32::from_ne_bytes([buf[0], buf[1], buf[2], buf[3]]) as usize;
    let mut out = Vec::new();
    for i in 0..count {
        let off = 4 + i * 24;
        if off + 24 > buf.len() {
            break;
        }
        let ip = Ipv4Addr::new(buf[off], buf[off + 1], buf[off + 2], buf[off + 3]);
        let o = ip.octets();
        if ip.is_loopback() || ip.is_unspecified() || (o[0] == 169 && o[1] == 254) {
            continue;
        }
        let index = u32::from_ne_bytes(buf[off + 4..off + 8].try_into().unwrap());
        out.push((index, ip));
    }
    out
}

fn best_gateway(_locals: &[Ipv4Addr]) -> Option<Ipv4Addr> {
    let mut size = 0u32;
    unsafe {
        GetIpForwardTable(std::ptr::null_mut(), &mut size, 0);
    }
    if size == 0 {
        return None;
    }
    let mut buf = vec![0u8; size as usize];
    let r = unsafe { GetIpForwardTable(buf.as_mut_ptr(), &mut size, 0) };
    if r != 0 || buf.len() < 4 {
        return None;
    }
    let count = u32::from_ne_bytes([buf[0], buf[1], buf[2], buf[3]]) as usize;
    let mut best: Option<(u32, Ipv4Addr)> = None;
    for i in 0..count {
        let off = 4 + i * 56;
        if off + 56 > buf.len() {
            break;
        }
        let dest = [buf[off], buf[off + 1], buf[off + 2], buf[off + 3]];
        let mask = [buf[off + 4], buf[off + 5], buf[off + 6], buf[off + 7]];
        if dest != [0, 0, 0, 0] || mask != [0, 0, 0, 0] {
            continue;
        }
        let ip = Ipv4Addr::new(buf[off + 12], buf[off + 13], buf[off + 14], buf[off + 15]);
        let o = ip.octets();
        if ip.is_unspecified()
            || ip.is_loopback()
            || ip.is_multicast()
            || (o[0] == 169 && o[1] == 254)
        {
            continue;
        }
        // Skip virtual/TUN benchmarking gateways such as 198.18.0.1.
        if o[0] == 198 && (o[1] & 0xfe) == 18 {
            continue;
        }
        let metric =
            u32::from_ne_bytes([buf[off + 36], buf[off + 37], buf[off + 38], buf[off + 39]]);
        if best.map(|(m, _)| metric < m).unwrap_or(true) {
            best = Some((metric, ip));
        }
    }
    best.map(|(_, ip)| ip)
}

fn local_ip_toward(gateway: Ipv4Addr) -> Ipv4Addr {
    if let Ok(sock) = UdpSocket::bind("0.0.0.0:0") {
        if sock.connect((gateway, 1900)).is_ok() {
            if let Ok(addr) = sock.local_addr() {
                if let IpAddr::V4(v4) = addr.ip() {
                    return v4;
                }
            }
        }
    }
    Ipv4Addr::LOCALHOST
}

fn set_multicast_if(sock: &UdpSocket, ip: Ipv4Addr) {
    use std::os::windows::io::AsRawSocket;
    let octets = ip.octets();
    unsafe {
        setsockopt(sock.as_raw_socket() as usize, 0, 9, octets.as_ptr(), 4);
    }
}

fn ssdp_on(ip: Ipv4Addr) -> (Vec<String>, Option<Ipv4Addr>) {
    let mut locs = Vec::new();
    let mut src_ip = None;
    let Ok(sock) = UdpSocket::bind((ip, 0)) else {
        return (locs, src_ip);
    };
    set_multicast_if(&sock, ip);
    let _ = sock.set_read_timeout(Some(Duration::from_millis(200)));
    let msg = concat!(
        "M-SEARCH * HTTP/1.1\r\n",
        "HOST: 239.255.255.250:1900\r\n",
        "MAN: \"ssdp:discover\"\r\n",
        "MX: 1\r\n",
        "ST: urn:schemas-upnp-org:device:InternetGatewayDevice:1\r\n",
        "\r\n"
    );
    let msg_all = concat!(
        "M-SEARCH * HTTP/1.1\r\n",
        "HOST: 239.255.255.250:1900\r\n",
        "MAN: \"ssdp:discover\"\r\n",
        "MX: 1\r\n",
        "ST: ssdp:all\r\n",
        "\r\n"
    );
    let start = Instant::now();
    let mut last_send = start - Duration::from_secs(1);
    while start.elapsed() < Duration::from_millis(1400) {
        if last_send.elapsed() >= Duration::from_millis(400) {
            let _ = sock.send_to(msg.as_bytes(), "239.255.255.250:1900");
            let _ = sock.send_to(msg_all.as_bytes(), "239.255.255.250:1900");
            last_send = Instant::now();
        }
        let mut buf = [0u8; 2048];
        if let Ok((n, src)) = sock.recv_from(&mut buf) {
            if let IpAddr::V4(v4) = src.ip() {
                src_ip = Some(v4);
            }
            let text = String::from_utf8_lossy(&buf[..n]).into_owned();
            for line in text.lines() {
                let lower = line.to_ascii_lowercase();
                if let Some(rest) = lower.strip_prefix("location:") {
                    let off = line.len() - rest.len();
                    let loc = line[off..].trim().to_string();
                    if loc.starts_with("http://") && !locs.contains(&loc) {
                        locs.push(loc);
                    }
                }
            }
        }
    }
    (locs, src_ip)
}

fn ssdp_discover(locals: &[Ipv4Addr]) -> (Vec<String>, Option<Ipv4Addr>) {
    if locals.is_empty() {
        return ssdp_on(Ipv4Addr::UNSPECIFIED);
    }
    let (tx, rx) = std::sync::mpsc::channel::<(Vec<String>, Option<Ipv4Addr>)>();
    for ip in locals {
        let tx = tx.clone();
        let ip = *ip;
        thread::spawn(move || {
            let _ = tx.send(ssdp_on(ip));
        });
    }
    drop(tx);
    let mut all = Vec::new();
    let mut src = None;
    let deadline = Instant::now() + Duration::from_millis(1600);
    while Instant::now() < deadline {
        let left = deadline.saturating_duration_since(Instant::now());
        match rx.recv_timeout(left) {
            Ok((locs, s)) => {
                for l in locs {
                    if !all.contains(&l) {
                        all.push(l);
                    }
                }
                if s.is_some() {
                    src = s;
                }
            }
            Err(_) => break,
        }
    }
    (all, src)
}

fn parse_http_url(url: &str) -> Option<(String, u16, String)> {
    let rest = url.strip_prefix("http://")?;
    let (hostport, path) = match rest.find('/') {
        Some(i) => (&rest[..i], rest[i..].to_string()),
        None => (rest, "/".to_string()),
    };
    let (host, port) = match hostport.rfind(':') {
        Some(i) => (&hostport[..i], hostport[i + 1..].parse::<u16>().ok()?),
        None => (hostport, 80),
    };
    if host.is_empty() {
        return None;
    }
    Some((host.to_string(), port, path))
}

fn find_headers_end(raw: &[u8]) -> Option<usize> {
    raw.windows(4).position(|w| w == b"\r\n\r\n")
}

fn content_length(head: &str) -> Option<usize> {
    for line in head.lines() {
        if let Some(v) = line.to_ascii_lowercase().strip_prefix("content-length:") {
            return v.trim().parse().ok();
        }
    }
    None
}

fn decode_chunked(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < data.len() {
        let Some(rel) = data[i..].windows(2).position(|w| w == b"\r\n") else {
            break;
        };
        let line = String::from_utf8_lossy(&data[i..i + rel]);
        let size =
            usize::from_str_radix(line.split(';').next().unwrap_or("").trim(), 16).unwrap_or(0);
        i += rel + 2;
        if size == 0 {
            break;
        }
        if i + size > data.len() {
            out.extend_from_slice(&data[i..]);
            break;
        }
        out.extend_from_slice(&data[i..i + size]);
        i += size + 2;
    }
    out
}

fn http_call(
    url: &str,
    method: &str,
    headers: &[(&str, String)],
    body: &[u8],
) -> Result<String, String> {
    let (host, port, path) = parse_http_url(url).ok_or("bad url")?;
    let addr: SocketAddr = format!("{}:{}", host, port)
        .parse()
        .map_err(|_| "bad addr")?;
    let mut stream =
        TcpStream::connect_timeout(&addr, Duration::from_secs(2)).map_err(|e| e.to_string())?;
    let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(2)));
    let mut req = format!(
        "{} {} HTTP/1.1\r\nHost: {}:{}\r\nConnection: close\r\n",
        method, path, host, port
    );
    for (k, v) in headers {
        req.push_str(&format!("{}: {}\r\n", k, v));
    }
    if !body.is_empty() || method == "POST" {
        req.push_str(&format!("Content-Length: {}\r\n", body.len()));
    }
    req.push_str("\r\n");
    stream
        .write_all(req.as_bytes())
        .map_err(|e| e.to_string())?;
    if !body.is_empty() {
        stream.write_all(body).map_err(|e| e.to_string())?;
    }
    let mut raw = Vec::new();
    let mut buf = [0u8; 4096];
    loop {
        match stream.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                raw.extend_from_slice(&buf[..n]);
                if raw.len() > 256 * 1024 {
                    break;
                }
                if let Some(pos) = find_headers_end(&raw) {
                    let head = String::from_utf8_lossy(&raw[..pos]);
                    if let Some(cl) = content_length(&head) {
                        if raw.len() >= pos + 4 + cl {
                            break;
                        }
                    }
                    if head
                        .to_ascii_lowercase()
                        .contains("transfer-encoding: chunked")
                        && raw[pos + 4..].windows(5).any(|w| w == b"0\r\n\r\n")
                    {
                        break;
                    }
                }
            }
            Err(e)
                if e.kind() == std::io::ErrorKind::WouldBlock
                    || e.kind() == std::io::ErrorKind::TimedOut =>
            {
                break
            }
            Err(e) => return Err(e.to_string()),
        }
    }
    let pos = find_headers_end(&raw).ok_or("no http headers")?;
    let head = String::from_utf8_lossy(&raw[..pos]).into_owned();
    let status = head.lines().next().unwrap_or("");
    if !status.contains(" 200") {
        return Err(format!("http {}", status));
    }
    let mut body_bytes = raw[pos + 4..].to_vec();
    if head
        .to_ascii_lowercase()
        .contains("transfer-encoding: chunked")
    {
        body_bytes = decode_chunked(&body_bytes);
    }
    Ok(String::from_utf8_lossy(&body_bytes).into_owned())
}

#[derive(Clone)]
struct UpnpService {
    control_url: String,
    service_type: String,
}

fn xml_text(xml: &str, tag: &str) -> Option<String> {
    let open = format!("<{}>", tag);
    let close = format!("</{}>", tag);
    let start = xml.find(&open)? + open.len();
    let end = xml[start..].find(&close)? + start;
    Some(xml[start..end].trim().to_string())
}

fn resolve_url(location: &str, base: &str, control: &str) -> String {
    if control.starts_with("http://") {
        return control.to_string();
    }
    let origin_src = if base.starts_with("http://") {
        base
    } else {
        location
    };
    if let Some((host, port, _)) = parse_http_url(origin_src) {
        if control.starts_with('/') {
            return format!("http://{}:{}{}", host, port, control);
        }
        let path = parse_http_url(location)
            .map(|(_, _, p)| p)
            .unwrap_or_else(|| "/".into());
        let dir = match path.rfind('/') {
            Some(i) => &path[..=i],
            None => "/",
        };
        return format!("http://{}:{}{}{}", host, port, dir, control);
    }
    control.to_string()
}

fn upnp_service(location: &str) -> Option<UpnpService> {
    let xml = http_call(location, "GET", &[], &[]).ok()?;
    let base = xml_text(&xml, "URLBase").unwrap_or_default();
    let mut search = 0;
    while let Some(rel) = xml[search..].find("<service>") {
        let start = search + rel;
        let end = xml[start..].find("</service>")? + start;
        let block = &xml[start..end];
        let st = xml_text(block, "serviceType").unwrap_or_default();
        if st.contains("WANIPConnection") || st.contains("WANPPPConnection") {
            let cu = xml_text(block, "controlURL")?;
            let control_url = resolve_url(location, &base, &cu);
            return Some(UpnpService {
                control_url,
                service_type: st,
            });
        }
        search = end + 1;
    }
    None
}

fn soap_call(svc: &UpnpService, action: &str, body: &str) -> Result<String, String> {
    let envelope = format!(
        "<?xml version=\"1.0\"?><s:Envelope xmlns:s=\"http://schemas.xmlsoap.org/soap/envelope/\" s:encodingStyle=\"http://schemas.xmlsoap.org/soap/encoding/\"><s:Body>{}</s:Body></s:Envelope>",
        body
    );
    let headers = vec![
        ("Content-Type", "text/xml; charset=\"utf-8\"".to_string()),
        ("SOAPAction", format!("\"{}#{}\"", svc.service_type, action)),
    ];
    http_call(&svc.control_url, "POST", &headers, envelope.as_bytes())
}

fn upnp_external_ip(svc: &UpnpService) -> Option<IpAddr> {
    let body = format!("<u:GetExternalIPAddress xmlns:u=\"{}\"/>", svc.service_type);
    let resp = soap_call(svc, "GetExternalIPAddress", &body).ok()?;
    xml_text(&resp, "NewExternalIPAddress")?.parse().ok()
}

fn upnp_add_mapping(
    svc: &UpnpService,
    local_ip: Ipv4Addr,
    local_port: u16,
    ext_port: u16,
    lease: u32,
) -> bool {
    let body = format!(
        "<u:AddPortMapping xmlns:u=\"{st}\"><NewRemoteHost></NewRemoteHost><NewExternalPort>{ep}</NewExternalPort><NewProtocol>UDP</NewProtocol><NewInternalPort>{ip}</NewInternalPort><NewInternalClient>{client}</NewInternalClient><NewEnabled>1</NewEnabled><NewPortMappingDescription>AdouRemote</NewPortMappingDescription><NewLeaseDuration>{lease}</NewLeaseDuration></u:AddPortMapping>",
        st = svc.service_type,
        ep = ext_port,
        ip = local_port,
        client = local_ip,
        lease = lease
    );
    match soap_call(svc, "AddPortMapping", &body) {
        Ok(resp) => !resp.contains("<errorCode>"),
        Err(_) => false,
    }
}

fn natpmp_exchange(gateway: Ipv4Addr, req: &[u8], resp_len: usize) -> Option<Vec<u8>> {
    let sock = UdpSocket::bind("0.0.0.0:0").ok()?;
    sock.set_read_timeout(Some(Duration::from_millis(250)))
        .ok()?;
    let dst = SocketAddr::new(IpAddr::V4(gateway), 5351);
    let start = Instant::now();
    let mut last = start - Duration::from_secs(1);
    let mut buf = [0u8; 64];
    while start.elapsed() < Duration::from_millis(1500) {
        if last.elapsed() >= Duration::from_millis(300) {
            let _ = sock.send_to(req, dst);
            last = Instant::now();
        }
        if let Ok((n, src)) = sock.recv_from(&mut buf) {
            if src.ip() == IpAddr::V4(gateway) && n >= resp_len && buf[0] == 0 {
                return Some(buf[..n].to_vec());
            }
        }
    }
    None
}

fn natpmp_map(
    gateway: Ipv4Addr,
    local_port: u16,
    ext_port: u16,
    lifetime: u32,
) -> Option<(Ipv4Addr, u16)> {
    let resp = natpmp_exchange(gateway, &[0, 0], 12)?;
    if resp[1] != 0x80 || u16::from_be_bytes([resp[2], resp[3]]) != 0 {
        return None;
    }
    let ip = Ipv4Addr::new(resp[8], resp[9], resp[10], resp[11]);
    let mut req = [0u8; 12];
    req[1] = 2;
    req[4..6].copy_from_slice(&local_port.to_be_bytes());
    req[6..8].copy_from_slice(&ext_port.to_be_bytes());
    req[8..12].copy_from_slice(&lifetime.to_be_bytes());
    let resp = natpmp_exchange(gateway, &req, 16)?;
    if resp[1] != 0x82 || u16::from_be_bytes([resp[2], resp[3]]) != 0 {
        return None;
    }
    let mapped_port = u16::from_be_bytes([resp[10], resp[11]]);
    if mapped_port == 0 {
        return None;
    }
    Some((ip, mapped_port))
}

fn pcp_map(
    gateway: Ipv4Addr,
    local_ip: Ipv4Addr,
    local_port: u16,
    ext_port: u16,
    lifetime: u32,
) -> Option<(Ipv4Addr, u16)> {
    let mut req = [0u8; 60];
    req[0] = 2;
    req[1] = 1;
    req[4..8].copy_from_slice(&lifetime.to_be_bytes());
    req[8 + 10] = 0xff;
    req[8 + 11] = 0xff;
    req[8 + 12..8 + 16].copy_from_slice(&local_ip.octets());
    let nonce = identity::random_bytes(12);
    req[24..36].copy_from_slice(&nonce);
    req[36] = 17;
    req[40..42].copy_from_slice(&local_port.to_be_bytes());
    req[42..44].copy_from_slice(&ext_port.to_be_bytes());
    let sock = UdpSocket::bind("0.0.0.0:0").ok()?;
    sock.set_read_timeout(Some(Duration::from_millis(800)))
        .ok()?;
    let dst = SocketAddr::new(IpAddr::V4(gateway), 5351);
    let _ = sock.send_to(&req, dst);
    let mut buf = [0u8; 128];
    let (n, _) = sock.recv_from(&mut buf).ok()?;
    if n < 60 || buf[0] != 2 || buf[1] != 0x81 || buf[3] != 0 {
        return None;
    }
    if buf[24..36] != nonce {
        return None;
    }
    let port = u16::from_be_bytes([buf[42], buf[43]]);
    let ip_bytes = &buf[44..60];
    if port == 0 {
        return None;
    }
    if ip_bytes[..10].iter().all(|b| *b == 0) && ip_bytes[10] == 0xff && ip_bytes[11] == 0xff {
        Some((
            Ipv4Addr::new(ip_bytes[12], ip_bytes[13], ip_bytes[14], ip_bytes[15]),
            port,
        ))
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_upnp_and_urls() {
        let xml = "<root><URLBase>http://192.168.1.1:5000/</URLBase><service><serviceType>urn:schemas-upnp-org:service:WANIPConnection:1</serviceType><controlURL>/ctl/IPConn</controlURL></service></root>";
        assert_eq!(
            xml_text(xml, "URLBase").as_deref(),
            Some("http://192.168.1.1:5000/")
        );
        assert_eq!(
            resolve_url(
                "http://192.168.1.1:5000/desc.xml",
                "http://192.168.1.1:5000/",
                "/ctl/IPConn"
            ),
            "http://192.168.1.1:5000/ctl/IPConn"
        );
        assert_eq!(
            parse_http_url("http://10.0.0.1:1900/x"),
            Some(("10.0.0.1".to_string(), 1900, "/x".to_string()))
        );
        assert!(is_public_ip("122.238.22.80".parse().unwrap()));
        assert!(!is_public_ip("192.168.31.99".parse().unwrap()));
        assert!(!is_public_ip("100.64.0.1".parse().unwrap()));
    }

    #[test]
    fn upnp_flow_with_mock_router() {
        use std::net::TcpListener;
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = thread::spawn(move || {
            for _ in 0..3 {
                let (mut s, _) = listener.accept().unwrap();
                let mut req = Vec::new();
                let mut buf = [0u8; 4096];
                loop {
                    let n = s.read(&mut buf).unwrap();
                    if n == 0 {
                        break;
                    }
                    req.extend_from_slice(&buf[..n]);
                    if let Some(pos) = find_headers_end(&req) {
                        let head = String::from_utf8_lossy(&req[..pos]);
                        let cl = content_length(&head).unwrap_or(0);
                        if req.len() >= pos + 4 + cl {
                            break;
                        }
                    }
                }
                let text = String::from_utf8_lossy(&req).into_owned();
                let body = if text.starts_with("GET ") {
                    format!(
                        "<root><URLBase>http://127.0.0.1:{}/</URLBase><device><serviceList><service><serviceType>urn:schemas-upnp-org:service:WANIPConnection:1</serviceType><controlURL>/ctl/IPConn</controlURL></service></serviceList></device></root>",
                        addr.port()
                    )
                } else if text.contains("GetExternalIPAddress") {
                    "<s:Envelope><s:Body><u:GetExternalIPAddressResponse><NewExternalIPAddress>203.0.113.9</NewExternalIPAddress></u:GetExternalIPAddressResponse></s:Body></s:Envelope>".to_string()
                } else {
                    "<s:Envelope><s:Body><u:AddPortMappingResponse></u:AddPortMappingResponse></s:Body></s:Envelope>".to_string()
                };
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                s.write_all(resp.as_bytes()).unwrap();
            }
        });
        let loc = format!("http://127.0.0.1:{}/description.xml", addr.port());
        let svc = upnp_service(&loc).expect("service");
        assert_eq!(
            svc.service_type,
            "urn:schemas-upnp-org:service:WANIPConnection:1"
        );
        assert_eq!(
            svc.control_url,
            format!("http://127.0.0.1:{}/ctl/IPConn", addr.port())
        );
        let ip = upnp_external_ip(&svc).expect("ip");
        assert_eq!(ip, "203.0.113.9".parse::<IpAddr>().unwrap());
        assert!(upnp_add_mapping(
            &svc,
            Ipv4Addr::new(192, 168, 31, 99),
            46372,
            46372,
            7200
        ));
        server.join().unwrap();
    }
}
