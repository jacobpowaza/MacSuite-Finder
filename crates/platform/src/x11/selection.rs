//! Selections: the CLIPBOARD (owner and requester, TARGETS, MULTIPLE, INCR in both directions,
//! hand-over to a clipboard manager on exit) and data transfer of XDND drops (`XdndSelection`).

use super::atoms::Atoms;
use crate::Event;
use std::collections::{HashMap, VecDeque};
use std::time::{Duration, Instant};
use x11rb::connection::RequestConnection;
use x11rb::protocol::xproto::{
    self, Atom, AtomEnum, ChangeWindowAttributesAux, ConnectionExt as _, EventMask, PropMode, Property, SelectionNotifyEvent,
    SelectionRequestEvent, Window,
};
use x11rb::wrapper::ConnectionExt as _;
use x11rb::xcb_ffi::XCBConnection;
use x11rb::{CURRENT_TIME, NONE};

/// A transfer is abandoned after this much silence from the other client.
const TRANSFER_TIMEOUT: Duration = Duration::from_secs(4);

/// Data of a finished drop transfer.
pub(super) struct DropDone {
    pub mime: String,
    pub data: Vec<u8>,
}

enum Purpose {
    Targets,
    Clipboard { mime: String, request: u64 },
    Drop { mime: String },
}

struct Incoming {
    property: Atom,
    purpose: Purpose,
    incr: bool,
    data: Vec<u8>,
    last: Instant,
}

struct Queued {
    target: Atom,
    purpose: Purpose,
    time: u32,
}

/// An INCR transfer we are sending to another client.
struct Outgoing {
    requestor: Window,
    property: Atom,
    type_: Atom,
    data: Vec<u8>,
    offset: usize,
    last: Instant,
}

#[derive(Default)]
pub(super) struct Selections {
    owner: bool,
    own_time: u32,
    owned: Vec<(String, Vec<u8>)>,
    mimes: Vec<String>,
    mime_atoms: HashMap<String, Atom>,
    queue: VecDeque<Queued>,
    clip: Option<Incoming>,
    drop: Option<Incoming>,
    outgoing: Vec<Outgoing>,
    finished: Vec<DropDone>,
    pub(super) atom_names: HashMap<Atom, String>,
    interned: HashMap<String, Atom>,
    saving: Option<Instant>,
}

fn is_text_mime(m: &str) -> bool {
    m == "text/plain" || m.starts_with("text/plain;")
}

/// Look up atom names, using and filling `cache`; requests are pipelined.
pub(super) fn atom_names(conn: &XCBConnection, cache: &mut HashMap<Atom, String>, atoms: &[Atom]) -> Vec<String> {
    let missing: Vec<Atom> = atoms.iter().copied().filter(|a| *a != NONE && !cache.contains_key(a)).collect();
    let cookies: Vec<_> = missing.iter().map(|&a| (a, conn.get_atom_name(a))).collect();
    for (a, c) in cookies {
        if let Ok(r) = c.map_err(|_| ()).and_then(|c| c.reply().map_err(|_| ())) {
            cache.insert(a, String::from_utf8_lossy(&r.name).into_owned());
        }
    }
    atoms.iter().filter_map(|a| cache.get(a).cloned()).collect()
}

impl Selections {
    pub(super) fn init(&mut self, _conn: &XCBConnection, atoms: &Atoms, _util: Window) {
        self.interned.insert("text/plain;charset=utf-8".into(), atoms.TEXT_PLAIN_UTF8);
        self.interned.insert("text/plain".into(), atoms.TEXT_PLAIN);
    }

    pub(super) fn intern(&mut self, conn: &XCBConnection, name: &str) -> Atom {
        if let Some(&a) = self.interned.get(name) {
            return a;
        }
        let a = conn.intern_atom(false, name.as_bytes()).ok().and_then(|c| c.reply().ok()).map(|r| r.atom).unwrap_or(NONE);
        if a != NONE {
            self.interned.insert(name.to_string(), a);
            self.atom_names.insert(a, name.to_string());
        }
        a
    }

