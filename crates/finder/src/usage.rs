//! File ▸ Show Disk Usage (DESIGN-POWER-FEATURES §4 "Disk usage"): a utility window titled
//! "<Folder> — Disk Usage" with an interactive sunburst on the left and the largest items of the
//! focused folder on the right.
//!
//! **Data.** `fsx::scan_tree` walks the folder on one idle-priority worker and streams compact
//! snapshots (every 250 ms, and a last one). The window owns the scan: closing it cancels the
//! walk. A zoomed-in folder gets a detailed copy from `ScanHandle::subtree` on a short-lived
//! thread, so its small items aren't lost to the snapshot's root-relative merging. After the
//! last snapshot nothing runs, and nothing redraws unless something animates.
//!
//! **Geometry.** Every node has an absolute angular extent `x0..x1` (fractions of the scanned
//! folder) and a depth. The sunburst is a viewport onto that partition: `vx0..vx1` spans the
//! full circle and `vd` is the depth shown as the centre disc. The viewport is animated with a
//! critically damped spring (0.35 / 1.0), so zooming interpolates angle and radius from the
//! current geometry and can be reversed mid-flight. Each node's extent and thickness are
//! animated too, so rings grow in as snapshots arrive. Reduced motion: zooming cross-fades.
//!
//! **Colours.** Each child of the focused folder takes a hue from the tag palette; deeper
//! levels are lighter steps of it; files are desaturated; Smaller Items, mount points and
//! unreadable folders are neutral. Colours spring too, so a zoom recolours smoothly.

use std::f32::consts::TAU;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use ahash::AHashMap;
use fsx::{ScanHandle, UsageKind, UsageNode, UsageSnapshot};
use gfx::{Color, FontSpec, Point, Rect, Size, TextOpts, Truncate, pt, rect};
use platform::{Key, Waker, WindowId};
use ui::anim::Motion;
use ui::menu::MenuItem;
use ui::{Id, Scroller, Sense, Ui};

use crate::browser::AppMsg;
use crate::commands::Cmd;
use crate::model::{display_name, format_size};

/// Rings drawn outside the centre disc.
const RINGS: f32 = 5.0;
/// Items smaller than this fraction of their folder merge into "Smaller Items" (spec).
const MERGE_FRACTION: f64 = 0.01;
/// Mount points have no size (they are never scanned); they are drawn as tiles of this
/// fraction of their folder.
const MOUNT_FRACTION: f64 = 0.012;
const BAR_H: f32 = 52.0;
const FOOTER_H: f32 = 30.0;
const LIST_W: f32 = 292.0;
const ROW_H: f32 = 40.0;
/// Background hairline between neighbouring segments.
const GAP: f32 = 1.0;

pub fn window_size() -> (u32, u32) {
    (880, 560)
}

/// One node of the display tree, flattened in pre-order.
struct Node {
    key: Arc<str>,
    /// Path relative to the scanned folder ("" for the folder itself).
    rel: PathBuf,
    name: String,
    kind: UsageKind,
    size: u64,
    /// Items merged into a Smaller Items node.
    items: u64,
    x0: f64,
    x1: f64,
    depth: u32,
    parent: Option<usize>,
    kids: Vec<usize>,
}

/// What the window asks the app to do after a frame.
pub enum UsageOut {
    /// Show a context menu for the item at this absolute path.
    Menu(Vec<MenuItem<Cmd>>, Rect),
}

/// Per-frame values of a node (after its animations stepped).
#[derive(Clone, Copy)]
struct Frame {
    x0: f32,
    x1: f32,
    grow: f32,
    color: Color,
}

/// A segment as drawn this frame (for hit testing).
struct Seg {
    node: usize,
    r0: f32,
    r1: f32,
    a0: f32,
    a1: f32,
}

pub struct DiskUsage {
    pub win: WindowId,
    /// The browser window that opened it (prompts of trash jobs show there).
    pub owner: Option<WindowId>,
    pub root: PathBuf,
    pub title: String,
    waker: Waker,
    handle: Option<Arc<ScanHandle>>,
    base: Option<Arc<UsageNode>>,
    /// Snapshot counter, to tell stale details.
    seq: u64,
    /// Detailed subtrees of zoomed folders (relative path → node, snapshot seq).
    details: AHashMap<PathBuf, (UsageNode, u64)>,
    detail_inflight: bool,
    folders: u64,
    files: u64,
    unreadable: u64,
    error: Option<String>,
    pub done: bool,
    nodes: Vec<Node>,
    index: AHashMap<Arc<str>, usize>,
    /// The folder in the centre (relative path).
    focus: PathBuf,
    /// Viewport before the last zoom, for the reduced-motion cross-fade.
    fade_from: Option<(f32, f32, f32)>,
    fade_seq: u64,
    hover: Option<Arc<str>>,
    selected: Option<Arc<str>>,
    /// Items moved to the Trash from this window (relative paths).
    removed: Vec<PathBuf>,
    /// Folders and files inside the removed items (subtracted from the scan's counts).
    pruned: (u64, u64),
    /// Trash jobs started here: (job, relative path).
    pub pending: Vec<(fsx::JobId, PathBuf)>,
    list_scroll: Scroller,
    /// The item a context menu was opened for (absolute path).
    pub menu_target: Option<PathBuf>,
    pub out: Vec<UsageOut>,
    pub close: bool,
}

