//! Bidirectional file transfer over a direct session.
//!
//! Control frames (request, offer, decision, progress, result, cancel) travel on
//! the control lane via `send_msg`. Bulk frames (`FILE_CHUNK`, `FILE_DONE`) travel
//! on the directional low-priority file lanes via `Channel::send_file_msg` (QUIC)
//! or the same TLS byte stream (LAN fallback). One `Engine` state machine per
//! session drives both directions on a dedicated worker thread, so network
//! receive loops and UI threads never block on disk, prompts or window sizes.
use crate::proto::*;
use crate::tls::{self, send_msg, Channel};
#[cfg(windows)]
use crate::win;
use sha2::{Digest, Sha256};
use std::collections::HashSet;
use std::fs::{self, File};
use std::io::{self, Read, Seek, SeekFrom, Write};
#[cfg(windows)]
use std::os::windows::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::{mpsc, Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

const CHUNK_SIZE: usize = 64 * 1024;
const WINDOW_BYTES: u64 = 4 * 1024 * 1024;
const ACK_STEP: u64 = 256 * 1024;
const SEND_BATCH_CHUNKS: usize = 16; // 1 MiB per pump before checking UI/network events
const MAX_FILES: usize = 4096;
const MAX_RAW_NAME_BYTES: usize = 1024;
const MAX_REL_CHARS: usize = 180;
const MAX_SEGMENT_CHARS: usize = 100;
const MAX_DEPTH: usize = 16;
const REPARSE_POINT: u32 = 0x400;
const ACK_REASON_MAX: usize = 512;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Direction {
    Send,
    Receive,
}

#[derive(Clone, Debug)]
pub struct IncomingOffer {
    pub peer:Option<String>,
    pub transfer_id: u64,
    pub files: Vec<(String, u64)>,
    pub total_size: u64,
    pub save_root: PathBuf,
}

#[derive(Clone, Debug)]
pub enum FileEvent {
    Status {
        text: String,
        busy: bool,
    },
    Progress {
        direction: Direction,
        done_bytes: u64,
        total_bytes: u64,
        files_done: usize,
        files_total: usize,
    },
    Finished {
        direction: Direction,
        ok: bool,
        text: String,
        saved_dir: Option<PathBuf>,
    },
    PeerRequestedFiles,
}

#[derive(Clone)]
pub struct BridgeConfig {
    pub save_root: PathBuf,
    pub offer_timeout: Duration,
    pub stall_timeout: Duration,
}
impl Default for BridgeConfig {
    fn default() -> Self {
        Self {
            save_root: default_save_root(),
            offer_timeout: Duration::from_secs(120),
            stall_timeout: Duration::from_secs(60),
        }
    }
}

pub fn default_save_root() -> PathBuf {
    std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" })
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir)
        .join("Downloads")
        .join("阿斗远程")
}

pub fn format_size(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = 1024.0 * 1024.0;
    const GB: f64 = 1024.0 * 1024.0 * 1024.0;
    let b = bytes as f64;
    if bytes < 1024 {
        format!("{} B", bytes)
    } else if b < MB {
        format!("{:.1} KB", b / KB)
    } else if b < GB {
        format!("{:.1} MB", b / MB)
    } else {
        format!("{:.2} GB", b / GB)
    }
}

// First active session handle, usable by the sharing strip, drag-and-drop and
// menus without caring whether this PC is the viewer or the host.
pub static ACTIVE: Mutex<Option<FileHandle>> = Mutex::new(None);

pub fn active() -> Option<FileHandle> {
    ACTIVE.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

pub fn send_active(paths: Vec<PathBuf>) -> bool {
    if let Some(h) = active() {
        h.send_paths(paths);
        true
    } else {
        false
    }
}

#[derive(Clone)]
pub struct FileHandle {
    tx: mpsc::Sender<Event>,
    token: Arc<()>,
    prompt: Arc<Mutex<(u64, isize)>>, // (offer_id, hwnd); (0, 0) when none
}
impl FileHandle {
    pub fn send_paths(&self, paths: Vec<PathBuf>) {
        let _ = self.tx.send(Event::Cmd(Cmd::SendPaths(paths)));
    }
    pub fn request_files(&self) {
        let _ = self.tx.send(Event::Cmd(Cmd::RequestFiles));
    }
    pub fn respond(&self, transfer_id: u64, accept: bool) {
        let _ = self
            .tx
            .send(Event::Cmd(Cmd::Respond { transfer_id, accept }));
    }
    pub fn cancel(&self) {
        let _ = self.tx.send(Event::Cmd(Cmd::Cancel));
    }
    pub fn shutdown(&self) {
        self.close_prompt();
        let _ = self.tx.send(Event::Cmd(Cmd::Shutdown));
    }
    pub fn forward_net(&self, kind: u32, data: Vec<u8>) {
        if is_file_msg(kind) {
            let _ = self.tx.send(Event::Net { kind, data });
        }
    }
    // Returns false when this offer is already obsolete (cancelled or timed out)
    // so the prompt window can close itself before ever appearing.
    pub fn attach_prompt(&self, offer_id: u64, hwnd: isize) -> bool {
        let mut g = self.prompt.lock().unwrap_or_else(|e| e.into_inner());
        if g.0 == offer_id {
            g.1 = hwnd;
            true
        } else {
            false
        }
    }
    pub fn detach_prompt(&self, offer_id: u64, hwnd: isize) {
        let mut g = self.prompt.lock().unwrap_or_else(|e| e.into_inner());
        if g.0 == offer_id && (g.1 == hwnd || hwnd == 0) {
            *g = (0, 0);
        }
    }
    pub fn close_prompt(&self) {
        let mut g = self.prompt.lock().unwrap_or_else(|e| e.into_inner());
        let hwnd = g.1;
        *g = (0, 0);
        close_window(hwnd);
    }

    fn prepare_prompt(&self, offer_id: u64) {
        self.close_prompt();
        *self.prompt.lock().unwrap_or_else(|e| e.into_inner()) = (offer_id, 0);
    }
    fn dismiss_prompt(&self, offer_id: u64) {
        let mut g = self.prompt.lock().unwrap_or_else(|e| e.into_inner());
        if g.0 == offer_id {
            let hwnd = g.1;
            *g = (0, 0);
            close_window(hwnd);
        }
    }
}

#[cfg(windows)]
fn close_window(hwnd: isize) {
    if hwnd != 0 {
        unsafe {
            if win::IsWindow(hwnd) != 0 {
                win::PostMessageW(hwnd, win::WM_CLOSE, 0, 0);
            }
        }
    }
}

#[cfg(any(target_os = "macos", target_os = "android"))]
fn close_window(hwnd: isize) {
    crate::ui::cancel_offer(hwnd);
}
#[cfg(any(target_os = "macos", target_os = "android"))]
fn disk_free(path: &Path) -> Option<u64> {
    use std::os::unix::ffi::OsStrExt;
    let name = std::ffi::CString::new(path.as_os_str().as_bytes()).ok()?;
    unsafe {
        let mut st = std::mem::zeroed::<libc::statvfs>();
        if libc::statvfs(name.as_ptr(), &mut st) != 0 {return None;}
        (st.f_bavail as u64).checked_mul(st.f_frsize as u64)
    }
}

pub fn open_folder(path: &Path) {
    let _ = std::process::Command::new(if cfg!(windows) { "explorer.exe" } else { "/usr/bin/open" }).arg(path).spawn();
}

// ---------------- Path safety & collection ----------------

fn clean_segment(raw: &str) -> Result<String, String> {
    if raw.is_empty() || raw == "." || raw == ".." {
        return Err("文件名不合法".into());
    }
    let mut s: String = raw
        .chars()
        .map(|c| {
            if c.is_control() || matches!(c, '<' | '>' | ':' | '"' | '|' | '?' | '*' | '/' | '\\') {
                '_'
            } else {
                c
            }
        })
        .collect();
    let trim = |v: &str| v.trim_end_matches([' ', '.']).to_string();
    s = trim(&s);
    if s.is_empty() {
        s.push('_');
    }
    let stem = s.split('.').next().unwrap_or("").to_ascii_uppercase();
    let reserved = matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || (stem.len() == 4
            && (stem.starts_with("COM") || stem.starts_with("LPT"))
            && matches!(stem.as_bytes()[3], b'1'..=b'9'));
    if reserved {
        s.insert(0, '_');
    }
    if s.chars().count() > MAX_SEGMENT_CHARS {
        s = trim(&s.chars().take(MAX_SEGMENT_CHARS).collect::<String>());
        if s.is_empty() {
            s.push('_');
        }
    }
    Ok(s)
}

pub fn clean_rel_path(raw: &str) -> Result<String, String> {
    if raw.is_empty() || raw.len() > MAX_RAW_NAME_BYTES {
        return Err("文件路径为空或过长".into());
    }
    let bytes = raw.as_bytes();
    if bytes[0] == b'/' || bytes[0] == b'\\' || (bytes.len() >= 2 && bytes[1] == b':') {
        return Err("不允许绝对路径或盘符路径".into());
    }
    let parts: Vec<&str> = raw.split(['/', '\\']).collect();
    if parts.len() > MAX_DEPTH {
        return Err("文件夹层级过深".into());
    }
    let mut cleaned = Vec::with_capacity(parts.len());
    for part in parts {
        if part.is_empty() || part == "." || part == ".." {
            return Err("路径包含非法目录段".into());
        }
        cleaned.push(clean_segment(part)?);
    }
    let joined = cleaned.join("/");
    if joined.chars().count() > MAX_REL_CHARS {
        return Err("文件相对路径过长".into());
    }
    Ok(joined)
}

fn unique_rel(rel: String, used: &mut HashSet<String>) -> String {
    if used.insert(rel.to_lowercase()) {
        return rel;
    }
    let (parent, name) = match rel.rfind('/') {
        Some(i) => (&rel[..=i], &rel[i + 1..]),
        None => ("", rel.as_str()),
    };
    let (stem, ext) = match name.rfind('.') {
        Some(i) if i > 0 => (&name[..i], &name[i..]),
        _ => (name, ""),
    };
    for n in 2..10_000u32 {
        let cand = format!("{}{} ({}){}", parent, stem, n, ext);
        if cand.chars().count() <= MAX_REL_CHARS && used.insert(cand.to_lowercase()) {
            return cand;
        }
    }
    format!("{}{}_{}", parent, stem, used.len())
}

#[derive(Clone, Debug)]
struct SendItem {
    path: PathBuf,
    rel: String,
    size: u64,
}

fn is_link_or_reparse(meta: &fs::Metadata) -> bool {
    #[cfg(windows)]
    { meta.file_type().is_symlink() || meta.file_attributes() & REPARSE_POINT != 0 }
    #[cfg(any(target_os = "macos", target_os = "android"))]
    { meta.file_type().is_symlink() }
}

fn collect_paths(paths: &[PathBuf]) -> Result<Vec<SendItem>, String> {
    let mut out: Vec<SendItem> = Vec::new();
    let mut used: HashSet<String> = HashSet::new();
    let mut skipped_links = 0usize;
    for p in paths {
        collect_entry(p, None, 0, &mut out, &mut used, &mut skipped_links)?;
    }
    if out.is_empty() {
        return Err(if skipped_links > 0 {
            "所选内容中没有可发送的普通文件（已跳过符号链接或目录联接）".into()
        } else {
            "没有可发送的文件".into()
        });
    }
    Ok(out)
}

fn collect_entry(
    p: &Path,
    rel_prefix: Option<&str>,
    depth: usize,
    out: &mut Vec<SendItem>,
    used: &mut HashSet<String>,
    skipped_links: &mut usize,
) -> Result<(), String> {
    if out.len() >= MAX_FILES {
        return Err(format!("单次最多发送 {} 个文件", MAX_FILES));
    }
    if depth > MAX_DEPTH {
        return Err("文件夹层级过深（超过 16 层）".into());
    }
    let meta = fs::symlink_metadata(p).map_err(|_| format!("无法访问：{}", p.display()))?;
    if is_link_or_reparse(&meta) {
        *skipped_links += 1;
        return Ok(());
    }
    if meta.is_file() {
        let base = p
            .file_name()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| "file".into());
        let raw_rel = match rel_prefix {
            Some(prefix) => format!("{}/{}", prefix, base),
            None => base,
        };
        let clean = clean_rel_path(&raw_rel)?;
        let rel = unique_rel(clean, used);
        out.push(SendItem {
            path: p.to_path_buf(),
            rel,
            size: meta.len(),
        });
        return Ok(());
    }
    if meta.is_dir() {
        let base_name = p
            .file_name()
            .map(|s| clean_segment(&s.to_string_lossy()))
            .transpose()?
            .unwrap_or_else(|| clean_segment("文件夹").unwrap());
        let prefix = match rel_prefix {
            Some(prev) => format!("{}/{}", prev, base_name),
            None => base_name,
        };
        if prefix.chars().count() > MAX_REL_CHARS {
            return Err(format!("文件夹路径过长：{}", p.display()));
        }
        let mut entries = Vec::new();
        for entry in fs::read_dir(p).map_err(|_| format!("无法读取文件夹：{}", p.display()))? {
            entries.push(entry.map_err(|_| format!("读取目录项失败：{}", p.display()))?);
        }
        entries.sort_by_key(|e| e.file_name());
        for entry in entries {
            collect_entry(
                &entry.path(),
                Some(&prefix),
                depth + 1,
                out,
                used,
                skipped_links,
            )?;
        }
    }
    Ok(())
}

