//! Rename N Items… uses the same rule engine for preview, validation and commit.
use crate::{
    commands::{Cmd, MenuRequest},
    widgets,
};
use fsx::{AddPosition, JobSpec, NameFormat, RenameBatch, RenameRule, RenameSpec, SequenceOrder};
use gfx::{Color, FontSpec, Rect, Size, TextOpts, Truncate, pt, rect};
use ui::{Id, Scroller, TextEdit, Ui, menu::MenuItem};

pub struct Sheet {
    batch: RenameBatch,
    rows: Vec<fsx::PreviewRow>,
    spec: Option<RenameSpec>,
    fields: [TextEdit; 5],
    focus: usize,
    options: [usize; 4],
    ignore_case: bool,
    extensions: bool,
    now: i64,
    scroll: Scroller,
    opened: bool,
    enabled: bool,
}

pub enum Outcome {
    Stay,
    Close,
    Apply(JobSpec),
}

const CHOICES: [&[&str]; 4] = [
    &["Replace Text", "Add Text", "Format", "Regular Expression"],
    &["after name", "before name"],
    &["Current Order", "Name", "Date Modified"],
    &["Name and Number", "Name and Date"],
];

impl Sheet {
    pub fn new(batch: RenameBatch) -> Self {
        Self {
            batch,
            rows: vec![],
            spec: None,
            fields: ["", "", "File ", "1", "3"].map(TextEdit::new),
            focus: 0,
            options: [0; 4],
            ignore_case: false,
            extensions: false,
            now: std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_secs() as i64,
            scroll: Scroller::new(),
            opened: false,
            enabled: false,
        }
    }

    pub fn choose(&mut self, i: usize, v: usize) {
        if i >= CHOICES.len() || v >= CHOICES[i].len() {
            return;
        }
        self.options[i] = v;
        if i == 3 && v == 1 {
            self.focus = 2;
        }
        if i == 0 {
            self.focus = if v == 2 { 2 } else { 0 };
            self.fields[self.focus].select_all();
        }
    }

