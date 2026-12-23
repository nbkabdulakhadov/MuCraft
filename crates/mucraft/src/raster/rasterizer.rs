//! Anti-aliased scanline rasterizer based on signed-area accumulation.
//!
//! Every edge deposits, per pixel cell it crosses, the signed area it
//! contributes to the right of itself; a running prefix sum along each row
//! then yields exact area coverage. Non-zero winding is approximated by
//! clamping |sum| to 1 (exact away from edges), even-odd by folding the sum.

use super::path::Path;
use crate::geom::{IRect, Matrix};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FillRule {
    NonZero,
    EvenOdd,
}

pub struct Rasterizer {
    acc: Vec<f32>,
    /// Width of the accumulation rows (bbox width + 2 guard cells).
    stride: usize,
    w: usize,
    h: usize,
    pub bbox: IRect,
    /// Per-row touched column range.
    row_min: Vec<u32>,
    row_max: Vec<u32>,
    y_min: usize,
    y_max: usize,
    any: bool,
    cov: Vec<u8>,
}

impl Default for Rasterizer {
    fn default() -> Self {
        Self::new()
    }
}

impl Rasterizer {
    pub fn new() -> Self {
        Rasterizer {
            acc: Vec::new(),
            stride: 0,
            w: 0,
            h: 0,
            bbox: IRect::EMPTY,
            row_min: Vec::new(),
            row_max: Vec::new(),
            y_min: usize::MAX,
            y_max: 0,
            any: false,
            cov: Vec::new(),
        }
    }

    /// Prepares for rasterizing into the device rectangle `bbox`.
    pub fn reset(&mut self, bbox: IRect) {
        self.bbox = bbox;
        self.w = bbox.width().max(0) as usize;
        self.h = bbox.height().max(0) as usize;
        self.stride = self.w + 2;
        let need = self.stride * self.h;
        if self.acc.len() < need {
            // Buffer is kept zeroed between uses; growing appends zeros.
            self.acc.resize(need, 0.0);
        }
        if self.row_min.len() < self.h {
            self.row_min.resize(self.h, u32::MAX);
            self.row_max.resize(self.h, 0);
        }
        self.y_min = usize::MAX;
        self.y_max = 0;
        self.any = false;
    }

    /// Adds a path transformed by `m` (device space).
    pub fn add_path(&mut self, path: &Path, m: &Matrix, tol: f32) {
        if self.w == 0 || self.h == 0 {
            return;
        }
        let ox = self.bbox.x0 as f32;
        let oy = self.bbox.y0 as f32;
        path.flatten(m, tol, &mut |pts, _closed| {
            if pts.len() < 2 {
                return;
            }
            for i in 1..pts.len() {
                let a = pts[i - 1].p;
                let b = pts[i].p;
                self.line(a.x - ox, a.y - oy, b.x - ox, b.y - oy);
            }
            // Implicit close for filling.
            let a = pts[pts.len() - 1].p;
            let b = pts[0].p;
            if a != b {
                self.line(a.x - ox, a.y - oy, b.x - ox, b.y - oy);
            }
        });
    }

    /// Adds a closed polygon given in device coordinates.
    pub fn add_polygon(&mut self, pts: &[(f32, f32)]) {
        if pts.len() < 3 || self.w == 0 || self.h == 0 {
            return;
        }
        let ox = self.bbox.x0 as f32;
        let oy = self.bbox.y0 as f32;
        for i in 0..pts.len() {
            let a = pts[i];
            let b = pts[(i + 1) % pts.len()];
            self.line(a.0 - ox, a.1 - oy, b.0 - ox, b.1 - oy);
        }
    }

