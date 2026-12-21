//! Documents made of the pages of another: some of them, in any order,
//! more than once, changed, or blank ones between. All else of the document
//! stays: its bookmarks, fields, labels and information, but for what is
//! about pages that are gone.

use super::copy::{self, Changes, Output};
use super::document::Document;
use super::object::{Dict, ObjRef, Object};
use super::writer::{next_object_number, save_changes, SaveMode, WriteOptions};
use crate::error::{Error, Result};
use crate::geom::Rect;
use std::collections::{HashMap, HashSet};

/// A page of the new document.
#[derive(Clone, Debug, Default)]
pub struct Leaf {
    /// The page it is a copy of; a blank one otherwise.
    pub page: Option<usize>,
    /// What is different in it. Null takes an entry away.
    pub set: Vec<(&'static [u8], Object)>,
}

impl Leaf {
    pub fn copy(page: usize) -> Leaf {
        Leaf { page: Some(page), set: Vec::new() }
    }

    pub fn blank(width: f32, height: f32) -> Leaf {
        Leaf { page: None, set: vec![(b"MediaBox", numbers(&[0.0, 0.0, width, height]))] }
    }
}

/// Pages cut into `across` by `down` pieces each, which overlap by so many
/// points; the first is at the upper left of the page as it is seen.
pub fn poster(doc: &Document, pages: &[usize], across: usize, down: usize, overlap: f32) -> Result<Vec<Leaf>> {
    let mut out = Vec::new();
    for &p in pages {
        let page = doc.page(p)?;
        let (w, h) = page.size();
        let back = page.base_transform().invert().ok_or_else(|| Error::Syntax("an empty page".into()))?;
        for k in 0..across * down {
            let (x, y) = ((k % across) as f32, (k / across) as f32);
            let (pw, ph) = (w / across as f32, h / down as f32);
            let r = Rect::new((x * pw - overlap).max(0.0), (y * ph - overlap).max(0.0), ((x + 1.0) * pw + overlap).min(w), ((y + 1.0) * ph + overlap).min(h));
            let r = back.transform_rect(&r);
            let r = numbers(&[r.x0, r.y0, r.x1, r.y1].map(|v| (v * 1000.0).round() / 1000.0));
            let set = vec![(&b"MediaBox"[..], r.clone()), (b"CropBox", r), (b"BleedBox", Object::Null), (b"TrimBox", Object::Null), (b"ArtBox", Object::Null)];
            out.push(Leaf { page: Some(p), set });
        }
    }
    Ok(out)
}

pub fn numbers(v: &[f32]) -> Object {
    Object::from(v.iter().map(|v| if v.fract() == 0.0 { Object::Int(*v as i64) } else { Object::Real(*v as f64) }).collect::<Vec<_>>())
}

/// The document with these pages.
pub fn arrange(doc: &Document, leaves: &[Leaf], opts: WriteOptions) -> Result<Output> {
    let changes = changes(doc, leaves)?;
    if opts.linearize || opts.object_streams {
        return save_changes(doc, changes.into_iter().collect(), SaveMode::Rewrite(opts)).map(Output::from_vec);
    }
    Ok(copy::edited(doc, &by_number(changes), opts))
}

pub(super) fn by_number(changes: HashMap<ObjRef, Object>) -> Changes {
    changes.into_iter().map(|(r, o)| (r.num, o)).collect()
}

/// The objects to change for the document to have these pages.
pub fn changes(doc: &Document, leaves: &[Leaf]) -> Result<HashMap<ObjRef, Object>> {
    let root = doc.trailer().get(b"Root").and_then(|o| o.as_ref()).ok_or_else(|| Error::Syntax("no catalog".into()))?;
    let mut out: HashMap<ObjRef, Object> = HashMap::new();
    let mut next = next_object_number(doc);
    let mut new = || {
        next += 1;
        ObjRef::new(next - 1, 0)
    };
    let tree = new();
    // Nothing is to lead back to the old tree.
    let mut gone: HashSet<ObjRef> = HashSet::new();
    for i in 0..doc.page_count() {
        let Ok(node) = doc.page_node(i) else { continue };
        gone.extend(node.id);
        let mut parent = node.dict.get(b"Parent").and_then(|o| o.as_ref());
        while let Some(r) = parent.filter(|r| !out.contains_key(r) && out.len() < 1 << 20) {
            out.insert(r, Object::Null);
            parent = doc.get(r).as_dict().and_then(|d| d.get(b"Parent").and_then(|o| o.as_ref()));
        }
    }
    let mut kids = Vec::with_capacity(leaves.len());
    let mut notes: HashSet<ObjRef> = HashSet::new();
    for l in leaves {
        let (mut d, id) = match l.page {
            None => (Dict::new(), None),
            Some(p) => {
                let node = doc.page_node(p)?;
                let mut d = (*node.dict).clone();
                // What it has from the tree it has itself now.
                for (k, v) in [(&b"Resources"[..], &node.resources), (b"MediaBox", &node.media_box), (b"CropBox", &node.crop_box)] {
                    if let Some(v) = v {
                        d.set(k, v.clone());
                    }
                }
                if node.rotate != 0 {
                    d.set(b"Rotate", Object::Int(node.rotate));
                }
                notes.extend(references(doc, &d, b"Annots"));
                (d, node.id)
            }
        };
        d.set(b"Type", Object::name(b"Page"));
        d.set(b"Parent", Object::Ref(tree));
        if !d.contains(b"Resources") {
            d.set(b"Resources", Object::from(Dict::new()));
        }
        for (k, v) in &l.set {
            if v.is_null() {
                d.remove(k);
            } else {
                d.set(k, v.clone());
            }
        }
        // The first copy of a page is the one that links lead to.
        let r = id.filter(|r| gone.remove(r)).unwrap_or_else(&mut new);
        out.insert(r, Object::from(d));
        kids.push(Object::Ref(r));
    }
    let count = kids.len() as i64;
    let mut t = Dict::new();
    t.set(b"Type", Object::name(b"Pages"));
    t.set(b"Kids", Object::from(kids));
    t.set(b"Count", Object::Int(count));
    out.insert(tree, Object::from(t));
    let mut catalog = (*doc.catalog()).clone();
    catalog.set(b"Pages", Object::Ref(tree));
    // Fields and other annotations that only were on pages that are gone.
    let lost: HashSet<ObjRef> = gone.iter().filter_map(|r| doc.get(*r).as_dict().map(|d| references(doc, d, b"Annots"))).flatten().filter(|r| !notes.contains(r)).collect();
    if !lost.is_empty() {
        if let Object::Dict(form) = doc.dict_get(&catalog, b"AcroForm") {
            let mut form = (*form).clone();
            let fields = doc.dict_get(&form, b"Fields");
            let kept: Vec<Object> = fields.as_array().into_iter().flatten().filter_map(|f| field(doc, f, &lost, &mut out, 0)).collect();
            form.set(b"Fields", Object::from(kept));
            catalog.set(b"AcroForm", Object::from(form));
        }
    }
    if !gone.is_empty() {
        if let Object::Dict(o) = doc.dict_get(&catalog, b"Outlines") {
            let mut items = Vec::new();
            outline(doc, &o, &gone, &mut items, &mut HashSet::new(), 0);
            match catalog.get(b"Outlines").and_then(|o| o.as_ref()).filter(|_| !items.is_empty()) {
                Some(r) => {
                    let mut o = (*o).clone();
                    let shown = link(&items, r, &mut out);
                    ends(&mut o, &items);
                    o.set(b"Count", Object::Int(shown));
                    out.insert(r, Object::from(o));
                }
                None => {
                    catalog.remove(b"Outlines");
                }
            }
        }
    }
    let same = leaves.len() == doc.page_count() && leaves.iter().enumerate().all(|(i, l)| l.page == Some(i));
    if let (false, Object::Dict(l)) = (same, doc.dict_get(&catalog, b"PageLabels")) {
        catalog.set(b"PageLabels", labels(doc, &l, leaves));
    }
    for r in gone.into_iter().chain(lost) {
        out.insert(r, Object::Null);
    }
    out.insert(root, Object::from(catalog));
    Ok(out)
}

fn references(doc: &Document, d: &Dict, key: &[u8]) -> Vec<ObjRef> {
    doc.dict_get(d, key).as_array().into_iter().flatten().filter_map(|o| o.as_ref()).collect()
}

/// A form field without the widgets that are lost, or nothing.
fn field(doc: &Document, o: &Object, lost: &HashSet<ObjRef>, out: &mut HashMap<ObjRef, Object>, depth: u32) -> Option<Object> {
    let Some(r) = o.as_ref() else { return Some(o.clone()) };
    if lost.contains(&r) {
        return None;
    }
    if let (Object::Dict(d), true) = (doc.get(r), depth < 64) {
        let kids = doc.dict_get(&d, b"Kids");
        if let Some(kids) = kids.as_array().filter(|k| !k.is_empty()) {
            let kept: Vec<Object> = kids.iter().filter_map(|k| field(doc, k, lost, out, depth + 1)).collect();
            if kept.is_empty() {
                return None;
            }
            if kept.len() < kids.len() {
                let mut d = (*d).clone();
                d.set(b"Kids", Object::from(kept));
                out.insert(r, Object::from(d));
            }
        }
    }
    Some(o.clone())
}

/// A bookmark with those below it.
struct Mark {
    id: ObjRef,
    dict: Dict,
    below: Vec<Mark>,
}

/// The bookmarks below `of` that lead somewhere still, or have some below
/// them that do.
fn outline(doc: &Document, of: &Dict, gone: &HashSet<ObjRef>, items: &mut Vec<Mark>, seen: &mut HashSet<ObjRef>, depth: u32) {
    let mut next = of.get(b"First").and_then(|o| o.as_ref());
    while let Some(r) = next.filter(|r| seen.insert(*r) && depth < 64) {
        let Object::Dict(d) = doc.get(r) else { break };
        next = d.get(b"Next").and_then(|o| o.as_ref());
        let mut below = Vec::new();
        outline(doc, &d, gone, &mut below, seen, depth + 1);
        let place = match doc.dict_get(&d, b"Dest") {
            Object::Null => doc.dict_get(&d, b"A").as_dict().map_or(Object::Null, |a| doc.dict_get(a, b"D")),
            o => o,
        };
        let place = doc.named_place(&place).unwrap_or(place);
        let page = place.as_array().and_then(|a| a.first()).and_then(|o| o.as_ref());
        let lost = page.is_some_and(|p| gone.contains(&p));
        if lost && below.is_empty() {
            continue;
        }
        let mut dict = (*d).clone();
        if lost {
            dict.remove(b"Dest");
            dict.remove(b"A");
        }
        items.push(Mark { id: r, dict, below });
    }
}

fn ends(d: &mut Dict, items: &[Mark]) {
    for (k, m) in [(&b"First"[..], items.first()), (b"Last", items.last())] {
        match m {
            Some(m) => d.set(k, Object::Ref(m.id)),
            None => {
                d.remove(k);
            }
        }
    }
}

/// Chains bookmarks together; returns how many show.
fn link(items: &[Mark], parent: ObjRef, out: &mut HashMap<ObjRef, Object>) -> i64 {
    let mut shown = 0;
    for (i, m) in items.iter().enumerate() {
        let mut d = m.dict.clone();
        d.set(b"Parent", Object::Ref(parent));
        for (k, n) in [(&b"Prev"[..], i.checked_sub(1).and_then(|i| items.get(i))), (b"Next", items.get(i + 1))] {
            match n {
                Some(n) => d.set(k, Object::Ref(n.id)),
                None => {
                    d.remove(k);
                }
            }
        }
        let below = link(&m.below, m.id, out);
        ends(&mut d, &m.below);
        let open = d.get_int(b"Count").is_none_or(|c| c > 0);
        if below == 0 {
            d.remove(b"Count");
        } else {
            d.set(b"Count", Object::Int(if open { below } else { -below }));
        }
        shown += 1 + if open { below } else { 0 };
        out.insert(m.id, Object::from(d));
    }
    shown
}

/// Page labels that stay with their pages.
fn labels(doc: &Document, tree: &Dict, leaves: &[Leaf]) -> Object {
    let mut from: Vec<(i64, Dict)> = Vec::new();
    ranges(doc, tree, &mut from, 0);
    from.sort_by_key(|r| r.0);
    let mut nums = Vec::new();
    // What the next page has if no new range is needed.
    let mut expected: Option<(usize, i64)> = None;
    for (i, l) in leaves.iter().enumerate() {
        let of = l.page.and_then(|p| {
            let at = from.partition_point(|r| r.0 <= p as i64).checked_sub(1)?;
            Some((at, from[at].1.get_int(b"St").unwrap_or(1) + p as i64 - from[at].0))
        });
        if of != expected || i == 0 {
            let mut d = of.map_or_else(Dict::new, |(at, _)| from[at].1.clone());
            if let Some((_, n)) = of.filter(|o| o.1 != 1) {
                d.set(b"St", Object::Int(n));
            } else {
                d.remove(b"St");
            }
            nums.extend([Object::Int(i as i64), Object::from(d)]);
        }
        expected = of.map(|(at, n)| (at, n + 1));
    }
    let mut d = Dict::new();
    d.set(b"Nums", Object::from(nums));
    Object::from(d)
}

fn ranges(doc: &Document, node: &Dict, out: &mut Vec<(i64, Dict)>, depth: u32) {
    if let Some(a) = doc.dict_get(node, b"Nums").as_array() {
        for p in a.chunks_exact(2) {
            if let (Some(n), Object::Dict(d)) = (doc.resolve(&p[0]).as_int(), doc.resolve(&p[1])) {
                out.push((n, (*d).clone()));
            }
        }
    }
    if depth < 32 {
        for k in doc.dict_get(node, b"Kids").as_array().into_iter().flatten() {
            if let Object::Dict(k) = doc.resolve(k) {
                ranges(doc, &k, out, depth + 1);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn doc() -> Document {
        let mut s = String::from("%PDF-1.7\n");
        for (i, o) in [
            "<< /Type /Catalog /Pages 2 0 R /Outlines 20 0 R /AcroForm << /Fields [30 0 R 31 0 R] >> /PageLabels << /Nums [0 << /S /r >> 2 << /S /D /St 5 >>] >> >>",
            "<< /Type /Pages /Kids [3 0 R 4 0 R 5 0 R 6 0 R] /Count 4 /MediaBox [0 0 100 100] /Rotate 90 >>",
            "<< /Type /Page /Parent 2 0 R /N 1 /Annots [30 0 R] >>",
            "<< /Type /Page /Parent 2 0 R /N 2 /Annots [31 0 R << /Type /Annot /Subtype /Link /Dest [3 0 R /Fit] >>] >>",
            "<< /Type /Page /Parent 2 0 R /N 3 /MediaBox [0 0 50 50] >>",
            "<< /Type /Page /Parent 2 0 R /N 4 >>",
        ]
        .iter()
        .enumerate()
        {
            s += &format!("{} 0 obj\n{o}\nendobj\n", i + 1);
        }
        for (n, o) in [
            (20, "<< /Type /Outlines /First 21 0 R /Last 24 0 R /Count 3 >>"),
            (21, "<< /Title (one) /Parent 20 0 R /Next 22 0 R /Dest [3 0 R /Fit] >>"),
            (22, "<< /Title (two) /Parent 20 0 R /Prev 21 0 R /Next 24 0 R /Dest [4 0 R /Fit] /First 23 0 R /Last 23 0 R /Count -1 >>"),
            (23, "<< /Title (three) /Parent 22 0 R /A << /S /GoTo /D [5 0 R /Fit] >> >>"),
            (24, "<< /Title (four) /Parent 20 0 R /Prev 22 0 R /Dest [6 0 R /Fit] >>"),
            (30, "<< /Type /Annot /Subtype /Widget /FT /Tx /T (a) /Rect [0 0 9 9] >>"),
            (31, "<< /Type /Annot /Subtype /Widget /FT /Tx /T (b) /Rect [0 0 9 9] >>"),
        ] {
            s += &format!("{n} 0 obj\n{o}\nendobj\n");
        }
        s += "trailer << /Root 1 0 R /Size 32 >>\n";
        Document::from_bytes(s.into_bytes()).unwrap()
    }

    #[test]
    fn pages_in_another_order() {
        let d = doc();
        let mut leaves = vec![Leaf::copy(2), Leaf::copy(0), Leaf::copy(2), Leaf::blank(30.0, 40.0), Leaf::copy(3)];
        leaves[4].set.push((b"Rotate", Object::Int(0)));
        for opts in [WriteOptions::default(), WriteOptions { object_streams: true, ..Default::default() }, WriteOptions { linearize: true, ..Default::default() }] {
            let n = Document::from_bytes(arrange(&d, &leaves, opts).unwrap().into_vec()).unwrap();
            let pages: Vec<(i64, f32, i32)> = (0..n.page_count()).map(|i| n.page(i).unwrap()).map(|p| (p.dict().get_int(b"N").unwrap_or(0), p.media_box().x1, p.rotation())).collect();
            assert_eq!(pages, [(3, 50.0, 90), (1, 100.0, 90), (3, 50.0, 90), (0, 30.0, 0), (4, 100.0, 0)]);
            let cat = n.catalog();
            assert_eq!(super::super::forms::fields(&n).iter().map(|f| f.name.clone()).collect::<Vec<_>>(), ["a"]);
            // Page 2 is gone, but the bookmark below its own is not.
            let o = n.dict_get(&cat, b"Outlines");
            let title = |d: &Dict| String::from_utf8_lossy(n.dict_get(d, b"Title").as_string().unwrap()).into_owned();
            let (mut at, mut titles) = (n.dict_get(o.as_dict().unwrap(), b"First"), Vec::new());
            while let Some(i) = at.as_dict() {
                titles.push((title(i), i.contains(b"Dest"), n.dict_get(i, b"First").as_dict().map(title)));
                at = n.dict_get(i, b"Next");
            }
            assert_eq!(titles, [("one".to_string(), true, None), ("two".into(), false, Some("three".into())), ("four".into(), true, None)]);
            assert_eq!(o.as_dict().unwrap().get_int(b"Count"), Some(3));
            let l = n.dict_get(n.dict_get(&cat, b"PageLabels").as_dict().unwrap(), b"Nums");
            let l: Vec<(i64, Option<i64>)> = l.as_array().unwrap().chunks(2).map(|p| (p[0].as_int().unwrap(), n.resolve(&p[1]).as_dict().unwrap().get_int(b"St"))).collect();
            assert_eq!(l, [(0, Some(5)), (1, None), (2, Some(5)), (3, None), (4, Some(6))]);
        }
    }
}
