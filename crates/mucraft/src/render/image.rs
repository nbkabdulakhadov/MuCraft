//! Image XObjects and inline images (ISO 32000-1 §8.9): decoding, colour
//! conversion, stencil / colour-key / soft masks.

use super::colorspace::ColorSpace;
use super::icc::{default_cmyk, IccTransform};
use super::sample::premultiply;
use crate::codec::{ccitt, jbig2, jpeg, jpx, par_bands};
use crate::pdf::document::Document;
use crate::pdf::object::{Dict, Object, Stream};
use crate::pdf::stream::{self, ImageCodec};
use crate::util::wide;
use std::borrow::Cow;
use std::sync::Arc;

/// A decoded image ready for painting.
#[derive(Clone)]
pub struct Image {
    pub w: u32,
    pub h: u32,
    /// 1 = stencil alpha (255 = paint) or `gray`, 3 = opaque RGB,
    /// 4 = premultiplied RGBA.
    pub n: u8,
    /// With `n` = 1: opaque gray levels, not a stencil.
    pub gray: bool,
    pub data: Arc<Vec<u8>>,
    pub interpolate: bool,
    /// The image file it was decoded from, where that can be used instead.
    pub file: Option<Arc<Vec<u8>>>,
    /// What `data` lacks yet to be as said above. Only images for devices
    /// that take samples have it.
    pub extra: Option<Arc<Extra>>,
}

/// What stands between the samples of an image and its colours.
pub struct Extra {
    /// What the samples, of `n` bytes a pixel, are.
    pub colors: Colors,
    /// Gray levels that say how opaque the image is, at their own size.
    pub mask: Option<Image>,
    /// Where the samples are, when `data` has none: the planes of a JPEG
    /// image, which give its rows.
    pub planes: Option<Arc<jpeg::Planes>>,
}

/// What samples are.
pub enum Colors {
    /// Colours already.
    Own,
    /// Numbers of these.
    Table(Box<[[u8; 3]; 256]>),
    /// Colours of a profile.
    Icc(Arc<IccTransform>),
    /// Bits, those of each row from a byte of their own on: what clear and
    /// set ones are, of which the first `n` bytes (one or three) count.
    Bits { two: [[u8; 3]; 2], n: usize },
}

impl Colors {
    /// The colours of samples of `n` bytes a pixel, three bytes each; as
    /// they are where they need no change.
    pub fn of(&self, px: &[u8], n: usize, out: &mut [u8]) {
        match self {
            Colors::Own => out[..px.len()].copy_from_slice(px),
            Colors::Table(t) => {
                for (o, &v) in out.chunks_exact_mut(3).zip(px) {
                    o.copy_from_slice(&t[v as usize]);
                }
            }
            Colors::Icc(t) => t.row(px, n, out),
            Colors::Bits { two, n } => spread(px, 0..out.len() / n, two, *n, out),
        }
    }
}

/// What the bits `cols` of a row are, `n` bytes each.
pub(super) fn spread(bits: &[u8], cols: std::ops::Range<usize>, two: &[[u8; 3]; 2], n: usize, out: &mut [u8]) {
    /// All bits of a byte where a bit is set, in the order of the pixels.
    static WIDE: [u64; 256] = {
        let mut t = [0; 256];
        let mut i = 0;
        while i < 256 * 8 {
            if i / 8 >> (7 - i % 8) & 1 == 1 {
                t[i / 8] |= 0xFF << (8 * (i % 8));
            }
            i += 1;
        }
        t
    };
    let bit = |i: usize| (bits[i / 8] >> (7 - i % 8) & 1) as usize;
    if n == 3 {
        out.as_chunks_mut::<3>().0.iter_mut().zip(cols).for_each(|(o, i)| *o = two[bit(i)]);
        return;
    }
    let head = (cols.start.next_multiple_of(8) - cols.start).min(cols.len());
    let (first, rest) = out[..cols.len()].split_at_mut(head);
    first.iter_mut().zip(cols.start..).for_each(|(o, i)| *o = two[bit(i)][0]);
    let (whole, last) = rest.as_chunks_mut::<8>();
    let at = (cols.start + head) / 8;
    let (clear, change) = (u64::from_ne_bytes([two[0][0]; 8]), u64::from_ne_bytes([two[0][0] ^ two[1][0]; 8]));
    whole.iter_mut().zip(&bits[at..]).for_each(|(o, b)| *o = (clear ^ WIDE[*b as usize] & change).to_le_bytes());
    last.iter_mut().zip(cols.end - cols.end % 8..).for_each(|(o, i)| *o = two[bit(i)][0]);
}

impl std::fmt::Debug for Image {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Image({}x{} n={})", self.w, self.h, self.n)
    }
}

impl Image {
    /// To be painted with the current colour.
    pub fn is_stencil(&self) -> bool {
        self.n == 1 && !self.gray
    }

    /// The memory its pixels take.
    pub fn bytes(&self) -> usize {
        let extra = self.extra.as_deref();
        self.data.len() + extra.and_then(|e| e.mask.as_ref()).map_or(0, |m| m.data.len()) + extra.and_then(|e| e.planes.as_ref()).map_or(0, |p| p.bytes())
    }

    fn new(w: usize, h: usize, n: usize, gray: bool, data: Vec<u8>, interpolate: bool) -> Image {
        Image { w: w as u32, h: h as u32, n: n as u8, gray, data: Arc::new(data), interpolate, file: None, extra: None }
    }

    /// One of bits, of which clear and set ones are `two`; rows that there
    /// are not are clear.
    fn of_bits(mut bits: Vec<u8>, w: usize, h: usize, two: [[u8; 3]; 2], interpolate: bool) -> Image {
        bits.resize(w.div_ceil(8) * h, 0);
        let n = if two.iter().all(|c| c[0] == c[1] && c[1] == c[2]) { 1 } else { 3 };
        Image { extra: Some(Arc::new(Extra { colors: Colors::Bits { two, n }, mask: None, planes: None })), ..Image::new(w, h, 1, true, bits, interpolate) }
    }