    /// Adds a line in bbox-relative coordinates.
    pub fn line(&mut self, x0: f32, y0: f32, x1: f32, y1: f32) {
        if !(x0.is_finite() && y0.is_finite() && x1.is_finite() && y1.is_finite()) {
            return;
        }
        if y0 == y1 {
            return;
        }
        let (dir, x0, y0, x1, y1) = if y0 < y1 { (1.0f32, x0, y0, x1, y1) } else { (-1.0f32, x1, y1, x0, y0) };
        let h = self.h as f32;
        if y1 <= 0.0 || y0 >= h {
            return;
        }
        // Clip vertically.
        let dxdy = (x1 - x0) / (y1 - y0);
        let (mut x0, mut y0, mut x1, mut y1) = (x0, y0, x1, y1);
        if y0 < 0.0 {
            x0 -= y0 * dxdy;
            y0 = 0.0;
        }
        if y1 > h {
            x1 -= (y1 - h) * dxdy;
            y1 = h;
        }
        let w = self.w as f32;
        // Horizontal clipping: left of the box collapses onto x=0, right of it is dropped.
        if x0 >= w && x1 >= w {
            return;
        }
        if x0 <= 0.0 && x1 <= 0.0 {
            self.vline(0.0, y0, y1, dir);
            return;
        }
        // Split at x = 0; what is left may still go past the other side.
        if (x0 < 0.0) != (x1 < 0.0) {
            let ty = y0 + (0.0 - x0) / dxdy;
            let ty = ty.clamp(y0, y1);
            if x0 < 0.0 {
                self.vline(0.0, y0, ty, dir);
                (x0, y0) = (0.0, ty);
            } else {
                self.vline(0.0, ty, y1, dir);
                (x1, y1) = (0.0, ty);
            }
        }
        // Split at x = w (drop the part right of it; but it still matters as
        // a vertical edge at w for nothing to its left, so we can ignore it).
        if (x0 > w) != (x1 > w) {
            let ty = y0 + (w - x0) / dxdy;
            let ty = ty.clamp(y0, y1);
            if x0 > w {
                self.seg(w, ty, x1, y1, dir);
                self.vline(w, y0, ty, dir);
            } else {
                self.seg(x0, y0, w, ty, dir);
                self.vline(w, ty, y1, dir);
            }
            return;
        }
        self.seg(x0, y0, x1, y1, dir);
    }

    #[inline]
    fn touch(&mut self, y: usize, xa: usize, xb: usize) {
        if !self.any {
            self.any = true;
        }
        if y < self.y_min {
            self.y_min = y;
        }
        if y > self.y_max {
            self.y_max = y;
        }
        let rmin = &mut self.row_min[y];
        if (xa as u32) < *rmin {
            *rmin = xa as u32;
        }
        let rmax = &mut self.row_max[y];
        if (xb as u32) > *rmax {
            *rmax = xb as u32;
        }
    }

    /// Vertical line at x (0 <= x <= w) from y0 to y1 (y0 < y1).
    fn vline(&mut self, x: f32, y0: f32, y1: f32, dir: f32) {
        if y1 <= y0 {
            return;
        }
        let xi = (x.floor() as usize).min(self.w);
        let xf = x - xi as f32;
        let ys = y0.floor() as usize;
        let ye = (y1.ceil() as usize).min(self.h);
        for y in ys..ye {
            let dy = (y1.min(y as f32 + 1.0) - y0.max(y as f32)) * dir;
            let base = y * self.stride;
            self.acc[base + xi] += dy * (1.0 - xf);
            self.acc[base + xi + 1] += dy * xf;
            self.touch(y, xi, xi + 1);
        }
    }

