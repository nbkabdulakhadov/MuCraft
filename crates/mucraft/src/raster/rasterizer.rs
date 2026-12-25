//! Anti-aliased scanline rasterizer based on signed-area accumulation.
//!
//! Every edge deposits, per pixel cell it crosses, the signed area it
//! contributes to the right of itself; a running prefix sum along each row
//! then yields exact area coverage. Non-zero winding is approximated by
//! clamping |sum| to 1 (exact away from edges), even-odd by folding the sum.
//!
//! Rows remember which blocks of cells have a deposit: between them the sum,
//! and so the coverage, stays the same. Large shapes are done in bands of
//! rows, so that the cells stay in the processor's cache.

use super::path::Path;
use crate::geom::{IRect, Matrix};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FillRule {
    NonZero,
    EvenOdd,
}

/// Cells of a block.
const BLOCK: usize = 16;
/// Shapes with more cells than this are done in bands that have about
/// `BAND` of them.
const LARGE: usize = 1 << 20;
const BAND: usize = 1 << 18;
/// Runs of full coverage from this length on are told apart.
const RUN: usize = 32;

/// The coverage of pixels that follow each other in a row.
pub struct Cover<'a> {
    pub cov: &'a [u8],
    /// All of them are covered fully.
    pub full: bool,
}

#[derive(Default)]
pub struct Rasterizer {
    /// Cells of the rows of the shape, or of one band.
    acc: Vec<f32>,
    /// Width of the accumulation rows (bbox width + 2 guard cells).
    stride: usize,
    w: usize,
    /// Rows of the shape, or of a band.
    h: usize,
    pub bbox: IRect,
    /// For each row a bit for each of its blocks, in `words` numbers.
    marks: Vec<u64>,
    words: usize,
    y_min: usize,
    y_max: usize,
    cov: Vec<u8>,
    /// Bytes of 255.
    full: Vec<u8>,
    /// The lines that touch each band of a large shape, and how many bands
    /// there are (0: the shape is not large).
    bands: Vec<Vec<[f32; 4]>>,
    count: usize,
}

impl Rasterizer {
    pub fn new() -> Self {
        Self::default()
    }

    /// Prepares for rasterizing into the device rectangle `bbox`.
    pub fn reset(&mut self, bbox: IRect) {
        self.bbox = bbox;
        self.w = bbox.width().max(0) as usize;
        self.h = bbox.height().max(0) as usize;
        self.stride = self.w + 2;
        self.words = self.stride.div_ceil(BLOCK * 64);
        self.count = 0;
        if self.stride * self.h > LARGE {
            let rows = (BAND / self.stride).max(1);
            self.count = self.h.div_ceil(rows);
            self.h = rows;
            if self.bands.len() < self.count {
                self.bands.resize_with(self.count, Vec::new);
            }
        }
        // Both are kept zeroed between uses.
        let need = self.stride * self.h;
        if self.acc.len() < need {
            self.acc = vec![0.0; need];
        }
        if self.marks.len() < self.words * self.h {
            self.marks.resize(self.words * self.h, 0);
        }
        self.y_min = usize::MAX;
        self.y_max = 0;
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
        if !(x0.is_finite() && y0.is_finite() && x1.is_finite() && y1.is_finite()) || y0 == y1 {
            return;
        }
        if self.count == 0 {
            return self.deposit(x0, y0, x1, y1);
        }
        let (top, end) = (y0.min(y1), y0.max(y1));
        if end <= 0.0 || x0.min(x1) >= self.w as f32 {
            return;
        }
        let first = (top.max(0.0) as usize) / self.h;
        let last = (end.ceil() as usize - 1) / self.h;
        for b in self.bands[..self.count].iter_mut().take(last + 1).skip(first) {
            b.push([x0, y0, x1, y1]);
        }
    }

