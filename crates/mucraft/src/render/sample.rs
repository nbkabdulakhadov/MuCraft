//! Image resampling: device rows of an image drawn through a matrix.
//!
//! Every device pixel of an image that is made smaller is the average of the
//! source pixels under it; enlarged ones are interpolated bilinearly (or not
//! at all when enlarged a lot without `/Interpolate`). Images that are
//! turned or skewed are averaged down by whole factors, then interpolated.

use super::image::Image;
use crate::codec::par_bands;
use crate::util::wide;
use crate::geom::{IRect, Matrix};
use std::borrow::Cow;
use std::ops::Range;
use std::sync::Arc;

/// Source pixels and weights, adding up to 256, of every device column (or
/// row) of an upright image.
struct Axis {
    /// First source pixel and range of weights.
    taps: Vec<(u32, u32, u32)>,
    weights: Vec<u16>,
}

impl Axis {
    /// For the device positions `r`, the centres of which are at `a·i + b`
    /// in a source of `len` pixels. With `cover`, what is beside the source
    /// counts as nothing: the weights add up to the share of the pixel that
    /// is covered.
    fn new(r: Range<usize>, a: f64, b: f64, len: usize, nearest: bool, cover: bool) -> Axis {
        let mut s = Axis { taps: Vec::with_capacity(r.len()), weights: Vec::new() };
        let half = a.abs() / 2.0;
        for i in r {
            let p = a * i as f64 + b;
            let first = s.weights.len() as u32;
            if half <= 0.5 || nearest {
                let t = tap(p, len, nearest);
                if t.f < 256 {
                    s.weights.push(256 - t.f as u16);
                }
                if t.f > 0 {
                    s.weights.push(t.f as u16);
                }
                s.taps.push((if t.f < 256 { t.i0 } else { t.i1 } as u32, first, s.weights.len() as u32));
                continue;
            }
            let (lo, hi) = ((p - half).max(0.0), (p + half).min(len as f64));
            let whole = if cover { a.abs() } else { hi - lo };
            // Cumulative shares, rounded, so that the weights add up.
            let share = |x: f64| ((x.clamp(lo, hi.max(lo)) - lo) / whole * 256.0 + 0.5) as u16;
            let mut start = (lo as usize).min(len - 1);
            while start + 1 < len && (start as f64) + 1.0 < hi && share(start as f64 + 1.0) == 0 {
                start += 1;
            }
            let (mut k, mut done, all) = (start, 0, share(hi));
            while k == start || done < all && k < len {
                let c = if k + 1 == len { all } else { share(k as f64 + 1.0) };
                s.weights.push(c - done);
                (done, k) = (c, k + 1);
            }
            s.taps.push((start as u32, first, s.weights.len() as u32));
        }
        s
    }

    /// The weights two and two, the same number of pairs for every device
    /// pixel, when the weights of each add up to 256 (`cover` is not used).
    fn pairs(&self) -> Pairs {
        let per = self.taps.iter().map(|t| (t.2 - t.1).div_ceil(2)).max().unwrap_or(0) as usize;
        let mut w = Vec::with_capacity(per * self.taps.len());
        for t in &self.taps {
            let of = &self.weights[t.1 as usize..t.2 as usize];
            w.extend((0..per).map(|k| {
                let at = |i: usize| of.get(i).map_or(0, |&w| w as u32);
                at(2 * k) | at(2 * k + 1) << 16
            }));
        }
        Pairs { per, w }
    }

    /// First and past-the-end source pixel used.
    fn extent(&self) -> (usize, usize) {
        let lo = self.taps.iter().map(|t| t.0).min().unwrap_or(0);
        let hi = self.taps.iter().map(|t| t.0 + t.2 - t.1).max().unwrap_or(0);
        (lo as usize, hi as usize)
    }
}

/// Weights of an [`Axis`] in a form for [`across`]: the second of a pair in
/// the upper half.
struct Pairs {
    per: usize,
    w: Vec<u32>,
}

wide! {
    /// `tmp = row · w`.
    fn first_row(tmp: &mut [u16], row: &[u8], w: u16) {
        for (t, &v) in tmp.iter_mut().zip(row) {
            *t = (v as u16).wrapping_mul(w);
        }
    }
}

