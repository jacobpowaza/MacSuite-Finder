//! Test driver: replays a script of synthetic input (env `MACSUITE_SCRIPT`), used by the visual
//! regression tests and for automated screenshots where no pointer injection tool exists.
//!
//! Steps are separated by `;`: `wait <secs>`, `move <x> <y>`, `click <x> <y>`, `dclick <x> <y>`,
//! `rclick <x> <y>`, `press <x> <y>` / `release <x> <y>` (with `move` in between: a drag),
//! `scroll <x> <y> <dy>`, `key <name>` (e.g. `key Down`, `key ctrl+a`), `type <text>`,
//! `dndmove <x> <y>` / `dnddrop <x> <y> /abs/path…` / `dndleave` (files dragged in from another
//! app), `quit`. Coordinates are logical px in the target surface. Prefix a step with
//! `menu:` to send it to the topmost open menu instead of the window, or `util:` to send it to
//! the open utility window (View Options, Settings, Disk Usage, Get Info).

use std::collections::VecDeque;
use std::time::Duration;

use platform::{Event, Key, Modifiers, MouseButton, ScrollSource};

pub const TIMER_ID: u64 = u64::MAX - 7;

#[derive(Clone, Debug)]
pub enum Step {
    Wait(f32),
    Move(f32, f32),
    Click(f32, f32, MouseButton, u32),
    Scroll(f32, f32, f32),
    Key(Key, Modifiers),
    Type(String),
    /// Left button down / up at (x, y) (with `move` in between: a drag).
    Button(f32, f32, bool),
    /// A drag of files from another app: hover at (x, y).
    DndMove(f32, f32),
    /// Drop the files at (x, y).
    DndDrop(f32, f32, String),
    DndLeave,
    Quit,
}

/// Which surface a step goes to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Target {
    Window,
    Menu,
    Utility,
}

pub struct Script {
    pub steps: VecDeque<(Target, Step)>,
}

fn key_from_name(n: &str) -> Option<Key> {
    Some(match n.to_ascii_lowercase().as_str() {
        "enter" | "return" => Key::Enter,
        "escape" | "esc" => Key::Escape,
        "tab" => Key::Tab,
        "backspace" => Key::Backspace,
        "delete" => Key::Delete,
        "space" => Key::Space,
        "left" => Key::Left,
        "right" => Key::Right,
        "up" => Key::Up,
        "down" => Key::Down,
        "home" => Key::Home,
        "end" => Key::End,
        "pageup" => Key::PageUp,
        "pagedown" => Key::PageDown,
        "menu" => Key::Menu,
        f if f.len() > 1 && f.starts_with('f') && f[1..].parse::<u8>().is_ok() => Key::F(f[1..].parse().ok()?),
        c if c.chars().count() == 1 => Key::Char(c.chars().next()?),
        _ => return None,
    })
}

fn parse_key(s: &str) -> Option<(Key, Modifiers)> {
    let mut mods = Modifiers::default();
    let mut key = None;
    for part in s.split('+') {
        match part.to_ascii_lowercase().as_str() {
            "ctrl" => mods.ctrl = true,
            "shift" => mods.shift = true,
            "alt" => mods.alt = true,
            "super" | "logo" => mods.logo = true,
            _ => key = key_from_name(part),
        }
    }
    key.map(|k| (k, mods))
}

impl Script {
    pub fn from_env() -> Option<Script> {
        let s = std::env::var("MACSUITE_SCRIPT").ok()?;
        let mut steps = VecDeque::new();
        for raw in s.split(';') {
            let raw = raw.trim();
            if raw.is_empty() {
                continue;
            }
            let (menu, raw) = if let Some(r) = raw.strip_prefix("menu:") {
                (Target::Menu, r.trim())
            } else if let Some(r) = raw.strip_prefix("util:") {
                (Target::Utility, r.trim())
            } else {
                (Target::Window, raw)
            };
            let mut it = raw.split_whitespace();
            let cmd = it.next().unwrap_or("");
            let nums: Vec<f32> = raw.split_whitespace().skip(1).filter_map(|v| v.parse().ok()).collect();
            let n = |i: usize| nums.get(i).copied().unwrap_or(0.0);
            let step = match cmd {
                "wait" => Step::Wait(n(0)),
                "move" => Step::Move(n(0), n(1)),
                "click" => Step::Click(n(0), n(1), MouseButton::Left, 1),
                "dclick" => Step::Click(n(0), n(1), MouseButton::Left, 2),
                "rclick" => Step::Click(n(0), n(1), MouseButton::Right, 1),
                "scroll" => Step::Scroll(n(0), n(1), n(2)),
                "key" => match it.next().and_then(parse_key) {
                    Some((k, m)) => Step::Key(k, m),
                    None => {
                        log::warn!("script: bad key in {raw:?}");
                        continue;
                    }
                },
                "type" => Step::Type(raw[4..].trim().to_string()),
                // `dndmove x y`, `dnddrop x y /path/a /path/b` (`{pid}` = this process), `dndleave`
                "press" => Step::Button(n(0), n(1), true),
                "release" => Step::Button(n(0), n(1), false),
                "dndmove" => Step::DndMove(n(0), n(1)),
                "dndleave" => Step::DndLeave,
                "dnddrop" => {
                    // `{pid}` stands for this process (paths of its private staging folders).
                    let pid = std::process::id().to_string();
                    let paths: Vec<String> = raw.split_whitespace().skip(3).map(|p| p.replace("{pid}", &pid)).collect();
                    Step::DndDrop(n(0), n(1), paths.iter().map(|p| format!("file://{p}\r\n")).collect())
                }
                "quit" => Step::Quit,
                _ => {
                    log::warn!("script: unknown step {raw:?}");
                    continue;
                }
            };
            steps.push_back((menu, step));
        }
        Some(Script { steps })
    }