    /// With what `data` lacks worked in: opaque colours, or premultiplied
    /// ones as large as the larger of the image and its mask, but for each
    /// of them no larger than `want` needs.
    fn whole(self, want: (f32, f32)) -> Image {
        let Some(extra) = self.extra.clone() else { return self };
        let (mut w, mut h, n) = (self.w as usize, self.h as usize, self.n as usize);
        let base: Cow<[u8]> = match &extra.planes {
            Some(p) => Cow::Owned(p.image().data),
            None => Cow::Borrowed(&self.data[..]),
        };
        let (mut px, n) = match &extra.colors {
            Colors::Own => (Cow::Borrowed(&base[..]), n),
            Colors::Bits { two, n } => {
                let (row, mut px) = (w.div_ceil(8), vec![0u8; w * h * n]);
                par_bands(&mut px, w * n, (1usize << 16).div_ceil(w.max(1)), |first, band| {
                    band.chunks_exact_mut(w * n).zip(base[first * row..].chunks_exact(row)).for_each(|(o, bits)| spread(bits, 0..w, two, *n, o));
                });
                (Cow::Owned(px), *n)
            }
            c => {
                let mut rgb = vec![0u8; w * h * 3];
                par_bands(&mut rgb, 3, 1 << 15, |first, band| c.of(&base[first * n..first * n + band.len() / 3 * n], n, band));
                (Cow::Owned(rgb), 3)
            }
        };
        let Some(m) = extra.mask.clone().map(|m| m.whole((0.0, 0.0))) else { return Image { n: n as u8, gray: n == 1 && self.gray, data: Arc::new(px.into_owned()), extra: None, ..self } };
        // Scans have pictures of few pixels behind masks of many: what is
        // shown has as many as it has room for.
        let (mw, mh) = (m.w as usize, m.h as usize);
        let room = |m: usize, want: f32, own: usize| own.max(if want > 0.0 { m.min(want.ceil() as usize) } else { m });
        let (tw, th) = (room(mw, want.0, w), room(mh, want.1, h));
        if (tw, th) != (w, h) {
            px = Cow::Owned(resize(&px, w, h, tw, th, n));
            (w, h) = (tw, th);
        }
        let a = if (mw, mh) == (w, h) { Cow::Borrowed(&m.data[..]) } else { Cow::Owned(resize(&m.data, mw, mh, w, h, 1)) };
        Image { extra: None, ..Image::new(w, h, 4, false, with_alpha(&px, n, &a), self.interpolate) }
    }
}

const MAX_SAMPLES: u64 = 1 << 28;

/// Images of more pixels are read in bands where they are drawn smaller.
const LARGE: u64 = 1 << 25;

fn get_any(doc: &Document, d: &Dict, keys: &[&[u8]]) -> Object {
    for k in keys {
        if let Some(v) = d.get_nn(k) {
            return doc.resolve(v);
        }
    }
    Object::Null
}

/// Unpacks `bpc`-bit samples into one byte per sample (raw values; 16-bit
/// samples keep their high byte).
fn unpack(data: Vec<u8>, w: usize, h: usize, comps: usize, bpc: u32) -> Vec<u8> {
    let per_row = w * comps;
    let total = per_row * h;
    match bpc {
        8 => {
            let mut v = data;
            v.resize(total, 0);
            v
        }
        16 => {
            let stride = per_row * 2;
            let mut v = vec![0u8; total];
            for y in 0..h {
                for i in 0..per_row {
                    v[y * per_row + i] = *data.get(y * stride + i * 2).unwrap_or(&0);
                }
            }
            v
        }
        1 | 2 | 4 => {
            let stride = (per_row * bpc as usize).div_ceil(8);
            let mask = (1u32 << bpc) - 1;
            let mut v = vec![0u8; total];
            for y in 0..h {
                let row = data.get(y * stride..).unwrap_or(&[]);
                let out = &mut v[y * per_row..(y + 1) * per_row];
                match bpc {
                    1 => {
                        for (o, &b) in out.chunks_mut(8).zip(row) {
                            for (k, v) in o.iter_mut().enumerate() {
                                *v = b >> (7 - k) & 1;
                            }
                        }
                    }
                    _ => {
                        for (i, o) in out.iter_mut().enumerate() {
                            let bit = i * bpc as usize;
                            let b = row.get(bit >> 3).copied().unwrap_or(0) as u32;
                            *o = ((b >> (8 - bpc as usize - (bit & 7))) & mask) as u8;
                        }
                    }
                }
            }
            v
        }
        _ => vec![0; total],
    }
}

/// Bilevel images that are drawn smaller, at `want` device pixels, are
/// averaged down by these factors while still packed, leaving at least two
/// pixels each way for a device pixel. (1, 1) when `want` is not known.
pub fn bilevel_shrink(w: usize, h: usize, want: (f32, f32)) -> (usize, usize) {
    let f = |n: usize, want: f32| if want > 0.0 { ((n as f32 / want / 2.0) as usize).clamp(1, 255) } else { 1 };
    (f(w, want.0), f(h, want.1))
}

/// The factors by which a large image is averaged down as it is read: those
/// of [`bilevel_shrink`], and more where it had too many pixels otherwise.
/// (1, 1) for images that are not large.
pub fn large_shrink(w: usize, h: usize, want: (f32, f32)) -> (usize, usize) {
    if w as u64 * h as u64 <= LARGE || w > 1 << 20 || h > 1 << 24 {
        return (1, 1);
    }
    let (mut fx, mut fy) = bilevel_shrink(w, h, want);
    while (w.div_ceil(fx) * h.div_ceil(fy)) as u64 > MAX_SAMPLES && fx < 255 && fy < 255 {
        (fx, fy) = (fx + 1, fy + 1);
    }
    (fx, fy)
}

/// Appends the mean of each block of `fx` x `fy` (at most 255 each) pixels
/// of `n` bytes to `out`, whose rows are `w` pixels.
fn shrink_pixels(px: &[u8], w: usize, n: usize, fx: usize, fy: usize, out: &mut Vec<u8>) {
    match n {
        1 => shrink_n::<1>(px, w, fx, fy, out),
        3 => shrink_n::<3>(px, w, fx, fy, out),
        _ => shrink_n::<4>(px, w, fx, fy, out),
    }
}

fn shrink_n<const N: usize>(px: &[u8], w: usize, fx: usize, fy: usize, out: &mut Vec<u8>) {
    let mut sums = vec![[0u16; N]; w];
    for rows in px.chunks(w * N * fy) {
        sums.fill([0; N]);
        for row in rows.chunks_exact(w * N) {
            for (s, &v) in sums.as_flattened_mut().iter_mut().zip(row) {
                *s += v as u16;
            }
        }
        let high = rows.len() / (w * N);
        for block in sums.chunks(fx) {
            let mut sum = [0u32; N];
            for p in block {
                for (s, &v) in sum.iter_mut().zip(p) {
                    *s += v as u32;
                }
            }
            let count = (block.len() * high) as u32;
            out.extend_from_slice(&sum.map(|s| ((s + count / 2) / count) as u8));
        }
    }
}

wide! {
    /// Adds one digit of binary numbers to another, one number for each bit;
    /// what is to be added to the next digit is left in `carry`.
    fn add_bits(digit: &mut [u8], carry: &mut [u8]) {
        for (d, c) in digit.iter_mut().zip(carry) {
            (*d, *c) = (*d ^ *c, *d & *c);
        }
    }
}

/// Adds the set bits of each `fx` bits of `line`, times two to the `k`, to
/// `acc`. Eight more bytes are read than have bits.
fn windows(line: &[u8], fx: usize, k: u32, acc: &mut [u16]) {
    #[inline(always)]
    fn go(line: &[u8], fx: usize, k: u32, acc: &mut [u16]) {
        for (x, o) in acc.iter_mut().enumerate() {
            let (mut bit, mut left, mut sum) = (x * fx, fx, 0);
            while left > 0 {
                let n = left.min(56);
                let Some(word) = line.get(bit / 8..).and_then(|l| l.first_chunk()) else { break };
                sum += (u64::from_be_bytes(*word) << (bit % 8) >> (64 - n)).count_ones();
                (bit, left) = (bit + n, left - n);
            }
            *o += (sum << k) as u16;
        }
    }
    #[cfg(target_arch = "x86_64")]
    {
        #[target_feature(enable = "popcnt,bmi2")]
        fn quick(line: &[u8], fx: usize, k: u32, acc: &mut [u16]) {
            go(line, fx, k, acc);
        }
        if std::arch::is_x86_feature_detected!("popcnt") && std::arch::is_x86_feature_detected!("bmi2") {
            // SAFETY: the processor has both.
            return unsafe { quick(line, fx, k, acc) };
        }
    }
    go(line, fx, k, acc);
}

