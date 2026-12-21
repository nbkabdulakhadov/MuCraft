//! Books of Mobipocket and the Kindle: HTML in one piece (MOBI 6), or
//! XHTML files cut into skeletons and fragments (KF8, `.azw3`).

use super::{palmdoc, plain, u16_at, u32_at, unpack, Records};
use crate::error::{Error, Result};
use crate::formats::epub::Book;
use crate::util::codepage;
use std::collections::{BTreeSet, HashMap};

/// What readers of these books take for granted.
const CSS: &str = "body { text-align: justify } p { margin: 0; text-indent: 1.5em } blockquote { margin: 0 0 0 2em } \
    .mbp { page-break-after: always; margin: 0 } .cover { text-align: center; text-indent: 0; page-break-after: always }";
const NONE: usize = 0xFFFF_FFFF;

/// The header of a book, whose other records are counted from it.
struct Head<'a> {
    r: &'a Records<'a>,
    base: usize,
    d: &'a [u8],
}

impl<'a> Head<'a> {
    fn new(r: &'a Records<'a>, base: usize) -> Head<'a> {
        Head { r, base, d: r.get(base) }
    }

    fn mobi(&self) -> bool {
        self.d.get(16..20) == Some(b"MOBI")
    }

    /// A field of the header, when it is that long.
    fn field(&self, at: usize) -> Option<usize> {
        (at + 4 <= 16 + u32_at(self.d, 20)).then(|| u32_at(self.d, at)).filter(|v| *v != NONE)
    }

    fn version(&self) -> usize {
        self.field(36).unwrap_or(0)
    }

    fn page(&self) -> u16 {
        self.field(28).unwrap_or(1252) as u16
    }

    /// The values of a kind in the extended header.
    fn extra(&self, kind: usize) -> Option<&'a [u8]> {
        if self.field(128)? & 0x40 == 0 {
            return None;
        }
        let d = self.d.get(16 + u32_at(self.d, 20)..).filter(|d| d.starts_with(b"EXTH"))?;
        let mut p = 12;
        for _ in 0..u32_at(d, 8) {
            let n = u32_at(d, p + 4);
            if u32_at(d, p) == kind || p >= d.len() {
                return d.get(p + 8..p + n.max(8));
            }
            p += n.max(8);
        }
        None
    }

    fn text(&self) -> Result<Vec<u8>> {
        let d = self.d;
        if u16_at(d, 12) != 0 {
            return Err(Error::Unsupported("encrypted book".into()));
        }
        let records = u16_at(d, 8).min(self.r.len().saturating_sub(self.base + 1));
        let huff = match u16_at(d, 0) {
            1 | 2 => None,
            17480 => Some(Huffman::new(self).ok_or_else(|| Error::Syntax("bad Huffman tables in a book".into()))?),
            _ => return Err(Error::Unsupported("compression of a book".into())),
        };
        // What follows the text in its records.
        let flags = if u32_at(d, 20) >= 0xE4 { u16_at(d, 242) } else { 0 };
        let mut out = Vec::with_capacity(u32_at(d, 4).min(records << 13));
        let mut huff = huff;
        for i in 1..=records {
            let mut t = self.r.get(self.base + i);
            for _ in 0..(flags >> 1).count_ones() {
                let n = t[t.len().saturating_sub(4)..].iter().fold(0usize, |n, b| if b & 0x80 != 0 { 0 } else { n } << 7 | (b & 0x7F) as usize);
                t = &t[..t.len().saturating_sub(n)];
            }
            if flags & 1 != 0 {
                let n = t.last().map_or(0, |b| (b & 3) as usize + 1);
                t = &t[..t.len().saturating_sub(n)];
            }
            match &mut huff {
                Some(h) => h.unpack(t, &mut out, 0),
                None if u16_at(d, 0) == 2 => unpack(t, &mut out),
                None => out.extend_from_slice(t),
            }
        }
        Ok(out)
    }
}