    /// General segment fully inside [0,w] x [0,h], y0 < y1.
    fn seg(&mut self, x0: f32, y0: f32, x1: f32, y1: f32, dir: f32) {
        if y1 <= y0 {
            return;
        }
        let wmax = self.w as f32;
        let x0 = x0.clamp(0.0, wmax);
        let x1 = x1.clamp(0.0, wmax);
        let dxdy = (x1 - x0) / (y1 - y0);
        let mut x = x0;
        let ys = y0.floor() as usize;
        let ye = (y1.ceil() as usize).min(self.h);
        let stride = self.stride;
        for y in ys..ye {
            let yf = y as f32;
            let dy = y1.min(yf + 1.0) - y0.max(yf);
            let xnext = (x + dxdy * dy).clamp(0.0, wmax);
            let d = dy * dir;
            let (xa, xb) = if x < xnext { (x, xnext) } else { (xnext, x) };
            let base = y * stride;
            let xa_floor = xa.floor();
            let xai = xa_floor as usize;
            let xb_ceil = xb.ceil();
            let xbi = xb_ceil as usize;
            let acc = &mut self.acc[base..base + stride];
            if xbi <= xai + 1 {
                // Within a single cell.
                let xmf = 0.5 * (x + xnext) - xa_floor;
                acc[xai] += d - d * xmf;
                acc[xai + 1] += d * xmf;
                self.touch(y, xai, xai + 1);
            } else {
                let s = (xb - xa).recip();
                let x0f = xa - xa_floor;
                let a0 = 0.5 * s * (1.0 - x0f) * (1.0 - x0f);
                let x1f = xb - xb_ceil + 1.0;
                let am = 0.5 * s * x1f * x1f;
                acc[xai] += d * a0;
                if xbi == xai + 2 {
                    acc[xai + 1] += d * (1.0 - a0 - am);
                } else {
                    let a1 = s * (1.5 - x0f);
                    acc[xai + 1] += d * (a1 - a0);
                    let ds = d * s;
                    for c in &mut acc[xai + 2..xbi - 1] {
                        *c += ds;
                    }
                    let a2 = a1 + (xbi - xai - 3) as f32 * s;
                    acc[xbi - 1] += d * (1.0 - a2 - am);
                }
                acc[xbi.min(stride - 1)] += d * am;
                self.touch(y, xai, xbi.min(stride - 1));
            }
            x = xnext;
        }
    }

    /// Converts accumulated areas to coverage and calls
    /// `span(y, x, coverage)` (device coordinates) for each row with ink.
    /// Leaves the accumulation buffer zeroed.
    pub fn render(&mut self, rule: FillRule, span: &mut dyn FnMut(i32, i32, &[u8])) {
        if !self.any {
            return;
        }
        let w = self.w;
        let stride = self.stride;
        if self.cov.len() < w {
            self.cov.resize(w, 0);
        }
        let y_end = self.y_max.min(self.h.saturating_sub(1));
        for y in self.y_min..=y_end {
            let rmin = self.row_min[y] as usize;
            if rmin == u32::MAX as usize {
                continue;
            }
            let rmax = (self.row_max[y] as usize).min(stride - 1);
            self.row_min[y] = u32::MAX;
            self.row_max[y] = 0;
            let base = y * stride;
            let row = &mut self.acc[base..base + stride];
            let mut sum = 0f32;
            let start = rmin.min(w);
            let mut first_ink = usize::MAX;
            let mut last_ink = 0usize;
            let end = (rmax + 1).min(w);
            let cov = &mut self.cov;
            for x in start..end {
                sum += row[x];
                row[x] = 0.0;
                let c = coverage(sum, rule);
                cov[x] = c;
                if c != 0 {
                    if first_ink == usize::MAX {
                        first_ink = x;
                    }
                    last_ink = x;
                }
            }
            // Clear guard cells beyond w.
            for c in row.iter_mut().take(rmax + 1).skip(end) {
                *c = 0.0;
            }
            // After the last touched cell the running sum (and coverage) stays constant.
            let tail_cov = if end > start { cov[end - 1] } else { 0 };
            if tail_cov != 0 && end < w {
                for c in &mut cov[end..w] {
                    *c = tail_cov;
                }
                if first_ink == usize::MAX {
                    first_ink = end;
                }
                last_ink = w - 1;
            }
            if first_ink != usize::MAX {
                span(y as i32 + self.bbox.y0, first_ink as i32 + self.bbox.x0, &cov[first_ink..=last_ink]);
            }
        }
        self.any = false;
        self.y_min = usize::MAX;
        self.y_max = 0;
    }
}

