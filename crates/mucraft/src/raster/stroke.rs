//! Path stroking: converts a stroked path into a union of consistently
//! oriented convex polygons (segment bodies, joins, caps) which are then
//! filled with the non-zero rule. Stroking happens in user space so that
//! non-uniform transforms produce the correct pen shape.

use super::path::{Verb, FlatPoint, Path};
use crate::geom::{Matrix, Point};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum LineCap {
    #[default]
    Butt,
    Round,
    Square,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum LineJoin {
    #[default]
    Miter,
    Round,
    Bevel,
}

#[derive(Debug, Clone, PartialEq)]
pub struct StrokeState {
    pub width: f32,
    pub cap: LineCap,
    pub join: LineJoin,
    pub miter_limit: f32,
    pub dash: Vec<f32>,
    pub dash_phase: f32,
}

impl Default for StrokeState {
    fn default() -> Self {
        StrokeState { width: 1.0, cap: LineCap::Butt, join: LineJoin::Miter, miter_limit: 10.0, dash: Vec::new(), dash_phase: 0.0 }
    }
}

/// Minimum stroke width in device pixels.
pub const MIN_DEVICE_WIDTH: f32 = 1.0;

struct Ctx<'a> {
    hw: f32,
    cap: LineCap,
    join: LineJoin,
    miter_limit: f32,
    m: Matrix,
    /// Device-space radius for arc subdivision.
    r_dev: f32,
    tol: f32,
    poly: Vec<(f32, f32)>,
    emit: &'a mut dyn FnMut(&[(f32, f32)]),
}

