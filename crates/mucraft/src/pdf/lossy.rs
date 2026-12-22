//! Smaller files that look nearly the same: images with no more pixels than
//! are seen and as JPEG where that pays, fonts without the glyphs that are
//! not used.

use super::document::Document;
use super::edit::Edit;
use super::object::{Bytes, Dict, ObjRef, Object, Stream};
use crate::codec::jpeg::encode::{encode, EncodeOptions};
use crate::codec::par_map;
use crate::codec::png::flate_rows;
use crate::font::subset::thin;
use crate::geom::{Matrix, Rect};
use crate::raster::path::Path;
use crate::raster::pixmap::BlendMode;
use crate::raster::stroke::StrokeState;
use crate::render::device::{Device, PaintState, TextRun};
use crate::render::image::{self, Image};
use crate::render::run_everything;
use crate::render::shading::Shading;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

/// What the pages of a document use, also what is hidden.
#[derive(Default)]
pub struct Usage {
    /// Images, and how large each is drawn at most, in points.
    images: HashMap<ObjRef, (f32, f32)>,
    /// Glyphs of fonts, by the number of the font.
    glyphs: HashMap<usize, HashSet<u32>>,
}

struct Eye {
    seen: Usage,
    page: Rect,
}

impl Device for Eye {
    fn image_object(&mut self, id: ObjRef, m: &Matrix) -> bool {
        let e = self.seen.images.entry(id).or_insert((0.0, 0.0));
        *e = (e.0.max(m.a.hypot(m.b)), e.1.max(m.c.hypot(m.d)));
        false
    }
    fn fill_text(&mut self, run: &TextRun, _: &PaintState) {
        self.ignore_text(run)
    }
    fn stroke_text(&mut self, run: &TextRun, _: &StrokeState, _: &Matrix, _: &PaintState) {
        self.ignore_text(run)
    }
    fn clip_text(&mut self, runs: &[TextRun]) {
        runs.iter().for_each(|r| self.ignore_text(r))
    }
    fn ignore_text(&mut self, run: &TextRun) {
        self.seen.glyphs.entry(run.font.id).or_default().extend(run.glyphs.iter().map(|g| g.gid))
    }
    fn clip_bounds(&self) -> Rect {
        self.page
    }
    fn fill_path(&mut self, _: &Path, _: bool, _: &Matrix, _: &PaintState) {}
    fn stroke_path(&mut self, _: &Path, _: &StrokeState, _: &Matrix, _: &PaintState) {}
    fn clip_path(&mut self, _: &Path, _: bool, _: &Matrix) {}
    fn clip_stroke_path(&mut self, _: &Path, _: &StrokeState, _: &Matrix) {}
    fn fill_image(&mut self, _: &Image, _: &Matrix, _: f32, _: BlendMode) {}
    fn fill_image_mask(&mut self, _: &Image, _: &Matrix, _: &PaintState) {}
    fn clip_image_mask(&mut self, _: &Image, _: &Matrix) {}
    fn fill_shade(&mut self, _: &Shading, _: &Matrix, _: f32, _: BlendMode) {}
    fn pop_clip(&mut self) {}
}

impl Usage {
    pub fn of(doc: &Document) -> Usage {
        let pages: Vec<usize> = (0..doc.page_count()).collect();
        let mut all = Usage::default();
        for u in par_map(&pages, |p| {
            let Ok(page) = doc.page(*p) else { return Usage::default() };
            let mut eye = Eye { seen: Usage::default(), page: page.bounds() };
            run_everything(&page, &mut eye, page.base_transform());
            eye.seen
        }) {
            for (r, s) in u.images {
                let e = all.images.entry(r).or_insert((0.0, 0.0));
                *e = (e.0.max(s.0), e.1.max(s.1));
            }
            for (f, g) in u.glyphs {
                all.glyphs.entry(f).or_default().extend(g);
            }
        }
        all
    }
}

/// How much images may lose.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Loss {
    /// Pixels to an inch, as they are drawn.
    pub dpi: f32,
    /// Of JPEG, 1 to 100.
    pub quality: u8,
}

/// The mean of the pixels that each new one covers.
fn shrink(px: &[u8], (w, h): (usize, usize), n: usize, (nw, nh): (usize, usize)) -> Vec<u8> {
    // For each new place the first old one, and how much of each counts.
    let parts = |from: usize, to: usize| -> Vec<(usize, Vec<f32>)> {
        let k = from as f32 / to as f32;
        (0..to)
            .map(|i| {
                let (a, b) = (i as f32 * k, ((i + 1) as f32 * k).min(from as f32));
                let first = (a as usize).min(from - 1);
                let last = (b.ceil() as usize).clamp(first + 1, from);
                let v: Vec<f32> = (first..last).map(|j| (b.min(j as f32 + 1.0) - a.max(j as f32)).max(0.0)).collect();
                let sum = v.iter().sum::<f32>().max(1e-6);
                (first, v.into_iter().map(|x| x / sum).collect())
            })
            .collect()
    };
    let (across, down) = (parts(w, nw), parts(h, nh));
    let mut out = Vec::with_capacity(nw * nh * n);
    let mut sum = vec![0f32; w * n];
    for (first, weights) in &down {
        sum.fill(0.0);
        for (j, k) in weights.iter().enumerate() {
            let row = &px[(first + j) * w * n..][..w * n];
            sum.iter_mut().zip(row).for_each(|(s, v)| *s += *v as f32 * k);
        }
        for (first, weights) in &across {
            for c in 0..n {
                let v: f32 = weights.iter().enumerate().map(|(j, k)| sum[(first + j) * n + c] * k).sum();
                out.push((v + 0.5) as u8);
            }
        }
    }
    out
}

