//! DPI-aware drawing on the same back buffer as the native edit controls.
use super::*;
use std::cell::RefCell;
use std::collections::HashMap;

type Gp = *mut c_void;

pub(super) mod palette {
    pub const INK: u32 = 0x332319;
    pub const WHITE: u32 = 0xffffff;
    pub const DIM: u32 = 0x927f70;
    pub const LINE: u32 = 0xf1ebe6;
    pub const BLUE: u32 = 0xf56829;
    pub const PALE: u32 = 0xffece3;
    pub const SOFT: u32 = 0xfaf7f5;
    pub const DARK: u32 = 0x775e45;
}

#[repr(C)]
struct StartupInput {
    version: u32,
    callback: Gp,
    suppress_thread: i32,
    suppress_codecs: i32,
}

#[link(name = "gdiplus")]
extern "system" {
    fn GdiplusStartup(token: *mut usize, input: *const StartupInput, output: Gp) -> i32;
    fn GdiplusShutdown(token: usize);
    fn GdipCreateFromHDC(dc: HDC, graphics: *mut Gp) -> i32;
    fn GdipDeleteGraphics(graphics: Gp) -> i32;
    fn GdipSetSmoothingMode(graphics: Gp, mode: i32) -> i32;
    fn GdipSetPixelOffsetMode(graphics: Gp, mode: i32) -> i32;
    fn GdipSetPageUnit(graphics: Gp, unit: i32) -> i32;
    fn GdipTranslateWorldTransform(graphics: Gp, dx: f32, dy: f32, order: i32) -> i32;
    fn GdipScaleWorldTransform(graphics: Gp, x: f32, y: f32, order: i32) -> i32;
    fn GdipCreateSolidFill(color: u32, brush: *mut Gp) -> i32;
    fn GdipSetSolidFillColor(brush: Gp, color: u32) -> i32;
    fn GdipDeleteBrush(brush: Gp) -> i32;
    fn GdipCreatePen1(color: u32, width: f32, unit: i32, pen: *mut Gp) -> i32;
    fn GdipSetPenLineCap197819(pen: Gp, start: i32, end: i32, dash: i32) -> i32;
    fn GdipSetPenLineJoin(pen: Gp, join: i32) -> i32;
    fn GdipSetPenColor(pen: Gp, color: u32) -> i32;
    fn GdipSetPenWidth(pen: Gp, width: f32) -> i32;
    fn GdipDeletePen(pen: Gp) -> i32;
    fn GdipCreatePath(fill: i32, path: *mut Gp) -> i32;
    fn GdipResetPath(path: Gp) -> i32;
    fn GdipStartPathFigure(path: Gp) -> i32;
    fn GdipClosePathFigure(path: Gp) -> i32;
    fn GdipAddPathLine(path: Gp, x: f32, y: f32, x2: f32, y2: f32) -> i32;
    fn GdipAddPathArc(path: Gp, x: f32, y: f32, w: f32, h: f32, a: f32, da: f32) -> i32;
    fn GdipAddPathBezier(
        path: Gp,
        x: f32,
        y: f32,
        a: f32,
        b: f32,
        c: f32,
        d: f32,
        x2: f32,
        y2: f32,
    ) -> i32;
    fn GdipAddPathEllipse(path: Gp, x: f32, y: f32, w: f32, h: f32) -> i32;
    fn GdipAddPathRectangle(path: Gp, x: f32, y: f32, w: f32, h: f32) -> i32;
    fn GdipFillPath(graphics: Gp, brush: Gp, path: Gp) -> i32;
    fn GdipDrawPath(graphics: Gp, pen: Gp, path: Gp) -> i32;
    fn GdipDeletePath(path: Gp) -> i32;
}

pub(super) struct Runtime(usize);

