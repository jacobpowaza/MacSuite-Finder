//! Text shaping, layout (with Finder-style middle truncation) and glyph rasterization.

use crate::atlas::{Atlas, AtlasRegion};
use ahash::AHashMap;
use cosmic_text::{
    Attrs, Buffer, CacheKey, Ellipsize, EllipsizeHeightLimit, Family, FontSystem, LayoutGlyph, Metrics, Shaping, Style,
    SwashCache, SwashContent, Weight, Wrap,
};
use lru::LruCache;
use std::num::NonZeroUsize;
use std::sync::Arc;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub enum Align {
    #[default]
    Left,
    Center,
    Right,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub enum Truncate {
    #[default]
    None,
    End,
    Middle,
    Start,
}

/// Font request. Sizes are in logical points as AppKit specifies them; the text system maps
/// them onto the available family (SF Pro when installed, Inter otherwise).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FontSpec {
    pub size: f32,
    pub weight: u16,
    pub italic: bool,
    pub mono: bool,
    /// Line height in points; 0 = automatic.
    pub line_height: f32,
}

impl FontSpec {
    pub const fn new(size: f32, weight: u16) -> FontSpec {
        FontSpec { size, weight, italic: false, mono: false, line_height: 0.0 }
    }
    pub const fn regular(size: f32) -> FontSpec {
        FontSpec::new(size, 400)
    }
    pub const fn medium(size: f32) -> FontSpec {
        FontSpec::new(size, 500)
    }
    pub const fn semibold(size: f32) -> FontSpec {
        FontSpec::new(size, 600)
    }
    pub const fn bold(size: f32) -> FontSpec {
        FontSpec::new(size, 700)
    }
    pub const fn mono(size: f32) -> FontSpec {
        FontSpec { size, weight: 400, italic: false, mono: true, line_height: 0.0 }
    }
    pub const fn with_line_height(mut self, lh: f32) -> FontSpec {
        self.line_height = lh;
        self
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub struct TextOpts {
    /// Maximum width; text wider than this wraps (if `max_lines != 1`) or is truncated.
    pub max_width: Option<f32>,
    /// 0 = unlimited.
    pub max_lines: usize,
    pub truncate: Truncate,
    pub align: Align,
}

impl TextOpts {
    pub fn single_line(max_width: f32, truncate: Truncate) -> TextOpts {
        TextOpts { max_width: Some(max_width), max_lines: 1, truncate, align: Align::Left }
    }
    pub fn unbounded() -> TextOpts {
        TextOpts { max_width: None, max_lines: 1, truncate: Truncate::None, align: Align::Left }
    }
}

#[derive(Clone, Debug)]
pub struct LineInfo {
    /// Baseline y relative to the layout top.
    pub baseline: f32,
    pub top: f32,
    pub height: f32,
    pub width: f32,
    /// Left offset of the line inside the layout box (non-zero for centered/right lines).
    pub x: f32,
    /// Byte range of the source text displayed on this line.
    pub start: usize,
    pub end: usize,
}

#[derive(Clone, Debug)]
pub struct PlacedGlyph {
    pub glyph: LayoutGlyph,
    pub baseline: f32,
}

/// A shaped, laid-out piece of text. Coordinates are logical px relative to the top-left.
#[derive(Debug)]
pub struct TextLayout {
    pub text: String,
    pub width: f32,
    pub height: f32,
    pub lines: Vec<LineInfo>,
    pub glyphs: Vec<PlacedGlyph>,
    pub truncated: bool,
    pub font: FontSpec,
}

impl TextLayout {
    pub fn first_baseline(&self) -> f32 {
        self.lines.first().map(|l| l.baseline).unwrap_or(0.0)
    }
    /// x offset of the caret before byte index `idx` on its line, and the line index.
    pub fn caret_x(&self, idx: usize) -> (f32, usize) {
        for (li, line) in self.lines.iter().enumerate() {
            if idx <= line.end || li + 1 == self.lines.len() {
                let mut x = 0.0;
                for g in self.glyphs.iter().filter(|g| (g.baseline - line.baseline).abs() < 0.01) {
                    if g.glyph.start >= idx {
                        return (g.glyph.x, li);
                    }
                    x = g.glyph.x + g.glyph.w;
                }
                return (x, li);
            }
        }
        (0.0, 0)
    }
    /// Byte index of the caret position closest to `x` on line `line`.
    pub fn hit_index(&self, x: f32, line: usize) -> usize {
        let Some(l) = self.lines.get(line) else { return self.text.len() };
        let mut best = l.start;
        let mut best_d = f32::MAX;
        for g in self.glyphs.iter().filter(|g| (g.baseline - l.baseline).abs() < 0.01) {
            let d0 = (g.glyph.x - x).abs();
            if d0 < best_d {
                best_d = d0;
                best = g.glyph.start;
            }
            let d1 = (g.glyph.x + g.glyph.w - x).abs();
            if d1 < best_d {
                best_d = d1;
                best = g.glyph.end;
            }
        }
        best
    }
}

#[derive(Clone, PartialEq, Eq, Hash)]
struct LayoutKey {
    emphasis: Vec<(usize, usize)>,
    text: String,
    size: u32,
    weight: u16,
    italic: bool,
    mono: bool,
    lh: u32,
    max_w: Option<u32>,
    max_lines: usize,
    truncate: Truncate,
    align: Align,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct GlyphEntry {
    pub region: AtlasRegion,
    pub left: i32,
    pub top: i32,
    pub color: bool,
}

pub struct TextSystem {
    pub(crate) fonts: FontSystem,
    swash: SwashCache,
    layouts: LruCache<LayoutKey, Arc<TextLayout>>,
    pub(crate) glyphs: AHashMap<CacheKey, Option<GlyphEntry>>,
    family: String,
    mono_family: String,
    /// Multiplier applied to requested point sizes so the fallback family matches SF Pro metrics.
    size_adjust: f32,
    pub(crate) glyph_atlas_generation: u64,
}

const PREFERRED: &[&str] = &["SF Pro Text", "SF Pro", "SF Pro Display", "Inter", "Inter Variable", "Cantarell", "Noto Sans", "DejaVu Sans"];
const PREFERRED_MONO: &[&str] = &["SF Mono", "JetBrains Mono", "Fira Code", "DejaVu Sans Mono", "Noto Sans Mono"];

impl TextSystem {
    /// Load system fonts. This takes tens of milliseconds; call it off the UI thread at startup.
    pub fn new() -> TextSystem {
        let mut db = cosmic_text::fontdb::Database::new();
        db.load_system_fonts();
        let has = |name: &str| db.faces().any(|f| f.families.iter().any(|(n, _)| n == name));
        let family = PREFERRED.iter().find(|n| has(n)).copied().unwrap_or("sans-serif").to_string();
        // The user's `monospace` choice is fontconfig's match (what terminals use). fontdb's own
        // generic family is not that match (it resolved to a Courier clone where fontconfig
        // picks Noto Sans Mono), so ask fontconfig, then fall back to installed families.
        let matched = fontconfig_match("monospace");
        let configured = db.family_name(&Family::Monospace).to_string();
        let mono_family = matched.into_iter().chain(PREFERRED_MONO.iter().map(|s| s.to_string())).chain(std::iter::once(configured))
            .find(|n| has(n)).unwrap_or_else(|| "monospace".into());
        // Inter is wider and has a taller x-height than SF Pro at the same size.
        let size_adjust = if family.starts_with("SF") { 1.0 } else if family.starts_with("Inter") { 0.955 } else { 0.97 };
        db.set_sans_serif_family(family.clone());
        db.set_monospace_family(mono_family.clone());
        let locale = std::env::var("LANG").ok().and_then(|l| l.split('.').next().map(|s| s.replace('_', "-"))).unwrap_or_else(|| "en-US".into());
        let fonts = FontSystem::new_with_locale_and_db(locale, db);
        log::info!("text: family '{family}' (adjust {size_adjust}), mono '{mono_family}'");
        TextSystem {
            fonts,
            swash: SwashCache::new(),
            layouts: LruCache::new(NonZeroUsize::new(4096).unwrap()),
            glyphs: AHashMap::default(),
            family,
            mono_family,
            size_adjust,
            glyph_atlas_generation: 0,
        }
    }

    pub fn family(&self) -> &str {
        &self.family
    }

    fn line_height(&self, f: &FontSpec) -> f32 {
        if f.line_height > 0.0 {
            f.line_height
        } else {
            // AppKit default line heights for SF Pro: 11pt→13, 12pt→15, 13pt→16, 15pt→18, 17pt→21...
            (f.size * 1.2).round()
        }
    }

    /// Shape and lay out `text`. Results are cached.
    pub fn layout(&mut self, text: &str, font: FontSpec, opts: TextOpts) -> Arc<TextLayout> {
        self.layout_emphasized(text, font, opts, Vec::new())
    }

    /// Shape bold UTF-8 byte ranges together with the rest of the label. Keeping one
    /// buffer lets the normal wrapping, bidi and ellipsis rules handle mixed weights.
    pub fn layout_emphasized(&mut self, text: &str, font: FontSpec, opts: TextOpts, emphasis: Vec<(usize, usize)>) -> Arc<TextLayout> {
        let key = LayoutKey {
            emphasis,
            text: text.to_string(),
            size: (font.size * 64.0) as u32,
            weight: font.weight,
            italic: font.italic,
            mono: font.mono,
            lh: (font.line_height * 64.0) as u32,
            max_w: opts.max_width.map(|w| (w.max(0.0) * 4.0) as u32),
            max_lines: opts.max_lines,
            truncate: opts.truncate,
            align: opts.align,
        };
        if let Some(l) = self.layouts.get(&key) {
            return l.clone();
        }
        let l = Arc::new(self.layout_uncached(text, font, opts, &key.emphasis));
        self.layouts.put(key, l.clone());
        l
    }

    /// Width of a single line of text without truncation.
    pub fn measure(&mut self, text: &str, font: FontSpec) -> f32 {
        self.layout(text, font, TextOpts::unbounded()).width
    }

    fn layout_uncached(&mut self, text: &str, font: FontSpec, opts: TextOpts, emphasis: &[(usize, usize)]) -> TextLayout {
        let size = font.size * self.size_adjust;
        let lh = self.line_height(&font);
        let mut buf = Buffer::new(&mut self.fonts, Metrics::new(size, lh));
        let family = if font.mono { Family::Name(&self.mono_family) } else { Family::Name(&self.family) };
        let attrs = Attrs::new()
            .family(family)
            .weight(Weight(font.weight))
            .style(if font.italic { Style::Italic } else { Style::Normal });
        let single = opts.max_lines == 1;
        buf.set_wrap(if single || opts.max_width.is_none() { Wrap::None } else { Wrap::WordOrGlyph });
        let ell = match (opts.truncate, opts.max_lines) {
            (Truncate::None, _) => Ellipsize::None,
            (t, n) => {
                let lim = EllipsizeHeightLimit::Lines(n.max(1));
                match t {
                    Truncate::End => Ellipsize::End(lim),
                    Truncate::Middle => Ellipsize::Middle(lim),
                    Truncate::Start => Ellipsize::Start(lim),
                    Truncate::None => Ellipsize::None,
                }
            }
        };
        buf.set_ellipsize(ell);
        buf.set_size(opts.max_width, None);
        let align = match opts.align {
            Align::Left => None,
            Align::Center => Some(cosmic_text::Align::Center),
            Align::Right => Some(cosmic_text::Align::Right),
        };
        if emphasis.is_empty() {
            buf.set_text(text, &attrs, Shaping::Advanced, align);
        } else {
            let mut spans = Vec::with_capacity(emphasis.len() * 2 + 1);
            let mut cursor = 0;
            for &(start, end) in emphasis {
                if start < cursor || end <= start || !text.is_char_boundary(start) || !text.is_char_boundary(end) {
                    continue;
                }
                if start > cursor {
                    spans.push((&text[cursor..start], attrs.clone()));
                }
                spans.push((&text[start..end], attrs.clone().weight(Weight::BOLD)));
                cursor = end;
            }
            if cursor < text.len() {
                spans.push((&text[cursor..], attrs.clone()));
            }
            // cosmic-text stores only spans that differ from the defaults, and shapes a word in
            // one run when every *stored* span in it matches the word's first character. With
            // the plain attributes as defaults, "Draft" with only "D" and "t" stored as bold
            // came out bold throughout. Defaults that no span uses keep every span stored, so a
            // mixed word always takes the per-grapheme path.
            let defaults = attrs.clone().metadata(usize::MAX);
            buf.set_rich_text(spans, &defaults, Shaping::Advanced, align);
        }
        buf.shape_until_scroll(&mut self.fonts, false);

        let mut lines = Vec::new();
        let mut glyphs = Vec::new();
        let mut width: f32 = 0.0;
        let mut height: f32 = 0.0;
        let mut truncated = false;
        // Aligned lines start at an offset inside `max_width`; make the layout box tight by
        // shifting everything left by the smallest line offset (keeps relative alignment).
        let min_x = buf
            .layout_runs()
            .take(if opts.max_lines > 0 { opts.max_lines } else { usize::MAX })
            .filter_map(|r| r.glyphs.iter().map(|g| g.x).reduce(f32::min))
            .reduce(f32::min)
            .unwrap_or(0.0)
            .max(0.0);
        for run in buf.layout_runs() {
            if opts.max_lines > 0 && lines.len() >= opts.max_lines {
                truncated = true;
                break;
            }
            let (mut s, mut e) = (usize::MAX, 0usize);
            let mut line_x = f32::MAX;
            for g in run.glyphs.iter() {
                s = s.min(g.start);
                e = e.max(g.end);
                let mut g = g.clone();
                g.x -= min_x;
                line_x = line_x.min(g.x);
                glyphs.push(PlacedGlyph { glyph: g, baseline: run.line_y });
            }
            if line_x == f32::MAX {
                line_x = 0.0;
            }
            if s == usize::MAX {
                s = 0;
            }
            width = width.max(line_x + run.line_w);
            height = run.line_top + run.line_height;
            lines.push(LineInfo { baseline: run.line_y, top: run.line_top, height: run.line_height, width: run.line_w, x: line_x, start: s, end: e });
        }
        if lines.is_empty() {
            height = lh;
            lines.push(LineInfo { baseline: (lh * 0.78).round(), top: 0.0, height: lh, width: 0.0, x: 0.0, start: 0, end: 0 });
        }
        if let Some(mw) = opts.max_width
            && width > mw + 0.5 {
                truncated = true;
            }
        // Detect ellipsis insertion (glyph count / byte coverage mismatch).
        if !truncated && opts.truncate != Truncate::None {
            let covered: usize = lines.iter().map(|l| l.end.saturating_sub(l.start)).sum();
            truncated = covered + 1 < text.trim_end().len();
        }
        TextLayout { text: text.to_string(), width, height, lines, glyphs, truncated, font }
    }

    /// Rasterize (or fetch) a glyph. `mask` holds alpha glyphs, `color` holds color (emoji) glyphs.
    pub(crate) fn glyph(&mut self, key: CacheKey, mask: &mut Atlas, color: &mut Atlas) -> Option<GlyphEntry> {
        if self.glyph_atlas_generation != mask.generation {
            self.glyphs.clear();
            self.glyph_atlas_generation = mask.generation;
        }
        if let Some(e) = self.glyphs.get(&key) {
            return *e;
        }
        let img = self.swash.get_image_uncached(&mut self.fonts, key);
        let entry = img.and_then(|img| {
            let (w, h) = (img.placement.width, img.placement.height);
            let (region, is_color) = match img.content {
                SwashContent::Mask => {
                    // Mild contrast boost: unhinted text at 1x looks thin compared to Core Text.
                    let data: Vec<u8> = img.data.iter().map(|&a| GAMMA[a as usize]).collect();
                    (mask.insert(w, h, data), false)
                }
                SwashContent::SubpixelMask => {
                    let data: Vec<u8> = img.data.as_chunks::<4>().0.iter().map(|c| GAMMA[c[1] as usize]).collect();
                    (mask.insert(w, h, data), false)
                }
                SwashContent::Color => {
                    // Premultiply.
                    let mut data = img.data.clone();
                    for px in data.as_chunks_mut::<4>().0 {
                        let a = px[3] as u32;
                        px[0] = ((px[0] as u32 * a + 127) / 255) as u8;
                        px[1] = ((px[1] as u32 * a + 127) / 255) as u8;
                        px[2] = ((px[2] as u32 * a + 127) / 255) as u8;
                    }
                    (color.insert(w, h, data), true)
                }
            };
            region.map(|region| GlyphEntry { region, left: img.placement.left, top: img.placement.top, color: is_color })
        });
        if entry.is_none() && self.glyphs.len() > 64 {
            // Atlas full: flush everything; the caller requests a redraw.
            mask.clear();
            self.glyphs.clear();
            self.glyph_atlas_generation = mask.generation;
            return None;
        }
        self.glyphs.insert(key, entry);
        entry
    }
}

/// First family of fontconfig's best match for `pattern` (`fc-match`), if fontconfig is installed.
/// Runs once at start-up, on the thread that builds the text system.
fn fontconfig_match(pattern: &str) -> Option<String> {
    let out = std::process::Command::new("fc-match")
        .args(["-f", "%{family[0]}", pattern])
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .output()
        .ok()?;
    let name = String::from_utf8(out.stdout).ok()?.trim().to_string();
    (out.status.success() && !name.is_empty()).then_some(name)
}

impl Default for TextSystem {
    fn default() -> Self {
        Self::new()
    }
}

static GAMMA: [u8; 256] = {
    // a' = 1 - (1 - a)^1.35  (thickens mid coverage like Core Text's dilation on low DPI)
    let mut t = [0u8; 256];
    let mut i = 0;
    while i < 256 {
        let a = i as f64 / 255.0;
        let inv = 1.0 - a;
        // (1-a)^1.35 ≈ inv * inv^0.35, approximate inv^0.35 with a short series around 0.5
        let p = pow_approx(inv, 1.35);
        let v = 1.0 - p;
        t[i] = (v * 255.0 + 0.5) as u8;
        i += 1;
    }
    t
};

const fn pow_approx(x: f64, y: f64) -> f64 {
    if x <= 0.0 {
        return 0.0;
    }
    // exp(y * ln x) using const-friendly series.
    let ln = ln_approx(x);
    exp_approx(y * ln)
}

const fn ln_approx(x: f64) -> f64 {
    // ln(x) = 2 * atanh((x-1)/(x+1))
    let z = (x - 1.0) / (x + 1.0);
    let z2 = z * z;
    let mut term = z;
    let mut sum = 0.0;
    let mut k = 1.0;
    let mut i = 0;
    while i < 40 {
        sum += term / k;
        term *= z2;
        k += 2.0;
        i += 1;
    }
    2.0 * sum
}

const fn exp_approx(x: f64) -> f64 {
    let mut sum = 1.0;
    let mut term = 1.0;
    let mut i = 1;
    while i < 40 {
        term *= x / i as f64;
        sum += term;
        i += 1;
    }
    sum
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn gamma_monotonic_and_bounded() {
        assert_eq!(GAMMA[0], 0);
        assert_eq!(GAMMA[255], 255);
        for i in 1..256 {
            assert!(GAMMA[i] >= GAMMA[i - 1]);
        }
        assert!(GAMMA[128] > 128);
    }

    #[test]
    fn emphasis_bolds_only_the_matched_characters() {
        let mut ts = TextSystem::new();
        // "D" and "t" emphasised; the first character starting the word used to bold it all.
        for text in ["Draft.docx", "draft notes"] {
            let l = ts.layout_emphasized(text, FontSpec::regular(13.0), TextOpts::unbounded(), vec![(0, 1), (4, 5)]);
            let plain = ts.layout(text, FontSpec::regular(13.0), TextOpts::unbounded());
            let bold = ts.layout(text, FontSpec::bold(13.0), TextOpts::unbounded());
            for (i, g) in l.glyphs.iter().enumerate() {
                let want = if matches!(g.glyph.start, 0 | 4) { &bold } else { &plain };
                let w = &want.glyphs[i].glyph;
                assert!(g.glyph.font_id == w.font_id, "{text}: glyph at byte {} has the wrong weight", g.glyph.start);
            }
        }
    }
}
