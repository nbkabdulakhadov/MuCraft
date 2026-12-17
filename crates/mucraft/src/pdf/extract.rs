//! Takes the images and fonts out of documents, as files of their own:
//! JPEG and JPEG 2000 data as they are, other images as PNG files with the
//! samples that the document has.

use super::document::Document;
use super::lexer::Lexer;
use super::object::{Bytes, Dict, ObjRef, Object, Stream};
use super::stream::{self, ImageCodec};
use crate::codec::{par_map, png};
use crate::filter;
use crate::render::colorspace::ColorSpace;
use crate::render::image::Image;
use std::collections::HashSet;
use std::sync::Arc;

/// Something taken out: its kind, where it is from, and the file.
pub struct Item {
    /// "image" or "font".
    pub kind: &'static str,
    /// The object it is, if it is one.
    pub object: Option<u32>,
    /// The page that it is written into, from 0, and its number there.
    pub inline: Option<(usize, usize)>,
    pub ext: &'static str,
    pub data: Vec<u8>,
}

impl Item {
    /// A name for the file.
    pub fn name(&self) -> String {
        match (self.object, self.inline) {
            (Some(n), _) => format!("{}-{n:04}.{}", self.kind, self.ext),
            (_, Some((p, i))) => format!("{}-page{}-{}.{}", self.kind, p + 1, i + 1, self.ext),
            _ => format!("{}.{}", self.kind, self.ext),
        }
    }
}

/// Finds all images and fonts of a document, or of some of its pages, and
/// gives each to `take`, from several threads.
pub fn extract(doc: &Document, pages: Option<&[usize]>, take: &(dyn Fn(Item) + Sync)) {
    let objects: Vec<u32> = match pages {
        None => {
            doc.load_all_object_streams();
            (1..doc.object_count() as u32).collect()
        }
        Some(p) => reached(doc, p),
    };
    let parts: Vec<&[u32]> = objects.chunks(64).collect();
    // Which objects there are is known soon, what is in them later.
    let mut seen = HashSet::new();
    let found: Vec<(bool, u32)> = par_map(&parts, |p| p.iter().filter_map(|&n| pick(doc, n)).collect::<Vec<_>>()).into_iter().flatten().filter(|f| seen.insert(f.1)).collect();
    let all: Vec<usize> = pages.map_or_else(|| (0..doc.page_count()).collect(), |p| p.to_vec());
    let mut jobs: Vec<(Option<(bool, u32)>, usize)> = found.into_iter().map(|f| (Some(f), 0)).collect();
    jobs.extend(all.into_iter().map(|p| (None, p)));
    par_map(&jobs, |(object, page)| match object {
        Some((font, n)) => {
            let o = doc.get(ObjRef::new(*n, 0));
            let Some(s) = o.as_stream() else { return };
            let made = if *font { font_file(doc, s).map(|(e, d)| ("font", e, d)) } else { image_file(doc, s, None).map(|(e, d)| ("image", e, d)) };
            if let Some((kind, ext, data)) = made {
                take(Item { kind, object: Some(*n), inline: None, ext, data });
            }
        }
        None => inline_images(doc, *page, take),
    });
}

fn is_image(doc: &Document, d: &Dict) -> bool {
    doc.dict_get(d, b"Subtype").is_name(b"Image") && d.contains(b"Width")
}

/// An image, or the font file that a description names: whether it is a font
/// and its number.
fn pick(doc: &Document, n: u32) -> Option<(bool, u32)> {
    match doc.get(ObjRef::new(n, 0)) {
        Object::Stream(s) => is_image(doc, &s.dict).then_some((false, n)),
        Object::Dict(d) => Some((true, d.get_any(&[b"FontFile2", b"FontFile3", b"FontFile"])?.as_ref()?.num)),
        _ => None,
    }
}

