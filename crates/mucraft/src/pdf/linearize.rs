//! Output layouts beyond plain object lists: compressed object streams with
//! a cross-reference stream (PDF 1.5), and linearized files ("fast web
//! view", ISO 32000-1 Annex F) with the first page first, a first-page
//! cross-reference section and the page offset and shared object hint
//! tables.

use super::object::{Dict, ObjRef, Object, Stream};
use super::writer::{write_dict, write_obj};
use std::collections::{HashMap, HashSet, VecDeque};
use std::io::Write;
use std::sync::Arc;

/// Turns a stream into its written dictionary and data.
pub type StreamFn<'a> = &'a dyn Fn(&Stream) -> (Dict, Vec<u8>);

fn refs_of(o: &Object, out: &mut Vec<u32>, skip_parent: bool) {
    match o {
        Object::Ref(r) => out.push(r.num),
        Object::Array(a) => a.iter().for_each(|x| refs_of(x, out, false)),
        Object::Dict(d) => {
            for (k, v) in d.iter() {
                if skip_parent && k.as_bytes() == b"Parent" {
                    continue;
                }
                refs_of(v, out, false);
            }
        }
        Object::Stream(s) => {
            for (_, v) in s.dict.iter() {
                refs_of(v, out, false);
            }
        }
        _ => {}
    }
}

fn renumber(o: &Object, map: &[u32]) -> Object {
    match o {
        Object::Ref(r) => Object::Ref(ObjRef::new(map.get(r.num as usize).copied().filter(|&n| n != 0).unwrap_or(0), 0)),
        Object::Array(a) => Object::Array(Arc::new(a.iter().map(|x| renumber(x, map)).collect())),
        Object::Dict(d) => {
            let mut nd = Dict::with_capacity(d.len());
            for (k, v) in d.iter() {
                nd.insert(k.clone(), renumber(v, map));
            }
            Object::Dict(Arc::new(nd))
        }
        Object::Stream(s) => {
            let mut nd = Dict::with_capacity(s.dict.len());
            for (k, v) in s.dict.iter() {
                nd.insert(k.clone(), renumber(v, map));
            }
            Object::Stream(Arc::new(Stream { dict: nd, raw: s.raw.clone(), id: None }))
        }
        _ => o.clone(),
    }
}

/// `n 0 obj … endobj` for an object.
fn object_bytes(num: u32, o: Option<&Object>, sf: StreamFn) -> Vec<u8> {
    let mut out = Vec::new();
    let _ = write!(out, "{num} 0 obj\n");
    match o {
        Some(Object::Stream(s)) => {
            let (dict, data) = sf(s);
            write_dict(&mut out, &dict);
            out.extend_from_slice(b"\nstream\n");
            out.extend_from_slice(&data);
            out.extend_from_slice(b"\nendstream");
        }
        Some(o) => write_obj(&mut out, o),
        None => out.extend_from_slice(b"null"),
    }
    out.extend_from_slice(b"\nendobj\n");
    out
}

fn file_id(data: &[u8]) -> Object {
    let id = crate::crypt::md5(&data[..data.len().min(1 << 20)]);
    Object::from(vec![Object::string(&id), Object::string(&id)])
}

const HEADER: &[u8] = b"%PDF-1.7\n%\xE2\xE3\xCF\xD3\n";

// ---------------------------------------------------------------------------
// Object streams

