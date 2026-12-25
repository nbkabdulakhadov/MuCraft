//! Image resampling: device rows of an image drawn through a matrix.
//!
//! Every device pixel of an image that is made smaller is the average of the
//! source pixels under it; enlarged ones are interpolated bilinearly (or not
//! at all when enlarged a lot without `/Interpolate`). Images that are
//! turned or skewed are averaged down by whole factors, then interpolated.

use super::icc::IccTransform;
use super::image::{shrink_bits, spread, Colors, Image};
use crate::codec::jpeg::{Planes, RowScratch};
use crate::codec::par_bands;
use crate::geom::{IRect, Matrix};
use crate::raster::pixmap::mul255;
use crate::util::wide;
use std::borrow::Cow;
use std::ops::Range;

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
    /// For pixels of one byte their number is even, and the weights may add
    /// up to less.
    fn pairs(&self, n: usize) -> Pairs {
        let per = self.taps.iter().map(|t| (t.2 - t.1).div_ceil(2)).max().unwrap_or(0) as usize;
        let per = if n == 1 { per.next_multiple_of(2) } else { per };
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

/// [`across`] for pixels of one byte.
#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
unsafe fn across_gray(out: &mut [u8], tmp: &[u16], taps: &[(u32, u32, u32)], lo: usize, pairs: &Pairs) -> usize {
    use std::arch::x86_64::*;
    let per = pairs.per;
    let n = taps.len().min(out.len()) & !3;
    assert!(per > 0 && per % 2 == 0 && pairs.w.len() >= n * per);
    assert!(taps[..n].iter().all(|t| t.0 as usize >= lo && t.0 as usize - lo + 2 * per <= tmp.len()));
    unsafe {
        let load = |a: *const i64, b: *const i64, c: *const i64, d: *const i64| {
            let two = |p, q| _mm_unpacklo_epi64(_mm_loadl_epi64(p as *const __m128i), _mm_loadl_epi64(q as *const __m128i));
            _mm256_set_m128i(two(c, d), two(a, b))
        };
        let half = _mm256_set1_epi32(1 << 14);
        let bytes = _mm256_broadcastsi128_si256(_mm_setr_epi8(0, 4, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1));
        for i in (0..n).step_by(4) {
            let at = |k: usize| tmp.as_ptr().add(taps.get_unchecked(i + k).0 as usize - lo) as *const i64;
            let (a, b, c, d) = (at(0), at(1), at(2), at(3));
            let w = |k: usize, at: usize| pairs.w.as_ptr().add((i + k) * per + 2 * at) as *const i64;
            let mut sum = half;
            for k in 0..per / 2 {
                // Halved, the values are signed numbers of 16 bits.
                let v = _mm256_srli_epi16::<1>(load(a.add(k), b.add(k), c.add(k), d.add(k)));
                sum = _mm256_add_epi32(sum, _mm256_madd_epi16(v, load(w(0, k), w(1, k), w(2, k), w(3, k))));
            }
            // `half` is in both sums that are added up, so twice too often.
            let v = _mm256_srai_epi32::<15>(_mm256_sub_epi32(_mm256_hadd_epi32(sum, sum), half));
            let v = _mm256_shuffle_epi8(v, bytes);
            let o = out.as_mut_ptr().add(i);
            (o as *mut u16).write_unaligned(_mm256_extract_epi16::<0>(v) as u16);
            (o.add(2) as *mut u16).write_unaligned(_mm256_extract_epi16::<8>(v) as u16);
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

/// The pixels of an image: all of them, or made row by row of its samples.
enum Src<'a> {
    Whole(Cow<'a, [u8]>),
    Made(Made<'a>),
}

impl<'a> Src<'a> {
    fn of(img: &'a Image, from: usize, colors: &'a Colors, alpha: Option<(&'a [u8], &'a Colors)>) -> Option<Src<'a>> {
        let (data, w, h) = (pixels(img)?, img.w as usize, img.h as usize);
        let planes = img.extra.as_ref().and_then(|e| e.planes.as_deref());
        Some(match (colors, &alpha, planes) {
            (Colors::Own, None, None) => Src::Whole(Cow::Borrowed(data)),
            _ => Src::Made(Made { data, w, h, from, colors, alpha, planes }),
        })
    }
}

/// Rows of colours made of the rows of an image.
struct Made<'a> {
    data: &'a [u8],
    w: usize,
    h: usize,
    /// Bytes per pixel in `data`.
    from: usize,
    colors: &'a Colors,
    /// The opacity of each pixel, which its colours are multiplied with.
    alpha: Option<(&'a [u8], &'a Colors)>,
    /// What gives the rows of `data`, which has none then.
    planes: Option<&'a Planes>,
}

/// Memory for making rows of a [`Made`].
#[derive(Default)]
struct Tmp {
    px: Vec<u8>,
    alpha: Vec<u8>,
    /// A row of the planes.
    full: Vec<u8>,
    rows: RowScratch,
}

static OWN: Colors = Colors::Own;

/// The colours of an image, or the opacities of a mask.
fn colors(img: &Image) -> &Colors {
    img.extra.as_ref().map_or(&OWN, |e| &e.colors)
}

/// The bytes that the pixels of an image take, when it has all of them.
fn pixels(img: &Image) -> Option<&[u8]> {
    if img.extra.as_ref().is_some_and(|e| e.planes.is_some()) {
        return Some(&[]);
    }
    let row = if matches!(colors(img), Colors::Bits { .. }) { (img.w as usize).div_ceil(8) } else { img.w as usize * img.n as usize };
    img.data.get(..row * img.h as usize).filter(|_| img.w > 0 && img.h > 0)
}

/// The pixels `cols` of row `y`, `n` bytes each unless they are bits, as
/// colours.
fn row_of(data: &[u8], w: usize, n: usize, colors: &Colors, y: usize, cols: Range<usize>, out: &mut [u8]) {
    if let Colors::Bits { two, n } = colors {
        let row = w.div_ceil(8);
        return spread(&data[y * row..(y + 1) * row], cols, two, *n, out);
    }
    colors.of(&data[(y * w + cols.start) * n..(y * w + cols.end) * n], n, out);
}

impl Made<'_> {
    /// Bytes per pixel of the rows made.
    fn n(&self) -> usize {
        match (&self.alpha, self.colors) {
            (Some(_), _) => 4,
            (_, Colors::Own) => self.from,
            (_, Colors::Bits { n, .. }) => *n,
            _ => 3,
        }
    }

    /// The pixels `cols` of row `y`, as many as `out` has room for.
    fn row(&self, y: usize, cols: Range<usize>, out: &mut [u8], tmp: &mut Tmp) {
        let Tmp { px, alpha, full, rows } = tmp;
        // The pixels of the row, and which row of those they are.
        let (pixels, line) = match self.planes {
            Some(p) => {
                full.resize(self.w * self.from, 0);
                p.row(y, full, rows);
                (&full[..], 0)
            }
            None => (self.data, y),
        };
        let Some((data, of)) = self.alpha else { return row_of(pixels, self.w, self.from, self.colors, line, cols, out) };
        let at = y * self.w + cols.start..y * self.w + cols.end;
        let own = line * self.w + cols.start..line * self.w + cols.end;
        let a = if let Colors::Own = of {
            &data[at.clone()]
        } else {
            alpha.resize(cols.len(), 0);
            row_of(data, self.w, 1, of, y, cols.clone(), alpha);
            alpha
        };
        if matches!(self.colors, Colors::Own) {
            return premultiply(&pixels[own.start * self.from..own.end * self.from], self.from, a, out);
        }
        let n = if let Colors::Bits { n, .. } = self.colors { *n } else { 3 };
        px.resize(cols.len() * n, 0);
        row_of(pixels, self.w, self.from, self.colors, line, cols, px);
        premultiply(px, n, a, out);
    }

    fn whole(&self) -> Vec<u8> {
        let stride = self.w * self.n();
        let mut out = vec![0u8; self.h * stride];
        par_bands(&mut out, stride, (1usize << 16).div_ceil(self.w), |first, band| {
            let mut tmp = Default::default();
            for (k, o) in band.chunks_exact_mut(stride).enumerate() {
                self.row(first + k, 0..self.w, o, &mut tmp);
            }
        });
        out
    }
}

/// The two rows made last.
#[derive(Default)]
struct Lines {
    /// Their numbers, plus one.
    at: [usize; 2],
    px: [Vec<u8>; 2],
    last: usize,
    tmp: Tmp,
}

impl Lines {
    fn get<'s>(&'s mut self, src: &'s Src, y: usize, cols: Range<usize>, w: usize, n: usize) -> &'s [u8] {
        let made = match src {
            Src::Whole(d) => return &d[(y * w + cols.start) * n..(y * w + cols.end) * n],
            Src::Made(m) => m,
        };
        if let Some(i) = self.at.iter().position(|&a| a == y + 1) {
            self.last = i;
        } else {
            self.last ^= 1;
            self.at[self.last] = y + 1;
            self.px[self.last].resize(cols.len() * n, 0);
            made.row(y, cols, &mut self.px[self.last], &mut self.tmp);
        }
        &self.px[self.last]
    }
}

/// Memory for making rows, for those of one [`Sampler`] only.
#[derive(Default)]
pub struct Scratch {
    sums: Vec<u16>,
    lines: Lines,
    /// The same of the mask.
    mask: Option<Box<Scratch>>,
    own: Vec<u8>,
    rgb: Vec<u8>,
    alpha: Vec<u8>,
}

/// Makes the device rows of an image: of its samples and of its mask, each
/// at their own resolution, then of both the colours.
pub struct Sampler<'a> {
    px: Plane<'a>,
    /// Bytes per pixel in the rows made.
    pub n: usize,
    /// What turns samples into colours, where that is done to the pixels of
    /// the device, which are fewer.
    after: Option<&'a IccTransform>,
    mask: Option<Plane<'a>>,
}

struct Plane<'a> {
    src: Src<'a>,
    w: usize,
    h: usize,
    /// Bytes per pixel, in the source and in the rows made.
    n: usize,
    nearest: bool,
    area: IRect,
    /// Source position of a device pixel centre, before the half-pixel
    /// shift: x = m[0]·i + m[1]·j + m[2], y = m[3]·i + m[4]·j + m[5], with
    /// (i, j) relative to the corner of `area`.
    m: [f64; 6],
    upright: Option<Upright>,
    /// The pixels of a larger image turned by a quarter: drawn upright with
    /// rows and columns of the device exchanged, so a column of these is a
    /// row of `area`.
    turned: Option<Turned>,
}