fn number(doc: &Document, d: &Dict, k: &[u8]) -> usize {
    doc.dict_get_int(d, k).unwrap_or(0).max(0) as usize
}

/// An image, drawn so large, with fewer pixels or as JPEG, if that makes it
/// smaller; `mask` for one that is the opacity of another.
fn smaller(doc: &Document, id: ObjRef, size: (f32, f32), loss: &Loss, mask: bool) -> Option<Object> {
    let o = doc.get(id);
    let s = o.as_stream()?;
    let d = &s.dict;
    // Stencils and black and white images have no shades to lose; a colour
    // that stands for a hole must stay what it is.
    if doc.dict_get(d, b"ImageMask").as_bool() == Some(true) || number(doc, d, b"BitsPerComponent") == 1 || doc.dict_get(d, b"Mask").as_array().is_some() || d.contains(b"SMaskInData") || d.contains(b"Matte") {
        return None;
    }
    if let Some(m) = doc.dict_get(d, b"SMask").as_stream() {
        if m.dict.contains(b"Matte") {
            return None;
        }
    }
    let raw = image::samples(doc, s)?;
    let (w, h, n) = (raw.w, raw.h, raw.n);
    if w < 8 || h < 8 || !matches!(n, 1 | 3 | 4) {
        return None;
    }
    let to = |px: usize, points: f32| {
        let want = (points / 72.0 * loss.dpi).ceil().max(1.0);
        // A little less is not worth the loss.
        if points > 0.0 && px as f32 > want * 1.2 { want as usize } else { px }
    };
    let (nw, nh) = (to(w, size.0), to(h, size.1));
    let resized = (nw, nh) != (w, h);
    let px = if resized { shrink(&raw.px, (w, h), n, (nw, nh)) } else { raw.px };
    let mut dict = d.clone();
    let mut set = |k: &[u8], v: Object| dict.set(k, v);
    set(b"Width", Object::Int(nw as i64));
    set(b"Height", Object::Int(nh as i64));
    set(b"BitsPerComponent", Object::Int(8));
    if let Some(cs) = raw.space {
        set(b"ColorSpace", cs);
    }
    if raw.plain {
        dict.remove(b"Decode");
    }
    dict.remove(b"DecodeParms");
    dict.remove(b"Filter");
    let made = |mut dict: Dict, data: Vec<u8>, jpeg: bool| {
        if jpeg {
            dict.set(b"Filter", Object::name(b"DCTDecode"));
        }
        dict.set(b"Length", Object::Int(data.len() as i64));
        Some(Object::Stream(Arc::new(Stream { dict, raw: Bytes::from_vec(data), id: None })))
    };
    let old = s.raw.len();
    let coded = |q: u8| encode(nw, nh, n, &px, &EncodeOptions { quality: q, progressive: true, full_chroma: None, dpi: 0 }).ok();
    if raw.jpeg {
        // What was JPEG gets worse each time: it has to pay.
        let j = coded(if mask { loss.quality.max(85) } else { loss.quality })?;
        return if j.len() < old * 85 / 100 { made(dict, j, true) } else { None };
    }
    let without = flate_rows(nw, nh, n, &px, 5).len();
    let j = if mask || nw * nh < 4096 { None } else { coded(loss.quality) };
    match j {
        // Drawings and screens stay sharp unless that takes much more.
        Some(j) if j.len() < without * 6 / 10 && j.len() < old * 85 / 100 => made(dict, j, true),
        _ if resized && without < old => made(dict, px, false),
        _ => None,
    }
}

/// Puts smaller images in the place of those that pages use.
pub fn images(e: &mut Edit, used: &Usage, loss: &Loss) {
    let doc = e.doc;
    let mut list: Vec<(ObjRef, (f32, f32), bool)> = used.images.iter().map(|(r, s)| (*r, *s, false)).collect();
    // Opacity is as large as what it is of.
    let mut masks: HashMap<ObjRef, (f32, f32)> = HashMap::new();
    for (r, s, _) in &list {
        let m = doc.get(*r).as_stream().and_then(|i| i.dict.get(b"SMask").and_then(|o| o.as_ref()));
        if let Some(m) = m {
            let e = masks.entry(m).or_insert((0.0, 0.0));
            *e = (e.0.max(s.0), e.1.max(s.1));
        }
    }
    list.extend(masks.into_iter().map(|(r, s)| (r, s, true)));
    // The largest first: the last ones to start are short.
    list.sort_by_key(|(r, _, _)| (std::cmp::Reverse(doc.get(*r).as_stream().map_or(0, |s| s.raw.len())), r.num));
    for (i, o) in par_map(&list, |(r, s, m)| smaller(doc, *r, *s, loss, *m)).into_iter().enumerate() {
        if let Some(o) = o {
            e.set(list[i].0, o);
        }
    }
}

