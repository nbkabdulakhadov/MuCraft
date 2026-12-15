//! Image resampling: device rows of an image drawn through a matrix.
//!
//! An image smaller on the device than in the file is first averaged down by
//! whole factors, then interpolated bilinearly (or not at all when it is
//! enlarged a lot without `/Interpolate`).

use super::image::Image;
use crate::codec::par_bands;
use crate::geom::{IRect, Matrix};
use std::borrow::Cow;
use std::ops::Range;

/// Where a device column (or row) samples: the two source positions and the
/// weight of the second, of 256.
#[derive(Clone, Copy)]
struct Tap {
    i0: usize,
    i1: usize,
    f: u32,
}

pub struct Sampler<'a> {
    src: Cow<'a, [u8]>,
    w: usize,
    h: usize,
    /// Bytes per pixel, in the source and in the rows made.
    pub n: usize,
    nearest: bool,
    area: IRect,
    /// Source position of a device pixel centre, before the half-pixel
    /// shift: x = m[0]·i + m[1]·j + m[2], y = m[3]·i + m[4]·j + m[5], with
    /// (i, j) relative to the corner of `area`.
    m: [f64; 6],
    /// For upright images: the columns drawn and their taps (byte offsets).
    cols: Option<(Range<usize>, Vec<Tap>)>,
    /// The columns are copied as they are.
    copy_cols: bool,
}

fn tap(pos: f64, len: usize, nearest: bool) -> Tap {
    if nearest {
        let i = (pos as usize).min(len - 1);
        return Tap { i0: i, i1: i, f: 0 };
    }
    let p = (pos - 0.5).clamp(0.0, (len - 1) as f64);
    let i = p as usize;
    let f = ((p - i as f64) * 256.0 + 0.5) as u32;
    if f == 0 {
        Tap { i0: i, i1: i, f: 0 }
    } else {
        Tap { i0: i, i1: (i + 1).min(len - 1), f }
    }
}

/// The part of `0..n` where `0 <= a·i + b < len`.
fn inside(a: f64, b: f64, len: f64, n: usize) -> Range<usize> {
    let ok = |i: usize| (0.0..len).contains(&(a * i as f64 + b));
    if a == 0.0 {
        return if ok(0) { 0..n } else { 0..0 };
    }
    let (p, q) = (-b / a, (len - b) / a);
    let (lo, hi) = (p.min(q), p.max(q));
    if !(hi >= 0.0) || lo > n as f64 {
        return 0..0;
    }
    // Rounding may be off by one either way.
    let mut s = (lo.floor() - 1.0).max(0.0) as usize;
    let mut e = ((hi.ceil() + 2.0).max(0.0) as usize).min(n);
    while s < e && !ok(s) {
        s += 1;
    }
    while e > s && !ok(e - 1) {
        e -= 1;
    }
    s..e
}

