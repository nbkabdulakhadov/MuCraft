//! The smallest file with the same content: equal objects become one,
//! streams are compressed anew in the best way found, everything else goes
//! into object streams. Nothing that is shown changes.

use super::pages::Leaf;
use super::copy::{put, put_dict, Changes, Output};
use super::document::Document;
use super::object::{Bytes, Dict, ObjRef, Object, Stream};
use super::stream::{self, ImageCodec};
use super::writer::{write_dict, write_int};
use crate::codec::{par_map, png};
use crate::filter::{self, optimal::zlib_smallest};
use crate::render::colorspace::ColorSpace;
use std::collections::HashMap;
use std::sync::Arc;

/// How much work goes into it.
#[derive(Clone, Copy, PartialEq)]
pub enum Effort {
    /// Streams that are compressed stay as they are.
    Quick,
    /// Everything is compressed anew in the best way.
    Best,
}

/// What is done to make a file small.
#[derive(Clone, Copy, PartialEq)]
pub struct Passes {
    pub effort: Effort,
    /// Objects go into object streams.
    pub pack: bool,
    /// Equal objects become one.
    pub merge: bool,
    /// Images, and other streams, are compressed.
    pub images: bool,
    pub streams: bool,
}

impl From<Effort> for Passes {
    fn from(effort: Effort) -> Passes {
        Passes { effort, pack: true, merge: true, images: true, streams: true }
    }
}

impl Effort {
    /// How much text goes into an object stream.
    fn group(self) -> usize {
        if self == Effort::Best { 1 << 18 } else { 1 << 16 }
    }

    fn zlib(self, d: &[u8]) -> Vec<u8> {
        if self == Effort::Best { zlib_smallest(d) } else { filter::flate_encode(d, 6) }
    }
}

/// Whether an object may stand for others that are equal. What has a place
/// in a tree, or is looked at by which object it is, may not.
fn can_merge(o: &Object) -> bool {
    let d = match o {
        Object::Dict(d) => &**d,
        Object::Stream(s) => &s.dict,
        _ => return true,
    };
    let kind = d.get_name(b"Type").unwrap_or(b"");
    let single: &[&[u8]] = &[b"Page", b"Pages", b"Catalog", b"OCG", b"Annot", b"StructElem", b"StructTreeRoot", b"Outlines", b"Sig", b"SigRef", b"DocTimeStamp"];
    let place: &[&[u8]] = &[b"Parent", b"P", b"Popup", b"IRT", b"FT", b"Kids", b"Rect"];
    !single.contains(&kind) && !place.iter().any(|k| d.contains(k))
}

/// For each object the first one that is equal to it.
fn merge(objects: &[Object], to: &(dyn Fn(ObjRef) -> u32 + Sync)) -> Vec<u32> {
    // Streams by what is in them, which does not change. Only those as long
    // as others can be equal to them.
    let mut lengths: HashMap<usize, u32> = HashMap::new();
    objects.iter().filter_map(|o| o.as_stream()).for_each(|s| *lengths.entry(s.raw.len()).or_insert(0) += 1);
    let alone = |s: &Stream| lengths.get(&s.raw.len()) == Some(&1);
    let parts: Vec<(usize, &[Object])> = objects.chunks(256).enumerate().map(|(i, c)| (i * 256, c)).collect();
    let sums: Vec<[u8; 16]> = par_map(&parts, |(_, c)| c.iter().map(|o| o.as_stream().filter(|s| !alone(s)).map_or([0; 16], |s| crate::crypt::md5(&s.raw))).collect::<Vec<_>>()).concat();
    let free: Vec<bool> = objects.iter().map(|o| can_merge(o) && !o.as_stream().is_some_and(|s| alone(s))).collect();
    let mut first: Vec<u32> = (0..objects.len() as u32).collect();
    let mut count = usize::MAX;
    for _ in 0..30 {
        let now = |r: ObjRef| match to(r) {
            0 => 0,
            n => first[n as usize - 1] + 1,
        };
        let keys: Vec<[u8; 16]> = par_map(&parts, |(at, c)| {
            let mut text = Vec::new();
            c.iter()
                .enumerate()
                .map(|(i, o)| {
                    if !free[at + i] {
                        return [0; 16];
                    }
                    text.clear();
                    match o {
                        Object::Stream(s) => {
                            put_dict(&mut text, &s.dict, &now, 0);
                            text.extend_from_slice(&sums[at + i]);
                        }
                        o => put(&mut text, o, &now, 0),
                    }
                    crate::crypt::md5(&text)
                })
                .collect::<Vec<_>>()
        })
        .concat();
        let mut known: HashMap<[u8; 16], u32> = HashMap::with_capacity(keys.len());
        let mut next = Vec::with_capacity(keys.len());
        let mut n = 0;
        for (i, k) in keys.iter().enumerate() {
            next.push(if free[i] { *known.entry(*k).or_insert(i as u32) } else { i as u32 });
            n += (next[i] == i as u32) as usize;
        }
        first = next;
        // Equal parts make what uses them equal, too.
        if n == count {
            break;
        }
        count = n;
    }
    first
}

