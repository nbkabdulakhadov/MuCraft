//! The objects of a file as text.

use super::document::Document;
use super::object::{Dict, ObjRef, Object};
use super::writer::write_obj;
use super::xref::XrefEntry;
use std::collections::HashSet;
use std::fmt::Write;

/// An object, with dictionaries and long arrays over several lines.
pub fn pretty(o: &Object) -> String {
    let mut s = String::new();
    put(&mut s, o, 0);
    s
}

fn short(o: &Object) -> String {
    let mut v = Vec::new();
    write_obj(&mut v, o);
    String::from_utf8_lossy(&v).into_owned()
}

fn put(s: &mut String, o: &Object, depth: usize) {
    let dict = |s: &mut String, d: &Dict| {
        s.push_str("<<\n");
        for (k, v) in d.iter() {
            let _ = write!(s, "{:1$}{2} ", "", depth * 2 + 2, short(&Object::Name(k.clone())));
            put(s, v, depth + 1);
            s.push('\n');
        }
        let _ = write!(s, "{:1$}>>", "", depth * 2);
    };
    match o {
        Object::Dict(d) if d.is_empty() => s.push_str("<< >>"),
        Object::Dict(d) if depth < 32 => dict(s, d),
        Object::Stream(x) => dict(s, &x.dict),
        Object::Array(a) if depth < 32 && (a.len() > 12 || a.iter().any(|x| matches!(x, Object::Dict(_) | Object::Array(_)))) => {
            s.push_str("[\n");
            let simple = !a.iter().any(|x| matches!(x, Object::Dict(_) | Object::Array(_)));
            for row in a.chunks(if simple { 12 } else { 1 }) {
                let _ = write!(s, "{:1$}", "", depth * 2 + 2);
                for (i, x) in row.iter().enumerate() {
                    if i > 0 {
                        s.push(' ');
                    }
                    put(s, x, depth + 1);
                }
                s.push('\n');
            }
            let _ = write!(s, "{:1$}]", "", depth * 2);
        }
        o => s.push_str(&short(o)),
    }
}

/// What a path leads to: `trailer`, a number of an object, or `pages/N`,
/// then names and places in arrays (from 1) after slashes:
/// `trailer/Info/Title`, `12/Kids/1`, `pages/3/Resources`. A name at the
/// start is one of the trailer's, or else of the catalog's.
pub fn find(doc: &Document, path: &str) -> Option<Object> {
    let mut parts = path.split('/').filter(|p| !p.is_empty());
    let first = parts.next()?;
    let mut o = match first {
        "trailer" => Object::from(doc.trailer().clone()),
        "pages" => {
            let n = parts.next()?.parse::<usize>().ok()?.checked_sub(1)?;
            let node = doc.page_node(n).ok()?;
            node.id.map_or_else(|| Object::Dict(node.dict.clone()), Object::Ref)
        }
        n if n.bytes().all(|c| c.is_ascii_digit()) => Object::Ref(ObjRef::new(n.parse().ok()?, doc.generation(n.parse().ok()?))),
        k => doc.trailer().get(k.as_bytes()).cloned().or_else(|| doc.catalog().get(k.as_bytes()).cloned())?,
    };
    for p in parts {
        o = match doc.resolve(&o) {
            Object::Array(a) => a.get(p.parse::<usize>().ok()?.checked_sub(1)?)?.clone(),
            Object::Dict(d) => d.get(p.as_bytes())?.clone(),
            Object::Stream(s) => s.dict.get(p.as_bytes())?.clone(),
            _ => return None,
        };
    }
    Some(o)
}

/// The cross-reference table: every object, where it is, and what.
pub fn table(doc: &Document) -> String {
    let mut s = String::new();
    for n in 0..doc.object_count() as u32 {
        let at = match doc.entry(n) {
            Some(XrefEntry::InFile { offset, gen }) => format!("{offset:010} {gen:05} n"),
            Some(XrefEntry::InStream { stm, idx }) => format!("{:>16} o", format!("{stm}:{idx}")),
            _ => format!("{:>18}", "f"),
        };
        let what = match doc.get(ObjRef::new(n, doc.generation(n))) {
            Object::Null => String::new(),
            o => {
                let d = o.as_dict();
                let kind: Vec<String> = [&b"Type"[..], b"Subtype"].iter().filter_map(|k| d.and_then(|d| d.get(k)).filter(|o| o.as_name().is_some())).map(short).collect();
                let of = match &o {
                    Object::Stream(_) => "stream",
                    Object::Dict(_) => "dictionary",
                    Object::Array(_) => "array",
                    _ => "",
                };
                format!("  {of}{}{}", if kind.is_empty() { "" } else { " " }, kind.join(" "))
            }
        };
        let _ = writeln!(s, "{n:6}: {at}{what}");
    }
    s
}

/// Every object on a line of its own, for searching.
pub fn lines(doc: &Document) -> String {
    let mut s = format!("trailer: {}\n", short(&Object::from(doc.trailer().clone())));
    for n in 0..doc.object_count() as u32 {
        let o = doc.get(ObjRef::new(n, doc.generation(n)));
        if !o.is_null() {
            let _ = writeln!(s, "{n}: {}{}", short(&o), if o.as_stream().is_some() { " stream" } else { "" });
        }
    }
    s
}

