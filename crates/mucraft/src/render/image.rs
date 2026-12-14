//! Image XObjects and inline images (ISO 32000-1 §8.9): decoding, colour
//! conversion, stencil / colour-key / soft masks.

use super::colorspace::{cmyk8_to_rgb8, ColorSpace};
use crate::codec::{ccitt, jbig2, jpeg, jpx};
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
    /// 1 = stencil alpha (255 = paint), 3 = opaque RGB, 4 = premultiplied RGBA.
    pub n: u8,
    pub data: Arc<Vec<u8>>,
    pub interpolate: bool,
}

impl std::fmt::Debug for Image {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Image({}x{} n={})", self.w, self.h, self.n)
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
fn unpack(data: &[u8], w: usize, h: usize, comps: usize, bpc: u32) -> Vec<u8> {
    let per_row = w * comps;
    let total = per_row * h;
    match bpc {
        8 => {
            let mut v = data[..data.len().min(total)].to_vec();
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
                        for (i, o) in out.iter_mut().enumerate() {
                            *o = (row.get(i >> 3).copied().unwrap_or(0) >> (7 - (i & 7))) & 1;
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

struct Raw {
    w: usize,
    h: usize,
    comps: usize,
    bpc: u32,
    /// One byte per sample, raw values (0..2^bpc-1, or high byte for 16-bit).
    samples: Vec<u8>,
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
            let img = jpeg::decode(&data, &jpeg::DecodeOptions { color_transform, scale_denom: denom }).ok()?;
            Some(Raw {
                w: img.width as usize,
                h: img.height as usize,
                comps: img.components as usize,
                bpc: 8,
                samples: img.data,
                jpx_cs: None,
                jpx_alpha: None,
            })
        }
        Some(ImageCodec::Jpx) => {
            let img = jpx::decode(&data, &jpx::JpxOptions::default()).ok()?;
            Some(Raw {
                w: img.width as usize,
                h: img.height as usize,
                comps: img.components as usize,
                bpc: 8,
                samples: img.data,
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
            Some(Raw { w, h, comps: 1, bpc: 1, samples: unpack(&packed, w, h, 1, 1), jpx_cs: None, jpx_alpha: None })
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
            Some(Raw { w: cw.max(1), h, comps: 1, bpc: 1, samples: unpack(&packed, cw.max(1), h, 1, 1), jpx_cs: None, jpx_alpha: None })
        }
        None => {
            if w == 0 || h == 0 {
                return None;
            }
            let comps = if is_mask {
                1
            } else {
                let cs = get_any(doc, d, &[b"ColorSpace", b"CS"]);
                match &cs {
                    Object::Null => 1,
                    _ => 0, // decided by caller; we compute below
                }
            };
            let _ = comps;
            Some(Raw { w, h, comps: 0, bpc, samples: data, jpx_cs: None, jpx_alpha: None })
        }
    }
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
            if raw.comps == 0 {
                raw.samples = unpack(&raw.samples, raw.w, raw.h, 1, 1);
            }
            let invert = decode_arr.as_ref().map(|v| v.len() >= 2 && v[0] > v[1]).unwrap_or(false);
            let alpha: Vec<u8> = raw.samples.iter().map(|&s| if (s == 0) != invert { 255 } else { 0 }).collect();
            return Some(Image { w: raw.w as u32, h: raw.h as u32, n: 1, data: Arc::new(alpha), interpolate });
        }
        // Colour space.
        let cs_obj = get_any(doc, d, &[b"ColorSpace", b"CS"]);
        let mut cs: Option<Arc<ColorSpace>> = if cs_obj.is_null() { None } else { ColorSpace::load(doc, &cs_obj, res) };
        if cs.is_none() || raw.comps > 0 && cs.as_ref().map(|c| c.n()) != Some(raw.comps) && !cs.as_ref().unwrap().is_indexed() {
            // Derive from the codec's component count.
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
            raw.samples = unpack(&raw.samples, raw.w, raw.h, ncomp, raw.bpc);
        } else if raw.comps != ncomp && !cs.is_indexed() {
            return None;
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
        let mut rgb = vec![0u8; npix * 3];
        let s = &raw.samples;
        match (&*cs, default_decode && maxv == 255) {
            (ColorSpace::Rgb, true) => rgb.copy_from_slice(&s[..npix * 3]),
            (ColorSpace::Gray, true) => {
                for i in 0..npix {
                    let v = s[i];
                    rgb[i * 3] = v;
                    rgb[i * 3 + 1] = v;
                    rgb[i * 3 + 2] = v;
                }
            }
            (ColorSpace::Cmyk, true) => {
                for i in 0..npix {
                    let c = cmyk8_to_rgb8(s[i * 4], s[i * 4 + 1], s[i * 4 + 2], s[i * 4 + 3]);
                    rgb[i * 3..i * 3 + 3].copy_from_slice(&c);
                }
            }
            _ if ncomp == 1 => {
                // Single component (Gray / Indexed / Separation, any bpc): table.
                let table = if cs.is_indexed() {
                    // Indexed decode maps sample -> index directly.
                    let (d0, d1) = decode[0];
                    (0..=maxv).map(|v| {
                        let idx = d0 + v as f32 * (d1 - d0) / maxv.max(1) as f32 * (maxv as f32 / maxv.max(1) as f32);
                        cs.to_rgb8(&[idx])
                    }).collect::<Vec<_>>()
                } else {
                    cs.table_1d(decode[0], maxv)
                };
                for i in 0..npix {
                    let c = table[(s[i] as u32).min(maxv) as usize];
                    rgb[i * 3..i * 3 + 3].copy_from_slice(&c);
                }
            }
            (ColorSpace::Icc { t, .. }, true) => {
                for i in 0..npix {
                    let c = t.to_rgb8(&s[i * ncomp..i * ncomp + ncomp]);
                    rgb[i * 3..i * 3 + 3].copy_from_slice(&c);
                }
            }
            _ => {
                // General: per pixel with memoisation.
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
            }
        }
        // Alpha from masks.
        let mut alpha: Option<Vec<u8>> = raw.jpx_alpha.filter(|a| a.len() == npix);
        if let Some(sm) = d.get_nn(b"SMask").map(|o| doc.resolve(o)) {
            if let (Some(ss), true) = (sm.as_stream(), depth == 0) {
                if let Some(a) = load_alpha(doc, ss, w, h, false) {
                    alpha = Some(a);
                }
            }
        } else if let Some(m) = d.get_nn(b"Mask").map(|o| doc.resolve(o)) {
            match &m {
                Object::Stream(ms) if depth == 0 => {
                    if let Some(a) = load_alpha(doc, ms, w, h, true) {
                        alpha = Some(a);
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
            None => Some(Image { w: w as u32, h: h as u32, n: 3, data: Arc::new(rgb), interpolate }),
            Some(a) => {
                let mut out = vec![0u8; npix * 4];
                for i in 0..npix {
                    let al = a[i] as u32;
                    for k in 0..3 {
                        out[i * 4 + k] = ((rgb[i * 3 + k] as u32 * al + 127) / 255) as u8;
                    }
                    out[i * 4 + 3] = a[i];
                }
                Some(Image { w: w as u32, h: h as u32, n: 4, data: Arc::new(out), interpolate })
            }
        }
    }
}

/// Decodes a soft mask (gray image -> alpha) or stencil mask, resampled to w x h.
fn load_alpha(doc: &Document, s: &Stream, w: usize, h: usize, stencil: bool) -> Option<Vec<u8>> {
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
    let (mw, mh, mut m) = a;
    if mw == 0 || mh == 0 {
        return None;
    }
    if mw != w || mh != h {
        let mut out = vec![0u8; w * h];
        for y in 0..h {
            let sy = y * mh / h;
            for x in 0..w {
                let sx = x * mw / w;
                out[y * w + x] = m[sy * mw + sx];
            }
        }
        m = out;
    }
    Some(m)
}