    /// Intern several names with pipelined requests.
    pub(super) fn intern_all(&mut self, conn: &XCBConnection, names: &[String]) -> Vec<Atom> {
        let cookies: Vec<_> = names
            .iter()
            .map(|n| (n, self.interned.get(n).copied(), conn.intern_atom(false, n.as_bytes())))
            .collect();
        let mut out = Vec::new();
        for (n, known, c) in cookies {
            let a = match known {
                Some(a) => a,
                None => c.ok().and_then(|c| c.reply().ok()).map(|r| r.atom).unwrap_or(NONE),
            };
            if a != NONE {
                self.interned.insert(n.clone(), a);
                self.atom_names.insert(a, n.clone());
            }
            out.push(a);
        }
        out
    }

    pub(super) fn busy(&self) -> bool {
        self.clip.is_some() || self.drop.is_some() || !self.outgoing.is_empty() || !self.queue.is_empty()
    }

    pub(super) fn has_xfixes_tracking(&self, xfixes: bool) -> bool {
        xfixes
    }

    // ------------------------------------------------------------------ owner side

    pub(super) fn set_clipboard(&mut self, conn: &XCBConnection, atoms: &Atoms, util: Window, time: u32, data: Vec<(String, Vec<u8>)>, events: &mut VecDeque<Event>) {
        let names: Vec<String> = data.iter().map(|(m, _)| m.clone()).collect();
        self.intern_all(conn, &names);
        self.owned = data;
        self.own_time = time;
        let _ = conn.set_selection_owner(util, atoms.CLIPBOARD, time);
        let owner = conn.get_selection_owner(atoms.CLIPBOARD).ok().and_then(|c| c.reply().ok()).map(|r| r.owner);
        self.owner = owner == Some(util);
        if !self.owner {
            // Our timestamp may be older than the current owner's: retry with the server time.
            let _ = conn.set_selection_owner(util, atoms.CLIPBOARD, CURRENT_TIME);
            self.owner = conn.get_selection_owner(atoms.CLIPBOARD).ok().and_then(|c| c.reply().ok()).map(|r| r.owner) == Some(util);
        }
        if !self.owner {
            log::warn!("x11: cannot take the CLIPBOARD selection");
            return;
        }
        self.mimes = names.clone();
        events.push_back(Event::ClipboardMimes { mimes: names });
    }

    fn targets_for(&mut self, conn: &XCBConnection, atoms: &Atoms, store: &[(String, Vec<u8>)]) -> Vec<Atom> {
        let names: Vec<String> = store.iter().map(|(m, _)| m.clone()).collect();
        let mut list = vec![atoms.TARGETS, atoms.TIMESTAMP, atoms.MULTIPLE];
        list.extend(self.intern_all(conn, &names).into_iter().filter(|a| *a != NONE));
        if names.iter().any(|m| is_text_mime(m)) {
            list.extend([atoms.UTF8_STRING, u32::from(AtomEnum::STRING), atoms.TEXT]);
        }
        list.dedup();
        list
    }

