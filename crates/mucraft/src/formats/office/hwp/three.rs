//! HWP 3 files, the format of Hangul 3.0 to 97: one stream of styles and
//! paragraphs, as Hancom describes it, written here as OWPML parts.

use super::super::dom::Dom;
use super::super::package::Package;
use super::super::word::escape;
use super::owpml;
use crate::error::{Error, Result};
use crate::filter::inflate::inflate_raw;
use crate::util::codepage;
use std::collections::HashMap;
use std::fmt::Write;

pub fn is_hwp3(d: &[u8]) -> bool {
    d.starts_with(b"HWP Document File V3.00 \x1A\x01\x02\x03\x04\x05")
}

struct Cursor<'a> {
    d: &'a [u8],
    p: usize,
}

impl<'a> Cursor<'a> {
    fn take(&mut self, n: usize) -> &'a [u8] {
        let a = self.p.min(self.d.len());
        let b = a.saturating_add(n).min(self.d.len());
        self.p = self.p.saturating_add(n);
        &self.d[a..b]
    }

    fn u8(&mut self) -> u8 {
        self.take(1).first().copied().unwrap_or(0)
    }

    fn u16(&mut self) -> u16 {
        let b = self.take(2);
        if b.len() == 2 { u16::from_le_bytes([b[0], b[1]]) } else { 0 }
    }

    fn u32(&mut self) -> u32 {
        self.u16() as u32 | (self.u16() as u32) << 16
    }

    fn done(&self) -> bool {
        self.p >= self.d.len()
    }
}

fn u16_at(d: &[u8], p: usize) -> u16 {
    d.get(p..p + 2).map_or(0, |b| u16::from_le_bytes([b[0], b[1]]))
}

fn i16_at(d: &[u8], p: usize) -> i32 {
    u16_at(d, p) as i16 as i32
}

fn i32_at(d: &[u8], p: usize) -> i32 {
    d.get(p..p + 4).map_or(0, |b| i32::from_le_bytes([b[0], b[1], b[2], b[3]]))
}

/// A character of the code that Hangul had before Unicode: syllables in the
/// combining code, signs and Chinese characters in the order of KS X 1001.
fn char_of(c: u16) -> Option<char> {
    let ks = |row: u16, col: u16| codepage::decode(949, &[(0xA1 + row) as u8, (0xA1 + col) as u8]).chars().next().filter(|c| *c != '\u{FFFD}');
    match c {
        0x20..=0x7E => char::from_u32(c as u32),
        0xA0..=0xFF => char::from_u32(c as u32),
        0x3401..=0x37FF => {
            // Rows of 94, each at a multiple of 96.
            let i = c - 0x3401;
            ks(i / 0x60, i % 0x60).filter(|_| i % 0x60 < 94)
        }
        0x4000..=0x5317 => {
            let i = c - 0x4000;
            ks(0x29 + i / 94, i % 94)
        }
        0x8000.. => syllable(c),
        _ => None,
    }
}

fn syllable(c: u16) -> Option<char> {
    let (first, middle, last) = (c >> 10 & 31, c >> 5 & 31, c & 31);
    let cho = (2..=20).contains(&first).then(|| first - 2);
    let jung = match middle {
        3..=7 => Some(middle - 3),
        10..=15 => Some(middle - 5),
        18..=23 => Some(middle - 7),
        26..=29 => Some(middle - 9),
        _ => None,
    };
    let jong = match last {
        2..=17 => last - 1,
        19..=29 => last - 2,
        _ => 0,
    };
    match (cho, jung) {
        (Some(a), Some(b)) => char::from_u32(0xAC00 + (a as u32 * 21 + b as u32) * 28 + jong as u32),
        (Some(a), None) => "ㄱㄲㄴㄷㄸㄹㅁㅂㅃㅅㅆㅇㅈㅉㅊㅋㅌㅍㅎ".chars().nth(a as usize),
        (None, Some(b)) => char::from_u32(0x314F + b as u32),
        (None, None) if jong > 0 => "ㄱㄲㄳㄴㄵㄶㄷㄹㄺㄻㄼㄽㄾㄿㅀㅁㅂㅄㅅㅆㅇㅈㅊㅋㅌㅍㅎ".chars().nth(jong as usize - 1),
        _ => None,
    }
}

/// Text of single bytes and of pairs with the high byte first.
fn text_of(d: &[u8]) -> String {
    let mut s = String::new();
    let mut i = 0;
    while i < d.len() && d[i] != 0 {
        if d[i] >= 0x80 && i + 1 < d.len() {
            s.extend(syllable(u16::from_be_bytes([d[i], d[i + 1]])));
            i += 2;
        } else {
            s.push(d[i] as char);
            i += 1;
        }
    }
    s
}

const COLORS: [[u8; 3]; 8] = [[0; 3], [0, 0, 255], [0, 255, 0], [0, 255, 255], [255, 0, 0], [255, 0, 255], [255, 255, 0], [255; 3]];

fn hex(c: [u8; 3]) -> String {
    format!("#{:02X}{:02X}{:02X}", c[0], c[1], c[2])
}

/// A colour of which a share of hundred parts is there.
fn tint(c: [u8; 3], share: u8) -> String {
    let p = share.min(100) as u32;
    hex(c.map(|v| (255 - (255 - v as u32) * p / 100) as u8))
}

