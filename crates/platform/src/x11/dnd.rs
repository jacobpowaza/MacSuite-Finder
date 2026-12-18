//! XDND version 5: drop target for our windows and drag source for [`Backend::start_drag`].

use super::selection::{atom_names, DropDone};
use super::{Backend, Kind};
use crate::{CursorIcon, DndActions, Event, WindowId, INTERNAL_MIME};
use std::time::{Duration, Instant};
use x11rb::protocol::shape::{self, ConnectionExt as _};
use x11rb::protocol::xinput::{self, ConnectionExt as _};
use x11rb::protocol::xproto::{
    Atom, AtomEnum, ClientMessageEvent, ConfigureWindowAux, ConnectionExt as _, EventMask, GrabMode, PropMode, StackMode, Window,
};
use x11rb::wrapper::ConnectionExt as _;
use x11rb::{CURRENT_TIME, NONE};

/// The XDND protocol version we speak.
pub(super) const XDND_VERSION: u32 = 5;

/// A drag from another client (or from us) over one of our windows.
struct Target {
    source_win: Window,
    win: WindowId,
    xid: Window,
    version: u32,
    mimes: Vec<String>,
    mime_atoms: Vec<(String, Atom)>,
    internal: bool,
    entered: bool,
    origin: (i32, i32),
    pos: (f32, f32),
    source_action: Atom,
    source_actions: Vec<Atom>,
    /// Modifier mask of the pointer at the last position (core state bits).
    mods_mask: u16,
    status_pending: bool,
    accept: Option<(String, DndActions, DndActions)>,
    action: DndActions,
    dropping: bool,
    last: Instant,
}

/// The window under the pointer during our drag.
#[derive(Clone, Copy, PartialEq, Eq)]
struct SrcTarget {
    window: Window,
    dest: Window,
    version: u32,
}

/// Our own drag.
struct Source {
    origin_xid: Window,
    data: Vec<(String, Vec<u8>)>,
    type_atoms: Vec<Atom>,
    actions: DndActions,
    icon: Option<WindowId>,
    target: Option<SrcTarget>,
    waiting_status: bool,
    status_since: Instant,
    pending_pos: Option<(i32, i32, u32)>,
    accepted: bool,
    action: DndActions,
    released: Option<Instant>,
    drop_sent: Option<Instant>,
}

#[derive(Default)]
pub(super) struct DndState {
    target: Option<Target>,
    source: Option<Source>,
}

impl DndState {
    /// Our drag is in progress and the button is still held.
    pub(super) fn dragging(&self) -> bool {
        self.source.as_ref().is_some_and(|s| s.drop_sent.is_none() && s.released.is_none())
    }

    pub(super) fn busy(&self) -> bool {
        self.target.is_some() || self.source.is_some()
    }

    pub(super) fn source_data(&self) -> Option<&[(String, Vec<u8>)]> {
        self.source.as_ref().map(|s| s.data.as_slice())
    }

    pub(super) fn window_destroyed(&mut self, id: WindowId) {
        if self.target.as_ref().is_some_and(|t| t.win == id) {
            self.target = None;
        }
        if let Some(s) = &mut self.source
            && s.icon == Some(id) {
                s.icon = None;
            }
    }
}

impl Backend {
    fn action_atom(&self, a: DndActions) -> Atom {
        if a.move_ {
            self.atoms.XdndActionMove
        } else if a.copy {
            self.atoms.XdndActionCopy
        } else if a.ask {
            self.atoms.XdndActionAsk
        } else {
            NONE
        }
    }

    fn atom_action(&self, a: Atom) -> DndActions {
        let at = &self.atoms;
        if a == at.XdndActionMove {
            DndActions::MOVE
        } else if a == at.XdndActionCopy || a == at.XdndActionLink || a == at.XdndActionPrivate {
            DndActions::COPY
        } else if a == at.XdndActionAsk {
            DndActions { copy: false, move_: false, ask: true }
        } else {
            DndActions::NONE
        }
    }

