//! Incremental updates (ISO 32000-1 §7.5.6): changed and new objects are
//! appended after the untouched original bytes, followed by a new
//! cross-reference section whose `/Prev` links to the previous one. The
//! byte ranges covered by existing digital signatures therefore stay intact.
//!
//! The new section has the same kind as the file's last one (a classic
//! table or a cross-reference stream). Objects of an encrypted file are
//! encrypted with the file's key.

use super::document::{Document, WriteCrypt};
use super::object::{Dict, ObjRef, Object, Stream};
use super::writer::{write_dict, write_obj};
use super::xref;
use crate::crypt::security::{self, CryptMethod};
use crate::error::{Error, Result};
use crate::filter;
use std::collections::BTreeMap;
use std::io::Write;
use std::sync::Arc;

pub struct IncrementalWriter<'a> {
    doc: &'a Document,
    /// Offset of the file's last cross-reference section.
    prev: u64,
    xref_stream: bool,
    next: u32,
    objs: BTreeMap<u32, (u16, Object)>,
    /// A new document information dictionary for the trailer.
    info: Option<ObjRef>,
}

impl<'a> IncrementalWriter<'a> {
    pub fn new(doc: &'a Document) -> Result<Self> {
        if doc.was_repaired() {
            return Err(Error::Unsupported("incremental update of a damaged file (rewrite it instead)".into()));
        }
        if doc.needs_password() {
            return Err(Error::Other("document is encrypted: password required".into()));
        }
        let data = doc.data();
        let prev = xref::find_startxref(data).ok_or_else(|| Error::Unsupported("no startxref: cannot append an update".into()))?;
        let mut p = prev as usize;
        while p < data.len() && data[p].is_ascii_whitespace() {
            p += 1;
        }
        let xref_stream = !data.get(p..).map(|d| d.starts_with(b"xref")).unwrap_or(false);
        let size = doc.trailer().get_int(b"Size").unwrap_or(0).max(0) as usize;
        let next = size.max(doc.object_count()).max(1) as u32;
        Ok(IncrementalWriter { doc, prev, xref_stream, next, objs: BTreeMap::new(), info: None })
    }

    pub fn doc(&self) -> &Document {
        self.doc
    }

    /// Replaces existing object `r` (its generation is kept).
    pub fn update(&mut self, r: ObjRef, o: Object) {
        let gen = self.doc.generation(r.num);
        self.objs.insert(r.num, (gen, o));
        // A number past the file's objects is a new object.
        if r.num >= self.next {
            self.next = r.num + 1;
        }
    }

    /// Points the trailer to a (new) document information dictionary.
    pub fn set_info(&mut self, r: ObjRef) {
        self.info = Some(r);
    }

    /// Adds a new object, returning its reference.
    pub fn add(&mut self, o: Object) -> ObjRef {
        let n = self.alloc();
        self.objs.insert(n, (0, o));
        ObjRef::new(n, 0)
    }

    /// Reserves a new object number (set it later with [`update`](Self::update)).
    pub fn alloc(&mut self) -> u32 {
        let n = self.next;
        self.next += 1;
        n
    }