fn encode_items(items: &[(String, u64)]) -> Vec<u8> {
    let mut out = Vec::with_capacity(64);
    out.extend_from_slice(&(items.len() as u32).to_le_bytes());
    for (rel, size) in items {
        put_u32(&mut out, rel.len() as u32);
        out.extend_from_slice(rel.as_bytes());
        put_u64(&mut out, *size);
    }
    out
}

fn encode_offer(id: u64, items: &[(String, u64)]) -> Vec<u8> {
    let mut out = Vec::with_capacity(16);
    put_u64(&mut out, id);
    out.extend_from_slice(&encode_items(items));
    out
}

fn parse_offer(payload: &[u8]) -> Result<(u64, Vec<(String, u64)>, u64), String> {
    let mut c = Cur::new(payload);
    let id = c.u64().ok_or("报价格式错误")?;
    let count = c.u32().ok_or("报价格式错误")? as usize;
    if id == 0 || count == 0 || count > MAX_FILES {
        return Err("文件数量不合法".into());
    }
    let mut items = Vec::with_capacity(count.min(1024));
    let mut used = HashSet::new();
    let mut total = 0u64;
    for _ in 0..count {
        let n = c.u32().ok_or("报价格式不完整")? as usize;
        if n == 0 || n > MAX_RAW_NAME_BYTES {
            return Err("文件名长度不合法".into());
        }
        let raw = c.take(n).ok_or("报价格式不完整")?;
        let raw_str = std::str::from_utf8(raw).map_err(|_| "文件名编码无效")?;
        let size = c.u64().ok_or("报价格式不完整")?;
        let rel = clean_rel_path(raw_str)?;
        if !used.insert(rel.to_lowercase()) {
            return Err("文件列表包含重复路径".into());
        }
        total = total.checked_add(size).ok_or("文件总大小异常")?;
        items.push((rel, size));
    }
    if !c.done() {
        return Err("报价包含多余数据".into());
    }
    Ok((id, items, total))
}

// ---------------- Wire helpers ----------------

struct Cur<'a> {
    b: &'a [u8],
    p: usize,
}
impl<'a> Cur<'a> {
    fn new(b: &'a [u8]) -> Self {
        Self { b, p: 0 }
    }
    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        let end = self.p.checked_add(n)?;
        if end > self.b.len() {
            return None;
        }
        let s = &self.b[self.p..end];
        self.p = end;
        Some(s)
    }
    fn u8(&mut self) -> Option<u8> {
        Some(self.take(1)?[0])
    }
    fn u32(&mut self) -> Option<u32> {
        Some(u32::from_le_bytes(self.take(4)?.try_into().ok()?))
    }
    fn u64(&mut self) -> Option<u64> {
        Some(u64::from_le_bytes(self.take(8)?.try_into().ok()?))
    }
    fn text(&mut self, max: usize) -> Option<String> {
        let n = self.u32()? as usize;
        if n > max {
            return None;
        }
        let raw = self.take(n)?;
        std::str::from_utf8(raw).ok().map(|s| s.to_owned())
    }
    fn done(&self) -> bool {
        self.p == self.b.len()
    }
}
fn put_u32(out: &mut Vec<u8>, v: u32) {
    out.extend_from_slice(&v.to_le_bytes());
}
fn put_u64(out: &mut Vec<u8>, v: u64) {
    out.extend_from_slice(&v.to_le_bytes());
}
fn put_text(out: &mut Vec<u8>, s: &str) {
    let s = if s.len() > ACK_REASON_MAX {
        &s[..s.floor_char_boundary(ACK_REASON_MAX)]
    } else {
        s
    };
    put_u32(out, s.len() as u32);
    out.extend_from_slice(s.as_bytes());
}
fn text_msg(id: u64, flag: u8, text: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(13 + text.len().min(ACK_REASON_MAX));
    put_u64(&mut out, id);
    out.push(flag);
    put_text(&mut out, text);
    out
}
fn cancel_msg(id: u64, text: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(12 + text.len().min(ACK_REASON_MAX));
    put_u64(&mut out, id);
    put_text(&mut out, text);
    out
}
fn decode_flag_text(payload: &[u8]) -> Option<(u64, u8, String)> {
    let mut c = Cur::new(payload);
    let id = c.u64()?;
    let flag = c.u8()?;
    let text = c.text(ACK_REASON_MAX)?;
    if !c.done() {
        return None;
    }
    Some((id, flag, text))
}
fn decode_id_text(payload: &[u8]) -> Option<(u64, String)> {
    let mut c = Cur::new(payload);
    let id = c.u64()?;
    let text = c.text(ACK_REASON_MAX)?;
    if !c.done() {
        return None;
    }
    Some((id, text))
}

// ---------------- State machine ----------------

trait Transport: Send {
    fn ctrl(&self, kind: u32, payload: &[u8]);
    fn bulk(&self, kind: u32, payload: &[u8]) -> io::Result<()>;
    fn closed(&self) -> bool;
}

struct ChanTransport(Arc<Channel>);
impl Transport for ChanTransport {
    fn ctrl(&self, kind: u32, payload: &[u8]) {
        send_msg(&self.0, kind, payload);
    }
    fn bulk(&self, kind: u32, payload: &[u8]) -> io::Result<()> {
        self.0.send_file_msg(kind, payload)
    }
    fn closed(&self) -> bool {
        self.0.is_closed()
    }
}

enum Cmd {
    SendPaths(Vec<PathBuf>),
    RequestFiles,
    Respond { transfer_id: u64, accept: bool },
    Cancel,
    Shutdown,
}

enum Event {
    Cmd(Cmd),
    Net { kind: u32, data: Vec<u8> },
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Flow {
    Continue,
    Stop,
}

enum Phase {
    Idle,
    OutOffer(SendOffer),
    Send(SendState),
    InOffer(InOffer),
    Recv(RecvState),
}

struct SendOffer {
    id: u64,
    files: Vec<SendItem>,
    total: u64,
    since: Instant,
}

struct SendState {
    id: u64,
    items: Vec<SendItem>,
    idx: usize,
    offset: u64,
    total: u64,
    queued: u64,
    acked: u64,
    files_acked: u32,
    file: Option<File>,
    hasher: Sha256,
    hashes: Vec<[u8; 32]>,
    done_queued: bool,
    last_progress: Instant,
    last_ui: Instant,
}

struct InOffer {
    id: u64,
    files: Vec<(String, u64)>,
    total: u64,
    since: Instant,
}

struct RecvItem {
    rel: String,
    size: u64,
    written: u64,
}

struct RecvState {
    id: u64,
    dir: PathBuf,
    items: Vec<RecvItem>,
    total: u64,
    idx: usize,
    written: u64,
    file: Option<File>,
    hasher: Sha256,
    hashes: Vec<[u8; 32]>,
    last_ack_sent: u64,
    last_progress: Instant,
    last_ui: Instant,
}

pub fn start(
    ch: Arc<Channel>,
    is_host: bool,
    cfg: BridgeConfig,
    confirm: Arc<dyn Fn(IncomingOffer, FileHandle) + Send + Sync>,
    sink: Arc<dyn Fn(FileEvent) + Send + Sync>,
) -> FileHandle {
    let (tx, rx) = mpsc::channel::<Event>();
    let handle = FileHandle {
        tx,
        token: Arc::new(()),
        prompt: Arc::new(Mutex::new((0u64, 0isize))),
    };
    if is_host { *ACTIVE.lock().unwrap_or_else(|e| e.into_inner()) = Some(handle.clone()); }

    if ch.datagrams().is_some() {
        // QUIC only: bulk records live on the dedicated file lanes. On TLS they
        // arrive in recv_msg and are forwarded by the session loop.
        let ch_r = ch.clone();
        let tx_r = handle.tx.clone();
        let _ = thread::Builder::new().name("file-bulk-rx".into()).spawn(move || {
            while !ch_r.is_closed() {
                match tls::recv_file_msg(&ch_r, Some(Duration::from_millis(200))) {
                    Ok((kind, data)) => {
                        if tx_r.send(Event::Net { kind, data }).is_err() {
                            break;
                        }
                    }
                    Err(e) if e.kind() == io::ErrorKind::TimedOut => continue,
                    Err(_) => break,
                }
            }
        });
    }

    let worker_handle = handle.clone();
    let _ = thread::Builder::new().name("file-bridge".into()).spawn(move || {
        let transport = Box::new(ChanTransport(ch));
        let mut engine = Engine::new(
            cfg,
            is_host,
            transport,
            confirm,
            sink,
            worker_handle.clone(),
        );
        loop {
            let mut stop = false;
            while let Ok(ev) = rx.try_recv() {
                if engine.on_event(ev) == Flow::Stop {
                    stop = true;
                    break;
                }
            }
            if stop || !engine.alive {
                break;
            }
            let again = engine.pump_and_tick();
            if !engine.alive {
                break;
            }
            if !again {
                match rx.recv_timeout(Duration::from_millis(50)) {
                    Ok(ev) => {
                        if engine.on_event(ev) == Flow::Stop {
                            break;
                        }
                    }
                    Err(mpsc::RecvTimeoutError::Timeout) => {}
                    Err(mpsc::RecvTimeoutError::Disconnected) => break,
                }
            }
        }
        engine.shutdown();
        worker_handle.close_prompt();
        let mut g = ACTIVE.lock().unwrap_or_else(|e| e.into_inner());
        if g.as_ref().is_some_and(|cur| Arc::ptr_eq(&cur.token, &worker_handle.token)) {
            *g = None;
        }
    });
    handle
}

struct Engine {
    cfg: BridgeConfig,
    is_host: bool,
    transport: Box<dyn Transport>,
    confirm: Arc<dyn Fn(IncomingOffer, FileHandle) + Send + Sync>,
    sink: Arc<dyn Fn(FileEvent) + Send + Sync>,
    prompt_handle: FileHandle,
    phase: Phase,
    last_out_request: Option<(u64, Instant)>,
    last_in_request: Option<Instant>,
    alive: bool,
    buf: Vec<u8>,
}

fn next_id() -> u64 {
    rand::random::<u64>() | 1
}

#[cfg(windows)]
fn disk_free(path: &Path) -> Option<u64> {
    let w = win::wide(&path.to_string_lossy());
    let mut avail = 0u64;
    let ok = unsafe { win::GetDiskFreeSpaceExW(w.as_ptr(), &mut avail, std::ptr::null_mut(), std::ptr::null_mut()) };
    if ok != 0 {
        Some(avail)
    } else {
        None
    }
}

impl Engine {
    fn new(
        cfg: BridgeConfig,
        is_host: bool,
        transport: Box<dyn Transport>,
        confirm: Arc<dyn Fn(IncomingOffer, FileHandle) + Send + Sync>,
        sink: Arc<dyn Fn(FileEvent) + Send + Sync>,
        prompt_handle: FileHandle,
    ) -> Self {
        Self {
            cfg,
            is_host,
            transport,
            confirm,
            sink,
            prompt_handle,
            phase: Phase::Idle,
            last_out_request: None,
            last_in_request: None,
            alive: true,
            buf: vec![0u8; CHUNK_SIZE],
        }
    }

