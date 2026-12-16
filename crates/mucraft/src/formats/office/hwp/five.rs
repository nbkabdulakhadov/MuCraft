//! HWP 5 files: a compound file of records (Hancom's published format),
//! written here as the OWPML parts that say the same.

use super::super::cfb::Cfb;
use super::super::dom::Dom;
use super::super::escher::{i16_at, u16_at, u32_at};
use super::super::package::Package;
use super::super::word::escape;
use super::owpml;
use crate::crypt::aes::Aes;
use crate::error::{Error, Result};
use crate::filter::inflate::inflate_raw;
use std::collections::HashMap;
use std::fmt::Write;

/// A record and those that belong to it.
struct Node {
    tag: u16,
    data: Vec<u8>,
    kids: Vec<Node>,
}

const PARA: u16 = 66;
const TEXT: u16 = 67;
const LETTERS: u16 = 68;
const CONTROL: u16 = 71;
const LIST: u16 = 72;
const PAGE: u16 = 73;
const PAGE_BORDER: u16 = 75;
const COMPONENT: u16 = 76;
const TABLE: u16 = 77;
const EQUATION: u16 = 88;

fn i32_at(d: &[u8], p: usize) -> i32 {
    u32_at(d, p) as i32
}

fn f64_at(d: &[u8], p: usize) -> f64 {
    d.get(p..p + 8).map_or(0.0, |b| f64::from_le_bytes(b.try_into().unwrap()))
}

fn utf16(d: &[u8]) -> String {
    String::from_utf16_lossy(&d.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect::<Vec<_>>())
}

/// A length and as many characters; and where they end.
fn string(d: &[u8], p: usize) -> (String, usize) {
    let end = p + 2 + u16_at(d, p) as usize * 2;
    (utf16(d.get(p + 2..end.min(d.len())).unwrap_or(&[])), end)
}

/// The records of a stream as a tree.
fn tree(d: &[u8]) -> Vec<Node> {
    let mut open: Vec<(u32, Node)> = Vec::new();
    let mut out = Vec::new();
    let close = |open: &mut Vec<(u32, Node)>, out: &mut Vec<Node>, level: u32| {
        while open.last().is_some_and(|o| o.0 >= level) {
            let n = open.pop().unwrap().1;
            match open.last_mut() {
                Some(p) => p.1.kids.push(n),
                None => out.push(n),
            }
        }
    };
    let mut p = 0;
    while p + 4 <= d.len() {
        let h = u32_at(d, p);
        p += 4;
        let mut n = (h >> 20) as usize;
        if n == 0xFFF {
            n = u32_at(d, p) as usize;
            p += 4;
        }
        let end = p.saturating_add(n).min(d.len());
        let level = (h >> 10 & 0x3FF).min(200);
        close(&mut open, &mut out, level);
        open.push((level, Node { tag: (h & 0x3FF) as u16, data: d.get(p..end).unwrap_or(&[]).to_vec(), kids: Vec::new() }));
        p = end;
    }
    close(&mut open, &mut out, 0);
    out
}

/// The text of a document for distribution is behind a key that its first
/// record holds.
fn unlock(d: &[u8]) -> Option<Vec<u8>> {
    let mut key = d.get(4..260)?.to_vec();
    let seed = u32_at(&key, 0);
    let mut state = seed;
    let mut random = || {
        state = state.wrapping_mul(214_013).wrapping_add(2_531_011);
        state >> 16 & 0x7FFF
    };
    let (mut left, mut v) = (0, 0);
    for (i, b) in key.iter_mut().enumerate() {
        if left == 0 {
            v = random() as u8;
            left = (random() & 15) + 1;
        }
        if i >= 4 {
            *b ^= v;
        }
        left -= 1;
    }
    let at = 4 + (seed & 15) as usize;
    let aes = Aes::new(key.get(at..at + 16)?)?;
    let mut out = d[260..].to_vec();
    for b in out.chunks_exact_mut(16) {
        aes.decrypt_block(b.try_into().unwrap());
    }
    Some(out)
}

pub fn read(c: &Cfb) -> Result<Package> {
    let info = c.stream("FileHeader").unwrap_or_default();
    let flags = u32_at(&info, 36);
    if flags & 2 != 0 {
        return Err(Error::Unsupported("encrypted Hangul document".into()));
    }
    let packed = flags & 1 != 0;
    let plain = |d: Vec<u8>| if packed { inflate_raw(&d, d.len() * 4).0 } else { d };
    let head = tree(&plain(c.stream("DocInfo").ok_or_else(|| Error::Syntax("Hangul document without its properties".into()))?));
    let sections: Vec<Vec<Node>> = (0..4096)
        .map_while(|i| {
            if flags & 4 != 0 {
                if let Some(d) = c.stream(&format!("ViewText/Section{i}")) {
                    return unlock(&d).map(&plain);
                }
            }
            c.stream(&format!("BodyText/Section{i}")).map(&plain)
        })
        .map(|d| tree(&d))
        .collect();
    if sections.is_empty() {
        return Err(Error::Syntax("Hangul document without text".into()));
    }
    let mut w = Writer { x: String::new(), files: Vec::new(), masters: Vec::new() };
    w.head(&head);
    let head = Dom::parse(std::mem::take(&mut w.x).into_bytes());
    let doms: Vec<Dom> = sections
        .iter()
        .map(|s| {
            w.x.push_str("<sec>");
            w.paras(s);
            w.x.push_str("</sec>");
            Dom::parse(std::mem::take(&mut w.x).into_bytes())
        })
        .collect();
    let file = |id: &str| {
        let (name, mode) = w.files.get(id.parse::<usize>().ok()?.checked_sub(1)?)?;
        let d = c.stream(&format!("BinData/{name}"))?;
        let d = if *mode == 1 || *mode == 0 && packed {
            let (v, _) = inflate_raw(&d, d.len() * 2);
            if v.is_empty() { d } else { v }
        } else {
            d
        };
        Some(d)
    };
    let (title, author) = properties(c);
    let masters: HashMap<String, Dom> = std::mem::take(&mut w.masters).into_iter().enumerate().map(|(i, m)| (i.to_string(), Dom::parse(m.into_bytes()))).collect();
    Ok(owpml::read(&owpml::Parts { head: &head, sections: &doms, masters: &masters, file: &file, title, author }))
}