impl DiskUsage {
    pub fn new(win: WindowId, owner: Option<WindowId>, root: PathBuf, waker: Waker) -> DiskUsage {
        let title = format!("{} — Disk Usage", display_name(&root));
        DiskUsage {
            win,
            owner,
            root,
            title,
            waker,
            handle: None,
            base: None,
            seq: 0,
            details: AHashMap::new(),
            detail_inflight: false,
            folders: 0,
            files: 0,
            unreadable: 0,
            error: None,
            done: false,
            nodes: Vec::new(),
            index: AHashMap::new(),
            focus: PathBuf::new(),
            fade_from: None,
            fade_seq: 0,
            hover: None,
            selected: None,
            removed: Vec::new(),
            pruned: (0, 0),
            pending: Vec::new(),
            list_scroll: Scroller::new(),
            menu_target: None,
            out: Vec::new(),
            close: false,
        }
    }

    /// Start scanning (idle priority, never crossing file systems).
    pub fn start(&mut self) {
        let waker = self.waker.clone();
        let win = self.win;
        let handle = fsx::scan_tree(self.root.clone(), fsx::ScanOptions::default(), move |snap| waker.send(AppMsg::Usage { win, snap }));
        self.handle = Some(Arc::new(handle));
    }

    /// Stop the walk (window closing).
    pub fn cancel(&mut self) {
        if let Some(h) = self.handle.take() {
            h.cancel();
        }
    }

    /// A snapshot from the scan.
    pub fn deliver(&mut self, s: UsageSnapshot) {
        self.seq += 1;
        self.folders = s.folders;
        self.files = s.files;
        self.unreadable = s.unreadable;
        self.done = s.done;
        if s.root.kind == UsageKind::Unreadable || s.done && s.root.size == 0 && s.root.children.is_empty() {
            self.error = s.first_error.as_ref().map(|e| e.message.clone());
        }
        self.base = Some(s.root);
        self.rebuild();
        self.request_detail();
    }

    /// A detailed subtree arrived.
    pub fn deliver_detail(&mut self, rel: PathBuf, node: Option<UsageNode>, seq: u64) {
        self.detail_inflight = false;
        if let Some(n) = node {
            self.details.insert(rel, (n, seq));
            self.rebuild();
        }
        self.request_detail();
    }

    /// Ask for a fresh detailed copy of the focused folder when the one we have is stale.
    fn request_detail(&mut self) {
        if self.detail_inflight || self.focus.as_os_str().is_empty() {
            return;
        }
        if self.details.get(&self.focus).is_some_and(|(_, s)| *s == self.seq) {
            return;
        }
        let Some(h) = self.handle.clone() else { return };
        self.detail_inflight = true;
        let (rel, seq, waker, win) = (self.focus.clone(), self.seq, self.waker.clone(), self.win);
        let spawned = std::thread::Builder::new()
            .name("disk-usage-detail".into())
            .spawn(move || {
                let node = h.subtree(&rel, 0.001, RINGS as usize + 1);
                waker.send(AppMsg::UsageDetail { win, rel, node, seq });
            });
        if spawned.is_err() {
            self.detail_inflight = false;
        }
    }

    /// Rebuild the display tree from the snapshot, the details and the removed items.
    fn rebuild(&mut self) {
        self.nodes.clear();
        self.index.clear();
        let Some(base) = self.base.clone() else { return };
        let mut root: UsageNode = (*base).clone();
        let mut details: AHashMap<PathBuf, UsageNode> = self.details.iter().map(|(k, (n, _))| (k.clone(), n.clone())).collect();
        self.pruned = (0, 0);
        for r in &self.removed {
            if let Some(gone) = prune(&mut root, r) {
                self.pruned.0 += folder_count(&gone);
                self.pruned.1 += gone.files;
            }
            for (k, d) in details.iter_mut() {
                if let Ok(inner) = r.strip_prefix(k)
                    && !inner.as_os_str().is_empty()
                {
                    let _ = prune(d, inner);
                }
            }
        }
        build(&mut self.nodes, &root, PathBuf::new(), display_name(&self.root), 0, 0.0, 1.0, None, &details);
        for (i, n) in self.nodes.iter().enumerate() {
            self.index.insert(n.key.clone(), i);
        }
        // The focus moves up if its folder went away.
        while !self.focus.as_os_str().is_empty() && !self.index.contains_key(key_of(&self.focus).as_ref()) {
            self.focus = self.focus.parent().map(Path::to_path_buf).unwrap_or_default();
        }
    }

    fn focus_index(&self) -> usize {
        self.index.get(key_of(&self.focus).as_ref()).copied().unwrap_or(0)
    }