    fn send_xdnd(&self, dest: Window, window: Window, ty: Atom, data: [u32; 5]) {
        eprintln!("DNDTRACE send {ty} dest={dest:#x} win={window:#x} data={data:?}");
        let ev = ClientMessageEvent::new(32, window, ty, data);
        let _ = self.conn.send_event(false, dest, EventMask::NO_EVENT, ev);
    }

    // ================================================================== target

    pub(super) fn dnd_client_message(&mut self, e: &ClientMessageEvent) -> bool {
        let a = &self.atoms;
        let d = e.data.as_data32();
        let ty = e.type_;
        if ty == a.XdndEnter || ty == a.XdndPosition || ty == a.XdndStatus || ty == a.XdndLeave || ty == a.XdndDrop || ty == a.XdndFinished { eprintln!("DNDTRACE recv {ty} win={:#x} data={d:?}", e.window); }
        if ty == a.XdndEnter {
            self.xdnd_enter(e.window, d);
        } else if ty == a.XdndPosition {
            self.xdnd_position(e.window, d);
        } else if ty == a.XdndLeave {
            self.xdnd_leave(e.window, d);
        } else if ty == a.XdndDrop {
            self.xdnd_drop(e.window, d);
        } else if ty == a.XdndStatus {
            self.xdnd_status(d);
        } else if ty == a.XdndFinished {
            self.xdnd_finished(d);
        } else {
            return false;
        }
        true
    }

    fn xdnd_enter(&mut self, xid: Window, d: [u32; 5]) {
        let Some(win) = self.win_of(xid) else { return };
        if let Some(old) = self.dnd.target.take()
            && old.entered {
                self.events.push_back(Event::DndLeave { win: old.win });
            }
        let source_win = d[0];
        let version = (d[1] >> 24).min(XDND_VERSION);
        let atoms: Vec<Atom> = if d[1] & 1 != 0 {
            self.get_prop32(source_win, self.atoms.XdndTypeList, AtomEnum::ATOM).unwrap_or_default()
        } else {
            d[2..5].iter().copied().filter(|&a| a != NONE).collect()
        };
        let names = atom_names(&self.conn, &mut self.sel.atom_names, &atoms);
        let mut mimes = Vec::new();
        let mut mime_atoms = Vec::new();
        for (atom, name) in atoms.iter().zip(names.iter()) {
            let mime = if *atom == self.atoms.UTF8_STRING { "text/plain;charset=utf-8".to_string() } else { name.clone() };
            if !mimes.contains(&mime) {
                mimes.push(mime.clone());
                mime_atoms.push((mime, *atom));
            }
        }
        let source_actions = self.get_prop32(source_win, self.atoms.XdndActionList, AtomEnum::ATOM).unwrap_or_default();
        let internal = source_win == self.util_win || mimes.iter().any(|m| m == INTERNAL_MIME);
        self.dnd.target = Some(Target {
            source_win,
            win,
            xid,
            version,
            mimes,
            mime_atoms,
            internal,
            entered: false,
            origin: (0, 0),
            pos: (0.0, 0.0),
            source_action: self.atoms.XdndActionCopy,
            source_actions,
            mods_mask: 0,
            status_pending: false,
            accept: None,
            action: DndActions::NONE,
            dropping: false,
            last: Instant::now(),
        });
    }

    fn xdnd_position(&mut self, xid: Window, d: [u32; 5]) {
        let Some(t) = self.dnd.target.as_ref() else { return };
        if t.xid != xid || t.source_win != d[0] || t.dropping {
            return;
        }
        let (rx, ry) = ((d[2] >> 16) as i16 as i32, (d[2] & 0xffff) as i16 as i32);
        if d[3] != CURRENT_TIME {
            self.last_time = d[3];
        }
        let origin = if t.entered { t.origin } else { self.root_origin(xid) };
        let mods_mask = self.conn.query_pointer(self.root).ok().and_then(|c| c.reply().ok()).map(|r| u16::from(r.mask)).unwrap_or(0);
        let s = self.scale;
        let (x, y) = ((rx - origin.0) as f32 / s, (ry - origin.1) as f32 / s);
        let copy = self.atoms.XdndActionCopy;
        let t = self.dnd.target.as_mut().expect("checked above");
        t.origin = origin;
        t.pos = (x, y);
        t.source_action = if t.version >= 2 && d[4] != NONE { d[4] } else { copy };
        t.mods_mask = mods_mask;
        t.status_pending = true;
        t.last = Instant::now();
        let win = t.win;
        if t.entered {
            self.events.push_back(Event::DndMotion { win, x, y });
        } else {
            t.entered = true;
            let (mime_types, internal) = (t.mimes.clone(), t.internal);
            self.events.push_back(Event::DndEnter { win, x, y, mime_types, internal });
        }
    }