    /// The pending value of object `r` (new or changed), else the original.
    pub fn get(&self, r: ObjRef) -> Object {
        match self.objs.get(&r.num) {
            Some((_, o)) => o.clone(),
            None => self.doc.get(r),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.objs.is_empty()
    }

    /// Streams nested inside other objects must be indirect: give them numbers.
    fn hoist_streams(&mut self) {
        let mut work: Vec<u32> = self.objs.keys().copied().collect();
        while let Some(n) = work.pop() {
            let Some((gen, o)) = self.objs.remove(&n) else { continue };
            let mut found = Vec::new();
            let o = hoist(&o, 0, &mut self.next, &mut found);
            self.objs.insert(n, (gen, o));
            for (num, s) in found {
                self.objs.insert(num, (0, s));
                work.push(num);
            }
        }
    }

    /// Appends the update and returns the whole file.
    pub fn write(self) -> Result<Vec<u8>> {
        Ok(self.write_with_offsets()?.0)
    }

    /// Like [`write`](Self::write), also returning each written object's offset.
    pub fn write_with_offsets(mut self) -> Result<(Vec<u8>, BTreeMap<u32, usize>)> {
        self.hoist_streams();
        let crypt = self.doc.write_crypt();
        let mut out = self.doc.data().to_vec();
        if !matches!(out.last(), Some(b'\n') | Some(b'\r')) {
            out.push(b'\n');
        }
        let start = out.len();
        let mut offsets = BTreeMap::new();
        for (&num, (gen, obj)) in &self.objs {
            let r = ObjRef::new(num, *gen);
            offsets.insert(num, out.len());
            let _ = write!(out, "{num} {gen} obj\n");
            let enc = crypt.as_ref().filter(|c| c.encrypt_dict.map(|e| e.num) != Some(num));
            match obj {
                Object::Stream(s) => {
                    let (dict, data) = self.stream_bytes(s, r, enc);
                    write_dict(&mut out, &dict);
                    out.extend_from_slice(b"\nstream\n");
                    out.extend_from_slice(&data);
                    out.extend_from_slice(b"\nendstream");
                }
                o => match enc {
                    Some(c) => write_obj(&mut out, &encrypt_strings(o, c, r, 0)),
                    None => write_obj(&mut out, o),
                },
            }
            out.extend_from_slice(b"\nendobj\n");
        }
        let old = self.doc.trailer();
        let mut trailer = Dict::new();
        for key in [&b"Root"[..], b"Info", b"Encrypt"] {
            if let Some(v) = old.get(key) {
                trailer.set(key, v.clone());
            }
        }
        if let Some(r) = self.info {
            trailer.set(b"Info", Object::Ref(r));
        }
        // Keep the permanent identifier, change the per-revision one.
        let id0 = old.get(b"ID").and_then(|i| i.as_array().and_then(|a| a.first().cloned()));
        let rev = crate::crypt::md5(&out[start..]);
        let id0 = id0.unwrap_or_else(|| Object::string(&rev));
        trailer.set(b"ID", Object::from(vec![id0, Object::string(&rev)]));
        trailer.set(b"Prev", Object::Int(self.prev as i64));
        if self.xref_stream {
            let xnum = self.next;
            let xoff = out.len();
            offsets.insert(xnum, xoff);
            let mut entries: Vec<(u32, usize, u16)> = self.objs.iter().map(|(&n, (g, _))| (n, offsets[&n], *g)).collect();
            entries.push((xnum, xoff, 0));
            let w = (1..=8).find(|&b| (xoff as u64) < (1u64 << (8 * b))).unwrap_or(8);
            let mut data = Vec::with_capacity(entries.len() * (3 + w));
            for &(_, off, gen) in &entries {
                data.push(1);
                data.extend_from_slice(&(off as u64).to_be_bytes()[8 - w..]);
                data.extend_from_slice(&gen.to_be_bytes());
            }
            let data = filter::flate_encode(&data, 6);
            trailer.set(b"Type", Object::name(b"XRef"));
            trailer.set(b"Size", Object::Int(xnum as i64 + 1));
            trailer.set(b"Index", Object::from(runs(&entries.iter().map(|e| e.0).collect::<Vec<_>>())));
            trailer.set(b"W", Object::from(vec![Object::Int(1), Object::Int(w as i64), Object::Int(2)]));
            trailer.set(b"Filter", Object::name(b"FlateDecode"));
            trailer.set(b"Length", Object::Int(data.len() as i64));
            let _ = write!(out, "{xnum} 0 obj\n");
            write_dict(&mut out, &trailer);
            out.extend_from_slice(b"\nstream\n");
            out.extend_from_slice(&data);
            out.extend_from_slice(b"\nendstream\nendobj\n");
            let _ = write!(out, "startxref\n{xoff}\n%%EOF\n");
        } else {
            let xoff = out.len();
            out.extend_from_slice(b"xref\n");
            let nums: Vec<u32> = self.objs.keys().copied().collect();
            let mut i = 0;
            while i < nums.len() {
                let mut j = i + 1;
                while j < nums.len() && nums[j] == nums[j - 1] + 1 {
                    j += 1;
                }
                let _ = write!(out, "{} {}\n", nums[i], j - i);
                for n in &nums[i..j] {
                    let _ = write!(out, "{:010} {:05} n \n", offsets[n], self.objs[n].0);
                }
                i = j;
            }
            trailer.set(b"Size", Object::Int(self.next as i64));
            out.extend_from_slice(b"trailer\n");
            write_dict(&mut out, &trailer);
            let _ = write!(out, "\nstartxref\n{xoff}\n%%EOF\n");
        }
        Ok((out, offsets))
    }

    /// Dictionary and (possibly encrypted) data of a stream written as object `r`.
    fn stream_bytes(&self, s: &Stream, r: ObjRef, crypt: Option<&WriteCrypt>) -> (Dict, Vec<u8>) {
        let mut dict = s.dict.clone();
        let data = match (s.id, crypt) {
            // The object's own unchanged data is already encrypted for it.
            (Some(id), _) if id == r => s.raw.to_vec(),
            (Some(_), _) => self.doc.stream_raw_decrypted(s),
            (None, _) => s.raw.to_vec(),
        };
        let data = match crypt {
            Some(c) if s.id != Some(r) => {
                let mut method = c.stream_method;
                if dict.is_type(b"XRef") || (!c.encrypt_metadata && dict.is_type(b"Metadata")) {
                    method = CryptMethod::None;
                }
                dict = match encrypt_strings(&Object::from(dict), c, r, 0) {
                    Object::Dict(d) => (*d).clone(),
                    _ => Dict::new(),
                };
                encrypt(method, &c.file_key, r, &data)
            }
            Some(c) => {
                dict = match encrypt_strings(&Object::from(dict), c, r, 0) {
                    Object::Dict(d) => (*d).clone(),
                    _ => Dict::new(),
                };
                data
            }
            None => data,
        };
        dict.set(b"Length", Object::Int(data.len() as i64));
        (dict, data)
    }
}

pub(super) fn encrypt(method: CryptMethod, file_key: &[u8], r: ObjRef, data: &[u8]) -> Vec<u8> {
    if method == CryptMethod::None {
        return data.to_vec();
    }
    let key = security::object_key(file_key, method, r.num, r.gen);
    let iv: [u8; 16] = crate::crypt::random_bytes(16).try_into().unwrap();
    security::encrypt_data(method, &key, iv, data)
}

pub(super) fn encrypt_strings(o: &Object, c: &WriteCrypt, r: ObjRef, depth: u32) -> Object {
    if c.string_method == CryptMethod::None || depth > 64 {
        return o.clone();
    }
    match o {
        Object::String(s) => Object::String(Arc::from(encrypt(c.string_method, &c.file_key, r, s))),
        Object::Array(a) => Object::Array(Arc::new(a.iter().map(|x| encrypt_strings(x, c, r, depth + 1)).collect())),
        Object::Dict(d) => {
            let mut nd = Dict::with_capacity(d.len());
            for (k, v) in d.iter() {
                nd.insert(k.clone(), encrypt_strings(v, c, r, depth + 1));
            }
            Object::Dict(Arc::new(nd))
        }
        _ => o.clone(),
    }
}

fn hoist(o: &Object, depth: u32, next: &mut u32, found: &mut Vec<(u32, Object)>) -> Object {
    if depth > 256 {
        return Object::Null;
    }
    match o {
        Object::Stream(_) if depth > 0 => {
            let n = *next;
            *next += 1;
            found.push((n, o.clone()));
            Object::Ref(ObjRef::new(n, 0))
        }
        Object::Stream(s) => {
            let dict = hoist_dict(&s.dict, depth, next, found);
            Object::Stream(Arc::new(Stream { dict, raw: s.raw.clone(), id: s.id }))
        }
        Object::Dict(d) => Object::Dict(Arc::new(hoist_dict(d, depth, next, found))),
        Object::Array(a) => Object::Array(Arc::new(a.iter().map(|x| hoist(x, depth + 1, next, found)).collect())),
        _ => o.clone(),
    }
}

fn hoist_dict(d: &Dict, depth: u32, next: &mut u32, found: &mut Vec<(u32, Object)>) -> Dict {
    let mut nd = Dict::with_capacity(d.len());
    for (k, v) in d.iter() {
        nd.insert(k.clone(), hoist(v, depth + 1, next, found));
    }
    nd
}

/// `/Index` pairs (first, count) for sorted object numbers.
fn runs(nums: &[u32]) -> Vec<Object> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < nums.len() {
        let mut j = i + 1;
        while j < nums.len() && nums[j] == nums[j - 1] + 1 {
            j += 1;
        }
        out.push(Object::Int(nums[i] as i64));
        out.push(Object::Int((j - i) as i64));
        i = j;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pdf::object::Bytes;
    use crate::pdf::writer::{PdfWriter, WriteOptions};

    fn sample() -> Vec<u8> {
        let mut w = PdfWriter::new(vec![], WriteOptions::default());
        let page_num = w.alloc();
        let pages = w.add(Object::Null);
        let mut pd = Dict::new();
        pd.set(b"Type", Object::name(b"Page"));
        pd.set(b"Parent", pages.clone());
        pd.set(b"MediaBox", Object::from(vec![Object::Int(0), Object::Int(0), Object::Int(200), Object::Int(100)]));
        w.set(page_num, Object::from(pd));
        let mut ps = Dict::new();
        ps.set(b"Type", Object::name(b"Pages"));
        ps.set(b"Kids", Object::from(vec![Object::Ref(ObjRef::new(page_num, 0))]));
        ps.set(b"Count", Object::Int(1));
        w.set(pages.as_ref().unwrap().num, Object::from(ps));
        let mut cat = Dict::new();
        cat.set(b"Type", Object::name(b"Catalog"));
        cat.set(b"Pages", pages);
        let root = w.add(Object::from(cat));
        w.write(root, None)
    }

    #[test]
    fn append_update_keeps_original_bytes() {
        let orig = sample();
        let doc = Document::from_bytes(orig.clone()).unwrap();
        let mut iw = IncrementalWriter::new(&doc).unwrap();
        let page = doc.page_node(0).unwrap().clone();
        let mut pd = (*page.dict).clone();
        let content = Object::Stream(Arc::new(Stream { dict: Dict::new(), raw: Bytes::from_vec(b"0 0 10 10 re f".to_vec()), id: None }));
        pd.set(b"Contents", content);
        pd.set(b"Rotate", Object::Int(90));
        iw.update(page.id.unwrap(), Object::from(pd));
        let out = iw.write().unwrap();
        assert!(out.starts_with(&orig));
        let d2 = Document::from_bytes(out).unwrap();
        assert!(!d2.was_repaired());
        let p = d2.page_node(0).unwrap();
        assert_eq!(p.rotate, 90);
        let c = d2.dict_get(&p.dict, b"Contents");
        assert_eq!(d2.decode_stream(c.as_stream().unwrap()).unwrap(), b"0 0 10 10 re f".to_vec());
        // A second update chains onto the first.
        let mut iw = IncrementalWriter::new(&d2).unwrap();
        let mut pd = (*p.dict).clone();
        pd.set(b"Rotate", Object::Int(180));
        iw.update(p.id.unwrap(), Object::from(pd));
        let d3 = Document::from_bytes(iw.write().unwrap()).unwrap();
        assert_eq!(d3.page_node(0).unwrap().rotate, 180);
        assert!(!d3.was_repaired());
    }

    #[test]
    fn index_runs() {
        let r = runs(&[3, 4, 5, 9, 11, 12]);
        let v: Vec<i64> = r.iter().map(|o| o.as_int().unwrap()).collect();
        assert_eq!(v, vec![3, 3, 9, 1, 11, 2]);
    }
}