pub(super) fn initialize() -> Result<Runtime, String> {
    let input = StartupInput {
        version: 1,
        callback: ptr::null_mut(),
        suppress_thread: 0,
        suppress_codecs: 1,
    };
    let mut token = 0;
    let status = unsafe { GdiplusStartup(&mut token, &input, ptr::null_mut()) };
    if status != 0 {
        return Err(format!("图形界面初始化失败（GDI+ {status}）"));
    }
    Ok(Runtime(token))
}

impl Drop for Runtime {
    fn drop(&mut self) {
        unsafe { GdiplusShutdown(self.0) }
    }
}

fn argb(rgb: u32) -> u32 {
    let [r, g, b, _] = rgb.to_le_bytes();
    u32::from_be_bytes([255, r, g, b])
}

// Reuse one native path for each paint pass. All icon coordinates are in a
// 24 × 24 view box, in the same units as the UI prototype.
struct Path(Gp);

impl Path {
    fn start(&self) {
        unsafe {
            GdipStartPathFigure(self.0);
        }
    }

    fn close(&self) {
        unsafe {
            GdipClosePathFigure(self.0);
        }
    }

    fn poly(&self, points: &[(f32, f32)]) {
        self.start();
        for pair in points.windows(2) {
            let ((x, y), (u, v)) = (pair[0], pair[1]);
            unsafe {
                GdipAddPathLine(self.0, x, y, u, v);
            }
        }
    }

    fn line(&self, x: f32, y: f32, u: f32, v: f32) {
        self.poly(&[(x, y), (u, v)]);
    }

    fn curve(&self, [x, y, a, b, c, d, u, v]: [f32; 8]) {
        unsafe {
            GdipAddPathBezier(self.0, x, y, a, b, c, d, u, v);
        }
    }

    fn circle(&self, x: f32, y: f32, r: f32) {
        self.start();
        unsafe {
            GdipAddPathEllipse(self.0, x - r, y - r, r * 2., r * 2.);
        }
    }

    fn arc(&self, x: f32, y: f32, r: f32, start: f32, sweep: f32) {
        unsafe {
            GdipAddPathArc(self.0, x - r, y - r, r * 2., r * 2., start, sweep);
        }
    }

    fn rounded(&self, x: f32, y: f32, w: f32, h: f32, radius: f32) {
        self.start();
        let r = radius.min(w.min(h) * 0.5);
        if r <= 0. {
            unsafe {
                GdipAddPathRectangle(self.0, x, y, w, h);
            }
            return;
        }
        self.arc(x + r, y + r, r, 180., 90.);
        self.arc(x + w - r, y + r, r, 270., 90.);
        self.arc(x + w - r, y + h - r, r, 0., 90.);
        self.arc(x + r, y + h - r, r, 90., 90.);
        self.close();
    }
}

pub(super) struct Canvas {
    dc: HDC,
    scale: f32,
    fonts: RefCell<HashMap<(i32, bool), HFONT>>,
    brush: Gp,
    pen: Gp,
    path: Path,
}

impl Drop for Canvas {
    fn drop(&mut self) {
        unsafe {
            for &font in self.fonts.get_mut().values() {
                if font != 0 {
                    win::DeleteObject(font);
                }
            }
            if !self.brush.is_null() {
                GdipDeleteBrush(self.brush);
            }
            if !self.pen.is_null() {
                GdipDeletePen(self.pen);
            }
            if !self.path.0.is_null() {
                GdipDeletePath(self.path.0);
            }
        }
    }
}

