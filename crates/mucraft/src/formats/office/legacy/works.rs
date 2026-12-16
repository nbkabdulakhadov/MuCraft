//! Microsoft Works word processor documents. Works 5 and later keep
//! chunks in the stream `CONTENTS`: the text in UTF-16, and pages of 512
//! bytes with the properties of its characters and paragraphs. Works 2 to
//! 4 have a header of 256 bytes, the text in a code page and pages of 128
//! bytes, in a plain file or in the stream `MN0`.

use super::super::cfb::Cfb;
use super::super::escher::{u16_at, u32_at};
use super::super::package::Package;
use super::super::word::{Chars, LineHeight, Para, Section, TabStop, Word};
use crate::util::codepage;

/// The header of Works 2 to 4, where the text begins.
const TEXT_AT: usize = 0x100;
const PAGE: usize = 128;

/// A character and its place in the file.
type Placed = (usize, char);
/// Properties up to a place in the file.
type Runs<T> = Vec<(usize, T)>;

/// Works 2 to 4: the version, then a header that says where the text is.
pub fn is_works(d: &[u8]) -> bool {
    matches!(d, [1..=6, 0xFE, ..]) && u32_at(d, 0x22) as usize == TEXT_AT && (TEXT_AT..=d.len()).contains(&(u32_at(d, 0x26) as usize))
}

/// The document in a compound file, when it is one of Works.
pub fn read_cfb(c: &Cfb) -> Option<Package> {
    if let Some(d) = c.stream("MN0").filter(|d| is_works(d)) {
        return Some(read(&d));
    }
    c.stream("CONTENTS").filter(|d| d.starts_with(b"CHNK")).and_then(|d| read_chunks(&d))
}

fn run_at<T>(runs: &Runs<T>, at: usize) -> Option<&T> {
    runs.get(runs.partition_point(|r| r.0 <= at)).map(|r| &r.1)
}

/// Writes the paragraphs of a part of the text.
fn story(w: &mut Word, text: &[Placed], chars: &Runs<Chars>, paras: &Runs<Para>) {
    let plain = chars.first().map(|c| c.1.clone()).unwrap_or_default();
    let mut part = String::new();
    let mut c = &plain;
    for (i, &(at, ch)) in text.iter().enumerate() {
        let now = run_at(chars, at).unwrap_or(&plain);
        if now != c || ch < ' ' {
            w.text(c, &std::mem::take(&mut part));
            c = now;
        }
        match ch {
            '\r' => w.para(&run_at(paras, at).cloned().unwrap_or_default(), c),
            '\t' => w.text(c, "\t"),
            '\x0B' => w.break_to("textWrapping"),
            '\x0C' => w.break_to("page"),
            // Other codes stand for notes, fields and objects.
            ..' ' => {}
            _ => part.push(ch),
        }
        // The last paragraph may lack its end.
        if i + 1 == text.len() && !matches!(ch, '\r' | '\n') {
            w.text(c, &std::mem::take(&mut part));
            w.para(&run_at(paras, at).cloned().unwrap_or_default(), c);
        }
    }
}

/// A header or footer, when there is something in it.
fn edge(w: &mut Word, s: &mut Section, text: &[Placed], chars: &Runs<Chars>, paras: &Runs<Para>, footer: bool) {
    if text.iter().all(|t| t.1 <= ' ') {
        return;
    }
    w.open();
    story(w, text, chars, paras);
    let content = w.close();
    let id = w.header(&content, footer);
    if footer { s.footers[2] = Some(id) } else { s.headers[2] = Some(id) }
}

/// A page of these sizes, when they make sense: width and height, then the
/// margins from the top clockwise.
fn page(width: f32, height: f32, m: [f32; 4]) -> Section {
    let s = Section::default();
    let (width, height) = if (72.0..=3000.0).contains(&width) && (72.0..=3000.0).contains(&height) { (width, height) } else { (s.width, s.height) };
    let fits = m.iter().all(|v| *v >= 0.0) && m[1] + m[3] + 18.0 < width && m[0] + m[2] + 18.0 < height;
    let margin = if fits { m } else { s.margin };
    Section { width, height, margin, header: s.header.min(margin[0]), footer: s.footer.min(margin[2]), ..s }
}