fn rgb(v: i32) -> String {
    hex([v as u8, (v >> 8) as u8, (v >> 16) as u8])
}

struct Writer {
    x: String,
    letters: Vec<Vec<u8>>,
    shapes: Vec<Vec<u8>>,
    frames: Vec<String>,
    /// The same by what they are made of.
    known: HashMap<(u8, Vec<u8>), usize>,
    pictures: HashMap<String, Vec<u8>>,
    /// The shape of the paragraph before.
    shape: Vec<u8>,
    depth: u32,
}

macro_rules! put {
    ($w:expr, $($t:tt)*) => { let _ = write!($w.x, $($t)*); };
}

pub fn read(d: &[u8]) -> Result<Package> {
    let info = d.get(30..158).ok_or_else(|| Error::Syntax("Hangul document without its properties".into()))?;
    if u16_at(info, 96) != 0 {
        return Err(Error::Unsupported("encrypted Hangul document".into()));
    }
    let summary = d.get(158..158 + 1008).unwrap_or(&[]);
    let body = 158 + 1008 + u16_at(info, 126) as usize;
    let rest = d.get(body..).unwrap_or(&[]);
    let unpacked;
    let data = if info[124] != 0 {
        unpacked = inflate_raw(rest, rest.len() * 4).0;
        &unpacked[..]
    } else {
        rest
    };
    let mut c = Cursor { d: data, p: 0 };
    let mut faces: Vec<Vec<String>> = Vec::new();
    for _ in 0..7 {
        let n = c.u16() as usize;
        faces.push((0..n.min(2000)).map(|_| text_of(c.take(40))).collect());
    }
    for _ in 0..(c.u16() as usize).min(2000) {
        c.take(238);
    }
    let mut w = Writer { x: String::new(), letters: Vec::new(), shapes: Vec::new(), frames: vec!["<leftBorder type=\"NONE\"/>".into()], known: HashMap::new(), pictures: HashMap::new(), shape: Vec::new(), depth: 0 };
    put!(w, "<sec>");
    let start = c.p;
    // Pictures come after the text that refers to them.
    w.list(&mut c);
    while !c.done() {
        let (id, n) = (c.u32(), c.u32() as usize);
        if id == 0 && n == 0 {
            break;
        }
        let b = c.take(n);
        if id == 1 && b.len() > 32 {
            w.pictures.insert(text_of(&b[..16]).to_ascii_lowercase(), b[32..].to_vec());
        }
    }
    w.x.clear();
    put!(w, "<sec>");
    let page = section(info);
    w.x.push_str(&page);
    c.p = start;
    w.list(&mut c);
    put!(w, "</sec>");
    let text = Dom::parse(std::mem::take(&mut w.x).into_bytes());
    w.head(&faces);
    let head = Dom::parse(std::mem::take(&mut w.x).into_bytes());
    let wide = |d: &[u8]| d.chunks_exact(2).map(|b| u16::from_le_bytes([b[0], b[1]])).take_while(|c| *c != 0).filter_map(char_of).collect::<String>();
    let file = |n: &str| w.pictures.get(n).cloned();
    Ok(owpml::read(&owpml::Parts { head: &head, sections: &[text], masters: &HashMap::new(), file: &file, title: wide(summary.get(..112).unwrap_or(&[])), author: wide(summary.get(224..336).unwrap_or(&[])) }))
}

/// The page, as a paragraph of its own that takes no room.
fn section(d: &[u8]) -> String {
    let v = |p: usize| u16_at(d, p) as u32 * 4;
    let mut s = format!(
        "<p hidden=\"1\"><run><secPr outlineShapeIDRef=\"0\"><startNum page=\"{}\"/><pagePr landscape=\"{}\" width=\"{}\" height=\"{}\"><margin top=\"{}\" bottom=\"{}\" left=\"{}\" right=\"{}\" header=\"{}\" footer=\"{}\" gutter=\"{}\"/></pagePr>",
        u16_at(d, 98),
        if d[5] == 1 { "NARROWLY" } else { "WIDELY" },
        v(8),
        v(6),
        v(10),
        v(12),
        v(14),
        v(16),
        v(18),
        v(20),
        v(22)
    );
    if u16_at(d, 120) != 0 {
        let _ = write!(s, "<pageBorderFill type=\"BOTH\" borderFillIDRef=\"{}\" textBorder=\"PAPER\"><offset left=\"{}\" right=\"{}\" top=\"{}\" bottom=\"{}\"/></pageBorderFill>", 9000 + u16_at(d, 120).min(4), v(112), v(114), v(116), v(118));
    }
    s.push_str("</secPr></run></p>");
    s
}

/// The kinds of lines in the order of the menu.
fn line_kind(n: u8) -> (&'static str, &'static str) {
    match n {
        0 => ("NONE", "0.1"),
        1 => ("SOLID", "0.12"),
        2 => ("SOLID", "0.5"),
        3 => ("DOT", "0.12"),
        4 => ("DOUBLE_SLIM", "0.5"),
        _ => ("SOLID", "0.12"),
    }
}

impl Writer {
    fn id(&mut self, kind: u8, key: &[u8]) -> usize {
        let list = if kind == 0 { &mut self.letters } else { &mut self.shapes };
        *self.known.entry((kind, key.to_vec())).or_insert_with(|| {
            list.push(key.to_vec());
            list.len() - 1
        })
    }

