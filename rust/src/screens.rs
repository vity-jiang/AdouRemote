//! A single encoded surface contains only the displays explicitly checked by
//! the host. Tile coordinates are encoded pixels, desktop coordinates are
//! physical pixels on Windows and global display points on macOS.
use std::sync::atomic::{AtomicUsize, Ordering};
pub const LIMIT: usize = 8;
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Screen {
    pub id: u64,
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
    pub pw: i32,
    pub ph: i32,
    pub number: i32,
    pub left: i32,
    pub top: i32,
    pub width: i32,
    pub height: i32,
}
extern "C" {
    fn ListDisplays(out: *mut Screen, limit: i32) -> i32;
    fn DisplaysValid(s: *const Screen, n: i32) -> i32;
}
pub fn list() -> Vec<Screen> {
    let mut all = [Screen::default(); LIMIT];
    let n = unsafe { ListDisplays(all.as_mut_ptr(), LIMIT as i32) };
    if n < 1 || n > LIMIT as i32 {
        return vec![];
    }
    let mut v = all[..n as usize].to_vec();
    v.sort_by_key(|s| (s.number != 1, s.x, s.y));
    for (i, s) in v.iter_mut().enumerate() {
        s.number = i as i32 + 1
    }
    v
}
impl Screen {
    pub fn title(&self) -> String {
        let name = if self.number == 1 {
            "主屏".into()
        } else {
            format!("屏幕 {}", self.number)
        };
        format!("{}  {} × {}", name, self.pw, self.ph)
    }
    fn fit(&self, w: i32, h: i32) -> (i32, i32) {
        let f = 1f64
            .min(w as f64 / self.pw as f64)
            .min(h as f64 / self.ph as f64);
        (
            (self.pw as f64 * f).round() as i32 & !1,
            (self.ph as f64 * f).round() as i32 & !1,
        )
    }
    pub fn rect(&self) -> [i32; 4] {
        [self.left, self.top, self.width, self.height]
    }
}
pub fn select(s: &mut Vec<Screen>, mask: u32) {
    let mut i = 0;
    s.retain(|_| {
        let yes = mask & (1 << i) != 0;
        i += 1;
        yes
    });
}
#[derive(Clone, Default)]
pub struct Plan {
    pub items: Vec<Screen>,
    pub w: i32,
    pub h: i32,
}
impl Plan {
    pub fn new(mut items: Vec<Screen>, max_w: i32, max_h: i32) -> Result<Self, String> {
        let n = items.len() as i32;
        if !(1..=LIMIT as i32).contains(&n)
            || items.iter().any(|s| {
                [s.pw, s.ph, s.w, s.h]
                    .iter()
                    .any(|v| !(1..=65535).contains(v))
            })
        {
            return Err("没有可共享的屏幕".into());
        }
        // Pick the grid with the most useful pixels. Tighten the grid around
        // the actual fitted tiles so mixed portrait/landscape wastes less space.
        let mut best = None;
        for cols in 1..=n {
            let rows = (n + cols - 1) / cols;
            let mut cw = vec![0; cols as usize];
            let mut rh = vec![0; rows as usize];
            let mut score = 0;
            let mut trial = items.clone();
            for (i, t) in trial.iter_mut().enumerate() {
                let (w, h) = t.fit(max_w.min(3840 / cols), max_h.min(2160 / rows));
                t.width = w;
                t.height = h;
                score += w * h;
                let (x, y) = (i % cw.len(), i / cw.len());
                cw[x] = cw[x].max(w);
                rh[y] = rh[y].max(h);
            }
            let w: i32 = cw.iter().sum();
            let h: i32 = rh.iter().sum();
            if w < 160 || h < 90 || trial.iter().any(|t| t.width < 2 || t.height < 2) {
                continue;
            }
            for (i, t) in trial.iter_mut().enumerate() {
                let (x, y) = (i % cw.len(), i / cw.len());
                t.left = cw[..x].iter().sum::<i32>() + ((cw[x] - t.width) / 2 & !1);
                t.top = rh[..y].iter().sum::<i32>() + ((rh[y] - t.height) / 2 & !1);
            }
            let rank = (score, -(w * h), cols);
            if best.as_ref().is_none_or(|(r, _, _, _)| *r < rank) {
                best = Some((rank, w, h, trial))
            }
        }
        let (_, w, h, v) = best.ok_or("屏幕尺寸不受支持")?;
        items = v;
        Ok(Self { items, w, h })
    }
    pub fn valid(&self) -> bool {
        !self.items.is_empty()
            && unsafe { DisplaysValid(self.items.as_ptr(), self.items.len() as i32) != 0 }
    }
    pub fn write(&self, info: &mut Vec<u8>) {
        // No device handles, physical desktop offsets or unapproved displays.
        info.extend_from_slice(b"MON1");
        for t in &self.items {
            for v in [t.number, t.pw, t.ph, t.left, t.top, t.width, t.height] {
                info.extend_from_slice(&(v as u16).to_le_bytes())
            }
        }
    }
    pub fn point(&self, x: i32, y: i32) -> Option<(i32, i32)> {
        if !(0..=65535).contains(&x) || !(0..=65535).contains(&y) {
            return None;
        }
        let u = x * (self.w - 1);
        let v = y * (self.h - 1);
        for s in &self.items {
            let map = |p: i32, start: i32, size: i32, len: i32| {
                let a = p - start * 65535;
                let max = (size - 1) * 65535;
                if a < -32767 || a > max + 32767 {
                    return None;
                }
                Some(
                    ((a.clamp(0, max) as i64 * (len - 1) as i64 + max as i64 / 2) / max as i64)
                        as i32,
                )
            };
            if let (Some(px), Some(py)) =
                (map(u, s.left, s.width, s.w), map(v, s.top, s.height, s.h))
            {
                return Some((s.x + px, s.y + py));
            }
        }
        None
    }
    pub fn contains(&self, x: i32, y: i32) -> bool {
        self.items
            .iter()
            .any(|s| x >= s.x && y >= s.y && x < s.x + s.w && y < s.y + s.h)
    }
}

