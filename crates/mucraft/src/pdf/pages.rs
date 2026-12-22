//! Documents made of the pages of others: some of them, in any order, more
//! than once, changed, or blank ones between. All else of the first document
//! stays: its bookmarks, fields, labels, tags and information, but for what
//! is about pages that are gone. The others bring their bookmarks, fields,
//! labels, tags, layers and attached files along with their pages.

use super::copy::Output;
use super::document::Document;
use super::edit::{Edit, Guest};
use super::object::{Dict, ObjRef, Object};
use super::writer::WriteOptions;
use crate::error::{Error, Result};
use crate::geom::Rect;
use std::collections::{HashMap, HashSet};

/// A page of the new document.
#[derive(Clone, Debug, Default)]
pub struct Leaf {
    /// The document that it comes from, of those given.
    pub doc: usize,
    /// The page it is a copy of; a blank one otherwise.
    pub page: Option<usize>,
    /// What is different in it. Null takes an entry away.
    pub set: Vec<(&'static [u8], Object)>,
}

impl Leaf {
    pub fn copy(page: usize) -> Leaf {
        Leaf { page: Some(page), ..Leaf::default() }
    }

    pub fn blank(width: f32, height: f32) -> Leaf {
        Leaf { set: vec![(b"MediaBox", numbers(&[0.0, 0.0, width, height]))], ..Leaf::default() }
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
            out.push(Leaf { set, ..Leaf::copy(p) });
        }
    }
    Ok(out)
}

pub fn numbers(v: &[f32]) -> Object {
    Object::from(v.iter().map(|v| if v.fract() == 0.0 { Object::Int(*v as i64) } else { Object::Real(*v as f64) }).collect::<Vec<_>>())
}

/// The document with these pages.
pub fn arrange(doc: &Document, leaves: &[Leaf], opts: WriteOptions) -> Result<Output> {
    gather(&[doc], leaves, None)?.rewrite(opts)
}