    /// Pop steps until a wait; returns (events with their target selector, delay before the next batch, quit).
    #[allow(clippy::type_complexity)]
    pub fn next_batch(&mut self) -> (Vec<(Target, Vec<EventFn>)>, Option<Duration>, bool) {
        let mut out = Vec::new();
        while let Some((menu, step)) = self.steps.pop_front() {
            match step {
                Step::Wait(s) => return (out, Some(Duration::from_secs_f32(s.max(0.0))), false),
                Step::Quit => return (out, None, true),
                other => out.push((menu, events_for(other))),
            }
        }
        (out, None, false)
    }
}

/// Builds the event once the target window id is known.
pub type EventFn = Box<dyn Fn(u64) -> Event>;

fn events_for(step: Step) -> Vec<EventFn> {
    let mut v: Vec<EventFn> = Vec::new();
    match step {
        Step::Move(x, y) => {
            v.push(Box::new(move |win| Event::PointerEnter { win, x, y }));
            v.push(Box::new(move |win| Event::PointerMotion { win, x, y, time: 0 }));
        }
        Step::Click(x, y, button, count) => {
            v.push(Box::new(move |win| Event::PointerEnter { win, x, y }));
            v.push(Box::new(move |win| Event::PointerMotion { win, x, y, time: 0 }));
            for _ in 0..count {
                v.push(Box::new(move |win| Event::PointerButton { win, x, y, button, pressed: true, time: 0 }));
                v.push(Box::new(move |win| Event::PointerButton { win, x, y, button, pressed: false, time: 0 }));
            }
        }
        Step::DndMove(x, y) => {
            v.push(Box::new(move |win| Event::DndEnter { win, x, y, mime_types: vec!["text/uri-list".into()], internal: false }));
            v.push(Box::new(move |win| Event::DndMotion { win, x, y }));
        }
        Step::Button(x, y, pressed) => {
            v.push(Box::new(move |win| Event::PointerMotion { win, x, y, time: 0 }));
            v.push(Box::new(move |win| Event::PointerButton { win, x, y, button: MouseButton::Left, pressed, time: 0 }));
        }
        Step::DndLeave => v.push(Box::new(move |win| Event::DndLeave { win })),
        Step::DndDrop(x, y, uris) => {
            let action = platform::DndActions { copy: false, move_: true, ask: false };
            v.push(Box::new(move |win| Event::DndDrop { win, x, y, action }));
            v.push(Box::new(move |win| Event::DropData { win, mime: "text/uri-list".into(), data: uris.clone().into_bytes(), action }));
        }
        Step::Scroll(x, y, dy) => {
            v.push(Box::new(move |win| Event::PointerMotion { win, x, y, time: 0 }));
            v.push(Box::new(move |win| Event::Scroll { win, x, y, dx: 0.0, dy, source: ScrollSource::Wheel, stop: false, time: 0 }));
        }
        Step::Key(key, mods) => {
            v.push(Box::new(move |_| Event::ModifiersChanged(mods)));
            let k2 = key.clone();
            v.push(Box::new(move |win| Event::Key { win: Some(win), key: key.clone(), text: None, pressed: true, repeat: false, mods }));
            v.push(Box::new(move |win| Event::Key { win: Some(win), key: k2.clone(), text: None, pressed: false, repeat: false, mods }));
            v.push(Box::new(move |_| Event::ModifiersChanged(Modifiers::default())));
        }
        Step::Type(text) => {
            for ch in text.chars() {
                let t = ch.to_string();
                v.push(Box::new(move |win| Event::Key { win: Some(win), key: Key::Unknown(0), text: Some(t.clone()), pressed: true, repeat: false, mods: Modifiers::default() }));
            }
        }
        Step::Wait(_) | Step::Quit => {}
    }
    v
}
