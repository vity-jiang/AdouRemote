//! Out-of-band cursor shape synchronization (Windows).
//! The viewer renders its own local hardware cursor at 0 network latency; only
//! cursor shape changes (system IDC ids, or rare custom bitmaps cached by hash)
//! travel over the reliable control stream. Cursor position never round-trips.
#![cfg(windows)]

use crate::proto::H_CURSOR_SHAPE;
use crate::tls::{send_msg, Channel};
use crate::win::{self, HICON};
use std::collections::{HashMap, HashSet};
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread;
use std::time::Duration;

pub(crate) const WM_CURSOR_SHAPE_MSG: u32 = win::WM_APP + 49;

const CURSOR_SHOWING: u32 = 0x0001;
const DI_NORMAL: u32 = 0x0003;
const DIB_RGB_COLORS: u32 = 0;

// Canonical Windows cursor resource IDs mapped to compact protocol IDs 1..=14.
const SYSTEM_CURSORS: [(u16, u8); 14] = [
    (32512, 1),  // IDC_ARROW
    (32513, 2),  // IDC_IBEAM
    (32514, 3),  // IDC_WAIT
    (32515, 4),  // IDC_CROSS
    (32516, 5),  // IDC_UPARROW
    (32642, 6),  // IDC_SIZENWSE
    (32643, 7),  // IDC_SIZENESW
    (32644, 8),  // IDC_SIZEWE
    (32645, 9),  // IDC_SIZENS
    (32646, 10), // IDC_SIZEALL
    (32648, 11), // IDC_NO
    (32649, 12), // IDC_HAND
    (32650, 13), // IDC_APPSTARTING
    (32651, 14), // IDC_HELP
];

#[repr(C)]
struct CURSORINFO {
    cbSize: u32,
    flags: u32,
    hCursor: isize,
    ptScreenPos: win::POINT,
}

#[repr(C)]
struct ICONINFO {
    fIcon: win::BOOL,
    xHotspot: u32,
    yHotspot: u32,
    hbmMask: isize,
    hbmColor: isize,
}

#[repr(C)]
struct BITMAP {
    bmType: i32,
    bmWidth: i32,
    bmHeight: i32,
    bmWidthBytes: i32,
    bmPlanes: u16,
    bmBitsPixel: u16,
    bmBits: *mut c_void,
}

#[repr(C)]
struct BITMAPINFOHEADER {
    biSize: u32,
    biWidth: i32,
    biHeight: i32,
    biPlanes: u16,
    biBitCount: u16,
    biCompression: u32,
    biSizeImage: u32,
    biXPelsPerMeter: i32,
    biYPelsPerMeter: i32,
    biClrUsed: u32,
    biClrImportant: u32,
}

#[repr(C)]
struct BITMAPINFO {
    bmiHeader: BITMAPINFOHEADER,
    bmiColors: [u32; 3],
}

extern "system" {
    fn GetCursorInfo(info: *mut CURSORINFO) -> win::BOOL;
    fn GetIconInfo(icon: HICON, info: *mut ICONINFO) -> win::BOOL;
    fn GetObjectW(obj: isize, size: i32, out: *mut c_void) -> i32;
    fn CreateCompatibleDC(hdc: win::HDC) -> win::HDC;
    fn CreateDIBSection(
        hdc: win::HDC,
        bmi: *const BITMAPINFO,
        usage: u32,
        bits: *mut *mut c_void,
        section: isize,
        offset: u32,
    ) -> isize;
    fn DeleteObject(obj: isize) -> win::BOOL;
    fn DeleteDC(hdc: win::HDC) -> win::BOOL;
    fn DrawIconEx(
        hdc: win::HDC,
        x: i32,
        y: i32,
        icon: HICON,
        w: i32,
        h: i32,
        step: u32,
        flicker_free: isize,
        flags: u32,
    ) -> win::BOOL;
    fn CreateBitmap(w: i32, h: i32, planes: u32, bpp: u32, bits: *const c_void) -> isize;
    fn CreateIconIndirect(info: *const ICONINFO) -> HICON;
    fn DestroyIcon(icon: HICON) -> win::BOOL;
}

