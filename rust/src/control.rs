#![allow(dead_code)]
use crate::proto::{EventKind, InputEvent};
use crate::win;
use std::collections::HashSet;

pub struct InputSink {
    pub plan: crate::session::screens::Plan,
    pointer_ready: bool,
    keys: HashSet<i32>,
    buttons: HashSet<i32>,
    enabled: bool,
    strip: win::HWND,
}

fn move_input(px: i32, py: i32) -> win::INPUT {
    // MOUSEEVENTF_ABSOLUTE normalizes over the virtual desktop when
    // MOUSEEVENTF_VIRTUALDESK is set (indices 76..=79 in GetSystemMetrics).
    let vx = unsafe { win::GetSystemMetrics(76) };
    let vy = unsafe { win::GetSystemMetrics(77) };
    let vw = unsafe { win::GetSystemMetrics(78) }.max(2) as i64;
    let vh = unsafe { win::GetSystemMetrics(79) }.max(2) as i64;
    let nx = (((px as i64 - vx as i64).clamp(0, vw - 1)) * 65535 / (vw - 1)) as i32;
    let ny = (((py as i64 - vy as i64).clamp(0, vh - 1)) * 65535 / (vh - 1)) as i32;
    win::INPUT {
        r#type: win::INPUT_MOUSE,
        u: win::INPUT_UNION {
            mi: win::MOUSEINPUT {
                dx: nx,
                dy: ny,
                mouseData: 0,
                dwFlags: win::MOUSEEVENTF_MOVE
                    | win::MOUSEEVENTF_ABSOLUTE
                    | win::MOUSEEVENTF_VIRTUALDESK,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    }
}

fn mouse_flags_input(button: i32, down: bool) -> Option<win::INPUT> {
    let flags = match (button, down) {
        (0, true) => win::MOUSEEVENTF_LEFTDOWN,
        (0, false) => win::MOUSEEVENTF_LEFTUP,
        (1, true) => win::MOUSEEVENTF_RIGHTDOWN,
        (1, false) => win::MOUSEEVENTF_RIGHTUP,
        (2, true) => win::MOUSEEVENTF_MIDDLEDOWN,
        (2, false) => win::MOUSEEVENTF_MIDDLEUP,
        (3 | 4, true) => win::MOUSEEVENTF_XDOWN,
        (3 | 4, false) => win::MOUSEEVENTF_XUP,
        _ => return None,
    };
    Some(win::INPUT {
        r#type: win::INPUT_MOUSE,
        u: win::INPUT_UNION {
            mi: win::MOUSEINPUT {
                dx: 0,
                dy: 0,
                mouseData: if button >= 3 { (button - 2) as u32 } else { 0 },
                dwFlags: flags,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    })
}

fn wheel_input(units: i32) -> win::INPUT {
    win::INPUT {
        r#type: win::INPUT_MOUSE,
        u: win::INPUT_UNION {
            mi: win::MOUSEINPUT {
                dx: 0,
                dy: 0,
                mouseData: units as u32,
                dwFlags: win::MOUSEEVENTF_WHEEL,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    }
}

fn key_input(key: i32, down: bool) -> win::INPUT {
    let extended = (33..=46).contains(&key) || matches!(key, 111 | 144 | 163 | 165);
    let scan = unsafe { win::MapVirtualKeyW(key as u32, 0) as u16 };
    win::INPUT {
        r#type: win::INPUT_KEYBOARD,
        u: win::INPUT_UNION {
            ki: win::KEYBDINPUT {
                wVk: if scan == 0 { key as u16 } else { 0 },
                wScan: scan,
                dwFlags: (if scan != 0 { win::KEYEVENTF_SCANCODE } else { 0 })
                    | (if down { 0 } else { win::KEYEVENTF_KEYUP })
                    | (if extended { win::KEYEVENTF_EXTENDEDKEY } else { 0 }),
                time: 0,
                dwExtraInfo: 0,
            },
        },
    }
}

fn unicode_input(ch: u16, down: bool) -> win::INPUT {
    win::INPUT {
        r#type: win::INPUT_KEYBOARD,
        u: win::INPUT_UNION {
            ki: win::KEYBDINPUT {
                wVk: 0,
                wScan: ch,
                dwFlags: win::KEYEVENTF_UNICODE | (if down { 0 } else { win::KEYEVENTF_KEYUP }),
                time: 0,
                dwExtraInfo: 0,
            },
        },
    }
}

fn send_batch(batch: &mut Vec<win::INPUT>) {
    if batch.is_empty() {
        return;
    }
    unsafe {
        win::SendInput(batch.len() as u32, batch.as_ptr(), std::mem::size_of::<win::INPUT>() as i32);
    }
    batch.clear();
}

impl InputSink {
    pub fn new(enabled: bool, strip: win::HWND) -> Self {
        InputSink {
            plan: Default::default(),
            pointer_ready: false,
            keys: HashSet::new(),
            buttons: HashSet::new(),
            enabled,
            strip,
        }
    }

    pub fn set_enabled(&mut self, enabled: bool) {
        if !enabled {
            self.release_all();
        }
        self.enabled = enabled;
    }

    pub fn release_all(&mut self) {
        self.pointer_ready = false;
        let mut batch = Vec::with_capacity(self.keys.len() + self.buttons.len() + 4);
        for b in self.buttons.drain() {
            if let Some(input) = mouse_flags_input(b, false) {
                batch.push(input);
            }
        }
        for k in self.keys.drain() {
            batch.push(key_input(k, false));
        }
        send_batch(&mut batch);
    }

    pub fn apply_move(&mut self, x: i32, y: i32) {
        if !self.enabled {
            return;
        }
        if let Some((px, py)) = self.plan.point(x, y) {
            let mut batch = vec![move_input(px, py)];
            send_batch(&mut batch);
            self.pointer_ready = true;
        }
    }

    // Discrete events carry their pointer position. We position the cursor first,
    // run the sharing-strip click guard against the real cursor, then submit all
    // resulting button/scroll/key/unicode actions in minimal SendInput batches.
    pub fn apply_events(&mut self, events: &[InputEvent]) {
        if !self.enabled {
            if events.iter().any(|e| e.kind == EventKind::Reset) {
                self.release_all();
            }
            return;
        }
        let mut batch = Vec::with_capacity(events.len() * 2 + 8);
        for ev in events {
            match ev.kind {
                EventKind::Move => {
                    if let Some((px, py)) = self.plan.point(ev.x, ev.y) {
                        batch.push(move_input(px, py));
                        self.pointer_ready = true;
                    }
                }
                EventKind::Press | EventKind::Release => {
                    if !(0..=4).contains(&ev.code) {
                        continue;
                    }
                    if let Some((px, py)) = self.plan.point(ev.x, ev.y) {
                        batch.push(move_input(px, py));
                        self.pointer_ready = true;
                    }
                    send_batch(&mut batch);
                    let down = ev.kind == EventKind::Press;
                    if down && (!self.cursor_allowed() || !crate::ui::clear_remote_click(self.strip)) {
                        continue;
                    }
                    let changed = if down {
                        self.buttons.insert(ev.code)
                    } else {
                        self.buttons.remove(&ev.code)
                    };
                    if changed {
                        if let Some(input) = mouse_flags_input(ev.code, down) {
                            batch.push(input);
                        }
                    }
                }
                EventKind::Scroll => {
                    if (-2400..=2400).contains(&ev.code) {
                        if let Some((px, py)) = self.plan.point(ev.x, ev.y) {
                            batch.push(move_input(px, py));
                            self.pointer_ready = true;
                        }
                        if self.cursor_allowed() {
                            batch.push(wheel_input(ev.code));
                        }
                    }
                }
                EventKind::KeyDown | EventKind::KeyUp => {
                    let x = ev.code;
                    if !(8..=222).contains(&x) || matches!(x, 123 | 91 | 92) {
                        continue;
                    }
                    if ev.kind == EventKind::KeyDown {
                        if self.keys.insert(x) {
                            batch.push(key_input(x, true));
                        }
                    } else if self.keys.remove(&x) {
                        batch.push(key_input(x, false));
                    }
                }
                EventKind::Text => {
                    if (0x20..=0xffff).contains(&ev.code) && ev.code != 0x7f {
                        let ch = ev.code as u16;
                        batch.push(unicode_input(ch, true));
                        batch.push(unicode_input(ch, false));
                    }
                }
                EventKind::Reset => {
                    send_batch(&mut batch);
                    self.release_all();
                }
            }
        }
        send_batch(&mut batch);
    }

    fn cursor_allowed(&self) -> bool {
        let mut p = win::POINT { x: 0, y: 0 };
        self.pointer_ready
            && unsafe { win::GetCursorPos(&mut p) != 0 }
            && self.plan.contains(p.x, p.y)
            && self.plan.valid()
    }
}

#[cfg(test)]
mod input_tests {
    use super::*;

    #[test]
    fn absolute_move_input_uses_virtual_desktop_flags() {
        let input = move_input(100, 200);
        unsafe {
            assert_eq!(input.r#type, win::INPUT_MOUSE);
            assert_eq!(
                input.u.mi.dwFlags,
                win::MOUSEEVENTF_MOVE | win::MOUSEEVENTF_ABSOLUTE | win::MOUSEEVENTF_VIRTUALDESK
            );
            assert!((0..=65535).contains(&input.u.mi.dx));
            assert!((0..=65535).contains(&input.u.mi.dy));
        }
    }
}

pub fn is_text_key(vk: i32) -> bool {
    vk == 32
        || (48..=57).contains(&vk)
        || (65..=90).contains(&vk)
        || (96..=111).contains(&vk)
        || (186..=192).contains(&vk)
        || (219..=222).contains(&vk)
        || vk == 226
}

pub fn sanitize_name(name: &str) -> String {
    let base = name.rsplit(['\\', '/']).next().unwrap_or(name);
    let mut out: String = base
        .chars()
        .map(|c| {
            if "\\/:*?\"<>|\0".contains(c) || c < ' ' {
                '_'
            } else {
                c
            }
        })
        .collect();
    if out.is_empty() || out == "." || out == ".." {
        out = "file".to_string();
    }
    out
}

pub fn clipboard_hash(text: &str) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    text.hash(&mut h);
    h.finish()
}