/// The set bits in each block of `fx` x `fy` pixels (at most 2^16) of a
/// packed bitmap: calls `f(row of blocks, counts, its pixels)` on all cores.
fn count_bits<const N: usize>(data: &[u8], w: usize, h: usize, fx: usize, fy: usize, f: &(dyn Fn(usize, &[u16], &mut [u8]) + Sync)) -> Vec<u8> {
    /// Set bits of each pair, and of each half, of a byte.
    static PAIRS: [[u8; 4]; 256] = {
        let mut t = [[0; 4]; 256];
        let mut i = 0;
        while i < 256 {
            let mut k = 0;
            while k < 4 {
                t[i][k] = (i >> (6 - 2 * k) & 3).count_ones() as u8;
                k += 1;
            }
            i += 1;
        }
        t
    };
    let stride = w.div_ceil(8);
    let ow = w.div_ceil(fx);
    let mut out = vec![0u8; ow * h.div_ceil(fy) * N];
    let min = (1usize << 18).div_ceil(w * fy);
    par_bands(&mut out, ow * N, min, |first, band| {
        // Room to read whole words past the end, and no stray bits there.
        let mut line = vec![0u8; stride + 8];
        let mut acc = vec![0u16; ow];
        // Counts of a few rows at a time fit in bytes.
        let mut small = vec![0u8; if matches!(fx, 1 | 2 | 4) { stride * 8 } else { 0 }];
        // Or in bits: how often each pixel is set in up to 63 rows, as the
        // digits of the number, the ones first.
        let mut digits = vec![0u8; if matches!(fx, 1 | 2 | 4) { 0 } else { line.len() * 6 }];
        for (k, out) in band.chunks_exact_mut(ow * N).enumerate() {
            let rows = (first + k) * fy..((first + k + 1) * fy).min(h);
            acc.fill(0);
            small.fill(0);
            for (n, y) in rows.clone().enumerate() {
                let src = data.get(y * stride..).unwrap_or(&[]);
                let len = src.len().min(stride);
                line[..len].copy_from_slice(&src[..len]);
                line[len..].fill(0);
                if w % 8 != 0 {
                    line[stride - 1] &= 0xFFu8 << (8 - w % 8);
                }
                let bytes = &line[..stride];
                match fx {
                    1 => {
                        for (o, &b) in small.chunks_exact_mut(8).zip(bytes) {
                            for (k, o) in o.iter_mut().enumerate() {
                                *o += b >> (7 - k) & 1;
                            }
                        }
                    }
                    2 => {
                        for (o, &b) in small.chunks_exact_mut(4).zip(bytes) {
                            let v = u32::from_ne_bytes([o[0], o[1], o[2], o[3]]) + u32::from_ne_bytes(PAIRS[b as usize]);
                            o.copy_from_slice(&v.to_ne_bytes());
                        }
                    }
                    4 => {
                        for (o, &b) in small.chunks_exact_mut(2).zip(bytes) {
                            let c = PAIRS[b as usize];
                            o[0] += c[0] + c[1];
                            o[1] += c[2] + c[3];
                        }
                    }
                    _ => {
                        let count = n % 63 + 1;
                        for digit in digits.chunks_exact_mut(line.len()).take(count.ilog2() as usize + 1) {
                            add_bits(digit, &mut line);
                        }
                        if count == 63 || y + 1 == rows.end {
                            for (k, digit) in digits.chunks_exact_mut(line.len()).enumerate().take(count.ilog2() as usize + 1) {
                                windows(digit, fx, k as u32, &mut acc);
                                digit.fill(0);
                            }
                        }
                    }
                }
                if matches!(fx, 1 | 2 | 4) && (n % 32 == 31 || y + 1 == rows.end) {
                    for (a, s) in acc.iter_mut().zip(small.iter_mut()) {
                        *a += std::mem::take(s) as u16;
                    }
                }
            }
            f(first + k, &acc, out);
        }
    });
    out
}

/// A packed bitmap averaged down by `fx` x `fy`, with `c[0]` and `c[1]` the
/// colours of its clear and set bits.
pub(super) fn shrink_bits<const N: usize>(data: &[u8], w: usize, h: usize, fx: usize, fy: usize, c: [[u8; N]; 2]) -> (Vec<u8>, usize, usize) {
    let (ow, oh) = (w.div_ceil(fx), h.div_ceil(fy));
    // The colours for every count out of `n`.
    let mix = |n: usize| -> Vec<[u8; N]> {
        (0..=n).map(|k| std::array::from_fn(|i| ((c[0][i] as usize * (n - k) + c[1][i] as usize * k + n / 2) / n) as u8)).collect()
    };
    // Blocks are whole but in the last column and the last row.
    let last = w - (ow - 1) * fx;
    let tables = |rows: usize| (mix(rows * fx), mix(rows * last));
    let (inner, bottom) = (tables(fy.min(h)), tables(h - (oh - 1) * fy));
    let out = count_bits::<N>(data, w, h, fx, fy, &|y, counts, out| {
        let (full, edge) = if y + 1 == oh { &bottom } else { &inner };
        let at = |t: &[[u8; N]], k: u16| t[(k as usize).min(t.len() - 1)];
        let n = full.len() - 1;
        if N == 1 && n.is_power_of_two() && n <= 128 {
            // The same without a table, for the compiler to vectorise.
            let (a, b, s) = (c[0][0] as u16, c[1][0] as u16, n.trailing_zeros());
            let n = n as u16;
            for (o, &k) in out.iter_mut().zip(counts) {
                *o = ((a * (n - k) + b * k + n / 2) >> s) as u8;
            }
        } else {
            for (o, &k) in out.chunks_exact_mut(N).zip(counts) {
                o.copy_from_slice(&at(full, k));
            }
        }
        out[(ow - 1) * N..].copy_from_slice(&at(edge, counts[ow - 1]));
    });
    (out, ow, oh)
}

struct Raw {
    w: usize,
    h: usize,
    comps: usize,
    bpc: u32,
    /// One byte per sample, raw values (0..2^bpc-1, or high byte for 16-bit);
    /// as stored in the file when `packed`.
    samples: Vec<u8>,
    packed: bool,
    /// The planes of a JPEG image, when `samples` are not made of them yet.
    planes: Option<jpeg::Planes>,
    /// JPX colour space hint and alpha.
    jpx_cs: Option<jpx::JpxColorSpace>,
    jpx_alpha: Option<Vec<u8>>,
}