/// The bookmarks, with the pages (from 1) or addresses that they lead to.
pub fn outline(doc: &Document) -> String {
    let mut s = String::new();
    if let Object::Dict(o) = doc.dict_get(&doc.catalog(), b"Outlines") {
        let pages = (0..doc.page_count()).filter_map(|i| doc.page_node(i).ok().and_then(|n| n.id).map(|r| (r, i + 1))).collect();
        marks(doc, &o, &pages, &mut s, &mut HashSet::new(), 0);
    }
    s
}

fn marks(doc: &Document, of: &Dict, pages: &std::collections::HashMap<ObjRef, usize>, s: &mut String, seen: &mut HashSet<ObjRef>, depth: usize) {
    let mut next = of.get(b"First").and_then(|o| o.as_ref());
    while let Some(r) = next.filter(|r| seen.insert(*r) && depth < 64) {
        let Object::Dict(d) = doc.get(r) else { break };
        let title = doc.dict_get(&d, b"Title").as_string().map(crate::font::encodings::decode_pdf_text_string).unwrap_or_default();
        let a = doc.dict_get(&d, b"A");
        let a = a.as_dict();
        let place = match doc.dict_get(&d, b"Dest") {
            Object::Null => a.map_or(Object::Null, |a| doc.dict_get(a, b"D")),
            o => o,
        };
        let place = doc.named_place(&place).unwrap_or(place);
        let page = place.as_array().and_then(|p| p.first()).and_then(|o| o.as_ref()).and_then(|r| pages.get(&r));
        let to = match (page, a.map(|a| doc.dict_get(a, b"URI"))) {
            (Some(n), _) => format!("#page={n}"),
            (_, Some(Object::String(u))) => String::from_utf8_lossy(&u).into_owned(),
            _ => String::new(),
        };
        let _ = writeln!(s, "{:1$}{title}\t{to}", "", depth * 2);
        marks(doc, &d, pages, s, seen, depth + 1);
        next = d.get(b"Next").and_then(|o| o.as_ref());
    }
}

/// The boxes and the rotation of pages.
pub fn boxes(doc: &Document, page: usize) -> String {
    let Ok(node) = doc.page_node(page) else { return String::new() };
    let mut s = format!("page {}:", page + 1);
    if let Some(r) = node.id {
        let _ = write!(s, " object {}", r.num);
    }
    s.push('\n');
    for k in ["MediaBox", "CropBox", "BleedBox", "TrimBox", "ArtBox"] {
        let o = match k {
            "MediaBox" => node.media_box.clone(),
            "CropBox" => node.crop_box.clone(),
            k => node.dict.get(k.as_bytes()).cloned(),
        };
        if let Some(r) = o.and_then(|o| doc.rect(&o)) {
            let _ = writeln!(s, "  {k} {} {} {} {}", r.x0, r.y0, r.x1, r.y1);
        }
    }
    if node.rotate != 0 {
        let _ = writeln!(s, "  Rotate {}", node.rotate);
    }
    if let Some(u) = doc.dict_get_f32(&node.dict, b"UserUnit") {
        let _ = writeln!(s, "  UserUnit {u}");
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_and_texts() {
        let d = Document::from_bytes(b"%PDF-1.4\n1 0 obj\n<</Type/Catalog/Pages 2 0 R/Outlines 5 0 R/Names<</Dests<</Names[(x)[3 0 R/Fit]]>>>>>>\nendobj\n2 0 obj\n<</Type/Pages/Kids[3 0 R]/Count 1/MediaBox[0 0 9 8]>>\nendobj\n3 0 obj\n<</Type/Page/Parent 2 0 R/TrimBox[1 1 5 5]>>\nendobj\n4 0 obj\n[1 [2 (a)] /B]\nendobj\n5 0 obj\n<</First 6 0 R/Last 6 0 R>>\nendobj\n6 0 obj\n<</Title(T)/Parent 5 0 R/Dest(x)>>\nendobj\ntrailer<</Root 1 0 R/Size 7>>\n".to_vec()).unwrap();
        let at = |p: &str| find(&d, p).map(|o| short(&o));
        assert_eq!((at("4/2/2").as_deref(), at("trailer/Root/Pages/Count").as_deref(), at("pages/1/TrimBox/3").as_deref(), at("Pages").as_deref(), at("4/9")), (Some("(a)"), Some("1"), Some("5"), Some("2 0 R"), None));
        assert_eq!(pretty(&d.resolve(&find(&d, "4").unwrap())), "[\n  1\n  [2 (a)]\n  /B\n]");
        assert_eq!(outline(&d), "T\t#page=1\n");
        assert_eq!(boxes(&d, 0), "page 1: object 3\n  MediaBox 0 0 9 8\n  TrimBox 1 1 5 5\n");
        assert!(table(&d).contains("3:") && table(&d).contains("dictionary /Page"));
        assert!(lines(&d).contains("4: [1 [2 (a)] /B]"));
    }
}
