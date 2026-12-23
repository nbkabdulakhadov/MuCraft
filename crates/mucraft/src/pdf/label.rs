//! Lines of text, images and other small documents as forms: to be drawn on
//! pages, in fields and in annotations.

use super::document::Document;
use super::edit::number;
use super::object::{Dict, ObjRef, Object, Stream};
use super::page::Page;
use super::pages::numbers;
use super::writer::{PdfWriter, WriteOptions};
use crate::formats::{AnyDocument, Flow};
use crate::geom::Matrix;
use crate::raster::path::Path;
use crate::raster::pixmap::BlendMode;
use crate::raster::stroke::StrokeState;
use crate::render::device::{Device, PaintState, TextRun};
use crate::render::image::Image;
use crate::render::shading::Shading;
use crate::util::codepage;
use std::sync::Arc;

/// A page as it is seen: from its own space to points from the lower left.
pub fn shown(p: &Page) -> Matrix {
    p.base_transform().concat(&Matrix::new(1.0, 0.0, 0.0, -1.0, 0.0, p.size().1))
}

pub const STANDARD: [&str; 14] = [
    "Helvetica", "Helvetica-Bold", "Helvetica-Oblique", "Helvetica-BoldOblique", "Times-Roman", "Times-Bold", "Times-Italic", "Times-BoldItalic", "Courier", "Courier-Bold", "Courier-Oblique",
    "Courier-BoldOblique", "Symbol", "ZapfDingbats",
];

/// A line of text on a page of its own.
pub struct Line {
    pub page: Page,
    /// From the space of the page to one where the line starts at the origin
    /// and stands on it.
    pub to: Matrix,
    pub width: f32,
    /// How far its letters go below and above.
    pub low: f32,
    pub high: f32,
}

/// Lines of text: in a standard font without the font in the file, where
/// that has all the letters, or in installed fonts.
pub fn lines(texts: &[String], font: &str, size: f32, color: [u8; 3]) -> Result<(Document, Vec<Line>), String> {
    let bytes: Option<Vec<Vec<u8>>> = STANDARD.contains(&font).then(|| texts.iter().map(|s| s.chars().map(western).collect()).collect()).flatten();
    // The first glyph of an installed font is for what it does not have; in
    // standard fonts it can be a letter.
    let (doc, installed) = match bytes {
        Some(b) => (plain(&b, font, size, color), false),
        None => (shaped(texts, font, size, color)?, true),
    };
    let mut out = Vec::new();
    for i in 0..texts.len() {
        let page = doc.page(i).map_err(|e| e.to_string())?;
        let mut ink = Ink::default();
        crate::render::run_page(&page, &mut ink, shown(&page), false);
        if let Some(c) = ink.missing.filter(|_| installed) {
            return Err(format!("no installed font has the character \"{c}\""));
        }
        let to = shown(&page).concat(&Matrix::translate(-ink.from, -ink.line));
        out.push(Line { page, to, width: ink.to - ink.from, low: ink.low, high: ink.high });
    }
    Ok((doc, out))
}

/// A file of any kind as a PDF document.
pub fn document(data: Arc<[u8]>, name: &str) -> Result<Document, String> {
    let ext = name.rsplit('.').next().unwrap_or("").to_ascii_lowercase();
    let doc = AnyDocument::from_shared_in(data, &ext, None, &Flow::default()).map_err(|e| format!("{name}: {e}"))?;
    match doc {
        AnyDocument::Pdf(d) => Ok(d),
        d => made(&d),
    }
}

/// A page as a form that has all it needs in it: streams within streams,
/// which get numbers when they are written.
pub fn nested(page: &Page) -> Object {
    fn take(doc: &Document, o: &Object, depth: u32) -> Object {
        if depth > 40 {
            return Object::Null;
        }
        let dict = |d: &Dict| {
            let mut out = Dict::with_capacity(d.len());
            d.iter().for_each(|(k, v)| out.insert(k.clone(), take(doc, v, depth + 1)));
            out
        };
        match doc.resolve(o) {
            Object::Array(a) => Object::from(a.iter().map(|o| take(doc, o, depth + 1)).collect::<Vec<_>>()),
            Object::Dict(d) if d.is_type(b"Page") => Object::Null,
            Object::Dict(d) => Object::from(dict(&d)),
            Object::Stream(s) => Object::Stream(Arc::new(Stream { dict: dict(&s.dict), raw: super::object::Bytes::from_vec(doc.stream_raw_decrypted(&s)), id: None })),
            o => o,
        }
    }
    let mut d = Dict::new();
    d.set(b"Type", Object::name(b"XObject"));
    d.set(b"Subtype", Object::name(b"Form"));
    let b = page.crop_box();
    d.set(b"BBox", numbers(&[b.x0, b.y0, b.x1, b.y1]));
    if let Some(r) = page.resources() {
        d.set(b"Resources", take(&page.doc, &Object::Dict(r), 0));
    }
    super::edit::packed(d, page.contents())
}

