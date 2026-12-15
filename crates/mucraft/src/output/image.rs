//! Images as PDF image XObjects: files that PDF can hold are kept as they
//! are (JPEG, JPEG 2000, plain PNG); others are compressed without loss.

use crate::codec::jpeg;
use crate::codec::png::flate_rows;
use crate::filter::flate_encode;
use crate::pdf::object::{Dict, Object};
use crate::render::image::Image;
use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};

pub struct ImageObject {
    pub dict: Dict,
    pub data: Vec<u8>,
    pub mask: Option<Box<ImageObject>>,
}

/// The images of a document so far, by their contents.
#[derive(Default)]
pub struct ImageStore(Mutex<HashMap<(u64, u64), Arc<OnceLock<Option<Arc<ImageObject>>>>>>);

fn hash(d: &[u8], seed: u64) -> (u64, u64) {
    let (mut a, mut b) = (seed ^ 0x9E37_79B9_7F4A_7C15, seed.wrapping_add(d.len() as u64) ^ 0xC2B2_AE3D_27D4_EB4F);
    let mut c = d.chunks_exact(16);
    for w in &mut c {
        let (x, y) = (u64::from_le_bytes(w[..8].try_into().unwrap()), u64::from_le_bytes(w[8..].try_into().unwrap()));
        a = (a ^ x).wrapping_mul(0x9FB2_1C65_1E98_DF25).rotate_left(29);
        b = (b ^ y).wrapping_mul(0xD6E8_FEB8_6659_FD93).rotate_left(31).wrapping_add(a);
    }
    for &x in c.remainder() {
        a = (a ^ x as u64).wrapping_mul(0x100_0000_01B3);
        b = b.wrapping_add(a).rotate_left(7).wrapping_mul(0x9FB2_1C65_1E98_DF25);
    }
    (a ^ a >> 32, b ^ b >> 29)
}

impl ImageStore {
    fn get(&self, key: (u64, u64), make: impl FnOnce() -> Option<ImageObject>) -> Option<Arc<ImageObject>> {
        let slot = self.0.lock().unwrap().entry(key).or_default().clone();
        slot.get_or_init(|| make().map(Arc::new)).clone()
    }

    /// An image file PDF can hold as it is.
    pub fn file(&self, d: &[u8]) -> Option<Arc<ImageObject>> {
        self.get(hash(d, 1), || file(d))
    }

    /// A decoded image; stencils are painted with `color`.
    pub fn image(&self, i: &Image, color: [u8; 3]) -> Option<Arc<ImageObject>> {
        if i.w == 0 || i.h == 0 {
            return None;
        }
        let tag = (i.w as u64) << 32 | (i.n as u64) << 25 | (i.gray as u64) << 24;
        let c = if i.is_stencil() { color.iter().fold(0, |v, &c| v << 8 | c as u64) } else { 0 };
        self.get(hash(&i.data, tag | c), || Some(raster(i, color)))
    }
}

fn name(d: &mut Dict, k: &[u8], v: &[u8]) {
    d.set(k, Object::name(v));
}

fn int(d: &mut Dict, k: &[u8], v: usize) {
    d.set(k, Object::Int(v as i64));
}

fn base(w: usize, h: usize, bits: usize) -> Dict {
    let mut d = Dict::new();
    name(&mut d, b"Type", b"XObject");
    name(&mut d, b"Subtype", b"Image");
    int(&mut d, b"Width", w);
    int(&mut d, b"Height", h);
    int(&mut d, b"BitsPerComponent", bits);
    d
}

/// Parameters of rows with PNG filters.
fn png_params(w: usize, n: usize, bits: usize) -> Object {
    let mut p = Dict::new();
    int(&mut p, b"Predictor", 15);
    int(&mut p, b"Colors", n);
    int(&mut p, b"BitsPerComponent", bits);
    int(&mut p, b"Columns", w);
    Object::Dict(Arc::new(p))
}

pub fn array(v: impl IntoIterator<Item = Object>) -> Object {
    Object::Array(Arc::new(v.into_iter().collect()))
}

