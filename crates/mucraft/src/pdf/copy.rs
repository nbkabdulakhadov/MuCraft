//! Writes copies of documents with all cores: what can be reached from the
//! catalog is numbered anew, and each object is written on its own. Streams
//! that stay as they are go from the source to the file without a copy.

use super::document::Document;
use super::object::{Bytes, Dict, ObjRef, Object, Stream};
use super::writer::{process_stream, write_int, write_name, write_obj, WriteOptions};
use crate::codec::par_map;
use std::path::Path;

/// Streams from this size on are not copied.
const LENT: usize = 1 << 14;

enum Part {
    Text(Vec<u8>),
    Lent(Bytes),
}

/// A finished file, in pieces.
#[derive(Default)]
pub struct Output {
    parts: Vec<Part>,
    len: usize,
}

impl Output {
    pub fn from_vec(v: Vec<u8>) -> Output {
        Output { len: v.len(), parts: vec![Part::Text(v)] }
    }

    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub(super) fn text(&mut self, t: Vec<u8>) {
        self.push(Part::Text(t));
    }

    pub(super) fn lend(&mut self, b: Bytes) {
        self.push(Part::Lent(b));
    }

    fn push(&mut self, p: Part) {
        self.len += match &p {
            Part::Text(t) => t.len(),
            Part::Lent(b) => b.len(),
        };
        self.parts.push(p);
    }

    fn slices(&self) -> Vec<&[u8]> {
        self.parts.iter().map(|p| match p { Part::Text(t) => &t[..], Part::Lent(b) => b.as_slice() }).collect()
    }

    pub fn into_vec(mut self) -> Vec<u8> {
        if let [Part::Text(t)] = &mut self.parts[..] {
            return std::mem::take(t);
        }
        let mut v = Vec::with_capacity(self.len);
        self.slices().iter().for_each(|s| v.extend_from_slice(s));
        v
    }

    pub fn write_file(&self, path: impl AsRef<Path>) -> std::io::Result<()> {
        crate::util::file::write(path.as_ref(), &self.slices())
    }
}

/// An object to write, and the document whose references it has.
pub(super) struct Item<'a> {
    pub obj: &'a Object,
    pub doc: Option<&'a Document>,
}

/// The new number of a reference, 0 for one that leads nowhere.
pub(super) type Numbers<'a> = &'a (dyn Fn(ObjRef) -> u32 + Sync);

/// Writes an object with its references renumbered.
pub(super) fn put(out: &mut Vec<u8>, o: &Object, to: Numbers, depth: u32) {
    match o {
        Object::Ref(r) => match to(*r) {
            0 => out.extend_from_slice(b"null"),
            n => {
                write_int(out, n as i64);
                out.extend_from_slice(b" 0 R");
            }
        },
        Object::Array(a) if depth < 256 => {
            out.push(b'[');
            for (i, x) in a.iter().enumerate() {
                if i > 0 {
                    out.push(b' ');
                }
                put(out, x, to, depth + 1);
            }
            out.push(b']');
        }
        Object::Dict(d) if depth < 256 => put_dict(out, d, to, depth),
        Object::Array(_) | Object::Dict(_) => out.extend_from_slice(b"null"),
        _ => write_obj(out, o),
    }
}

pub(super) fn put_dict(out: &mut Vec<u8>, d: &Dict, to: Numbers, depth: u32) {
    out.extend_from_slice(b"<<");
    for (k, v) in d.iter() {
        // Keys without a value are left out.
        match v {
            Object::Null => continue,
            Object::Ref(r) if to(*r) == 0 => continue,
            _ => {}
        }
        write_name(out, k);
        out.push(b' ');
        put(out, v, to, depth + 1);
    }
    out.extend_from_slice(b">>");
}

