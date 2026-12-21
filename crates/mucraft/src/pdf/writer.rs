//! PDF writing: serialises objects copied (and renumbered) from one or more
//! source documents plus new or edited objects into a fresh, unencrypted
//! file. Used for `clean`, `merge` and form filling. Edits can instead be
//! appended as an incremental update ([`SaveMode::Incremental`]).

use super::copy::{self, Output};
use super::document::Document;
use super::object::{Bytes, Dict, Name, ObjRef, Object, Stream};
use crate::error::Result;
use crate::filter;
use std::collections::{HashMap, VecDeque};
use std::io::Write;
use std::sync::Arc;

#[derive(Debug, Clone, Copy, Default)]
pub struct WriteOptions {
    /// Decode streams whose filters are all general-purpose (keeps image codecs).
    pub decompress: bool,
    /// Flate-compress uncompressed streams.
    pub compress: bool,
    /// Pack objects into compressed object streams (with a cross-reference stream).
    pub object_streams: bool,
    /// Write a linearized file (first page first, with hint tables).
    pub linearize: bool,
}

pub struct PdfWriter {
    docs: Vec<Document>,
    maps: Vec<HashMap<ObjRef, u32>>,
    queue: VecDeque<(usize, ObjRef, u32)>,
    objs: Vec<Option<Object>>,
    /// Replacement objects for source references (edits).
    pub overrides: HashMap<(usize, ObjRef), Object>,
    opts: WriteOptions,
}

const GENERIC_FILTERS: &[&[u8]] = &[
    b"FlateDecode", b"Fl", b"LZWDecode", b"LZW", b"ASCII85Decode", b"A85", b"ASCIIHexDecode", b"AHx", b"RunLengthDecode", b"RL",
    b"BrotliDecode", b"Br",
];

impl PdfWriter {
    pub fn new(docs: Vec<Document>, opts: WriteOptions) -> Self {
        let n = docs.len();
        PdfWriter { docs, maps: vec![HashMap::new(); n], queue: VecDeque::new(), objs: vec![None], overrides: HashMap::new(), opts }
    }

    pub fn doc(&self, i: usize) -> &Document {
        &self.docs[i]
    }

    /// Allocates a new object number.
    pub fn alloc(&mut self) -> u32 {
        self.objs.push(None);
        (self.objs.len() - 1) as u32
    }

    pub fn set(&mut self, num: u32, o: Object) {
        if let Some(slot) = self.objs.get_mut(num as usize) {
            *slot = Some(o);
        }
    }

    /// Adds a new object, returning a reference to it.
    pub fn add(&mut self, o: Object) -> Object {
        let n = self.alloc();
        self.set(n, o);
        Object::Ref(ObjRef::new(n, 0))
    }

    /// New number for a source reference (queued for copying).
    pub fn map_ref(&mut self, di: usize, r: ObjRef) -> u32 {
        if let Some(&n) = self.maps[di].get(&r) {
            return n;
        }
        let n = self.alloc();
        self.maps[di].insert(r, n);
        self.queue.push_back((di, r, n));
        n
    }

    /// Copies an object from document `di`, remapping references.
    pub fn import(&mut self, di: usize, o: &Object) -> Object {
        self.import_depth(di, o, 0)
    }

    fn import_depth(&mut self, di: usize, o: &Object, depth: u32) -> Object {
        if depth > 256 {
            return Object::Null;
        }
        match o {
            Object::Ref(r) => {
                // Dangling references become null.
                let exists = self.overrides.contains_key(&(di, *r)) || !self.docs[di].get(*r).is_null();
                if !exists {
                    return Object::Null;
                }
                Object::Ref(ObjRef::new(self.map_ref(di, *r), 0))
            }
            Object::Array(a) => Object::Array(Arc::new(a.iter().map(|x| self.import_depth(di, x, depth + 1)).collect())),
            Object::Dict(d) => Object::Dict(Arc::new(self.import_dict(di, d, depth))),
            Object::Stream(s) => {
                // The length is written directly; an indirect /Length object
                // must not be copied.
                let mut sd = s.dict.clone();
                if matches!(sd.get(b"Length"), Some(Object::Ref(_))) {
                    let len = self.docs[di].resolve(sd.get(b"Length").unwrap()).as_int().unwrap_or(s.raw.len() as i64);
                    sd.set(b"Length", Object::Int(len));
                }
                let dict = self.import_dict(di, &sd, depth);
                let raw = if s.id.is_some() && self.docs[di].is_encrypted() { Bytes::from_vec(self.docs[di].stream_raw_decrypted(s)) } else { s.raw.clone() };
                let st = Object::Stream(Arc::new(Stream { dict, raw, id: None }));
                if depth == 0 {
                    st
                } else {
                    // Streams must be indirect objects.
                    let n = self.alloc();
                    self.set(n, st);
                    Object::Ref(ObjRef::new(n, 0))
                }
            }
            _ => o.clone(),
        }
    }

