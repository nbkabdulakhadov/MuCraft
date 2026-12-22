//! Redaction: removes the text, images and line art under areas of pages
//! (Redact annotations, text found by a search, or given rectangles) from
//! the content streams, then draws the overlay boxes and text.
//!
//! Text is removed glyph by glyph (a glyph goes when its centre is in an
//! area), and the glyphs after it keep their positions; marked-content
//! `ActualText` / `Alt` around removed text is dropped too. Images under an
//! area lose the covered pixels (or are removed); line art can be removed
//! when it is covered by, or touches, an area. Form XObjects are filtered
//! recursively (copies, as they may be shared). Annotations over an area are
//! removed, form fields with them. The result is always a full rewrite, so
//! no earlier revision of the file keeps the removed content.

use super::document::Document;
use super::lexer::{is_delimiter, is_whitespace, Lexer, Token};
use super::object::{Bytes, Dict, Name, ObjRef, Object, Stream};
use super::writer::{next_object_number, save_changes_info, write_obj, SaveMode, WriteOptions};
use crate::error::{Error, Result};
use crate::geom::{Matrix, Rect};
use crate::render::font::PdfFont;
use crate::render::image::Image;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

/// What happens to images under an area.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ImageMode {
    Keep,
    /// The whole image is removed.
    Remove,
    /// The covered pixels are painted over (black, or transparent for masks).
    Pixels,
}

/// What happens to line art (paths) under an area.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum LineArt {
    Keep,
    /// Removed when an area covers it completely.
    Covered,
    /// Removed when it touches an area.
    Touched,
}

#[derive(Clone, Debug)]
pub struct RedactOptions {
    /// Remove text (glyphs) under the areas.
    pub text: bool,
    pub images: ImageMode,
    pub line_art: LineArt,
    /// Draw a box over each area (its /IC colour, else black).
    pub boxes: bool,
    pub write: WriteOptions,
    /// Keep the Redact annotations after applying them.
    pub keep_marks: bool,
    /// Apply only the Redact annotations with these names (/NM).
    pub only: Option<Vec<String>>,
}

impl Default for RedactOptions {
    fn default() -> Self {
        RedactOptions { text: true, images: ImageMode::Pixels, line_art: LineArt::Covered, boxes: true, write: WriteOptions::default(), keep_marks: false, only: None }
    }
}

/// An area of a page to redact.
#[derive(Clone, Debug, Default)]
pub struct Area {
    /// Page index (0-based).
    pub page: usize,
    /// Quadrilaterals in default user space, corners in QuadPoints order:
    /// upper left, upper right, lower left, lower right.
    pub quads: Vec<[f32; 8]>,
    /// Box colour (the annotation's /IC); None: black when boxes are drawn.
    pub fill: Option<Vec<f32>>,
    /// Text drawn in the box (/OverlayText), with its /DA, /Q and /Repeat.
    pub overlay_text: Option<String>,
    pub da: Option<String>,
    pub align: i64,
    pub repeat: bool,
    /// The Redact annotation it came from, and its name (/NM).
    pub annot: Option<ObjRef>,
    pub name: Option<String>,
}

/// A rectangle as a quad (UL, UR, LL, LR).
pub fn rect_quad(r: Rect) -> [f32; 8] {
    [r.x0, r.y1, r.x1, r.y1, r.x0, r.y0, r.x1, r.y0]
}

fn quad_bbox(q: &[f32; 8]) -> Rect {
    let xs = [q[0], q[2], q[4], q[6]];
    let ys = [q[1], q[3], q[5], q[7]];
    Rect::new(xs.iter().copied().fold(f32::MAX, f32::min), ys.iter().copied().fold(f32::MAX, f32::min), xs.iter().copied().fold(f32::MIN, f32::max), ys.iter().copied().fold(f32::MIN, f32::max))
}

/// Polygon order of a quad: UL, UR, LR, LL.
fn quad_poly(q: &[f32; 8]) -> [(f32, f32); 4] {
    [(q[0], q[1]), (q[2], q[3]), (q[6], q[7]), (q[4], q[5])]
}

fn in_quad(q: &[f32; 8], x: f32, y: f32) -> bool {
    let b = quad_bbox(q);
    if x < b.x0 || x > b.x1 || y < b.y0 || y > b.y1 {
        return false;
    }
    let p = quad_poly(q);
    let mut sign = 0i32;
    for i in 0..4 {
        let (ax, ay) = p[i];
        let (bx, by) = p[(i + 1) % 4];
        let cross = (bx - ax) * (y - ay) - (by - ay) * (x - ax);
        let s = if cross > 1e-6 {
            1
        } else if cross < -1e-6 {
            -1
        } else {
            0
        };
        if s != 0 {
            if sign != 0 && s != sign {
                return false;
            }
            sign = s;
        }
    }
    true
}

/// Inclusive overlap (lines of zero width count).
fn touches(a: &Rect, b: &Rect) -> bool {
    a.x0 <= b.x1 && b.x0 <= a.x1 && a.y0 <= b.y1 && b.y0 <= a.y1
}

fn bbox_of(points: &[(f32, f32)]) -> Option<Rect> {
    let (&(x, y), rest) = points.split_first()?;
    let mut r = Rect::new(x, y, x, y);
    for &(x, y) in rest {
        r.x0 = r.x0.min(x);
        r.y0 = r.y0.min(y);
        r.x1 = r.x1.max(x);
        r.y1 = r.y1.max(y);
    }
    Some(r)
}

fn mapped_box(m: &Matrix, r: &Rect) -> Option<Rect> {
    bbox_of(&[m.transform_xy(r.x0, r.y0), m.transform_xy(r.x1, r.y0), m.transform_xy(r.x0, r.y1), m.transform_xy(r.x1, r.y1)])
}

#[derive(Clone, Default)]
struct Regions {
    quads: Vec<[f32; 8]>,
    boxes: Vec<Rect>,
}

impl Regions {
    fn new(quads: Vec<[f32; 8]>) -> Regions {
        let boxes = quads.iter().map(quad_bbox).collect();
        Regions { quads, boxes }
    }
    fn contains(&self, x: f32, y: f32) -> bool {
        self.quads.iter().any(|q| in_quad(q, x, y))
    }
    fn touches(&self, r: &Rect) -> bool {
        self.quads.iter().zip(&self.boxes).any(|(q, b)| {
            if !touches(b, r) {
                return false;
            }
            // A corner of either inside the other, or crossing edges: use
            // the bounding boxes for rectangles, which most areas are.
            let axis = (q[1] - q[3]).abs() < 1e-3 && (q[0] - q[4]).abs() < 1e-3;
            axis || in_quad(q, (r.x0 + r.x1) / 2.0, (r.y0 + r.y1) / 2.0) || [(r.x0, r.y0), (r.x1, r.y0), (r.x0, r.y1), (r.x1, r.y1)].iter().any(|&(x, y)| in_quad(q, x, y)) || quad_poly(q).iter().any(|&(x, y)| x >= r.x0 && x <= r.x1 && y >= r.y0 && y <= r.y1)
        })
    }
    fn covers(&self, r: &Rect) -> bool {
        self.quads.iter().any(|q| [(r.x0, r.y0), (r.x1, r.y0), (r.x0, r.y1), (r.x1, r.y1)].iter().all(|&(x, y)| in_quad(q, x, y)))
    }
}

// ---------------------------------------------------------------------------
// Finding the areas

fn nums(doc: &Document, o: &Object) -> Vec<f32> {
    doc.resolve(o).as_array().map(|a| a.iter().filter_map(|x| doc.resolve(x).as_f32()).collect()).unwrap_or_default()
}

/// The areas of the document's Redact annotations.
pub fn redaction_areas(doc: &Document) -> Vec<Area> {
    let mut out = Vec::new();
    for i in 0..doc.page_count() {
        let Ok(p) = doc.page(i) else { continue };
        let annots = doc.dict_get(&p.node.dict, b"Annots");
        let Some(arr) = annots.as_array() else { continue };
        for a in arr {
            let o = doc.resolve(a);
            let Some(d) = o.as_dict() else { continue };
            if d.get_name(b"Subtype") != Some(b"Redact") {
                continue;
            }
            let q = nums(doc, d.get(b"QuadPoints").unwrap_or(&Object::Null));
            let mut quads: Vec<[f32; 8]> = q.chunks(8).filter(|c| c.len() == 8).map(|c| c.try_into().unwrap()).collect();
            if quads.is_empty() {
                let Some(r) = d.get(b"Rect").and_then(|r| doc.rect(r)) else { continue };
                quads.push(rect_quad(r));
            }
            let ic = d.get(b"IC").map(|c| nums(doc, c)).filter(|c| matches!(c.len(), 1 | 3 | 4));
            let text = |k: &[u8]| d.get(k).and_then(|o| doc.resolve(o).as_string().map(crate::font::encodings::decode_pdf_text_string));
            out.push(Area {
                page: i,
                quads,
                fill: ic,
                overlay_text: text(b"OverlayText").filter(|t| !t.is_empty()),
                da: text(b"DA"),
                align: doc.dict_get_int(d, b"Q").unwrap_or(0),
                repeat: doc.dict_get(d, b"Repeat").as_bool().unwrap_or(false),
                annot: a.as_ref(),
                name: text(b"NM"),
            });
        }
    }
    out
}

