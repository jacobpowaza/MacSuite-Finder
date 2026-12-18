//! Quick Actions in the app (spec §7): the `ext` registry, context-menu items, `test` commands,
//! running actions and their errors.
//!
//! The registry lives here, owned by the UI thread (`STATE`). Discovery (`Registry::refresh`,
//! blocking file I/O) runs on a worker on a clone of the registry and comes back as
//! [`Msg::Refreshed`]; the app's own settings (Settings ▸ Actions items and the enable switches)
//! are applied on the UI thread, which is pure and takes microseconds. Nothing is read from disk
//! until the first context menu or the Settings ▸ Actions tab asks for a refresh.

use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock};

use platform::{Waker, WindowId};
use ui::menu::MenuItem;

use crate::browser::AppMsg;
use crate::commands::Cmd;
use crate::prefs::{CustomAction, MAX_INLINE_ACTIONS, Settings};

/// Results from Quick Action workers.
pub enum Msg {
    /// A discovery pass finished.
    Refreshed(Box<Refreshed>),
    /// `test` commands finished for the context `hash` of a menu in window `win`.
    Tested { win: WindowId, hash: u64 },
    /// An action finished running.
    Done { win: WindowId, outcome: Box<ext::RunOutcome> },
}

pub struct Refreshed {
    reg: ext::Registry,
    changed: bool,
    icons: HashMap<String, PathBuf>,
}

/// What menus and Settings read: the registry with the app's settings applied.
pub struct Snapshot {
    pub reg: ext::Registry,
    /// "Show in menu" of each Settings ▸ Actions item (`own:<i>`).
    own_inline: Vec<bool>,
    /// Icon-theme names resolved to files (on the discovery worker).
    icons: HashMap<String, PathBuf>,
    /// The other sources have been read at least once.
    pub scanned: bool,
}

struct State {
    snap: Arc<Snapshot>,
    defs: Vec<ext::CustomActionDef>,
    inline: Vec<bool>,
    switches: BTreeMap<String, bool>,
    refreshing: bool,
    again: bool,
}

static STATE: Mutex<Option<State>> = Mutex::new(None);

fn with<R>(f: impl FnOnce(&mut State) -> R) -> R {
    let mut g = STATE.lock().unwrap_or_else(|e| e.into_inner());
    let st = g.get_or_insert_with(|| State {
        snap: Arc::new(Snapshot { reg: ext::Registry::new(), own_inline: Vec::new(), icons: HashMap::new(), scanned: false }),
        defs: Vec::new(),
        inline: Vec::new(),
        switches: BTreeMap::new(),
        refreshing: false,
        again: false,
    });
    f(st)
}

/// The current registry and settings, for building a menu or the Settings list.
pub fn snapshot() -> Arc<Snapshot> {
    with(|st| st.snap.clone())
}

/// A Settings ▸ Actions item in the `ext` model (field for field).
pub fn def(a: &CustomAction) -> ext::CustomActionDef {
    ext::CustomActionDef { name: a.name.clone(), icon: a.icon.clone(), command: a.command.clone(), show_for: a.show_for.clone(), terminal: a.terminal, enabled: a.enabled }
}

/// The Settings ▸ Actions switch that covers a whole source (None for My Actions, whose items
/// each have their own).
pub fn source_key(s: &ext::Source) -> Option<String> {
    match s {
        ext::Source::Own => None,
        ext::Source::Extension(id) => Some(format!("source:ext:{id}")),
        ext::Source::Nautilus => Some("source:nautilus".into()),
        ext::Source::Thunar => Some("source:thunar".into()),
        ext::Source::Dolphin => Some("source:dolphin".into()),
    }
}

/// Apply the app's settings to a registry: own items, then each discovered action's switch
/// (off when its own switch or its source's switch is off).
fn apply(reg: &mut ext::Registry, defs: &[ext::CustomActionDef], switches: &BTreeMap<String, bool>) {
    reg.set_own(defs);
    let on = |k: &str| switches.get(k).copied().unwrap_or(true);
    let ids: Vec<(String, bool)> = reg.actions().filter(|a| a.source != ext::Source::Own).map(|a| (a.id.clone(), on(&a.id) && source_key(&a.source).is_none_or(|k| on(&k)))).collect();
    for (id, enabled) in ids {
        reg.set_enabled(&id, enabled);
    }
}

