//! Systematic erasure coding for authenticated video fragments only.
//! Source packets stay unchanged. Row zero is XOR. Each interleaved
//! group has at most 64 sources, and any k of its k+r packets suffice.
use super::{xor_fragment, ReplayWindow, FRAG_CHUNK};
use std::time::{Duration, Instant};

pub(super) const FEEDBACK: &[u8; 4] = b"FEC1";
const BASE: usize = 0x8000;
const WIDTH: usize = 64;
const MAX_ROWS: usize = 16;

pub(super) fn groups(count: usize) -> usize {
    count.div_ceil(WIDTH)
}

pub(super) fn repairs(count: usize, level: u32) -> usize {
    if level == 0 || count < 2 {
        return 1;
    }
    let g = groups(count);
    let n = count.div_ceil(g);
    let rows = match level {
        1 => 1 + n.div_ceil(24),
        2 => 2 + n.div_ceil(11),
        3 => 3 + n.div_ceil(7),
        _ => 4 + n.div_ceil(5),
    };
    g * rows.min(n).min(MAX_ROWS)
}

// Count only authenticated serials older than eight newer packets. Sampling
// the replay bitmap avoids counting reordering, duplicates or forged traffic.
#[derive(Default)]
pub(super) struct Monitor {
    last: u64,
    level: u32,
    healthy: u8,
    last_report: Option<Instant>,
}
impl Monitor {
    pub(super) fn observe(&mut self, replay: &ReplayWindow, now: Instant) -> Option<u8> {
        let end = replay.max.saturating_sub(8);
        let count = end.saturating_sub(self.last).min(128) as usize;
        if count < 32
            || self
                .last_report
                .is_some_and(|t| now.duration_since(t) < Duration::from_millis(35))
        {
            return None;
        }
        let recent = (replay.bits[0] >> 8) as u128
            | ((replay.bits[1] as u128) << 56)
            | ((replay.bits[2] as u128) << 120);
        let mask = u128::MAX >> (128 - count);
        let lost = (!recent & mask).count_ones() as usize;
        self.last = end;
        self.last_report = Some(now);
        let requested = match (lost * 1000).div_ceil(count) {
            0 => 0,
            1..=10 => 1,
            11..=24 => 2,
            25..=80 => 3,
            _ => 4,
        };
        if requested > self.level {
            self.level = requested;
            self.healthy = 0;
        } else if requested < self.level {
            self.healthy += 1;
            if self.healthy < 8 {
                return None;
            }
            self.healthy = 0;
            self.level -= 1;
        } else {
            self.healthy = 0;
            return None;
        }
        Some(self.level as u8)
    }
}

// GF(256), primitive polynomial x^8+x^4+x^3+x^2+1. The normalized
// Cauchy coefficients x/(x XOR row) use disjoint x and row domains.
struct Tables {
    mul: Vec<[u8; 256]>,
    inv: [u8; 256],
}
static GF: std::sync::LazyLock<Tables> = std::sync::LazyLock::new(|| {
    let mut mul = vec![[0; 256]; 256];
    let mut inv = [0; 256];
    for a in 1..256 {
        for b in 1..256 {
            let y = mul[a][b / 2];
            let v = (y << 1)
                ^ if y & 128 != 0 { 0x1d } else { 0 }
                ^ if b & 1 != 0 { a as u8 } else { 0 };
            mul[a][b] = v;
            if v == 1 {
                inv[a] = b as u8;
            }
        }
    }
    Tables { mul, inv }
});
fn coefficient(row: usize, col: usize) -> u8 {
    let x = col + MAX_ROWS;
    GF.mul[x][GF.inv[x ^ row] as usize]
}
fn add(dst: &mut [u8], src: &[u8], factor: u8) {
    if factor == 1 {
        xor_fragment(dst, src);
        return;
    }
    if factor == 0 {
        return;
    }
    let lut = &GF.mul[factor as usize];
    for (v, &b) in dst.iter_mut().zip(src) {
        *v ^= lut[b as usize];
    }
}