#[derive(Default)]
pub struct Views {
    pub items: Vec<Screen>,
    pub w: i32,
    pub h: i32,
    current: AtomicUsize,
    pub shown: AtomicUsize,
}
impl Views {
    pub fn read(w: i32, h: i32, data: &[u8]) -> Result<Self, String> {
        let mut v = Self {
            w,
            h,
            ..Default::default()
        };
        if data.is_empty() {
            return Ok(v);
        }
        let err = "共享屏幕布局无效";
        let data = data.strip_prefix(b"MON1").ok_or(err)?;
        if data.is_empty() || data.len() % 14 != 0 || data.len() > LIMIT * 14 {
            return Err(err.into());
        }
        for b in data.chunks_exact(14) {
            let val = |i: usize| u16::from_le_bytes([b[i], b[i + 1]]) as i32;
            let s = Screen {
                number: val(0),
                pw: val(2),
                ph: val(4),
                left: val(6),
                top: val(8),
                width: val(10),
                height: val(12),
                ..Default::default()
            };
            if !(1..=LIMIT as i32).contains(&s.number)
                || s.pw == 0
                || s.ph == 0
                || s.width < 2
                || s.height < 2
                || s.left + s.width > w
                || s.top + s.height > h
                || s.rect().iter().any(|x| x & 1 != 0)
                || v.items.iter().any(|p| {
                    p.number == s.number
                        || (p.left < s.left + s.width
                            && s.left < p.left + p.width
                            && p.top < s.top + s.height
                            && s.top < p.top + p.height)
                })
            {
                return Err(err.into());
            }
            v.items.push(s);
        }
        Ok(v)
    }
    pub fn index(&self) -> usize {
        self.current.load(Ordering::Acquire)
    }
    pub fn change(&self, i: usize) -> bool {
        if self.items.len() < 2 || i > self.items.len() {
            return false;
        }
        self.current.store(i, Ordering::Release);
        true
    }
    pub fn overview(&self) -> bool {
        self.items.len() > 1 && self.index() == self.items.len()
    }
    pub fn hit(&self, x: i32, y: i32) -> Option<usize> {
        if !self.overview() || !(0..=65535).contains(&x) || !(0..=65535).contains(&y) {
            return None;
        }
        let x = (x * (self.w - 1) + 32767) / 65535;
        let y = (y * (self.h - 1) + 32767) / 65535;
        self.items
            .iter()
            .position(|s| x >= s.left && x < s.left + s.width && y >= s.top && y < s.top + s.height)
    }
    pub fn crop(&self) -> [i32; 4] {
        self.items
            .get(self.index())
            .map(Screen::rect)
            .unwrap_or([0, 0, self.w, self.h])
    }
    pub fn wire(&self, x: i32, y: i32) -> (i32, i32) {
        if self.items.len() < 2 {
            return (x, y);
        }
        let [l, t, w, h] = self.crop();
        let norm = |p: i32, start: i32, size: i32, full: i32| {
            (start * 65535 + p.clamp(0, 65535) * (size - 1) + (full - 1) / 2) / (full - 1)
        };
        (norm(x, l, w, self.w), norm(y, t, h, self.h))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn panel(n: i32, x: i32, y: i32, w: i32, h: i32, scale: i32) -> Screen {
        Screen {
            id: n as u64 + 9000,
            x,
            y,
            w,
            h,
            pw: w * scale,
            ph: h * scale,
            number: n,
            ..Default::default()
        }
    }
    fn setup(items: Vec<Screen>, cap: (i32, i32)) -> (Plan, Views) {
        let p = Plan::new(items, cap.0, cap.1).unwrap();
        let mut data = Vec::new();
        p.write(&mut data);
        let views = Views::read(p.w, p.h, &data).unwrap();
        (p, views)
    }
    #[test]
    fn only_checked_secondary_at_negative_origin() {
        let mut screens = vec![
            panel(1, 0, 0, 1920, 1080, 1),
            panel(2, -1080, -315, 1080, 1920, 1),
        ];
        select(&mut screens, 2);
        let (plan, v) = setup(screens, (1920, 1080));
        assert_eq!(plan.items.len(), 1);
        assert_eq!(v.items[0].number, 2);
        assert_eq!(v.items[0].id, 0);
        assert_eq!(v.items[0].x, 0);
        assert!(!v.change(1));
        assert!(!plan.contains(0, 0));
        assert!(plan.contains(-1, 0));
        assert_eq!(plan.point(0, 0), Some((-1080, -315)));
        assert_eq!(plan.point(65535, 65535), Some((-1, 1604)));
        assert!(plan.point(-1, 0).is_none());
        assert!(plan.point(65536, 0).is_none());
        let mut items = plan.items;
        select(&mut items, 0);
        assert!(Plan::new(items, 1920, 1080).is_err());
    }
    #[test]
    fn roundtrip_mixed_dpi_retina_portrait_grid() {
        let panels = vec![
            panel(1, 0, 0, 1512, 982, 2),
            panel(2, -2160, -190, 2160, 3840, 1),
            panel(3, 0, -1080, 1920, 1080, 1),
            panel(4, 1512, 0, 3840, 2160, 1),
            panel(5, 0, 982, 1024, 768, 1),
            panel(6, 0, 1750, 1280, 800, 1),
            panel(7, 0, 2550, 3440, 1440, 1),
            panel(8, 0, 3990, 1600, 900, 2),
        ];
        for n in 2..=8 {
            for cap in [(1280, 720), (1920, 1080), (3840, 2160)] {
                let (p, v) = setup(panels[..n].to_vec(), cap);
                assert!(p.w <= 3840 && p.h <= 2160);
                for (i, t) in p.items.iter().enumerate() {
                    assert!(v.change(i));
                    assert_eq!(v.crop(), t.rect());
                    assert!(!v.overview());
                    assert!(t.width <= cap.0 && t.height <= cap.1);
                    for pos in [0, 1, 200, 6553, 32768, 65534, 65535] {
                        let (x, y) = v.wire(pos, 65535 - pos);
                        let (px, py) = p.point(x, y).unwrap();
                        assert!(px >= t.x && px < t.x + t.w && py >= t.y && py < t.y + t.h);
                        assert!((px - t.x - ((t.w - 1) * pos / 65535)).abs() <= 1);
                        assert!((py - t.y - ((t.h - 1) * (65535 - pos) / 65535)).abs() <= 1);
                    }
                }
                assert!(v.change(n) && v.overview());
                assert_eq!(v.crop(), [0, 0, p.w, p.h]);
                assert!(!v.change(n + 1));
            }
        }
    }
    #[test]
    fn blank_space_and_corrupted_layout_rejected() {
        let (p, _) = setup(
            vec![
                panel(1, 0, 0, 1920, 1080, 1),
                panel(3, 2500, 0, 800, 600, 1),
            ],
            (1920, 1080),
        );
        assert_eq!(p.point(65535, 0), None);
        let mut data = vec![];
        p.write(&mut data);
        assert!(Views::read(p.w, p.h, &data[..data.len() - 1]).is_err());
        assert!(Views::read(p.w - 2, p.h, &data).is_err());
        data[18] = 1;
        assert!(Views::read(p.w, p.h, &data).is_err());
        data[18] = 3;
        data[24..26].copy_from_slice(&0u16.to_le_bytes());
        assert!(Views::read(p.w, p.h, &data).is_err());
        assert_eq!(
            Views::read(1280, 720, &[]).unwrap().crop(),
            [0, 0, 1280, 720]
        );
    }
    #[test]
    fn local_enumeration_rejects_stale_display_before_capture() {
        let mut p = Plan::new(list(), 1920, 1080).unwrap();
        assert!(p.valid());
        p.items[0].x += 1;
        assert!(!p.valid());
        assert!(crate::media::Media::start_displays(&p, 30, 6000000).is_err());
    }
}