fn file(d: &[u8]) -> Option<ImageObject> {
    if d.starts_with(&[0xFF, 0xD8]) {
        let i = jpeg::read_info(d).ok()?;
        if i.bits != 8 {
            return None;
        }
        let mut dict = base(i.width as usize, i.height as usize, 8);
        name(&mut dict, b"ColorSpace", match i.components {
            1 => b"DeviceGray",
            3 => b"DeviceRGB",
            4 => b"DeviceCMYK",
            _ => return None,
        });
        if i.components == 4 && i.adobe_transform.is_some() {
            dict.set(b"Decode", array((0..8).map(|k| Object::Int(1 - k % 2))));
        }
        name(&mut dict, b"Filter", b"DCTDecode");
        return Some(ImageObject { dict, data: d.to_vec(), mask: None });
    }
    if d.starts_with(b"\x89PNG\r\n\x1a\n") {
        return png(d);
    }
    if d.starts_with(&[0xFF, 0x4F, 0xFF, 0x51]) || d.get(4..8) == Some(b"jP  ") {
        return jpx(d);
    }
    None
}

/// JPEG 2000 of plain gray or RGB samples.
fn jpx(d: &[u8]) -> Option<ImageObject> {
    let at = d.windows(4).position(|w| w == [0xFF, 0x4F, 0xFF, 0x51])?;
    let head = &d[..at];
    let has = |b: &[u8]| head.windows(b.len()).any(|w| w == b);
    // Palettes, transparency and other colour spaces (sRGB is 16 and gray
    // 17 in a colr box) are decoded here.
    let plain = !has(b"colr") || has(b"colr\x01\0\0\0\0\0\x10") || has(b"colr\x01\0\0\0\0\0\x11");
    if has(b"pclr") || has(b"cdef") || !plain {
        return None;
    }
    let s = &d[at + 4..];
    let int = |p: usize| s.get(p..p + 4).map(|b| u32::from_be_bytes([b[0], b[1], b[2], b[3]]));
    let (w, h) = (int(4)?.checked_sub(int(12)?)?, int(8)?.checked_sub(int(16)?)?);
    let n = u16::from_be_bytes([*s.get(36)?, *s.get(37)?]);
    let mut dict = base(w as usize, h as usize, 8);
    name(&mut dict, b"ColorSpace", match n {
        1 => b"DeviceGray",
        3 => b"DeviceRGB",
        _ => return None,
    });
    dict.remove(b"BitsPerComponent");
    name(&mut dict, b"Filter", b"JPXDecode");
    Some(ImageObject { dict, data: d.to_vec(), mask: None })
}

/// A PNG without transparency or interlacing: its compressed rows are
/// what FlateDecode with a PNG predictor expects.
fn png(d: &[u8]) -> Option<ImageObject> {
    let mut p = 8;
    let (mut head, mut palette, mut data) = (None, None, Vec::new());
    while let Some(h) = d.get(p..p + 8) {
        let len = u32::from_be_bytes([h[0], h[1], h[2], h[3]]) as usize;
        let body = d.get(p + 8..p.checked_add(8)?.checked_add(len)?)?;
        match &h[4..8] {
            b"IHDR" => head = Some(body.get(..13)?),
            b"PLTE" => palette = Some(body),
            b"tRNS" => return None,
            b"IDAT" => data.extend_from_slice(body),
            b"IEND" => break,
            _ => {}
        }
        p += 12 + len;
    }
    let h = head?;
    let (w, ht) = (u32::from_be_bytes(h[..4].try_into().ok()?) as usize, u32::from_be_bytes(h[4..8].try_into().ok()?) as usize);
    if w == 0 || ht == 0 || data.is_empty() || h[10] != 0 || h[11] != 0 || h[12] != 0 {
        return None;
    }
    let bits = h[8] as usize;
    let mut dict = base(w, ht, bits);
    let n = match h[9] {
        0 => {
            name(&mut dict, b"ColorSpace", b"DeviceGray");
            1
        }
        2 => {
            name(&mut dict, b"ColorSpace", b"DeviceRGB");
            3
        }
        3 => {
            let pal = palette?;
            let count = pal.len() / 3;
            if count == 0 || count > 256 {
                return None;
            }
            dict.set(b"ColorSpace", array([Object::name(b"Indexed"), Object::name(b"DeviceRGB"), Object::Int(count as i64 - 1), Object::string(&pal[..count * 3])]));
            1
        }
        _ => return None,
    };
    name(&mut dict, b"Filter", b"FlateDecode");
    dict.set(b"DecodeParms", png_params(w, n, bits));
    Some(ImageObject { dict, data, mask: None })
}