/// Works 2 to 4.
pub fn read(d: &[u8]) -> Package {
    let dos = d[0] == 1;
    let mut fonts = Vec::new();
    let names = u32_at(d, 0x5E) as usize;
    let mut f = names.checked_add(u16_at(d, 0x62) as usize).and_then(|end| d.get(names..end)).unwrap_or(&[]);
    while let Some(name) = f.get(3..).and_then(|r| r.get(..f[2] as usize)).filter(|n| !n.is_empty()) {
        fonts.push(codepage::decode(1252, name));
        f = &f[3 + name.len()..];
    }
    let plain = Chars { font: fonts.first().cloned().unwrap_or_else(|| if dos { "Courier New" } else { "Times New Roman" }.into()), ..Chars::default() };
    let chars: Runs<Chars> = pages(d, 0x2E).into_iter().map(|(end, p)| (end, old_chars(p, &fonts, &plain))).collect();
    let paras: Runs<Para> = pages(d, 0x34).into_iter().map(|(end, p)| (end, old_para(p))).collect();
    let end = (u32_at(d, 0x26) as usize).min(d.len());
    let text: Vec<Placed> = (TEXT_AT..end)
        .map(|at| {
            let b = d[at];
            let own = b >= b' ' && run_at(&chars, at).is_some_and(|c| super::own_codes(&c.font));
            (at, if own { char::from_u32(0xF000 + b as u32).unwrap_or(' ') } else { codepage::char_of(if dos { 850 } else { 1252 }, b) })
        })
        .collect();
    let v = |at: usize| u16_at(d, at) as f32 / 20.0;
    let mut s = page(v(0x6E), v(0x6C), [v(0x64), v(0x6A), v(0x66), v(0x68)]);
    let mut w = Word::new();
    // The paragraphs of the header and the footer come first.
    let (head, foot) = (u32_at(d, 0x1A) as usize, u32_at(d, 0x1E) as usize);
    let mut main = 0;
    if head == TEXT_AT && foot > head && foot < end {
        let n = foot - TEXT_AT;
        main = text[n..].iter().position(|t| t.1 == '\n').map_or(text.len(), |p| n + p + 1);
        edge(&mut w, &mut s, &text[..n], &chars, &paras, false);
        edge(&mut w, &mut s, &text[n..main], &chars, &paras, true);
    }
    story(&mut w, &text[main..], &chars, &paras);
    w.finish(&s)
}

/// Properties by the place where they end, from a table (its place and
/// length are at `at`) of places and numbers of pages. A page has places,
/// where in it the properties are (a length and bytes), and their count.
fn pages(d: &[u8], at: usize) -> Runs<&[u8]> {
    let mut out: Runs<&[u8]> = Vec::new();
    let (table, n) = (u32_at(d, at) as usize, (u16_at(d, at + 4) as usize).saturating_sub(4) / 6);
    let Some(t) = d.get(table..) else { return out };
    for i in 0..n {
        let from = u16_at(t, (n + 1) * 4 + i * 2) as usize * PAGE;
        let Some(p) = d.get(from..from + PAGE) else { continue };
        let count = (p[PAGE - 1] as usize).min((PAGE - 5) / 5);
        for k in 0..count {
            let end = u32_at(p, k * 4 + 4) as usize;
            if out.last().is_some_and(|l| l.0 >= end) {
                break;
            }
            let o = p[count * 4 + 4 + k] as usize;
            out.push((end, if o == 0 { &[] } else { p.get(o + 1..).and_then(|r| r.get(..p[o] as usize)).unwrap_or(&[]) }));
        }
    }
    out
}

fn old_chars(p: &[u8], fonts: &[String], plain: &Chars) -> Chars {
    let b = |i: usize| p.get(i).copied().unwrap_or(0);
    Chars {
        font: fonts.get(b(2) as usize).unwrap_or(&plain.font).clone(),
        size: if b(4) >= 2 { b(4) as f32 / 2.0 } else { plain.size },
        bold: b(0) & 1 != 0,
        italic: b(0) & 2 != 0,
        strike: b(0) & 4 != 0,
        underline: if b(3) != 0 { "single" } else { "" },
        ..plain.clone()
    }
}