    fn import_dict(&mut self, di: usize, d: &Dict, depth: u32) -> Dict {
        let mut nd = Dict::with_capacity(d.len());
        for (k, v) in d.iter() {
            let v = self.import_depth(di, v, depth + 1);
            if !v.is_null() {
                nd.insert(k.clone(), v);
            }
        }
        nd
    }

    /// Copies everything still queued.
    pub fn drain(&mut self) {
        while let Some((di, r, n)) = self.queue.pop_front() {
            let src = match self.overrides.get(&(di, r)) {
                Some(o) => o.clone(),
                None => self.docs[di].get(r),
            };
            let o = self.import(di, &src);
            self.set(n, o);
        }
    }

    /// Serialises the file with catalog `root` (and optional info dict).
    pub fn write(&mut self, root: Object, info: Option<Object>) -> Vec<u8> {
        self.write_parts(root, info).into_vec()
    }

    /// The same, in pieces that can be written to a file at once.
    pub fn write_parts(&mut self, root: Object, info: Option<Object>) -> Output {
        self.drain();
        let sf = |s: &Stream| {
            let (d, b) = process_stream(&self.opts, s);
            (d, b.to_vec())
        };
        if self.opts.linearize {
            if let Some(v) = super::linearize::write_linearized(&self.objs, &root, info.as_ref(), &sf) {
                return Output::from_vec(v);
            }
        }
        if self.opts.object_streams {
            return Output::from_vec(super::linearize::write_object_streams(&self.objs, &root, info.as_ref(), &sf));
        }
        let items: Vec<copy::Item> = self.objs[1..].iter().map(|o| copy::Item { obj: o.as_ref().unwrap_or(&Object::Null), doc: None }).collect();
        copy::file(&items, &|r| r.num, &root, info.as_ref(), self.opts)
    }
}

fn filters_of(d: &Dict) -> Vec<Vec<u8>> {
    match d.get(b"Filter") {
        Some(Object::Name(n)) => vec![n.as_bytes().to_vec()],
        Some(Object::Array(a)) => a.iter().filter_map(|x| x.as_name().map(|n| n.to_vec())).collect(),
        _ => vec![],
    }
}

/// Applies decompress/compress options to a stream.
pub(super) fn process_stream(opts: &WriteOptions, s: &Stream) -> (Dict, Bytes) {
    let mut dict = s.dict.clone();
    let mut data = s.raw.clone();
    if opts.decompress {
        let filters = filters_of(&dict);
        if !filters.is_empty() && filters.iter().all(|f| GENERIC_FILTERS.contains(&f.as_slice())) {
            let tmp = Stream { dict: dict.clone(), raw: data.clone(), id: None };
            if let Ok(d) = super::stream::decode_direct(&tmp) {
                data = Bytes::from_vec(d);
                dict.remove(b"Filter");
                dict.remove(b"DecodeParms");
            }
        }
    }
    if opts.compress && data.len() > 32 && filters_of(&dict).is_empty() {
        let z = filter::flate_encode(&data, 6);
        if z.len() < data.len() {
            data = Bytes::from_vec(z);
            dict.set(b"Filter", Object::name(b"FlateDecode"));
            dict.remove(b"DecodeParms");
        }
    }
    dict.set(b"Length", Object::Int(data.len() as i64));
    (dict, data)
}

// ---------------------------------------------------------------------------
// Serialisation

