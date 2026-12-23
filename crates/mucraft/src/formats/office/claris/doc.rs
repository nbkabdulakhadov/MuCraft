//! Texts, drawings, presentations and pictures of ClarisWorks and
//! AppleWorks 1 to 6: zones that refer to each other by numbers. A text has
//! its paragraphs, runs and embedded zones; a group has shapes and frames of
//! other zones; a table has borders and cells.

use super::super::legacy::mac_font;
use super::super::package::Package;
use super::super::word::{emu, hex, Chars, Float, LineHeight, Para, Section, Spot, TabStop, Word};
use super::{text, u16_at, u32_at, Entries, Styles, MAC};
use crate::error::{Error, Result};
use crate::util::codepage;
use std::collections::BTreeMap;
use std::fmt::Write;

/// The patterns of 8 by 8 dots from the third on; the first is none, the
/// second is filled.
const PATTERNS: [u64; 61] = [
    0x7FFFFFFFF7FFFFFF, 0x7FFFF7FF7FFFF7FF, 0xFFEEFFBBFFEEFFBB, 0x77DD77DD77DD77DD, 0xAA55AA55AA55AA55, 0x8822882288228822,
    0xAA00AA00AA00AA00, 0xAA004400AA001100, 0x8800AA008800AA00, 0x8800220088002200, 0x8000080080000800, 0x8800000088000000,
    0x8000000008000000, 0x0000000000000001, 0xEEDDBB77EEDDBB77, 0x3366CC993366CC99, 0x1122448811224488, 0x83070E1C3870E0C1,
    0x03060C183060C081, 0x0102040810204080, 0xFFFF000000000000, 0xFF00000000000000, 0x77BBDDEE77BBDDEE, 0x99CC663399CC6633,
    0x8844221188442211, 0xE070381C0E0783C1, 0xC06030180C060381, 0x8040201008040201, 0xC0C0C0C0C0C0C0C0, 0x8080808080808080,
    0xFFAAFFAAFFAAFFAA, 0xE4E4E4E4E4E4E4E4, 0xFFFFFF0000FF0000, 0xAAAAAAAAAAAAAAAA, 0xFF00FF00FF00FF00, 0xFF000000FF000000,
    0x8888888888888888, 0xFF80808080808080, 0x4ECFFCE4273FF372, 0x600636B181181B63, 0x2004400210800801, 0x9060060990600609,
    0x881422418800AA00, 0x2050888888880502, 0xAA00800088008000, 0x2040800008040200, 0xF0F0F0F00F0F0F0F, 0x0077777700777777,
    0xFF888888FF888888, 0xAA44AA11AA44AA11, 0x8244281028448201, 0x8080413E080814E3, 0x8142241810204080, 0x40A00000040A0000,
    0x77898F8F7798F8F8, 0xF1F86CC68F1F3663, 0xBF00BFBFB0B0B0B0, 0xFF808080FF080808, 0x102054AAFF020408, 0x0008142A552A1408,
    0x55A04040550A0404,
];
/// What the usual textures look like from afar.
const TEXTURES: [u32; 20] = [
    0xE4E3D3, 0x40468A, 0xD9D9D9, 0xEDE09A, 0xA50ACF, 0xD3CFBD, 0xB0852E, 0x3E3E3E, 0xE8CACA, 0x9FAFB3,
    0x737ECE, 0xC77539, 0xC15C4A, 0xC1A365, 0x4B5C6A, 0xD8C1D5, 0xE0DFDB, 0x444A93, 0xDAD4CD, 0x0C0C21,
];
/// The usual gradients: `l` along a line, `m` to its middle and back, `r`
/// round and `s` square ones from a point; an angle, clockwise from the
/// left, or the point in percent; the first colour (that at the edge, or in
/// the middle of `m`), and the last.
const GRADIENTS: [(char, i32, i32, u32, u32); 32] = [
    ('l', 0, 0, 0, 0xFFFFFF),
    ('l', 180, 0, 0, 0xFFFFFF),
    ('m', 90, 0, 0, 0xFFFFFF),
    ('l', 45, 0, 0, 0xFFFFFF),
    ('l', 135, 0, 0, 0xFFFFFF),
    ('s', 80, 79, 0, 0xFFFFFF),
    ('s', 20, 81, 0, 0xFFFFFF),
    ('s', 50, 50, 0, 0xFFFFFF),
    ('l', 270, 0, 0, 0xFFFFFF),
    ('l', 90, 0, 0, 0xFFFFFF),
    ('m', 0, 0, 0, 0xFFFFFF),
    ('l', 315, 0, 0, 0xFFFFFF),
    ('l', 225, 0, 0, 0xFFFFFF),
    ('s', 77, 22, 0, 0xFFFFFF),
    ('s', 22, 22, 0, 0xFFFFFF),
    ('r', 50, 51, 0, 0xFFFFFF),
    ('s', 18, 82, 0xAA0000, 0xCC3300),
    ('l', 0, 0, 0xDD0000, 0xFF33CC),
    ('l', 248, 0, 0x0000DD, 0xFF3333),
    ('r', 71, 77, 0x9900CC, 0x0000DD),
    ('l', 90, 0, 0, 0x00CCCC),
    ('l', 90, 0, 0xDDDDDD, 0x0000AA),
    ('l', 270, 0, 0xFFFFFF, 0x9999FF),
    ('s', 51, 51, 0x99FFFF, 0x66FFFF),
    ('l', 270, 0, 0, 0xFFCC00),
    ('l', 45, 0, 0xFFCC00, 0xFFFF00),
    ('l', 315, 0, 0, 0xFF0099),
    ('l', 180, 0, 0x0000DD, 0),
    ('l', 270, 0, 0x9933FF, 0x66FFFF),
    ('l', 90, 0, 0xFFFFCC, 0xFF6633),
    ('s', 94, 6, 0xFF6600, 0xFFFF00),
    ('s', 53, 99, 0xFFFF66, 0xFFCC00),
];

/// The palette: sixteen colours, the others of the cube of six by six by
/// six, and shades of red, green, blue and gray.
pub fn color(n: u8) -> [u8; 3] {
    const FIRST: [u32; 16] = [0xFFFFFF, 0, 0x777777, 0x555555, 0xFFFF00, 0xFF6600, 0xDD0000, 0xFF0099, 0x660099, 0x0000DD, 0x0099FF, 0x00EE00, 0x006600, 0x663300, 0x996633, 0xBBBBBB];
    let split = |v: u32| [(v >> 16) as u8, (v >> 8) as u8, v as u8];
    let n = n as usize;
    if n < 16 {
        return split(FIRST[n]);
    }
    let cube = (0..216u32).map(|i| [i / 36, i / 6 % 6, i % 6].map(|v| 255 - 51 * v as u8)).filter(|c| !FIRST.iter().any(|f| split(*f) == *c));
    let shades = |of: &'static [u8], on: [bool; 3]| of.iter().map(move |v| on.map(|o| if o { v * 17 } else { 0 }));
    let long: &[u8] = &[13, 11, 10, 8, 7, 5, 4, 2, 1];
    let blue: &[u8] = &[14, 11, 10, 8, 7, 5, 4, 2, 1];
    cube.chain(shades(long, [true, false, false])).chain(shades(long, [false, true, false])).chain(shades(blue, [false, false, true])).chain(shades(&[14, 13, 10, 8, 4, 2, 1], [true; 3])).nth(n - 16).unwrap_or([0; 3])
}

