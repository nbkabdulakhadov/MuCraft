//! Cross-reference table loading (classic tables, xref streams, hybrid
//! files, incremental updates) and broken-file repair.

use super::lexer::{find_bytes, is_regular, is_whitespace, rfind_bytes, Lexer, Token};
use super::object::{Dict, ObjRef, Object};
use super::parser::{parse_dict_body, parse_indirect};
use crate::error::{syntax, Result};
use std::collections::HashSet;
use std::sync::Arc;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum XrefEntry {
    Free,
    InFile { offset: u64, gen: u16 },
    InStream { stm: u32, idx: u32 },
}

/// Maximum object number we accept (guards allocations from bogus /Size).
pub const MAX_OBJECTS: usize = 8 * 1024 * 1024;

pub struct XrefTable {
    pub entries: Vec<Option<XrefEntry>>,
    pub trailer: Dict,
    pub repaired: bool,
}

impl XrefTable {
    fn set_if_absent(&mut self, num: usize, e: XrefEntry) {
        if num >= MAX_OBJECTS {
            return;
        }
        if num >= self.entries.len() {
            self.entries.resize(num + 1, None);
        }
        if self.entries[num].is_none() {
            self.entries[num] = Some(e);
        }
    }
}

/// Locates the `startxref` value.
pub fn find_startxref(data: &[u8]) -> Option<u64> {
    let tail_start = data.len().saturating_sub(4096);
    let pos = rfind_bytes(&data[tail_start..], b"startxref")? + tail_start;
    let mut lex = Lexer::at(data, pos + 9);
    lex.read_uint()
}

/// Reads the whole xref chain starting at `startxref`. `decode` decodes an
/// xref stream's data (filters).
pub fn read_xref_chain(
    buf: &Arc<[u8]>,
    start: u64,
    header_offset: usize,
    decode: &dyn Fn(&super::object::Stream) -> Option<Vec<u8>>,
) -> Result<XrefTable> {
    let mut table = XrefTable { entries: Vec::new(), trailer: Dict::new(), repaired: false };
    let mut visited = HashSet::new();
    let mut pending: Vec<u64> = vec![start];
    let mut first = true;
    while let Some(mut off) = pending.pop() {
        if !visited.insert(off) || visited.len() > 1000 {
            continue;
        }
        if off as usize >= buf.len() {
            // Try relative to a junk-prefixed header.
            if header_offset > 0 && (off as usize + header_offset) < buf.len() {
                off += header_offset as u64;
            } else {
                return syntax("xref offset beyond end of file");
            }
        }
        let trailer = match read_section(buf, off as usize, &mut table, decode) {
            Ok(t) => t,
            Err(e) => {
                // Some files have offsets slightly off; try to find "xref" nearby.
                let lo = (off as usize).saturating_sub(64);
                let hi = (off as usize + 64).min(buf.len());
                match find_bytes(&buf[..hi], b"xref", lo) {
                    Some(p) if p != off as usize => read_section(buf, p, &mut table, decode)?,
                    _ => return Err(e),
                }
            }
        };
        // Hybrid file: /XRefStm entries take precedence over the /Prev section.
        let prev = trailer.get_int(b"Prev");
        let xrefstm = trailer.get_int(b"XRefStm");
        if first {
            table.trailer = trailer.clone();
            first = false;
        } else {
            // Fill in keys missing from the newest trailer.
            for (k, v) in trailer.iter() {
                if !table.trailer.contains(k.as_bytes()) && k.as_bytes() != b"Prev" && k.as_bytes() != b"XRefStm" {
                    table.trailer.insert(k.clone(), v.clone());
                }
            }
        }
        if let Some(p) = prev {
            if p >= 0 {
                pending.push(p as u64);
            }
        }
        if let Some(x) = xrefstm {
            if x >= 0 && !visited.contains(&(x as u64)) {
                visited.insert(x as u64);
                let _ = read_section(buf, x as usize, &mut table, decode);
            }
        }
    }
    Ok(table)
}