/// Three bytes, then codes with their values, numbered nearly as in Word 2.
fn old_para(p: &[u8]) -> Para {
    let mut q = Para { widow: false, ..Para::default() };
    let mut at = 3;
    while let Some(&code) = p.get(at) {
        let v = u16_at(p, at + 1) as i16 as f32 / 20.0;
        match code {
            5 => q.align = ["left", "center", "right", "both"][(p.get(at + 1).copied().unwrap_or(0) & 3) as usize],
            7 => q.keep_lines = p.get(at + 1) == Some(&1),
            8 => q.keep_next = p.get(at + 1) == Some(&1),
            9 => q.page_break_before = p.get(at + 1) == Some(&1),
            // Tab stops: those taken away, then places and kinds.
            0x0F => {
                let t = p.get(at + 2..).unwrap_or(&[]);
                let t = &t[..t.len().min(p.get(at + 1).copied().unwrap_or(0) as usize)];
                let gone = 1 + t.first().copied().unwrap_or(0) as usize * 2;
                let n = t.get(gone).copied().unwrap_or(0) as usize;
                for i in 0..n {
                    let Some(kind) = t.get(gone + 1 + n * 2 + i) else { break };
                    let align = ["left", "center", "right", "decimal"][(kind & 3) as usize];
                    let leader = ["", "dot", "hyphen", "underscore"][(kind >> 3 & 3) as usize];
                    q.tabs.push(TabStop { at: u16_at(t, gone + 1 + i * 2) as f32 / 20.0, align, leader });
                }
                at += 2 + t.len();
                continue;
            }
            0x10 => q.right = v,
            0x11 => q.left = v,
            0x13 => q.first = v,
            0x15 if v > 0.0 => q.line = LineHeight::AtLeast(v),
            0x16 => q.before = v.max(0.0),
            0x17 => q.after = v.max(0.0),
            6 | 0x0A..=0x0E | 0x12 | 0x14 | 0x15 => {}
            _ => break,
        }
        at += if code < 0x0F { 2 } else { 3 };
    }
    q
}

/// A property of Works 5 and later: its number, its value, and the bytes
/// of one that has properties of its own.
type Prop<'a> = (u8, i32, &'a [u8]);

/// Properties: a number, and a kind whose high half gives the length.
fn props(b: &[u8]) -> Vec<Prop<'_>> {
    let mut out = Vec::new();
    let mut p = 0;
    while let Some(&[id, kind]) = b.get(p..p + 2) {
        p += 2;
        let v = match kind >> 4 {
            0 => (id, (kind >> 3 & 1) as i32, &[][..]),
            1 => (id, u16_at(b, p) as i32, &[][..]),
            2 => (id, u32_at(b, p) as i32, &[][..]),
            8 => {
                let n = u32_at(b, p) as usize;
                let Some(r) = b.get(p..).and_then(|r| r.get(4..n)) else { break };
                p += n;
                out.push((id, 0, r));
                continue;
            }
            _ => break,
        };
        p += (kind >> 4) as usize * 2;
        out.push(v);
    }
    out
}

/// Properties that begin with their length.
fn sized(d: &[u8], at: usize) -> Vec<Prop<'_>> {
    d.get(at..).and_then(|r| r.get(4..u32_at(d, at) as usize)).map(props).unwrap_or_default()
}

/// Lengths are in units of which an inch has 914400.
fn points(v: i32) -> f32 {
    v as f32 / 12700.0
}

