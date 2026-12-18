//! The "Tags…" editor: a sheet over the browser window with a token field holding the tags
//! of the selection, a text field to add a tag, and a list of known tags to pick from.
//!
//! Tags present on every selected item are shown as tokens; tags present on only some items
//! are shown dimmed (removing one removes it everywhere, keeping it leaves the items as they
//! are). Done writes the result through the undoable `SetTags` job.

use std::path::PathBuf;

use gfx::{Color, FontSpec, Rect, TextOpts, Truncate, pt, rect};
use platform::Key;
use ui::anim::Spring;
use ui::{Id, Sense, TextEdit, Ui};

pub struct TagSheet {
    items: Vec<(PathBuf, Vec<String>)>,
    /// Tags shown as tokens, in order; `true` when every item has the tag.
    tokens: Vec<(String, bool)>,
    edit: TextEdit,
    known: Vec<String>,
    opened: Option<f64>,
    closing: Option<(f64, bool)>,
}

pub enum TagSheetOutcome {
    None,
    Cancel,
    /// New tags per item (only items whose tags change).
    Apply(Vec<(PathBuf, Vec<String>)>),
}

const W: f32 = 320.0;
const PAD: f32 = 16.0;
const RADIUS: f32 = 22.0;

fn tag_color(ui: &Ui, name: &str) -> Option<Color> {
    let c = fsx::TagColor::from_name(name)?;
    let i = fsx::TagColor::ALL.iter().position(|x| *x == c)?;
    Some(ui.theme.tag_colors()[i])
}

impl TagSheet {
    pub fn new(paths: Vec<PathBuf>) -> TagSheet {
        let items: Vec<(PathBuf, Vec<String>)> = paths.into_iter().map(|p| {
            let t = fsx::read_tags(&p).unwrap_or_default();
            (p, t)
        }).collect();
        let mut tokens: Vec<(String, bool)> = Vec::new();
        for (_, tags) in &items {
            for t in tags {
                if !tokens.iter().any(|(x, _)| x.eq_ignore_ascii_case(t)) {
                    let all = items.iter().all(|(_, ts)| ts.iter().any(|x| x.eq_ignore_ascii_case(t)));
                    tokens.push((t.clone(), all));
                }
            }
        }
        let mut known: Vec<String> = fsx::TagColor::ALL.iter().map(|c| c.name().to_string()).collect();
        for (t, _) in &tokens {
            if !known.iter().any(|k| k.eq_ignore_ascii_case(t)) {
                known.push(t.clone());
            }
        }
        TagSheet { items, tokens, edit: TextEdit::new(String::new()), known, opened: None, closing: None }
    }

    fn has(&self, name: &str) -> bool {
        self.tokens.iter().any(|(t, _)| t.eq_ignore_ascii_case(name))
    }

    fn add(&mut self, name: &str) {
        let name = name.trim();
        if name.is_empty() {
            return;
        }
        if let Some(tok) = self.tokens.iter_mut().find(|(t, _)| t.eq_ignore_ascii_case(name)) {
            tok.1 = true;
        } else {
            // Color tags keep their canonical spelling.
            let canonical = fsx::TagColor::from_name(name).map(|c| c.name().to_string()).unwrap_or_else(|| name.to_string());
            self.tokens.push((canonical, true));
        }
    }

    fn remove(&mut self, name: &str) {
        self.tokens.retain(|(t, _)| !t.eq_ignore_ascii_case(name));
    }

    /// Per-item results: tokens marked "all" are on every item, dimmed tokens stay where they
    /// were, anything removed is gone.
    pub fn result(&self) -> Vec<(PathBuf, Vec<String>)> {
        let mut out = Vec::new();
        for (p, old) in &self.items {
            let mut new: Vec<String> = Vec::new();
            for (t, all) in &self.tokens {
                if *all || old.iter().any(|x| x.eq_ignore_ascii_case(t)) {
                    new.push(t.clone());
                }
            }
            let same = new.len() == old.len() && new.iter().zip(old).all(|(a, b)| a == b);
            if !same {
                out.push((p.clone(), new));
            }
        }
        out
    }

