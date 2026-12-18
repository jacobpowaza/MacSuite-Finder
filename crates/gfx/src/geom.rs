//! Basic 2D geometry in logical (device-independent) pixels.

use std::ops::{Add, Mul, Sub};

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Point {
    pub x: f32,
    pub y: f32,
}

#[inline]
pub const fn pt(x: f32, y: f32) -> Point {
    Point { x, y }
}

impl Add for Point {
    type Output = Point;
    fn add(self, o: Point) -> Point {
        pt(self.x + o.x, self.y + o.y)
    }
}
impl Sub for Point {
    type Output = Point;
    fn sub(self, o: Point) -> Point {
        pt(self.x - o.x, self.y - o.y)
    }
}
impl Mul<f32> for Point {
    type Output = Point;
    fn mul(self, s: f32) -> Point {
        pt(self.x * s, self.y * s)
    }
}
impl Point {
    pub const ZERO: Point = pt(0.0, 0.0);
    pub const fn new(x: f32, y: f32) -> Point {
        pt(x, y)
    }
    pub fn distance(self, o: Point) -> f32 {
        (self - o).length()
    }
    pub fn lerp(self, o: Point, t: f32) -> Point {
        pt(self.x + (o.x - self.x) * t, self.y + (o.y - self.y) * t)
    }
    pub fn length(self) -> f32 {
        (self.x * self.x + self.y * self.y).sqrt()
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Size {
    pub w: f32,
    pub h: f32,
}

impl Size {
    pub const ZERO: Size = Size { w: 0.0, h: 0.0 };
    pub const fn new(w: f32, h: f32) -> Size {
        Size { w, h }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

#[inline]
pub const fn rect(x: f32, y: f32, w: f32, h: f32) -> Rect {
    Rect { x, y, w, h }
}

impl Rect {
    pub const ZERO: Rect = rect(0.0, 0.0, 0.0, 0.0);

    pub fn from_ltrb(l: f32, t: f32, r: f32, b: f32) -> Rect {
        rect(l, t, (r - l).max(0.0), (b - t).max(0.0))
    }
    pub fn right(&self) -> f32 {
        self.x + self.w
    }
    pub fn bottom(&self) -> f32 {
        self.y + self.h
    }
    pub fn center(&self) -> Point {
        pt(self.x + self.w * 0.5, self.y + self.h * 0.5)
    }
    pub fn origin(&self) -> Point {
        pt(self.x, self.y)
    }
    pub fn size(&self) -> Size {
        Size { w: self.w, h: self.h }
    }
    pub fn contains(&self, p: Point) -> bool {
        p.x >= self.x && p.y >= self.y && p.x < self.right() && p.y < self.bottom()
    }
    pub fn intersects(&self, o: &Rect) -> bool {
        self.x < o.right() && o.x < self.right() && self.y < o.bottom() && o.y < self.bottom()
    }
    pub fn intersect(&self, o: &Rect) -> Rect {
        Rect::from_ltrb(
            self.x.max(o.x),
            self.y.max(o.y),
            self.right().min(o.right()),
            self.bottom().min(o.bottom()),
        )
    }
    pub fn union(&self, o: &Rect) -> Rect {
        if self.w <= 0.0 || self.h <= 0.0 {
            return *o;
        }
        if o.w <= 0.0 || o.h <= 0.0 {
            return *self;
        }
        Rect::from_ltrb(
            self.x.min(o.x),
            self.y.min(o.y),
            self.right().max(o.right()),
            self.bottom().max(o.bottom()),
        )
    }
    pub fn inset(&self, d: f32) -> Rect {
        rect(self.x + d, self.y + d, (self.w - 2.0 * d).max(0.0), (self.h - 2.0 * d).max(0.0))
    }
    pub fn expand(&self, d: f32) -> Rect {
        self.inset(-d)
    }
    pub fn inset_xy(&self, dx: f32, dy: f32) -> Rect {
        rect(self.x + dx, self.y + dy, (self.w - 2.0 * dx).max(0.0), (self.h - 2.0 * dy).max(0.0))
    }
    pub fn offset(&self, dx: f32, dy: f32) -> Rect {
        rect(self.x + dx, self.y + dy, self.w, self.h)
    }
    pub fn is_empty(&self) -> bool {
        self.w <= 0.0 || self.h <= 0.0
    }
    /// Scale the rect about its center.
    pub fn scale_about_center(&self, s: f32) -> Rect {
        let c = self.center();
        rect(c.x - self.w * s * 0.5, c.y - self.h * s * 0.5, self.w * s, self.h * s)
    }
    pub fn lerp(&self, o: &Rect, t: f32) -> Rect {
        rect(
            self.x + (o.x - self.x) * t,
            self.y + (o.y - self.y) * t,
            self.w + (o.w - self.w) * t,
            self.h + (o.h - self.h) * t,
        )
    }
    // ---- rect cutting helpers used for pixel-exact layout ----
    pub fn take_left(&mut self, w: f32) -> Rect {
        let w = w.min(self.w);
        let r = rect(self.x, self.y, w, self.h);
        self.x += w;
        self.w -= w;
        r
    }
    pub fn take_right(&mut self, w: f32) -> Rect {
        let w = w.min(self.w);
        self.w -= w;
        rect(self.x + self.w, self.y, w, self.h)
    }
    pub fn take_top(&mut self, h: f32) -> Rect {
        let h = h.min(self.h);
        let r = rect(self.x, self.y, self.w, h);
        self.y += h;
        self.h -= h;
        r
    }
    pub fn take_bottom(&mut self, h: f32) -> Rect {
        let h = h.min(self.h);
        self.h -= h;
        rect(self.x, self.y + self.h, self.w, h)
    }
    /// Snap edges to the device pixel grid.
    pub fn snap(&self, scale: f32) -> Rect {
        let l = (self.x * scale).round() / scale;
        let t = (self.y * scale).round() / scale;
        let r = (self.right() * scale).round() / scale;
        let b = (self.bottom() * scale).round() / scale;
        Rect::from_ltrb(l, t, r, b)
    }
}

/// Per-corner radii: top-left, top-right, bottom-right, bottom-left.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Radii(pub [f32; 4]);

impl Radii {
    pub const ZERO: Radii = Radii([0.0; 4]);
    pub const fn all(r: f32) -> Radii {
        Radii([r, r, r, r])
    }
    pub const fn top(r: f32) -> Radii {
        Radii([r, r, 0.0, 0.0])
    }
    pub const fn bottom(r: f32) -> Radii {
        Radii([0.0, 0.0, r, r])
    }
    pub fn max(&self) -> f32 {
        self.0.iter().copied().fold(0.0, f32::max)
    }
}

impl From<[f32; 4]> for Radii {
    fn from(r: [f32; 4]) -> Radii {
        Radii(r)
    }
}

impl From<f32> for Radii {
    fn from(r: f32) -> Radii {
        Radii::all(r)
    }
}

/// 2D affine transform: [a c tx; b d ty].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Affine {
    pub a: f32,
    pub b: f32,
    pub c: f32,
    pub d: f32,
    pub tx: f32,
    pub ty: f32,
}

impl Default for Affine {
    fn default() -> Self {
        Affine::IDENTITY
    }
}

impl Affine {
    pub const IDENTITY: Affine = Affine { a: 1.0, b: 0.0, c: 0.0, d: 1.0, tx: 0.0, ty: 0.0 };
    pub fn translate(x: f32, y: f32) -> Affine {
        Affine { tx: x, ty: y, ..Affine::IDENTITY }
    }
    pub fn scale(s: f32) -> Affine {
        Affine { a: s, d: s, ..Affine::IDENTITY }
    }
    pub fn scale_xy(sx: f32, sy: f32) -> Affine {
        Affine { a: sx, d: sy, ..Affine::IDENTITY }
    }
    pub fn rotate(rad: f32) -> Affine {
        let (s, c) = rad.sin_cos();
        Affine { a: c, b: s, c: -s, d: c, tx: 0.0, ty: 0.0 }
    }
    /// Scale about a pivot point.
    pub fn scale_about(s: f32, p: Point) -> Affine {
        Affine::translate(p.x, p.y).then_after(Affine::scale(s)).then_after(Affine::translate(-p.x, -p.y))
    }
    /// `self * o` (apply `o` first, then `self`).
    pub fn then_after(self, o: Affine) -> Affine {
        Affine {
            a: self.a * o.a + self.c * o.b,
            b: self.b * o.a + self.d * o.b,
            c: self.a * o.c + self.c * o.d,
            d: self.b * o.c + self.d * o.d,
            tx: self.a * o.tx + self.c * o.ty + self.tx,
            ty: self.b * o.tx + self.d * o.ty + self.ty,
        }
    }
    pub fn apply(&self, p: Point) -> Point {
        pt(self.a * p.x + self.c * p.y + self.tx, self.b * p.x + self.d * p.y + self.ty)
    }
    pub fn is_identity(&self) -> bool {
        *self == Affine::IDENTITY
    }
    pub fn is_translate_only(&self) -> bool {
        self.a == 1.0 && self.b == 0.0 && self.c == 0.0 && self.d == 1.0
    }
    /// Uniform-ish scale factor (geometric mean of axis scales).
    pub fn scale_factor(&self) -> f32 {
        ((self.a * self.d - self.b * self.c).abs()).sqrt()
    }
    pub fn inverse(&self) -> Option<Affine> {
        let det = self.a * self.d - self.b * self.c;
        if det.abs() < 1e-12 {
            return None;
        }
        let inv = 1.0 / det;
        let a = self.d * inv;
        let b = -self.b * inv;
        let c = -self.c * inv;
        let d = self.a * inv;
        Some(Affine { a, b, c, d, tx: -(a * self.tx + c * self.ty), ty: -(b * self.tx + d * self.ty) })
    }
    /// Axis-aligned bounds of a transformed rect.
    pub fn bounds(&self, r: &Rect) -> Rect {
        let ps = [
            self.apply(pt(r.x, r.y)),
            self.apply(pt(r.right(), r.y)),
            self.apply(pt(r.x, r.bottom())),
            self.apply(pt(r.right(), r.bottom())),
        ];
        let (mut l, mut t, mut rr, mut b) = (f32::MAX, f32::MAX, f32::MIN, f32::MIN);
        for p in ps {
            l = l.min(p.x);
            t = t.min(p.y);
            rr = rr.max(p.x);
            b = b.max(p.y);
        }
        Rect::from_ltrb(l, t, rr, b)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn affine_roundtrip() {
        let m = Affine::scale_about(1.5, pt(10.0, 20.0)).then_after(Affine::rotate(0.3));
        let p = pt(3.0, -7.0);
        let q = m.inverse().unwrap().apply(m.apply(p));
        assert!((p - q).length() < 1e-4);
    }
    #[test]
    fn scale_about_pivot_fixed() {
        let m = Affine::scale_about(2.0, pt(5.0, 5.0));
        assert_eq!(m.apply(pt(5.0, 5.0)), pt(5.0, 5.0));
        assert_eq!(m.apply(pt(6.0, 5.0)), pt(7.0, 5.0));
    }
    #[test]
    fn rect_cutting() {
        let mut r = rect(0.0, 0.0, 100.0, 50.0);
        let l = r.take_left(30.0);
        assert_eq!(l, rect(0.0, 0.0, 30.0, 50.0));
        assert_eq!(r, rect(30.0, 0.0, 70.0, 50.0));
        let b = r.take_bottom(10.0);
        assert_eq!(b, rect(30.0, 40.0, 70.0, 10.0));
    }
}