/// Writes `objs` (1-based; index 0 unused) with the non-stream objects
/// packed into object streams and a cross-reference stream.
pub fn write_object_streams(objs: &[Option<Object>], root: &Object, info: Option<&Object>, sf: StreamFn) -> Vec<u8> {
    let n = objs.len();
    let mut out = HEADER.to_vec();
    // (type, field 2, field 3) per object number.
    let mut entries: Vec<(u8, u64, u64)> = vec![(0, 0, 65535); n];
    let packable: Vec<usize> = (1..n).filter(|&i| !matches!(objs[i], Some(Object::Stream(_)))).collect();
    let mut next = n as u32;
    // Plain objects (streams) first.
    for i in 1..n {
        if matches!(objs[i], Some(Object::Stream(_))) {
            entries[i] = (1, out.len() as u64, 0);
            out.extend(object_bytes(i as u32, objs[i].as_ref(), sf));
        }
    }
    for chunk in packable.chunks(100) {
        let stm = next;
        next += 1;
        let mut head = Vec::new();
        let mut body = Vec::new();
        for (k, &i) in chunk.iter().enumerate() {
            let _ = write!(head, "{i} {} ", body.len());
            match &objs[i] {
                Some(o) => write_obj(&mut body, o),
                None => body.extend_from_slice(b"null"),
            }
            body.push(b'\n');
            entries[i] = (2, stm as u64, k as u64);
        }
        let first = head.len();
        head.extend(body);
        let z = crate::filter::flate_encode(&head, 6);
        let mut d = Dict::new();
        d.set(b"Type", Object::name(b"ObjStm"));
        d.set(b"N", Object::Int(chunk.len() as i64));
        d.set(b"First", Object::Int(first as i64));
        d.set(b"Filter", Object::name(b"FlateDecode"));
        d.set(b"Length", Object::Int(z.len() as i64));
        entries.push((1, out.len() as u64, 0));
        let _ = write!(out, "{stm} 0 obj\n");
        write_dict(&mut out, &d);
        out.extend_from_slice(b"\nstream\n");
        out.extend(z);
        out.extend_from_slice(b"\nendstream\nendobj\n");
    }
    // The cross-reference stream.
    let xnum = next;
    let xoff = out.len();
    entries.push((1, xoff as u64, 0));
    let size = entries.len();
    let w2 = (1..=8).find(|&b| (xoff as u64) < (1u64 << (8 * b))).unwrap_or(8).max((1..=8).find(|&b| (size as u64) < (1u64 << (8 * b))).unwrap_or(8));
    let mut data = Vec::with_capacity(size * (3 + w2));
    for &(t, a, b) in &entries {
        data.push(t);
        data.extend_from_slice(&a.to_be_bytes()[8 - w2..]);
        data.extend_from_slice(&(b as u16).to_be_bytes());
    }
    let z = crate::filter::flate_encode(&data, 6);
    let mut d = Dict::new();
    d.set(b"Type", Object::name(b"XRef"));
    d.set(b"Size", Object::Int(size as i64));
    d.set(b"W", Object::from(vec![Object::Int(1), Object::Int(w2 as i64), Object::Int(2)]));
    d.set(b"Root", root.clone());
    if let Some(i) = info {
        d.set(b"Info", i.clone());
    }
    d.set(b"ID", file_id(&out));
    d.set(b"Filter", Object::name(b"FlateDecode"));
    d.set(b"Length", Object::Int(z.len() as i64));
    let _ = write!(out, "{xnum} 0 obj\n");
    write_dict(&mut out, &d);
    out.extend_from_slice(b"\nstream\n");
    out.extend(z);
    out.extend_from_slice(b"\nendstream\nendobj\n");
    let _ = write!(out, "startxref\n{xoff}\n%%EOF\n");
    out
}

// ---------------------------------------------------------------------------
// Linearization

struct Bits {
    out: Vec<u8>,
    acc: u8,
    n: u8,
}

impl Bits {
    fn new() -> Bits {
        Bits { out: Vec::new(), acc: 0, n: 0 }
    }
    fn put(&mut self, v: u64, bits: u32) {
        for i in (0..bits).rev() {
            self.acc = (self.acc << 1) | ((v >> i) & 1) as u8;
            self.n += 1;
            if self.n == 8 {
                self.out.push(self.acc);
                self.acc = 0;
                self.n = 0;
            }
        }
    }
    fn flush(&mut self) {
        if self.n > 0 {
            self.out.push(self.acc << (8 - self.n));
            self.acc = 0;
            self.n = 0;
        }
    }
}

fn bits_for(v: u64) -> u32 {
    64 - v.leading_zeros()
}