    fn status(&self, text: impl Into<String>, busy: bool) {
        (self.sink)(FileEvent::Status {
            text: text.into(),
            busy,
        });
    }

    fn cleanup_recv_dir(&self, dir: &Path) {
        // Never remove anything except a direct child directory that this
        // transfer itself created inside the configured receive root.
        if dir != self.cfg.save_root && dir.parent() == Some(self.cfg.save_root.as_path()) {
            let _ = fs::remove_dir_all(dir);
        }
    }

    fn shutdown(&mut self) {
        self.alive = false;
        let old = std::mem::replace(&mut self.phase, Phase::Idle);
        match old {
            Phase::Recv(mut st) => {
                st.file = None;
                self.cleanup_recv_dir(&st.dir);
            }
            Phase::InOffer(o) => self.prompt_handle.dismiss_prompt(o.id),
            _ => {}
        }
        self.prompt_handle.close_prompt();
    }

    fn on_event(&mut self, ev: Event) -> Flow {
        if !self.alive {
            return Flow::Stop;
        }
        match ev {
            Event::Cmd(Cmd::Shutdown) => {
                self.shutdown();
                return Flow::Stop;
            }
            Event::Cmd(cmd) => self.on_cmd(cmd),
            Event::Net { kind, data } => self.on_net(kind, &data),
        }
        if self.transport.closed() {
            self.on_disconnect();
            return Flow::Stop;
        }
        Flow::Continue
    }

    fn on_disconnect(&mut self) {
        let dir = match &self.phase {
            Phase::OutOffer(_) | Phase::Send(_) => Some(Direction::Send),
            Phase::InOffer(_) | Phase::Recv(_) => Some(Direction::Receive),
            Phase::Idle => None,
        };
        self.alive = false;
        self.shutdown();
        if let Some(direction) = dir {
            (self.sink)(FileEvent::Finished {
                direction,
                ok: false,
                text: "连接已断开，文件传输已终止".into(),
                saved_dir: None,
            });
        }
    }

    fn phase_busy(&self) -> bool {
        !matches!(self.phase, Phase::Idle)
    }

    fn on_cmd(&mut self, cmd: Cmd) {
        match cmd {
            Cmd::SendPaths(paths) => self.start_offer(paths),
            Cmd::RequestFiles => self.request_files(),
            Cmd::Respond { transfer_id, accept } => self.respond_offer(transfer_id, accept),
            Cmd::Cancel => self.local_cancel(),
            Cmd::Shutdown => unreachable!(),
        }
    }

    fn start_offer(&mut self, paths: Vec<PathBuf>) {
        if self.phase_busy() {
            self.status("当前有文件传输正在进行，请完成或取消后再试", true);
            return;
        }
        let items = match collect_paths(&paths) {
            Ok(items) => items,
            Err(e) => {
                self.status(e, false);
                return;
            }
        };
        let id = next_id();
        let metas: Vec<(String, u64)> = items.iter().map(|f| (f.rel.clone(), f.size)).collect();
        let total = items.iter().map(|f| f.size).sum();
        self.transport.ctrl(FILE_OFFER, &encode_offer(id, &metas));
        self.phase = Phase::OutOffer(SendOffer {
            id,
            files: items,
            total,
            since: Instant::now(),
        });
        self.status(
            format!(
                "等待对方确认接收 {} 个文件（{}）…",
                metas.len(),
                format_size(total)
            ),
            true,
        );
    }

    fn request_files(&mut self) {
        if self.phase_busy() {
            self.status("当前正在传输文件，请完成或取消后再请求文件", true);
            return;
        }
        let req_id = next_id();
        self.transport.ctrl(FILE_REQUEST, &req_id.to_le_bytes());
        self.last_out_request = Some((req_id, Instant::now()));
        self.status("已向对端发送文件请求，等待对方选择文件…", false);
    }

    fn respond_offer(&mut self, id: u64, accept: bool) {
        if !matches!(&self.phase, Phase::InOffer(o) if o.id == id) {
            return; // stale dialog response after cancel/timeout
        }
        let Phase::InOffer(o) = std::mem::replace(&mut self.phase, Phase::Idle) else {
            return;
        };
        self.prompt_handle.detach_prompt(id, 0);
        if !accept {
            self.transport.ctrl(
                FILE_DECISION,
                &text_msg(id, 0, "接收方拒绝了文件接收"),
            );
            (self.sink)(FileEvent::Finished {
                direction: Direction::Receive,
                ok: false,
                text: "已拒绝文件接收".into(),
                saved_dir: None,
            });
            return;
        }
        if fs::create_dir_all(&self.cfg.save_root).is_err() {
            self.transport
                .ctrl(FILE_DECISION, &text_msg(id, 0, "接收方无法创建保存目录"));
            self.recv_failed_local("无法创建保存目录，已取消接收");
            return;
        }
        if let Some(avail) = disk_free(&self.cfg.save_root) {
            if avail < o.total {
                self.transport.ctrl(
                    FILE_DECISION,
                    &text_msg(id, 0, "接收方磁盘空间不足，无法接收这些文件"),
                );
                self.recv_failed_local("本机磁盘空间不足，无法接收这些文件");
                return;
            }
        }
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let mut dir_opt = None;
        for n in 0..1000u32 {
            let cand = self
                .cfg
                .save_root
                .join(format!("{}_{:x}_{}", stamp, id & 0xffff, n));
            match fs::create_dir(&cand) {
                Ok(()) => {
                    dir_opt = Some(cand);
                    break;
                }
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(_) => break,
            }
        }
        let Some(dir) = dir_opt else {
            self.transport
                .ctrl(FILE_DECISION, &text_msg(id, 0, "接收方无法创建接收文件夹"));
            self.recv_failed_local("无法创建本次接收文件夹");
            return;
        };
        let items: Vec<RecvItem> = o
            .files
            .into_iter()
            .map(|(rel, size)| RecvItem {
                rel,
                size,
                written: 0,
            })
            .collect();
        let count = items.len();
        let mut st = RecvState {
            id,
            dir,
            items,
            total: o.total,
            idx: 0,
            written: 0,
            file: None,
            hasher: Sha256::new(),
            hashes: Vec::with_capacity(count),
            last_ack_sent: 0,
            last_progress: Instant::now(),
            last_ui: Instant::now() - Duration::from_millis(300),
        };
        if self.prepare_next_recv_file(&mut st).is_err() {
            self.cleanup_recv_dir(&st.dir);
            self.transport.ctrl(
                FILE_DECISION,
                &text_msg(id, 0, "接收方无法创建文件（可能被占用或权限不足）"),
            );
            self.recv_failed_local("无法创建接收文件（可能被占用或权限不足）");
            return;
        }
        // State must be active before the peer can possibly send FILE_CHUNK.
        self.phase = Phase::Recv(st);
        self.transport
            .ctrl(FILE_DECISION, &text_msg(id, 1, ""));
        self.status(format!("正在接收 {} 个文件…", count), true);
        self.emit_recv_progress();
    }

    fn recv_failed_local(&self, text: &str) {
        (self.sink)(FileEvent::Finished {
            direction: Direction::Receive,
            ok: false,
            text: text.into(),
            saved_dir: None,
        });
    }

    // Close the previous file (if still open without finalizing, caller finalizes
    // first) and create/open the next non-empty file. Zero-byte files are created
    // on disk immediately and hashed as empty content so they exist for real.
    fn prepare_next_recv_file(&self, st: &mut RecvState) -> Result<(), String> {
        st.file = None;
        while st.idx < st.items.len() {
            let rel = st.items[st.idx].rel.clone();
            let size = st.items[st.idx].size;
            let full = st.dir.join(&rel);
            if !full.starts_with(&st.dir) || full == st.dir {
                return Err("路径越界".into());
            }
            if let Some(parent) = full.parent() {
                fs::create_dir_all(parent).map_err(|_| "创建子目录失败")?;
            }
            let f = File::create(&full).map_err(|_| "创建文件失败")?;
            if size == 0 {
                f.sync_all().map_err(|_| "写入磁盘失败")?;
                drop(f);
                st.hashes.push(Sha256::digest(&[]).into());
                st.items[st.idx].written = 0;
                st.idx += 1;
                continue;
            }
            st.hasher = Sha256::new();
            st.file = Some(f);
            return Ok(());
        }
        Ok(())
    }