impl Canvas {
    pub(super) fn cover(
        &self,
        data: &[u8],
        area: (i32, i32, i32, i32),
        radius: i32,
        shade: bool,
        fade: i32,
    ) {
        if data.len() != session::wallpaper::SIZE {
            return;
        }
        extern "C" {
            fn AdCover(
                dc: HDC,
                p: *const u8,
                x: i32,
                y: i32,
                w: i32,
                h: i32,
                r: i32,
                shade: i32,
                fade: i32,
            );
        }
        let (x, y, w, h) = area;
        unsafe {
            AdCover(
                self.dc,
                data.as_ptr(),
                x,
                y,
                w,
                h,
                (radius as f32 * self.scale) as i32,
                shade as i32,
                fade,
            );
        }
    }
    pub(super) fn new(dc: HDC, scale: f32) -> Self {
        let mut brush = ptr::null_mut();
        let mut pen = ptr::null_mut();
        let mut path = ptr::null_mut();
        unsafe {
            GdipCreateSolidFill(0, &mut brush);
            // UnitWorld pen follows the scale of each individual drawing.
            if GdipCreatePen1(0, 1., 0, &mut pen) == 0 {
                GdipSetPenLineJoin(pen, 2);
                GdipSetPenLineCap197819(pen, 2, 2, 0);
            }
            GdipCreatePath(0, &mut path);
        }
        Self {
            dc,
            scale,
            fonts: RefCell::default(),
            brush,
            pen,
            path: Path(path),
        }
    }

    fn begin(&self) -> Option<&Path> {
        if self.path.0.is_null() || unsafe { GdipResetPath(self.path.0) } != 0 {
            return None;
        }
        Some(&self.path)
    }

    // GDI+ owns the HDC only while executing a vector draw. Release it before
    // GDI text or DrawIconEx can access the same double-buffered DC.
    fn draw(&self, x: i32, y: i32, zoom: f32, fill: Option<u32>, stroke: Option<(f32, u32)>) {
        let mut g = ptr::null_mut();
        unsafe {
            if GdipCreateFromHDC(self.dc, &mut g) != 0 {
                return;
            }
            GdipSetPageUnit(g, 2); // Pixel
            GdipSetSmoothingMode(g, 4); // AntiAlias
            GdipSetPixelOffsetMode(g, 4); // Half
            GdipTranslateWorldTransform(g, x as f32 * self.scale, y as f32 * self.scale, 0);
            let k = zoom * self.scale;
            GdipScaleWorldTransform(g, k, k, 0);
            if let Some(color) = fill {
                if !self.brush.is_null() {
                    GdipSetSolidFillColor(self.brush, color);
                    GdipFillPath(g, self.brush, self.path.0);
                }
            }
            if let Some((width, color)) = stroke {
                if !self.pen.is_null() {
                    GdipSetPenColor(self.pen, argb(color));
                    GdipSetPenWidth(self.pen, width);
                    GdipDrawPath(g, self.pen, self.path.0);
                }
            }
            GdipDeleteGraphics(g);
        }
    }

    pub(super) fn rect(&self, x: i32, y: i32, w: i32, h: i32, r: i32, fill: u32, border: u32) {
        if w <= 0 || h <= 0 {
            return;
        }
        let Some(p) = self.begin() else { return };
        let stroke = (border != 0 && w > 1 && h > 1).then_some((1., border));
        let d = if stroke.is_some() { 0.5 } else { 0. };
        p.rounded(d, d, w as f32 - d * 2., h as f32 - d * 2., r as f32 - d);
        self.draw(x, y, 1., Some(argb(fill)), stroke);
    }

    pub(super) fn line(&self, x: i32, y: i32, x2: i32, y2: i32, width: f32, color: u32) {
        let Some(p) = self.begin() else { return };
        let d = if width == 1. { 0.5 } else { 0. };
        p.line(x as f32 + d, y as f32 + d, x2 as f32 + d, y2 as f32 + d);
        self.draw(0, 0, 1., None, Some((width, color)));
    }

    pub(super) fn dot(&self, cx: i32, cy: i32, r: i32, color: u32) {
        let Some(p) = self.begin() else { return };
        p.circle(cx as f32, cy as f32, r as f32);
        self.draw(0, 0, 1., Some(argb(color)), None);
    }

    pub(super) fn overlay(&self, w: i32, h: i32) {
        let Some(p) = self.begin() else { return };
        p.rounded(0., 0., w as f32, h as f32, 0.);
        self.draw(0, 0, 1., Some(0x32142035), None);
    }