/// The height of lines on the Macintosh, as a share of the size.
fn height(font: &str) -> f32 {
    match font {
        "Helvetica" | "Times" | "Courier" | "Symbol" => 1.0,
        "Geneva" | "New York" | "Chicago" | "Monaco" | "Charcoal" => 1.3,
        _ => 1.15,
    }
}

/// A colour with as much white in it as a pattern has.
fn faded(c: [u8; 3], pattern: usize) -> [u8; 3] {
    let on = pattern.checked_sub(3).and_then(|i| PATTERNS.get(i)).map_or(64, |p| p.count_ones());
    c.map(|v| 255 - ((255 - v as u32) * on / 64) as u8)
}

/// A shape or a frame in a group.
#[derive(Clone, Copy)]
struct Item<'a> {
    /// 1 a frame, 2 a line, 3 a rectangle, 4 with round corners, 5 an oval,
    /// 6 an arc, 7 a polygon, 8 a picture.
    kind: u8,
    flags: usize,
    /// Left, top, right, bottom.
    at: [f32; 4],
    line: (f32, u8, usize),
    fill: (u8, usize),
    zone: usize,
    /// For arcs: where it starts, clockwise from the top, and how far it
    /// goes.
    arc: (f32, f32),
    turn: f32,
    /// The points of a polygon, or a picture.
    data: &'a [u8],
}

/// A text: its paragraphs, runs and embedded zones, each with the size of an
/// entry.
#[derive(Clone)]
struct Story<'a> {
    paras: (&'a [u8], usize),
    runs: (&'a [u8], usize),
    embedded: (&'a [u8], usize),
    text: Vec<u8>,
    section: &'a [u8],
}

#[derive(Clone)]
struct Table<'a> {
    borders: &'a [u8],
    cells: &'a [u8],
}

enum Zone<'a> {
    Group { items: Vec<Item<'a>>, head: &'a [u8] },
    Story(Story<'a>),
    Table(Table<'a>),
    Picture(Option<(Vec<u8>, f32, f32)>),
    /// The groups that are slides.
    Slides(Vec<usize>),
}

fn fixed(d: &[u8], p: usize) -> f32 {
    u32_at(d, p) as u32 as i32 as f32 / 256.0
}

/// A list with its length before it.
fn list<'a>(d: &'a [u8], p: &mut usize) -> &'a [u8] {
    let n = u32_at(d, *p);
    let b = d.get(*p + 4..(*p + 4).saturating_add(n)).unwrap_or(&[]);
    *p = p.saturating_add(4).saturating_add(n).min(d.len());
    b
}

/// The zones of a file by their numbers, and the number of the first.
fn zones<'a>(d: &'a [u8], v: u8) -> (BTreeMap<usize, Zone<'a>>, usize) {
    let sets: Vec<usize> = d.windows(4).enumerate().filter(|w| w.1 == b"DSET").map(|w| w.0).filter(|p| (24..=1 << 24).contains(&u32_at(d, p + 4)) && p + 8 + u32_at(d, p + 4) <= d.len()).collect();
    let mut all = BTreeMap::new();
    let mut first = 0;
    for (i, &p) in sets.iter().enumerate() {
        let n = u32_at(d, p + 4);
        let z = &d[p + 8..p + 8 + n];
        // What follows it belongs to it.
        let more = &d[p + 8 + n..sets.get(i + 1).copied().unwrap_or(d.len()).max(p + 8 + n)];
        let id = u16_at(z, 14);
        let zone = match z[12] {
            0 => group(z, more, v),
            1 => story(z, more),
            4 => Zone::Picture(paint(z, more)),
            5 => Zone::Slides(slides(more)),
            6 => {
                let mut p = 0;
                let part = |b: &'a [u8], size: usize| if u16_at(b, 6) == size { b.get(12..).unwrap_or(&[]) } else { &[][..] };
                let borders = part(list(more, &mut p), 18);
                Zone::Table(Table { borders, cells: part(list(more, &mut p), 32) })
            }
            _ => continue,
        };
        if first == 0 {
            first = id;
        }
        all.entry(id).or_insert(zone);
    }
    (all, first)
}

fn group<'a>(z: &'a [u8], more: &'a [u8], v: u8) -> Zone<'a> {
    let (count, size, head) = (u16_at(z, 0), u16_at(z, 6), u16_at(z, 8));
    // Points and pictures, in the order of the shapes.
    let (mut points, mut pictures) = (Vec::new(), Vec::new());
    let mut p = 0;
    while p + 4 <= more.len() {
        let n = u32_at(more, p);
        if n > more.len() - p - 4 {
            break;
        }
        let b = list(more, &mut p);
        if n > 12 && u16_at(b, 2) == 0xFFFF && u16_at(b, 6) == 26 {
            points.push(&b[12..]);
        } else if super::super::vector::is_picture(b) || b.starts_with(b"%!PS") {
            pictures.push(b);
        }
    }
    let (mut points, mut pictures) = (points.into_iter(), pictures.into_iter());
    let mut items = Vec::new();
    for e in z.get(12 + head..).unwrap_or(&[]).chunks_exact(size.max(1)).take(count).filter(|e| e.len() >= 36) {
        // Version 1 has two kinds more, and patterns of a byte.
        let kind = match (v, e[0]) {
            (1, k @ 4..=9) => k - 2,
            (1, 11) => 8,
            (1, 1) => 1,
            (1, _) => 0,
            (_, k) => k,
        };
        let one = v == 1;
        let pattern = |i: usize| if one { e[24 + i] as usize } else { u16_at(e, 24 + 2 * i) };
        let b = [8, 4, 16, 12].map(|p| fixed(e, p));
        items.push(Item {
            kind,
            flags: u16_at(e, 2) | (e[1] as usize) << 16,
            at: [b[0].min(b[2]), b[1].min(b[3]), b[0].max(b[2]), b[1].max(b[3])].map(|v| v.clamp(-20_000.0, 20_000.0)),
            line: (e[20] as f32, e[22], pattern(0)),
            fill: (e[23], pattern(1)),
            zone: u32_at(e, if one { 28 } else { 30 }),
            arc: (u16_at(e, if one { 28 } else { 30 }) as f32, u16_at(e, if one { 30 } else { 32 }) as f32),
            turn: if v >= 6 { u16_at(e, 44) as f32 % 360.0 } else { 0.0 },
            data: match kind {
                7 => points.next().unwrap_or(&[]),
                8 => pictures.next().unwrap_or(&[]),
                _ => &[],
            },
        });
    }
    Zone::Group { items, head: z.get(12..12 + head).unwrap_or(&[]) }
}

fn story<'a>(z: &'a [u8], more: &'a [u8]) -> Zone<'a> {
    let h = &z[12..];
    let mut p = 0;
    let mut part = |count: usize| {
        let b = list(more, &mut p);
        (b, b.len() / count.max(1))
    };
    let (paras, runs, embedded) = (part(u16_at(h, 14)), part(u16_at(h, 16)), part(u16_at(h, 18)));
    part(1);
    // Its characters are in pieces; the last has a zero at its end.
    let mut text = Vec::new();
    let n = u32_at(h, 8);
    while text.len() < n && p + 4 <= more.len() {
        let b = list(more, &mut p);
        if b.is_empty() {
            break;
        }
        text.extend(b);
    }
    text.truncate(n);
    let b = list(more, &mut p);
    Zone::Story(Story { paras, runs, embedded, text, section: if u16_at(b, 6) == 0x4E { b.get(12..).unwrap_or(&[]) } else { &[] } })
}