#[inline]
fn coverage(sum: f32, rule: FillRule) -> u8 {
    let a = sum.abs();
    let c = match rule {
        FillRule::NonZero => a.min(1.0),
        FillRule::EvenOdd => {
            let f = a % 2.0;
            if f > 1.0 {
                2.0 - f
            } else {
                f
            }
        }
    };
    (c * 255.0 + 0.5) as u8
}

#[cfg(test)]
mod tests {
    use super::*;

    fn total(r: &mut Rasterizer, rule: FillRule) -> f32 {
        let mut t = 0f32;
        r.render(rule, &mut |_, _, c| t += c.iter().map(|&v| v as f32 / 255.0).sum::<f32>());
        t
    }

    #[test]
    fn square_area() {
        let mut r = Rasterizer::new();
        r.reset(IRect::new(0, 0, 20, 20));
        let mut p = Path::new();
        p.rect(2.5, 2.5, 10.0, 10.0);
        r.add_path(&p, &Matrix::IDENTITY, 0.1);
        let a = total(&mut r, FillRule::NonZero);
        assert!((a - 100.0).abs() < 0.6, "{a}");
    }

    #[test]
    fn triangle_area_and_clipping() {
        let mut r = Rasterizer::new();
        r.reset(IRect::new(0, 0, 10, 10));
        // Big triangle extending outside: area within box = 50 (half of 10x10)
        r.add_polygon(&[(-10.0, -10.0), (30.0, 30.0), (-10.0, 30.0)]);
        let a = total(&mut r, FillRule::NonZero);
        assert!((a - 50.0).abs() < 1.0, "{a}");
        // buffer reusable
        r.reset(IRect::new(0, 0, 10, 10));
        r.add_polygon(&[(0.0, 0.0), (10.0, 0.0), (10.0, 10.0), (0.0, 10.0)]);
        let a = total(&mut r, FillRule::NonZero);
        assert!((a - 100.0).abs() < 0.6, "{a}");
    }

    #[test]
    fn even_odd_hole() {
        let mut r = Rasterizer::new();
        r.reset(IRect::new(0, 0, 20, 20));
        r.add_polygon(&[(0.0, 0.0), (20.0, 0.0), (20.0, 20.0), (0.0, 20.0)]);
        r.add_polygon(&[(5.0, 5.0), (15.0, 5.0), (15.0, 15.0), (5.0, 15.0)]);
        let a = total(&mut r, FillRule::EvenOdd);
        assert!((a - 300.0).abs() < 1.0, "{a}");
    }

    #[test]
    fn lines_past_both_sides() {
        // A thin band from far left to far right keeps its slope and its width.
        for (y0, y1) in [(0.0, 100.0), (100.0, 0.0)] {
            let mut r = Rasterizer::new();
            r.reset(IRect { x0: 0, y0: 0, x1: 20, y1: 100 });
            r.add_polygon(&[(-40.0, y0), (60.0, y1), (60.0, y1 + 1.0), (-40.0, y0 + 1.0)]);
            let mut rows = 0;
            r.render(FillRule::NonZero, &mut |y, x, c| {
                let middle = if y1 > y0 { y - 40 } else { 60 - y };
                assert!((x - middle).abs() <= 2 && c.len() <= 3, "row {y}: from {x}, {} wide", c.len());
                rows += 1;
            });
            assert!((20..=22).contains(&rows), "{rows}");
        }
    }

    #[test]
    fn shape_wider_than_box() {
        let mut r = Rasterizer::new();
        r.reset(IRect::new(10, 10, 20, 20));
        r.add_polygon(&[(0.0, 0.0), (100.0, 0.0), (100.0, 100.0), (0.0, 100.0)]);
        let a = total(&mut r, FillRule::NonZero);
        assert!((a - 100.0).abs() < 0.6, "{a}");
    }
}