    pub(super) fn icon(&self, name: &str, x: i32, y: i32, size: i32, color: u32) {
        if size <= 0 {
            return;
        }
        let Some(p) = self.begin() else { return };
        let mut thickness = 1.75;
        let mut solid = false;
        match name {
            "panel" => {
                p.rounded(2.3, 4., 19.4, 16., 3.);
                p.line(9.4, 4., 9.4, 20.);
                for y in [8., 11., 14.] {
                    p.line(5.5, y, 6.3, y);
                }
            }
            "plus" => {
                thickness = 2.;
                p.line(12., 4., 12., 20.);
                p.line(4., 12., 20., 12.);
            }
            "search" => {
                thickness = 2.;
                p.circle(10.5, 10.5, 7.5);
                p.line(15.9, 15.9, 21.3, 21.3);
            }
            "down" => {
                thickness = 2.;
                p.poly(&[(6., 9.), (12., 15.), (18., 9.)]);
            }
            "right" => {
                thickness = 2.;
                p.poly(&[(9., 6.), (15., 12.), (9., 18.)]);
            }
            "pc" => {
                p.rounded(1.9, 3.5, 20.2, 13.8, 2.3);
                p.line(12., 17.5, 12., 21.);
                p.line(8., 21., 16., 21.);
            }
            "laptop" => {
                p.rounded(4., 4.5, 16., 13.5, 1.8);
                p.line(1.5, 18., 22.5, 18.);
                p.curve([22.5, 18., 22.4, 19.2, 21.6, 19.7, 20.2, 19.7]);
                p.curve([3.8, 19.7, 2.3, 19.7, 1.6, 19.2, 1.5, 18.]);
                p.close();
            }
            "copy" => {
                p.rounded(8., 8., 12.4, 13.5, 2.5);
                p.start();
                p.arc(13.2, 5.1, 2.6, 0., -90.);
                p.arc(5.8, 5.1, 2.6, 270., -90.);
                p.arc(5.8, 13.3, 2.6, 180., -90.);
            }
            "settings" => {
                thickness = 1.65;
                let mut gear = [(0., 0.); 32];
                for (i, point) in gear.iter_mut().enumerate() {
                    let angle = (i as f32 - 0.5) * std::f32::consts::TAU / 32.;
                    let radius = if i % 4 < 2 { 10.4 } else { 8.1 };
                    let (s, c) = angle.sin_cos();
                    *point = (12. + c * radius, 12. + s * radius);
                }
                p.poly(&gear);
                p.close();
                p.circle(12., 12., 3.65);
            }
            "sound" | "mute" => {
                p.poly(&[
                    (3., 9.),
                    (7., 9.),
                    (12.8, 4.),
                    (12.8, 20.),
                    (7., 15.),
                    (3., 15.),
                ]);
                p.arc(3., 14., 1., 90., 90.);
                p.arc(3., 10., 1., 180., 90.);
                p.close();
                if name == "sound" {
                    p.start();
                    p.arc(12.5, 12., 5., -43., 86.);
                    p.start();
                    p.arc(12.5, 12., 9.2, -44., 88.);
                } else {
                    p.line(17., 10., 22., 15.);
                    p.line(17., 15., 22., 10.);
                }
            }
            "keyboard" => {
                p.rounded(1.3, 5., 21.4, 14., 2.8);
                for y in [9., 12.] {
                    for x in [5., 8.5, 12., 15.5, 19.] {
                        p.line(x - 0.12, y, x + 0.12, y);
                    }
                }
                p.line(8., 15.2, 16., 15.2);
            }
            "folder" => {
                p.poly(&[(4.2, 3.8), (9., 3.8), (11.5, 6.2), (19.8, 6.2)]);
                p.arc(19.8, 8.4, 2.2, 270., 90.);
                p.arc(19.8, 18., 2.2, 0., 90.);
                p.arc(4.2, 18., 2.2, 90., 90.);
                p.arc(4.2, 6., 2.2, 180., 90.);
                p.close();
                p.line(2., 9.2, 22., 9.2);
            }
            "more" => {
                p.circle(12., 12., 9.8);
                for x in [7.6, 12., 16.4] {
                    p.circle(x, 12., 0.47);
                }
            }
            "power" => {
                thickness = 2.1;
                p.line(12., 2., 12., 11.);
                p.start();
                p.arc(12., 12.6, 9., -56., 292.);
            }
            "expand" | "shrink" => {
                thickness = 2.;
                for (sx, sy) in [(-1., -1.), (1., -1.), (1., 1.), (-1., 1.)] {
                    let (x, y) = if name == "expand" { (9., 3.) } else { (3., 9.) };
                    p.poly(&[
                        (12. + sx * x, 12. + sy * y),
                        (12. + sx * x, 12. + sy * x),
                        (12. + sx * y, 12. + sy * x),
                    ]);
                }
            }
            "cursor" => {
                solid = true;
                p.poly(&[
                    (2.8, 2.8),
                    (21., 9.7),
                    (14., 12.4),
                    (20.6, 19.),
                    (18.4, 21.3),
                    (11.8, 14.7),
                    (9., 21.4),
                ]);
                p.close();
            }
            "eye" => {
                p.curve([2., 12., 8.7, 1.3, 15.3, 1.3, 22., 12.]);
                p.curve([22., 12., 15.3, 22.7, 8.7, 22.7, 2., 12.]);
                p.close();
                p.circle(12., 12., 3.3);
            }
            "blind" => {
                p.line(3., 3., 21., 21.);
                p.line(5.2, 7.4, 2., 12.);
                p.curve([2., 12., 6., 18.7, 11., 20.7, 16., 18.]);
                p.start();
                p.curve([9., 5., 14., 3.5, 18., 6., 22., 12.]);
                p.curve([22., 12., 21.3, 13.3, 20.4, 14.3, 19.5, 15.1]);
                p.start();
                p.arc(12., 12., 3.6, 49., 173.);
            }
            "x" => {
                thickness = 2.;
                p.line(6., 6., 18., 18.);
                p.line(18., 6., 6., 18.);
            }
            "check" => {
                thickness = 2.2;
                p.poly(&[(4., 12.), (9., 17.), (20., 6.)]);
            }
            "shield" => {
                p.curve([12., 2., 16., 4.3, 18.2, 5.1, 20., 5.3]);
                p.curve([20., 11.5, 20., 15.6, 17.3, 19., 12., 22.]);
                p.curve([12., 22., 6.7, 19., 4., 15.6, 4., 11.5]);
                p.curve([4., 5.3, 5.8, 5.1, 8., 4.3, 12., 2.]);
                p.close();
                p.poly(&[(8.5, 11.8), (10.8, 14.3), (15.6, 9.3)]);
            }
            "clipboard" => {
                p.rounded(8., 2., 8., 5., 1.4);
                p.line(8., 5., 6., 5.);
                p.arc(6., 7., 2., 270., -90.);
                p.arc(6., 20., 2., 180., -90.);
                p.arc(18., 20., 2., 90., -90.);
                p.arc(18., 7., 2., 0., -90.);
                p.line(18., 5., 16., 5.);
                p.line(8., 12., 16., 12.);
                p.line(8., 16., 13., 16.);
            }
            "arrow" => {
                p.line(3., 12., 20., 12.);
                p.poly(&[(14., 6.), (20., 12.), (14., 18.)]);
            }
            "upload" => {
                p.line(12., 15., 12., 4.);
                p.poly(&[(7.5, 8.5), (12., 4.), (16.5, 8.5)]);
                p.poly(&[(4., 15.), (4., 20.), (20., 20.), (20., 15.)]);
            }
            "download" => {
                p.line(12., 4., 12., 15.);
                p.poly(&[(7.5, 10.5), (12., 15.), (16.5, 10.5)]);
                p.poly(&[(4., 15.), (4., 20.), (20., 20.), (20., 15.)]);
            }
            "layout" => {
                p.rounded(2., 4., 20., 16., 2.5);
                for (sx, sy) in [(-1., -1.), (1., -1.), (1., 1.), (-1., 1.)] {
                    p.poly(&[
                        (12. + sx * 6., 12. + sy * 2.),
                        (12. + sx * 6., 12. + sy * 4.),
                        (12. + sx * 4., 12. + sy * 4.),
                    ]);
                }
            }
            "edit" => {
                p.poly(&[(3., 21.), (4., 16.), (16.5, 3.5)]);
                p.curve([16.5, 3.5, 19., 1., 23., 5., 20.5, 7.5]);
                p.curve([20.5, 7.5, 16., 12., 12., 16., 8., 20.]);
                p.close();
                p.line(14.6, 5.4, 18.6, 9.4);
            }
            "refresh" => {
                p.arc(12., 12., 8.4, 30., 300.);
                p.poly(&[(15., 8.), (20.5, 8.), (20.5, 2.5)]);
            }
            "pin" => {
                p.poly(&[
                    (14., 2.),
                    (22., 10.),
                    (18.8, 10.),
                    (15., 14.),
                    (15., 18.),
                    (6., 9.),
                    (10., 9.),
                    (14., 5.2),
                ]);
                p.close();
                p.line(10.5, 13.5, 3., 21.);
            }
            "clock" => {
                p.circle(12., 12., 9.5);
                p.poly(&[(12., 6.5), (12., 12.), (16., 14.5)]);
            }
            "link" => {
                p.curve([10., 7., 17., -2., 26., 7., 18., 14.]);
                p.start();
                p.curve([14., 17., 7., 26., -2., 17., 6., 10.]);
                p.line(8., 16., 16., 8.);
            }
            "signal" => {
                solid = true;
                for i in 0..4 {
                    let h = 6. + i as f32 * 4.;
                    p.rounded(1.5 + i as f32 * 5.8, 21. - h, 3.6, h, 1.);
                }
            }
            _ => return,
        }
        self.draw(
            x,
            y,
            size as f32 / 24.,
            solid.then(|| argb(color)),
            (!solid).then_some((thickness, color)),
        );
    }