/// Areas covering each occurrence of `needle` in the text of the pages.
pub fn search_areas(doc: &Document, needle: &str, ignore_case: bool) -> Vec<Area> {
    let fold = |c: char| if ignore_case { c.to_lowercase().next().unwrap_or(c) } else { c };
    let needle: Vec<char> = needle.chars().map(fold).collect();
    let mut out = Vec::new();
    if needle.is_empty() {
        return out;
    }
    for i in 0..doc.page_count() {
        let Ok(page) = doc.page(i) else { continue };
        let inv = page.base_transform().invert().unwrap_or(Matrix::IDENTITY);
        let chars = crate::text::extract_chars(&page);
        // The page text with a char index for each character (None for
        // spaces inserted between separated glyphs).
        let mut text: Vec<(char, Option<usize>)> = Vec::new();
        for (ci, c) in chars.iter().enumerate() {
            if let Some(p) = ci.checked_sub(1).map(|j| &chars[j]) {
                let gap = ((c.x - p.x1).powi(2) + (c.y - p.y1).powi(2)).sqrt();
                let new_line = (c.y - p.y).abs() > c.size * 0.5;
                if (gap > c.size.max(1.0) * 0.15 || new_line) && !p.text.ends_with(' ') && !c.text.starts_with(' ') {
                    text.push((' ', None));
                }
            }
            for ch in c.text.chars() {
                text.push((fold(ch), Some(ci)));
            }
        }
        let mut k = 0;
        while k + needle.len() <= text.len() {
            if (0..needle.len()).all(|j| text[k + j].0 == needle[j] || (needle[j] == ' ' && text[k + j].0.is_whitespace())) {
                let mut idx: Vec<usize> = text[k..k + needle.len()].iter().filter_map(|t| t.1).collect();
                idx.dedup();
                // One quad per line of the occurrence.
                let mut quads: Vec<[f32; 8]> = Vec::new();
                let mut group: Vec<usize> = Vec::new();
                let corners = |ci: usize| {
                    let b = chars[ci].bbox();
                    let (ulx, uly) = inv.transform_xy(b.x0, b.y0);
                    let (urx, ury) = inv.transform_xy(b.x1, b.y0);
                    let (llx, lly) = inv.transform_xy(b.x0, b.y1);
                    let (lrx, lry) = inv.transform_xy(b.x1, b.y1);
                    [ulx, uly, urx, ury, llx, lly, lrx, lry]
                };
                let flush = |group: &mut Vec<usize>, quads: &mut Vec<[f32; 8]>| {
                    if let (Some(&a), Some(&b)) = (group.first(), group.last()) {
                        let (qa, qb) = (corners(a), corners(b));
                        quads.push([qa[0], qa[1], qb[2], qb[3], qa[4], qa[5], qb[6], qb[7]]);
                    }
                    group.clear();
                };
                for &ci in &idx {
                    if let Some(&first) = group.first() {
                        let (c0, c) = (&chars[first], &chars[ci]);
                        let prev = &chars[*group.last().unwrap()];
                        if (c.y - c0.y).abs() > c0.size * 0.5 || c.x < prev.x - c0.size * 0.1 {
                            flush(&mut group, &mut quads);
                        }
                    }
                    group.push(ci);
                }
                flush(&mut group, &mut quads);
                out.push(Area { page: i, quads, ..Default::default() });
                k += needle.len();
            } else {
                k += 1;
            }
        }
    }
    out
}

// ---------------------------------------------------------------------------
// Content filtering

#[derive(Clone)]
struct G {
    ctm: Matrix,
    font: Option<Arc<PdfFont>>,
    size: f32,
    tc: f32,
    tw: f32,
    th: f32,
    tl: f32,
    rise: f32,
    lw: f32,
}

/// Additions to a resource dictionary: (category, name, object).
type NewRes = Vec<(&'static [u8], Vec<u8>, Object)>;

struct Ctx<'a> {
    doc: &'a Document,
    regions: Regions,
    opts: &'a RedactOptions,
    changes: &'a mut HashMap<ObjRef, Object>,
    next: &'a mut u32,
    fonts: HashMap<ObjRef, Option<Arc<PdfFont>>>,
    seq: u32,
}

impl Ctx<'_> {
    fn add(&mut self, o: Object) -> ObjRef {
        let r = ObjRef::new(*self.next, 0);
        *self.next += 1;
        self.changes.insert(r, o);
        r
    }

    fn stream(&mut self, mut dict: Dict, data: Vec<u8>) -> ObjRef {
        let z = crate::filter::flate_encode(&data, 6);
        let data = if z.len() < data.len() {
            dict.set(b"Filter", Object::name(b"FlateDecode"));
            z
        } else {
            dict.remove(b"Filter");
            data
        };
        dict.remove(b"DecodeParms");
        dict.set(b"Length", Object::Int(data.len() as i64));
        self.add(Object::Stream(Arc::new(Stream { dict, raw: Bytes::from_vec(data), id: None })))
    }

    fn name(&mut self, prefix: &str) -> Vec<u8> {
        self.seq += 1;
        format!("{prefix}{}", self.seq).into_bytes()
    }

    fn font(&mut self, o: &Object) -> Option<Arc<PdfFont>> {
        match o.as_ref() {
            Some(r) => {
                if let Some(f) = self.fonts.get(&r) {
                    return f.clone();
                }
                let f = PdfFont::load(self.doc, o);
                self.fonts.insert(r, f.clone());
                f
            }
            None => PdfFont::load(self.doc, o),
        }
    }
}

pub(super) fn parse_obj(lex: &mut Lexer<'_>, tok: Token<'_>, depth: u32) -> Option<Object> {
    Some(match tok {
        Token::Int(i) => Object::Int(i),
        Token::Real(r) => Object::Real(r),
        Token::String(s) => Object::string(&s),
        Token::Name(n) => Object::Name(Name::new(&n)),
        Token::ArrayOpen => {
            let mut v = Vec::new();
            loop {
                let t = lex.next_token();
                match t {
                    Token::ArrayClose | Token::Eof => break,
                    t => {
                        if depth > 32 {
                            continue;
                        }
                        if let Some(o) = parse_obj(lex, t, depth + 1) {
                            v.push(o);
                        }
                    }
                }
            }
            Object::from(v)
        }
        Token::DictOpen => {
            let mut d = Dict::new();
            loop {
                match lex.next_token() {
                    Token::DictClose | Token::Eof => break,
                    Token::Name(k) => {
                        let t = lex.next_token();
                        if matches!(t, Token::DictClose) {
                            break;
                        }
                        if let Some(v) = parse_obj(lex, t, depth + 1) {
                            d.insert(Name::new(&k), v);
                        }
                    }
                    _ => {}
                }
            }
            Object::from(d)
        }
        Token::Keyword(b"true") => Object::Bool(true),
        Token::Keyword(b"false") => Object::Bool(false),
        Token::Keyword(b"null") => Object::Null,
        _ => return None,
    })
}

pub(super) fn emit(out: &mut Vec<u8>, ops: &[Object], op: &[u8]) {
    for o in ops {
        write_obj(out, o);
        out.push(b' ');
    }
    out.extend_from_slice(op);
    out.push(b'\n');
}

pub(super) fn resource(doc: &Document, res: Option<&Dict>, cat: &[u8], name: &[u8]) -> Object {
    let Some(r) = res else { return Object::Null };
    let c = doc.dict_get(r, cat);
    c.as_dict().and_then(|d| d.get(name).cloned()).unwrap_or(Object::Null)
}

fn find_ei(d: &[u8], from: usize) -> Option<usize> {
    let mut i = from;
    while i + 1 < d.len() {
        if d[i] == b'E' && d[i + 1] == b'I' && (i == 0 || is_whitespace(d[i - 1])) && (i + 2 >= d.len() || is_whitespace(d[i + 2]) || is_delimiter(d[i + 2])) {
            return Some(i);
        }
        i += 1;
    }
    None
}

