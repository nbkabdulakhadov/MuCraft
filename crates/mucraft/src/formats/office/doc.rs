//! Word 97 to 2003 documents (MS-DOC), read into a Word document of today.
//! Earlier ones (Word 6 and 95) are brought into the same form by
//! [`super::doc6`].

use super::cfb::Cfb;
use super::escher::{self, i16_at, i32_at, u16_at, u32_at, Shape};
use super::package::Package;
use super::props::number;
use super::word::{Cell, Chars, EdgeRow, Float, Frame, Line, LineHeight, Para, Section, Spot, TabStop, Table, Tables, Word};
use crate::error::{Error, Result};
use std::collections::HashMap;
use std::fmt::Write;

const TW: f32 = 0.05;

/// A stretch of text in the main stream.
#[derive(Clone, Debug)]
pub struct Piece {
    pub cp: u32,
    pub end: u32,
    pub fc: usize,
    pub wide: bool,
    /// Formatting of the whole piece.
    pub prm: Vec<u8>,
}

/// Formatting of a stretch of the main stream (positions in bytes).
#[derive(Clone, Debug)]
pub struct Span {
    pub from: usize,
    pub to: usize,
    pub style: u16,
    pub grpprl: Vec<u8>,
}

#[derive(Clone, Debug, Default)]
pub struct Style {
    /// 1 paragraph, 2 character, 3 table.
    pub kind: u8,
    pub base: u16,
    pub para: Vec<u8>,
    pub chars: Vec<u8>,
}

#[derive(Clone, Debug, Default)]
pub struct Font {
    pub name: String,
    pub charset: u8,
    /// 1 with serifs, 2 without, 3 of fixed width.
    pub kind: u8,
}

#[derive(Clone, Debug, Default)]
struct Level {
    start: i32,
    format: u8,
    follow: u8,
    /// Numbers of higher levels are shown as digits.
    legal: bool,
    no_restart: bool,
    para: Vec<u8>,
    chars: Vec<u8>,
    text: Vec<u16>,
}

#[derive(Clone, Debug, Default)]
struct List {
    id: i32,
    levels: Vec<Level>,
}

#[derive(Clone, Debug, Default)]
struct ListUse {
    list: usize,
    starts: Vec<(usize, i32)>,
    levels: Vec<(usize, Level)>,
}

/// The parts of a file, whatever its version.
#[derive(Default)]
pub struct Parts {
    pub main: Vec<u8>,
    pub table: Vec<u8>,
    pub data: Vec<u8>,
    pub pieces: Vec<Piece>,
    pub char_spans: Vec<Span>,
    pub para_spans: Vec<Span>,
    pub styles: Vec<Style>,
    pub fonts: Vec<Font>,
    /// Font of text without one.
    pub font: usize,
    /// Characters in: text, notes, headers, macros, comments, end notes,
    /// text boxes, text boxes in headers.
    pub counts: [u32; 8],
    /// Where tables are in the table stream, by their number in the header.
    pub places: Vec<(usize, usize)>,
    /// Code page of 8-bit text (0: by its font).
    pub page: u16,
    pub facing: bool,
    pub add_spaces: bool,
    pub split_breaks: bool,
    /// Sections: where each ends, and its formatting.
    pub sections: Vec<(u32, Vec<u8>)>,
    pub old: bool,
}

impl Parts {
    /// A table of positions with a fixed size of data for each but the last.
    fn plc(&self, i: usize, size: usize) -> (Vec<u32>, Vec<&[u8]>) {
        let Some(&(at, len)) = self.places.get(i) else { return Default::default() };
        let d = self.table.get(at..at.saturating_add(len).min(self.table.len())).unwrap_or(&[]);
        if d.len() < 4 {
            return Default::default();
        }
        let n = (d.len() - 4) / (4 + size);
        let cps = (0..=n).map(|i| u32_at(d, 4 * i)).collect();
        let at = 4 * (n + 1);
        (cps, (0..n).map(|i| &d[at + i * size..at + (i + 1) * size]).collect())
    }

    fn place(&self, i: usize) -> &[u8] {
        let (at, len) = self.places.get(i).copied().unwrap_or((0, 0));
        self.table.get(at..at.saturating_add(len).min(self.table.len())).unwrap_or(&[])
    }
}

/// The properties in a list of them: their codes and operands.
pub fn sprms(d: &[u8]) -> impl Iterator<Item = (u16, &[u8])> {
    let mut p = 0;
    std::iter::from_fn(move || {
        let op = u16_at(d.get(p..p + 2)?, 0);
        let a = &d[p + 2..];
        let n = match (op >> 13, op) {
            (_, 0xC615) if a.first() == Some(&255) => {
                let del = *a.get(1)? as usize;
                let add = *a.get(2 + 4 * del)? as usize;
                3 + 4 * del + 3 * add
            }
            (_, 0xD608) => 1 + u16_at(a, 0) as usize,
            (0 | 1, _) => 1,
            (2 | 4 | 5, _) => 2,
            (3, _) => 4,
            (7, _) => 3,
            _ => 1 + *a.first()? as usize,
        };
        let v = a.get(..n)?;
        p += 2 + n;
        Some((op, v))
    })
}

const ICO: [[u8; 3]; 17] = [
    [0, 0, 0],
    [0, 0, 0],
    [0, 0, 255],
    [0, 255, 255],
    [0, 255, 0],
    [255, 0, 255],
    [255, 0, 0],
    [255, 255, 0],
    [255, 255, 255],
    [0, 0, 128],
    [0, 128, 128],
    [0, 128, 0],
    [128, 0, 128],
    [128, 0, 0],
    [128, 128, 0],
    [128, 128, 128],
    [192, 192, 192],
];

fn ico(i: usize) -> Option<[u8; 3]> {
    ICO.get(i).copied().filter(|_| i > 0)
}

/// A colour as red, green, blue and a byte that says "automatic".
fn cv(d: &[u8]) -> Option<[u8; 3]> {
    (d.len() >= 4 && d[3] != 0xFF).then(|| [d[0], d[1], d[2]])
}

/// The mean colour of a pattern in two colours.
fn pattern(fore: Option<[u8; 3]>, back: Option<[u8; 3]>, kind: u16) -> Option<[u8; 3]> {
    let k = match kind {
        0 => return back,
        0xFFFF => return None,
        1 => 1.0,
        2..=13 => [0.05, 0.1, 0.2, 0.25, 0.3, 0.4, 0.5, 0.6, 0.7, 0.75, 0.8, 0.9][kind as usize - 2],
        35..=62 => [0.025, 0.075, 0.125, 0.15, 0.175, 0.225, 0.275, 0.325, 0.35, 0.375, 0.425, 0.45, 0.475, 0.525, 0.55, 0.575, 0.625, 0.65, 0.675, 0.725, 0.775, 0.825, 0.85, 0.875, 0.925, 0.95, 0.975, 0.99][kind as usize - 35],
        _ => 0.35,
    };
    let (f, b) = (fore.unwrap_or([0; 3]), back.unwrap_or([255; 3]));
    Some(std::array::from_fn(|i| (b[i] as f32 + (f[i] as f32 - b[i] as f32) * k + 0.5) as u8))
}

fn shade80(d: &[u8]) -> Option<[u8; 3]> {
    let v = u16_at(d, 0);
    if v == 0xFFFF {
        return None;
    }
    pattern(ico((v & 31) as usize), ico((v >> 5 & 31) as usize), v >> 10)
}

/// Fore and back colour, and the pattern.
fn shade(d: &[u8]) -> Option<[u8; 3]> {
    pattern(cv(d.get(..4)?), cv(d.get(4..8)?), u16_at(d, 8))
}

fn border(kind: u8, width: u8, color: Option<[u8; 3]>, space: u8) -> Option<Line> {
    let kind = match kind {
        0 | 0xFF => return None,
        3 => "double",
        6 => "dotted",
        7 | 8 | 9 | 0x16 => "dashed",
        0x0A | 0x0D | 0x10 | 0x13 => "triple",
        0x0B | 0x0E | 0x11 => "thinThickSmallGap",
        0x0C | 0x0F | 0x12 => "thickThinSmallGap",
        _ => "single",
    };
    Some(Line { kind, width: (width.max(2) as f32 / 8.0).min(12.0), color: color.unwrap_or([0; 3]), space: (space & 31) as f32 })
}

fn border80(d: &[u8]) -> Option<Line> {
    if d.len() < 4 || d[..4] == [255; 4] {
        return None;
    }
    border(d[1], d[0], ico(d[2] as usize), d[3])
}

fn border_new(d: &[u8]) -> Option<Line> {
    if d.len() < 8 || d[..8] == [255; 8] {
        return None;
    }
    border(d[5], d[4], cv(d), d[6])
}

#[derive(Clone, Default)]
struct CharInfo {
    c: Chars,
    special: bool,
    picture: Option<u32>,
    symbol: Option<(u16, u16)>,
    deleted: bool,
    data: bool,
    font: usize,
    style: u16,
}

#[derive(Clone, Default)]
struct ParaInfo {
    p: Para,
    in_table: bool,
    level: i32,
    row_end: bool,
    inner_cell: bool,
    inner_row: bool,
    list: u16,
    list_level: usize,
    frame: Option<Frame>,
    style: u16,
    /// Numbering as it was before lists: its description and level.
    old_list: Option<Vec<u8>>,
    old_level: u8,
}

/// A row of a table being described.
#[derive(Clone, Default)]
struct RowInfo {
    edges: Vec<i32>,
    cells: Vec<Cell>,
    /// First of, or within, a horizontally merged cell.
    merged: Vec<bool>,
    gap: f32,
    left: Option<f32>,
    height: Option<(f32, bool)>,
    header: bool,
    cant_split: bool,
    align: &'static str,
    rtl: bool,
    /// Top, left, bottom, right, between rows, between columns.
    borders: [Option<Line>; 6],
    pad: [Option<f32>; 4],
    place: Option<Frame>,
}