    pub(super) fn text(
        &self,
        s: &str,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        size: i32,
        bold: bool,
        color: u32,
        align: i32,
    ) {
        if s.is_empty() || w <= 0 || h <= 0 {
            return;
        }
        let px = |v: i32| (v as f32 * self.scale).round() as i32;
        let mut rc = RECT {
            left: px(x),
            top: px(y),
            right: px(x + w),
            bottom: px(y + h),
        };
        let height = px(size).max(1);
        let font = *self
            .fonts
            .borrow_mut()
            .entry((height, bold))
            .or_insert_with(|| {
                make_font(height, if bold { 600 } else { 400 }, "Microsoft YaHei UI")
            });
        let alignment = match align {
            1 => win::DT_CENTER,
            2 => win::DT_RIGHT,
            _ => win::DT_LEFT,
        };
        let flags = alignment
            | win::DT_SINGLELINE
            | win::DT_VCENTER
            | win::DT_END_ELLIPSIS
            | win::DT_NOPREFIX;
        let wide = win::wide(s);
        unsafe {
            let old = win::SelectObject(self.dc, font);
            let old_mode = win::SetBkMode(self.dc, win::TRANSPARENT);
            let old_color = win::SetTextColor(self.dc, color);
            win::DrawTextW(self.dc, wide.as_ptr(), -1, &mut rc, flags);
            win::SetTextColor(self.dc, old_color);
            win::SetBkMode(self.dc, old_mode);
            win::SelectObject(self.dc, old);
        }
    }
}
