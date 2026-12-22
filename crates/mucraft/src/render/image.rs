//! Image XObjects and inline images (ISO 32000-1 §8.9): decoding, colour
//! conversion, stencil / colour-key / soft masks.

use super::colorspace::{cmyk8_to_rgb8, ColorSpace};
use crate::codec::{ccitt, jbig2, jpeg, jpx, par_bands};
use crate::pdf::document::Document;
use crate::pdf::object::{Dict, Object, Stream};
use crate::pdf::stream::{self, ImageCodec};
use std::collections::HashMap;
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
}

const MAX_SAMPLES: u64 = 1 << 28;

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
        let mut small = vec![0u8; stride * 8];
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
                    3..=56 => {
                        for (x, o) in acc.iter_mut().enumerate() {
                            let bit = x * fx;
                            let word = u64::from_be_bytes(line[bit / 8..bit / 8 + 8].try_into().unwrap());
                            *o += (word << (bit % 8) >> (64 - fx)).count_ones() as u16;
                        }
                    }
                    _ => {
                        for (x, o) in acc.iter_mut().enumerate() {
                            *o += (x * fx..((x + 1) * fx).min(w)).map(|b| (line[b / 8] >> (7 - b % 8) & 1) as u16).sum::<u16>();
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
fn shrink_bits<const N: usize>(data: &[u8], w: usize, h: usize, fx: usize, fy: usize, c: [[u8; N]; 2]) -> (Vec<u8>, usize, usize) {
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
    /// JPX colour space hint and alpha.
    jpx_cs: Option<jpx::JpxColorSpace>,
    jpx_alpha: Option<Vec<u8>>,
}

fn decode_raw(doc: &Document, d: &Dict, data: Vec<u8>, codec: Option<ImageCodec>, is_mask: bool, want: (f32, f32)) -> Option<Raw> {
    let mut w = doc.resolve(&get_any(doc, d, &[b"Width", b"W"])).as_int().unwrap_or(0).max(0) as usize;
    let mut h = doc.resolve(&get_any(doc, d, &[b"Height", b"H"])).as_int().unwrap_or(0).max(0) as usize;
    let mut bpc = if is_mask { 1 } else { get_any(doc, d, &[b"BitsPerComponent", b"BPC"]).as_int().unwrap_or(8) as u32 };
    if !matches!(bpc, 1 | 2 | 4 | 8 | 16) {
        bpc = 8;
    }
    match codec {
        Some(ImageCodec::Dct { color_transform }) => {
            let info = jpeg::read_info(&data).ok();
            let mut denom = 1u8;
            if let Some(i) = &info {
                if want.0 > 0.0 && (i.width as f32 / 8.0) >= want.0 * 1.25 && (i.height as f32 / 8.0) >= want.1 * 1.25 {
                    denom = 8;
                }
            }
            let img = match jpeg::decode(&data, &jpeg::DecodeOptions { color_transform, scale_denom: denom }) {
                Ok(i) => i,
                Err(e) => {
                    doc.warn(format!("an image said to be JPEG is none: {}", e.0));
                    return None;
                }
            };
            let (jw, mut jh, comps, mut samples) = (img.width as usize, img.height as usize, img.components as usize, img.data);
            // The greatest height there is stands for one not known when the
            // file was begun.
            if denom == 1 && jh == 0xFFFF && h > 0 && h < jh {
                jh = h;
                samples.truncate(jw * jh * comps);
            }
            Some(Raw {
                w: jw,
                h: jh,
                comps,
                bpc: 8,
                samples,
                packed: false,
                jpx_cs: None,
                jpx_alpha: None,
            })
        }
        Some(ImageCodec::Jpx) => {
            let img = match jpx::decode(&data, &jpx::JpxOptions::default()) {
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
            Some(Raw { w, h, comps: 1, bpc: 1, samples: packed, packed: true, jpx_cs: None, jpx_alpha: None })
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
            Some(Raw { w: cw.max(1), h, comps: 1, bpc: 1, samples: packed, packed: true, jpx_cs: None, jpx_alpha: None })
        }
        None => {
            if w == 0 || h == 0 {
                return None;
            }
            Some(Raw { w, h, comps: if is_mask { 1 } else { 0 }, bpc, samples: data, packed: true, jpx_cs: None, jpx_alpha: None })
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
    let mut raw = decode_raw(doc, d, data, codec, false, (0.0, 0.0))?;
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
        let (data, codec) = stream::decode(doc, s, true).ok()?;
        Self::build(doc, &s.dict, data, codec, res, want, 0)
    }

    /// Inline image (dict with abbreviated keys + undecoded data).
    pub fn load_inline(doc: &Document, d: &Dict, raw: Vec<u8>, res: Option<&Dict>) -> Option<Image> {
        let (data, codec) = stream::decode_with_dict(doc, d, raw, true).ok()?;
        Self::build(doc, d, data, codec, res, (0.0, 0.0), 0)
    }

    fn build(doc: &Document, d: &Dict, data: Vec<u8>, codec: Option<ImageCodec>, res: Option<&Dict>, want: (f32, f32), depth: u32) -> Option<Image> {
        let is_mask = get_any(doc, d, &[b"ImageMask", b"IM"]).as_bool().unwrap_or(false);
        let interpolate = get_any(doc, d, &[b"Interpolate", b"I"]).as_bool().unwrap_or(false);
        let mut raw = decode_raw(doc, d, data, codec, is_mask, want)?;
        let decode_arr: Option<Vec<f32>> = get_any(doc, d, &[b"Decode", b"D"]).as_array().map(|a| a.iter().map(|x| doc.resolve(x).as_f32().unwrap_or(0.0)).collect());
        if (raw.w as u64) * (raw.h as u64) > MAX_SAMPLES || raw.w == 0 || raw.h == 0 {
            return None;
        }
        if is_mask {
            let invert = decode_arr.as_ref().map(|v| v.len() >= 2 && v[0] > v[1]).unwrap_or(false);
            let (clear, set) = if invert { (0, 255) } else { (255, 0) };
            let (fx, fy) = bilevel_shrink(raw.w, raw.h, want);
            if raw.packed && fx * fy > 1 {
                let (alpha, w, h) = shrink_bits(&raw.samples, raw.w, raw.h, fx, fy, [[clear], [set]]);
                return Some(Image { w: w as u32, h: h as u32, n: 1, gray: false, data: Arc::new(alpha), interpolate, file: None });
            }
            if raw.packed {
                raw.samples = unpack(std::mem::take(&mut raw.samples), raw.w, raw.h, 1, 1);
            }
            let alpha: Vec<u8> = raw.samples.iter().map(|&s| if s == 0 { clear } else { set }).collect();
            return Some(Image { w: raw.w as u32, h: raw.h as u32, n: 1, gray: false, data: Arc::new(alpha), interpolate, file: None });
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
            f => (raw.packed && raw.bpc == 1 && ncomp == 1 && d.get_nn(b"SMask").is_none() && d.get_nn(b"Mask").is_none()).then_some(f),
        };
        if raw.packed && shrink.is_none() {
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
        if let Some((fx, fy)) = shrink {
            let t = table_1();
            if t.iter().all(|c| c[0] == c[1] && c[1] == c[2]) {
                let (px, w, h) = shrink_bits(&raw.samples, w, h, fx, fy, [[t[0][0]], [t[1][0]]]);
                return Some(Image { w: w as u32, h: h as u32, n: 1, gray: true, data: Arc::new(px), interpolate, file: None });
            }
            let (rgb, w, h) = shrink_bits(&raw.samples, w, h, fx, fy, [t[0], t[1]]);
            return Some(Image { w: w as u32, h: h as u32, n: 3, gray: false, data: Arc::new(rgb), interpolate, file: None });
        }
        // The raw samples are looked at again for a colour key.
        let keyed = d.get_nn(b"SMask").is_none() && matches!(d.get_nn(b"Mask").map(|o| doc.resolve(o)), Some(Object::Array(_)));
        let mut take = || if keyed { raw.samples.clone() } else { std::mem::take(&mut raw.samples) };
        // Converts all pixels, on all cores.
        let convert = |s: &[u8], f: &(dyn Fn(&[u8], &mut [u8]) + Sync)| {
            let mut rgb = vec![0u8; npix * 3];
            par_bands(&mut rgb, 3, 1 << 15, |first, band| f(&s[first * ncomp..], band));
            rgb
        };
        let mut gray = false;
        let rgb = match (&*cs, default_decode && maxv == 255) {
            (ColorSpace::Rgb, true) => {
                let mut v = take();
                v.resize(npix * 3, 0);
                v
            }
            (ColorSpace::Gray, true) => {
                gray = true;
                let mut v = take();
                v.resize(npix, 0);
                v
            }
            (ColorSpace::Cmyk, true) => convert(&raw.samples, &|s, out| {
                for (o, p) in out.chunks_exact_mut(3).zip(s.chunks_exact(4)) {
                    o.copy_from_slice(&cmyk8_to_rgb8(p[0], p[1], p[2], p[3]));
                }
            }),
            _ if ncomp == 1 => {
                // Single component (Gray / Indexed / Separation, any bpc): table.
                let mut table = [[0u8; 3]; 256];
                let t = table_1();
                for (v, c) in table.iter_mut().enumerate() {
                    *c = t[v.min(maxv as usize)];
                }
                if table.iter().all(|c| c[0] == c[1] && c[1] == c[2]) {
                    gray = true;
                    let mut v = take();
                    v.resize(npix, 0);
                    par_bands(&mut v, 1, 1 << 17, |_, band| band.iter_mut().for_each(|v| *v = table[*v as usize][0]));
                    v
                } else {
                    convert(&raw.samples, &|s, out| {
                        for (o, &v) in out.chunks_exact_mut(3).zip(s) {
                            o.copy_from_slice(&table[v as usize]);
                        }
                    })
                }
            }
            (ColorSpace::Icc { t, .. }, true) => convert(&raw.samples, &|s, out| {
                for (o, p) in out.chunks_exact_mut(3).zip(s.chunks_exact(ncomp)) {
                    o.copy_from_slice(&t.to_rgb8(p));
                }
            }),
            _ => {
                // General: per pixel with memoisation.
                let s = &raw.samples;
                let mut rgb = vec![0u8; npix * 3];
                let mut memo: HashMap<[u8; 8], [u8; 3]> = HashMap::new();
                let mut comps = [0f32; 32];
                for i in 0..npix {
                    let px = &s[i * ncomp..i * ncomp + ncomp];
                    let mut key = [0u8; 8];
                    let keyed = ncomp <= 8;
                    if keyed {
                        key[..ncomp].copy_from_slice(px);
                        if let Some(c) = memo.get(&key) {
                            rgb[i * 3..i * 3 + 3].copy_from_slice(c);
                            continue;
                        }
                    }
                    for k in 0..ncomp.min(32) {
                        let (d0, d1) = decode[k.min(decode.len() - 1)];
                        comps[k] = d0 + px[k] as f32 * (d1 - d0) / maxv as f32;
                    }
                    let c = cs.to_rgb8(&comps[..ncomp]);
                    if keyed && memo.len() < 65536 {
                        memo.insert(key, c);
                    }
                    rgb[i * 3..i * 3 + 3].copy_from_slice(&c);
                }
                rgb
            }
        };
        let s = &raw.samples;
        // Alpha from masks.
        let mut alpha: Option<Vec<u8>> = raw.jpx_alpha.filter(|a| a.len() == npix);
        let (mut rgb, mut w, mut h) = (rgb, w, h);
        // Scans have pictures of few pixels behind masks of many: what is
        // shown has as many as it has room for.
        let mut fit = |mask: (usize, usize, Vec<u8>)| {
            let (mw, mh, m) = mask;
            let room = |m: usize, want: f32, own: usize| own.max(if want > 0.0 { m.min(want.ceil() as usize) } else { m });
            let (tw, th) = (room(mw, want.0, w), room(mh, want.1, h));
            if (tw, th) != (w, h) {
                rgb = resize(&rgb, w, h, tw, th, if gray { 1 } else { 3 });
                (w, h) = (tw, th);
            }
            resize(&m, mw, mh, tw, th, 1)
        };
        if let Some(sm) = d.get_nn(b"SMask").map(|o| doc.resolve(o)) {
            if let (Some(ss), true) = (sm.as_stream(), depth == 0) {
                if let Some(a) = load_alpha(doc, ss, false) {
                    alpha = Some(fit(a));
                }
            }
        } else if let Some(m) = d.get_nn(b"Mask").map(|o| doc.resolve(o)) {
            match &m {
                Object::Stream(ms) if depth == 0 => {
                    if let Some(a) = load_alpha(doc, ms, true) {
                        alpha = Some(fit(a));
                    }
                }
                Object::Array(ranges) => {
                    let r: Vec<u32> = ranges.iter().map(|x| doc.resolve(x).as_int().unwrap_or(0).max(0) as u32).collect();
                    if r.len() >= 2 * ncomp {
                        let mut a = vec![255u8; npix];
                        for i in 0..npix {
                            let px = &s[i * ncomp..i * ncomp + ncomp];
                            let shift = if bpc == 16 { 8 } else { 0 };
                            let inside = (0..ncomp).all(|k| {
                                let v = px[k] as u32;
                                let (lo, hi) = (r[2 * k] >> shift, r[2 * k + 1] >> shift);
                                v >= lo && v <= hi
                            });
                            if inside {
                                a[i] = 0;
                            }
                        }
                        alpha = Some(a);
                    }
                }
                _ => {}
            }
        }
        match alpha {
            None => Some(Image { w: w as u32, h: h as u32, n: if gray { 1 } else { 3 }, gray, data: Arc::new(rgb), interpolate, file: None }),
            Some(a) => {
                let mut out = vec![0u8; w * h * 4];
                let n = if gray { 1 } else { 3 };
                par_bands(&mut out, 4, 1 << 16, |first, band| {
                    for ((o, p), &al) in band.chunks_exact_mut(4).zip(rgb[first * n..].chunks_exact(n)).zip(&a[first..]) {
                        for k in 0..3 {
                            o[k] = ((p[k % n] as u32 * al as u32 + 127) / 255) as u8;
                        }
                        o[3] = al;
                    }
                });
                Some(Image { w: w as u32, h: h as u32, n: 4, gray: false, data: Arc::new(out), interpolate, file: None })
            }
        }
    }
}

/// Decodes a soft mask (gray image -> alpha) or stencil mask: its size and
/// opacities.
fn load_alpha(doc: &Document, s: &Stream, stencil: bool) -> Option<(usize, usize, Vec<u8>)> {
    let (data, codec) = stream::decode(doc, s, true).ok()?;
    let d = &s.dict;
    let a = if stencil || doc.dict_get(d, b"ImageMask").as_bool().unwrap_or(false) {
        let img = Image::build(doc, d, data, codec, None, (0.0, 0.0), 1)?;
        // Stencil: 255 = paint -> opaque.
        (img.w as usize, img.h as usize, img.data.to_vec())
    } else {
        let mut dd = d.clone();
        dd.set(b"ColorSpace", Object::name(b"DeviceGray"));
        dd.remove(b"SMask");
        dd.remove(b"Mask");
        let img = Image::build(doc, &dd, data, codec, None, (0.0, 0.0), 1)?;
        let g: Vec<u8> = match img.n {
            3 => img.data.chunks_exact(3).map(|p| p[0]).collect(),
            4 => img.data.chunks_exact(4).map(|p| p[0]).collect(),
            _ => img.data.to_vec(),
        };
        (img.w as usize, img.h as usize, g)
    };
    (a.0 > 0 && a.1 > 0).then_some(a)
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