    fn spec(&self) -> Result<RenameSpec, &'static str> {
        let [find, replacement, custom, start, digits] = self.fields.each_ref().map(|e| &e.text);
        let position = if self.options[1] == 0 {
            AddPosition::AfterName
        } else {
            AddPosition::BeforeName
        };
        let mut order = SequenceOrder::Given;
        if self.fields.iter().any(|e| e.text.len() > 1024) {
            return Err("The text is too long.");
        }
        let rule = match self.options[0] {
            1 => RenameRule::Add {
                text: find.clone(),
                position,
            },
            2 => {
                order = [
                    SequenceOrder::Given,
                    SequenceOrder::Name,
                    SequenceOrder::DateModified,
                ][self.options[2]];
                let (format, start) = if self.options[3] == 0 {
                    let digits = digits
                        .parse()
                        .ok()
                        .filter(|&d| d <= 20)
                        .ok_or("Digits must be between 0 and 20.")?;
                    let start = start
                        .parse::<u64>()
                        .ok()
                        .filter(|s| {
                            s.checked_add(self.batch.len().saturating_sub(1) as u64)
                                .is_some()
                        })
                        .ok_or("Choose a valid starting number.")?;
                    (NameFormat::NameAndNumber { digits }, start)
                } else {
                    (NameFormat::NameAndDate, 0)
                };
                RenameRule::Format {
                    format,
                    custom: custom.clone(),
                    position,
                    start,
                }
            }
            3 => RenameRule::Regex {
                find: find.clone(),
                replace: replacement.clone(),
                ignore_case: self.ignore_case,
                include_extension: self.extensions,
            },
            _ => RenameRule::Replace {
                find: find.clone(),
                replace: replacement.clone(),
                case_sensitive: !self.ignore_case,
            },
        };
        Ok(RenameSpec {
            rule,
            order,
            now: self.now,
        })
    }

    fn refresh(&mut self) -> Option<&'static str> {
        let spec = self.spec();
        let error = spec.as_ref().err().copied();
        let next = spec.ok();
        if next != self.spec {
            self.spec = next;
            self.rows = self
                .spec
                .as_ref()
                .map(|s| self.batch.preview(s))
                .unwrap_or_default();
            self.enabled =
                fsx::can_apply(&self.rows) && self.rows.iter().any(|r| !r.is_unchanged());
        }
        error
    }

    fn field(&mut self, ui: &mut Ui, i: usize, r: Rect, hint: &str) {
        // A field that lost focus shows no selection (macOS draws none in an inactive field).
        if self.focus != i && self.fields[i].has_selection() {
            self.fields[i].anchor = self.fields[i].cursor;
        }
        if widgets::text_field(
            ui,
            Id::new(("batch-field", i)),
            r,
            &mut self.fields[i],
            self.focus == i,
            hint,
        )
        .clicked
        {
            self.focus = i;
        }
    }

    fn popup(&self, ui: &mut Ui, i: usize, r: Rect, menu: &mut Option<MenuRequest>) {
        if let Some(anchor) = widgets::popup(
            ui,
            Id::new(("batch-option", i)),
            r,
            CHOICES[i][self.options[i]],
            None,
        ) {
            let mut items = Vec::new();
            for (j, &name) in CHOICES[i].iter().enumerate() {
                if i == 0 && j == 3 {
                    items.push(MenuItem::Separator);
                }
                items.push(
                    MenuItem::action(name, Cmd::RenameOption(i, j)).checked(self.options[i] == j),
                );
            }
            *menu = Some(MenuRequest {
                items,
                anchor,
                gravity: platform::Gravity::Below,
                min_width: r.w,
            });
        }
    }

    pub fn ui(&mut self, ui: &mut Ui, win: Rect, menu: &mut Option<MenuRequest>) -> Outcome {
        let mode = self.options[0];
        let mut submit = false;
        if self.opened {
            let k = self.fields[self.focus].handle_keys(ui);
            if k.cancelled {
                return Outcome::Close;
            }
            if let Some(forward) = k.tab {
                let (first, n) = match mode {
                    1 => (0, 1),
                    2 if self.options[3] == 0 => (2, 3),
                    2 => (2, 1),
                    _ => (0, 2),
                };
                self.focus = first + (self.focus - first + if forward { 1 } else { n - 1 }) % n;
                self.fields[self.focus].select_all();
            }
            submit = k.submitted;
        }
        self.opened = true;
        let id = Id::new("batch");
        let t = ui.theme.clone();
        let panel = sheet_frame(ui, win, id, 536.0, 414.0);
        let x = panel.x + 20.0;
        let y = panel.y + 18.0;
        let w = panel.w - 40.0;
        let title = ui.layout(
            &format!("Rename {} Items", self.batch.len()),
            FontSpec::bold(14.0),
            TextOpts::unbounded(),
        );
        ui.text(&title, pt(x, y + 3.0), t.label);
        self.popup(ui, 0, rect(x + w - 181.0, y, 181.0, 24.0), menu);
        let y = y + 38.0;
        match mode {
            1 => {
                self.field(ui, 0, rect(x, y, w - 151.0, 26.0), "Add Text");
                self.popup(ui, 1, rect(x + w - 141.0, y, 141.0, 26.0), menu);
            }
            2 => {
                if self.options[3] == 1 {
                    self.focus = 2;
                }
                self.field(ui, 2, rect(x, y, w - 304.0, 26.0), "Custom Format");
                self.popup(ui, 3, rect(x + w - 294.0, y, 165.0, 26.0), menu);
                self.popup(ui, 1, rect(x + w - 119.0, y, 119.0, 26.0), menu);
                if self.options[3] == 0 {
                    widgets::section_label(ui, x, y + 39.0, "Start at");
                    self.field(ui, 3, rect(x + 55.0, y + 34.0, 85.0, 26.0), "1");
                    widgets::section_label(ui, x + 150.0, y + 39.0, "Digits");
                    self.field(ui, 4, rect(x + 195.0, y + 34.0, 48.0, 26.0), "3");
                }
                widgets::section_label(ui, x + w - 210.0, y + 39.0, "Sort by");
                self.popup(ui, 2, rect(x + w - 155.0, y + 34.0, 155.0, 26.0), menu);
            }
            _ => {
                let half = (w - 12.0) * 0.5;
                self.field(
                    ui,
                    0,
                    rect(x, y, half, 26.0),
                    if mode == 3 {
                        "Find (regular expression)"
                    } else {
                        "Find"
                    },
                );
                self.field(
                    ui,
                    1,
                    rect(x + half + 12.0, y, half, 26.0),
                    if mode == 3 {
                        "Replace with ($1, ${name})"
                    } else {
                        "Replace with"
                    },
                );
                if widgets::checkbox(
                    ui,
                    id.with("case"),
                    x,
                    y + 37.0,
                    "Ignore Case",
                    self.ignore_case,
                    true,
                ) {
                    self.ignore_case = !self.ignore_case;
                }
                if mode == 3
                    && widgets::checkbox(
                        ui,
                        id.with("ext"),
                        x + 135.0,
                        y + 37.0,
                        "Include Extension",
                        self.extensions,
                        true,
                    )
                {
                    self.extensions = !self.extensions;
                }
            }
        }
        let err = self.refresh();
        let list = Rect::from_ltrb(x, y + 72.0, x + w, panel.bottom() - 62.0);
        if let Some(e) = err {
            let l = ui.layout(e, FontSpec::regular(13.0), TextOpts::unbounded());
            ui.text(&l, pt(x, list.y + 8.0), t.sys.red);
        } else {
            self.preview(ui, list);
        }
        let by = panel.bottom() - 46.0;
        let cancel = widgets::button(
            ui,
            id.with("cancel"),
            rect(x + w - 188.0, by, 90.0, 28.0),
            "Cancel",
            false,
            true,
        );
        submit |= widgets::button(
            ui,
            id.with("apply"),
            rect(x + w - 90.0, by, 90.0, 28.0),
            "Rename",
            true,
            self.enabled,
        );
        let problems = self.rows.iter().filter(|r| r.problem.is_some()).count();
        if problems > 0 {
            let l = ui.layout(
                &format!("{problems} names need attention"),
                FontSpec::regular(12.0),
                TextOpts::unbounded(),
            );
            ui.text(&l, pt(x, by + 5.0), t.sys.red);
        }
        ui.pop_opacity();
        if cancel {
            return Outcome::Close;
        }
        if submit
            && self.enabled
            && let Some(spec) = self.spec.take()
        {
            return Outcome::Apply(JobSpec::RenameItems {
                items: self.batch.items().iter().map(|i| i.path.clone()).collect(),
                spec,
            });
        }
        Outcome::Stay
    }

    fn preview(&mut self, ui: &mut Ui, r: Rect) {
        let t = ui.theme.clone();
        let row_h = 27.0;
        let id = Id::new("batch-preview");
        ui.fill_bordered(r, 8.0, t.text_field_bg, t.separator, 1.0);
        self.scroll
            .update(ui, id, r, Size::new(r.w, self.rows.len() as f32 * row_h));
        let dy = self.scroll.offset().y;
        ui.push_clip(r, 8.0);
        let font = FontSpec::regular(12.0);
        let first = (dy / row_h) as usize;
        for (i, row) in self
            .rows
            .iter()
            .enumerate()
            .skip(first)
            .take((r.h / row_h) as usize + 2)
        {
            let y = r.y + i as f32 * row_h - dy;
            if i % 2 == 1 {
                ui.fill(rect(r.x, y, r.w, row_h), 0.0, t.control_fill.mul_alpha(0.5));
            }
            let col = if row.is_unchanged() {
                t.secondary
            } else {
                t.label
            };
            let half = r.w * 0.45;
            let old = ui.layout(
                &row.old_display,
                font,
                TextOpts::single_line(half - 21.0, Truncate::Middle),
            );
            ui.text(&old, pt(r.x + 10.0, y + (row_h - old.height) * 0.5), col);
            let arrow = ui.layout("→", font, TextOpts::unbounded());
            ui.text(
                &arrow,
                pt(r.x + half, y + (row_h - arrow.height) * 0.5),
                t.secondary,
            );
            let problem = row.problem.as_ref().map(|p| p.message());
            let width = r.w - half - 35.0;
            let text = problem.as_deref().unwrap_or(&row.new_display);
            let l = ui.layout(text, font, TextOpts::single_line(width, Truncate::Middle));
            let origin = pt(r.x + half + 22.0, y + (row_h - l.height) * 0.5);
            ui.text(&l, origin, if problem.is_some() { t.sys.red } else { col });
            if problem.is_none() && !row.is_unchanged() {
                for range in &row.changed {
                    let x = l.caret_x(range.start).0;
                    let end = l.caret_x(range.end).0.min(width);
                    if end > x {
                        ui.push_clip(rect(origin.x + x, origin.y, end - x, l.height), 0.0);
                        ui.text(&l, origin, t.accent);
                        ui.pop_clip();
                    }
                }
            }
        }
        ui.pop_clip();
        self.scroll.scrollbars(ui, id, (0.0, 0.0));
    }
}

