//! Colors. Values are sRGB-encoded (non-linear) and blending happens in sRGB space,
//! matching how AppKit/Core Animation composite UI on standard displays.

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Color {
    pub r: f32,
    pub g: f32,
    pub b: f32,
    pub a: f32,
}

impl Color {
    pub const TRANSPARENT: Color = Color::rgba(0.0, 0.0, 0.0, 0.0);
    pub const BLACK: Color = Color::rgba(0.0, 0.0, 0.0, 1.0);
    pub const WHITE: Color = Color::rgba(1.0, 1.0, 1.0, 1.0);

    pub const fn rgba(r: f32, g: f32, b: f32, a: f32) -> Color {
        Color { r, g, b, a }
    }
    /// 8-bit sRGB components plus alpha in 0..1.
    pub const fn rgb8a(r: u8, g: u8, b: u8, a: f32) -> Color {
        Color { r: r as f32 / 255.0, g: g as f32 / 255.0, b: b as f32 / 255.0, a }
    }
    pub const fn rgb8(r: u8, g: u8, b: u8) -> Color {
        Color::rgb8a(r, g, b, 1.0)
    }
    /// Parse 0xRRGGBB.
    pub const fn hex(v: u32) -> Color {
        Color::rgb8((v >> 16) as u8, (v >> 8) as u8, v as u8)
    }
    pub const fn gray(v: f32, a: f32) -> Color {
        Color::rgba(v, v, v, a)
    }
    pub fn with_alpha(self, a: f32) -> Color {
        Color { a, ..self }
    }
    pub fn mul_alpha(self, f: f32) -> Color {
        Color { a: self.a * f, ..self }
    }
    pub fn lerp(self, o: Color, t: f32) -> Color {
        Color {
            r: self.r + (o.r - self.r) * t,
            g: self.g + (o.g - self.g) * t,
            b: self.b + (o.b - self.b) * t,
            a: self.a + (o.a - self.a) * t,
        }
    }
    /// Source-over composite of `top` on `self` (straight alpha in/out).
    pub fn over(self, top: Color) -> Color {
        let a = top.a + self.a * (1.0 - top.a);
        if a <= 0.0 {
            return Color::TRANSPARENT;
        }
        let f = |b: f32, t: f32| (t * top.a + b * self.a * (1.0 - top.a)) / a;
        Color { r: f(self.r, top.r), g: f(self.g, top.g), b: f(self.b, top.b), a }
    }
    pub fn premul(self) -> [f32; 4] {
        [self.r * self.a, self.g * self.a, self.b * self.a, self.a]
    }
    pub fn luminance(self) -> f32 {
        0.2126 * self.r + 0.7152 * self.g + 0.0722 * self.b
    }
}