fn publish(st: &mut State, reg: ext::Registry, icons: HashMap<String, PathBuf>, scanned: bool) {
    st.snap = Arc::new(Snapshot { reg, own_inline: st.inline.clone(), icons, scanned });
}

/// Settings changed (or the app started): apply My Actions and the switches. Pure; call on the
/// UI thread.
pub fn configure(s: &Settings) {
    let defs: Vec<ext::CustomActionDef> = s.actions.iter().map(def).collect();
    let inline: Vec<bool> = s.actions.iter().map(|a| a.inline()).collect();
    with(|st| {
        if st.defs == defs && st.inline == inline && st.switches == s.quick_actions.switches && st.snap.own_inline == inline {
            return;
        }
        st.defs = defs;
        st.inline = inline;
        st.switches = s.quick_actions.switches.clone();
        let mut reg = st.snap.reg.clone();
        apply(&mut reg, &st.defs, &st.switches);
        let (icons, scanned) = (st.snap.icons.clone(), st.snap.scanned);
        publish(st, reg, icons, scanned);
    });
}

/// Re-read the discovered sources on a worker (cheap when nothing changed: a `stat` per watched
/// path). The result arrives as [`Msg::Refreshed`]; pass it to [`refreshed`].
pub fn refresh(waker: &Waker) {
    let Some(mut reg) = with(|st| {
        if st.refreshing {
            st.again = true;
            return None;
        }
        st.refreshing = true;
        Some(st.snap.reg.clone())
    }) else {
        return;
    };
    let w = waker.clone();
    let spawned = std::thread::Builder::new().name("quick-actions-scan".into()).spawn(move || {
        let changed = reg.refresh();
        let icons = if changed { themed_icons(&reg) } else { HashMap::new() };
        w.send(AppMsg::Quick(Msg::Refreshed(Box::new(Refreshed { reg, changed, icons }))));
    });
    if let Err(e) = spawned {
        log::warn!("quick actions: can’t start discovery: {e}");
        with(|st| st.refreshing = false);
    }
}

/// Install a finished discovery pass. Returns whether the actions changed (menus and Settings
/// should be rebuilt).
pub fn refreshed(r: Box<Refreshed>, waker: &Waker) -> bool {
    let Refreshed { mut reg, changed, icons } = *r;
    let (installed, again) = with(|st| {
        st.refreshing = false;
        let again = std::mem::take(&mut st.again);
        if !changed && st.snap.scanned {
            return (false, again);
        }
        // Settings may have changed while the worker ran: apply the current ones.
        apply(&mut reg, &st.defs, &st.switches);
        let icons = if changed { icons } else { st.snap.icons.clone() };
        publish(st, reg, icons, true);
        (true, again)
    });
    if again {
        refresh(waker);
    }
    installed
}

/// Icon-theme names used by discovered actions, resolved to files (worker thread).
fn themed_icons(reg: &ext::Registry) -> HashMap<String, PathBuf> {
    static THEME: OnceLock<desktop::icons::IconTheme> = OnceLock::new();
    let mut out = HashMap::new();
    for a in reg.actions() {
        if let ext::Icon::Themed(name) = &a.icon
            && !out.contains_key(name)
            && let Some(p) = THEME.get_or_init(desktop::icons::IconTheme::from_env).lookup_with_fallbacks(name, 32, 1)
        {
            out.insert(name.clone(), p);
        }
    }
    out
}

/// How terminal actions are started (detected once, on a worker).
fn launcher() -> ext::Launcher {
    static L: OnceLock<ext::Launcher> = OnceLock::new();
    L.get_or_init(|| ext::Launcher { terminal: crate::launch::terminal_command() }).clone()
}

impl Snapshot {
    /// "Show in menu" for an action (Settings ▸ Actions decides for the user's own items).
    fn inline(&self, a: &ext::Action) -> bool {
        match a.source {
            ext::Source::Own => a.id.strip_prefix("own:").and_then(|i| i.parse::<usize>().ok()).and_then(|i| self.own_inline.get(i).copied()).unwrap_or(true),
            _ => a.show_in_menu,
        }
    }

