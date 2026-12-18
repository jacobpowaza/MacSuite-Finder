//! Appearance: macOS system colors (light/dark), accent colors, Liquid Glass styles and the
//! measured Tahoe metrics (see `reference/SPEC.md`).

use gfx::{Color, GlassStyle};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Appearance {
    Light,
    #[default]
    Dark,
}

/// The macOS accent colors (System Settings → Appearance → Accent color).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Accent {
    #[default]
    Blue,
    Purple,
    Pink,
    Red,
    Orange,
    Yellow,
    Green,
    Graphite,
}

impl Accent {
    pub fn from_name(s: &str) -> Option<Accent> {
        Some(match s.to_ascii_lowercase().as_str() {
            "blue" => Accent::Blue,
            "purple" => Accent::Purple,
            "pink" => Accent::Pink,
            "red" => Accent::Red,
            "orange" => Accent::Orange,
            "yellow" => Accent::Yellow,
            "green" => Accent::Green,
            "graphite" | "gray" | "grey" | "slate" => Accent::Graphite,
            _ => return None,
        })
    }
}

/// System colors that differ between light and dark.
#[derive(Clone, Copy, Debug)]
pub struct SystemColors {
    pub red: Color,
    pub orange: Color,
    pub yellow: Color,
    pub green: Color,
    pub blue: Color,
    pub purple: Color,
    pub pink: Color,
    pub gray: Color,
    pub brown: Color,
    pub teal: Color,
}

impl SystemColors {
    pub fn for_appearance(a: Appearance) -> SystemColors {
        match a {
            Appearance::Light => SystemColors {
                red: Color::hex(0xFF3B30),
                orange: Color::hex(0xFF9500),
                yellow: Color::hex(0xFFCC00),
                green: Color::hex(0x28CD41),
                blue: Color::hex(0x007AFF),
                purple: Color::hex(0xAF52DE),
                pink: Color::hex(0xFF2D55),
                gray: Color::hex(0x8E8E93),
                brown: Color::hex(0xA2845E),
                teal: Color::hex(0x59ADC4),
            },
            Appearance::Dark => SystemColors {
                red: Color::hex(0xFF453A),
                orange: Color::hex(0xFF9F0A),
                yellow: Color::hex(0xFFD60A),
                green: Color::hex(0x32D74B),
                blue: Color::hex(0x0A84FF),
                purple: Color::hex(0xBF5AF2),
                pink: Color::hex(0xFF375F),
                gray: Color::hex(0x98989D),
                brown: Color::hex(0xAC8E68),
                teal: Color::hex(0x6AC4DC),
            },
        }
    }
}

#[derive(Clone, Debug)]
pub struct Theme {
    pub appearance: Appearance,
    pub accent_kind: Accent,
    pub sys: SystemColors,
    pub accent: Color,
    /// Selected content background when the view has focus (blue fill behind selected rows).
    pub selection: Color,
    /// Selected content background when the view does not have focus.
    pub selection_unfocused: Color,
    pub label: Color,
    pub secondary: Color,
    pub tertiary: Color,
    pub quaternary: Color,
    pub separator: Color,
    pub window_bg: Color,
    pub content_bg: Color,
    pub alt_row: Color,
    pub sidebar_fill: Color,
    pub sidebar_selection: Color,
    pub hover_fill: Color,
    pub control_fill: Color,
    pub control_fill_pressed: Color,
    pub window_rim: Color,
    pub window_outline: Color,
    pub menu_fill: Color,
    pub menu_rim: Color,
    pub text_field_bg: Color,
    pub focus_ring: Color,
    pub disabled: Color,
    pub shadow: Color,
    /// Tint mixed into chrome surfaces from the wallpaper (Tahoe wallpaper tinting).
    pub wallpaper_tint: Color,
}

