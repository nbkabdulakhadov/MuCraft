//! Basic 2-D geometry: points, rectangles and affine matrices.
//!
//! Matrices follow the PDF convention `[a b c d e f]` mapping
//! `(x, y) -> (a*x + c*y + e, b*x + d*y + f)`. `m.concat(&n)` means
//! "apply `m` first, then `n`".

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Point {
    pub x: f32,
    pub y: f32,
}

impl Point {
    #[inline]
    pub const fn new(x: f32, y: f32) -> Self {
        Point { x, y }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Matrix {
    pub a: f32,
    pub b: f32,
    pub c: f32,
    pub d: f32,
    pub e: f32,
    pub f: f32,
}

impl Default for Matrix {
    fn default() -> Self {
        Matrix::IDENTITY
    }
}

impl Matrix {
    pub const IDENTITY: Matrix = Matrix { a: 1.0, b: 0.0, c: 0.0, d: 1.0, e: 0.0, f: 0.0 };

    #[inline]
    pub const fn new(a: f32, b: f32, c: f32, d: f32, e: f32, f: f32) -> Self {
        Matrix { a, b, c, d, e, f }
    }

    pub fn from_array(v: [f32; 6]) -> Self {
        Matrix::new(v[0], v[1], v[2], v[3], v[4], v[5])
    }

    #[inline]
    pub fn translate(tx: f32, ty: f32) -> Self {
        Matrix::new(1.0, 0.0, 0.0, 1.0, tx, ty)
    }

    #[inline]
    pub fn scale(sx: f32, sy: f32) -> Self {
        Matrix::new(sx, 0.0, 0.0, sy, 0.0, 0.0)
    }

    /// Rotation by `deg` degrees (counter-clockwise in a y-up space).
    pub fn rotate(deg: f32) -> Self {
        let mut deg = deg % 360.0;
        if deg < 0.0 {
            deg += 360.0;
        }
        let (s, c) = if deg == 0.0 {
            (0.0, 1.0)
        } else if deg == 90.0 {
            (1.0, 0.0)
        } else if deg == 180.0 {
            (0.0, -1.0)
        } else if deg == 270.0 {
            (-1.0, 0.0)
        } else {
            let r = deg.to_radians();
            (r.sin(), r.cos())
        };
        Matrix::new(c, s, -s, c, 0.0, 0.0)
    }

    /// `self` followed by `m`.
    #[inline]
    pub fn concat(&self, m: &Matrix) -> Matrix {
        Matrix {
            a: self.a * m.a + self.b * m.c,
            b: self.a * m.b + self.b * m.d,
            c: self.c * m.a + self.d * m.c,
            d: self.c * m.b + self.d * m.d,
            e: self.e * m.a + self.f * m.c + m.e,
            f: self.e * m.b + self.f * m.d + m.f,
        }
    }

    /// `m` followed by `self` (i.e. `m.concat(self)`); handy for `cm`.
    #[inline]
    pub fn pre_concat(&self, m: &Matrix) -> Matrix {
        m.concat(self)
    }

    pub fn invert(&self) -> Option<Matrix> {
        let det = self.a as f64 * self.d as f64 - self.b as f64 * self.c as f64;
        if det.abs() < 1e-14 || !det.is_finite() {
            return None;
        }
        let rdet = 1.0 / det;
        let a = self.d as f64 * rdet;
        let b = -self.b as f64 * rdet;
        let c = -self.c as f64 * rdet;
        let d = self.a as f64 * rdet;
        let e = -(self.e as f64) * a - self.f as f64 * c;
        let f = -(self.e as f64) * b - self.f as f64 * d;
        Some(Matrix::new(a as f32, b as f32, c as f32, d as f32, e as f32, f as f32))
    }

    #[inline]
    pub fn transform_point(&self, p: Point) -> Point {
        Point { x: p.x * self.a + p.y * self.c + self.e, y: p.x * self.b + p.y * self.d + self.f }
    }

    #[inline]
    pub fn transform_xy(&self, x: f32, y: f32) -> (f32, f32) {
        (x * self.a + y * self.c + self.e, x * self.b + y * self.d + self.f)
    }

    #[inline]
    pub fn transform_vector(&self, x: f32, y: f32) -> (f32, f32) {
        (x * self.a + y * self.c, x * self.b + y * self.d)
    }

    /// Bounding box of the transformed rectangle.
    pub fn transform_rect(&self, r: &Rect) -> Rect {
        if r.is_empty() {
            return *r;
        }
        if r.is_infinite() {
            return *r;
        }
        let p1 = self.transform_xy(r.x0, r.y0);
        let p2 = self.transform_xy(r.x1, r.y0);
        let p3 = self.transform_xy(r.x0, r.y1);
        let p4 = self.transform_xy(r.x1, r.y1);
        Rect {
            x0: p1.0.min(p2.0).min(p3.0).min(p4.0),
            y0: p1.1.min(p2.1).min(p3.1).min(p4.1),
            x1: p1.0.max(p2.0).max(p3.0).max(p4.0),
            y1: p1.1.max(p2.1).max(p3.1).max(p4.1),
        }
    }

    /// Average scale factor (used for line widths and flatness).
    pub fn expansion(&self) -> f32 {
        ((self.a * self.d - self.b * self.c).abs()).sqrt()
    }

    pub fn max_expansion(&self) -> f32 {
        let x = (self.a * self.a + self.b * self.b).sqrt();
        let y = (self.c * self.c + self.d * self.d).sqrt();
        x.max(y)
    }

    #[inline]
    pub fn is_rectilinear(&self) -> bool {
        (self.b.abs() < 1e-6 && self.c.abs() < 1e-6) || (self.a.abs() < 1e-6 && self.d.abs() < 1e-6)
    }

    pub fn is_finite(&self) -> bool {
        self.a.is_finite()
            && self.b.is_finite()
            && self.c.is_finite()
            && self.d.is_finite()
            && self.e.is_finite()
            && self.f.is_finite()
    }
}

/// Floating point rectangle (x0,y0) - (x1,y1). Empty when x0 >= x1 or y0 >= y1.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rect {
    pub x0: f32,
    pub y0: f32,
    pub x1: f32,
    pub y1: f32,
}

impl Rect {
    pub const EMPTY: Rect = Rect { x0: 0.0, y0: 0.0, x1: 0.0, y1: 0.0 };
    pub const INFINITE: Rect = Rect { x0: -1e30, y0: -1e30, x1: 1e30, y1: 1e30 };