    fn zoom_to(&mut self, rel: PathBuf, view: (f32, f32, f32)) {
        if rel == self.focus {
            return;
        }
        self.focus = rel;
        self.selected = None;
        self.list_scroll = Scroller::new();
        self.fade_from = Some(view);
        self.fade_seq += 1;
        self.request_detail();
    }

    /// Path of a node (absolute).
    fn abs(&self, i: usize) -> PathBuf {
        self.root.join(&self.nodes[i].rel)
    }

    /// A trash job of ours finished: drop what is gone from the chart.
    pub fn job_finished(&mut self, job: fsx::JobId) -> bool {
        let Some(pos) = self.pending.iter().position(|(j, _)| *j == job) else { return false };
        let (_, rel) = self.pending.remove(pos);
        if std::fs::symlink_metadata(self.root.join(&rel)).is_err() && !self.removed.contains(&rel) {
            self.removed.push(rel);
            self.rebuild();
        }
        true
    }

    /// Items put back from the Trash (Undo) show up again.
    pub fn recheck_removed(&mut self) -> bool {
        let before = self.removed.len();
        let root = self.root.clone();
        self.removed.retain(|r| std::fs::symlink_metadata(root.join(r)).is_err());
        if self.removed.len() != before {
            self.rebuild();
            return true;
        }
        false
    }

    /// The selected list row, as an absolute path (Ctrl+Backspace).
    fn selected_abs(&self) -> Option<PathBuf> {
        let i = *self.index.get(self.selected.as_ref()?)?;
        trashable(&self.nodes[i]).then(|| self.abs(i))
    }

    pub fn ui(&mut self, ui: &mut Ui, focused: bool) -> Option<Cmd> {
        let mut cmd = None;
        let t = ui.theme.clone();
        let win = crate::widgets::utility_frame(ui, &self.title, focused, BAR_H);
        let (w, h) = (win.w, win.h);
        let reduced = crate::motion::reduced();
        let motion: Motion = crate::motion::panel();

        // Viewport target: the focused folder fills the circle.
        let fi = self.focus_index();
        let (tx0, tx1, td) = self.nodes.get(fi).map(|n| (n.x0 as f32, n.x1 as f32, n.depth as f32)).unwrap_or((0.0, 1.0, 0.0));
        let (mut vx0, mut vx1, mut vd) = (ui.anim(Id::new("du-vx0"), tx0, motion), ui.anim(Id::new("du-vx1"), tx1, motion), ui.anim(Id::new("du-vd"), td, motion));
        let mut fade = 1.0;
        if reduced {
            // Cross-fade between the old and the new view instead of moving.
            for (id, v) in [("du-vx0", tx0), ("du-vx1", tx1), ("du-vd", td)] {
                ui.anim_snap(Id::new(id), v);
            }
            (vx0, vx1, vd) = (tx0, tx1, td);
            if self.fade_from.is_some() {
                fade = ui.anim_from(Id::new(("du-fade", self.fade_seq)), 0.0, 1.0, crate::motion::fade());
                if fade >= 1.0 {
                    self.fade_from = None;
                }
            }
        } else {
            self.fade_from = None;
        }

        // Keys.
        let mut zoom_out = false;
        for k in ui.input.keys.clone() {
            use crate::{commands::Cmd as C, keymap};
            match k.key {
                _ if keymap::matches(&k, &C::CloseTab) => self.close = true,
                Key::Escape => zoom_out = true,
                _ if keymap::matches(&k, &C::Enclosing) => zoom_out = true,
                _ if keymap::matches(&k, &C::MoveToTrash) => {
                    if let Some(p) = self.selected_abs() {
                        self.menu_target = Some(p);
                        cmd = Some(Cmd::UsageTrash);
                    }
                }
                _ => {}
            }
        }

        // Layout.
        let list = Rect::from_ltrb(w - LIST_W, BAR_H, w, h);
        let chart = Rect::from_ltrb(0.0, BAR_H, w - LIST_W, h - FOOTER_H);
        let radius = ((chart.w.min(chart.h) * 0.5) - 18.0).max(60.0);
        let c = pt(chart.center().x, chart.center().y);
        let rc = radius * 0.27;
        let th = (radius - rc) / RINGS;

        // Step every node's animations (all of them, every frame: unseen animations are dropped).
        let frames = self.step_nodes(ui, motion, fi, t.is_dark(), &t);

        // Pointer over the chart: which segment, or the centre?
        let chart_resp = ui.interact(Id::new("du-chart"), rect(c.x - radius, c.y - radius, radius * 2.0, radius * 2.0), Sense::CLICK);
        let segs = self.segments(&frames, (vx0, vx1, vd), c, rc, th, radius);
        let p = ui.pointer();
        let (dx, dy) = (p.x - c.x, p.y - c.y);
        let pr = (dx * dx + dy * dy).sqrt();
        let mut pa = dx.atan2(-dy);
        if pa < 0.0 {
            pa += TAU;
        }
        let over_centre = chart_resp.hovered && pr < rc;
        let chart_hover = if chart_resp.hovered && !over_centre { segs.iter().find(|s| pr >= s.r0 && pr <= s.r1 && pa >= s.a0 && pa <= s.a1).map(|s| s.node) } else { None };

        // The list (rows interact before the chart is drawn, so hover works both ways).
        let (list_hover, list_zoom) = self.list_ui(ui, list, fi, &frames, chart_hover);

        let hover = chart_hover.or(list_hover);
        self.hover = hover.map(|i| self.nodes[i].key.clone());

        // Draw the chart.
        if let Some((fx0, fx1, fd)) = self.fade_from.filter(|_| fade < 1.0) {
            ui.push_opacity(1.0 - fade);
            let old = self.segments(&frames, (fx0, fx1, fd), c, rc, th, radius);
            self.draw_segments(ui, &old, &frames, None);
            ui.pop_opacity();
            ui.push_opacity(fade);
            self.draw_segments(ui, &segs, &frames, hover);
            ui.pop_opacity();
        } else {
            self.draw_segments(ui, &segs, &frames, hover);
        }
        let zoomable = fi != 0;
        if (over_centre && zoomable) || chart_hover.is_some_and(|i| self.nodes[i].kind == UsageKind::Folder && !self.nodes[i].kids.is_empty()) {
            ui.set_cursor(platform::CursorIcon::Pointer);
        }
        self.centre(ui, c, rc, fi, over_centre && zoomable, chart_resp.held && over_centre);
        self.footer(ui, rect(chart.x + 16.0, chart.bottom(), chart.w - 32.0, FOOTER_H), hover, fi);
        // Separator between chart and list.
        ui.fill(rect(list.x, list.y, 0.5, list.h), 0.0, t.separator);

        // Clicks: a folder zooms in, a file zooms to its folder, the centre zooms out.
        let view = (vx0, vx1, vd);
        if chart_resp.clicked {
            if over_centre {
                zoom_out = true;
            } else if let Some(i) = chart_hover {
                let n = &self.nodes[i];
                let target = match n.kind {
                    UsageKind::Folder if !n.kids.is_empty() => Some(n.rel.clone()),
                    _ => n.parent.map(|p| self.nodes[p].rel.clone()),
                };
                if let Some(rel) = target {
                    self.zoom_to(rel, view);
                }
            }
        }
        if let Some(rel) = list_zoom {
            self.zoom_to(rel, view);
        }
        if zoom_out && fi != 0 {
            let up = self.focus.parent().map(Path::to_path_buf).unwrap_or_default();
            self.zoom_to(up, view);
        }
        if self.fade_from.is_some() || !self.done {
            ui.redraw_in(if self.fade_from.is_some() { 0.0 } else { 0.5 });
        }
        cmd
    }