/// The rows of an image with a PNG filter: one for all rows, or the one
/// that looks best for each.
fn filtered(d: &[u8], row: usize, bpp: usize, how: Option<u8>) -> Vec<u8> {
    let Some(f) = how else { return png::filter_all(d, row, bpp) };
    let mut out = Vec::with_capacity(d.len() + d.len() / row + 1);
    let zero = vec![0u8; row];
    for (y, cur) in d.chunks_exact(row).enumerate() {
        let up = if y == 0 { &zero[..] } else { &d[(y - 1) * row..y * row] };
        out.push(f);
        for x in 0..row {
            let a = if x >= bpp { cur[x - bpp] } else { 0 };
            let c = if x >= bpp { up[x - bpp] } else { 0 };
            let b = up[x];
            out.push(cur[x].wrapping_sub(match f {
                1 => a,
                2 => b,
                3 => ((a as u16 + b as u16) / 2) as u8,
                _ => {
                    let p = a as i16 + b as i16 - c as i16;
                    let (pa, pb, pc) = ((p - a as i16).abs(), (p - b as i16).abs(), (p - c as i16).abs());
                    if pa <= pb && pa <= pc { a } else if pb <= pc { b } else { c }
                }
            }));
        }
    }
    out
}

/// A stream with its data as small as it gets.
fn tight(doc: &Document, s: &Stream, p: &Passes) -> (Dict, Bytes) {
    let effort = p.effort;
    let mut dict = s.dict.clone();
    let mut raw = s.raw.clone();
    let names: Vec<Vec<u8>> = match doc.dict_get(&dict, b"Filter") {
        Object::Name(n) => vec![n.as_bytes().to_vec()],
        Object::Array(a) => a.iter().filter_map(|x| doc.resolve(x).as_name().map(|n| n.to_vec())).collect(),
        _ => vec![],
    };
    let is_image = doc.dict_get(&dict, b"Subtype").is_name(b"Image");
    let stays = if is_image { !p.images } else { !p.streams };
    let packed = matches!(names.last().map(|n| &n[..]), Some(b"FlateDecode" | b"DCTDecode" | b"JPXDecode" | b"JBIG2Decode" | b"CCITTFaxDecode"));
    let outer = &names[..names.len().saturating_sub(1)];
    if stays || effort == Effort::Quick && packed && outer.iter().all(|n| matches!(&n[..], b"ASCII85Decode" | b"ASCIIHexDecode")) {
        if !stays && !outer.is_empty() {
            // What was compressed before it became text is kept.
            for n in outer {
                raw = Bytes::from_vec(if n == b"ASCII85Decode" { filter::ascii85_decode(&raw).0 } else { filter::ascii_hex_decode(&raw).0 });
            }
            dict.set(b"Filter", Object::name(names.last().unwrap()));
            if let Object::Array(a) = doc.dict_get(&dict, b"DecodeParms") {
                dict.set(b"DecodeParms", a.get(names.len() - 1).cloned().unwrap_or(Object::Null));
            }
        }
        dict.set(b"Length", Object::Int(raw.len() as i64));
        return (dict, raw);
    }
    let plain = |d: &mut Dict| {
        d.remove(b"Filter");
        d.remove(b"DecodeParms");
    };
    let source = Stream { dict: dict.clone(), raw: raw.clone(), id: None };
    match stream::decode(doc, &source, true) {
        // Pictures stay in their own format; what was put around them goes.
        Ok((data, Some(codec))) => {
            if names.len() > 1 && data.len() <= raw.len() && matches!(codec, ImageCodec::Dct { color_transform: None } | ImageCodec::Jpx) {
                plain(&mut dict);
                dict.set(b"Filter", Object::name(names.last().unwrap()));
                raw = Bytes::from_vec(data);
            }
        }
        Ok((data, None)) if !names.iter().any(|n| n == b"Crypt") => {
            // A filter has to be named, which takes some bytes, too.
            let old = if names.is_empty() { raw.len().saturating_sub(21) } else { raw.len() + 24 * (names.len() - 1) };
            let mut best = (old, None);
            let mut consider = |data: Vec<u8>, parms: Option<Dict>| {
                let size = data.len() + if parms.is_some() { 60 } else { 0 };
                if size < best.0 {
                    best = (size, Some((data, parms)));
                }
            };
            if data.len() > 8 {
                if effort == Effort::Quick {
                    consider(filter::flate_encode(&data, 7), None);
                } else {
                    ways(doc, &s.dict, &data).into_iter().for_each(|(d, p)| consider(zlib_smallest(&d), p));
                }
            }
            if let (_, Some((data, parms))) = best {
                plain(&mut dict);
                dict.set(b"Filter", Object::name(b"FlateDecode"));
                if let Some(p) = parms {
                    dict.set(b"DecodeParms", Object::from(p));
                }
                raw = Bytes::from_vec(data);
            }
        }
        _ => {}
    }
    dict.set(b"Length", Object::Int(raw.len() as i64));
    (dict, raw)
}

