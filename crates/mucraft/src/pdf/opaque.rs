//! Pages without transparency: where something shows through, the page as it
//! looks is laid over as an image, and what made it so is taken away.

use super::document::Document;
use super::edit::{matrix, packed, Edit};
use super::object::{Bytes, Dict, ObjRef, Object, Stream};
use super::page::Page;
use crate::codec::jpeg::encode::{encode, EncodeOptions};
use crate::codec::par_map;
use crate::codec::png::flate_rows;
use crate::geom::{Matrix, Rect};
use crate::raster::path::Path;
use crate::raster::pixmap::{BlendMode, Pixmap};
use crate::raster::stroke::StrokeState;
use crate::render::device::{Device, PaintState, TextRun};
use crate::render::image::Image;
use crate::render::shading::Shading;
use crate::render::{render_page, run_annotation, run_page, RenderOptions};
use std::collections::HashSet;
use std::sync::Arc;

/// Finds where a page has transparency.
struct Areas<'a> {
    doc: &'a Document,
    /// What can be drawn on, innermost last, and whether it is a soft mask.
    clips: Vec<(Rect, bool)>,
    /// Soft masks that are being made.
    masks: Vec<Rect>,
    found: Vec<Rect>,
}

impl Areas<'_> {
    fn clip(&self) -> Rect {
        self.clips.last().map_or(Rect::INFINITE, |c| c.0)
    }

    fn note(&mut self, r: Rect, alpha: f32, blend: BlendMode) {
        let soft = alpha < 1.0 || blend != BlendMode::Normal || self.clips.iter().any(|c| c.1);
        if soft && self.masks.is_empty() {
            let r = r.intersect(&self.clip());
            if r.width() > 0.0 && r.height() > 0.0 {
                self.found.push(r);
            }
        }
    }

    fn enter(&mut self, r: Rect) {
        self.clips.push((r.intersect(&self.clip()), false));
    }
}

fn unit(m: &Matrix) -> Rect {
    m.transform_rect(&Rect::new(0.0, 0.0, 1.0, 1.0))
}

fn text_area(run: &TextRun) -> Rect {
    run.glyphs.iter().fold(Rect::EMPTY, |r, g| r.union(&g.trm.transform_rect(&Rect::new(-0.5, -0.6, g.adv.max(0.5) + 0.5, 1.3))))
}

fn wider(r: Rect, by: f32) -> Rect {
    Rect::new(r.x0 - by, r.y0 - by, r.x1 + by, r.y1 + by)
}

impl Device for Areas<'_> {
    fn image_object(&mut self, id: ObjRef, m: &Matrix) -> bool {
        if let Some(s) = self.doc.get(id).as_stream() {
            if self.doc.dict_get(&s.dict, b"SMask").as_stream().is_some() || self.doc.dict_get_int(&s.dict, b"SMaskInData").unwrap_or(0) != 0 {
                self.note(unit(m), 0.0, BlendMode::Normal);
                return false;
            }
        }
        true
    }
    fn fill_path(&mut self, p: &Path, _: bool, m: &Matrix, s: &PaintState) {
        self.note(p.transformed_bounds(m), s.alpha, s.blend)
    }
    fn stroke_path(&mut self, p: &Path, st: &StrokeState, m: &Matrix, s: &PaintState) {
        self.note(wider(p.transformed_bounds(m), st.width.max(1.0) * m.max_expansion() * st.miter_limit.clamp(1.0, 10.0)), s.alpha, s.blend)
    }
    fn clip_path(&mut self, p: &Path, _: bool, m: &Matrix) {
        self.enter(p.transformed_bounds(m))
    }
    fn clip_stroke_path(&mut self, p: &Path, st: &StrokeState, m: &Matrix) {
        self.enter(wider(p.transformed_bounds(m), st.width.max(1.0) * m.max_expansion() * 10.0))
    }
    fn fill_text(&mut self, run: &TextRun, s: &PaintState) {
        self.note(text_area(run), s.alpha, s.blend)
    }
    fn stroke_text(&mut self, run: &TextRun, st: &StrokeState, m: &Matrix, s: &PaintState) {
        self.note(wider(text_area(run), st.width * m.max_expansion()), s.alpha, s.blend)
    }
    fn clip_text(&mut self, runs: &[TextRun]) {
        self.enter(runs.iter().fold(Rect::EMPTY, |r, t| r.union(&text_area(t))))
    }
    fn fill_image(&mut self, _: &Image, m: &Matrix, alpha: f32, blend: BlendMode) {
        self.note(unit(m), alpha, blend)
    }
    fn fill_image_mask(&mut self, _: &Image, m: &Matrix, s: &PaintState) {
        self.note(unit(m), s.alpha, s.blend)
    }
    fn clip_image_mask(&mut self, _: &Image, m: &Matrix) {
        self.enter(unit(m))
    }
    fn fill_shade(&mut self, _: &Shading, _: &Matrix, alpha: f32, blend: BlendMode) {
        self.note(self.clip(), alpha, blend)
    }
    fn pop_clip(&mut self) {
        self.clips.pop();
    }
    fn begin_softmask(&mut self, area: Rect, _: bool, _: [f32; 3]) {
        self.masks.push(area);
    }
    fn end_softmask(&mut self, _: Option<&dyn Fn(f32) -> f32>) {
        let r = self.masks.pop().unwrap_or(Rect::INFINITE);
        self.clips.push((r.intersect(&self.clip()), true));
    }
    fn begin_group(&mut self, area: Rect, _: bool, _: bool, blend: BlendMode, alpha: f32) {
        self.note(area, alpha, blend)
    }
    fn clip_bounds(&self) -> Rect {
        self.clip()
    }
}