/// With `planes`, a JPEG image of colours keeps the planes of its
/// components.
#[allow(clippy::too_many_arguments)]
fn decode_raw(doc: &Document, d: &Dict, data: Vec<u8>, codec: Option<ImageCodec>, is_mask: bool, want: (f32, f32), enough: f32, planes: bool) -> Option<Raw> {
    let mut w = doc.resolve(&get_any(doc, d, &[b"Width", b"W"])).as_int().unwrap_or(0).max(0) as usize;
    let mut h = doc.resolve(&get_any(doc, d, &[b"Height", b"H"])).as_int().unwrap_or(0).max(0) as usize;
    let mut bpc = if is_mask { 1 } else { get_any(doc, d, &[b"BitsPerComponent", b"BPC"]).as_int().unwrap_or(8) as u32 };
    if !matches!(bpc, 1 | 2 | 4 | 8 | 16) {
        bpc = 8;
    }
    match codec {
        Some(ImageCodec::Dct { color_transform }) => {
            let info = jpeg::read_info(&data).ok().map(|mut i| {
                if i.height == 0xFFFF && h > 0 {
                    i.height = i.height.min(h as u32);
                }
                i
            });
            let mut denom = 1u8;
            if let Some(i) = &info {
                if want.0 > 0.0 && (i.width as f32 / 8.0) >= want.0 * 1.25 && (i.height as f32 / 8.0) >= want.1 * 1.25 {
                    denom = 8;
                } else if want.0 > 0.0 {
                    let fits = |d: u8| i.width as f32 / d as f32 >= want.0 * enough && i.height as f32 / d as f32 >= want.1 * enough;
                    denom = [8, 4, 2, 1].into_iter().find(|&d| fits(d)).unwrap_or(1);
                }
            }
            let opts = jpeg::DecodeOptions { color_transform, scale_denom: denom, height: u16::try_from(h).ok() };
            let planes = (planes && info.as_ref().is_some_and(|i| matches!(i.components, 3 | 4))).then(|| jpeg::decode_planes(&data, &opts));
            if let Some(p) = planes {
                let p = match p {
                    Ok(p) => p,
                    Err(e) => {
                        doc.warn(format!("an image said to be JPEG is none: {}", e.0));
                        return None;
                    }
                };
                let (w, h, comps) = (p.width as usize, p.height as usize, p.components as usize);
                return Some(Raw { w, h, comps, bpc: 8, samples: Vec::new(), packed: false, jpx_cs: None, jpx_alpha: None, planes: Some(p) });
            }
            let img = match jpeg::decode(&data, &opts) {
                Ok(i) => i,
                Err(e) => {
                    doc.warn(format!("an image said to be JPEG is none: {}", e.0));
                    return None;
                }
            };
            let (jw, jh, comps, samples) = (img.width as usize, img.height as usize, img.components as usize, img.data);
            Some(Raw {
                w: jw,
                h: jh,
                comps,
                bpc: 8,
                samples,
                packed: false,
                jpx_cs: None,
                jpx_alpha: None,
                planes: None,
            })
        }
        Some(ImageCodec::Jpx) => {
            let fits = |r: u8| want.0 > 0.0 && (w >> r) as f32 >= want.0 * enough && (h >> r) as f32 >= want.1 * enough;
            let reduce = (1..=5).rev().find(|&r| fits(r)).unwrap_or(0);
            let img = match jpx::decode(&data, &jpx::JpxOptions { reduce }) {
                Ok(i) => i,
                Err(e) => {
                    doc.warn(format!("an image said to be JPEG 2000 is none: {}", e.0));
                    return None;
                }
            };
            Some(Raw {
                w: img.width as usize,
                h: img.height as usize,
                comps: img.components as usize,
                bpc: 8,
                samples: img.data,
                packed: false,
                jpx_cs: Some(img.colorspace),
                jpx_alpha: img.alpha,
                planes: None,
            })
        }
        Some(ImageCodec::Jbig2 { globals }) => {
            let bm = jbig2::decode_embedded(&data, globals.as_deref()).ok()?;
            w = bm.width as usize;
            h = bm.height as usize;
            let mut packed = bm.data;
            for b in packed.iter_mut() {
                *b = !*b;
            }
            Some(Raw { w, h, comps: 1, bpc: 1, samples: packed, packed: true, jpx_cs: None, jpx_alpha: None, planes: None })
        }
        Some(ImageCodec::Ccitt(mut p)) => {
            if p.columns == 0 || p.columns == 1728 && w != 0 && w != 1728 {
                // Columns default; trust the image width when they disagree.
                p.columns = if w > 0 { w as u32 } else { p.columns };
            }
            if p.rows == 0 {
                p.rows = h as u32;
            }
            let (packed, _e) = ccitt::decode(&data, &p);
            let cw = p.columns as usize;
            Some(Raw { w: cw.max(1), h, comps: 1, bpc: 1, samples: packed, packed: true, jpx_cs: None, jpx_alpha: None, planes: None })
        }
        None => {
            if w == 0 || h == 0 {
                return None;
            }
            Some(Raw { w, h, comps: if is_mask { 1 } else { 0 }, bpc, samples: data, packed: true, jpx_cs: None, jpx_alpha: None, planes: None })
        }
    }
}

/// The pixels of an image in the colours that it has in the file.
pub(crate) struct Samples {
    pub w: usize,
    pub h: usize,
    /// Bytes to a pixel, one for each colour.
    pub n: usize,
    pub px: Vec<u8>,
    /// Another colour space than the dictionary names.
    pub space: Option<Object>,
    /// The entry `Decode` has been followed.
    pub plain: bool,
    pub jpeg: bool,
}

/// Decodes an image without a change of its colours; those of a palette
/// become colours of its base.
pub(crate) fn samples(doc: &Document, s: &Stream) -> Option<Samples> {
    let (data, codec) = stream::decode(doc, s, true).ok()?;
    let d = &s.dict;
    let jpeg = matches!(codec, Some(ImageCodec::Dct { .. }));
    let mut raw = decode_raw(doc, d, data, codec, false, (0.0, 0.0), f32::INFINITY, false)?;
    if raw.jpx_alpha.is_some() || (raw.w as u64) * (raw.h as u64) > MAX_SAMPLES {
        return None;
    }
    let cs_obj = doc.dict_get(d, b"ColorSpace");
    let cs = if cs_obj.is_null() { None } else { ColorSpace::load(doc, &cs_obj, None) };
    let n = cs.as_ref().map_or(raw.comps, |c| c.n());
    if n == 0 || raw.comps != 0 && raw.comps != n {
        return None;
    }
    if raw.packed {
        raw.samples = unpack(std::mem::take(&mut raw.samples), raw.w, raw.h, n, raw.bpc);
    }
    raw.samples.resize(raw.w * raw.h * n, 0);
    let mut out = Samples { w: raw.w, h: raw.h, n, px: raw.samples, space: None, plain: false, jpeg };
    let max = if raw.bpc >= 8 { 255 } else { (1u32 << raw.bpc) - 1 };
    match cs.as_deref() {
        Some(ColorSpace::Indexed { base, hival, lookup }) => {
            let k = base.n();
            let decode = doc.dict_get(d, b"Decode");
            let (d0, d1) = decode.as_array().and_then(|a| Some((a.first()?.as_f32()?, a.get(1)?.as_f32()?))).unwrap_or((0.0, max as f32));
            let at = |v: u8| ((d0 + v as f32 * (d1 - d0) / max as f32).round().max(0.0) as usize).min(*hival) * k;
            let table: Vec<Vec<u8>> = (0..=255).map(|v| (0..k).map(|i| lookup.get(at(v) + i).copied().unwrap_or(0)).collect()).collect();
            out.px = out.px.iter().flat_map(|v| table[*v as usize].iter().copied()).collect();
            out.n = k;
            out.space = Some(doc.resolve(cs_obj.as_array()?.get(1)?));
            out.plain = true;
        }
        None if raw.jpx_cs.is_some() => out.space = Some(Object::name(match n {
            1 => b"DeviceGray",
            3 => b"DeviceRGB",
            4 => b"DeviceCMYK",
            _ => return None,
        })),
        _ if max < 255 => out.px.iter_mut().for_each(|v| *v = (*v as u32 * 255 / max) as u8),
        _ => {}
    }
    Some(out)
}