/// Takes the glyphs out of embedded fonts that nothing shows.
pub fn fonts(e: &mut Edit, used: &Usage) {
    let doc = e.doc;
    // Fields can get other text.
    let mut keep: HashSet<ObjRef> = HashSet::new();
    if let Object::Dict(form) = doc.dict_get(&doc.catalog(), b"AcroForm") {
        if let Object::Dict(res) = doc.dict_get(&form, b"DR") {
            if let Object::Dict(f) = doc.dict_get(&res, b"Font") {
                keep.extend(f.iter().filter_map(|(_, o)| o.as_ref()));
            }
        }
    }
    let loaded: Vec<(ObjRef, Arc<crate::render::font::PdfFont>)> = doc.caches().fonts.lock().unwrap_or_else(|e| e.into_inner()).iter().filter_map(|(r, f)| Some((*r, f.clone()?))).collect();
    // A font that is not an object of its own cannot be told from others.
    if used.glyphs.keys().any(|k| !loaded.iter().any(|(_, f)| f.id == *k)) {
        return;
    }
    let mut files: HashMap<ObjRef, (Arc<crate::render::font::PdfFont>, HashSet<u32>, bool, Vec<ObjRef>)> = HashMap::new();
    for (r, f) in loaded {
        let Some((file, parts)) = file_of(doc, r) else { continue };
        let entry = files.entry(file).or_insert_with(|| (f.clone(), HashSet::new(), false, Vec::new()));
        match used.glyphs.get(&f.id) {
            Some(g) if f.embedded => entry.1.extend(g),
            _ => {}
        }
        entry.2 |= keep.contains(&r);
        entry.3.extend(parts);
    }
    let list: Vec<_> = files.into_iter().filter(|(_, f)| !f.2 && !f.1.is_empty()).collect();
    let made = par_map(&list, |(r, (font, glyphs, _, _))| {
        let o = doc.get(*r);
        let s = o.as_stream()?;
        let new = thin(font.program.as_deref()?, glyphs)?;
        let mut d = s.dict.clone();
        d.remove(b"Filter");
        d.remove(b"DecodeParms");
        if d.contains(b"Length1") {
            d.set(b"Length1", Object::Int(new.len() as i64));
        }
        let new = super::edit::packed(d, new);
        (new.as_stream()?.raw.len() < s.raw.len() * 95 / 100).then_some(new)
    });
    for ((r, (_, _, _, parts)), new) in list.into_iter().zip(made) {
        let Some(new) = new else { continue };
        e.set(r, new);
        // Six letters before the name tell that it is a part of a font.
        let tag: String = crate::crypt::md5(format!("{}", r.num).as_bytes())[..6].iter().map(|b| (b'A' + b % 26) as char).collect();
        for p in parts {
            let mut d = e.dict(p);
            for k in [&b"BaseFont"[..], b"FontName"] {
                if let Some(n) = d.get_name(k).filter(|n| n.get(6) != Some(&b'+')).map(|n| n.to_vec()) {
                    d.set(k, Object::name(&[tag.as_bytes(), b"+", &n].concat()));
                }
            }
            e.set(p, Object::from(d));
        }
    }
}

/// The program of a font, and the dictionaries that name the font.
fn file_of(doc: &Document, r: ObjRef) -> Option<(ObjRef, Vec<ObjRef>)> {
    let o = doc.get(r);
    let d = o.as_dict()?;
    let mut parts = vec![r];
    let below = doc.dict_get(d, b"DescendantFonts").as_array().and_then(|a| a.first().cloned());
    let holder = match &below {
        Some(o) => {
            parts.extend(o.as_ref());
            doc.resolve(o)
        }
        None => o.clone(),
    };
    let desc = holder.as_dict()?.get(b"FontDescriptor")?.clone();
    parts.extend(desc.as_ref());
    let desc = doc.resolve(&desc);
    let desc = desc.as_dict()?;
    let file = [&b"FontFile2"[..], b"FontFile3"].iter().find_map(|k| desc.get(k)?.as_ref())?;
    Some((file, parts))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn means_of_pixels() {
        assert_eq!(shrink(&[0, 100, 200, 100], (2, 2), 1, (1, 1)), [100]);
        assert_eq!(shrink(&[10, 20, 30, 40, 50, 60], (3, 1), 2, (3, 1)), [10, 20, 30, 40, 50, 60]);
        // Three into two: each has half of the one in the middle.
        assert_eq!(shrink(&[0, 90, 180], (3, 1), 1, (2, 1)), [30, 150]);
        let flat = shrink(&vec![77; 101 * 67 * 3], (101, 67), 3, (13, 9));
        assert!(flat.len() == 13 * 9 * 3 && flat.iter().all(|v| *v == 77));
    }
}