/// Expands inline image abbreviations.
pub(super) fn expand_inline(doc: &Document, d: &Dict, res: Option<&Dict>) -> Dict {
    fn name(n: &[u8]) -> &[u8] {
        match n {
            b"G" => b"DeviceGray",
            b"RGB" => b"DeviceRGB",
            b"CMYK" => b"DeviceCMYK",
            b"I" => b"Indexed",
            b"AHx" => b"ASCIIHexDecode",
            b"A85" => b"ASCII85Decode",
            b"LZW" => b"LZWDecode",
            b"Fl" => b"FlateDecode",
            b"RL" => b"RunLengthDecode",
            b"CCF" => b"CCITTFaxDecode",
            b"DCT" => b"DCTDecode",
            other => other,
        }
    }
    let mut out = Dict::new();
    // Short names count where both are given, so they come last.
    let short = |k: &Name| k.as_bytes().len() < 4;
    for (k, v) in d.iter().filter(|e| !short(&e.0)).chain(d.iter().filter(|e| short(&e.0))) {
        let key: &[u8] = match k.as_bytes() {
            b"L" => b"Length",
            b"BPC" => b"BitsPerComponent",
            b"CS" => b"ColorSpace",
            b"D" => b"Decode",
            b"DP" => b"DecodeParms",
            b"F" => b"Filter",
            b"H" => b"Height",
            b"IM" => b"ImageMask",
            b"I" => b"Interpolate",
            b"W" => b"Width",
            other => other,
        };
        let v = match v {
            Object::Name(n) => Object::name(name(n.as_bytes())),
            Object::Array(a) => Object::from(a.iter().map(|x| x.as_name().map(|n| Object::name(name(n))).unwrap_or_else(|| x.clone())).collect::<Vec<_>>()),
            _ => v.clone(),
        };
        out.insert(Name::new(key), v);
    }
    if let Some(Object::Name(n)) = out.get(b"ColorSpace").cloned() {
        if !matches!(n.as_bytes(), b"DeviceGray" | b"DeviceRGB" | b"DeviceCMYK" | b"Indexed" | b"Pattern") {
            let cs = resource(doc, res, b"ColorSpace", n.as_bytes());
            if !cs.is_null() {
                out.set(b"ColorSpace", cs);
            }
        }
    }
    out
}

/// Reads an inline image after its `BI`, to its end: its dictionary with
/// the full names, and its data.
pub(super) fn inline_data(doc: &Document, lex: &mut Lexer<'_>, res: Option<&Dict>) -> (Dict, Vec<u8>) {
    let mut d = Dict::new();
    loop {
        match lex.next_token() {
            Token::Keyword(b"ID") | Token::Eof => break,
            Token::Name(k) => {
                let t = lex.next_token();
                if matches!(t, Token::Keyword(b"ID")) {
                    break;
                }
                if let Some(v) = parse_obj(lex, t, 0) {
                    d.insert(Name::new(&k), v);
                }
            }
            _ => {}
        }
    }
    let dd = expand_inline(doc, &d, res);
    let data = lex.data;
    let dstart = (lex.pos + 1).min(data.len());
    let mut end = None;
    if !dd.contains(b"Filter") {
        let w = dd.get_int(b"Width").unwrap_or(0).max(0) as usize;
        let h = dd.get_int(b"Height").unwrap_or(0).max(0) as usize;
        let mask = dd.get_bool(b"ImageMask").unwrap_or(false);
        let bpc = if mask { 1 } else { dd.get_int(b"BitsPerComponent").unwrap_or(8).max(1) as usize };
        let ncomp = if mask {
            1
        } else {
            dd.get(b"ColorSpace").and_then(|c| crate::render::colorspace::ColorSpace::load(doc, c, res)).map(|c| c.n()).unwrap_or(1)
        };
        let len = h * (w * ncomp * bpc).div_ceil(8);
        if dstart + len <= data.len() {
            end = Some(dstart + len);
        }
    }
    let data_end = end.unwrap_or_else(|| find_ei(data, dstart).unwrap_or(data.len()));
    let raw = data[dstart..data_end].to_vec();
    let mut p = data_end;
    if let Some(e) = find_ei(data, data_end.saturating_sub(1).max(dstart)) {
        p = e + 2;
    }
    lex.pos = p.min(data.len());
    (dd, raw)
}

/// Paints the pixels of `img` that fall in the regions; returns whether any did.
fn blank_pixels(img: &mut Image, ctm: &Matrix, regions: &Regions) -> bool {
    let (w, h, n) = (img.w as usize, img.h as usize, img.n as usize);
    let Some(inv) = ctm.invert() else { return false };
    let data = Arc::make_mut(&mut img.data);
    let mut any = false;
    for q in &regions.quads {
        let corners: Vec<(f32, f32)> = quad_poly(q).iter().map(|&(x, y)| {
            let (u, v) = inv.transform_xy(x, y);
            (u * w as f32, (1.0 - v) * h as f32)
        }).collect();
        let Some(b) = bbox_of(&corners) else { continue };
        let x0 = (b.x0.floor().max(0.0) as usize).min(w);
        let x1 = (b.x1.ceil().max(0.0) as usize).min(w);
        let y0 = (b.y0.floor().max(0.0) as usize).min(h);
        let y1 = (b.y1.ceil().max(0.0) as usize).min(h);
        for py in y0..y1 {
            for px in x0..x1 {
                let u = (px as f32 + 0.5) / w as f32;
                let v = 1.0 - (py as f32 + 0.5) / h as f32;
                let (x, y) = ctm.transform_xy(u, v);
                if !in_quad(q, x, y) {
                    continue;
                }
                let o = (py * w + px) * n;
                match n {
                    // A stencil mask: no longer painted here.
                    // (gray: black).
                    1 => data[o] = 0,
                    3 => data[o..o + 3].fill(0),
                    _ => {
                        data[o..o + 3].fill(0);
                        data[o + 3] = 255;
                    }
                }
                any = true;
            }
        }
    }
    any
}

/// An image XObject (with a soft mask when it has alpha) for `img`.
fn image_object(ctx: &mut Ctx, img: &Image) -> Object {
    let (w, h) = (img.w as usize, img.h as usize);
    let mut d = Dict::new();
    d.set(b"Type", Object::name(b"XObject"));
    d.set(b"Subtype", Object::name(b"Image"));
    d.set(b"Width", Object::Int(w as i64));
    d.set(b"Height", Object::Int(h as i64));
    if img.interpolate {
        d.set(b"Interpolate", Object::Bool(true));
    }
    match img.n {
        1 if img.gray => {
            d.set(b"ColorSpace", Object::name(b"DeviceGray"));
            d.set(b"BitsPerComponent", Object::Int(8));
            Object::Ref(ctx.stream(d, img.data.to_vec()))
        }
        1 => {
            // Stencil mask: 1 bit, 0 paints.
            let stride = w.div_ceil(8);
            let mut bits = vec![0u8; stride * h];
            for y in 0..h {
                for x in 0..w {
                    if img.data[y * w + x] < 128 {
                        bits[y * stride + x / 8] |= 0x80 >> (x % 8);
                    }
                }
            }
            d.set(b"ImageMask", Object::Bool(true));
            d.set(b"BitsPerComponent", Object::Int(1));
            Object::Ref(ctx.stream(d, bits))
        }
        3 => {
            d.set(b"ColorSpace", Object::name(b"DeviceRGB"));
            d.set(b"BitsPerComponent", Object::Int(8));
            Object::Ref(ctx.stream(d, img.data.to_vec()))
        }
        _ => {
            let mut rgb = Vec::with_capacity(w * h * 3);
            let mut alpha = Vec::with_capacity(w * h);
            for px in img.data.chunks(4) {
                let a = px[3];
                for &c in &px[..3] {
                    rgb.push(if a == 0 { 0 } else { ((c as u32 * 255 + a as u32 / 2) / a as u32).min(255) as u8 });
                }
                alpha.push(a);
            }
            let mut sd = Dict::new();
            sd.set(b"Type", Object::name(b"XObject"));
            sd.set(b"Subtype", Object::name(b"Image"));
            sd.set(b"Width", Object::Int(w as i64));
            sd.set(b"Height", Object::Int(h as i64));
            sd.set(b"ColorSpace", Object::name(b"DeviceGray"));
            sd.set(b"BitsPerComponent", Object::Int(8));
            let sm = ctx.stream(sd, alpha);
            d.set(b"ColorSpace", Object::name(b"DeviceRGB"));
            d.set(b"BitsPerComponent", Object::Int(8));
            d.set(b"SMask", Object::Ref(sm));
            Object::Ref(ctx.stream(d, rgb))
        }
    }
}

/// The redacted copy of an image drawn with `ctm`: Some(new XObject), or
/// None when the image is to be removed.
fn redact_image(ctx: &mut Ctx, img: Option<Image>, ctm: &Matrix) -> Option<Object> {
    if ctx.opts.images == ImageMode::Remove {
        return None;
    }
    let mut img = img?;
    blank_pixels(&mut img, ctm, &ctx.regions);
    Some(image_object(ctx, &img))
}