impl Theme {
    pub fn new(appearance: Appearance, accent_kind: Accent) -> Theme {
        let sys = SystemColors::for_appearance(appearance);
        let dark = appearance == Appearance::Dark;
        let accent = match accent_kind {
            Accent::Blue => sys.blue,
            Accent::Purple => sys.purple,
            Accent::Pink => sys.pink,
            Accent::Red => sys.red,
            Accent::Orange => sys.orange,
            Accent::Yellow => sys.yellow,
            Accent::Green => sys.green,
            Accent::Graphite => sys.gray,
        };
        // selectedContentBackgroundColor: a darker, more saturated variant of the accent.
        let selection = match (accent_kind, dark) {
            (Accent::Blue, true) => Color::hex(0x0058D0),
            (Accent::Blue, false) => Color::hex(0x0063E1),
            (Accent::Graphite, true) => Color::hex(0x5E5E62),
            (Accent::Graphite, false) => Color::hex(0x8C8C8C),
            (_, true) => accent.lerp(Color::BLACK, 0.25),
            (_, false) => accent.lerp(Color::BLACK, 0.12),
        };
        let w = |a: f32| Color::rgba(1.0, 1.0, 1.0, a);
        let b = |a: f32| Color::rgba(0.0, 0.0, 0.0, a);
        if dark {
            Theme {
                appearance,
                accent_kind,
                sys,
                accent,
                selection,
                selection_unfocused: Color::hex(0x464646),
                label: w(0.85),
                secondary: w(0.55),
                tertiary: w(0.25),
                quaternary: w(0.10),
                separator: w(0.10),
                window_bg: Color::hex(0x1E1E1E),
                content_bg: Color::hex(0x1E1E1E),
                // alternatingContentBackgroundColors: #1E1E1E / white 5%.
                alt_row: w(0.05),
                sidebar_fill: Color::rgba(0.11, 0.11, 0.115, 0.72),
                sidebar_selection: w(0.065),
                hover_fill: w(0.06),
                control_fill: w(0.10),
                control_fill_pressed: w(0.18),
                window_rim: w(0.20),
                window_outline: b(0.85),
                menu_fill: Color::rgba(0.16, 0.16, 0.165, 0.86),
                menu_rim: w(0.28),
                text_field_bg: w(0.06),
                focus_ring: accent.with_alpha(0.5),
                disabled: w(0.25),
                shadow: b(0.55),
                wallpaper_tint: Color::rgba(0.5, 0.5, 0.5, 0.0),
            }
        } else {
            Theme {
                appearance,
                accent_kind,
                sys,
                accent,
                selection,
                selection_unfocused: Color::hex(0xDCDCDC),
                label: b(0.85),
                secondary: b(0.50),
                tertiary: b(0.26),
                quaternary: b(0.10),
                separator: b(0.10),
                window_bg: Color::hex(0xFFFFFF),
                content_bg: Color::hex(0xFFFFFF),
                // alternatingContentBackgroundColors: white / #F4F5F5.
                alt_row: Color::hex(0xF4F5F5),
                sidebar_fill: Color::rgba(0.94, 0.94, 0.945, 0.70),
                sidebar_selection: b(0.08),
                hover_fill: b(0.05),
                control_fill: b(0.05),
                control_fill_pressed: b(0.12),
                window_rim: w(0.5),
                window_outline: b(0.22),
                menu_fill: Color::rgba(0.965, 0.965, 0.97, 0.84),
                menu_rim: w(0.7),
                text_field_bg: b(0.04),
                focus_ring: accent.with_alpha(0.5),
                disabled: b(0.25),
                shadow: b(0.30),
                wallpaper_tint: Color::rgba(0.5, 0.5, 0.5, 0.0),
            }
        }
    }

    pub fn is_dark(&self) -> bool {
        self.appearance == Appearance::Dark
    }

    /// Text color on top of an accent/selection fill.
    pub fn on_accent(&self) -> Color {
        Color::WHITE
    }