    /// The number of a frame: its lines (left, right, top, bottom) and
    /// colour.
    fn frame(&mut self, lines: [u8; 4], color: Option<String>) -> usize {
        let mut s = String::new();
        for (n, l) in ["leftBorder", "rightBorder", "topBorder", "bottomBorder"].into_iter().zip(lines) {
            let (kind, width) = line_kind(l);
            let _ = write!(s, "<{n} type=\"{kind}\" width=\"{width} mm\" color=\"#000000\"/>");
        }
        if let Some(c) = color {
            let _ = write!(s, "<fillBrush><winBrush faceColor=\"{c}\"/></fillBrush>");
        }
        if let Some(i) = self.frames.iter().position(|f| *f == s) {
            return i;
        }
        self.frames.push(s);
        self.frames.len() - 1
    }

    fn head(&mut self, faces: &[Vec<String>]) {
        const LANGS: [(&str, &str); 7] = [("HANGUL", "hangul"), ("LATIN", "latin"), ("HANJA", "hanja"), ("JAPANESE", "japanese"), ("OTHER", "other"), ("SYMBOL", "symbol"), ("USER", "user")];
        let shapes = std::mem::take(&mut self.shapes);
        let borders: Vec<usize> = shapes
            .iter()
            .map(|s| {
                let (shade, on) = (s.get(180).copied().unwrap_or(0), s.get(181).copied().unwrap_or(0) != 0);
                if on || shade > 0 { self.frame([on as u8; 4], (shade > 0).then(|| tint([0; 3], shade))) } else { 0 }
            })
            .collect();
        put!(self, "<head><refList><fontfaces>");
        for ((lang, _), list) in LANGS.iter().zip(faces) {
            put!(self, "<fontface lang=\"{lang}\">");
            for (i, f) in list.iter().enumerate() {
                put!(self, "<font id=\"{i}\" face=\"");
                escape(&mut self.x, f);
                put!(self, "\"/>");
            }
            put!(self, "</fontface>");
        }
        put!(self, "</fontfaces><borderFills>");
        for (i, f) in std::mem::take(&mut self.frames).iter().enumerate() {
            put!(self, "<borderFill id=\"{i}\">{f}</borderFill>");
        }
        for k in 1..=4u8 {
            let (kind, width) = line_kind(k);
            put!(self, "<borderFill id=\"{}\">", 9000 + k as u32);
            for n in ["leftBorder", "rightBorder", "topBorder", "bottomBorder"] {
                put!(self, "<{n} type=\"{kind}\" width=\"{width} mm\" color=\"#000000\"/>");
            }
            put!(self, "</borderFill>");
        }
        put!(self, "</borderFills><charProperties>");
        for (i, c) in std::mem::take(&mut self.letters).iter().enumerate() {
            let b = |p: usize| c.get(p).copied().unwrap_or(0);
            // Sizes in 25ths of a point.
            put!(self, "<charPr id=\"{i}\" height=\"{}\" textColor=\"{}\" shadeColor=\"{}\">", u16_at(c, 0) as u32 * 4, hex(COLORS[(b(24) & 7) as usize]), if b(25) > 0 { tint(COLORS[(b(23) & 7) as usize], b(25)) } else { "none".into() });
            for (n, at) in [("fontRef", 2), ("ratio", 9), ("spacing", 16)] {
                put!(self, "<{n}");
                for (k, (_, l)) in LANGS.iter().enumerate() {
                    let v = b(at + k);
                    put!(self, " {l}=\"{}\"", if at == 16 { v as i8 as i32 } else { v as i32 });
                }
                put!(self, "/>");
            }
            for (bit, n) in [(0, "<italic/>"), (1, "<bold/>"), (2, "<underline type=\"BOTTOM\" shape=\"SOLID\"/>"), (5, "<supscript/>"), (6, "<subscript/>")] {
                if b(26) >> bit & 1 != 0 {
                    self.x.push_str(n);
                }
            }
            put!(self, "</charPr>");
        }
        put!(self, "</charProperties><tabProperties>");
        let stops = |s: &[u8]| -> Vec<(u8, bool, u32)> { (0..40).map(|i| 12 + i * 4).map(|p| (s.get(p).copied().unwrap_or(0), s.get(p + 1).copied().unwrap_or(0) != 0, u16_at(s, p + 2) as u32 * 4)).filter(|t| t.2 > 0).collect() };
        for (i, s) in shapes.iter().enumerate() {
            put!(self, "<tabPr id=\"{i}\">");
            for (kind, dots, at) in stops(s) {
                // The measures of paragraphs are doubled without a switch.
                put!(self, "<tabItem pos=\"{}\" type=\"{}\" leader=\"{}\"/>", at, ["LEFT", "RIGHT", "CENTER", "DECIMAL"][(kind & 3) as usize], if dots { "DOT" } else { "NONE" });
            }
            put!(self, "</tabPr>");
        }
        put!(self, "</tabProperties><paraProperties>");
        for (i, s) in shapes.iter().enumerate() {
            let v = |p: usize| i16_at(s, p) * 8;
            let align = ["JUSTIFY", "LEFT", "RIGHT", "CENTER", "DISTRIBUTE", "DISTRIBUTE_SPACE", "JUSTIFY", "JUSTIFY"][(s.get(11).copied().unwrap_or(0) & 7) as usize];
            put!(self, "<paraPr id=\"{i}\" tabPrIDRef=\"{i}\"><align horizontal=\"{align}\"/><breakSetting breakNonLatinWord=\"BREAK_WORD\"/><margin>");
            for (n, x) in [("left", v(0)), ("right", v(2)), ("intent", v(4)), ("next", v(8)), ("prev", v(183))] {
                put!(self, "<{n} value=\"{x}\" unit=\"HWPUNIT\"/>");
            }
            let gap = u16_at(s, 6);
            if gap & 0x8000 != 0 {
                put!(self, "</margin><lineSpacing type=\"FIXED\" value=\"{}\"/>", (gap & 0x7FFF) as u32 * 8);
            } else {
                put!(self, "</margin><lineSpacing type=\"PERCENT\" value=\"{gap}\"/>");
            }
            put!(self, "<border borderFillIDRef=\"{}\" offsetLeft=\"0\" offsetRight=\"0\" offsetTop=\"0\" offsetBottom=\"0\"/></paraPr>", borders[i]);
        }
        put!(self, "</paraProperties></refList></head>");
    }

