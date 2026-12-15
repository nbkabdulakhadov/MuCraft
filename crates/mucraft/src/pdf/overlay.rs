//! Puts the pages of one document over (or under) those of another, as
//! letterheads and watermarks are.

use super::copy::{self, Changes, Output};
use super::document::Document;
use super::object::{Bytes, Dict, ObjRef, Object, Stream};
use super::page::Page;
use super::writer::WriteOptions;
use crate::error::Result;
use crate::geom::{Matrix, Rect};
use std::collections::HashMap;
use std::fmt::Write;
use std::sync::Arc;

/// Objects that come from another document, under new numbers.
struct Guests<'a> {
    from: &'a Document,
    map: HashMap<u32, u32>,
    next: u32,
    out: Changes,
}

impl Guests<'_> {
    fn add(&mut self, o: Object) -> Object {
        let n = self.next;
        self.next += 1;
        self.out.insert(n, o);
        Object::Ref(ObjRef::new(n, 0))
    }

    /// An object with all that it leads to.
    fn take(&mut self, o: &Object, depth: u32) -> Object {
        if depth > 200 {
            return Object::Null;
        }
        match o {
            Object::Ref(r) => {
                if let Some(n) = self.map.get(&r.num) {
                    return Object::Ref(ObjRef::new(*n, 0));
                }
                let inner = self.from.get(*r);
                // Pages would bring the whole document along.
                if inner.is_null() || inner.as_dict().is_some_and(|d| d.is_type(b"Page") || d.is_type(b"Pages")) {
                    return Object::Null;
                }
                let n = self.next;
                self.next += 1;
                self.map.insert(r.num, n);
                let made = self.take(&inner, depth + 1);
                self.out.insert(n, made);
                Object::Ref(ObjRef::new(n, 0))
            }
            Object::Array(a) => Object::Array(Arc::new(a.iter().map(|x| self.take(x, depth + 1)).collect())),
            Object::Dict(d) => Object::Dict(Arc::new(self.dict(d, depth))),
            Object::Stream(s) => {
                let mut d = s.dict.clone();
                d.remove(b"Length");
                let dict = self.dict(&d, depth);
                Object::Stream(Arc::new(Stream { dict, raw: Bytes::from_vec(self.from.stream_raw_decrypted(s)), id: None }))
            }
            _ => o.clone(),
        }
    }

    fn dict(&mut self, d: &Dict, depth: u32) -> Dict {
        let mut out = Dict::with_capacity(d.len());
        for (k, v) in d.iter() {
            out.insert(k.clone(), self.take(v, depth + 1));
        }
        out
    }

    /// A page as a form that can be drawn anywhere.
    fn form(&mut self, p: &Page) -> Object {
        let mut d = Dict::new();
        d.set(b"Type", Object::name(b"XObject"));
        d.set(b"Subtype", Object::name(b"Form"));
        let b = p.crop_box();
        d.set(b"BBox", Object::from([b.x0, b.y0, b.x1, b.y1].map(|v| Object::Real(v as f64)).to_vec()));
        if let Some(r) = p.resources() {
            let r = self.dict(&r, 0);
            d.set(b"Resources", Object::from(r));
        }
        if let Some(g) = p.dict().get(b"Group") {
            let g = self.take(g, 0);
            d.set(b"Group", g);
        }
        let data = p.contents();
        let z = crate::filter::flate_encode(&data, 6);
        let raw = if z.len() < data.len() {
            d.set(b"Filter", Object::name(b"FlateDecode"));
            z
        } else {
            data
        };
        self.add(Object::Stream(Arc::new(Stream { dict: d, raw: Bytes::from_vec(raw), id: None })))
    }
}

fn text(s: &str) -> Object {
    Object::Stream(Arc::new(Stream { dict: Dict::new(), raw: Bytes::from_vec(s.as_bytes().to_vec()), id: None }))
}