struct Filter<'c, 'a> {
    ctx: &'c mut Ctx<'a>,
    res: Option<&'c Dict>,
    /// Text removal only (to find the marked content to strip), no output objects.
    dry: bool,
    depth: u32,
    g: G,
    stack: Vec<G>,
    tm: Matrix,
    tlm: Matrix,
    path: Vec<u8>,
    points: Vec<(f32, f32)>,
    cur: (f32, f32),
    start: (f32, f32),
    /// Marked content: (sequence number, has properties) of the open ones.
    mc: Vec<usize>,
    mc_seq: usize,
    strip: &'c HashSet<usize>,
    removed_in: HashSet<usize>,
    new_res: NewRes,
    /// XObject names whose uses were replaced or removed.
    replaced: HashSet<Vec<u8>>,
    removed: bool,
}

impl Filter<'_, '_> {
    fn point(&mut self, x: f32, y: f32) {
        let p = self.g.ctm.transform_xy(x, y);
        self.points.push(p);
    }

    fn run(&mut self, content: &[u8]) -> Vec<u8> {
        let mut out = Vec::with_capacity(content.len());
        let mut lex = Lexer::new(content);
        let mut ops: Vec<Object> = Vec::new();
        loop {
            let tok = lex.next_token();
            match tok {
                Token::Eof => break,
                Token::Keyword(b"BI") => {
                    let start = lex.pos - 2;
                    self.inline_image(&mut lex, start, &mut out);
                    ops.clear();
                }
                Token::Keyword(k) if !matches!(k, b"true" | b"false" | b"null") => {
                    self.op(k, &ops, &mut out);
                    ops.clear();
                }
                t => {
                    if let Some(o) = parse_obj(&mut lex, t, 0) {
                        ops.push(o);
                    }
                }
            }
            if ops.len() > 256 {
                ops.clear();
            }
        }
        if !self.path.is_empty() {
            out.extend_from_slice(&std::mem::take(&mut self.path));
        }
        out
    }

    fn num(ops: &[Object], i: usize) -> f32 {
        ops.get(i).and_then(|o| o.as_f32()).unwrap_or(0.0)
    }

    fn op(&mut self, k: &[u8], ops: &[Object], out: &mut Vec<u8>) {
        let n = |i: usize| Self::num(ops, i);
        match k {
            b"q" => {
                if self.stack.len() < 1024 {
                    self.stack.push(self.g.clone());
                }
                emit(out, ops, k);
            }
            b"Q" => {
                if let Some(g) = self.stack.pop() {
                    self.g = g;
                }
                emit(out, ops, k);
            }
            b"cm" => {
                if ops.len() >= 6 {
                    let m = Matrix::new(n(0), n(1), n(2), n(3), n(4), n(5));
                    if m.is_finite() {
                        self.g.ctm = m.concat(&self.g.ctm);
                    }
                }
                emit(out, ops, k);
            }
            b"w" => {
                self.g.lw = n(0);
                emit(out, ops, k);
            }
            // Path construction: buffered until the painting operator.
            b"m" => {
                self.cur = (n(0), n(1));
                self.start = self.cur;
                self.point(n(0), n(1));
                emit(&mut self.path, ops, k);
            }
            b"l" => {
                self.cur = (n(0), n(1));
                self.point(n(0), n(1));
                emit(&mut self.path, ops, k);
            }
            b"c" => {
                self.point(n(0), n(1));
                self.point(n(2), n(3));
                self.point(n(4), n(5));
                self.cur = (n(4), n(5));
                emit(&mut self.path, ops, k);
            }
            b"v" | b"y" => {
                self.point(n(0), n(1));
                self.point(n(2), n(3));
                self.cur = (n(2), n(3));
                emit(&mut self.path, ops, k);
            }
            b"h" => {
                self.cur = self.start;
                emit(&mut self.path, ops, k);
            }
            b"re" => {
                let (x, y, w, h) = (n(0), n(1), n(2), n(3));
                self.point(x, y);
                self.point(x + w, y);
                self.point(x, y + h);
                self.point(x + w, y + h);
                self.cur = (x, y);
                self.start = (x, y);
                emit(&mut self.path, ops, k);
            }
            b"W" | b"W*" => emit(&mut self.path, ops, k),
            b"S" | b"s" | b"f" | b"F" | b"f*" | b"B" | b"B*" | b"b" | b"b*" | b"n" => {
                let path = std::mem::take(&mut self.path);
                let points = std::mem::take(&mut self.points);
                out.extend_from_slice(&path);
                let stroke = matches!(k, b"S" | b"s" | b"B" | b"B*" | b"b" | b"b*");
                let remove = k != b"n"
                    && match (self.ctx.opts.line_art, bbox_of(&points)) {
                        (LineArt::Keep, _) | (_, None) => false,
                        (mode, Some(mut b)) => {
                            if stroke {
                                let grow = self.g.lw.abs() * self.g.ctm.max_expansion() / 2.0;
                                b = Rect::new(b.x0 - grow, b.y0 - grow, b.x1 + grow, b.y1 + grow);
                            }
                            match mode {
                                LineArt::Touched => self.ctx.regions.touches(&b),
                                _ => self.ctx.regions.covers(&b),
                            }
                        }
                    };
                if remove {
                    self.removed = true;
                    out.extend_from_slice(b"n\n");
                } else {
                    emit(out, ops, k);
                }
            }
            // Text state
            b"BT" => {
                self.tm = Matrix::IDENTITY;
                self.tlm = Matrix::IDENTITY;
                emit(out, ops, k);
            }
            b"Tc" => {
                self.g.tc = n(0);
                emit(out, ops, k);
            }
            b"Tw" => {
                self.g.tw = n(0);
                emit(out, ops, k);
            }
            b"Tz" => {
                self.g.th = n(0) / 100.0;
                emit(out, ops, k);
            }
            b"TL" => {
                self.g.tl = n(0);
                emit(out, ops, k);
            }
            b"Ts" => {
                self.g.rise = n(0);
                emit(out, ops, k);
            }
            b"Tf" => {
                if let Some(name) = ops.first().and_then(|o| o.as_name()) {
                    let fo = resource(self.ctx.doc, self.res, b"Font", name);
                    self.g.font = self.ctx.font(&fo);
                }
                self.g.size = n(1);
                emit(out, ops, k);
            }
            b"Td" | b"TD" => {
                if k == b"TD" {
                    self.g.tl = -n(1);
                }
                self.tlm = Matrix::translate(n(0), n(1)).concat(&self.tlm);
                self.tm = self.tlm;
                emit(out, ops, k);
            }
            b"Tm" => {
                if ops.len() >= 6 {
                    self.tlm = Matrix::new(n(0), n(1), n(2), n(3), n(4), n(5));
                    self.tm = self.tlm;
                }
                emit(out, ops, k);
            }
            b"T*" => {
                self.next_line();
                emit(out, ops, k);
            }
            b"Tj" | b"'" | b"\"" => {
                let si = if k == b"\"" { 2 } else { 0 };
                if k == b"\"" {
                    self.g.tw = n(0);
                    self.g.tc = n(1);
                }
                if k != b"Tj" {
                    self.next_line();
                }
                let s = ops.get(si).and_then(|o| o.as_string()).map(|s| s.to_vec()).unwrap_or_default();
                let mut items = Vec::new();
                let changed = self.show(&s, &mut items);
                if !changed {
                    emit(out, ops, k);
                } else {
                    if k == b"\"" && ops.len() >= 2 {
                        // `aw ac string "` = `aw Tw ac Tc string '`.
                        emit(out, &ops[0..1], b"Tw");
                        emit(out, &ops[1..2], b"Tc");
                    }
                    if k != b"Tj" {
                        out.extend_from_slice(b"T*\n");
                    }
                    emit(out, &[Object::from(items)], b"TJ");
                }
            }
            b"TJ" => {
                let Some(a) = ops.first().and_then(|o| o.as_array()) else {
                    emit(out, ops, k);
                    return;
                };
                let mut items = Vec::new();
                let mut changed = false;
                for it in a.iter() {
                    match it {
                        Object::String(s) => {
                            changed |= self.show(s, &mut items);
                        }
                        o => {
                            if let Some(v) = o.as_f32() {
                                let wmode = self.g.font.as_ref().map(|f| f.wmode).unwrap_or(0);
                                let adj = -v / 1000.0 * self.g.size;
                                self.tm = if wmode == 1 { Matrix::translate(0.0, adj).concat(&self.tm) } else { Matrix::translate(adj * self.g.th, 0.0).concat(&self.tm) };
                                push_adjust(&mut items, v as f64);
                            }
                        }
                    }
                }
                if changed {
                    emit(out, &[Object::from(items)], b"TJ");
                } else {
                    emit(out, ops, k);
                }
            }
            // XObjects
            b"Do" => {
                let Some(name) = ops.first().and_then(|o| o.as_name()).map(|n| n.to_vec()) else {
                    emit(out, ops, k);
                    return;
                };
                let xo_ref = resource(self.ctx.doc, self.res, b"XObject", &name);
                let xo = self.ctx.doc.resolve(&xo_ref);
                let Some(s) = xo.as_stream().cloned() else {
                    emit(out, ops, k);
                    return;
                };
                match s.dict.get_name(b"Subtype") {
                    Some(b"Image") => {
                        let ctm = self.g.ctm;
                        let hit = mapped_box(&ctm, &Rect::new(0.0, 0.0, 1.0, 1.0)).is_some_and(|b| self.ctx.regions.touches(&b));
                        if !hit || self.ctx.opts.images == ImageMode::Keep || self.dry {
                            emit(out, ops, k);
                            return;
                        }
                        self.removed = true;
                        self.replaced.insert(name.clone());
                        let img = if self.ctx.opts.images == ImageMode::Pixels { Image::load(self.ctx.doc, &s, self.res, (0.0, 0.0)) } else { None };
                        if let Some(o) = redact_image(self.ctx, img, &ctm) {
                            let nn = self.ctx.name("RdImg");
                            emit(out, &[Object::Name(Name::new(&nn))], b"Do");
                            self.new_res.push((b"XObject", nn, o));
                        }
                    }
                    Some(b"Form") => {
                        let doc = self.ctx.doc;
                        let fm = doc.dict_get(&s.dict, b"Matrix").to_f32_array::<6>().map(Matrix::from_array).unwrap_or_default();
                        let ctm = fm.concat(&self.g.ctm);
                        let bbox = s.dict.get(b"BBox").and_then(|b| doc.rect(b));
                        let hit = match bbox {
                            Some(b) => mapped_box(&ctm, &b).is_some_and(|b| self.ctx.regions.touches(&b)),
                            None => true,
                        };
                        if !hit || self.dry {
                            emit(out, ops, k);
                            return;
                        }
                        if self.depth > 16 {
                            self.removed = true;
                            self.replaced.insert(name.clone());
                            return;
                        }
                        let content = doc.decode_stream(&s).unwrap_or_default();
                        let own_res = doc.dict_get(&s.dict, b"Resources");
                        let fres: Option<Dict> = own_res.as_dict().cloned().or_else(|| self.res.cloned());
                        let (data, add, replaced, removed) = filter_content(self.ctx, &content, fres.as_ref(), ctm, self.depth + 1);
                        if !removed {
                            emit(out, ops, k);
                            return;
                        }
                        self.removed = true;
                        self.replaced.insert(name.clone());
                        let mut d = s.dict.clone();
                        d.set(b"Resources", Object::from(merge_res(doc, fres.as_ref(), add, &replaced, &data)));
                        let r = self.ctx.stream(d, data);
                        let nn = self.ctx.name("RdFrm");
                        emit(out, &[Object::Name(Name::new(&nn))], b"Do");
                        self.new_res.push((b"XObject", nn, Object::Ref(r)));
                    }
                    _ => emit(out, ops, k),
                }
            }
            // Marked content
            b"BMC" => {
                self.mc_seq += 1;
                self.mc.push(usize::MAX);
                emit(out, ops, k);
            }
            b"BDC" => {
                self.mc_seq += 1;
                let id = self.mc_seq;
                self.mc.push(id);
                if self.strip.contains(&id) {
                    let props = match ops.get(1) {
                        Some(Object::Name(n)) => self.ctx.doc.resolve(&resource(self.ctx.doc, self.res, b"Properties", n.as_bytes())),
                        Some(o) => o.clone(),
                        None => Object::Null,
                    };
                    if let Some(d) = props.as_dict() {
                        let mut d = d.clone();
                        for key in [&b"ActualText"[..], b"Alt", b"E"] {
                            d.remove(key);
                        }
                        let tag = ops.first().cloned().unwrap_or(Object::name(b"Span"));
                        emit(out, &[tag, Object::from(d)], k);
                        return;
                    }
                }
                emit(out, ops, k);
            }
            b"EMC" => {
                self.mc.pop();
                emit(out, ops, k);
            }
            _ => emit(out, ops, k),
        }
    }