    /// Paragraphs up to the empty one that ends a list.
    fn list(&mut self, c: &mut Cursor) {
        self.depth += 1;
        let outer = std::mem::take(&mut self.shape);
        let mut columns = (1u8, 0u16);
        while !c.done() && self.depth < 40 {
            let same = c.u8() != 0;
            let (count, lines, mixed, flags) = (c.u16() as usize, c.u16() as usize, c.u8() != 0, c.u8());
            c.take(5);
            let main = c.take(31).to_vec();
            if count == 0 {
                break;
            }
            if !same {
                self.shape = c.take(187).to_vec();
            }
            c.take(lines * 14);
            let mut letters: Vec<usize> = Vec::new();
            let main = self.id(0, &main);
            if mixed {
                let mut last = main;
                for _ in 0..count {
                    if c.done() {
                        break;
                    }
                    if c.u8() != 1 {
                        let l = c.take(31).to_vec();
                        last = self.id(0, &l);
                    }
                    letters.push(last);
                }
            }
            let shape = self.shape.clone();
            let id = self.id(1, &shape);
            put!(self, "<p paraPrIDRef=\"{id}\" pageBreak=\"{}\" columnBreak=\"{}\"><run charPrIDRef=\"{main}\">", flags >> 1 & 1, flags & 1);
            let now = (shape.get(172).copied().unwrap_or(1).max(1), u16_at(&shape, 174));
            if self.depth == 1 && now != columns {
                put!(self, "<ctrl><colPr colCount=\"{}\" sameSz=\"1\" sameGap=\"{}\"><colLine type=\"{}\"/></colPr></ctrl>", now.0, now.1 as u32 * 4, if shape.get(173) == Some(&0) { "NONE" } else { "SOLID" });
                columns = now;
            }
            self.chars(c, count, main, &letters);
            put!(self, "</run></p>");
        }
        self.shape = outer;
        self.depth -= 1;
    }

    fn chars(&mut self, c: &mut Cursor, count: usize, main: usize, letters: &[usize]) {
        let mut open = main;
        let mut plain = String::new();
        let mut i = 0;
        macro_rules! flush {
            () => {
                if !plain.is_empty() {
                    put!(self, "<t>");
                    escape(&mut self.x, &plain);
                    put!(self, "</t>");
                    plain.clear();
                }
            };
        }
        while i < count && !c.done() {
            let shape = letters.get(i).copied().unwrap_or(main);
            if shape != open {
                flush!();
                put!(self, "</run><run charPrIDRef=\"{shape}\">");
                open = shape;
            }
            let code = c.u16();
            i += 1;
            if code >= 32 {
                plain.extend(char_of(code));
                continue;
            }
            if code == 13 {
                break;
            }
            flush!();
            // What a code has besides itself within the count.
            i += match code {
                7 => 41,
                8 => 47,
                22 => 11,
                23 => 4,
                24 | 25 => 2,
                26 => 122,
                28 => 31,
                30 | 31 => 1,
                _ => 3,
            };
            self.code(c, code);
        }
        flush!();
    }

