//! MacWrite documents of versions 2.2 to 5 (`.mw`, `.mcw`): three windows
//! (footer, header and the text itself), each a list of paragraphs that
//! tells where their data is.

use super::super::package::Package;
use super::super::word::{Chars, LineHeight, Para, Section, TabStop, Word};
use crate::error::{Error, Result};
use crate::util::codepage;

/// The letters that take four bits in compressed text.
const COMMON: &[u8; 15] = b" etnroaisdlhcfp";
/// Where the window of the footer tells of its paragraphs; those of the
/// header and the text follow.
const WINDOWS: usize = 0xAC;
const WINDOW: usize = 46;
/// The code page of the Macintosh.
const MAC: u16 = 10000;
/// Where rulers have the left end of the widest lines, which are as wide
/// as what a printer can print on.
const ORIGIN: f32 = 10.0;

fn u16_at(d: &[u8], p: usize) -> usize {
    d.get(p..p + 2).map_or(0, |b| u16::from_be_bytes([b[0], b[1]]) as usize)
}

fn i16_at(d: &[u8], p: usize) -> i16 {
    u16_at(d, p) as u16 as i16
}

fn u32_at(d: &[u8], p: usize) -> usize {
    u16_at(d, p) << 16 | u16_at(d, p + 2)
}

pub fn is_macwrite(d: &[u8], ext: &str) -> bool {
    let known = d.len() > 0x140 && u16_at(d, 0) == 6 && (0x140..=d.len()).contains(&u32_at(d, 0x10));
    let list = |i: usize| (u32_at(d, WINDOWS + i * WINDOW), u16_at(d, WINDOWS + i * WINDOW + 4));
    known && (0..3).map(list).all(|(at, n)| n % 16 == 0 && at + n <= d.len()) && list(2).1 > 0 || matches!(ext, "mw" | "mcw")
}

/// The names of the fonts that every Macintosh numbers alike.
pub fn font(n: usize) -> (&'static str, &'static str) {
    match n {
        0 => ("Chicago", "swiss"),
        2 => ("New York", "roman"),
        4 => ("Monaco", "modern"),
        5 => ("Venice", "roman"),
        6 => ("London", "roman"),
        7 => ("Athens", "roman"),
        8 => ("San Francisco", "swiss"),
        9 => ("Toronto", "roman"),
        11 => ("Cairo", "swiss"),
        12 => ("Los Angeles", "swiss"),
        13 => ("Zapf Dingbats", "swiss"),
        14 => ("Bookman", "roman"),
        16 => ("Palatino", "roman"),
        18 => ("Zapf Chancery", "roman"),
        20 => ("Times", "roman"),
        21 => ("Helvetica", "swiss"),
        22 => ("Courier", "modern"),
        23 => ("Symbol", "roman"),
        33 => ("Avant Garde", "swiss"),
        34 => ("New Century Schoolbook", "roman"),
        _ => ("Geneva", "swiss"),
    }
}

/// How characters look: their size, style and font.
fn chars(w: &mut Word, d: &[u8]) -> Chars {
    let (name, kind) = font(u16_at(d, 2));
    if !w.fonts.iter().any(|f| f.0 == name) {
        w.fonts.push((name.into(), kind));
    }
    let (size, style) = (d.first().map_or(12.0, |s| (*s).clamp(4, 127) as f32), d.get(1).copied().unwrap_or(0));
    Chars {
        font: name.into(),
        size,
        bold: style & 1 != 0,
        italic: style & 2 != 0,
        underline: if style & 4 != 0 { "single" } else { "" },
        // Raised and lowered letters are as large as the others.
        rise: if style & 0x20 != 0 { size * 0.33 } else if style & 0x40 != 0 { size * -0.25 } else { 0.0 },
        ..Chars::default()
    }
}