impl Image {
    /// Loads an image XObject. `want` is its approximate device size (for
    /// reduced-resolution decoding), `res` resources for named colour spaces.
    pub fn load(doc: &Document, s: &Stream, res: Option<&Dict>, want: (f32, f32)) -> Option<Image> {
        Self::load_as(doc, s, res, want, Goal::Whole).map(|i| i.whole(want))
    }

    /// The samples of an image XObject, averaged down where the device has
    /// far fewer pixels, and what makes colours of them. With `exact` a
    /// whole number of them is a pixel of the device.
    pub fn load_samples(doc: &Document, s: &Stream, res: Option<&Dict>, want: (f32, f32), exact: bool) -> Option<Image> {
        Self::load_as(doc, s, res, want, Goal::Samples { exact })
    }

    fn load_as(doc: &Document, s: &Stream, res: Option<&Dict>, want: (f32, f32), goal: Goal) -> Option<Image> {
        if let Some(img) = Self::load_large(doc, s, &s.dict, res, want, goal) {
            return Some(img);
        }
        let (data, codec) = stream::decode(doc, s, true).ok()?;
        Self::build(doc, &s.dict, data, codec, res, want, goal)
    }

    /// The size of an image, or of its mask where that is larger.
    pub fn full_size(doc: &Document, d: &Dict) -> (f32, f32) {
        let of = |d: &Dict| [b"Width".as_slice(), b"Height"].map(|k| doc.dict_get_int(d, k).unwrap_or(0).max(0) as f32);
        let mut size = of(d);
        for k in [b"SMask".as_slice(), b"Mask"] {
            if let Object::Stream(m) = doc.dict_get(d, k) {
                let m = of(&m.dict);
                size = [size[0].max(m[0]), size[1].max(m[1])];
            }
        }
        size.into()
    }

    /// A large image averaged down as its rows are read, never holding all
    /// of them. None where it is not large, drawn at its size or a picture
    /// of a codec. `d` stands for the dictionary of `s`.
    fn load_large(doc: &Document, s: &Stream, d: &Dict, res: Option<&Dict>, want: (f32, f32), goal: Goal) -> Option<Image> {
        let size = |k: &[u8]| doc.dict_get_int(d, k).unwrap_or(0).max(0) as usize;
        let (w, h) = (size(b"Width"), size(b"Height"));
        let (fx, fy) = large_shrink(w, h, want);
        if fx * fy == 1 {
            return None;
        }
        let bpc = match doc.dict_get_int(d, b"BitsPerComponent") {
            _ if doc.dict_get(d, b"ImageMask").as_bool() == Some(true) => return None,
            Some(b @ (2 | 4 | 8 | 16)) => b as usize,
            Some(1) => return None,
            _ => 8,
        };
        let cs = doc.dict_get(d, b"ColorSpace");
        let comps = if cs.is_null() { 1 } else { ColorSpace::load(doc, &cs, res)?.n().max(1) };
        let row = (w * comps * bpc).div_ceil(8);
        // Bands of whole blocks, about 1 MB each.
        let rows = ((1usize << 20) / row / fy).max(1) * fy;
        let band = |data: Vec<u8>, w: usize, rows: usize| {
            let mut d = d.clone();
            d.set(b"Width", Object::Int(w as i64));
            d.set(b"Height", Object::Int(rows as i64));
            Self::build(doc, &d, data, None, res, (0.0, 0.0), Goal::Mask).map(|i| i.whole((0.0, 0.0)))
        };
        let (tw, th) = (w.div_ceil(fx), h.div_ceil(fy));
        let mut out: Vec<u8> = Vec::new();
        let mut last = None;
        let (tx, rx) = std::sync::mpsc::sync_channel::<Vec<u8>>(0);
        std::thread::scope(|scope| {
            // One thread reads ahead of the other.
            let reader = scope.spawn(move || {
                let mut left = h;
                stream::decode_pieces(doc, s, row * rows, &mut |data| {
                    left = left.saturating_sub(rows);
                    tx.send(data).is_ok() && left > 0
                })
            });
            let mut left = h;
            for data in rx {
                let n = data.len().div_ceil(row).min(left);
                left -= n;
                let Some(img) = band(data, w, n) else { break };
                shrink_pixels(&img.data, w, img.n as usize, fx, fy, &mut out);
                last = Some((img.n, img.gray, img.interpolate));
                if left == 0 {
                    break;
                }
            }
            reader.join().is_ok_and(|r| r.unwrap_or(false))
        })
        .then_some(())?;
        let (n, gray, interpolate) = last?;
        // Rows that the data has not are of zeros.
        let full = tw * th * n as usize;
        if out.len() < full {
            let zero = band(vec![0; (comps * bpc).div_ceil(8)], 1, 1)?;
            out.extend(zero.data.iter().copied().cycle().take(full - out.len()));
        }
        let img = Image::new(tw, th, n as usize, gray, out, interpolate);
        Some(img.masked(doc, d, want, goal, None))
    }

    /// With the mask that its dictionary has, or this one.
    fn masked(self, doc: &Document, d: &Dict, want: (f32, f32), goal: Goal, own: Option<Image>) -> Image {
        // The mask is averaged down by itself, or then to the size of all.
        let size = if matches!(goal, Goal::Samples { .. }) || self.w as u64 * self.h as u64 > LARGE { want } else { (0.0, 0.0) };
        let mask = match (d.get_nn(b"SMask").map(|o| doc.resolve(o)), d.get_nn(b"Mask").map(|o| doc.resolve(o))) {
            _ if goal == Goal::Mask => None,
            (Some(Object::Stream(m)), _) => load_alpha(doc, &m, false, size, goal),
            (None, Some(Object::Stream(m))) => load_alpha(doc, &m, true, size, goal),
            _ => None,
        };
        let Some(m) = mask.or(own) else { return self };
        let (colors, planes) = match self.extra.and_then(Arc::into_inner) {
            Some(e) => (e.colors, e.planes),
            None => (Colors::Own, None),
        };
        Image { extra: Some(Arc::new(Extra { colors, mask: Some(m), planes })), ..self }
    }

    /// Inline image (dict with abbreviated keys + undecoded data).
    pub fn load_inline(doc: &Document, d: &Dict, raw: Vec<u8>, res: Option<&Dict>) -> Option<Image> {
        let (data, codec) = stream::decode_with_dict(doc, d, raw, true).ok()?;
        Self::build(doc, d, data, codec, res, (0.0, 0.0), Goal::Whole).map(|i| i.whole((0.0, 0.0)))
    }