/// Codes of up to 32 bits for phrases, which are packed themselves.
struct Huffman {
    /// By the first byte of a code: length, whether that is all, and the
    /// greatest code of the length.
    first: Vec<(u32, bool, u32)>,
    /// Least and greatest codes by length.
    lens: Vec<(u32, u32)>,
    phrases: Vec<Vec<u8>>,
    done: Vec<bool>,
}

impl Huffman {
    fn new(h: &Head) -> Option<Huffman> {
        let (at, n) = (h.field(112)?, h.field(116)?);
        let d = h.r.get(h.base + at);
        if !d.starts_with(b"HUFF") {
            return None;
        }
        let top = |v: u32, len: u32| ((v as u64 + 1) << (32 - len)).wrapping_sub(1) as u32;
        let first = d
            .get(u32_at(d, 8)..)?
            .chunks_exact(4)
            .take(256)
            .map(|c| {
                let v = u32_at(c, 0) as u32;
                let len = (v & 31).max(1);
                (len, v & 0x80 != 0, top(v >> 8, len))
            })
            .collect::<Vec<_>>();
        let mut lens = vec![(0, 0)];
        for (i, c) in d.get(u32_at(d, 12)..)?.chunks_exact(8).take(32).enumerate() {
            let len = i as u32 + 1;
            lens.push((((u32_at(c, 0) as u64) << (32 - len)) as u32, top(u32_at(c, 4) as u32, len)));
        }
        if first.len() < 256 || lens.len() < 33 {
            return None;
        }
        let (mut phrases, mut done) = (Vec::new(), Vec::new());
        for i in 1..n {
            let d = h.r.get(h.base + at + i);
            if !d.starts_with(b"CDIC") {
                return None;
            }
            let (all, bits) = (u32_at(d, 8), u32_at(d, 12).min(16));
            for k in 0..(1usize << bits).min(all.saturating_sub(phrases.len())) {
                let p = 16 + u16_at(d, 16 + 2 * k);
                let len = u16_at(d, p);
                phrases.push(d.get(p + 2..p + 2 + (len & 0x7FFF)).unwrap_or(&[]).to_vec());
                done.push(len & 0x8000 != 0);
            }
        }
        Some(Huffman { first, lens, phrases, done })
    }

    fn unpack(&mut self, d: &[u8], out: &mut Vec<u8>, depth: u32) {
        let total = d.len() * 8;
        let mut at = 0;
        while at < total {
            // The next 32 bits.
            let window = (0..5).fold(0u64, |v, i| v << 8 | d.get(at / 8 + i).copied().unwrap_or(0) as u64);
            let code = (window >> (8 - at % 8)) as u32;
            let (mut len, whole, mut top) = self.first[(code >> 24) as usize];
            if !whole {
                while len < 32 && code < self.lens[len as usize].0 {
                    len += 1;
                }
                top = self.lens[len as usize].1;
            }
            at += len as usize;
            if at > total {
                break;
            }
            let i = (top.wrapping_sub(code) >> (32 - len)) as usize;
            if i >= self.phrases.len() || out.len() > 1 << 28 {
                continue;
            }
            if !self.done[i] {
                let packed = std::mem::take(&mut self.phrases[i]);
                let mut t = Vec::new();
                if depth < 32 {
                    self.unpack(&packed, &mut t, depth + 1);
                }
                self.phrases[i] = t;
                self.done[i] = true;
            }
            out.extend_from_slice(&self.phrases[i]);
        }
    }
}