/// The file with these objects, numbered from 1.
pub(super) fn file(items: &[Item], to: Numbers, root: &Object, info: Option<&Object>, opts: WriteOptions) -> Output {
    // Pieces with about the same amount of work.
    let weight = |i: &Item| 64 + i.obj.as_stream().map_or(0, |s| s.raw.len().min(if opts.compress || opts.decompress || s.id.is_some() && i.doc.is_some_and(|d| d.is_encrypted()) { usize::MAX } else { LENT }));
    let mut jobs: Vec<(usize, usize)> = Vec::new();
    let (mut from, mut sum) = (0, 0);
    for (i, x) in items.iter().enumerate() {
        sum += weight(x);
        if sum >= 1 << 18 {
            jobs.push((from, i + 1));
            (from, sum) = (i + 1, 0);
        }
    }
    if from < items.len() {
        jobs.push((from, items.len()));
    }
    let made = par_map(&jobs, |&(from, to_)| {
        let mut out = Output::default();
        let mut text = Vec::with_capacity(1 << 16);
        let mut offsets = Vec::with_capacity(to_ - from);
        for (i, x) in items[from..to_].iter().enumerate() {
            offsets.push(out.len + text.len());
            write_int(&mut text, (from + i + 1) as i64);
            text.extend_from_slice(b" 0 obj\n");
            match x.obj {
                Object::Stream(s) => {
                    let raw = match x.doc {
                        Some(d) if s.id.is_some() && d.is_encrypted() => Bytes::from_vec(d.stream_raw_decrypted(s)),
                        _ => s.raw.clone(),
                    };
                    let (dict, data) = process_stream(&opts, &Stream { dict: s.dict.clone(), raw, id: None });
                    put_dict(&mut text, &dict, to, 0);
                    text.extend_from_slice(b"\nstream\n");
                    if data.len() >= LENT {
                        out.push(Part::Text(std::mem::take(&mut text)));
                        out.push(Part::Lent(data));
                    } else {
                        text.extend_from_slice(&data);
                    }
                    text.extend_from_slice(b"\nendstream");
                }
                o => put(&mut text, o, to, 0),
            }
            text.extend_from_slice(b"\nendobj\n");
        }
        out.push(Part::Text(text));
        (out, offsets)
    });
    let mut out = Output::default();
    out.push(Part::Text(b"%PDF-1.7\n%\xE2\xE3\xCF\xD3\n".to_vec()));
    let n = items.len() + 1;
    let mut table = Vec::with_capacity(20 * n + 512);
    table.extend_from_slice(b"xref\n0 ");
    write_int(&mut table, n as i64);
    table.extend_from_slice(b"\n0000000000 65535 f \n");
    for (o, offsets) in made {
        for at in offsets {
            let mut v = at + out.len;
            let mut line = *b"0000000000 00000 n \n";
            for d in line[..10].iter_mut().rev() {
                *d = b'0' + (v % 10) as u8;
                v /= 10;
            }
            table.extend_from_slice(&line);
        }
        o.parts.into_iter().for_each(|p| out.push(p));
    }
    let start = out.len;
    let mut trailer = Dict::new();
    trailer.set(b"Size", Object::Int(n as i64));
    trailer.set(b"Root", root.clone());
    if let Some(i) = info {
        trailer.set(b"Info", i.clone());
    }
    // A fresh file ID, from the places of all objects and the first text.
    let mut seed = table.clone();
    if let Some(Part::Text(t)) = out.parts.get(1) {
        seed.extend_from_slice(&t[..t.len().min(1 << 16)]);
    }
    let id = crate::crypt::md5(&seed);
    trailer.set(b"ID", Object::from(vec![Object::string(&id), Object::string(&id)]));
    table.extend_from_slice(b"trailer\n");
    super::writer::write_dict(&mut table, &trailer);
    table.extend_from_slice(b"\nstartxref\n");
    write_int(&mut table, start as i64);
    table.extend_from_slice(b"\n%%EOF\n");
    out.push(Part::Text(table));
    out
}