impl Ctx<'_> {
    fn flush(&mut self) {
        if self.poly.len() >= 3 {
            // Orientation in user space: make all polygons counter-clockwise.
            let mut area = 0f32;
            let n = self.poly.len();
            for i in 0..n {
                let (x0, y0) = self.poly[i];
                let (x1, y1) = self.poly[(i + 1) % n];
                area += x0 * y1 - x1 * y0;
            }
            if area < 0.0 {
                self.poly.reverse();
            }
            if area.abs() > 1e-12 {
                let m = self.m;
                for p in self.poly.iter_mut() {
                    *p = m.transform_xy(p.0, p.1);
                }
                (self.emit)(&self.poly);
            }
        }
        self.poly.clear();
    }

    fn arc_steps(&self, angle: f32) -> usize {
        if self.r_dev <= self.tol {
            return 2;
        }
        let step = 2.0 * (1.0 - self.tol / self.r_dev).clamp(-1.0, 1.0).acos();
        let step = if step.is_finite() && step > 1e-3 { step } else { 0.1 };
        ((angle.abs() / step).ceil() as usize).clamp(2, 256)
    }

    fn circle(&mut self, c: Point) {
        let n = self.arc_steps(std::f32::consts::TAU).max(8);
        for i in 0..n {
            let a = i as f32 * std::f32::consts::TAU / n as f32;
            self.poly.push((c.x + self.hw * a.cos(), c.y + self.hw * a.sin()));
        }
        self.flush();
    }

    fn quad(&mut self, a: Point, b: Point) {
        let dx = b.x - a.x;
        let dy = b.y - a.y;
        let len = (dx * dx + dy * dy).sqrt();
        if len < 1e-9 {
            return;
        }
        let nx = -dy / len * self.hw;
        let ny = dx / len * self.hw;
        self.poly.extend_from_slice(&[(a.x + nx, a.y + ny), (b.x + nx, b.y + ny), (b.x - nx, b.y - ny), (a.x - nx, a.y - ny)]);
        self.flush();
    }

    fn join_at(&mut self, v: Point, d0: (f32, f32), d1: (f32, f32), smooth: bool) {
        let cross = d0.0 * d1.1 - d0.1 * d1.0;
        let dot = d0.0 * d1.0 + d0.1 * d1.1;
        if cross.abs() < 1e-6 && dot > 0.0 {
            return;
        }
        let hw = self.hw;
        // Outer normals.
        let s = if cross > 0.0 { -1.0 } else { 1.0 };
        let o0 = (-d0.1 * hw * s, d0.0 * hw * s);
        let o1 = (-d1.1 * hw * s, d1.0 * hw * s);
        let join = if smooth { LineJoin::Bevel } else { self.join };
        match join {
            LineJoin::Round => {
                if dot < -0.999 {
                    self.circle(v);
                    return;
                }
                let a0 = o0.1.atan2(o0.0);
                let mut a1 = o1.1.atan2(o1.0);
                // Sweep the short way from a0 to a1.
                let mut da = a1 - a0;
                while da > std::f32::consts::PI {
                    da -= std::f32::consts::TAU;
                }
                while da < -std::f32::consts::PI {
                    da += std::f32::consts::TAU;
                }
                a1 = a0 + da;
                let n = self.arc_steps(da);
                self.poly.push((v.x, v.y));
                for i in 0..=n {
                    let a = a0 + (a1 - a0) * i as f32 / n as f32;
                    self.poly.push((v.x + hw * a.cos(), v.y + hw * a.sin()));
                }
                self.flush();
            }
            LineJoin::Miter => {
                // From the sum of the directions, which stays exact when the
                // line nearly turns back.
                let cos_half = 0.5 * (d0.0 + d1.0).hypot(d0.1 + d1.1);
                if cos_half > 1e-4 && 1.0 / cos_half <= self.miter_limit {
                    let mx = o0.0 + o1.0;
                    let my = o0.1 + o1.1;
                    let ml = (mx * mx + my * my).sqrt();
                    if ml > 1e-9 {
                        let k = hw / cos_half / ml;
                        self.poly.extend_from_slice(&[
                            (v.x, v.y),
                            (v.x + o0.0, v.y + o0.1),
                            (v.x + mx * k, v.y + my * k),
                            (v.x + o1.0, v.y + o1.1),
                        ]);
                        self.flush();
                        return;
                    }
                }
                self.poly.extend_from_slice(&[(v.x, v.y), (v.x + o0.0, v.y + o0.1), (v.x + o1.0, v.y + o1.1)]);
                self.flush();
            }
            LineJoin::Bevel => {
                self.poly.extend_from_slice(&[(v.x, v.y), (v.x + o0.0, v.y + o0.1), (v.x + o1.0, v.y + o1.1)]);
                self.flush();
            }
        }
    }

    /// Cap at `p`, `d` pointing away from the line.
    fn cap_at(&mut self, p: Point, d: (f32, f32)) {
        match self.cap {
            LineCap::Butt => {}
            LineCap::Round => self.circle(p),
            LineCap::Square => {
                let hw = self.hw;
                let nx = -d.1 * hw;
                let ny = d.0 * hw;
                let ex = d.0 * hw;
                let ey = d.1 * hw;
                self.poly.extend_from_slice(&[
                    (p.x + nx, p.y + ny),
                    (p.x + nx + ex, p.y + ny + ey),
                    (p.x - nx + ex, p.y - ny + ey),
                    (p.x - nx, p.y - ny),
                ]);
                self.flush();
            }
        }
    }

    /// Strokes a polyline (already deduplicated).
    fn polyline(&mut self, pts: &[FlatPoint], closed: bool) {
        let n = pts.len();
        if n == 0 {
            return;
        }
        if n == 1 {
            // Only round caps show where a line without length is: others
            // would not know how to turn.
            if self.cap == LineCap::Round {
                self.circle(pts[0].p);
            }
            return;
        }
        let dir = |a: Point, b: Point| -> (f32, f32) {
            let dx = b.x - a.x;
            let dy = b.y - a.y;
            let l = (dx * dx + dy * dy).sqrt();
            if l > 0.0 {
                (dx / l, dy / l)
            } else {
                (1.0, 0.0)
            }
        };
        for i in 1..n {
            self.quad(pts[i - 1].p, pts[i].p);
        }
        for i in 1..n - 1 {
            let d0 = dir(pts[i - 1].p, pts[i].p);
            let d1 = dir(pts[i].p, pts[i + 1].p);
            self.join_at(pts[i].p, d0, d1, pts[i].smooth);
        }
        if closed {
            let closing = (pts[n - 1].p.x - pts[0].p.x).abs() > 1e-9 || (pts[n - 1].p.y - pts[0].p.y).abs() > 1e-9;
            if closing {
                self.quad(pts[n - 1].p, pts[0].p);
                let d0 = dir(pts[n - 2].p, pts[n - 1].p);
                let d1 = dir(pts[n - 1].p, pts[0].p);
                self.join_at(pts[n - 1].p, d0, d1, pts[n - 1].smooth);
                let d2 = dir(pts[0].p, pts[1].p);
                self.join_at(pts[0].p, d1, d2, false);
            } else if n > 2 {
                let d0 = dir(pts[n - 2].p, pts[n - 1].p);
                let d1 = dir(pts[0].p, pts[1].p);
                self.join_at(pts[0].p, d0, d1, false);
            }
        } else {
            let d_start = dir(pts[1].p, pts[0].p);
            let d_end = dir(pts[n - 2].p, pts[n - 1].p);
            self.cap_at(pts[0].p, d_start);
            self.cap_at(pts[n - 1].p, d_end);
        }
    }
}