/// Rectangles that do not meet, covering all of these.
fn joined(mut all: Vec<Rect>) -> Vec<Rect> {
    let mut out: Vec<Rect> = Vec::new();
    while let Some(mut r) = all.pop() {
        // One that meets others takes them in, and may then meet more.
        while let Some(i) = out.iter().position(|o| o.x0 <= r.x1 && r.x0 <= o.x1 && o.y0 <= r.y1 && r.y0 <= o.y1) {
            r = r.union(&out.swap_remove(i));
        }
        out.push(r);
    }
    out
}

/// Colours of a page as an image without transparency.
fn picture(p: &Pixmap, (x0, y0, x1, y1): (usize, usize, usize, usize)) -> Object {
    let (w, h, stride) = (x1 - x0, y1 - y0, p.w as usize * 3);
    let mut px = Vec::with_capacity(w * h * 3);
    (y0..y1).for_each(|y| px.extend_from_slice(&p.data[y * stride + x0 * 3..y * stride + x1 * 3]));
    let gray = px.chunks_exact(3).all(|c| c[0] == c[1] && c[1] == c[2]);
    if gray {
        px = px.chunks_exact(3).map(|c| c[0]).collect();
    }
    let n = if gray { 1 } else { 3 };
    let mut d = Dict::new();
    for (k, v) in [(&b"Type"[..], Object::name(b"XObject")), (b"Subtype", Object::name(b"Image")), (b"Width", Object::Int(w as i64)), (b"Height", Object::Int(h as i64)), (b"BitsPerComponent", Object::Int(8))] {
        d.set(k, v);
    }
    d.set(b"ColorSpace", Object::name(if gray { b"DeviceGray" } else { b"DeviceRGB" }));
    let z = flate_rows(w, h, n, &px, 6);
    let j = encode(w, h, n, &px, &EncodeOptions { quality: 93, progressive: false, full_chroma: Some(true), dpi: 0 }).ok();
    let data = match j {
        Some(j) if j.len() * 3 < z.len() => {
            d.set(b"Filter", Object::name(b"DCTDecode"));
            j
        }
        _ => {
            let mut q = Dict::new();
            q.set(b"Predictor", Object::Int(15));
            q.set(b"Colors", Object::Int(n as i64));
            q.set(b"Columns", Object::Int(w as i64));
            d.set(b"Filter", Object::name(b"FlateDecode"));
            d.set(b"DecodeParms", Object::from(q));
            z
        }
    };
    d.set(b"Length", Object::Int(data.len() as i64));
    Object::Stream(Arc::new(Stream { dict: d, raw: Bytes::from_vec(data), id: None }))
}

/// A part of a page that is laid over it.
struct Patch {
    /// Its place on the page, in the space of its content.
    to: Matrix,
    image: Object,
}

/// What there is to change on a page: parts laid over its content, and the
/// looks of annotations.
type Found = (Vec<Patch>, Vec<(ObjRef, Rect, Patch)>);