/// The picture that an embedded object was last shown as.
pub fn picture_of(d: &[u8]) -> Option<Vec<u8>> {
    // The size of the file comes before it here.
    let d = if super::super::cfb::is_cfb(d) { d } else { d.get(4..).filter(|d| super::super::cfb::is_cfb(d))? };
    super::super::vsd::presentation(d)
}

fn properties(c: &Cfb) -> (String, String) {
    let d = c.stream("\u{5}HwpSummaryInformation").unwrap_or_default();
    let at = u32_at(&d, 44) as usize;
    let s = d.get(at..).unwrap_or(&[]);
    let mut v = [String::new(), String::new()];
    for i in 0..(u32_at(s, 4) as usize).min(64) {
        let (id, p) = (u32_at(s, 8 + i * 8), u32_at(s, 12 + i * 8) as usize);
        if let (2 | 4, 31) = (id, u32_at(s, p)) {
            let n = (u32_at(s, p + 4) as usize).min(4096) * 2;
            v[(id == 4) as usize] = utf16(s.get(p + 8..(p + 8 + n).min(s.len())).unwrap_or(&[])).trim_end_matches('\0').to_string();
        }
    }
    let [t, a] = v;
    (t, a)
}

struct Writer {
    x: String,
    /// Names of the files in order, and how they are packed.
    files: Vec<(String, u16)>,
    /// What is behind the text of the pages.
    masters: Vec<String>,
}

const LANGS: [(&str, &str); 7] = [("HANGUL", "hangul"), ("LATIN", "latin"), ("HANJA", "hanja"), ("JAPANESE", "japanese"), ("OTHER", "other"), ("SYMBOL", "symbol"), ("USER", "user")];
const LINES: [&str; 17] = ["NONE", "SOLID", "DASH", "DOT", "DASH_DOT", "DASH_DOT_DOT", "LONG_DASH", "CIRCLE", "DOUBLE_SLIM", "SLIM_THICK", "THICK_SLIM", "SLIM_THICK_SLIM", "WAVE", "DOUBLEWAVE", "SOLID", "SOLID", "SOLID"];
const WIDTHS: [&str; 16] = ["0.1", "0.12", "0.15", "0.2", "0.25", "0.3", "0.4", "0.5", "0.6", "0.7", "1.0", "1.5", "2.0", "3.0", "4.0", "5.0"];
const NUMBERS: [&str; 17] = ["DIGIT", "CIRCLED_DIGIT", "ROMAN_CAPITAL", "ROMAN_SMALL", "LATIN_CAPITAL", "LATIN_SMALL", "CIRCLED_LATIN_CAPITAL", "CIRCLED_LATIN_SMALL", "HANGUL_SYLLABLE", "CIRCLED_HANGUL_SYLLABLE", "HANGUL_JAMO", "CIRCLED_HANGUL_JAMO", "HANGUL_PHONETIC", "IDEOGRAPH", "CIRCLED_IDEOGRAPH", "DECAGON_CIRCLE", "DECAGON_CIRCLE_HANJA"];

fn pick<'a>(list: &[&'a str], i: usize) -> &'a str {
    list.get(i).copied().unwrap_or(list[0])
}

/// A colour, whose red is in the lowest byte.
fn rgb(v: u32) -> String {
    if v == u32::MAX { "none".into() } else { format!("#{:02X}{:02X}{:02X}", v & 0xFF, v >> 8 & 0xFF, v >> 16 & 0xFF) }
}

macro_rules! put {
    ($w:expr, $($t:tt)*) => { let _ = write!($w.x, $($t)*); };
}

impl Writer {
    fn escaped(&mut self, t: &str) {
        escape(&mut self.x, t);
    }