    fn item(&self, a: &ext::Action, res: Option<&gfx::Resources>) -> MenuItem<Cmd> {
        let m = MenuItem::action(a.name.clone(), Cmd::QuickAction(a.id.clone()));
        let file = match &a.icon {
            ext::Icon::None => None,
            ext::Icon::Symbol(s) => return crate::actions::static_symbol(s).map(|s| m.clone().with_symbol(s)).unwrap_or(m),
            ext::Icon::Themed(n) => self.icons.get(n).cloned(),
            ext::Icon::Image(p) => Some(p.clone()),
            ext::Icon::App(id) => crate::actions::icon_file(&format!("app:{id}")),
        };
        match file {
            Some(f) => m.with_image(crate::thumbs::request_icon(&f, res)).with_symbol("bolt"),
            None => m,
        }
    }

    /// The context-menu block for `ctx`: up to three "Show in menu" actions, then the Quick
    /// Actions submenu with the rest (nested by each action's submenu path). Empty when nothing
    /// applies. Also returns the ids shown, in order, to tell whether a rebuild changed anything.
    pub fn menu_block(&self, ctx: &ext::Context, res: Option<&gfx::Resources>) -> (Vec<MenuItem<Cmd>>, Vec<String>) {
        let actions = self.reg.actions_for(ctx);
        let mut inline = Vec::new();
        let mut tree = Tree::default();
        let mut shown = Vec::new();
        for a in actions {
            if inline.len() < MAX_INLINE_ACTIONS && self.inline(a) {
                inline.push(self.item(a, res));
                shown.push(format!("i:{}", a.id));
            } else {
                tree.insert(&a.submenu, self.item(a, res));
                shown.push(format!("s:{}", a.id));
            }
        }
        if !tree.0.is_empty() {
            inline.push(MenuItem::Submenu { title: "Quick Actions".into(), symbol: None, enabled: true, items: tree.into_items() });
        }
        (inline, shown)
    }
}

/// Submenus in order of first appearance, actions and folders interleaved as listed.
#[derive(Default)]
struct Tree(Vec<Node>);

enum Node {
    Item(MenuItem<Cmd>),
    Sub(String, Tree),
}

impl Tree {
    fn insert(&mut self, path: &[String], item: MenuItem<Cmd>) {
        match path.split_first() {
            None => self.0.push(Node::Item(item)),
            Some((first, rest)) => {
                let i = match self.0.iter().position(|n| matches!(n, Node::Sub(t, _) if t == first)) {
                    Some(i) => i,
                    None => {
                        self.0.push(Node::Sub(first.clone(), Tree::default()));
                        self.0.len() - 1
                    }
                };
                if let Node::Sub(_, t) = &mut self.0[i] {
                    t.insert(rest, item);
                }
            }
        }
    }

    fn into_items(self) -> Vec<MenuItem<Cmd>> {
        self.0
            .into_iter()
            .map(|n| match n {
                Node::Item(m) => m,
                Node::Sub(title, t) => MenuItem::Submenu { title, symbol: Some("folder"), enabled: true, items: t.into_items() },
            })
            .collect()
    }
}

/// A context menu that has (or may get) Quick Actions, kept by its window so the menu can be
/// rebuilt when discovery or `test` commands finish while it is open, and so a chosen action
/// runs for the selection the menu was opened on.
pub struct QuickMenu {
    pub ctx: ext::Context,
    /// Identifies this menu among the app's open popups (`MenuPopup::tag`).
    pub token: u64,
    /// The menu without the Quick Actions block, and where the block goes.
    base: Vec<MenuItem<Cmd>>,
    at: usize,
    /// The action ids the shown menu has (see [`Snapshot::menu_block`]).
    pub shown: Vec<String>,
    /// Not yet claimed by a popup (set when built, taken when the popup opens).
    pub fresh: bool,
    /// Where the popup was opened, to open it again with more rows.
    pub placement: Option<(gfx::Rect, platform::Gravity, f32)>,
}