/// The references in an object, in their order.
fn refs(o: &Object, out: &mut Vec<ObjRef>, depth: u32) {
    match o {
        Object::Ref(r) => out.push(*r),
        Object::Array(a) if depth < 256 => a.iter().for_each(|x| refs(x, out, depth + 1)),
        Object::Dict(d) if depth < 256 => d.iter().for_each(|(_, v)| refs(v, out, depth + 1)),
        // Lengths are written where they belong.
        Object::Stream(s) => s.dict.iter().filter(|(k, _)| k.as_bytes() != b"Length").for_each(|(_, v)| refs(v, out, depth + 1)),
        _ => {}
    }
}

/// Objects put in the place of others, or added, by their numbers.
pub type Changes = std::collections::HashMap<u32, Object>;

/// All that the catalog leads to, as a file of its own.
pub fn whole(doc: &Document, opts: WriteOptions) -> Output {
    edited(doc, &Changes::new(), opts)
}

/// The same with objects changed. New ones have numbers from the document's
/// count of objects on, and streams of them are as they are to be written.
pub fn edited(doc: &Document, changes: &Changes, opts: WriteOptions) -> Output {
    let (found, to, root, info) = reachable(doc, changes);
    let items: Vec<Item> = found.iter().map(|obj| Item { obj, doc: Some(doc) }).collect();
    let renumbered = |o: &Object| match o {
        Object::Ref(r) if to(*r) > 0 => Object::Ref(ObjRef::new(to(*r), 0)),
        _ => Object::Null,
    };
    let info = Some(renumbered(&info)).filter(|i| !i.is_null());
    file(&items, &*to, &renumbered(&root), info.as_ref(), opts)
}

/// Objects in their new order, which number from 1 each reference has then,
/// and the catalog and the information as the trailer has them.
type Reachable = (Vec<Object>, Box<dyn Fn(ObjRef) -> u32 + Sync>, Object, Object);

/// All objects that the catalog leads to.
pub(super) fn reachable(doc: &Document, changes: &Changes) -> Reachable {
    doc.load_all_object_streams();
    let get = |r: ObjRef| changes.get(&r.num).cloned().unwrap_or_else(|| doc.get(r));
    let mut seen = vec![0u32; changes.keys().map(|k| *k as usize + 1).max().unwrap_or(0).max(doc.object_count())];
    let mut found: Vec<Object> = Vec::new();
    let mut next: Vec<ObjRef> = Vec::new();
    let mut visit = |r: ObjRef, next: &mut Vec<ObjRef>, count: &mut u32| {
        if let Some(s) = seen.get_mut(r.num as usize).filter(|s| **s == 0) {
            *count += 1;
            *s = *count;
            next.push(r);
        }
    };
    let mut count = 0;
    let top = |n: &[u8]| doc.trailer().get(n).cloned().unwrap_or(Object::Null);
    let (root, info) = (top(b"Root"), top(b"Info"));
    for o in [&root, &info] {
        let mut v = Vec::new();
        refs(o, &mut v, 0);
        v.into_iter().for_each(|r| visit(r, &mut next, &mut count));
    }
    while !next.is_empty() {
        // Everything one step further, in pieces for all cores.
        let now = std::mem::take(&mut next);
        let parts: Vec<&[ObjRef]> = now.chunks(128).collect();
        for part in par_map(&parts, |p| {
            let mut to = Vec::new();
            let objs: Vec<Object> = p.iter().map(|r| get(*r)).collect();
            objs.iter().for_each(|o| refs(o, &mut to, 0));
            (objs, to)
        }) {
            found.extend(part.0);
            part.1.into_iter().for_each(|r| visit(r, &mut next, &mut count));
        }
    }
    // Objects that are missing get no number.
    let mut number = vec![0u32; found.len() + 1];
    let mut n = 0;
    for (i, o) in found.iter().enumerate() {
        if !o.is_null() {
            n += 1;
            number[i + 1] = n;
        }
    }
    found.retain(|o| !o.is_null());
    (found, Box::new(move |r: ObjRef| seen.get(r.num as usize).map_or(0, |s| number[*s as usize])), root, info)
}