pub(super) fn repair(frame: &[u8], index: usize, out: &mut [u8; FRAG_CHUNK]) -> u16 {
    let g = groups(frame.len().div_ceil(FRAG_CHUNK));
    let row = index / g;
    out.fill(0);
    for (col, src) in frame
        .chunks(FRAG_CHUNK)
        .skip(index % g)
        .step_by(g)
        .enumerate()
    {
        add(out, src, coefficient(row, col));
    }
    (BASE + index) as u16
}

pub(super) fn index(id: u16, count: usize) -> Option<usize> {
    let idx = (id as usize).checked_sub(BASE)?;
    (count >= 2 && idx < repairs(count, 4)).then_some(idx)
}

#[derive(Default)]
pub(super) struct Recovery {
    rows: Vec<Option<Box<[u8]>>>,
    available: Vec<usize>,
    total: usize,
}
impl Recovery {
    pub(super) fn store(&mut self, index: usize, count: usize, payload: &[u8]) {
        let g = groups(count);
        if self.rows.is_empty() {
            self.rows.resize_with(repairs(count, 4), || None);
            self.available.resize(g, 0);
        }
        if self.rows[index].is_none() {
            self.rows[index] = Some(payload.into());
            self.available[index % g] += 1;
            self.total += 1;
        }
    }
    pub(super) fn recover(
        &mut self,
        data: &mut Vec<u8>,
        present: &[bool],
        len: usize,
        missing: usize,
    ) -> bool {
        if self.total < missing {
            return false;
        }
        let g = groups(present.len());
        let mut needed = [0usize; 64];
        for (i, &received) in present.iter().enumerate() {
            if !received {
                needed[i % g] += 1;
            }
        }
        if (0..g).any(|i| needed[i] > self.available[i]) {
            return false;
        }
        data.resize(len, 0);
        for group in 0..g {
            let n = needed[group];
            if n == 0 {
                continue;
            }
            let absent: Vec<_> = (group..present.len())
                .step_by(g)
                .filter(|&i| !present[i])
                .collect();
            let mut matrix = [[0u8; MAX_ROWS]; MAX_ROWS];
            let mut rhs = Vec::with_capacity(n);
            for (r, slot) in self.rows.iter_mut().skip(group).step_by(g).enumerate() {
                let Some(mut bytes) = slot.take() else {
                    continue;
                };
                for (j, &col) in absent.iter().enumerate() {
                    matrix[rhs.len()][j] = coefficient(r, col / g);
                }
                for (i, src) in data.chunks(FRAG_CHUNK).enumerate().skip(group).step_by(g) {
                    if present[i] {
                        add(&mut bytes, src, coefficient(r, i / g));
                    }
                }
                rhs.push(bytes);
                if rhs.len() == n {
                    break;
                }
            }
            // Every square Cauchy submatrix is nonsingular. Also reject
            // a zero pivot defensively instead of emitting a corrupt frame.
            for j in 0..n {
                let scale = GF.inv[matrix[j][j] as usize];
                if scale == 0 {
                    return false;
                }
                let lut = &GF.mul[scale as usize];
                for v in &mut matrix[j][..n] {
                    *v = lut[*v as usize];
                }
                for v in rhs[j].iter_mut() {
                    *v = lut[*v as usize];
                }
                let row = matrix[j];
                let (before, rest) = rhs.split_at_mut(j);
                let (pivot, after) = rest.split_first_mut().unwrap();
                for (i, dst) in before
                    .iter_mut()
                    .enumerate()
                    .chain(after.iter_mut().enumerate().map(|(i, v)| (i + j + 1, v)))
                {
                    let factor = matrix[i][j];
                    add(&mut matrix[i][..n], &row[..n], factor);
                    add(dst, pivot, factor);
                }
            }
            for (i, bytes) in absent.into_iter().zip(rhs) {
                let start = i * FRAG_CHUNK;
                let end = len.min(start + FRAG_CHUNK);
                data[start..end].copy_from_slice(&bytes[..end - start]);
            }
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::super::*;
    use super::*;
    use rand::{seq::SliceRandom, RngCore, SeedableRng};

    #[test]
    fn erasures_and_short_tail() {
        let mut rng = rand::rngs::StdRng::seed_from_u64(408);
        for n in [2, 3, 4, 16, 59, 64, 65, 200, 1025] {
            let len = (n - 1) * FRAG_CHUNK + 13;
            let mut frame = vec![0; len];
            rng.fill_bytes(&mut frame);
            let g = groups(n);
            let levels = if n > 200 { 1 } else { 4 };
            for level in 1..=levels {
                let rows = repairs(n, level) / g;
                let mut data = frame.clone();
                let mut present = vec![true; n];
                let mut recovery = Recovery::default();
                let mut missing = 0;
                for j in 0..g {
                    let mut candidates: Vec<_> = (j..n).step_by(g).collect();
                    candidates.shuffle(&mut rng);
                    let lost = if j == 0 { rows } else { rows - 1 };
                    for &i in candidates.iter().take(lost) {
                        present[i] = false;
                        missing += 1;
                        data[i * FRAG_CHUNK..len.min((i + 1) * FRAG_CHUNK)].fill(0);
                    }
                    for row in (rows - lost..rows).rev() {
                        let mut bytes = [0; FRAG_CHUNK];
                        let id = repair(&frame, row * g + j, &mut bytes);
                        let idx = index(id, n).unwrap();
                        recovery.store(idx, n, &bytes);
                        recovery.store(idx, n, &bytes);
                    }
                }
                assert_eq!(missing, recovery.total);
                assert!(recovery.recover(&mut data, &present, len, missing));
                assert_eq!(data, frame);
            }
        }
        assert_eq!(repairs(60, 0), 1);
        assert_eq!(repairs(1, 4), 1);
        assert!(index(u16::MAX, 2).is_none());
        assert!(index(0x8000, 1).is_none());
        assert!(index(0x8010, 64).is_none());
    }
    #[test]
    fn loss_hysteresis_and_reordering() {
        let mut monitor = Monitor::default();
        let mut replay = ReplayWindow::new();
        let now = Instant::now();
        for n in 1..=136 {
            if n % 20 != 0 {
                replay.accept(n);
            }
        }
        assert_eq!(monitor.observe(&replay, now), Some(3));
        for block in 1..=24 {
            for pair in 0..64 {
                let i = 136 + (block - 1) * 128 + pair * 2;
                replay.accept(i + 2);
                replay.accept(i + 1);
            }
            let level = monitor.observe(&replay, now + Duration::from_millis(100 * block));
            if block % 8 == 0 {
                assert_eq!(level, Some((3 - block / 8) as u8));
            } else {
                assert_eq!(level, None);
            }
        }
    }
    #[test]
    fn encrypted_repair_first_and_late_originals() {
        let key = [87; 32];
        let mut receiver = FrameReceiver::new(key);
        let payload: Vec<_> = (0..FRAG_CHUNK * 7 + 4).map(|i| (i * 17) as u8).collect();
        let packet = |serial, id: u16, bytes: &[u8]| {
            let mut head = [0u8; FRAG_HDR];
            head[..4].copy_from_slice(&42u32.to_le_bytes());
            head[4..6].copy_from_slice(&id.to_le_bytes());
            head[6..8].copy_from_slice(&8u16.to_le_bytes());
            head[8..12].copy_from_slice(&(payload.len() as u32).to_le_bytes());
            head[12..16].copy_from_slice(&60i32.to_le_bytes());
            PacketBox::new(key)
                .seal_parts(serial, &head, bytes)
                .unwrap()
        };
        let mut received = Vec::new();
        for i in [4, 2, 1] {
            let mut b = [0; FRAG_CHUNK];
            let id = repair(&payload, i, &mut b);
            let p = packet(i as u64 + 9, id, &b);
            assert!(receiver.ingest(&p, &mut false).is_none());
            assert!(receiver.ingest(&p, &mut false).is_none());
        }
        for i in [5, 1, 2, 4, 3, 6, 7, 0] {
            let p = packet(
                i as u64 + 1,
                i as u16,
                &payload[i * FRAG_CHUNK..payload.len().min((i + 1) * FRAG_CHUNK)],
            );
            if let Some((_, _, frame)) = receiver.ingest(&p, &mut false) {
                received.push(frame);
            }
            if i == 3 {
                assert_eq!(received.len(), 1);
            }
        }
        assert_eq!(received, vec![payload]);
        assert!(receiver.frames.is_empty());
    }
}