/// Reads one section (table or stream) at `off`; returns its trailer dict.
fn read_section(
    buf: &Arc<[u8]>,
    off: usize,
    table: &mut XrefTable,
    decode: &dyn Fn(&super::object::Stream) -> Option<Vec<u8>>,
) -> Result<Dict> {
    let data: &[u8] = buf;
    let mut lex = Lexer::at(data, off);
    lex.skip_ws();
    if data[lex.pos..].starts_with(b"xref") {
        lex.pos += 4;
        read_table(data, &mut lex, table)
    } else {
        read_xref_stream(buf, lex.pos, table, decode)
    }
}

fn read_table(data: &[u8], lex: &mut Lexer<'_>, table: &mut XrefTable) -> Result<Dict> {
    loop {
        lex.skip_ws();
        if data[lex.pos..].starts_with(b"trailer") {
            lex.pos += 7;
            break;
        }
        let Some(start) = lex.read_uint() else {
            // Missing trailer keyword: maybe directly a dict.
            lex.skip_ws();
            if data[lex.pos..].starts_with(b"<<") {
                break;
            }
            return syntax("bad xref subsection header");
        };
        let Some(count) = lex.read_uint() else {
            return syntax("bad xref subsection count");
        };
        if start as usize >= MAX_OBJECTS || count as usize > MAX_OBJECTS {
            return syntax("xref subsection too large");
        }
        // Skip to end of line.
        let mut p = lex.pos;
        while p < data.len() && (data[p] == b' ' || data[p] == b'\t') {
            p += 1;
        }
        while p < data.len() && (data[p] == b'\r' || data[p] == b'\n') {
            p += 1;
        }
        // The head of the free list is object 0, also in a table that is
        // said to begin with object 1.
        let start = if start == 1 && data[p..].starts_with(b"0000000000 65535 f") { 0 } else { start };
        // Fast path: fixed 20-byte entries.
        for i in 0..count as usize {
            let num = start as usize + i;
            if p + 18 > data.len() {
                return syntax("truncated xref table");
            }
            let line = &data[p..(p + 20).min(data.len())];
            let (entry, consumed) = if line.len() >= 18
                && line[10] == b' '
                && line[16] == b' '
                && line[..10].iter().all(|c| c.is_ascii_digit())
            {
                let offset = line[..10].iter().fold(0u64, |a, &c| a * 10 + (c - b'0') as u64);
                let gen = line[11..16].iter().fold(0u32, |a, &c| a * 10 + (c.wrapping_sub(b'0') as u32 % 10));
                let kind = line[17];
                // entry is 20 bytes normally; tolerate 19 / 21.
                let mut q = p + 18;
                while q < data.len() && q < p + 21 && (data[q] == b' ' || data[q] == b'\r' || data[q] == b'\n') {
                    q += 1;
                }
                (make_entry(offset, gen, kind), q - p)
            } else {
                // Slow path: token based.
                let mut l = Lexer::at(data, p);
                let o = l.read_uint();
                let g = l.read_uint();
                l.skip_ws();
                let k = l.peek_byte();
                match (o, g, k) {
                    (Some(o), Some(g), Some(k @ (b'n' | b'f'))) => {
                        l.pos += 1;
                        (make_entry(o, g as u32, k), l.pos - p)
                    }
                    _ => {
                        // Subsection shorter than announced.
                        lex.pos = p;
                        break;
                    }
                }
            };
            if num < MAX_OBJECTS {
                // Object 0 is always free; some writers botch it.
                let e = if num == 0 { XrefEntry::Free } else { entry };
                table.set_if_absent(num, e);
            }
            p += consumed;
            lex.pos = p;
        }
        lex.pos = p;
    }
    lex.skip_ws();
    match lex.next_token() {
        Token::DictOpen => parse_dict_body(lex, 0),
        _ => syntax("missing trailer dictionary"),
    }
}

fn make_entry(offset: u64, gen: u32, kind: u8) -> XrefEntry {
    if kind == b'n' && offset > 0 {
        XrefEntry::InFile { offset, gen: gen.min(65535) as u16 }
    } else {
        XrefEntry::Free
    }
}