fn system_table() -> &'static Vec<(isize, u8)> {
    static TABLE: OnceLock<Vec<(isize, u8)>> = OnceLock::new();
    TABLE.get_or_init(|| {
        SYSTEM_CURSORS
            .iter()
            .map(|(res, id)| (unsafe { win::LoadCursorW(0, *res as usize as *const u16) }, *id))
            .collect()
    })
}

fn system_id_for(hcursor: isize) -> Option<u8> {
    system_table()
        .iter()
        .find(|(handle, _)| *handle == hcursor)
        .map(|(_, id)| *id)
}

fn cursor_for_system_id(id: u8) -> isize {
    system_table()
        .iter()
        .find(|(_, sid)| *sid == id)
        .map(|(handle, _)| *handle)
        .unwrap_or_else(|| unsafe { win::LoadCursorW(0, 32512usize as *const u16) })
}

fn fnv1a(bytes: &[u8]) -> u32 {
    let mut h: u32 = 0x811c9dc5;
    for b in bytes {
        h ^= *b as u32;
        h = h.wrapping_mul(0x01000193);
    }
    h
}

// Returns (w, h, hotspot_x, hotspot_y, BGRA pixels with guaranteed alpha).
fn capture_custom_bitmap(hcursor: isize) -> Option<(u16, u16, u16, u16, Vec<u8>)> {
    unsafe {
        let mut info: ICONINFO = std::mem::zeroed();
        if GetIconInfo(hcursor as HICON, &mut info) == 0 {
            return None;
        }
        let bitmap_handle = if info.hbmColor != 0 {
            info.hbmColor
        } else {
            info.hbmMask
        };
        let mut bm: BITMAP = std::mem::zeroed();
        if bitmap_handle == 0
            || GetObjectW(bitmap_handle, std::mem::size_of::<BITMAP>() as i32, &mut bm as *mut _ as *mut _)
                == 0
            || bm.bmWidth <= 0
        {
            if info.hbmMask != 0 {
                DeleteObject(info.hbmMask);
            }
            if info.hbmColor != 0 {
                DeleteObject(info.hbmColor);
            }
            return None;
        }
        let raw_h = if info.hbmColor != 0 { bm.bmHeight } else { bm.bmHeight / 2 };
        let raw_w = bm.bmWidth.max(1);
        let raw_h = raw_h.max(1);
        if info.hbmMask != 0 {
            DeleteObject(info.hbmMask);
        }
        if info.hbmColor != 0 {
            DeleteObject(info.hbmColor);
        }

        let dw = raw_w.min(128);
        let dh = raw_h.min(128);
        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: dw,
                biHeight: -dh, // top-down
                biPlanes: 1,
                biBitCount: 32,
                biCompression: 0, // BI_RGB
                biSizeImage: 0,
                biXPelsPerMeter: 0,
                biYPelsPerMeter: 0,
                biClrUsed: 0,
                biClrImportant: 0,
            },
            bmiColors: [0; 3],
        };
        let dc = CreateCompatibleDC(0);
        if dc == 0 {
            return None;
        }
        let mut bits: *mut c_void = std::ptr::null_mut();
        let dib = CreateDIBSection(dc, &bmi, DIB_RGB_COLORS, &mut bits, 0, 0);
        if dib == 0 || bits.is_null() {
            DeleteDC(dc);
            return None;
        }
        let old = win::SelectObject(dc, dib);
        let len = (dw * dh * 4) as usize;
        std::ptr::write_bytes(bits as *mut u8, 0, len);
        DrawIconEx(dc, 0, 0, hcursor as HICON, dw, dh, 0, 0, DI_NORMAL);
        let mut pixels = std::slice::from_raw_parts(bits as *const u8, len).to_vec();
        win::SelectObject(dc, old);
        DeleteObject(dib);
        DeleteDC(dc);

        // Some monochrome GDI paths write RGB without touching alpha.
        if pixels.chunks_exact(4).all(|p| p[3] == 0) {
            for p in pixels.chunks_exact_mut(4) {
                if p[0] != 0 || p[1] != 0 || p[2] != 0 {
                    p[3] = 255;
                }
            }
        }
        let hx = (info.xHotspot.min(raw_w as u32 - 1) as i64 * dw as i64 / raw_w as i64) as u16;
        let hy = (info.yHotspot.min(raw_h as u32 - 1) as i64 * dh as i64 / raw_h as i64) as u16;
        Some((dw as u16, dh as u16, hx, hy, pixels))
    }
}