    /// Step the animations of every node: extent, thickness and colour.
    fn step_nodes(&self, ui: &mut Ui, motion: Motion, fi: usize, dark: bool, t: &ui::theme::Theme) -> Vec<Frame> {
        let palette = {
            let c = t.tag_colors();
            [c[4], c[5], c[0], c[1], c[2], c[3]]
        };
        let neutral = if dark { Color::gray(0.42, 1.0) } else { Color::gray(0.74, 1.0) };
        let focus_depth = self.nodes.get(fi).map(|n| n.depth).unwrap_or(0);
        let mut out = Vec::with_capacity(self.nodes.len());
        for (i, n) in self.nodes.iter().enumerate() {
            let key = &*n.key;
            let x0 = ui.anim_from(Id::new((key, 0u8)), n.x0 as f32, n.x0 as f32, motion);
            let x1 = ui.anim_from(Id::new((key, 1u8)), n.x0 as f32, n.x1 as f32, motion);
            let grow = ui.anim_from(Id::new((key, 2u8)), 0.0, 1.0, motion);
            // Hue: the branch under the focused folder (or under the scanned folder for
            // segments outside the focus), lighter with depth.
            let (branch, level) = self.branch(i, fi, focus_depth);
            let target = match n.kind {
                UsageKind::SmallerItems | UsageKind::Unreadable => neutral,
                UsageKind::MountPoint => neutral.lerp(if dark { Color::WHITE } else { Color::BLACK }, 0.12),
                _ => {
                    let base = palette[branch % palette.len()];
                    let mut col = base.lerp(Color::WHITE, (level as f32 * if dark { 0.13 } else { 0.17 }).min(0.62));
                    if n.kind == UsageKind::File {
                        let l = col.luminance();
                        col = col.lerp(Color::gray(l, 1.0), 0.55);
                    }
                    col
                }
            };
            let r = ui.anim(Id::new((key, 3u8)), target.r, motion);
            let g = ui.anim(Id::new((key, 4u8)), target.g, motion);
            let b = ui.anim(Id::new((key, 5u8)), target.b, motion);
            out.push(Frame { x0, x1, grow, color: Color::rgba(r, g, b, 1.0) });
        }
        out
    }