/// The numbers of what the resources of these pages lead to.
fn reached(doc: &Document, pages: &[usize]) -> Vec<u32> {
    let mut seen: HashSet<u32> = HashSet::new();
    let mut open: Vec<Object> = Vec::new();
    for &p in pages {
        if let Ok(n) = doc.page_node(p) {
            open.extend(n.resources.clone());
            open.extend(n.dict.get(b"Annots").cloned());
        }
    }
    let mut out = Vec::new();
    while let Some(o) = open.pop() {
        match &o {
            Object::Ref(r) => {
                if seen.insert(r.num) {
                    let t = doc.get(*r);
                    // Links from annotations lead to everything.
                    let page = t.as_dict().is_some_and(|d| d.is_type(b"Page") || d.is_type(b"Pages"));
                    if !page {
                        out.push(r.num);
                        open.push(t);
                    }
                }
            }
            Object::Array(a) => open.extend(a.iter().filter(|x| matches!(x, Object::Ref(_) | Object::Array(_) | Object::Dict(_))).cloned()),
            Object::Dict(d) => open.extend(d.iter().filter(|(k, _)| !matches!(k.as_bytes(), b"Parent" | b"P" | b"Dest" | b"A" | b"StructParent")).map(|x| x.1.clone())),
            Object::Stream(s) => open.extend(s.dict.iter().map(|x| x.1.clone())),
            _ => {}
        }
    }
    out.sort_unstable();
    out
}

fn font_file(doc: &Document, s: &Stream) -> Option<(&'static str, Vec<u8>)> {
    let data = doc.decode_stream(s).ok()?;
    let ext = match data.get(..4)? {
        b"OTTO" => "otf",
        [0, 1, 0, 0] | b"true" | b"ttcf" => "ttf",
        [1, 0, ..] => "cff",
        [0x80, 1, ..] => "pfb",
        h if h.starts_with(b"%!") => "pfa",
        _ => return None,
    };
    Some((ext, data))
}