/// What may be compressed in place of some data: itself or, for images,
/// what is left after a prediction of each pixel.
fn ways(doc: &Document, d: &Dict, data: &[u8]) -> Vec<(Vec<u8>, Option<Dict>)> {
    let mut out = vec![(data.to_vec(), None)];
    let image = || {
        if !doc.dict_get(d, b"Subtype").is_name(b"Image") {
            return None;
        }
        let (w, h) = (doc.dict_get_int(d, b"Width")?, doc.dict_get_int(d, b"Height")?);
        let mask = doc.dict_get(d, b"ImageMask").as_bool() == Some(true);
        let bpc = if mask { 1 } else { doc.dict_get_int(d, b"BitsPerComponent").unwrap_or(8) };
        let cs = if mask { None } else { ColorSpace::load(doc, d.get(b"ColorSpace")?, None) };
        let n = cs.as_ref().map_or(1, |c| c.n());
        let row = (w as usize).checked_mul(n * bpc as usize)?.div_ceil(8);
        // Numbers of colours do not follow each other.
        let smooth = bpc >= 8 && !matches!(cs.as_deref(), Some(ColorSpace::Indexed { .. }));
        (w > 0 && h > 1 && (1..=16).contains(&bpc) && row > 0 && data.len() >= row * h as usize && n <= 32).then_some((w, h as usize, bpc, n, row, smooth))
    };
    let Some((w, h, bpc, n, row, smooth)) = image() else { return out };
    let data = &data[..row * h];
    let bpp = (n * bpc as usize).div_ceil(8);
    let hows: &[Option<u8>] = if smooth { &[None, Some(1), Some(2), Some(3), Some(4)] } else { &[Some(2), None] };
    // Bands from all over a large image tell enough about it.
    let bands: Vec<&[u8]> = if data.len() > 1 << 21 {
        let rows = (1 << 17) / row + 1;
        (0..8).map(|i| { let y = i * (h - rows.min(h)) / 7; &data[y * row..(y + rows).min(h) * row] }).collect()
    } else {
        vec![data]
    };
    let size_of = |how: Option<Option<u8>>| bands.iter().map(|b| match how {
        Some(f) => filter::flate_encode(&filtered(b, row, bpp, f), 5).len(),
        None => filter::flate_encode(b, 5).len(),
    }).sum::<usize>();
    let all: Vec<Option<Option<u8>>> = hows.iter().map(|h| Some(*h)).chain([None]).collect();
    let mut sizes = par_map(&all, |h| size_of(*h));
    let as_is = sizes.pop().unwrap_or(0);
    let Some((size, how)) = sizes.into_iter().zip(hows).min_by_key(|t| t.0) else { return out };
    if size < as_is + as_is / 50 {
        let mut p = Dict::new();
        p.set(b"Predictor", Object::Int(15));
        if n > 1 {
            p.set(b"Colors", Object::Int(n as i64));
        }
        if bpc != 8 {
            p.set(b"BitsPerComponent", Object::Int(bpc));
        }
        p.set(b"Columns", Object::Int(w));
        if size + size / 50 < as_is {
            out.clear();
        }
        out.push((filtered(data, row, bpp, *how), Some(p)));
    }
    out
}