pub fn read(r: &Records) -> Result<Book> {
    let mut h = Head::new(r, 0);
    if !h.mobi() {
        return palmdoc(r).map(|t| plain(&t, "PalmDOC"));
    }
    // Pictures are counted from here, also for the second book of a file.
    let images = h.field(108).unwrap_or(0);
    if h.version() < 8 {
        if let Some(b) = h.extra(121).map(|b| u32_at(b, 0)).filter(|b| *b != NONE && *b > 0) {
            let second = Head::new(r, b);
            if second.mobi() && second.version() == 8 {
                h = second;
            }
        }
    }
    let text = h.text()?;
    let page = h.page();
    let mut b = if h.version() == 8 { kf8(&h, text, images) } else { mobi6(&h, &text, images) };
    b.title = match h.extra(503) {
        Some(t) => codepage::decode(page, t),
        None => h.d.get(u32_at(h.d, 84)..).map(|d| codepage::decode(page, &d[..u32_at(h.d, 88).min(d.len())])).unwrap_or_default(),
    };
    b.author = h.extra(100).map(|t| codepage::decode(page, t)).unwrap_or_default();
    Ok(b)
}

/// A picture or a font of the book, by its number from 0.
fn resource(r: &Records, i: usize) -> Option<Vec<u8>> {
    let d = r.get(i);
    if d.starts_with(b"FONT") {
        let (flags, start, len, key) = (u32_at(d, 8), u32_at(d, 12), u32_at(d, 16), u32_at(d, 20));
        let mut f = d.get(start..)?.to_vec();
        let key = d.get(key..key.checked_add(len)?)?;
        if flags & 2 != 0 && !key.is_empty() {
            f.iter_mut().take(1040).zip(key.iter().cycle()).for_each(|(b, k)| *b ^= k);
        }
        return Some(if flags & 1 != 0 { crate::filter::inflate::zlib_decode(&f, u32_at(d, 4).min(1 << 26)).0 } else { f });
    }
    (!d.is_empty() && !matches!(d.get(..4)?, b"RESC" | b"DATP" | b"FLIS" | b"FCIS" | b"BOUN" | b"INDX" | b"\xE9\x8E\r\n")).then(|| d.to_vec())
}