    /// (branch index, lightness step) of node `i` for colouring.
    fn branch(&self, i: usize, fi: usize, focus_depth: u32) -> (usize, u32) {
        let n = &self.nodes[i];
        // Walk up to the child of the focused folder (or of the root).
        let mut cur = i;
        while let Some(p) = self.nodes[cur].parent {
            if p == fi {
                let idx = self.nodes[p].kids.iter().position(|&k| k == cur).unwrap_or(0);
                return (idx, n.depth.saturating_sub(focus_depth + 1));
            }
            if self.nodes[p].parent.is_none() {
                let idx = self.nodes[p].kids.iter().position(|&k| k == cur).unwrap_or(0);
                return (idx, n.depth.saturating_sub(1));
            }
            cur = p;
        }
        (0, 0)
    }

    /// Segment geometry for a viewport.
    fn segments(&self, frames: &[Frame], (vx0, vx1, vd): (f32, f32, f32), c: Point, rc: f32, th: f32, radius: f32) -> Vec<Seg> {
        let _ = c;
        let span = (vx1 - vx0).max(1e-6);
        let boundary = |u: f32| if u >= 0.0 { rc + u * th } else { rc * (1.0 + u).max(0.0) };
        let mut v = Vec::new();
        for (i, n) in self.nodes.iter().enumerate().skip(1) {
            let f = frames[i];
            let a0 = ((f.x0 - vx0) / span).clamp(0.0, 1.0) * TAU;
            let a1 = ((f.x1 - vx0) / span).clamp(0.0, 1.0) * TAU;
            let mut a1 = a1;
            // Mount points are tiles of at least a few pixels.
            if n.kind == UsageKind::MountPoint && a1 > a0 {
                a1 = a1.max(a0 + 0.02);
            }
            if a1 - a0 < 0.0015 {
                continue;
            }
            let u = n.depth as f32 - vd - 1.0;
            let r0 = boundary(u);
            let r1 = boundary(u + f.grow);
            // Folders at or above the focus sit under the centre disc.
            if r1 - r0 < 0.5 || r0 >= radius - 0.5 || r1 <= rc + 0.5 {
                continue;
            }
            // Slivers narrower than a few pixels would be all gap (a hairline): leave them out.
            if n.kind != UsageKind::MountPoint && (a1 - a0) * r1.min(radius) < 3.0 {
                continue;
            }
            v.push(Seg { node: i, r0, r1: r1.min(radius), a0, a1 });
        }
        v
    }

    fn draw_segments(&self, ui: &mut Ui, segs: &[Seg], frames: &[Frame], hover: Option<usize>) {
        let t = ui.theme.clone();
        let c = self.chart_centre(ui);
        for s in segs {
            let mut col = frames[s.node].color;
            if Some(s.node) == hover {
                col = col.lerp(Color::WHITE, if t.is_dark() { 0.32 } else { 0.38 });
            }
            ui.ring(c, s.r0, s.r1, s.a0, s.a1, GAP, col);
        }
    }

    fn chart_centre(&self, ui: &Ui) -> Point {
        let (w, h) = (ui.size.w, ui.size.h);
        let chart = Rect::from_ltrb(0.0, BAR_H, w - LIST_W, h - FOOTER_H);
        chart.center()
    }

    /// The centre disc: the focused folder's name and total. A click zooms out.
    fn centre(&self, ui: &mut Ui, c: Point, rc: f32, fi: usize, hot: bool, pressed: bool) {
        let t = ui.theme.clone();
        let dark = t.is_dark();
        let mut fill = if dark { Color::gray(0.20, 1.0) } else { Color::gray(0.96, 1.0) };
        if hot {
            fill = fill.lerp(if dark { Color::WHITE } else { Color::BLACK }, if pressed { 0.12 } else { 0.06 });
        }
        ui.ring(c, 0.0, rc - GAP, 0.0, TAU, 0.0, fill);
        let Some(n) = self.nodes.get(fi) else {
            let l = ui.layout(if self.done { "Empty" } else { "Scanning…" }, FontSpec::regular(12.0), TextOpts::single_line(rc * 1.7, Truncate::End));
            ui.text(&l, pt(c.x - l.width * 0.5, c.y - l.height * 0.5), t.secondary);
            return;
        };
        let name = ui.layout(&n.name, FontSpec::semibold(13.0), TextOpts { max_width: Some(rc * 1.6), max_lines: 2, truncate: Truncate::Middle, align: gfx::Align::Center });
        let size = ui.layout(&format_size(n.size), FontSpec::regular(12.0), TextOpts::single_line(rc * 1.7, Truncate::End));
        let total = name.height + 2.0 + size.height;
        let mut y = c.y - total * 0.5;
        if fi != 0 {
            // Zooming out is a click on the centre.
            crate::chrome::symbol(ui, "chevron.up", pt(c.x, y - 9.0), 9.0, if hot { t.secondary } else { t.tertiary });
            y += 3.0;
        }
        ui.text(&name, pt(c.x - name.width * 0.5, y), t.label);
        ui.text(&size, pt(c.x - size.width * 0.5, y + name.height + 2.0), t.secondary);
    }