impl QuickMenu {
    /// Build `base` with the Quick Actions block inserted at `at` (clamped).
    pub fn new(ctx: ext::Context, base: Vec<MenuItem<Cmd>>, at: usize, res: Option<&gfx::Resources>) -> (QuickMenu, Vec<MenuItem<Cmd>>) {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        let at = at.min(base.len());
        let mut q = QuickMenu { ctx, token: NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed), base, at, shown: Vec::new(), fresh: true, placement: None };
        let items = q.rebuild(res);
        (q, items)
    }

    /// The full menu from the current snapshot; updates `shown`.
    pub fn rebuild(&mut self, res: Option<&gfx::Resources>) -> Vec<MenuItem<Cmd>> {
        let (block, shown) = snapshot().menu_block(&self.ctx, res);
        self.shown = shown;
        let mut items = self.base.clone();
        if !block.is_empty() {
            let mut ins = Vec::with_capacity(block.len() + 2);
            if self.at > 0 && !matches!(items.get(self.at - 1), Some(MenuItem::Separator)) {
                ins.push(MenuItem::Separator);
            }
            ins.extend(block);
            if self.at < items.len() && !matches!(items.get(self.at), Some(MenuItem::Separator)) {
                ins.push(MenuItem::Separator);
            }
            items.splice(self.at..self.at, ins);
        }
        items
    }

    /// Whether the current snapshot would show different actions.
    pub fn changed(&self) -> bool {
        snapshot().menu_block(&self.ctx, None).1 != self.shown
    }
}

/// Start the `test` commands that decide whether actions show for `ctx` (worker; ≤150 ms).
/// [`Msg::Tested`] arrives when they finish. Returns false when none is pending.
pub fn run_tests(ctx: &ext::Context, win: WindowId, waker: &Waker) -> bool {
    let snap = snapshot();
    let hash = ctx.selection_hash();
    let w = waker.clone();
    snap.reg.run_tests(ctx, move |_| w.send(AppMsg::Quick(Msg::Tested { win, hash })))
}

/// Run action `id` for `ctx`. The outcome arrives as [`Msg::Done`]. Returns false when the
/// action no longer exists or is switched off.
pub fn run(id: &str, ctx: ext::Context, win: WindowId, waker: &Waker) -> bool {
    let snap = snapshot();
    let Some(a) = snap.reg.action(id).filter(|a| snap.reg.is_enabled(a)).cloned() else { return false };
    let w = waker.clone();
    // The terminal launcher is detected on first use, so start from a worker.
    let spawned = std::thread::Builder::new().name("quick-action-start".into()).spawn(move || {
        let w2 = w.clone();
        ext::run(&a, &ctx, &launcher(), move |o| w2.send(AppMsg::Quick(Msg::Done { win, outcome: Box::new(o) })));
    });
    if let Err(e) = spawned {
        log::warn!("quick actions: can’t start “{id}”: {e}");
        return false;
    }
    true
}