    fn code(&mut self, c: &mut Cursor, code: u16) {
        match code {
            7 => drop(c.take(82)),
            8 => {
                let b = c.take(94);
                let v = |i: usize| u16_at(b, 80 + i * 2);
                put!(self, "<t>{}년 {}월 {}일</t>", v(0), v(1), v(3));
            }
            9 => {
                c.take(6);
                put!(self, "<t><tab/></t>");
            }
            10 => self.table(c),
            11 => self.picture(c),
            14 => {
                c.take(6);
                let b = c.take(84);
                let v = |p: usize| i16_at(b, p) * 4;
                put!(self, "<line textWrap=\"IN_FRONT_OF_TEXT\"><orgSz width=\"{}\" height=\"{}\"/>", v(42).max(1), v(44).max(1));
                self.place(b, v(42), v(44));
                put!(self, "<lineShape color=\"{}\" width=\"{}\" style=\"SOLID\"/><startPt x=\"{}\" y=\"{}\"/><endPt x=\"{}\" y=\"{}\"/></line>", tint(COLORS[(b.get(82).copied().unwrap_or(0) & 7) as usize], 100), v(78).max(10), v(70), v(72), v(74), v(76));
            }
            15 => {
                // A comment, which is not shown.
                c.take(14);
                let x = self.x.len();
                self.list(c);
                self.x.truncate(x);
            }
            16 => {
                c.take(6);
                let b = c.take(10);
                let name = if b.get(8) == Some(&1) { "footer" } else { "header" };
                put!(self, "<ctrl><{name} applyPageType=\"{}\"><subList>", ["BOTH", "EVEN", "ODD", "BOTH"][(b.get(9).copied().unwrap_or(0) & 3) as usize]);
                self.list(c);
                put!(self, "</subList></{name}></ctrl>");
            }
            17 => {
                c.take(6);
                let b = c.take(14);
                let name = if u16_at(b, 10) == 1 { "endNote" } else { "footNote" };
                put!(self, "<ctrl><{name}><subList>");
                self.list(c);
                put!(self, "</subList></{name}></ctrl>");
            }
            18 | 19 => {
                let b = c.take(6);
                let kind = ["PAGE", "FOOTNOTE", "ENDNOTE", "PICTURE", "TABLE", "EQUATION"][(u16_at(b, 0) as usize).min(5)];
                let name = if code == 18 { "autoNum" } else { "newNum" };
                put!(self, "<ctrl><{name} num=\"{}\" numType=\"{kind}\"/></ctrl>", u16_at(b, 2));
            }
            20 => {
                let b = c.take(6);
                let places = ["NONE", "TOP_LEFT", "TOP_CENTER", "TOP_RIGHT", "BOTTOM_LEFT", "BOTTOM_CENTER", "BOTTOM_RIGHT", "TOP_OUTSIDE", "BOTTOM_OUTSIDE"];
                let kind = u16_at(b, 2);
                put!(self, "<ctrl><pageNum pos=\"{}\" formatType=\"{}\" sideChar=\"{}\"/></ctrl>", places.get(u16_at(b, 0) as usize).unwrap_or(&"NONE"), ["DIGIT", "ROMAN_CAPITAL", "ROMAN_SMALL"][(kind % 3) as usize], if kind >= 3 { "-" } else { "" });
            }
            21 => {
                let b = c.take(6);
                if u16_at(b, 0) == 1 {
                    let v = u16_at(b, 2);
                    put!(self, "<ctrl><pageHiding hideHeader=\"{}\" hideFooter=\"{}\" hidePageNum=\"{}\"/></ctrl>", v & 1, v >> 1 & 1, v >> 2 & 1);
                }
            }
            22 => {
                let t = text_of(c.take(22).get(..20).unwrap_or(&[]));
                put!(self, "<t>");
                escape(&mut self.x, &t);
                put!(self, "</t>");
            }
            23 => {
                let b = c.take(8);
                let t: String = (0..3).map(|i| u16_at(b, i * 2)).take_while(|c| *c != 0).filter_map(char_of).collect();
                put!(self, "<compose composeText=\"");
                escape(&mut self.x, &t);
                put!(self, "\"/>");
            }
            24 => {
                c.take(4);
                put!(self, "<t><hyphen/></t>");
            }
            25 => drop(c.take(4)),
            26 => drop(c.take(244)),
            28 => self.outline(c.take(62)),
            30 | 31 => {
                c.take(2);
                put!(self, "<t><{}/></t>", if code == 30 { "nbSpace" } else { "fwSpace" });
            }
            // All others say how much data they have.
            _ => {
                let n = c.u32() as usize;
                c.take(2);
                c.take(n);
            }
        }
    }

    /// The number or bullet that a paragraph of an outline starts with.
    fn outline(&mut self, b: &[u8]) {
        let (kind, form, level) = (u16_at(b, 0), b.get(2).copied().unwrap_or(0), (b.get(3).copied().unwrap_or(0) as usize).min(6));
        if kind != 1 {
            return;
        }
        let n = |i: usize| u16_at(b, 4 + i * 2) as u32 + 1;
        let own = u16_at(b, 18 + level * 2);
        let text = if form >= 129 || form == 128 && own >= 0x100 {
            match char_of(own).filter(|_| form == 128) {
                Some(c) => c.to_string(),
                None => ["●", "■", "◆", "▶"][(form.max(129) as usize - 129).min(3)].into(),
            }
        } else {
            let formats: [&str; 7] = match form {
                2 => ["ROMAN_CAPITAL", "LATIN_CAPITAL", "DIGIT", "LATIN_SMALL", "DIGIT", "LATIN_SMALL", "ROMAN_SMALL"],
                3 | 4 => ["DIGIT"; 7],
                _ => ["DIGIT", "HANGUL_SYLLABLE", "DIGIT", "HANGUL_SYLLABLE", "DIGIT", "HANGUL_SYLLABLE", "CIRCLED_DIGIT"],
            };
            let one = |i: usize| owpml::number(n(i), formats[i]);
            if matches!(form, 3 | 4) {
                (0..=level).map(one).collect::<Vec<_>>().join(".") + "."
            } else {
                let s = one(level);
                let deco = |k: usize| char_of(u16_at(b, 32 + level * 4 + k * 2)).map_or(String::new(), |c| c.to_string());
                match (form, level) {
                    (0 | 128, _) => deco(0) + &s + &deco(1),
                    (_, 0 | 1) => s + ".",
                    (_, 2 | 3) => s + ")",
                    (_, 4 | 5) => format!("({s})"),
                    _ => s,
                }
            }
        };
        put!(self, "<t>");
        escape(&mut self.x, &(text + " "));
        put!(self, "</t>");
    }