/// Parts of HTML between which something can be put.
enum Piece<'a> {
    Text(&'a [u8]),
    /// A tag without its brackets.
    Tag(&'a [u8]),
}

/// Cuts HTML into tags and what is between them: each piece with its place.
fn pieces(d: &[u8]) -> Vec<(usize, Piece<'_>)> {
    let mut v = Vec::new();
    let mut p = 0;
    while p < d.len() {
        if d[p] == b'<' && d.get(p + 1).is_some_and(|c| c.is_ascii_alphabetic() || matches!(c, b'/' | b'!' | b'?')) {
            let comment = d[p..].starts_with(b"<!--");
            let mut quote = 0;
            let n = d[p + 1..].iter().enumerate().position(|(i, &c)| {
                if comment {
                    return c == b'>' && i >= 5 && d[p + i - 1..p + 1 + i] == *b"--";
                }
                match c {
                    b'"' | b'\'' if quote == 0 && d[p + i] == b'=' => quote = c,
                    _ if c == quote => quote = 0,
                    _ => {}
                }
                c == b'>' && quote == 0
            });
            if let Some(n) = n {
                v.push((p, Piece::Tag(&d[p + 1..p + 1 + n])));
                p += n + 2;
                continue;
            }
        }
        let n = d[p + 1..].iter().position(|b| *b == b'<').map_or(d.len() - p, |n| n + 1);
        v.push((p, Piece::Text(&d[p..p + n])));
        p += n;
    }
    v
}

/// The attributes of a tag.
fn attrs(tag: &[u8]) -> Vec<(String, String)> {
    let t = String::from_utf8_lossy(tag);
    let mut v = Vec::new();
    let mut rest = t.trim_end_matches('/').split_once(|c: char| c.is_whitespace()).map_or("", |t| t.1).trim_start();
    while !rest.is_empty() {
        let n = rest.find(|c: char| c == '=' || c.is_whitespace()).unwrap_or(rest.len());
        let name = rest[..n].to_ascii_lowercase();
        rest = rest[n..].trim_start();
        let mut value = "";
        if let Some(r) = rest.strip_prefix('=') {
            let r = r.trim_start();
            match r.chars().next().filter(|c| matches!(c, '"' | '\'')) {
                Some(q) => {
                    value = r[1..].split(q).next().unwrap_or("");
                    rest = r.get(value.len() + 2..).unwrap_or("");
                }
                None => {
                    value = r.split(|c: char| c.is_whitespace()).next().unwrap_or("");
                    rest = &r[value.len()..];
                }
            }
        }
        rest = rest.trim_start();
        if n == 0 && value.is_empty() {
            break;
        }
        v.push((name, value.to_string()));
    }
    v
}

fn name_of(tag: &[u8]) -> String {
    let t = tag.strip_prefix(b"/").unwrap_or(tag);
    let n = t.iter().position(|b| b.is_ascii_whitespace() || *b == b'/').unwrap_or(t.len());
    String::from_utf8_lossy(&t[..n]).to_ascii_lowercase()
}

/// Copies HTML, with marks at the places that links lead to, and with each
/// tag as `turn` writes it (or as it is).
fn rewrite(d: &[u8], base: usize, marks: &BTreeSet<usize>, mut turn: impl FnMut(&[u8], &mut Vec<u8>) -> bool) -> Vec<u8> {
    let mut out = Vec::with_capacity(d.len() + d.len() / 4);
    let mark = |m: usize| format!("<a id=\"at{m}\"></a>");
    let mut body = false;
    let mut late = String::new();
    for (p, piece) in pieces(d) {
        let p = p + base;
        match piece {
            Piece::Text(t) => {
                let mut from = 0;
                for &m in marks.range(p..p + t.len()) {
                    out.extend_from_slice(&t[from..m - p]);
                    out.extend(mark(m).bytes());
                    from = m - p;
                }
                out.extend_from_slice(&t[from..]);
            }
            Piece::Tag(t) => {
                let name = name_of(t);
                let here: String = marks.range(p..p + t.len() + 2).map(|m| mark(*m)).collect();
                // Marks within the table's own tags go to the next cell.
                let held = matches!(&name[..], "html" | "head" | "body" | "table" | "tr" | "tbody" | "thead" | "td" | "th" | "ul" | "ol" | "li") && t[0] != b'/';
                late.push_str(&here);
                if !held && !late.is_empty() && (body || t[0] != b'/') {
                    out.extend(std::mem::take(&mut late).bytes());
                }
                if !turn(t, &mut out) {
                    out.push(b'<');
                    out.extend_from_slice(t);
                    out.push(b'>');
                }
                if matches!(&name[..], "body" | "td" | "th" | "li") && t[0] != b'/' {
                    out.extend(std::mem::take(&mut late).bytes());
                    body = true;
                }
            }
        }
    }
    out
}

fn mobi6(h: &Head, text: &[u8], images: usize) -> Book {
    let marks: BTreeSet<usize> = pieces(text)
        .iter()
        .filter_map(|p| match p.1 {
            Piece::Tag(t) if t.starts_with(b"a ") || t.starts_with(b"A ") => attrs(t).into_iter().find(|a| a.0 == "filepos")?.1.parse().ok(),
            _ => None,
        })
        .collect();
    let mut used = BTreeSet::new();
    let html = rewrite(text, 0, &marks, |t, out| {
        let name = name_of(t);
        if let Some(own) = name.strip_prefix("mbp:") {
            if own == "pagebreak" && t[0] != b'/' {
                out.extend(b"<div class=\"mbp\"></div>");
            }
            return true;
        }
        let block = matches!(&name[..], "p" | "div" | "blockquote" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6" | "center");
        if t[0] == b'/' || !(block || matches!(&name[..], "a" | "img")) {
            return false;
        }
        let mut style = String::new();
        let mut line = format!("<{name}");
        for (k, v) in attrs(t) {
            let (k, v) = match (&name[..], &k[..]) {
                ("a", "filepos") => ("href", format!("#at{}", v.parse::<usize>().unwrap_or(0))),
                ("img", "recindex" | "hirecindex") => {
                    let i = v.parse::<usize>().unwrap_or(0).wrapping_sub(1);
                    used.insert(i);
                    ("src", format!("i{i}"))
                }
                ("img", "src") => continue,
                // Space above, and the indent of the first line.
                (_, "height" | "width") if block => {
                    let unit = if v.ends_with(|c: char| c.is_ascii_digit()) { "px" } else { "" };
                    style.push_str(&format!("{}: {v}{unit}; ", if k == "height" { "margin-top" } else { "text-indent" }));
                    continue;
                }
                (_, "style") => {
                    style.push_str(&v);
                    continue;
                }
                _ => (&k[..], v),
            };
            line.push_str(&format!(" {k}=\"{}\"", v.replace('"', "&quot;")));
        }
        if !style.is_empty() {
            line.push_str(&format!(" style=\"{}\"", style.replace('"', "'")));
        }
        out.extend(line.bytes());
        out.extend(if t.ends_with(b"/") { &b"/>"[..] } else { b">" });
        true
    });
    let mut all = Vec::with_capacity(html.len());
    // The cover comes first when the text does not show it.
    if let Some(i) = h.extra(201).map(|v| u32_at(v, 0)).filter(|i| *i != NONE && images > 0 && !used.contains(i)) {
        if resource(h.r, images + i).is_some() {
            all.extend(format!("<p class=\"cover\"><img src=\"i{i}\"/></p>").bytes());
            used.insert(i);
        }
    }
    let html = codepage::decode(h.page(), &html);
    let mut b = Book::new("MOBI", CSS);
    // Before the body, the cover would start a document of its own.
    let at = html.find("<body").and_then(|p| html[p..].find('>').map(|n| p + n + 1)).unwrap_or(0);
    let cover = String::from_utf8_lossy(&all).into_owned();
    b.chapter("index.html", &[&html[..at], &cover, &html[at..]].concat());
    for i in used {
        if let Some(d) = resource(h.r, images.saturating_add(i)) {
            b.files.insert(format!("i{i}"), d);
        }
    }
    b
}

/// A number of seven bits to a byte; the last byte has its first bit set.
fn number(d: &[u8], p: &mut usize) -> usize {
    let mut v = 0usize;
    while let Some(&b) = d.get(*p) {
        *p += 1;
        v = v << 7 | (b & 0x7F) as usize;
        if b & 0x80 != 0 {
            break;
        }
    }
    v
}

/// The entries of an index: their names, and the numbers of each tag.
fn index(h: &Head, at: usize) -> Vec<(Vec<u8>, HashMap<u8, Vec<usize>>)> {
    let main = h.r.get(h.base.saturating_add(at));
    let mut v = Vec::new();
    let Some(tagx) = main.get(u32_at(main, 4)..).filter(|t| main.starts_with(b"INDX") && t.starts_with(b"TAGX")) else { return v };
    let (tags, controls) = (tagx.get(12..u32_at(tagx, 4)).unwrap_or(&[]), u32_at(tagx, 8));
    for i in 1..=u32_at(main, 24).min(h.r.len()) {
        let d = h.r.get(h.base + at + i);
        if !d.starts_with(b"INDX") {
            break;
        }
        let places = u32_at(d, 20) + 4;
        for k in 0..u32_at(d, 24).min(d.len()) {
            let p = u16_at(d, places + 2 * k);
            let n = d.get(p).copied().unwrap_or(0) as usize;
            let Some(name) = d.get(p + 1..p + 1 + n) else { break };
            let mut control = p + 1 + n;
            let mut q = control + controls;
            // First how many numbers each tag has, then the numbers.
            let mut counts = Vec::new();
            for t in tags.chunks_exact(4) {
                if t[3] == 1 {
                    control += 1;
                    continue;
                }
                let value = d.get(control).copied().unwrap_or(0) & t[2];
                if value == 0 {
                    continue;
                }
                let many = value == t[2] && t[2].count_ones() > 1;
                if many {
                    counts.push((t[0], usize::MAX, number(d, &mut q)));
                } else {
                    counts.push((t[0], (value >> t[2].trailing_zeros()) as usize * t[1] as usize, 0));
                }
            }
            let mut map = HashMap::new();
            for (tag, count, bytes) in counts {
                let end = q.saturating_add(bytes);
                let list: &mut Vec<usize> = map.entry(tag).or_default();
                while q < d.len() && if count == usize::MAX { q < end } else { list.len() < count } {
                    list.push(number(d, &mut q));
                }
            }
            v.push((name.to_vec(), map));
        }
    }
    v
}

/// A number with the digits 0 to 9 and A to V.
fn base32(t: &str) -> usize {
    t.chars().map_while(|c| c.to_digit(32)).fold(0usize, |v, d| v.saturating_mul(32).saturating_add(d as usize))
}

fn kf8(h: &Head, text: Vec<u8>, images: usize) -> Book {
    // The text is in flows: the first has the files, the others are style
    // sheets and drawings.
    let fdst = h.field(0xC0).map_or(&[][..], |i| h.r.get(h.base.saturating_add(i)));
    let mut flows: Vec<&[u8]> = Vec::new();
    if fdst.starts_with(b"FDST") {
        for i in 0..u32_at(fdst, 8).min(fdst.len() / 8) {
            flows.push(text.get(u32_at(fdst, 12 + 8 * i)..u32_at(fdst, 16 + 8 * i).min(text.len())).unwrap_or(&[]));
        }
    }
    if flows.is_empty() {
        flows.push(&text);
    }
    let raw = flows[0];
    let pair = |m: &HashMap<u8, Vec<usize>>| m.get(&6).and_then(|v| Some((*v.first()?, *v.get(1)?)));
    let frags: Vec<(usize, usize)> = h
        .field(0xF8)
        .map(|i| index(h, i))
        .unwrap_or_default()
        .iter()
        .filter_map(|(name, m)| Some((String::from_utf8_lossy(name).trim_start_matches('0').parse().unwrap_or(0), pair(m)?.1)))
        .collect();
    let mut files: Vec<(usize, Vec<u8>)> = Vec::new();
    let mut next = 0;
    for (_, m) in h.field(0xFC).map(|i| index(h, i)).unwrap_or_default() {
        let (Some((at, len)), Some(count)) = (pair(&m), m.get(&1).and_then(|c| c.first())) else { continue };
        let mut end = at.saturating_add(len).min(raw.len());
        let mut file = raw.get(at..end).unwrap_or(&[]).to_vec();
        for &(insert, len) in frags.iter().skip(next).take(*count) {
            let part = raw.get(end..end.saturating_add(len).min(raw.len())).unwrap_or(&[]);
            let p = insert.saturating_sub(at).min(file.len());
            file.splice(p..p, part.iter().copied());
            end += part.len();
        }
        next += count;
        files.push((at, file));
    }
    if files.is_empty() {
        // Without an index, files follow each other.
        let (mut p, end) = (0, b"</html>");
        while let Some(n) = raw[p..].windows(end.len()).position(|w| w == end) {
            files.push((p, raw[p..p + n + end.len()].to_vec()));
            p += n + end.len();
        }
        if files.is_empty() || !raw[p..].trim_ascii().is_empty() {
            files.push((p, raw[p..].to_vec()));
        }
    }
    // Links say a fragment and how far in it they lead.
    let place = |v: &str| -> Option<usize> {
        let v = v.strip_prefix("kindle:pos:fid:")?;
        let (f, off) = v.split_once(":off:")?;
        Some(frags.get(base32(f))?.0 + base32(off))
    };
    let mut marks = BTreeSet::new();
    for (_, f) in &files {
        for p in pieces(f) {
            if let Piece::Tag(t) = p.1 {
                if t.starts_with(b"a ") {
                    marks.extend(attrs(t).iter().filter(|a| a.0 == "href").filter_map(|a| place(&a.1)));
                }
            }
        }
    }
    let mut b = Book::new("KF8", "");
    let mut used = BTreeSet::new();
    let mut turn = |v: &str| -> Option<String> {
        if let Some(m) = place(v) {
            // The file is the last one that starts before.
            let f = files.partition_point(|f| f.0 <= m).max(1) - 1;
            return Some(format!("f{f}.html#at{m}"));
        }
        let (kind, n) = v.strip_prefix("kindle:")?.split_once(':')?;
        let i = base32(n.split('?').next()?);
        match kind {
            "flow" => Some(format!("flow{i}")),
            "embed" => {
                used.insert(i);
                Some(format!("i{i}"))
            }
            _ => None,
        }
    };
    for (i, (at, f)) in files.iter().enumerate() {
        let html = rewrite(f, *at, &marks, |t, out| {
            if t[0] == b'/' || !t.windows(7).any(|w| w == b"kindle:") {
                return false;
            }
            let mut s = String::from_utf8_lossy(t).into_owned();
            links(&mut s, &mut turn);
            out.push(b'<');
            out.extend(s.bytes());
            out.push(b'>');
            true
        });
        let html = codepage::decode(h.page(), &html);
        b.chapter(&format!("f{i}.html"), &html);
    }
    for (i, f) in flows.iter().enumerate().skip(1) {
        let mut s = codepage::decode(h.page(), f);
        links(&mut s, &mut turn);
        b.files.insert(format!("flow{i}"), s.into_bytes());
    }
    for i in used {
        if let Some(d) = resource(h.r, images + i.wrapping_sub(1).min(1 << 20)) {
            b.files.insert(format!("i{i}"), d);
        }
    }
    b
}

/// Replaces the references `kindle:…` in a text.
fn links(s: &mut String, turn: &mut impl FnMut(&str) -> Option<String>) {
    let mut p = 0;
    while let Some(n) = s[p..].find("kindle:") {
        p += n;
        let len = s[p..].find(['"', '\'', ')', ' ', '>']).unwrap_or(s.len() - p);
        let new = turn(&s[p..p + len]);
        let new = new.unwrap_or_else(|| "#".into());
        s.replace_range(p..p + len, &new);
        p += new.len();
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::pages;
    use super::*;

    fn head(version: u32, len: usize, records: u16) -> Vec<u8> {
        let mut h = vec![0, 1, 0, 0];
        h.extend((len as u32).to_be_bytes());
        h.extend(records.to_be_bytes());
        h.resize(16 + 0x108, 0);
        h[16..20].copy_from_slice(b"MOBI");
        for (at, v) in [(20, 0x108), (28, 65001), (36, version), (108, records as u32 + 1), (112, 0xFFFF_FFFF), (0xC0, 0xFFFF_FFFF), (0xF8, 0xFFFF_FFFF), (0xFC, 0xFFFF_FFFF)] {
            h[at..at + 4].copy_from_slice(&u32::to_be_bytes(v));
        }
        h
    }

    #[test]
    fn mobipocket() {
        let t = "<html><body><p height=\"1em\">One <a filepos=00000000083>to</a> there<mbp:pagebreak/><h1>Twö</h1><img recindex=\"00001\"></body></html>";
        assert_eq!(&t[83..86], "<h1");
        assert_eq!(pages(b"BOOKMOBI", &[head(6, t.len(), 1), t.into()]), ["One to there\n", "Twö\n"]);
        let mut locked = head(6, 10, 1);
        locked[13] = 2;
        assert!(super::super::open(&super::super::tests::database(b"BOOKMOBI", &[locked, vec![0; 10]]), &Default::default()).unwrap().is_err());
    }

    /// An index of entries that have all tags once.
    fn indexes(tags: &[(u8, u8)], entries: &[(&str, &[usize])]) -> [Vec<u8>; 2] {
        let mut main = b"INDX".to_vec();
        main.extend(192u32.to_be_bytes());
        main.resize(192, 0);
        main[27] = 1;
        main.extend(b"TAGX");
        main.extend((12 + 4 * tags.len() as u32 + 4).to_be_bytes());
        main.extend(1u32.to_be_bytes());
        for (i, (tag, n)) in tags.iter().enumerate() {
            main.extend([*tag, *n, 1 << i, 0]);
        }
        main.extend([0, 0, 0, 1]);
        let mut d = b"INDX".to_vec();
        d.resize(192, 0);
        let mut at = Vec::new();
        for (name, values) in entries {
            at.push(d.len() as u16);
            d.push(name.len() as u8);
            d.extend(name.bytes());
            d.push((1 << tags.len()) - 1);
            for v in *values {
                d.extend([(v >> 7) as u8 & 0x7F, *v as u8 & 0x7F | 0x80]);
            }
        }
        let places = d.len() as u32;
        d[20..24].copy_from_slice(&places.to_be_bytes());
        d[24..28].copy_from_slice(&(at.len() as u32).to_be_bytes());
        d.extend(b"IDXT");
        at.iter().for_each(|a| d.extend(a.to_be_bytes()));
        [main, d]
    }

    #[test]
    fn kindle_format_8() {
        let skeleton = "<html><body></body></html>";
        let (a, b) = ("<p>first <a href=\"kindle:pos:fid:0001:off:0000000000\">link</a></p>", "<h1>second</h1>");
        let css = "h1 { color: red }";
        let text = [skeleton, a, skeleton, b, css].concat();
        let second = skeleton.len() + a.len();
        let end = text.len() - css.len();
        let mut h = head(8, text.len(), 1);
        for (at, v) in [(0xC0, 6u32), (0xF8, 2), (0xFC, 4)] {
            h[at..at + 4].copy_from_slice(&v.to_be_bytes());
        }
        let [f0, f1] = indexes(&[(3, 1), (6, 2)], &[("0000000012", &[0, 0, a.len()]), (&format!("{:010}", second + 12), &[1, 0, b.len()])]);
        let [s0, s1] = indexes(&[(1, 1), (6, 2)], &[("SKEL0", &[1, 0, skeleton.len()]), ("SKEL1", &[1, second, skeleton.len()])]);
        let mut fdst = b"FDST\0\0\0\x0C\0\0\0\x02".to_vec();
        [0, end, end, text.len()].iter().for_each(|v| fdst.extend((*v as u32).to_be_bytes()));
        let r = [h, text.into(), f0, f1, s0, s1, fdst];
        assert_eq!(pages(b"BOOKMOBI", &r), ["first link\n", "second\n"]);
        use crate::formats::{PagedDocument, Target};
        let d = super::super::open(&super::super::tests::database(b"BOOKMOBI", &r), &Default::default()).unwrap().unwrap();
        assert!(matches!(d.links(0)[..], [crate::formats::Link { target: Target::Page(1, _), .. }]), "{:?}", d.links(0));
    }

    #[test]
    fn tags() {
        assert_eq!(attrs(b"img recindex=\"1\" alt='a b' border=0/"), [("recindex", "1"), ("alt", "a b"), ("border", "0")].map(|a| (a.0.to_string(), a.1.to_string())));
        assert_eq!(base32("001V"), 63);
        let marks = BTreeSet::from([1, 6]);
        assert_eq!(rewrite(b"ab<b>cd", 0, &marks, |_, _| false), b"a<a id=\"at1\"></a>b<b>c<a id=\"at6\"></a>d");
    }
}