/// The text of a paragraph, and where its looks start.
fn text(b: &[u8], packed: bool) -> (Vec<u8>, usize) {
    let n = u16_at(b, 0);
    if !packed {
        let end = (2 + n).min(b.len());
        return (b.get(2..end).unwrap_or(&[]).to_vec(), end + (end & 1));
    }
    let (mut t, mut p) = (Vec::new(), 4);
    let four = |p: usize| b.get(p / 2).map(|b| if p % 2 == 0 { b >> 4 } else { b & 15 });
    while t.len() < n {
        let Some(v) = four(p) else { break };
        p += 1;
        match COMMON.get(v as usize) {
            Some(c) => t.push(*c),
            None => {
                let (Some(h), Some(l)) = (four(p), four(p + 1)) else { break };
                t.push(h << 4 | l);
                p += 2;
            }
        }
    }
    let end = p.div_ceil(2);
    (t, end + (end & 1))
}

/// What stands in a header or footer at a place: the number of the page,
/// the date and the time.
struct Icon {
    x: f32,
    y: f32,
    kind: usize,
}

struct Reader<'a> {
    d: &'a [u8],
    w: Word,
    /// Where the lines of the widest ruler end.
    right: f32,
}

impl Reader<'_> {
    fn icon(&mut self, c: &Chars, kind: usize) {
        match kind {
            0 => self.w.field(c, "PAGE", "1"),
            1 => self.w.field(c, "DATE \\@ \"M/d/yy\"", " "),
            _ => self.w.field(c, "TIME \\@ \"h:mm AM/PM\"", " "),
        }
    }

    /// The paragraphs of a window; whether there is anything in them, and
    /// how high they are.
    fn window(&mut self, n: usize) -> (bool, f32) {
        let d = self.d;
        let at = WINDOWS + n * WINDOW;
        let list = d.get(u32_at(d, at)..).and_then(|l| l.get(..u16_at(d, at + 4))).unwrap_or(&[]);
        // How many lines each paragraph has, and how high they are.
        let mut lines = d.get(u32_at(d, at + 6)..).and_then(|l| l.get(..u16_at(d, at + 10))).unwrap_or(&[]);
        let mut icons: Vec<Icon> = if n == 2 { Vec::new() } else { (0..3).map(|i| Icon { x: i16_at(d, at + 14 + 4 * i) as f32, y: i16_at(d, at + 12 + 4 * i) as f32, kind: i }).filter(|i| i.y >= 0.0).collect() };
        icons.sort_by(|a, b| a.x.total_cmp(&b.x));
        let own = chars(&mut self.w, d.get(at + 30..at + 34).unwrap_or(&[]));
        let mut ruler = Para { widow: false, ..Para::default() };
        let (mut some, mut high) = (!icons.is_empty(), 0f32);
        let mut turn = false;
        for r in list.chunks_exact(16) {
            let (height, state, from) = (i16_at(r, 0) as f32, r[8], u32_at(r, 8) & 0xFF_FFFF);
            let count = u16_at(lines, 0);
            lines = lines.get(2 + count + (count & 1)..).unwrap_or(&[]);
            let b = d.get(from..).and_then(|b| b.get(..u16_at(r, 12))).unwrap_or(&[]);
            if b.is_empty() {
                turn = high > 0.0;
                continue;
            }
            if height == 0.0 {
                self.ruler(b, &mut ruler);
                continue;
            }
            let mut p = Para { page_break_before: std::mem::take(&mut turn), ..ruler.clone() };
            if state & 4 == 0 || state & 3 != 0 {
                p.align = ["left", "center", "right", "both"][(state & 3) as usize];
            }
            high += height.abs();
            if height < 0.0 {
                let side = |i: usize| i16_at(b, 2 * i) as f32;
                let (w, h) = (side(3) - side(1), side(2) - side(0));
                if b.len() > 18 && w > 0.0 && h > 0.0 {
                    let id = self.w.media_of(b[8..].to_vec(), "pct");
                    self.w.inline(w, h, &Word::picture(id, w, h, [0.0; 4], 0.0));
                    (p.left, p.first, p.align) = (side(1).max(0.0), 0.0, "left");
                    some = true;
                }
                self.w.para(&p, &own);
                continue;
            }
            p.line = LineHeight::Exactly(height / count.max(1) as f32);
            let (t, mut at) = text(b, state & 8 != 0);
            let runs = u16_at(b, at) / 6;
            at += 2;
            let mut c = own.clone();
            let body = t.strip_suffix(b"\r").unwrap_or(&t);
            some |= body.iter().any(|c| !c.is_ascii_whitespace());
            let start = |i: usize| if i < runs { u16_at(b, at + 6 * i) } else { t.len() };
            for i in 0..runs {
                c = chars(&mut self.w, b.get(at + 6 * i + 2..).unwrap_or(&[]));
                if let Some(t) = body.get(start(i)..start(i + 1).min(body.len())) {
                    self.w.text(&c, &codepage::decode(MAC, t).replace('\r', "\n"));
                }
            }
            // An icon is in the line that is at its height.
            for i in icons.extract_if(.., |i| i.y < high) {
                p.tabs.push(TabStop { at: i.x, align: "left", leader: "" });
                self.w.text(&own, "\t");
                self.icon(&own, i.kind);
            }
            self.w.para(&p, &c);
        }
        if !icons.is_empty() {
            let mut p = ruler;
            for i in icons {
                p.tabs.push(TabStop { at: i.x, align: "left", leader: "" });
                self.w.text(&own, "\t");
                self.icon(&own, i.kind);
            }
            self.w.para(&p, &own);
            high += own.size * 1.25;
        }
        (some, high)
    }

    fn ruler(&self, b: &[u8], p: &mut Para) {
        let at = |i: usize| i16_at(b, i) as f32;
        p.align = ["left", "center", "right", "both"][(b.get(4).copied().unwrap_or(0) & 3) as usize];
        p.left = at(0);
        p.first = at(8) - at(0);
        p.right = (self.right - at(2)).max(0.0);
        // Those with a sign are for decimal points.
        p.tabs = (0..b.get(5).copied().unwrap_or(0).min(10) as usize).map(|i| at(10 + 2 * i)).filter(|t| *t != 0.0).map(|t| TabStop { at: t.abs(), align: if t < 0.0 { "decimal" } else { "left" }, leader: "" }).collect();
    }
}