/// The sheet for a failed action: "The action “x” couldn’t be completed." with the first lines
/// of its error output under Show Details. None on success or when it was stopped.
pub fn failure_alert<K: Clone>(kind: K, o: &ext::RunOutcome) -> Option<crate::alert::Alert<K>> {
    let err = o.error()?;
    let mut detail = err.detail;
    if o.stderr_truncated {
        detail.push_str("\n…");
    }
    Some(crate::alert::Alert::new(kind, err.message, "").details(detail).caution())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("finder-quick-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn registry(root: &Path) -> ext::Registry {
        let dirs = ext::XdgDirs { data_home: root.join("data"), config_home: root.join("config"), data_dirs: Vec::new() };
        ext::Registry::with_dirs(dirs, Vec::new())
    }

    fn titles(items: &[MenuItem<Cmd>]) -> Vec<String> {
        items
            .iter()
            .map(|m| match m {
                MenuItem::Action { title, .. } => title.clone(),
                MenuItem::Submenu { title, items, .. } => format!("{title}▸[{}]", titles(items).join(",")),
                _ => "-".into(),
            })
            .collect()
    }

    #[test]
    fn menu_block_inline_submenu_and_switches() {
        let root = tmp("menu");
        let scripts = root.join("data/nautilus/scripts");
        std::fs::create_dir_all(scripts.join("Tools")).unwrap();
        for p in [scripts.join("Hello"), scripts.join("Tools/Deep")] {
            std::fs::write(&p, "#!/bin/sh\n").unwrap();
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let mut reg = registry(&root);
        assert!(reg.refresh());
        let mut s = Settings::default();
        for (i, name) in ["A", "B", "C", "D"].iter().enumerate() {
            s.actions.push(CustomAction { name: name.to_string(), command: "true".into(), show_for: "all".into(), show_in_menu: Some(i != 1), ..Default::default() });
        }
        let defs: Vec<_> = s.actions.iter().map(def).collect();
        apply(&mut reg, &defs, &s.quick_actions.switches);
        let snap = Snapshot { reg, own_inline: s.actions.iter().map(|a| a.inline()).collect(), icons: HashMap::new(), scanned: true };
        let ctx = ext::Context::selection(&root, vec![ext::Item::new(root.join("f.txt"), false, "text/plain")]);
        let (items, shown) = snap.menu_block(&ctx, None);
        // A, C, D are inline (B isn't "Show in menu"); at most three inline.
        assert_eq!(titles(&items), ["A", "C", "D", "Quick Actions▸[B,Hello,Tools▸[Deep]]"]);
        assert_eq!(shown.len(), 6);
        // Switching off the Nautilus source hides its scripts.
        s.quick_actions.set("source:nautilus", false);
        let mut reg = snap.reg.clone();
        apply(&mut reg, &defs, &s.quick_actions.switches);
        let snap = Snapshot { reg, ..snap };
        assert_eq!(titles(&snap.menu_block(&ctx, None).0), ["A", "C", "D", "Quick Actions▸[B]"]);
        // One item off.
        s.quick_actions.set("source:nautilus", true);
        s.quick_actions.set("nautilus:Tools/Deep", false);
        let mut reg = snap.reg.clone();
        apply(&mut reg, &defs, &s.quick_actions.switches);
        let snap = Snapshot { reg, ..snap };
        assert_eq!(titles(&snap.menu_block(&ctx, None).0), ["A", "C", "D", "Quick Actions▸[B,Hello]"]);
        std::fs::remove_dir_all(&root).unwrap();
    }

    /// File names with spaces, quotes and `$(…)` reach the command as data, never as code.
    #[test]
    fn hostile_names_are_passed_as_data() {
        let root = tmp("names");
        let name = "it's a \"$(touch pwned)\" `x`.txt";
        let f = root.join(name);
        std::fs::write(&f, "x").unwrap();
        let a = CustomAction { name: "Mark".into(), command: "cp %f \"%f.marker\"".into(), show_for: "files".into(), ..Default::default() };
        let act = ext::from_custom(0, &def(&a)).unwrap();
        let ctx = ext::Context::selection(&root, vec![ext::Item::new(f.clone(), false, "text/plain")]);
        let (tx, rx) = std::sync::mpsc::channel();
        ext::run(&act, &ctx, &ext::Launcher::default(), move |o| tx.send(o).unwrap());
        let o = rx.recv_timeout(std::time::Duration::from_secs(10)).unwrap();
        assert!(o.success(), "{o:?}");
        assert!(root.join(format!("{name}.marker")).exists());
        assert!(!root.join("pwned").exists());
        // A failing command gives the sheet with its stderr under Show Details.
        let bad = CustomAction { name: "Bad".into(), command: "echo nope >&2; exit 3".into(), ..Default::default() };
        let act = ext::from_custom(1, &def(&bad)).unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        ext::run(&act, &ctx, &ext::Launcher::default(), move |o| tx.send(o).unwrap());
        let o = rx.recv_timeout(std::time::Duration::from_secs(10)).unwrap();
        let al = failure_alert((), &o).unwrap();
        assert_eq!(al.title, "The action “Bad” couldn’t be completed.");
        assert_eq!(al.details.as_deref(), Some("nope"));
        std::fs::remove_dir_all(&root).unwrap();
    }
}
