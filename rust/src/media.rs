#![allow(dead_code)]
use std::ffi::{c_char, c_void, CStr};

#[repr(C)]
pub struct Pipeline {
    _private: [u8; 0],
}

extern "C" {
    fn InstallCrashLog(path: *const u16);
    #[cfg(windows)]
    fn StartCapture(slot: *mut *mut Pipeline, w: *mut i32, h: *mut i32, hz: i32, bps: i32) -> i32;
    #[cfg(windows)]
    fn VideoProbe(
        monitor: u64,
        w: i32,
        h: i32,
        hz: i32,
        bits: i32,
        mode: i32,
        data: *mut u8,
        length: i32,
        encode: i32,
    ) -> i32;
    #[cfg(windows)]
    fn DisplayRate(monitor: u64) -> i32;
    fn StartDisplays(
        slot: *mut *mut Pipeline,
        items: *const crate::session::screens::Screen,
        n: i32,
        w: i32,
        h: i32,
        fps: i32,
        bits: i32,
        #[cfg(windows)] mode: i32,
    ) -> i32;
    #[cfg(windows)]
    fn ViewCrop(p: *mut Pipeline, l: i32, t: i32, w: i32, h: i32);
    fn Capture(p: *mut Pipeline, data: *mut *const u8) -> i32;
    fn CaptureStamp(p: *mut Pipeline) -> i32;
    fn StartView(
        slot: *mut *mut Pipeline,
        target: *mut c_void,
        w: i32,
        h: i32,
        fps: i32,
        rate: i32,
        #[cfg(windows)] mode: i32,
    ) -> i32;
    fn Display(p: *mut Pipeline, data: *const u8, len: i32) -> i32;
    fn ForceKeyFrame(p: *mut Pipeline) -> i32;
    fn SetCaptureBitrate(p: *mut Pipeline, bps: i32) -> i32;
    fn PaceDatagrams(micros: i32);
    fn Finish(p: *mut Pipeline);
    fn LastFailure() -> *const c_char;
}

#[cfg(target_os = "macos")]
pub fn install_crash_log(_: &std::path::Path) {}

#[cfg(windows)]
pub fn install_crash_log(path: &std::path::Path) {
    use std::os::windows::ffi::OsStrExt;
    let wide: Vec<_> = path.as_os_str().encode_wide().chain([0]).collect();
    unsafe { InstallCrashLog(wide.as_ptr()) };
}

fn last_error() -> String {
    unsafe {
        let p = LastFailure();
        if p.is_null() {
            "媒体错误".to_string()
        } else {
            CStr::from_ptr(p).to_string_lossy().into_owned()
        }
    }
}

pub struct Media {
    handle: *mut Pipeline,
    pub width: i32,
    pub height: i32,
    pub hz: i32,
    pub bits: i32,
}

unsafe impl Send for Media {}

impl Media {
    #[cfg(windows)]
    pub fn start_capture(w: i32, h: i32, fps: i32, bps: i32) -> Result<Media, String> {
        let mut slot: *mut Pipeline = std::ptr::null_mut();
        let mut aw = w;
        let mut ah = h;
        let r = unsafe { StartCapture(&mut slot, &mut aw, &mut ah, fps, bps) };
        if r < 0 {
            return Err(last_error());
        }
        Ok(Media {
            handle: slot,
            width: aw,
            height: ah,
            hz: fps,
            bits: bps,
        })
    }

    #[cfg(windows)]
    pub fn display_rate(monitor: u64) -> i32 {
        unsafe { DisplayRate(monitor) }
    }

    #[cfg(windows)]
    pub fn probe(
        monitor: u64,
        [w, h, hz, bits]: [i32; 4],
        mode: u8,
        packet: &mut Vec<u8>,
        encode: bool,
    ) -> Result<(), String> {
        if encode {
            packet.resize(256 * 1024, 0);
        }
        if packet.is_empty() || packet.len() > 256 * 1024 {
            return Err("无效视频探测".into());
        }
        let n = unsafe {
            VideoProbe(
                monitor,
                w,
                h,
                hz,
                bits,
                mode.into(),
                packet.as_mut_ptr(),
                packet.len() as i32,
                encode as i32,
            )
        };
        if n <= 0 {
            if encode {
                packet.clear();
            }
            return Err(last_error());
        }
        if encode {
            packet.truncate(n as usize);
        }
        Ok(())
    }

    pub fn start_displays(
        plan: &crate::session::screens::Plan,
        fps: i32,
        bits: i32,
    ) -> Result<Media, String> {
        Self::start_mode(plan, fps, bits, 0)
    }