/// Samples of 8 bits, rows tightly packed, with `n` components.
fn samples(w: usize, h: usize, n: usize, px: &[u8]) -> ImageObject {
    // Black and white ones take one bit a pixel.
    if n == 1 && px.iter().all(|&v| v == 0 || v == 255) {
        let stride = w.div_ceil(8);
        let mut bits = vec![0u8; stride * h];
        for (o, r) in bits.chunks_mut(stride).zip(px.chunks(w)) {
            for (b, v) in o.iter_mut().zip(r.chunks(8)) {
                *b = v.iter().enumerate().fold(0, |b, (i, v)| b | (v & 0x80) >> i);
            }
        }
        let mut dict = base(w, h, 1);
        name(&mut dict, b"ColorSpace", b"DeviceGray");
        name(&mut dict, b"Filter", b"FlateDecode");
        return ImageObject { dict, data: flate_encode(&bits, 6), mask: None };
    }
    let mut dict = base(w, h, 8);
    name(&mut dict, b"ColorSpace", if n == 1 { b"DeviceGray" } else { b"DeviceRGB" });
    name(&mut dict, b"Filter", b"FlateDecode");
    dict.set(b"DecodeParms", png_params(w, n, 8));
    ImageObject { dict, data: flate_rows(w, h, n, px, 6), mask: None }
}

/// Colours or, when they are all gray, gray levels.
fn colors(w: usize, h: usize, px: Vec<u8>) -> ImageObject {
    if px.chunks_exact(3).all(|p| p[0] == p[1] && p[1] == p[2]) {
        let g: Vec<u8> = px.chunks_exact(3).map(|p| p[0]).collect();
        return samples(w, h, 1, &g);
    }
    samples(w, h, 3, &px)
}

fn raster(i: &Image, color: [u8; 3]) -> ImageObject {
    let (w, h) = (i.w as usize, i.h as usize);
    let mut px = i.data.to_vec();
    px.resize(w * h * i.n as usize, 0);
    let mut o = match i.n {
        1 if i.gray => samples(w, h, 1, &px),
        1 => {
            // A colour seen through a mask.
            let mut o = samples(1, 1, 3, &color);
            o.mask = Some(Box::new(samples(w, h, 1, &px)));
            o
        }
        3 => colors(w, h, px),
        _ => {
            let alpha: Vec<u8> = px.chunks_exact(4).map(|p| p[3]).collect();
            let rgb = px
                .chunks_exact(4)
                .flat_map(|p| {
                    let a = p[3] as u32;
                    let f = |v: u8| if a == 0 { 255 } else { ((v as u32 * 255 + a / 2) / a).min(255) as u8 };
                    [f(p[0]), f(p[1]), f(p[2])]
                })
                .collect();
            let mut o = colors(w, h, rgb);
            if alpha.iter().any(|&a| a != 255) {
                o.mask = Some(Box::new(samples(w, h, 1, &alpha)));
            }
            o
        }
    };
    if i.interpolate {
        o.dict.set(b"Interpolate", Object::Bool(true));
    }
    o
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn files_are_kept_and_shared() {
        let px: Vec<u8> = (0..30 * 20 * 3).map(|i| (i * 7 % 251) as u8).collect();
        let file = crate::codec::png::encode_png(30, 20, 3, &px, 6);
        let s = ImageStore::default();
        let a = s.file(&file).unwrap();
        assert!(Arc::ptr_eq(&a, &s.file(&file).unwrap()));
        // Its rows are read as the image's samples.
        let stream = crate::pdf::object::Stream { dict: a.dict.clone(), raw: crate::pdf::object::Bytes::from_vec(a.data.clone()), id: None };
        assert_eq!(crate::pdf::stream::decode_direct(&stream).unwrap(), px);
        // With transparency it has to be taken apart.
        assert!(s.file(&crate::codec::png::encode_png(10, 15, 4, &px, 6)).is_none());
        let i = crate::formats::image_from_pixels(2, 1, 4, vec![200, 100, 0, 128, 9, 9, 9, 255]);
        let o = s.image(&i, [0; 3]).unwrap();
        assert!(o.mask.is_some());
    }
}
