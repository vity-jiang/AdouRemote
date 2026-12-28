//! Latest-wins pointer movement over verified datagrams, discrete events on the
//! reliable TLS stream. Movement is position state, never a queue of events:
//! stale datagrams are dropped by sequence number and never block newer input.
//! UI threads never perform socket or TLS I/O; they only fill a single slot.
use super::*;
use crate::proto::{decode_input_batch, InputEvent, C_CMD, C_MOVE, EventKind, INPUT_BATCH_MAX};
use std::sync::{mpsc, Arc, Weak};

pub(super) const VERSION: &[u8; 4] = b"ADI2";
const MOVE_TAG: &[u8; 4] = b"MV2!";
pub(super) const MOVE_PLAIN: usize = 16; // tag(4) + seq(4) + x(4) + y(4)
const MOVE_WIRE: usize = 12; // seq(4) + x(4) + y(4)
const MOVE_TICK: Duration = Duration::from_millis(4);
const DATAGRAM_BACKLOG_LIMIT: usize = 256 * 1024;

pub(super) fn encode_move_plain(seq: u32, x: i32, y: i32) -> [u8; MOVE_PLAIN] {
    let mut b = [0u8; MOVE_PLAIN];
    b[..4].copy_from_slice(MOVE_TAG);
    b[4..8].copy_from_slice(&seq.to_le_bytes());
    b[8..12].copy_from_slice(&x.to_le_bytes());
    b[12..16].copy_from_slice(&y.to_le_bytes());
    b
}

fn parse_move_wire(b: &[u8]) -> Option<(u32, i32, i32)> {
    if b.len() != MOVE_WIRE {
        return None;
    }
    Some((
        u32::from_le_bytes(b[0..4].try_into().ok()?),
        i32::from_le_bytes(b[4..8].try_into().ok()?),
        i32::from_le_bytes(b[8..12].try_into().ok()?),
    ))
}

pub(super) fn parse_move_plain(b: &[u8]) -> Option<(u32, i32, i32)> {
    if b.len() != MOVE_PLAIN || &b[..4] != MOVE_TAG {
        return None;
    }
    parse_move_wire(&b[4..])
}

pub(super) struct HostInput {
    enabled: AtomicBool,
    last_seq: AtomicU32,
    logged_direct: AtomicBool,
    sink: Mutex<InputSink>,
    #[cfg(test)]
    pub recorded: Mutex<Option<Vec<InputEvent>>>,
}

impl HostInput {
    pub(super) fn new(control: bool, strip: win::HWND) -> Self {
        Self {
            enabled: AtomicBool::new(control),
            last_seq: AtomicU32::new(0),
            logged_direct: AtomicBool::new(false),
            sink: Mutex::new(InputSink::new(control, strip)),
            #[cfg(test)]
            recorded: Mutex::new(None),
        }
    }

    #[cfg(test)]
    pub(super) fn new_recorder(control: bool) -> Self {
        Self {
            enabled: AtomicBool::new(control),
            last_seq: AtomicU32::new(0),
            logged_direct: AtomicBool::new(true),
            sink: Mutex::new(InputSink::new(false, 0)),
            recorded: Mutex::new(Some(Vec::new())),
        }
    }

    pub(super) fn set_displays(&self, plan: crate::session::screens::Plan) {
        self.sink.lock().unwrap().plan = plan;
    }

    pub(super) fn set_enabled(&self, enabled: bool) {
        self.enabled.store(enabled, Ordering::Release);
        self.sink.lock().unwrap().set_enabled(enabled);
    }

    pub(super) fn release_all(&self) {
        self.sink.lock().unwrap().release_all();
    }

    fn accept_seq(&self, seq: u32) -> bool {
        let mut cur = self.last_seq.load(Ordering::Acquire);
        loop {
            if (seq.wrapping_sub(cur) as i32) <= 0 {
                return false;
            }
            match self
                .last_seq
                .compare_exchange(cur, seq, Ordering::AcqRel, Ordering::Acquire)
            {
                Ok(_) => return true,
                Err(actual) => cur = actual,
            }
        }
    }

    pub(super) fn apply_move(&self, seq: u32, x: i32, y: i32) -> bool {
        if !(0..=65535).contains(&x) || !(0..=65535).contains(&y) {
            return false;
        }
        if !self.accept_seq(seq) || !self.enabled.load(Ordering::Acquire) {
            return false;
        }
        #[cfg(test)]
        if let Some(list) = self.recorded.lock().unwrap().as_mut() {
            list.push(InputEvent::new(EventKind::Move, 0, x, y));
            return true;
        }
        self.sink.lock().unwrap().apply_move(x, y);
        true
    }