struct Field {
    code: String,
    in_code: bool,
    link: bool,
    /// Its result has been written already.
    replaced: bool,
    /// It is a field of a form.
    form: bool,
}

pub struct Doc {
    d: Parts,
    lists: Vec<List>,
    uses: Vec<ListUse>,
    counters: HashMap<usize, [Option<i32>; 9]>,
    started: Vec<Vec<usize>>,
    /// The last number of an old list, and its level.
    old_count: (i32, u8),
    style_chars: HashMap<u16, CharInfo>,
    style_paras: HashMap<u16, ParaInfo>,
    /// Pictures by number, as added to the document.
    pictures: Vec<Option<u32>>,
    /// Anchors of floating shapes: character, shape id, box and flags.
    anchors: [Vec<(u32, u32, [f32; 4], u16)>; 2],
    depth: u8,
}

pub fn read(cfb: &Cfb, key: &str) -> Result<Package> {
    let main = cfb.stream("WordDocument").ok_or_else(|| Error::Syntax("no WordDocument stream".into()))?;
    let parts = match u16_at(&main, 0) {
        0xA5EC if u16_at(&main, 2) >= 0x6A => parts97(main, cfb, key)?,
        _ => super::doc6::parts(main)?,
    };
    build(parts, cfb.summary())
}

/// Makes the document of the parts of a file.
pub fn build(parts: Parts, (title, author): (String, String)) -> Result<Package> {
    let mut word = Word::new();
    (word.title, word.author) = (title, author);
    word.fonts = parts.fonts.iter().filter(|f| (1..=3).contains(&f.kind)).map(|f| (f.name.clone(), ["roman", "swiss", "modern"][f.kind as usize - 1])).collect();
    let mut doc = Doc {
        lists: Vec::new(),
        uses: Vec::new(),
        counters: HashMap::new(),
        started: Vec::new(),
        old_count: (0, 0),
        style_chars: HashMap::new(),
        style_paras: HashMap::new(),
        pictures: Vec::new(),
        anchors: Default::default(),
        depth: 0,
        d: parts,
    };
    doc.read_lists();
    doc.read_anchors();
    // Drawings are kept apart, as they are needed beside the text.
    let drawings = doc.d.place(50).to_vec();
    let mut shapes: Vec<Shape> = Vec::new();
    let first = escher::records(&drawings).next();
    if let Some(dgg) = first.filter(|r| r.kind == 0xF000) {
        if let Some(store) = dgg.child(0xF001) {
            doc.pictures = escher::blips(&store, &doc.d.main).into_iter().map(|b| b.map(|b| word.media(b))).collect();
        }
        let mut p = 8 + dgg.body.len();
        while p < drawings.len() {
            let Some(r) = escher::records(&drawings[p + 1..]).next() else { break };
            if r.kind != 0xF002 {
                break;
            }
            shapes.extend(escher::shapes(&r, 0));
            p += 9 + r.body.len();
        }
    }
    doc.run(&mut word, &shapes)
        .map(|last| word.finish(&last))
}

/// Reads what the header of a Word 97 file leads to.
fn parts97(mut main: Vec<u8>, cfb: &Cfb, key: &str) -> Result<Parts> {
    let flags = u16_at(&main, 10);
    let mut table = cfb.stream(if flags & 0x200 != 0 { "1Table" } else { "0Table" }).or_else(|| cfb.stream("1Table")).or_else(|| cfb.stream("0Table")).unwrap_or_default();
    let mut data = cfb.stream("Data").unwrap_or_default();
    if flags & 0x100 != 0 {
        if flags & 0x8000 != 0 {
            return Err(Error::Unsupported("this kind of protection of Word documents".into()));
        }
        // How it is protected is at the start of the table.
        let s = super::locked::Stream::new(&table, key)?;
        let start = u32_at(&main, 14) as usize;
        s.open(&mut table, 512, start);
        s.open(&mut data, 512, 0);
        s.open(&mut main, 512, 68);
    }
    // Three arrays of numbers, each with its length.
    let n16 = u16_at(&main, 32) as usize;
    let long = 34 + 2 * n16;
    let n32 = u16_at(&main, long) as usize;
    let count = |i: usize| if i < n32 { i32_at(&main, long + 2 + 4 * i).clamp(0, 1 << 28) as u32 } else { 0 };
    let counts = [count(3), count(4), count(5), count(6), count(7), count(8), count(9), count(10)];
    let at = long + 2 + 4 * n32;
    let pairs = (u16_at(&main, at) as usize).min(1024);
    let places: Vec<(usize, usize)> = (0..pairs).map(|i| (u32_at(&main, at + 2 + 8 * i) as usize, u32_at(&main, at + 6 + 8 * i) as usize)).collect();
    let mut p = Parts { table, data, places, counts, ..Parts::default() };
    p.facing = p.place(31).first().is_some_and(|b| b & 1 != 0);
    // Word 2000 and later may count only the larger of two spaces.
    p.add_spaces = p.place(31).get(512).is_none_or(|b| b & 4 != 0);
    // Word 2007 and later say it; what is shorter is from before.
    p.split_breaks = p.place(31).get(515).filter(|_| p.place(31).len() > 616).is_none_or(|b| b & 8 != 0);
    p.pieces = pieces(p.place(33));
    if p.pieces.is_empty() {
        // One piece from where the text starts.
        let total: u32 = counts.iter().sum();
        p.pieces.push(Piece { cp: 0, end: total + 1, fc: u32_at(&main, 24) as usize, wide: flags & 0x1000 != 0, prm: Vec::new() });
    }
    p.char_spans = spans(&main, &p, 12, false);
    p.para_spans = spans(&main, &p, 13, true);
    (p.styles, p.font) = styles(p.place(1));
    p.fonts = fonts(p.place(15));
    let (cps, seds) = p.plc(6, 12);
    p.sections = seds
        .iter()
        .enumerate()
        .map(|(i, s)| {
            let at = u32_at(s, 2) as usize;
            let g = if at == u32::MAX as usize { &[][..] } else { main.get(at + 2..at + 2 + u16_at(&main, at) as usize).unwrap_or(&[]) };
            (cps[i + 1], g.to_vec())
        })
        .collect();
    p.main = main;
    Ok(p)
}

/// The piece table, with the formatting that pieces have.
fn pieces(clx: &[u8]) -> Vec<Piece> {
    let (mut p, mut prcs) = (0, Vec::new());
    while clx.get(p) == Some(&1) {
        let n = u16_at(clx, p + 1) as usize;
        prcs.push(clx.get(p + 3..p + 3 + n).unwrap_or(&[]).to_vec());
        p += 3 + n;
    }
    if clx.get(p) != Some(&2) {
        return Vec::new();
    }
    let d = clx.get(p + 5..).unwrap_or(&[]);
    let d = &d[..(u32_at(clx, p + 1) as usize).min(d.len())];
    let n = d.len().saturating_sub(4) / 12;
    (0..n)
        .map(|i| {
            let pcd = &d[4 * (n + 1) + 8 * i..];
            let fc = u32_at(pcd, 2);
            let wide = fc & 0x4000_0000 == 0;
            let at = (fc & 0x3FFF_FFFF) as usize;
            let prm = u16_at(pcd, 6);
            let prm = if prm & 1 == 1 { prcs.get((prm >> 1) as usize).cloned().unwrap_or_default() } else { short_prm(prm) };
            Piece { cp: u32_at(d, 4 * i), end: u32_at(d, 4 * i + 4), fc: if wide { at } else { at / 2 }, wide, prm }
        })
        .filter(|p| p.end > p.cp)
        .collect()
}

/// A single property packed into two bytes.
fn short_prm(v: u16) -> Vec<u8> {
    let op: u16 = match v >> 1 & 0x7F {
        0x05 => 0x2403,
        0x07 => 0x2405,
        0x08 => 0x2406,
        0x09 => 0x2407,
        0x0C => 0x260A,
        0x18 => 0x2416,
        0x19 => 0x2417,
        0x53 => 0x2A33,
        0x55 => 0x0835,
        0x56 => 0x0836,
        0x57 => 0x0837,
        0x5A => 0x083A,
        0x5B => 0x083B,
        0x5C => 0x083C,
        0x5E => 0x2A3E,
        0x62 => 0x2A42,
        0x68 => 0x2A48,
        _ => return Vec::new(),
    };
    vec![op as u8, (op >> 8) as u8, (v >> 8) as u8]
}

/// The formatting pages of characters or paragraphs.
fn spans(main: &[u8], p: &Parts, place: usize, para: bool) -> Vec<Span> {
    let (_, pages) = p.plc(place, 4);
    let mut out = Vec::new();
    for n in pages {
        let at = (u32_at(n, 0) & 0x3F_FFFF) as usize * 512;
        let Some(f) = main.get(at..at + 512) else { continue };
        fkp(f, para, 13, &mut out);
    }
    out.sort_by_key(|s| s.from);
    out
}

/// One formatting page; `size` is that of the descriptions of paragraphs.
pub fn fkp(f: &[u8], para: bool, size: usize, out: &mut Vec<Span>) {
    let n = f[511] as usize;
    for i in 0..n {
        let (from, to) = (u32_at(f, 4 * i) as usize, u32_at(f, 4 * i + 4) as usize);
        let slot = 4 * (n + 1) + i * if para { size } else { 1 };
        let off = f.get(slot).map_or(0, |b| *b as usize * 2);
        let (mut style, mut g) = (0, &[][..]);
        if off > 0 && off < 511 {
            if para {
                let b = f[off] as usize;
                let (at, len) = if b == 0 && size == 13 { (off + 2, f[off + 1] as usize * 2) } else if size == 13 { (off + 1, b * 2 - 1) } else { (off + 1, b * 2) };
                if len >= 2 {
                    style = u16_at(f, at);
                    g = f.get(at + 2..(at + len).min(511)).unwrap_or(&[]);
                }
            } else {
                g = f.get(off + 1..(off + 1 + f[off] as usize).min(511)).unwrap_or(&[]);
            }
        }
        if to > from {
            out.push(Span { from, to, style, grpprl: g.to_vec() });
        }
    }
}