wide! {
    /// `tmp += row · w`.
    fn next_row(tmp: &mut [u16], row: &[u8], w: u16) {
        for (t, &v) in tmp.iter_mut().zip(row) {
            *t = t.wrapping_add((v as u16).wrapping_mul(w));
        }
    }
}

wide! {
    /// `out = tmp / 256`, rounded.
    fn rounded(out: &mut [u8], tmp: &[u16]) {
        for (o, &t) in out.iter_mut().zip(tmp) {
            *o = ((t as u32 + 128) >> 8) as u8;
        }
    }
}

/// Puts the weighted sums of the pixels of `tmp` (which starts at source
/// pixel `lo`) into `out`, for pixels of `N` bytes; does as many as it has a
/// fast way for and returns how many. `tmp` must go on for `2 · per + 8`
/// pixels after the last one used.
#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
unsafe fn across<const N: usize>(out: &mut [u8], tmp: &[u16], taps: &[(u32, u32, u32)], lo: usize, pairs: &Pairs) -> usize {
    use std::arch::x86_64::*;
    let per = pairs.per;
    // Four bytes are written for each pixel.
    let n = taps.len().min(out.len().saturating_sub(4 - N) / N) & !1;
    assert!(per > 0 && pairs.w.len() >= n * per && (N == 3 || N == 4));
    assert!(taps[..n].iter().all(|t| t.0 as usize >= lo && (t.0 as usize - lo + 2 * per + 8) * N <= tmp.len()));
    unsafe {
        // Channel by channel, the values of two neighbouring pixels.
        let order = if N == 3 {
            _mm256_broadcastsi128_si256(_mm_setr_epi8(0, 1, 6, 7, 2, 3, 8, 9, 4, 5, 10, 11, -1, -1, -1, -1))
        } else {
            _mm256_broadcastsi128_si256(_mm_setr_epi8(0, 1, 8, 9, 2, 3, 10, 11, 4, 5, 12, 13, 6, 7, 14, 15))
        };
        // The products are of signed numbers: the values are moved down by
        // half their range, the sums (of weights adding up to 256) back up.
        let down = _mm256_set1_epi16(i16::MIN);
        let up = _mm256_set1_epi32((32768 << 8) + 32768);
        let bytes = _mm256_broadcastsi128_si256(_mm_setr_epi8(2, 6, 10, 14, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1));
        for i in (0..n).step_by(2) {
            let (p, q) = (tmp.as_ptr().add((taps.get_unchecked(i).0 as usize - lo) * N), tmp.as_ptr().add((taps.get_unchecked(i + 1).0 as usize - lo) * N));
            let w = pairs.w.as_ptr().add(i * per);
            let mut sum = up;
            for k in 0..per {
                let v = _mm256_loadu2_m128i(q.add(2 * k * N) as *const __m128i, p.add(2 * k * N) as *const __m128i);
                let v = _mm256_shuffle_epi8(_mm256_xor_si256(v, down), order);
                let w = _mm256_set_m128i(_mm_set1_epi32(*w.add(per + k) as i32), _mm_set1_epi32(*w.add(k) as i32));
                sum = _mm256_add_epi32(sum, _mm256_madd_epi16(v, w));
            }
            let v = _mm256_shuffle_epi8(sum, bytes);
            let o = out.as_mut_ptr().add(i * N);
            (o as *mut i32).write_unaligned(_mm256_cvtsi256_si32(v));
            (o.add(N) as *mut i32).write_unaligned(_mm256_extract_epi32::<4>(v));
        }
    }
    n
}

/// Where a pixel of any other image samples one way: the two source
/// positions and the weight of the second, of 256.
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
    upright: Option<Upright>,
}