    /// Convert `target` of `store` into `property` on `requestor`. Returns success.
    #[allow(clippy::too_many_arguments)]
    fn convert_one(
        &mut self,
        conn: &XCBConnection,
        atoms: &Atoms,
        requestor: Window,
        target: Atom,
        property: Atom,
        store: &[(String, Vec<u8>)],
        allow_multiple: bool,
    ) -> bool {
        if target == atoms.TARGETS {
            let list = self.targets_for(conn, atoms, store);
            return conn.change_property32(PropMode::REPLACE, requestor, property, AtomEnum::ATOM, &list).is_ok();
        }
        if target == atoms.TIMESTAMP {
            return conn.change_property32(PropMode::REPLACE, requestor, property, AtomEnum::INTEGER, &[self.own_time]).is_ok();
        }
        if target == atoms.MULTIPLE {
            if !allow_multiple {
                return false;
            }
            let pairs: Vec<u32> = conn
                .get_property(false, requestor, property, atoms.ATOM_PAIR, 0, 4096)
                .ok()
                .and_then(|c| c.reply().ok())
                .and_then(|r| r.value32().map(|v| v.collect()))
                .unwrap_or_default();
            let mut out = pairs.clone();
            for (i, pair) in pairs.as_chunks::<2>().0.iter().enumerate() {
                if !self.convert_one(conn, atoms, requestor, pair[0], pair[1], store, false) {
                    out[i * 2 + 1] = NONE;
                }
            }
            return conn.change_property32(PropMode::REPLACE, requestor, property, atoms.ATOM_PAIR, &out).is_ok();
        }
        let string = u32::from(AtomEnum::STRING);
        let (data, type_) = if target == atoms.UTF8_STRING || target == atoms.TEXT || target == string {
            let text = store
                .iter()
                .find(|(m, _)| m == "text/plain;charset=utf-8")
                .or_else(|| store.iter().find(|(m, _)| is_text_mime(m)));
            let Some((_, d)) = text else { return false };
            if target == string {
                // STRING is ISO Latin-1.
                let s = String::from_utf8_lossy(d);
                (s.chars().map(|c| if (c as u32) < 256 { c as u32 as u8 } else { b'?' }).collect::<Vec<u8>>(), string)
            } else {
                (d.clone(), atoms.UTF8_STRING)
            }
        } else {
            let name = atom_names(conn, &mut self.atom_names, &[target]).into_iter().next();
            let Some(name) = name else { return false };
            let found = store.iter().find(|(m, _)| *m == name).or_else(|| {
                // "text/plain;charset=UTF-8" and similar spellings.
                if is_text_mime(&name) {
                    store.iter().find(|(m, _)| m.eq_ignore_ascii_case(&name))
                } else {
                    None
                }
            });
            let Some((_, d)) = found else { return false };
            (d.clone(), target)
        };
        let chunk = Self::chunk_size(conn);
        if data.len() > chunk {
            // INCR: announce the size, then send chunks each time the requestor deletes the property.
            let _ = conn.change_window_attributes(requestor, &ChangeWindowAttributesAux::new().event_mask(EventMask::PROPERTY_CHANGE));
            let _ = conn.change_property32(PropMode::REPLACE, requestor, property, atoms.INCR, &[data.len().min(u32::MAX as usize) as u32]);
            self.outgoing.retain(|o| !(o.requestor == requestor && o.property == property));
            self.outgoing.push(Outgoing { requestor, property, type_, data, offset: 0, last: Instant::now() });
            return true;
        }
        conn.change_property8(PropMode::REPLACE, requestor, property, type_, &data).is_ok()
    }

    fn chunk_size(conn: &XCBConnection) -> usize {
        conn.maximum_request_bytes().saturating_sub(1024).clamp(4096, 256 * 1024)
    }

    /// Another client asks for a selection we own (CLIPBOARD or the XDND drag data).
    pub(super) fn on_request(&mut self, conn: &XCBConnection, atoms: &Atoms, e: SelectionRequestEvent, dnd_data: Option<&[(String, Vec<u8>)]>) {
        let property = if e.property == NONE { e.target } else { e.property };
        let store: Option<Vec<(String, Vec<u8>)>> = if e.selection == atoms.CLIPBOARD && self.owner {
            (e.time == CURRENT_TIME || e.time >= self.own_time).then(|| self.owned.clone())
        } else if e.selection == atoms.XdndSelection {
            dnd_data.map(|d| {
                let mut v = d.to_vec();
                v.push((crate::INTERNAL_MIME.to_string(), Vec::new()));
                v
            })
        } else {
            None
        };
        let ok = match &store {
            Some(s) => self.convert_one(conn, atoms, e.requestor, e.target, property, s, true),
            None => false,
        };
        let reply = SelectionNotifyEvent {
            response_type: xproto::SELECTION_NOTIFY_EVENT,
            sequence: 0,
            time: e.time,
            requestor: e.requestor,
            selection: e.selection,
            target: e.target,
            property: if ok { property } else { NONE },
        };
        let _ = conn.send_event(false, e.requestor, EventMask::NO_EVENT, reply);
    }