    /// Adds a line to the cells.
    fn deposit(&mut self, x0: f32, y0: f32, x1: f32, y1: f32) {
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

    /// Notes a deposit in the cells from `xa` to `xb` of a row.
    #[inline]
    fn touch(&mut self, y: usize, xa: usize, xb: usize) {
        self.y_min = self.y_min.min(y);
        self.y_max = self.y_max.max(y);
        let (a, b) = (xa / BLOCK, xb / BLOCK);
        let row = &mut self.marks[y * self.words..(y + 1) * self.words];
        let (from, to) = (!0u64 << (a % 64), !0u64 >> (63 - b % 64));
        if a / 64 == b / 64 {
            row[a / 64] |= from & to;
        } else {
            row[a / 64] |= from;
            row[a / 64 + 1..b / 64].fill(!0);
            row[b / 64] |= to;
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

    /// Converts accumulated areas to coverage and calls `span(y, x, coverage)`
    /// (device coordinates) for the parts of rows that have some, from left to
    /// right. Leaves the accumulation buffer zeroed.
    pub fn render(&mut self, rule: FillRule, span: &mut dyn FnMut(i32, i32, Cover)) {
        if self.cov.len() < self.stride + BLOCK {
            self.cov.resize(self.stride + BLOCK, 0);
            self.full.resize(self.stride + BLOCK, 255);
        }
        if self.count == 0 {
            return self.rows(rule, self.bbox.y0, span);
        }
        for b in 0..self.count {
            let mut lines = std::mem::take(&mut self.bands[b]);
            let top = (b * self.h) as f32;
            for [x0, y0, x1, y1] in lines.drain(..) {
                self.deposit(x0, y0 - top, x1, y1 - top);
            }
            self.bands[b] = lines;
            // The last band may be longer than the shape.
            self.rows(rule, self.bbox.y0 + (b * self.h) as i32, span);
        }
    }

    /// The rows that are in the cells, of which the first is `top`.
    fn rows(&mut self, rule: FillRule, top: i32, span: &mut dyn FnMut(i32, i32, Cover)) {
        if self.y_min == usize::MAX {
            return;
        }
        let (w, words, left) = (self.w, self.words, self.bbox.x0);
        for y in self.y_min..=self.y_max.min(self.h - 1) {
            let device = y as i32 + top;
            if device >= self.bbox.y1 {
                self.marks[y * words..(y + 1) * words].fill(0);
                self.acc[y * self.stride..(y + 1) * self.stride].fill(0.0);
                continue;
            }
            let row = &mut self.acc[y * self.stride..(y + 1) * self.stride];
            let (cov, full) = (&mut self.cov[..], &self.full[..]);
            // Without what is not covered at both ends.
            let mut emit = |cov: &[u8], x: usize, full: bool| {
                let Some(a) = cov.iter().position(|c| *c != 0) else { return };
                let b = cov.iter().rposition(|c| *c != 0).unwrap_or(a);
                span(device, (x + a) as i32 + left, Cover { cov: &cov[a..=b], full });
            };
            let mut sum = 0f32;
            // What is in `cov` and was not given away yet.
            let (mut from, mut at) = (0, 0);
            // The coverage stays the same from `at` to `to`.
            let mut gap = |cov: &mut [u8], at: &mut usize, to: usize, sum: f32| {
                if to <= *at {
                    return;
                }
                let c = coverage(sum, rule);
                if c != 0 && (c != 255 || to - *at < RUN) {
                    cov[*at..to].fill(c);
                } else {
                    emit(&cov[from..*at], from, false);
                    if c != 0 {
                        emit(&full[*at..to], *at, true);
                    }
                    from = to;
                }
                *at = to;
            };
            for k in 0..words {
                let mut m = std::mem::take(&mut self.marks[y * words + k]);
                while m != 0 {
                    let x = (k * 64 + m.trailing_zeros() as usize) * BLOCK;
                    m &= m - 1;
                    gap(cov, &mut at, x.min(w), sum);
                    let mut sums = [0f32; BLOCK];
                    let cells = &mut row[x..(x + BLOCK).min(self.stride)];
                    for (s, c) in sums.iter_mut().zip(cells) {
                        sum += std::mem::take(c);
                        *s = sum;
                    }
                    covers(&sums, rule, (&mut cov[x..x + BLOCK]).try_into().unwrap());
                    at = (x + BLOCK).min(w);
                }
            }
            gap(cov, &mut at, w, sum);
            emit(&cov[from..at], from, false);
        }
        self.y_min = usize::MAX;
        self.y_max = 0;
    }
}

/// The coverage of a pixel with this area.
#[inline(always)]
fn coverage(sum: f32, rule: FillRule) -> u8 {
    let a = sum.abs();
    let c = match rule {
        FillRule::NonZero => a.min(1.0),
        FillRule::EvenOdd => {
            let f = a - 2.0 * (a * 0.5) as i32 as f32;
            f.min(2.0 - f)
        }
    };
    (c * 255.0 + 0.5) as u8
}

/// The coverage of a block.
#[inline]
fn covers(sums: &[f32; BLOCK], rule: FillRule, out: &mut [u8; BLOCK]) {
    match rule {
        FillRule::NonZero => out.iter_mut().zip(sums).for_each(|(o, s)| *o = coverage(*s, FillRule::NonZero)),
        FillRule::EvenOdd => out.iter_mut().zip(sums).for_each(|(o, s)| *o = coverage(*s, FillRule::EvenOdd)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn total(r: &mut Rasterizer, rule: FillRule) -> f32 {
        let mut t = 0f32;
        r.render(rule, &mut |_, _, c| t += c.cov.iter().map(|&v| v as f32 / 255.0).sum::<f32>());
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
                assert!((x - middle).abs() <= 2 && c.cov.len() <= 3, "row {y}: from {x}, {} wide", c.cov.len());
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