    fn xdnd_leave(&mut self, xid: Window, d: [u32; 5]) {
        let Some(t) = &self.dnd.target else { return };
        if t.xid != xid || t.source_win != d[0] || t.dropping {
            return;
        }
        let t = self.dnd.target.take().expect("checked above");
        if t.entered {
            self.events.push_back(Event::DndLeave { win: t.win });
        }
    }

    /// The action to report for the current position: keyboard modifiers first (Ctrl = copy,
    /// Shift = move), else the application's preferred action when the source offers it, else
    /// the source's suggestion, else whatever both sides allow.
    fn choose_action(&self, t: &Target) -> DndActions {
        let Some((_, allowed, preferred)) = &t.accept else { return DndActions::NONE };
        let offered: Vec<DndActions> = t.source_actions.iter().chain(std::iter::once(&t.source_action)).map(|&a| self.atom_action(a)).collect();
        let offers = |a: DndActions| offered.iter().any(|o| (o.copy && a.copy) || (o.move_ && a.move_) || (o.ask && a.ask));
        let ctrl = t.mods_mask & 0x4 != 0;
        let shift = t.mods_mask & 0x1 != 0;
        let single = |p: &DndActions| {
            if p.move_ {
                DndActions::MOVE
            } else if p.copy {
                DndActions::COPY
            } else if p.ask {
                DndActions { copy: false, move_: false, ask: true }
            } else {
                DndActions::NONE
            }
        };
        let mut candidates = Vec::new();
        if ctrl && !shift {
            candidates.push(DndActions::COPY);
        } else if shift && !ctrl {
            candidates.push(DndActions::MOVE);
        } else {
            candidates.push(single(preferred));
            candidates.push(self.atom_action(t.source_action));
            candidates.push(DndActions::COPY);
            candidates.push(DndActions::MOVE);
        }
        for c in candidates {
            let ok_here = (c.copy && allowed.copy) || (c.move_ && allowed.move_) || (c.ask && allowed.ask);
            // Copy is always safe to answer even if the source did not list it.
            if ok_here && (offers(c) || c.copy) {
                return c;
            }
        }
        DndActions::NONE
    }

    fn send_status(&mut self) {
        let Some(t) = &self.dnd.target else { return };
        let action = self.choose_action(t);
        let accepted = t.accept.is_some() && action != DndActions::NONE;
        let atom = if accepted { self.action_atom(action) } else { NONE };
        // Bit 1: keep sending positions even inside the same rectangle.
        self.send_xdnd(t.source_win, t.source_win, self.atoms.XdndStatus, [t.xid, u32::from(accepted) | 2, 0, 0, atom]);
        let t = self.dnd.target.as_mut().expect("checked above");
        t.action = if accepted { action } else { DndActions::NONE };
        t.status_pending = false;
    }

    pub(super) fn dnd_flush_status(&mut self) {
        if self.dnd.target.as_ref().is_some_and(|t| t.status_pending) {
            self.send_status();
        }
    }

    pub fn dnd_accept(&mut self, accept: Option<(&str, DndActions, DndActions)>) {
        let Some(t) = &mut self.dnd.target else { return };
        if t.dropping {
            return;
        }
        t.accept = accept.map(|(m, a, p)| (m.to_string(), a, p));
        if t.status_pending {
            self.send_status();
        }
    }

    fn send_finished(&self, t: &Target, accepted: bool) {
        let atom = if accepted { self.action_atom(t.action) } else { NONE };
        self.send_xdnd(t.source_win, t.source_win, self.atoms.XdndFinished, [t.xid, u32::from(accepted), atom, 0, 0]);
    }

