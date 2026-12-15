//! The little plane geometry that the shape outlines are written with.

use std::ops::{Add, Div, Mul, Sub};

#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub struct Point {
    pub x: f64,
    pub y: f64,
}

#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub struct Vec2 {
    pub x: f64,
    pub y: f64,
}

impl Point {
    pub const ZERO: Point = Point { x: 0.0, y: 0.0 };
    pub fn new(x: f64, y: f64) -> Point {
        Point { x, y }
    }
}

impl From<(f64, f64)> for Point {
    fn from(p: (f64, f64)) -> Point {
        Point { x: p.0, y: p.1 }
    }
}

impl Vec2 {
    pub const ZERO: Vec2 = Vec2 { x: 0.0, y: 0.0 };
    pub fn new(x: f64, y: f64) -> Vec2 {
        Vec2 { x, y }
    }
    pub fn hypot(self) -> f64 {
        self.x.hypot(self.y)
    }
    pub fn hypot2(self) -> f64 {
        self.dot(self)
    }
    pub fn dot(self, o: Vec2) -> f64 {
        self.x * o.x + self.y * o.y
    }
    pub fn normalize(self) -> Vec2 {
        self * (1.0 / self.hypot())
    }
}

impl Sub for Point {
    type Output = Vec2;
    fn sub(self, o: Point) -> Vec2 {
        Vec2 { x: self.x - o.x, y: self.y - o.y }
    }
}

impl Add<Vec2> for Point {
    type Output = Point;
    fn add(self, v: Vec2) -> Point {
        Point { x: self.x + v.x, y: self.y + v.y }
    }
}

impl Sub<Vec2> for Point {
    type Output = Point;
    fn sub(self, v: Vec2) -> Point {
        Point { x: self.x - v.x, y: self.y - v.y }
    }
}

impl Add for Vec2 {
    type Output = Vec2;
    fn add(self, v: Vec2) -> Vec2 {
        Vec2 { x: self.x + v.x, y: self.y + v.y }
    }
}

impl Sub for Vec2 {
    type Output = Vec2;
    fn sub(self, v: Vec2) -> Vec2 {
        Vec2 { x: self.x - v.x, y: self.y - v.y }
    }
}

impl Div<f64> for Vec2 {
    type Output = Vec2;
    fn div(self, k: f64) -> Vec2 {
        Vec2 { x: self.x / k, y: self.y / k }
    }
}