    /// The line under the chart: the hovered item, else the scan's progress.
    fn footer(&self, ui: &mut Ui, r: Rect, hover: Option<usize>, fi: usize) {
        let t = ui.theme.clone();
        let text = match hover {
            Some(i) => {
                let n = &self.nodes[i];
                let total = self.nodes.get(fi).map(|f| f.size).unwrap_or(0).max(1);
                let pct = n.size as f64 * 100.0 / total as f64;
                let pct = if pct < 1.0 { "< 1".to_string() } else { format!("{pct:.0}") };
                match n.kind {
                    UsageKind::SmallerItems => format!("Smaller Items — {} items, {} ({pct}%)", n.items, format_size(n.size)),
                    UsageKind::MountPoint => format!("{} — another volume, not included", n.name),
                    UsageKind::Unreadable => format!("{} — can’t be read", n.name),
                    _ => format!("{} — {} ({pct}%)", n.name, format_size(n.size)),
                }
            }
            None => self.status(),
        };
        let l = ui.layout(&text, FontSpec::regular(11.0), TextOpts::single_line(r.w, Truncate::Middle));
        ui.text(&l, pt(r.center().x - l.width * 0.5, r.y + (r.h - l.height) * 0.5 - 4.0), t.secondary);
    }

    fn status(&self) -> String {
        let (folders, files) = (self.folders.saturating_sub(self.pruned.0), self.files.saturating_sub(self.pruned.1));
        let plural = |n: u64, one: &str, many: &str| format!("{} {}", crate::fmt::grouped(n), if n == 1 { one } else { many });
        let counts = format!("{}, {}", plural(folders, "folder", "folders"), plural(files, "file", "files"));
        if let Some(e) = &self.error {
            return e.clone();
        }
        let unreadable = if self.unreadable > 0 { format!(", {} couldn’t be read", crate::fmt::grouped(self.unreadable)) } else { String::new() };
        if self.done {
            let size = self.nodes.first().map(|n| format_size(n.size)).unwrap_or_default();
            format!("{size} on disk · {counts}{unreadable}")
        } else {
            format!("Scanning… {counts}")
        }
    }