pub fn write_obj(out: &mut Vec<u8>, o: &Object) {
    match o {
        Object::Null => out.extend_from_slice(b"null"),
        Object::Bool(b) => out.extend_from_slice(if *b { b"true" } else { b"false" }),
        Object::Int(i) => write_int(out, *i),
        Object::Real(r) => write_real(out, *r),
        Object::String(s) => write_string(out, s),
        Object::Name(n) => write_name(out, n),
        Object::Array(a) => {
            out.push(b'[');
            for (i, x) in a.iter().enumerate() {
                if i > 0 {
                    out.push(b' ');
                }
                write_obj(out, x);
            }
            out.push(b']');
        }
        Object::Dict(d) => write_dict(out, d),
        Object::Stream(s) => write_dict(out, &s.dict),
        Object::Ref(r) => {
            write_int(out, r.num as i64);
            out.push(b' ');
            write_int(out, r.gen as i64);
            out.extend_from_slice(b" R");
        }
    }
}

pub fn write_dict(out: &mut Vec<u8>, d: &Dict) {
    out.extend_from_slice(b"<<");
    for (k, v) in d.iter() {
        write_name(out, k);
        out.push(b' ');
        write_obj(out, v);
    }
    out.extend_from_slice(b">>");
}

/// An integer in decimal digits.
pub(super) fn write_int(out: &mut Vec<u8>, v: i64) {
    let mut d = [0u8; 20];
    let mut at = d.len();
    let mut n = v.unsigned_abs();
    loop {
        at -= 1;
        d[at] = b'0' + (n % 10) as u8;
        n /= 10;
        if n == 0 {
            break;
        }
    }
    if v < 0 {
        out.push(b'-');
    }
    out.extend_from_slice(&d[at..]);
}

fn write_real(out: &mut Vec<u8>, r: f64) {
    if !r.is_finite() {
        out.push(b'0');
        return;
    }
    if r == r.trunc() && r.abs() < 1e15 {
        return write_int(out, r as i64);
    }
    if r.abs() >= 1e9 {
        let s = format!("{r:.6}");
        out.extend_from_slice(s.trim_end_matches('0').trim_end_matches('.').as_bytes());
        return;
    }
    // Six decimals, for small numbers seven digits that count; without the
    // zeros at the end.
    let (mut n, mut one) = (6, 1_000_000i64);
    while n < 14 && r.abs() * (one as f64) < 1_000_000.0 {
        n += 1;
        one *= 10;
    }
    let v = (r.abs() * one as f64).round() as i64;
    if v == 0 {
        out.push(b'0');
        return;
    }
    if r < 0.0 {
        out.push(b'-');
    }
    write_int(out, v / one);
    let mut f = v % one;
    if f > 0 {
        while f % 10 == 0 {
            f /= 10;
            n -= 1;
        }
        out.push(b'.');
        let at = out.len();
        out.resize(at + n, b'0');
        for d in out[at..].iter_mut().rev() {
            *d = b'0' + (f % 10) as u8;
            f /= 10;
        }
    }
}

pub(super) fn write_name(out: &mut Vec<u8>, n: &Name) {
    let plain = |c: &u8| !(*c <= b' ' || *c >= 0x7F || matches!(c, b'#' | b'/' | b'(' | b')' | b'<' | b'>' | b'[' | b']' | b'{' | b'}' | b'%'));
    let b = n.as_bytes();
    out.push(b'/');
    if b.iter().all(plain) {
        return out.extend_from_slice(b);
    }
    for &c in b {
        if plain(&c) {
            out.push(c);
        } else {
            let _ = write!(out, "#{c:02X}");
        }
    }
}

fn write_string(out: &mut Vec<u8>, s: &[u8]) {
    let printable = s.iter().filter(|&&c| (32..127).contains(&c) || c == b'\n' || c == b'\r' || c == b'\t').count();
    if s.len() > 8 && printable * 10 < s.len() * 9 {
        out.push(b'<');
        for &c in s {
            let _ = write!(out, "{c:02X}");
        }
        out.push(b'>');
        return;
    }
    out.push(b'(');
    for &c in s {
        match c {
            b'(' | b')' | b'\\' => {
                out.push(b'\\');
                out.push(c);
            }
            b'\r' => out.extend_from_slice(b"\\r"),
            b'\n' => out.extend_from_slice(b"\\n"),
            32..=126 => out.push(c),
            _ => {
                let _ = write!(out, "\\{c:03o}");
            }
        }
    }
    out.push(b')');
}