    /// Glass for toolbar capsules and floating controls ("regular" Liquid Glass).
    pub fn glass_control(&self) -> GlassStyle {
        if self.is_dark() {
            GlassStyle {
                tint: Color::rgba(0.0, 0.0, 0.0, 0.10),
                frost_top: 0.75,
                frost_bottom: 0.75,
                refraction: 7.0,
                edge: 11.0,
                chroma: 0.06,
                saturation: 1.15,
                brightness: -0.012,
                specular: 0.42,
                light_angle: -2.0,
                dark: true,
                ..GlassStyle::default()
            }
        } else {
            GlassStyle {
                tint: Color::rgba(1.0, 1.0, 1.0, 0.42),
                frost_top: 0.8,
                frost_bottom: 0.8,
                refraction: 7.0,
                edge: 11.0,
                chroma: 0.05,
                saturation: 1.12,
                brightness: 0.0,
                specular: 0.75,
                light_angle: -2.0,
                dark: false,
                ..GlassStyle::default()
            }
        }
    }

    /// Glass for the floating sidebar panel (in-window part; the compositor blurs the desktop).
    pub fn glass_sidebar(&self) -> GlassStyle {
        let mut g = self.glass_control();
        g.refraction = 4.0;
        g.edge = 16.0;
        g.specular = if self.is_dark() { 0.35 } else { 0.6 };
        g.tint = self.sidebar_fill;
        g.frost_top = 1.0;
        g.frost_bottom = 1.0;
        g
    }

    /// Glass for menus and popovers.
    pub fn glass_menu(&self) -> GlassStyle {
        let mut g = self.glass_control();
        g.tint = self.menu_fill;
        g.frost_top = 1.0;
        g.frost_bottom = 1.0;
        g.refraction = 3.0;
        g.specular = if self.is_dark() { 0.3 } else { 0.5 };
        g
    }

    /// Tag colors in Finder order.
    pub fn tag_colors(&self) -> [Color; 7] {
        [self.sys.red, self.sys.orange, self.sys.yellow, self.sys.green, self.sys.blue, self.sys.purple, self.sys.gray]
    }
}

/// Measured Tahoe metrics (points). See `reference/SPEC.md`.
pub mod metrics {
    pub const WINDOW_RADIUS: f32 = 26.5;
    pub const TRAFFIC_DIAMETER: f32 = 14.0;
    pub const TRAFFIC_PITCH: f32 = 23.0;
    pub const TRAFFIC_FIRST_CENTER: f32 = 26.0;
    pub const SIDEBAR_INSET: f32 = 8.0;
    pub const SIDEBAR_WIDTH: f32 = 212.0;
    pub const SIDEBAR_MIN_WIDTH: f32 = 140.0;
    pub const SIDEBAR_MAX_WIDTH: f32 = 400.0;
    pub const SIDEBAR_RADIUS: f32 = 18.5;
    pub const SIDEBAR_ROW: f32 = 32.0;
    pub const SIDEBAR_FIRST_BASELINE: f32 = 72.5;
    pub const SIDEBAR_ICON_X: f32 = 28.75;
    pub const SIDEBAR_TEXT_X: f32 = 47.0;
    pub const SIDEBAR_HEADER_X: f32 = 42.0;
    pub const SIDEBAR_SEL_INSET: f32 = 10.0;
    pub const SIDEBAR_SEL_RADIUS: f32 = 8.0;
    pub const TOOLBAR_CONTROL_H: f32 = 36.0;
    pub const TOOLBAR_CONTROL_TOP: f32 = 10.0;
    pub const TOOLBAR_HEIGHT: f32 = 56.0;
    pub const ICON_VIEW_COL: f32 = 114.0;
    pub const ICON_VIEW_ROW: f32 = 116.0;
    pub const ICON_SIZE: f32 = 64.0;
    pub const LIST_ROW: f32 = 20.0;
    pub const LIST_HEADER: f32 = 28.0;
    pub const MENU_ITEM: f32 = 24.0;
    pub const MENU_SEPARATOR: f32 = 11.0;
    pub const MENU_RADIUS: f32 = 12.0;
}
