//! Form fields drawn into the pages.

use super::document::Document;
use super::edit::{matrix, Edit};
use super::forms::{self, Field};
use super::object::{Dict, ObjRef, Object};
use crate::geom::Matrix;
use std::collections::HashSet;

/// Draws the widgets of these fields into the pages as they look, and takes
/// the fields away. What is hidden goes without a trace.
pub fn fields(e: &mut Edit, which: &[Field]) {
    let doc = e.doc;
    let gone: HashSet<ObjRef> = which.iter().flat_map(|f| f.widgets.iter().copied().chain(f.id)).collect();
    if gone.is_empty() {
        return;
    }
    let mut catalog = e.catalog();
    let (form_at, mut form) = e.sub(&catalog, b"AcroForm");
    for i in 0..doc.page_count() {
        let Some((id, d)) = e.page(i) else { continue };
        let notes = e.resolve(d.get(b"Annots").unwrap_or(&Object::Null)).as_array().map(|a| a.to_vec()).unwrap_or_default();
        let (drawn, kept): (Vec<Object>, Vec<Object>) = notes.into_iter().partition(|o| o.as_ref().is_some_and(|r| gone.contains(&r)));
        if drawn.is_empty() {
            continue;
        }
        let mut d = d;
        if kept.is_empty() {
            d.remove(b"Annots");
        } else {
            d.set(b"Annots", Object::from(kept));
        }
        e.set(id, Object::from(d));
        for r in drawn.iter().filter_map(|o| o.as_ref()) {
            let widget = e.dict(r);
            let field = which.iter().find(|f| f.id == Some(r) || f.widgets.contains(&r));
            if let Some((ap, m)) = look(e, &widget, field, &form) {
                e.draw(i, false, &[(b"XObject", ap)], |n| format!("q {} cm /{} Do Q\n", matrix(&m), n[0]));
            }
            e.set(r, Object::Null);
        }
    }
    let list = e.resolve(form.get(b"Fields").unwrap_or(&Object::Null)).as_array().map(|a| a.to_vec()).unwrap_or_default();
    let left: Vec<Object> = list.iter().filter_map(|f| super::pages::field(doc, f, &gone, &mut e.changes, 0)).collect();
    if left.is_empty() {
        catalog.remove(b"AcroForm");
    } else {
        form.set(b"Fields", Object::from(left));
        e.put(&mut catalog, b"AcroForm", form_at, form);
    }
    let root = e.root();
    e.set(root, Object::from(catalog));
}

/// The appearance of a widget, and where it goes on the page.
fn look(e: &mut Edit, widget: &Dict, field: Option<&Field>, form: &Dict) -> Option<(Object, Matrix)> {
    // Hidden, or not to be seen.
    if widget.get_int(b"F").unwrap_or(0) & (2 | 32) != 0 {
        return None;
    }
    let rect = e.doc.rect(widget.get(b"Rect")?)?;
    let normal = e.resolve(widget.get(b"AP").unwrap_or(&Object::Null)).as_dict().and_then(|d| d.get(b"N").cloned());
    let found = normal.and_then(|n| match e.resolve(&n) {
        Object::Dict(states) => states.get(widget.get_name(b"AS")?).cloned(),
        _ => Some(n),
    });
    let ap = match found.filter(|o| e.stream_of(o).is_some()) {
        Some(o) => o,
        None => {
            let f = field.filter(|f| matches!(f.kind.as_str(), "Tx" | "Ch") && !f.value.is_empty())?;
            let own = f.id.map(|r| e.dict(r)).unwrap_or_default();
            forms::text_appearance(e.doc, widget, &own, form, &f.value)?
        }
    };
    let s = e.stream_of(&ap)?;
    let ap = if ap.as_ref().is_some() { ap } else { Object::Ref(e.add_nested(ap)) };
    let bbox = s.dict.get(b"BBox").and_then(|b| e.doc.rect(b)).unwrap_or(rect);
    let own = e.doc.dict_get(&s.dict, b"Matrix").to_f32_array::<6>().map(Matrix::from_array).unwrap_or_default();
    let t = own.transform_rect(&bbox);
    if t.width() <= 0.0 || t.height() <= 0.0 {
        return None;
    }
    let (sx, sy) = (rect.width() / t.width(), rect.height() / t.height());
    Some((ap, Matrix::new(sx, 0.0, 0.0, sy, rect.x0 - t.x0 * sx, rect.y0 - t.y0 * sy)))
}

/// Whether the document is signed: a field for a signature has one.
pub fn is_signed(doc: &Document) -> bool {
    !signatures(doc).is_empty()
}

fn signatures(doc: &Document) -> Vec<Field> {
    forms::fields(doc).into_iter().filter(|f| f.kind == "Sig" && f.id.is_some_and(|r| doc.get(r).as_dict().is_some_and(|d| !doc.dict_get(d, b"V").is_null()))).collect()
}

/// Takes the signatures away, which stay on the pages as they look.
pub fn unsign(e: &mut Edit) {
    let signed = signatures(e.doc);
    fields(e, &signed);
    let mut catalog = e.catalog();
    catalog.remove(b"Perms");
    catalog.remove(b"DSS");
    if catalog.contains(b"AcroForm") {
        let (r, mut form) = e.sub(&catalog, b"AcroForm");
        form.remove(b"SigFlags");
        e.put(&mut catalog, b"AcroForm", r, form);
    }
    let root = e.root();
    e.set(root, Object::from(catalog));
}