    fn xdnd_drop(&mut self, xid: Window, d: [u32; 5]) {
        let Some(t) = &self.dnd.target else { return };
        if t.xid != xid || t.source_win != d[0] || t.dropping {
            return;
        }
        if t.status_pending {
            self.send_status();
        }
        let time = if d[2] != CURRENT_TIME { d[2] } else { self.last_time };
        let t = self.dnd.target.as_mut().expect("checked above");
        let (win, (x, y), action) = (t.win, t.pos, t.action);
        self.events.push_back(Event::DndDrop { win, x, y, action });
        let mime = t.accept.as_ref().map(|(m, _, _)| m.clone()).filter(|_| action != DndActions::NONE);
        let Some(mime) = mime else {
            let t = self.dnd.target.take().expect("checked above");
            self.send_finished(&t, false);
            return;
        };
        // Our own drag: the data is here already.
        if t.internal
            && let Some(data) = self.dnd.source.as_ref().and_then(|s| s.data.iter().find(|(m, _)| *m == mime)).map(|(_, d)| d.clone()) {
                let t = self.dnd.target.take().expect("checked above");
                self.send_finished(&t, true);
                self.events.push_back(Event::DropData { win, mime, data, action });
                return;
            }
        let atom = t.mime_atoms.iter().find(|(m, _)| *m == mime).map(|(_, a)| *a);
        let atom = match atom {
            Some(a) => a,
            None => self.sel.intern(&self.conn, &mime),
        };
        let t = self.dnd.target.as_mut().expect("checked above");
        t.dropping = true;
        t.last = Instant::now();
        self.sel.convert_drop(&self.conn, &self.atoms, self.util_win, &mime, atom, time);
    }

    pub(super) fn drop_data_arrived(&mut self, done: DropDone) {
        let Some(t) = self.dnd.target.take() else { return };
        if !t.dropping {
            self.dnd.target = Some(t);
            return;
        }
        let ok = !done.data.is_empty();
        self.send_finished(&t, ok);
        self.events.push_back(Event::DropData { win: t.win, mime: done.mime, data: done.data, action: t.action });
    }

    // ================================================================== source

    /// Create an override-redirect, input-transparent window to use as drag icon.
    pub fn create_drag_icon(&mut self, w: u32, h: u32, hotspot: (i32, i32)) -> WindowId {
        let id = self.alloc_id();
        let (pw, ph) = (self.phys(w.max(1)), self.phys(h.max(1)));
        let Some(xid) = self.create_xwindow(-10_000, -10_000, pw, ph, true) else { return id };
        self.set_window_type(xid, self.atoms._NET_WM_WINDOW_TYPE_DND);
        let _ = self.conn.change_property32(PropMode::REPLACE, xid, self.atoms._COMPTON_SHADOW, AtomEnum::CARDINAL, &[0]);
        if self.ext.shape {
            let _ = self.conn.shape_rectangles(shape::SO::SET, shape::SK::INPUT, x11rb::protocol::xproto::ClipOrdering::UNSORTED, xid, 0, 0, &[]);
        }
        self.new_xwin(id, xid, Kind::Icon { hotspot }, w.max(1), h.max(1));
        if let Some(win) = self.windows.get_mut(&id) {
            win.configured = true;
        }
        self.push_configure(id);
        id
    }

    fn icon_position(&self, icon: WindowId, rx: i32, ry: i32) -> Option<(Window, i32, i32)> {
        let w = self.windows.get(&icon)?;
        let Kind::Icon { hotspot } = w.kind else { return None };
        let s = self.scale;
        Some((w.xid, rx - (hotspot.0 as f32 * s).round() as i32, ry - (hotspot.1 as f32 * s).round() as i32))
    }

