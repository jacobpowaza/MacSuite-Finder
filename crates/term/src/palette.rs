//! Colour palettes and colour resolution (16 named colours, the xterm 256-colour cube and
//! grey ramp, and 24-bit truecolor).

use alacritty_terminal::term::color::Colors;
use alacritty_terminal::vte::ansi::{Color as AnsiColor, NamedColor, Rgb as AnsiRgb};

/// An sRGB colour, 8 bits per channel.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct Rgb {
    pub r: u8,
    pub g: u8,
    pub b: u8,
}

impl Rgb {
    pub const fn new(r: u8, g: u8, b: u8) -> Self {
        Self { r, g, b }
    }

    /// Linear interpolation towards `other` (`t` = 0 keeps `self`, 1 gives `other`).
    pub fn mix(self, other: Rgb, t: f32) -> Rgb {
        let l = |a: u8, b: u8| (a as f32 + (b as f32 - a as f32) * t).round().clamp(0.0, 255.0) as u8;
        Rgb::new(l(self.r, other.r), l(self.g, other.g), l(self.b, other.b))
    }

    /// WCAG relative luminance (0 = black, 1 = white).
    pub fn luminance(self) -> f64 {
        fn lin(c: u8) -> f64 {
            let c = c as f64 / 255.0;
            if c <= 0.03928 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) }
        }
        0.2126 * lin(self.r) + 0.7152 * lin(self.g) + 0.0722 * lin(self.b)
    }

    /// WCAG contrast ratio between two colours (1.0 ..= 21.0).
    pub fn contrast(self, other: Rgb) -> f64 {
        let (a, b) = (self.luminance(), other.luminance());
        let (hi, lo) = if a > b { (a, b) } else { (b, a) };
        (hi + 0.05) / (lo + 0.05)
    }
}

impl From<AnsiRgb> for Rgb {
    fn from(c: AnsiRgb) -> Self {
        Rgb::new(c.r, c.g, c.b)
    }
}

impl From<Rgb> for AnsiRgb {
    fn from(c: Rgb) -> Self {
        AnsiRgb { r: c.r, g: c.g, b: c.b }
    }
}

/// The colours a terminal draws with. Index 0–15 of [`Palette::ansi`] are black, red, green,
/// yellow, blue, magenta, cyan, white, then their bright variants.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Palette {
    pub ansi: [Rgb; 16],
    pub foreground: Rgb,
    pub background: Rgb,
    /// Block cursor fill colour.
    pub cursor: Rgb,
    /// Text colour drawn inside a block cursor.
    pub cursor_text: Rgb,
    /// Draw bold text in the bright variant of colours 0–7 (Terminal.app's
    /// "Use bright colors for bold text", on by default).
    pub bold_is_bright: bool,
}

/// macOS Terminal.app's standard ANSI colours (Basic profile).
const TERMINAL_APP_ANSI: [Rgb; 16] = [
    Rgb::new(0, 0, 0),
    Rgb::new(194, 54, 33),
    Rgb::new(37, 188, 36),
    Rgb::new(173, 173, 39),
    Rgb::new(73, 46, 225),
    Rgb::new(211, 56, 211),
    Rgb::new(51, 187, 200),
    Rgb::new(203, 204, 205),
    Rgb::new(129, 131, 131),
    Rgb::new(252, 57, 31),
    Rgb::new(49, 231, 34),
    Rgb::new(234, 236, 35),
    Rgb::new(88, 51, 255),
    Rgb::new(249, 53, 248),
    Rgb::new(20, 240, 240),
    Rgb::new(233, 235, 235),
];

impl Palette {
    /// Light appearance: Terminal.app's Basic profile (black on white, grey block cursor), with
    /// green, yellow, cyan and their bright variants darkened just enough to stay legible on white.
    pub fn light() -> Self {
        let mut ansi = TERMINAL_APP_ANSI;
        ansi[2] = Rgb::new(30, 160, 30); // green
        ansi[3] = Rgb::new(153, 152, 0); // yellow
        ansi[6] = Rgb::new(20, 155, 170); // cyan
        ansi[10] = Rgb::new(32, 168, 22); // bright green
        ansi[11] = Rgb::new(178, 170, 0); // bright yellow
        ansi[14] = Rgb::new(0, 166, 178); // bright cyan
        ansi[15] = Rgb::new(198, 200, 200); // bright white (still visible on white)
        Palette {
            ansi,
            foreground: Rgb::new(0, 0, 0),
            background: Rgb::new(255, 255, 255),
            cursor: Rgb::new(146, 146, 146),
            cursor_text: Rgb::new(255, 255, 255),
            bold_is_bright: true,
        }
    }

    /// Dark appearance: Terminal.app's Basic profile in Dark Mode (near-white on #1E1E1E), with
    /// the blues lifted so they keep at least 3:1 contrast on the dark background.
    pub fn dark() -> Self {
        let mut ansi = TERMINAL_APP_ANSI;
        ansi[4] = Rgb::new(100, 110, 255); // blue
        ansi[12] = Rgb::new(130, 140, 255); // bright blue
        Palette {
            ansi,
            foreground: Rgb::new(242, 242, 242),
            background: Rgb::new(30, 30, 30),
            cursor: Rgb::new(160, 160, 160),
            cursor_text: Rgb::new(30, 30, 30),
            bold_is_bright: true,
        }
    }