/// A form of some size that draws another one in it, turned as the page is
/// so that it is seen upright.
pub fn framed(inner: Object, to: &Matrix, w: f32, h: f32, upright: &Matrix) -> Object {
    let mut things = Dict::new();
    things.set(b"In", inner);
    let mut res = Dict::new();
    res.set(b"XObject", Object::from(things));
    let mut d = Dict::new();
    d.set(b"Type", Object::name(b"XObject"));
    d.set(b"Subtype", Object::name(b"Form"));
    d.set(b"BBox", numbers(&[0.0, 0.0, w, h]));
    if (upright.a, upright.b, upright.c, upright.d) != (1.0, 0.0, 0.0, 1.0) {
        d.set(b"Matrix", numbers(&[upright.a, upright.b, upright.c, upright.d, 0.0, 0.0]));
    }
    d.set(b"Resources", Object::from(res));
    super::edit::packed(d, format!("q {} cm /In Do Q", super::edit::matrix(to)).into_bytes())
}

/// The byte of a character in the encoding of western text.
pub fn western(c: char) -> Option<u8> {
    match c as u32 {
        v @ (0x20..=0x7E | 0xA0..=0xFF) => Some(v as u8),
        _ => (0x80..=0x9F).find(|b| codepage::char_of(1252, *b) == c && c as u32 > 0xFF),
    }
}

/// A page for each text, in a font that is not in the file.
fn plain(texts: &[Vec<u8>], font: &str, size: f32, color: [u8; 3]) -> Document {
    let mut w = PdfWriter::new(Vec::new(), WriteOptions::default());
    let mut f = Dict::new();
    for (k, v) in [(&b"Type"[..], "Font"), (b"Subtype", "Type1"), (b"BaseFont", font)] {
        f.set(k, Object::name(v.as_bytes()));
    }
    if !matches!(font, "Symbol" | "ZapfDingbats") {
        f.set(b"Encoding", Object::name(b"WinAnsiEncoding"));
    }
    let f = w.add(Object::from(f));
    let dict = |k: &[u8], v: Object| {
        let mut d = Dict::new();
        d.set(k, v);
        Object::from(d)
    };
    let resources = w.add(dict(b"Font", dict(b"F", f)));
    let tree = w.alloc();
    let tree_ref = Object::Ref(ObjRef::new(tree, 0));
    let paint = if color == [0; 3] { String::new() } else { color.map(|v| number((v as f32 / 255.0 * 1000.0).round() / 1000.0)).join(" ") + " rg " };
    let kids: Vec<Object> = texts
        .iter()
        .map(|t| {
            let mut c = format!("{paint}BT /F {} Tf ", number(size)).into_bytes();
            super::writer::write_obj(&mut c, &Object::string(t));
            c.extend(b" Tj ET");
            let c = w.add(super::edit::packed(Dict::new(), c));
            let mut d = Dict::new();
            d.set(b"Type", Object::name(b"Page"));
            d.set(b"Parent", tree_ref.clone());
            // Room for the widest letters.
            d.set(b"MediaBox", numbers(&[-size, -size, (t.len() as f32 + 1.0) * size * 1.2, 2.0 * size].map(f32::round)));
            d.set(b"Resources", resources.clone());
            d.set(b"Contents", c);
            w.add(Object::from(d))
        })
        .collect();
    let mut t = Dict::new();
    t.set(b"Type", Object::name(b"Pages"));
    t.set(b"Count", Object::Int(kids.len() as i64));
    t.set(b"Kids", Object::from(kids));
    w.set(tree, Object::from(t));
    let mut c = Dict::new();
    c.set(b"Type", Object::name(b"Catalog"));
    c.set(b"Pages", tree_ref);
    let root = w.add(Object::from(c));
    Document::from_bytes(w.write(root, None)).expect("a file of our own")
}