    pub fn start_drag(&mut self, origin: WindowId, data: Vec<(String, Vec<u8>)>, actions: DndActions, icon: Option<WindowId>) {
        eprintln!("DNDTRACE atoms enter={} position={} status={} drop={} finished={} leave={}", self.atoms.XdndEnter, self.atoms.XdndPosition, self.atoms.XdndStatus, self.atoms.XdndDrop, self.atoms.XdndFinished, self.atoms.XdndLeave);
        if self.dnd.source.is_some() {
            self.drag_end(false, DndActions::NONE);
        }
        let Some(origin_xid) = self.windows.get(&origin).map(|w| w.xid) else { return };
        let mut names: Vec<String> = data.iter().map(|(m, _)| m.clone()).collect();
        names.push(INTERNAL_MIME.to_string());
        let type_atoms: Vec<Atom> = self.sel.intern_all(&self.conn, &names).into_iter().filter(|a| *a != NONE).collect();
        let util = self.util_win;
        let _ = self.conn.set_selection_owner(util, self.atoms.XdndSelection, self.last_time);
        let _ = self.conn.change_property32(PropMode::REPLACE, util, self.atoms.XdndTypeList, AtomEnum::ATOM, &type_atoms);
        let mut list = Vec::new();
        if actions.copy {
            list.push(self.atoms.XdndActionCopy);
        }
        if actions.move_ {
            list.push(self.atoms.XdndActionMove);
        }
        if actions.ask {
            list.push(self.atoms.XdndActionAsk);
        }
        let _ = self.conn.change_property32(PropMode::REPLACE, util, self.atoms.XdndActionList, AtomEnum::ATOM, &list);
        // Track the pointer for the whole drag: all pointer events go to the origin window.
        let cursor = self.load_cursor(CursorIcon::Grabbing);
        if let Some(xi) = &self.xi2 {
            let mask = u32::from(xinput::XIEventMask::BUTTON_PRESS | xinput::XIEventMask::BUTTON_RELEASE | xinput::XIEventMask::MOTION);
            eprintln!("DNDTRACE XI grab: {:?}", self.conn.xinput_xi_grab_device(origin_xid, CURRENT_TIME, cursor, xi.master_pointer, GrabMode::ASYNC, GrabMode::ASYNC, xinput::GrabOwner::NO_OWNER, &[mask]).ok().and_then(|c| c.reply().ok()));
        } else {
            let mask = EventMask::BUTTON_PRESS | EventMask::BUTTON_RELEASE | EventMask::POINTER_MOTION;
            let _ = self.conn.grab_pointer(false, origin_xid, mask, GrabMode::ASYNC, GrabMode::ASYNC, NONE, cursor, CURRENT_TIME);
        }
        let _ = self.conn.grab_keyboard(true, origin_xid, CURRENT_TIME, GrabMode::ASYNC, GrabMode::ASYNC);
        if let Some(win) = self.pointer_focus.take() {
            self.events.push_back(Event::PointerLeave { win });
        }
        if let Some((xid, x, y)) = icon.and_then(|i| self.icon_position(i, self.press_root.0, self.press_root.1)) {
            let _ = self.conn.configure_window(xid, &ConfigureWindowAux::new().x(x).y(y).stack_mode(StackMode::ABOVE));
            let _ = self.conn.map_window(xid);
            if let Some(w) = icon.and_then(|i| self.windows.get_mut(&i)) {
                w.root_pos = (x, y);
            }
        }
        self.dnd.source = Some(Source {
            origin_xid,
            data,
            type_atoms,
            actions,
            icon,
            target: None,
            waiting_status: false,
            status_since: Instant::now(),
            pending_pos: None,
            accepted: false,
            action: DndActions::NONE,
            released: None,
            drop_sent: None,
        });
        let (rx, ry) = self.press_root;
        self.drag_motion(rx, ry, self.last_time);
    }