fn look(doc: &Document, i: usize, dpi: f32) -> Option<Found> {
    let page = doc.page(i).ok()?;
    let ctm = page.base_transform();
    let area = page.bounds();
    let mut eye = Areas { doc, clips: vec![(area, false)], masks: Vec::new(), found: Vec::new() };
    run_page(&page, &mut eye, ctm, false);
    let content = std::mem::take(&mut eye.found);
    let mut notes: Vec<(ObjRef, Rect)> = Vec::new();
    for a in page.dict().get(b"Annots").map(|o| doc.resolve(o)).iter().filter_map(|o| o.as_array()).flatten() {
        let Some(r) = a.as_ref() else { continue };
        let o = doc.get(r);
        let Some(d) = o.as_dict() else { continue };
        let mut eye = Areas { doc, clips: vec![(area, false)], masks: Vec::new(), found: Vec::new() };
        run_annotation(&page, &mut eye, ctm, d);
        if let (false, Some(rect)) = (eye.found.is_empty(), d.get(b"Rect").and_then(|r| doc.rect(r))) {
            notes.push((r, rect));
        }
    }
    if content.is_empty() && notes.is_empty() {
        return Some((Vec::new(), Vec::new()));
    }
    let (w, h) = page.size();
    // Very large pages with as many pixels as there is room for.
    let zoom = (dpi / 72.0).min((1.5e8 / (w * h).max(1.0)).sqrt());
    let draw = |annotations: bool| render_page(&page, &RenderOptions { zoom, annotations, ..Default::default() }).ok();
    let back = ctm.invert()?;
    let cut = |p: &Pixmap, r: &Rect| -> Option<Patch> {
        let at = |v: f32, most: i32, up: bool| (if up { (v * zoom).ceil() } else { (v * zoom).floor() }).clamp(0.0, most as f32) as usize;
        let (x0, y0, x1, y1) = (at(r.x0, p.w, false), at(r.y0, p.h, false), at(r.x1, p.w, true), at(r.y1, p.h, true));
        if x1 <= x0 || y1 <= y0 || p.n != 3 {
            return None;
        }
        let s = |v: usize| v as f32 / zoom;
        let to = Matrix::new(s(x1 - x0), 0.0, 0.0, -s(y1 - y0), s(x0), s(y1)).concat(&back);
        Some(Patch { to, image: picture(p, (x0, y0, x1, y1)) })
    };
    let mut patches = Vec::new();
    if !content.is_empty() {
        let p = draw(false)?;
        patches.extend(joined(content.into_iter().map(|r| wider(r, 0.5)).collect()).iter().filter_map(|r| cut(&p, &r.intersect(&area))));
    }
    let mut looks = Vec::new();
    if !notes.is_empty() {
        let p = draw(true)?;
        looks.extend(notes.into_iter().filter_map(|(id, rect)| Some((id, rect, cut(&p, &ctm.transform_rect(&rect).intersect(&area))?))));
    }
    Some((patches, looks))
}

/// Takes the transparency out of a document.
pub fn flatten(e: &mut Edit, dpi: f32) {
    let doc = e.doc;
    let pages: Vec<usize> = (0..doc.page_count()).collect();
    // A few at a time: a page can take much memory.
    let mut found = Vec::new();
    for part in pages.chunks(crate::codec::threads().clamp(1, 8)) {
        found.extend(par_map(part, |p| look(doc, *p, dpi)));
    }
    opaque(e);
    for (i, f) in found.into_iter().enumerate() {
        let Some((patches, looks)) = f else { continue };
        for p in patches {
            let r = e.add(p.image);
            let m = matrix(&p.to);
            e.draw(i, false, &[(b"XObject", Object::Ref(r))], |n| format!("q {m} cm /{} Do Q\n", n[0]));
        }
        for (id, rect, p) in looks {
            let r = e.add(p.image);
            let mut d = Dict::new();
            d.set(b"Type", Object::name(b"XObject"));
            d.set(b"Subtype", Object::name(b"Form"));
            d.set(b"BBox", super::pages::numbers(&[0.0, 0.0, rect.width(), rect.height()]));
            let mut things = Dict::new();
            things.set(b"Im", Object::Ref(r));
            let mut res = Dict::new();
            res.set(b"XObject", Object::from(things));
            d.set(b"Resources", Object::from(res));
            let m = matrix(&p.to.concat(&Matrix::translate(-rect.x0, -rect.y0)));
            let form = e.add(packed(d, format!("q {m} cm /Im Do Q").into_bytes()));
            let mut a = e.dict(id);
            let mut ap = Dict::new();
            ap.set(b"N", Object::Ref(form));
            a.set(b"AP", Object::from(ap));
            for k in [&b"CA"[..], b"ca", b"BM", b"AS"] {
                a.remove(k);
            }
            e.set(id, Object::from(a));
        }
    }
}