/// Puts the pages of `stamp` over those of `doc` (all, or the given ones):
/// each on the one with its number, the last one on all that follow. They
/// are fitted to the pages, in the middle.
pub fn overlay(doc: &Document, stamp: &Document, pages: Option<&[usize]>, under: bool, opts: WriteOptions) -> Result<Output> {
    let count = stamp.page_count();
    let base = doc.object_count() as u32;
    let mut g = Guests { from: stamp, map: HashMap::new(), next: base, out: Changes::new() };
    let mut forms: HashMap<usize, (Object, Rect, Matrix)> = HashMap::new();
    // Most pages are alike, so are the pieces put around them.
    let mut pieces: HashMap<String, Object> = HashMap::new();
    let all: Vec<usize> = pages.map_or_else(|| (0..doc.page_count()).collect(), |p| p.to_vec());
    let mut changed = Changes::new();
    for p in all {
        let (Ok(page), Ok(node)) = (doc.page(p), doc.page_node(p)) else { continue };
        let Some(id) = node.id else { continue };
        let which = p.min(count.max(1) - 1);
        if let std::collections::hash_map::Entry::Vacant(e) = forms.entry(which) {
            let s = stamp.page(which)?;
            e.insert((g.form(&s), s.bounds(), s.base_transform()));
        }
        let (form, size, shown) = forms[&which].clone();
        // Both as they are shown, turned and cut, with the stamp fitted in.
        let room = page.bounds();
        let k = (room.width() / size.width().max(0.01)).min(room.height() / size.height().max(0.01));
        let fit = Matrix::new(k, 0.0, 0.0, k, room.x0 + (room.width() - k * size.width()) / 2.0 - k * size.x0, room.y0 + (room.height() - k * size.height()) / 2.0 - k * size.y0);
        let Some(back) = page.base_transform().invert() else { continue };
        let m = shown.concat(&fit).concat(&back);
        let res = page.resources();
        let things = res.as_deref().map(|r| doc.dict_get(r, b"XObject")).unwrap_or(Object::Null);
        let mut things = things.as_dict().cloned().unwrap_or_default();
        let name = (0..).map(|i| format!("Over{i}")).find(|n| !things.contains(n.as_bytes())).unwrap_or_default();
        things.set(name.as_bytes(), form);
        let mut res = res.map(|r| (*r).clone()).unwrap_or_default();
        res.set(b"XObject", Object::from(things));
        let mut draw = String::from("q ");
        for v in [m.a, m.b, m.c, m.d, m.e, m.f] {
            // Without the noise of the arithmetic.
            let v = (v as f64 * 1e5).round() / 1e5;
            let _ = write!(draw, "{} ", if v == 0.0 { 0.0 } else { v });
        }
        let _ = write!(draw, "cm /{name} Do Q\n");
        let mut piece = |t: String| pieces.entry(t).or_insert_with_key(|t| g.add(text(t))).clone();
        // What the page leaves of its state does not reach the stamp.
        let around = if under { [piece(draw + "q\n"), piece("\nQ\n".into())] } else { [piece("q\n".into()), piece(format!("\nQ\n{draw}"))] };
        let mut d = (*node.dict).clone();
        let mut contents = vec![around[0].clone()];
        match d.get(b"Contents") {
            Some(Object::Array(a)) => contents.extend(a.iter().cloned()),
            Some(Object::Ref(r)) => match doc.get(*r) {
                Object::Array(a) => contents.extend(a.iter().cloned()),
                Object::Null => {}
                _ => contents.push(Object::Ref(*r)),
            },
            _ => {}
        }
        contents.push(around[1].clone());
        d.set(b"Contents", Object::from(contents));
        d.set(b"Resources", Object::from(res));
        changed.insert(id.num, Object::from(d));
    }
    changed.extend(g.out);
    Ok(copy::edited(doc, &changed, opts))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::render::{render_page, RenderOptions};

    fn page(content: &str, size: &str, more: &str) -> Document {
        let objs = [
            "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
            "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".into(),
            format!("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 {size}] /Contents 4 0 R {more} >>"),
            format!("<< /Length {} >>\nstream\n{content}\nendstream", content.len()),
        ];
        let mut out = String::from("%PDF-1.7\n");
        let mut at = Vec::new();
        for (i, o) in objs.iter().enumerate() {
            at.push(out.len());
            let _ = write!(out, "{} 0 obj\n{o}\nendobj\n", i + 1);
        }
        let x = out.len();
        out.push_str("xref\n0 5\n0000000000 65535 f \n");
        at.iter().for_each(|a| drop(write!(out, "{a:010} 00000 n \n")));
        let _ = write!(out, "trailer\n<< /Size 5 /Root 1 0 R >>\nstartxref\n{x}\n%%EOF\n");
        Document::from_bytes(out.into_bytes()).unwrap()
    }

    fn look(d: &Document, x: usize, y: usize) -> [u8; 3] {
        let p = render_page(&d.page(0).unwrap(), &RenderOptions::default()).unwrap();
        let at = (y * p.w as usize + x) * p.n as usize;
        [p.data[at], p.data[at + 1], p.data[at + 2]]
    }

    /// The stamp is upright on a turned page, over or under what is there.
    #[test]
    fn stamps() {
        let base = page("0 1 0 rg 0 0 100 200 re f 2 0 0 2 0 0 cm", "100 200", "/Rotate 90");
        let stamp = page("1 0 0 rg 0 0 50 50 re f", "100 100", "");
        let d = overlay(&base, &stamp, None, false, WriteOptions::default()).unwrap();
        let d = Document::from_bytes(d.into_vec()).unwrap();
        // Shown 200 wide and 100 high: the stamp is in the middle 100, its
        // square at the bottom left.
        assert_eq!((look(&d, 70, 80), look(&d, 130, 80), look(&d, 70, 20), look(&d, 30, 80)), ([255, 0, 0], [0, 255, 0], [0, 255, 0], [0, 255, 0]));
        let d = overlay(&base, &stamp, None, true, WriteOptions::default()).unwrap();
        assert_eq!(look(&Document::from_bytes(d.into_vec()).unwrap(), 70, 80), [0, 255, 0]);
    }
}