    /// The XDND-aware window under root position (x, y), descending through WM frames.
    fn find_xdnd_target(&self, x: i32, y: i32) -> Option<SrcTarget> {
        eprintln!("DNDTRACE find ({x},{y})");
        let icon_xid = self.dnd.source.as_ref().and_then(|s| s.icon).and_then(|i| self.windows.get(&i)).map(|w| w.xid);
        let (x, y) = (x.clamp(i16::MIN.into(), i16::MAX.into()) as i16, y.clamp(i16::MIN.into(), i16::MAX.into()) as i16);
        let mut w = self.root;
        for _ in 0..16 {
            let r = self.conn.translate_coordinates(self.root, w, x, y).ok()?.reply().ok()?;
            let child = r.child;
            eprintln!("DNDTRACE target child {child:#x} inside {w:#x}");
            if child == NONE || Some(child) == icon_xid {
                return None;
            }
            w = child;
            if let Some(v) = self.get_prop32(w, self.atoms.XdndAware, AtomEnum::ATOM).and_then(|v| v.first().copied()) {
                if v < 3 {
                    return None;
                }
                let dest = self.get_prop32(w, self.atoms.XdndProxy, AtomEnum::WINDOW).and_then(|v| v.first().copied()).unwrap_or(w);
                return Some(SrcTarget { window: w, dest, version: v.min(XDND_VERSION) });
            }
        }
        None
    }

    fn source_action(&self, actions: DndActions) -> DndActions {
        let m = self.mods;
        if m.ctrl && !m.shift && actions.copy {
            DndActions::COPY
        } else if m.shift && !m.ctrl && actions.move_ {
            DndActions::MOVE
        } else if actions.copy {
            DndActions::COPY
        } else if actions.move_ {
            DndActions::MOVE
        } else if actions.ask {
            DndActions { copy: false, move_: false, ask: true }
        } else {
            DndActions::NONE
        }
    }

    fn send_position(&mut self, x: i32, y: i32, time: u32) {
        let Some(s) = &self.dnd.source else { return };
        let Some(t) = s.target else { return };
        let action = self.action_atom(self.source_action(s.actions));
        let xy = ((x.clamp(0, 0xffff) as u32) << 16) | (y.clamp(0, 0xffff) as u32);
        self.send_xdnd(t.dest, t.window, self.atoms.XdndPosition, [self.util_win, 0, xy, time, action]);
        let s = self.dnd.source.as_mut().expect("checked above");
        s.waiting_status = true;
        s.status_since = Instant::now();
        s.pending_pos = None;
    }

    pub(super) fn drag_motion(&mut self, rx: i32, ry: i32, time: u32) {
        let Some(s) = &self.dnd.source else { return };
        if let Some((xid, x, y)) = s.icon.and_then(|i| self.icon_position(i, rx, ry)) {
            let _ = self.conn.configure_window(xid, &ConfigureWindowAux::new().x(x).y(y));
        }
        let new = self.find_xdnd_target(rx, ry);
        let s = self.dnd.source.as_ref().expect("checked above");
        if new != s.target {
            if let Some(old) = s.target {
                self.send_xdnd(old.dest, old.window, self.atoms.XdndLeave, [self.util_win, 0, 0, 0, 0]);
            }
            if let Some(t) = new {
                let types = &s.type_atoms;
                let more = u32::from(types.len() > 3);
                let ty = |i: usize| types.get(i).copied().unwrap_or(NONE);
                self.send_xdnd(t.dest, t.window, self.atoms.XdndEnter, [self.util_win, (t.version << 24) | more, ty(0), ty(1), ty(2)]);
            }
            let s = self.dnd.source.as_mut().expect("checked above");
            s.target = new;
            s.accepted = false;
            s.action = DndActions::NONE;
            s.waiting_status = false;
            s.pending_pos = None;
        }
        let s = self.dnd.source.as_mut().expect("checked above");
        if s.target.is_none() {
            return;
        }
        if s.waiting_status {
            s.pending_pos = Some((rx, ry, time));
        } else {
            self.send_position(rx, ry, time);
        }
    }

    fn xdnd_status(&mut self, d: [u32; 5]) {
        let action = self.atom_action(d[4]);
        let Some(s) = &mut self.dnd.source else { return };
        if s.target.map(|t| t.window) != Some(d[0]) {
            return;
        }
        s.waiting_status = false;
        s.accepted = d[1] & 1 != 0;
        s.action = if s.accepted { action } else { DndActions::NONE };
        if s.released.is_some() {
            self.drag_drop_or_cancel();
        } else if let Some((x, y, t)) = s.pending_pos.take() {
            self.send_position(x, y, t);
        }
    }