fn styles(d: &[u8]) -> (Vec<Style>, usize) {
    let head = u16_at(d, 0) as usize;
    let (count, base) = (u16_at(d, 2) as usize, u16_at(d, 4) as usize);
    let font = u16_at(d, 14) as usize;
    let mut p = 2 + head;
    let mut out = Vec::new();
    for _ in 0..count.min(4096) {
        if p + 2 > d.len() {
            break;
        }
        let n = u16_at(d, p) as usize;
        let s = d.get(p + 2..(p + 2 + n).min(d.len())).unwrap_or(&[]);
        p += 2 + n;
        let mut st = Style { base: 0xFFF, ..Style::default() };
        if s.len() > base {
            let v = u16_at(s, 2);
            (st.kind, st.base) = ((v & 15) as u8, v >> 4);
            let upx = (u16_at(s, 4) & 15) as usize;
            // The name, then the formatting.
            let mut q = base + 2 + 2 * u16_at(s, base) as usize + 2;
            let mut next = || {
                q += q & 1;
                let n = u16_at(s, q) as usize;
                let g = s.get(q + 2..(q + 2 + n).min(s.len())).unwrap_or(&[]);
                q += 2 + n;
                g.to_vec()
            };
            match st.kind {
                1 => {
                    st.para = next().get(2..).unwrap_or(&[]).to_vec();
                    if upx > 1 {
                        st.chars = next();
                    }
                }
                2 => st.chars = next(),
                _ => {}
            }
        }
        out.push(st);
    }
    (out, font)
}

fn fonts(d: &[u8]) -> Vec<Font> {
    let mut out = Vec::new();
    let (n, mut p) = if u16_at(d, 0) == 0xFFFF { (u16_at(d, 2), 6) } else { (u16_at(d, 0), 4) };
    for _ in 0..n {
        let Some(&len) = d.get(p) else { break };
        let f = d.get(p + 1..(p + 1 + len as usize).min(d.len())).unwrap_or(&[]);
        let name: Vec<u16> = f.get(39..).unwrap_or(&[]).chunks_exact(2).map(|b| u16::from_le_bytes([b[0], b[1]])).take_while(|c| *c != 0).collect();
        out.push(Font { name: String::from_utf16_lossy(&name), charset: f.get(3).copied().unwrap_or(0), kind: f.first().map_or(0, |b| b >> 4 & 7) });
        p += 1 + len as usize;
    }
    out
}

fn level(d: &[u8], p: usize) -> Option<(Level, usize)> {
    let h = d.get(p..p + 28)?;
    let (nc, np) = (h[24] as usize, h[25] as usize);
    let at = p + 28;
    let para = d.get(at..at + np)?.to_vec();
    let chars = d.get(at + np..at + np + nc)?.to_vec();
    let t = at + np + nc;
    let n = u16_at(d, t) as usize;
    let text: Vec<u16> = (0..n.min(256)).map(|i| u16_at(d, t + 2 + 2 * i)).collect();
    // Placeholders are told from characters by a list of their places.
    let marks = &h[6..15];
    let text = text.into_iter().enumerate().map(|(i, c)| if c < 9 && marks.iter().any(|m| *m as usize == i + 1) { 0xE000 + c } else { c }).collect();
    Some((Level { start: i32_at(h, 0), format: h[4], follow: h[15], legal: h[5] & 4 != 0, no_restart: h[5] & 8 != 0, para, chars, text }, t + 2 + 2 * n))
}

/// Names of the number formats, in the order of their codes.
pub fn number_format(n: u8) -> &'static str {
    match n {
        1 => "upperRoman",
        2 => "lowerRoman",
        3 => "upperLetter",
        4 => "lowerLetter",
        5 => "ordinal",
        9 => "chicago",
        18 | 28 | 29 => "decimalEnclosedCircle",
        22 => "decimalZero",
        23 | 0xFF => "none",
        58 => "russianLower",
        59 => "russianUpper",
        57 => "numberInDash",
        _ => "decimal",
    }
}

impl Doc {
    fn read_lists(&mut self) {
        if self.d.old {
            return;
        }
        let Some(&(at, len)) = self.d.places.get(73) else { return };
        if len == 0 {
            return;
        }
        let d = &self.d.table;
        let n = (u16_at(d, at) as usize).min(4096);
        let mut p = at + 2 + 28 * n;
        for i in 0..n {
            let h = at + 2 + 28 * i;
            let simple = d.get(h + 26).is_some_and(|b| b & 1 != 0);
            let mut l = List { id: i32_at(d, h), levels: Vec::new() };
            for _ in 0..if simple { 1 } else { 9 } {
                let Some((v, next)) = level(d, p) else { break };
                l.levels.push(v);
                p = next;
            }
            self.lists.push(l);
        }
        let Some(&(at, len)) = self.d.places.get(74) else { return };
        if len == 0 {
            return;
        }
        let n = (u32_at(d, at) as usize).min(4096);
        let mut p = at + 4 + 16 * n;
        for i in 0..n {
            let h = at + 4 + 16 * i;
            let id = i32_at(d, h);
            let mut u = ListUse { list: self.lists.iter().position(|l| l.id == id).unwrap_or(usize::MAX), ..ListUse::default() };
            p += 4;
            for _ in 0..d.get(h + 12).copied().unwrap_or(0).min(9) {
                let flags = d.get(p + 4).copied().unwrap_or(0);
                let (start, k) = (i32_at(d, p), (flags & 15) as usize);
                p += 8;
                if flags & 0x20 != 0 {
                    let Some((v, next)) = level(d, p) else { break };
                    p = next;
                    if flags & 0x10 != 0 {
                        u.starts.push((k, v.start));
                    }
                    u.levels.push((k, v));
                } else if flags & 0x10 != 0 {
                    u.starts.push((k, start));
                }
            }
            self.uses.push(u);
        }
        self.started = vec![Vec::new(); self.uses.len()];
    }

    fn read_anchors(&mut self) {
        if self.d.old {
            return;
        }
        for (k, place) in [40, 41].into_iter().enumerate() {
            let (cps, spas) = self.d.plc(place, 26);
            self.anchors[k] = spas.iter().enumerate().map(|(i, s)| (cps[i], u32_at(s, 0), [4, 8, 12, 16].map(|p| i32_at(s, p) as f32 * TW), u16_at(s, 20))).collect();
        }
    }

    /// The text from `from` to `to`, each character with its place in the
    /// stream and the piece it is in.
    fn text(&self, from: u32, to: u32) -> Vec<(u16, usize, usize)> {
        let mut out = Vec::with_capacity((to.saturating_sub(from) as usize).min(self.d.main.len()));
        let first = self.d.pieces.partition_point(|p| p.end <= from);
        for (k, p) in self.d.pieces.iter().enumerate().skip(first) {
            if p.cp >= to {
                break;
            }
            for cp in from.max(p.cp)..to.min(p.end) {
                let i = (cp - p.cp) as usize;
                let at = p.fc + if p.wide { 2 * i } else { i };
                let c = if p.wide { u16_at(&self.d.main, at) } else { self.d.main.get(at).map_or(0, |b| *b as u16) };
                if at >= self.d.main.len() {
                    return out;
                }
                out.push((c, at, k));
            }
        }
        out
    }

    fn span(list: &[Span], at: usize) -> Option<&Span> {
        let i = list.partition_point(|s| s.from <= at).checked_sub(1)?;
        Some(&list[i]).filter(|s| s.to > at)
    }

    // --- characters ------------------------------------------------------

    fn char_style(&mut self, id: u16, depth: u8) -> CharInfo {
        if let Some(c) = self.style_chars.get(&id) {
            return c.clone();
        }
        let s = self.d.styles.get(id as usize).cloned().unwrap_or(Style { base: 0xFFF, ..Style::default() });
        let mut c = if s.base != 0xFFF && s.base != id && depth < 20 {
            self.char_style(s.base, depth + 1)
        } else {
            let mut c = CharInfo { c: Chars { size: 10.0, ..Chars::default() }, ..CharInfo::default() };
            self.set_font(&mut c, self.d.font);
            c
        };
        let base = c.clone();
        self.apply_chars(&mut c, &s.chars, &base);
        self.style_chars.insert(id, c.clone());
        c
    }

    fn set_font(&self, c: &mut CharInfo, i: usize) {
        if let Some(f) = self.d.fonts.get(i) {
            c.c.font = f.name.clone();
            c.font = i;
        }
    }

