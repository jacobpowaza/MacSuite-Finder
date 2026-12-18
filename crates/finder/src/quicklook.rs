//! Quick Look: a floating preview window for the selected items (Space).
//!
//! Content loads on a worker thread: images (full resolution, capped), text and source files,
//! PDFs and videos through `pdftoppm` / `ffmpegthumbnailer` when installed, folders (item count),
//! and a large icon with details for everything else. Left/Right step through the items; Space
//! or Escape closes; "Open with …" opens the file in its default app.

use std::path::Path;
use std::process::Command;

use gfx::{Color, FontSpec, ImageKey, Rect, Size, TextOpts, Truncate, pt, rect};
use platform::{Key, WindowId};
use ui::anim::Spring;
use ui::{Id, Request, Scroller, Sense, Ui};

use crate::chrome::{symbol, traffic_lights};

pub enum Content {
    Loading,
    Image { key: ImageKey, w: u32, h: u32 },
    Text { text: String, truncated: bool, mono: bool },
    Folder { items: usize },
    Generic,
}

/// Result of a background load, posted to the UI thread.
pub struct Loaded {
    pub generation: u64,
    pub content: LoadedContent,
}

pub enum LoadedContent {
    Image { w: u32, h: u32, rgba: Vec<u8> },
    Text { text: String, truncated: bool, mono: bool },
    Folder { items: usize },
    Generic,
}

pub struct QuickLook {
    pub win: WindowId,
    pub owner: WindowId,
    pub items: Vec<fsx::Entry>,
    pub index: usize,
    pub content: Content,
    pub generation: u64,
    scroll: Scroller,
    pub close: bool,
}

const TEXT_LIMIT: usize = 512 * 1024;
const IMAGE_MAX: u32 = 4096;

fn have(bin: &str) -> bool {
    std::env::var_os("PATH").is_some_and(|p| std::env::split_paths(&p).any(|d| d.join(bin).is_file()))
}

fn image_from_png(path: &Path) -> Option<LoadedContent> {
    let img = image::open(path).ok()?.to_rgba8();
    let (w, h) = img.dimensions();
    Some(LoadedContent::Image { w, h, rgba: img.into_raw() })
}

/// Render the first page / a frame with an external tool into a private temp file.
fn external_preview(path: &Path, tool: &str) -> Option<LoadedContent> {
    let dir = std::env::temp_dir().join(format!("macsuite-ql-{}", std::process::id()));
    std::fs::create_dir_all(&dir).ok()?;
    let out = dir.join(format!("p{}", std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).ok()?.as_nanos()));
    let ok = match tool {
        "pdftoppm" => Command::new("pdftoppm").args(["-png", "-singlefile", "-f", "1", "-l", "1", "-scale-to", "1600"]).arg(path).arg(&out).status().ok()?.success(),
        "ffmpegthumbnailer" => Command::new("ffmpegthumbnailer").arg("-i").arg(path).arg("-o").arg(out.with_extension("png")).args(["-s", "1280", "-c", "png"]).status().ok()?.success(),
        _ => false,
    };
    let png = out.with_extension("png");
    let r = if ok { image_from_png(&png) } else { None };
    let _ = std::fs::remove_file(&png);
    r
}

