#![allow(dead_code)]
use opus::{Application, Channels, Decoder, Encoder};
use std::ptr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::Arc;
use std::thread;
use std::time::Duration;
use windows::core::GUID;
use windows::Win32::Media::Audio::{
    eConsole, eRender, IAudioCaptureClient, IAudioClient, IAudioRenderClient, IMMDeviceEnumerator,
    MMDeviceEnumerator, AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM,
    AUDCLNT_STREAMFLAGS_LOOPBACK, AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY, WAVEFORMATEX,
};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoTaskMemFree, CLSCTX_ALL, COINIT_MULTITHREADED,
};

const RATE: usize = 48000;
const FRAME: usize = 960; // 20ms

fn init_com() {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
    }
}

fn open_render_client() -> Result<IAudioClient, String> {
    unsafe {
        let enumerator: IMMDeviceEnumerator =
            CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).map_err(|e| e.to_string())?;
        let device = enumerator
            .GetDefaultAudioEndpoint(eRender, eConsole)
            .map_err(|e| e.to_string())?;
        let client: IAudioClient = device
            .Activate(CLSCTX_ALL, None)
            .map_err(|e| e.to_string())?;
        Ok(client)
    }
}

struct Fmt {
    rate: u32,
    channels: u16,
    bits: u16,
    block_align: u16,
    float: bool,
}

fn read_fmt(p: *const WAVEFORMATEX) -> Fmt {
    unsafe {
        let f = &*p;
        let mut float = f.wFormatTag == 3;
        if f.wFormatTag == 0xFFFE && f.cbSize >= 22 {
            let sub = std::ptr::read_unaligned((p as *const u8).add(24) as *const u32);
            float = sub == 3;
        }
        Fmt {
            rate: f.nSamplesPerSec,
            channels: f.nChannels,
            bits: f.wBitsPerSample,
            block_align: f.nBlockAlign,
            float,
        }
    }
}

fn sample_at(data: &[u8], frame: usize, ch: usize, fmt: &Fmt) -> f32 {
    let chn = fmt.channels as usize;
    let c = if ch < chn { ch } else { 0 };
    let off = frame * fmt.block_align as usize + c * (fmt.bits as usize / 8);
    if (fmt.float && fmt.bits != 32) || off + (fmt.bits as usize / 8) > data.len() {
        return 0.0;
    }
    if fmt.float {
        let v = f32::from_le_bytes([data[off], data[off + 1], data[off + 2], data[off + 3]]);
        v.clamp(-1.0, 1.0)
    } else if fmt.bits == 16 {
        let v = i16::from_le_bytes([data[off], data[off + 1]]);
        v as f32 / 32768.0
    } else if fmt.bits == 32 {
        let v = i32::from_le_bytes([data[off], data[off + 1], data[off + 2], data[off + 3]]);
        v as f32 / 2147483648.0
    } else if fmt.bits == 24 {
        let v = i32::from_le_bytes([0, data[off], data[off + 1], data[off + 2]]) >> 8;
        v as f32 / 8388608.0
    } else if fmt.bits == 8 {
        (data[off] as f32 - 128.0) / 128.0
    } else {
        0.0
    }
}

fn to_i16(v: f32) -> i16 {
    (v.clamp(-1.0, 1.0) * 32767.0) as i16
}

fn append_stereo_48k(data: &[u8], frames: usize, fmt: &Fmt, pcm: &mut Vec<i16>) {
    if frames == 0 {
        return;
    }
    if fmt.rate == 0 || fmt.rate == RATE as u32 {
        for i in 0..frames {
            let l = sample_at(data, i, 0, fmt);
            let r = if fmt.channels >= 2 {
                sample_at(data, i, 1, fmt)
            } else {
                l
            };
            pcm.push(to_i16(l));
            pcm.push(to_i16(r));
        }
        return;
    }
    let step = fmt.rate as f64 / RATE as f64;
    let out_frames = ((frames as f64) / step).floor() as usize;
    for i in 0..out_frames {
        let pos = i as f64 * step;
        let idx = pos as usize;
        let frac = (pos - idx as f64) as f32;
        let j = (idx + 1).min(frames - 1);
        let l0 = sample_at(data, idx, 0, fmt);
        let l1 = sample_at(data, j, 0, fmt);
        let r0 = if fmt.channels >= 2 {
            sample_at(data, idx, 1, fmt)
        } else {
            l0
        };
        let r1 = if fmt.channels >= 2 {
            sample_at(data, j, 1, fmt)
        } else {
            l1
        };
        pcm.push(to_i16(l0 + (l1 - l0) * frac));
        pcm.push(to_i16(r0 + (r1 - r0) * frac));
    }
}