    fn apply_chars(&mut self, c: &mut CharInfo, g: &[u8], base: &CharInfo) {
        for (op, v) in sprms(g) {
            let b = v[0];
            // On, off, as the style, or the opposite of it.
            let toggle = |was: bool| match b {
                0x80 => was,
                0x81 => !was,
                v => v != 0,
            };
            match op {
                0x0800 => {
                    c.deleted = b != 0;
                    c.c.change = c.deleted.then(|| (true, String::new()));
                }
                0x0801 if !c.deleted => c.c.change = (b != 0).then(|| (false, String::new())),
                0x0806 => c.data = b != 0,
                0x0855 => c.special = b != 0,
                0x6A03 => {
                    c.picture = Some(u32_at(v, 0));
                    c.special = true;
                }
                0x6A09 => {
                    c.symbol = Some((u16_at(v, 0), u16_at(v, 2)));
                    c.special = true;
                }
                0x4A30 => {
                    let id = u16_at(v, 0);
                    if self.d.styles.get(id as usize).is_some_and(|s| s.kind == 2) {
                        // The style's own formatting goes over the paragraph's.
                        let mut chain = Vec::new();
                        let mut at = id;
                        while let Some(s) = self.d.styles.get(at as usize).filter(|_| chain.len() < 20 && at != 0xFFF) {
                            chain.push(s.chars.clone());
                            at = s.base;
                        }
                        let was = c.clone();
                        for g in chain.iter().rev() {
                            self.apply_chars(c, g, &was);
                        }
                        c.style = id;
                    }
                }
                0x2A33 => {
                    let keep = (c.special, c.picture);
                    *c = base.clone();
                    (c.special, c.picture) = keep;
                }
                0x0835 => c.c.bold = toggle(base.c.bold),
                0x0836 => c.c.italic = toggle(base.c.italic),
                0x0837 => c.c.strike = toggle(base.c.strike),
                0x083A => c.c.small_caps = toggle(base.c.small_caps),
                0x083B => c.c.caps = toggle(base.c.caps),
                0x083C => c.c.hidden = toggle(base.c.hidden),
                0x2A53 => c.c.double_strike = b != 0,
                0x085A => c.c.rtl = b != 0,
                0x2A3E => {
                    c.c.underline = match b {
                        0 => "",
                        3 | 43 => "double",
                        4 | 20 => "dotted",
                        6 | 23 | 55 => "thick",
                        7 | 39 => "dash",
                        9 | 25 => "dotDash",
                        10 | 26 => "dotDotDash",
                        11 => "wave",
                        27 => "wavyHeavy",
                        _ => "single",
                    }
                }
                0x2A42 => c.c.color = ico(b as usize),
                0x6870 => c.c.color = cv(v),
                0x6877 => c.c.underline_color = cv(v),
                0x4A43 => c.c.size = (u16_at(v, 0) as f32 / 2.0).clamp(0.5, 1638.0),
                0x4845 => c.c.rise = i16_at(v, 0) as f32 / 2.0,
                0x2A48 => c.c.vert = match b { 1 => 1, 2 => -1, _ => 0 },
                0x4852 => c.c.stretch = (u16_at(v, 0) as f32 / 100.0).clamp(0.01, 6.0),
                0x8840 => c.c.spacing = i16_at(v, 0) as f32 * TW,
                0x4A4F => self.set_font(c, u16_at(v, 0) as usize),
                0x4A50 => c.c.east = self.d.fonts.get(u16_at(v, 0) as usize).map(|f| f.name.clone()).unwrap_or_default(),
                0x2A0C => c.c.back = ico(b as usize),
                0x4866 => c.c.back = shade80(v).or(c.c.back),
                0xCA71 => c.c.back = shade(&v[1..]).or(c.c.back),
                _ => {}
            }
        }
    }

    /// Formatting of a character at a place in the stream.
    fn chars_at(&mut self, at: usize, piece: usize, para: &CharInfo) -> (CharInfo, usize) {
        let mut c = para.clone();
        let mut end = usize::MAX;
        let found = Self::span(&self.d.char_spans, at).map(|s| (s.to, s.grpprl.clone()));
        match found {
            Some((to, g)) => {
                self.apply_chars(&mut c, &g, para);
                end = to;
            }
            None => {
                // Up to where formatting starts again.
                let i = self.d.char_spans.partition_point(|s| s.from <= at);
                if let Some(s) = self.d.char_spans.get(i) {
                    end = s.from;
                }
            }
        }
        let prm = self.d.pieces.get(piece).map(|p| p.prm.clone()).unwrap_or_default();
        if !prm.is_empty() {
            self.apply_chars(&mut c, &prm, para);
        }
        (c, end)
    }

    // --- paragraphs ------------------------------------------------------

    fn para_style(&mut self, id: u16, depth: u8) -> ParaInfo {
        if let Some(p) = self.style_paras.get(&id) {
            return p.clone();
        }
        let s = self.d.styles.get(id as usize).cloned().unwrap_or(Style { base: 0xFFF, ..Style::default() });
        let mut p = if s.base != 0xFFF && s.base != id && depth < 20 { self.para_style(s.base, depth + 1) } else { ParaInfo { p: Para::default(), ..ParaInfo::default() } };
        self.apply_para(&mut p, &s.para);
        p.style = id;
        self.style_paras.insert(id, p.clone());
        p
    }

    /// The level of a list that a paragraph is in.
    fn list_level(&self, list: u16, level: usize) -> Option<(usize, &Level)> {
        let u = self.uses.get((list as usize).checked_sub(1)?)?;
        let own = u.levels.iter().find(|l| l.0 == level).map(|l| &l.1);
        let l = self.lists.get(u.list)?;
        Some((u.list, own.or_else(|| l.levels.get(level))?))
    }

    fn apply_para(&mut self, p: &mut ParaInfo, g: &[u8]) {
        // A list gives its indents first.
        let (mut list, mut level) = (None, p.list_level);
        for (op, v) in sprms(g) {
            match op {
                0x460B => list = Some(u16_at(v, 0)),
                0x260A => level = (v[0] as usize).min(8),
                _ => {}
            }
        }
        if list.is_some() || level != p.list_level {
            let l = list.unwrap_or(p.list);
            (p.list, p.list_level) = (if l == 0x7FF { 0 } else { l }, level);
            if let Some(g) = self.list_level(p.list, level).map(|l| l.1.para.clone()) {
                self.apply_para_only(p, &g);
            } else if list == Some(0) {
                // Taken out of a list: without its indents.
                (p.p.left, p.p.first) = (0.0, 0.0);
            }
        }
        self.apply_para_only(p, g);
    }

    fn apply_para_only(&mut self, p: &mut ParaInfo, g: &[u8]) {
        let on = |v: &[u8]| v[0] != 0;
        for (op, v) in sprms(g) {
            let tw = || i16_at(v, 0) as f32 * TW;
            match op {
                0x2403 | 0x2461 => {
                    p.p.align = match v[0] {
                        1 => "center",
                        2 => "right",
                        3 | 5 | 7..=9 => "both",
                        4 => "distribute",
                        _ => "left",
                    };
                    // The older property means the sides of the page.
                    if op == 0x2403 && p.p.rtl {
                        p.p.align = match p.p.align { "left" => "right", "right" => "left", a => a };
                    }
                }
                0x2405 => p.p.keep_lines = on(v),
                0x2406 => p.p.keep_next = on(v),
                0x2407 => p.p.page_break_before = on(v),
                0x2431 => p.p.widow = on(v),
                0x246D => p.p.contextual = on(v),
                0x2441 => p.p.rtl = on(v),
                0x840E | 0x845D => p.p.right = tw(),
                0x840F | 0x845E => p.p.left = tw(),
                0x4610 | 0x465F => p.p.left = (p.p.left + tw()).max(0.0),
                0x8411 | 0x8460 => p.p.first = tw(),
                0xA413 => p.p.before = u16_at(v, 0) as f32 * TW,
                0xA414 => p.p.after = u16_at(v, 0) as f32 * TW,
                0x245B if on(v) => p.p.before = 14.0,
                0x245C if on(v) => p.p.after = 14.0,
                0x6412 => {
                    let (n, times) = (i16_at(v, 0), i16_at(v, 2));
                    p.p.line = match n {
                        n if times == 1 => LineHeight::Times((n as f32 / 240.0).clamp(0.06, 132.0)),
                        0 => LineHeight::Times(1.0),
                        n if n < 0 => LineHeight::Exactly(-n as f32 * TW),
                        n => LineHeight::AtLeast(n as f32 * TW),
                    }
                }
                0x2640 => p.p.outline = if v[0] < 9 { v[0] + 1 } else { 0 },
                0x442D => p.p.shade = shade80(v),
                0xC64D => p.p.shade = shade(&v[1..]),
                0x6424..=0x6428 => {
                    let i = [0, 3, 2, 1, 4][op as usize - 0x6424];
                    p.p.borders[i] = border80(v);
                }
                0xC64E..=0xC652 => {
                    let i = [0, 3, 2, 1, 4][op as usize - 0xC64E];
                    p.p.borders[i] = border_new(&v[1..]);
                }
                0xC60D | 0xC615 => tabs(&mut p.p.tabs, v, op == 0xC615),
                0xC63E => p.old_list = v.get(1..).filter(|d| d.len() >= 52).map(|d| d.to_vec()),
                0x2602 => p.old_level = v[0],
                0x2416 => p.in_table = on(v),
                0x2417 => p.row_end = on(v),
                0x6649 => p.level = i32_at(v, 0),
                0x664A => p.level += i32_at(v, 0),
                0x244B => p.inner_cell = on(v),
                0x244C => p.inner_row = on(v),
                // Frames.
                0x8418 | 0x8419 | 0x841A | 0x442B | 0x261B | 0x842E | 0x842F => {
                    let f = p.frame.get_or_insert_with(Frame::default);
                    let n = i16_at(v, 0);
                    match op {
                        0x8418 => {
                            f.align = match n { -4 => "center", -8 => "right", -12 => "inside", -16 => "outside", 0 => "left", _ => "" };
                            f.x = n as f32 * TW;
                        }
                        0x8419 => {
                            f.valign = match n { -4 => "top", -8 => "center", -12 => "bottom", _ => "" };
                            f.y = n as f32 * TW;
                        }
                        0x841A => f.w = n as f32 * TW,
                        0x442B => {
                            let h = u16_at(v, 0);
                            f.h = (h & 0x7FFF) as f32 * TW;
                        }
                        0x261B => {
                            f.down = ["margin", "page", "text"][(v[0] >> 4 & 3).min(2) as usize];
                            f.across = ["text", "margin", "page"][(v[0] >> 6 & 3).min(2) as usize];
                        }
                        0x842E => f.dist.1 = n as f32 * TW,
                        _ => f.dist.0 = n as f32 * TW,
                    }
                }
                0x442C => {
                    // Drop capitals: kind and lines.
                    let k = v[0] & 7;
                    if k > 0 {
                        p.frame.get_or_insert_with(Frame::default).drop = if k == 2 { "margin" } else { "drop" };
                    }
                }
                0x6646 | 0x6645 => {
                    // Too long for its page: kept with the data.
                    let at = u32_at(v, 0) as usize;
                    let g = self.d.data.get(at + 2..at + 2 + u16_at(&self.d.data, at) as usize).unwrap_or(&[]).to_vec();
                    if !g.windows(2).any(|w| matches!(w, [0x46 | 0x45, 0x66])) {
                        self.apply_para_only(p, &g);
                    }
                }
                _ => {}
            }
        }
    }