/// The slides of a presentation: lists of zones with their names, of which
/// the second is that of the slides.
fn slides(d: &[u8]) -> Vec<usize> {
    let mut p = 0;
    let mut lists = [Vec::new(), Vec::new()];
    for l in &mut lists {
        let n = u32_at(d, p);
        p += 4;
        for _ in 0..n.min(10_000) {
            if p + 16 > d.len() {
                return Vec::new();
            }
            l.push(u32_at(d, p));
            p = p.saturating_add(16).saturating_add(u32_at(d, p + 8));
        }
    }
    std::mem::take(&mut lists[1])
}

/// A picture of dots as a PNG file, with its size.
fn paint(z: &[u8], more: &[u8]) -> Option<(Vec<u8>, f32, f32)> {
    let h = z.get(12..)?;
    let (depth, w, high) = (u16_at(h, 12), u16_at(h, 68) + 2, u16_at(h, 70) + 2);
    let mut p = 0;
    let mut palette = Vec::new();
    if depth <= 8 {
        palette = list(more, &mut p).get(8..)?.chunks_exact(8).map(|c| [c[2], c[4], c[6]]).collect();
    }
    let b = list(more, &mut p);
    let row = b.len() / high;
    if !matches!(depth, 1 | 2 | 4 | 8 | 16 | 32) || w > 20_000 || high > 20_000 || row * 8 < w * depth {
        return None;
    }
    let mut px = Vec::with_capacity(w * high * 3);
    for r in b.chunks_exact(row).take(high) {
        for x in 0..w {
            px.extend(match depth {
                16 => {
                    let v = u16_at(r, 2 * x);
                    [v >> 10, v >> 5, v].map(|v| ((v & 31) * 255 / 31) as u8)
                }
                32 => [r[4 * x + 1], r[4 * x + 2], r[4 * x + 3]],
                _ => {
                    let v = r[x * depth / 8] >> (8 - depth - x * depth % 8) & (0xFF >> (8 - depth)) as u8;
                    palette.get(v as usize).copied().unwrap_or([0; 3])
                }
            });
        }
    }
    Some((crate::codec::png::encode_png(w as u32, high as u32, 3, &px, 6), w as f32, high as f32))
}

/// A shape as it is drawn: its box and its markup.
struct Drawn {
    at: [f32; 4],
    xml: String,
}

struct Reader<'a> {
    v: u8,
    zones: BTreeMap<usize, Zone<'a>>,
    styles: Styles<'a>,
    /// Those of versions 1 to 3.
    rulers: Option<Entries<'a>>,
    fonts: Vec<(usize, String)>,
    w: Word,
    /// Zones that are being drawn.
    open: Vec<usize>,
    /// Shapes so far.
    count: usize,
    /// How high the lines of the open paragraph are, and whether there is
    /// more than text in it.
    high: f32,
    tall: bool,
}

impl<'a> Reader<'a> {
    fn chars(&self, r: &[u8]) -> Chars {
        let n = u16_at(r, 0);
        let font = if self.v >= 4 { self.fonts.get(n) } else { self.fonts.iter().find(|f| f.0 == n) };
        let (style, size) = (u16_at(r, 2), r.get(4).copied().unwrap_or(12).clamp(2, 255) as f32);
        let double = self.v >= 5 && u16_at(r, 8) == 2;
        Chars {
            font: font.map_or_else(|| mac_font(n).0.into(), |f| f.1.clone()),
            size,
            bold: style & 1 != 0,
            italic: style & 2 != 0,
            underline: if double { "double" } else if style & 4 != 0 || self.v >= 5 && u16_at(r, 8) == 1 { "single" } else { "" },
            strike: style & 0x80 != 0,
            // Raised and lowered letters, as large as the others or not.
            rise: if style & 0x100 != 0 { size * 0.33 } else if style & 0x200 != 0 { size * -0.25 } else { 0.0 },
            vert: if style & 0x400 != 0 { 1 } else if style & 0x800 != 0 { -1 } else { 0 },
            color: r.get(5).filter(|c| **c != 1).map(|c| color(*c)),
            ..Chars::default()
        }
    }

    fn para(&self, n: usize) -> Para {
        let old = self.v < 4;
        let r = if old { self.rulers.as_ref().map(|r| r.get(n)).and_then(|r| r.get(2..)) } else { self.styles.ruler(n).and_then(|r| r.get(14..)) }.unwrap_or(&[]);
        let mut p = Para { widow: false, ..Para::default() };
        if r.len() < 16 {
            return p;
        }
        let look = u16_at(r, 0);
        let at = |i: usize| u16_at(r, i) as u16 as i16 as f32;
        p.align = ["left", "center", "right", "both"][look >> if old { 14 } else { 13 } & 3];
        let line = if self.v == 1 { (look & 0xFF) << 3 } else { look & 0x1FFF };
        p.line = match (line & 7, line >> 3) {
            (0, n @ 1..=20) => LineHeight::Times(1.0 + n as f32 / 2.0),
            (2.., n @ 1..=500) => LineHeight::Exactly(n as f32),
            _ => LineHeight::Times(1.0),
        };
        (p.first, p.left, p.right) = (at(2), at(4), (at(6) - 28.0).max(0.0));
        // Version 1 has no space between paragraphs.
        let tabs = if self.v == 1 { 10 } else { 14 };
        if self.v > 1 {
            (p.before, p.after) = (at(8).clamp(0.0, 500.0), at(10).clamp(0.0, 500.0));
        }
        for t in r[tabs..].chunks_exact(4).take(r[tabs - 1] as usize) {
            let look = u16_at(t, 2);
            let align = ["left", "center", "right", "decimal"][look >> if old { 14 } else { 13 } & 3];
            p.tabs.push(TabStop { at: u16_at(t, 0) as f32, align, leader: ["", "dot", "underscore", "dot"][look >> 8 & 3] });
        }
        p
    }