impl<'a> Sampler<'a> {
    /// `ctm` maps the unit square (y up) to the device; rows are those of
    /// `area`.
    pub fn new(img: &'a Image, ctm: &Matrix, area: IRect) -> Option<Sampler<'a>> {
        let inv = ctm.invert()?;
        let (w, h, n) = (img.w as usize, img.h as usize, img.n as usize);
        if w == 0 || h == 0 || area.is_empty() || img.data.len() < w * h * n {
            return None;
        }
        let dev_w = (ctm.a * ctm.a + ctm.b * ctm.b).sqrt();
        let dev_h = (ctm.c * ctm.c + ctm.d * ctm.d).sqrt();
        let fx = (w as f32 / dev_w.max(1e-3)).floor().max(1.0) as usize;
        let fy = (h as f32 / dev_h.max(1e-3)).floor().max(1.0) as usize;
        let (src, w1, h1) = if fx >= 2 || fy >= 2 {
            let (d, a, b) = box_shrink(&img.data, w, h, n, fx, fy);
            (Cow::Owned(d), a, b)
        } else {
            (Cow::Borrowed(&img.data[..]), w, h)
        };
        let nearest = (dev_w / w as f32 > 4.0 || dev_h / h as f32 > 4.0) && !img.interpolate;
        let (sw, sh) = (w1 as f64, h1 as f64);
        let upright = ctm.b == 0.0 && ctm.c == 0.0;
        let m = if upright {
            // Straight from the matrix, which is exact where its inverse is not.
            let (a, d) = (ctm.a as f64, ctm.d as f64);
            let x0 = area.x0 as f64 + 0.5 - ctm.e as f64;
            let y0 = area.y0 as f64 + 0.5 - ctm.f as f64;
            [sw / a, 0.0, x0 * sw / a, 0.0, -sh / d, sh - y0 * sh / d]
        } else {
            let (a, b, c, d, e, f) = (inv.a as f64, inv.b as f64, inv.c as f64, inv.d as f64, inv.e as f64, inv.f as f64);
            let (x0, y0) = (area.x0 as f64 + 0.5, area.y0 as f64 + 0.5);
            [a * sw, c * sw, (a * x0 + c * y0 + e) * sw, -b * sh, -d * sh, (1.0 - (b * x0 + d * y0 + f)) * sh]
        };
        let mut s = Sampler { src, w: w1, h: h1, n, nearest, area, m, cols: None, copy_cols: false };
        if upright {
            let r = inside(m[0], m[2], sw, area.width() as usize);
            let taps: Vec<Tap> = r
                .clone()
                .map(|i| {
                    let t = tap(m[0] * i as f64 + m[2], w1, nearest);
                    Tap { i0: t.i0 * n, i1: t.i1 * n, f: t.f }
                })
                .collect();
            s.copy_cols = taps.iter().enumerate().all(|(i, t)| t.f == 0 && t.i0 == taps[0].i0 + i * n);
            s.cols = Some((r, taps));
        }
        Some(s)
    }

    /// The columns of `area` that row `j` of it draws.
    pub fn span(&self, j: usize) -> Range<usize> {
        let (w, h) = (self.w as f64, self.h as f64);
        let m = &self.m;
        let y = m[4] * j as f64 + m[5];
        if let Some((cols, _)) = &self.cols {
            return if y >= 0.0 && y < h { cols.clone() } else { 0..0 };
        }
        let aw = self.area.width() as usize;
        let a = inside(m[0], m[1] * j as f64 + m[2], w, aw);
        let b = inside(m[3], y, h, aw);
        let r = a.start.max(b.start)..a.end.min(b.end);
        if r.start < r.end { r } else { 0..0 }
    }

    /// Makes the pixels of `span(j)`; `tmp` is scratch memory.
    pub fn row(&self, j: usize, span: Range<usize>, out: &mut [u8], tmp: &mut Vec<u16>) {
        match self.n {
            1 => self.row_n::<1>(j, span, out, tmp),
            3 => self.row_n::<3>(j, span, out, tmp),
            _ => self.row_n::<4>(j, span, out, tmp),
        }
    }

    fn row_n<const N: usize>(&self, j: usize, span: Range<usize>, out: &mut [u8], tmp: &mut Vec<u16>) {
        let stride = self.w * N;
        let out = &mut out[..span.len() * N];
        let Some((_, taps)) = &self.cols else { return self.row_affine::<N>(j, span, out) };
        let (Some(first), Some(last)) = (taps.first(), taps.last()) else { return };
        let v = tap(self.m[4] * j as f64 + self.m[5], self.h, self.nearest);
        // The stretch of the source rows that is used (mirrored images run
        // backwards).
        let lo = first.i0.min(last.i0);
        let hi = first.i1.max(last.i1) + N;
        let r0 = &self.src[v.i0 * stride + lo..v.i0 * stride + hi];
        let r1 = &self.src[v.i1 * stride + lo..v.i1 * stride + hi];
        if self.copy_cols {
            if v.f == 0 {
                out.copy_from_slice(&r0[..out.len()]);
            } else {
                for ((o, &a), &b) in out.iter_mut().zip(r0).zip(r1) {
                    *o = ((a as u32 * (256 - v.f) + b as u32 * v.f + 128) >> 8) as u8;
                }
            }
            return;
        }
        if v.f == 0 {
            for (o, t) in out.chunks_exact_mut(N).zip(taps) {
                let (a, b): (&[u8; N], &[u8; N]) = (r0[t.i0 - lo..][..N].try_into().unwrap(), r0[t.i1 - lo..][..N].try_into().unwrap());
                for k in 0..N {
                    o[k] = ((a[k] as u32 * (256 - t.f) + b[k] as u32 * t.f + 128) >> 8) as u8;
                }
            }
            return;
        }
        // Down first, for the whole stretch at once, then across.
        tmp.clear();
        let f = v.f as u16;
        tmp.extend(r0.iter().zip(r1).map(|(&a, &b)| (a as u16).wrapping_mul(256 - f).wrapping_add((b as u16).wrapping_mul(f))));
        for (o, t) in out.chunks_exact_mut(N).zip(taps) {
            let (a, b): (&[u16; N], &[u16; N]) = (tmp[t.i0 - lo..][..N].try_into().unwrap(), tmp[t.i1 - lo..][..N].try_into().unwrap());
            for k in 0..N {
                o[k] = ((a[k] as u32 * (256 - t.f) + b[k] as u32 * t.f + 32768) >> 16) as u8;
            }
        }
    }

    fn row_affine<const N: usize>(&self, j: usize, span: Range<usize>, out: &mut [u8]) {
        let m = &self.m;
        let (x0, y0) = (m[1] * j as f64 + m[2], m[4] * j as f64 + m[5]);
        let px = |x: usize, y: usize| -> &[u8; N] { self.src[(y * self.w + x) * N..][..N].try_into().unwrap() };
        for (i, o) in span.zip(out.chunks_exact_mut(N)) {
            let x = tap(m[0] * i as f64 + x0, self.w, self.nearest);
            let y = tap(m[3] * i as f64 + y0, self.h, self.nearest);
            let (a, b, c, d) = (px(x.i0, y.i0), px(x.i1, y.i0), px(x.i0, y.i1), px(x.i1, y.i1));
            for k in 0..N {
                let top = a[k] as u32 * (256 - x.f) + b[k] as u32 * x.f;
                let bot = c[k] as u32 * (256 - x.f) + d[k] as u32 * x.f;
                o[k] = ((top * (256 - y.f) + bot * y.f + 32768) >> 16) as u8;
            }
        }
    }

    /// Calls `f(row of area, columns, their pixels)` for every row that
    /// draws something, in order; the pixels are made on all cores.
    pub fn rows(&self, mut f: impl FnMut(usize, Range<usize>, &[u8])) {
        let (aw, ah) = (self.area.width() as usize, self.area.height() as usize);
        let stride = aw * self.n;
        // Enough rows at a time to be worth handing out, within the cache.
        let at_once = ((1 << 20) / stride).clamp(1, ah);
        let mut buf = vec![0u8; stride * at_once];
        let min = (1usize << 16).div_ceil(aw);
        for j0 in (0..ah).step_by(at_once) {
            let count = at_once.min(ah - j0);
            par_bands(&mut buf[..count * stride], stride, min, |first, band| {
                let mut tmp = Vec::new();
                for (k, row) in band.chunks_exact_mut(stride).enumerate() {
                    let j = j0 + first + k;
                    let s = self.span(j);
                    self.row(j, s, row, &mut tmp);
                }
            });
            for k in 0..count {
                let s = self.span(j0 + k);
                if !s.is_empty() {
                    let len = s.len() * self.n;
                    f(j0 + k, s, &buf[k * stride..k * stride + len]);
                }
            }
        }
    }
}

/// Averages blocks of `fx` × `fy` pixels.
fn box_shrink(src: &[u8], w: usize, h: usize, n: usize, fx: usize, fy: usize) -> (Vec<u8>, usize, usize) {
    let (ow, oh) = (w.div_ceil(fx), h.div_ceil(fy));
    let mut out = vec![0u8; ow * oh * n];
    let min = (1usize << 16).div_ceil(w * fy);
    par_bands(&mut out, ow * n, min, |first, band| {
        let mut acc = vec![0u32; ow * n];
        for (k, o) in band.chunks_exact_mut(ow * n).enumerate() {
            let y0 = (first + k) * fy;
            let y1 = (y0 + fy).min(h);
            acc.fill(0);
            for row in src[y0 * w * n..y1 * w * n].chunks_exact(w * n) {
                match n {
                    1 => add_row::<1>(&mut acc, row, fx),
                    3 => add_row::<3>(&mut acc, row, fx),
                    _ => add_row::<4>(&mut acc, row, fx),
                }
            }
            // All blocks have the same size but the last.
            let full = ((w / fx) * n).min(ow * n);
            average(&mut o[..full], &acc[..full], (fx * (y1 - y0)) as u32);
            average(&mut o[full..], &acc[full..], ((w % fx).max(1) * (y1 - y0)) as u32);
        }
    });
    (out, ow, oh)
}

#[inline]
fn add_row<const N: usize>(acc: &mut [u32], row: &[u8], fx: usize) {
    #[inline(always)]
    fn go<const N: usize>(acc: &mut [u32], row: &[u8], fx: usize) {
        for (a, block) in acc.chunks_exact_mut(N).zip(row.chunks(fx * N)) {
            for p in block.chunks_exact(N) {
                for k in 0..N {
                    a[k] += p[k] as u32;
                }
            }
        }
    }
    // The usual factors as constants, so the inner loops unroll.
    match fx {
        1 => go::<N>(acc, row, 1),
        2 => go::<N>(acc, row, 2),
        3 => go::<N>(acc, row, 3),
        4 => go::<N>(acc, row, 4),
        _ => go::<N>(acc, row, fx),
    }
}

fn average(out: &mut [u8], acc: &[u32], count: u32) {
    if count <= 1 << 12 {
        // Multiplication by the reciprocal; exact for sums below 2^20.
        let r = (1u64 << 40).div_ceil(count as u64);
        for (o, &a) in out.iter_mut().zip(acc) {
            *o = (((a + count / 2) as u64 * r) >> 40) as u8;
        }
    } else {
        for (o, &a) in out.iter_mut().zip(acc) {
            *o = ((a as u64 + count as u64 / 2) / count as u64) as u8;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    fn image(w: u32, h: u32, n: u8) -> Image {
        let data = (0..w * h * n as u32).map(|i| (i * 37 % 251) as u8).collect();
        Image { w, h, n, data: Arc::new(data), interpolate: true }
    }

    fn draw(img: &Image, ctm: Matrix, area: IRect) -> Vec<(usize, Range<usize>, Vec<u8>)> {
        let mut v = Vec::new();
        Sampler::new(img, &ctm, area).unwrap().rows(|j, s, p| v.push((j, s, p.to_vec())));
        v
    }

    #[test]
    fn same_size_is_a_copy() {
        for n in [1, 3, 4] {
            let img = image(61, 47, n);
            let r = draw(&img, Matrix::new(61.0, 0.0, 0.0, -47.0, 0.0, 47.0), IRect::new(0, 0, 61, 47));
            let all: Vec<u8> = r.iter().flat_map(|x| x.2.clone()).collect();
            assert!(all == *img.data);
            // Upside down, mirrored, and shifted by whole pixels.
            let r = draw(&img, Matrix::new(-61.0, 0.0, 0.0, 47.0, 64.0, 5.0), IRect::new(0, 0, 70, 60));
            assert_eq!((r.len(), r[0].0, r[0].1.clone()), (47, 5, 3..64));
            let n = n as usize;
            assert_eq!(r[0].2[..n], img.data[(47 * 61 - 1) * n..]);
        }
    }

    #[test]
    fn upright_and_general_paths_agree() {
        let img = image(40, 30, 3);
        for (a, d) in [(33.5, -71.25), (97.0, -22.0), (-55.0, 64.5), (13.0, -9.0)] {
            let ctm = Matrix::new(a, 0.0, 0.0, d, 60.3, 80.7);
            let turned = Matrix::new(a, 1e-7, 0.0, d, 60.3, 80.7);
            let area = IRect::new(0, 0, 170, 160);
            let (x, y) = (draw(&img, ctm, area), draw(&img, turned, area));
            assert_eq!(x.len(), y.len());
            for (p, q) in x.iter().zip(&y) {
                assert_eq!((p.0, &p.1), (q.0, &q.1));
                assert!(p.2.iter().zip(&q.2).all(|(a, b)| a.abs_diff(*b) <= 2));
            }
        }
    }

    #[test]
    fn averages() {
        let img = image(101, 57, 4);
        for (fx, fy) in [(2, 2), (3, 1), (5, 7), (1, 4), (200, 100)] {
            let (d, w, h) = box_shrink(&img.data, 101, 57, 4, fx, fy);
            assert_eq!((w, h), (101usize.div_ceil(fx), 57usize.div_ceil(fy)));
            for y in 0..h {
                for x in 0..w {
                    let (mut s, mut c) = (0u32, 0u32);
                    for v in y * fy..((y + 1) * fy).min(57) {
                        for u in x * fx..((x + 1) * fx).min(101) {
                            s += img.data[(v * 101 + u) * 4 + 1] as u32;
                            c += 1;
                        }
                    }
                    assert_eq!(d[(y * w + x) * 4 + 1] as u32, (s + c / 2) / c);
                }
            }
        }
    }
}