/// Capture system audio (loopback) and invoke `on_frame` with Opus packets.
pub fn capture_loopback<F: Fn(Vec<u8>) + Send + 'static>(stop: Arc<AtomicBool>, on_frame: F) {
    thread::spawn(move || {
        init_com();
        let client = match open_render_client() {
            Ok(c) => c,
            Err(_) => return,
        };
        let fmt;
        unsafe {
            let mix = match client.GetMixFormat() {
                Ok(m) if !m.is_null() => m,
                _ => return,
            };
            fmt = read_fmt(mix);
            if !(8_000..=384_000).contains(&fmt.rate)
                || fmt.channels == 0
                || !matches!(fmt.bits, 8 | 16 | 24 | 32)
                || (fmt.float && fmt.bits != 32)
                || u32::from(fmt.block_align) < u32::from(fmt.channels) * u32::from(fmt.bits / 8)
            {
                CoTaskMemFree(Some(mix as *const _));
                return;
            }
            let hr = client.Initialize(
                AUDCLNT_SHAREMODE_SHARED,
                AUDCLNT_STREAMFLAGS_LOOPBACK,
                20_000_000,
                0,
                mix,
                None,
            );
            CoTaskMemFree(Some(mix as *const _));
            if hr.is_err() {
                return;
            }
        }
        let capture: IAudioCaptureClient = match unsafe { client.GetService() } {
            Ok(c) => c,
            Err(_) => return,
        };
        if unsafe { client.Start() }.is_err() {
            return;
        }
        let mut encoder = match Encoder::new(RATE as u32, Channels::Stereo, Application::LowDelay) {
            Ok(e) => e,
            Err(_) => return,
        };
        let _ = encoder.set_bitrate(opus::Bitrate::Bits(96000));
        let mut pcm: Vec<i16> = Vec::new();
        while !stop.load(Ordering::Relaxed) {
            let mut packet_frames = unsafe { capture.GetNextPacketSize().unwrap_or(0) };
            if packet_frames == 0 {
                thread::sleep(Duration::from_millis(5));
                continue;
            }
            while packet_frames > 0 && !stop.load(Ordering::Relaxed) {
                let mut data: *mut u8 = ptr::null_mut();
                let mut frames: u32 = 0;
                let mut flags: u32 = 0;
                if unsafe { capture.GetBuffer(&mut data, &mut frames, &mut flags, None, None) }
                    .is_err()
                {
                    break;
                }
                if data.is_null() || (flags & 2) != 0 {
                    for _ in 0..frames {
                        pcm.push(0);
                        pcm.push(0);
                    }
                } else {
                    let slice = unsafe {
                        std::slice::from_raw_parts(data, frames as usize * fmt.block_align as usize)
                    };
                    append_stereo_48k(slice, frames as usize, &fmt, &mut pcm);
                }
                let _ = unsafe { capture.ReleaseBuffer(frames) };
                while pcm.len() >= FRAME * 2 {
                    let frame: Vec<i16> = pcm.drain(..FRAME * 2).collect();
                    if let Ok(bytes) = encoder.encode_vec(&frame, 400) {
                        if !bytes.is_empty() {
                            on_frame(bytes);
                        }
                    }
                }
                packet_frames = unsafe { capture.GetNextPacketSize().unwrap_or(0) };
            }
        }
        let _ = unsafe { client.Stop() };
    });
}

/// Start an Opus playback thread. Send Opus packets into the returned channel.
pub fn start_player(id:u64) -> Sender<Vec<u8>> {
    let (tx, rx): (Sender<Vec<u8>>, Receiver<Vec<u8>>) = mpsc::channel();
    thread::spawn(move || {
        init_com();
        let client = match open_render_client() {
            Ok(c) => c,
            Err(_) => {
                while rx.recv().is_ok() {}
                return;
            }
        };
        let format = WAVEFORMATEX {
            wFormatTag: 1,
            nChannels: 2,
            nSamplesPerSec: RATE as u32,
            nAvgBytesPerSec: (RATE * 4) as u32,
            nBlockAlign: 4,
            wBitsPerSample: 16,
            cbSize: 0,
        };
        unsafe {
            let hr = client.Initialize(
                AUDCLNT_SHAREMODE_SHARED,
                AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY,
                20_000_000,
                0,
                &format,
                None,
            );
            if hr.is_err() {
                while rx.recv().is_ok() {}
                return;
            }
        }
        let render: IAudioRenderClient = match unsafe { client.GetService() } {
            Ok(r) => r,
            Err(_) => return,
        };
        let buffer_frames = unsafe { client.GetBufferSize().unwrap_or(0) };
        if buffer_frames == 0 || unsafe { client.Start() }.is_err() {
            return;
        }
        let mut decoder = match Decoder::new(RATE as u32, Channels::Stereo) {
            Ok(d) => d,
            Err(_) => return,
        };
        let mut pcm = vec![0i16; FRAME * 2];
        while let Ok(packet) = rx.recv() {
            if crate::session::FOCUS.load(Ordering::Acquire)!=id {continue;}
            let n = match decoder.decode(&packet, &mut pcm, false) {
                Ok(n) => n,
                Err(_) => continue,
            };
            let frames = (n / 2) as u32;
            if frames == 0 {
                continue;
            }
            loop {
                if crate::session::FOCUS.load(Ordering::Acquire)!=id {break;}
                let padding = unsafe { client.GetCurrentPadding().unwrap_or(0) };
                if buffer_frames.saturating_sub(padding) >= frames {
                    if let Ok(ptr) = unsafe { render.GetBuffer(frames) } {
                        if !ptr.is_null() {
                            let bytes = frames as usize * 4;
                            unsafe {
                                std::ptr::copy_nonoverlapping(
                                    pcm.as_ptr() as *const u8,
                                    ptr,
                                    bytes,
                                );
                                let _ = render.ReleaseBuffer(frames, 0);
                            }
                        }
                    }
                    break;
                }
                thread::sleep(Duration::from_millis(2));
            }
        }
        let _ = unsafe { client.Stop() };
    });
    tx
}

pub fn _unused_guid(_: GUID) {}