pub fn read(d: &[u8]) -> Result<Package> {
    if u16_at(d, 0) != 6 || d.len() < 0x140 {
        return Err(Error::Unsupported("this version of MacWrite".into()));
    }
    // The record of the printer: the parts of the paper that it prints on,
    // and the paper itself, from the first.
    let side = |i: usize| i16_at(d, 0x30 + 2 * i) as f32;
    let (mut paper, mut left, mut top) = ((612.0, 792.0), 30.0, 30.0);
    if (200.0..5000.0).contains(&(side(6) - side(4))) && (200.0..5000.0).contains(&(side(7) - side(5))) {
        paper = (side(7) - side(5), side(6) - side(4));
        (left, top) = ((-side(5)).clamp(0.0, 72.0), (-side(4)).clamp(0.0, 72.0));
    }
    let list = d.get(u32_at(d, WINDOWS + 2 * WINDOW)..).and_then(|l| l.get(..u16_at(d, WINDOWS + 2 * WINDOW + 4))).unwrap_or(&[]);
    let right = list.chunks_exact(16).filter(|r| i16_at(r, 0) == 0 && u16_at(r, 12) >= 10).map(|r| i16_at(d, (u32_at(r, 8) & 0xFF_FFFF) + 2) as f32).fold(480.0, f32::max).min(paper.0);
    let mut r = Reader { d, w: Word::new(), right };
    let from = left - ORIGIN;
    let mut s = Section { width: paper.0, height: paper.1, margin: [top, (paper.0 - from - right).max(0.0), top, from], header: top, footer: top, ..Section::default() };
    for n in 0..2 {
        r.w.open();
        let (some, high) = r.window(n);
        let t = r.w.close();
        if some {
            let id = r.w.header(&t, n == 0);
            let (to, side) = if n == 0 { (&mut s.footers, 2) } else { (&mut s.headers, 0) };
            to[2] = Some(id);
            s.margin[side] += high;
            // Titles have a page without them.
            s.title = d[8] != 0;
        }
    }
    r.window(2);
    Ok(r.w.finish(&s))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::AnyDocument;

    /// A document of the paragraphs of its three windows: height, state
    /// and data.
    fn file(windows: [&[(i16, u8, Vec<u8>)]; 3]) -> Vec<u8> {
        let mut d = vec![0u8; 0x140];
        d[1] = 6;
        for (i, v) in [0i16, 0, 340, 260, -30, -20, 370, 280].iter().enumerate() {
            d[0x30 + 2 * i..0x32 + 2 * i].copy_from_slice(&v.to_be_bytes());
        }
        for (n, w) in windows.iter().enumerate() {
            let mut list = Vec::new();
            for (height, state, data) in *w {
                list.extend([&height.to_be_bytes()[..], &[0; 6], &(d.len() as u32 | (*state as u32) << 24).to_be_bytes(), &(data.len() as u16).to_be_bytes(), &[0; 2]].concat());
                d.extend(data);
            }
            let at = WINDOWS + n * WINDOW;
            let from = d.len() as u32;
            d[at..at + 4].copy_from_slice(&from.to_be_bytes());
            d[at + 4..at + 6].copy_from_slice(&(list.len() as u16).to_be_bytes());
            for i in 0..3 {
                d[at + 12 + 4 * i..at + 14 + 4 * i].copy_from_slice(&(-14i16).to_be_bytes());
            }
            d[at + 30..at + 34].copy_from_slice(&[12, 0, 0, 3]);
            d.extend(list);
        }
        let end = d.len() as u32;
        d[0x10..0x14].copy_from_slice(&end.to_be_bytes());
        d
    }

    /// A paragraph, packed or not, all of whose text looks alike.
    fn para(t: &str, packed: bool, look: [u8; 4]) -> (i16, u8, Vec<u8>) {
        let mut b = (t.len() as u16).to_be_bytes().to_vec();
        if packed {
            let mut half = Vec::new();
            for c in t.bytes() {
                match COMMON.iter().position(|k| *k == c) {
                    Some(i) => half.push(i as u8),
                    None => half.extend([15, c >> 4, c & 15]),
                }
            }
            half.push(0);
            b.extend(half.chunks_exact(2).map(|h| h[0] << 4 | h[1]));
        } else {
            b.extend(t.bytes());
        }
        b.resize(b.len().next_multiple_of(2), 0);
        b.extend([0, 6, 0, 0]);
        b.extend(look);
        (15, if packed { 8 } else { 0 }, b)
    }

    fn ruler() -> (i16, u8, Vec<u8>) {
        (0, 0, [10u16, 250, 0x0002, 0, 10, 90, (-150i16) as u16].iter().flat_map(|v| v.to_be_bytes()).collect())
    }

    #[test]
    fn windows_and_pages() {
        let mut center = para("Tall", false, [12, 1, 0, 2]);
        center.1 |= 1;
        let gap = (20, 0, Vec::new());
        let main = [ruler(), para("Hello, packed world\r", true, [10, 0, 0, 20]), center, gap, para("next page\r", true, [10, 0x20, 0, 21])];
        let mut d = file([&[ruler(), para("foot\r", true, [9, 0, 0, 3])], &[], &main]);
        // The number of the page stands in the header.
        let at = WINDOWS + WINDOW + 12;
        d[at..at + 4].copy_from_slice(&[0, 0, 0, 100]);
        let doc = AnyDocument::from_bytes(d.clone(), "").unwrap();
        assert_eq!((doc.format(), doc.page_count(), doc.page_size(0)), ("MWRT", 2, (300.0, 400.0)));
        let (one, two) = (doc.text(0), doc.text(1));
        assert!(one.contains("Hello, packed world\nTall") && one.contains("foot") && one.contains('1'), "{one}");
        assert!(two.contains("next page") && two.contains("foot") && two.contains('2'), "{two}");
        for n in (0..d.len()).step_by(3) {
            drop(read(&d[..n]));
        }
        assert!(AnyDocument::from_bytes(b"\0\x03 an older one".to_vec(), "mcw").is_err());
    }

    #[test]
    fn packed_text() {
        let (_, _, b) = para("it's (packed) text", true, [10, 0, 0, 2]);
        let (t, at) = text(&b, true);
        assert_eq!((t.as_slice(), u16_at(&b, at)), (&b"it's (packed) text"[..], 6));
        assert_eq!(text(&b[..4], true).0, b"it");
    }
}