/// Dims the parent and draws the sheet. Caller pops opacity after its controls.
pub fn sheet_frame(ui: &mut Ui, win: Rect, id: Id, width: f32, height: f32) -> Rect {
    let t = ui.theme.clone();
    let a = ui
        .anim_from(id.with("show"), 0.0, 1.0, crate::motion::panel())
        .clamp(0.0, 1.0);
    let w = width.min(win.w - 24.0);
    let h = height.min(win.h - 24.0);
    let y = (win.h - h) * 0.40
        - if crate::motion::reduced() {
            0.0
        } else {
            (1.0 - a) * 28.0
        };
    let panel = rect((win.w - w) * 0.5, y, w, h);
    ui.push_opacity(a);
    ui.block(win);
    ui.fill(win, 0.0, Color::rgba(0.0, 0.0, 0.0, 0.16));
    ui.shadow(
        panel,
        18.0,
        pt(0.0, 12.0),
        32.0,
        0.0,
        Color::rgba(0.0, 0.0, 0.0, 0.27),
    );
    let mut glass = t.glass_menu();
    glass.tint = t.menu_fill.with_alpha(0.96);
    ui.glass(panel, 18.0, &glass);
    ui.glass_barrier();
    ui.stroke(panel, 18.0, t.menu_rim, 1.0);
    panel
}