    /// The largest items of the focused folder. Returns the hovered row's node.
    fn list_ui(&mut self, ui: &mut Ui, area: Rect, fi: usize, frames: &[Frame], chart_hover: Option<usize>) -> (Option<usize>, Option<PathBuf>) {
        let t = ui.theme.clone();
        let Some(focus) = self.nodes.get(fi) else { return (None, None) };
        let rows: Vec<usize> = focus.kids.clone();
        let total = focus.size.max(1);
        let head = rect(area.x + 16.0, area.y + 4.0, area.w - 32.0, 22.0);
        let hl = ui.layout("Largest Items", FontSpec::semibold(11.0), TextOpts::single_line(head.w, Truncate::End));
        ui.text(&hl, pt(head.x, head.y + (head.h - hl.height) * 0.5), t.secondary);
        let body = Rect::from_ltrb(area.x, head.bottom() + 4.0, area.right(), area.bottom() - 8.0);
        let sid = Id::new(("du-list", fi));
        self.list_scroll.update(ui, sid, body, Size::new(body.w, rows.len() as f32 * ROW_H + 8.0));
        let off = self.list_scroll.offset().y;
        // The row under the chart's hovered segment: its branch under the focus.
        let chart_row = chart_hover.and_then(|mut i| {
            while let Some(p) = self.nodes[i].parent {
                if p == fi {
                    return Some(i);
                }
                i = p;
            }
            None
        });
        let mut hovered = None;
        let mut menu = None;
        let mut zoom = None;
        ui.push_clip(body, 0.0);
        for (j, &i) in rows.iter().enumerate() {
            let y = body.y + j as f32 * ROW_H - off;
            if y + ROW_H < body.y || y > body.bottom() {
                continue;
            }
            let row = rect(body.x + 8.0, y, body.w - 16.0, ROW_H - 2.0);
            let n = &self.nodes[i];
            let resp = ui.interact(Id::new(("du-row", &*n.key)), row, Sense::CLICK);
            if resp.hovered {
                hovered = Some(i);
            }
            let selected = self.selected.as_deref() == Some(&*n.key);
            if selected {
                ui.fill(row, 6.0, t.selection);
            } else if resp.hovered || chart_row == Some(i) {
                ui.fill(row, 6.0, t.hover_fill);
            }
            let (text, sec) = if selected { (Color::WHITE, Color::WHITE.mul_alpha(0.85)) } else { (t.label, t.secondary) };
            // Icon, name and size on the first line; a thin bar in the segment colour below.
            let ir = rect(row.x + 6.0, row.y + 5.0, 18.0, 18.0);
            let abs = self.root.join(&n.rel);
            match n.kind {
                UsageKind::Folder | UsageKind::Unreadable => crate::icons::draw_folder_icon(ui, &abs, ir),
                UsageKind::MountPoint => crate::icons::draw_drive_icon(ui, ir),
                UsageKind::File => crate::icons::draw_file_icon_named(ui, &n.name, ir),
                UsageKind::SmallerItems => crate::chrome::symbol(ui, "ellipsis", ir.center(), 12.0, sec),
            }
            let size = match n.kind {
                UsageKind::MountPoint => "--".to_string(),
                _ => format_size(n.size),
            };
            let sl = ui.layout(&size, FontSpec::regular(12.0), TextOpts::unbounded());
            let name_w = (row.w - 40.0 - sl.width - 14.0).max(20.0);
            let nl = ui.layout(&n.name, FontSpec::regular(13.0), TextOpts::single_line(name_w, Truncate::Middle));
            ui.text(&nl, pt(row.x + 30.0, row.y + 14.0 - nl.height * 0.5), text);
            ui.text(&sl, pt(row.right() - 8.0 - sl.width, row.y + 14.0 - sl.height * 0.5), sec);
            let track = rect(row.x + 30.0, row.y + 27.0, row.w - 38.0, 3.0);
            ui.fill(track, 1.5, if selected { Color::WHITE.mul_alpha(0.25) } else { t.quaternary });
            let frac = (n.size as f64 / total as f64).clamp(0.0, 1.0) as f32;
            if frac > 0.0 {
                let fill = if selected { Color::WHITE } else { frames.get(i).map(|f| f.color).unwrap_or(t.accent) };
                ui.fill(rect(track.x, track.y, (track.w * frac).max(3.0), track.h), 1.5, fill);
            }
            if resp.pressed || resp.secondary {
                self.selected = Some(n.key.clone());
            }
            if resp.clicked && resp.click_count >= 2 && n.kind == UsageKind::Folder && !n.kids.is_empty() {
                // Double-click a folder: zoom in (like clicking its segment).
                zoom = Some(n.rel.clone());
            }
            if resp.secondary && n.kind != UsageKind::SmallerItems {
                menu = Some((i, resp.press_pos));
            }
        }
        if rows.is_empty() {
            let msg = if self.done { "No items" } else { "" };
            let l = ui.layout(msg, FontSpec::regular(12.0), TextOpts::single_line(body.w - 32.0, Truncate::End));
            ui.text(&l, pt(body.center().x - l.width * 0.5, body.y + 20.0), t.tertiary);
        }
        ui.pop_clip();
        self.list_scroll.scrollbars(ui, sid, (0.0, 0.0));
        if let Some((i, pos)) = menu {
            let n = &self.nodes[i];
            let items = vec![
                MenuItem::action("Show in Enclosing Folder", Cmd::UsageReveal),
                MenuItem::Separator,
                MenuItem::action("Move to Trash", Cmd::UsageTrash).enabled(trashable(n)),
            ];
            self.menu_target = Some(self.abs(i));
            self.out.push(UsageOut::Menu(items, rect(pos.x, pos.y, 1.0, 1.0)));
        }
        (hovered, zoom)
    }

    /// Trash job submitted for `path` (absolute).
    pub fn trashing(&mut self, job: fsx::JobId, path: &Path) {
        if let Ok(rel) = path.strip_prefix(&self.root) {
            self.pending.push((job, rel.to_path_buf()));
        }
    }
}

fn trashable(n: &Node) -> bool {
    matches!(n.kind, UsageKind::Folder | UsageKind::File | UsageKind::Unreadable) && n.parent.is_some()
}

fn key_of(rel: &Path) -> Arc<str> {
    Arc::from(rel.to_string_lossy().as_ref())
}

/// Remove the item at `rel` from `n`, subtracting its size and file count from every folder
/// above it. Returns the removed node.
fn prune(n: &mut UsageNode, rel: &Path) -> Option<UsageNode> {
    let mut comps = rel.components();
    let first = comps.next()?;
    let rest = comps.as_path();
    let i = n.children.iter().position(|c| c.kind != UsageKind::SmallerItems && c.name == first.as_os_str())?;
    let gone = if rest.as_os_str().is_empty() { n.children.remove(i) } else { prune(&mut n.children[i], rest)? };
    n.size = n.size.saturating_sub(gone.size);
    n.bytes = n.bytes.saturating_sub(gone.bytes);
    n.files = n.files.saturating_sub(gone.files);
    Some(gone)
}

/// Folders in a subtree (as far as the scan kept it), including itself.
fn folder_count(n: &UsageNode) -> u64 {
    u64::from(n.kind == UsageKind::Folder) + n.children.iter().map(folder_count).sum::<u64>()
}