    fn local_cancel(&mut self) {
        let old = std::mem::replace(&mut self.phase, Phase::Idle);
        match old {
            Phase::Idle => {
                self.phase = Phase::Idle;
                if self.last_out_request.take().is_some() {
                    self.status("已取消等待对方选择文件", false);
                }
            }
            Phase::OutOffer(o) => {
                self.transport.ctrl(
                    FILE_CANCEL,
                    &cancel_msg(o.id, "发送方已取消本次文件发送"),
                );
                (self.sink)(FileEvent::Finished {
                    direction: Direction::Send,
                    ok: false,
                    text: "已取消文件发送".into(),
                    saved_dir: None,
                });
            }
            Phase::Send(s) => {
                self.transport.ctrl(
                    FILE_CANCEL,
                    &cancel_msg(s.id, "发送方已取消本次文件发送"),
                );
                (self.sink)(FileEvent::Finished {
                    direction: Direction::Send,
                    ok: false,
                    text: "已取消文件发送".into(),
                    saved_dir: None,
                });
            }
            Phase::InOffer(o) => {
                self.prompt_handle.dismiss_prompt(o.id);
                self.transport.ctrl(
                    FILE_DECISION,
                    &text_msg(o.id, 0, "接收方拒绝了文件接收"),
                );
                self.recv_failed_local("已拒绝文件接收");
            }
            Phase::Recv(mut st) => {
                st.file = None;
                self.cleanup_recv_dir(&st.dir);
                self.transport.ctrl(
                    FILE_CANCEL,
                    &cancel_msg(st.id, "接收方已取消本次文件接收"),
                );
                self.recv_failed_local("已取消文件接收，未完成的文件已清理");
            }
        }
    }

    fn on_net(&mut self, kind: u32, payload: &[u8]) {
        match kind {
            FILE_REQUEST => self.on_request(payload),
            FILE_REQUEST_ACK => self.on_request_ack(payload),
            FILE_OFFER => self.on_offer(payload),
            FILE_DECISION => self.on_decision(payload),
            FILE_CHUNK => self.on_chunk(payload),
            FILE_DONE => self.on_done(payload),
            FILE_PROGRESS => self.on_progress(payload),
            FILE_RESULT => self.on_result(payload),
            FILE_CANCEL => self.on_cancel(payload),
            _ => {}
        }
    }

    fn on_request(&mut self, payload: &[u8]) {
        let mut c = Cur::new(payload);
        let (Some(req_id), true) = (c.u64(), c.done()) else {
            return;
        };
        if req_id == 0 {
            return;
        }
        if self.phase_busy() {
            self.transport.ctrl(
                FILE_REQUEST_ACK,
                &text_msg(req_id, 0, "对方正在传输其他文件，请稍后再试"),
            );
            return;
        }
        if self
            .last_in_request
            .is_some_and(|t| t.elapsed() < Duration::from_secs(3))
        {
            self.transport
                .ctrl(FILE_REQUEST_ACK, &text_msg(req_id, 1, ""));
            return;
        }
        self.last_in_request = Some(Instant::now());
        self.transport
            .ctrl(FILE_REQUEST_ACK, &text_msg(req_id, 1, ""));
        (self.sink)(FileEvent::PeerRequestedFiles);
    }

    fn on_request_ack(&mut self, payload: &[u8]) {
        let Some((req_id, ok, text)) = decode_flag_text(payload) else {
            return;
        };
        if self.last_out_request.is_some_and(|(id, _)| id == req_id) {
            self.last_out_request = None;
            let msg = if !text.is_empty() {
                text
            } else if ok != 0 {
                "对方已收到请求，正在选择文件…".into()
            } else {
                "对方暂时无法选择文件".into()
            };
            self.status(msg, false);
        }
    }

    fn on_offer(&mut self, payload: &[u8]) {
        let fallback_id = payload
            .get(..8)
            .map(|b| u64::from_le_bytes(b.try_into().unwrap()))
            .unwrap_or(0);
        let (id, files, total) = match parse_offer(payload) {
            Ok(v) => v,
            Err(_) => {
                if fallback_id != 0 {
                    self.transport.ctrl(
                        FILE_DECISION,
                        &text_msg(fallback_id, 0, "接收方无法接收该文件列表（路径不合法或存在重复项）"),
                    );
                }
                return;
            }
        };
        match &self.phase {
            Phase::Idle => {}
            Phase::OutOffer(_) if self.is_host => {
                // Simultaneous offers (glare): viewer's offer takes precedence.
                // Host withdraws its own offer and handles the viewer's offer.
                let Phase::OutOffer(our) = std::mem::replace(&mut self.phase, Phase::Idle) else {
                    unreachable!()
                };
                self.transport.ctrl(
                    FILE_CANCEL,
                    &cancel_msg(our.id, "对方正在向你发送文件，请先处理接收"),
                );
            }
            Phase::OutOffer(_) => {
                self.transport.ctrl(
                    FILE_DECISION,
                    &text_msg(id, 0, "对方正在向你发送文件，请先处理对方的发送请求"),
                );
                return;
            }
            _ => {
                self.transport.ctrl(
                    FILE_DECISION,
                    &text_msg(id, 0, "接收方正忙，请稍后再发"),
                );
                return;
            }
        }
        let count = files.len();
        self.phase = Phase::InOffer(InOffer {
            id,
            files: files.clone(),
            total,
            since: Instant::now(),
        });
        self.prompt_handle.prepare_prompt(id);
        (self.confirm)(
            IncomingOffer {
                peer:None,
                transfer_id: id,
                files,
                total_size: total,
                save_root: self.cfg.save_root.clone(),
            },
            self.prompt_handle.clone(),
        );
        self.status(
            format!(
                "对方想发送 {} 个文件（{}），等待本机确认",
                count,
                format_size(total)
            ),
            true,
        );
    }

    fn on_decision(&mut self, payload: &[u8]) {
        let Some((id, accept, text)) = decode_flag_text(payload) else {
            return;
        };
        if !matches!(&self.phase, Phase::OutOffer(o) if o.id == id) {
            return;
        }
        let Phase::OutOffer(o) = std::mem::replace(&mut self.phase, Phase::Idle) else {
            return;
        };
        if accept != 0 {
            let count = o.files.len();
            self.phase = Phase::Send(SendState {
                id: o.id,
                items: o.files,
                idx: 0,
                offset: 0,
                total: o.total,
                queued: 0,
                acked: 0,
                files_acked: 0,
                file: None,
                hasher: Sha256::new(),
                hashes: Vec::with_capacity(count),
                done_queued: false,
                last_progress: Instant::now(),
                last_ui: Instant::now() - Duration::from_millis(300),
            });
            self.status(format!("对方已接收，开始发送 {} 个文件…", count), true);
        } else {
            (self.sink)(FileEvent::Finished {
                direction: Direction::Send,
                ok: false,
                text: if text.is_empty() {
                    "对方未接收本次文件发送".into()
                } else {
                    text
                },
                saved_dir: None,
            });
        }
    }

    fn abort_send(&mut self, local_text: &str, peer_text: &str) {
        if let Phase::Send(s) = std::mem::replace(&mut self.phase, Phase::Idle) {
            self.transport
                .ctrl(FILE_CANCEL, &cancel_msg(s.id, peer_text));
        }
        if self.transport.closed() {
            self.alive = false;
        }
        (self.sink)(FileEvent::Finished {
            direction: Direction::Send,
            ok: false,
            text: local_text.into(),
            saved_dir: None,
        });
    }

    fn abort_recv(&mut self, peer_text: &str, local_text: &str) {
        if let Phase::Recv(mut st) = std::mem::replace(&mut self.phase, Phase::Idle) {
            st.file = None; // close handle before deleting files on Windows
            self.cleanup_recv_dir(&st.dir);
            self.transport
                .ctrl(FILE_CANCEL, &cancel_msg(st.id, peer_text));
        }
        self.recv_failed_local(local_text);
    }

    fn on_chunk(&mut self, payload: &[u8]) {
        if !matches!(&self.phase, Phase::Recv(st) if st.id == chunk_id(payload)) {
            return;
        }
        if payload.len() < 20 {
            self.abort_recv("接收方数据异常，本次文件发送已中止", "接收数据异常，已清理未完成的文件");
            return;
        }
        let idx = u32::from_le_bytes(payload[8..12].try_into().unwrap()) as usize;
        let offset = u64::from_le_bytes(payload[12..20].try_into().unwrap());
        let data = &payload[20..];
        let mut st = match std::mem::replace(&mut self.phase, Phase::Idle) {
            Phase::Recv(st) => st,
            other => {
                self.phase = other;
                return;
            }
        };
        let valid = idx == st.idx
            && st.idx < st.items.len()
            && offset == st.items[st.idx].written
            && !data.is_empty()
            && offset.saturating_add(data.len() as u64) <= st.items[st.idx].size
            && st.file.is_some();
        if !valid {
            self.phase = Phase::Recv(st);
            self.abort_recv(
                "接收方数据异常，本次文件发送已中止",
                "接收数据顺序或长度异常，已清理未完成的文件",
            );
            return;
        }
        let n = data.len() as u64;
        if st.file.as_mut().unwrap().write_all(data).is_err() {
            self.phase = Phase::Recv(st);
            self.abort_recv(
                "接收方写入磁盘失败，本次文件发送已中止",
                "写入磁盘失败（可能磁盘空间不足），已清理未完成的文件",
            );
            return;
        }
        st.hasher.update(data);
        st.items[st.idx].written += n;
        st.written += n;
        st.last_progress = Instant::now();
        let mut file_finished = false;
        if st.items[st.idx].written == st.items[st.idx].size {
            file_finished = true;
            if let Some(f) = st.file.take() {
                if f.sync_all().is_err() {
                    self.phase = Phase::Recv(st);
                    self.abort_recv(
                        "接收方写入磁盘失败，本次文件发送已中止",
                        "文件写入磁盘失败，已清理未完成的文件",
                    );
                    return;
                }
            }
            st.hashes.push(std::mem::replace(&mut st.hasher, Sha256::new()).finalize().into());
            st.idx += 1;
            if self.prepare_next_recv_file(&mut st).is_err() {
                self.phase = Phase::Recv(st);
                self.abort_recv(
                    "接收方无法写入后续文件，本次文件发送已中止",
                    "无法创建后续文件，已清理未完成的文件",
                );
                return;
            }
        }
        let ack_now = file_finished
            || st.written.saturating_sub(st.last_ack_sent) >= ACK_STEP
            || st.written == st.total;
        if ack_now {
            self.send_progress_ack(&st);
            st.last_ack_sent = st.written;
        }
        let emit_now = file_finished || st.last_ui.elapsed() >= Duration::from_millis(200);
        if emit_now {
            st.last_ui = Instant::now();
        }
        let progress = (
            st.written,
            st.total,
            st.hashes.len(),
            st.items.len(),
        );
        self.phase = Phase::Recv(st);
        if emit_now {
            (self.sink)(FileEvent::Progress {
                direction: Direction::Receive,
                done_bytes: progress.0,
                total_bytes: progress.1,
                files_done: progress.2,
                files_total: progress.3,
            });
        }
    }

    fn send_progress_ack(&self, st: &RecvState) {
        self.transport.ctrl(
            FILE_PROGRESS,
            &progress_payload(st.id, st.written, st.hashes.len() as u32),
        );
    }

    fn emit_recv_progress(&self) {
        if let Phase::Recv(st) = &self.phase {
            (self.sink)(FileEvent::Progress {
                direction: Direction::Receive,
                done_bytes: st.written,
                total_bytes: st.total,
                files_done: st.hashes.len(),
                files_total: st.items.len(),
            });
        }
    }

