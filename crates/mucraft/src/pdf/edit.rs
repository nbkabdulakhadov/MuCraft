//! Changes to a document, gathered before it is saved: objects put in the
//! place of others, new ones, things drawn over pages, and what is taken
//! over from other documents.

use super::copy::{self, Output};
use super::document::Document;
use super::object::{Bytes, Dict, ObjRef, Object, Stream};
use super::page::Page;
use super::writer::{next_object_number, save_changes_info, SaveMode, WriteOptions};
use crate::error::Result;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

pub struct Edit<'a> {
    pub doc: &'a Document,
    pub changes: HashMap<ObjRef, Object>,
    pub next: u32,
    /// The document information, when it had none.
    pub info: Option<ObjRef>,
    /// Streams of content that are used again.
    pieces: HashMap<String, ObjRef>,
}

impl<'a> Edit<'a> {
    pub fn new(doc: &'a Document) -> Edit<'a> {
        Edit::with(doc, HashMap::new(), next_object_number(doc))
    }

    /// Goes on with changes that were made before.
    pub fn with(doc: &'a Document, changes: HashMap<ObjRef, Object>, next: u32) -> Edit<'a> {
        Edit { doc, changes, next, info: None, pieces: HashMap::new() }
    }

    /// An object as it is by now.
    pub fn get(&self, r: ObjRef) -> Object {
        self.changes.get(&r).cloned().unwrap_or_else(|| self.doc.get(r))
    }

    pub fn resolve(&self, o: &Object) -> Object {
        let mut o = o.clone();
        for _ in 0..32 {
            let Some(r) = o.as_ref() else { return o };
            o = self.get(r);
        }
        Object::Null
    }

    pub fn dict(&self, r: ObjRef) -> Dict {
        self.get(r).as_dict().cloned().unwrap_or_default()
    }

    pub fn stream_of(&self, o: &Object) -> Option<Arc<Stream>> {
        self.resolve(o).as_stream().cloned()
    }

    pub fn alloc(&mut self) -> ObjRef {
        self.next += 1;
        ObjRef::new(self.next - 1, 0)
    }

    pub fn set(&mut self, r: ObjRef, o: Object) {
        self.changes.insert(r, o);
    }

    /// Adds an object with streams in it, which become objects of their own.
    pub fn add_nested(&mut self, o: Object) -> ObjRef {
        let o = self.apart(&o, 0);
        self.add(o)
    }

    fn apart(&mut self, o: &Object, depth: u32) -> Object {
        let mut entries = |d: &Dict| {
            let mut out = Dict::with_capacity(d.len());
            d.iter().for_each(|(k, v)| out.insert(k.clone(), self.apart(v, depth + 1)));
            out
        };
        match o {
            _ if depth > 60 => Object::Null,
            Object::Dict(d) => Object::from(entries(d)),
            Object::Stream(s) => {
                let new = Object::Stream(Arc::new(Stream { dict: entries(&s.dict), raw: s.raw.clone(), id: s.id }));
                if depth > 0 { Object::Ref(self.add(new)) } else { new }
            }
            Object::Array(a) => Object::from(a.iter().map(|o| self.apart(o, depth + 1)).collect::<Vec<_>>()),
            o => o.clone(),
        }
    }

    pub fn add(&mut self, o: Object) -> ObjRef {
        let r = self.alloc();
        self.set(r, o);
        r
    }

    /// Adds a stream, compressed when that makes it smaller.
    pub fn stream(&mut self, dict: Dict, data: Vec<u8>) -> ObjRef {
        self.add(packed(dict, data))
    }

    /// The object with the catalog.
    pub fn root(&self) -> ObjRef {
        self.doc.trailer().get(b"Root").and_then(|o| o.as_ref()).unwrap_or(ObjRef::new(0, 0))
    }

    pub fn catalog(&self) -> Dict {
        self.dict(self.root())
    }

    /// A dictionary in another one, and its reference if it has one.
    pub fn sub(&self, parent: &Dict, key: &[u8]) -> (Option<ObjRef>, Dict) {
        match parent.get(key) {
            Some(Object::Ref(r)) => (Some(*r), self.dict(*r)),
            Some(o) => (None, o.as_dict().cloned().unwrap_or_default()),
            None => (None, Dict::new()),
        }
    }

    /// Puts such a dictionary back.
    pub fn put(&mut self, parent: &mut Dict, key: &[u8], r: Option<ObjRef>, d: Dict) {
        match r {
            Some(r) => self.set(r, Object::from(d)),
            None => parent.set(key, Object::from(d)),
        }
    }

    /// A page as it is by now, if it is an object of its own.
    pub fn page(&self, i: usize) -> Option<(ObjRef, Dict)> {
        let r = self.doc.page_node(i).ok()?.id?;
        Some((r, self.dict(r)))
    }

    /// Draws something over a page, or under it. `content` gets the names of
    /// the things that it uses, given with the kind of resource that each is.
    pub fn draw(&mut self, page: usize, under: bool, things: &[(&[u8], Object)], content: impl Fn(&[String]) -> String) {
        let Some((id, mut d)) = self.page(page) else { return };
        let inherited = self.doc.page_node(page).ok().and_then(|n| n.resources.clone());
        let mut res = d.get(b"Resources").cloned().or(inherited).map(|o| self.resolve(&o)).and_then(|o| o.as_dict().cloned()).unwrap_or_default();
        let mut names = Vec::new();
        for (kind, thing) in things {
            let mut sub = res.get(kind).map(|o| self.resolve(o)).and_then(|o| o.as_dict().cloned()).unwrap_or_default();
            let known = sub.iter().find(|(k, v)| v.as_ref().is_some() && v.as_ref() == thing.as_ref() && k.as_bytes().starts_with(b"Mu")).map(|(k, _)| k.as_str().into_owned());
            let name = known.unwrap_or_else(|| (0..).map(|i| format!("Mu{i}")).find(|n| !sub.contains(n.as_bytes())).unwrap_or_default());
            sub.set(name.as_bytes(), thing.clone());
            res.set(kind, Object::from(sub));
            names.push(name);
        }
        let text = content(&names);
        // What the page leaves of its state does not reach what is drawn.
        let around = if under { [text + "q\n", "\nQ\n".into()] } else { ["q\n".into(), format!("\nQ\n{text}")] };
        let around = around.map(|t| self.piece(t));
        let mut contents = vec![Object::Ref(around[0])];
        match d.get(b"Contents") {
            Some(o @ Object::Ref(r)) => match self.get(*r) {
                Object::Array(a) => contents.extend(a.iter().cloned()),
                Object::Null => {}
                _ => contents.push(o.clone()),
            },
            Some(Object::Array(a)) => contents.extend(a.iter().cloned()),
            _ => {}
        }
        contents.push(Object::Ref(around[1]));
        d.set(b"Contents", Object::from(contents));
        d.set(b"Resources", Object::from(res));
        self.set(id, Object::from(d));
    }

    /// A stream of content: most pages are alike, so is what is put on them.
    fn piece(&mut self, t: String) -> ObjRef {
        if let Some(r) = self.pieces.get(&t) {
            return *r;
        }
        let r = self.stream(Dict::new(), t.clone().into_bytes());
        self.pieces.insert(t, r);
        r
    }

    /// The file with the changes after it, which keeps its signatures. One
    /// that nothing can be added to is written anew.
    pub fn append(self) -> Result<Vec<u8>> {
        if self.changes.is_empty() && !self.doc.was_repaired() {
            return Ok(self.doc.data().to_vec());
        }
        let list = |c: &HashMap<ObjRef, Object>| {
            let mut v: Vec<(ObjRef, Object)> = c.iter().map(|(r, o)| (*r, o.clone())).collect();
            v.sort_by_key(|(r, _)| r.num);
            v
        };
        match save_changes_info(self.doc, list(&self.changes), self.info, SaveMode::Incremental) {
            Err(_) if !self.doc.needs_password() => self.rewrite(WriteOptions::default()).map(Output::into_vec),
            r => r,
        }
    }

    /// The document as a new file, with what is in use only.
    pub fn rewrite(self, opts: WriteOptions) -> Result<Output> {
        if opts.linearize || opts.object_streams || self.info.is_some() {
            return save_changes_info(self.doc, self.changes.into_iter().collect(), self.info, SaveMode::Rewrite(opts)).map(Output::from_vec);
        }
        Ok(copy::edited(self.doc, &self.changes.into_iter().map(|(r, o)| (r.num, o)).collect(), opts))
    }
}

/// A stream, compressed when that makes it smaller.
pub fn packed(mut dict: Dict, data: Vec<u8>) -> Object {
    let z = crate::filter::flate_encode(&data, 6);
    let data = if z.len() < data.len() {
        dict.set(b"Filter", Object::name(b"FlateDecode"));
        z
    } else {
        data
    };
    dict.set(b"Length", Object::Int(data.len() as i64));
    Object::Stream(Arc::new(Stream { dict, raw: Bytes::from_vec(data), id: None }))
}

/// Another document that objects are taken over from.
pub struct Guest<'a> {
    pub from: &'a Document,
    /// The new numbers of its objects.
    pub map: HashMap<u32, ObjRef>,
    /// Objects that stay behind.
    pub without: HashSet<ObjRef>,
    /// What is added to the keys that lead to its tags.
    pub tags: i64,
}

impl<'a> Guest<'a> {
    pub fn new(from: &'a Document) -> Guest<'a> {
        Guest { from, map: HashMap::new(), without: HashSet::new(), tags: 0 }
    }

    /// An object with all that it leads to, but for pages that have no new
    /// number: they would bring the whole document along.
    pub fn take(&mut self, e: &mut Edit, o: &Object) -> Object {
        self.within(e, o, 0)
    }

    fn within(&mut self, e: &mut Edit, o: &Object, depth: u32) -> Object {
        if depth > 200 {
            return Object::Null;
        }
        match o {
            Object::Ref(r) => {
                if let Some(n) = self.map.get(&r.num) {
                    return Object::Ref(*n);
                }
                let inner = self.from.get(*r);
                if inner.is_null() || self.without.contains(r) || inner.as_dict().is_some_and(|d| d.is_type(b"Page") || d.is_type(b"Pages") || d.is_type(b"Catalog")) {
                    return Object::Null;
                }
                let n = e.alloc();
                self.map.insert(r.num, n);
                let made = self.within(e, &inner, depth + 1);
                e.set(n, made);
                Object::Ref(n)
            }
            Object::Array(a) => Object::Array(Arc::new(a.iter().map(|x| self.within(e, x, depth + 1)).collect())),
            Object::Dict(d) => Object::Dict(Arc::new(self.entries(e, d, depth))),
            Object::Stream(s) => {
                let mut d = s.dict.clone();
                d.remove(b"Length");
                let mut dict = self.entries(e, &d, depth);
                let raw = if self.from.is_encrypted() { Bytes::from_vec(self.from.stream_raw_decrypted(s)) } else { s.raw.clone() };
                dict.set(b"Length", Object::Int(raw.len() as i64));
                Object::Stream(Arc::new(Stream { dict, raw, id: None }))
            }
            _ => o.clone(),
        }
    }

    pub fn dict(&mut self, e: &mut Edit, d: &Dict) -> Dict {
        self.entries(e, d, 0)
    }

    fn entries(&mut self, e: &mut Edit, d: &Dict, depth: u32) -> Dict {
        let mut out = Dict::with_capacity(d.len());
        for (k, v) in d.iter() {
            let made = match k.as_bytes() {
                b"StructParent" | b"StructParents" => self.from.resolve(v).as_int().map_or(Object::Null, |n| Object::Int(n + self.tags)),
                // Names of places are known in their document only.
                b"Dest" | b"D" if k.as_bytes() == b"Dest" || d.get_name(b"S") == Some(b"GoTo") => {
                    let place = Some(self.from.resolve(v)).filter(|p| p.as_string().is_some() || p.as_name().is_some()).and_then(|p| self.from.named_place(&p));
                    self.within(e, place.as_ref().unwrap_or(v), depth + 1)
                }
                b"Kids" => match self.within(e, v, depth + 1) {
                    Object::Array(a) if a.iter().any(|o| o.is_null()) => Object::from(a.iter().filter(|o| !o.is_null()).cloned().collect::<Vec<_>>()),
                    o => o,
                },
                _ => self.within(e, v, depth + 1),
            };
            out.insert(k.clone(), made);
        }
        out
    }

    /// A page as a form that can be drawn anywhere.
    pub fn form(&mut self, e: &mut Edit, p: &Page) -> ObjRef {
        let mut d = Dict::new();
        d.set(b"Type", Object::name(b"XObject"));
        d.set(b"Subtype", Object::name(b"Form"));
        let b = p.crop_box();
        d.set(b"BBox", super::pages::numbers(&[b.x0, b.y0, b.x1, b.y1]));
        if let Some(r) = p.resources() {
            let r = self.dict(e, &r);
            d.set(b"Resources", Object::from(r));
        }
        if let Some(g) = p.dict().get(b"Group") {
            let g = self.take(e, g);
            d.set(b"Group", g);
        }
        e.stream(d, p.contents())
    }
}

/// A matrix as content has it, without the noise of the arithmetic.
pub fn matrix(m: &crate::geom::Matrix) -> String {
    [m.a, m.b, m.c, m.d, m.e, m.f].map(number).join(" ")
}

pub fn number(v: f32) -> String {
    let v = (v as f64 * 1e5).round() / 1e5;
    format!("{}", if v == 0.0 { 0.0 } else { v })
}