/// Which plain objects are alike: they compress best side by side.
fn shape(o: &Object) -> Vec<u8> {
    match o {
        Object::Dict(d) => {
            let mut v = b"d".to_vec();
            for k in [&b"Type"[..], b"Subtype", b"S"] {
                v.extend_from_slice(d.get_name(k).unwrap_or(b""));
                v.push(0);
            }
            let mut keys: Vec<&[u8]> = d.iter().map(|k| k.0.as_bytes()).collect();
            keys.sort_unstable();
            keys.iter().for_each(|k| {
                v.extend_from_slice(k);
                v.push(0);
            });
            v
        }
        Object::Array(_) => b"a".to_vec(),
        _ => b"o".to_vec(),
    }
}

/// The document as a file that is as small as it gets.
pub fn smallest(doc: &Document, changes: &Changes, passes: impl Into<Passes>) -> Output {
    let p = passes.into();
    let effort = p.effort;
    let (found, to, root, info) = super::copy::reachable(doc, changes);
    // Streams as they are without encryption and without their old length.
    let parts: Vec<&[Object]> = found.chunks(64).collect();
    let objects: Vec<Object> = par_map(&parts, |p| {
        p.iter()
            .map(|o| match o {
                Object::Stream(s) => {
                    let mut dict = s.dict.clone();
                    dict.remove(b"Length");
                    // These name files and lengths that no longer are.
                    dict.remove(b"DL");
                    let raw = if s.id.is_some() && doc.is_encrypted() { Bytes::from_vec(doc.stream_raw_decrypted(s)) } else { s.raw.clone() };
                    Object::Stream(Arc::new(Stream { dict, raw, id: None }))
                }
                o => o.clone(),
            })
            .collect::<Vec<_>>()
    })
    .concat();
    // Those of the document are not needed any more.
    drop(parts);
    drop(found);
    let first = if p.merge { merge(&objects, &*to) } else { (0..objects.len() as u32).collect() };
    // The largest streams first: the last ones to start are short.
    let mut order: Vec<usize> = (0..objects.len()).filter(|&i| first[i] == i as u32 && objects[i].as_stream().is_some()).collect();
    order.sort_by_key(|&i| std::cmp::Reverse(objects[i].as_stream().map_or(0, |s| s.raw.len())));
    let made: HashMap<usize, Object> = par_map(&order, |&i| {
        let s = objects[i].as_stream().expect("a stream");
        let (dict, raw) = tight(doc, s, &p);
        (i, Object::Stream(Arc::new(Stream { dict, raw, id: None })))
    })
    .into_iter()
    .collect();
    let objects: Vec<Object> = objects.into_iter().enumerate().map(|(i, o)| made.get(&i).cloned().unwrap_or(o)).collect();
    // What was compressed in different ways may be equal now.
    let first: Vec<u32> = if effort == Effort::Best && p.merge {
        let again = merge(&objects, &|r| match to(r) {
            0 => 0,
            n => first[n as usize - 1] + 1,
        });
        first.iter().map(|f| again[*f as usize]).collect()
    } else {
        first
    };
    // Plain objects by what they are like, then the streams.
    let mut groups: HashMap<Vec<u8>, usize> = HashMap::new();
    let mut plain: Vec<(usize, usize)> = Vec::new();
    let mut streams: Vec<usize> = Vec::new();
    for (i, o) in objects.iter().enumerate().filter(|(i, _)| first[*i] == *i as u32) {
        if matches!(o, Object::Stream(_)) {
            streams.push(i);
        } else {
            let n = groups.len();
            plain.push((*groups.entry(shape(o)).or_insert(n), i));
        }
    }
    plain.sort();
    let mut number = vec![0u32; objects.len()];
    for (n, i) in plain.iter().map(|p| p.1).chain(streams.iter().copied()).enumerate() {
        number[i] = n as u32 + 1;
    }
    let new = |r: ObjRef| match to(r) {
        0 => 0,
        n => number[first[n as usize - 1] as usize],
    };
    // Text of the plain objects, in pieces for object streams.
    let chunks: Vec<&[(usize, usize)]> = plain.chunks(64).collect();
    let texts: Vec<Vec<u8>> = par_map(&chunks, |c| {
        c.iter()
            .map(|(_, i)| {
                let mut t = Vec::new();
                put(&mut t, &objects[*i], &new, 0);
                t
            })
            .collect::<Vec<_>>()
    })
    .concat();
    let mut packs: Vec<(usize, usize)> = Vec::new();
    let (mut from, mut size) = (0, 0);
    for (i, t) in texts.iter().enumerate().filter(|_| p.pack) {
        size += t.len() + 1;
        if size >= effort.group() || i + 1 == texts.len() {
            packs.push((from, i + 1));
            (from, size) = (i + 1, 0);
        }
    }
    let packed: Vec<Vec<u8>> = par_map(&packs, |&(a, b)| {
        let (mut head, mut body) = (Vec::new(), Vec::new());
        for (i, t) in texts[a..b].iter().enumerate() {
            write_int(&mut head, (a + i + 1) as i64);
            head.push(b' ');
            write_int(&mut head, body.len() as i64);
            head.push(b' ');
            body.extend_from_slice(t);
            body.push(b' ');
        }
        let n = head.len();
        head.append(&mut body);
        let z = effort.zlib(&head);
        let mut d = Dict::new();
        d.set(b"Type", Object::name(b"ObjStm"));
        d.set(b"N", Object::Int((b - a) as i64));
        d.set(b"First", Object::Int(n as i64));
        d.set(b"Filter", Object::name(b"FlateDecode"));
        d.set(b"Length", Object::Int(z.len() as i64));
        let mut out = Vec::with_capacity(z.len() + 128);
        write_dict(&mut out, &d);
        out.extend_from_slice(b"stream\n");
        out.extend_from_slice(&z);
        out.extend_from_slice(b"\nendstream");
        out
    });
    // The file: streams, then object streams, then the table.
    // The text of what is packed is in the packs.
    let texts = if p.pack { Vec::new() } else { texts };
    let mut out = Output::default();
    out.text(b"%PDF-1.5\n%\xE2\xE3\xCF\xD3\n".to_vec());
    let count = plain.len() + streams.len();
    // Kind, place, and number in the object stream.
    let mut table: Vec<(u8, u64, u64)> = vec![(0, 0, 0); count + 1];
    let open = |n: usize| {
        let mut t = Vec::with_capacity(256);
        write_int(&mut t, n as i64);
        t.extend_from_slice(b" 0 obj\n");
        t
    };
    for &i in &streams {
        let n = number[i] as usize;
        table[n] = (1, out.len() as u64, 0);
        let Object::Stream(s) = &objects[i] else { continue };
        let mut t = open(n);
        put_dict(&mut t, &s.dict, &new, 0);
        t.extend_from_slice(b"stream\n");
        out.text(t);
        out.lend(s.raw.clone());
        out.text(b"\nendstream\nendobj\n".to_vec());
    }
    for (i, text) in texts.iter().enumerate().filter(|_| !p.pack) {
        table[i + 1] = (1, out.len() as u64, 0);
        let mut t = open(i + 1);
        t.extend_from_slice(text);
        t.extend_from_slice(b"\nendobj\n");
        out.text(t);
    }
    for (k, (p, &(a, b))) in packed.into_iter().zip(&packs).enumerate() {
        let n = count + 1 + k;
        table.push((1, out.len() as u64, 0));
        for i in a..b {
            table[i + 1] = (2, n as u64, (i - a) as u64);
        }
        let mut t = open(n);
        t.extend_from_slice(&p);
        t.extend_from_slice(b"\nendobj\n");
        out.text(t);
    }
    let start = out.len();
    table.push((1, start as u64, 0));
    let wide = |m: u64| (1..=8).find(|b| *b == 8 || m < 1 << (8 * b)).unwrap_or(8);
    let (w2, w3) = (wide(table.iter().map(|t| t.1).max().unwrap_or(0)), wide(table.iter().map(|t| t.2).max().unwrap_or(0)));
    let mut rows = Vec::with_capacity(table.len() * (1 + w2 + w3));
    for (k, a, b) in &table {
        rows.push(*k);
        rows.extend_from_slice(&a.to_be_bytes()[8 - w2..]);
        rows.extend_from_slice(&b.to_be_bytes()[8 - w3..]);
    }
    let row = 1 + w2 + w3;
    let mut d = Dict::new();
    d.set(b"Type", Object::name(b"XRef"));
    d.set(b"Size", Object::Int(table.len() as i64));
    d.set(b"W", Object::from([1, w2, w3].map(|v| Object::Int(v as i64)).to_vec()));
    let refer = |o: &Object| match o {
        Object::Ref(r) if new(*r) > 0 => Object::Ref(ObjRef::new(new(*r), 0)),
        _ => Object::Null,
    };
    d.set(b"Root", refer(&root));
    let info = refer(&info);
    if !info.is_null() {
        d.set(b"Info", info);
    }
    let id = crate::crypt::md5(&rows);
    d.set(b"ID", Object::from(vec![Object::string(&id), Object::string(&id)]));
    let (a, b) = (effort.zlib(&rows), effort.zlib(&filtered(&rows, row, 1, Some(2))));
    if b.len() + 40 < a.len() {
        let mut p = Dict::new();
        p.set(b"Predictor", Object::Int(12));
        p.set(b"Columns", Object::Int(row as i64));
        d.set(b"DecodeParms", Object::from(p));
    }
    let z = if b.len() + 40 < a.len() { b } else { a };
    d.set(b"Filter", Object::name(b"FlateDecode"));
    d.set(b"Length", Object::Int(z.len() as i64));
    let mut t = open(table.len() - 1);
    write_dict(&mut t, &d);
    t.extend_from_slice(b"stream\n");
    t.extend_from_slice(&z);
    t.extend_from_slice(b"\nendstream\nendobj\nstartxref\n");
    write_int(&mut t, start as i64);
    t.extend_from_slice(b"\n%%EOF\n");
    out.text(t);
    out
}