/// Load preview content for an entry (worker thread).
pub fn load(e: &fsx::Entry) -> LoadedContent {
    if e.is_dir() {
        let n = std::fs::read_dir(&e.path).map(|d| d.filter(|x| x.as_ref().is_ok_and(|x| !x.file_name().to_string_lossy().starts_with('.'))).count()).unwrap_or(0);
        return LoadedContent::Folder { items: n };
    }
    let mime: &str = &e.mime;
    if mime.starts_with("image/") {
        if mime == "image/svg+xml" {
            if let Some((w, h, rgba)) = crate::thumbs::generate(&e.path) {
                return LoadedContent::Image { w, h, rgba };
            }
        } else if let Ok(r) = image::ImageReader::open(&e.path).and_then(|r| r.with_guessed_format())
            && let Ok(mut dec) = r.into_decoder() {
                let o = image::ImageDecoder::orientation(&mut dec).ok();
                if let Ok(mut img) = image::DynamicImage::from_decoder(dec) {
                    if let Some(o) = o {
                        img.apply_orientation(o);
                    }
                    let img = if img.width() > IMAGE_MAX || img.height() > IMAGE_MAX { img.resize(IMAGE_MAX, IMAGE_MAX, image::imageops::FilterType::Triangle) } else { img };
                    let rgba = img.to_rgba8();
                    let (w, h) = rgba.dimensions();
                    let mut v = rgba.into_raw();
                    for px in v.as_chunks_mut::<4>().0 {
                        let a = px[3] as u32;
                        for c in &mut px[..3] {
                            *c = ((*c as u32 * a + 127) / 255) as u8;
                        }
                    }
                    return LoadedContent::Image { w, h, rgba: v };
                }
            }
    }
    if mime == "application/pdf" && have("pdftoppm")
        && let Some(c) = external_preview(&e.path, "pdftoppm")
    {
        return c;
    }
    if mime.starts_with("video/") && have("ffmpegthumbnailer")
        && let Some(c) = external_preview(&e.path, "ffmpegthumbnailer")
    {
        return c;
    }
    let textual = mime.starts_with("text/") || matches!(fsx::mime::category(mime), fsx::mime::Category::Text | fsx::mime::Category::Code | fsx::mime::Category::Markdown | fsx::mime::Category::Html) || matches!(mime, "application/json" | "application/xml" | "application/x-shellscript" | "application/toml" | "application/javascript" | "application/x-yaml");
    if textual {
        use std::io::Read;
        if let Ok(f) = std::fs::File::open(&e.path) {
            let mut buf = Vec::with_capacity(TEXT_LIMIT.min(e.size as usize + 1));
            let _ = f.take(TEXT_LIMIT as u64 + 1).read_to_end(&mut buf);
            let truncated = buf.len() > TEXT_LIMIT;
            buf.truncate(TEXT_LIMIT);
            if !buf.contains(&0) {
                let text = String::from_utf8_lossy(&buf).replace('\t', "    ").replace("\r\n", "\n");
                let mono = !matches!(mime, "text/plain" | "text/markdown") || e.name.ends_with(".log");
                return LoadedContent::Text { text, truncated, mono };
            }
        }
    }
    LoadedContent::Generic
}

impl QuickLook {
    pub fn new(win: WindowId, owner: WindowId, items: Vec<fsx::Entry>, index: usize) -> QuickLook {
        QuickLook { win, owner, items, index, content: Content::Loading, generation: 0, scroll: Scroller::new(), close: false }
    }

    pub fn current(&self) -> Option<&fsx::Entry> {
        self.items.get(self.index)
    }

    /// Start loading the current item; `spawn` runs the closure on a worker thread.
    pub fn start_load(&mut self, post: impl Fn(Loaded) + Send + 'static) {
        self.generation += 1;
        self.content = Content::Loading;
        self.scroll = Scroller::new();
        let Some(e) = self.current().cloned() else { return };
        let g = self.generation;
        std::thread::Builder::new()
            .name("quicklook".into())
            .spawn(move || post(Loaded { generation: g, content: load(&e) }))
            .ok();
    }

    pub fn deliver(&mut self, res: &mut gfx::Resources, l: Loaded) {
        if l.generation != self.generation {
            return;
        }
        self.content = match l.content {
            LoadedContent::Image { w, h, rgba } => {
                let key = (self.win << 20) ^ self.generation ^ (1 << 61);
                res.set_image(key, w, h, rgba);
                Content::Image { key, w, h }
            }
            LoadedContent::Text { text, truncated, mono } => Content::Text { text, truncated, mono },
            LoadedContent::Folder { items } => Content::Folder { items },
            LoadedContent::Generic => Content::Generic,
        };
    }