fn dedup(src: &[FlatPoint], out: &mut Vec<FlatPoint>, eps: f32) {
    out.clear();
    for p in src {
        if let Some(last) = out.last() {
            if (last.p.x - p.p.x).abs() <= eps && (last.p.y - p.p.y).abs() <= eps {
                continue;
            }
        }
        out.push(*p);
    }
}

/// Strokes `path` (user space) with `st` under `ctm`; emits device-space
/// polygons that must be filled with the non-zero rule.
pub fn stroke_path(path: &Path, st: &StrokeState, ctm: &Matrix, tol_dev: f32, emit: &mut dyn FnMut(&[(f32, f32)])) {
    let scale = ctm.expansion().max(1e-9);
    let max_exp = ctm.max_expansion().max(1e-9);
    let mut width = st.width.abs();
    // A zero width means the thinnest visible line (one device pixel); very
    // thin non-zero widths are kept faint but never vanish completely.
    if width == 0.0 || width * scale < MIN_DEVICE_WIDTH * 0.25 {
        width = if width == 0.0 { MIN_DEVICE_WIDTH } else { MIN_DEVICE_WIDTH * 0.25 } / scale;
    }
    let hw = width * 0.5;
    let tol_user = tol_dev / max_exp;
    let mut ctx = Ctx {
        hw,
        cap: st.cap,
        join: st.join,
        miter_limit: st.miter_limit.max(1.0),
        m: *ctm,
        r_dev: hw * max_exp,
        tol: tol_dev,
        poly: Vec::with_capacity(32),
        emit,
    };
    // Long spikes need the true directions of curves at their ends.
    let exact;
    let path = if st.join == LineJoin::Miter && st.miter_limit > 10.0 {
        exact = straight_ends(path);
        &exact
    } else {
        path
    };
    let dash = normalized_dash(&st.dash);
    let eps = (1e-4 / max_exp).max(1e-7);
    let mut clean: Vec<FlatPoint> = Vec::new();
    let mut piece: Vec<FlatPoint> = Vec::new();
    path.flatten(&Matrix::IDENTITY, tol_user, &mut |pts, closed| {
        // A point that nothing is drawn from shows nothing.
        if pts.len() < 2 && !closed {
            return;
        }
        dedup(pts, &mut clean, eps);
        let closed_pts = closed && clean.len() > 1;
        if clean.len() == 1 {
            return ctx.polyline(&clean, false);
        }
        match &dash {
            None => ctx.polyline(&clean, closed_pts),
            Some(d) => {
                let mut pts_all = clean.clone();
                if closed_pts {
                    let first = pts_all[0];
                    pts_all.push(FlatPoint { p: first.p, smooth: false });
                }
                dash_polyline(&pts_all, d, st.dash_phase, &mut piece, &mut |seg| ctx.polyline(seg, false));
            }
        }
    });
}

