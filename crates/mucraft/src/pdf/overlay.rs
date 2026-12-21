//! Puts the pages of one document over (or under) those of another, as
//! letterheads and watermarks are.

use super::copy::Output;
use super::document::Document;
use super::edit::{matrix, Edit, Guest};
use super::object::{ObjRef, Object};
use super::writer::WriteOptions;
use crate::error::Result;
use crate::geom::{Matrix, Rect};
use std::collections::HashMap;

/// Puts the pages of `stamp` over those of `doc` (all, or the given ones):
/// each on the one with its number, the last one on all that follow. They
/// are fitted to the pages, in the middle.
pub fn overlay(doc: &Document, stamp: &Document, pages: Option<&[usize]>, under: bool, opts: WriteOptions) -> Result<Output> {
    let mut e = Edit::new(doc);
    let mut g = Guest::new(stamp);
    let mut forms: HashMap<usize, (ObjRef, Rect, Matrix)> = HashMap::new();
    let all: Vec<usize> = pages.map_or_else(|| (0..doc.page_count()).collect(), |p| p.to_vec());
    for p in all {
        let Ok(page) = doc.page(p) else { continue };
        let which = p.min(stamp.page_count().max(1) - 1);
        if let std::collections::hash_map::Entry::Vacant(v) = forms.entry(which) {
            let s = stamp.page(which)?;
            v.insert((g.form(&mut e, &s), s.bounds(), s.base_transform()));
        }
        let (form, size, shown) = forms[&which];
        // Both as they are shown, turned and cut, with the stamp fitted in.
        let room = page.bounds();
        let k = (room.width() / size.width().max(0.01)).min(room.height() / size.height().max(0.01));
        let fit = Matrix::new(k, 0.0, 0.0, k, room.x0 + (room.width() - k * size.width()) / 2.0 - k * size.x0, room.y0 + (room.height() - k * size.height()) / 2.0 - k * size.y0);
        let Some(back) = page.base_transform().invert() else { continue };
        let m = matrix(&shown.concat(&fit).concat(&back));
        e.draw(p, under, &[(b"XObject", Object::Ref(form))], |n| format!("q {m} cm /{} Do Q\n", n[0]));
    }
    e.rewrite(opts)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::render::{render_page, RenderOptions};
    use std::fmt::Write;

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
        at.iter().for_each(|a| out += &format!("{a:010} 00000 n \n"));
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