/// Makes all that is drawn opaque.
fn opaque(e: &mut Edit) {
    let doc = e.doc;
    let all: Vec<ObjRef> = (1..doc.object_count() as u32).map(|n| ObjRef::new(n, doc.generation(n))).collect();
    // Dictionaries of the graphics state, by where they are named.
    let mut states: HashSet<ObjRef> = HashSet::new();
    fn seek(doc: &Document, o: &Object, states: &mut HashSet<ObjRef>, depth: u32) {
        let d = match o {
            Object::Dict(d) => &**d,
            Object::Stream(s) => &s.dict,
            Object::Array(a) if depth < 16 => return a.iter().for_each(|o| seek(doc, o, states, depth + 1)),
            _ => return,
        };
        if depth > 16 {
            return;
        }
        for (k, v) in d.iter() {
            if k.as_bytes() == b"ExtGState" {
                if let Some(d) = doc.resolve(v).as_dict() {
                    states.extend(d.iter().filter_map(|(_, o)| o.as_ref()));
                }
            }
            seek(doc, v, states, depth + 1);
        }
    }
    all.iter().for_each(|r| seek(doc, &doc.get(*r), &mut states, 0));
    for r in all {
        let o = e.get(r);
        let new = if states.contains(&r) { o.as_dict().and_then(plain_state).map(Object::from) } else { None };
        if let Some(n) = cleaned(new.as_ref().unwrap_or(&o), 0).or(new) {
            e.set(r, n);
        }
    }
}

/// A graphics state without transparency; nothing if it has none.
fn plain_state(d: &Dict) -> Option<Dict> {
    let mut new = d.clone();
    for k in [&b"ca"[..], b"CA", b"BM", b"SMask", b"AIS"] {
        new.remove(k);
    }
    (new.len() < d.len()).then_some(new)
}

/// An object without what makes it transparent; nothing if it has none.
fn cleaned(o: &Object, depth: u32) -> Option<Object> {
    if depth > 16 {
        return None;
    }
    match o {
        Object::Array(a) => {
            let new: Vec<Option<Object>> = a.iter().map(|o| cleaned(o, depth + 1)).collect();
            new.iter().any(|n| n.is_some()).then(|| Object::from(new.into_iter().zip(a.iter()).map(|(n, o)| n.unwrap_or_else(|| o.clone())).collect::<Vec<_>>()))
        }
        Object::Dict(d) => entries(d, depth).map(Object::from),
        Object::Stream(s) => {
            let mut new = entries(&s.dict, depth);
            if s.dict.get_name(b"Subtype") == Some(b"Image") && (s.dict.contains(b"SMask") || s.dict.contains(b"SMaskInData")) {
                let d = new.get_or_insert_with(|| s.dict.clone());
                d.remove(b"SMask");
                d.remove(b"SMaskInData");
            }
            new.map(|dict| Object::Stream(Arc::new(Stream { dict, raw: s.raw.clone(), id: s.id })))
        }
        _ => None,
    }
}

fn entries(d: &Dict, depth: u32) -> Option<Dict> {
    let mut new: Option<Dict> = None;
    for (k, v) in d.iter() {
        let value = match (k.as_bytes(), v) {
            (b"Group", Object::Dict(g)) if g.get_name(b"S") == Some(b"Transparency") => Some(Object::Null),
            (b"Group", Object::Ref(_)) if d.is_type(b"Page") || d.get_name(b"Subtype") == Some(b"Form") => Some(Object::Null),
            (b"ExtGState", Object::Dict(states)) => {
                let mut all = (**states).clone();
                let mut changed = false;
                for (k, s) in states.iter() {
                    if let Some(p) = s.as_dict().filter(|_| s.as_ref().is_none()).and_then(plain_state) {
                        all.insert(k.clone(), Object::from(p));
                        changed = true;
                    }
                }
                changed.then(|| Object::from(all))
            }
            _ => cleaned(v, depth + 1),
        };
        if let Some(v) = value {
            let n = new.get_or_insert_with(|| d.clone());
            if v.is_null() {
                n.remove(k.as_bytes());
            } else {
                n.insert(k.clone(), v);
            }
        }
    }
    new
}

/// Whether a page has transparency.
pub fn is_transparent(page: &Page) -> bool {
    let mut eye = Areas { doc: &page.doc, clips: vec![(page.bounds(), false)], masks: Vec::new(), found: Vec::new() };
    run_page(page, &mut eye, page.base_transform(), true);
    !eye.found.is_empty()
}