/// Writes a linearized file; None when the document has no pages.
pub fn write_linearized(objs: &[Option<Object>], root: &Object, info: Option<&Object>, sf: StreamFn) -> Option<Vec<u8>> {
    let n = objs.len();
    let root_num = root.as_ref()?.num as usize;
    let cat = objs.get(root_num)?.as_ref()?.as_dict()?.clone();
    // Pages in order, and the page tree nodes.
    let mut pages: Vec<usize> = Vec::new();
    let mut tree: HashSet<usize> = HashSet::new();
    {
        let mut stack = vec![cat.get(b"Pages")?.as_ref()?.num as usize];
        let mut seen = HashSet::new();
        while let Some(x) = stack.pop() {
            if x >= n || !seen.insert(x) {
                continue;
            }
            let Some(d) = objs[x].as_ref().and_then(|o| o.as_dict()) else { continue };
            match d.get(b"Kids").and_then(|k| k.as_array()) {
                Some(kids) if !d.is_type(b"Page") => {
                    tree.insert(x);
                    for k in kids.iter().rev() {
                        if let Some(r) = k.as_ref() {
                            stack.push(r.num as usize);
                        }
                    }
                }
                _ => pages.push(x),
            }
        }
    }
    if pages.is_empty() {
        return None;
    }
    let page_set: HashSet<usize> = pages.iter().copied().collect();
    let stop = |x: usize| x == root_num || tree.contains(&x) || page_set.contains(&x);
    // Reachable objects from `start` (not crossing into pages, the tree or
    // the catalog), in breadth-first order.
    let reach = |start: Vec<usize>, skip: &HashSet<usize>| -> Vec<usize> {
        let mut order = Vec::new();
        let mut seen: HashSet<usize> = HashSet::new();
        let mut q: VecDeque<usize> = start.into_iter().collect();
        let first: HashSet<usize> = q.iter().copied().collect();
        while let Some(x) = q.pop_front() {
            if x == 0 || x >= n || !seen.insert(x) || skip.contains(&x) {
                continue;
            }
            if stop(x) && !first.contains(&x) {
                continue;
            }
            order.push(x);
            // The catalog's entries are followed only where asked for.
            if x == root_num {
                continue;
            }
            let mut r = Vec::new();
            if let Some(o) = &objs[x] {
                refs_of(o, &mut r, page_set.contains(&x));
            }
            q.extend(r.into_iter().map(|x| x as usize));
        }
        order
    };
    // Part 4: the catalog and what is needed to open the document.
    let mut doc_start = vec![root_num];
    for key in [&b"ViewerPreferences"[..], b"PageMode", b"Threads", b"OpenAction", b"AcroForm", b"Encrypt"] {
        if let Some(r) = cat.get(key) {
            let mut v = Vec::new();
            refs_of(r, &mut v, false);
            doc_start.extend(v.into_iter().map(|x| x as usize));
        }
    }
    // Pages named by the open action (a destination) stay in their sections.
    doc_start.retain(|&x| x == root_num || !stop(x));
    let use_outlines = cat.get_name(b"PageMode") == Some(b"UseOutlines");
    let none = HashSet::new();
    let part4 = reach(doc_start, &none);
    let in4: HashSet<usize> = part4.iter().copied().collect();
    // Objects of each page (and how many pages use each).
    let page_objs: Vec<Vec<usize>> = pages.iter().map(|&p| reach(vec![p], &in4)).collect();
    let mut users: HashMap<usize, usize> = HashMap::new();
    for set in &page_objs {
        for &o in set {
            *users.entry(o).or_insert(0) += 1;
        }
    }
    let mut part6 = page_objs[0].clone();
    // With /PageMode /UseOutlines the outlines are needed at once too.
    let mut outlines = 0..0;
    if use_outlines {
        if let Some(r) = cat.get(b"Outlines").and_then(|o| o.as_ref()) {
            let taken: HashSet<usize> = in4.iter().chain(part6.iter()).copied().collect();
            let o = reach(vec![r.num as usize], &taken);
            outlines = part6.len()..part6.len() + o.len();
            part6.extend(o);
        }
    }
    let in6: HashSet<usize> = part6.iter().copied().collect();
    let mut placed: HashSet<usize> = in4.iter().chain(in6.iter()).copied().collect();
    // Part 7: each other page with its private objects.
    let mut part7: Vec<Vec<usize>> = Vec::new();
    for set in &page_objs[1..] {
        let mut sec = Vec::new();
        for &o in set {
            if !placed.contains(&o) && (users.get(&o) == Some(&1) || page_set.contains(&o)) {
                sec.push(o);
            }
        }
        for &o in &sec {
            placed.insert(o);
        }
        part7.push(sec);
    }
    // Part 8: objects shared by several pages (not in the first page).
    let mut part8 = Vec::new();
    for set in &page_objs[1..] {
        for &o in set {
            if !placed.contains(&o) {
                placed.insert(o);
                part8.push(o);
            }
        }
    }
    // Part 9: the rest.
    let part9: Vec<usize> = (1..n).filter(|x| !placed.contains(x)).collect();

    // Numbering: the main section holds parts 7-9 (1..=m), the first-page
    // section the linearization dictionary, part 4, the hint stream and
    // part 6.
    let mut map = vec![0u32; n];
    let mut num = 0u32;
    for &o in part7.iter().flatten().chain(part8.iter()).chain(part9.iter()) {
        num += 1;
        map[o] = num;
    }
    let m = num;
    let lin_num = m + 1;
    num = lin_num;
    for &o in &part4 {
        num += 1;
        map[o] = num;
    }
    num += 1;
    let hint_num = num;
    for &o in &part6 {
        num += 1;
        map[o] = num;
    }
    let total = num;
    let body = |o: usize| object_bytes(map[o], objs[o].as_ref().map(|x| renumber(x, &map)).as_ref(), sf);
    let b4: Vec<Vec<u8>> = part4.iter().map(|&o| body(o)).collect();
    let b6: Vec<Vec<u8>> = part6.iter().map(|&o| body(o)).collect();
    let b7: Vec<Vec<Vec<u8>>> = part7.iter().map(|s| s.iter().map(|&o| body(o)).collect()).collect();
    let b8: Vec<Vec<u8>> = part8.iter().map(|&o| body(o)).collect();
    let b9: Vec<Vec<u8>> = part9.iter().map(|&o| body(o)).collect();
    let root_new = renumber(root, &map);
    let info_new = info.map(|i| renumber(i, &map));

    // Fixed-width numbers keep the first part's length independent of them.
    let pad = |v: usize| format!("{v:<10}");
    let lin_dict = |l: usize, ho: usize, hl: usize, e: usize, t: usize| -> Vec<u8> {
        format!("{lin_num} 0 obj\n<< /Linearized 1 /L {} /H [ {} {} ] /O {} /E {} /N {} /T {} >>\nendobj\n", pad(l), pad(ho), pad(hl), map[pages[0]], pad(e), pages.len(), pad(t)).into_bytes()
    };
    let id = {
        let mut seed = Vec::new();
        for b in b4.iter().chain(b6.iter()).take(64) {
            seed.extend_from_slice(b);
        }
        file_id(&seed)
    };
    let first_count = (total - lin_num + 1) as usize;
    let first_xref = |offs: &[usize], prev: usize| -> Vec<u8> {
        let mut x = format!("xref\n{lin_num} {first_count}\n").into_bytes();
        for &o in offs {
            let _ = write!(x, "{o:010} 00000 n \n");
        }
        let mut t = Dict::new();
        t.set(b"Size", Object::Int(total as i64 + 1));
        t.set(b"Root", root_new.clone());
        if let Some(i) = &info_new {
            t.set(b"Info", i.clone());
        }
        t.set(b"ID", id.clone());
        x.extend_from_slice(b"trailer\n");
        let mut td = Vec::new();
        write_dict(&mut td, &t);
        // The /Prev entry, padded, is appended by hand.
        td.truncate(td.len() - 2);
        x.extend(td);
        let _ = write!(x, "/Prev {} >>\nstartxref\n0\n%%EOF\n", pad(prev));
        x
    };
    let head_len = HEADER.len() + lin_dict(0, 0, 0, 0, 0).len() + first_xref(&vec![0; first_count], 0).len();
    let len4: usize = b4.iter().map(|b| b.len()).sum();

    // Offsets as if the hint stream were absent (as the hint tables use).
    let mut off: HashMap<usize, usize> = HashMap::new();
    let mut pos = head_len + len4;
    let start6 = pos;
    for (o, b) in part6.iter().zip(&b6) {
        off.insert(*o, pos);
        pos += b.len();
    }
    let end6 = pos;
    let mut page_len = vec![end6 - start6];
    let mut page_nobj = vec![part6.len()];
    for (sec, bs) in part7.iter().zip(&b7) {
        let s = pos;
        for (o, b) in sec.iter().zip(bs) {
            off.insert(*o, pos);
            pos += b.len();
        }
        page_len.push(pos - s);
        page_nobj.push(sec.len());
    }
    let start8 = pos;
    let mut len8 = Vec::new();
    for (o, b) in part8.iter().zip(&b8) {
        off.insert(*o, pos);
        pos += b.len();
        len8.push(b.len());
    }

    // Page offset hint table.
    let shared_index: HashMap<usize, usize> = part6.iter().enumerate().map(|(i, &o)| (o, i)).chain(part8.iter().enumerate().map(|(i, &o)| (o, part6.len() + i))).collect();
    let page_shared: Vec<Vec<usize>> = page_objs
        .iter()
        .enumerate()
        .map(|(i, set)| if i == 0 { Vec::new() } else { set.iter().filter(|o| in6.contains(o) || part8.contains(o)).filter_map(|o| shared_index.get(o).copied()).collect() })
        .collect();
    let mut h = Bits::new();
    let (min_nobj, max_nobj) = (*page_nobj.iter().min().unwrap(), *page_nobj.iter().max().unwrap());
    let (min_len, max_len) = (*page_len.iter().min().unwrap(), *page_len.iter().max().unwrap());
    let max_shared = page_shared.iter().map(|s| s.len()).max().unwrap_or(0);
    let max_id = page_shared.iter().flatten().copied().max().unwrap_or(0);
    let nb_nobj = bits_for((max_nobj - min_nobj) as u64);
    let nb_len = bits_for((max_len - min_len) as u64);
    let nb_shared = bits_for(max_shared as u64);
    let nb_id = bits_for(max_id as u64);
    h.put(min_nobj as u64, 32);
    h.put(off[&pages[0]] as u64, 32);
    h.put(nb_nobj as u64, 16);
    h.put(min_len as u64, 32);
    h.put(nb_len as u64, 16);
    h.put(0, 32); // least content stream offset
    h.put(0, 16);
    h.put(min_len as u64, 32); // content stream lengths: the page lengths
    h.put(nb_len as u64, 16);
    h.put(nb_shared as u64, 16);
    h.put(nb_id as u64, 16);
    h.put(0, 16); // numerator bits
    h.put(1, 16); // denominator
    for &v in &page_nobj {
        h.put((v - min_nobj) as u64, nb_nobj);
    }
    h.flush();
    for &v in &page_len {
        h.put((v - min_len) as u64, nb_len);
    }
    h.flush();
    for s in &page_shared {
        h.put(s.len() as u64, nb_shared);
    }
    h.flush();
    for s in &page_shared {
        for &id in s {
            h.put(id as u64, nb_id);
        }
    }
    h.flush();
    h.flush(); // numerators (0 bits)
    h.flush(); // content offsets (0 bits)
    for &v in &page_len {
        h.put((v - min_len) as u64, nb_len);
    }
    h.flush();
    let shared_at = h.out.len();
    // Shared object hint table: the first-page objects, then part 8.
    let group_lens: Vec<usize> = b6.iter().map(|b| b.len()).chain(len8.iter().copied()).collect();
    let min_g = group_lens.iter().copied().min().unwrap_or(0);
    let max_g = group_lens.iter().copied().max().unwrap_or(0);
    let nb_g = bits_for((max_g - min_g) as u64);
    h.put(part8.first().map(|&o| map[o] as u64).unwrap_or(0), 32);
    h.put(if part8.is_empty() { 0 } else { start8 as u64 }, 32);
    h.put(part6.len() as u64, 32);
    h.put((part6.len() + part8.len()) as u64, 32);
    h.put(0, 16); // objects per group: 1
    h.put(min_g as u64, 32);
    h.put(nb_g as u64, 16);
    for &g in &group_lens {
        h.put((g - min_g) as u64, nb_g);
    }
    h.flush();
    for _ in &group_lens {
        h.put(0, 1); // no MD5
    }
    h.flush();
    h.flush(); // objects per group (0 bits)
    // Outline hint table (a generic hint table) for outlines in part 6.
    let outline_at = h.out.len();
    if !outlines.is_empty() {
        let first = part6[outlines.start];
        h.put(map[first] as u64, 32);
        h.put(off[&first] as u64, 32);
        h.put(outlines.len() as u64, 32);
        h.put(b6[outlines.clone()].iter().map(|b| b.len()).sum::<usize>() as u64, 32);
    }
    let hint_data = h.out;
    let mut hd = Dict::new();
    hd.set(b"S", Object::Int(shared_at as i64));
    if !outlines.is_empty() {
        hd.set(b"O", Object::Int(outline_at as i64));
    }
    hd.set(b"Length", Object::Int(hint_data.len() as i64));
    let mut hint = format!("{hint_num} 0 obj\n").into_bytes();
    write_dict(&mut hint, &hd);
    hint.extend_from_slice(b"\nstream\n");
    hint.extend(hint_data);
    hint.extend_from_slice(b"\nendstream\nendobj\n");
    let hl = hint.len();

    // Real offsets.
    let hint_off = head_len + len4;
    let mut first_offs = vec![HEADER.len()];
    let mut p = head_len;
    for b in &b4 {
        first_offs.push(p);
        p += b.len();
    }
    first_offs.push(hint_off);
    p += hl;
    for b in &b6 {
        first_offs.push(p);
        p += b.len();
    }
    let e = p;
    let mut main_offs = vec![0usize; m as usize + 1];
    for (o, &v) in &off {
        if map[*o] <= m {
            main_offs[map[*o] as usize] = v + hl;
        }
    }
    let mut q = pos + hl;
    for (o, b) in part9.iter().zip(&b9) {
        main_offs[map[*o] as usize] = q;
        q += b.len();
    }
    let main_xref = q;
    let xhead = format!("xref\n0 {}\n", m + 1);
    let t = main_xref + xhead.len() - 1;
    let mut tail = xhead.into_bytes();
    tail.extend_from_slice(b"0000000000 65535 f \n");
    for &o in &main_offs[1..] {
        let _ = write!(tail, "{o:010} 00000 n \n");
    }
    let _ = write!(tail, "trailer\n<< /Size {} >>\nstartxref\n{}\n%%EOF\n", m + 1, HEADER.len() + lin_dict(0, 0, 0, 0, 0).len());
    let l = main_xref + tail.len();

    let mut out = Vec::with_capacity(l);
    out.extend_from_slice(HEADER);
    out.extend(lin_dict(l, hint_off, hl, e, t));
    out.extend(first_xref(&first_offs, main_xref));
    debug_assert_eq!(out.len(), head_len);
    for b in b4 {
        out.extend(b);
    }
    out.extend(hint);
    for b in b6 {
        out.extend(b);
    }
    for b in b7.into_iter().flatten() {
        out.extend(b);
    }
    for b in b8 {
        out.extend(b);
    }
    for b in b9 {
        out.extend(b);
    }
    debug_assert_eq!(out.len(), main_xref);
    out.extend(tail);
    Some(out)
}