fn read_xref_stream(
    buf: &Arc<[u8]>,
    off: usize,
    table: &mut XrefTable,
    decode: &dyn Fn(&super::object::Stream) -> Option<Vec<u8>>,
) -> Result<Dict> {
    let io = parse_indirect(buf, off, &|_| None)?;
    let Object::Stream(stm) = io.obj else {
        return syntax("xref offset does not point to an xref stream");
    };
    let dict = &stm.dict;
    let w = match dict.get(b"W").and_then(|o| o.as_array()) {
        Some(a) if a.len() >= 3 => [
            a[0].as_int().unwrap_or(0).clamp(0, 8) as usize,
            a[1].as_int().unwrap_or(0).clamp(0, 8) as usize,
            a[2].as_int().unwrap_or(0).clamp(0, 8) as usize,
        ],
        _ => return syntax("xref stream without /W"),
    };
    let size = dict.get_int(b"Size").unwrap_or(0).clamp(0, MAX_OBJECTS as i64) as u64;
    let index: Vec<(u64, u64)> = match dict.get(b"Index").and_then(|o| o.as_array()) {
        Some(a) => a
            .chunks(2)
            .filter_map(|c| {
                if c.len() == 2 {
                    Some((c[0].as_int()?.max(0) as u64, c[1].as_int()?.max(0) as u64))
                } else {
                    None
                }
            })
            .collect(),
        None => vec![(0, size)],
    };
    let data = decode(&stm).unwrap_or_default();
    let row = w[0] + w[1] + w[2];
    if row == 0 {
        return syntax("xref stream /W is all zeros");
    }
    let read = |p: usize, n: usize| -> u64 { data[p..p + n].iter().fold(0u64, |a, &b| (a << 8) | b as u64) };
    let mut p = 0usize;
    'outer: for (start, count) in index {
        for i in 0..count {
            if p + row > data.len() {
                break 'outer;
            }
            let t = if w[0] == 0 { 1 } else { read(p, w[0]) };
            let f2 = read(p + w[0], w[1]);
            let f3 = read(p + w[0] + w[1], w[2]);
            p += row;
            let num = (start + i) as usize;
            let e = match t {
                0 => XrefEntry::Free,
                1 => {
                    if f2 == 0 {
                        XrefEntry::Free
                    } else {
                        XrefEntry::InFile { offset: f2, gen: f3.min(65535) as u16 }
                    }
                }
                2 => XrefEntry::InStream { stm: f2.min(u32::MAX as u64) as u32, idx: f3.min(u32::MAX as u64) as u32 },
                _ => continue, // reserved types: ignore (treated as null)
            };
            table.set_if_absent(num, e);
        }
    }
    let mut trailer = stm.dict.clone();
    // The xref stream itself is not encrypted, nor does it need these keys later.
    trailer.remove(b"Filter");
    trailer.remove(b"DecodeParms");
    trailer.remove(b"Length");
    Ok(trailer)
}