    fn next_line(&mut self) {
        self.tlm = Matrix::translate(0.0, -self.g.tl).concat(&self.tlm);
        self.tm = self.tlm;
    }

    /// Shows a string, appending the kept glyphs (and adjustments for the
    /// removed ones) to `items`; returns whether any glyph was removed.
    fn show(&mut self, s: &[u8], items: &mut Vec<Object>) -> bool {
        let Some(font) = self.g.font.clone() else {
            items.push(Object::string(s));
            return false;
        };
        let (size, th, tc, tw) = (self.g.size, self.g.th, self.g.tc, self.g.tw);
        let wmode = font.wmode;
        let mut kept: Vec<u8> = Vec::new();
        let mut changed = false;
        let mut i = 0;
        while i < s.len() {
            let (code, n) = font.next_code(&s[i..]);
            let n = n.min(s.len() - i);
            let w = font.advance(code, n);
            let trm = Matrix::new(size * th, 0.0, 0.0, size, 0.0, self.g.rise).concat(&self.tm).concat(&self.g.ctm);
            let (cx, cy) = if wmode == 1 {
                let (vx, vy) = font.vertical_origin(code, n);
                Matrix::translate(-vx, -vy).concat(&trm).transform_xy(0.5, 0.3)
            } else {
                trm.transform_xy(w / 2.0, 0.3)
            };
            let ws = if font.is_word_space(code, n) { tw } else { 0.0 };
            let disp = w * size + tc + ws;
            let remove = self.ctx.opts.text && self.ctx.regions.contains(cx, cy);
            if remove {
                changed = true;
                self.removed = true;
                for &id in &self.mc {
                    if id != usize::MAX {
                        self.removed_in.insert(id);
                    }
                }
                if !kept.is_empty() {
                    items.push(Object::string(&std::mem::take(&mut kept)));
                }
                if size != 0.0 {
                    push_adjust(items, -(disp as f64) * 1000.0 / size as f64);
                }
            } else {
                kept.extend_from_slice(&s[i..i + n]);
            }
            self.tm = if wmode == 1 { Matrix::translate(0.0, disp).concat(&self.tm) } else { Matrix::translate(disp * th, 0.0).concat(&self.tm) };
            i += n;
        }
        if !kept.is_empty() {
            items.push(Object::string(&kept));
        }
        changed
    }

    fn inline_image(&mut self, lex: &mut Lexer<'_>, start: usize, out: &mut Vec<u8>) {
        let doc = self.ctx.doc;
        let data = lex.data;
        let (dd, raw) = inline_data(doc, lex, self.res);
        let ctm = self.g.ctm;
        let hit = mapped_box(&ctm, &Rect::new(0.0, 0.0, 1.0, 1.0)).is_some_and(|b| self.ctx.regions.touches(&b));
        if !hit || self.ctx.opts.images == ImageMode::Keep || self.dry {
            out.extend_from_slice(&data[start..lex.pos]);
            out.push(b'\n');
            return;
        }
        self.removed = true;
        let img = if self.ctx.opts.images == ImageMode::Pixels { Image::load_inline(doc, &dd, raw, self.res) } else { None };
        if let Some(o) = redact_image(self.ctx, img, &ctm) {
            let nn = self.ctx.name("RdImg");
            emit(out, &[Object::Name(Name::new(&nn))], b"Do");
            self.new_res.push((b"XObject", nn, o));
        }
    }
}

/// Appends a TJ adjustment, merged with a preceding one.
fn push_adjust(items: &mut Vec<Object>, v: f64) {
    let v = (v * 100.0).round() / 100.0;
    if let Some(last) = items.last_mut() {
        if let Some(p) = last.as_f64() {
            *last = Object::Real(((p + v) * 100.0).round() / 100.0);
            return;
        }
    }
    items.push(Object::Real(v));
}

/// Filters a content stream: (new content, resource additions, replaced
/// XObject names, whether anything was removed).
fn filter_content(ctx: &mut Ctx, content: &[u8], res: Option<&Dict>, ctm: Matrix, depth: u32) -> (Vec<u8>, NewRes, HashSet<Vec<u8>>, bool) {
    let g = G { ctm, font: None, size: 0.0, tc: 0.0, tw: 0.0, th: 1.0, tl: 0.0, rise: 0.0, lw: 1.0 };
    let none = HashSet::new();
    // A first pass finds the marked content whose text loses glyphs.
    let strip = {
        let mut f = Filter { ctx: &mut *ctx, res, dry: true, depth, g: g.clone(), stack: vec![], tm: Matrix::IDENTITY, tlm: Matrix::IDENTITY, path: vec![], points: vec![], cur: (0.0, 0.0), start: (0.0, 0.0), mc: vec![], mc_seq: 0, strip: &none, removed_in: HashSet::new(), new_res: vec![], replaced: HashSet::new(), removed: false };
        f.run(content);
        f.removed_in
    };
    let mut f = Filter { ctx, res, dry: false, depth, g, stack: vec![], tm: Matrix::IDENTITY, tlm: Matrix::IDENTITY, path: vec![], points: vec![], cur: (0.0, 0.0), start: (0.0, 0.0), mc: vec![], mc_seq: 0, strip: &strip, removed_in: HashSet::new(), new_res: vec![], replaced: HashSet::new(), removed: false };
    let out = f.run(content);
    (out, f.new_res, f.replaced, f.removed)
}