    pub fn ui(&mut self, ui: &mut Ui, win: Rect) -> TagSheetOutcome {
        let now = ui.time();
        let first_frame = self.opened.is_none();
        self.opened.get_or_insert(now);
        let id = Id::new("tagsheet");
        let t = ui.theme.clone();

        // Keyboard.
        let mut done = false;
        let mut cancel = false;
        if !first_frame {
            let empty_before = self.edit.text.is_empty();
            let r = self.edit.handle_keys(ui);
            if r.submitted {
                let typed = self.edit.text.trim().to_string();
                if typed.is_empty() {
                    done = true;
                } else {
                    let pick = self.known.iter().find(|k| k.to_lowercase().starts_with(&typed.to_lowercase())).cloned().unwrap_or(typed);
                    self.add(&pick);
                    self.edit.set_text(String::new());
                }
            } else if r.cancelled {
                cancel = true;
            }
            if empty_before && ui.input.keys.iter().any(|k| k.key == Key::Backspace)
                && let Some((last, _)) = self.tokens.last().cloned()
            {
                self.remove(&last);
            }
        }

        ui.interact(id.with("scrim"), win, Sense::CLICK);
        let appear = ui.anim_from(id.with("appear"), 0.0, if self.closing.is_some() { 0.0 } else { 1.0 }, Spring::QUICK);
        ui.fill(win, 0.0, Color::rgba(0.0, 0.0, 0.0, 0.18 * appear));

        // Suggestions: known tags matching the typed text, not already tokens.
        let typed = self.edit.text.trim().to_lowercase();
        let suggestions: Vec<String> = self.known.iter().filter(|k| !self.has(k) && (typed.is_empty() || k.to_lowercase().contains(&typed))).cloned().collect();

        // Token layout (wrapping).
        let font = FontSpec::regular(12.0);
        let inner_w = W - PAD * 2.0 - 16.0;
        let mut token_rects: Vec<Rect> = Vec::new();
        let (mut tx, mut ty) = (0.0f32, 0.0f32);
        for (name, _) in &self.tokens {
            let tw = (ui.layout(name, font, TextOpts::unbounded()).width + 7.0 + if tag_color(ui, name).is_some() { 14.0 } else { 0.0 } + 20.0).min(inner_w);
            if tx > 0.0 && tx + tw > inner_w {
                tx = 0.0;
                ty += 24.0;
            }
            token_rects.push(rect(tx, ty, tw, 20.0));
            tx += tw + 4.0;
        }
        let field_line_y = if tx + 60.0 > inner_w && !self.tokens.is_empty() { ty + 24.0 } else { ty };
        let field_x = if field_line_y > ty || self.tokens.is_empty() { 0.0 } else { tx };
        let token_h = field_line_y + 22.0 + 12.0;
        let rows = suggestions.len().min(8) as f32;
        let h = PAD + 30.0 + token_h + rows * 24.0 + if rows > 0.0 { 10.0 } else { 0.0 } + 28.0 + PAD;

        let scale = 0.94 + 0.06 * appear;
        let panel = rect(win.center().x - W * 0.5, (win.y + 70.0).max(win.center().y - h * 0.5 - 60.0), W, h).scale_about_center(scale);
        ui.push_opacity(appear.clamp(0.0, 1.0));
        ui.shadow(panel, RADIUS, pt(0.0, 18.0), 34.0, 0.0, Color::rgba(0.0, 0.0, 0.0, if t.is_dark() { 0.55 } else { 0.28 }));
        let mut g = t.glass_menu();
        g.tint = t.menu_fill.with_alpha(0.94);
        ui.glass(panel, RADIUS, &g);
        ui.glass_barrier();
        ui.fill_bordered(panel, RADIUS, Color::TRANSPARENT, t.menu_rim, 1.0);
        ui.interact(id.with("panel"), panel, Sense::BLOCK);

        let x0 = panel.x + PAD;
        let mut y = panel.y + PAD;
        let title = ui.layout("Tags", FontSpec::bold(13.0), TextOpts::unbounded());
        ui.text(&title, pt(x0, y + 11.0 - title.height * 0.5), t.label);
        y += 30.0;

        // Token field.
        let field = rect(x0, y, W - PAD * 2.0, token_h - 8.0);
        ui.fill_bordered(field, 7.0, t.text_field_bg, t.accent.with_alpha(0.6), 1.0);
        let mut remove = None;
        for (i, (name, all)) in self.tokens.iter().enumerate() {
            let r = token_rects[i].offset(field.x + 8.0, field.y + 6.0);
            let alpha = if *all { 1.0 } else { 0.5 };
            ui.fill(r, 10.0, t.control_fill_pressed.mul_alpha(alpha));
            let mut lx = r.x + 7.0;
            if let Some(c) = tag_color(ui, name) {
                ui.fill(rect(lx, r.center().y - 5.0, 10.0, 10.0), 5.0, c.mul_alpha(alpha));
                lx += 14.0;
            }
            let l = ui.layout(name, font, TextOpts::single_line(r.right() - 19.0 - lx, Truncate::End));
            ui.text(&l, pt(lx, r.center().y - l.height * 0.5), t.label.mul_alpha(alpha));
            let xr = rect(r.right() - 17.0, r.y + 2.0, 16.0, 16.0);
            let xresp = ui.interact(id.with(("x", i)), xr, Sense::CLICK);
            crate::chrome::symbol(ui, "xmark", xr.center(), 7.0, if xresp.hovered { t.label } else { t.secondary });
            if xresp.clicked {
                remove = Some(name.clone());
            }
        }
        if let Some(n) = remove {
            self.remove(&n);
        }
        let er = rect(field.x + 8.0 + field_x, field.y + 6.0 + field_line_y, (inner_w - field_x).max(60.0), 20.0);
        if self.edit.text.is_empty() && self.tokens.is_empty() {
            let ph = ui.layout("Add Tags…", FontSpec::regular(13.0), TextOpts::unbounded());
            ui.text(&ph, pt(er.x, er.center().y - ph.height * 0.5), t.tertiary);
        }
        let st = ui::EditStyle { font: FontSpec::regular(13.0), color: t.label, selection: t.accent.with_alpha(0.35), caret: t.label, align: gfx::Align::Left, multiline: false };
        self.edit.draw(ui, id.with("edit"), er, &st, true);
        y += token_h;

        // Suggestions.
        let mut pick = None;
        for (i, name) in suggestions.iter().take(8).enumerate() {
            let rr = rect(x0 - 6.0, y, W - PAD * 2.0 + 12.0, 24.0);
            let resp = ui.interact(id.with(("s", i)), rr, Sense::CLICK);
            if resp.hovered {
                ui.fill(rr, 6.0, t.accent);
            }
            let col = if resp.hovered { Color::WHITE } else { t.label };
            let mut lx = rr.x + 10.0;
            match tag_color(ui, name) {
                Some(c) => ui.fill(rect(lx, rr.center().y - 6.0, 12.0, 12.0), 6.0, c),
                None => ui.fill_bordered(rect(lx, rr.center().y - 6.0, 12.0, 12.0), 6.0, Color::TRANSPARENT, t.secondary, 1.0),
            }
            lx += 20.0;
            let l = ui.layout(name, FontSpec::regular(13.0), TextOpts::single_line(rr.w - 40.0, Truncate::End));
            ui.text(&l, pt(lx, rr.center().y - l.height * 0.5), col);
            if resp.clicked {
                pick = Some(name.clone());
            }
            y += 24.0;
        }
        if let Some(n) = pick {
            self.add(&n);
            self.edit.set_text(String::new());
        }
        if rows > 0.0 {
            y += 10.0;
        }

        // Buttons.
        let bw = (W - PAD * 2.0 - 8.0) * 0.5;
        if crate::widgets::button(ui, id.with("cancel"), rect(x0, y, bw, 28.0), "Cancel", false, true) {
            cancel = true;
        }
        if crate::widgets::button(ui, id.with("done"), rect(x0 + bw + 8.0, y, bw, 28.0), "Done", true, true) {
            done = true;
        }
        ui.pop_opacity();

        if self.closing.is_none() && (done || cancel) {
            self.closing = Some((now, done));
        }
        if let Some((t0, apply)) = self.closing {
            if now - t0 >= 0.14 {
                return if apply { TagSheetOutcome::Apply(self.result()) } else { TagSheetOutcome::Cancel };
            }
            ui.animate_continuously();
        }
        if appear < 0.999 {
            ui.animate_continuously();
        }
        TagSheetOutcome::None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sheet(items: Vec<(&str, Vec<&str>)>) -> TagSheet {
        let items: Vec<(PathBuf, Vec<String>)> = items.into_iter().map(|(p, t)| (PathBuf::from(p), t.into_iter().map(String::from).collect())).collect();
        let mut tokens: Vec<(String, bool)> = Vec::new();
        for (_, tags) in &items {
            for t in tags {
                if !tokens.iter().any(|(x, _)| x == t) {
                    let all = items.iter().all(|(_, ts)| ts.contains(t));
                    tokens.push((t.clone(), all));
                }
            }
        }
        TagSheet { items, tokens, edit: TextEdit::new(String::new()), known: Vec::new(), opened: None, closing: None }
    }

    #[test]
    fn add_applies_to_all_and_mixed_tags_stay() {
        let mut s = sheet(vec![("/a", vec!["Red", "Work"]), ("/b", vec!["Work"])]);
        s.add("blue");
        let r = s.result();
        assert_eq!(r.len(), 2);
        assert_eq!(r[0].1, vec!["Red", "Work", "Blue"]);
        assert_eq!(r[1].1, vec!["Work", "Blue"]);
    }

    #[test]
    fn remove_takes_it_off_everywhere_and_noop_is_empty() {
        let mut s = sheet(vec![("/a", vec!["Red", "Work"]), ("/b", vec!["Work"])]);
        assert!(s.result().is_empty());
        s.remove("work");
        let r = s.result();
        assert_eq!(r, vec![(PathBuf::from("/a"), vec!["Red".to_string()]), (PathBuf::from("/b"), vec![])]);
    }
}
