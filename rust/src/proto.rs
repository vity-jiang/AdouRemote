#![allow(dead_code)]
pub const VERSION: u32 = 0x32444C58;

// host -> viewer
pub const H_VIDEO: u32 = 1;
pub const H_PING: u32 = 2;
pub const H_AUDIO: u32 = 3;
pub const H_CLIP: u32 = 4;
pub const H_INFO: u32 = 6;
pub const H_UDP_KEY: u32 = 7;
pub const H_UDP_READY: u32 = 8;
pub const H_UDP_ENDPOINT: u32 = 9;
pub const H_UDP_STOP: u32 = 10;
pub const H_ADAPTIVE: u32 = 11;
pub const H_VIDEO_STREAM: u32 = 12;
pub const H_DESKTOP_FEATURES: u32 = 18;
pub const H_WALLPAPER: u32 = 19;
pub const H_CURSOR_SHAPE: u32 = 20;
pub const C_DESKTOP_FEATURES: u32 = 18;

// viewer -> host
pub const C_CMD: u32 = 1;
pub const C_PING: u32 = 2;
pub const C_PRESENTED: u32 = 3;
pub const C_CLIP: u32 = 4;
pub const C_UDP_ACCEPT: u32 = 8;
pub const C_UDP_READY: u32 = 9;
pub const C_UDP_FALLBACK: u32 = 10;
pub const C_UDP_ENDPOINT: u32 = 11;
pub const C_KEYFRAME: u32 = 12;
pub const C_VIDEO_STATS: u32 = 13;
pub const C_ADAPTIVE: u32 = 15;
pub const C_MOVE: u32 = 20;

// Symmetric bidirectional file transfer. High numbers never overlap H_* or C_*.
// Signalling uses send_msg on the control lane; FILE_CHUNK and FILE_DONE use
// send_file_msg on the low-priority directional file stream (or the same TLS
// byte stream on LAN fallback).
pub const FILE_REQUEST: u32 = 0x100;
pub const FILE_REQUEST_ACK: u32 = 0x101;
pub const FILE_OFFER: u32 = 0x102;
pub const FILE_DECISION: u32 = 0x103;
pub const FILE_CHUNK: u32 = 0x104;
pub const FILE_DONE: u32 = 0x105;
pub const FILE_PROGRESS: u32 = 0x106;
pub const FILE_RESULT: u32 = 0x107;
pub const FILE_CANCEL: u32 = 0x108;

pub fn is_file_msg(kind: u32) -> bool {
    (FILE_REQUEST..=FILE_CANCEL).contains(&kind)
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum EventKind {
    Move = 1,
    Press = 2,
    Release = 3,
    Scroll = 4,
    KeyDown = 5,
    KeyUp = 6,
    Reset = 7,
    Text = 8,
}

impl EventKind {
    pub fn from_u8(v: u8) -> Option<Self> {
        match v {
            1 => Some(EventKind::Move),
            2 => Some(EventKind::Press),
            3 => Some(EventKind::Release),
            4 => Some(EventKind::Scroll),
            5 => Some(EventKind::KeyDown),
            6 => Some(EventKind::KeyUp),
            7 => Some(EventKind::Reset),
            8 => Some(EventKind::Text),
            _ => None,
        }
    }
}

// Discrete input events travel on the reliable TLS stream. Press/Release/Scroll
// carry the pointer's wire-normalized position so a click never lands on a stale
// position when movement is racing ahead on datagrams.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct InputEvent {
    pub kind: EventKind,
    pub code: i32,
    pub x: i32,
    pub y: i32,
}

impl InputEvent {
    pub fn new(kind: EventKind, code: i32, x: i32, y: i32) -> Self {
        InputEvent { kind, code, x, y }
    }
    pub fn encode(&self) -> [u8; 13] {
        let mut b = [0u8; 13];
        b[0] = self.kind as u8;
        b[1..5].copy_from_slice(&self.code.to_le_bytes());
        b[5..9].copy_from_slice(&self.x.to_le_bytes());
        b[9..13].copy_from_slice(&self.y.to_le_bytes());
        b
    }
    pub fn decode(b: &[u8]) -> Option<Self> {
        if b.len() != 13 {
            return None;
        }
        Some(InputEvent {
            kind: EventKind::from_u8(b[0])?,
            code: i32::from_le_bytes([b[1], b[2], b[3], b[4]]),
            x: i32::from_le_bytes([b[5], b[6], b[7], b[8]]),
            y: i32::from_le_bytes([b[9], b[10], b[11], b[12]]),
        })
    }
}

pub const INPUT_BATCH_MAGIC: &[u8; 3] = b"IB2";
pub const INPUT_BATCH_MAX: usize = 64;

pub fn encode_input_batch(events: &[InputEvent]) -> Vec<u8> {
    let n = events.len().min(INPUT_BATCH_MAX);
    let mut out = Vec::with_capacity(3 + n * 13);
    out.extend_from_slice(INPUT_BATCH_MAGIC);
    for ev in &events[..n] {
        out.extend_from_slice(&ev.encode());
    }
    out
}

pub fn decode_input_batch(b: &[u8]) -> Option<Vec<InputEvent>> {
    if b.len() < 3 || &b[..3] != INPUT_BATCH_MAGIC || (b.len() - 3) % 13 != 0 {
        return None;
    }
    let count = (b.len() - 3) / 13;
    if count > INPUT_BATCH_MAX {
        return None;
    }
    b[3..]
        .chunks_exact(13)
        .map(InputEvent::decode)
        .collect()
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Quality {
    Auto = 0,
    Smooth = 1,
    Hd = 2,
    Ultra = 3,
    Uhd4k = 4,
}
impl Quality {
    pub fn from_u8(v: u8) -> Option<Self> {
        match v {
            0 => Some(Quality::Auto),
            1 => Some(Quality::Smooth),
            2 => Some(Quality::Hd),
            3 => Some(Quality::Ultra),
            4 => Some(Quality::Uhd4k),
            _ => None,
        }
    }
}

#[cfg(test)]
mod input_codec_tests {
    use super::*;

    #[test]
    fn input_batch_roundtrip_and_rejects_garbage() {
        let events = [
            InputEvent::new(EventKind::Press, 0, 12345, 54321),
            InputEvent::new(EventKind::Release, 0, 12345, 54321),
            InputEvent::new(EventKind::KeyDown, 17, 0, 0),
            InputEvent::new(EventKind::Text, 0x4e2d, 0, 0),
        ];
        let encoded = encode_input_batch(&events);
        assert_eq!(decode_input_batch(&encoded).unwrap(), events);
        assert!(decode_input_batch(b"BAD").is_none());
        assert!(decode_input_batch(&encoded[..encoded.len() - 1]).is_none());
        let mut bad_kind = encoded.clone();
        bad_kind[3] = 99;
        assert!(decode_input_batch(&bad_kind).is_none());
        // encode_input_batch clamps to INPUT_BATCH_MAX; raw oversized frames must be rejected.
        assert_eq!(decode_input_batch(&encode_input_batch(&vec![events[0]; INPUT_BATCH_MAX + 5])).unwrap().len(), INPUT_BATCH_MAX);
        let mut raw_over = b"IB2".to_vec();
        for _ in 0..(INPUT_BATCH_MAX + 1) {
            raw_over.extend_from_slice(&events[0].encode());
        }
        assert!(decode_input_batch(&raw_over).is_none());
    }
}