    fn build(doc: &Document, d: &Dict, data: Vec<u8>, codec: Option<ImageCodec>, res: Option<&Dict>, want: (f32, f32), goal: Goal) -> Option<Image> {
        let is_mask = get_any(doc, d, &[b"ImageMask", b"IM"]).as_bool().unwrap_or(false);
        let interpolate = get_any(doc, d, &[b"Interpolate", b"I"]).as_bool().unwrap_or(false);
        // A picture may lose half its pixels each way where two and more are
        // left for one of the device, or just one.
        let enough = match goal {
            Goal::Samples { exact: true } => 0.98,
            Goal::Whole => f32::INFINITY,
            _ => 1.96,
        };
        let mut raw = decode_raw(doc, d, data, codec, is_mask, want, enough, matches!(goal, Goal::Samples { .. }) && !is_mask)?;
        let decode_arr: Option<Vec<f32>> = get_any(doc, d, &[b"Decode", b"D"]).as_array().map(|a| a.iter().map(|x| doc.resolve(x).as_f32().unwrap_or(0.0)).collect());
        // Bilevel ones that are averaged down are never unpacked.
        let (fx, fy) = if raw.packed && raw.bpc == 1 { bilevel_shrink(raw.w, raw.h, want) } else { (1, 1) };
        if raw.w == 0 || raw.h == 0 || raw.w.div_ceil(fx) as u64 * raw.h.div_ceil(fy) as u64 > MAX_SAMPLES {
            return None;
        }
        if is_mask {
            let invert = decode_arr.as_ref().map(|v| v.len() >= 2 && v[0] > v[1]).unwrap_or(false);
            let (clear, set) = if invert { (0, 255) } else { (255, 0) };
            let (fx, fy) = bilevel_shrink(raw.w, raw.h, want);
            if raw.packed && fx * fy > 1 {
                let (alpha, w, h) = shrink_bits(&raw.samples, raw.w, raw.h, fx, fy, [[clear], [set]]);
                return Some(Image::new(w, h, 1, false, alpha, interpolate));
            }
            if raw.packed {
                let img = Image::of_bits(raw.samples, raw.w, raw.h, [[clear; 3], [set; 3]], interpolate);
                let img = Image { gray: false, ..img };
                return Some(if goal == Goal::Whole { img.whole((0.0, 0.0)) } else { img });
            }
            let alpha = raw.samples.iter().map(|&s| if s == 0 { clear } else { set }).collect();
            return Some(Image::new(raw.w, raw.h, 1, false, alpha, interpolate));
        }
        // Colour space.
        let cs_obj = get_any(doc, d, &[b"ColorSpace", b"CS"]);
        let mut cs: Option<Arc<ColorSpace>> = if cs_obj.is_null() { None } else { ColorSpace::load(doc, &cs_obj, res) };
        if raw.jpx_cs.is_some() {
            let n = cs.as_ref().map_or(0, |c| c.n());
            if raw.comps == 2 && n != 2 || n > 0 && raw.comps == n + 1 {
                // A component more than there are colours is the opacity.
                let k = raw.comps;
                let alpha: Vec<u8> = raw.samples.chunks_exact(k).map(|p| p[k - 1]).collect();
                raw.samples = raw.samples.chunks_exact(k).flat_map(|p| &p[..k - 1]).copied().collect();
                raw.comps = k - 1;
                raw.jpx_alpha.get_or_insert(alpha);
            }
        }
        if cs.is_none() || raw.comps > 0 && cs.as_ref().map(|c| c.n()) != Some(raw.comps) {
            // Derive from the codec's component count, also where its own
            // palette has been applied to an Indexed image.
            if raw.comps > 0 {
                cs = Some(Arc::new(match (raw.comps, raw.jpx_cs) {
                    (_, Some(jpx::JpxColorSpace::Gray)) | (1, _) => ColorSpace::Gray,
                    (4, _) => ColorSpace::Cmyk,
                    _ => ColorSpace::Rgb,
                }));
            } else if cs.is_none() {
                cs = Some(Arc::new(ColorSpace::Gray));
            }
        }
        let cs = cs.unwrap();
        let ncomp = cs.n().max(1);
        if raw.comps == 0 {
            raw.comps = ncomp;
        } else if raw.comps != ncomp && !cs.is_indexed() {
            return None;
        }
        let shrink = match bilevel_shrink(raw.w, raw.h, want) {
            (1, 1) => None,
            f => (raw.packed && raw.bpc == 1 && ncomp == 1 && (matches!(goal, Goal::Samples { .. }) || d.get_nn(b"SMask").is_none() && d.get_nn(b"Mask").is_none())).then_some(f),
        };
        if shrink.is_none() && raw.w as u64 * raw.h as u64 > MAX_SAMPLES {
            return None;
        }
        let keys = if d.get_nn(b"SMask").is_none() { d.get_nn(b"Mask").map(|o| doc.resolve(o)) } else { None };
        let keys = keys.as_ref().and_then(|m| m.as_array());
        let shrink = shrink.filter(|_| keys.is_none());
        // Bits are unpacked to gray levels at once further down.
        let bits = raw.packed && raw.bpc == 1 && ncomp == 1 && keys.is_none();
        if raw.packed && shrink.is_none() && !bits {
            raw.samples = unpack(std::mem::take(&mut raw.samples), raw.w, raw.h, ncomp, raw.bpc);
        }
        let (w, h) = (raw.w, raw.h);
        let npix = w * h;
        let bpc = raw.bpc;
        let maxv = if bpc >= 8 { 255u32 } else { (1u32 << bpc) - 1 };
        let decode: Vec<(f32, f32)> = match &decode_arr {
            Some(v) if v.len() >= 2 * ncomp => (0..ncomp).map(|i| (v[2 * i], v[2 * i + 1])).collect(),
            _ => cs.default_decode(bpc.min(8)),
        };
        let default_decode = decode == cs.default_decode(bpc.min(8));
        let table_1 = || -> Vec<[u8; 3]> {
            if cs.is_indexed() {
                // Indexed decode maps sample -> index directly.
                let (d0, d1) = decode[0];
                (0..=maxv).map(|v| cs.to_rgb8(&[d0 + v as f32 * (d1 - d0) / maxv.max(1) as f32])).collect()
            } else {
                cs.table_1d(decode[0], maxv)
            }
        };
        if bits {
            let t = table_1();
            let gray = t.iter().all(|c| c[0] == c[1] && c[1] == c[2]);
            let img = match shrink {
                Some((fx, fy)) if gray => {
                    let (px, w, h) = shrink_bits(&raw.samples, w, h, fx, fy, [[t[0][0]], [t[1][0]]]);
                    Image::new(w, h, 1, true, px, interpolate)
                }
                Some((fx, fy)) => {
                    let (rgb, w, h) = shrink_bits(&raw.samples, w, h, fx, fy, [t[0], t[1]]);
                    Image::new(w, h, 3, false, rgb, interpolate)
                }
                None => Image::of_bits(raw.samples, w, h, [t[0], t[1]], interpolate),
            };
            return Some(img.masked(doc, d, want, goal, None));
        }
        // A JPEG image of colours that are drawn as they are keeps its planes.
        let plain = default_decode && maxv == 255 && keys.is_none();
        let kept = match (&raw.planes, &*cs) {
            (Some(p), ColorSpace::Rgb) if plain && p.components == 3 && ncomp == 3 => Some(Colors::Own),
            (Some(p), ColorSpace::Cmyk) if plain && p.components == 4 && ncomp == 4 => Some(Colors::Icc(default_cmyk().clone())),
            (Some(p), ColorSpace::Icc { t, .. }) if plain && p.components as usize == ncomp && ncomp == 3 && t.is_srgb() => Some(Colors::Own),
            (Some(p), ColorSpace::Icc { t, .. }) if plain && p.components as usize == ncomp && matches!(ncomp, 3 | 4) => Some(Colors::Icc(t.clone())),
            _ => None,
        };
        if let Some(colors) = kept {
            let extra = Extra { colors, mask: None, planes: raw.planes.take().map(Arc::new) };
            let img = Image { extra: Some(Arc::new(extra)), ..Image::new(w, h, ncomp, false, Vec::new(), interpolate) };
            return Some(img.masked(doc, d, want, goal, None));
        }
        if let Some(p) = raw.planes.take() {
            raw.samples = p.image().data;
        }
        raw.samples.resize(npix * ncomp, 0);
        // What a colour key leaves out.
        let mut alpha: Option<Vec<u8>> = raw.jpx_alpha.filter(|a| a.len() == npix);
        if let Some(ranges) = keys {
            let r: Vec<u32> = ranges.iter().map(|x| doc.resolve(x).as_int().unwrap_or(0).max(0) as u32).collect();
            if r.len() >= 2 * ncomp {
                let shift = if bpc == 16 { 8 } else { 0 };
                let within: Vec<(u32, u32)> = r.chunks_exact(2).take(ncomp).map(|r| (r[0] >> shift, r[1] >> shift)).collect();
                alpha = Some(raw.samples.chunks_exact(ncomp).map(|px| if px.iter().zip(&within).all(|(&v, r)| (r.0..=r.1).contains(&(v as u32))) { 0 } else { 255 }).collect());
            }
        }
        let mut plain = default_decode && maxv == 255;
        if !plain && matches!((&*cs, ncomp), (ColorSpace::Rgb | ColorSpace::Icc { .. }, 3) | (ColorSpace::Cmyk | ColorSpace::Icc { .. }, 4)) {
            // What the numbers stand for, as if they were plain bytes.
            let tables: Vec<[u8; 256]> = (0..ncomp)
                .map(|k| {
                    let (d0, d1) = decode[k.min(decode.len() - 1)];
                    std::array::from_fn(|v| ((d0 + (v as f32).min(maxv as f32) * (d1 - d0) / maxv as f32) * 255.0).round().clamp(0.0, 255.0) as u8)
                })
                .collect();
            par_bands(&mut raw.samples, ncomp, 1 << 16, |_, band| band.chunks_exact_mut(ncomp).for_each(|px| px.iter_mut().zip(&tables).for_each(|(v, t)| *v = t[*v as usize])));
            plain = true;
        }
        let (px, n, colors) = match &*cs {
            ColorSpace::Rgb if plain => (raw.samples, 3, Colors::Own),
            ColorSpace::Icc { t, .. } if plain && ncomp == 3 && t.is_srgb() => (raw.samples, 3, Colors::Own),
            ColorSpace::Gray if plain => (raw.samples, 1, Colors::Own),
            ColorSpace::Cmyk if plain => (raw.samples, 4, Colors::Icc(default_cmyk().clone())),
            ColorSpace::Icc { t, .. } if plain && matches!(ncomp, 3 | 4) => (raw.samples, ncomp, Colors::Icc(t.clone())),
            _ if ncomp == 1 => {
                // Single component (Gray / Indexed / Separation, any bpc): table.
                let t = table_1();
                let table: Box<[[u8; 3]; 256]> = Box::new(std::array::from_fn(|v| t[v.min(maxv as usize)]));
                if table.iter().all(|c| c[0] == c[1] && c[1] == c[2]) {
                    let mut v = raw.samples;
                    if (0..=255).any(|v| table[v as usize][0] != v) {
                        par_bands(&mut v, 1, 1 << 17, |_, band| band.iter_mut().for_each(|v| *v = table[*v as usize][0]));
                    }
                    (v, 1, Colors::Own)
                } else {
                    (raw.samples, 1, Colors::Table(table))
                }
            }
            _ => {
                // General: pixel by pixel; what was worked out last is kept
                // at a place that the samples say.
                const PLACES: usize = 1 << 13;
                let s = &raw.samples;
                let mut rgb = vec![0u8; npix * 3];
                par_bands(&mut rgb, 3, 1 << 15, |first, band| {
                    let mut kept = vec![(0u64, [0u8; 3], false); if ncomp <= 8 { PLACES } else { 1 }];
                    let mut comps = [0f32; 32];
                    for (out, px) in band.as_chunks_mut::<3>().0.iter_mut().zip(s[first * ncomp..].chunks_exact(ncomp)) {
                        let key = px.iter().take(8).fold(0, |k, v| k << 8 | *v as u64);
                        let place = (key.wrapping_mul(0x9E37_79B9_7F4A_7C15) >> 51) as usize & (kept.len() - 1);
                        let (k, c, known) = kept[place];
                        if known && k == key && ncomp <= 8 {
                            *out = c;
                            continue;
                        }
                        for (k, c) in comps.iter_mut().enumerate().take(ncomp) {
                            let (d0, d1) = decode[k.min(decode.len() - 1)];
                            *c = d0 + px[k] as f32 * (d1 - d0) / maxv as f32;
                        }
                        *out = cs.to_rgb8(&comps[..ncomp.min(32)]);
                        kept[place] = (key, *out, true);
                    }
                });
                (rgb, 3, Colors::Own)
            }
        };
        let mut img = Image::new(w, h, n, n == 1, px, interpolate);
        if !matches!(colors, Colors::Own) {
            img.extra = Some(Arc::new(Extra { colors, mask: None, planes: None }));
        }
        Some(img.masked(doc, d, want, goal, alpha.map(|a| Image::new(w, h, 1, true, a, interpolate))))
    }
}