pub(crate) fn start_host_sender(ch: Arc<Channel>, stop: Arc<AtomicBool>) {
    thread::Builder::new()
        .name("cursor-shape".into())
        .spawn(move || {
            let mut last_key: Option<u64> = None;
            let mut sent_custom: HashSet<u32> = HashSet::new();
            while !stop.load(Ordering::Acquire) && !ch.is_closed() {
                let mut ci = CURSORINFO {
                    cbSize: std::mem::size_of::<CURSORINFO>() as u32,
                    flags: 0,
                    hCursor: 0,
                    ptScreenPos: win::POINT { x: 0, y: 0 },
                };
                if unsafe { GetCursorInfo(&mut ci) } != 0 {
                    let mut payload = Vec::new();
                    let key;
                    if ci.flags & CURSOR_SHOWING == 0 {
                        key = 0;
                        payload.push(0u8);
                    } else if let Some(id) = system_id_for(ci.hCursor) {
                        key = id as u64;
                        payload.push(id);
                    } else if let Some((w, h, hx, hy, pixels)) = capture_custom_bitmap(ci.hCursor) {
                        let hash = fnv1a(&pixels).wrapping_add(w as u32 ^ ((h as u32) << 16));
                        key = (1u64 << 63) | hash as u64;
                        if sent_custom.contains(&hash) {
                            payload.push(15u8);
                            payload.extend_from_slice(&hash.to_le_bytes());
                        } else {
                            if sent_custom.len() >= 64 {
                                sent_custom.clear();
                            }
                            sent_custom.insert(hash);
                            payload.push(16u8);
                            payload.extend_from_slice(&hash.to_le_bytes());
                            payload.extend_from_slice(&w.to_le_bytes());
                            payload.extend_from_slice(&h.to_le_bytes());
                            payload.extend_from_slice(&hx.to_le_bytes());
                            payload.extend_from_slice(&hy.to_le_bytes());
                            payload.extend_from_slice(&pixels);
                        }
                    } else {
                        key = 1;
                        payload.push(1u8);
                    }
                    if last_key != Some(key) {
                        send_msg(&ch, H_CURSOR_SHAPE, &payload);
                        last_key = Some(key);
                    }
                }
                thread::sleep(Duration::from_millis(20));
            }
        })
        .ok();
}

