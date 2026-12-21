//! Files attached to documents.

use super::document::Document;
use super::edit::Edit;
use super::object::{Dict, Object};
use crate::font::encodings::decode_pdf_text_string;
use std::collections::HashSet;

/// A file in a document.
#[derive(Clone, Debug)]
pub struct Attached {
    /// The name that the document lists it under.
    pub name: String,
    pub desc: String,
    /// Its media type, when told.
    pub mime: String,
    /// What it is to the document (`Source`, `Data`, `Alternative`,
    /// `Supplement`), when told.
    pub relationship: String,
    /// The file specification as the list has it.
    pub spec: Object,
}

pub(super) fn text(o: &Object) -> String {
    o.as_string().map(decode_pdf_text_string).unwrap_or_default()
}

/// The files that the document lists, in its order.
pub fn list(doc: &Document) -> Vec<Attached> {
    let mut out = Vec::new();
    let names = doc.dict_get(&doc.catalog(), b"Names");
    if let Some(d) = names.as_dict() {
        if let Some(o) = d.get(b"EmbeddedFiles") {
            walk(doc, o, &mut out, &mut HashSet::new(), 0);
        }
    }
    out
}

fn walk(doc: &Document, node: &Object, out: &mut Vec<Attached>, seen: &mut HashSet<u32>, depth: u32) {
    if depth > 32 || node.as_ref().is_some_and(|r| !seen.insert(r.num)) {
        return;
    }
    let node = doc.resolve(node);
    let Some(d) = node.as_dict() else { return };
    for p in doc.dict_get(d, b"Names").as_array().into_iter().flat_map(|a| a.chunks_exact(2)) {
        let spec = doc.resolve(&p[1]);
        let Some(s) = spec.as_dict() else { continue };
        let mime = stream(doc, &spec).and_then(|s| s.as_stream().and_then(|s| s.dict.get_name(b"Subtype").map(|n| String::from_utf8_lossy(n).into_owned()))).unwrap_or_default();
        out.push(Attached {
            name: text(&doc.resolve(&p[0])),
            desc: text(&doc.dict_get(s, b"Desc")),
            mime,
            relationship: doc.dict_get(s, b"AFRelationship").as_name().map(|n| String::from_utf8_lossy(n).into_owned()).unwrap_or_default(),
            spec: p[1].clone(),
        });
    }
    for k in doc.dict_get(d, b"Kids").as_array().into_iter().flatten() {
        walk(doc, k, out, seen, depth + 1);
    }
}

/// The stream with the data of a file.
pub fn stream(doc: &Document, spec: &Object) -> Option<Object> {
    let spec = doc.resolve(spec);
    let ef = doc.dict_get(spec.as_dict()?, b"EF");
    let ef = ef.as_dict()?;
    [&b"UF"[..], b"F"].iter().map(|k| doc.dict_get(ef, k)).find(|o| o.as_stream().is_some())
}

/// What is in a file.
pub fn data(doc: &Document, spec: &Object) -> Option<Vec<u8>> {
    doc.decode_stream(stream(doc, spec)?.as_stream()?).ok()
}

/// The name, or one like it that is not taken: `a.txt`, `a-1.txt`.
pub fn unused(name: &str, taken: impl Fn(&str) -> bool) -> String {
    if !taken(name) {
        return name.to_string();
    }
    let (stem, end) = name.rfind('.').filter(|i| *i > 0).map_or((name, ""), |i| name.split_at(i));
    (1..).map(|i| format!("{stem}-{i}{end}")).find(|n| !taken(n)).unwrap_or_default()
}

/// Makes these the files that the document lists.
pub fn store(e: &mut Edit, catalog: &mut Dict, mut all: Vec<(String, Object)>) {
    // In the order that the tree has to have: that of the names as written.
    let key = |n: &str| super::acrobat::pdf_text(n).as_string().map(|s| s.to_vec()).unwrap_or_default();
    all.sort_by_key(|a| key(&a.0));
    let (r, mut names) = e.sub(catalog, b"Names");
    if all.is_empty() {
        names.remove(b"EmbeddedFiles");
    } else {
        let mut tree = Dict::new();
        tree.set(b"Names", Object::from(all.into_iter().flat_map(|(n, s)| [super::acrobat::pdf_text(&n), s]).collect::<Vec<_>>()));
        let tree = e.add(Object::from(tree));
        names.set(b"EmbeddedFiles", Object::Ref(tree));
    }
    if names.is_empty() && r.is_none() {
        catalog.remove(b"Names");
    } else {
        e.put(catalog, b"Names", r, names);
    }
}