    pub fn start_mode(
        plan: &crate::session::screens::Plan,
        fps: i32,
        bits: i32,
        mode: u8,
    ) -> Result<Media, String> {
        if !plan.valid() {
            return Err("共享屏幕已改变，请重新授权".into());
        }
        let mut slot = std::ptr::null_mut();
        if unsafe {
            StartDisplays(
                &mut slot,
                plan.items.as_ptr(),
                plan.items.len() as i32,
                plan.w,
                plan.h,
                fps,
                bits,
                #[cfg(windows)]
                mode.into(),
            )
        } < 0
        {
            return Err(last_error());
        }
        Ok(Media {
            handle: slot,
            width: plan.w,
            height: plan.h,
            hz: fps,
            bits,
        })
    }

    #[cfg(windows)]
    pub fn set_crop(&mut self, [l, t, w, h]: [i32; 4]) {
        unsafe { ViewCrop(self.handle, l, t, w, h) }
    }

    pub fn start_view(hwnd: isize, w: i32, h: i32, fps: i32, bits: i32) -> Result<Media, String> {
        Self::view_mode(hwnd, w, h, fps, bits, 0)
    }

    pub fn view_mode(
        hwnd: isize,
        w: i32,
        h: i32,
        fps: i32,
        bits: i32,
        mode: u8,
    ) -> Result<Media, String> {
        let mut slot: *mut Pipeline = std::ptr::null_mut();
        let r = unsafe {
            StartView(
                &mut slot,
                hwnd as *mut c_void,
                w,
                h,
                fps,
                bits,
                #[cfg(windows)]
                mode.into(),
            )
        };
        if r < 0 {
            return Err(last_error());
        }
        Ok(Media {
            handle: slot,
            width: w,
            height: h,
            hz: fps,
            bits,
        })
    }

    // Pipeline::latest is owned by this Media. The exclusive borrow prevents
    // another Capture or Finish until the encoded slice is no longer in use.
    pub fn next_frame(&mut self) -> Result<Option<(&[u8], i32)>, String> {
        let mut data: *const u8 = std::ptr::null();
        let n = unsafe { Capture(self.handle, &mut data) };
        if n < 0 {
            return Err(last_error());
        }
        if n == 0 || data.is_null() {
            return Ok(None);
        }
        let bytes = unsafe { std::slice::from_raw_parts(data, n as usize) };
        let stamp = unsafe { CaptureStamp(self.handle) };
        Ok(Some((bytes, stamp)))
    }

    #[cfg(windows)]
    pub fn present_checked(&mut self, data: &[u8]) -> Result<bool, String> {
        if data.is_empty() {
            return Ok(false);
        }
        match unsafe { Display(self.handle, data.as_ptr(), data.len() as i32) } {
            -1 => Err(last_error()),
            n => Ok(n > 0),
        }
    }

    pub fn present(&mut self, data: &[u8]) -> bool {
        if data.is_empty() {
            return false;
        }
        let r = unsafe { Display(self.handle, data.as_ptr(), data.len() as i32) };
        r > 0
    }

    pub fn force_keyframe(&mut self) {
        if !self.handle.is_null() {
            unsafe {
                ForceKeyFrame(self.handle);
            }
        }
    }

    pub fn set_bitrate(&mut self, bps: i32) -> bool {
        if self.bits == bps {
            return true;
        }
        if unsafe { SetCaptureBitrate(self.handle, bps) } != 1 {
            return false;
        }
        self.bits = bps;
        true
    }

    pub fn pace_us(micros: i32) {
        unsafe { PaceDatagrams(micros) }
    }
}

impl Drop for Media {
    fn drop(&mut self) {
        if !self.handle.is_null() {
            unsafe { Finish(self.handle) };
            self.handle = std::ptr::null_mut();
        }
    }
}

#[cfg(all(test, windows))]
#[test]
#[ignore = "Uses the local GPU with generated black frames only"]
fn codec_loopback() {
    for mode in [0, 1, 2, 5, 6] {
        for hz in [60, 120] {
            let mut data = Vec::new();
            let settings = [1920, 1080, hz, 30_000_000];
            let enc = Media::probe(0, settings, mode, &mut data, true);
            eprintln!("mode={mode} hz={hz} encode={enc:?} bytes={}", data.len());
            if enc.is_ok() {
                let dec = Media::probe(0, settings, mode, &mut data, false);
                eprintln!("mode={mode} hz={hz} decode={dec:?}");
                if mode == 0 && hz == 60 {
                    dec.unwrap();
                }
            } else if mode == 0 && hz == 60 {
                enc.unwrap();
            }
        }
    }
}