    fn para_at(&mut self, at: usize, piece: usize) -> (ParaInfo, Vec<u8>) {
        let (style, g) = Self::span(&self.d.para_spans, at).map(|s| (s.style, s.grpprl.clone())).unwrap_or_default();
        let mut p = self.para_style(style, 0);
        self.apply_para(&mut p, &g);
        let prm = self.d.pieces.get(piece).map(|p| p.prm.clone()).unwrap_or_default();
        if !prm.is_empty() {
            self.apply_para(&mut p, &prm);
        }
        (p, g)
    }

    /// The number or bullet of a paragraph, with its formatting and what
    /// follows it.
    fn label(&mut self, p: &ParaInfo, mark: &CharInfo) -> Option<(CharInfo, String, u8)> {
        if p.list == 0 {
            return self.old_label(p, mark);
        }
        let use_ = (p.list as usize).checked_sub(1)?;
        let k = p.list_level;
        let (list, l) = self.list_level(p.list, k).map(|(i, l)| (i, l.clone()))?;
        // The first paragraph in an adjusted level starts it anew.
        let mut start = l.start;
        if let Some(&(_, s)) = self.uses[use_].starts.iter().find(|s| s.0 == k) {
            start = s;
            if !self.started[use_].contains(&k) {
                self.started[use_].push(k);
                self.counters.entry(list).or_default()[k] = None;
            }
        }
        let levels: Vec<Option<Level>> = (0..=k).map(|i| self.list_level(p.list, i).map(|l| l.1.clone())).collect();
        let keep: Vec<bool> = (k + 1..9).map(|i| self.list_level(p.list, i).is_some_and(|l| l.1.no_restart)).collect();
        let c = self.counters.entry(list).or_default();
        c[k] = Some(c[k].map_or(start, |v| v + 1));
        for (i, keep) in keep.into_iter().enumerate() {
            if !keep {
                c[k + 1 + i] = None;
            }
        }
        let mut text = String::new();
        let mut high = 0;
        for &v in &l.text {
            if (0xE000..0xE009).contains(&v) {
                let i = (v - 0xE000) as usize;
                let f = levels.get(i).and_then(|l| l.as_ref());
                let n = c[i].unwrap_or(f.map_or(1, |f| f.start));
                c[i] = Some(n);
                let kind = f.map_or(0, |f| f.format);
                let name = if l.legal && i < k { "decimal" } else { number_format(kind) };
                text.push_str(&number(n, name));
            } else if (0xD800..0xDC00).contains(&v) {
                high = v;
            } else {
                let u = if (0xDC00..0xE000).contains(&v) { char::decode_utf16([high, v]).next().and_then(|c| c.ok()) } else { char::from_u32(v as u32) };
                text.extend(u);
            }
        }
        let mut c = mark.clone();
        (c.c.underline, c.special, c.picture) = ("", false, None);
        let base = c.clone();
        self.apply_chars(&mut c, &l.chars, &base);
        Some((c, text, l.follow))
    }

    /// Labels of numbering without lists.
    fn old_label(&mut self, p: &ParaInfo, mark: &CharInfo) -> Option<(CharInfo, String, u8)> {
        let Some(d) = p.old_list.as_ref().filter(|_| p.old_level > 0 && p.old_level != 12) else {
            if p.old_level == 0 {
                self.old_count = (0, 0);
            }
            return None;
        };
        let (before, after) = ((d[1] as usize).min(32), (d[2] as usize).min(32));
        let chars = |a: usize, b: usize| crate::util::codepage::decode(1252, d.get(20 + a..20 + b.min(32)).unwrap_or(&[]));
        let mut c = mark.clone();
        (c.c.underline, c.special) = ("", false);
        if d[4] & 1 != 0 {
            c.c.bold = d[4] & 0x40 == 0 || d[3] & 0x40 != 0;
        }
        let font = u16_at(d, 6) as usize;
        let bullet = p.old_level == 11 || d[0] == 23;
        if bullet || font > 0 {
            self.set_font(&mut c, font);
        }
        if bullet {
            let t = self.as_symbols(&c, chars(0, before.max(1)));
            return Some((c, t, 0));
        }
        let start = u16_at(d, 10) as i32;
        self.old_count = if self.old_count.1 == p.old_level { (self.old_count.0 + 1, p.old_level) } else { (start, p.old_level) };
        let n = number(self.old_count.0, number_format(d[0]));
        Some((c, format!("{}{n}{}", chars(0, before), chars(before, before + after)), 0))
    }

    // --- tables ----------------------------------------------------------

    fn row(&self, g: &[u8]) -> RowInfo {
        let mut r = RowInfo { align: "", ..RowInfo::default() };
        self.apply_row(&mut r, g, 0);
        r
    }

    fn apply_row(&self, r: &mut RowInfo, g: &[u8], depth: u8) {
        for (op, v) in sprms(g) {
            let tw = || i16_at(v, 0) as f32 * TW;
            match op {
                0x6646 | 0x6645 | 0x646B if depth < 2 => {
                    let at = u32_at(v, 0) as usize;
                    if let Some(g) = self.d.data.get(at + 2..at + 2 + u16_at(&self.d.data, at) as usize) {
                        self.apply_row(r, g, depth + 1);
                    }
                }
                0x5400 | 0x548A => r.align = match u16_at(v, 0) { 1 => "center", 2 => "right", _ => "" },
                0x9601 => r.left = Some(tw()),
                0x9602 => {
                    let gap = tw();
                    // The left edge moves along.
                    if let Some(e) = r.edges.first_mut() {
                        *e += ((r.gap - gap) / TW) as i32;
                    }
                    r.gap = gap;
                }
                0x9407 => {
                    let h = tw();
                    r.height = (h != 0.0).then_some((h.abs(), h < 0.0));
                }
                0x3403 | 0x3466 => r.cant_split = v[0] != 0,
                0x3404 => r.header = v[0] != 0,
                0x560B => r.rtl = u16_at(v, 0) != 0,
                0xD605 => (0..6).for_each(|i| r.borders[i] = border80(v.get(1 + 4 * i..).unwrap_or(&[]))),
                0xD613 => (0..6).for_each(|i| r.borders[i] = border_new(v.get(1 + 8 * i..).unwrap_or(&[]))),
                0xD608 => {
                    let n = v.get(2).map_or(0, |n| *n as usize).min(64);
                    r.edges = (0..=n).map(|i| i16_at(v, 3 + 2 * i) as i32).collect();
                    r.cells = vec![Cell::default(); n];
                    r.merged = vec![false; n];
                    for (i, c) in r.cells.iter_mut().enumerate() {
                        let Some(t) = v.get(3 + 2 * (n + 1) + 20 * i..) else { break };
                        if t.len() < 20 {
                            break;
                        }
                        let f = u16_at(t, 0);
                        r.merged[i] = f & 3 == 2;
                        c.merge = match f >> 5 & 3 { 0 => None, 1 => Some(false), _ => Some(true) };
                        c.valign = ["", "center", "bottom", ""][(f >> 7 & 3) as usize];
                        c.turn = match f >> 2 & 7 { 1 | 5 => "tbRl", 3 => "btLr", _ => "" };
                        c.borders = [4, 16, 12, 8].map(|p| border80(&t[p..]));
                    }
                }
                0x7621 => {
                    // Cells put in.
                    let (at, n, w) = ((v[0] as usize).min(r.cells.len()), (v[1] as usize).min(64), i16_at(v, 2) as i32);
                    if r.edges.is_empty() {
                        r.edges.push(0);
                    }
                    for _ in 0..n {
                        let x = r.edges[at.min(r.edges.len() - 1)];
                        r.edges.insert(at.min(r.edges.len() - 1) + 1, x + w);
                        let from = at + 2;
                        r.edges.iter_mut().skip(from).for_each(|e| *e += w);
                        r.cells.insert(at, Cell::default());
                        r.merged.insert(at, false);
                    }
                }
                0x7623 => {
                    let (a, b, w) = (v[0] as usize, v[1] as usize, i16_at(v, 2) as i32);
                    for i in a..b.min(r.cells.len()) {
                        let d = w - (r.edges[i + 1] - r.edges[i]);
                        r.edges.iter_mut().skip(i + 1).for_each(|e| *e += d);
                    }
                }
                0x5624 => (v[0] as usize + 1..(v[1] as usize).min(r.merged.len())).for_each(|i| r.merged[i] = true),
                0xD62B => {
                    if let Some(c) = r.cells.get_mut(v[1] as usize) {
                        c.merge = match v.get(2) { Some(1) => Some(false), Some(3) => Some(true), _ => None };
                    }
                }
                0xD62C => {
                    for c in r.cells.iter_mut().take(v[2] as usize).skip(v[1] as usize) {
                        c.valign = ["", "center", "bottom"][v.get(3).map_or(0, |b| *b.min(&2)) as usize];
                    }
                }
                0x7629 => {
                    for c in r.cells.iter_mut().take(v[1] as usize).skip(v[0] as usize) {
                        c.turn = match u16_at(v, 2) { 1 | 5 => "tbRl", 3 => "btLr", _ => "" };
                    }
                }
                0xD609 => r.cells.iter_mut().zip(v[1..].chunks_exact(2)).for_each(|(c, s)| c.shade = shade80(s)),
                0xD612 | 0xD616 | 0xD60C | 0xD670..=0xD672 => {
                    let from = match op { 0xD612 | 0xD670 => 0, 0xD616 | 0xD671 => 22, _ => 44 };
                    r.cells.iter_mut().skip(from).zip(v[1..].chunks_exact(10)).for_each(|(c, s)| c.shade = shade(s));
                }
                0xD62D => {
                    let s = v.get(3..).and_then(shade);
                    r.cells.iter_mut().take(v[2] as usize).skip(v[1] as usize).for_each(|c| c.shade = s);
                }
                0xD620 | 0xD62F => {
                    let line = if op == 0xD620 { border80(&v[4.min(v.len())..]) } else { border_new(&v[4.min(v.len())..]) };
                    for c in r.cells.iter_mut().take(v[2] as usize).skip(v[1] as usize) {
                        // Top, left, bottom, right.
                        for (bit, side) in [(1, 0), (2, 3), (4, 2), (8, 1)] {
                            if v[3] & bit != 0 {
                                c.borders[side] = line;
                            }
                        }
                    }
                }
                0xD61A..=0xD61D => {
                    let side = [0, 3, 2, 1][op as usize - 0xD61A];
                    for (c, v) in r.cells.iter_mut().zip(v[1..].chunks_exact(4)) {
                        if let (Some(l), Some(k)) = (&mut c.borders[side], cv(v)) {
                            l.color = k;
                        }
                    }
                }
                0xD632 | 0xD634 if v.len() >= 7 => {
                    let w = i16_at(v, 5) as f32 * TW;
                    for (bit, side) in [(1, 0), (2, 3), (4, 2), (8, 1)] {
                        if v[3] & bit == 0 {
                            continue;
                        }
                        if op == 0xD634 {
                            r.pad[side] = Some(w);
                        } else {
                            let usual = [r.pad[0].unwrap_or(0.0), r.pad[1].unwrap_or(r.gap), r.pad[2].unwrap_or(0.0), r.pad[3].unwrap_or(r.gap)];
                            r.cells.iter_mut().take(v[2] as usize).skip(v[1] as usize).for_each(|c| c.pad.get_or_insert(usual)[side] = w);
                        }
                    }
                }
                0x360D | 0x940E | 0x940F | 0x9410 | 0x9411 | 0x941E | 0x941F => {
                    let f = r.place.get_or_insert_with(Frame::default);
                    match op {
                        0x360D => {
                            f.down = ["margin", "page", "text"][(v[0] >> 4 & 3).min(2) as usize];
                            f.across = ["text", "margin", "page"][(v[0] >> 6 & 3).min(2) as usize];
                        }
                        0x940E => (f.x, f.align) = (tw(), match i16_at(v, 0) { -4 => "center", -8 => "right", -12 => "inside", -16 => "outside", _ => "" }),
                        0x940F => (f.y, f.valign) = (tw(), match i16_at(v, 0) { -4 => "top", -8 => "center", -12 => "bottom", _ => "" }),
                        _ => {}
                    }
                }
                _ => {}
            }
        }
    }