/// The path with the ends of its curves drawn as short lines along their
/// tangents, for the angles between segments.
fn straight_ends(path: &Path) -> Path {
    let mut out = Path::new();
    let mut pts = path.pts.iter().copied();
    let mut at = Point::new(0.0, 0.0);
    let toward = |a: Point, b: Point| Point::new(a.x + (b.x - a.x) * 0.01, a.y + (b.y - a.y) * 0.01);
    let same = |a: Point, b: Point| a.x == b.x && a.y == b.y;
    for v in &path.verbs {
        match v {
            Verb::Move => {
                at = pts.next().unwrap_or(at);
                out.move_to(at.x, at.y);
            }
            Verb::Line => {
                at = pts.next().unwrap_or(at);
                out.line_to(at.x, at.y);
            }
            Verb::Quad | Verb::Cubic => {
                let a = pts.next().unwrap_or(at);
                let b = if *v == Verb::Cubic { pts.next().unwrap_or(a) } else { a };
                let end = pts.next().unwrap_or(b);
                let first = [a, b, end].into_iter().find(|p| !same(*p, at)).unwrap_or(end);
                let last = [b, a, at].into_iter().find(|p| !same(*p, end)).unwrap_or(at);
                let (p, q) = (toward(at, first), toward(end, last));
                out.line_to(p.x, p.y);
                if *v == Verb::Cubic { out.curve_to(a.x, a.y, b.x, b.y, q.x, q.y) } else { out.quad_to(a.x, a.y, q.x, q.y) }
                out.line_to(end.x, end.y);
                at = end;
            }
            Verb::Close => out.close(),
        }
    }
    out
}

/// How far the stroke of a path goes beyond its points, in device space.
pub fn reach(path: &Path, st: &StrokeState, ctm: &Matrix) -> f32 {
    let half = (st.width.abs() * ctm.max_expansion()).max(1.0);
    let usual = half * st.miter_limit.clamp(1.0, 10.0) + 2.0;
    if st.join != LineJoin::Miter || st.miter_limit <= 10.0 {
        return usual;
    }
    // Long spikes are rare: look where they end.
    let b = path.transformed_bounds(ctm);
    let mut far = usual;
    stroke_path(path, st, ctm, 0.5, &mut |poly| {
        for p in poly {
            far = far.max(b.x0 - p.0).max(p.0 - b.x1).max(b.y0 - p.1).max(p.1 - b.y1);
        }
    });
    if far.is_finite() { far + 2.0 } else { usual }
}

fn normalized_dash(d: &[f32]) -> Option<Vec<f32>> {
    if d.is_empty() || d.iter().any(|v| *v < 0.0 || !v.is_finite()) {
        return None;
    }
    let total: f32 = d.iter().sum();
    if total <= 1e-6 {
        return None;
    }
    let mut v = d.to_vec();
    if v.len() % 2 == 1 {
        v.extend_from_slice(d);
    }
    Some(v)
}

fn dash_polyline(pts: &[FlatPoint], dash: &[f32], phase: f32, piece: &mut Vec<FlatPoint>, out: &mut dyn FnMut(&[FlatPoint])) {
    if pts.is_empty() {
        return;
    }
    let total: f32 = dash.iter().sum();
    let mut phase = phase % total;
    if phase < 0.0 {
        phase += total;
    }
    let mut idx = 0usize;
    while phase >= dash[idx] {
        phase -= dash[idx];
        idx = (idx + 1) % dash.len();
        if dash.iter().all(|v| *v == 0.0) {
            return;
        }
    }
    let mut remaining = dash[idx] - phase;
    let mut on = idx % 2 == 0;
    piece.clear();
    if on {
        piece.push(FlatPoint { p: pts[0].p, smooth: false });
    }
    // Guard against pathological dash arrays with tiny entries on long paths.
    let mut budget: usize = 1_000_000;
    for i in 1..pts.len() {
        let a = pts[i - 1].p;
        let b = pts[i].p;
        let dx = b.x - a.x;
        let dy = b.y - a.y;
        let seg_len = (dx * dx + dy * dy).sqrt();
        let mut t = 0f32;
        while seg_len - t > remaining {
            budget = budget.saturating_sub(1);
            if budget == 0 {
                return;
            }
            t += remaining;
            let f = t / seg_len;
            let p = Point::new(a.x + dx * f, a.y + dy * f);
            if on {
                piece.push(FlatPoint { p, smooth: false });
                if piece.len() == 1 {
                    piece.push(FlatPoint { p, smooth: false });
                }
                emit_piece(piece, (dx / seg_len, dy / seg_len), out);
                piece.clear();
            } else {
                piece.clear();
                piece.push(FlatPoint { p, smooth: false });
            }
            on = !on;
            idx = (idx + 1) % dash.len();
            remaining = dash[idx];
        }
        remaining -= seg_len - t;
        if on {
            piece.push(pts[i]);
        }
    }
    if on && !piece.is_empty() {
        let n = pts.len();
        let d = if n >= 2 {
            let a = pts[n - 2].p;
            let b = pts[n - 1].p;
            let l = ((b.x - a.x).powi(2) + (b.y - a.y).powi(2)).sqrt().max(1e-9);
            ((b.x - a.x) / l, (b.y - a.y) / l)
        } else {
            (1.0, 0.0)
        };
        emit_piece(piece, d, out);
    }
}

