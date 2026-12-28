use super::*;
use Action::*;
use paint::palette::*;
const SIDE: u32 = 0xfbf8f6;
const GREEN: u32 = 0x83bb20;
const RED: u32 = 0x5543cf;
// Width of the three footer controls, separators and the gap before them.
const FOOTER_CONTROLS: i32 = 298;

struct Draw<'a> {
    c: Canvas,
    dc: HDC,
    m: Layout,
    s: &'a Home,
    hits: Vec<(Area, Action)>,
}
fn rect(x: i32, y: i32, w: i32, h: i32) -> Area {
    Area { x, y, w, h }
}
impl Home {
    pub(super) fn max_scroll(&self) -> usize {
        let n = self
            .devices
            .iter()
            .filter(|d| d.matches(&self.filter))
            .count();
        n.saturating_sub(self.dims().0.row_count())
    }
}
impl Draw<'_> {
    fn track(&mut self, a: Area, b: Action) {
        self.hits.push((a, b))
    }
    fn text(&self, t: &str, a: Area, size: i32, bold: bool, col: u32, align: i32) {
        self.c.text(t, a.x, a.y, a.w, a.h, size, bold, col, align)
    }
    fn logo(&self, x: i32, y: i32, size: i32) {
        let (x, y, w, h) = rect(x, y, size, size).native(self.m.scale);
        unsafe {
            DrawIconEx(
                self.dc,
                x,
                y,
                app_icon(if w >= 80 { 128 } else { w }),
                w,
                h,
                0,
                0,
                3,
            );
        }
    }
    fn fill(&self, a: Area, r: i32, bg: u32, line: u32) {
        self.c.rect(a.x, a.y, a.w, a.h, r, bg, line)
    }
    fn bcolor(&self, id: Action, bg: u32) -> u32 {
        if self.s.pressed == id {
            darken(bg, 17)
        } else if self.s.hover == id {
            if bg == BLUE {
                lighten(bg, 12)
            } else {
                darken(bg, 7)
            }
        } else {
            bg
        }
    }
    fn button(&mut self, a: Area, id: Action, label: &str, ico: &str, bg: u32, fg: u32) {
        self.track(a, id);
        let painted = self.bcolor(id, bg);
        if painted != 0 {
            self.fill(
                a,
                if a.h < 32 { 8 } else { 10 },
                painted,
                if bg == WHITE { LINE } else { 0 },
            )
        }
        let size = if a.h < 36 { 13 } else { 14 };
        let extra = if ico.is_empty() { 0 } else { 22 };
        if extra > 0 {
            let width = label
                .chars()
                .map(|ch| if ch.is_ascii() { size / 2 } else { size })
                .sum::<i32>();
            self.c.icon(
                ico,
                a.x + (a.w - extra - width) / 2,
                a.y + (a.h - 17) / 2,
                17,
                fg,
            );
        }
        self.text(
            label,
            rect(a.x + extra, a.y, a.w - extra, a.h),
            size,
            bg == BLUE,
            fg,
            1,
        );
    }
    fn tool(&mut self, x: i32, y: i32, id: Action, name: &str, color: u32) {
        let a = rect(x, y, 32, 32);
        self.track(a, id);
        let hot = self.s.hover == id;
        if hot {
            self.fill(a, 8, if self.s.pressed == id { PALE } else { 0xf3eeea }, 0)
        }
        self.c
            .icon(name, x + 6, y + 6, 20, if hot { BLUE } else { color });
    }
    fn line(&self, x: i32, y: i32, w: i32) {
        self.c.line(x, y, x + w, y, 1., LINE)
    }
    fn bar(&self, x: i32, y: i32) {
        self.c.line(x, y - 8, x, y + 8, 1., LINE)
    }
    fn lamps(&mut self) {
        let cy = self.m.top / 2;
        for (i, (id, col, symbol)) in [
            (Quit, 0x575fff, "×"),
            (Min, 0x2ebcfe, "−"),
            (Zoom, 0x40c828, "+"),
        ]
        .into_iter()
        .enumerate()
        {
            let x = 25 + 20 * i as i32;
            self.c.dot(
                x,
                cy,
                6,
                if self.s.pressed == id {
                    darken(col, 24)
                } else {
                    col
                },
            );
            let a = rect(x - 9, cy - 9, 18, 18);
            if matches!(self.s.hover, Quit | Min | Zoom) {
                self.text(symbol, a, 12, true, 0x354148, 1);
            }
            self.track(a, id);
        }
    }
    fn sidebar(&mut self) {
        let m = self.m;
        let s = self.s;
        let w = m.side;
        if w > 0 {
            self.c.rect(0, 0, w, m.h, 0, SIDE, 0);
            self.c.line(w - 1, 0, w - 1, m.h, 1., 0xe9e3de);
        }
        self.lamps();
        self.tool(
            if w == 0 { 87 } else { w - 47 },
            m.top / 2 - 16,
            Side,
            "panel",
            DIM,
        );
        if w == 0 {
            return;
        }
        let sy = m.search_y();
        let pad = (w / 13).clamp(14, 22);
        let logo = (w / 6).clamp(34, 46);
        let center = sy - 85;
        self.logo(pad, center - logo / 2, logo);
        self.text(
            "阿斗远程",
            rect(pad + logo + 10, center - 18, w - pad - logo - 18, 36),
            (w / 12).clamp(17, 22),
            true,
            INK,
            0,
        );
        self.button(
            rect(pad, sy - 56, w - pad * 2, 43),
            New,
            "新建连接",
            "plus",
            BLUE,
            WHITE,
        );
        if s.search_open {
            let a = rect(pad, sy, w - 2 * pad, 35);
            self.fill(a, 10, WHITE, LINE);
            self.c.icon("search", pad + 8, sy + 9, 17, DIM);
            self.track(a, Search);
            self.tool(w - pad - 32, sy + 2, Clear, "x", DIM);
        } else {
            self.text("最近连接", rect(pad + 3, sy, w - 64, 35), 13, true, DIM, 0);
            self.tool(w - pad - 28, sy + 2, Search, "search", DIM);
        }
        let mut top = sy + 42;
        let active = &s.chosen;
        let entries = s
            .devices
            .iter()
            .enumerate()
            .filter(|(_, d)| d.matches(&s.filter));
        let count = entries.clone().count();
        let skip = s.offset.min(count.saturating_sub(m.row_count()));
        for (i, d) in entries.skip(skip).take(m.row_count()) {
            let hot = s.hover == Pick(i) || s.hover == Edit(i);
            let sel = &d.id == active;
            let connected = s.panes().any(|p| p.current == d.id && p.watch != 0);
            let presence = if connected {
                "已连接"
            } else {
                session::peers::status(&d.id)
            };
            let a = rect(pad - 4, top, w - 2 * pad + 8, m.row_height() - 5);
            let cy = top + a.h / 2;
            let bg = if sel {
                PALE
            } else if hot {
                0xf6efeb
            } else {
                SIDE
            };
            self.fill(a, 13, bg, 0);
            self.track(a, Pick(i));
            let icon = (w / 6).clamp(34, 46);
            let card = rect(a.x + 9, cy - icon / 2 + 2, icon, icon - 4);
            if let Some(pix) = s.pictures.get(&d.id) {
                self.c.cover(pix, card.native(m.scale), 9, false, 0);
            } else {
                self.fill(card, 9, if sel { WHITE } else { 0xf6ede6 }, 0);
                self.c.icon(
                    "pc",
                    card.x + icon / 2 - 10,
                    cy - 10,
                    20,
                    if sel { BLUE } else { DARK },
                );
            }
            self.c.dot(card.x + card.w - 2, card.y + card.h - 2, 6, bg);
            self.c.dot(
                card.x + card.w - 2,
                card.y + card.h - 2,
                4,
                if connected || presence == "在线" {
                    GREEN
                } else {
                    0xc2b4aa
                },
            );
            let x = card.x + icon + 11;
            let width = a.x + a.w - x - 34;
            self.text(
                &d.name,
                rect(x, cy - 21, width, 22),
                (w / 17).clamp(13, 15),
                true,
                if sel { 0xcf541c } else { INK },
                0,
            );
            let when = s.meta.get(&d.id).map(|m| m.1.as_str()).unwrap_or("");
            self.text(
                if connected || when.is_empty() {
                    presence
                } else {
                    when
                },
                rect(x, cy + 3, width, 18),
                12,
                false,
                DIM,
                0,
            );
            self.tool(
                a.x + a.w - 34,
                cy - 16,
                Edit(i),
                "more",
                if sel { BLUE } else { DIM },
            );
            top += m.row_height();
        }
        if count == 0 {
            let label = if s.filter.trim().is_empty() {
                "连接后，设备会显示在这里"
            } else {
                "未找到匹配的设备"
            };
            self.text(label, rect(18, top, w - 36, 31), 12, false, DIM, 1);
        }
        if s.max_scroll() > 0 {
            let h = m.h - sy - 120;
            let len = (h * m.row_count() as i32 / count.max(1) as i32).max(18);
            self.c.rect(
                w - 6,
                sy + 42 + (h - len) * s.offset.min(s.max_scroll()) as i32 / s.max_scroll() as i32,
                3,
                len,
                2,
                0xd8d0ca,
                0,
            );
        }
        let y = m.h - 78;
        self.line(pad, y, w - 2 * pad);
        self.track(rect(pad, y + 10, w - pad * 2 - 44, 54), Host);
        self.c.dot(
            pad + 5,
            y + 27,
            4,
            if s.host.is_some() { GREEN } else { DIM },
        );
        self.text(
            if s.sharing {
                "正在共享"
            } else if s.host.is_some() {
                "本机协助"
            } else {
                "协助已关闭"
            },
            rect(pad + 18, y + 14, w - 2 * pad - 52, 26),
            14,
            true,
            INK,
            0,
        );
        self.text(
            &format_code(&s.identity.code),
            rect(pad, y + 38, 96, 22),
            13,
            false,
            DIM,
            0,
        );
        self.tool(pad + 87, y + 33, CopyDevice, "copy", DIM);
        self.tool(w - pad - 29, y + 23, Prefs, "settings", DARK);
    }
    fn header(&mut self) {
        let s = self.s;
        let m = self.m;
        let a = m.stage();
        let cy = m.top / 2;
        let x = if m.side == 0 { 136 } else { a.x + 1 };
        let end = m.w - m.pad;
        if s.previewing() {
            let meta = s.meta.get(&s.chosen);
            let label = match meta.map(|v| v.2) {
                Some(2) => "上次授权  ·  允许控制",
                Some(1) => "上次授权  ·  仅查看",
                _ => "连接时核验权限",
            };
            self.c.icon("shield", x, cy - 9, 18, BLUE);
            self.text(label, rect(x + 24, cy - 14, 180, 28), 13, false, DARK, 0);
            if let Some(i) = s.devices.iter().position(|d| d.id == s.chosen) {
                self.button(
                    rect(end - 118, cy - 17, 118, 34),
                    Edit(i),
                    "设备管理",
                    "settings",
                    WHITE,
                    DARK,
                );
            }
            if s.viewer.is_some() {
                self.button(
                    rect(end - 249, cy - 17, 122, 34),
                    Return,
                    "返回当前会话",
                    "",
                    PALE,
                    BLUE,
                );
            }
            return;
        }
        let active = s.live() || s.viewer.is_some();
        let id = if active { &s.current } else { &s.chosen };
        let title = if id.is_empty() {
            "远程工作台".into()
        } else {
            s.name(id)
        };
        let limit = if active { end - x - 390 } else { end - x - 240 };
        let len = (title
            .chars()
            .map(|ch| if ch.is_ascii() { 12 } else { 20 })
            .sum::<i32>()
            + 4)
        .min(limit.max(84));
        self.text(&title, rect(x, cy - 16, len, 32), 17, true, INK, 0);
        let lx = x + len + 15;
        let (color, label) = if s.closing {
            (DIM, "断开中")
        } else if s.live() {
            (GREEN, "已连接")
        } else if active {
            (BLUE, "连接中")
        } else if !id.is_empty() {
            (DIM, "未连接")
        } else {
            (GREEN, "本机就绪")
        };
        if !active || lx + 68 < end - 290 {
            self.c.dot(lx, cy, 4, color);
            self.text(
                label,
                rect(lx + 10, cy - 13, 70, 26),
                13,
                false,
                if color == GREEN { 0x518b17 } else { color },
                0,
            );
        }
        if s.live() && lx + 164 + 8 <= end - 290 {
            self.bar(lx + 65, cy);
            let t = s.started.elapsed().as_secs();
            self.text(
                &format!("{:02}:{:02}:{:02}", t / 3600, t / 60 % 60, t % 60),
                rect(lx + 79, cy - 14, 85, 28),
                13,
                false,
                DIM,
                0,
            );
        }
        if active {
            if s.live() {
                for (i, (action, ico)) in [
                    (
                        Sound,
                        if session::PLAY_AUDIO.load(Ordering::Relaxed) {
                            "sound"
                        } else {
                            "mute"
                        },
                    ),
                    (Keys, "keyboard"),
                    (Files, "folder"),
                    (More, "more"),
                ]
                .into_iter()
                .enumerate()
                {
                    let color = if !s.control && matches!(action, Keys) {
                        0xc0b6ae
                    } else {
                        DARK
                    };
                    self.tool(end - 282 + 40 * i as i32, cy - 16, action, ico, color);
                }
                self.bar(end - 117, cy);
            }
            self.button(
                rect(end - 102, cy - 15, 102, 30),
                Stop,
                if s.live() {
                    "断开连接"
                } else {
                    "取消连接"
                },
                "power",
                0xeff0ff,
                RED,
            );
        } else if s.viewer.is_some() {
            self.button(
                rect(end - 128, cy - 15, 128, 30),
                Return,
                "返回当前会话",
                "",
                PALE,
                BLUE,
            );
        } else {
            let t = if s.host.is_some() {
                "协助已开启"
            } else {
                "允许他人控制"
            };
            self.button(
                rect(end - 134, cy - 15, 134, 30),
                Host,
                t,
                "laptop",
                if s.host.is_some() { PALE } else { SOFT },
                if s.host.is_some() { BLUE } else { DARK },
            );
        }
    }
    fn stage(&mut self) {
        let s = self.s;
        let m = self.m;
        let a = m.stage();
        let cx = a.x + a.w / 2;
        let cy = a.y + a.h / 2;
        let pending = s.viewer.is_some() && !s.live() && !s.previewing();
        if s.previewing() || pending {
            let pad = (m.w / 40).clamp(14, 58);
            let frame = if s.expanded {
                rect(0, 0, m.w, m.h)
            } else {
                rect(a.x + pad / 2, a.y + pad / 2, a.w - pad, a.h - pad - 14)
            };
            let phase = if pending { 1. } else { (s.fade.elapsed().as_secs_f32() / 0.30).min(1.) };
            let rest = (1. - phase).powi(3);
            let radius = if s.expanded {
                0
            } else {
                (frame.w / 44).clamp(16, 26)
            };
            let pix = s
                .preview
                .as_deref()
                .unwrap_or_else(|| session::wallpaper::placeholder());
            self.c.cover(
                pix,
                frame.native(m.scale),
                radius,
                !s.expanded,
                (rest * 92.) as i32,
            );
            let edge = (frame.w / 20).clamp(24, 60);
            if !pending {
                self.fill(
                    rect(frame.x + frame.w - 56, frame.y + 16, 36, 36),
                    11,
                    0x9c8475,
                    0,
                );
                self.tool(
                    frame.x + frame.w - 54,
                    frame.y + 18,
                    Wallpaper,
                    if s.expanded { "shrink" } else { "expand" },
                    WHITE,
                );
                if s.expanded {
                    return;
                }
            }
            let x = frame.x + edge;
            let cy = frame.y + frame.h - edge - 32 + (rest * 13.) as i32;
            let textsize = (frame.w / 25).clamp(24, 42);
            let bw = (frame.w / 6).clamp(142, 180);
            let bx = frame.x + frame.w - edge - if pending { 0 } else { bw };
            self.text(
                &s.name(&s.chosen),
                rect(x, cy - 39, bx - x - 15, 52),
                textsize,
                true,
                WHITE,
                0,
            );
            self.text(
                &format_code(&s.chosen),
                rect(x, cy + 16, 112, 24),
                15,
                false,
                WHITE,
                0,
            );
            self.tool(x + 100, cy + 12, CopyPeer, "copy", WHITE);
            let status = if pending {
                if s.closing {
                    "正在取消连接…"
                } else if s.connection.is_empty() {
                    "正在连接设备…"
                } else {
                    &s.connection
                }
            } else {
                session::peers::status(&s.chosen)
            };
            self.c.dot(x + 148, cy + 28, 4, if pending { 0x61caff } else if status == "在线" { GREEN } else { 0xd0c4bc });
            self.text(status, rect(x + 158, cy + 16, bx - x - 162, 24), 14, false, WHITE, 0);
            if pending {
                return;
            }
            if let Some(message) = s.preview_result() {
                let width = frame.w - edge * 2;
                let size = (message.chars().count() as i32 * 14 + 44).min(width);
                self.fill(rect(x, cy - 86, size, 36), 10, 0x492914, 0);
                self.c.dot(x + 16, cy - 68, 4, 0x61caff);
                self.text(message, rect(x + 29, cy - 86, size - 37, 36), 14, false, WHITE, 0);
            }
            let go = rect(bx, cy - 26, bw, 54);
            self.fill(go, 27, self.bcolor(Send, WHITE), 0);
            self.track(go, Send);
            self.text(
                "进入桌面",
                rect(bx + 6, cy - 21, bw - 37, 44),
                17,
                true,
                INK,
                1,
            );
            self.c.icon("arrow", bx + bw - 42, cy - 10, 20, INK);
            let (spec, when, grant) = s
                .meta
                .get(&s.chosen)
                .map(|v| (v.0.as_str(), v.1.as_str(), v.2))
                .unwrap_or_default();
            let bottom = frame.y + frame.h + (m.h - frame.y - frame.h) / 2;
            self.c.icon("pc", frame.x, bottom - 9, 18, DIM);
            let missing;
            self.text(
                if s.preview.is_some() && !spec.is_empty() {
                    spec
                } else if s.preview.is_some() {
                    "设备壁纸"
                } else if grant == 0 {
                    "连接对方桌面后可获取壁纸"
                } else if spec.is_empty() {
                    "重新连接后可更新壁纸"
                } else {
                    missing = format!("{spec} · 暂无壁纸");
                    &missing
                },
                rect(frame.x + 26, bottom - 14, frame.w - 210, 28),
                13,
                false,
                DIM,
                0,
            );
            if !when.is_empty() {
                self.text(
                    &format!("上次连接   {when}"),
                    rect(frame.x + frame.w - 186, bottom - 14, 186, 28),
                    13,
                    false,
                    DIM,
                    2,
                );
            }

            return;
        }
        if !s.live() {
            let pad = (m.w / 40).clamp(14, 58);
            let frame = rect(a.x + pad / 2, a.y + pad / 2, a.w - pad, a.h - pad - 14);
            self.c.cover(
                session::wallpaper::placeholder(),
                frame.native(m.scale),
                (frame.w / 44).clamp(16, 26),
                true,
                0,
            );
            let edge = (frame.w / 20).clamp(24, 60);
            let x = frame.x + edge;
            let y = frame.y + frame.h - edge - 32;
            self.text(
                "连接远程设备",
                rect(x, y - 36, frame.w - 2 * edge - 168, 46),
                (frame.w / 27).clamp(22, 38),
                true,
                WHITE,
                0,
            );
            self.text(
                "使用设备码或邀请连接",
                rect(x, y + 14, frame.w - 2 * edge - 145, 26),
                14,
                false,
                WHITE,
                0,
            );
            let go = rect(frame.x + frame.w - edge - 145, y - 25, 145, 50);
            self.fill(go, 25, self.bcolor(Send, WHITE), 0);
            self.track(go, Send);
            self.text(
                "新建连接",
                rect(go.x, go.y, go.w - 22, 50),
                16,
                true,
                INK,
                1,
            );
            self.c.icon("plus", go.x + go.w - 38, y - 9, 18, INK);
        } else if s.page != Page::Main {
            self.fill(a, 15, 0xf9f4ef, 0);
            self.c.icon("pc", cx - 44, cy - 44, 88, 0xe3d7c6);
        }
        let bottom = m.h - m.foot / 2;
        if s.live() {
            let right = m.w - m.pad;
            let available = (a.w
                - FOOTER_CONTROLS
                - if watch::display_label(s.watch).is_some() {
                    100
                } else {
                    0
                })
            .max(0);
            let screen = watch::display_label(s.watch);
            if let Some(label) = screen.as_deref() {
                self.button(
                    rect(right - 386, bottom - 13, 92, 26),
                    Screens,
                    &format!("{label} ▾"),
                    "pc",
                    WHITE,
                    BLUE,
                );
                self.bar(right - 290, bottom);
            }
            if s.show_stats && available > 140 {
                self.c.icon("signal", a.x, bottom - 10, 19, GREEN);
                let fields: Vec<_> = s.stats.split("    ").collect();
                let rate = fields.get(1).copied().unwrap_or("… FPS");
                let latency = fields
                    .get(2)
                    .map(|t| {
                        t.trim_start_matches("延迟 ")
                            .trim_start_matches("控制往返 ")
                            .trim_start_matches("键鼠P2P往返 ")
                    })
                    .unwrap_or("… ms");
                let size=s.resolution.split(" · ").next().unwrap_or_default();
                let detail = if available > 292 {
                    format!("{latency}   |   {size}   |   {rate}")
                } else {
                    format!("{latency} | {size} | {rate}")
                };
                self.text(
                    &detail,
                    rect(a.x + 25, bottom - 13, available - 25, 26),
                    if available > 292 { 13 } else { 12 },
                    false,
                    DIM,
                    0,
                );
            } else if available > 96 {
                self.text("已加密", rect(a.x, bottom - 13, 100, 26), 13, false, DIM, 0);
            }
            self.button(
                rect(right - 286, bottom - 13, 98, 26),
                Mode,
                if screen.as_deref() == Some("多屏预览") {
                    "仅查看"
                } else if s.control {
                    "远程控制"
                } else {
                    "仅查看"
                },
                if s.control && screen.as_deref() != Some("多屏预览") {
                    "cursor"
                } else {
                    "eye"
                },
                WHITE,
                BLUE,
            );
            self.bar(right - 180, bottom);
            self.button(
                rect(right - 172, bottom - 13, 90, 26),
                Size,
                if s.actual {
                    "原始大小"
                } else {
                    "适应窗口"
                },
                "layout",
                WHITE,
                DARK,
            );
            self.bar(right - 74, bottom);
            self.button(
                rect(right - 66, bottom - 13, 66, 26),
                Full,
                "全屏",
                "expand",
                WHITE,
                DARK,
            );
        }
    }
    fn field(&mut self, x: i32, y: i32, w: i32, i: usize) {
        let a = rect(x, y, w, 45);
        let focused = unsafe { GetFocus() } == self.s.fields[i];
        if focused {
            self.c.rect(x - 3, y - 3, w + 6, 51, 13, PALE, 0)
        }
        self.fill(a, 10, WHITE, if focused { BLUE } else { 0xe7ded8 });
        self.track(a, Input(i));
    }
    fn row(&mut self, a: Area, id: Action, label: &str, ico: &str, on: bool) {
        if self.s.hover == id {
            self.fill(a, 8, 0xfcf7f2, 0);
        }
        self.track(a, id);
        let y = a.y + a.h / 2;
        self.c.icon(ico, a.x + 7, y - 9, 18, DARK);
        self.text(
            label,
            rect(a.x + 38, a.y, a.w - 100, a.h),
            14,
            false,
            INK,
            0,
        );
        let tx = a.x + a.w - 48;
        self.c
            .rect(tx, y - 12, 41, 24, 12, if on { GREEN } else { 0xd7d2cd }, 0);
        self.c.dot(if on { tx + 29 } else { tx + 12 }, y, 10, WHITE);
    }
    fn general_rows(&mut self, x: i32, top: i32, w: i32, rh: i32) {
        let s = self.s;
        self.row(
            rect(x, top, w, rh),
            Sound,
            "播放远程声音",
            "sound",
            session::PLAY_AUDIO.load(Ordering::Relaxed),
        );
        self.line(x + 6, top + rh, w - 12);
        self.row(
            rect(x, top + rh + 1, w, rh),
            Clip,
            "同步剪贴板文本",
            "clipboard",
            session::SYNC_CLIP.load(Ordering::Relaxed),
        );
        self.line(x + 6, top + 2 * rh + 1, w - 12);
        self.row(
            rect(x, top + 2 * rh + 2, w, rh),
            Stats,
            "显示连接信息",
            "signal",
            s.show_stats,
        );
    }
    fn choices(&mut self, area: Area, title: &str, field: usize, value: u8, labels: &[&str]) {
        self.text(title, rect(area.x, area.y, area.w, 22), 13, false, DARK, 0);
        let y = area.y + 25;
        self.fill(rect(area.x, y, area.w, 36), 10, SOFT, 0);
        let count = labels.len() as i32;
        for (i, label) in labels.iter().enumerate() {
            let choice = if field == 1 { session::video_options::RATES[i] } else { i as u8 };
            let id = Video(field, choice);
            let start = area.x + 3 + (area.w - 6) * i as i32 / count;
            let end = area.x + 3 + (area.w - 6) * (i as i32 + 1) / count;
            let cell = rect(start, y + 3, end - start, 30);
            let selected = value == choice;
            if selected {
                self.fill(cell, 8, self.bcolor(id, BLUE), 0);
            } else if self.s.hover == id {
                self.fill(cell, 8, WHITE, LINE);
            }
            self.text(label, cell, 13, selected, if selected { WHITE } else { DARK }, 1);
            self.track(cell, id);
        }
    }
    fn preferences(&mut self, x: i32, y: i32, w: i32) {
        use session::video_options as video;
        let left = 264;
        let right = x + left + 54;
        let width = w - left - 54;
        self.line(x, y + 65, w);
        self.text("常规", rect(x, y + 80, left, 25), 15, true, INK, 0);
        self.text("画面与性能", rect(right, y + 80, width, 25), 15, true, INK, 0);
        self.c.line(x + left + 26, y + 87, x + left + 26, y + 396, 1., LINE);
        self.general_rows(x, y + 114, left, 48);
        self.line(x + 6, y + 260, left - 12);
        self.row(rect(x, y + 261, left, 48), Ethernet, "UDP 直连优先使用有线", "signal",
            session::direct::UDP_ETHERNET.load(Ordering::Acquire));
        self.text("开启后优先有线，其次 Wi-Fi。", rect(x + 7, y + 311, left - 7, 21), 12, false, DIM, 0);
        self.text("关闭后使用系统默认路由。", rect(x + 7, y + 332, left - 7, 21), 12, false, DIM, 0);
        self.button(rect(x, y + 363, 146, 35), Logs, "复制运行日志", "copy", SOFT, DARK);
        let v = video::get();
        self.text("硬件加速 · 自适应码率", rect(right + 110, y + 80, width - 110, 25), 12, false, DIM, 2);
        let group = |i| rect(right, y + 113 + i * 74, width, 61);
        self.choices(group(0), "分辨率（最高 4K）", 3, v[3], &video::SIZES);
        let rates = video::RATES.map(|r| r.to_string());
        self.choices(group(1), "帧率（FPS）", 1, v[1], &rates.each_ref().map(String::as_str));
        self.choices(group(2), "视频编码", 0, v[0], &video::CODECS);
        self.choices(group(3), "HDR", 2, v[2], &video::HDR);
        self.line(x, y + 416, w);
        if self.s.notice.is_empty() && self.s.error.is_empty() {
            self.text("画面与网络设置自动保存，下次连接生效。", rect(x, y + 429, w - 150, 32), 13, false, DIM, 0);
        }
        self.button(rect(x + w - 136, y + 428, 136, 35), ResetVideo, "恢复兼容设置", "", PALE, BLUE);
    }
    fn sheet(&mut self) {
        let s = self.s;
        let m = self.m;
        let a = m.sheet(s.page);
        self.c.overlay(m.w, m.h);
        self.hits.clear();
        self.track(rect(0, 0, m.w, m.h), Close);
        let (x, y, w) = (a.x + 27, a.y, a.w - 54);
        self.c.rect(a.x - 2, y + 5, a.w + 4, a.h, 24, 0xcac1b8, 0);
        self.fill(a, 21, WHITE, LINE);
        self.track(a, Action::None);
        let title = match s.page {
            Page::Preferences => "设置",
            Page::Rename(_) => "设备管理",
            Page::Keys => "远程键盘",
            Page::Details => "会话详情",
            _ => "新建连接",
        };
        self.text(title, rect(x, y + 19, 280, 38), 19, true, INK, 0);
        self.tool(x + w - 28, y + 21, Close, "x", DIM);
        if matches!(s.page, Page::Connect | Page::Host) {
            self.c.rect(x, y + 73, w, 40, 10, 0xf1edeb, 0);
            for (i, (id, name)) in [(New, "控制其他设备"), (Host, "允许他人控制")]
                .into_iter()
                .enumerate()
            {
                let area = rect(x + 3 + i as i32 * (w / 2), y + 76, w / 2 - 6, 34);
                let active = (s.page == Page::Connect) == (i == 0);
                if active {
                    self.fill(area, 8, WHITE, 0xe7e3e1)
                }
                self.text(name, area, 14, active, if active { INK } else { DARK }, 1);
                self.track(area, id);
            }
        }
        match s.page {
            Page::Connect => {
                for i in 0..2 {
                    let ty = y + 134 + 92 * i;
                    self.text(
                        if i == 0 {
                            "对方设备码"
                        } else {
                            "临时密码"
                        },
                        rect(x, ty, w, 25),
                        14,
                        true,
                        INK,
                        0,
                    );
                    self.field(x, ty + 30, w, i as usize + 1);
                }
                self.tool(
                    x + w - 39,
                    y + 262,
                    Reveal,
                    if s.show_pin { "blind" } else { "eye" },
                    DIM,
                );
                if s.error.is_empty() {
                    self.c.icon("shield", x, y + 322, 16, DIM);
                    self.text(
                        "留空申请或重连，正确密码可直接控制。",
                        rect(x + 22, y + 316, w - 22, 28),
                        13,
                        false,
                        DIM,
                        0,
                    );
                }
                self.button(rect(x, y + 362, w, 43), Send, "发起连接", "", BLUE, WHITE);
            }
            Page::Host => {
                let live = s.host.is_some();
                self.text(
                    "仅设备码需确认，临时密码可直接控制主屏。",
                    rect(x, y + 128, w, 23),
                    14,
                    false,
                    DIM,
                    0,
                );
                self.text(
                    "连接后自动绑定，开启共享时可按原权限重连。",
                    rect(x, y + 151, w, 23),
                    14,
                    false,
                    DIM,
                    0,
                );
                self.c.rect(x, y + 191, w, 148, 13, 0xfefdfb, LINE);
                self.line(x + 16, y + 264, w - 32);
                self.text(
                    "本机设备码",
                    rect(x + 17, y + 199, w - 70, 22),
                    13,
                    false,
                    DIM,
                    0,
                );
                self.text(
                    &format_code(&s.identity.code),
                    rect(x + 17, y + 223, w - 70, 31),
                    21,
                    true,
                    INK,
                    0,
                );
                self.tool(x + w - 48, y + 211, CopyDevice, "copy", BLUE);
                self.text(
                    "临时密码",
                    rect(x + 17, y + 272, 130, 22),
                    13,
                    false,
                    DIM,
                    0,
                );
                if let Some(h) = &s.host {
                    let (pin, sec) = h.gate.state();
                    self.text(
                        &format!("{}  {}", &pin[..4], &pin[4..]),
                        rect(x + 17, y + 294, 150, 35),
                        21,
                        true,
                        BLUE,
                        0,
                    );
                    self.text(
                        &format!("{:02}:{:02} 后更新", sec / 60, sec % 60),
                        rect(x + 174, y + 296, 120, 30),
                        13,
                        false,
                        DIM,
                        0,
                    );
                    self.tool(x + w - 89, y + 288, Rotate, "refresh", DIM);
                    self.tool(x + w - 48, y + 288, CopyPin, "copy", BLUE);
                } else {
                    self.text(
                        "开启协助后生成",
                        rect(x + 17, y + 295, w - 48, 31),
                        15,
                        false,
                        DIM,
                        0,
                    )
                }
                if live {
                    self.button(
                        rect(x, y + 397, w / 2 - 6, 42),
                        CopyInvite,
                        "复制完整邀请",
                        "copy",
                        PALE,
                        BLUE,
                    );
                    self.button(
                        rect(x + w / 2 + 6, y + 397, w / 2 - 6, 42),
                        ToggleHost,
                        "关闭协助",
                        "power",
                        0xeff0ff,
                        RED,
                    );
                } else {
                    self.button(
                        rect(x, y + 397, w, 42),
                        ToggleHost,
                        "开启协助",
                        "",
                        BLUE,
                        WHITE,
                    );
                }
                if s.notice.is_empty() && s.error.is_empty() {
                    self.text(
                        if live {
                            "等待连接 · 一次性密码"
                        } else {
                            "未开启协助"
                        },
                        rect(x, y + 351, w, 29),
                        13,
                        false,
                        if live { 0x518b17 } else { DIM },
                        0,
                    )
                }
            }
            Page::Rename(i) => {
                if let Some(d) = s.devices.get(i) {
                    self.text(
                        &format!("设备码    {}", format_code(&d.id)),
                        rect(x, y + 59, w, 23),
                        13,
                        false,
                        DIM,
                        0,
                    );
                    self.field(x, y + 92, w, 3);
                    let grant = s.meta.get(&d.id).map_or(0, |v| v.2);
                    self.text(
                        match grant {
                            2 => "我访问此设备　　上次允许控制",
                            1 => "我访问此设备　　上次仅查看",
                            _ => "我访问此设备　　尚无授权记录",
                        },
                        rect(x, y + 155, w, 32),
                        14,
                        false,
                        DARK,
                        0,
                    );
                    self.line(x, y + 198, w);
                    if let Some((index, (_, label))) = s
                        .bindings
                        .iter()
                        .enumerate()
                        .find(|(_, (_, v))| v.starts_with(&d.id))
                    {
                        self.text(
                            if label.contains("允许控制") {
                                "此设备访问本机　允许控制"
                            } else {
                                "此设备访问本机　仅查看"
                            },
                            rect(x, y + 212, w - 110, 34),
                            14,
                            false,
                            DARK,
                            0,
                        );
                        self.button(
                            rect(x + w - 100, y + 212, 100, 34),
                            Revoke(index),
                            "解除绑定",
                            "",
                            0xeff0ff,
                            RED,
                        );
                        self.text(
                            "解绑后，下次访问本机需重新申请。",
                            rect(x, y + 253, w, 26),
                            13,
                            false,
                            DIM,
                            0,
                        );
                    } else {
                        self.text(
                            "此设备访问本机　未绑定",
                            rect(x, y + 212, w, 34),
                            14,
                            false,
                            DIM,
                            0,
                        );
                    }
                    self.button(rect(x, y + 312, w, 44), Save(i), "完成", "", BLUE, WHITE);
                }
            }
            Page::Preferences => self.preferences(x, y, w),
            Page::Details => {
                self.text(&s.resolution, rect(x, y + 57, w, 21), 13, true, INK, 0);
                self.text(&s.stats, rect(x, y + 79, w, 21), 12, false, DIM, 0);
                self.general_rows(x, y + 104, w, 48);
                self.line(x, y + 258, w);
                self.text("双向文件传输", rect(x, y + 268, w, 22), 13, true, INK, 0);
                let raw_file_text = if s.file_text.is_empty() {
                    "空闲 · 互传文件无需键鼠控制权限，接收需对方确认"
                } else {
                    s.file_text.as_str()
                };
                let short_file_text: String = raw_file_text.chars().take(30).collect();
                self.text(
                    &short_file_text,
                    rect(x, y + 294, w, 20),
                    12,
                    false,
                    if s.file_busy { BLUE } else { DIM },
                    0,
                );
                self.fill(rect(x, y + 320, w, 5), 3, SOFT, 0);
                if let Some(frac) = s.file_progress {
                    let fw = ((w as f32 * frac) as i32).clamp(6, w);
                    self.fill(rect(x, y + 320, fw, 5), 3, BLUE, 0);
                }
                let half = (w - 12) / 2;
                self.button(
                    rect(x, y + 338, half, 38),
                    Files,
                    "发送文件",
                    "upload",
                    BLUE,
                    WHITE,
                );
                self.button(
                    rect(x + half + 12, y + 338, half, 38),
                    FileFolder,
                    "发送文件夹",
                    "folder",
                    SOFT,
                    DARK,
                );
                self.button(
                    rect(x, y + 386, half, 38),
                    FileRequest,
                    "向对方要文件",
                    "download",
                    SOFT,
                    DARK,
                );
                self.button(
                    rect(x + half + 12, y + 386, half, 38),
                    FileCancel,
                    "取消当前传输",
                    "x",
                    SOFT,
                    if s.file_busy { RED } else { DIM },
                );
                self.button(
                    rect(x, y + 434, w, 38),
                    FileOpenDir,
                    "打开接收目录",
                    "folder",
                    SOFT,
                    DARK,
                );
                if s.notice.is_empty() && s.error.is_empty() {
                    self.text(
                        "也可以直接把文件或文件夹拖到远程画面上发送",
                        rect(x, y + 482, w, 22),
                        12,
                        false,
                        DIM,
                        1,
                    );
                }
            }
            Page::Keys => {
                self.row(
                    rect(x, y + 52, w, 45),
                    LocalIme,
                    "使用本地输入法",
                    "keyboard",
                    unsafe { watch::local_ime(s.watch) },
                );
                for (i, (name, _)) in actions::KEYS.iter().enumerate() {
                    self.button(
                        rect(x + i as i32 % 3 * 134, y + 112 + i as i32 / 3 * 60, 122, 48),
                        Key(i),
                        name,
                        "",
                        SOFT,
                        DARK,
                    );
                }
            }
            _ => {}
        }
        let msg = if s.error.is_empty() {
            &s.notice
        } else {
            &s.error
        };
        if !msg.is_empty() {
            let ty = match s.page {
                Page::Host => 351,
                Page::Connect => 316,
                Page::Rename(_) => 278,
                Page::Preferences => 431,
                Page::Details => 480,
                _ => a.h - 50,
            };
            self.text(
                msg,
                rect(x, y + ty, if s.page == Page::Preferences { w - 148 } else { w }, 28),
                13,
                false,
                if s.error.is_empty() { BLUE } else { RED },
                0,
            );
        }
    }
}
pub(super) fn draw(dc: HDC, m: Layout, s: &Home) -> Vec<(Area, Action)> {
    let mut d = Draw {
        c: Canvas::new(dc, m.scale),
        dc,
        m,
        s,
        hits: Vec::new(),
    };
    d.c.rect(0, 0, m.w + 1, m.h + 1, 0, WHITE, 0);
    if s.expanded && s.previewing() {
        d.stage();
        return d.hits;
    }
    // Slide the sidebar independently from the live video surface.
    if let Some((at, from)) = s.slide.filter(|_| !s.live() && s.page == Page::Main) {
        let t = (at.elapsed().as_secs_f32() / 0.28).min(1.);
        let shown = m.side + ((from - m.side) as f32 * (1. - t).powi(3)) as i32;
        let full = (m.w / 5).clamp(206, 284);
        if t < 1. && shown > 0 {
            #[link(name = "gdi32")]
            extern "system" {
                fn SetViewportOrgEx(dc: HDC, x: i32, y: i32, prev: *mut POINT) -> i32;
            }
            let mut origin = POINT { x: 0, y: 0 };
            unsafe {
                SetViewportOrgEx(dc, ((shown - full) as f32 * m.scale) as i32, 0, &mut origin);
            }
            d.m.side = full;
            d.sidebar();
            unsafe {
                SetViewportOrgEx(dc, origin.x, origin.y, ptr::null_mut());
            }
            d.hits.clear();
            d.m.side = shown;
        } else {
            d.sidebar();
        }
    } else {
        d.sidebar();
    }
    d.header();
    d.stage();
    if s.page != Page::Main {
        d.sheet()
    } else if !s.notice.is_empty() {
        let a = m.stage();
        let pos = rect(
            a.x,
            m.h - m.foot / 2 - 14,
            if s.live() {
                (a.w - FOOTER_CONTROLS
                    - if watch::display_label(s.watch).is_some() {
                        100
                    } else {
                        0
                    })
                .max(0)
            } else {
                a.w
            },
            28,
        );
        d.fill(pos, 9, WHITE, 0);
        d.text(&s.notice, pos, 13, true, BLUE, 0)
    } else if s.live() {
        let hover = match s.hover {
            Sound => {
                if session::PLAY_AUDIO.load(Ordering::Relaxed) {
                    "关闭远程声音"
                } else {
                    "打开远程声音"
                }
            }
            Keys => "远程键盘",
            Files => "发送文件或文件夹，更多传输功能见会话详情",
            FileFolder => "发送整个文件夹",
            FileRequest => "向对方要文件，对方确认选择后发给你",
            FileCancel => "中止当前正在进行的文件传输",
            FileOpenDir => "打开接收文件保存目录",
            More => "会话详情与设置",
            Screens => "切换屏幕或同时预览所有共享屏幕",
            Full => "全屏  F11",
            Stop => "断开连接  F12",
            Size => {
                if s.actual {
                    "切换为适应窗口"
                } else {
                    "切换为原始大小"
                }
            }
            Mode => {
                if s.control {
                    "切换为仅查看"
                } else if s.grant {
                    "恢复远程控制"
                } else {
                    "对方仅授予查看权限"
                }
            }
            _ => "",
        };
        if !hover.is_empty() {
            let a = m.stage();
            let pos = rect(
                a.x,
                m.h - m.foot / 2 - 14,
                (a.w - FOOTER_CONTROLS
                    - if watch::display_label(s.watch).is_some() {
                        100
                    } else {
                        0
                    })
                .max(0),
                28,
            );
            d.fill(pos, 9, WHITE, 0);
            d.text(hover, pos, 13, false, DIM, 0);
        }
    }
    d.hits
}