    /// Returns `Some(delta)` when the user asked for the previous/next item.
    pub fn ui(&mut self, ui: &mut Ui, focused: bool, fullscreen: bool) -> Option<i32> {
        let mut step = None;
        let w = ui.size.w;
        let h = ui.size.h;
        let win = rect(0.0, 0.0, w, h);
        let radius = if fullscreen { 0.0 } else { ui::theme::metrics::WINDOW_RADIUS };
        ui.scene.clear = Color::TRANSPARENT;
        let t = ui.theme.clone();
        let bg = if fullscreen { Color::BLACK } else { t.window_bg };
        ui.fill(win, radius, bg);
        ui.push_clip(win, radius);
        let bar_h = 52.0;
        let body = Rect::from_ltrb(0.0, bar_h, w, h);
        let Some(e) = self.current().cloned() else {
            ui.pop_clip();
            return None;
        };
        match &self.content {
            Content::Loading => {
                // Spinner: rotating arc of dots.
                let c = body.center();
                let tt = ui.time() as f32;
                for i in 0..8 {
                    let a = i as f32 / 8.0 * std::f32::consts::TAU;
                    let alpha = ((i as f32 / 8.0 + tt * 1.25).fract()).powf(2.0);
                    ui.fill(rect(c.x + a.cos() * 12.0 - 2.0, c.y + a.sin() * 12.0 - 2.0, 4.0, 4.0), 2.0, t.secondary.mul_alpha(alpha));
                }
                ui.animate_continuously();
            }
            Content::Image { key, w: iw, h: ih } => {
                let area = body.inset(if fullscreen { 0.0 } else { 12.0 });
                let fit = gfx::fit_rect(*iw as f32, *ih as f32, area);
                // Never upscale small images beyond 2x (they turn into blur).
                let s = (fit.w / *iw as f32).min(2.0);
                let r = rect(area.center().x - *iw as f32 * s * 0.5, area.center().y - *ih as f32 * s * 0.5, *iw as f32 * s, *ih as f32 * s);
                ui.image(*key, r, 0.0, 1.0);
            }
            Content::Text { text, truncated, mono } => {
                let font = if *mono { FontSpec::mono(12.0) } else { FontSpec::regular(13.0) };
                let pad = 20.0;
                let tw = body.w - pad * 2.0;
                let l = ui.layout(text, font, TextOpts { max_width: Some(tw), max_lines: 0, truncate: Truncate::None, align: gfx::Align::Left });
                let content_h = l.height + pad * 2.0 + if *truncated { 30.0 } else { 0.0 };
                self.scroll.update(ui, Id::new("ql-scroll"), body, Size::new(body.w, content_h.max(body.h)));
                let off = self.scroll.offset().y;
                ui.push_clip(body, 0.0);
                ui.fill(body, 0.0, t.content_bg);
                ui.text(&l, pt(body.x + pad, body.y + pad - off), t.label);
                if *truncated {
                    let n = ui.layout("Preview truncated — open the file to see all of it.", FontSpec::regular(11.0), TextOpts::unbounded());
                    ui.text(&n, pt(body.center().x - n.width * 0.5, body.y + pad + l.height + 10.0 - off), t.secondary);
                }
                ui.pop_clip();
            }
            Content::Folder { items } => {
                let sub = format!("{} item{}", items, if *items == 1 { "" } else { "s" });
                big_icon(ui, &e, body, &sub);
            }
            Content::Generic => {
                let sub = format!("{} – {}", e.kind_name(), crate::model::format_size(e.size));
                big_icon(ui, &e, body, &sub);
            }
        }

        // Title bar: traffic lights, centered title with item counter, open-with button.
        let mut g = t.glass_control();
        g.fade_bottom = 0.0;
        ui.glass(rect(0.0, 0.0, w, bar_h), [radius, radius, 0.0, 0.0], &g);
        ui.glass_barrier();
        traffic_lights(ui, focused, fullscreen);
        let title = if self.items.len() > 1 { format!("{}  ({} of {})", e.name, self.index + 1, self.items.len()) } else { e.name.to_string() };
        let tl = ui.layout(&title, FontSpec::semibold(13.0), TextOpts::single_line((w - 360.0).max(60.0), Truncate::Middle));
        ui.text(&tl, pt(w * 0.5 - tl.width * 0.5, bar_h * 0.5 - tl.height * 0.5), t.label);
        let drag = ui.interact(Id::new("ql-drag"), rect(80.0, 0.0, w - 260.0, bar_h), Sense::DRAG);
        if drag.drag_started {
            ui.request(Request::BeginMove);
        }
        if drag.pressed && drag.click_count == 2 {
            ui.request(Request::ToggleMaximize);
        }
        if !e.is_dir() {
            let label = match crate::launch::default_app_name(&e) {
                Some(app) => format!("Open with {app}"),
                None => "Open".to_string(),
            };
            let l = ui.layout(&label, FontSpec::regular(12.0), TextOpts::single_line(220.0, Truncate::End));
            let br = rect(w - 16.0 - l.width - 24.0, 12.0, l.width + 24.0, 28.0);
            let r = ui.interact(Id::new("ql-open"), br, Sense::CLICK);
            let press = ui.anim_bool(Id::new("ql-open-p"), r.held, Spring::QUICK);
            crate::chrome::glass_capsule(ui, br, press);
            ui.text(&l, pt(br.x + 12.0, br.center().y - l.height * 0.5), t.label);
            if r.clicked {
                crate::launch::open_path(&e.path);
                self.close = true;
            }
        }
        if self.items.len() > 1 {
            let nav = [("chevron.left", -1), ("chevron.right", 1)];
            for (i, (s, d)) in nav.iter().enumerate() {
                let r = rect(86.0 + i as f32 * 34.0, 12.0, 30.0, 28.0);
                let resp = ui.interact(Id::new(("ql-nav", i)), r, Sense::CLICK);
                if resp.hovered {
                    ui.fill(r, 8.0, t.hover_fill);
                }
                symbol(ui, s, r.center(), 13.0, t.label);
                if resp.clicked {
                    step = Some(*d);
                }
            }
        }
        ui.pop_clip();
        ui.stroke(win, radius, t.window_outline.mul_alpha(0.6), 0.5);

        use crate::{commands::Cmd, keymap};
        for k in ui.input.keys.clone() {
            // ⌘ chords go through the keymap (the user's command key and overrides).
            if keymap::matches(&k, &Cmd::QuickLook) || keymap::matches(&k, &Cmd::CloseTab) {
                self.close = true;
                continue;
            }
            if keymap::matches(&k, &Cmd::Open) || k.key == Key::Char('o') && k.mods.alt && !k.mods.ctrl && !k.mods.logo {
                crate::launch::open_path(&e.path);
                self.close = true;
                continue;
            }
            if keymap::command_chord(&k, 'f') {
                ui.request(Request::SetFullscreen(!fullscreen));
                continue;
            }
            match k.key {
                Key::Space | Key::Escape => self.close = true,
                Key::Left | Key::Up if k.mods.none() => step = Some(-1),
                Key::Right | Key::Down if k.mods.none() => step = Some(1),
                _ => {}
            }
        }
        step
    }
}