/// An image as a file: its extension and the data.
pub fn image_file(doc: &Document, s: &Stream, res: Option<&Dict>) -> Option<(&'static str, Vec<u8>)> {
    let d = &s.dict;
    let side = |k: &[u8]| doc.dict_get_int(d, k).filter(|v| (1..1 << 20).contains(v)).map(|v| v as usize);
    let (w, h) = (side(b"Width")?, side(b"Height")?);
    let mask = doc.dict_get(d, b"ImageMask").as_bool() == Some(true);
    let bpc = if mask { 1 } else { doc.dict_get_int(d, b"BitsPerComponent").unwrap_or(8) as usize };
    let cs = if mask { Some(Arc::new(ColorSpace::Gray)) } else { d.get(b"ColorSpace").and_then(|c| ColorSpace::load(doc, c, res)) };
    let decode: Vec<f32> = doc.dict_get(d, b"Decode").as_array().map(|a| a.iter().filter_map(|v| doc.resolve(v).as_f32()).collect()).unwrap_or_default();
    // What PNG files can hold: kind, components, palette.
    let layout = cs.as_deref().and_then(|c| match c {
        ColorSpace::Gray | ColorSpace::Icc { n: 1, .. } => Some((0u8, 1, None)),
        ColorSpace::Rgb | ColorSpace::Icc { n: 3, .. } if bpc >= 8 => Some((2, 3, None)),
        ColorSpace::Indexed { hival, .. } if bpc <= 8 => Some((3, 1, Some((0..=(*hival).min((1 << bpc) - 1)).flat_map(|i| c.to_rgb8(&[i as f32])).collect::<Vec<u8>>()))),
        _ => None,
    });
    let usual = decode.is_empty() || matches!(cs.as_deref(), Some(ColorSpace::Indexed { .. })) && decode == [0.0, ((1u32 << bpc.min(16)) - 1) as f32] || decode.chunks(2).all(|p| p == [0.0, 1.0]);
    let filters = match d.get(b"Filter") {
        Some(Object::Array(a)) if a.len() == 1 => a[0].clone(),
        Some(o) => o.clone(),
        None => Object::Null,
    };
    // The data of some are those of a PNG file already.
    if let (Some((kind, n, palette)), true, true) = (&layout, usual, doc.resolve(&filters).is_name(b"FlateDecode")) {
        let p = doc.dict_get(d, b"DecodeParms");
        let p = p.as_array().and_then(|a| a.first()).map(|o| doc.resolve(o)).unwrap_or(p);
        if let Some(p) = p.as_dict() {
            let get = |k: &[u8], usual: i64| doc.dict_get_int(p, k).unwrap_or(usual) as usize;
            let row = (w * n * bpc).div_ceil(8);
            if get(b"Predictor", 1) >= 10 && get(b"Colors", 1) == *n && get(b"Columns", 1) == w && get(b"BitsPerComponent", 8) == bpc && matches!(bpc, 1 | 2 | 4 | 8 | 16) {
                let raw = doc.stream_raw_decrypted(s);
                let (out, err) = filter::flate_decode(&raw, (row + 1) * h);
                if err.is_none() && out.len() == (row + 1) * h && raw.len() > 6 && ((raw[0] as u32) << 8 | raw[1] as u32) % 31 == 0 {
                    return Some(("png", png::wrap(w as u32, h as u32, bpc as u8, *kind, palette.as_deref(), &raw)));
                }
            }
        }
    }
    let (data, codec) = stream::decode(doc, s, true).ok()?;
    let data = match codec {
        // Pictures in files of their own kind.
        Some(ImageCodec::Dct { .. }) if data.starts_with(&[0xFF, 0xD8]) => return Some(("jpg", data)),
        Some(ImageCodec::Jpx) => return Some((if data.get(4..8) == Some(b"jP  ") { "jp2" } else { "j2k" }, data)),
        Some(_) => stream::decode(doc, s, false).ok()?.0,
        None => data,
    };
    if let Some((kind, n, palette)) = &layout {
        let inverted = bpc == 1 && decode == [1.0, 0.0] && *kind == 0;
        if matches!(bpc, 1 | 2 | 4 | 8 | 16) && (usual || inverted) {
            let row = (w * n * bpc).div_ceil(8);
            let mut data = data;
            data.resize(row * h, 0);
            if inverted {
                data.iter_mut().for_each(|b| *b = !*b);
            }
            return Some(("png", png::encode_rows(w as u32, h as u32, bpc as u8, *kind, palette.as_deref(), &data, 3)));
        }
    }
    // Anything else as it looks, without its mask.
    let mut plain = d.clone();
    plain.remove(b"SMask");
    plain.remove(b"Mask");
    let i = Image::load(doc, &Stream { dict: plain, raw: s.raw.clone(), id: s.id }, res, (0.0, 0.0))?;
    Some(("png", png::encode_png(i.w, i.h, i.n, &i.data, 3)))
}

/// The images in the content of a page.
fn inline_images(doc: &Document, page: usize, take: &(dyn Fn(Item) + Sync)) {
    let Ok(p) = doc.page(page) else { return };
    let data = p.contents();
    let res = p.resources();
    let (mut at, mut n) = (0, 0);
    // The operator stands alone, before a key.
    while let Some(i) = data[at..].windows(3).position(|w| w[0] == b'B' && w[1] == b'I' && (w[2].is_ascii_whitespace() || w[2] == b'/')) {
        let start = at + i;
        at = start + 2;
        let key = data[at..].iter().find(|c| !c.is_ascii_whitespace()) == Some(&b'/');
        if !key || start > 0 && !data[start - 1].is_ascii_whitespace() {
            continue;
        }
        let mut lex = Lexer::at(&data, at);
        let Some((dict, raw)) = crate::render::interp::read_inline(doc, &mut lex, res.as_deref()) else { continue };
        if !dict.contains(b"Width") {
            continue;
        }
        at = lex.pos.max(at);
        let s = Stream { dict, raw: Bytes::from_vec(raw), id: None };
        if let Some((ext, data)) = image_file(doc, &s, res.as_deref()) {
            take(Item { kind: "image", object: None, inline: Some((page, n)), ext, data });
        }
        n += 1;
    }
}
