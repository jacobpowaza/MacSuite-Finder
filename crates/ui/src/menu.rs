//! macOS Tahoe menus (context menus, pull-downs, submenus): model, measurement and drawing.
//!
//! The application hosts each open menu in its own popup surface (xdg_popup) so menus can extend
//! outside the window, exactly like AppKit. This module is surface-agnostic: it measures a menu,
//! draws it into a [`Ui`] whose origin is the menu's top-left corner (plus a shadow margin) and
//! reports what the user did.

use gfx::{Color, FontSpec, Rect, TextOpts, TextSystem, Truncate, pt, rect};

use crate::anim::Spring;
use crate::ui::{Id, Sense, Ui};

pub const ITEM_H: f32 = 24.0;
pub const SEPARATOR_H: f32 = 11.0;
pub const HEADER_H: f32 = 22.0;
pub const TAG_ROW_H: f32 = 30.0;
pub const PAD_Y: f32 = 5.0;
pub const RADIUS: f32 = 12.0;
/// Transparent margin around the menu inside its surface, for the drop shadow.
pub const SHADOW_MARGIN: f32 = 28.0;
const TEXT_X_ICONS: f32 = 39.0;
const TEXT_X_PLAIN: f32 = 17.0;
const ICON_X: f32 = 24.5;
const HIGHLIGHT_INSET: f32 = 5.0;
const FONT: FontSpec = FontSpec::regular(13.0);

/// A keyboard shortcut shown at the right edge of an item ("⌘C", "⇧⌘N").
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Shortcut(pub String);

#[derive(Clone, Debug)]
pub enum MenuItem<C> {
    Action {
        title: String,
        cmd: C,
        symbol: Option<&'static str>,
        /// A full-color image (an application icon) drawn instead of the symbol when resident.
        image: Option<gfx::ImageKey>,
        shortcut: Option<Shortcut>,
        enabled: bool,
        checked: bool,
    },
    Submenu {
        title: String,
        symbol: Option<&'static str>,
        enabled: bool,
        items: Vec<MenuItem<C>>,
    },
    Separator,
    /// Small gray section title.
    Header(String),
    /// A noninteractive summary of items being shared.
    SelectionPreview {
        title: String,
        detail: String,
        symbol: &'static str,
    },
    /// Finder's row of colored tag dots. `state[i]`: 0 = off, 1 = on, 2 = mixed.
    Tags { colors: Vec<Color>, state: Vec<u8>, cmd: fn(usize) -> C },
}

impl<C> MenuItem<C> {
    pub fn action(title: impl Into<String>, cmd: C) -> MenuItem<C> {
        MenuItem::Action { title: title.into(), cmd, symbol: None, image: None, shortcut: None, enabled: true, checked: false }
    }
    pub fn with_image(mut self, key: gfx::ImageKey) -> Self {
        if let MenuItem::Action { image, .. } = &mut self {
            *image = Some(key);
        }
        self
    }
    pub fn with_symbol(mut self, s: &'static str) -> Self {
        match &mut self {
            MenuItem::Action { symbol, .. } | MenuItem::Submenu { symbol, .. } => *symbol = Some(s),
            _ => {}
        }
        self
    }
    pub fn with_shortcut(mut self, s: &str) -> Self {
        if let MenuItem::Action { shortcut, .. } = &mut self {
            *shortcut = Some(Shortcut(s.to_string()));
        }
        self
    }
    pub fn enabled(mut self, on: bool) -> Self {
        match &mut self {
            MenuItem::Action { enabled, .. } | MenuItem::Submenu { enabled, .. } => *enabled = on,
            _ => {}
        }
        self
    }
    pub fn checked(mut self, on: bool) -> Self {
        if let MenuItem::Action { checked, .. } = &mut self {
            *checked = on;
        }
        self
    }
    fn height(&self) -> f32 {
        match self {
            MenuItem::Action { .. } | MenuItem::Submenu { .. } => ITEM_H,
            MenuItem::Separator => SEPARATOR_H,
            MenuItem::Header(_) => HEADER_H,
            MenuItem::SelectionPreview { .. } => 54.0,
            MenuItem::Tags { .. } => TAG_ROW_H,
        }
    }
    fn selectable(&self) -> bool {
        matches!(self, MenuItem::Action { enabled: true, .. } | MenuItem::Submenu { enabled: true, .. })
    }
}