fn icon_cache() -> &'static Mutex<HashMap<u32, isize>> {
    static CACHE: OnceLock<Mutex<HashMap<u32, isize>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn make_icon_from_bgra(w: u16, h: u16, hx: u16, hy: u16, bgra: &[u8]) -> isize {
    if w == 0 || h == 0 || w > 128 || h > 128 || bgra.len() != (w as usize) * (h as usize) * 4 {
        return 0;
    }
    let (w, h) = (w as i32, h as i32);
    let stride = ((w + 31) / 32 * 4) as usize;
    let mut mask = vec![0u8; stride * h as usize];
    for y in 0..h as usize {
        for x in 0..w as usize {
            if bgra[(y * w as usize + x) * 4 + 3] < 128 {
                mask[y * stride + x / 8] |= 0x80 >> (x % 8);
            }
        }
    }
    unsafe {
        let hbm_color = CreateBitmap(w, h, 1, 32, bgra.as_ptr() as *const c_void);
        let hbm_mask = CreateBitmap(w, h, 1, 1, mask.as_ptr() as *const c_void);
        if hbm_color == 0 || hbm_mask == 0 {
            if hbm_color != 0 {
                DeleteObject(hbm_color);
            }
            if hbm_mask != 0 {
                DeleteObject(hbm_mask);
            }
            return 0;
        }
        let mut info = ICONINFO {
            fIcon: 1,
            xHotspot: hx as u32,
            yHotspot: hy as u32,
            hbmMask: hbm_mask,
            hbmColor: hbm_color,
        };
        let icon = CreateIconIndirect(&mut info);
        DeleteObject(hbm_color);
        DeleteObject(hbm_mask);
        icon
    }
}

// Returns cursor handle semantics for WM_CURSOR_SHAPE_MSG:
//   0 => hide cursor (host explicitly hid its pointer), >0 => HCURSOR, -1 => keep default.
fn decode_viewer_handle(payload: &[u8]) -> isize {
    let Some(kind) = payload.first().copied() else {
        return -1;
    };
    match kind {
        0 => 0,
        1..=14 => cursor_for_system_id(kind),
        15 => {
            if payload.len() != 5 {
                return -1;
            }
            let hash = u32::from_le_bytes(payload[1..5].try_into().unwrap());
            icon_cache().lock().unwrap().get(&hash).copied().unwrap_or(-1)
        }
        16 => {
            if payload.len() < 13 {
                return -1;
            }
            let hash = u32::from_le_bytes(payload[1..5].try_into().unwrap());
            let w = u16::from_le_bytes(payload[5..7].try_into().unwrap());
            let h = u16::from_le_bytes(payload[7..9].try_into().unwrap());
            let hx = u16::from_le_bytes(payload[9..11].try_into().unwrap());
            let hy = u16::from_le_bytes(payload[11..13].try_into().unwrap());
            let pixels = &payload[13..];
            let icon = make_icon_from_bgra(w, h, hx, hy, pixels);
            if icon == 0 {
                return -1;
            }
            let mut cache = icon_cache().lock().unwrap();
            if cache.len() >= 64 {
                for (_, old) in cache.drain() {
                    unsafe { DestroyIcon(old as HICON); }
                }
            }
            if let Some(old) = cache.insert(hash, icon) {
                if old != icon {
                    unsafe { DestroyIcon(old as HICON); }
                }
            }
            icon
        }
        _ => -1,
    }
}

pub(crate) fn handle_viewer_shape(hwnd: win::HWND, payload: &[u8]) {
    let target = decode_viewer_handle(payload);
    if target == -1 {
        return;
    }
    unsafe { win::PostMessageW(hwnd, WM_CURSOR_SHAPE_MSG, 0, target); }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn system_ids_map_to_live_shared_cursors() {
        assert_eq!(system_id_for(unsafe { win::LoadCursorW(0, 32512usize as *const u16) }), Some(1));
        for id in 1..=14u8 {
            assert_ne!(cursor_for_system_id(id), 0);
        }
    }

    #[test]
    fn custom_bgra_builds_valid_icon_and_hidden_decodes_to_zero() {
        let mut bgra = vec![0u8; 4 * 4 * 4];
        for px in bgra.chunks_exact_mut(4) {
            px.copy_from_slice(&[10, 200, 30, 255]);
        }
        let icon = make_icon_from_bgra(4, 4, 1, 1, &bgra);
        assert_ne!(icon, 0);
        unsafe { DestroyIcon(icon); }
        assert_eq!(decode_viewer_handle(&[0]), 0);
        assert_eq!(decode_viewer_handle(&[99]), -1);
    }
}