/// The same in installed fonts, with letters that join and change places.
fn shaped(texts: &[String], font: &str, size: f32, color: [u8; 3]) -> Result<Document, String> {
    let (family, style) = font.split_once('-').filter(|_| STANDARD.contains(&font)).unwrap_or((font, ""));
    let family = match family {
        "Helvetica" => "Helvetica, Arial, sans-serif".to_string(),
        "Times" => "Times, 'Times New Roman', serif".into(),
        "Courier" => "Courier, 'Courier New', monospace".into(),
        f => format!("'{}', sans-serif", f.replace(['\'', '\\', '<', '&', ';', '}'], "")),
    };
    let weight = if style.contains("Bold") { "bold" } else { "normal" };
    let slant = if style.contains("Oblique") || style.contains("Italic") { "italic" } else { "normal" };
    let longest = texts.iter().map(|t| t.chars().count()).max().unwrap_or(0) as f32;
    let [r, g, b] = color;
    let mut html = format!(
        "<!doctype html><meta charset=utf-8><style>* {{ margin: 0 }} p {{ font: {slant} {weight} {size}pt/2 {family}; color: rgb({r},{g},{b}); white-space: pre; padding-left: {size}pt }} p + p {{ break-before: page }}</style>"
    );
    texts.iter().for_each(|t| html += &format!("<p>{}</p>", crate::text::page::escaped(t)));
    let flow = Flow { size: Some((((longest + 2.0) * size * 1.5).min(14_400.0), 3.0 * size)), margin: [Some(0.0); 4], ..Flow::default() };
    let doc = AnyDocument::from_shared_in(html.into_bytes().into(), "html", None, &flow).map_err(|e| e.to_string())?;
    if doc.page_count() != texts.len() {
        return Err("the text is too long".into());
    }
    made(&doc)
}

/// A document of any kind as PDF.
pub fn made(doc: &AnyDocument) -> Result<Document, String> {
    let mut out = Vec::new();
    crate::output::write_pdf(doc, &(0..doc.page_count()).collect::<Vec<_>>(), &mut out).and_then(|_| Document::from_bytes(out)).map_err(|e| e.to_string())
}

/// Where a line of text is: from where to where it runs, its base line, and
/// how far its letters go below and above that.
#[derive(Default)]
struct Ink {
    from: f32,
    to: f32,
    line: f32,
    low: f32,
    high: f32,
    some: bool,
    missing: Option<String>,
}

impl Device for Ink {
    fn fill_text(&mut self, run: &TextRun, _: &PaintState) {
        for g in &run.glyphs {
            let ((x, y), (x1, _)) = (g.trm.transform_xy(0.0, 0.0), g.trm.transform_xy(g.adv, 0.0));
            if !self.some {
                (self.from, self.to, self.line, self.low, self.high, self.some) = (x, x1, y, f32::MAX, f32::MIN, true);
            }
            (self.from, self.to) = (self.from.min(x), self.to.max(x1));
            let said = run.font.unicode(g.code, g.len as usize);
            if g.gid == 0 && said.as_ref().is_some_and(|s| !s.trim().is_empty()) {
                self.missing = said.map(|s| s.to_string());
            }
            if let Some(b) = run.font.outline(g.gid).map(|p| p.transformed_bounds(&g.trm)).filter(|b| b.height() > 0.0) {
                (self.low, self.high) = (self.low.min(b.y0 - self.line), self.high.max(b.y1 - self.line));
            } else if self.low > self.high {
                // Without an outline, as high as capitals usually are.
                (self.low, self.high) = (0.0, 0.72 * g.trm.d.abs());
            }
        }
    }
    fn fill_path(&mut self, _: &Path, _: bool, _: &Matrix, _: &PaintState) {}
    fn stroke_path(&mut self, _: &Path, _: &StrokeState, _: &Matrix, _: &PaintState) {}
    fn clip_path(&mut self, _: &Path, _: bool, _: &Matrix) {}
    fn clip_stroke_path(&mut self, _: &Path, _: &StrokeState, _: &Matrix) {}
    fn stroke_text(&mut self, _: &TextRun, _: &StrokeState, _: &Matrix, _: &PaintState) {}
    fn clip_text(&mut self, _: &[TextRun]) {}
    fn fill_image(&mut self, _: &Image, _: &Matrix, _: f32, _: BlendMode) {}
    fn fill_image_mask(&mut self, _: &Image, _: &Matrix, _: &PaintState) {}
    fn clip_image_mask(&mut self, _: &Image, _: &Matrix) {}
    fn fill_shade(&mut self, _: &Shading, _: &Matrix, _: f32, _: BlendMode) {}
    fn pop_clip(&mut self) {}
}
