//! Images (one or more to a file) and image archives (CBZ, CBT) as
//! documents: an image to a page, at its resolution (96 pixels to the inch
//! where the file does not say).

use super::zip::Zip;
use super::{image_from_pixels, PagedDocument};
use crate::codec::{gif, jbig2, jpeg, jpx, png, raster, tiff, webp};
use crate::error::{Error, Result};
use crate::geom::Matrix;
use crate::render::device::Device;
use crate::render::image::Image;
use crate::raster::pixmap::BlendMode;
use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};

/// Decodes a standalone image file (the first image in it).
pub fn decode_image_file(d: &[u8]) -> Option<Image> {
    decode_image(d, "")
}

/// Like [`decode_image_file`], for formats known by their extension, too.
pub fn decode_image(d: &[u8], ext: &str) -> Option<Image> {
    let mut i = decode(d).or_else(|| {
        let r = raster::decode(d, ext)?;
        Some(image_from_pixels(r.width, r.height, r.channels, r.data))
    })?;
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
    if webp::is_webp(d) {
        let w = webp::decode(d, false)?;
        return Some(image_from_pixels(w.width, w.height, w.channels, w.frames.into_iter().next()?));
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
            return Some(Image { w: j.width, h: j.height, n: 4, gray: false, data: Arc::new(px), interpolate: true, file: None, extra: None });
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

/// How an image is to be shown: its orientation (1 to 8, as EXIF counts
/// them) and its pixels to the inch.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Placement {
    pub turn: u8,
    pub dpi: (f32, f32),
}

/// What an image file says about its orientation and resolution.
pub fn placement(d: &[u8], ifd: Option<usize>) -> Placement {
    let per_meter = |x: u32, y: u32| (x as f32 * 0.0254, y as f32 * 0.0254);
    let (mut turn, mut dpi) = (1, None);
    if d.starts_with(&[0xFF, 0xD8]) {
        let mut p = 2;
        while let Some(h) = d.get(p..p + 4).filter(|h| h[0] == 0xFF && !matches!(h[1], 0xD9 | 0xDA)) {
            let len = u16::from_be_bytes([h[2], h[3]]) as usize;
            let seg = d.get(p + 4..(p + 2 + len).min(d.len())).unwrap_or(&[]);
            match h[1] {
                0xE0 if seg.starts_with(b"JFIF\0") && seg.len() >= 12 => {
                    let v = |i: usize| u16::from_be_bytes([seg[i], seg[i + 1]]) as f32;
                    match seg[7] {
                        1 => dpi = Some((v(8), v(10))),
                        2 => dpi = Some((v(8) * 2.54, v(10) * 2.54)),
                        _ => {}
                    }
                }
                0xE1 if seg.starts_with(b"Exif\0\0") => {
                    if let Some((t, r)) = tiff::placement(&seg[6..], None) {
                        turn = t;
                        dpi = dpi.or(r);
                    }
                }
                _ => {}
            }
            p += 2 + len.max(2);
        }
    } else if d.starts_with(b"\x89PNG") {
        let mut p = 8;
        while let Some(h) = d.get(p..p + 8) {
            let len = u32::from_be_bytes([h[0], h[1], h[2], h[3]]) as usize;
            let body = d.get(p + 8..(p + 8).saturating_add(len)).unwrap_or(&[]);
            match &h[4..8] {
                b"pHYs" if body.len() >= 9 && body[8] == 1 => {
                    let v = |i: usize| u32::from_be_bytes([body[i], body[i + 1], body[i + 2], body[i + 3]]);
                    dpi = Some(per_meter(v(0), v(4)));
                }
                b"eXIf" => turn = tiff::placement(body, None).map_or(1, |t| t.0),
                b"IEND" => break,
                _ => {}
            }
            p = (p + 12).saturating_add(len);
        }
    } else if d.starts_with(b"BM") && d.len() > 46 {
        let v = |i: usize| u32::from_le_bytes([d[i], d[i + 1], d[i + 2], d[i + 3]]);
        if v(14) >= 40 {
            dpi = Some(per_meter(v(38), v(42)));
        }
    } else if let Some((t, r)) = tiff::placement(d, ifd) {
        (turn, dpi) = (t, r);
    } else if d.get(4..8) == Some(b"jP  ") {
        // The resolution box: two fractions with decimal exponents.
        let head = &d[..d.len().min(4096)];
        if let Some(b) = head.windows(4).position(|w| w == b"resc" || w == b"resd").and_then(|i| head.get(i + 4..i + 14)) {
            let v = |i: usize, e: usize| u16::from_be_bytes([b[i], b[i + 1]]) as f32 / u16::from_be_bytes([b[i + 2], b[i + 3]]).max(1) as f32 * 10f32.powi(b[e] as i8 as i32) * 0.0254;
            dpi = Some((v(4, 9), v(0, 8)));
        }
    }
    let sound = |v: f32| (10.0..20_000.0).contains(&v);
    Placement { turn, dpi: dpi.filter(|d| sound(d.0) && sound(d.1)).unwrap_or((96.0, 96.0)) }
}

/// The size of an image file in points, at its own resolution.
pub fn natural_size(d: &[u8]) -> Option<(f32, f32)> {
    let (w, h) = quick_size(d).or_else(|| decode_image_file(d).map(|i| (i.w, i.h)))?;
    let p = placement(d, None);
    Some((w as f32 * 72.0 / p.dpi.0, h as f32 * 72.0 / p.dpi.1)).filter(|s| s.0 > 0.0 && s.1 > 0.0)
}

/// An image of a document, decoded when it is needed.
enum Source {
    /// A file and, in TIFF files, the place of the page.
    File(Arc<Vec<u8>>, Option<usize>),
    Frame(Arc<Image>),
    Entry(usize),
}

struct Sheet {
    source: Source,
    /// Known once the file has been looked at: width and height in pixels.
    size: OnceLock<(Placement, (u32, u32))>,
}

pub struct ImageDocument {
    kind: &'static str,
    sheets: Vec<Sheet>,
    archive: Option<Zip>,
    ext: String,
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

/// File names of images in archives.
const EXTENSIONS: &[&str] = &[
    "jpg", "jpeg", "png", "jp2", "j2k", "jpx", "jpf", "jb2", "jbig2", "tif", "tiff", "gif", "webp", "bmp", "jxr", "wdp", "hdp", "pbm", "pgm", "ppm", "pnm", "pam", "pfm", "psd", "tga", "pcx",
];

/// What an archive is that holds more than pictures and notes about them.
pub fn not_pictures(z: &Zip) -> Option<&'static str> {
    let names = || z.entries.iter().map(|e| e.name.to_ascii_lowercase()).filter(|n| !n.ends_with('/') && !n.starts_with("__macosx"));
    let apple = |n: &str| matches!(n, "index.xml" | "index.xml.gz" | "index.apxl" | "index.apxl.gz" | "presentation.apxl" | "presentation.apxl.gz" | "index.zip") || n.ends_with(".iwa");
    if names().any(|n| apple(&n)) {
        return Some("a document of Apple Pages, Numbers or Keynote");
    }
    let notes = ["xml", "txt", "nfo", "json", "db", "ini", "url", "sfv", "md", "acbf", "htm", "html", "css", "opf"];
    let other = |n: &str| {
        let file = n.rsplit('/').next().unwrap_or(n);
        !file.starts_with('.') && !file.rsplit_once('.').is_some_and(|(_, e)| EXTENSIONS.contains(&e) || notes.contains(&e))
    };
    names().any(|n| other(&n)).then_some("an archive with other files than pictures")
}

/// Width and height from the header of common formats.
fn quick_size(d: &[u8]) -> Option<(u32, u32)> {
    if d.starts_with(&[0xFF, 0xD8]) {
        return jpeg::read_info(d).ok().map(|i| (i.width, i.height));
    }
    let v = |i: usize| d.get(i..i + 4).map(|b| u32::from_be_bytes([b[0], b[1], b[2], b[3]]));
    if d.starts_with(b"\x89PNG") && d.get(12..16) == Some(b"IHDR") {
        return v(16).zip(v(20));
    }
    if webp::is_webp(d) {
        return webp::size(d);
    }
    None
}

impl ImageDocument {
    fn new(kind: &'static str, sources: Vec<Source>, archive: Option<Zip>, ext: &str) -> ImageDocument {
        let sheets = sources.into_iter().map(|source| Sheet { source, size: OnceLock::new() }).collect();
        ImageDocument { kind, sheets, archive, ext: ext.to_string(), cache: Mutex::default() }
    }

    /// The images of a file: pages of a TIFF file, frames of an animation.
    /// `None` when it is not an image.
    pub fn open(d: &[u8], ext: &str) -> Option<ImageDocument> {
        let file = || Arc::new(d.to_vec());
        if d.starts_with(b"GIF8") {
            let g = gif::decode(d)?;
            let frames = g.frames.into_iter().map(|f| Source::Frame(Arc::new(image_from_pixels(g.width, g.height, 4, f.rgba)))).collect();
            return Some(Self::new("Image", frames, None, ext));
        }
        if webp::is_webp(d) {
            let w = webp::decode(d, true)?;
            if w.frames.len() > 1 {
                let frames = w.frames.into_iter().map(|f| Source::Frame(Arc::new(image_from_pixels(w.width, w.height, w.channels, f)))).collect();
                return Some(Self::new("Image", frames, None, ext));
            }
        }
        let pages = tiff::pages(d);
        if !pages.is_empty() {
            let f = file();
            let doc = Self::new("Image", pages.into_iter().map(|p| Source::File(f.clone(), Some(p))).collect(), None, ext);
            return doc.image(0).is_some().then_some(doc);
        }
        let doc = Self::new("Image", vec![Source::File(file(), None)], None, ext);
        // The header is enough for the most common ones.
        (quick_size(d).is_some_and(|s| s.0 > 0 && s.1 > 0) || doc.image(0).is_some()).then_some(doc)
    }

    pub fn from_zip(z: Zip) -> Result<ImageDocument> {
        let known = |n: &str| n.rsplit_once('.').is_some_and(|(_, e)| EXTENSIONS.contains(&e));
        let mut list: Vec<(usize, &str)> = z.entries.iter().enumerate().map(|(i, e)| (i, &e.name[..])).filter(|(_, n)| !n.to_ascii_lowercase().starts_with("__macosx") && known(&n.to_ascii_lowercase())).collect();
        if list.is_empty() {
            return Err(Error::Unsupported("archive contains no images".into()));
        }
        list.sort_by_cached_key(|(_, n)| natural_key(n));
        let sources = list.into_iter().map(|(i, _)| Source::Entry(i)).collect();
        Ok(Self::new("CBZ", sources, Some(z), ""))
    }

    /// Files one after the other, as from other kinds of archives.
    pub fn from_files(kind: &'static str, mut files: Vec<(String, Vec<u8>)>) -> Option<ImageDocument> {
        files.retain(|f| f.0.rsplit_once('.').is_some_and(|(_, e)| EXTENSIONS.contains(&&*e.to_ascii_lowercase())));
        files.sort_by_cached_key(|f| natural_key(&f.0));
        (!files.is_empty()).then(|| Self::new(kind, files.into_iter().map(|f| Source::File(Arc::new(f.1), None)).collect(), None, ""))
    }

    fn data(&self, i: usize) -> Option<(Arc<Vec<u8>>, Option<usize>)> {
        match &self.sheets.get(i)?.source {
            Source::File(d, p) => Some((d.clone(), *p)),
            Source::Entry(e) => {
                let z = self.archive.as_ref()?;
                Some((Arc::new(z.read(&z.entries[*e])?), None))
            }
            Source::Frame(_) => None,
        }
    }

    fn image(&self, i: usize) -> Option<Arc<Image>> {
        if let Source::Frame(f) = &self.sheets.get(i)?.source {
            return Some(f.clone());
        }
        if let Some(c) = self.cache.lock().unwrap().get(&i) {
            return c.clone();
        }
        let img = self.data(i).and_then(|(d, page)| match page {
            Some(p) => tiff::decode_page(&d, p).map(|t| image_from_pixels(t.width, t.height, t.channels, t.data)),
            None => decode_image(&d, &self.ext),
        });
        let img = img.map(Arc::new);
        let mut cache = self.cache.lock().unwrap();
        if cache.len() > 8 {
            cache.clear();
        }
        cache.insert(i, img.clone());
        img
    }

    fn placed(&self, i: usize) -> (Placement, (u32, u32)) {
        const NONE: (Placement, (u32, u32)) = (Placement { turn: 1, dpi: (96.0, 96.0) }, (0, 0));
        let Some(s) = self.sheets.get(i) else { return NONE };
        *s.size.get_or_init(|| {
            let data = self.data(i);
            let mut place = data.as_ref().map_or(NONE.0, |(d, p)| placement(d, *p));
            if let Some(r) = data.as_ref().filter(|(d, _)| matches!(d[..], [b'8', b'B', b'P', b'S', ..] | [0x0A, ..])).and_then(|(d, _)| raster::decode(d, &self.ext)?.dpi) {
                place.dpi = r;
            }
            let size = data.and_then(|(d, p)| if p.is_none() { quick_size(&d) } else { None }).or_else(|| self.image(i).map(|i| (i.w, i.h)));
            (place, size.unwrap_or((0, 0)))
        })
    }
}

impl PagedDocument for ImageDocument {
    fn format(&self) -> &'static str {
        self.kind
    }

    fn page_count(&self) -> usize {
        self.sheets.len()
    }

    fn page_size(&self, i: usize) -> (f32, f32) {
        let (p, (w, h)) = self.placed(i);
        if w == 0 || h == 0 {
            return (612.0, 792.0);
        }
        let (w, h) = (w as f32 * 72.0 / p.dpi.0, h as f32 * 72.0 / p.dpi.1);
        if p.turn > 4 { (h, w) } else { (w, h) }
    }

    fn run_page(&self, i: usize, dev: &mut dyn Device, ctm: &Matrix) {
        let (p, _) = self.placed(i);
        let (w, h) = self.page_size(i);
        // Of the unit square (y up): what the orientations do.
        let turn = match p.turn {
            2 => Matrix::new(-1.0, 0.0, 0.0, 1.0, 1.0, 0.0),
            3 => Matrix::new(-1.0, 0.0, 0.0, -1.0, 1.0, 1.0),
            4 => Matrix::new(1.0, 0.0, 0.0, -1.0, 0.0, 1.0),
            5 => Matrix::new(0.0, -1.0, -1.0, 0.0, 1.0, 1.0),
            6 => Matrix::new(0.0, -1.0, 1.0, 0.0, 0.0, 1.0),
            7 => Matrix::new(0.0, 1.0, 1.0, 0.0, 0.0, 0.0),
            8 => Matrix::new(0.0, 1.0, -1.0, 0.0, 1.0, 0.0),
            _ => Matrix::IDENTITY,
        };
        let m = turn.concat(&Matrix::new(w, 0.0, 0.0, -h, 0.0, h)).concat(ctm);
        if dev.keeps_image_files() {
            if let Some((d, None)) = self.data(i) {
                if dev.fill_image_file(&d, &m, 1.0) {
                    return;
                }
            }
        }
        if let Some(img) = self.image(i) {
            dev.fill_image(&img, &m, 1.0, BlendMode::Normal);
        }
    }
}
