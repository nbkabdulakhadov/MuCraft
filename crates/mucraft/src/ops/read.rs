//! What files have in them, as JSON: the answers of the routes that read.

use super::Json;
use crate::formats::{AnyDocument, Heading};
use crate::pdf::document::Document;
use crate::pdf::object::{Dict, ObjRef, Object};
use crate::pdf::{facts, files, forms};
use crate::font::encodings::decode_pdf_text_string;
use std::collections::{HashMap, HashSet};

pub(super) fn object(v: Vec<(&str, Json)>) -> Json {
    Json::Obj(v.into_iter().map(|(k, v)| (k.to_string(), v)).collect())
}

/// Pages, version, and what kind of file it is.
pub fn info(d: &Document) -> Json {
    let f = facts::of(d);
    let (a, b) = d.version();
    object(vec![
        ("pages", d.page_count().into()),
        ("version", format!("{a}.{b}").into()),
        ("encrypted", d.is_encrypted().into()),
        ("tagged", f.tagged.into()),
        ("linearized", f.linearized.into()),
        ("formFields", f.form.into()),
        ("signed", f.signed.into()),
    ])
}

/// Title, author, dates and the like, as far as they are set.
pub fn metadata(d: &Document) -> Json {
    let mut out = Json::Obj(Vec::new());
    for (name, key) in [("title", "Title"), ("author", "Author"), ("subject", "Subject"), ("keywords", "Keywords"), ("creator", "Creator"), ("producer", "Producer"), ("creationDate", "CreationDate"), ("modDate", "ModDate")] {
        if let Some(v) = d.info_string(key).filter(|v| !v.is_empty()) {
            out.set(name, v.into());
        }
    }
    out
}

/// [`info`] of a document of any kind; those that are not PDF have only
/// their pages and their format.
pub fn info_of(d: &AnyDocument) -> Json {
    let mut out = match d {
        AnyDocument::Pdf(d) => info(d),
        d => object(vec![("pages", d.page_count().into())]),
    };
    out.set("format", d.format().into());
    out
}

/// [`metadata`] of a document of any kind.
pub fn metadata_of(d: &AnyDocument) -> Json {
    let i = match d {
        AnyDocument::Pdf(d) => return metadata(d),
        AnyDocument::Other(o) => o.info(),
    };
    object([("title", i.title), ("author", i.author), ("subject", i.subject), ("keywords", i.keywords)].into_iter().filter(|v| !v.1.is_empty()).map(|(k, v)| (k, v.into())).collect())
}

/// [`bookmarks`] of a document of any kind: of others than PDF its
/// headings.
pub fn bookmarks_of(d: &AnyDocument) -> Json {
    fn list(h: &[Heading], at: &mut usize, above: u8) -> Vec<Json> {
        let mut out = Vec::new();
        while let Some(n) = h.get(*at).filter(|n| n.level > above) {
            *at += 1;
            let mut v = object(vec![("title", n.title.clone().into()), ("pageNumber", (n.page + 1).into())]);
            let below = list(h, at, n.level);
            if !below.is_empty() {
                v.set("children", Json::Arr(below));
            }
            out.push(v);
        }
        out
    }
    match d {
        AnyDocument::Pdf(d) => bookmarks(d),
        // Levels count from 1; any other is taken as the highest.
        AnyDocument::Other(o) => {
            let mut h = o.headings();
            h.iter_mut().for_each(|h| h.level = h.level.max(1));
            Json::Arr(list(&h, &mut 0, 0))
        }
    }
}

/// The numbers of the pages by their objects.
fn numbers(d: &Document) -> HashMap<ObjRef, usize> {
    (0..d.page_count()).filter_map(|i| Some((d.page_node(i).ok()?.id?, i + 1))).collect()
}