fn emit_piece(piece: &mut Vec<FlatPoint>, dir: (f32, f32), out: &mut dyn FnMut(&[FlatPoint])) {
    // Remove duplicates; zero-length pieces become dots oriented along `dir`.
    let mut clean: Vec<FlatPoint> = Vec::with_capacity(piece.len());
    dedup(piece, &mut clean, 1e-7);
    if clean.len() == 1 {
        // Represent a dot as a tiny segment along dir so square caps orient correctly.
        let p = clean[0].p;
        let q = Point::new(p.x + dir.0 * 1e-4, p.y + dir.1 * 1e-4);
        clean.push(FlatPoint { p: q, smooth: false });
    }
    out(&clean);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::geom::IRect;
    use crate::raster::rasterizer::{FillRule, Rasterizer};

    fn area(path: &Path, st: &StrokeState) -> f32 {
        let mut r = Rasterizer::new();
        r.reset(IRect::new(-50, -50, 150, 150));
        stroke_path(path, st, &Matrix::IDENTITY, 0.1, &mut |poly| r.add_polygon(poly));
        let mut t = 0f32;
        r.render(FillRule::NonZero, &mut |_, _, c| t += c.cov.iter().map(|&v| v as f32 / 255.0).sum::<f32>());
        t
    }

    /// Lines without length show with round caps only.
    #[test]
    fn points() {
        for (cap, want) in [(LineCap::Butt, 0.0), (LineCap::Square, 0.0), (LineCap::Round, 78.5)] {
            let st = StrokeState { width: 10.0, cap, ..Default::default() };
            let mut p = Path::new();
            p.move_to(50.0, 50.0);
            assert_eq!(area(&p, &st), 0.0);
            p.close();
            assert!((area(&p, &st) - want).abs() < 2.0);
        }
    }

    /// A mitre is as long as the angle says, at curves too.
    #[test]
    fn long_mitres() {
        let mut p = Path::new();
        p.move_to(100.0, -50.0);
        p.line_to(100.0, 0.0);
        p.curve_to(100.9, -50.0, 150.0, -50.0, 175.0, -25.0);
        let st = StrokeState { width: 10.0, miter_limit: 333.0, ..Default::default() };
        // Half of 10 / sin(half of the angle), from the corner on.
        let want = 5.0 / (0.5 * (0.9f32 / 50.0).atan()).sin();
        let r = reach(&p, &st, &Matrix::IDENTITY);
        assert!((r - want).abs() < 0.03 * want, "{r} {want}");
    }

    #[test]
    fn line_area() {
        let mut p = Path::new();
        p.move_to(0.0, 0.0);
        p.line_to(100.0, 0.0);
        let st = StrokeState { width: 4.0, ..Default::default() };
        let a = area(&p, &st);
        assert!((a - 400.0).abs() < 2.0, "{a}");
        let st = StrokeState { width: 4.0, cap: LineCap::Square, ..Default::default() };
        let a = area(&p, &st);
        assert!((a - 416.0).abs() < 2.0, "{a}");
    }

    #[test]
    fn closed_square_outline() {
        let mut p = Path::new();
        p.rect(0.0, 0.0, 50.0, 50.0);
        let st = StrokeState { width: 2.0, ..Default::default() };
        let a = area(&p, &st);
        // Outer 52x52 minus inner 48x48 = 400.
        assert!((a - 400.0).abs() < 3.0, "{a}");
    }

    #[test]
    fn dashed() {
        let mut p = Path::new();
        p.move_to(0.0, 0.0);
        p.line_to(100.0, 0.0);
        let st = StrokeState { width: 2.0, dash: vec![10.0, 10.0], ..Default::default() };
        let a = area(&p, &st);
        assert!((a - 100.0).abs() < 3.0, "{a}");
    }
}