    fn end_row(&self, w: &mut Word, tables: &mut Tables, g: &[u8]) {
        let r = self.row(g);
        let last = r.cells.len().saturating_sub(1);
        let first = r.edges.first().copied().unwrap_or(0) as f32 * TW;
        let mut cells: Vec<(f32, Cell)> = Vec::new();
        let mut skipped = Vec::new();
        for (i, c) in r.cells.into_iter().enumerate() {
            let right = r.edges[i + 1] as f32 * TW;
            if r.merged[i] && !cells.is_empty() {
                // Its text mark is there all the same.
                let l = cells.last_mut().unwrap();
                l.0 = right;
                l.1.borders[1] = c.borders[1].or(l.1.borders[1]);
                skipped.push(i);
                continue;
            }
            let b = &r.borders;
            let usual = [b[0], b[if i == last { 3 } else { 5 }], b[2], b[if i == 0 { 1 } else { 5 }]];
            let inner = [b[4].or(b[0]), usual[1], b[4].or(b[2]), usual[3]];
            let mut c = c;
            for k in 0..4 {
                c.borders[k] = c.borders[k].or(if k % 2 == 0 { inner[k] } else { usual[k] });
            }
            cells.push((right, c));
        }
        tables.drop_cells(&skipped);
        let side = |i: usize| r.pad[i].unwrap_or(if i % 2 == 1 { r.gap } else { 0.0 });
        let shape = Table { align: r.align, pad: [side(0), side(1), side(2), side(3)], rtl: r.rtl, place: r.place.filter(|_| tables.level() < 2), ..Table::default() };
        tables.row(w, EdgeRow { left: first, cells, height: r.height, header: r.header, cant_split: r.cant_split }, shape);
    }

    // --- stories ---------------------------------------------------------

    /// The main text with everything that belongs to it.
    fn run(&mut self, w: &mut Word, shapes: &[Shape]) -> Result<Section> {
        let end = self.d.counts[0];
        w.even_odd = self.d.facing;
        w.add_spaces = self.d.add_spaces;
        w.split_breaks = self.d.split_breaks;
        let sections = std::mem::take(&mut self.d.sections);
        // Headers: six for separators, then six for each section; before
        // Word 97 only those that a section has.
        let heads = self.d.plc(11, 0).0;
        let mut head = if self.d.old { self.d.place(31).get(1).map_or(0, |b| b.count_ones() as usize) } else { 6 };
        let base = self.d.counts[0] + self.d.counts[1];
        let mut set = ([None; 3], [None; 3]);
        let mut from = 0;
        let n = sections.len().max(1);
        let mut last = Section::default();
        for i in 0..n {
            let (to, g) = sections.get(i).cloned().unwrap_or((end, Vec::new()));
            let to = if i + 1 == n { end } else { to.min(end) };
            let mut s = section(&g);
            let has = if self.d.old { sprms(&g).filter(|p| p.0 == HEADERS).last().map_or(0, |p| p.1[0]) } else { 0x3F };
            for (bit, footer, slot) in [(0, false, 1), (1, false, 2), (2, true, 1), (3, true, 2), (4, false, 0), (5, true, 0)] {
                if has >> bit & 1 == 0 {
                    continue;
                }
                let at = head;
                head += 1;
                if let (Some(&a), Some(&b)) = (heads.get(at), heads.get(at + 1)) {
                    if b > a {
                        w.open();
                        // The last paragraph mark only guards the end.
                        self.story(w, base + a, base + b.saturating_sub(1).max(a + 1), shapes, 1);
                        let t = w.close();
                        let id = w.header(&t, footer);
                        *(if footer { &mut set.1[slot] } else { &mut set.0[slot] }) = Some(id);
                    }
                }
            }
            (s.headers, s.footers) = set;
            // A mark ends a section: after the last paragraph's text, or
            // alone, where it takes no line.
            let ends = self.text(to.saturating_sub(2).max(from), to);
            let alone = matches!(ends[..], [(12, ..)] | [(13 | 7, ..), (12, ..)]);
            self.story(w, from, if alone { to - 1 } else { to }, shapes, 0);
            if i + 1 < n {
                w.section(&s);
            } else {
                last = s;
            }
            from = to;
        }
        Ok(last)
    }

    /// Writes the paragraphs from `from` to `to`. `kind` is 0 for the text,
    /// 1 for headers, 2 and 3 for notes and 4 for text boxes.
    fn story(&mut self, w: &mut Word, from: u32, to: u32, shapes: &[Shape], kind: u8) {
        if self.depth > 8 || to <= from {
            return;
        }
        self.depth += 1;
        let text = self.text(from, to);
        let mut tables = Tables::default();
        let mut fields: Vec<Field> = Vec::new();
        let mut i = 0;
        while i < text.len() {
            let e = text[i..].iter().position(|c| matches!(c.0, 13 | 7)).map_or(text.len(), |n| i + n);
            // The mark of a section ends its last paragraph.
            let e = if e == text.len() && kind == 0 && text[e - 1].0 == 12 { e - 1 } else { e };
            let (mark, at, piece) = text[e.min(text.len() - 1)];
            let (mut p, g) = self.para_at(at, piece);
            if mark == 7 {
                p.in_table = true;
            }
                let level = if p.in_table { p.level.clamp(1, 30) as usize } else { 0 };
            if p.row_end || p.inner_row {
                // A mark after the last cell of a row.
                while tables.level() > level {
                    tables.leave(w, level);
                }
                self.end_row(w, &mut tables, &g);
                i = e + 1;
                continue;
            }
            tables.enter(w, level);
            let style = self.char_style(p.style, 0);
            let (end_chars, _) = self.chars_at(at, piece, &style);
            if let Some((c, t, follow)) = self.label(&p, &CharInfo { special: false, ..end_chars.clone() }) {
                if !t.is_empty() {
                    let t = self.as_symbols(&c, t);
                    w.text(&c.c, &t);
                }
                match follow {
                    0 => w.text(&c.c, "\t"),
                    1 => w.text(&c.c, " "),
                    _ => {}
                }
            }
            self.runs(w, &text[i..e], from + i as u32, &style, &mut fields, shapes, kind);
            let mut para = p.p.clone();
            // In a table it is the table that has the place.
            para.frame = p.frame.clone().filter(|_| level == 0);
            w.para(&para, &end_chars.c);
            if mark == 7 || p.inner_cell {
                tables.cell(w);
            }
            i = e + 1;
        }
        tables.leave(w, 0);
        while fields.pop().is_some_and(|f| f.link) {
            w.end_link();
        }
        self.depth -= 1;
    }