    pub(super) fn apply_move_message(&self, body: &[u8]) {
        if let Some((seq, x, y)) = parse_move_wire(body) {
            self.apply_move(seq, x, y);
        }
    }

    pub(super) fn apply_datagram(&self, plain: &[u8]) -> bool {
        let Some((seq, x, y)) = parse_move_plain(plain) else {
            return false;
        };
        if !self.logged_direct.swap(true, Ordering::AcqRel) {
            identity::log_event("host.input.p2p", "first latest-wins datagram");
        }
        self.apply_move(seq, x, y)
    }

    pub(super) fn apply_batch(&self, body: &[u8]) {
        let Some(events) = decode_input_batch(body) else {
            return;
        };
        if events.is_empty() {
            return;
        }
        let enabled = self.enabled.load(Ordering::Acquire);
        #[cfg(test)]
        if let Some(list) = self.recorded.lock().unwrap().as_mut() {
            if enabled {
                list.extend(events.iter().copied());
            }
            return;
        }
        let mut sink = self.sink.lock().unwrap();
        if enabled {
            sink.apply_events(&events);
        } else if events.iter().any(|e| e.kind == EventKind::Reset) {
            sink.release_all();
        }
    }
}

struct Inner {
    channel: Arc<Channel>,
    move_slot: Mutex<Option<(u32, i32, i32)>>,
    direct: Mutex<Option<Arc<P2pSender>>>,
}

pub(crate) struct InputTx {
    inner: Arc<Inner>,
    tx: mpsc::Sender<Vec<u8>>,
    next_seq: AtomicU32,
}

impl InputTx {
    pub fn new(channel: Arc<Channel>) -> Self {
        let (tx, rx) = mpsc::channel::<Vec<u8>>();
        let inner = Arc::new(Inner {
            channel,
            move_slot: Mutex::new(None),
            direct: Mutex::new(None),
        });
        let weak: Weak<Inner> = Arc::downgrade(&inner);
        thread::Builder::new()
            .name("input-send".into())
            .spawn(move || worker_loop(weak, rx))
            .expect("input sender thread");
        Self {
            inner,
            tx,
            next_seq: AtomicU32::new(0),
        }
    }

    // Called from UI/window threads: only updates one memory slot and returns.
    pub fn start_move(&self, x: i32, y: i32) {
        if !(0..=65535).contains(&x) || !(0..=65535).contains(&y) {
            return;
        }
        let seq = self.next_seq.fetch_add(1, Ordering::Relaxed).wrapping_add(1);
        *self.inner.move_slot.lock().unwrap() = Some((seq, x, y));
    }

    pub fn send_batch(&self, bytes: Vec<u8>) {
        let _ = self.tx.send(bytes);
    }

    pub(super) fn set_direct(&self, sender: Option<Arc<P2pSender>>) {
        *self.inner.direct.lock().unwrap() = sender;
    }
}

fn flush_move(inner: &Inner) {
    let Some((seq, x, y)) = inner.move_slot.lock().unwrap().take() else {
        return;
    };
    let direct = inner.direct.lock().unwrap().clone();
    if let Some(sender) = direct {
        if sender.datagram_backlog() < DATAGRAM_BACKLOG_LIMIT {
            let _ = sender.send_plain(&encode_move_plain(seq, x, y));
        }
        // When datagrams are congested, drop this position: newer positions
        // supersede it and local cursor rendering already shows movement.
    } else {
        let mut body = Vec::with_capacity(MOVE_WIRE);
        body.extend_from_slice(&seq.to_le_bytes());
        body.extend_from_slice(&x.to_le_bytes());
        body.extend_from_slice(&y.to_le_bytes());
        send_msg(&inner.channel, C_MOVE, &body);
    }
}

fn worker_loop(weak: Weak<Inner>, rx: mpsc::Receiver<Vec<u8>>) {
    loop {
        match rx.recv_timeout(MOVE_TICK) {
            Ok(first) => {
                send_msg_for_inner(&weak, first);
                let mut count = 1;
                while count < INPUT_BATCH_MAX {
                    match rx.try_recv() {
                        Ok(next) => {
                            send_msg_for_inner(&weak, next);
                            count += 1;
                        }
                        Err(_) => break,
                    }
                }
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
        let Some(inner) = weak.upgrade() else {
            break;
        };
        if inner.channel.is_closed() {
            break;
        }
        flush_move(&inner);
    }
}

fn send_msg_for_inner(weak: &Weak<Inner>, bytes: Vec<u8>) {
    if let Some(inner) = weak.upgrade() {
        if !inner.channel.is_closed() {
            send_msg(&inner.channel, C_CMD, &bytes);
        }
    }
}