    fn on_done(&mut self, payload: &[u8]) {
        if !matches!(&self.phase, Phase::Recv(st) if st.id == chunk_id(payload)) {
            return;
        }
        let id = chunk_id(payload);
        let mut c = Cur::new(&payload[8..]);
        let count = c.u32().unwrap_or(u32::MAX) as usize;
        let expected: Option<Vec<[u8; 32]>> = if count > MAX_FILES {
            None
        } else {
            let mut v = Vec::with_capacity(count);
            for _ in 0..count {
                match c.take(32).and_then(|b| b.try_into().ok()) {
                    Some(arr) => v.push(arr),
                    None => return self.fail_hash(id),
                }
            }
            if c.done() {
                Some(v)
            } else {
                None
            }
        };
        let ok = matches!(&self.phase, Phase::Recv(st)
            if st.id == id
                && st.file.is_none()
                && st.idx == st.items.len()
                && st.written == st.total
                && st.hashes.len() == st.items.len()
                && expected.as_ref().is_some_and(|exp| exp == &st.hashes));
        let Phase::Recv(st) = std::mem::replace(&mut self.phase, Phase::Idle) else {
            return;
        };
        if ok {
            self.transport
                .ctrl(FILE_RESULT, &text_msg(id, 1, ""));
            (self.sink)(FileEvent::Finished {
                direction: Direction::Receive,
                ok: true,
                text: format!(
                    "已接收全部 {} 个文件并通过完整性校验，保存在 {}",
                    st.items.len(),
                    st.dir.display()
                ),
                saved_dir: Some(st.dir),
            });
        } else {
            self.fail_hash_cleanup(st);
        }
    }

    fn fail_hash(&mut self, id: u64) {
        if let Phase::Recv(st) = std::mem::replace(&mut self.phase, Phase::Idle) {
            if st.id == id {
                self.fail_hash_cleanup(st);
            }
        }
    }

    fn fail_hash_cleanup(&mut self, mut st: RecvState) {
        st.file = None;
        self.cleanup_recv_dir(&st.dir);
        self.transport.ctrl(
            FILE_RESULT,
            &text_msg(st.id, 0, "接收方校验文件完整性失败（文件不完整或损坏），未保留文件"),
        );
        self.recv_failed_local("文件完整性校验未通过，已清理未完整接收的文件");
    }

    fn on_progress(&mut self, payload: &[u8]) {
        let mut c = Cur::new(payload);
        let (Some(id), Some(bytes), Some(files_done), true) =
            (c.u64(), c.u64(), c.u32(), c.done())
        else {
            return;
        };
        let mut emit = false;
        if let Phase::Send(s) = &mut self.phase {
            if s.id == id {
                let next = bytes.min(s.queued);
                let nf = files_done.min(s.items.len() as u32);
                if next > s.acked || nf > s.files_acked {
                    s.acked = next;
                    s.files_acked = s.files_acked.max(nf);
                    s.last_progress = Instant::now();
                    if next == s.total || s.last_ui.elapsed() >= Duration::from_millis(200) {
                        s.last_ui = Instant::now();
                        emit = true;
                    }
                }
            }
        }
        if emit {
            self.emit_send_progress();
        }
    }

    fn emit_send_progress(&self) {
        if let Phase::Send(s) = &self.phase {
            (self.sink)(FileEvent::Progress {
                direction: Direction::Send,
                done_bytes: s.acked.min(s.total),
                total_bytes: s.total,
                files_done: s.files_acked as usize,
                files_total: s.items.len(),
            });
        }
    }

    fn on_result(&mut self, payload: &[u8]) {
        let Some((id, ok, text)) = decode_flag_text(payload) else {
            return;
        };
        if !matches!(&self.phase, Phase::Send(s) if s.id == id) {
            return;
        }
        let Phase::Send(s) = std::mem::replace(&mut self.phase, Phase::Idle) else {
            return;
        };
        if ok != 0 && s.done_queued {
            (self.sink)(FileEvent::Finished {
                direction: Direction::Send,
                ok: true,
                text: format!(
                    "对方已接收全部 {} 个文件（{}），SHA256 校验通过",
                    s.items.len(),
                    format_size(s.total)
                ),
                saved_dir: None,
            });
        } else if ok != 0 {
            self.transport.ctrl(
                FILE_CANCEL,
                &cancel_msg(s.id, "接收方流程异常，本次发送已终止"),
            );
            (self.sink)(FileEvent::Finished {
                direction: Direction::Send,
                ok: false,
                text: "对方提前结束接收，文件未完整送达".into(),
                saved_dir: None,
            });
        } else {
            (self.sink)(FileEvent::Finished {
                direction: Direction::Send,
                ok: false,
                text: if text.is_empty() {
                    "对方未能完整接收文件，已取消本次发送".into()
                } else {
                    text
                },
                saved_dir: None,
            });
        }
    }

    fn on_cancel(&mut self, payload: &[u8]) {
        let Some((id, text)) = decode_id_text(payload) else {
            return;
        };
        let matched = match &self.phase {
            Phase::OutOffer(o) => o.id == id,
            Phase::Send(s) => s.id == id,
            Phase::InOffer(o) => o.id == id,
            Phase::Recv(st) => st.id == id,
            Phase::Idle => false,
        };
        if !matched {
            return;
        }
        match std::mem::replace(&mut self.phase, Phase::Idle) {
            Phase::InOffer(o) => {
                self.prompt_handle.dismiss_prompt(o.id);
                (self.sink)(FileEvent::Finished {
                    direction: Direction::Receive,
                    ok: false,
                    text: if text.is_empty() {
                        "对方取消了文件发送".into()
                    } else {
                        text
                    },
                    saved_dir: None,
                });
            }
            Phase::Recv(mut st) => {
                st.file = None;
                self.cleanup_recv_dir(&st.dir);
                (self.sink)(FileEvent::Finished {
                    direction: Direction::Receive,
                    ok: false,
                    text: if text.is_empty() {
                        "对方取消了本次文件传输".into()
                    } else {
                        text
                    },
                    saved_dir: None,
                });
            }
            Phase::OutOffer(_) | Phase::Send(_) => {
                (self.sink)(FileEvent::Finished {
                    direction: Direction::Send,
                    ok: false,
                    text: if text.is_empty() {
                        "对方取消了本次文件接收".into()
                    } else {
                        text
                    },
                    saved_dir: None,
                });
            }
            Phase::Idle => {}
        }
    }

    // Returns true when useful work was done and the loop should run again
    // immediately rather than sleeping on the event channel.
    fn pump_and_tick(&mut self) -> bool {
        if !self.alive {
            return false;
        }
        if self.transport.closed() {
            self.on_disconnect();
            return false;
        }
        // Offer / stall timers.
        let mut timed_out_offer: Option<(u64, bool)> = None;
        match &self.phase {
            Phase::OutOffer(o) if o.since.elapsed() >= self.cfg.offer_timeout => {
                timed_out_offer = Some((o.id, true));
            }
            Phase::InOffer(o) if o.since.elapsed() >= self.cfg.offer_timeout => {
                timed_out_offer = Some((o.id, false));
            }
            _ => {}
        }
        if let Some((id, we_are_sender)) = timed_out_offer {
            if we_are_sender {
                self.phase = Phase::Idle;
                self.transport.ctrl(
                    FILE_CANCEL,
                    &cancel_msg(id, "接收确认超时，本次文件发送已取消"),
                );
                (self.sink)(FileEvent::Finished {
                    direction: Direction::Send,
                    ok: false,
                    text: "对方确认超时，已取消文件发送".into(),
                    saved_dir: None,
                });
            } else {
                self.phase = Phase::Idle;
                self.prompt_handle.dismiss_prompt(id);
                self.transport.ctrl(
                    FILE_DECISION,
                    &text_msg(id, 0, "接收方确认超时，已自动拒绝"),
                );
                self.recv_failed_local("接收确认超时，已自动拒绝文件");
            }
            return false;
        }
        let stalled = match &self.phase {
            Phase::Send(s) => s.last_progress.elapsed() >= self.cfg.stall_timeout,
            Phase::Recv(st) => st.last_progress.elapsed() >= self.cfg.stall_timeout,
            _ => false,
        };
        if stalled {
            match &self.phase {
                Phase::Send(_) => {
                    self.abort_send(
                        "发送超时（长时间未收到对方落盘确认），已取消",
                        "发送方超时未收到落盘进度，已取消本次文件传输",
                    );
                }
                Phase::Recv(_) => {
                    self.abort_recv(
                        "接收方超时未收到数据，已取消本次文件传输",
                        "接收超时（长时间未收到数据），已清理未完成的文件",
                    );
                }
                _ => {}
            }
            return false;
        }
        self.pump_send()
    }