/// What an image is decoded for.
#[derive(Clone, Copy, PartialEq)]
enum Goal {
    /// To be [`whole`](Image::whole).
    Whole,
    /// To be drawn from its samples.
    Samples { exact: bool },
    /// As the mask of another, or a part: without one of its own.
    Mask,
}

/// Pixels of `n` bytes (of gray, or of colours) as premultiplied RGBA with
/// these opacities.
fn with_alpha(px: &[u8], n: usize, a: &[u8]) -> Vec<u8> {
    let mut out = vec![0u8; a.len() * 4];
    par_bands(&mut out, 4, 1 << 16, |first, band| premultiply(&px[first * n..], n, &a[first..first + band.len() / 4], band));
    out
}

/// Decodes a soft mask or stencil mask: gray levels that are opacities.
/// Those of far more pixels than `want`, the device size of the image, are
/// averaged down where it is known; bits stay so where the image is to be
/// drawn from its samples.
fn load_alpha(doc: &Document, s: &Stream, stencil: bool, want: (f32, f32), goal: Goal) -> Option<Image> {
    let mut d = s.dict.clone();
    if !stencil && !doc.dict_get(&d, b"ImageMask").as_bool().unwrap_or(false) {
        d.set(b"ColorSpace", Object::name(b"DeviceGray"));
        d.remove(b"SMask");
        d.remove(b"Mask");
        if let Some(i) = Image::load_large(doc, s, &d, None, want, Goal::Mask) {
            return Some(i);
        }
    }
    let (data, codec) = stream::decode(doc, s, true).ok()?;
    // Stencil: 255 = paint -> opaque.
    let img = Image::build(doc, &d, data, codec, None, want, Goal::Mask)?;
    let bits = matches!(goal, Goal::Samples { .. }) && img.extra.as_ref().is_some_and(|e| matches!(e.colors, Colors::Bits { n: 1, .. }));
    let img = if bits { img } else { img.whole((0.0, 0.0)) };
    let img = match img.n {
        1 => img,
        n => Image { n: 1, data: Arc::new(img.data.chunks_exact(n as usize).map(|p| p[0]).collect()), ..img },
    };
    (img.w > 0 && img.h > 0).then_some(Image { gray: true, ..img })
}