    pub(super) fn on_clear(&mut self, atoms: &Atoms, e: xproto::SelectionClearEvent, _events: &mut VecDeque<Event>) {
        if e.selection == atoms.CLIPBOARD {
            self.owner = false;
            self.owned.clear();
        }
    }

    // ------------------------------------------------------------------ requester side

    fn convert(&mut self, conn: &XCBConnection, atoms: &Atoms, util: Window, q: Queued) {
        let (selection, property) = match q.purpose {
            Purpose::Drop { .. } => (atoms.XdndSelection, atoms._MACSUITE_DROP),
            _ => (atoms.CLIPBOARD, atoms._MACSUITE_CLIPBOARD),
        };
        let _ = conn.delete_property(util, property);
        let _ = conn.convert_selection(util, selection, q.target, property, q.time);
        let inc = Incoming { property, purpose: q.purpose, incr: false, data: Vec::new(), last: Instant::now() };
        if selection == atoms.XdndSelection {
            self.drop = Some(inc);
        } else {
            self.clip = Some(inc);
        }
    }

    fn start_next(&mut self, conn: &XCBConnection, atoms: &Atoms, util: Window) {
        if self.clip.is_none()
            && let Some(q) = self.queue.pop_front() {
                self.convert(conn, atoms, util, q);
            }
    }

    pub(super) fn refresh_targets(&mut self, conn: &XCBConnection, atoms: &Atoms, util: Window, time: u32) {
        if self.owner || self.queue.iter().any(|q| matches!(q.purpose, Purpose::Targets)) {
            return;
        }
        self.queue.push_back(Queued { target: atoms.TARGETS, purpose: Purpose::Targets, time });
        self.start_next(conn, atoms, util);
    }