    fn xdnd_finished(&mut self, d: [u32; 5]) {
        let Some(s) = &self.dnd.source else { return };
        let Some(t) = s.target else { return };
        if t.window != d[0] || s.drop_sent.is_none() {
            return;
        }
        let (accepted, action) = if t.version >= 5 {
            let ok = d[1] & 1 != 0;
            (ok, if ok { self.atom_action(d[2]) } else { DndActions::NONE })
        } else {
            (true, s.action)
        };
        let action = if action == DndActions::NONE && accepted { s.action } else { action };
        self.drag_end(accepted, action);
    }

    pub(super) fn drag_release(&mut self, time: u32) {
        eprintln!("DNDTRACE release time={time}");
        let Some(s) = &mut self.dnd.source else { return };
        s.released = Some(Instant::now());
        self.last_time = time;
        // The pointer is free again while we finish the protocol.
        self.ungrab();
        let s = self.dnd.source.as_ref().expect("checked above");
        if s.waiting_status {
            // Decide when the status for the last position arrives.
            return;
        }
        self.drag_drop_or_cancel();
    }

    fn drag_drop_or_cancel(&mut self) {
        let Some(s) = &self.dnd.source else { return };
        match s.target {
            Some(t) if s.accepted => {
                self.send_xdnd(t.dest, t.window, self.atoms.XdndDrop, [self.util_win, 0, self.last_time, 0, 0]);
                let s = self.dnd.source.as_mut().expect("checked above");
                s.drop_sent = Some(Instant::now());
                if let Some(icon) = s.icon
                    && let Some(w) = self.windows.get(&icon) {
                        let _ = self.conn.unmap_window(w.xid);
                    }
            }
            Some(t) => {
                self.send_xdnd(t.dest, t.window, self.atoms.XdndLeave, [self.util_win, 0, 0, 0, 0]);
                self.drag_end(false, DndActions::NONE);
            }
            None => self.drag_end(false, DndActions::NONE),
        }
    }

    pub(super) fn drag_cancel(&mut self) {
        let Some(s) = &self.dnd.source else { return };
        if let Some(t) = s.target {
            self.send_xdnd(t.dest, t.window, self.atoms.XdndLeave, [self.util_win, 0, 0, 0, 0]);
        }
        self.drag_end(false, DndActions::NONE);
    }

    fn drag_end(&mut self, dropped: bool, action: DndActions) {
        let Some(s) = self.dnd.source.take() else { return };
        self.ungrab();
        if let Some(w) = s.icon.and_then(|i| self.windows.get(&i)) {
            let _ = self.conn.unmap_window(w.xid);
        }
        let _ = self.conn.set_selection_owner(NONE, self.atoms.XdndSelection, CURRENT_TIME);
        let _ = s.origin_xid;
        self.events.push_back(Event::DragSourceEnded { dropped, action });
    }

    pub(super) fn dnd_check_timeouts(&mut self) {
        let now = Instant::now();
        if let Some(s) = &self.dnd.source {
            if s.drop_sent.is_some_and(|t| now.duration_since(t) > Duration::from_secs(15)) {
                log::warn!("x11: drop target never finished");
                self.drag_end(false, DndActions::NONE);
            } else if s.released.is_some() && s.drop_sent.is_none() && now.duration_since(s.status_since) > Duration::from_secs(1) {
                self.drag_cancel();
            } else if s.waiting_status && s.released.is_none() && now.duration_since(s.status_since) > Duration::from_secs(2) {
                // An unresponsive target: stop waiting so positions flow again.
                let s = self.dnd.source.as_mut().expect("checked");
                s.waiting_status = false;
                s.accepted = false;
            }
        }
        // A source that vanished without XdndLeave.
        if self.dnd.target.as_ref().is_some_and(|t| !t.dropping && now.duration_since(t.last) > Duration::from_secs(30)) {
            let t = self.dnd.target.take().expect("checked");
            if t.entered {
                self.events.push_back(Event::DndLeave { win: t.win });
            }
        }
    }
}