// ---------------------------------------------------------------------------
// High-level operations

/// How edits to an existing document are saved.
#[derive(Debug, Clone, Copy)]
pub enum SaveMode {
    /// Append the changed objects (keeps the original bytes and signatures).
    Incremental,
    /// Rewrite the whole file (garbage-collected, unencrypted).
    Rewrite(WriteOptions),
}

/// Saves `doc` with objects replaced by `changes` (new objects may be
/// inlined: nested streams become indirect objects).
pub fn save_changes(doc: &Document, changes: Vec<(ObjRef, Object)>, mode: SaveMode) -> Result<Vec<u8>> {
    save_changes_info(doc, changes, None, mode)
}

/// The first number free for new objects in `doc`.
pub fn next_object_number(doc: &Document) -> u32 {
    (doc.trailer().get_int(b"Size").unwrap_or(0).max(0) as usize).max(doc.object_count()).max(1) as u32
}

/// Like [`save_changes`]; `changes` may also add objects (numbered from
/// [`next_object_number`]) and `info` replaces the trailer's /Info.
pub fn save_changes_info(doc: &Document, changes: Vec<(ObjRef, Object)>, info: Option<ObjRef>, mode: SaveMode) -> Result<Vec<u8>> {
    match mode {
        SaveMode::Incremental => {
            let mut iw = super::incremental::IncrementalWriter::new(doc)?;
            for (r, o) in changes {
                iw.update(r, o);
            }
            if let Some(r) = info {
                iw.set_info(r);
            }
            iw.write()
        }
        SaveMode::Rewrite(opts) => {
            let mut w = PdfWriter::new(vec![doc.clone()], opts);
            for (r, o) in changes {
                w.overrides.insert((0, r), o);
            }
            let root_src = doc.trailer().get(b"Root").cloned().unwrap_or(Object::Null);
            let root = w.import(0, &root_src);
            let info_src = info.map(Object::Ref).or_else(|| doc.trailer().get(b"Info").cloned());
            let info = info_src.map(|i| w.import(0, &i)).filter(|o| !o.is_null());
            Ok(w.write(root, info))
        }
    }
}

/// Rewrites a document (garbage-collected, renumbered, unencrypted).
/// With `pages`, only those pages (0-based) are kept.
pub fn clean(doc: &Document, pages: Option<&[usize]>, opts: WriteOptions) -> Result<Vec<u8>> {
    clean_parts(doc, pages, opts).map(Output::into_vec)
}

/// The same, in pieces that can be written to a file at once.
pub fn clean_parts(doc: &Document, pages: Option<&[usize]>, opts: WriteOptions) -> Result<Output> {
    match pages {
        None if !opts.linearize && !opts.object_streams => Ok(copy::whole(doc, opts)),
        None => {
            let mut w = PdfWriter::new(vec![doc.clone()], opts);
            let root_src = doc.trailer().get(b"Root").cloned().unwrap_or(Object::Null);
            let root = w.import(0, &root_src);
            let info = doc.trailer().get(b"Info").cloned().map(|i| w.import(0, &i)).filter(|o| !o.is_null());
            Ok(w.write_parts(root, info))
        }
        Some(p) => super::pages::arrange(doc, &p.iter().map(|p| super::pages::Leaf::copy(*p)).collect::<Vec<_>>(), opts),
    }
}

/// Builds a new document from pages of several documents.
pub fn merge(inputs: &[(Document, Vec<usize>)], opts: WriteOptions) -> Result<Vec<u8>> {
    merge_parts(inputs, opts).map(Output::into_vec)
}

