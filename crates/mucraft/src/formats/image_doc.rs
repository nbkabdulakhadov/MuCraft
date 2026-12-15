//! Single images (JPEG, PNG, JPEG 2000, JBIG2, TIFF, GIF, BMP, JPEG XR) and image archives (CBZ/ZIP)
//! as documents: one image per page, 1 pixel = 1 point.

use super::zip::Zip;
use super::{image_from_pixels, PagedDocument};
use crate::codec::{jbig2, jpeg, jpx, png};
use crate::error::{Error, Result};
use crate::geom::Matrix;
use crate::render::device::Device;
use crate::render::image::Image;
use crate::raster::pixmap::BlendMode;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

/// Decodes a standalone image file.
pub fn decode_image_file(d: &[u8]) -> Option<Image> {
    let mut i = decode(d)?;
    let jpx = d.starts_with(&[0xFF, 0x4F, 0xFF, 0x51]) || d.get(4..8) == Some(b"jP  ");
    if d.starts_with(&[0xFF, 0xD8]) || (jpx || d.starts_with(b"\x89PNG")) && i.n != 4 {
        i.file = Some(Arc::new(d.to_vec()));
    }
    Some(i)
}

fn decode(d: &[u8]) -> Option<Image> {
    if d.starts_with(&[0xFF, 0xD8]) {
        let j = jpeg::decode(d, &jpeg::DecodeOptions::default()).ok()?;
        let px = if j.components == 4 {
            // Adobe CMYK JPEGs are stored inverted.
            let inv = jpeg::read_info(d).ok().and_then(|i| i.adobe_transform).is_some();
            j.data
                .chunks_exact(4)
                .flat_map(|c| {
                    let f = |v: u8| if inv { 255 - v } else { v };
                    crate::render::colorspace::cmyk8_to_rgb8(f(c[0]), f(c[1]), f(c[2]), f(c[3]))
                })
                .collect()
        } else {
            j.data
        };
        let ch = if j.components == 1 { 1 } else { 3 };
        return Some(image_from_pixels(j.width, j.height, ch, px));
    }
    if d.starts_with(b"\x89PNG") {
        let p = png::decode_png(d)?;
        return Some(image_from_pixels(p.width, p.height, p.channels, p.data));
    }
    if d.starts_with(&[0xFF, 0x4F, 0xFF, 0x51]) || d.get(4..8) == Some(b"jP  ") {
        let j = jpx::decode(d, &jpx::JpxOptions::default()).ok()?;
        let mut px = j.data;
        let mut ch = j.components as u8;
        if let Some(a) = j.alpha {
            px = px.chunks(ch as usize).zip(a.iter()).flat_map(|(c, &al)| {
                let mut v = if c.len() == 1 { vec![c[0]] } else { c[..3.min(c.len())].to_vec() };
                v.push(al);
                v
            }).collect();
            ch = if ch == 1 { 2 } else { 4 };
        } else if ch > 3 {
            px = px.chunks(ch as usize).flat_map(|c| [c[0], c[1], c[2]]).collect();
            ch = 3;
        }
        return Some(image_from_pixels(j.width, j.height, ch, px));
    }
    if d.starts_with(b"II*\0") || d.starts_with(b"MM\0*") {
        let t = crate::codec::tiff::decode(d)?;
        return Some(image_from_pixels(t.width, t.height, t.channels, t.data));
    }
    if d.starts_with(b"GIF8") {
        let g = crate::codec::gif::decode(d)?;
        let f = g.frames.first()?;
        return Some(image_from_pixels(g.width, g.height, 4, f.rgba.clone()));
    }
    if d.starts_with(b"BM") {
        let b = crate::codec::bmp::decode(d)?;
        return Some(image_from_pixels(b.width, b.height, b.channels, b.data));
    }
    if crate::codec::jxr::is_jxr(d) {
        let j = crate::codec::jxr::decode(d).ok()?;
        let n = (j.width * j.height) as usize;
        let colour: Vec<u8> = if j.components == 4 {
            j.data.chunks_exact(4).flat_map(|c| crate::render::colorspace::cmyk8_to_rgb8(c[0], c[1], c[2], c[3])).collect()
        } else {
            j.data
        };
        let ch = if j.components == 1 { 1 } else { 3 };
        let Some(a) = j.alpha.filter(|a| a.len() == n) else {
            return Some(image_from_pixels(j.width, j.height, ch, colour));
        };
        if j.premultiplied && ch == 3 {
            // Already premultiplied, as images keep their samples.
            let mut px = Vec::with_capacity(n * 4);
            for (c, &al) in colour.chunks_exact(3).zip(&a) {
                px.extend_from_slice(&[c[0].min(al), c[1].min(al), c[2].min(al), al]);
            }
            return Some(Image { w: j.width, h: j.height, n: 4, gray: false, data: Arc::new(px), interpolate: true, file: None });
        }
        let px: Vec<u8> = colour.chunks_exact(ch as usize).zip(&a).flat_map(|(c, &al)| c.iter().copied().chain(std::iter::once(al))).collect();
        return Some(image_from_pixels(j.width, j.height, ch + 1, px));
    }
    if d.starts_with(&[0x97, 0x4A, 0x42, 0x32]) {
        let b = jbig2::decode_file(d).ok()?;
        let mut px = Vec::with_capacity((b.width * b.height) as usize);
        for y in 0..b.height as usize {
            for x in 0..b.width as usize {
                px.push(if (b.data[y * b.stride + x / 8] >> (7 - x % 8)) & 1 == 1 { 0 } else { 255 });
            }
        }
        return Some(image_from_pixels(b.width, b.height, 1, px));
    }
    None
}