    /// Characters of symbol fonts in the range that those have them in.
    fn as_symbols(&self, c: &CharInfo, t: String) -> String {
        if self.d.fonts.get(c.font).is_some_and(|f| f.charset == 2) {
            t.chars().map(|c| if (' '..='\u{FF}').contains(&c) { char::from_u32(0xF000 + c as u32).unwrap() } else { c }).collect()
        } else {
            t
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn runs(&mut self, w: &mut Word, text: &[(u16, usize, usize)], cp: u32, style: &CharInfo, fields: &mut Vec<Field>, shapes: &[Shape], kind: u8) {
        let mut i = 0;
        while i < text.len() {
            let (_, at, piece) = text[i];
            let (c, end) = self.chars_at(at, piece, style);
            let wide = self.d.pieces[piece].wide;
            let mut n = 1;
            while i + n < text.len() && text[i + n].2 == piece && text[i + n].1 < end {
                n += 1;
            }
            let run = &text[i..i + n];
            let mut chars: Vec<u16> = Vec::with_capacity(n);
            for (k, &(u, ..)) in run.iter().enumerate() {
                let here = cp + (i + k) as u32;
                if u >= 32 && u != 0x28 || u == 9 || u == 0x28 && c.symbol.is_none() {
                    if u >= 9 {
                        chars.push(u);
                        continue;
                    }
                }
                // What is not plain text; that before it goes first.
                self.put(w, &c, &std::mem::take(&mut chars), wide, fields);
                match u {
                    0x13 => fields.push(Field { code: String::new(), in_code: true, link: false, replaced: false, form: false }),
                    0x14 => self.field_result(w, &c, fields),
                    0x15 => {
                        if let Some(f) = fields.pop() {
                            if f.link {
                                w.end_link();
                            }
                            if f.form {
                                w.field_mark(&c.c, "end", "");
                            }
                            // Fields without a result.
                            if f.in_code && !hidden(fields) {
                                let name = f.code.split_whitespace().next().unwrap_or("").to_ascii_uppercase();
                                if matches!(name.as_str(), "PAGE" | "NUMPAGES" | "SECTIONPAGES") {
                                    w.field(&c.c, &f.code, "");
                                }
                            }
                        }
                    }
                    1 if c.data && !c.deleted && fields.split_last().is_some_and(|(f, outer)| f.in_code && !hidden(outer)) => {
                        if let Some(x) = c.picture.and_then(|at| self.form_data(at as usize)) {
                            w.field_mark(&c.c, "begin", &x);
                            fields.last_mut().unwrap().form = true;
                        }
                    }
                    _ if hidden(fields) || c.deleted => {}
                    0x0B => w.text(&c.c, "\n"),
                    0x0C => w.break_to("page"),
                    0x0E => w.break_to("column"),
                    0x1E | 0x1F => w.text(&c.c, if u == 0x1E { "\u{1E}" } else { "\u{1F}" }),
                    0x28 => {
                        if let Some((f, s)) = c.symbol {
                            let font = self.d.fonts.get(f as usize).map(|f| f.name.clone()).unwrap_or_default();
                            let s = char::from_u32(if s < 0x100 { 0xF000 + s as u32 } else { s as u32 }).unwrap_or('•');
                            w.text(&Chars { font, ..c.c.clone() }, &s.to_string());
                        }
                    }
                    0x01 if c.special || self.d.old => self.picture(w, &c),
                    0x02 if c.special || self.d.old => self.note(w, &c, here, shapes, kind),
                    0x08 if c.special => self.shape(w, here, shapes, kind),
                    _ => {}
                }
            }
            self.put(w, &c, &chars, wide, fields);
            i += n;
        }
    }

    /// Writes plain text, or adds it to the code of a field.
    fn put(&mut self, w: &mut Word, c: &CharInfo, chars: &[u16], wide: bool, fields: &mut [Field]) {
        if chars.is_empty() {
            return;
        }
        let t = if wide && !self.d.old {
            String::from_utf16_lossy(chars)
        } else if wide {
            // East Asian versions of old: two bytes of a code page.
            let east = |c: u8| matches!(c, 128..=136);
            let own = self.d.fonts.get(c.font).map_or(0, |f| f.charset);
            // By the font, else by any font for such text.
            let charset = if east(own) { Some(own) } else { self.d.fonts.iter().map(|f| f.charset).find(|c| east(*c)) };
            let page = charset.map_or(self.d.page, crate::util::codepage::of_charset);
            let mut t = String::new();
            for part in chars.chunk_by(|a, b| (*a < 256) == (*b < 256)) {
                if part[0] < 256 {
                    t.push_str(&crate::util::codepage::decode(1252, &part.iter().map(|c| *c as u8).collect::<Vec<_>>()));
                } else {
                    t.push_str(&crate::util::codepage::decode(page, &part.iter().flat_map(|c| c.to_be_bytes()).collect::<Vec<_>>()));
                }
            }
            t
        } else {
            let b: Vec<u8> = chars.iter().map(|c| *c as u8).collect();
            let charset = self.d.fonts.get(c.font).map_or(0, |f| f.charset);
            if charset == 2 {
                b.iter().map(|b| *b as char).collect()
            } else {
                let page = if self.d.page != 0 && charset <= 1 { self.d.page } else if self.d.page != 0 { crate::util::codepage::of_charset(charset) } else { 1252 };
                crate::util::codepage::decode(page, &b)
            }
        };
        if let Some(f) = fields.last_mut().filter(|f| f.in_code) {
            f.code.push_str(&t);
            return;
        }
        if !hidden(fields) {
            let t = self.as_symbols(c, t);
            w.text(&c.c, &t);
        }
    }

    /// From a field's code to its result.
    fn field_result(&mut self, w: &mut Word, c: &CharInfo, fields: &mut [Field]) {
        let outer = hidden(&fields[..fields.len().saturating_sub(1)]);
        let Some(f) = fields.last_mut() else { return };
        f.in_code = false;
        if outer {
            return;
        }
        if f.form {
            return w.field_mark(&c.c, "separate", "");
        }
        let name = f.code.split_whitespace().next().unwrap_or("").to_ascii_uppercase();
        if matches!(name.as_str(), "PAGE" | "NUMPAGES" | "SECTIONPAGES") {
            w.field(&c.c, &f.code, "");
            f.replaced = true;
        } else if let Some(to) = super::docx::link_in(&f.code) {
            w.link(&to);
            f.link = true;
        }
    }

    /// What a form's field is: a text, a box to tick or a list.
    fn form_data(&self, at: usize) -> Option<String> {
        let h = self.d.data.get(at..)?;
        form_field(h.get(u16_at(h, 4) as usize..)?)
    }

    fn note(&mut self, w: &mut Word, c: &CharInfo, cp: u32, shapes: &[Shape], kind: u8) {
        let plain = Chars { vert: 0, rise: 0.0, ..c.c.clone() };
        if kind == 2 || kind == 3 {
            return w.note_mark(&plain, kind == 3);
        }
        if kind != 0 {
            return;
        }
        let d = &self.d.counts;
        for (refs, texts, base, end) in [(2, 3, d[0], false), (46, 47, d[0] + d[1] + d[2] + d[3] + d[4], true)] {
            let Some(i) = self.d.plc(refs, 2).0.iter().position(|p| *p == cp) else { continue };
            let cps = self.d.plc(texts, 0).0;
            let (Some(&a), Some(&b)) = (cps.get(i), cps.get(i + 1)) else { continue };
            if b <= a {
                continue;
            }
            w.open();
            self.story(w, base + a, base + b, shapes, if end { 3 } else { 2 });
            let t = w.close();
            return w.note(&plain, &t, end);
        }
    }

    /// A picture in the line.
    fn picture(&mut self, w: &mut Word, c: &CharInfo) {
        let Some(at) = c.picture.filter(|_| !c.data) else { return };
        let d = if self.d.old { &self.d.main } else { &self.d.data };
        let Some(h) = d.get(at as usize..) else { return };
        let (len, head) = (u32_at(h, 0) as usize, u16_at(h, 4) as usize);
        if head < 0x3A || len <= head || h.len() < head {
            return;
        }
        let kind = u16_at(h, 6);
        let crop = [0x24, 0x26, 0x28, 0x2A].map(|p| i16_at(h, p) as f32 * TW);
        let (gw, gh) = (u16_at(h, 0x1C) as f32 * TW, u16_at(h, 0x1E) as f32 * TW);
        let (sx, sy) = (u16_at(h, 0x20) as f32 / 1000.0, u16_at(h, 0x22) as f32 / 1000.0);
        let body = &h[head..len.min(h.len())];
        let (fw, fh) = ((gw - crop[0] - crop[2]) * sx, (gh - crop[1] - crop[3]) * sy);
        let cut = [crop[0] / gw.max(1.0), crop[1] / gh.max(1.0), crop[2] / gw.max(1.0), crop[3] / gh.max(1.0)];
        let mut file = None;
        let mut turn = 0.0;
        let mut cut = cut;
        if kind == 0x64 || kind == 0x66 {
            let skip = if kind == 0x66 { 1 + body.first().map_or(0, |n| *n as usize) } else { 0 };
            let mut shape = None;
            for r in escher::records(body.get(skip..).unwrap_or(&[])) {
                match r.kind {
                    0xF004 => shape = Some(escher::shape(&r)),
                    0xF007 => file = r.body.get(36 + r.body.get(33).map_or(0, |n| *n as usize)..).and_then(|b| escher::records(b).next()).and_then(|b| escher::blip(&b)).or(file),
                    _ => file = escher::blip(&r).or(file),
                }
            }
            if let Some(s) = shape {
                turn = s.turn();
                if s.crop() != [0.0; 4] {
                    cut = s.crop();
                }
                if file.is_none() && s.kind != 75 {
                    // A drawing of its own, such as text art.
                    let drawing = escher::word_drawing(&s, [0.0, 0.0, fw, fh], w, &[], &mut |_, _| None);
                    return w.inline(fw, fh, &drawing);
                }
            }
        } else if kind == 8 || kind == 0x63 {
            file = Some(escher::placeable(body.to_vec(), gw, gh));
        } else if kind == 7 {
            file = escher::dib(body);
        }
        if let Some(f) = file {
            let id = w.media(f);
            let cut = cut.map(|c| c.clamp(-1.0, 0.95));
            w.inline(fw.max(0.5), fh.max(0.5), &Word::picture(id, fw, fh, cut, turn));
        }
    }

    /// A shape that floats, anchored at a character.
    fn shape(&mut self, w: &mut Word, cp: u32, shapes: &[Shape], kind: u8) {
        let head = kind == 1;
        let d = &self.d.counts;
        let local = if head { cp.wrapping_sub(d[0] + d[1]) } else { cp };
        let Some(&(_, id, b, flags)) = self.anchors[head as usize].iter().find(|a| a.0 == local) else { return };
        let Some(s) = find_shape(shapes, id).filter(|s| !s.hidden()) else { return };
        let place = if head { 58 } else { 56 };
        let base = d[0] + d[1] + d[2] + d[3] + d[4] + d[5] + if head { d[6] } else { 0 };
        let mut f = Float { wrap: "None", dist: [0.0; 4], ..Float::default() };
        f.across = (["margin", "page", "column", "column"][(flags >> 1 & 3) as usize], Spot::At(b[0]));
        f.down = (["margin", "page", "paragraph", "paragraph"][(flags >> 3 & 3) as usize], Spot::At(b[1]));
        // How text goes around it.
        f.wrap = match flags >> 5 & 15 { 1 => "TopAndBottom", 0 | 2 | 4 | 5 => "Square", _ => "None" };
        f.behind = flags & 0x4000 != 0 && f.wrap == "None";
        for (p, r, axis) in [(0x38F, 0x390, 0), (0x391, 0x392, 1)] {
            let names = if axis == 0 { ["", "left", "center", "right", "inside", "outside"] } else { ["", "top", "center", "bottom", "top", "bottom"] };
            let t = if axis == 0 { &mut f.across } else { &mut f.down };
            if let Some(n) = s.props.get(p).filter(|n| (1..=5).contains(n)) {
                t.1 = Spot::Align(names[n as usize]);
                if let Some(r) = s.props.get(r) {
                    t.0 = if axis == 0 { ["margin", "page", "column", "character"] } else { ["margin", "page", "paragraph", "line"] }[r.min(3) as usize];
                }
            }
        }
        f.dist = [(0x385, 0), (0x386, 114_300), (0x387, 0), (0x384, 114_300)].map(|(p, d)| s.props.int(p).unwrap_or(d) as f32 / 12700.0);
        f.z = 1 + shapes.iter().position(|x| x.id == id).unwrap_or(0) as u32;
        let (bw, bh) = ((b[2] - b[0]).max(0.01), (b[3] - b[1]).max(0.01));
        let pics = std::mem::take(&mut self.pictures);
        let cps = self.d.plc(place, 22).0;
        let drawing = escher::word_drawing(s, [0.0, 0.0, bw, bh], w, &pics, &mut |w, s| {
            if let Some((t, font, size, bold, italic)) = escher::art_text(s) {
                w.open();
                let color = s.props.get(0x181).map(|v| [v as u8, (v >> 8) as u8, (v >> 16) as u8]);
                w.text(&Chars { font, size, bold, italic, color, ..Chars::default() }, &t);
                w.para(&Para { align: "center", ..Para::default() }, &Chars::default());
                return Some(w.close());
            }
            let n = (u32_at(s.text?, 0) >> 16) as usize;
            let (a, b) = (*cps.get(n.checked_sub(1)?)?, *cps.get(n)?);
            w.open();
            self.story(w, base + a, base + b, shapes, 4);
            Some(w.close())
        });
        self.pictures = pics;
        w.float(bw, bh, &f, &drawing);
    }
}

fn find_shape<'a, 'b>(shapes: &'a [Shape<'b>], id: u32) -> Option<&'a Shape<'b>> {
    shapes.iter().find_map(|s| if s.id == id { Some(s) } else { s.group.as_ref().and_then(|g| find_shape(&g.1, id)) })
}

/// Whether text is part of a field's code, or of a result shown otherwise.
/// The data of a form's field as the newer format has it.
fn form_field(d: &[u8]) -> Option<String> {
    if d.len() < 12 || u32_at(d, 0) != u32::MAX {
        return None;
    }
    let bits = u16_at(d, 4);
    let mut p = 10;
    // Texts have a zero at their end, those of lists have none.
    let text = |p: &mut usize, end: usize| {
        let n = u16_at(d, *p) as usize;
        let t: Vec<u16> = d.get(*p + 2..).unwrap_or(&[]).chunks_exact(2).take(n).map(|b| u16_at(b, 0)).collect();
        *p += 2 + 2 * n + end;
        let mut out = String::new();
        super::word::escape(&mut out, &String::from_utf16_lossy(&t));
        out
    };
    let mut x = format!("<ffData><name val=\"{}\"/>", text(&mut p, 2));
    if bits & 3 == 0 {
        let _ = write!(x, "<textInput><maxLength val=\"{}\"/></textInput></ffData>", u16_at(d, 6));
        return Some(x);
    }
    let usual = u16_at(d, p);
    p += 2;
    // 25 is for none chosen yet.
    let value = Some(bits >> 2 & 31).filter(|v| *v != 25).unwrap_or(usual);
    if bits & 3 == 1 {
        let _ = write!(x, "<checkBox><checked val=\"{}\"/></checkBox></ffData>", (value != 0) as u8);
        return Some(x);
    }
    // Format, help, status and two macros.
    for _ in 0..5 {
        text(&mut p, 2);
    }
    let _ = write!(x, "<ddList><result val=\"{value}\"/>");
    let count = u16_at(d, p + 2).min(64);
    p += 6;
    for _ in 0..count {
        let _ = write!(x, "<listEntry val=\"{}\"/>", text(&mut p, 0));
    }
    Some(x + "</ddList></ffData>")
}

fn hidden(fields: &[Field]) -> bool {
    fields.iter().any(|f| f.in_code || f.replaced)
}

fn tabs(list: &mut Vec<TabStop>, v: &[u8], close: bool) {
    let mut p = 1;
    let del = v.get(p).map_or(0, |n| *n as usize);
    p += 1;
    for i in 0..del {
        let at = i16_at(v, p + 2 * i) as f32 * TW;
        list.retain(|t| (t.at - at).abs() > 1.3);
    }
    p += del * if close { 4 } else { 2 };
    let add = v.get(p).map_or(0, |n| *n as usize);
    p += 1;
    for i in 0..add {
        let Some(&k) = v.get(p + 2 * add + i) else { break };
        let at = i16_at(v, p + 2 * i) as f32 * TW;
        list.retain(|t| (t.at - at).abs() > 0.05);
        list.push(TabStop { at, align: ["left", "center", "right", "decimal", "bar", "left", "left", "left"][(k & 7) as usize], leader: ["", "dot", "hyphen", "underscore", "underscore", "middleDot", "", ""][(k >> 3 & 7) as usize] });
    }
    list.sort_by(|a, b| a.at.total_cmp(&b.at));
}

/// Which headers a section has before Word 97, a number of our own.
pub const HEADERS: u16 = 0x30FF;

fn section(g: &[u8]) -> Section {
    let mut s = Section { margin: [72.0, 90.0, 72.0, 90.0], ..Section::default() };
    let (mut count, mut gap, mut even) = (1usize, 36.0, true);
    let mut own: Vec<(f32, f32)> = Vec::new();
    let mut gutter = 0.0;
    let (mut restart, mut start) = (false, 0);
    for (op, v) in sprms(g) {
        let tw = || i16_at(v, 0) as f32 * TW;
        let utw = || u16_at(v, 0) as f32 * TW;
        match op {
            0x3009 => s.start = ["continuous", "nextColumn", "nextPage", "evenPage", "oddPage"][v[0].min(4) as usize],
            0x300A => s.title = v[0] != 0,
            0x300E => s.number_format = number_format(v[0]),
            0x3011 => restart = v[0] != 0,
            0x501C => start = u16_at(v, 0) as i32,
            0x7044 => start = i32_at(v, 0),
            0xB01F => s.width = utw(),
            0xB020 => s.height = utw(),
            0xB021 => s.margin[3] = utw(),
            0xB022 => s.margin[1] = utw(),
            0x9023 => s.margin[0] = tw(),
            0x9024 => s.margin[2] = tw(),
            0xB025 => gutter = utw(),
            0xB017 => s.header = utw(),
            0xB018 => s.footer = utw(),
            0x500B => count = (u16_at(v, 0) as usize + 1).min(45),
            0x900C => gap = tw(),
            0x3005 => even = v[0] != 0,
            0xF203 | 0xF204 => {
                let i = (v[0] as usize).min(44);
                if own.len() <= i {
                    own.resize(i + 1, (72.0, 0.0));
                }
                let w = u16_at(v, 1) as f32 * TW;
                *(if op == 0xF203 { &mut own[i].0 } else { &mut own[i].1 }) = w;
            }
            0x3019 => s.col_line = v[0] != 0,
            0x301A => s.valign = ["top", "center", "both", "bottom"][v[0].min(3) as usize],
            _ => {}
        }
    }
    s.margin[3] += gutter;
    s.first_number = restart.then_some(start);
    if count > 1 {
        s.columns = if !even && own.len() >= count {
            own.truncate(count);
            own
        } else {
            let w = (s.width - s.margin[1] - s.margin[3] - gap * (count - 1) as f32) / count as f32;
            vec![(w.max(5.0), gap); count]
        };
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fields_of_forms() {
        let t = |s: &str, end: &str| -> Vec<u8> {
            (s.encode_utf16().count() as u16).to_le_bytes().into_iter().chain((s.to_string() + end).encode_utf16().flat_map(u16::to_le_bytes)).collect()
        };
        let field = |bits: u16, usual: &[u8], rest: &[u8]| [&[255; 4][..], &bits.to_le_bytes(), &[12, 0, 20, 0], &t("A<", "\0"), usual, rest].concat();
        assert_eq!(form_field(&field(1 | 1 << 2, &[0, 0], &[])).unwrap(), "<ffData><name val=\"A&lt;\"/><checkBox><checked val=\"1\"/></checkBox></ffData>");
        assert!(form_field(&field(1 | 25 << 2, &[0, 0], &[])).unwrap().contains("val=\"0\""));
        assert!(form_field(&field(0, &t("x", "\0"), &[])).unwrap().contains("<maxLength val=\"12\"/>"));
        let list = [t("", "\0").repeat(5), vec![255, 255, 2, 0, 0, 0], t("Red", ""), t("Blue", "")].concat();
        assert!(form_field(&field(2 | 25 << 2, &[1, 0], &list)).unwrap().ends_with("<ddList><result val=\"1\"/><listEntry val=\"Red\"/><listEntry val=\"Blue\"/></ddList></ffData>"));
        // Whatever the bytes are, it ends.
        assert!(form_field(&[255; 40]).is_some());
    }
}