impl Mul<f64> for Vec2 {
    type Output = Vec2;
    fn mul(self, k: f64) -> Vec2 {
        Vec2 { x: self.x * k, y: self.y * k }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub struct Rect {
    pub x0: f64,
    pub y0: f64,
    pub x1: f64,
    pub y1: f64,
}

impl Rect {
    pub fn new(x0: f64, y0: f64, x1: f64, y1: f64) -> Rect {
        Rect { x0, y0, x1, y1 }
    }
    /// With its corners in order.
    pub fn abs(self) -> Rect {
        Rect { x0: self.x0.min(self.x1), y0: self.y0.min(self.y1), x1: self.x0.max(self.x1), y1: self.y0.max(self.y1) }
    }
    pub fn from_points(a: impl Into<Point>, b: impl Into<Point>) -> Rect {
        let (a, b) = (a.into(), b.into());
        Rect::new(a.x, a.y, b.x, b.y).abs()
    }
    /// Grown by `d` on every side.
    pub fn inset(self, d: f64) -> Rect {
        Rect { x0: self.x0 - d, y0: self.y0 - d, x1: self.x1 + d, y1: self.y1 + d }
    }
    pub fn width(self) -> f64 {
        self.x1 - self.x0
    }
    pub fn height(self) -> f64 {
        self.y1 - self.y0
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Affine([f64; 6]);

impl Affine {
    pub const IDENTITY: Affine = Affine([1.0, 0.0, 0.0, 1.0, 0.0, 0.0]);
    pub fn new(c: [f64; 6]) -> Affine {
        Affine(c)
    }
    pub fn scale_non_uniform(x: f64, y: f64) -> Affine {
        Affine([x, 0.0, 0.0, y, 0.0, 0.0])
    }
    pub fn apply(self, p: Point) -> Point {
        let m = self.0;
        Point { x: m[0] * p.x + m[2] * p.y + m[4], y: m[1] * p.x + m[3] * p.y + m[5] }
    }
    pub fn transform_rect_bbox(self, r: Rect) -> Rect {
        let (a, b) = (self.apply(Point::new(r.x0, r.y0)), self.apply(Point::new(r.x1, r.y1)));
        Rect::from_points(a, b)
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum PathEl {
    MoveTo(Point),
    LineTo(Point),
    QuadTo(Point, Point),
    CurveTo(Point, Point, Point),
    ClosePath,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct BezPath(Vec<PathEl>);

impl BezPath {
    pub fn new() -> BezPath {
        BezPath::default()
    }
    pub fn from_vec(v: Vec<PathEl>) -> BezPath {
        BezPath(v)
    }
    pub fn elements(&self) -> &[PathEl] {
        &self.0
    }
    pub fn iter(&self) -> impl Iterator<Item = PathEl> + '_ {
        self.0.iter().copied()
    }
    pub fn extend(&mut self, it: impl Iterator<Item = PathEl>) {
        self.0.extend(it)
    }
    pub fn move_to(&mut self, p: Point) {
        self.0.push(PathEl::MoveTo(p))
    }
    pub fn line_to(&mut self, p: Point) {
        self.0.push(PathEl::LineTo(p))
    }
    pub fn quad_to(&mut self, a: Point, p: Point) {
        self.0.push(PathEl::QuadTo(a, p))
    }
    pub fn curve_to(&mut self, a: Point, b: Point, p: Point) {
        self.0.push(PathEl::CurveTo(a, b, p))
    }
    pub fn close_path(&mut self) {
        self.0.push(PathEl::ClosePath)
    }
    pub fn points(&self) -> Vec<Point> {
        let mut v = Vec::new();
        for e in &self.0 {
            match *e {
                PathEl::MoveTo(p) | PathEl::LineTo(p) => v.push(p),
                PathEl::QuadTo(a, p) => v.extend([a, p]),
                PathEl::CurveTo(a, b, p) => v.extend([a, b, p]),
                PathEl::ClosePath => {}
            }
        }
        v
    }
    pub fn apply_affine(&mut self, m: Affine) {
        for e in &mut self.0 {
            match e {
                PathEl::MoveTo(p) | PathEl::LineTo(p) => *p = m.apply(*p),
                PathEl::QuadTo(a, p) => (*a, *p) = (m.apply(*a), m.apply(*p)),
                PathEl::CurveTo(a, b, p) => (*a, *b, *p) = (m.apply(*a), m.apply(*b), m.apply(*p)),
                PathEl::ClosePath => {}
            }
        }
    }
    /// As a path to draw.
    pub fn to_path(&self) -> crate::raster::path::Path {
        let mut o = crate::raster::path::Path::new();
        for e in &self.0 {
            match *e {
                PathEl::MoveTo(p) => o.move_to(p.x as f32, p.y as f32),
                PathEl::LineTo(p) => o.line_to(p.x as f32, p.y as f32),
                PathEl::QuadTo(a, p) => o.quad_to(a.x as f32, a.y as f32, p.x as f32, p.y as f32),
                PathEl::CurveTo(a, b, p) => o.curve_to(a.x as f32, a.y as f32, b.x as f32, b.y as f32, p.x as f32, p.y as f32),
                PathEl::ClosePath => o.close(),
            }
        }
        o
    }
}

/// Part of an ellipse: centre, radii, start and sweep in radians.
pub struct Arc {
    center: Point,
    radii: Vec2,
    start: f64,
    sweep: f64,
}

impl Arc {
    pub fn new(center: Point, radii: Vec2, start: f64, sweep: f64, _rotation: f64) -> Arc {
        Arc { center, radii, start, sweep }
    }

    /// Cubic curves of at most an eighth of a turn each.
    pub fn to_cubic_beziers(&self, _tolerance: f64, mut f: impl FnMut(Point, Point, Point)) {
        if !self.sweep.is_finite() || !self.start.is_finite() {
            return;
        }
        let sweep = self.sweep.clamp(-1e3, 1e3);
        let n = (sweep.abs() / std::f64::consts::FRAC_PI_4).ceil().max(1.0) as usize;
        let d = sweep / n as f64;
        let k = 4.0 / 3.0 * (d / 4.0).tan();
        let (c, r) = (self.center, self.radii);
        let at = |x: f64, y: f64| Point::new(c.x + r.x * x, c.y + r.y * y);
        for i in 0..n {
            let (s0, c0) = (self.start + d * i as f64).sin_cos();
            let (s1, c1) = (self.start + d * (i + 1) as f64).sin_cos();
            f(at(c0 - k * s0, s0 + k * c0), at(c1 + k * s1, s1 - k * c1), at(c1, s1));
        }
    }
}