    #[inline]
    pub const fn new(x0: f32, y0: f32, x1: f32, y1: f32) -> Self {
        Rect { x0, y0, x1, y1 }
    }

    /// Normalises corner order.
    pub fn from_corners(a: f32, b: f32, c: f32, d: f32) -> Self {
        Rect { x0: a.min(c), y0: b.min(d), x1: a.max(c), y1: b.max(d) }
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        !(self.x0 < self.x1 && self.y0 < self.y1)
    }

    #[inline]
    pub fn is_infinite(&self) -> bool {
        self.x0 <= -1e29 && self.x1 >= 1e29
    }

    #[inline]
    pub fn width(&self) -> f32 {
        self.x1 - self.x0
    }

    #[inline]
    pub fn height(&self) -> f32 {
        self.y1 - self.y0
    }

    pub fn intersect(&self, o: &Rect) -> Rect {
        Rect { x0: self.x0.max(o.x0), y0: self.y0.max(o.y0), x1: self.x1.min(o.x1), y1: self.y1.min(o.y1) }
    }

    pub fn union(&self, o: &Rect) -> Rect {
        if self.is_empty() {
            return *o;
        }
        if o.is_empty() {
            return *self;
        }
        Rect { x0: self.x0.min(o.x0), y0: self.y0.min(o.y0), x1: self.x1.max(o.x1), y1: self.y1.max(o.y1) }
    }