    fn pump_send(&mut self) -> bool {
        let mut s = match std::mem::replace(&mut self.phase, Phase::Idle) {
            Phase::Send(s) => s,
            other => {
                self.phase = other;
                return false;
            }
        };
        if s.done_queued {
            self.phase = Phase::Send(s);
            return false;
        }
        let mut did_work = false;
        let mut fatal_local: Option<&str> = None;
        for _ in 0..SEND_BATCH_CHUNKS {
            if s.queued.saturating_sub(s.acked) >= WINDOW_BYTES {
                break;
            }
            while s.idx < s.items.len() && s.offset == s.items[s.idx].size {
                s.file = None;
                s.hashes.push(std::mem::replace(&mut s.hasher, Sha256::new()).finalize().into());
                s.idx += 1;
                s.offset = 0;
            }
            if s.idx >= s.items.len() {
                let mut done = Vec::with_capacity(12 + 32 * s.hashes.len());
                put_u64(&mut done, s.id);
                put_u32(&mut done, s.hashes.len() as u32);
                for h in &s.hashes {
                    done.extend_from_slice(h);
                }
                match self.transport.bulk(FILE_DONE, &done) {
                    Ok(()) => {
                        s.done_queued = true;
                        s.last_progress = Instant::now();
                        did_work = true;
                    }
                    Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
                    Err(_) => {
                        fatal_local = Some("连接已断开，文件发送未完成");
                    }
                }
                break;
            }
            if s.file.is_none() {
                match File::open(&s.items[s.idx].path) {
                    Ok(f) => s.file = Some(f),
                    Err(_) => {
                        fatal_local = Some("源文件无法读取，已取消本次发送");
                        break;
                    }
                }
            }
            let offset = s.offset;
            let rem = s.items[s.idx].size - offset;
            let want = rem.min(CHUNK_SIZE as u64) as usize;
            // Seek explicitly so a WouldBlock retry never skips bytes that were
            // read into the buffer but not accepted by the transport queue.
            if s.file.as_mut().unwrap().seek(SeekFrom::Start(offset)).is_err() {
                fatal_local = Some("读取源文件失败，已取消本次发送");
                break;
            }
            let n = match s.file.as_mut().unwrap().read(&mut self.buf[..want]) {
                Ok(0) => {
                    fatal_local = Some("源文件在发送时发生变化（长度缩短），已取消本次发送");
                    break;
                }
                Ok(n) => n,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(_) => {
                    fatal_local = Some("读取源文件失败，已取消本次发送");
                    break;
                }
            };
            let mut packet = Vec::with_capacity(20 + n);
            put_u64(&mut packet, s.id);
            put_u32(&mut packet, s.idx as u32);
            put_u64(&mut packet, offset);
            packet.extend_from_slice(&self.buf[..n]);
            match self.transport.bulk(FILE_CHUNK, &packet) {
                Ok(()) => {
                    s.hasher.update(&self.buf[..n]);
                    s.offset += n as u64;
                    s.queued += n as u64;
                    s.last_progress = Instant::now();
                    did_work = true;
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
                Err(_) => {
                    fatal_local = Some("连接已断开，文件发送未完成");
                    break;
                }
            }
        }
        let emit = s.last_ui.elapsed() >= Duration::from_millis(200)
            || (s.done_queued && s.acked == s.total);
        if emit {
            s.last_ui = Instant::now();
        }
        let progress = (
            s.acked.min(s.total),
            s.total,
            s.files_acked as usize,
            s.items.len(),
        );
        let done_now = s.done_queued;
        self.phase = Phase::Send(s);
        if emit {
            (self.sink)(FileEvent::Progress {
                direction: Direction::Send,
                done_bytes: progress.0,
                total_bytes: progress.1,
                files_done: progress.2,
                files_total: progress.3,
            });
        }
        if let Some(text) = fatal_local {
            self.abort_send(text, "发送方读取文件或连接失败，已取消本次发送");
            return false;
        }
        did_work && !done_now
    }
}

fn chunk_id(payload: &[u8]) -> u64 {
    payload
        .get(..8)
        .map(|b| u64::from_le_bytes(b.try_into().unwrap()))
        .unwrap_or(0)
}

fn progress_payload(id: u64, bytes: u64, files_done: u32) -> Vec<u8> {
    let mut out = Vec::with_capacity(20);
    put_u64(&mut out, id);
    put_u64(&mut out, bytes);
    put_u32(&mut out, files_done);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::Mutex;

    struct TempDir(PathBuf);
    impl TempDir {
        fn new(tag: &str) -> Self {
            static SEQ: AtomicUsize = AtomicUsize::new(0);
            let n = SEQ.fetch_add(1, Ordering::Relaxed);
            let p = std::env::temp_dir().join(format!(
                "adou-ft-test-{}-{}-{}",
                std::process::id(),
                n,
                tag
            ));
            let _ = fs::remove_dir_all(&p);
            fs::create_dir_all(&p).unwrap();
            Self(p)
        }
        fn sub(&self, name: &str) -> PathBuf {
            self.0.join(name)
        }
    }
    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[derive(Default)]
    struct Wire {
        ctrl: Vec<(u32, Vec<u8>)>,
        bulk: Vec<(u32, Vec<u8>)>,
    }
    struct MockTransport {
        out: Arc<Mutex<Wire>>,
        closed: Arc<AtomicBool>,
    }
    impl Transport for MockTransport {
        fn ctrl(&self, kind: u32, payload: &[u8]) {
            self.out.lock().unwrap().ctrl.push((kind, payload.to_vec()));
        }
        fn bulk(&self, kind: u32, payload: &[u8]) -> io::Result<()> {
            self.out.lock().unwrap().bulk.push((kind, payload.to_vec()));
            Ok(())
        }
        fn closed(&self) -> bool {
            self.closed.load(Ordering::SeqCst)
        }
    }

    struct Harness {
        engine: Engine,
        out: Arc<Mutex<Wire>>,
        events: Arc<Mutex<Vec<FileEvent>>>,
        offers: Arc<Mutex<Vec<(IncomingOffer, FileHandle)>>>,
        closed: Arc<AtomicBool>,
    }
    impl Harness {
        fn new(root: &Path, is_host: bool) -> Self {
            Self::with_timeouts(
                root,
                is_host,
                Duration::from_secs(30),
                Duration::from_secs(30),
            )
        }
        fn with_timeouts(
            root: &Path,
            is_host: bool,
            offer_timeout: Duration,
            stall_timeout: Duration,
        ) -> Self {
            let out = Arc::new(Mutex::new(Wire::default()));
            let closed = Arc::new(AtomicBool::new(false));
            let events = Arc::new(Mutex::new(Vec::new()));
            let offers: Arc<Mutex<Vec<(IncomingOffer, FileHandle)>>> = Arc::new(Mutex::new(Vec::new()));
            let ev2 = events.clone();
            let of2 = offers.clone();
            let (tx, _rx) = mpsc::channel::<Event>();
            let prompt_handle = FileHandle {
                tx,
                token: Arc::new(()),
                prompt: Arc::new(Mutex::new((0, 0))),
            };
            let engine = Engine::new(
                BridgeConfig {
                    save_root: root.to_path_buf(),
                    offer_timeout,
                    stall_timeout,
                },
                is_host,
                Box::new(MockTransport {
                    out: out.clone(),
                    closed: closed.clone(),
                }),
                Arc::new(move |offer, h| {
                    of2.lock().unwrap().push((offer, h));
                }),
                Arc::new(move |ev| ev2.lock().unwrap().push(ev)),
                prompt_handle,
            );
            Self {
                engine,
                out,
                events,
                offers,
                closed,
            }
        }

        fn drain_ctrl(&self) -> Vec<(u32, Vec<u8>)> {
            std::mem::take(&mut self.out.lock().unwrap().ctrl)
        }
        fn drain_bulk(&self) -> Vec<(u32, Vec<u8>)> {
            std::mem::take(&mut self.out.lock().unwrap().bulk)
        }
        fn finished(&self) -> Vec<(bool, String, Option<PathBuf>)> {
            self.events
                .lock()
                .unwrap()
                .iter()
                .filter_map(|e| match e {
                    FileEvent::Finished { ok, text, saved_dir, .. } => {
                        Some((*ok, text.clone(), saved_dir.clone()))
                    }
                    _ => None,
                })
                .collect()
        }
        fn last_offer(&self) -> (u64, FileHandle) {
            let g = self.offers.lock().unwrap();
            let (o, h) = g.last().expect("expected an incoming offer");
            (o.transfer_id, h.clone())
        }
        fn accept_latest(&mut self) {
            let (id, _) = self.last_offer();
            self.engine.on_event(Event::Cmd(Cmd::Respond {
                transfer_id: id,
                accept: true,
            }));
        }
    }

    fn deliver(a: &Harness, b: &mut Harness) {
        for (kind, data) in a.drain_ctrl() {
            b.engine.on_event(Event::Net { kind, data });
        }
        for (kind, data) in a.drain_bulk() {
            b.engine.on_event(Event::Net { kind, data });
        }
    }

    // Run both engines until quiescent (or until both report Finished).
    fn pump_pair(a: &mut Harness, b: &mut Harness) {
        for _ in 0..20_000 {
            let mut work = false;
            loop {
                a.engine.pump_and_tick();
                b.engine.pump_and_tick();
                let ca = a.drain_ctrl();
                let cb = b.drain_ctrl();
                let ba = a.drain_bulk();
                let bb = b.drain_bulk();
                if ca.is_empty() && cb.is_empty() && ba.is_empty() && bb.is_empty() {
                    break;
                }
                work = true;
                for (k, d) in ca {
                    b.engine.on_event(Event::Net { kind: k, data: d });
                }
                for (k, d) in ba {
                    b.engine.on_event(Event::Net { kind: k, data: d });
                }
                for (k, d) in cb {
                    a.engine.on_event(Event::Net { kind: k, data: d });
                }
                for (k, d) in bb {
                    a.engine.on_event(Event::Net { kind: k, data: d });
                }
            }
            if !work {
                break;
            }
        }
    }

    fn pattern_bytes(len: usize, seed: u8) -> Vec<u8> {
        let mut v = Vec::with_capacity(len);
        let mut x = seed as u32 + 1;
        for _ in 0..len {
            x = x.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            v.push((x >> 24) as u8);
        }
        v
    }

    #[test]
    fn path_safety_rules() {
        for bad in [
            "",
            "../a.txt",
            "a/../../b.txt",
            "a/..",
            "/abs.txt",
            "\\abs.txt",
            "C://Windows//a.dll",
            "c:evil.txt",
            "a//b.txt",
            "a/./b.txt",
            "a/b.txt/",
            "\\\\?\\C://x",
        ] {
            assert!(clean_rel_path(bad).is_err(), "should reject {:?}", bad);
        }
        assert!(clean_rel_path(&format!("{}/a.txt", (0..17).map(|_| "d").collect::<Vec<_>>().join("/"))).is_err());
        let deep_ok = (0..16).map(|_| "d").collect::<Vec<_>>().join("/");
        assert!(clean_rel_path(&format!("{}/a.txt", deep_ok)).is_err()); // 16 dirs + file = 17 levels
        let deep_15 = (0..15).map(|_| "d").collect::<Vec<_>>().join("/");
        assert!(clean_rel_path(&format!("{}/a.txt", deep_15)).is_ok());

        assert_eq!(clean_rel_path("资料/报告<终稿>:v2.txt").unwrap(), "资料/报告_终稿__v2.txt");
        assert_eq!(clean_rel_path("CON.txt").unwrap(), "_CON.txt");
        assert_eq!(clean_rel_path("com1").unwrap(), "_com1");
        assert_eq!(clean_rel_path("LPT9.log").unwrap(), "_LPT9.log");
        assert_eq!(clean_rel_path("normal.txt").unwrap(), "normal.txt");
        assert_eq!(clean_rel_path("trail. ").unwrap(), "trail");
        let long_seg = "中".repeat(150);
        assert_eq!(clean_rel_path(&long_seg).unwrap().chars().count(), MAX_SEGMENT_CHARS);
        let long_rel = format!("{}/b.txt", "a/".repeat(100) + "x");
        assert!(clean_rel_path(&long_rel).is_err());
    }

    #[test]
    fn offer_validation_rejects_bad_offers_without_prompt() {
        let tmp = TempDir::new("bad-offer");
        let mut b = Harness::new(&tmp.0, true);
        // Duplicate paths differing only in case.
        let dup = encode_offer(42, &[("A.txt".into(), 10), ("a.TXT".into(), 20)]);
        b.engine.on_net(FILE_OFFER, &dup);
        assert!(b.offers.lock().unwrap().is_empty());
        assert!(matches!(b.engine.phase, Phase::Idle));
        // Traversal path in an offer from a malicious peer.
        let trav = encode_offer(43, &[("../escape.txt".into(), 10)]);
        b.engine.on_net(FILE_OFFER, &trav);
        assert!(b.offers.lock().unwrap().is_empty());
        assert!(matches!(b.engine.phase, Phase::Idle));
        // Trailing bytes.
        let mut tail = encode_offer(44, &[("ok.txt".into(), 10)]);
        tail.push(0xff);
        b.engine.on_net(FILE_OFFER, &tail);
        assert!(b.offers.lock().unwrap().is_empty());
        // count = 0 and oversized count.
        let mut zero = Vec::new();
        put_u64(&mut zero, 45);
        put_u32(&mut zero, 0);
        b.engine.on_net(FILE_OFFER, &zero);
        assert!(b.offers.lock().unwrap().is_empty());

        let decisions: Vec<_> = b
            .drain_ctrl()
            .into_iter()
            .filter(|(k, _)| *k == FILE_DECISION)
            .collect();
        assert_eq!(decisions.len(), 4);
        for (_, body) in decisions {
            assert_eq!(body[8], 0, "all bad offers must be rejected");
        }
        assert!(fs::read_dir(&tmp.0).unwrap().count() == 0);
    }

    #[test]
    fn collect_folders_recursively_and_dedupe_names() {
        let tmp = TempDir::new("collect");
        let dir_a = tmp.sub("资料夹");
        let dir_b = tmp.sub("other");
        fs::create_dir_all(dir_a.join("sub")).unwrap();
        fs::create_dir_all(&dir_b).unwrap();
        fs::write(dir_a.join("报告.txt"), b"hello").unwrap();
        fs::write(dir_a.join("sub/data.bin"), b"world!").unwrap();
        fs::write(dir_a.join("sub/空.txt"), b"").unwrap();
        fs::write(dir_b.join("报告.txt"), b"second").unwrap();

        let items = collect_paths(&[dir_a.clone(), dir_b.join("报告.txt")]).unwrap();
        let rels: Vec<&str> = items.iter().map(|i| i.rel.as_str()).collect();
        assert_eq!(
            rels,
            vec![
                "资料夹/sub/data.bin",
                "资料夹/sub/空.txt",
                "资料夹/报告.txt",
                "报告.txt",
            ]
        );

        let two_same = collect_paths(&[
            dir_a.join("报告.txt"),
            dir_b.join("报告.txt"),
        ])
        .unwrap();
        let names: Vec<&str> = two_same.iter().map(|i| i.rel.as_str()).collect();
        assert_eq!(names, vec!["报告.txt", "报告 (2).txt"]);
        assert_eq!(fs::read(&two_same[0].path).unwrap(), b"hello");
        assert_eq!(fs::read(&two_same[1].path).unwrap(), b"second");
    }

    #[test]
    fn end_to_end_both_directions_with_folders_and_large_files() {
        let tmp = TempDir::new("roundtrip");
        let src_dir = tmp.sub("项目 文件夹");
        fs::create_dir_all(src_dir.join("嵌套")).unwrap();
        let small = tmp.sub("说明.txt");
        fs::write(&small, "你好，双向文件传输！".as_bytes()).unwrap();
        fs::write(src_dir.join("空文件.dat"), b"").unwrap();
        let big1 = pattern_bytes(5 * 1024 * 1024 + 137, 7); // crosses 4 MiB window
        fs::write(src_dir.join("嵌套/大文件.bin"), &big1).unwrap();
        let big2 = pattern_bytes(1_234_567, 99);
        fs::write(src_dir.join("图.png"), &big2).unwrap();

        // viewer (A) -> host (B)
        let mut a = Harness::new(&tmp.sub("unused-a"), false);
        let recv_root_b = tmp.sub("recv_b");
        let mut b = Harness::new(&recv_root_b, true);
        a.engine.on_event(Event::Cmd(Cmd::SendPaths(vec![
            small.clone(),
            src_dir.clone(),
        ])));
        deliver(&a, &mut b);
        assert_eq!(b.offers.lock().unwrap().len(), 1);
        {
            let offers = b.offers.lock().unwrap();
            let paths: Vec<&str> = offers[0].0.files.iter().map(|f| f.0.as_str()).collect();
            assert!(paths.contains(&"说明.txt"));
            assert!(paths.contains(&"项目 文件夹/嵌套/大文件.bin"));
            assert!(paths.contains(&"项目 文件夹/空文件.dat"));
            assert!(paths.contains(&"项目 文件夹/图.png"));
        }
        b.accept_latest();
        pump_pair(&mut a, &mut b);

        let bf = b.finished();
        assert_eq!(bf.len(), 1, "receiver finished events: {:?}", bf);
        assert!(bf[0].0, "receiver failed: {:?}", bf);
        let saved = bf[0].2.clone().unwrap();
        assert_eq!(saved.parent(), Some(recv_root_b.as_path()));
        assert_eq!(fs::read(saved.join("说明.txt")).unwrap(), fs::read(&small).unwrap());
        assert_eq!(
            fs::read(saved.join("项目 文件夹/嵌套/大文件.bin")).unwrap(),
            big1
        );
        assert_eq!(fs::read(saved.join("项目 文件夹/图.png")).unwrap(), big2);
        assert_eq!(
            fs::metadata(saved.join("项目 文件夹/空文件.dat")).unwrap().len(),
            0
        );
        let af = a.finished();
        assert_eq!(af.len(), 1);
        assert!(af[0].0, "sender failed: {:?}", af);

        // host (B) -> viewer (A) over the reverse direction
        let a_root = tmp.sub("recv_a");
        let mut a2 = Harness::new(&a_root, false);
        let mut b2 = Harness::new(&recv_root_b, true);
        b2.engine.on_event(Event::Cmd(Cmd::SendPaths(vec![src_dir.clone()])));
        deliver(&b2, &mut a2);
        a2.accept_latest();
        pump_pair(&mut b2, &mut a2);
        assert!(a2.finished()[0].0);
        assert!(b2.finished()[0].0);
        let saved_a = a2.finished()[0].2.clone().unwrap();
        assert_eq!(
            fs::read(saved_a.join("项目 文件夹/嵌套/大文件.bin")).unwrap(),
            big1
        );
    }

    #[test]
    fn sha256_tamper_and_truncation_are_detected_and_cleaned() {
        for mode in ["tamper", "truncate", "extra_chunk"] {
            let tmp = TempDir::new(mode);
            let fpath = tmp.sub("payload.bin");
            let data = pattern_bytes(3 * 1024 * 1024, 11);
            fs::write(&fpath, &data).unwrap();
            let mut a = Harness::new(&tmp.sub("src_unused"), false);
            let rroot = tmp.sub("recv_root");
            let mut b = Harness::new(&rroot, true);

        a.engine.on_event(Event::Cmd(Cmd::SendPaths(vec![fpath])));
        deliver(&a, &mut b);
        b.accept_latest();
        deliver(&b, &mut a);
            let mut bulk_captured: Vec<(u32, Vec<u8>)> = Vec::new();
            for _ in 0..50 {
                a.engine.pump_and_tick();
                bulk_captured.extend(a.drain_bulk());
                if bulk_captured.iter().any(|(k, _)| *k == FILE_DONE) {
                    break;
                }
            }
            assert!(bulk_captured.iter().any(|(k, _)| *k == FILE_DONE), "mode {}", mode);

            match mode {
                "tamper" => {
                    let mut flipped = false;
                    for (k, body) in &mut bulk_captured {
                        if *k == FILE_CHUNK && !flipped {
                            let n = body.len();
                            body[n - 1] ^= 0x01;
                            flipped = true;
                        }
                    }
                }
                "truncate" => {
                    let last_chunk = bulk_captured
                        .iter()
                        .rposition(|(k, _)| *k == FILE_CHUNK)
                        .unwrap();
                    bulk_captured.remove(last_chunk);
                }
                _ => {
                    // Inject an out-of-range chunk for a nonexistent file index.
                    let id = parse_offer_from_first(&a);
                    let mut bogus = Vec::new();
                    put_u64(&mut bogus, id);
                    put_u32(&mut bogus, 999);
                    put_u64(&mut bogus, 0);
                    bogus.push(1);
                    bulk_captured.insert(0, (FILE_CHUNK, bogus));
                }
            }
            for (k, body) in bulk_captured {
                b.engine.on_event(Event::Net { kind: k, data: body });
            }
            b.engine.pump_and_tick();
            deliver(&b, &mut a);
            a.engine.pump_and_tick();

            let bf = b.finished();
            assert_eq!(bf.len(), 1, "{} receiver events {:?}", mode, bf);
            assert!(!bf[0].0, "{} should fail verification", mode);
            assert!(bf[0].2.is_none());
            assert_eq!(
                fs::read_dir(&rroot).map(|d| d.count()).unwrap_or(0),
                0,
                "{} must remove partial task directory",
                mode
            );
            let af = a.finished();
            assert_eq!(af.len(), 1, "{} sender finished", mode);
            assert!(!af[0].0);
        }
    }

    fn parse_offer_from_first(a: &Harness) -> u64 {
        let g = a.out.lock().unwrap();
        if let Some((_, p)) = g.ctrl.iter().find(|(k, _)| *k == FILE_OFFER) {
            return u64::from_le_bytes(p[..8].try_into().unwrap());
        }
        drop(g);
        if let Phase::Send(s) = &a.engine.phase {
            return s.id;
        }
        0
    }

    #[test]
    fn cancel_mid_transfer_cleans_disk_and_ignores_stale_packets() {
        let tmp = TempDir::new("cancel");
        let fpath = tmp.sub("big.bin");
        let data = pattern_bytes(10 * 1024 * 1024, 3);
        fs::write(&fpath, &data).unwrap();
        let mut a = Harness::new(&tmp.sub("a_root"), false);
        let rroot = tmp.sub("b_recv");
        let mut b = Harness::new(&rroot, true);

        a.engine.on_event(Event::Cmd(Cmd::SendPaths(vec![fpath.clone()])));
        deliver(&a, &mut b);
        b.accept_latest();
        deliver(&b, &mut a);
        a.engine.pump_and_tick(); // queues first window (4 MiB) of chunks

        let chunks: Vec<_> = a.drain_bulk();
        assert!(chunks.len() >= 16);
        // Deliver only part of them so B is mid-file with an open handle.
        for (k, body) in chunks.iter().take(10) {
            b.engine.on_event(Event::Net { kind: *k, data: body.clone() });
        }
        assert!(matches!(b.engine.phase, Phase::Recv(_)));
        b.engine.on_event(Event::Cmd(Cmd::Cancel));
        assert!(matches!(b.engine.phase, Phase::Idle));
        assert_eq!(fs::read_dir(&rroot).unwrap().count(), 0, "partial files deleted");

        deliver(&b, &mut a);
        assert!(matches!(a.engine.phase, Phase::Idle));
        assert_eq!(a.finished().len(), 1);
        assert!(!a.finished()[0].0);

        // Stale remaining chunks from cancelled transfer arrive late: ignored.
        let old_id = u64::from_le_bytes(chunks[0].1[..8].try_into().unwrap());
        for (k, body) in &chunks[10..] {
            b.engine.on_event(Event::Net { kind: *k, data: body.clone() });
        }
        assert!(matches!(b.engine.phase, Phase::Idle));
        assert!(b.offers.lock().unwrap().len() == 1); // no extra prompt from stale chunks

        // A brand-new transfer runs cleanly even if a stale CANCEL for old_id arrives.
        a.engine.on_event(Event::Cmd(Cmd::SendPaths(vec![fpath.clone()])));
        deliver(&a, &mut b);
        b.accept_latest();
        deliver(&b, &mut a);
        b.engine.on_net(FILE_CANCEL, &cancel_msg(old_id, "stale"));
        assert!(matches!(b.engine.phase, Phase::Recv(_)), "stale cancel must not kill new transfer");
        pump_pair(&mut a, &mut b);
        assert!(b.finished().last().unwrap().0);
    }

    #[test]
    fn sliding_window_limits_unacked_bytes_and_clamps_peer_acks() {
        let tmp = TempDir::new("window");
        let fpath = tmp.sub("huge.bin");
        fs::write(&fpath, pattern_bytes(12 * 1024 * 1024, 5)).unwrap();
        let mut a = Harness::new(&tmp.0, false);
        a.engine.on_event(Event::Cmd(Cmd::SendPaths(vec![fpath])));
        let offer = a.drain_ctrl().pop().unwrap().1;
        let id = u64::from_le_bytes(offer[..8].try_into().unwrap());
        a.engine.on_net(FILE_DECISION, &text_msg(id, 1, ""));

        // Peer never ACKs: sender must stop around WINDOW_BYTES.
        for _ in 0..100 {
            a.engine.pump_and_tick();
        }
        let sent_chunks: u64 = a
            .drain_bulk()
            .iter()
            .filter(|(k, _)| *k == FILE_CHUNK)
            .map(|(_, b)| (b.len() - 20) as u64)
            .sum();
        assert!(
            sent_chunks <= WINDOW_BYTES + CHUNK_SIZE as u64 && sent_chunks >= WINDOW_BYTES - CHUNK_SIZE as u64,
            "unacked bytes {} not bounded near window {}",
            sent_chunks,
            WINDOW_BYTES
        );

        // Bogus ACK larger than anything queued is clamped to queued bytes.
        let mut huge_ack = Vec::new();
        put_u64(&mut huge_ack, id);
        put_u64(&mut huge_ack, u64::MAX);
        put_u32(&mut huge_ack, 1);
        a.engine.on_net(FILE_PROGRESS, &huge_ack);
        if let Phase::Send(s) = &a.engine.phase {
            assert_eq!(s.acked, s.queued);
        } else {
            panic!("still sending");
        }
    }

    #[test]
    fn reject_timeout_and_disconnect_leave_no_partial_directories() {
        let tmp = TempDir::new("timeouts");
        let fpath = tmp.sub("a.txt");
        fs::write(&fpath, b"hello world").unwrap();

        // Manual reject.
        let mut a = Harness::new(&tmp.sub("a1"), false);
        let r1 = tmp.sub("r1");
        let mut b = Harness::new(&r1, true);
        a.engine.on_event(Event::Cmd(Cmd::SendPaths(vec![fpath.clone()])));
        deliver(&a, &mut b);
        let (id, _) = b.last_offer();
        b.engine.on_event(Event::Cmd(Cmd::Respond { transfer_id: id, accept: false }));
        deliver(&b, &mut a);
        assert!(a.finished().last().is_some_and(|f| !f.0));
        assert_eq!(fs::read_dir(&r1).map(|d| d.count()).unwrap_or(0), 0);

        // Auto timeout without user click; stale click afterwards is a no-op.
        let mut a2 = Harness::with_timeouts(
            &tmp.sub("a2"),
            false,
            Duration::from_millis(40),
            Duration::from_secs(30),
        );
        let r2 = tmp.sub("r2");
        let mut b2 = Harness::with_timeouts(
            &r2,
            true,
            Duration::from_millis(40),
            Duration::from_secs(30),
        );
        a2.engine.on_event(Event::Cmd(Cmd::SendPaths(vec![fpath])));
        deliver(&a2, &mut b2);
        let (offer_id, _) = b2.last_offer();
        thread::sleep(Duration::from_millis(80));
        b2.engine.pump_and_tick();
        assert!(matches!(b2.engine.phase, Phase::Idle));
        deliver(&b2, &mut a2);
        assert!(matches!(a2.engine.phase, Phase::Idle), "peer timeout cancels sender offer");
        b2.engine.on_event(Event::Cmd(Cmd::Respond { transfer_id: offer_id, accept: true }));
        assert!(matches!(b2.engine.phase, Phase::Idle));
        assert_eq!(fs::read_dir(&r2).map(|d| d.count()).unwrap_or(0), 0);

        // Disconnect mid-transfer removes incomplete download directory.
        let r3 = tmp.sub("r3");
        let mut b3 = Harness::new(&r3, true);
        b3.engine.on_net(FILE_OFFER, &encode_offer(777, &[("x.bin".into(), 1000)]));
        b3.accept_latest();
        let mut chunk_payload = Vec::new();
        put_u64(&mut chunk_payload, 777);
        put_u32(&mut chunk_payload, 0);
        put_u64(&mut chunk_payload, 0);
        chunk_payload.extend_from_slice(&[1u8; 100]);
        b3.engine.on_net(FILE_CHUNK, &chunk_payload);
        assert_eq!(fs::read_dir(&r3).unwrap().count(), 1);
        b3.closed.store(true, Ordering::SeqCst);
        b3.engine.pump_and_tick();
        assert!(!b3.engine.alive);
        assert_eq!(fs::read_dir(&r3).unwrap().count(), 0, "disconnect removes partial dir");
    }

    #[test]
    fn simultaneous_offers_converge_and_request_files_flows() {
        let tmp = TempDir::new("glare");
        let fa = tmp.sub("from_viewer.txt");
        let fb = tmp.sub("from_host.txt");
        fs::write(&fa, b"from viewer").unwrap();
        fs::write(&fb, b"from host").unwrap();

        let rhost = tmp.sub("host_recv");
        let rviewer = tmp.sub("viewer_recv");
        let mut viewer = Harness::new(&rviewer, false);
        let mut host = Harness::new(&rhost, true);

        viewer.engine.on_event(Event::Cmd(Cmd::SendPaths(vec![fa.clone()])));
        host.engine.on_event(Event::Cmd(Cmd::SendPaths(vec![fb.clone()])));
        // Both in OutOffer. Deliver both offers simultaneously before processing replies.
        let v_offer = viewer.drain_ctrl();
        let h_offer = host.drain_ctrl();
        for (k, d) in &h_offer {
            viewer.engine.on_net(*k, d);
        }
        for (k, d) in &v_offer {
            host.engine.on_net(*k, d);
        }
        // Now exchange resulting cancel/decision frames a few rounds to settle.
        for _ in 0..5 {
            deliver(&viewer, &mut host);
            deliver(&host, &mut viewer);
            assert!(matches!(viewer.engine.phase, Phase::OutOffer(_) | Phase::Idle));
            assert!(matches!(host.engine.phase, Phase::InOffer(_) | Phase::Idle));
        }
        // Exactly one surviving offer: viewer's offer, hosted on host's prompt.
        assert_eq!(host.offers.lock().unwrap().len(), 1);
        assert!(matches!(viewer.engine.phase, Phase::OutOffer(_)), "viewer keeps its winning offer");
        host.accept_latest();
        pump_pair(&mut viewer, &mut host);
        assert!(host.finished().last().unwrap().0);
        assert_eq!(fs::read_dir(&rhost).unwrap().count(), 1);

        // Request-files flow: viewer asks host to send a file.
        viewer.engine.on_event(Event::Cmd(Cmd::RequestFiles));
        deliver(&viewer, &mut host);
        let peer_reqs = host
            .events
            .lock()
            .unwrap()
            .iter()
            .filter(|e| matches!(e, FileEvent::PeerRequestedFiles))
            .count();
        assert_eq!(peer_reqs, 1, "host got prompt-to-pick-files event");
        deliver(&host, &mut viewer);
        assert!(viewer.events.lock().unwrap().iter().any(|e| matches!(e, FileEvent::Status { text, .. } if text.contains("正在选择文件"))));
        // Host now chooses its file to send to viewer.
        host.engine.on_event(Event::Cmd(Cmd::SendPaths(vec![fb])));
        deliver(&host, &mut viewer);
        viewer.accept_latest();
        pump_pair(&mut host, &mut viewer);
        assert!(viewer.finished().last().unwrap().0);
    }

    #[test]
    #[ignore = "creates real Win32 prompt windows briefly on the desktop"]
    fn file_prompt_window_nonblocking_cancel_stale_and_accept() {
        unsafe {

            let (tx, rx) = mpsc::channel::<Event>();
            let handle = FileHandle {
                tx,
                token: Arc::new(()),
                prompt: Arc::new(Mutex::new((0u64, 0))),
            };
            let mk_offer = |id: u64| IncomingOffer {
                peer:None,
                transfer_id: id,
                files: vec![("dir/示例.txt".into(), 1024), ("b.bin".into(), 0)],
                total_size: 1024,
                save_root: std::env::temp_dir(),
            };

            // 1. Non-blocking callback, window attaches and is visible.
            handle.prepare_prompt(101);
            let t0 = Instant::now();
            crate::ui::show_file_offer(mk_offer(101), handle.clone());
            assert!(t0.elapsed() < Duration::from_millis(50), "show_file_offer must never block");

            let wait_hwnd = |id: u64| -> isize {
                let deadline = Instant::now() + Duration::from_secs(3);
                loop {
                    let (cur_id, hwnd) = *handle.prompt.lock().unwrap();
                    if cur_id == id && hwnd != 0 {
                        return hwnd;
                    }
                    assert!(Instant::now() < deadline, "prompt window never attached");
                    thread::sleep(Duration::from_millis(10));
                }
            };
            let hwnd101 = wait_hwnd(101);
            assert_ne!(win::IsWindow(hwnd101), 0);
            assert_ne!(win::IsWindowVisible(hwnd101), 0);

            // 2. Remote cancel / engine close_prompt closes window and detaches cleanly.
            handle.close_prompt();
            let deadline = Instant::now() + Duration::from_secs(3);
            while win::IsWindow(hwnd101) != 0 || handle.prompt.lock().unwrap().0 != 0 {
                assert!(Instant::now() < deadline, "close_prompt did not destroy window");
                thread::sleep(Duration::from_millis(10));
            }
            // The window's WM_CLOSE emitted a best-effort reject (engine ignores stale ids).
            let _ = rx.recv_timeout(Duration::from_millis(500));

            // 3. Stale offer (superseded by id=102): attach_prompt rejects, window never shows,
            //    and it never sends a spurious reject for the stale offer.
            handle.prepare_prompt(102);
            crate::ui::show_file_offer(mk_offer(101), handle.clone());
            thread::sleep(Duration::from_millis(350));
            assert_eq!(*handle.prompt.lock().unwrap(), (102, 0));
            assert!(rx.try_recv().is_err(), "stale offer must not emit a decision");

            // 4. Click "接收并保存" (button id 5102) on offer 102 -> respond(true) and close.
            crate::ui::show_file_offer(mk_offer(102), handle.clone());
            let hwnd102 = wait_hwnd(102);
            assert_ne!(win::IsWindow(hwnd102), 0);
            win::PostMessageW(hwnd102, win::WM_COMMAND, 5102, 0);
            let ev = rx.recv_timeout(Duration::from_secs(3)).expect("accept click sends respond");
            match ev {
                Event::Cmd(Cmd::Respond { transfer_id, accept }) => {
                    assert_eq!(transfer_id, 102);
                    assert!(accept);
                }
                _ => panic!("unexpected event from prompt: not a Respond command"),
            }
            let deadline = Instant::now() + Duration::from_secs(3);
            while win::IsWindow(hwnd102) != 0 {
                assert!(Instant::now() < deadline, "window still open after accept click");
                thread::sleep(Duration::from_millis(10));
            }
            thread::sleep(Duration::from_millis(100));
            assert_eq!(*handle.prompt.lock().unwrap(), (0, 0));


        }
    }
}