/// Works 5 and later. The index of the chunks gives the name, number,
/// kind, place and length of each.
fn read_chunks(d: &[u8]) -> Option<Package> {
    let mut parts: Vec<(&[u8], usize, &[u8])> = Vec::new();
    for e in d.get(0x20..)?.chunks_exact(24).take(u16_at(d, 0x0C) as usize) {
        let at = u32_at(e, 16) as usize;
        if let Some(c) = d.get(at..).map(|r| &r[..r.len().min(u32_at(e, 20) as usize)]) {
            parts.push((&e[2..6], at, c));
        }
    }
    let all = |name: &'static [u8]| parts.iter().filter(move |p| p.0 == name);
    let (_, start, text) = *all(b"TEXT").next()?;
    // A table: a header with the count, the places, then what is there.
    let item = |t: &'static [u8], nth: usize, i: usize| {
        let c = all(t).nth(nth)?.2.get(0x14..)?;
        c.get(u32_at(c, i * 4) as usize..)
    };
    let count = all(b"FONT").next().map_or(0, |f| u32_at(f.2, 4) as usize).min(4096);
    let fonts: Vec<String> = (0..count)
        .map_while(|i| {
            let n = item(b"FONT", 0, i)?;
            Some(utf16(n.get(2..)?.get(..u16_at(n, 0) as usize * 2)?))
        })
        .collect();
    let mut plain = Chars { font: fonts.first().cloned().unwrap_or_else(|| "Times New Roman".into()), size: 10.0, ..Chars::default() };
    if let Some(s) = item(b"STSH", 1, 0) {
        new_chars(&sized(s, 2), &fonts, &mut plain);
    }
    let mut chars: Runs<Chars> = Vec::new();
    for (end, p) in all(b"FDPC").flat_map(|p| big_page(p.2)) {
        let mut c = plain.clone();
        new_chars(&p, &fonts, &mut c);
        chars.push((end, c));
    }
    let mut paras: Runs<Para> = all(b"FDPP").flat_map(|p| big_page(p.2)).map(|(end, p)| (end, new_para(&p))).collect();
    chars.sort_by_key(|c| c.0);
    paras.sort_by_key(|p| p.0);
    let units: Vec<u16> = text.chunks_exact(2).map(|c| u16_at(c, 0)).collect();
    let mut placed: Vec<Placed> = Vec::with_capacity(units.len());
    let mut at = 0;
    for c in char::decode_utf16(units.iter().copied()) {
        let c = c.unwrap_or('\u{FFFD}');
        placed.push((start + at * 2, c));
        at += c.len_utf16();
    }
    let (mut size, mut m) = ((612.0, 792.0), [72.0, 90.0, 72.0, 90.0]);
    for (id, v, _) in all(b"DOP ").next().and_then(|p| p.2.get(2..)).map(props).unwrap_or_default() {
        match id {
            1 => size.0 = points(v),
            2 => size.1 = points(v),
            3 => m[3] = points(v),
            4 => m[0] = points(v),
            5 => m[1] = points(v),
            6 => m[2] = points(v),
            _ => {}
        }
    }
    let mut s = page(size.0, size.1, m);
    let mut w = Word::new();
    // The parts of the text by their lengths, then what each is.
    let zones = all(b"STRS").next().map_or(&[][..], |p| p.2);
    let n = (u32_at(zones, 0) as usize).min(zones.len() / 4);
    let (mut from, mut blob, mut main) = (start, 12 + (n + 1) * 4, false);
    for i in 0..n {
        let to = from.saturating_add((u32_at(zones, 12 + i * 4) as usize).saturating_mul(2));
        let part = &placed[placed.partition_point(|t| t.0 < from)..placed.partition_point(|t| t.0 < to)];
        match sized(zones, blob).iter().find(|p| p.0 == 0).map(|p| p.1) {
            Some(1) => {
                story(&mut w, part, &chars, &paras);
                main = true;
            }
            Some(6) => edge(&mut w, &mut s, part, &chars, &paras, false),
            Some(7) => edge(&mut w, &mut s, part, &chars, &paras, true),
            _ => {}
        }
        blob = blob.saturating_add(u32_at(zones, blob).max(4) as usize);
        from = to;
    }
    if !main {
        story(&mut w, &placed, &chars, &paras);
    }
    Some(w.finish(&s))
}

fn utf16(d: &[u8]) -> String {
    String::from_utf16_lossy(&d.chunks_exact(2).map(|c| u16_at(c, 0)).collect::<Vec<_>>())
}

/// A page of properties: the count, the places where they end, and where
/// in the page they are.
fn big_page(p: &[u8]) -> Vec<(usize, Vec<Prop<'_>>)> {
    let n = (u16_at(p, 0) as usize).min(p.len().saturating_sub(8) / 6);
    (0..n).map(|i| (u32_at(p, 8 + i * 4) as usize, sized(p, u16_at(p, 8 + n * 4 + i * 2) as usize))).collect()
}