/// The first document changed to have these pages, which come from it or
/// from the others. With `titles`, each document gets a bookmark at its
/// first page, with its own below.
pub fn gather<'a>(docs: &[&'a Document], leaves: &[Leaf], titles: Option<&[String]>) -> Result<Edit<'a>> {
    let doc = *docs.first().ok_or_else(|| Error::Syntax("no document".into()))?;
    let mut e = Edit::new(doc);
    let root = e.root();
    if root.num == 0 {
        return Err(Error::Syntax("no catalog".into()));
    }
    let tree = e.alloc();
    // Nothing is to lead back to the old tree.
    let mut gone: HashSet<ObjRef> = HashSet::new();
    for i in 0..doc.page_count() {
        let Ok(node) = doc.page_node(i) else { continue };
        gone.extend(node.id);
        let mut parent = node.dict.get(b"Parent").and_then(|o| o.as_ref());
        while let Some(r) = parent.filter(|r| !e.changes.contains_key(r) && e.changes.len() < 1 << 20) {
            e.set(r, Object::Null);
            parent = doc.get(r).as_dict().and_then(|d| d.get(b"Parent").and_then(|o| o.as_ref()));
        }
    }
    let mut catalog = e.catalog();
    let mut guests = Vec::new();
    for (k, from) in docs.iter().enumerate().skip(1) {
        let mut g = Guest::new(from);
        for l in leaves.iter().filter(|l| l.doc == k) {
            if let Some(r) = l.page.and_then(|p| from.page_node(p).ok()?.id) {
                if let std::collections::hash_map::Entry::Vacant(v) = g.map.entry(r.num) {
                    v.insert(e.alloc());
                }
            }
        }
        // Fields and other annotations of the pages that stay behind.
        for i in 0..from.page_count() {
            let Ok(node) = from.page_node(i) else { continue };
            if node.id.is_none_or(|r| !g.map.contains_key(&r.num)) {
                g.without.extend(references(from, &node.dict, b"Annots"));
            }
        }
        tags(&mut e, &mut catalog, &mut g);
        guests.push(g);
    }
    let mut kids = Vec::with_capacity(leaves.len());
    let mut notes: HashSet<ObjRef> = HashSet::new();
    let mut had: HashSet<ObjRef> = HashSet::new();
    let mut firsts: Vec<Option<ObjRef>> = vec![None; docs.len()];
    for l in leaves {
        let (mut d, id) = match l.page {
            None => (Dict::new(), None),
            Some(p) => {
                let from = docs.get(l.doc).ok_or_else(|| Error::Syntax("no such document".into()))?;
                let node = from.page_node(p)?;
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
                if l.doc == 0 {
                    notes.extend(references(doc, &d, b"Annots"));
                    (d, node.id)
                } else {
                    d.remove(b"Parent");
                    let g = &mut guests[l.doc - 1];
                    (g.dict(&mut e, &d), node.id.and_then(|r| g.map.get(&r.num).copied()))
                }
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
        let r = id.filter(|r| had.insert(*r)).unwrap_or_else(|| e.alloc());
        gone.remove(&r);
        e.set(r, Object::from(d));
        kids.push(Object::Ref(r));
        if l.page.is_some() {
            firsts[l.doc].get_or_insert(r);
        }
    }
    let count = kids.len() as i64;
    let mut t = Dict::new();
    t.set(b"Type", Object::name(b"Pages"));
    t.set(b"Kids", Object::from(kids));
    t.set(b"Count", Object::Int(count));
    e.set(tree, Object::from(t));
    catalog.set(b"Pages", Object::Ref(tree));
    // Fields and other annotations that only were on pages that are gone.
    let lost: HashSet<ObjRef> = gone.iter().filter_map(|r| doc.get(*r).as_dict().map(|d| references(doc, d, b"Annots"))).flatten().filter(|r| !notes.contains(r)).collect();
    if !lost.is_empty() {
        if let Object::Dict(form) = doc.dict_get(&catalog, b"AcroForm") {
            let mut form = (*form).clone();
            let fields = doc.dict_get(&form, b"Fields");
            let kept: Vec<Object> = fields.as_array().into_iter().flatten().filter_map(|f| field(doc, f, &lost, &mut e.changes, 0)).collect();
            form.set(b"Fields", Object::from(kept));
            catalog.set(b"AcroForm", Object::from(form));
        }
    }
    for g in &mut guests {
        forms(&mut e, &mut catalog, g);
        layers(&mut e, &mut catalog, g);
        files(&mut e, &mut catalog, g);
    }
    if !gone.is_empty() || !guests.is_empty() || titles.is_some() {
        let mut marks = Vec::new();
        if let Object::Dict(o) = doc.dict_get(&catalog, b"Outlines") {
            let lost = |p: ObjRef| gone.contains(&p);
            outline(doc, &o, &lost, &mut marks, &mut HashSet::new(), 0);
        }
        let mut all = vec![marks];
        for g in &mut guests {
            let from = g.from;
            let mut marks = Vec::new();
            if let Object::Dict(o) = from.dict_get(&from.catalog(), b"Outlines") {
                let lost = |p: ObjRef| !g.map.contains_key(&p.num);
                outline(from, &o, &lost, &mut marks, &mut HashSet::new(), 0);
            }
            moved(&mut e, g, &mut marks);
            all.push(marks);
        }
        if let Some(t) = titles {
            for ((marks, title), first) in all.iter_mut().zip(t).zip(&firsts) {
                let Some(first) = first else { continue };
                let mut dict = Dict::new();
                dict.set(b"Title", super::acrobat::pdf_text(title));
                dict.set(b"Dest", Object::from(vec![Object::Ref(*first), Object::name(b"Fit")]));
                let below = std::mem::take(marks);
                marks.push(Mark { id: e.alloc(), dict, below });
            }
        }
        let items: Vec<Mark> = all.into_iter().flatten().collect();
        if items.is_empty() {
            catalog.remove(b"Outlines");
        } else {
            let (r, mut o) = e.sub(&catalog, b"Outlines");
            let r = r.unwrap_or_else(|| e.alloc());
            let shown = link(&items, r, &mut e.changes);
            ends(&mut o, &items);
            o.set(b"Type", Object::name(b"Outlines"));
            o.set(b"Count", Object::Int(shown));
            e.set(r, Object::from(o));
            catalog.set(b"Outlines", Object::Ref(r));
        }
    }
    let same = leaves.len() == doc.page_count() && leaves.iter().enumerate().all(|(i, l)| l.doc == 0 && l.page == Some(i));
    let trees: Vec<Option<Object>> = docs.iter().map(|d| Some(d.dict_get(&d.catalog(), b"PageLabels")).filter(|o| o.as_dict().is_some())).collect();
    if !same && trees.iter().any(|t| t.is_some()) {
        catalog.set(b"PageLabels", labels(docs, &trees, leaves));
    }
    for r in gone.into_iter().chain(lost) {
        e.set(r, Object::Null);
    }
    e.set(root, Object::from(catalog));
    Ok(e)
}

/// Adds the tags of a document to those of the first.
fn tags(e: &mut Edit, catalog: &mut Dict, g: &mut Guest) {
    let from = g.from;
    let theirs = from.catalog();
    let Some(id) = theirs.get(b"StructTreeRoot").and_then(|o| o.as_ref()) else { return };
    let Object::Dict(tree) = from.get(id) else { return };
    let (r, mut own) = e.sub(catalog, b"StructTreeRoot");
    let r = r.unwrap_or_else(|| e.alloc());
    own.set(b"Type", Object::name(b"StructTreeRoot"));
    // What leads to the root of their tree leads to the one there is now.
    g.map.insert(id.num, r);
    let mut nums: Vec<(i64, Object)> = Vec::new();
    number_tree(&|o| e.resolve(o), &e.resolve(own.get(b"ParentTree").unwrap_or(&Object::Null)), &mut nums, 0);
    g.tags = nums.iter().map(|n| n.0 + 1).max().unwrap_or(0).max(own.get_int(b"ParentTreeNextKey").unwrap_or(0));
    let mut kids = match e.resolve(own.get(b"K").unwrap_or(&Object::Null)) {
        Object::Array(a) => a.to_vec(),
        Object::Null => Vec::new(),
        _ => own.get(b"K").cloned().into_iter().collect(),
    };
    match from.dict_get(&tree, b"K") {
        Object::Array(a) => kids.extend(a.iter().map(|k| g.take(e, k))),
        Object::Null => {}
        _ => kids.extend(tree.get(b"K").map(|k| g.take(e, k))),
    }
    let mut more = Vec::new();
    number_tree(&|o| from.resolve(o), &from.dict_get(&tree, b"ParentTree"), &mut more, 0);
    nums.extend(more.into_iter().map(|(n, o)| (n + g.tags, g.take(e, &o))));
    nums.sort_by_key(|n| n.0);
    let next = nums.last().map_or(0, |n| n.0 + 1);
    let mut parents = Dict::new();
    parents.set(b"Nums", Object::from(nums.into_iter().flat_map(|(n, o)| [Object::Int(n), o]).collect::<Vec<_>>()));
    let parents = e.add(Object::from(parents));
    own.set(b"ParentTree", Object::Ref(parents));
    own.set(b"ParentTreeNextKey", Object::Int(next));
    own.set(b"K", Object::from(kids));
    for key in [&b"RoleMap"[..], b"ClassMap"] {
        if let Object::Dict(m) = from.dict_get(&tree, key) {
            let m = g.dict(e, &m);
            let (at, mut all) = e.sub(&own, key);
            m.iter().filter(|(k, _)| !all.contains(k.as_bytes())).map(|(k, v)| (k.clone(), v.clone())).collect::<Vec<_>>().into_iter().for_each(|(k, v)| all.insert(k, v));
            e.put(&mut own, key, at, all);
        }
    }
    e.set(r, Object::from(own));
    catalog.set(b"StructTreeRoot", Object::Ref(r));
    if !catalog.contains(b"MarkInfo") {
        if let Some(m) = theirs.get(b"MarkInfo") {
            let m = g.take(e, m);
            catalog.set(b"MarkInfo", m);
        }
    }
}

/// The entries of a tree of numbers.
fn number_tree(get: &dyn Fn(&Object) -> Object, node: &Object, out: &mut Vec<(i64, Object)>, depth: u32) {
    let Some(d) = node.as_dict() else { return };
    let list = |k: &[u8]| d.get(k).map(get).and_then(|o| o.as_array().map(|a| a.to_vec())).unwrap_or_default();
    out.extend(list(b"Nums").chunks_exact(2).filter_map(|p| Some((get(&p[0]).as_int()?, p[1].clone()))));
    if depth < 32 {
        list(b"Kids").iter().for_each(|k| number_tree(get, &get(k), out, depth + 1));
    }
}

/// Adds the fields of a document to those of the first; one with a name that
/// is there already gets another name.
fn forms(e: &mut Edit, catalog: &mut Dict, g: &mut Guest) {
    let from = g.from;
    let Object::Dict(theirs) = from.dict_get(&from.catalog(), b"AcroForm") else { return };
    let Object::Array(fields) = from.dict_get(&theirs, b"Fields") else { return };
    let mut unused = HashMap::new();
    let fields: Vec<Object> = fields.iter().filter_map(|f| field(from, f, &g.without, &mut unused, 0)).collect();
    let fields: Vec<Object> = fields.iter().map(|f| g.take(e, f)).filter(|f| !f.is_null()).collect();
    if fields.is_empty() {
        return;
    }
    let (r, mut own) = e.sub(catalog, b"AcroForm");
    let mut all = e.resolve(own.get(b"Fields").unwrap_or(&Object::Null)).as_array().map(|a| a.to_vec()).unwrap_or_default();
    let name = |e: &Edit, f: &Object| e.resolve(f).as_dict().and_then(|d| Some(e.resolve(d.get(b"T")?).as_string()?.to_vec()));
    let mut names: HashSet<Vec<u8>> = all.iter().filter_map(|f| name(e, f)).collect();
    for f in fields {
        if let (Some(n), Some(at)) = (name(e, &f), f.as_ref()) {
            let mut new = n.clone();
            // The plus sign as the text has it, in one byte or two.
            let plus: &[u8] = if n.starts_with(&[0xFE, 0xFF]) { &[0, b'+', 0, b'1'] } else { b"+1" };
            while !names.insert(new.clone()) {
                new.extend(plus);
            }
            if new != n {
                let mut d = e.dict(at);
                d.set(b"T", Object::string(&new));
                e.set(at, Object::from(d));
            }
        }
        all.push(f);
    }
    own.set(b"Fields", Object::from(all));
    for key in [&b"DA"[..], b"Q", b"NeedAppearances"] {
        if let Some(v) = theirs.get(key).filter(|_| !own.contains(key)) {
            own.set(key, g.take(e, v));
        }
    }
    let flags = |d: &Dict| d.get_int(b"SigFlags").unwrap_or(0);
    if flags(&theirs) != 0 {
        own.set(b"SigFlags", Object::Int(flags(&own) | flags(&theirs)));
    }
    if let Object::Array(co) = from.dict_get(&theirs, b"CO") {
        let mut order = e.resolve(own.get(b"CO").unwrap_or(&Object::Null)).as_array().map(|a| a.to_vec()).unwrap_or_default();
        order.extend(co.iter().map(|o| g.take(e, o)).filter(|o| !o.is_null()));
        own.set(b"CO", Object::from(order));
    }
    // Fonts and the like that the fields name.
    if let Object::Dict(res) = from.dict_get(&theirs, b"DR") {
        let (dr_at, mut dr) = e.sub(&own, b"DR");
        for (kind, things) in res.iter() {
            let Object::Dict(things) = from.resolve(things) else { continue };
            let (at, mut there) = e.sub(&dr, kind.as_bytes());
            for (k, v) in things.iter().filter(|(k, _)| !there.contains(k.as_bytes())).map(|(k, v)| (k.clone(), v.clone())).collect::<Vec<_>>() {
                let v = g.take(e, &v);
                there.insert(k, v);
            }
            e.put(&mut dr, kind.as_bytes(), at, there);
        }
        e.put(&mut own, b"DR", dr_at, dr);
    }
    own.remove(b"XFA");
    e.put(catalog, b"AcroForm", r, own);
}

/// Adds the layers of a document, so that those which are hidden stay so.
fn layers(e: &mut Edit, catalog: &mut Dict, g: &mut Guest) {
    let from = g.from;
    let Object::Dict(theirs) = from.dict_get(&from.catalog(), b"OCProperties") else { return };
    let theirs = g.dict(e, &theirs);
    if !catalog.contains(b"OCProperties") {
        catalog.set(b"OCProperties", Object::from(theirs));
        return;
    }
    let (r, mut own) = e.sub(catalog, b"OCProperties");
    let (d_at, mut d) = e.sub(&own, b"D");
    let (_, view) = e.sub(&theirs, b"D");
    let join = |e: &Edit, to: &mut Dict, of: &Dict, key: &[u8]| {
        let list = |d: &Dict| e.resolve(d.get(key).unwrap_or(&Object::Null)).as_array().map(|a| a.to_vec()).unwrap_or_default();
        let (mut a, b) = (list(to), list(of));
        if !b.is_empty() {
            a.extend(b);
            to.set(key, Object::from(a));
        }
    };
    join(e, &mut own, &theirs, b"OCGs");
    for key in [&b"ON"[..], b"OFF", b"Order", b"Locked", b"RBGroups", b"AS"] {
        join(e, &mut d, &view, key);
    }
    // Where layers are hidden unless listed, all of them are to be listed.
    if view.get_name(b"BaseState") == Some(b"OFF") && d.get_name(b"BaseState") != Some(b"OFF") {
        let on = e.resolve(view.get(b"ON").unwrap_or(&Object::Null)).as_array().map(|a| a.to_vec()).unwrap_or_default();
        let hidden: Vec<Object> = e.resolve(theirs.get(b"OCGs").unwrap_or(&Object::Null)).as_array().into_iter().flatten().filter(|o| !on.iter().any(|n| n.as_ref() == o.as_ref())).cloned().collect();
        let mut off = Dict::new();
        off.set(b"OFF", Object::from(hidden));
        join(e, &mut d, &off, b"OFF");
    }
    e.put(&mut own, b"D", d_at, d);
    e.put(catalog, b"OCProperties", r, own);
}

/// Adds the files that are attached to a document.
fn files(e: &mut Edit, catalog: &mut Dict, g: &mut Guest) {
    let theirs = super::files::list(g.from);
    if theirs.is_empty() {
        return;
    }
    let mut all: Vec<(String, Object)> = super::files::list(e.doc).into_iter().map(|f| (f.name, f.spec)).collect();
    // Those of a document that was added before.
    if let Some(o) = catalog.get(b"Names").map(|o| e.resolve(o)).and_then(|o| o.as_dict().and_then(|d| d.get(b"EmbeddedFiles").cloned())).filter(|o| o.as_ref().is_some_and(|r| e.changes.contains_key(&r))) {
        let names = e.resolve(&o).as_dict().map(|d| e.resolve(d.get(b"Names").unwrap_or(&Object::Null)));
        all = names.iter().filter_map(|o| o.as_array()).flat_map(|a| a.chunks_exact(2)).map(|p| (super::files::text(&p[0]), p[1].clone())).collect();
    }
    for f in theirs {
        let name = super::files::unused(&f.name, |n| all.iter().any(|a| a.0 == n));
        let spec = g.take(e, &f.spec);
        all.push((name, spec));
    }
    super::files::store(e, catalog, all);
}

/// A new bookmark.
pub struct Entry {
    pub title: String,
    /// The place that it leads to.
    pub place: Object,
    pub below: Vec<Entry>,
}

/// Makes these the bookmarks of the document.
pub fn set_outline(e: &mut Edit, entries: Vec<Entry>) {
    fn marks(e: &mut Edit, entries: Vec<Entry>) -> Vec<Mark> {
        let made = |n: Entry| {
            let mut dict = Dict::new();
            dict.set(b"Title", super::acrobat::pdf_text(&n.title));
            dict.set(b"Dest", n.place);
            Mark { id: e.alloc(), dict, below: marks(e, n.below) }
        };
        entries.into_iter().map(made).collect()
    }
    let items = marks(e, entries);
    let mut catalog = e.catalog();
    if items.is_empty() {
        catalog.remove(b"Outlines");
    } else {
        let r = e.alloc();
        let mut o = Dict::new();
        o.set(b"Type", Object::name(b"Outlines"));
        o.set(b"Count", Object::Int(link(&items, r, &mut e.changes)));
        ends(&mut o, &items);
        e.set(r, Object::from(o));
        catalog.set(b"Outlines", Object::Ref(r));
    }
    let root = e.root();
    e.set(root, Object::from(catalog));
}

/// Bookmarks of another document as objects of this one.
fn moved(e: &mut Edit, g: &mut Guest, marks: &mut [Mark]) {
    for m in marks {
        for k in [&b"Parent"[..], b"First", b"Last", b"Next", b"Prev", b"SE"] {
            m.dict.remove(k);
        }
        m.dict = g.dict(e, &m.dict);
        m.id = e.alloc();
        moved(e, g, &mut m.below);
    }
}

fn references(doc: &Document, d: &Dict, key: &[u8]) -> Vec<ObjRef> {
    doc.dict_get(d, key).as_array().into_iter().flatten().filter_map(|o| o.as_ref()).collect()
}

/// A form field without the widgets that are lost, or nothing.
pub(super) fn field(doc: &Document, o: &Object, lost: &HashSet<ObjRef>, out: &mut HashMap<ObjRef, Object>, depth: u32) -> Option<Object> {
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
fn outline(doc: &Document, of: &Dict, gone: &dyn Fn(ObjRef) -> bool, items: &mut Vec<Mark>, seen: &mut HashSet<ObjRef>, depth: u32) {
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
        let lost = page.is_some_and(gone);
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

/// Page labels that stay with their pages. A document without any has the
/// numbers of its pages.
fn labels(docs: &[&Document], trees: &[Option<Object>], leaves: &[Leaf]) -> Object {
    let from: Vec<Vec<(i64, Dict)>> = docs
        .iter()
        .zip(trees)
        .map(|(doc, tree)| {
            let mut v = Vec::new();
            match tree.as_ref().and_then(|t| t.as_dict()) {
                Some(t) => ranges(doc, t, &mut v, 0),
                None => {
                    let mut d = Dict::new();
                    d.set(b"S", Object::name(b"D"));
                    v.push((0, d));
                }
            }
            v.sort_by_key(|r| r.0);
            v
        })
        .collect();
    let mut nums = Vec::new();
    // What the next page has if no new range is needed.
    let mut expected: Option<(usize, usize, i64)> = None;
    for (i, l) in leaves.iter().enumerate() {
        let from = &from[l.doc];
        let of = l.page.and_then(|p| {
            let at = from.partition_point(|r| r.0 <= p as i64).checked_sub(1)?;
            Some((l.doc, at, from[at].1.get_int(b"St").unwrap_or(1) + p as i64 - from[at].0))
        });
        if of != expected || i == 0 {
            let mut d = of.map_or_else(Dict::new, |(_, at, _)| from[at].1.clone());
            if let Some((_, _, n)) = of.filter(|o| o.2 != 1) {
                d.set(b"St", Object::Int(n));
            } else {
                d.remove(b"St");
            }
            nums.extend([Object::Int(i as i64), Object::from(d)]);
        }
        expected = of.map(|(doc, at, n)| (doc, at, n + 1));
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