struct Upright {
    /// The columns and rows of `area` that are drawn.
    cols: Range<usize>,
    rows: Range<usize>,
    x: Axis,
    y: Axis,
    /// The stretch of source columns used.
    extent: (usize, usize),
    /// The columns are copied as they are.
    copy: bool,
    pairs: Option<Pairs>,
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

/// Moves the edges of an upright (or quarter-turned) image out to whole
/// device pixels, so that images side by side meet without a seam, thin ones
/// do not vanish between pixel centres, and those drawn at about their own
/// size stay sharp. Small stencils, which are mostly bitmap glyphs, are left
/// where they are.
pub fn grid_fit(img: &Image, m: &Matrix) -> Matrix {
    let fit = |at: f32, len: f32| {
        let lo = (at.min(at + len) + 0.01).floor();
        let hi = (at.max(at + len) - 0.01).ceil().max(lo + 1.0);
        if len < 0.0 { (hi, lo - hi) } else { (lo, hi - lo) }
    };
    let upright = m.b == 0.0 && m.c == 0.0;
    let turned = m.a == 0.0 && m.d == 0.0;
    let (w, h) = if upright { (m.a, m.d) } else { (m.c, m.b) };
    if !(upright || turned) || w == 0.0 || h == 0.0 || img.is_stencil() && w.abs().max(h.abs()) < 64.0 {
        return *m;
    }
    let ((e, w), (f, h)) = (fit(m.e, w), fit(m.f, h));
    if upright { Matrix::new(w, 0.0, 0.0, h, e, f) } else { Matrix::new(0.0, h, w, 0.0, e, f) }
}

impl<'a> Sampler<'a> {
    /// `ctm` maps the unit square (y up) to the device; rows are those of
    /// `area`.
    pub fn new(img: &'a Image, ctm: &Matrix, area: IRect) -> Option<Sampler<'a>> {
        if ctm.a == 0.0 && ctm.d == 0.0 && ctm.b != 0.0 && ctm.c != 0.0 {
            // A quarter turn: the transposed image is upright.
            let turned = Image { w: img.h, h: img.w, data: Arc::new(transpose(img)?), file: None, ..img.clone() };
            let m = Matrix::new(-ctm.c, 0.0, 0.0, -ctm.b, ctm.c + ctm.e, ctm.b + ctm.f);
            return Some(Sampler::make(&turned, &m, area)?.owned());
        }
        Sampler::make(img, ctm, area)
    }

    fn owned(self) -> Sampler<'static> {
        Sampler { src: Cow::Owned(self.src.into_owned()), ..self }
    }