/// Pixels of `n` bytes at another size: the mean of those that become one,
/// and the nearest one where they become more.
fn resize(d: &[u8], w: usize, h: usize, tw: usize, th: usize, n: usize) -> Vec<u8> {
    if (w, h) == (tw, th) {
        return d.to_vec();
    }
    let span = |i: usize, from: usize, to: usize| {
        let a = i * from / to;
        (a, ((i + 1) * from / to).clamp(a + 1, from))
    };
    let mut out = vec![0u8; tw * th * n];
    par_bands(&mut out, tw * n, 1 << 4, |first, band| {
        for (y, row) in band.chunks_exact_mut(tw * n).enumerate() {
            let (y0, y1) = span(first + y, h, th);
            for (x, o) in row.chunks_exact_mut(n).enumerate() {
                let (x0, x1) = span(x, w, tw);
                for (k, o) in o.iter_mut().enumerate() {
                    let sum: usize = (y0..y1).map(|v| (x0..x1).map(|u| d[(v * w + u) * n + k] as usize).sum::<usize>()).sum();
                    let count = (y1 - y0) * (x1 - x0);
                    *o = ((sum + count / 2) / count) as u8;
                }
            }
        }
    });
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn large_images_are_read_in_bands() {
        // 34 million pixels of 4 bits, with the filters of PNG and a palette.
        let (w, h) = (1usize << 20, 33usize);
        let mut rows = Vec::new();
        for y in 0..h {
            rows.push(if y == 0 { 0 } else { 2 });
            // Each row is a step up from the one above in every other pixel.
            rows.extend(std::iter::repeat_n(if y < 8 { 0x01 } else { 0 }, w / 2));
        }
        let data = crate::filter::flate_encode(&rows, 1);
        let mut pdf = b"%PDF-1.4\n1 0 obj\n<</Type/XObject/Subtype/Image/Filter/FlateDecode/DecodeParms<</Predictor 12/Colors 1/BitsPerComponent 4/Columns 1048576>>".to_vec();
        pdf.extend(format!("/Width {w}/Height {h}/BitsPerComponent 4/ColorSpace[/Indexed/DeviceRGB 15<{}>]", (0..16).map(|i| format!("{:02X}00{:02X}", i * 10, 255 - i)).collect::<String>()).bytes());
        pdf.extend(format!("/Length {}>>stream\n", data.len()).bytes());
        pdf.extend(&data);
        pdf.extend(b"\nendstream\nendobj\n2 0 obj\n<</Type/Catalog/Pages 3 0 R>>\nendobj\n3 0 obj\n<</Type/Pages/Kids[]/Count 0>>\nendobj\ntrailer<</Root 2 0 R>>\n");
        let doc = Document::from_bytes(pdf).unwrap();
        let o = doc.resolve(&Object::Ref(crate::pdf::object::ObjRef { num: 1, gen: 0 }));
        let s = o.as_stream().unwrap();
        let img = Image::load(&doc, s, None, (2048.0, 4.0)).unwrap();
        // 255 by 4 pixels become one.
        assert_eq!((img.w, img.h, img.n), (4113, 9, 3));
        // Pixels are 0 and the row's number plus one, up to 8, in turn; 127
        // of 255 are the second kind.
        let mean = |levels: [usize; 4]| ((levels.iter().map(|l| l * 10 * 127).sum::<usize>() + 510) / 1020) as u8;
        assert_eq!(img.data[0], mean([1, 2, 3, 4]));
        assert_eq!(img.data[4113 * 3], mean([5, 6, 7, 8]));
        assert_eq!(img.data[4113 * 6], mean([8, 8, 8, 8]));
        assert_eq!((img.data[1], img.data.len()), (0, 4113 * 9 * 3));
        // At its size it is all there.
        assert_eq!(large_shrink(w, h, (w as f32, h as f32)), (1, 1));
        assert_eq!(large_shrink(40_000, 20_000, (0.0, 0.0)), (2, 2));
        assert_eq!(large_shrink(4000, 3000, (100.0, 100.0)), (1, 1));
    }

    #[test]
    fn bits_are_averaged() {
        let (w, h) = (203usize, 37usize);
        let mut x = 9u32;
        let data: Vec<u8> = (0..w.div_ceil(8) * h)
            .map(|_| {
                x = x.wrapping_mul(1_103_515_245).wrapping_add(12345);
                (x >> 16) as u8
            })
            .collect();
        let bit = |x: usize, y: usize| (data[y * w.div_ceil(8) + x / 8] >> (7 - x % 8) & 1) as usize;
        for (fx, fy) in [(1, 2), (1, 37), (2, 1), (2, 2), (2, 4), (3, 5), (4, 4), (8, 37), (9, 2), (60, 50), (203, 3)] {
            let (out, ow, oh) = shrink_bits(&data, w, h, fx, fy, [[10u8, 200], [250, 0]]);
            assert_eq!((ow, oh), (w.div_ceil(fx), h.div_ceil(fy)));
            let one = shrink_bits(&data, w, h, fx, fy, [[255u8], [3]]).0;
            for y in 0..oh {
                for x in 0..ow {
                    let (mut n, mut set) = (0, 0);
                    for v in y * fy..((y + 1) * fy).min(h) {
                        for u in x * fx..((x + 1) * fx).min(w) {
                            n += 1;
                            set += bit(u, v);
                        }
                    }
                    let want = [(10 * (n - set) + 250 * set + n / 2) / n, (200 * (n - set) + n / 2) / n];
                    let o = (y * ow + x) * 2;
                    assert_eq!([out[o] as usize, out[o + 1] as usize], want, "{fx}x{fy} at {x},{y}");
                    assert_eq!(one[y * ow + x] as usize, (255 * (n - set) + 3 * set + n / 2) / n);
                }
            }
        }
    }
}