    /// Writes the paragraphs of a text. What is drawn on pages (`floats`,
    /// with their pages) goes to a paragraph on each.
    fn story(&mut self, s: &Story<'a>, mut floats: Vec<(usize, String)>) {
        let outer = (std::mem::take(&mut self.high), std::mem::take(&mut self.tall));
        floats.sort_by_key(|f| f.0);
        let pages = floats.last().map_or(1, |f| f.0 + 1);
        let entry = |l: (&'a [u8], usize), i: usize| l.0.get(i * l.1..(i + 1) * l.1).filter(|e| e.len() >= 4);
        let (mut ruler, mut run, mut token) = (0, 0, 0);
        let mut c = Chars::default();
        let mut plain: Vec<u8> = Vec::new();
        let (mut page, mut turn, mut column) = (0, false, false);
        let columns = u16_at(s.section, 12) > 1;
        let mut floats = floats.into_iter().peekable();
        for i in 0..=s.text.len() {
            let ended = i > 0 && s.text[i - 1] == b'\r';
            if i == 0 || ended || matches!(s.text[i - 1], 1 | 11) {
                while entry(s.paras, ruler + 1).is_some_and(|e| u32_at(e, 0) <= i) {
                    ruler += 1;
                }
                while floats.peek().is_some_and(|f| f.0 <= page || i >= f.0 * s.text.len() / pages) {
                    self.w.raw(&floats.next().unwrap().1);
                }
            }
            while let Some(e) = entry(s.runs, run).filter(|e| u32_at(e, 0) <= i && e.len() >= 10) {
                self.flush(&c, &mut plain);
                c = self.chars(&e[4..]);
                run += 1;
            }
            let b = s.text.get(i).copied().unwrap_or(b'\r');
            if b == b'\r' {
                // The end of the text ends a paragraph unless one just did.
                self.flush(&c, &mut plain);
                if i == s.text.len() && ended && !self.w.in_para() {
                    break;
                }
                let mut p = self.para(entry(s.paras, ruler).map_or(0, |e| u16_at(e, 4)));
                p.page_break_before = std::mem::take(&mut turn);
                if std::mem::take(&mut column) {
                    let runs = self.w.take_runs();
                    self.w.break_to("column");
                    self.w.raw(&runs);
                }
                self.end(p, &c);
                continue;
            }
            if b >= 32 || b == 9 {
                plain.push(b);
                continue;
            }
            self.flush(&c, &mut plain);
            match b {
                1 | 11 => {
                    if self.w.in_para() {
                        let p = self.para(entry(s.paras, ruler).map_or(0, |e| u16_at(e, 4)));
                        self.end(p, &c);
                    }
                    if columns && b == 11 {
                        column = true;
                    } else {
                        turn = true;
                        page += 1;
                    }
                }
                2 | 3 => {
                    let Some(e) = entry(s.embedded, token).filter(|e| e.len() >= 10) else { continue };
                    token += 1;
                    let zone = u32_at(e, 6);
                    match u16_at(e, 4) {
                        0 => self.note(zone, &c),
                        1 => self.inline(zone, (u16_at(e, 20) as f32, u16_at(e, 18) as f32)),
                        2 => self.w.field(&c, "PAGE", "1"),
                        _ => {}
                    }
                }
                4 => self.w.field(&c, "DATE \\@ \"M/d/yy\"", " "),
                5 => self.w.field(&c, "TIME \\@ \"h:mm AM/PM\"", " "),
                6 => self.w.field(&c, "PAGE", "1"),
                10 => self.w.text(&c, "\n"),
                _ => {}
            }
        }
        (self.high, self.tall) = outer;
    }

    fn flush(&mut self, c: &Chars, plain: &mut Vec<u8>) {
        if plain.is_empty() {
            return;
        }
        let t = codepage::decode(MAC, plain);
        plain.clear();
        self.high = self.high.max(c.size * height(&c.font));
        // Tabs are not underlined.
        for part in t.split_inclusive('\t') {
            let word = part.trim_end_matches('\t');
            self.w.text(c, word);
            if word.len() < part.len() {
                self.w.text(&Chars { underline: "", ..c.clone() }, "\t");
            }
        }
    }

    /// Ends a paragraph, whose lines are as high as those of the Macintosh.
    fn end(&mut self, mut p: Para, c: &Chars) {
        let high = std::mem::take(&mut self.high);
        let high = if high > 0.0 { high } else { c.size * height(&c.font) };
        if let (LineHeight::Times(n), false) = (p.line, std::mem::take(&mut self.tall)) {
            p.line = LineHeight::Exactly((high * n).max(1.0));
        }
        self.w.para(&p, c);
    }

    /// The text of a zone as paragraphs of their own.
    fn content(&mut self, zone: usize) -> Option<String> {
        let Some(Zone::Story(s)) = self.zones.get(&zone) else { return None };
        if self.open.contains(&zone) || self.open.len() > 20 {
            return None;
        }
        let s = s.clone();
        self.open.push(zone);
        self.w.open();
        self.story(&s, Vec::new());
        self.open.pop();
        Some(self.w.close())
    }

    fn note(&mut self, zone: usize, c: &Chars) {
        let Some(Zone::Story(s)) = self.zones.get(&zone) else { return };
        if self.open.contains(&zone) || self.open.len() > 20 {
            return;
        }
        let s = s.clone();
        self.open.push(zone);
        self.w.open();
        self.w.note_mark(c, false);
        self.story(&s, Vec::new());
        self.open.pop();
        let t = self.w.close();
        self.w.note(c, &t, false);
    }

    fn inline(&mut self, zone: usize, size: (f32, f32)) {
        let shapes = self.shapes(zone, (0.0, 0.0));
        let all = shapes.iter().fold([f32::MAX, f32::MAX, f32::MIN, f32::MIN], |a, s| [a[0].min(s.at[0]), a[1].min(s.at[1]), a[2].max(s.at[2]), a[3].max(s.at[3])]);
        if shapes.is_empty() {
            return;
        }
        let (w, h) = if size.0 > 0.0 && size.1 > 0.0 { size } else { (all[2] - all[0], all[3] - all[1]) };
        let xml = canvas(w, h, &shapes);
        self.w.inline(w, h, &xml);
        self.tall = true;
    }

    /// What a zone has in it, from a place on.
    fn shapes(&mut self, zone: usize, (x, y): (f32, f32)) -> Vec<Drawn> {
        if self.open.contains(&zone) || self.open.len() > 20 {
            return Vec::new();
        }
        self.open.push(zone);
        let out = match self.zones.get(&zone) {
            Some(Zone::Group { items, .. }) => {
                let items = items.clone();
                let mut out = Vec::new();
                for i in items {
                    self.count += 1;
                    if self.count > 50_000 {
                        break;
                    }
                    self.item(&i, (x, y), &mut out);
                }
                out
            }
            Some(Zone::Table(t)) => {
                let t = t.clone();
                self.table(&t, (x, y))
            }
            _ => Vec::new(),
        };
        self.open.pop();
        out
    }

    fn item(&mut self, i: &Item<'a>, (x, y): (f32, f32), out: &mut Vec<Drawn>) {
        let at = [i.at[0] + x, i.at[1] + y, i.at[2] + x, i.at[3] + y];
        let (w, h) = (at[2] - at[0], at[3] - at[1]);
        let mut push = |xml: String| out.push(Drawn { at, xml });
        match i.kind {
            1 => match self.zones.get(&i.zone) {
                Some(Zone::Story(_)) => {
                    let paint = self.fill(i) + &line(i.line);
                    if let Some(t) = self.content(i.zone) {
                        push(shape(at, 0.0, "<prstGeom prst=\"rect\"/>", &paint, &t, "t"));
                    }
                }
                Some(Zone::Picture(Some(p))) => {
                    let id = self.w.media(p.0.clone());
                    push(picture(at, id));
                }
                Some(Zone::Group { .. } | Zone::Table(_)) => out.extend(self.shapes(i.zone, (at[0], at[1]))),
                _ => {}
            },
            2 => {
                let (a, b) = if i.flags & 0x100 != 0 { (h, 0.0) } else { (0.0, h) };
                let mut pen = line(i.line);
                // Arrows at its ends.
                for (bit, end) in [(0x4000, "headEnd"), (0x8000, "tailEnd")] {
                    if i.flags & bit != 0 {
                        pen = pen.replace("</ln>", &format!("<{end} type=\"triangle\"/></ln>"));
                    }
                }
                push(shape(at, 0.0, &path(w, h, &format!("{}{}", point("moveTo", 0.0, a), point("lnTo", w, b))), &format!("<noFill/>{pen}"), "", "t"));
            }
            3..=5 => {
                let geometry = ["rect", "roundRect", "ellipse"][i.kind as usize - 3];
                let paint = self.fill(i) + &line(i.line);
                push(shape(at, -i.turn, &format!("<prstGeom prst=\"{geometry}\"/>"), &paint, "", "t"));
            }
            6 => {
                let place = |a: f32| (w / 2.0 * (1.0 + a.to_radians().sin()), h / 2.0 * (1.0 - a.to_radians().cos()));
                let from = place(i.arc.0);
                let arc = format!("<arcTo wR=\"{}\" hR=\"{}\" stAng=\"{}\" swAng=\"{}\"/>", emu(w / 2.0), emu(h / 2.0), ((i.arc.0 - 90.0) * 60_000.0) as i64, (i.arc.1 * 60_000.0) as i64);
                // Its wedge is filled, but has no line at its sides.
                let wedge = format!("{}{}{arc}<close/>", point("moveTo", w / 2.0, h / 2.0), point("lnTo", from.0, from.1));
                let fill = self.fill(i);
                push(shape(at, -i.turn, &path(w, h, &wedge), &format!("{fill}<ln><noFill/></ln>"), "", "t"));
                push(shape(at, -i.turn, &path(w, h, &format!("{}{arc}", point("moveTo", from.0, from.1))), &format!("<noFill/>{}", line(i.line)), "", "t"));
            }
            7 => {
                // Each point has the place itself and the handles before and
                // after it.
                let points: Vec<[f32; 6]> = i.data.chunks_exact(26).take(100_000).map(|p| [4, 0, 12, 8, 20, 16].map(|k| fixed(p, k))).collect();
                let Some(first) = points.first() else { return };
                let mut s = point("moveTo", first[0], first[1]);
                for p in points.windows(2) {
                    let (a, b) = (p[0], p[1]);
                    let _ = write!(s, "<cubicBezTo>{}{}{}</cubicBezTo>", point("", a[4], a[5]), point("", b[2], b[3]), point("", b[0], b[1]));
                }
                let paint = self.fill(i) + &line(i.line);
                push(shape(at, -i.turn, &path(w, h, &s), &paint, "", "t"));
            }
            8 if !i.data.is_empty() => {
                let id = self.w.media_of(i.data.to_vec(), if i.data.starts_with(b"%!") { "eps" } else { "pct" });
                push(picture(at, id));
            }
            _ => {}
        }
    }

    fn fill(&mut self, i: &Item) -> String {
        let solid = |c: [u8; 3]| format!("<solidFill><srgbClr val=\"{}\"/></solidFill>", hex(c));
        let split = |c: u32| [(c >> 16) as u8, (c >> 8) as u8, c as u8];
        let n = i.fill.1;
        if i.flags & 0x4_0000 != 0 && self.v >= 4 {
            return n.checked_sub(1).and_then(|n| TEXTURES.get(n)).map_or(String::new(), |c| solid(split(*c)));
        }
        if i.flags & 0x1000 != 0 && self.v >= 4 {
            if let Some((kind, a, b, from, to)) = GRADIENTS.get(n) {
                let stop = |at: u32, c: u32| format!("<gs pos=\"{}\"><srgbClr val=\"{c:06X}\"/></gs>", at * 1000);
                let stops = match kind {
                    'l' => stop(0, *from) + &stop(100, *to),
                    'm' => stop(0, *to) + &stop(50, *from) + &stop(100, *to),
                    _ => stop(0, *to) + &stop(100, *from),
                };
                let way = match kind {
                    'l' | 'm' => format!("<lin ang=\"{}\"/>", a * 60_000),
                    k => format!("<path path=\"{}\"><fillToRect l=\"{}\" t=\"{}\" r=\"{}\" b=\"{}\"/></path>", if *k == 'r' { "circle" } else { "rect" }, a * 1000, b * 1000, (100 - a) * 1000, (100 - b) * 1000),
                };
                return format!("<gradFill><gsLst>{stops}</gsLst>{way}</gradFill>");
            }
        }
        self.pattern(i.fill.0, n)
    }

    fn pattern(&mut self, c: u8, n: usize) -> String {
        if n == 1 {
            return "<noFill/>".into();
        }
        let c = color(c);
        let Some(p) = n.checked_sub(3).and_then(|n| PATTERNS.get(n)) else {
            return format!("<solidFill><srgbClr val=\"{}\"/></solidFill>", hex(c));
        };
        // Dots of a point, in a larger tile.
        let px: Vec<u8> = (0..64 * 64).flat_map(|i| if p >> (63 - (i / 64 % 8 * 8 + i % 8)) & 1 == 1 { c } else { [255; 3] }).collect();
        let id = self.w.media(crate::codec::png::encode_png(64, 64, 3, &px, 6));
        format!("<blipFill><blip r:embed=\"r{id}\"/><tile sx=\"133333\" sy=\"133333\"/></blipFill>")
    }

    fn table(&mut self, t: &Table<'a>, (x, y): (f32, f32)) -> Vec<Drawn> {
        let place = |e: &[u8]| [fixed(e, 4) + x, fixed(e, 0) + y, fixed(e, 12) + x, fixed(e, 8) + y];
        let mut out = Vec::new();
        for e in t.cells.chunks_exact(32).take(20_000) {
            let at = place(e);
            let (w, h) = (at[2] - at[0], at[3] - at[1]);
            if !(w > 0.0 && h > 0.0) {
                continue;
            }
            let style = u16_at(e, 30);
            let (graph, look) = (self.styles.graph(style), self.styles.cell(style));
            let fill = graph.map_or("<noFill/>".into(), |g| self.pattern(g[13], u16_at(g, 16)));
            let content = self.content(u32_at(e, 24)).unwrap_or_default();
            let down = ["t", "ctr", "b", "t"][look.map_or(0, |l| l[11] as usize & 3)];
            out.push(Drawn { at, xml: shape(at, 0.0, "<prstGeom prst=\"rect\"/>", &format!("{fill}<ln><noFill/></ln>"), &content, down) });
            // Lines from corner to corner.
            let across = look.map_or(0, |l| l[12]);
            let pen = graph.map_or(String::new(), |g| line((g[10] as f32, g[12], u16_at(g, 14))));
            for (bit, a, b) in [(1, 0.0, h), (2, h, 0.0)] {
                if across & bit != 0 {
                    out.push(Drawn { at, xml: shape(at, 0.0, &path(w, h, &format!("{}{}", point("moveTo", 0.0, a), point("lnTo", w, b))), &format!("<noFill/>{pen}"), "", "t") });
                }
            }
        }
        for e in t.borders.chunks_exact(18).take(50_000) {
            let at = place(e);
            let style = u16_at(e, 16);
            let Some(g) = self.styles.graph(style) else { continue };
            let (width, c, pattern) = (g[10] as f32, g[12], u16_at(g, 14));
            let kind = self.styles.cell(style).map_or(0, |l| l[10]);
            let dash = ["", "<prstDash val=\"dash\"/></ln>", "<prstDash val=\"sysDot\"/></ln>"].get(kind as usize).copied().unwrap_or("");
            let (w, h) = (at[2] - at[0], at[3] - at[1]);
            // Double lines: how wide each is, and how far from the middle.
            let lines: &[(f32, f32)] = match kind {
                3 => &[(1.0 / 3.0, -1.0 / 3.0), (1.0 / 3.0, 1.0 / 3.0)],
                4 => &[(0.25, -0.375), (0.5, 0.25)],
                5 => &[(0.5, -0.25), (0.25, 0.375)],
                _ => &[(1.0, 0.0)],
            };
            for (part, off) in lines {
                let (dx, dy) = if w > h { (0.0, off * width) } else { (off * width, 0.0) };
                let mut pen = line((width * part, c, pattern));
                if !dash.is_empty() {
                    pen = pen.replace("</ln>", dash);
                }
                let at = [at[0] + dx, at[1] + dy, at[2] + dx, at[3] + dy];
                out.push(Drawn { at, xml: shape(at, 0.0, &path(w, h, &format!("{}{}", point("moveTo", 0.0, 0.0), point("lnTo", w, h))), &format!("<noFill/>{pen}"), "", "t") });
            }
        }
        out
    }
}

fn line((width, c, pattern): (f32, u8, usize)) -> String {
    if width <= 0.0 || pattern == 1 {
        return "<ln><noFill/></ln>".into();
    }
    format!("<ln w=\"{}\"><solidFill><srgbClr val=\"{}\"/></solidFill></ln>", emu(width), hex(faded(color(c), pattern)))
}

fn point(name: &str, x: f32, y: f32) -> String {
    let p = format!("<pt x=\"{}\" y=\"{}\"/>", emu(x), emu(y));
    if name.is_empty() { p } else { format!("<{name}>{p}</{name}>") }
}

fn path(w: f32, h: f32, steps: &str) -> String {
    format!("<custGeom><pathLst><path w=\"{}\" h=\"{}\">{steps}</path></pathLst></custGeom>", emu(w).max(1), emu(h).max(1))
}

fn place(at: [f32; 4], turn: f32) -> String {
    format!("<xfrm rot=\"{}\"><off x=\"{}\" y=\"{}\"/><ext cx=\"{}\" cy=\"{}\"/></xfrm>", (turn.rem_euclid(360.0) * 60_000.0) as i64, emu(at[0]), emu(at[1]), emu(at[2] - at[0]), emu(at[3] - at[1]))
}

fn shape(at: [f32; 4], turn: f32, geometry: &str, paint: &str, content: &str, down: &str) -> String {
    let text = if content.is_empty() { String::new() } else { format!("<txbx><txbxContent>{content}</txbxContent></txbx>") };
    format!("<wsp><spPr>{}{geometry}{paint}</spPr>{text}<bodyPr tIns=\"0\" rIns=\"0\" bIns=\"0\" lIns=\"0\" anchor=\"{down}\"/></wsp>", place(at, turn))
}

fn picture(at: [f32; 4], id: u32) -> String {
    format!("<pic><blipFill><blip r:embed=\"r{id}\"/><stretch/></blipFill><spPr>{}<prstGeom prst=\"rect\"/></spPr></pic>", place(at, 0.0))
}

/// Shapes together, in a box that starts at their origin.
fn canvas(w: f32, h: f32, shapes: &[Drawn]) -> String {
    let all: String = shapes.iter().map(|s| s.xml.as_str()).collect();
    format!("<wgp><grpSpPr><xfrm><off x=\"0\" y=\"0\"/><ext cx=\"{0}\" cy=\"{1}\"/><chOff x=\"0\" y=\"0\"/><chExt cx=\"{0}\" cy=\"{1}\"/></xfrm></grpSpPr>{all}</wgp>", emu(w), emu(h))
}

/// The fonts with their numbers on the Macintosh.
pub fn fonts(d: &[u8], styles: &Styles) -> Vec<(usize, String)> {
    match &styles.fonts {
        Some(f) => (0..f.all.len() / f.size.max(1)).map(|n| f.get(n)).map(|f| (u16_at(f, 0), text(f.get(4..).unwrap_or(&[])))).collect(),
        // Before the styles, fonts have a list of their own.
        None => match d.windows(4).position(|w| w == b"FNTM").and_then(|p| Entries::read(d, p + 4)) {
            Some((f, _)) => (0..f.all.len() / f.size.max(1)).map(|n| f.get(n)).map(|f| (u16_at(f, 0), text(f.get(8..).unwrap_or(&[])))).filter(|f| !f.1.is_empty()).collect(),
            None => Vec::new(),
        },
    }
}

pub fn read(d: &[u8]) -> Result<Package> {
    let v = d[0];
    let (zones, first) = zones(d, v);
    let styles = Styles::read(d);
    // The page: its height and width, and its margins from the top around
    // to the left.
    let head = if v >= 5 { 0x1E } else { 0x12 };
    let at = |p: usize| u16_at(d, head + p) as f32;
    let (height, width) = (at(0), at(2));
    let mut s = Section::default();
    if (72.0..5000.0).contains(&width) && (72.0..5000.0).contains(&height) {
        let edge = |p: usize, whole: f32| at(p).min(whole / 3.0);
        s = Section { width, height, margin: [edge(4, height), edge(10, width), edge(8, height), edge(6, width)], ..s };
    }
    (s.header, s.footer) = (s.margin[0], s.margin[2]);
    let start = d.windows(4).position(|w| w == b"DSET").unwrap_or(0);
    let rulers = (0..start).step_by(2).filter(|p| v < 4 && u16_at(d, p + 6) == 0xFFFF && matches!(u16_at(d, p + 10), 0x5C | 0x60)).find_map(|p| Entries::read(d, p)).map(|e| e.0);
    let fonts = fonts(d, &styles);
    let mut r = Reader { v, zones, styles, rulers, fonts, w: Word::new(), open: Vec::new(), count: 0, high: 0.0, tall: false };
    let anchor = |i: usize, dy: f32, s: &Drawn, from: (f32, f32), behind: bool| {
        let (w, h) = (s.at[2] - s.at[0], s.at[3] - s.at[1]);
        let mut to = Word::new();
        let f = Float { across: ("page", Spot::At(from.0 + s.at[0])), down: ("page", Spot::At(from.1 + s.at[1] - dy)), wrap: "None", dist: [0.0; 4], behind, z: i as u32 + 1 };
        let local = Drawn { at: s.at, xml: format!("<wgp><grpSpPr><xfrm><off x=\"0\" y=\"0\"/><ext cx=\"{2}\" cy=\"{3}\"/><chOff x=\"{0}\" y=\"{1}\"/><chExt cx=\"{2}\" cy=\"{3}\"/></xfrm></grpSpPr>{4}</wgp>", emu(s.at[0]), emu(s.at[1]), emu(w.max(0.1)), emu(h.max(0.1)), s.xml) };
        to.float(w.max(0.1), h.max(0.1), &f, &local.xml);
        to.take_runs()
    };
    let area = s.height - s.margin[0] - s.margin[2];
    match r.zones.get(&first) {
        Some(Zone::Story(t)) => {
            let t = t.clone();
            // The groups around the text have what is drawn on its pages.
            let mut floats = Vec::new();
            let mut inner = first;
            for _ in 0..20 {
                let outer = r.zones.iter().find_map(|(id, z)| match z {
                    Zone::Group { items, .. } if *id != inner => items.iter().position(|i| i.kind == 1 && i.zone == inner).map(|n| (*id, n)),
                    _ => None,
                });
                let Some((id, n)) = outer else { break };
                let Some(Zone::Group { items, head }) = r.zones.get(&id) else { break };
                let (items, high) = (items.clone(), Some(u32_at(head, 42) as f32).filter(|h| (72.0..5000.0).contains(h)).unwrap_or(area));
                r.open = vec![id, first];
                for (k, i) in items.iter().enumerate().filter(|i| i.0 != n) {
                    let mut out = Vec::new();
                    r.item(i, (0.0, 0.0), &mut out);
                    for o in out {
                        let page = (o.at[1] / high).max(0.0).floor();
                        let x = anchor(floats.len(), page * high, &o, (s.margin[3], s.margin[0]), k < n);
                        floats.push((page as usize, x));
                    }
                }
                inner = id;
            }
            r.open = vec![first];
            // Headers and footers: usual ones, and those of left pages.
            for (k, p) in [0x3E, 0x42, 0x46, 0x4A].into_iter().enumerate() {
                if let Some(t) = Some(u32_at(t.section, p)).filter(|z| *z != 0 && t.section.len() >= 0x4E).and_then(|z| r.content(z)) {
                    let id = r.w.header(&t, k > 1);
                    let to = if k > 1 { &mut s.footers } else { &mut s.headers };
                    to[2 - k % 2] = Some(id);
                    r.w.even_odd |= k % 2 == 1;
                }
            }
            let n = u16_at(t.section, 12).min(9);
            if n > 1 {
                let wide = s.width - s.margin[1] - s.margin[3];
                let own: Vec<f32> = (0..n).map(|i| u16_at(t.section, 14 + 2 * i) as f32).collect();
                let gap = (wide - own.iter().sum::<f32>()) / (n - 1) as f32;
                s.columns = if gap >= 0.0 && own.iter().all(|w| *w >= 10.0) { own.into_iter().map(|w| (w, gap)).collect() } else { vec![((wide - 12.0 * (n - 1) as f32) / n as f32, 12.0); n] };
            }
            r.story(&t, floats);
        }
        Some(Zone::Group { head, .. }) => {
            let high = Some(u32_at(head, 42) as f32).filter(|h| (72.0..5000.0).contains(h)).unwrap_or(area);
            let shapes = r.shapes(first, (0.0, 0.0));
            let page = |s: &Drawn| (s.at[1] / high).max(0.0).floor() as usize;
            let pages = shapes.iter().map(page).max().unwrap_or(0).min(999);
            for n in 0..=pages {
                for (i, x) in shapes.iter().enumerate().filter(|x| page(x.1) == n) {
                    let x = anchor(i, n as f32 * high, x, (s.margin[3], s.margin[0]), false);
                    r.w.raw(&x);
                }
                r.w.para(&Para { page_break_before: n > 0, ..Para::default() }, &Chars { size: 1.0, ..Chars::default() });
            }
        }
        Some(Zone::Picture(p)) => {
            let Some((png, w, h)) = p.clone() else { return Err(Error::Unsupported("this kind of ClarisWorks picture".into())) };
            let id = r.w.media(png);
            let at = [0.0, 0.0, w, h];
            let x = anchor(0, 0.0, &Drawn { at, xml: picture(at, id) }, (s.margin[3], s.margin[0]), false);
            r.w.raw(&x);
            r.w.para(&Para::default(), &Chars { size: 1.0, ..Chars::default() });
        }
        Some(Zone::Slides(list)) => {
            let list = list.clone();
            for (n, id) in list.iter().enumerate() {
                if let Some(Zone::Group { head, .. }) = r.zones.get(id) {
                    let (h, w) = (fixed(head, 14), fixed(head, 18));
                    if n == 0 && (72.0..5000.0).contains(&w) && (72.0..5000.0).contains(&h) {
                        s = Section { width: w, height: h, margin: [0.0; 4], header: 0.0, footer: 0.0, ..s };
                    }
                }
                for (i, x) in r.shapes(*id, (0.0, 0.0)).iter().enumerate() {
                    let x = anchor(i, 0.0, x, (0.0, 0.0), false);
                    r.w.raw(&x);
                }
                r.w.para(&Para { page_break_before: n > 0, ..Para::default() }, &Chars { size: 1.0, ..Chars::default() });
            }
        }
        _ => return Err(Error::Unsupported("this kind of ClarisWorks document".into())),
    }
    Ok(r.w.finish(&s))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::AnyDocument;

    fn w(v: &[u16]) -> Vec<u8> {
        v.iter().flat_map(|v| v.to_be_bytes()).collect()
    }

    fn block(b: &[u8]) -> Vec<u8> {
        [&(b.len() as u32).to_be_bytes()[..], b].concat()
    }

    /// A list of entries with their number and size before them.
    fn table(head: &[u8], entries: &[Vec<u8>]) -> Vec<u8> {
        let size = entries.first().map_or(2, |e| e.len());
        block(&[&w(&[entries.len() as u16, 0xFFFF, 0, size as u16, head.len() as u16, 1])[..], head, &entries.concat()].concat())
    }

    /// The start of a file of version 2, with two rulers: a plain one, and
    /// one of centred lines of double height with a tab.
    fn start() -> Vec<u8> {
        let mut d = b"\x02\0\x37\0BOBO".to_vec();
        d.resize(0x12, 0);
        d.extend(w(&[400, 300, 20, 30, 20, 30]));
        let ruler = |look: u16| {
            let mut r = w(&[1, look, 0, 0, 0, 3, 4, 1, 50, 0x8100]);
            r.resize(0x60, 0);
            r
        };
        d.extend(table(&[], &[ruler(0), ruler(0x4010)]));
        d
    }

    /// A text zone of paragraphs (place and ruler), runs and zones in it.
    fn text_zone(id: u16, text: &[u8], paras: &[(u32, u16)], runs: &[(u32, [u8; 6])], embedded: &[(u32, u16, u32)]) -> Vec<u8> {
        let mut h = w(&[0x100, id, 0, 0]);
        h.extend((text.len() as u32).to_be_bytes());
        h.extend(w(&[1, paras.len() as u16, runs.len() as u16, embedded.len() as u16]));
        h.resize(0x46, 0);
        let mut d = [&b"DSET"[..], &block(&[&w(&[1, 0, 0, 0, 0, 0])[..], &h].concat())].concat();
        d.extend(block(&paras.iter().flat_map(|p| [&p.0.to_be_bytes()[..], &w(&[p.1, 0])].concat()).collect::<Vec<_>>()));
        d.extend(block(&runs.iter().flat_map(|r| [&r.0.to_be_bytes()[..], &r.1].concat()).collect::<Vec<_>>()));
        d.extend(block(&embedded.iter().flat_map(|e| [&e.0.to_be_bytes()[..], &w(&[e.1]), &e.2.to_be_bytes(), &w(&[0; 13])].concat()).collect::<Vec<_>>()));
        d.extend(block(&[0; 10]));
        d.extend(block(&[text, b"\0"].concat()));
        d
    }

    /// An entry of a group of version 2.
    fn item(kind: u8, [l, t, r, b]: [i32; 4], paint: [u16; 4], zone: u32) -> Vec<u8> {
        let mut e = vec![kind, 0, 0, 0];
        e.extend([t, l, b, r].iter().flat_map(|v| (v * 256).to_be_bytes()));
        e.extend(w(&paint));
        e.extend(w(&[0]));
        e.extend(zone.to_be_bytes());
        e.resize(0x28, 0);
        e
    }

    fn group(id: u16, items: &[Vec<u8>]) -> Vec<u8> {
        let mut head = w(&[0, id]);
        head.resize(0x48, 0);
        [&b"DSET"[..], &table(&head, items)].concat()
    }

    const PLAIN: [u8; 6] = [0, 21, 0, 0, 12, 1];
    const FRAME: [u16; 4] = [0, 0x100, 2, 1];

    fn open(d: &[u8]) -> AnyDocument {
        AnyDocument::from_bytes(d.to_vec(), "cwk").unwrap()
    }

    #[test]
    fn texts_with_zones() {
        let mut d = start();
        let runs = [(0, PLAIN), (4, [0, 20, 0, 1, 12, 6])];
        d.extend(text_zone(1, b"One \x02two\r\x03 caf\x8E\x01next \x06", &[(0, 0), (9, 1)], &runs, &[(4, 0, 5), (9, 1, 2)]));
        d.extend(group(2, &[item(1, [0, 0, 80, 30], FRAME, 3), item(3, [0, 0, 80, 30], [0x100, 0x100, 2, 7], 0)]));
        d.extend(text_zone(3, b"boxed", &[(0, 0)], &[(0, PLAIN)], &[]));
        // The group around the text has something on the second page, too.
        d.extend(group(4, &[item(1, [0, 0, 240, 360], FRAME, 1), item(1, [10, 400, 90, 420], FRAME, 6)]));
        d.extend(text_zone(5, b"a note", &[(0, 0)], &[(0, PLAIN)], &[]));
        d.extend(text_zone(6, b"on two", &[(0, 0)], &[(0, PLAIN)], &[]));
        let doc = open(&d);
        assert_eq!((doc.format(), doc.page_count(), doc.page_size(0)), ("CWK", 2, (300.0, 400.0)));
        let (one, two) = (doc.text(0), doc.text(1));
        assert!(["One ", "two", "boxed", "café", "a note"].iter().all(|t| one.contains(t)) && !one.contains("on two"), "{one}");
        assert!(two.contains("next") && two.contains("on two"), "{two}");
        for n in (8..d.len()).step_by(7) {
            let _ = read(&d[..n]);
        }
    }

    #[test]
    fn rulers_and_runs() {
        let d = start();
        let rulers = (0..d.len()).step_by(2).find_map(|p| Entries::read(&d, p)).map(|e| e.0);
        let mut r = Reader { v: 2, zones: BTreeMap::new(), styles: Styles::default(), rulers, fonts: Vec::new(), w: Word::new(), open: Vec::new(), count: 0, high: 0.0, tall: false };
        let p = r.para(1);
        assert_eq!((p.align, p.line, p.before, p.after), ("center", LineHeight::Times(2.0), 3.0, 4.0));
        assert_eq!(p.tabs, [TabStop { at: 50.0, align: "right", leader: "dot" }]);
        let c = r.chars(&[0, 21, 2, 5, 10, 6]);
        assert_eq!((c.font.as_str(), c.size, c.bold, c.underline, c.rise, c.color), ("Helvetica", 10.0, true, "single", -2.5, Some([0xDD, 0, 0])));
        // The same with the line spacing of version 1, and tabs earlier.
        r.v = 1;
        assert_eq!(r.para(1).before, 0.0);
    }

    #[test]
    fn drawings_and_paint() {
        let polygon: Vec<Vec<u8>> = [(0, 0), (40, 0), (40, 40)].iter().map(|(x, y): &(i32, i32)| [y, x, y, x, y, x].iter().flat_map(|v| (**v * 256).to_be_bytes()).chain([0xC0, 0]).collect()).collect();
        let shapes = [
            item(3, [10, 10, 50, 50], [0x100, 0x106, 2, 2], 0),
            item(2, [60, 10, 100, 50], [0x200, 0x100, 2, 1], 0),
            item(5, [110, 10, 150, 50], [0x100, 0x104, 2, 7], 0),
            item(6, [10, 60, 50, 100], [0x100, 0x109, 2, 2], 90),
            item(7, [60, 60, 100, 100], [0, 0x10B, 2, 2], 0),
        ];
        let mut d = start();
        d.extend(group(1, &shapes));
        d.extend(table(&[], &polygon));
        let page = open(&d).render(0, &crate::RenderOptions::default()).unwrap();
        let at = |x: usize, y: usize| {
            let p = ((y + 20) * page.w as usize + x + 30) * (page.data.len() / (page.w * page.h) as usize);
            [page.data[p], page.data[p + 1], page.data[p + 2]]
        };
        assert_eq!((at(30, 30), at(90, 70), at(5, 5)), ([0xDD, 0, 0], [0, 0xEE, 0], [255; 3]));
        // From the top to the right of the arc's circle.
        assert_eq!((at(40, 70), at(20, 70)), ([0, 0, 0xDD], [255; 3]));

        // A picture of two by two dots.
        let mut h = w(&[0x400, 1, 0, 0, 0, 0, 8]);
        h.resize(0xC0, 0);
        let colors: Vec<u8> = [&[0u8; 8][..], &w(&[0, 0xFFFF, 0, 0, 1, 0, 0, 0xFFFF])].concat();
        let mut z = w(&[0, 0xFFFF, 0, 22, 0xC0, 2]);
        z.extend(&h);
        let d = [&start()[..], b"DSET", &block(&z), &block(&colors), &block(&[0, 1, 1, 0])].concat();
        let (_, set) = (0, d.windows(4).position(|w| w == b"DSET").unwrap());
        let png = paint(&d[set + 8..set + 8 + z.len()], &d[set + 8 + z.len()..]).unwrap();
        assert_eq!(((png.1, png.2), crate::codec::png::decode_png(&png.0).unwrap().data), ((2.0, 2.0), vec![255, 0, 0, 0, 0, 255, 0, 0, 255, 255, 0, 0]));
        assert_eq!(open(&d).page_count(), 1);
    }

    #[test]
    fn colors_and_slides() {
        assert_eq!([0, 6, 0x10, 0x45, 0xC4, 0xDE, 0xEA, 0xF0, 0xFF].map(color), [[255; 3], [0xDD, 0, 0], [255, 255, 0xCC], [0xCC, 0x66, 0x66], [0, 0xCC, 0xCC], [0xDD, 0, 0], [0, 0x88, 0], [0, 0, 0xEE], [0x11; 3]]);
        assert_eq!(faded([0, 0, 0], 7), [128; 3]);
        // Lists of zones with names: the second is that of the slides.
        let entry = |n: u32, name: &[u8]| [&n.to_be_bytes()[..], &8u32.to_be_bytes(), &block(name), &[0; 4]].concat();
        let d = [&1u32.to_be_bytes()[..], &entry(4, b"any"), &2u32.to_be_bytes(), &entry(5, b""), &entry(6, b"slide")].concat();
        assert_eq!(slides(&d), [5, 6]);
        assert!(slides(&d[..d.len() - 9]).is_empty());
    }
}