/// All frames of an image file (GIF animations, multi-page TIFF), or the
/// single image.
pub fn decode_image_frames(d: &[u8]) -> Option<Vec<Image>> {
    if d.starts_with(b"GIF8") {
        let g = crate::codec::gif::decode(d)?;
        return Some(g.frames.iter().map(|f| image_from_pixels(g.width, g.height, 4, f.rgba.clone())).collect());
    }
    decode_image_file(d).map(|i| vec![i])
}

enum Source {
    Single(Arc<Image>),
    Frames(Vec<Arc<Image>>),
    Zip(Zip, Vec<String>),
}

pub struct ImageDocument {
    src: Source,
    cache: Mutex<HashMap<usize, Option<Arc<Image>>>>,
}

fn natural_key(s: &str) -> Vec<(u64, String)> {
    let mut out = Vec::new();
    let mut num = String::new();
    let mut txt = String::new();
    for c in s.chars() {
        if c.is_ascii_digit() {
            if !txt.is_empty() {
                out.push((0, std::mem::take(&mut txt)));
            }
            num.push(c);
        } else {
            if !num.is_empty() {
                out.push((num.parse().unwrap_or(0), String::new()));
                num.clear();
            }
            txt.push(c.to_ascii_lowercase());
        }
    }
    if !num.is_empty() {
        out.push((num.parse().unwrap_or(0), String::new()));
    }
    if !txt.is_empty() {
        out.push((0, txt));
    }
    out
}

impl ImageDocument {
    pub fn single(img: Image) -> ImageDocument {
        ImageDocument { src: Source::Single(Arc::new(img)), cache: Mutex::new(HashMap::new()) }
    }

    /// One page per frame.
    pub fn frames(imgs: Vec<Image>) -> ImageDocument {
        if imgs.len() == 1 {
            return Self::single(imgs.into_iter().next().unwrap());
        }
        ImageDocument { src: Source::Frames(imgs.into_iter().map(Arc::new).collect()), cache: Mutex::new(HashMap::new()) }
    }

    pub fn from_zip(z: Zip) -> Result<ImageDocument> {
        let mut names: Vec<String> = z
            .entries
            .iter()
            .map(|e| e.name.clone())
            .filter(|n| {
                let l = n.to_ascii_lowercase();
                !l.starts_with("__macosx") && [".jpg", ".jpeg", ".png", ".jp2", ".j2k", ".jpx", ".jb2", ".tif", ".tiff", ".gif", ".bmp", ".jxr", ".wdp", ".hdp"].iter().any(|e| l.ends_with(e))
            })
            .collect();
        if names.is_empty() {
            return Err(Error::Unsupported("archive contains no images".into()));
        }
        names.sort_by_key(|n| natural_key(n));
        Ok(ImageDocument { src: Source::Zip(z, names), cache: Mutex::new(HashMap::new()) })
    }

    fn image(&self, i: usize) -> Option<Arc<Image>> {
        match &self.src {
            Source::Single(img) => Some(img.clone()),
            Source::Frames(f) => f.get(i).cloned(),
            Source::Zip(z, names) => {
                if let Some(c) = self.cache.lock().unwrap().get(&i) {
                    return c.clone();
                }
                let img = names.get(i).and_then(|n| z.read_name(n)).and_then(|d| decode_image_file(&d)).map(Arc::new);
                let mut cache = self.cache.lock().unwrap();
                if cache.len() > 8 {
                    cache.clear();
                }
                cache.insert(i, img.clone());
                img
            }
        }
    }
}

impl PagedDocument for ImageDocument {
    fn format(&self) -> &'static str {
        match self.src {
            Source::Single(_) | Source::Frames(_) => "Image",
            Source::Zip(..) => "CBZ",
        }
    }

    fn page_count(&self) -> usize {
        match &self.src {
            Source::Single(_) => 1,
            Source::Frames(f) => f.len(),
            Source::Zip(_, n) => n.len(),
        }
    }

    fn page_size(&self, i: usize) -> (f32, f32) {
        self.image(i).map(|im| (im.w as f32, im.h as f32)).unwrap_or((612.0, 792.0))
    }

    fn run_page(&self, i: usize, dev: &mut dyn Device, ctm: &Matrix) {
        let Some(img) = self.image(i) else { return };
        // Unit square -> page rectangle (image space y up).
        let m = Matrix::new(img.w as f32, 0.0, 0.0, -(img.h as f32), 0.0, img.h as f32).concat(ctm);
        dev.fill_image(&img, &m, 1.0, BlendMode::Normal);
    }
}