/// The XObject names a content stream still draws.
fn used_xobjects(content: &[u8]) -> HashSet<Vec<u8>> {
    let mut used = HashSet::new();
    let mut lex = Lexer::new(content);
    let mut last: Option<Vec<u8>> = None;
    loop {
        match lex.next_token() {
            Token::Eof => break,
            Token::Name(n) => last = Some(n.to_vec()),
            Token::Keyword(b"Do") => {
                if let Some(n) = last.take() {
                    used.insert(n);
                }
            }
            Token::Keyword(b"BI") => {
                // Skip inline image data.
                if let Some(e) = find_ei(lex.data, lex.pos) {
                    lex.pos = e + 2;
                }
                last = None;
            }
            _ => last = None,
        }
    }
    used
}

/// A resource dictionary with additions (made direct, so shared resources
/// are not changed), without the replaced XObjects `content` no longer uses.
fn merge_res(doc: &Document, res: Option<&Dict>, add: NewRes, replaced: &HashSet<Vec<u8>>, content: &[u8]) -> Dict {
    let mut d = res.cloned().unwrap_or_default();
    if !replaced.is_empty() {
        let used = used_xobjects(content);
        let mut xo = d.get(b"XObject").map(|x| doc.resolve(x)).and_then(|x| x.as_dict().cloned()).unwrap_or_default();
        for n in replaced {
            if !used.contains(n) {
                xo.remove(n);
            }
        }
        d.set(b"XObject", Object::from(xo));
    }
    for (cat, name, o) in add {
        let mut sub = d.get(cat).map(|x| doc.resolve(x)).and_then(|x| x.as_dict().cloned()).unwrap_or_default();
        sub.set(&name, o);
        d.set(cat, Object::from(sub));
    }
    d
}

// ---------------------------------------------------------------------------
// Overlays

fn color_op(c: &[f32]) -> String {
    let s: Vec<String> = c.iter().map(|x| format!("{}", (x * 1000.0).round() / 1000.0)).collect();
    match c.len() {
        1 => format!("{} g", s[0]),
        3 => format!("{} rg", s.join(" ")),
        4 => format!("{} k", s.join(" ")),
        _ => String::new(),
    }
}

fn f(x: f32) -> String {
    format!("{}", (x as f64 * 1000.0).round() / 1000.0)
}

fn helv_width(s: &str, size: f32) -> f32 {
    const W: [u16; 95] = [
        278, 278, 355, 556, 556, 889, 667, 191, 333, 333, 389, 584, 278, 333, 278, 278, 556, 556, 556, 556, 556, 556, 556, 556, 556, 556, 278, 278, 584, 584, 584, 556, 1015, 667, 667, 722, 722, 667, 611, 778, 722, 278, 500, 667, 556, 833, 722, 778, 667, 778, 722, 667, 611, 722, 667, 944, 667, 667, 611, 278, 278, 278, 469, 556, 333, 556, 556, 500, 556, 556, 278, 556, 556, 222, 222, 500, 222, 833, 556, 556, 556, 556, 333, 500, 278, 556, 500, 722, 500, 500, 500, 334, 260, 334, 584,
    ];
    s.chars().map(|c| if (' '..='~').contains(&c) { W[c as usize - 32] as f32 } else { 556.0 }).sum::<f32>() * size / 1000.0
}

fn literal(s: &str) -> String {
    let mut o = String::from("(");
    for c in s.chars() {
        match c {
            '(' | ')' | '\\' => {
                o.push('\\');
                o.push(c);
            }
            c if (c as u32) < 32 => o.push(' '),
            c if (c as u32) < 128 => o.push(c),
            c if (c as u32) < 256 => o.push_str(&format!("\\{:03o}", c as u32)),
            _ => o.push('?'),
        }
    }
    o.push(')');
    o
}

/// Boxes and overlay text drawn over the areas of a page.
fn overlay(areas: &[&Area], boxes: bool) -> (Vec<u8>, bool) {
    let mut c = String::new();
    let mut uses_font = false;
    for a in areas {
        let fill = a.fill.clone().or_else(|| boxes.then(|| vec![0.0]));
        if let Some(fill) = &fill {
            for q in &a.quads {
                let p = quad_poly(q);
                c.push_str(&format!("q {} {} {} m {} {} l {} {} l {} {} l h f Q\n", color_op(fill), f(p[0].0), f(p[0].1), f(p[1].0), f(p[1].1), f(p[2].0), f(p[2].1), f(p[3].0), f(p[3].1)));
            }
        }
        let Some(text) = &a.overlay_text else { continue };
        uses_font = true;
        let da = a.da.clone().unwrap_or_default();
        let toks: Vec<&str> = da.split_whitespace().collect();
        let mut size = 0.0f32;
        let mut col = String::from("0 g");
        for (i, t) in toks.iter().enumerate() {
            match *t {
                "Tf" if i >= 1 => size = toks[i - 1].parse().unwrap_or(0.0),
                "g" if i >= 1 => col = toks[i - 1..=i].join(" "),
                "rg" if i >= 3 => col = toks[i - 3..=i].join(" "),
                "k" if i >= 4 => col = toks[i - 4..=i].join(" "),
                _ => {}
            }
        }
        // White text on dark boxes by default.
        if a.da.is_none() && fill.as_ref().is_some_and(|c| c.iter().sum::<f32>() / (c.len() as f32) < 0.5 && c.len() != 4) {
            col = "1 g".into();
        }
        for q in &a.quads {
            let b = quad_bbox(q);
            let sz = if size > 0.0 { size } else { (b.height() * 0.7).min(b.width() / (helv_width(text, 1.0).max(0.1))).max(1.0) };
            let tw = helv_width(text, sz);
            let y = b.y0 + (b.height() - sz * 0.7) / 2.0;
            let mut xs = Vec::new();
            if a.repeat && tw > 0.0 {
                let mut x = b.x0;
                while x < b.x1 {
                    xs.push(x);
                    x += tw + sz * 0.5;
                }
            } else {
                xs.push(match a.align {
                    1 => b.x0 + (b.width() - tw) / 2.0,
                    2 => b.x1 - tw,
                    _ => b.x0,
                });
            }
            c.push_str(&format!("q {} {} {} {} re W n BT /RdHelv {} Tf {} ", f(b.x0), f(b.y0), f(b.width()), f(b.height()), f(sz), col));
            for x in xs {
                c.push_str(&format!("1 0 0 1 {} {} Tm {} Tj ", f(x), f(y), literal(text)));
            }
            c.push_str("ET Q\n");
        }
    }
    (c.into_bytes(), uses_font)
}

// ---------------------------------------------------------------------------
// Applying