/// Pages of a document, or all of them, in the smallest file.
pub fn pages(doc: &Document, which: Option<&[usize]>, effort: Effort) -> crate::error::Result<Output> {
    match which {
        None => Ok(smallest(doc, &Changes::new(), effort)),
        Some(p) => {
            let leaves: Vec<Leaf> = p.iter().map(|p| Leaf::copy(*p)).collect();
            let e = super::pages::gather(&[doc], &leaves, None)?;
            Ok(smallest(doc, &e.changes.into_iter().map(|(r, o)| (r.num, o)).collect(), effort))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Equal fonts become one, pages stay apart, data that is compressed
    /// badly gets smaller, and all reads as before.
    #[test]
    fn equal_objects_and_streams() {
        let text = |n: u32| format!("BT /F{n} 20 Tf 10 50 Td (Hello) Tj ET ").repeat(60);
        let image: String = (0..64 * 64).map(|i| format!("{:02X}", (i % 64 + i / 64) as u8)).collect();
        let mut objs = vec!["<< /Type /Catalog /Pages 2 0 R >>".to_string(), "<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 /MediaBox [0 0 200 100] >>".into()];
        for i in 0..2 {
            objs.push(format!("<< /Type /Page /Parent 2 0 R /Contents {} 0 R /Resources << /Font << /F1 {} 0 R >> /XObject << /I 11 0 R >> >> >>", 5 + i, 7 + i));
        }
        let t = text(1);
        objs.push(format!("<< /Length {} >>\nstream\n{t}\nendstream", t.len()));
        let hex: String = filter::flate_encode(t.as_bytes(), 1).iter().map(|b| format!("{b:02X}")).collect();
        objs.push(format!("<< /Filter [/ASCIIHexDecode /FlateDecode] /DecodeParms [null << /Predictor 1 >>] /Length {} >>\nstream\n{hex}\nendstream", hex.len()));
        for i in 0..2 {
            objs.push(format!("<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /FontDescriptor {} 0 R >>", 9 + i));
        }
        for _ in 0..2 {
            objs.push("<< /Type /FontDescriptor /FontName /Helvetica /Flags 32 /ItalicAngle 0 >>".into());
        }
        objs.push(format!("<< /Type /XObject /Subtype /Image /Width 64 /Height 64 /BitsPerComponent 8 /ColorSpace /DeviceGray /Filter /ASCIIHexDecode /Length {} >>\nstream\n{image}\nendstream", image.len()));
        let mut v = Vec::from("%PDF-1.7\n");
        let mut at = Vec::new();
        for (i, o) in objs.iter().enumerate() {
            at.push(v.len());
            v.extend(format!("{} 0 obj\n{o}\nendobj\n", i + 1).bytes());
        }
        let x = v.len();
        v.extend(format!("xref\n0 {}\n0000000000 65535 f \n", objs.len() + 1).bytes());
        at.iter().for_each(|a| v.extend(format!("{a:010} 00000 n \n").bytes()));
        v.extend(format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{x}\n%%EOF\n", objs.len() + 1).bytes());
        let size = v.len();
        let doc = Document::from_bytes(v).unwrap();
        for effort in [Effort::Quick, Effort::Best] {
            let out = pages(&doc, None, effort).unwrap().into_vec();
            assert!(out.len() < size / 5, "{} of {size}", out.len());
            let new = Document::from_bytes(out).unwrap();
            assert!(!new.was_repaired());
            assert_eq!(new.page_count(), 2);
            let font = |p: usize| new.page(p).unwrap().resources().and_then(|r| new.dict_get(&r, b"Font").as_dict().and_then(|f| f.get(b"F1").cloned())).and_then(|f| f.as_ref());
            assert!(font(0).is_some() && font(0) == font(1));
            assert_ne!(new.page_node(0).unwrap().id, new.page_node(1).unwrap().id);
            for p in 0..2 {
                assert_eq!(new.page(p).unwrap().contents(), doc.page(p).unwrap().contents());
            }
            let image = |d: &Document| d.page(0).unwrap().resources().and_then(|r| d.dict_get(&r, b"XObject").as_dict().and_then(|f| f.get(b"I").cloned())).and_then(|i| d.stream_data(&i));
            assert_eq!(image(&new), image(&doc));
        }
    }
}