    /// Size and place, which tables and pictures have alike.
    fn place(&mut self, b: &[u8], w: i32, h: i32) {
        let base = b.get(8).copied().unwrap_or(0);
        let spot = |v: i32, names: [&str; 3]| match v {
            -1..0 => (names[0].to_string(), 0),
            -2 => (names[1].to_string(), 0),
            -3 => (names[2].to_string(), 0),
            v => (names[0].to_string(), v.max(0) * 4),
        };
        let (x, y) = (spot(i16_at(b, 10), ["LEFT", "RIGHT", "CENTER"]), spot(i16_at(b, 12), ["TOP", "BOTTOM", "CENTER"]));
        let from = ["PARA", "PARA", "PAGE", "PAPER"][(base & 3) as usize];
        put!(self, "<sz width=\"{w}\" height=\"{h}\" widthRelTo=\"ABSOLUTE\"/>");
        put!(self, "<pos treatAsChar=\"{}\" vertRelTo=\"{from}\" horzRelTo=\"{from}\" horzAlign=\"{}\" horzOffset=\"{}\" vertAlign=\"{}\" vertOffset=\"{}\"/>", (base == 0) as u8, x.0, x.1, y.0, y.1);
        let m = |i: usize| i16_at(b, 18 + i * 2).max(0) * 4;
        put!(self, "<outMargin left=\"{}\" right=\"{}\" top=\"{}\" bottom=\"{}\"/>", m(0), m(1), m(2), m(3));
    }