/// The object changes that apply `areas` (new objects are numbered from
/// `next`).
pub fn redact_changes(doc: &Document, areas: &[Area], opts: &RedactOptions, changes: &mut HashMap<ObjRef, Object>, next: &mut u32) -> Result<()> {
    let mut removed_widgets: HashSet<ObjRef> = HashSet::new();
    let mut fonts = HashMap::new();
    let applied: HashSet<ObjRef> = areas.iter().filter_map(|a| a.annot).collect();
    for page in 0..doc.page_count() {
        let here: Vec<&Area> = areas.iter().filter(|a| a.page == page && !a.quads.is_empty()).collect();
        if here.is_empty() {
            continue;
        }
        let p = doc.page(page)?;
        let Some(pref) = p.node.id else { return Err(Error::Unsupported("redacting a page without an object number".into())) };
        let regions = Regions::new(here.iter().flat_map(|a| a.quads.iter().copied()).collect());
        let res = p.resources();
        let content = p.contents();
        let mut ctx = Ctx { doc, regions: regions.clone(), opts, changes: &mut *changes, next: &mut *next, fonts: std::mem::take(&mut fonts), seq: 0 };
        let (data, add, replaced, _) = filter_content(&mut ctx, &content, res.as_deref(), Matrix::IDENTITY, 0);
        let (ov, uses_font) = overlay(&here, opts.boxes);
        let mut add = add;
        if uses_font {
            let mut fd = Dict::new();
            fd.set(b"Type", Object::name(b"Font"));
            fd.set(b"Subtype", Object::name(b"Type1"));
            fd.set(b"BaseFont", Object::name(b"Helvetica"));
            fd.set(b"Encoding", Object::name(b"WinAnsiEncoding"));
            add.push((b"Font", b"RdHelv".to_vec(), Object::from(fd)));
        }
        let data_copy = data.clone();
        let mut body = b"q\n".to_vec();
        body.extend(data);
        body.extend_from_slice(b"\nQ\n");
        body.extend(ov);
        let cref = ctx.stream(Dict::new(), body);
        fonts = std::mem::take(&mut ctx.fonts);
        let mut pd = changes.get(&pref).and_then(|o| o.as_dict().cloned()).unwrap_or_else(|| (*p.node.dict).clone());
        pd.set(b"Contents", Object::Ref(cref));
        pd.set(b"Resources", Object::from(merge_res(doc, res.as_deref(), add, &replaced, &data_copy)));
        if let Some(mb) = p.node.media_box.clone() {
            if !pd.contains(b"MediaBox") {
                pd.set(b"MediaBox", mb);
            }
        }
        if let Some(cb) = p.node.crop_box.clone() {
            if !pd.contains(b"CropBox") {
                pd.set(b"CropBox", cb);
            }
        }
        if !pd.contains(b"Rotate") && p.node.rotate != 0 {
            pd.set(b"Rotate", Object::Int(p.node.rotate));
        }
        pd.remove(b"Thumb");
        // Annotations: the Redact ones go, and so does anything over an area.
        let annots = doc.dict_get(&pd, b"Annots");
        if let Some(arr) = annots.as_array() {
            let mut keep = Vec::new();
            let mut gone: HashSet<ObjRef> = HashSet::new();
            let entries: Vec<(Object, Dict)> = arr.iter().filter_map(|a| doc.resolve(a).as_dict().map(|d| (a.clone(), d.clone()))).collect();
            for (o, d) in &entries {
                let sub = d.get_name(b"Subtype").unwrap_or(b"");
                let over = d.get(b"Rect").and_then(|r| doc.rect(r)).is_some_and(|r| regions.touches(&r));
                let applied_mark = sub == b"Redact" && o.as_ref().is_some_and(|r| applied.contains(&r));
                if sub == b"Redact" && (!applied_mark || opts.keep_marks) {
                    keep.push((o.clone(), d.clone()));
                    continue;
                }
                if applied_mark || (sub != b"Popup" && over) {
                    if let Some(r) = o.as_ref() {
                        gone.insert(r);
                        if sub == b"Widget" {
                            removed_widgets.insert(r);
                        }
                    }
                    continue;
                }
                keep.push((o.clone(), d.clone()));
            }
            let keep: Vec<Object> = keep
                .into_iter()
                .filter(|(_, d)| !(d.get_name(b"Subtype") == Some(b"Popup") && d.get(b"Parent").and_then(|p| p.as_ref()).is_some_and(|p| gone.contains(&p))))
                .map(|(o, _)| o)
                .collect();
            if keep.is_empty() {
                pd.remove(b"Annots");
            } else {
                pd.set(b"Annots", Object::from(keep));
            }
        }
        changes.insert(pref, Object::from(pd));
    }
    if !removed_widgets.is_empty() {
        remove_fields(doc, &removed_widgets, changes);
    }
    Ok(())
}

/// Drops removed widgets (and fields left without widgets) from the form.
fn remove_fields(doc: &Document, gone: &HashSet<ObjRef>, changes: &mut HashMap<ObjRef, Object>) {
    let Some(root) = doc.trailer().get(b"Root").and_then(|o| o.as_ref()) else { return };
    let mut cat = changes.get(&root).and_then(|o| o.as_dict().cloned()).unwrap_or_else(|| (*doc.catalog()).clone());
    let (af_ref, mut af) = match cat.get(b"AcroForm") {
        Some(Object::Ref(r)) => (Some(*r), doc.get(*r).as_dict().cloned().unwrap_or_default()),
        Some(o) => (None, o.as_dict().cloned().unwrap_or_default()),
        None => return,
    };
    // Returns the kept kids of a field array.
    fn prune(doc: &Document, arr: &[Object], gone: &HashSet<ObjRef>, changes: &mut HashMap<ObjRef, Object>, depth: u32) -> Vec<Object> {
        let mut out = Vec::new();
        for o in arr {
            let r = o.as_ref();
            if r.is_some_and(|r| gone.contains(&r)) {
                continue;
            }
            let obj = doc.resolve(o);
            let Some(d) = obj.as_dict() else { continue };
            if depth < 32 {
                if let Some(kids) = doc.dict_get(d, b"Kids").as_array() {
                    let kept = prune(doc, kids, gone, changes, depth + 1);
                    if kept.is_empty() {
                        // A field whose widgets were all removed.
                        continue;
                    }
                    if kept.len() != kids.len() {
                        if let Some(r) = r {
                            let mut nd = d.clone();
                            nd.set(b"Kids", Object::from(kept));
                            changes.insert(r, Object::from(nd));
                        }
                    }
                }
            }
            out.push(o.clone());
        }
        out
    }
    let fields = doc.dict_get(&af, b"Fields");
    let kept = prune(doc, fields.as_array().unwrap_or(&[]), gone, changes, 0);
    af.set(b"Fields", Object::from(kept));
    if let Some(co) = doc.dict_get(&af, b"CO").as_array() {
        let co: Vec<Object> = co.iter().filter(|x| !x.as_ref().is_some_and(|r| gone.contains(&r))).cloned().collect();
        af.set(b"CO", Object::from(co));
    }
    match af_ref {
        Some(r) => {
            changes.insert(r, Object::from(af));
        }
        None => {
            cat.set(b"AcroForm", Object::from(af));
            changes.insert(root, Object::from(cat));
        }
    }
}

/// Applies `areas` and the document's Redact annotations; returns the
/// rewritten file.
pub fn redact(doc: &Document, areas: &[Area], opts: &RedactOptions) -> Result<Vec<u8>> {
    let mut all: Vec<Area> = redaction_areas(doc).into_iter().filter(|a| opts.only.as_ref().is_none_or(|names| a.name.as_ref().is_some_and(|n| names.contains(n)))).collect();
    all.extend(areas.iter().cloned());
    let mut changes = HashMap::new();
    let mut next = next_object_number(doc);
    redact_changes(doc, &all, opts, &mut changes, &mut next)?;
    let list: Vec<_> = changes.into_iter().collect();
    save_changes_info(doc, list, None, SaveMode::Rewrite(opts.write))
}

/// Adds Redact annotations for `areas` (to review before applying them);
/// an incremental update.
pub fn mark(doc: &Document, areas: &[Area], overlay_text: Option<&str>) -> Result<Vec<u8>> {
    let mut changes: HashMap<ObjRef, Object> = HashMap::new();
    let mut next = next_object_number(doc);
    for a in areas {
        if a.quads.is_empty() {
            continue;
        }
        let p = doc.page(a.page)?;
        let Some(pref) = p.node.id else { continue };
        let b = a.quads.iter().map(quad_bbox).reduce(|x, y| x.union(&y)).unwrap();
        let mut d = Dict::new();
        d.set(b"Type", Object::name(b"Annot"));
        d.set(b"Subtype", Object::name(b"Redact"));
        d.set(b"Rect", Object::from(vec![Object::Real(b.x0 as f64), Object::Real(b.y0 as f64), Object::Real(b.x1 as f64), Object::Real(b.y1 as f64)]));
        d.set(b"QuadPoints", Object::from(a.quads.iter().flatten().map(|&x| Object::Real((x as f64 * 1000.0).round() / 1000.0)).collect::<Vec<_>>()));
        d.set(b"C", Object::from(vec![Object::Int(1), Object::Int(0), Object::Int(0)]));
        d.set(b"IC", Object::from(vec![Object::Int(0), Object::Int(0), Object::Int(0)]));
        d.set(b"F", Object::Int(4));
        d.set(b"P", Object::Ref(pref));
        if let Some(t) = overlay_text {
            d.set(b"OverlayText", Object::string(t.as_bytes()));
            d.set(b"DA", Object::string(b"/Helv 0 Tf 1 g"));
        }
        // A red outline, as viewers show marked areas.
        let mut ap = String::from("1 0 0 RG 1 w ");
        for q in &a.quads {
            let p = quad_poly(q);
            ap.push_str(&format!("{} {} m {} {} l {} {} l {} {} l h S ", f(p[0].0), f(p[0].1), f(p[1].0), f(p[1].1), f(p[2].0), f(p[2].1), f(p[3].0), f(p[3].1)));
        }
        let mut sd = Dict::new();
        sd.set(b"Type", Object::name(b"XObject"));
        sd.set(b"Subtype", Object::name(b"Form"));
        sd.set(b"BBox", Object::from(vec![Object::Real(b.x0 as f64), Object::Real(b.y0 as f64), Object::Real(b.x1 as f64), Object::Real(b.y1 as f64)]));
        sd.set(b"Length", Object::Int(ap.len() as i64));
        let ap_ref = ObjRef::new(next, 0);
        next += 1;
        changes.insert(ap_ref, Object::Stream(Arc::new(Stream { dict: sd, raw: Bytes::from_vec(ap.into_bytes()), id: None })));
        let mut apd = Dict::new();
        apd.set(b"N", Object::Ref(ap_ref));
        d.set(b"AP", Object::from(apd));
        let ar = ObjRef::new(next, 0);
        next += 1;
        changes.insert(ar, Object::from(d));
        // Append to the page's /Annots (an indirect array is changed in place).
        let mut pd = changes.get(&pref).and_then(|o| o.as_dict().cloned()).unwrap_or_else(|| (*p.node.dict).clone());
        match pd.get(b"Annots").cloned() {
            Some(Object::Ref(r)) => {
                let mut arr = changes.get(&r).cloned().unwrap_or_else(|| doc.get(r)).as_array().map(|a| a.to_vec()).unwrap_or_default();
                arr.push(Object::Ref(ar));
                changes.insert(r, Object::from(arr));
            }
            other => {
                let mut arr = other.and_then(|o| o.as_array().map(|a| a.to_vec())).unwrap_or_default();
                arr.push(Object::Ref(ar));
                pd.set(b"Annots", Object::from(arr));
                changes.insert(pref, Object::from(pd));
            }
        }
    }
    let list: Vec<_> = changes.into_iter().collect();
    save_changes_info(doc, list, None, SaveMode::Incremental)
}

