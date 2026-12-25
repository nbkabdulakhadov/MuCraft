//! Vector paths and curve flattening.

use crate::geom::{Matrix, Point, Rect};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verb {
    Move,
    Line,
    Quad,
    Cubic,
    Close,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Path {
    pub verbs: Vec<Verb>,
    pub pts: Vec<Point>,
}

impl Path {
    pub fn new() -> Self {
        Path::default()
    }

    pub fn clear(&mut self) {
        self.verbs.clear();
        self.pts.clear();
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.verbs.is_empty()
    }

    pub fn current_point(&self) -> Option<Point> {
        if matches!(self.verbs.last(), Some(Verb::Close)) {
            // After closepath the current point is the subpath start.
            return self.subpath_start();
        }
        self.pts.last().copied()
    }

    fn subpath_start(&self) -> Option<Point> {
        let mut pi = self.pts.len();
        for v in self.verbs.iter().rev() {
            match v {
                Verb::Move => return self.pts.get(pi - 1).copied(),
                Verb::Line => pi -= 1,
                Verb::Quad => pi -= 2,
                Verb::Cubic => pi -= 3,
                Verb::Close => {}
            }
        }
        None
    }

    #[inline]
    pub fn move_to(&mut self, x: f32, y: f32) {
        // Collapse consecutive moves.
        if let Some(Verb::Move) = self.verbs.last() {
            *self.pts.last_mut().unwrap() = Point::new(x, y);
            return;
        }
        self.verbs.push(Verb::Move);
        self.pts.push(Point::new(x, y));
    }

    #[inline]
    fn ensure_start(&mut self) {
        if self.verbs.is_empty() {
            self.verbs.push(Verb::Move);
            self.pts.push(Point::new(0.0, 0.0));
        } else if let Some(Verb::Close) = self.verbs.last() {
            let s = self.subpath_start().unwrap_or_default();
            self.verbs.push(Verb::Move);
            self.pts.push(s);
        }
    }

    #[inline]
    pub fn line_to(&mut self, x: f32, y: f32) {
        self.ensure_start();
        self.verbs.push(Verb::Line);
        self.pts.push(Point::new(x, y));
    }

    #[inline]
    pub fn quad_to(&mut self, x1: f32, y1: f32, x: f32, y: f32) {
        self.ensure_start();
        self.verbs.push(Verb::Quad);
        self.pts.push(Point::new(x1, y1));
        self.pts.push(Point::new(x, y));
    }

    #[inline]
    pub fn curve_to(&mut self, x1: f32, y1: f32, x2: f32, y2: f32, x: f32, y: f32) {
        self.ensure_start();
        self.verbs.push(Verb::Cubic);
        self.pts.push(Point::new(x1, y1));
        self.pts.push(Point::new(x2, y2));
        self.pts.push(Point::new(x, y));
    }

    #[inline]
    pub fn close(&mut self) {
        if let Some(v) = self.verbs.last() {
            if *v != Verb::Close {
                self.verbs.push(Verb::Close);
            }
        }
    }

    pub fn rect(&mut self, x: f32, y: f32, w: f32, h: f32) {
        self.move_to(x, y);
        self.line_to(x + w, y);
        self.line_to(x + w, y + h);
        self.line_to(x, y + h);
        self.close();
    }

    /// If the path is a single axis-aligned rectangle, returns it: four
    /// corners, closed or not, the first point said again or not. Moves
    /// after it draw nothing.
    pub fn as_rect(&self) -> Option<Rect> {
        let (mut v, mut p) = (&self.verbs[..], &self.pts[..]);
        while let ([rest @ .., Verb::Move], [pts @ .., _]) = (v, p) {
            (v, p) = (rest, pts);
        }
        if let [rest @ .., Verb::Close] = v {
            v = rest;
        }
        let lines = v.len().wrapping_sub(1);
        if !(3..=5).contains(&lines) || v[0] != Verb::Move || p.len() != v.len() || v[1..].iter().any(|v| *v != Verb::Line) {
            return None;
        }
        while p.len() > 4 && p[p.len() - 1] == p[0] {
            p = &p[..p.len() - 1];
        }
        let [a, b, c, d] = *p else { return None };
        let horiz_first = a.y == b.y && b.x == c.x && c.y == d.y && d.x == a.x;
        let vert_first = a.x == b.x && b.y == c.y && c.x == d.x && d.y == a.y;
        if horiz_first || vert_first {
            Some(Rect::from_corners(a.x, a.y, c.x, c.y))
        } else {
            None
        }
    }

    pub fn transform(&mut self, m: &Matrix) {
        for p in self.pts.iter_mut() {
            *p = m.transform_point(*p);
        }
    }

    pub fn transformed(&self, m: &Matrix) -> Path {
        let mut p = self.clone();
        p.transform(m);
        p
    }

    /// Control-point bounding box (conservative bounds of the curve).
    pub fn bounds(&self) -> Rect {
        let mut it = self.pts.iter();
        let Some(f) = it.next() else { return Rect::EMPTY };
        let mut r = Rect::new(f.x, f.y, f.x, f.y);
        for p in it {
            r.include_point(p.x, p.y);
        }
        r
    }

    /// Bounds of the path after transformation by `m`.
    pub fn transformed_bounds(&self, m: &Matrix) -> Rect {
        let mut it = self.pts.iter();
        let Some(f) = it.next() else { return Rect::EMPTY };
        let (x, y) = m.transform_xy(f.x, f.y);
        let mut r = Rect::new(x, y, x, y);
        for p in it {
            let (x, y) = m.transform_xy(p.x, p.y);
            r.include_point(x, y);
        }
        r
    }

    pub fn append(&mut self, other: &Path) {
        self.verbs.extend_from_slice(&other.verbs);
        self.pts.extend_from_slice(&other.pts);
    }

    /// Takes the first point away, for a piece that goes on from another.
    pub fn drop_start(&mut self) {
        if let Some(Verb::Move) = self.verbs.first() {
            self.verbs.remove(0);
            self.pts.remove(0);
        }
    }

    /// Flattens the path (transformed by `m`) into polylines. `tol` is the
    /// maximum deviation in output units. Calls `sink(points, closed)` per
    /// subpath; points of curve interiors are flagged `smooth`.
    pub fn flatten(&self, m: &Matrix, tol: f32, sink: &mut dyn FnMut(&[FlatPoint], bool)) {
        let mut buf: Vec<FlatPoint> = Vec::with_capacity(64);
        let mut pi = 0usize;
        let mut start = Point::default();
        let mut cur = Point::default();
        let tol = tol.max(0.01);
        for v in &self.verbs {
            match v {
                Verb::Move => {
                    if buf.len() > 0 {
                        sink(&buf, false);
                        buf.clear();
                    }
                    let p = m.transform_point(self.pts[pi]);
                    pi += 1;
                    start = p;
                    cur = p;
                    buf.push(FlatPoint { p, smooth: false });
                }
                Verb::Line => {
                    let p = m.transform_point(self.pts[pi]);
                    pi += 1;
                    if buf.is_empty() {
                        buf.push(FlatPoint { p: cur, smooth: false });
                    }
                    buf.push(FlatPoint { p, smooth: false });
                    cur = p;
                }
                Verb::Quad => {
                    let c = m.transform_point(self.pts[pi]);
                    let p = m.transform_point(self.pts[pi + 1]);
                    pi += 2;
                    if buf.is_empty() {
                        buf.push(FlatPoint { p: cur, smooth: false });
                    }
                    flatten_quad(cur, c, p, tol, &mut buf);
                    cur = p;
                }
                Verb::Cubic => {
                    let c1 = m.transform_point(self.pts[pi]);
                    let c2 = m.transform_point(self.pts[pi + 1]);
                    let p = m.transform_point(self.pts[pi + 2]);
                    pi += 3;
                    if buf.is_empty() {
                        buf.push(FlatPoint { p: cur, smooth: false });
                    }
                    flatten_cubic(cur, c1, c2, p, tol, &mut buf);
                    cur = p;
                }
                Verb::Close => {
                    if !buf.is_empty() {
                        sink(&buf, true);
                        buf.clear();
                    }
                    cur = start;
                }
            }
        }
        if !buf.is_empty() {
            sink(&buf, false);
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct FlatPoint {
    pub p: Point,
    /// True for points inside a flattened curve (no real corner here).
    pub smooth: bool,
}

const MAX_SEGS: f32 = 500.0;

fn flatten_quad(p0: Point, p1: Point, p2: Point, tol: f32, out: &mut Vec<FlatPoint>) {
    let dx = p0.x - 2.0 * p1.x + p2.x;
    let dy = p0.y - 2.0 * p1.y + p2.y;
    let dd = (dx * dx + dy * dy).sqrt();
    let n = ((dd / (4.0 * tol)).sqrt().ceil()).clamp(1.0, MAX_SEGS);
    if !n.is_finite() {
        out.push(FlatPoint { p: p2, smooth: false });
        return;
    }
    let n = n as usize;
    let inv = 1.0 / n as f32;
    for i in 1..n {
        let t = i as f32 * inv;
        let mt = 1.0 - t;
        let a = mt * mt;
        let b = 2.0 * mt * t;
        let c = t * t;
        out.push(FlatPoint {
            p: Point::new(a * p0.x + b * p1.x + c * p2.x, a * p0.y + b * p1.y + c * p2.y),
            smooth: true,
        });
    }
    out.push(FlatPoint { p: p2, smooth: false });
}

fn flatten_cubic(p0: Point, p1: Point, p2: Point, p3: Point, tol: f32, out: &mut Vec<FlatPoint>) {
    let ax = p0.x - 2.0 * p1.x + p2.x;
    let ay = p0.y - 2.0 * p1.y + p2.y;
    let bx = p1.x - 2.0 * p2.x + p3.x;
    let by = p1.y - 2.0 * p2.y + p3.y;
    let dd = (ax * ax + ay * ay).max(bx * bx + by * by).sqrt();
    let n = ((0.75 * dd / tol).sqrt().ceil()).clamp(1.0, MAX_SEGS);
    if !n.is_finite() {
        out.push(FlatPoint { p: p3, smooth: false });
        return;
    }
    let n = n as usize;
    if n == 1 {
        out.push(FlatPoint { p: p3, smooth: false });
        return;
    }
    // Forward differencing.
    let h = 1.0 / n as f32;
    let h2 = h * h;
    let h3 = h2 * h;
    let cx = 3.0 * (p1.x - p0.x);
    let cy = 3.0 * (p1.y - p0.y);
    let bxx = 3.0 * (p2.x - 2.0 * p1.x + p0.x);
    let byy = 3.0 * (p2.y - 2.0 * p1.y + p0.y);
    let axx = p3.x - p0.x - cx - bxx;
    let ayy = p3.y - p0.y - cy - byy;
    let mut x = p0.x;
    let mut y = p0.y;
    let mut d1x = axx * h3 + bxx * h2 + cx * h;
    let mut d1y = ayy * h3 + byy * h2 + cy * h;
    let mut d2x = 6.0 * axx * h3 + 2.0 * bxx * h2;
    let mut d2y = 6.0 * ayy * h3 + 2.0 * byy * h2;
    let d3x = 6.0 * axx * h3;
    let d3y = 6.0 * ayy * h3;
    for _ in 1..n {
        x += d1x;
        y += d1y;
        d1x += d2x;
        d1y += d2y;
        d2x += d3x;
        d2y += d3y;
        out.push(FlatPoint { p: Point::new(x, y), smooth: true });
    }
    out.push(FlatPoint { p: p3, smooth: false });
}

impl crate::font::outline::OutlineSink for Path {
    fn move_to(&mut self, x: f32, y: f32) {
        Path::move_to(self, x, y)
    }
    fn line_to(&mut self, x: f32, y: f32) {
        Path::line_to(self, x, y)
    }
    fn quad_to(&mut self, x1: f32, y1: f32, x: f32, y: f32) {
        Path::quad_to(self, x1, y1, x, y)
    }
    fn curve_to(&mut self, x1: f32, y1: f32, x2: f32, y2: f32, x: f32, y: f32) {
        Path::curve_to(self, x1, y1, x2, y2, x, y)
    }
    fn close(&mut self) {
        Path::close(self)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rect_detection() {
        let mut p = Path::new();
        p.rect(1.0, 2.0, 3.0, 4.0);
        assert_eq!(p.as_rect(), Some(Rect::new(1.0, 2.0, 4.0, 6.0)));
        // The first corner said again, and a move after the end.
        let mut p = Path::new();
        p.move_to(1.0, 2.0);
        for (x, y) in [(1.0, 6.0), (4.0, 6.0), (4.0, 2.0), (1.0, 2.0)] {
            p.line_to(x, y);
        }
        assert_eq!(p.as_rect(), Some(Rect::new(1.0, 2.0, 4.0, 6.0)));
        p.close();
        p.move_to(9.0, 9.0);
        assert_eq!(p.as_rect(), Some(Rect::new(1.0, 2.0, 4.0, 6.0)));
        p.line_to(10.0, 9.0);
        assert_eq!(p.as_rect(), None);
    }

    #[test]
    fn flatten_circleish() {
        let mut p = Path::new();
        p.move_to(0.0, 0.0);
        p.curve_to(0.0, 100.0, 100.0, 100.0, 100.0, 0.0);
        let mut n = 0;
        p.flatten(&Matrix::IDENTITY, 0.25, &mut |pts, _| n += pts.len());
        assert!(n > 5 && n < 100, "{n}");
    }
}