struct Turned {
    px: Vec<u8>,
    /// The rows of the device that are drawn, and their columns.
    rows: Range<usize>,
    cols: Range<usize>,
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

/// How many device pixels the width and the height of a larger image cover
/// once [`grid_fit`] has moved its edges.
pub fn fitted(m: &Matrix) -> Option<(f32, f32)> {
    let size = |at: f32, len: f32| (at.max(at + len) - 0.01).ceil() - (at.min(at + len) + 0.01).floor();
    match (m.b == 0.0 && m.c == 0.0, m.a == 0.0 && m.d == 0.0) {
        (true, false) => Some((size(m.e, m.a), size(m.f, m.d))),
        (false, true) => Some((size(m.f, m.b), size(m.e, m.c))),
        _ => None,
    }
}

impl<'a> Sampler<'a> {
    /// `ctm` maps the unit square (y up) to the device; rows are those of
    /// `area`.
    pub fn new(img: &'a Image, ctm: &Matrix, area: IRect) -> Option<Sampler<'a>> {
        let (w, h, n) = (img.w as usize, img.h as usize, img.n as usize);
        pixels(img)?;
        let colors = colors(img);
        let mask = img.extra.as_ref().and_then(|e| e.mask.as_ref()).filter(|m| pixels(m).is_some());
        let same = mask.filter(|m| (m.w, m.h) == (img.w, img.h));
        let fewer = (ctm.a * ctm.d - ctm.b * ctm.c).abs() < w as f32 * h as f32;
        let after = match colors {
            Colors::Icc(t) if fewer && t.is_even() && !(n == 4 && same.is_some()) => Some(&**t),
            _ => None,
        };
        let colors = if after.is_some() { &OWN } else { colors };
        let src = Src::of(img, n, colors, same.and_then(|m| Some((pixels(m)?, self::colors(m)))))?;
        let px = Plane::new(src, w, h, n, img.is_stencil(), img.interpolate, ctm, area)?;
        let mask = match mask.filter(|_| same.is_none()) {
            Some(m) => {
                let (w, h) = (m.w as usize, m.h as usize);
                Some(Plane::new(Src::of(m, 1, self::colors(m), None)?, w, h, 1, false, m.interpolate, ctm, area)?)
            }
            None => None,
        };
        let n = match px.n {
            _ if mask.is_some() || same.is_some() => 4,
            _ if after.is_some() => 3,
            n => n,
        };
        Some(Sampler { px, n, after, mask })
    }

    /// The columns of `area` that row `j` of it draws.
    pub fn span(&self, j: usize) -> Range<usize> {
        self.px.span(j)
    }

    /// Makes the pixels of `span(j)`.
    pub fn row(&self, j: usize, span: Range<usize>, out: &mut [u8], s: &mut Scratch) {
        if self.after.is_none() && self.mask.is_none() {
            return self.px.row(j, span, out, s);
        }
        let (len, n) = (span.len(), self.px.n);
        let mut own = std::mem::take(&mut s.own);
        own.resize(len * n, 0);
        self.px.row(j, span.clone(), &mut own, s);
        let (mut px, mut n) = (&own, n);
        if let Some(t) = self.after {
            let out = &mut out[..len * self.n];
            if t.n == 3 && n == 4 {
                // The samples have been multiplied with their opacity.
                s.alpha.clear();
                s.alpha.extend(own.chunks_exact(4).map(|p| p[3]));
                let mut plain = Vec::with_capacity(len * 3);
                for p in own.chunks_exact(4) {
                    let a = p[3] as u32;
                    plain.extend([p[0], p[1], p[2]].map(|c| if a == 0 { 0 } else { ((c as u32 * 255 + a / 2) / a).min(255) as u8 }));
                }
                s.rgb.resize(len * 3, 0);
                t.row(&plain, 3, &mut s.rgb);
                premultiply(&s.rgb, 3, &s.alpha, out);
                s.own = own;
                return;
            }
            if self.mask.is_none() {
                t.row(&own, n, out);
                s.own = own;
                return;
            }
            s.rgb.resize(len * 3, 0);
            t.row(&own, n, &mut s.rgb);
            (px, n) = (&s.rgb, 3);
        }
        if let Some(m) = &self.mask {
            // Its edges are those of the image, but for rounding: a pixel
            // that is missing there is like the one beside it.
            let of = m.span(j);
            let mut s2 = s.mask.take().unwrap_or_default();
            s2.own.resize(of.len(), 0);
            let mut row = std::mem::take(&mut s2.own);
            m.row(j, of.clone(), &mut row, &mut s2);
            s.alpha.clear();
            if of == span {
                s.alpha.extend_from_slice(&row);
            } else {
                s.alpha.extend(span.map(|i| if of.is_empty() { 0 } else { row[i.clamp(of.start, of.end - 1) - of.start] }));
            }
            s2.own = row;
            s.mask = Some(s2);
        }
        premultiply(px, n, &s.alpha, out);
        s.own = own;
    }

    /// Calls `f(row of area, columns, their pixels)` for every row that
    /// draws something, in order; the pixels are made on all cores.
    pub fn rows(&self, mut f: impl FnMut(usize, Range<usize>, &[u8])) {
        let area = &self.px.area;
        let (aw, ah) = (area.width() as usize, area.height() as usize);
        let stride = aw * self.n;
        // Enough rows at a time to be worth handing out, within the cache.
        let at_once = ((1 << 20) / stride).clamp(1, ah);
        let mut buf = vec![0u8; stride * at_once];
        let min = (1usize << 16).div_ceil(aw);
        for j0 in (0..ah).step_by(at_once) {
            let count = at_once.min(ah - j0);
            par_bands(&mut buf[..count * stride], stride, min, |first, band| {
                let mut tmp = Scratch::default();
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

impl<'a> Plane<'a> {
    #[allow(clippy::too_many_arguments)]
    fn new(src: Src<'a>, w: usize, h: usize, n: usize, stencil: bool, interpolate: bool, ctm: &Matrix, area: IRect) -> Option<Plane<'a>> {
        let inv = ctm.invert()?;
        if area.is_empty() {
            return None;
        }
        let n = if let Src::Made(m) = &src { m.n() } else { n };
        let pixels = area.width() as usize * area.height() as usize;
        if ctm.a == 0.0 && ctm.d == 0.0 && w * h > pixels {
            // Fewer pixels to exchange than the image has.
            let m = Matrix::new(ctm.b, 0.0, 0.0, ctm.c, ctm.f, ctm.e);
            let p = Plane::new(src, w, h, n, stencil, interpolate, &m, IRect::new(area.y0, area.x0, area.y1, area.x1))?;
            let u = p.upright.as_ref()?;
            let stride = area.height() as usize * n;
            let mut px = vec![0u8; area.width() as usize * stride];
            par_bands(&mut px, stride, (1usize << 15).div_ceil(stride), |first, band| {
                let mut s = Scratch::default();
                for (k, row) in band.chunks_exact_mut(stride).enumerate() {
                    let j = first + k;
                    let span = p.span(j);
                    if !span.is_empty() {
                        p.row(j, span.clone(), &mut row[span.start * n..span.end * n], &mut s);
                    }
                }
            });
            let turned = Turned { px, rows: u.cols.clone(), cols: u.rows.clone() };
            return Some(Plane { src: Src::Whole(Cow::Borrowed(&[])), w: 0, h: 0, n, nearest: p.nearest, area, m: [0.0; 6], upright: None, turned: Some(turned) });
        }
        let dev_w = (ctm.a * ctm.a + ctm.b * ctm.b).sqrt();
        let dev_h = (ctm.c * ctm.c + ctm.d * ctm.d).sqrt();
        // Nearly two is two: the pixels between are not to be left out.
        let factor = |n: usize, dev: f32| (n as f32 / dev.max(1e-3) + 0.1).floor().max(1.0) as usize;
        let (fx, fy) = (factor(w, dev_w), factor(h, dev_h));
        let upright = ctm.b == 0.0 && ctm.c == 0.0;
        let turned = ctm.a == 0.0 && ctm.d == 0.0;
        // Upright images are averaged exactly below; only a lot smaller
        // ones are brought nearer first, which is faster.
        let (fx, fy) = if upright || turned { ((fx / 4).max(1), (fy / 4).max(1)) } else { (fx, fy) };
        let nearest = (dev_w / w as f32 > 4.0 || dev_h / h as f32 > 4.0) && !interpolate;
        let (src, w1, h1) = if fx >= 2 || fy >= 2 {
            let (d, a, b) = match &src {
                Src::Made(Made { data, colors: Colors::Bits { two, n }, alpha: None, .. }) if fx.max(fy) < 256 => match n {
                    1 => shrink_bits::<1>(data, w, h, fx, fy, two.map(|c| [c[0]])),
                    _ => shrink_bits::<3>(data, w, h, fx, fy, *two),
                },
                src => box_shrink(src, w, h, n, fx, fy),
            };
            (Src::Whole(Cow::Owned(d)), a, b)
        } else {
            (src, w, h)
        };
        let src = match src {
            Src::Made(m) if !upright => Src::Whole(Cow::Owned(m.whole())),
            src => src,
        };
        // A quarter turn: the transposed image is upright.
        let (src, w1, h1, ctm) = match &src {
            Src::Whole(d) if turned => (Src::Whole(Cow::Owned(transpose(d, w1, h1, n))), h1, w1, &Matrix::new(-ctm.c, 0.0, 0.0, -ctm.b, ctm.c + ctm.e, ctm.b + ctm.f)),
            _ => (src, w1, h1, ctm),
        };
        let upright = upright || turned;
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
                let cover = stencil && a.abs() > 1.0;
                let r = if cover { 0..n } else { inside(a, b, len as f64, n) };
                (r.clone(), Axis::new(r, a, b, len, nearest, cover))
            };
            let (cols, x) = axis(m[0], m[2], w1, area.width() as usize);
            let (rows, y) = axis(m[4], m[5], h1, area.height() as usize);
            let copy = x.weights.len() == x.taps.len() && x.taps.windows(2).all(|t| t[1].0 == t[0].0 + 1);
            let pairs = (!copy && (n == 1 || !stencil)).then(|| x.pairs(n));
            Upright { cols, rows, extent: x.extent(), x, y, copy, pairs }
        });
        Some(Plane { src, w: w1, h: h1, n, nearest, area, m, upright, turned: None })
    }

    fn span(&self, j: usize) -> Range<usize> {
        if let Some(t) = &self.turned {
            return if t.rows.contains(&j) { t.cols.clone() } else { 0..0 };
        }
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

    fn row(&self, j: usize, span: Range<usize>, out: &mut [u8], s: &mut Scratch) {
        if let Some(t) = &self.turned {
            let (n, stride) = (self.n, self.area.height() as usize * self.n);
            for (o, i) in out.chunks_exact_mut(n).zip(span) {
                o.copy_from_slice(&t.px[i * stride + j * n..][..n]);
            }
            return;
        }
        match self.n {
            1 => self.row_n::<1>(j, span, out, s),
            3 => self.row_n::<3>(j, span, out, s),
            _ => self.row_n::<4>(j, span, out, s),
        }
    }

    fn row_n<const N: usize>(&self, j: usize, span: Range<usize>, out: &mut [u8], s: &mut Scratch) {
        let out = &mut out[..span.len() * N];
        let Some(u) = &self.upright else { return self.row_affine::<N>(j, span, out) };
        if out.is_empty() {
            return;
        }
        let (first, a, b) = u.y.taps[j - u.rows.start];
        let weights = &u.y.weights[a as usize..b as usize];
        let (lo, hi) = u.extent;
        let (tmp, lines) = (&mut s.sums, &mut s.lines);
        let y = |k: usize| first as usize + k;
        if u.copy && weights.len() == 1 {
            out.copy_from_slice(lines.get(&self.src, y(0), lo..hi, self.w, N));
            return;
        }
        // Down first, for the whole stretch at once, then across.
        let pad = u.pairs.as_ref().map_or(0, |p| 2 * p.per + 8);
        tmp.resize((hi - lo + pad) * N, 0);
        first_row(tmp, lines.get(&self.src, y(0), lo..hi, self.w, N), weights[0]);
        for (k, &w) in weights.iter().enumerate().skip(1) {
            next_row(tmp, lines.get(&self.src, y(k), lo..hi, self.w, N), w);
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
                done = unsafe { if N == 1 { across_gray(out, tmp, &u.x.taps, lo, p) } else { across::<N>(out, tmp, &u.x.taps, lo, p) } };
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
        let Src::Whole(src) = &self.src else { return };
        let m = &self.m;
        let (x0, y0) = (m[1] * j as f64 + m[2], m[4] * j as f64 + m[5]);
        #[cfg(target_arch = "x86_64")]
        if N >= 3 && !self.nearest && src.len() >= 4 && std::arch::is_x86_feature_detected!("avx2") {
            // SAFETY: the processor has AVX2.
            return unsafe { skewed::<N>(src, (self.w, self.h), (m[0], m[3]), (x0, y0), span, out) };
        }
        #[cfg(target_arch = "x86_64")]
        if N == 1 && !self.nearest && std::arch::is_x86_feature_detected!("avx2") {
            // SAFETY: the processor has AVX2.
            return unsafe { skewed_gray(src, (self.w, self.h), (m[0], m[3]), (x0, y0), span, out) };
        }
        let px = |x: usize, y: usize| -> &[u8; N] { src[(y * self.w + x) * N..][..N].try_into().unwrap() };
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
}

/// The pixels `span` of a row that goes through an image of `w` x `h` pixels
/// by `step` from `at`: each of the four nearest ones there, by their
/// shares.
#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
unsafe fn skewed<const N: usize>(src: &[u8], (w, h): (usize, usize), step: (f64, f64), at: (f64, f64), span: Range<usize>, out: &mut [u8]) {
    use std::arch::x86_64::*;
    assert!((N == 3 || N == 4) && w > 0 && h > 0 && src.len() >= (w * h * N).max(4) && out.len() >= span.len() * N);
    // Places in 1/65536, half of 1/256 up for rounding.
    let fixed = |v: f64, len: usize| ((v - 0.5) * 65536.0 + 128.0).clamp(0.0, ((len - 1) << 16) as f64) as usize;
    let end = src.len();
    unsafe {
        let wide = _mm_setr_epi8(0, -1, 4, -1, 1, -1, 5, -1, 2, -1, 6, -1, 3, -1, 7, -1);
        let pack = _mm_setr_epi8(2, 6, 10, 14, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1);
        // Four bytes at `i`, or the last ones there are.
        let load = |i: usize| -> u32 {
            if i + 4 <= end {
                (src.as_ptr().add(i) as *const u32).read_unaligned()
            } else {
                (src.as_ptr().add(end - 4) as *const u32).read_unaligned() >> (8 * (i + 4 - end))
            }
        };
        let two = |a: usize, b: usize, f: __m128i| {
            let v = _mm_set_epi32(0, 0, load(b) as i32, load(a) as i32);
            _mm_madd_epi16(_mm_shuffle_epi8(v, wide), f)
        };
        let share = |f: usize| _mm_set1_epi32((256 - f) as i32 | (f as i32) << 16);
        for (k, i) in span.enumerate() {
            let (x, y) = (fixed(step.0 * i as f64 + at.0, w), fixed(step.1 * i as f64 + at.1, h));
            let (x0, y0, fx, fy) = (x >> 16, y >> 16, x >> 8 & 255, y >> 8 & 255);
            let (right, down) = (if x0 + 1 < w { N } else { 0 }, if y0 + 1 < h { w * N } else { 0 });
            let p = (y0 * w + x0) * N;
            let f = share(fx);
            let (top, bot) = (two(p, p + right, f), two(p + down, p + down + right, f));
            let sum = _mm_add_epi32(_mm_mullo_epi32(top, _mm_set1_epi32((256 - fy) as i32)), _mm_mullo_epi32(bot, _mm_set1_epi32(fy as i32)));
            let v = _mm_cvtsi128_si32(_mm_shuffle_epi8(_mm_add_epi32(sum, _mm_set1_epi32(32768)), pack)).to_le_bytes();
            out.get_unchecked_mut(k * N..k * N + N).copy_from_slice(&v[..N]);
        }
    }
}

/// [`skewed`] for pixels of one byte, eight at a time.
#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
unsafe fn skewed_gray(src: &[u8], (w, h): (usize, usize), step: (f64, f64), at: (f64, f64), span: Range<usize>, out: &mut [u8]) {
    use std::arch::x86_64::*;
    assert!(w > 0 && h > 0 && w * h <= i32::MAX as usize && src.len() >= w * h && out.len() >= span.len());
    let fixed = |v: f64, len: usize| ((v - 0.5) * 65536.0 + 128.0).clamp(0.0, ((len - 1) << 16) as f64) as usize;
    let one = |i: usize| -> u8 {
        let (x, y) = (fixed(step.0 * i as f64 + at.0, w), fixed(step.1 * i as f64 + at.1, h));
        let (x0, y0, fx, fy) = (x >> 16, y >> 16, x >> 8 & 255, y >> 8 & 255);
        let (right, down) = (if x0 + 1 < w { 1 } else { 0 }, if y0 + 1 < h { w } else { 0 });
        let p = y0 * w + x0;
        let two = |p: usize| src[p] as usize * (256 - fx) + src[p + right] as usize * fx;
        ((two(p) * (256 - fy) + two(p + down) * fy + 32768) >> 16) as u8
    };
    let mut done = 0;
    if w < 1 << 15 && h < 1 << 15 && src.len() >= 4 {
        unsafe {
            // Four places in 1/65536, half of 1/256 up for rounding.
            let places = |first: usize, step: f64, at: f64, len: usize| {
                let i = _mm256_add_pd(_mm256_set1_pd(first as f64), _mm256_setr_pd(0.0, 1.0, 2.0, 3.0));
                let v = _mm256_sub_pd(_mm256_add_pd(_mm256_mul_pd(_mm256_set1_pd(step), i), _mm256_set1_pd(at)), _mm256_set1_pd(0.5));
                let v = _mm256_add_pd(_mm256_mul_pd(v, _mm256_set1_pd(65536.0)), _mm256_set1_pd(128.0));
                _mm256_cvttpd_epi32(_mm256_min_pd(_mm256_max_pd(v, _mm256_setzero_pd()), _mm256_set1_pd(((len - 1) << 16) as f64)))
            };
            let eight = |k: usize, step: f64, at: f64, len: usize| _mm256_set_m128i(places(k + 4, step, at, len), places(k, step, at, len));
            let (low, full) = (_mm256_set1_epi32(255), _mm256_set1_epi32(256));
            // The first two bytes of each four, 16 bits each.
            let pairs = _mm256_broadcastsi128_si256(_mm_setr_epi8(0, -1, 1, -1, 4, -1, 5, -1, 8, -1, 9, -1, 12, -1, 13, -1));
            let bytes = _mm256_broadcastsi128_si256(_mm_setr_epi8(2, 6, 10, 14, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1));
            let (wide, last, end) = (_mm256_set1_epi32(w as i32), _mm256_set1_epi32(h as i32 - 1), _mm256_set1_epi32(src.len() as i32 - 4));
            while done + 8 <= span.len() {
                let (x, y) = (eight(span.start + done, step.0, at.0, w), eight(span.start + done, step.1, at.1, h));
                let (x0, y0) = (_mm256_srli_epi32::<16>(x), _mm256_srli_epi32::<16>(y));
                let (fx, fy) = (_mm256_and_si256(_mm256_srli_epi32::<8>(x), low), _mm256_and_si256(_mm256_srli_epi32::<8>(y), low));
                let top = _mm256_add_epi32(_mm256_mullo_epi32(y0, wide), x0);
                let bot = _mm256_add_epi32(top, _mm256_and_si256(_mm256_cmpgt_epi32(last, y0), wide));
                if _mm256_testz_si256(_mm256_cmpgt_epi32(bot, end), _mm256_set1_epi32(-1)) == 0 {
                    for k in done..done + 8 {
                        out[k] = one(span.start + k);
                    }
                    done += 8;
                    continue;
                }
                // At the last column the share of the pixel after it is zero.
                let f = _mm256_or_si256(_mm256_sub_epi32(full, fx), _mm256_slli_epi32::<16>(fx));
                let two = |at: __m256i| _mm256_madd_epi16(_mm256_shuffle_epi8(_mm256_i32gather_epi32::<1>(src.as_ptr() as *const i32, at), pairs), f);
                let sum = _mm256_add_epi32(_mm256_mullo_epi32(two(top), _mm256_sub_epi32(full, fy)), _mm256_mullo_epi32(two(bot), fy));
                let v = _mm256_shuffle_epi8(_mm256_add_epi32(sum, _mm256_set1_epi32(32768)), bytes);
                let o = out.as_mut_ptr().add(done);
                (o as *mut i32).write_unaligned(_mm256_cvtsi256_si32(v));
                (o.add(4) as *mut i32).write_unaligned(_mm256_extract_epi32::<4>(v));
                done += 8;
            }
        }
    }
    for (o, i) in out.iter_mut().zip(span).skip(done) {
        *o = one(i);
    }
}

/// Colours, or gray levels, of `n` bytes multiplied with their opacities.
pub fn premultiply(px: &[u8], n: usize, a: &[u8], out: &mut [u8]) {
    let mut done = 0;
    #[cfg(target_arch = "x86_64")]
    if std::arch::is_x86_feature_detected!("avx2") {
        // SAFETY: the processor has AVX2.
        done = unsafe { premultiply_avx2(px, n, a, out) };
    }
    for ((o, p), &a) in out.chunks_exact_mut(4).zip(px.chunks_exact(n)).zip(a).skip(done) {
        for k in 0..3 {
            o[k] = mul255(p[if n == 1 { 0 } else { k }] as u32, a as u32) as u8;
        }
        o[3] = a;
    }
}

/// [`premultiply`] for as many pixels, in eights, as there is room to read
/// whole vectors; how many.
#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
unsafe fn premultiply_avx2(px: &[u8], n: usize, a: &[u8], out: &mut [u8]) -> usize {
    use std::arch::x86_64::*;
    if n != 1 && n != 3 {
        return 0;
    }
    let room = if n == 1 { px.len() } else { px.len().saturating_sub(4) / 3 };
    let count = room.min(a.len()).min(out.len() / 4) & !7;
    unsafe {
        let zero = _mm256_setzero_si256();
        let (half, opaque) = (_mm256_set1_epi16(128), _mm256_set1_epi32(0xFF << 24));
        let rgb = _mm256_broadcastsi128_si256(_mm_setr_epi8(0, 1, 2, -1, 3, 4, 5, -1, 6, 7, 8, -1, 9, 10, 11, -1));
        let four = _mm256_setr_epi8(0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4, 5, 5, 5, 5, 6, 6, 6, 6, 7, 7, 7, 7);
        let mul = |x: __m256i, a: __m256i| {
            let t = _mm256_add_epi16(_mm256_mullo_epi16(x, a), half);
            _mm256_srli_epi16::<8>(_mm256_add_epi16(t, _mm256_srli_epi16::<8>(t)))
        };
        let each = |p: *const u8| _mm256_shuffle_epi8(_mm256_broadcastq_epi64(_mm_loadl_epi64(p as *const __m128i)), four);
        for i in (0..count).step_by(8) {
            let a = each(a.as_ptr().add(i));
            let v = if n == 1 {
                each(px.as_ptr().add(i))
            } else {
                let p = px.as_ptr().add(i * 3);
                _mm256_shuffle_epi8(_mm256_loadu2_m128i(p.add(12) as *const __m128i, p as *const __m128i), rgb)
            };
            let v = _mm256_or_si256(v, opaque);
            let (lo, hi) = (mul(_mm256_unpacklo_epi8(v, zero), _mm256_unpacklo_epi8(a, zero)), mul(_mm256_unpackhi_epi8(v, zero), _mm256_unpackhi_epi8(a, zero)));
            _mm256_storeu_si256(out.as_mut_ptr().add(i * 4) as *mut __m256i, _mm256_packus_epi16(lo, hi));
        }
    }
    count
}

/// An image with rows and columns exchanged.
fn transpose(src: &[u8], w: usize, h: usize, n: usize) -> Vec<u8> {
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
                1 => go::<1>(src, w, h, first + 32 * k, part),
                3 => go::<3>(src, w, h, first + 32 * k, part),
                _ => go::<4>(src, w, h, first + 32 * k, part),
            }
        }
    });
    out
}

/// Averages blocks of `fx` × `fy` pixels.
fn box_shrink(src: &Src, w: usize, h: usize, n: usize, fx: usize, fy: usize) -> (Vec<u8>, usize, usize) {
    let (ow, oh) = (w.div_ceil(fx), h.div_ceil(fy));
    let mut out = vec![0u8; ow * oh * n];
    let min = (1usize << 16).div_ceil(w * fy);
    par_bands(&mut out, ow * n, min, |first, band| {
        let (mut acc, mut lines) = (vec![0u32; ow * n], Lines::default());
        for (k, o) in band.chunks_exact_mut(ow * n).enumerate() {
            let y0 = (first + k) * fy;
            let y1 = (y0 + fy).min(h);
            acc.fill(0);
            for y in y0..y1 {
                let row = lines.get(src, y, 0..w, w, n);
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
    use super::super::image::Extra;
    use super::*;
    use std::sync::Arc;

    fn image(w: u32, h: u32, n: u8) -> Image {
        let data = (0..w * h * n as u32).map(|i| (i * 37 % 251) as u8).collect();
        Image { w, h, n, data: Arc::new(data), interpolate: true, gray: n == 1, file: None, extra: None }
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
        let img = Image { w: 12, h: 12, n: 1, gray: false, data: Arc::new(vec![255; 144]), interpolate: false, file: None, extra: None };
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
    fn gray_levels_and_bits_are_drawn_as_colours_are() {
        let (w, h) = (75u32, 43u32);
        let bit = |i: u32| (i.wrapping_mul(2_654_435_761) >> 27 & 5 != 0) as usize;
        let two = [[30u8; 3], [210; 3]];
        let mut bits = vec![0u8; w.div_ceil(8) as usize * h as usize];
        for (y, row) in bits.chunks_exact_mut(w.div_ceil(8) as usize).enumerate() {
            (0..w).for_each(|x| row[x as usize / 8] |= (bit(y as u32 * w + x) as u8) << (7 - x % 8));
        }
        let gray = Image { data: Arc::new((0..w * h).map(|i| two[bit(i)][0]).collect()), ..image(w, h, 1) };
        let rgb = Image { data: Arc::new(gray.data.iter().flat_map(|v| [*v; 3]).collect()), ..image(w, h, 3) };
        let packed = |n| Image { data: Arc::new(bits.clone()), extra: Some(Arc::new(Extra { colors: Colors::Bits { two, n }, mask: None, planes: None })), ..image(w, h, 1) };
        let area = IRect::new(3, 2, 90, 61);
        for m in [Matrix::new(75.0, 0.0, 0.0, 43.0, 5.0, 7.0), Matrix::new(33.3, 0.0, 0.0, 20.1, 5.2, 7.0), Matrix::new(110.0, 9.0, -7.0, 61.0, 1.0, 0.0), Matrix::new(31.0, 2.0, -1.5, 19.0, 9.0, 8.0), Matrix::new(0.0, 50.0, 60.0, 0.0, 4.0, 3.0)] {
            let of = |img: &Image| draw(img, m, area);
            let (a, b) = (of(&rgb), of(&gray));
            assert!(!a.is_empty() && a.len() == b.len());
            for (a, b) in a.iter().zip(&b) {
                assert_eq!((a.0, &a.1), (b.0, &b.1));
                assert!(a.2.iter().step_by(3).zip(&b.2).all(|(a, b)| a.abs_diff(*b) <= 1), "{m:?}");
            }
            assert!(of(&packed(1)) == b, "{m:?}");
            assert!(of(&packed(3)) == a, "{m:?}");
            // With opacities, as bytes and as bits.
            let masked = |img: Image, mask: Image| {
                let colors = match img.extra.as_deref() {
                    Some(Extra { colors: Colors::Bits { two, n }, .. }) => Colors::Bits { two: *two, n: *n },
                    _ => Colors::Own,
                };
                Image { extra: Some(Arc::new(Extra { colors, mask: Some(mask), planes: None })), ..img }
            };
            let want = of(&masked(rgb.clone(), gray.clone()));
            assert!(of(&masked(rgb.clone(), packed(1))) == want && of(&masked(packed(3), packed(1))) == want, "{m:?}");
        }
    }

    #[test]
    fn averages() {
        let img = image(101, 57, 4);
        for (fx, fy) in [(2, 2), (3, 1), (5, 7), (1, 4), (200, 100)] {
            let (d, w, h) = box_shrink(&Src::Whole(Cow::Borrowed(&img.data)), 101, 57, 4, fx, fy);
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