/// Applies a script's doc.applyRedactions() to a saved file.
pub fn apply_requested(bytes: Vec<u8>, keep_marks: bool, only: Option<Vec<String>>, write: WriteOptions) -> Result<Vec<u8>> {
    let doc = Document::from_bytes(bytes)?;
    let opts = RedactOptions { keep_marks, only, write, ..Default::default() };
    redact(&doc, &[], &opts)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn build(objs: &[Vec<u8>]) -> Vec<u8> {
        let mut out = b"%PDF-1.7\n".to_vec();
        let mut offs = Vec::new();
        for (i, o) in objs.iter().enumerate() {
            offs.push(out.len());
            out.extend_from_slice(format!("{} 0 obj\n", i + 1).as_bytes());
            out.extend_from_slice(o);
            out.extend_from_slice(b"\nendobj\n");
        }
        let x = out.len();
        out.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objs.len() + 1).as_bytes());
        for o in offs {
            out.extend_from_slice(format!("{o:010} 00000 n \n").as_bytes());
        }
        out.extend_from_slice(format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{x}\n%%EOF\n", objs.len() + 1).as_bytes());
        out
    }

    fn stream(dict: &str, data: &[u8]) -> Vec<u8> {
        let mut v = format!("<< {dict} /Length {} >>\nstream\n", data.len()).into_bytes();
        v.extend_from_slice(data);
        v.extend_from_slice(b"\nendstream");
        v
    }

    fn sample(extra_annots: &str, js: &str) -> Document {
        let img: Vec<u8> = (0..20 * 10).flat_map(|_| [200u8, 200, 200]).collect();
        let content = b"BT /F1 12 Tf 20 250 Td (Name: John SECRET Smith) Tj ET\n/Span << /ActualText (SECRET too) >> BDC BT /F1 12 Tf 20 220 Td (Hide SECRET) Tj ET EMC\nq 100 0 0 50 20 100 cm /Im1 Do Q\nq 1 0 0 1 150 50 cm /Fm1 Do Q\n";
        let objs = vec![
            format!("<< /Type /Catalog /Pages 2 0 R {js} >>").into_bytes(),
            b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
            format!("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 300] /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> /XObject << /Im1 6 0 R /Fm1 7 0 R >> >> {extra_annots} >>").into_bytes(),
            stream("", content),
            b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>".to_vec(),
            stream("/Type /XObject /Subtype /Image /Width 20 /Height 10 /ColorSpace /DeviceRGB /BitsPerComponent 8", &img),
            stream("/Type /XObject /Subtype /Form /BBox [0 0 100 20] /Resources << /Font << /F1 5 0 R >> >>", b"BT /F1 10 Tf 0 5 Td (In form SECRET) Tj ET"),
            b"<< /Type /Annot /Subtype /Redact /Rect [15 95 75 155] /NM (r1) >>".to_vec(),
        ];
        Document::from_bytes(build(&objs)).unwrap()
    }

    fn page_text(doc: &Document) -> String {
        crate::text::extract_text(&doc.page(0).unwrap())
    }

    /// The x of the first char of `word` (device space).
    fn x_of(doc: &Document, word: &str) -> f32 {
        let chars = crate::text::extract_chars(&doc.page(0).unwrap());
        let s: String = chars.iter().map(|c| c.text.as_str()).collect();
        let i = s.find(word).unwrap();
        chars[s[..i].chars().count()].x
    }

    #[test]
    fn removes_text_images_and_marked_content() {
        let doc = sample("/Annots [8 0 R]", "");
        let areas = search_areas(&doc, "secret", true);
        assert_eq!(areas.len(), 3);
        assert!(areas.iter().all(|a| a.quads.len() == 1));
        let before = x_of(&doc, "Smith");
        let out = redact(&doc, &areas, &RedactOptions { boxes: false, ..Default::default() }).unwrap();
        assert!(!out.windows(6).any(|w| w.eq_ignore_ascii_case(b"secret")));
        let d2 = Document::from_bytes(out).unwrap();
        let text = page_text(&d2);
        assert!(!text.to_lowercase().contains("secret"), "{text}");
        assert!(text.contains("John") && text.contains("Smith") && text.contains("In form"));
        // Nothing left in any stream either (ActualText included).
        for n in 1..d2.object_count() as u32 {
            let o = d2.get(ObjRef::new(n, 0));
            if let Some(s) = o.as_stream() {
                let data = d2.decode_stream(s).unwrap_or_default();
                assert!(!data.windows(6).any(|w| w.eq_ignore_ascii_case(b"secret")), "{}", String::from_utf8_lossy(&data));
            }
        }
        // The following text keeps its position.
        assert!((x_of(&d2, "Smith") - before).abs() < 0.01);
        // The Redact annotation is gone; the image's covered pixels are black.
        let p = d2.page(0).unwrap();
        assert!(p.annotations().is_empty());
        let res = p.resources().unwrap();
        let xo = d2.dict_get(&res, b"XObject");
        let xo = xo.as_dict().unwrap();
        assert!(!xo.contains(b"Im1") && !xo.contains(b"Fm1"));
        let (_, img) = xo.iter().find(|(k, _)| k.as_bytes().starts_with(b"RdImg")).unwrap();
        let s = d2.resolve(img);
        let data = d2.decode_stream(s.as_stream().unwrap()).unwrap();
        // Image pixels: x 20..120 -> 20 px, y 100..150 -> 10 rows; the area
        // covers x 15..75 (px 0..10) and all rows.
        assert_eq!(&data[0..3], &[0, 0, 0]);
        assert_eq!(&data[(5 * 20 + 15) * 3..(5 * 20 + 15) * 3 + 3], &[200, 200, 200]);
    }

    #[test]
    fn options_and_marks() {
        let doc = sample("/Annots [8 0 R]", "");
        // Keep text, remove images, keep the mark.
        let opts = RedactOptions { text: false, images: ImageMode::Remove, keep_marks: true, ..Default::default() };
        let d2 = Document::from_bytes(redact(&doc, &search_areas(&doc, "SECRET", false), &opts).unwrap()).unwrap();
        assert!(page_text(&d2).contains("SECRET"));
        let p = d2.page(0).unwrap();
        assert_eq!(p.annotations().len(), 1);
        let res = p.resources().unwrap();
        assert!(d2.dict_get(&res, b"XObject").as_dict().unwrap().iter().all(|(k, _)| !k.as_bytes().starts_with(b"RdImg")));
        // Marking, then applying the marks.
        let marked = Document::from_bytes(mark(&doc, &search_areas(&doc, "John", false), Some("X")).unwrap()).unwrap();
        assert_eq!(redaction_areas(&marked).len(), 2);
        let d3 = Document::from_bytes(redact(&marked, &[], &RedactOptions::default()).unwrap()).unwrap();
        let t = page_text(&d3);
        assert!(!t.contains("John") && t.contains("Smith"), "{t}");
    }

    #[test]
    fn script_requested_redaction() {
        let js = "/OpenAction << /S /JavaScript /JS (this.addAnnot\\({type: 'Redact', page: 0, rect: [15, 245, 200, 265]}\\); this.applyRedactions\\(\\);) >>";
        let doc = sample("", js);
        let (log, saved) = crate::pdf::javascript::run_document_scripts_save(&doc, SaveMode::Incremental);
        assert!(log.is_empty(), "{log:?}");
        let d2 = Document::from_bytes(saved.unwrap().unwrap()).unwrap();
        let t = page_text(&d2);
        assert!(!t.contains("John") && t.contains("Hide"), "{t}");
    }
}