fn new_chars(p: &[Prop], fonts: &[String], c: &mut Chars) {
    for &(id, v, inner) in p {
        match id {
            2 => c.bold = v != 0,
            3 => c.italic = v != 0,
            0x0C if (12700..=12700 * 1638).contains(&v) => c.size = points(v),
            0x1E => c.underline = if v != 0 { "single" } else { "" },
            // A font for each kind of script; the first is for Latin.
            0x24 => {
                if let Some(f) = props(inner).first().and_then(|f| fonts.get(f.1 as usize)) {
                    c.font = f.clone();
                }
            }
            _ => {}
        }
    }
}

fn new_para(p: &[Prop]) -> Para {
    let mut q = Para { widow: false, ..Para::default() };
    for &(id, v, _) in p {
        let v_pt = points(v).clamp(-1584.0, 1584.0);
        match id {
            4 => q.align = ["left", "right", "center", "both"][(v & 3) as usize],
            0x0C => q.first = v_pt,
            0x0D => q.left = v_pt,
            0x0E => q.right = v_pt,
            0x12 => q.before = v_pt.max(0.0),
            0x13 => q.after = v_pt.max(0.0),
            _ => {}
        }
    }
    q
}

#[cfg(test)]
mod tests {
    use super::super::super::cfb;
    use crate::AnyDocument;

    fn pages(d: Vec<u8>) -> Vec<String> {
        let d = AnyDocument::from_bytes(d, "wps").unwrap();
        (0..d.page_count()).map(|i| d.text(i)).collect()
    }

    fn put(d: &mut [u8], at: usize, v: u32) {
        d[at..at + 4].copy_from_slice(&v.to_le_bytes());
    }

    /// Works 4, as a plain file and in a compound one, whole and cut.
    #[test]
    fn works_old() {
        let text = b"Top\r\n\r\ncaf\xE9 one\r\n\x0Cnext\r\n";
        let mut d = vec![0u8; 0x100];
        d[..2].copy_from_slice(&[6, 0xFE]);
        for (at, v) in [(0x1A, 0x100), (0x1E, 0x105), (0x22, 0x100), (0x26, 0x100 + text.len() as u32), (0x2E, 0x200), (0x32, 10), (0x64, 1440 << 16 | 1440), (0x68, 1440 << 16 | 1440), (0x6C, 12240 << 16 | 15840)] {
            put(&mut d, at, v);
        }
        d.extend(text);
        d.resize(0x20A, 0);
        put(&mut d, 0x200, 0x100);
        put(&mut d, 0x204, 0x100 + text.len() as u32);
        d[0x208] = 3;
        // One run of 20 points, bold.
        put(&mut d, 0x180, 0x100);
        put(&mut d, 0x184, 0x100 + text.len() as u32);
        d[0x188] = 0x70;
        d[0x1F0..0x1F6].copy_from_slice(&[5, 1, 0x18, 0, 0, 40]);
        d[0x1FF] = 1;
        for f in [d.clone(), cfb::make(&[("MN0", &d)])] {
            let p = pages(f);
            assert_eq!(p.len(), 2, "{p:?}");
            assert!(p[0].starts_with("Top") && p[0].contains("café one") && p[1].contains("next"), "{p:?}");
        }
        for n in 0..d.len() {
            if super::is_works(&d[..n]) {
                super::read(&d[..n]);
            }
        }
    }

    #[test]
    fn works_chunks() {
        let text: Vec<u8> = "Žluťoučký\rкот\r".encode_utf16().flat_map(u16::to_le_bytes).collect();
        let mut d = b"CHNKWKS \x04\0\x08\0\x01\0".to_vec();
        d.resize(0x80, 0);
        d[0x22..0x26].copy_from_slice(b"TEXT");
        put(&mut d, 0x30, 0x80);
        put(&mut d, 0x34, text.len() as u32);
        d.extend(text);
        assert_eq!(pages(cfb::make(&[("CONTENTS", &d)])), ["Žluťoučký\nкот\n"]);
        for n in 0..d.len() {
            super::read_chunks(&d[..n]);
        }
    }
}