fn big_icon(ui: &mut Ui, e: &fsx::Entry, body: Rect, sub: &str) {
    let t = ui.theme.clone();
    let s = 256.0f32.min(body.h - 120.0).max(64.0);
    let ir = rect(body.center().x - s * 0.5, body.center().y - s * 0.5 - 40.0, s, s);
    if !crate::thumbs::draw_thumbnail(ui, e, ir) {
        crate::icons::draw_entry_icon(ui, e, ir, 1.0);
    }
    let n = ui.layout(&e.name, FontSpec::semibold(17.0), TextOpts { max_width: Some(body.w - 60.0), max_lines: 2, truncate: Truncate::Middle, align: gfx::Align::Center });
    ui.text(&n, pt(body.center().x - n.width * 0.5, ir.bottom() + 18.0), t.label);
    let l = ui.layout(sub, FontSpec::regular(12.0), TextOpts::unbounded());
    ui.text(&l, pt(body.center().x - l.width * 0.5, ir.bottom() + 22.0 + n.height), t.secondary);
    let m = format!("Modified {}", crate::fmt::long_date(e.modified));
    let ml = ui.layout(&m, FontSpec::regular(12.0), TextOpts::unbounded());
    ui.text(&ml, pt(body.center().x - ml.width * 0.5, ir.bottom() + 40.0 + n.height), t.secondary);
}

/// Preferred initial window size for an entry.
pub fn initial_size(e: &fsx::Entry) -> (u32, u32) {
    let m: &str = &e.mime;
    if m.starts_with("text/") || matches!(fsx::mime::category(m), fsx::mime::Category::Text | fsx::mime::Category::Code | fsx::mime::Category::Markdown | fsx::mime::Category::Html) {
        (760, 820)
    } else if m.starts_with("image/") || m == "application/pdf" || m.starts_with("video/") {
        (960, 700)
    } else {
        (560, 520)
    }
}