    fn head(&mut self, nodes: &[Node]) {
        // The properties of the document may hold all others.
        let mut all: Vec<&Node> = Vec::new();
        fn flat<'a>(n: &'a [Node], out: &mut Vec<&'a Node>) {
            for n in n {
                out.push(n);
                flat(&n.kids, out);
            }
        }
        flat(nodes, &mut all);
        let of = |tag: u16| all.iter().filter(move |n| n.tag == tag).map(|n| &n.data[..]);
        for d in of(0x12) {
            let kind = u16_at(d, 0);
            let (name, mode) = match kind & 15 {
                0 => (String::new(), 2),
                1 => {
                    let ext = string(d, 4).0;
                    (format!("BIN{:04X}.{ext}", u16_at(d, 2)), kind >> 4 & 3)
                }
                _ => (format!("BIN{:04X}.OLE", u16_at(d, 2)), kind >> 4 & 3),
            };
            self.files.push((name, mode));
        }
        put!(self, "<head><refList><fontfaces>");
        let counts: Vec<usize> = of(0x11).next().map(|d| (1..8).map(|i| u32_at(d, i * 4) as usize).collect()).unwrap_or_default();
        let mut faces = of(0x13);
        for ((lang, _), n) in LANGS.iter().zip(counts) {
            put!(self, "<fontface lang=\"{lang}\">");
            for (id, d) in faces.by_ref().take(n.min(65_536)).enumerate() {
                put!(self, "<font id=\"{id}\" face=\"");
                self.escaped(&string(d, 1).0);
                put!(self, "\"/>");
            }
            put!(self, "</fontface>");
        }
        put!(self, "</fontfaces><borderFills>");
        for (i, d) in of(0x14).enumerate() {
            put!(self, "<borderFill id=\"{}\">", i + 1);
            for (k, n) in ["leftBorder", "rightBorder", "topBorder", "bottomBorder"].into_iter().enumerate() {
                let p = 2 + k * 6;
                let b = |i: usize| d.get(i).copied().unwrap_or(0) as usize;
                put!(self, "<{n} type=\"{}\" width=\"{} mm\" color=\"{}\"/>", pick(&LINES, b(p)), pick(&WIDTHS, b(p + 1)), rgb(u32_at(d, p + 2)));
            }
            self.fill(d, 32);
            put!(self, "</borderFill>");
        }
        put!(self, "</borderFills><charProperties>");
        for (i, d) in of(0x15).enumerate() {
            let b = |p: usize| d.get(p).copied().unwrap_or(0);
            let attr = u32_at(d, 46);
            put!(self, "<charPr id=\"{i}\" height=\"{}\" textColor=\"{}\" shadeColor=\"{}\"", i32_at(d, 42), rgb(u32_at(d, 52)), rgb(u32_at(d, 60)));
            if d.len() >= 70 {
                put!(self, " borderFillIDRef=\"{}\"", u16_at(d, 68));
            }
            put!(self, ">");
            let mut set = |name: &str, v: &dyn Fn(usize) -> i32| {
                put!(self, "<{name}");
                for (k, (_, l)) in LANGS.iter().enumerate() {
                    put!(self, " {l}=\"{}\"", v(k));
                }
                put!(self, "/>");
            };
            set("fontRef", &|k| u16_at(d, k * 2) as i32);
            set("ratio", &|k| b(14 + k) as i32);
            set("spacing", &|k| b(21 + k) as i8 as i32);
            set("relSz", &|k| b(28 + k) as i32);
            set("offset", &|k| b(35 + k) as i8 as i32);
            for (bit, n) in [(0, "italic"), (1, "bold"), (15, "supscript"), (16, "subscript")] {
                if attr >> bit & 1 != 0 {
                    put!(self, "<{n}/>");
                }
            }
            let kind = ["NONE", "BOTTOM", "CENTER", "TOP"][(attr >> 2 & 3) as usize];
            put!(self, "<underline type=\"{kind}\" shape=\"{}\" color=\"{}\"/>", pick(&LINES[1..], (attr >> 4 & 15) as usize), rgb(u32_at(d, 56)));
            let strike = attr >> 18 & 7 != 0;
            put!(self, "<strikeout shape=\"{}\"/></charPr>", if strike { pick(&LINES[1..], (attr >> 26 & 15) as usize) } else { "NONE" });
        }
        put!(self, "</charProperties><tabProperties>");
        for (i, d) in of(0x16).enumerate() {
            put!(self, "<tabPr id=\"{i}\">");
            for e in d.get(8..).unwrap_or(&[]).chunks_exact(8) {
                put!(self, "<tabItem pos=\"{}\" type=\"{}\" leader=\"{}\"/>", i32_at(e, 0), pick(&["LEFT", "RIGHT", "CENTER", "DECIMAL"], e[4] as usize), pick(&LINES, e[5] as usize));
            }
            put!(self, "</tabPr>");
        }
        put!(self, "</tabProperties><numberings>");
        for (i, d) in of(0x17).enumerate() {
            put!(self, "<numbering id=\"{}\">", i + 1);
            let mut p = 0;
            let mut levels = Vec::new();
            for _ in 0..7 {
                let (t, end) = string(d, p + 12);
                levels.push((p, t));
                p = end;
            }
            let start = u16_at(d, p) as u32;
            for (k, (at, t)) in levels.into_iter().enumerate() {
                let own = if d.len() >= p + 30 { u32_at(d, p + 2 + k * 4) } else { start };
                self.para_head(&d[at.min(d.len())..], k + 1, own, &t);
            }
            put!(self, "</numbering>");
        }
        put!(self, "</numberings><bullets>");
        for (i, d) in of(0x18).enumerate() {
            put!(self, "<bullet id=\"{}\" char=\"", i + 1);
            self.escaped(&utf16(d.get(12..14).unwrap_or(&[])));
            put!(self, "\">");
            self.para_head(d, 1, 1, "");
            put!(self, "</bullet>");
        }
        put!(self, "</bullets><paraProperties>");
        for (i, d) in of(0x19).enumerate() {
            let attr = u32_at(d, 0);
            put!(self, "<paraPr id=\"{i}\" tabPrIDRef=\"{}\">", u16_at(d, 28));
            put!(self, "<align horizontal=\"{}\"/>", pick(&["JUSTIFY", "LEFT", "RIGHT", "CENTER", "DISTRIBUTE", "DISTRIBUTE_SPACE"], (attr >> 2 & 7) as usize));
            put!(self, "<heading type=\"{}\" idRef=\"{}\" level=\"{}\"/>", ["NONE", "OUTLINE", "NUMBER", "BULLET"][(attr >> 23 & 3) as usize], u16_at(d, 30), attr >> 25 & 7);
            let on = |bit: u32| attr >> bit & 1;
            put!(self, "<breakSetting breakNonLatinWord=\"{}\" widowOrphan=\"{}\" keepWithNext=\"{}\" keepLines=\"{}\" pageBreakBefore=\"{}\"/>", if on(7) == 0 { "KEEP_WORD" } else { "BREAK_WORD" }, on(16), on(17), on(18), on(19));
            put!(self, "<margin>");
            for (n, p) in [("left", 4), ("right", 8), ("intent", 12), ("prev", 16), ("next", 20)] {
                put!(self, "<{n} value=\"{}\" unit=\"HWPUNIT\"/>", i32_at(d, p));
            }
            let (kind, v) = if d.len() >= 54 { (u32_at(d, 46) & 31, u32_at(d, 50)) } else { (attr & 3, u32_at(d, 24)) };
            put!(self, "</margin><lineSpacing type=\"{}\" value=\"{v}\"/>", pick(&["PERCENT", "FIXED", "BETWEEN_LINES", "AT_LEAST"], kind as usize));
            put!(self, "<border borderFillIDRef=\"{}\"", u16_at(d, 32));
            for (n, p) in [("offsetLeft", 34), ("offsetRight", 36), ("offsetTop", 38), ("offsetBottom", 40)] {
                put!(self, " {n}=\"{}\"", i16_at(d, p));
            }
            put!(self, "/></paraPr>");
        }
        put!(self, "</paraProperties></refList></head>");
    }

    fn para_head(&mut self, d: &[u8], level: usize, start: u32, text: &str) {
        let attr = u32_at(d, 0);
        put!(
            self,
            "<paraHead start=\"{start}\" level=\"{level}\" autoIndent=\"{}\" textOffsetType=\"{}\" textOffset=\"{}\" numFormat=\"{}\" charPrIDRef=\"{}\">",
            attr >> 3 & 1,
            if attr >> 4 & 1 != 0 { "HWPUNIT" } else { "PERCENT" },
            i16_at(d, 6),
            pick(&NUMBERS, (attr >> 5 & 15) as usize),
            u32_at(d, 8)
        );
        self.escaped(text);
        put!(self, "</paraHead>");
    }

    /// What something is filled with; returns where its data ends.
    fn fill(&mut self, d: &[u8], at: usize) -> usize {
        let kind = u32_at(d, at);
        let mut p = at + 4;
        if d.len() < p || kind == 0 || kind > 7 {
            return p + 4;
        }
        put!(self, "<fillBrush>");
        if kind & 1 != 0 {
            let pattern = i32_at(d, p + 8);
            put!(self, "<winBrush faceColor=\"{}\" hatchColor=\"{}\"", rgb(u32_at(d, p)), rgb(u32_at(d, p + 4)));
            if (1..=6).contains(&pattern) {
                put!(self, " hatchStyle=\"{}\"", ["HORIZONTAL", "VERTICAL", "BACK_SLASH", "SLASH", "CROSS", "CROSS_DIAGONAL"][pattern as usize - 1]);
            }
            put!(self, "/>");
            p += 12;
        }
        if kind & 4 != 0 {
            let n = i32_at(d, p + 17).clamp(0, 256) as usize;
            put!(self, "<gradation type=\"{}\" angle=\"{}\" centerX=\"{}\" centerY=\"{}\">", pick(&["LINEAR", "LINEAR", "RADIAL", "CONICAL", "SQUARE"], d.get(p).copied().unwrap_or(1) as usize), i32_at(d, p + 1), i32_at(d, p + 5), i32_at(d, p + 9));
            p += 21;
            if n > 2 {
                p += n * 4;
            }
            for i in 0..n {
                put!(self, "<color value=\"{}\"/>", rgb(u32_at(d, p + i * 4)));
            }
            put!(self, "</gradation>");
            p += n * 4;
        }
        if kind & 2 != 0 {
            let mode = d.get(p).copied().unwrap_or(5);
            put!(self, "<imgBrush mode=\"{}\"><img binaryItemIDRef=\"{}\"/></imgBrush>", if mode < 5 { "TILE" } else { "TOTAL" }, u16_at(d, p + 4));
            p += 6;
        }
        put!(self, "</fillBrush>");
        // Where blends are softest, and how clear each is.
        let more = u32_at(d, p) as usize;
        p + 4 + more.min(64) + (kind.count_ones() as usize)
    }

    // --- text ---------------------------------------------------------------

    fn paras(&mut self, nodes: &[Node]) {
        for n in nodes.iter().filter(|n| n.tag == PARA) {
            self.para(n);
        }
    }

    fn para(&mut self, n: &Node) {
        let d = &n.data;
        let breaks = d.get(11).copied().unwrap_or(0);
        put!(self, "<p paraPrIDRef=\"{}\" pageBreak=\"{}\" columnBreak=\"{}\">", u16_at(d, 8), breaks >> 2 & 1, breaks >> 3 & 1);
        let text: Vec<u16> = n.kids.iter().filter(|k| k.tag == TEXT).flat_map(|k| k.data.chunks_exact(2)).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
        let letters: Vec<(usize, u32)> = n.kids.iter().filter(|k| k.tag == LETTERS).flat_map(|k| k.data.chunks_exact(8)).map(|c| (u32_at(c, 0) as usize, u32_at(c, 4))).collect();
        let mut controls = n.kids.iter().filter(|k| k.tag == CONTROL);
        let mut run = 0;
        let mut i = 0;
        let open = |w: &mut Writer, run: usize| {
            put!(w, "<run charPrIDRef=\"{}\">", letters.get(run).map_or(0, |l| l.1));
        };
        open(self, run);
        // Plain characters wait here for the next code.
        let mut plain: Vec<u16> = Vec::new();
        let flush = |w: &mut Writer, plain: &mut Vec<u16>| {
            if !plain.is_empty() {
                let t = String::from_utf16_lossy(plain);
                put!(w, "<t>");
                w.escaped(&t);
                put!(w, "</t>");
                plain.clear();
            }
        };
        while i < text.len() {
            while letters.get(run + 1).is_some_and(|l| l.0 <= i) {
                flush(self, &mut plain);
                put!(self, "</run>");
                run += 1;
                open(self, run);
            }
            let c = text[i];
            if c >= 32 {
                plain.push(c);
                i += 1;
                continue;
            }
            flush(self, &mut plain);
            match c {
                9 => {
                    put!(self, "<t><tab/></t>");
                    i += 8;
                }
                10 => {
                    put!(self, "<t><lineBreak/></t>");
                    i += 1;
                }
                24 => {
                    put!(self, "<t><hyphen/></t>");
                    i += 1;
                }
                30 => {
                    put!(self, "<t><nbSpace/></t>");
                    i += 1;
                }
                31 => {
                    put!(self, "<t><fwSpace/></t>");
                    i += 1;
                }
                4 => {
                    put!(self, "<ctrl><fieldEnd/></ctrl>");
                    i += 8;
                }
                1..=3 | 11 | 12 | 14..=18 | 21..=23 => {
                    if let Some(k) = controls.next() {
                        self.control(k);
                    }
                    i += 8;
                }
                5..=8 | 19 | 20 => i += 8,
                _ => i += 1,
            }
        }
        flush(self, &mut plain);
        put!(self, "</run></p>");
    }

    /// Lists of paragraphs among records: each with its own data.
    fn lists(nodes: &[Node]) -> Vec<(&Node, &[Node])> {
        let starts: Vec<usize> = nodes.iter().enumerate().filter(|n| n.1.tag == LIST).map(|n| n.0).collect();
        starts.iter().enumerate().map(|(i, s)| (&nodes[*s], &nodes[s + 1..starts.get(i + 1).copied().unwrap_or(nodes.len())])).collect()
    }

    fn sub_list(&mut self, list: &Node, nodes: &[Node]) {
        let attr = u32_at(&list.data, 4);
        put!(self, "<subList textDirection=\"{}\" vertAlign=\"{}\">", if attr & 7 == 0 { "HORIZONTAL" } else { "VERTICAL" }, ["TOP", "CENTER", "BOTTOM", "TOP"][(attr >> 5 & 3) as usize]);
        // The paragraphs follow the list, or belong to it.
        self.paras(nodes);
        self.paras(&list.kids);
        put!(self, "</subList>");
    }

    fn control(&mut self, n: &Node) {
        let d = &n.data;
        let id: [u8; 4] = std::array::from_fn(|i| d.get(3 - i).copied().unwrap_or(0));
        let attr = u32_at(d, 4);
        let first = Self::lists(&n.kids).into_iter().next();
        match &id {
            b"secd" => self.section(n, d),
            b"cold" => {
                let a = u16_at(d, 4);
                let count = (a >> 2 & 0xFF).max(1);
                let same = a >> 12 & 1 != 0 || count < 2;
                put!(self, "<ctrl><colPr colCount=\"{count}\" sameSz=\"{}\" sameGap=\"{}\">", same as u8, if same { u16_at(d, 6) } else { 0 });
                let mut p = 10;
                if !same {
                    p = 8;
                    for _ in 0..count {
                        put!(self, "<colSz width=\"{}\" gap=\"{}\"/>", u16_at(d, p), u16_at(d, p + 2));
                        p += 4;
                    }
                }
                let kind = d.get(p).copied().unwrap_or(0) as usize;
                put!(self, "<colLine type=\"{}\"/></colPr></ctrl>", pick(&LINES, kind));
            }
            b"head" | b"foot" => {
                let name = if &id == b"head" { "header" } else { "footer" };
                if let Some((l, p)) = first {
                    put!(self, "<ctrl><{name} applyPageType=\"{}\">", ["BOTH", "EVEN", "ODD", "BOTH"][(attr & 3) as usize]);
                    self.sub_list(l, p);
                    put!(self, "</{name}></ctrl>");
                }
            }
            b"fn  " | b"en  " => {
                let name = if &id == b"fn  " { "footNote" } else { "endNote" };
                if let Some((l, p)) = first {
                    put!(self, "<ctrl><{name} suffixChar=\"{}\">", u16_at(d, 10));
                    self.sub_list(l, p);
                    put!(self, "</{name}></ctrl>");
                }
            }
            b"atno" => {
                put!(self, "<ctrl><autoNum num=\"{}\" numType=\"{}\"><autoNumFormat type=\"{}\" suffixChar=\"", u16_at(d, 8), pick(&["PAGE", "FOOTNOTE", "ENDNOTE", "PICTURE", "TABLE", "EQUATION", "TOTAL_PAGE"], (attr & 15) as usize), pick(&NUMBERS, (attr >> 4 & 0xFF) as usize));
                self.escaped(&utf16(d.get(14..16).unwrap_or(&[])).replace('\0', ""));
                put!(self, "\"/></autoNum></ctrl>");
            }
            b"nwno" => {
                put!(self, "<ctrl><newNum num=\"{}\" numType=\"{}\"/></ctrl>", u16_at(d, 8), pick(&["PAGE", "FOOTNOTE", "ENDNOTE", "PICTURE", "TABLE", "EQUATION"], (attr & 15) as usize));
            }
            b"pgnp" => {
                let places = ["NONE", "TOP_LEFT", "TOP_CENTER", "TOP_RIGHT", "BOTTOM_LEFT", "BOTTOM_CENTER", "BOTTOM_RIGHT", "TOP_OUTSIDE", "BOTTOM_OUTSIDE", "TOP_INSIDE", "BOTTOM_INSIDE"];
                let dash = utf16(d.get(14..16).unwrap_or(&[])).replace('\0', "");
                put!(self, "<ctrl><pageNum pos=\"{}\" formatType=\"{}\" sideChar=\"", pick(&places, (attr >> 8 & 15) as usize), pick(&NUMBERS, (attr & 0xFF) as usize));
                self.escaped(&dash);
                put!(self, "\"/></ctrl>");
            }
            b"pghd" => {
                put!(self, "<ctrl><pageHiding hideHeader=\"{}\" hideFooter=\"{}\" hidePageNum=\"{}\"/></ctrl>", attr & 1, attr >> 1 & 1, attr >> 5 & 1);
            }
            b"tbl " => self.table(n),
            b"gso " => self.drawing(n),
            b"eqed" => {
                let Some(e) = n.kids.iter().find(|k| k.tag == EQUATION) else { return };
                let (script, p) = string(&e.data, 4);
                put!(self, "<equation baseUnit=\"{}\" textWrap=\"TOP_AND_BOTTOM\">", u32_at(&e.data, p));
                self.place(d);
                put!(self, "<script>");
                self.escaped(&script);
                put!(self, "</script></equation>");
            }
            b"tcps" => {
                // Characters over each other.
                let t = string(d, 4).0;
                put!(self, "<compose circleType=\"{}\" composeText=\"", if d.get(6 + t.encode_utf16().count() * 2) == Some(&1) { "SHAPE_CIRCLE" } else { "CHAR" });
                self.escaped(&t);
                put!(self, "\"/>");
            }
            b"tdut" => {
                let (main, p) = string(d, 4);
                let (sub, _) = string(d, p);
                put!(self, "<dutmal><mainText>");
                self.escaped(&main);
                put!(self, "</mainText><subText>");
                self.escaped(&sub);
                put!(self, "</subText></dutmal>");
            }
            b"%hlk" => {
                put!(self, "<ctrl><fieldBegin type=\"HYPERLINK\"><parameters><stringParam name=\"Command\">");
                self.escaped(&string(d, 9).0);
                put!(self, "</stringParam></parameters></fieldBegin></ctrl>");
            }
            _ => {}
        }
    }

    fn section(&mut self, n: &Node, d: &[u8]) {
        let attr = u32_at(d, 4);
        put!(self, "<secPr outlineShapeIDRef=\"{}\" tabStop=\"{}\"><startNum page=\"{}\"/>", u16_at(d, 18), u32_at(d, 14) / 2, u16_at(d, 20));
        put!(self, "<visibility hideFirstHeader=\"{}\" hideFirstFooter=\"{}\" hideFirstPageNum=\"{}\"/>", attr & 1, attr >> 1 & 1, attr >> 5 & 1);
        if let Some(p) = n.kids.iter().find(|k| k.tag == PAGE) {
            let v = |i: usize| u32_at(&p.data, i * 4);
            put!(self, "<pagePr landscape=\"{}\" width=\"{}\" height=\"{}\"><margin left=\"{}\" right=\"{}\" top=\"{}\" bottom=\"{}\" header=\"{}\" footer=\"{}\" gutter=\"{}\"/></pagePr>", if v(9) & 1 != 0 { "NARROWLY" } else { "WIDELY" }, v(0), v(1), v(2), v(3), v(4), v(5), v(6), v(7), v(8));
        }
        if let Some(b) = n.kids.iter().find(|k| k.tag == PAGE_BORDER) {
            let a = u32_at(&b.data, 0);
            let v = |i: usize| u16_at(&b.data, i);
            put!(self, "<pageBorderFill type=\"BOTH\" borderFillIDRef=\"{}\" textBorder=\"{}\" fillArea=\"{}\"><offset left=\"{}\" right=\"{}\" top=\"{}\" bottom=\"{}\"/></pageBorderFill>", v(12), if a & 1 != 0 { "PAPER" } else { "CONTENT" }, pick(&["PAPER", "PAGE", "BORDER"], (a >> 3 & 3) as usize), v(4), v(6), v(8), v(10));
        }
        for (l, p) in Self::lists(&n.kids) {
            let x = std::mem::take(&mut self.x);
            put!(self, "<masterPage>");
            self.sub_list(l, p);
            put!(self, "</masterPage>");
            self.masters.push(std::mem::replace(&mut self.x, x));
            put!(self, "<masterPage idRef=\"{}\"/>", self.masters.len() - 1);
        }
        put!(self, "</secPr>");
    }

    /// Size, place and margins of an object, which all have alike.
    fn place(&mut self, d: &[u8]) {
        let a = u32_at(d, 4);
        let bits = |at: u32, n: u32| (a >> at & ((1 << n) - 1)) as usize;
        put!(self, "<sz width=\"{}\" widthRelTo=\"{}\" height=\"{}\"/>", u32_at(d, 16), if bits(15, 3) == 4 { "ABSOLUTE" } else { "COLUMN" }, u32_at(d, 20));
        put!(
            self,
            "<pos treatAsChar=\"{}\" vertRelTo=\"{}\" horzRelTo=\"{}\" vertAlign=\"{}\" horzAlign=\"{}\" vertOffset=\"{}\" horzOffset=\"{}\"/>",
            a & 1,
            pick(&["PAPER", "PAGE", "PARA"], bits(3, 2)),
            pick(&["PAPER", "PAGE", "COLUMN", "PARA"], bits(8, 2)),
            pick(&["TOP", "CENTER", "BOTTOM", "INSIDE", "OUTSIDE"], bits(5, 3)),
            pick(&["LEFT", "CENTER", "RIGHT", "INSIDE", "OUTSIDE"], bits(10, 3)),
            i32_at(d, 8),
            i32_at(d, 12)
        );
        put!(self, "<outMargin left=\"{}\" right=\"{}\" top=\"{}\" bottom=\"{}\"/>", u16_at(d, 28), u16_at(d, 30), u16_at(d, 32), u16_at(d, 34));
    }

    /// The attributes that say how text flows around an object.
    fn wrap(d: &[u8]) -> String {
        let a = u32_at(d, 4);
        format!("textWrap=\"{}\" zOrder=\"{}\"", pick(&["SQUARE", "TIGHT", "THROUGH", "TOP_AND_BOTTOM", "BEHIND_TEXT", "IN_FRONT_OF_TEXT"], (a >> 21 & 7) as usize), i32_at(d, 24).max(0))
    }

    fn caption(&mut self, (l, p): (&Node, &[Node])) {
        let d = &l.data;
        put!(self, "<caption side=\"{}\" gap=\"{}\">", ["LEFT", "RIGHT", "TOP", "BOTTOM"][(u32_at(d, 8) & 3) as usize], u16_at(d, 16));
        self.sub_list(l, p);
        put!(self, "</caption>");
    }

    fn table(&mut self, n: &Node) {
        let Some(at) = n.kids.iter().position(|k| k.tag == TABLE) else { return };
        let t = &n.kids[at].data;
        let attr = u32_at(t, 0);
        let rows = u16_at(t, 4) as usize;
        let v = |i: usize| u16_at(t, i);
        put!(self, "<tbl {} pageBreak=\"{}\" repeatHeader=\"{}\" borderFillIDRef=\"{}\">", Self::wrap(&n.data), pick(&["NONE", "CELL", "TABLE"], (attr & 3) as usize), attr >> 2 & 1, v(18 + rows * 2));
        self.place(&n.data);
        put!(self, "<inMargin left=\"{}\" right=\"{}\" top=\"{}\" bottom=\"{}\"/>", v(10), v(12), v(14), v(16));
        if let Some(c) = Self::lists(&n.kids[..at]).into_iter().next() {
            self.caption(c);
        }
        let mut row = None;
        for (l, p) in Self::lists(&n.kids[at + 1..]) {
            let d = &l.data;
            let v = |i: usize| u16_at(d, i);
            if row != Some(v(10)) {
                if row.is_some() {
                    put!(self, "</tr>");
                }
                put!(self, "<tr>");
                row = Some(v(10));
            }
            let a = u32_at(d, 4);
            put!(self, "<tc header=\"{}\" hasMargin=\"{}\" borderFillIDRef=\"{}\">", a >> 18 & 1, a >> 16 & 1, v(32));
            self.sub_list(l, p);
            put!(self, "<cellAddr colAddr=\"{}\" rowAddr=\"{}\"/><cellSpan colSpan=\"{}\" rowSpan=\"{}\"/><cellSz width=\"{}\" height=\"{}\"/>", v(8), v(10), v(12), v(14), u32_at(d, 16), u32_at(d, 20));
            put!(self, "<cellMargin left=\"{}\" right=\"{}\" top=\"{}\" bottom=\"{}\"/></tc>", v(24), v(26), v(28), v(30));
        }
        if row.is_some() {
            put!(self, "</tr>");
        }
        put!(self, "</tbl>");
    }

    fn drawing(&mut self, n: &Node) {
        let Some(at) = n.kids.iter().position(|k| k.tag == COMPONENT) else { return };
        let caption = Self::lists(&n.kids[..at]).into_iter().next();
        self.shape(&n.kids[at], Some((&n.data, caption)));
    }

    /// A shape; `outer` is what one that is not in a group has besides.
    fn shape(&mut self, n: &Node, outer: Option<(&[u8], Option<(&Node, &[Node])>)>) {
        let d = &n.data;
        let id: [u8; 4] = std::array::from_fn(|i| d.get(3 - i).copied().unwrap_or(0));
        // Their kind is there twice when they stand alone.
        let mut p = if outer.is_some() { 8 } else { 4 };
        let kind = n.kids.iter().map(|k| k.tag).find(|t| (78..=86).contains(t));
        let name = match &id {
            b"$con" => "container",
            b"$lin" => "line",
            b"$col" => "connectLine",
            b"$rec" => "rect",
            b"$ell" => "ellipse",
            b"$arc" => "arc",
            b"$pol" => "polygon",
            b"$cur" => "curve",
            b"$pic" => "pic",
            b"$ole" => "ole",
            _ => match kind {
                Some(78) => "line",
                Some(79) => "rect",
                Some(80) => "ellipse",
                Some(81) => "arc",
                Some(82) => "polygon",
                Some(83) => "curve",
                Some(84) => "ole",
                Some(85) => "pic",
                Some(86) => "container",
                _ => return,
            },
        };
        // What the shape is made of.
        let own = n.kids.iter().find(|k| (78..=86).contains(&k.tag) && k.tag != 86).map_or(&[][..], |k| &k.data[..]);
        let list = Self::lists(&n.kids).into_iter().next();
        let mut attrs = outer.map_or(String::new(), |o| Self::wrap(o.0));
        match name {
            "rect" => {
                let _ = write!(attrs, " ratio=\"{}\"", own.first().copied().unwrap_or(0));
            }
            "ellipse" if u32_at(own, 0) & 2 != 0 => {
                let _ = write!(attrs, " hasArcPr=\"1\" arcType=\"{}\"", pick(&["NORMAL", "PIE", "CHORD"], (u32_at(own, 0) >> 2 & 0xFF) as usize));
            }
            "arc" => {
                let _ = write!(attrs, " type=\"{}\"", pick(&["NORMAL", "PIE", "CHORD"], own.first().copied().unwrap_or(0) as usize));
            }
            "connectLine" => {
                let _ = write!(attrs, " type=\"{}\"", if u32_at(own, 16) < 3 { "STRAIGHT" } else if u32_at(own, 16) < 6 { "STROKE" } else { "ARC" });
            }
            "ole" => {
                let _ = write!(attrs, " binaryItemIDRef=\"{}\"", u16_at(own, 12));
            }
            _ => {}
        }
        put!(self, "<{name} {attrs}><offset x=\"{}\" y=\"{}\"/>", i32_at(d, p), i32_at(d, p + 4));
        put!(self, "<orgSz width=\"{}\" height=\"{}\"/>", u32_at(d, p + 12), u32_at(d, p + 16));
        let flip = u32_at(d, p + 28);
        put!(self, "<flip horizontal=\"{}\" vertical=\"{}\"/>", flip & 1, flip >> 1 & 1);
        p += 42;
        let count = u16_at(d, p) as usize;
        p += 2;
        put!(self, "<renderingInfo>");
        for i in 0..(1 + count.min(256) * 2) {
            let v = |k: usize| f64_at(d, p + i * 48 + k * 8);
            put!(self, "<{} e1=\"{}\" e2=\"{}\" e3=\"{}\" e4=\"{}\" e5=\"{}\" e6=\"{}\"/>", if i == 0 { "transMatrix" } else if i % 2 == 1 { "scaMatrix" } else { "rotMatrix" }, v(0), v(1), v(2), v(3), v(4), v(5));
        }
        put!(self, "</renderingInfo>");
        p += 48 + count * 96;
        if let Some((common, caption)) = outer {
            self.place(common);
            if let Some(c) = caption {
                self.caption(c);
            }
        }
        if name == "container" {
            for k in n.kids.iter().filter(|k| k.tag == COMPONENT) {
                self.shape(k, None);
            }
            put!(self, "</container>");
            return;
        }
        if !matches!(name, "pic" | "ole") && d.len() >= p + 13 {
            let a = u32_at(d, p + 8);
            let ends = ["NORMAL", "ARROW", "SPEAR", "CONCAVE_ARROW", "EMPTY_DIAMOND", "EMPTY_CIRCLE", "EMPTY_BOX"];
            put!(self, "<lineShape color=\"{}\" width=\"{}\" style=\"{}\" headStyle=\"{}\" tailStyle=\"{}\"/>", rgb(u32_at(d, p)), i32_at(d, p + 4), pick(&LINES, (a & 63) as usize), pick(&ends, (a >> 10 & 63) as usize), pick(&ends, (a >> 16 & 63) as usize));
            p = self.fill(d, p + 13);
            let shadow = u32_at(d, p);
            if (1..=8).contains(&shadow) && d.len() >= p + 16 {
                put!(self, "<shadow type=\"DROP\" color=\"{}\" offsetX=\"{}\" offsetY=\"{}\"/>", rgb(u32_at(d, p + 4)), i32_at(d, p + 8), i32_at(d, p + 12));
            }
        }
        let v = |i: usize| i32_at(own, i);
        match name {
            "line" | "connectLine" => {
                put!(self, "<startPt x=\"{}\" y=\"{}\"/><endPt x=\"{}\" y=\"{}\"/>", v(0), v(4), v(8), v(12));
            }
            "ellipse" | "arc" => {
                let p = if name == "arc" { 1 } else { 4 };
                for (i, n) in ["center", "ax1", "ax2"].into_iter().enumerate() {
                    put!(self, "<{n} x=\"{}\" y=\"{}\"/>", v(p + i * 8), v(p + i * 8 + 4));
                }
            }
            "polygon" => {
                for i in 0..(v(0).max(0) as usize).min(own.len() / 8) {
                    put!(self, "<pt x=\"{}\" y=\"{}\"/>", v(4 + i * 8), v(8 + i * 8));
                }
            }
            "curve" => {
                let n = (v(0).max(0) as usize).min(own.len() / 8);
                for i in 1..n {
                    let curved = own.get(4 + n * 8 + i - 1).copied().unwrap_or(1) != 0;
                    put!(self, "<seg type=\"{}\" x1=\"{}\" y1=\"{}\" x2=\"{}\" y2=\"{}\"/>", if curved { "CURVE" } else { "LINE" }, v(i * 8 - 4), v(i * 8), v(i * 8 + 4), v(i * 8 + 8));
                }
            }
            "pic" => {
                // Its corners, what is cut off and the file.
                put!(self, "<img binaryItemIDRef=\"{}\"/>", u16_at(own, 71));
                let (w, h) = (v(52) - v(44), v(56) - v(48));
                if w > 0 && h > 0 {
                    put!(self, "<imgClip left=\"{}\" top=\"{}\" right=\"{}\" bottom=\"{}\"/>", v(44), v(48), v(52), v(56));
                }
                if v(4) > 0 && u32_at(own, 8) & 63 != 0 {
                    put!(self, "<lineShape color=\"{}\" width=\"{}\" style=\"{}\"/>", rgb(u32_at(own, 0)), v(4), pick(&LINES, (u32_at(own, 8) & 63) as usize));
                }
            }
            _ => {}
        }
        if let Some((l, nodes)) = list {
            let d = &l.data;
            put!(self, "<drawText><textMargin left=\"{}\" right=\"{}\" top=\"{}\" bottom=\"{}\"/>", u16_at(d, 8), u16_at(d, 10), u16_at(d, 12), u16_at(d, 14));
            self.sub_list(l, nodes);
            put!(self, "</drawText>");
        }
        put!(self, "</{name}>");
    }
}