    /// The smallest rectangle with all of these points.
    pub fn around(points: impl IntoIterator<Item = (f32, f32)>) -> Rect {
        let mut points = points.into_iter();
        let Some((x, y)) = points.next() else { return Rect::EMPTY };
        points.fold(Rect { x0: x, y0: y, x1: x, y1: y }, |mut r, (x, y)| {
            r.include_point(x, y);
            r
        })
    }

    pub fn include_point(&mut self, x: f32, y: f32) {
        self.x0 = self.x0.min(x);
        self.y0 = self.y0.min(y);
        self.x1 = self.x1.max(x);
        self.y1 = self.y1.max(y);
    }

    /// Smallest integer rectangle covering this one.
    pub fn round_out(&self) -> IRect {
        if self.is_empty() {
            return IRect::EMPTY;
        }
        let c = |v: f32| v.clamp(-(1 << 24) as f32, (1 << 24) as f32);
        IRect {
            x0: c((self.x0 + 0.001).floor()) as i32,
            y0: c((self.y0 + 0.001).floor()) as i32,
            x1: c((self.x1 - 0.001).ceil()) as i32,
            y1: c((self.y1 - 0.001).ceil()) as i32,
        }
    }
}

/// Integer pixel rectangle, half-open: [x0, x1) x [y0, y1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct IRect {
    pub x0: i32,
    pub y0: i32,
    pub x1: i32,
    pub y1: i32,
}

impl IRect {
    pub const EMPTY: IRect = IRect { x0: 0, y0: 0, x1: 0, y1: 0 };

    #[inline]
    pub const fn new(x0: i32, y0: i32, x1: i32, y1: i32) -> Self {
        IRect { x0, y0, x1, y1 }
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.x0 >= self.x1 || self.y0 >= self.y1
    }

    #[inline]
    pub fn width(&self) -> i32 {
        (self.x1 - self.x0).max(0)
    }

    #[inline]
    pub fn height(&self) -> i32 {
        (self.y1 - self.y0).max(0)
    }

    pub fn intersect(&self, o: &IRect) -> IRect {
        let r = IRect { x0: self.x0.max(o.x0), y0: self.y0.max(o.y0), x1: self.x1.min(o.x1), y1: self.y1.min(o.y1) };
        if r.is_empty() {
            IRect::EMPTY
        } else {
            r
        }
    }

    pub fn union(&self, o: &IRect) -> IRect {
        if self.is_empty() {
            return *o;
        }
        if o.is_empty() {
            return *self;
        }
        IRect { x0: self.x0.min(o.x0), y0: self.y0.min(o.y0), x1: self.x1.max(o.x1), y1: self.y1.max(o.y1) }
    }

    pub fn to_rect(&self) -> Rect {
        Rect::new(self.x0 as f32, self.y0 as f32, self.x1 as f32, self.y1 as f32)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn concat_and_invert() {
        let m = Matrix::new(2.0, 0.0, 0.0, 3.0, 10.0, 20.0);
        let n = Matrix::rotate(90.0);
        let mn = m.concat(&n);
        let p = mn.transform_xy(1.0, 1.0);
        let q = n.transform_point(m.transform_point(Point::new(1.0, 1.0)));
        assert!((p.0 - q.x).abs() < 1e-5 && (p.1 - q.y).abs() < 1e-5);
        let inv = mn.invert().unwrap();
        let back = inv.transform_xy(p.0, p.1);
        assert!((back.0 - 1.0).abs() < 1e-4 && (back.1 - 1.0).abs() < 1e-4);
    }

    #[test]
    fn rect_ops() {
        let r = Rect::new(0.2, 0.5, 10.5, 3.0);
        assert_eq!(r.round_out(), IRect::new(0, 0, 11, 3));
        assert!(Rect::new(1.0, 1.0, 1.0, 2.0).is_empty());
    }
}