/// Bookmarks with those below them.
pub fn bookmarks(d: &Document) -> Json {
    let pages = numbers(d);
    let place = |m: &Dict| -> Option<usize> {
        let at = match d.dict_get(m, b"Dest") {
            Object::Null => d.dict_get(m, b"A").as_dict().map_or(Object::Null, |a| d.dict_get(a, b"D")),
            o => o,
        };
        let at = d.named_place(&at).unwrap_or(at);
        let first = at.as_array()?.first()?.clone();
        first.as_ref().and_then(|r| pages.get(&r).copied()).or_else(|| first.as_int().map(|n| n as usize + 1))
    };
    fn list(d: &Document, first: Option<&Object>, place: &dyn Fn(&Dict) -> Option<usize>, seen: &mut HashSet<ObjRef>, depth: u32) -> Vec<Json> {
        let mut out = Vec::new();
        let mut next = first.and_then(|o| o.as_ref());
        while let Some(r) = next.filter(|r| depth < 64 && seen.insert(*r)) {
            let o = d.get(r);
            let Some(m) = o.as_dict() else { break };
            next = m.get(b"Next").and_then(|o| o.as_ref());
            let title = d.dict_get(m, b"Title").as_string().map(decode_pdf_text_string).unwrap_or_default();
            let mut v = object(vec![("title", title.into())]);
            if let Some(p) = place(m) {
                v.set("pageNumber", p.into());
            }
            let below = list(d, m.get(b"First"), place, seen, depth + 1);
            if !below.is_empty() {
                v.set("children", Json::Arr(below));
            }
            out.push(v);
        }
        out
    }
    let o = d.dict_get(&d.catalog(), b"Outlines");
    Json::Arr(list(d, o.as_dict().and_then(|o| o.get(b"First")), &place, &mut HashSet::new(), 0))
}

/// The files in it.
pub fn attachments(d: &Document) -> Json {
    Json::Arr(
        files::list(d)
            .into_iter()
            .map(|f| {
                let mut v = object(vec![("name", f.name.into())]);
                if !f.mime.is_empty() {
                    v.set("mimeType", f.mime.into());
                }
                if !f.relationship.is_empty() {
                    v.set("relationship", f.relationship.into());
                }
                v
            })
            .collect(),
    )
}

/// The fields of its form, on these pages (from 0) if any are given.
pub fn form(d: &Document, only: Option<&[usize]>) -> Json {
    let mut on: HashMap<ObjRef, usize> = HashMap::new();
    for i in 0..d.page_count() {
        let Ok(p) = d.page_node(i) else { continue };
        d.dict_get(&p.dict, b"Annots").as_array().into_iter().flatten().filter_map(|o| o.as_ref()).for_each(|r| {
            on.entry(r).or_insert(i + 1);
        });
    }
    let mut out = Vec::new();
    for f in forms::fields(d) {
        let mut pages: Vec<usize> = f.widgets.iter().filter_map(|w| on.get(w).copied()).collect();
        pages.sort_unstable();
        pages.dedup();
        if only.is_some_and(|o| !pages.iter().any(|p| o.contains(&(p - 1)))) {
            continue;
        }
        let bit = |n: u32| f.flags >> (n - 1) & 1 == 1;
        let kind = match f.kind.as_str() {
            "Btn" if bit(17) => "button",
            "Btn" if bit(16) => "radio",
            "Btn" => "checkbox",
            "Ch" if bit(18) => "combo",
            "Ch" => "list",
            "Sig" => "signature",
            _ => "text",
        };
        let own = f.id.map(|r| d.get(r)).and_then(|o| o.as_dict().cloned()).unwrap_or_default();
        let several = kind == "list" && bit(22);
        let value = if several {
            let v = d.dict_get(&own, b"V");
            let text = |o: &Object| d.resolve(o).as_string().map(decode_pdf_text_string);
            Json::Arr(v.as_array().map(|a| a.iter().filter_map(text).collect::<Vec<_>>()).unwrap_or_else(|| text(&v).into_iter().collect()).into_iter().map(Json::from).collect())
        } else if matches!(kind, "checkbox" | "radio") && f.value.is_empty() {
            "Off".into()
        } else if kind == "signature" {
            "".into()
        } else {
            f.value.clone().into()
        };
        let mut v = object(vec![("name", f.name.into()), ("type", kind.into()), ("value", value), ("pages", Json::Arr(pages.into_iter().map(Json::from).collect()))]);
        if !f.options.is_empty() && kind != "button" {
            v.set(if f.kind == "Btn" { "states" } else { "options" }, Json::Arr(f.options.into_iter().map(Json::from).collect()));
        }
        for (name, set) in [("readOnly", bit(1)), ("required", bit(2)), ("multiSelect", several), ("editable", kind == "combo" && bit(19))] {
            if set {
                v.set(name, true.into());
            }
        }
        if let Some(n) = d.dict_get_int(&own, b"MaxLen") {
            v.set("maxLength", Json::Num(n as f64));
        }
        out.push(v);
    }
    Json::Arr(out)
}