    /// XFixes: the CLIPBOARD owner changed.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn on_owner_change(&mut self, conn: &XCBConnection, atoms: &Atoms, util: Window, selection: Atom, owner: Window, time: u32, events: &mut VecDeque<Event>) {
        if selection != atoms.CLIPBOARD || owner == util {
            return;
        }
        self.owner = false;
        self.owned.clear();
        if owner == NONE {
            self.mimes.clear();
            self.mime_atoms.clear();
            events.push_back(Event::ClipboardMimes { mimes: Vec::new() });
            return;
        }
        self.refresh_targets(conn, atoms, util, time);
    }

    pub(super) fn clipboard_mimes(&self) -> Vec<String> {
        self.mimes.clone()
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn request_clipboard(&mut self, conn: &XCBConnection, atoms: &Atoms, util: Window, time: u32, mime: &str, request: u64, events: &mut VecDeque<Event>) {
        if self.owner {
            let found = self.owned.iter().find(|(m, _)| m == mime).or_else(|| {
                if is_text_mime(mime) {
                    self.owned.iter().find(|(m, _)| is_text_mime(m))
                } else {
                    None
                }
            });
            let data = found.map(|(_, d)| d.clone()).unwrap_or_default();
            events.push_back(Event::ClipboardData { mime: mime.to_string(), data, request });
            return;
        }
        let target = match self.mime_atoms.get(mime) {
            Some(&a) => a,
            None => self.intern(conn, mime),
        };
        if target == NONE {
            events.push_back(Event::ClipboardData { mime: mime.to_string(), data: Vec::new(), request });
            return;
        }
        self.queue.push_back(Queued { target, purpose: Purpose::Clipboard { mime: mime.to_string(), request }, time });
        self.start_next(conn, atoms, util);
    }

    /// Ask the XDND source for the dropped data.
    pub(super) fn convert_drop(&mut self, conn: &XCBConnection, atoms: &Atoms, util: Window, mime: &str, target: Atom, time: u32) {
        self.convert(conn, atoms, util, Queued { target, purpose: Purpose::Drop { mime: mime.to_string() }, time });
    }

    fn finish(&mut self, conn: &XCBConnection, atoms: &Atoms, inc: Incoming, events: &mut VecDeque<Event>) {
        match inc.purpose {
            Purpose::Targets => {
                let list: Vec<Atom> = inc.data.as_chunks::<4>().0.iter().map(|c| u32::from_ne_bytes([c[0], c[1], c[2], c[3]])).collect();
                let names = atom_names(conn, &mut self.atom_names, &list);
                let mut mimes: Vec<String> = Vec::new();
                let mut map = HashMap::new();
                for (a, n) in list.iter().zip(names.iter()) {
                    if n.contains('/') && !mimes.contains(n) {
                        mimes.push(n.clone());
                        map.insert(n.clone(), *a);
                    }
                }
                if list.contains(&atoms.UTF8_STRING) && !mimes.iter().any(|m| m == "text/plain;charset=utf-8") {
                    mimes.push("text/plain;charset=utf-8".into());
                    map.insert("text/plain;charset=utf-8".into(), atoms.UTF8_STRING);
                }
                let string = u32::from(AtomEnum::STRING);
                if !mimes.iter().any(|m| m == "text/plain") {
                    if list.contains(&atoms.UTF8_STRING) {
                        mimes.push("text/plain".into());
                        map.insert("text/plain".into(), atoms.UTF8_STRING);
                    } else if list.contains(&string) || list.contains(&atoms.TEXT) {
                        mimes.push("text/plain".into());
                        map.insert("text/plain".into(), string);
                    }
                }
                self.mimes = mimes.clone();
                self.mime_atoms = map;
                events.push_back(Event::ClipboardMimes { mimes });
            }
            Purpose::Clipboard { mime, request } => {
                events.push_back(Event::ClipboardData { mime, data: inc.data, request });
            }
            Purpose::Drop { mime } => self.finished.push(DropDone { mime, data: inc.data }),
        }
    }

    /// Our conversion request was answered. Returns a finished drop transfer, if any.
    pub(super) fn on_notify(&mut self, conn: &XCBConnection, atoms: &Atoms, util: Window, e: SelectionNotifyEvent, events: &mut VecDeque<Event>) -> Option<DropDone> {
        if e.requestor != util {
            return None;
        }
        if e.selection == atoms.CLIPBOARD_MANAGER {
            self.saving = None;
            return None;
        }
        let slot = if e.selection == atoms.XdndSelection { &mut self.drop } else if e.selection == atoms.CLIPBOARD { &mut self.clip } else { return None };
        let inc = slot.take()?;
        if e.property == NONE {
            self.finish(conn, atoms, Incoming { data: Vec::new(), ..inc }, events);
        } else {
            let reply = conn.get_property(true, util, inc.property, AtomEnum::ANY, 0, u32::MAX / 4).ok().and_then(|c| c.reply().ok());
            match reply {
                Some(r) if r.type_ == atoms.INCR => {
                    // The deletion above tells the owner to start sending chunks.
                    let slot = if e.selection == atoms.XdndSelection { &mut self.drop } else { &mut self.clip };
                    *slot = Some(Incoming { incr: true, data: Vec::new(), last: Instant::now(), ..inc });
                    return None;
                }
                Some(r) => self.finish(conn, atoms, Incoming { data: r.value, ..inc }, events),
                None => self.finish(conn, atoms, Incoming { data: Vec::new(), ..inc }, events),
            }
        }
        self.start_next(conn, atoms, util);
        self.finished.pop()
    }

    /// Property changes driving INCR transfers. Returns whether the event belonged to one.
    pub(super) fn on_property(&mut self, conn: &XCBConnection, atoms: &Atoms, util: Window, e: &xproto::PropertyNotifyEvent, events: &mut VecDeque<Event>) -> bool {
        if e.window == util {
            if e.state != Property::NEW_VALUE {
                return e.atom == atoms._MACSUITE_CLIPBOARD || e.atom == atoms._MACSUITE_DROP;
            }
            let is_drop = self.drop.as_ref().is_some_and(|i| i.incr && i.property == e.atom);
            let is_clip = self.clip.as_ref().is_some_and(|i| i.incr && i.property == e.atom);
            if !is_drop && !is_clip {
                return e.atom == atoms._MACSUITE_CLIPBOARD || e.atom == atoms._MACSUITE_DROP;
            }
            let reply = conn.get_property(true, util, e.atom, AtomEnum::ANY, 0, u32::MAX / 4).ok().and_then(|c| c.reply().ok());
            let slot = if is_drop { &mut self.drop } else { &mut self.clip };
            let Some(inc) = slot.as_mut() else { return true };
            inc.last = Instant::now();
            match reply {
                Some(r) if !r.value.is_empty() => {
                    inc.data.extend_from_slice(&r.value);
                }
                _ => {
                    let inc = slot.take().expect("checked above");
                    self.finish(conn, atoms, inc, events);
                    self.start_next(conn, atoms, util);
                }
            }
            return true;
        }
        if e.state != Property::DELETE {
            return false;
        }
        let Some(i) = self.outgoing.iter().position(|o| o.requestor == e.window && o.property == e.atom) else { return false };
        let chunk = Self::chunk_size(conn);
        let o = &mut self.outgoing[i];
        o.last = Instant::now();
        let end = (o.offset + chunk).min(o.data.len());
        let _ = conn.change_property8(PropMode::REPLACE, o.requestor, o.property, o.type_, &o.data[o.offset..end]);
        if o.offset == o.data.len() {
            // The zero-length chunk just sent ends the transfer.
            self.outgoing.remove(i);
        } else {
            o.offset = end;
        }
        true
    }

    pub(super) fn take_finished(&mut self) -> Vec<DropDone> {
        std::mem::take(&mut self.finished)
    }

    /// Abandon transfers whose peer went silent; requests are answered with empty data.
    pub(super) fn check_timeouts(&mut self, events: &mut VecDeque<Event>) {
        let now = Instant::now();
        if self.clip.as_ref().is_some_and(|i| now.duration_since(i.last) > TRANSFER_TIMEOUT) {
            let inc = self.clip.take().expect("checked");
            log::warn!("x11: clipboard transfer timed out");
            match inc.purpose {
                Purpose::Clipboard { mime, request } => events.push_back(Event::ClipboardData { mime, data: Vec::new(), request }),
                Purpose::Targets | Purpose::Drop { .. } => {}
            }
        }
        if self.drop.as_ref().is_some_and(|i| now.duration_since(i.last) > TRANSFER_TIMEOUT) {
            let inc = self.drop.take().expect("checked");
            log::warn!("x11: drop transfer timed out");
            if let Purpose::Drop { mime } = inc.purpose {
                self.finished.push(DropDone { mime, data: Vec::new() });
            }
        }
        self.outgoing.retain(|o| now.duration_since(o.last) <= TRANSFER_TIMEOUT);
        if self.saving.is_some_and(|t| now.duration_since(t) > TRANSFER_TIMEOUT) {
            self.saving = None;
        }
    }

    /// Start queued requests after a timeout freed the slot.
    pub(super) fn pump(&mut self, conn: &XCBConnection, atoms: &Atoms, util: Window) {
        self.start_next(conn, atoms, util);
    }

    // ------------------------------------------------------------------ clipboard manager

    /// Ask a clipboard manager (CLIPBOARD_MANAGER owner) to take over our clipboard content.
    pub(super) fn begin_save(&mut self, conn: &XCBConnection, atoms: &Atoms, util: Window, time: u32) -> bool {
        if !self.owner || self.owned.is_empty() {
            return false;
        }
        let manager = conn.get_selection_owner(atoms.CLIPBOARD_MANAGER).ok().and_then(|c| c.reply().ok()).map(|r| r.owner).unwrap_or(NONE);
        if manager == NONE {
            return false;
        }
        let _ = conn.convert_selection(util, atoms.CLIPBOARD_MANAGER, atoms.SAVE_TARGETS, atoms._MACSUITE_SAVE, time);
        self.saving = Some(Instant::now());
        true
    }

    pub(super) fn saving(&self) -> bool {
        self.saving.is_some()
    }
}