#[derive(Clone, Debug)]
pub struct Menu<C> {
    pub items: Vec<MenuItem<C>>,
    pub min_width: f32,
}

/// What happened in a menu during a frame.
#[derive(Clone, Debug)]
pub enum MenuEvent<C> {
    None,
    /// An item was chosen: run the command and close the whole menu tree.
    Chosen(C),
    /// Open the submenu of item `index`; `anchor` is the item rect in surface coordinates.
    OpenSubmenu { index: usize, anchor: Rect },
    /// The pointer moved to another item: close any open submenu.
    CloseSubmenu,
    /// Escape / Left arrow in a submenu.
    Dismiss,
}

/// Interactive state of one open menu.
#[derive(Clone, Debug, Default)]
pub struct MenuState {
    /// Highlighted item.
    pub hover: Option<usize>,
    /// Item whose submenu is open.
    pub open_sub: Option<usize>,
    hover_since: f64,
    /// Selection flash in progress: (item, start time).
    pub flash: Option<(usize, f64)>,
    /// Closing fade start time.
    pub closing: Option<f64>,
    /// The pointer has moved since the menu opened (a release right after a right-press does
    /// not choose the item under the pointer unless it moved).
    moved: bool,
    keyboard: bool,
}

/// Duration of the selection blink before the menu closes.
pub const FLASH_SECS: f64 = 0.09;
/// Fade-out duration.
pub const FADE_SECS: f64 = 0.13;

impl<C: Clone> Menu<C> {
    pub fn new(items: Vec<MenuItem<C>>) -> Menu<C> {
        Menu { items, min_width: 0.0 }
    }

    fn has_icons(&self) -> bool {
        self.items.iter().any(|i| matches!(i, MenuItem::Action { symbol: Some(_), .. } | MenuItem::Action { image: Some(_), .. } | MenuItem::Submenu { symbol: Some(_), .. } | MenuItem::Action { checked: true, .. }))
    }

    /// Menu content size (without the shadow margin).
    pub fn measure(&self, text: &mut TextSystem) -> (f32, f32) {
        let text_x = if self.has_icons() { TEXT_X_ICONS } else { TEXT_X_PLAIN };
        let mut w: f32 = self.min_width;
        let mut h = PAD_Y * 2.0;
        for it in &self.items {
            h += it.height();
            let iw = match it {
                MenuItem::Action { title, shortcut, .. } => {
                    let sw = shortcut.as_ref().map(|s| text.measure(&s.0, FONT) + 24.0).unwrap_or(0.0);
                    text_x + text.measure(title, FONT) + sw + 34.0
                }
                MenuItem::Submenu { title, .. } => text_x + text.measure(title, FONT) + 44.0,
                MenuItem::Header(t) => TEXT_X_PLAIN + text.measure(t, FontSpec::semibold(11.0)) + 20.0,
                MenuItem::SelectionPreview { .. } => 238.0,
                MenuItem::Tags { colors, .. } => 20.0 + colors.len() as f32 * 26.0,
                MenuItem::Separator => 0.0,
            };
            w = w.max(iw);
        }
        (w.ceil().max(120.0), h.ceil())
    }

    /// Rect of item `i` relative to the menu origin.
    pub fn item_rect(&self, i: usize, width: f32) -> Rect {
        let mut y = PAD_Y;
        for it in &self.items[..i] {
            y += it.height();
        }
        rect(0.0, y, width, self.items[i].height())
    }

    fn next_selectable(&self, from: Option<usize>, dir: i32) -> Option<usize> {
        let n = self.items.len() as i32;
        if n == 0 {
            return None;
        }
        let mut i = match from {
            Some(i) => i as i32,
            None => {
                if dir > 0 {
                    -1
                } else {
                    n
                }
            }
        };
        for _ in 0..n {
            i += dir;
            if i < 0 || i >= n {
                return from;
            }
            if self.items[i as usize].selectable() {
                return Some(i as usize);
            }
        }
        from
    }