/// Scans the whole file for `num gen obj` definitions and trailers.
/// Returns entries for directly stored objects, the merged trailer, and the
/// object numbers of object streams found (their contents are registered by
/// the caller, which can decode streams).
pub fn repair_scan(buf: &Arc<[u8]>) -> (XrefTable, Vec<u32>) {
    let data: &[u8] = buf;
    let mut table = XrefTable { entries: Vec::new(), trailer: Dict::new(), repaired: true };
    let mut objstms = Vec::new();
    let mut found: Vec<(usize, usize, u16)> = Vec::new(); // (num, offset, gen)
    let mut trailers: Vec<Dict> = Vec::new();
    let mut i = 0usize;
    while let Some(p) = find_bytes(data, b"obj", i) {
        i = p + 3;
        // Must be followed by a delimiter/whitespace and not be part of "endobj".
        if p >= 3 && &data[p - 3..p] == b"end" {
            continue;
        }
        if let Some(&c) = data.get(p + 3) {
            if is_regular(c) {
                continue;
            }
        }
        // Walk back over whitespace, gen digits, whitespace, num digits.
        let mut q = p;
        while q > 0 && is_whitespace(data[q - 1]) {
            q -= 1;
        }
        let gen_end = q;
        while q > 0 && data[q - 1].is_ascii_digit() {
            q -= 1;
        }
        if q == gen_end || gen_end - q > 5 {
            continue;
        }
        let gen_start = q;
        while q > 0 && is_whitespace(data[q - 1]) {
            q -= 1;
        }
        if q == gen_start {
            continue;
        }
        let num_end = q;
        while q > 0 && data[q - 1].is_ascii_digit() {
            q -= 1;
        }
        if q == num_end || num_end - q > 10 {
            continue;
        }
        let num = data[q..num_end].iter().fold(0usize, |a, &c| a.saturating_mul(10).saturating_add((c - b'0') as usize));
        let gen = data[gen_start..gen_end].iter().fold(0u32, |a, &c| a * 10 + (c - b'0') as u32);
        if num >= MAX_OBJECTS || num == 0 {
            continue;
        }
        found.push((num, q, gen.min(65535) as u16));
        // Peek at the object to see whether it is an object stream (cheap check of the dict).
        let mut lex = Lexer::at(data, p + 3);
        lex.skip_ws();
        if data[lex.pos..].starts_with(b"<<") {
            let dict_end = find_bytes(data, b">>", lex.pos).unwrap_or(lex.pos);
            let hay = &data[lex.pos..(dict_end + 2).min(data.len()).min(lex.pos + 4096)];
            if find_bytes(hay, b"/ObjStm", 0).is_some() {
                objstms.push(num as u32);
            }
        }
    }
    // Later definitions win.
    for (num, off, gen) in &found {
        if *num >= table.entries.len() {
            table.entries.resize(num + 1, None);
        }
        table.entries[*num] = Some(XrefEntry::InFile { offset: *off as u64, gen: *gen });
    }
    // Trailers.
    let mut j = 0usize;
    while let Some(p) = find_bytes(data, b"trailer", j) {
        j = p + 7;
        let mut lex = Lexer::at(data, p + 7);
        if let Token::DictOpen = lex.next_token() {
            if let Ok(d) = parse_dict_body(&mut lex, 0) {
                trailers.push(d);
            }
        }
    }
    // Also xref stream dicts act as trailers.
    for (num, off, _) in &found {
        let _ = num;
        let mut lex = Lexer::at(data, *off);
        for _ in 0..3 {
            lex.next_token();
        }
        let save = lex.pos;
        lex.skip_ws();
        if data[lex.pos..].starts_with(b"<<") {
            let end = find_bytes(data, b">>", lex.pos).unwrap_or(lex.pos);
            if find_bytes(&data[lex.pos..end.min(lex.pos + 4096)], b"/XRef", 0).is_some() {
                lex.pos = save;
                if let Token::DictOpen = lex.next_token() {
                    if let Ok(d) = parse_dict_body(&mut lex, 0) {
                        if d.is_type(b"XRef") {
                            trailers.push(d);
                        }
                    }
                }
            }
        }
    }
    // Merge trailers, later ones take precedence.
    let mut trailer = Dict::new();
    for t in trailers.iter().rev() {
        for (k, v) in t.iter() {
            let key = k.as_bytes();
            if matches!(key, b"Root" | b"Info" | b"Encrypt" | b"ID") && !trailer.contains(key) {
                trailer.insert(k.clone(), v.clone());
            }
        }
    }
    table.trailer = trailer;
    (table, objstms)
}

/// Checks whether an object reference's target actually starts with `num gen obj`.
pub fn object_at(data: &[u8], offset: usize, num: u32) -> bool {
    let mut lex = Lexer::at(data, offset);
    matches!(lex.next_token(), Token::Int(n) if n == num as i64)
        && matches!(lex.next_token(), Token::Int(_))
        && matches!(lex.next_token(), Token::Keyword(k) if k.starts_with(b"obj"))
}

pub fn make_ref(num: u32, gen: u16) -> ObjRef {
    ObjRef::new(num, gen)
}