    fn wrap(b: &[u8]) -> &'static str {
        ["TOP_AND_BOTTOM", "IN_FRONT_OF_TEXT", "SQUARE"][(b.get(9).copied().unwrap_or(0) as usize).min(2)]
    }

    /// The paragraphs of a list as markup of their own.
    fn apart(&mut self, c: &mut Cursor) -> String {
        let x = self.x.len();
        self.list(c);
        self.x.split_off(x)
    }

    fn table(&mut self, c: &mut Cursor) {
        c.take(6);
        let b = c.take(84).to_vec();
        let (kind, count) = (u16_at(&b, 78), (u16_at(&b, 80) as usize).min(20_000));
        let cells: Vec<Vec<u8>> = (0..count).map(|_| c.take(27).to_vec()).collect();
        let texts: Vec<String> = cells.iter().map(|_| self.apart(c)).collect();
        let caption = self.apart(c);
        let (w, h) = (u16_at(&b, 42) as i32 * 4, u16_at(&b, 44) as i32 * 4);
        let pad = |i: usize, set: usize| i16_at(&b, 18 + set * 8 + i * 2).max(0) * 4;
        let caption = if caption.contains("<t>") { format!("<caption side=\"{}\" gap=\"283\"><subList>{caption}</subList></caption>", if matches!(u16_at(&b, 70), 3..=5) { "TOP" } else { "BOTTOM" }) } else { String::new() };
        if kind == 2 {
            // An equation is written in the language of its own.
            let script = Dom::parse(format!("<x>{}</x>", texts.concat()).into_bytes()).root().text();
            put!(self, "<equation baseUnit=\"1000\">");
            self.place(&b, w, h);
            put!(self, "<script>");
            escape(&mut self.x, &script);
            put!(self, "</script></equation>");
            return;
        }
        if kind != 0 {
            let cell = cells.first().cloned().unwrap_or_default();
            let line = cell.get(20..24).is_some_and(|l| l.iter().any(|l| *l != 0)) || kind == 3;
            put!(self, "<rect textWrap=\"{}\"><orgSz width=\"{}\" height=\"{}\"/>", Self::wrap(&b), w.max(1), h.max(1));
            self.place(&b, w, h);
            put!(self, "<lineShape color=\"#000000\" width=\"34\" style=\"{}\"/>", if line { "SOLID" } else { "NONE" });
            if let Some(s) = cell.get(24).filter(|s| **s > 0) {
                put!(self, "<fillBrush><winBrush faceColor=\"{}\"/></fillBrush>", tint([0; 3], *s));
            }
            put!(self, "{caption}<drawText><textMargin left=\"{}\" right=\"{}\" top=\"{}\" bottom=\"{}\"/><subList vertAlign=\"{}\">{}</subList></drawText></rect>", pad(0, 2), pad(1, 2), pad(2, 2), pad(3, 2), if cell.get(19).is_some_and(|c| *c != 0) { "CENTER" } else { "TOP" }, texts.concat());
            return;
        }
        // The grid is where the cells start and end.
        let of = |c: &[u8]| (u16_at(c, 4) as i32, u16_at(c, 6) as i32, u16_at(c, 8) as i32, u16_at(c, 14).max(u16_at(c, 10)) as i32);
        let edges = |v: Vec<i32>| {
            let mut v = v;
            v.sort_unstable();
            v.dedup_by(|a, b| (*a - *b).abs() < 8);
            v
        };
        let xs = edges(cells.iter().map(|c| of(c)).flat_map(|c| [c.0, c.0 + c.2]).collect());
        let ys = edges(cells.iter().map(|c| of(c)).flat_map(|c| [c.1, c.1 + c.3]).collect());
        let at = |v: &[i32], x: i32| v.iter().position(|e| (*e - x).abs() < 8).unwrap_or(0);
        put!(self, "<tbl textWrap=\"{}\" pageBreak=\"CELL\">", Self::wrap(&b));
        self.place(&b, w, h);
        put!(self, "<inMargin left=\"{}\" right=\"{}\" top=\"{}\" bottom=\"{}\"/>{caption}", pad(0, 2), pad(1, 2), pad(2, 2), pad(3, 2));
        let mut order: Vec<usize> = (0..cells.len()).collect();
        order.sort_by_key(|i| (at(&ys, of(&cells[*i]).1), at(&xs, of(&cells[*i]).0)));
        put!(self, "<tr>");
        for i in order {
            let cell = &cells[i];
            let (x, y, cw, ch) = of(cell);
            let v = |p: usize| cell.get(p).copied().unwrap_or(0);
            let frame = self.frame([v(20), v(21), v(22), v(23)], (v(24) > 0).then(|| tint([0; 3], v(24))));
            let (x0, y0) = (at(&xs, x), at(&ys, y));
            let spans = (at(&xs, x + cw).saturating_sub(x0).max(1), at(&ys, y + ch).saturating_sub(y0).max(1));
            put!(self, "<tc borderFillIDRef=\"{frame}\"><subList vertAlign=\"{}\">{}</subList>", if v(19) != 0 { "CENTER" } else { "TOP" }, texts[i]);
            put!(self, "<cellAddr colAddr=\"{x0}\" rowAddr=\"{y0}\"/><cellSpan colSpan=\"{}\" rowSpan=\"{}\"/><cellSz width=\"{}\" height=\"{}\"/></tc>", spans.0, spans.1, cw * 4, ch * 4);
        }
        put!(self, "</tr></tbl>");
    }

    fn picture(&mut self, c: &mut Cursor) {
        c.take(6);
        let b = c.take(348).to_vec();
        let more = c.take(i32_at(&b, 0).max(0) as usize);
        let caption = self.apart(c);
        let caption = if caption.contains("<t>") { format!("<caption side=\"BOTTOM\" gap=\"283\"><subList>{caption}</subList></caption>") } else { String::new() };
        let (w, h) = (u16_at(&b, 42) as i32 * 4, u16_at(&b, 44) as i32 * 4);
        let kind = b.get(74).copied().unwrap_or(0);
        if kind == 3 {
            let z = i32_at(more, 4);
            put!(self, "<container textWrap=\"{}\" zOrder=\"{}\"><orgSz width=\"{}\" height=\"{}\"/>", if z < 0 { "BEHIND_TEXT" } else { Self::wrap(&b) }, z & 0x7FFF_FFFF, w.max(1), h.max(1));
            self.place(&b, w, h);
            self.x.push_str(&caption);
            let mut o = Cursor { d: more, p: 4 + i32_at(more, 0).max(24) as usize };
            let mut left = i32_at(more, 8).clamp(0, 10_000);
            while left > 0 && !o.done() {
                self.objects(&mut o, &mut left, 0);
            }
            put!(self, "</container>");
            return;
        }
        let name = text_of(b.get(83..339).unwrap_or(&[])).to_ascii_lowercase();
        // Only what is within the file can be shown.
        let name = name.rsplit(['\\', '/']).next().unwrap_or("").to_string();
        let found = self.pictures.keys().find(|k| **k == name || name.starts_with(k.as_str()) && k.len() >= 12).cloned();
        let Some(found) = found.filter(|_| w > 0 && h > 0) else { return };
        put!(self, "<pic textWrap=\"{}\"><orgSz width=\"{w}\" height=\"{h}\"/>", Self::wrap(&b));
        self.place(&b, w, h);
        put!(self, "<img binaryItemIDRef=\"");
        escape(&mut self.x, &found);
        put!(self, "\"/>{caption}</pic>");
    }

    /// A drawn object with those in it, and the ones beside it.
    fn objects(&mut self, o: &mut Cursor, left: &mut i32, depth: u32) {
        loop {
            if *left <= 0 || o.done() || depth > 20 {
                return;
            }
            *left -= 1;
            let start = o.p;
            let size = o.u32() as usize + 4;
            o.p = start;
            let h = o.take(size).to_vec();
            let v = |p: usize| i32_at(&h, p) * 4;
            let (kind, links) = (u16_at(&h, 4), u16_at(&h, 6));
            let options = i32_at(&h, 88);
            // The text in it comes before the details.
            let mut text = String::new();
            if options >> 19 & 1 != 0 && kind != 6 {
                o.u32();
                let n = o.u32() as usize;
                let d = o.take(n);
                text = self.apart(&mut Cursor { d, p: 0 });
            }
            let n = o.u32() as usize;
            let first = o.take(n);
            let n = o.u32() as usize;
            let second = o.take(n);
            if kind == 6 {
                text = self.apart(&mut Cursor { d: second, p: 0 });
            }
            let (x, y, w, hh) = (v(8), v(12), v(16).max(1), v(20).max(1));
            let name = match kind {
                0 => "container",
                1 => "line",
                3 => "ellipse",
                4 => "arc",
                5 | 7 | 8 | 9 | 10 if matches!(kind, 5 | 7 | 10) && second.len() >= 16 => {
                    if kind == 5 { "polygon" } else { "curve" }
                }
                8 => "ellipse",
                9 => "arc",
                _ => "rect",
            };
            put!(self, "<{name} type=\"NORMAL\"{}><orgSz width=\"{w}\" height=\"{hh}\"/><renderingInfo><transMatrix e1=\"1\" e2=\"0\" e3=\"{x}\" e4=\"0\" e5=\"1\" e6=\"{y}\"/></renderingInfo>", if options & 1 != 0 { " ratio=\"20\"" } else if options & 4 != 0 { " ratio=\"50\"" } else { "" });
            if kind != 0 {
                let style = ["SOLID", "DASH", "DOT", "DASH_DOT", "DASH_DOT_DOT", "NONE"][(i32_at(&h, 48).max(0) as usize).min(5)];
                let end = |p: usize| if i32_at(&h, p) > 0 { "ARROW" } else { "NORMAL" };
                put!(self, "<lineShape color=\"{}\" width=\"{}\" style=\"{style}\" headStyle=\"{}\" tailStyle=\"{}\"/>", rgb(i32_at(&h, 60)), v(64).max(10), end(56), end(52));
                let fill = i32_at(&h, 68);
                // A blend follows the turning, when there is one.
                let blend = 92 + if options >> 17 & 1 != 0 { 32 } else { 0 };
                if options >> 16 & 1 != 0 && h.len() >= blend + 28 {
                    put!(self, "<fillBrush><gradation type=\"{}\" angle=\"{}\" centerX=\"{}\" centerY=\"{}\"><color value=\"{}\"/><color value=\"{}\"/></gradation></fillBrush>", ["LINEAR", "RADIAL", "CONICAL", "SQUARE"][(i32_at(&h, blend + 8).clamp(1, 4) - 1) as usize], i32_at(&h, blend + 12), i32_at(&h, blend + 16), i32_at(&h, blend + 20), rgb(i32_at(&h, blend)), rgb(i32_at(&h, blend + 4)));
                } else if fill as u32 >> 24 == 0 {
                    put!(self, "<fillBrush><winBrush faceColor=\"{}\"/></fillBrush>", rgb(fill));
                }
            }
            let flip = i32_at(first, 0);
            match name {
                "line" => {
                    let (x0, x1) = if flip & 1 != 0 { (w, 0) } else { (0, w) };
                    let (y0, y1) = if flip & 2 != 0 { (hh, 0) } else { (0, hh) };
                    put!(self, "<startPt x=\"{x0}\" y=\"{y0}\"/><endPt x=\"{x1}\" y=\"{y1}\"/>");
                }
                "arc" => {
                    let (cx, ex) = if flip & 1 != 0 { (w, 0) } else { (0, w) };
                    let (cy, ey) = if flip & 2 != 0 { (0, hh) } else { (hh, 0) };
                    put!(self, "<center x=\"{cx}\" y=\"{cy}\"/><ax1 x=\"{cx}\" y=\"{ey}\"/><ax2 x=\"{ex}\" y=\"{cy}\"/>");
                }
                "polygon" => {
                    for p in second.chunks_exact(8) {
                        put!(self, "<pt x=\"{}\" y=\"{}\"/>", i32_at(p, 0) * 4, i32_at(p, 4) * 4);
                    }
                }
                "curve" => {
                    let points: Vec<(i32, i32)> = second.chunks_exact(8).map(|p| (i32_at(p, 0) * 4, i32_at(p, 4) * 4)).collect();
                    let n = (i32_at(first, 0).max(0) as usize).min(points.len());
                    let kinds = if kind == 10 { o.take(n) } else { &[] };
                    for (i, p) in points[..n].windows(2).enumerate() {
                        put!(self, "<seg type=\"{}\" x1=\"{}\" y1=\"{}\" x2=\"{}\" y2=\"{}\"/>", if kinds.get(i) == Some(&0) { "LINE" } else { "CURVE" }, p[0].0, p[0].1, p[1].0, p[1].1);
                    }
                }
                _ => {}
            }
            if !text.is_empty() {
                put!(self, "<drawText><textMargin left=\"{0}\" right=\"{0}\" top=\"{1}\" bottom=\"{1}\"/><subList vertAlign=\"{2}\">{text}</subList></drawText>", v(80), v(84), if options & 16 != 0 { "CENTER" } else { "TOP" });
            }
            if links & 2 != 0 {
                self.objects(o, left, depth + 1);
            }
            put!(self, "</{name}>");
            if links & 1 == 0 {
                return;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn characters() {
        // 한, 글 and ㅋ in the combining code; a circle and the first of
        // the Chinese characters.
        assert_eq!([char_of(0xD065), char_of(0x8B69), char_of(0xC441), char_of(0x343B), char_of(0x4000)], [Some('한'), Some('글'), Some('ㅋ'), Some('○'), Some('伽')]);
        assert_eq!(text_of(b"a\xD0\x65\0x"), "a한");
    }
}