    fn make(img: &'a Image, ctm: &Matrix, area: IRect) -> Option<Sampler<'a>> {
        let inv = ctm.invert()?;
        let (w, h, n) = (img.w as usize, img.h as usize, img.n as usize);
        if w == 0 || h == 0 || area.is_empty() || img.data.len() < w * h * n {
            return None;
        }
        let dev_w = (ctm.a * ctm.a + ctm.b * ctm.b).sqrt();
        let dev_h = (ctm.c * ctm.c + ctm.d * ctm.d).sqrt();
        let fx = (w as f32 / dev_w.max(1e-3)).floor().max(1.0) as usize;
        let fy = (h as f32 / dev_h.max(1e-3)).floor().max(1.0) as usize;
        let upright = ctm.b == 0.0 && ctm.c == 0.0;
        // Upright images are averaged exactly below; only a lot smaller
        // ones are brought nearer first, which is faster.
        let (fx, fy) = if upright { ((fx / 4).max(1), (fy / 4).max(1)) } else { (fx, fy) };
        let (src, w1, h1) = if fx >= 2 || fy >= 2 {
            let (d, a, b) = box_shrink(&img.data, w, h, n, fx, fy);
            (Cow::Owned(d), a, b)
        } else {
            (Cow::Borrowed(&img.data[..]), w, h)
        };
        let nearest = (dev_w / w as f32 > 4.0 || dev_h / h as f32 > 4.0) && !img.interpolate;
        let (sw, sh) = (w1 as f64, h1 as f64);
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
        let upright = upright.then(|| {
            // Stencils made smaller are drawn with their exact coverage, so
            // bitmap glyphs keep their weight wherever they fall.
            let axis = |a: f64, b: f64, len: usize, n: usize| {
                let cover = img.is_stencil() && a.abs() > 1.0;
                let r = if cover { 0..n } else { inside(a, b, len as f64, n) };
                (r.clone(), Axis::new(r, a, b, len, nearest, cover))
            };
            let (cols, x) = axis(m[0], m[2], w1, area.width() as usize);
            let (rows, y) = axis(m[4], m[5], h1, area.height() as usize);
            let copy = x.weights.len() == x.taps.len() && x.taps.windows(2).all(|t| t[1].0 == t[0].0 + 1);
            let pairs = (n > 1 && !copy && !img.is_stencil()).then(|| x.pairs());
            Upright { cols, rows, extent: x.extent(), x, y, copy, pairs }
        });
        Some(Sampler { src, w: w1, h: h1, n, nearest, area, m, upright })
    }

    /// The columns of `area` that row `j` of it draws.
    pub fn span(&self, j: usize) -> Range<usize> {
        if let Some(u) = &self.upright {
            return if u.rows.contains(&j) { u.cols.clone() } else { 0..0 };
        }
        let (w, h) = (self.w as f64, self.h as f64);
        let m = &self.m;
        let y = m[4] * j as f64 + m[5];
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
        let Some(u) = &self.upright else { return self.row_affine::<N>(j, span, out) };
        if out.is_empty() {
            return;
        }
        let (first, a, b) = u.y.taps[j - u.rows.start];
        let weights = &u.y.weights[a as usize..b as usize];
        let (lo, hi) = u.extent;
        let src = |k: usize| &self.src[(first as usize + k) * stride + lo * N..(first as usize + k) * stride + hi * N];
        if u.copy && weights.len() == 1 {
            out.copy_from_slice(src(0));
            return;
        }
        // Down first, for the whole stretch at once, then across.
        let pad = u.pairs.as_ref().map_or(0, |p| 2 * p.per + 8);
        tmp.resize((hi - lo + pad) * N, 0);
        first_row(tmp, src(0), weights[0]);
        for (k, &w) in weights.iter().enumerate().skip(1) {
            next_row(tmp, src(k), w);
        }
        if u.copy {
            rounded(out, tmp);
            return;
        }
        let mut done = 0;
        #[cfg(target_arch = "x86_64")]
        if let Some(p) = &u.pairs {
            if std::arch::is_x86_feature_detected!("avx2") {
                // SAFETY: the processor has AVX2.
                done = unsafe { across::<N>(out, tmp, &u.x.taps, lo, p) };
            }
        }
        for (o, &(first, a, b)) in out.chunks_exact_mut(N).zip(&u.x.taps).skip(done) {
            let w = &u.x.weights[a as usize..b as usize];
            let mut sum = [32768u32; N];
            for (p, &w) in tmp[(first as usize - lo) * N..].chunks_exact(N).zip(w) {
                for k in 0..N {
                    sum[k] += p[k] as u32 * w as u32;
                }
            }
            for k in 0..N {
                o[k] = (sum[k] >> 16) as u8;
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

/// The image with rows and columns exchanged.
fn transpose(img: &Image) -> Option<Vec<u8>> {
    let (w, h, n) = (img.w as usize, img.h as usize, img.n as usize);
    if w == 0 || h == 0 || img.data.len() < w * h * n {
        return None;
    }
    fn go<const N: usize>(src: &[u8], w: usize, h: usize, first: usize, band: &mut [u8]) {
        // In blocks, to stay within the cache.
        let rows = band.len() / (h * N);
        for y0 in (0..h).step_by(32) {
            for x in 0..rows {
                for y in y0..(y0 + 32).min(h) {
                    let (o, i) = ((x * h + y) * N, (y * w + first + x) * N);
                    band[o..o + N].copy_from_slice(&src[i..i + N]);
                }
            }
        }
    }
    let mut out = vec![0u8; w * h * n];
    par_bands(&mut out, h * n, (1usize << 16).div_ceil(h).max(32), |first, band| {
        for (k, part) in band.chunks_mut(32 * h * n).enumerate() {
            match n {
                1 => go::<1>(&img.data, w, h, first + 32 * k, part),
                3 => go::<3>(&img.data, w, h, first + 32 * k, part),
                _ => go::<4>(&img.data, w, h, first + 32 * k, part),
            }
        }
    });
    Some(out)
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

    fn image(w: u32, h: u32, n: u8) -> Image {
        let data = (0..w * h * n as u32).map(|i| (i * 37 % 251) as u8).collect();
        Image { w, h, n, data: Arc::new(data), interpolate: true, gray: n == 1, file: None }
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
    fn enlarged_upright_and_general_paths_agree() {
        let img = image(40, 30, 3);
        for (a, d) in [(47.5, -71.25), (97.0, -32.0), (-55.0, 64.5)] {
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
    fn smaller_is_the_average_under_each_pixel() {
        let (w, h) = (83usize, 61usize);
        let img = image(w as u32, h as u32, 3);
        // The last one is averaged by whole factors first.
        for (dw, dh, off) in [(41.0f64, 30.0f64, 2.5), (40.3, 59.9, 2.5), (82.5, 20.0, 2.5), (12.0, 7.5, 6.0)] {
            let ctm = Matrix::new(dw as f32, 0.0, 0.0, -dh as f32, 0.0, dh as f32);
            let rows = draw(&img, ctm, IRect::new(0, 0, dw.ceil() as i32, dh.ceil() as i32));
            let (sx, sy) = (w as f64 / dw as f32 as f64, h as f64 / dh as f32 as f64);
            for (j, cols, px) in rows {
                for (i, p) in cols.zip(px.chunks_exact(3)) {
                    let (x0, x1) = (i as f64 * sx, ((i + 1) as f64 * sx).min(w as f64));
                    let (y0, y1) = (j as f64 * sy, ((j + 1) as f64 * sy).min(h as f64));
                    let mut sum = 0.0;
                    for y in y0 as usize..(y1.ceil() as usize).min(h) {
                        for x in x0 as usize..(x1.ceil() as usize).min(w) {
                            let a = (x1.min(x as f64 + 1.0) - x0.max(x as f64)) * (y1.min(y as f64 + 1.0) - y0.max(y as f64));
                            sum += a * img.data[(y * w + x) * 3 + 1] as f64;
                        }
                    }
                    let want = sum / ((x1 - x0) * (y1 - y0));
                    assert!((p[1] as f64 - want).abs() < off, "{dw}x{dh} at {i},{j}: {} for {want}", p[1]);
                }
            }
        }
    }

    #[test]
    fn small_stencils_keep_their_weight() {
        let img = Image { w: 12, h: 12, n: 1, gray: false, data: Arc::new(vec![255; 144]), interpolate: false, file: None };
        for (x, y) in [(0.0, 0.0), (0.3, 0.75), (0.5, 0.5), (0.99, 0.01)] {
            let m = Matrix::new(5.0, 0.0, 0.0, -4.0, 2.0 + x, 6.0 + y);
            let sum: u32 = draw(&img, m, IRect::new(0, 0, 10, 10)).iter().flat_map(|r| &r.2).map(|&v| v as u32).sum();
            assert!(sum.abs_diff(20 * 255) < 60, "{sum} at {x},{y}");
        }
    }

    #[test]
    fn edges_go_to_whole_pixels() {
        let img = image(10, 10, 3);
        let f = |a, b, c, d, e, f| {
            let m = grid_fit(&img, &Matrix::new(a, b, c, d, e, f));
            (m.a, m.b, m.c, m.d, m.e, m.f)
        };
        assert_eq!(f(10.4, 0.0, 0.0, -0.2, 3.5, 7.4), (11.0, 0.0, 0.0, -1.0, 3.0, 8.0));
        assert_eq!(f(0.0, 5.0, -6.5, 0.0, 10.0, 2.0), (0.0, 5.0, -7.0, 0.0, 10.0, 2.0));
        assert_eq!(f(3.0, 1.0, 0.0, 4.0, 0.2, 0.2), (3.0, 1.0, 0.0, 4.0, 0.2, 0.2));
    }

    #[test]
    fn quarter_turns() {
        let img = image(70, 45, 4);
        let px = |x: usize, y: usize| &img.data[(y * 70 + x) * 4..][..4];
        // Clockwise and counterclockwise, at the image's own size.
        let cw = draw(&img, Matrix::new(0.0, 70.0, 45.0, 0.0, 0.0, 0.0), IRect::new(0, 0, 45, 70));
        let ccw = draw(&img, Matrix::new(0.0, -70.0, -45.0, 0.0, 45.0, 70.0), IRect::new(0, 0, 45, 70));
        assert_eq!((cw.len(), ccw.len()), (70, 70));
        for y in 0..70 {
            for x in 0..45 {
                assert_eq!(&cw[y].2[x * 4..][..4], px(y, 44 - x), "{x},{y}");
                assert_eq!(&ccw[y].2[x * 4..][..4], px(69 - y, x), "{x},{y}");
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