/// Flatten `n` into `out` (pre-order) with absolute extents. Children below
/// [`MERGE_FRACTION`] of their folder are merged into one Smaller Items node.
#[allow(clippy::too_many_arguments)]
fn build(out: &mut Vec<Node>, n: &UsageNode, rel: PathBuf, name: String, depth: u32, x0: f64, x1: f64, parent: Option<usize>, details: &AHashMap<PathBuf, UsageNode>) -> usize {
    let n = details.get(&rel).filter(|_| depth > 0).unwrap_or(n);
    let me = out.len();
    out.push(Node { key: key_of(&rel), rel: rel.clone(), name, kind: n.kind, size: n.size, items: n.items, x0, x1, depth, parent, kids: Vec::new() });
    if n.children.is_empty() {
        return me;
    }
    let threshold = (n.size as f64 * MERGE_FRACTION) as u64;
    let mut kept: Vec<&UsageNode> = Vec::new();
    let (mut small, mut small_items) = (0u64, 0u64);
    for c in &n.children {
        match c.kind {
            UsageKind::SmallerItems => {
                small += c.size;
                small_items += c.items.max(1);
            }
            UsageKind::MountPoint => kept.push(c),
            _ if c.size < threshold || c.size == 0 => {
                small += c.size;
                small_items += 1;
            }
            _ => kept.push(c),
        }
    }
    let weight = |c: &UsageNode| if c.kind == UsageKind::MountPoint { (n.size as f64 * MOUNT_FRACTION).max(1.0) } else { c.size as f64 };
    let norm: f64 = kept.iter().map(|c| weight(c)).sum::<f64>() + small as f64;
    if norm <= 0.0 {
        return me;
    }
    let span = x1 - x0;
    let mut x = x0;
    let mut kids = Vec::new();
    for c in kept {
        let w = span * weight(c) / norm;
        let child_rel = rel.join(&c.name);
        let k = build(out, c, child_rel, c.name.to_string_lossy().into_owned(), depth + 1, x, x + w, Some(me), details);
        kids.push(k);
        x += w;
    }
    if small > 0 {
        let k = out.len();
        let key: Arc<str> = Arc::from(format!("{}\0smaller", rel.to_string_lossy()).as_str());
        out.push(Node { key, rel: rel.clone(), name: "Smaller Items".into(), kind: UsageKind::SmallerItems, size: small, items: small_items, x0: x, x1, depth: depth + 1, parent: Some(me), kids: Vec::new() });
        kids.push(k);
    }
    out[me].kids = kids;
    me
}

#[cfg(test)]
mod tests {
    use super::*;

    fn node(name: &str, kind: UsageKind, size: u64, children: Vec<UsageNode>) -> UsageNode {
        UsageNode { name: name.into(), kind, size, bytes: size, files: 1, items: 0, complete: true, children }
    }

    #[test]
    fn small_items_merge_and_mount_points_get_tiles() {
        let root = node(
            "",
            UsageKind::Folder,
            1000,
            vec![
                node("big", UsageKind::Folder, 700, vec![node("a", UsageKind::File, 690, vec![]), node("b", UsageKind::File, 5, vec![])]),
                node("mid", UsageKind::File, 290, vec![]),
                node("tiny", UsageKind::File, 5, vec![]),
                node("", UsageKind::SmallerItems, 5, vec![]),
                node("mnt", UsageKind::MountPoint, 0, vec![]),
            ],
        );
        let mut out = Vec::new();
        build(&mut out, &root, PathBuf::new(), "root".into(), 0, 0.0, 1.0, None, &AHashMap::new());
        let names: Vec<&str> = out[0].kids.iter().map(|&k| out[k].name.as_str()).collect();
        assert_eq!(names, ["big", "mid", "mnt", "Smaller Items"]);
        let smaller = &out[*out[0].kids.last().unwrap()];
        assert_eq!((smaller.size, smaller.items), (10, 2));
        // Children fill their folder; the mount point has a visible tile.
        let last = &out[*out[0].kids.last().unwrap()];
        assert!((last.x1 - 1.0).abs() < 1e-9);
        let mnt = out.iter().find(|n| n.name == "mnt").unwrap();
        assert!(mnt.x1 - mnt.x0 > 0.01);
        // "b" is 5 of 700 (< 1 %): merged inside "big".
        let big = out.iter().position(|n| n.name == "big").unwrap();
        let kids: Vec<&str> = out[big].kids.iter().map(|&k| out[k].name.as_str()).collect();
        assert_eq!(kids, ["a", "Smaller Items"]);
        assert_eq!(out[out[big].kids[0]].depth, 2);
    }

    #[test]
    fn prune_subtracts_from_every_folder_above() {
        let mut root = node("", UsageKind::Folder, 1000, vec![node("d", UsageKind::Folder, 600, vec![node("f", UsageKind::File, 400, vec![])])]);
        assert_eq!(prune(&mut root, Path::new("d/f")).map(|n| n.size), Some(400));
        assert_eq!(root.size, 600);
        assert_eq!(root.children[0].size, 200);
        assert_eq!(root.children[0].files, 0);
        assert!(root.children[0].children.is_empty());
        assert!(prune(&mut root, Path::new("missing")).is_none());
        let mut root = node("", UsageKind::Folder, 1000, vec![node("d", UsageKind::Folder, 600, vec![node("e", UsageKind::Folder, 100, vec![])])]);
        assert_eq!(prune(&mut root, Path::new("d")).as_ref().map(folder_count), Some(2));
    }
}