    /// Draw the menu and handle input. `origin` is where the menu content starts in the Ui.
    pub fn ui(&self, ui: &mut Ui, st: &mut MenuState, width: f32, height: f32, origin: gfx::Point) -> MenuEvent<C> {
        let now = ui.time();
        let mut ev = MenuEvent::None;
        let alpha = match st.closing {
            Some(t0) => (1.0 - ((now - t0) / FADE_SECS) as f32).clamp(0.0, 1.0),
            None => 1.0,
        };
        if st.closing.is_some() || st.flash.is_some() {
            ui.animate_continuously();
        }
        let r = rect(origin.x, origin.y, width, height);
        let t = ui.theme.clone();
        let dark = t.is_dark();
        ui.push_opacity(alpha);
        // Shadow, fill (the compositor blurs behind the surface), rim and outline.
        ui.shadow(r, RADIUS, pt(0.0, 8.0), 16.0, 0.0, Color::rgba(0.0, 0.0, 0.0, if dark { 0.45 } else { 0.18 }));
        ui.shadow(r, RADIUS, pt(0.0, 1.0), 2.0, 0.0, Color::rgba(0.0, 0.0, 0.0, if dark { 0.3 } else { 0.08 }));
        ui.erase(r, RADIUS);
        ui.fill(r, RADIUS, t.menu_fill);
        ui.stroke(r.inset(0.5), RADIUS - 0.5, t.menu_rim.mul_alpha(if dark { 0.55 } else { 0.9 }), 1.0);
        ui.stroke(r.inset(-0.5), RADIUS + 0.5, Color::rgba(0.0, 0.0, 0.0, if dark { 0.75 } else { 0.12 }), 0.5);
        ui.block(r);

        if ui.input.moved {
            st.moved = true;
            st.keyboard = false;
        }
        let has_icons = self.has_icons();
        let text_x = if has_icons { TEXT_X_ICONS } else { TEXT_X_PLAIN };
        let flashing = st.flash.map(|(i, t0)| (i, ((now - t0) / FLASH_SECS * 2.0) as i32 % 2 == 0));

        // Keyboard navigation.
        for k in ui.input.keys.clone() {
            use platform::Key;
            match k.key {
                Key::Down => {
                    st.hover = self.next_selectable(st.hover, 1);
                    st.keyboard = true;
                }
                Key::Up => {
                    st.hover = self.next_selectable(st.hover, -1);
                    st.keyboard = true;
                }
                Key::Enter | Key::Space => {
                    if let Some(i) = st.hover {
                        match &self.items[i] {
                            MenuItem::Action { cmd, enabled: true, .. } => {
                                st.flash = Some((i, now));
                                ev = MenuEvent::Chosen(cmd.clone());
                            }
                            MenuItem::Submenu { enabled: true, .. } => {
                                st.open_sub = Some(i);
                                ev = MenuEvent::OpenSubmenu { index: i, anchor: self.item_rect(i, width).offset(origin.x, origin.y) };
                            }
                            _ => {}
                        }
                    }
                }
                Key::Right => {
                    if let Some(i) = st.hover
                        && matches!(self.items[i], MenuItem::Submenu { enabled: true, .. })
                    {
                        st.open_sub = Some(i);
                        ev = MenuEvent::OpenSubmenu { index: i, anchor: self.item_rect(i, width).offset(origin.x, origin.y) };
                    }
                }
                Key::Left | Key::Escape => ev = MenuEvent::Dismiss,
                _ => {}
            }
        }

        let mut y = origin.y + PAD_Y;
        let mut pointer_item = None;
        for (i, it) in self.items.iter().enumerate() {
            let h = it.height();
            let row = rect(origin.x, y, width, h);
            y += h;
            let id = Id::new(("menu-item", i));
            match it {
                MenuItem::Separator => {
                    let c = if dark { Color::rgba(1.0, 1.0, 1.0, 0.13) } else { Color::rgba(0.0, 0.0, 0.0, 0.10) };
                    ui.fill(rect(row.x + 14.0, row.center().y - 0.5, row.w - 28.0, 1.0), 0.0, c);
                }
                MenuItem::Header(title) => {
                    let l = ui.layout(title, FontSpec::semibold(11.0), TextOpts::single_line(row.w - 24.0, Truncate::End));
                    ui.text(&l, pt(row.x + TEXT_X_PLAIN - 3.0, row.y + (row.h - l.height) * 0.5 + 2.0), t.secondary);
                }
                MenuItem::SelectionPreview { title, detail, symbol } => {
                    let preview = rect(row.x + 13.0, row.center().y - 18.0, 36.0, 36.0);
                    ui.fill(preview, 9.0, t.accent.with_alpha(0.12));
                    if let Some(svg) = crate::symbols::by_name(symbol) {
                        ui.symbol(svg, preview.inset(7.0), t.accent);
                    }
                    let x = row.x + 59.0;
                    let width = row.right() - x - 14.0;
                    let name = ui.layout(title, FontSpec::semibold(13.0), TextOpts::single_line(width, Truncate::End));
                    ui.text(&name, pt(x, row.center().y - name.height), t.label);
                    let caption = ui.layout(detail, FontSpec::regular(11.0), TextOpts::single_line(width, Truncate::End));
                    ui.text(&caption, pt(x, row.center().y + 2.0), t.secondary);
                }
                MenuItem::Tags { colors, state, cmd } => {
                    let n = colors.len();
                    let total = n as f32 * 26.0;
                    let x0 = row.x + (row.w - total) * 0.5;
                    for (ti, c) in colors.iter().enumerate() {
                        let center = pt(x0 + ti as f32 * 26.0 + 13.0, row.center().y);
                        let dr = rect(center.x - 9.0, center.y - 9.0, 18.0, 18.0);
                        let resp = ui.interact_rounded(id.with(ti), dr.inset(-3.0), 12.0, Sense::CLICK);
                        let grow = ui.anim_bool(id.with(("g", ti)), resp.hovered, Spring::SNAPPY);
                        let rr = 6.0 + 1.5 * grow;
                        ui.fill(rect(center.x - rr, center.y - rr, rr * 2.0, rr * 2.0), rr, *c);
                        ui.stroke(rect(center.x - rr, center.y - rr, rr * 2.0, rr * 2.0), rr, Color::rgba(0.0, 0.0, 0.0, 0.15), 0.5);
                        let on = state.get(ti).copied().unwrap_or(0);
                        if resp.hovered {
                            // Hover shows the action: "+" to add, "×" to remove.
                            let glyph = if on == 1 { crate::symbols::XMARK } else { crate::symbols::PLUS };
                            ui.symbol(glyph, rect(center.x - 5.0, center.y - 5.0, 10.0, 10.0), Color::rgba(1.0, 1.0, 1.0, 0.95));
                        } else if on == 1 {
                            ui.symbol(crate::symbols::CHECKMARK, rect(center.x - 5.0, center.y - 5.0, 10.0, 10.0), Color::rgba(1.0, 1.0, 1.0, 0.95));
                        } else if on == 2 {
                            ui.fill(rect(center.x - 3.0, center.y - 0.75, 6.0, 1.5), 0.75, Color::rgba(1.0, 1.0, 1.0, 0.95));
                        }
                        if resp.clicked && st.closing.is_none() {
                            ev = MenuEvent::Chosen(cmd(ti));
                            st.flash = Some((i, now));
                        }
                    }
                }
                MenuItem::Action { .. } | MenuItem::Submenu { .. } => {
                    let resp = ui.interact(id, row, Sense::CLICK);
                    if resp.hovered && (st.moved || st.keyboard) && it.selectable() {
                        pointer_item = Some(i);
                    }
                    let lit = match flashing {
                        Some((fi, on)) if fi == i => on,
                        Some(_) => false,
                        None => st.hover == Some(i) || st.open_sub == Some(i),
                    };
                    let enabled = it.selectable();
                    if lit && enabled {
                        let hr = rect(row.x + HIGHLIGHT_INSET, row.y, row.w - HIGHLIGHT_INSET * 2.0, row.h);
                        ui.fill(hr, 7.0, t.accent);
                    }
                    let col = if !enabled {
                        t.disabled
                    } else if lit {
                        Color::WHITE
                    } else {
                        t.label
                    };
                    let image = match it {
                        MenuItem::Action { image: Some(k), .. } => Some(*k),
                        _ => None,
                    };
                    let drew_image = image.is_some_and(|k| ui.p.image_fit(k, rect(row.x + ICON_X - 8.0, row.center().y - 8.0, 16.0, 16.0), 0.0, if enabled { 1.0 } else { 0.45 }).is_some());
                    if drew_image {
                    } else if let Some(s) = symbol_of(it) {
                        if let Some(svg) = crate::symbols::by_name(s) {
                            ui.symbol(svg, rect(row.x + ICON_X - 8.0, row.center().y - 8.0, 16.0, 16.0), col);
                        }
                    } else if checked_of(it) {
                        ui.symbol(crate::symbols::CHECKMARK, rect(row.x + ICON_X - 6.5, row.center().y - 6.5, 13.0, 13.0), col);
                    }
                    let title = title_of(it);
                    let l = ui.layout(title, FONT, TextOpts::single_line(row.w - text_x - 30.0, Truncate::End));
                    ui.text(&l, pt(row.x + text_x, row.y + (row.h - l.height) * 0.5), col);
                    if let Some(sc) = shortcut_of(it) {
                        let sl = ui.layout(&sc.0, FONT, TextOpts::unbounded());
                        let sc_col = if lit && enabled { Color::rgba(1.0, 1.0, 1.0, 0.85) } else { t.secondary };
                        ui.text(&sl, pt(row.right() - 14.0 - sl.width, row.y + (row.h - sl.height) * 0.5), sc_col);
                    }
                    if matches!(it, MenuItem::Submenu { .. }) {
                        ui.symbol(crate::symbols::CHEVRON_RIGHT, rect(row.right() - 24.0, row.center().y - 5.5, 11.0, 11.0), col);
                    }
                    // Choose on release (also on press-drag-release from a pull-down button).
                    if (resp.clicked || (ui.input.left_released() && resp.hovered && st.moved)) && enabled && st.flash.is_none() && st.closing.is_none() {
                        match it {
                            MenuItem::Action { cmd, .. } => {
                                st.flash = Some((i, now));
                                ev = MenuEvent::Chosen(cmd.clone());
                            }
                            MenuItem::Submenu { .. } => {
                                st.open_sub = Some(i);
                                ev = MenuEvent::OpenSubmenu { index: i, anchor: row };
                            }
                            _ => {}
                        }
                    }
                }
            }
        }
        if st.flash.is_none() && st.closing.is_none() && (st.moved || pointer_item.is_some()) && !st.keyboard {
            if pointer_item != st.hover && (pointer_item.is_some() || ui.input.pointer_inside) {
                st.hover = pointer_item;
                st.hover_since = now;
            }
            // Hovering a submenu item opens it after a short delay; hovering another closes it.
            if let Some(h) = st.hover {
                if matches!(self.items[h], MenuItem::Submenu { enabled: true, .. }) {
                    if st.open_sub != Some(h) {
                        if now - st.hover_since > 0.18 {
                            st.open_sub = Some(h);
                            ev = MenuEvent::OpenSubmenu { index: h, anchor: self.item_rect(h, width).offset(origin.x, origin.y) };
                        } else {
                            ui.redraw_in(0.19 - (now - st.hover_since));
                        }
                    }
                } else if st.open_sub.is_some() && now - st.hover_since > 0.15 {
                    st.open_sub = None;
                    ev = MenuEvent::CloseSubmenu;
                } else if st.open_sub.is_some() {
                    ui.redraw_in(0.16 - (now - st.hover_since));
                }
            }
        }
        ui.pop_opacity();
        ev
    }
}

fn title_of<C>(it: &MenuItem<C>) -> &str {
    match it {
        MenuItem::Action { title, .. } | MenuItem::Submenu { title, .. } => title,
        MenuItem::Header(t) => t,
        _ => "",
    }
}
fn symbol_of<C>(it: &MenuItem<C>) -> Option<&'static str> {
    match it {
        MenuItem::Action { symbol, .. } | MenuItem::Submenu { symbol, .. } => *symbol,
        _ => None,
    }
}
fn shortcut_of<C>(it: &MenuItem<C>) -> Option<&Shortcut> {
    match it {
        MenuItem::Action { shortcut, .. } => shortcut.as_ref(),
        _ => None,
    }
}
fn checked_of<C>(it: &MenuItem<C>) -> bool {
    matches!(it, MenuItem::Action { checked: true, .. })
}