/// The same, in pieces that can be written to a file at once.
pub fn merge_parts(inputs: &[(Document, Vec<usize>)], opts: WriteOptions) -> Result<Output> {
    let docs: Vec<Document> = inputs.iter().map(|(d, _)| d.clone()).collect();
    let mut w = PdfWriter::new(docs, opts);
    // Unselected pages, the old page tree and catalog must not be dragged in
    // through links or /Parent chains: map them to null.
    for (di, (doc, pages)) in inputs.iter().enumerate() {
        let keep: std::collections::HashSet<usize> = pages.iter().copied().collect();
        if let Some(r) = doc.trailer().get(b"Root").and_then(|o| o.as_ref()) {
            w.overrides.insert((di, r), Object::Null);
        }
        for i in 0..doc.page_count() {
            let Ok(node) = doc.page_node(i) else { continue };
            if !keep.contains(&i) {
                if let Some(r) = node.id {
                    w.overrides.insert((di, r), Object::Null);
                }
            }
            let mut parent = node.dict.get(b"Parent").and_then(|o| o.as_ref());
            let mut guard = 0;
            while let Some(pr) = parent {
                guard += 1;
                if guard > 64 || w.overrides.contains_key(&(di, pr)) {
                    break;
                }
                w.overrides.insert((di, pr), Object::Null);
                parent = doc.get(pr).as_dict().and_then(|d| d.get(b"Parent").and_then(|o| o.as_ref()));
            }
        }
    }
    let pages_num = w.alloc();
    let mut kids = Vec::new();
    for (di, (doc, pages)) in inputs.iter().enumerate() {
        for &pi in pages {
            let node = doc.page_node(pi)?.clone();
            let mut d = (*node.dict).clone();
            // Make inherited attributes explicit.
            if let Some(r) = &node.resources {
                d.set(b"Resources", r.clone());
            }
            if let Some(m) = &node.media_box {
                d.set(b"MediaBox", m.clone());
            }
            if let Some(c) = &node.crop_box {
                d.set(b"CropBox", c.clone());
            }
            if node.rotate != 0 {
                d.set(b"Rotate", Object::Int(node.rotate));
            }
            d.remove(b"Parent");
            // Annotations pointing at other pages (/P, /Dest) may drag those in; drop /P.
            let mut nd = match w.import(di, &Object::from(d)) {
                Object::Dict(x) => (*x).clone(),
                _ => Dict::new(),
            };
            nd.set(b"Parent", Object::Ref(ObjRef::new(pages_num, 0)));
            nd.set(b"Type", Object::name(b"Page"));
            let num = match node.id {
                Some(r) => {
                    // Reuse the mapping so links to this page resolve.
                    let n = w.map_ref(di, r);
                    w.queue.retain(|q| q.2 != n);
                    n
                }
                None => w.alloc(),
            };
            w.set(num, Object::from(nd));
            kids.push(Object::Ref(ObjRef::new(num, 0)));
        }
    }
    let count = kids.len() as i64;
    let mut pd = Dict::new();
    pd.set(b"Type", Object::name(b"Pages"));
    pd.set(b"Kids", Object::from(kids));
    pd.set(b"Count", Object::Int(count));
    w.set(pages_num, Object::from(pd));
    let mut cat = Dict::new();
    cat.set(b"Type", Object::name(b"Catalog"));
    cat.set(b"Pages", Object::Ref(ObjRef::new(pages_num, 0)));
    let root = w.add(Object::from(cat));
    Ok(w.write_parts(root, None))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers() {
        let w = |r: f64| {
            let mut v = Vec::new();
            write_obj(&mut v, &Object::Real(r));
            String::from_utf8(v).unwrap()
        };
        let want = [(0.5, "0.5"), (-1.25, "-1.25"), (0.00048828125, "0.0004882813"), (1.3333334, "1.333333"), (3.0, "3"), (-0.0000001, "-0.0000001"), (0.05f32 as f64, "0.05"), (1e-30, "0"), (123456.789, "123456.789")];
        for (r, s) in want {
            assert_eq!(w(r), s);
        }
    }

    #[test]
    fn serialise_objects() {
        let mut d = Dict::new();
        d.set(b"A B", Object::Real(1.5));
        d.set(b"S", Object::string(b"a(b)\\c"));
        d.set(b"R", Object::Ref(ObjRef::new(3, 0)));
        let mut out = Vec::new();
        write_dict(&mut out, &d);
        assert_eq!(out, b"<</A#20B 1.5/S (a\\(b\\)\\\\c)/R 3 0 R>>".to_vec());
    }
}