#[cfg(test)]
mod tests {
    use crate::pdf::document::Document;
    use crate::pdf::writer::{clean, WriteOptions};

    /// Three pages sharing a font; the first has an annotation.
    fn sample() -> Document {
        let mut objs: Vec<String> = vec![
            "<< /Type /Catalog /Pages 2 0 R /PageMode /UseOutlines /Outlines 12 0 R >>".into(),
            "<< /Type /Pages /Kids [3 0 R 4 0 R 5 0 R] /Count 3 /MediaBox [0 0 200 200] >>".into(),
            "<< /Type /Page /Parent 2 0 R /Contents 6 0 R /Resources << /Font << /F1 9 0 R >> >> /Annots [10 0 R] >>".into(),
            "<< /Type /Page /Parent 2 0 R /Contents 7 0 R /Resources << /Font << /F1 9 0 R >> >> >>".into(),
            "<< /Type /Page /Parent 2 0 R /Contents 8 0 R /Resources << /Font << /F1 9 0 R >> >> >>".into(),
        ];
        for t in ["One", "Two", "Three"] {
            let c = format!("BT /F1 20 Tf 20 100 Td (Page {t}) Tj ET");
            objs.push(format!("<< /Length 11 0 R >>\nstream\n{c}\nendstream"));
        }
        objs.push("<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".into());
        objs.push("<< /Type /Annot /Subtype /Square /Rect [10 10 50 50] /C [1 0 0] >>".into());
        objs.push("24".into());
        objs.push("<< /Type /Outlines /First 13 0 R /Last 13 0 R /Count 1 >>".into());
        objs.push("<< /Title (Start) /Parent 12 0 R /Dest [3 0 R /Fit] >>".into());
        let mut out = b"%PDF-1.7\n".to_vec();
        let mut offs = Vec::new();
        for (i, o) in objs.iter().enumerate() {
            offs.push(out.len());
            out.extend_from_slice(format!("{} 0 obj\n{o}\nendobj\n", i + 1).as_bytes());
        }
        let x = out.len();
        out.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objs.len() + 1).as_bytes());
        for o in offs {
            out.extend_from_slice(format!("{o:010} 00000 n \n").as_bytes());
        }
        out.extend_from_slice(format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{x}\n%%EOF\n", objs.len() + 1).as_bytes());
        Document::from_bytes(out).unwrap()
    }

    fn texts(d: &Document) -> Vec<String> {
        (0..d.page_count()).map(|i| crate::text::extract_text(&d.page(i).unwrap()).trim().to_string()).collect()
    }

    #[test]
    fn object_streams_round_trip() {
        let doc = sample();
        let out = clean(&doc, None, WriteOptions { object_streams: true, ..Default::default() }).unwrap();
        assert!(out.windows(7).any(|w| w == b"/ObjStm") && out.windows(5).any(|w| w == b"/XRef"));
        let d2 = Document::from_bytes(out).unwrap();
        assert!(!d2.was_repaired());
        assert_eq!(texts(&d2), texts(&doc));
    }

    #[test]
    fn linearized_layout() {
        let doc = sample();
        let out = clean(&doc, None, WriteOptions { linearize: true, ..Default::default() }).unwrap();
        let d2 = Document::from_bytes(out.clone()).unwrap();
        assert!(!d2.was_repaired());
        assert_eq!(texts(&d2), texts(&doc));
        // The linearization dictionary comes first and describes the file.
        let head = String::from_utf8_lossy(&out[..200]).to_string();
        let lin = &head[head.find("<<").unwrap()..head.find(">>").unwrap()];
        let val = |k: &str| -> usize {
            let i = lin.find(&format!("/{k} ")).unwrap() + k.len() + 2;
            lin[i..].split_whitespace().next().unwrap().parse().unwrap()
        };
        assert_eq!(val("L"), out.len());
        assert_eq!(val("N"), 3);
        // /O is the first page, which starts the first-page section.
        let o = val("O");
        let first = d2.page_node(0).unwrap().id.unwrap();
        assert_eq!(first.num as usize, o);
        let page_at = String::from_utf8_lossy(&out).find(&format!("\n{o} 0 obj")).unwrap() + 1;
        assert!(page_at < val("E"));
        // /T points just before the main table's first entry.
        assert_eq!(&out[val("T") + 1..val("T") + 21], b"0000000000 65535 f \n");
        // The hint stream sits where /H says.
        let h = lin.find("/H [").unwrap() + 4;
        let ho: usize = lin[h..].split_whitespace().next().unwrap().parse().unwrap();
        assert!(String::from_utf8_lossy(&out[ho..ho + 40]).contains("/S "));
        // The first page's objects come before the other pages' ones.
        let text = String::from_utf8_lossy(&out);
        let p2 = d2.page_node(1).unwrap().id.unwrap().num;
        assert!(text.find(&format!("\n{p2} 0 obj")).unwrap() > val("E"));
    }
}