    /// Colour for an xterm 256-colour index: 0–15 from [`Palette::ansi`], 16–231 the 6×6×6
    /// cube, 232–255 the grey ramp.
    pub fn indexed(&self, index: u8) -> Rgb {
        match index {
            0..=15 => self.ansi[index as usize],
            16..=231 => {
                let i = index - 16;
                let step = |v: u8| if v == 0 { 0 } else { 55 + v * 40 };
                Rgb::new(step(i / 36), step((i / 6) % 6), step(i % 6))
            }
            _ => {
                let v = 8 + (index - 232) * 10;
                Rgb::new(v, v, v)
            }
        }
    }
}

impl Default for Palette {
    fn default() -> Self {
        Palette::light()
    }
}

/// Fraction of the way a dim (SGR 2) foreground moves towards the background.
const DIM_TOWARDS_BG: f32 = 0.4;

/// Resolves terminal colours, honouring OSC 4/10/11/12 overrides stored in `colors`.
pub(crate) struct Resolver<'a> {
    pub palette: &'a Palette,
    pub colors: &'a Colors,
}

impl Resolver<'_> {
    /// Colour for a slot of alacritty's colour table (0–255 indexed, 256 fg, 257 bg, 258 cursor).
    pub fn slot(&self, index: usize) -> Rgb {
        if let Some(c) = self.colors[index] {
            return c.into();
        }
        match index {
            0..=255 => self.palette.indexed(index as u8),
            256 => self.palette.foreground,
            257 => self.palette.background,
            258 => self.palette.cursor,
            _ => self.palette.foreground,
        }
    }

    pub fn named(&self, n: NamedColor) -> Rgb {
        match n {
            NamedColor::Foreground | NamedColor::BrightForeground => self.slot(256),
            NamedColor::Background => self.slot(257),
            NamedColor::Cursor => self.slot(258),
            NamedColor::DimForeground => self.slot(256).mix(self.slot(257), DIM_TOWARDS_BG),
            NamedColor::DimBlack
            | NamedColor::DimRed
            | NamedColor::DimGreen
            | NamedColor::DimYellow
            | NamedColor::DimBlue
            | NamedColor::DimMagenta
            | NamedColor::DimCyan
            | NamedColor::DimWhite => {
                let base = n as usize - NamedColor::DimBlack as usize;
                self.slot(base).mix(self.slot(257), DIM_TOWARDS_BG)
            }
            other => self.slot(other as usize),
        }
    }

    /// Foreground colour, applying bold-as-bright for the eight base colours.
    pub fn fg(&self, c: AnsiColor, bold: bool) -> Rgb {
        let bright = bold && self.palette.bold_is_bright;
        match c {
            AnsiColor::Spec(rgb) => rgb.into(),
            AnsiColor::Indexed(i) if bright && i < 8 => self.slot(i as usize + 8),
            AnsiColor::Indexed(i) => self.slot(i as usize),
            AnsiColor::Named(n) if bright && (n as usize) < 8 => self.slot(n as usize + 8),
            AnsiColor::Named(n) => self.named(n),
        }
    }

    pub fn bg(&self, c: AnsiColor) -> Rgb {
        match c {
            AnsiColor::Spec(rgb) => rgb.into(),
            AnsiColor::Indexed(i) => self.slot(i as usize),
            AnsiColor::Named(n) => self.named(n),
        }
    }

    pub fn dim(&self, fg: Rgb, bg: Rgb) -> Rgb {
        fg.mix(bg, DIM_TOWARDS_BG)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cube_and_greys_match_xterm() {
        let p = Palette::light();
        assert_eq!(p.indexed(16), Rgb::new(0, 0, 0));
        assert_eq!(p.indexed(21), Rgb::new(0, 0, 255));
        assert_eq!(p.indexed(196), Rgb::new(255, 0, 0));
        assert_eq!(p.indexed(231), Rgb::new(255, 255, 255));
        assert_eq!(p.indexed(110), Rgb::new(135, 175, 215));
        assert_eq!(p.indexed(232), Rgb::new(8, 8, 8));
        assert_eq!(p.indexed(255), Rgb::new(238, 238, 238));
        assert_eq!(p.indexed(1), p.ansi[1]);
    }

    #[test]
    fn base_colours_are_legible() {
        // Colours 1–6 (red … cyan) must reach 3:1 on both backgrounds;
        // foreground text must reach 7:1 on both.
        let light = Palette::light();
        let dark = Palette::dark();
        for i in 1..=6 {
            let cl = light.ansi[i].contrast(light.background);
            let cd = dark.ansi[i].contrast(dark.background);
            assert!(cl >= 3.0, "light colour {i} contrast {cl:.2}");
            assert!(cd >= 3.0, "dark colour {i} contrast {cd:.2}");
        }
        assert!(light.foreground.contrast(light.background) >= 7.0);
        assert!(dark.foreground.contrast(dark.background) >= 7.0);
    }
}
