//! Microsoft Publisher documents. `Contents` has the pages and what is on
//! them, `Quill` the texts, and from version 2002 on `Escher` the shapes.
//! The layouts were worked out from files of Publisher 97 to 2010; that of
//! the text chunks is also described in the notes of Apache POI's HPBF.

use super::cfb::Cfb;
use super::deck::{paragraph, Bullet, Deck, Lines, Run};
use super::escher::{self, i32_at, records, u16_at, u32_at, Look, Props, Shape};
use super::body::around;
use super::fonts::Fonts;
use super::package::Package;
use super::word::emu;
use crate::error::{Error, Result};
use crate::geom::Rect;
use crate::util::codepage;
use std::collections::HashMap;
use std::fmt::Write;

/// English metric units to a point.
const EMU: f32 = 12_700.0;
/// The usual room around text in a frame.
const INSET: f32 = 2.88;
/// Where the middle of a page is in version 97.
const MIDDLE: i32 = 22_860_000;

/// A piece of data with a number: its kind tells how long it is.
#[derive(Clone, Copy)]
struct Block<'a> {
    id: u8,
    kind: u8,
    data: &'a [u8],
}

impl<'a> Block<'a> {
    fn num(&self) -> u32 {
        match self.data.len() {
            0 => (self.kind >> 3 & 1) as u32,
            2 => u16_at(self.data, 0) as u32,
            _ => u32_at(self.data, 0),
        }
    }

    fn inner(&self) -> Vec<Block<'a>> {
        if self.kind >= 0x80 { blocks(self.data) } else { Vec::new() }
    }
}

fn blocks(d: &[u8]) -> Vec<Block<'_>> {
    let mut v = Vec::new();
    let mut p = 0;
    while let (Some(h), true) = (d.get(p..p + 2), v.len() < 1_000_000) {
        let (id, kind) = (h[0], h[1]);
        p += 2;
        let long = u32_at(d, p) as usize;
        let (skip, n) = match kind & 0xF8 {
            0x10 | 0x18 => (0, 2),
            0x20 | 0x58 | 0x60 | 0x68 | 0x70 | 0xB8 => (0, 4),
            0x28 => (0, 8),
            0x38 => (0, 16),
            0x48 => (0, 24),
            // Longer ones have their length before them, with itself.
            0x80.. if long >= 4 => (4, long - 4),
            0x80.. => break,
            _ => (0, 0),
        };
        let Some(data) = d.get(p + skip..(p + skip).saturating_add(n)) else { break };
        v.push(Block { id, kind, data });
        p += skip + n;
    }
    v
}

fn find<'a>(b: &[Block<'a>], id: u8) -> Option<Block<'a>> {
    b.iter().find(|b| b.id == id).copied()
}

fn num(b: &[Block], id: u8) -> Option<u32> {
    find(b, id).map(|b| b.num())
}

/// A length in points.
fn points(v: u32) -> f32 {
    (v as i32 as f32 / EMU).clamp(-10_000.0, 10_000.0)
}

/// Colours by their numbers in the scheme of the document.
type Scheme = Vec<[u8; 3]>;

fn rgb(v: u32) -> [u8; 3] {
    [v as u8, (v >> 8) as u8, (v >> 16) as u8]
}

fn color(v: u32, scheme: &Scheme) -> [u8; 3] {
    match v >> 16 {
        // Of the scheme, in the newer and the older files.
        0x0800 | 0xC0E4 | 0xE0E4 => scheme.get(v as usize & 0xFF).copied().unwrap_or([0; 3]),
        _ => rgb(v),
    }
}

// ---------------------------------------------------------------------------
// Texts

#[derive(Clone)]
struct Para {
    lines: Lines,
    runs: Vec<(Run, String)>,
}

/// All texts of a document, one after the other.
struct Quill<'a> {
    text: Vec<u16>,
    /// What is said of characters and of paragraphs, up to a place.
    looks: [Vec<(usize, Vec<Block<'a>>)>; 2],
    /// Pairs of those for characters and for paragraphs.
    styles: Vec<Vec<Block<'a>>>,
    fonts: Vec<String>,
    colors: Vec<[u8; 3]>,
    scheme: Scheme,
    /// Where texts are, by their numbers, and where the cells of those in
    /// tables end.
    texts: HashMap<u32, (usize, usize, Vec<usize>)>,
}

impl<'a> Quill<'a> {
    fn read(d: &'a [u8], scheme: &Scheme) -> Option<Quill<'a>> {
        if !d.starts_with(b"CHNKINK ") {
            return None;
        }
        // Lists of chunks, each with the place of the next.
        let mut parts: Vec<(&[u8], u16, &[u8])> = Vec::new();
        let mut at = 0x18;
        for _ in 0..1000 {
            let mut p = at + 8;
            while u16_at(d, p) == 0x18 && parts.len() < 100_000 {
                let (from, n) = (u32_at(d, p + 16) as usize, u32_at(d, p + 20) as usize);
                if let (Some(name), Some(b)) = (d.get(p + 2..p + 6), d.get(from..from.saturating_add(n).min(d.len()))) {
                    parts.push((name, u16_at(d, p + 6), b));
                }
                p += 24;
            }
            match u32_at(d, at + 4) as usize {
                next if next > at && next < d.len() => at = next,
                _ => break,
            }
        }
        let of = |name: &'static [u8]| parts.iter().filter(move |p| p.0 == name);
        let first = |name: &'static [u8]| of(name).next().map_or(&[][..], |p| p.2);
        let text = first(b"TEXT");
        let base = if text.is_empty() { 0 } else { text.as_ptr() as usize - d.as_ptr() as usize };
        let mut q = Quill { text: text.chunks_exact(2).map(|c| u16_at(c, 0)).collect(), looks: Default::default(), styles: Vec::new(), fonts: Vec::new(), colors: Vec::new(), scheme: scheme.clone(), texts: HashMap::new() };
        // Pages of 512 bytes with the ends of runs and where their looks
        // are in the page.
        for (i, name) in [b"FDPC", b"FDPP"].into_iter().enumerate() {
            for (_, _, b) in of(name) {
                let n = u16_at(b, 0) as usize;
                for k in 0..n.min(b.len() / 6) {
                    let (end, at) = (u32_at(b, 8 + 4 * k) as usize, u16_at(b, 8 + 4 * n + 2 * k) as usize);
                    let look = b.get(at + 4..(at + u32_at(b, at) as usize).min(b.len())).unwrap_or(&[]);
                    q.looks[i].push((end.saturating_sub(base) / 2, blocks(look)));
                }
            }
        }
        if let Some((_, _, b)) = of(b"STSH").find(|p| p.1 == 1) {
            q.styles = entries(b).map(|e| blocks(e.get(6..(2 + u32_at(e, 2) as usize).min(e.len())).unwrap_or(&[]))).collect();
        }
        q.fonts = entries(first(b"FONT"))
            .map(|e| {
                let name: Vec<u16> = e.get(2..).unwrap_or(&[]).chunks_exact(2).take(u16_at(e, 0).min(100) as usize).map(|c| u16_at(c, 0)).collect();
                String::from_utf16_lossy(&name)
            })
            .collect();
        // Colours that the texts name by number.
        let list = first(b"PL  ");
        let mut p = 12;
        for _ in 0..u32_at(list, 0).min(100_000) {
            let n = u32_at(list, p) as usize;
            let Some(b) = list.get(p + 4..p.saturating_add(n)) else { break };
            q.colors.push(color(num(&blocks(b), 1).unwrap_or(0), scheme));
            p += n;
        }
        let (ids, lens) = (first(b"SYID"), first(b"STRS"));
        let mut at = 0;
        for i in 0..(u32_at(lens, 0).min(u32_at(ids, 4)) as usize).min(lens.len() / 4) {
            let end = (at + u32_at(lens, 12 + 4 * i) as usize).min(q.text.len());
            let cells = of(b"TCD ").find(|p| p.1 as usize == i).map_or(Vec::new(), |(_, _, b)| (0..=u32_at(b, 0).min(100_000) as usize).take(b.len() / 4).map(|k| at + u32_at(b, 12 + 4 * k) as usize).collect());
            q.texts.insert(u32_at(ids, 8 + 4 * i), (at, end, cells));
            at = end;
        }
        Some(q)
    }

    fn look(&self, kind: usize, at: usize) -> &[Block<'a>] {
        let l = &self.looks[kind];
        l.get(l.partition_point(|e| e.0 <= at)).map_or(&[], |e| &e.1)
    }

    /// The paragraphs of a part of the text.
    fn paragraphs(&self, from: usize, to: usize, page: usize) -> Vec<Para> {
        let mut out = Vec::new();
        let to = to.min(self.text.len());
        let mut at = from;
        while at < to && out.len() < 100_000 {
            let end = self.text[at..to].iter().position(|c| *c == 13).map_or(to, |p| at + p);
            let own = self.look(1, end.min(to - 1));
            let style = num(own, 0x19).unwrap_or(0) as usize;
            // Styles do not build on others, and say all but the usual: of
            // the sizes they never name that of 12.
            let style = if 2 * style < self.styles.len() { style } else { 0 };
            let (mut lines, mut run) = (Lines { tab: 36.0, ..Lines::default() }, Run { font: "Times New Roman".into(), size: 12.0, ..Run::default() });
            for (i, b) in [2 * style, 2 * style + 1].into_iter().filter_map(|i| self.styles.get(i).map(|b| (i, b))) {
                if i % 2 == 0 { self.character(b, &mut run) } else { self.lines(b, &mut lines) }
            }
            self.lines(own, &mut lines);
            let mut runs: Vec<(Run, String)> = Vec::new();
            let mut p = at;
            while p < end {
                let l = &self.looks[0];
                let i = l.partition_point(|e| e.0 <= p);
                let stop = l.get(i).map_or(end, |e| e.0.min(end)).max(p + 1);
                let look = l.get(i).map_or(&[][..], |e| &e.1);
                let mut r = run.clone();
                self.character(look, &mut r);
                let t = String::from_utf16_lossy(&self.text[p..stop]);
                let t = match num(look, 0).unwrap_or(0) & 0xFF {
                    // The number of the page, then marks of what is not text.
                    5 => page.to_string(),
                    2 | 6 => String::new(),
                    _ => t.replace('\u{B}', "\n").replace(['\u{C}', '\u{FFFC}'], ""),
                };
                if !t.is_empty() {
                    runs.push((r, t));
                }
                p = stop;
            }
            if runs.is_empty() {
                let mut r = run;
                self.character(self.look(0, end.min(to - 1)), &mut r);
                runs.push((r, String::new()));
            }
            out.push(Para { lines, runs });
            at = end + 1;
        }
        out
    }

    fn character(&self, b: &[Block], r: &mut Run) {
        for b in b {
            match b.id {
                2 => r.bold = b.num() != 0,
                3 => r.italic = b.num() != 0,
                0x0C => r.size = points(b.num()).clamp(0.5, 3000.0),
                0x1E => r.underline = b.num() & 0xFF != 0,
                0x24 => {
                    // By scripts; Latin is the third of them.
                    let all = b.inner();
                    let of = |i: u8| all.iter().find(|e| if e.kind & 0xF8 == 0x18 { e.id == 8 * i } else { e.id == i }).map(|e| if e.kind & 0xF8 == 0x18 { e.num() } else { num(&e.inner(), 0).unwrap_or(0) });
                    if let Some(f) = of(2).or_else(|| of(0)).and_then(|i| self.fonts.get(i as usize)) {
                        r.font = f.clone();
                    }
                }
                0x2E => r.color = Some(color(b.num(), &self.scheme)),
                0x44 => r.color = num(&b.inner(), 0).and_then(|i| self.colors.get(i as usize)).copied().or(r.color),
                _ => {}
            }
        }
    }

    fn lines(&self, b: &[Block], l: &mut Lines) {
        for b in b {
            match b.id {
                4 => {
                    // The byte after it may have anything.
                    l.align = match b.num() & 0xFF {
                        1 => "r",
                        2 => "ctr",
                        3 | 6 => "just",
                        _ => "l",
                    }
                }
                0x0C => l.first = points(b.num()),
                0x0D => l.left = points(b.num()).max(0.0),
                0x0E => l.right = points(b.num()).max(0.0),
                0x12 => l.before = -points(b.num()).max(0.0),
                0x13 => l.after = -points(b.num()).max(0.0),
                // Eighths of points, with the kind in the lowest bits: as
                // they are, or twelve points for the usual distance.
                0x34 => {
                    let v = (b.num() & !7) as f32 / (8.0 * EMU);
                    l.line = if b.num() & 3 == 1 { -v.clamp(1.0, 1000.0) } else { (v / 12.0).clamp(0.1, 20.0) };
                }
                0x32 => l.tabs = b.inner().iter().filter(|b| b.id == 0x28).flat_map(|b| b.inner()).filter_map(|b| num(&b.inner(), 0)).take(100).map(|v| (points(v), "l")).collect(),
                0x57 => {
                    let b = b.inner();
                    let number = match num(&b, 0).unwrap_or(0xFF) {
                        0 => Some(("arabicPeriod", 1)),
                        1 => Some(("romanUcPeriod", 1)),
                        2 => Some(("romanLcPeriod", 1)),
                        3 => Some(("alphaUcPeriod", 1)),
                        4 => Some(("alphaLcPeriod", 1)),
                        _ => None,
                    };
                    let sign = num(&b, 1).filter(|c| *c > 32).and_then(char::from_u32);
                    let on = num(&b, 0) == Some(0x17) && sign.is_some();
                    l.bullet = (on || number.is_some()).then(|| Bullet { text: sign.map_or(String::new(), |c| if c == '\u{B7}' { "•".into() } else { c.to_string() }), number, font: if on && sign != Some('\u{B7}') { "Wingdings".into() } else { String::new() }, color: None, size: 1.0 });
                }
                _ => {}
            }
        }
    }
}

/// The entries of a list whose places follow its head of 20 bytes.
fn entries(b: &[u8]) -> impl Iterator<Item = &[u8]> {
    (0..u32_at(b, 4).min(100_000) as usize).take_while(move |i| 24 + 4 * i <= b.len()).map(move |i| b.get((u32_at(b, 20 + 4 * i) as usize).saturating_add(20)..).unwrap_or(&[]))
}

/// Deals the paragraphs of a text out to the frames that it goes through.
fn deal(fonts: &Fonts, paras: Vec<Para>, frames: &[Frame]) -> Vec<Vec<Para>> {
    let mut out: Vec<Vec<Para>> = vec![Vec::new()];
    let mut y = 0.0;
    for mut p in paras {
        loop {
            let last = out.len() >= frames.len();
            if last {
                break;
            }
            let (high, cut) = fill(fonts, &p, &frames[out.len() - 1], y);
            let Some((run, at)) = cut else {
                y += high - p.lines.after.min(0.0);
                break;
            };
            // What fits stays, the rest goes on in the next frame.
            let mut rest = p.clone();
            rest.runs.drain(..run);
            if let Some(r) = rest.runs.first_mut() {
                r.1 = r.1.split_off(at);
            }
            p.runs.truncate(run + 1);
            p.runs[run].1.truncate(at);
            if run > 0 || at > 0 {
                rest.lines.first = 0.0;
                rest.lines.before = 0.0;
                rest.lines.bullet = None;
                out.last_mut().unwrap().push(p);
            }
            out.push(Vec::new());
            y = 0.0;
            p = rest;
        }
        out.last_mut().unwrap().push(p);
    }
    out
}

/// The same, with smaller letters where others than those of the document
/// are at hand and take more room.
fn fit(fonts: &Fonts, paras: Vec<Para>, frames: &[Frame]) -> Vec<Vec<Para>> {
    let known = |r: &Run| fonts.exact(&r.font, r.bold, r.italic).is_some();
    let mut made = deal(fonts, paras.clone(), frames);
    if paras.iter().flat_map(|p| &p.runs).all(|r| known(&r.0)) {
        return made;
    }
    let fits = |made: &[Vec<Para>]| {
        let Some(last) = frames.get(made.len() - 1) else { return true };
        let open = Frame { h: f32::MAX, ..last.clone() };
        let high = made.last().unwrap().iter().fold(0.0, |y, p| y + fill(fonts, p, &open, y).0 - p.lines.after.min(0.0));
        high <= last.h * 1.02 + 2.0 && made.iter().zip(frames).all(|(m, f)| m.iter().all(|p| longest(fonts, p) <= f.w - p.lines.left - p.lines.right))
    };
    let mut k = 1.0f32;
    while !fits(&made) && k > 0.5 {
        k -= 0.05;
        let mut small = paras.clone();
        small.iter_mut().flat_map(|p| &mut p.runs).for_each(|r| r.0.size *= k);
        made = deal(fonts, small, frames);
    }
    made
}

/// The width of the longest word of a paragraph.
fn longest(fonts: &Fonts, p: &Para) -> f32 {
    let (mut most, mut wide) = (0f32, 0f32);
    for (r, t) in &p.runs {
        let face = fonts.face(&r.font, r.bold, r.italic);
        for c in t.chars() {
            wide = if c.is_whitespace() { 0.0 } else { wide + fonts.glyph(&face, c, true).map_or(0.5, |g| g.2) * r.size };
            most = most.max(wide);
        }
    }
    most
}

/// How high a paragraph is that starts at `top` in a frame; and where it is
/// to be cut (the run and the place in it) when there is no room for all.
fn fill(fonts: &Fonts, p: &Para, frame: &Frame, top: f32) -> (f32, Option<(usize, usize)>) {
    let room = frame.h - top;
    let mut y = -p.lines.before.min(0.0);
    // The width of a line, and how far it moves down to have it.
    let line_at = |y: f32, h: f32| {
        let (x0, x1, down) = if frame.holes.is_empty() { (0.0, frame.w, 0.0) } else { around(&frame.holes, frame.w, top + y, h) };
        ((x1 - x0 - p.lines.left - p.lines.right).max(5.0), down)
    };
    let mut width = None;
    let (mut x, mut high) = (p.lines.first, 0f32);
    let (mut line, mut word) = ((0, 0), (0, 0));
    let mut wide = 0f32;
    for (i, (r, t)) in p.runs.iter().enumerate() {
        let face = fonts.face(&r.font, r.bold, r.italic);
        let tall = if p.lines.line < 0.0 { -p.lines.line } else { (face.ascent + face.descent + face.gap) * r.size * p.lines.line };
        high = high.max(tall);
        for (at, c) in t.char_indices() {
            let w = if c == '\t' { p.lines.tab - (x + wide).max(0.0) % p.lines.tab } else { fonts.glyph(&face, c, true).map_or(0.5, |g| g.2) * r.size };
            let most = *width.get_or_insert_with(|| {
                let (w, down) = line_at(y, tall);
                y += down;
                w
            });
            let over = c != ' ' && x + wide + w > most && x > 0.01;
            if c == '\n' || over {
                y += high;
                width = None;
                if y > room {
                    return (y, Some(line));
                }
                (line, x, high) = (if over { word } else { (i, at + 1) }, if over { 0.0 } else { -wide - w }, tall);
            }
            wide += w;
            if matches!(c, ' ' | '\n' | '-' | '\t') {
                x += wide;
                wide = 0.0;
                word = (i, at + c.len_utf8());
            }
        }
    }
    y += high;
    (y, (y > room).then_some(line))
}

fn write(s: &mut String, paras: &[Para]) {
    for p in paras {
        paragraph(s, &p.lines, &p.runs, p.runs.last().map(|r| &r.0).unwrap_or(&Run::default()));
    }
}

// ---------------------------------------------------------------------------
// Pages

/// A frame that text goes through: its size, and what the text goes around.
#[derive(Clone, Default)]
struct Frame {
    w: f32,
    h: f32,
    holes: Vec<Rect>,
}

/// What `Contents` says of a shape.
#[derive(Default)]
struct Item {
    /// Its text, and which of the frames of that it is.
    text: Option<(u32, u32)>,
    /// Width and height for text.
    size: (f32, f32),
    table: Option<Table>,
    /// What its text goes around.
    around: Vec<u32>,
}

#[derive(Clone, Default)]
struct Table {
    cols: Vec<f32>,
    rows: Vec<f32>,
    /// First and last row, first and last column.
    cells: Vec<[usize; 4]>,
}

impl Table {
    /// Sides of columns, then of rows, each with the size before it.
    fn sides(rows: usize, cols: usize, sides: &[(u32, u32)]) -> Table {
        let part = |r: std::ops::Range<usize>| sides.get(r).unwrap_or(&[]).iter().map(|s| points(s.1).max(1.0)).collect::<Vec<f32>>();
        let t = Table { cols: part(0..cols), rows: part(cols..cols.saturating_add(rows)), cells: Vec::new() };
        Table { cells: (0..t.rows.len() * t.cols.len()).map(|i| [i / t.cols.len(), i / t.cols.len(), i % t.cols.len(), i % t.cols.len()]).collect(), ..t }
    }
}

struct Sheet {
    items: Vec<u32>,
    master: Vec<u32>,
}

struct Book {
    size: (f32, f32),
    scheme: Scheme,
    items: HashMap<u32, Item>,
    sheets: Vec<Sheet>,
}

/// The document from version 2002 on: chunks of blocks, listed at its end.
fn new_book(d: &[u8]) -> Option<Book> {
    let at = u32_at(d, 0x1A) as usize;
    let end = blocks(d.get(at + 4..(at + u32_at(d, at) as usize).min(d.len()))?);
    let mut chunks: HashMap<u32, (u32, Vec<Block>)> = HashMap::new();
    let mut doc = None;
    for (i, b) in find(&end, 3)?.inner().into_iter().enumerate() {
        let b = b.inner();
        let (Some(kind), Some(at)) = (num(&b, 2), num(&b, 4).map(|v| v as usize)) else { continue };
        let body = d.get(at.saturating_add(4)..at.saturating_add(u32_at(d, at) as usize).min(d.len())).unwrap_or(&[]);
        if kind == 0x44 {
            doc = doc.or(Some(i as u32));
        }
        chunks.insert(i as u32, (kind, blocks(body)));
    }
    let doc = &chunks.get(&doc?)?.1;
    let pair = |b: &[Block]| num(b, 1).zip(num(b, 2)).map(|(w, h)| (points(w), points(h))).filter(|s| s.0 >= 10.0 && s.1 >= 10.0);
    // Where that is lost, the paper of the printer, or letters.
    let paper = || chunks.values().find(|c| c.0 == 0x4B).and_then(|c| find(&c.1, 2)).into_iter().flat_map(|b| b.inner()).filter_map(|b| pair(&find(&b.inner(), 2)?.inner())).last();
    let size = find(doc, 0x12).and_then(|b| pair(&b.inner())).or_else(paper).unwrap_or((612.0, 792.0));
    let scheme = chunks.values().find(|c| c.0 == 0x5C).and_then(|c| find(&c.1, 2)).map_or(Vec::new(), |b| b.inner().iter().map(|b| rgb(num(&b.inner(), 1).unwrap_or(0))).collect());
    let refs = |b: &[Block]| find(b, 2).map_or(Vec::new(), |b| b.inner().iter().map(|b| b.num()).collect::<Vec<u32>>());
    let mut items = HashMap::new();
    for (id, (kind, b)) in &chunks {
        let mut item = Item { text: num(b, 0x27).map(|t| (t, num(b, 0x28).unwrap_or(0))), size: (points(num(b, 0xAA).unwrap_or(0)), points(num(b, 0xAB).unwrap_or(0))), table: None, around: find(b, 0x47).map_or(Vec::new(), |b| b.inner().iter().map(|b| b.num()).collect()) };
        if *kind == 0x10 {
            let sides: Vec<(u32, u32)> = find(b, 0x6D).map_or(Vec::new(), |b| b.inner().iter().map(|b| b.inner()).map(|b| (num(&b, 1).unwrap_or(0), num(&b, 2).unwrap_or(0))).collect());
            let mut t = Table::sides(num(b, 0x66).unwrap_or(0).min(10_000) as usize, num(b, 0x67).unwrap_or(0).min(10_000) as usize, &sides);
            if let Some(c) = num(b, 0x6B).and_then(|c| chunks.get(&c)).and_then(|c| find(&c.1, 2)) {
                t.cells = c.inner().iter().map(|b| b.inner()).map(|b| [1, 2, 3, 4].map(|i| num(&b, i).unwrap_or(0) as usize)).collect();
            }
            item.table = Some(t);
        }
        items.insert(*id, item);
    }
    let pages = refs(doc);
    // The last four are no pages to see, such as that beside them all.
    let sheets = pages[..pages.len().saturating_sub(4)]
        .iter()
        .filter_map(|p| chunks.get(p).filter(|c| c.0 == 0x43 && num(&c.1, 0x10) != Some(3)))
        .map(|c| Sheet { items: refs(&c.1), master: num(&c.1, 0x0D).and_then(|m| chunks.get(&m)).map_or(Vec::new(), |m| refs(&m.1)) })
        .collect();
    Some(Book { size, scheme, items, sheets })
}

/// An object of versions 97 to 2000: its kind, box (in points from the
/// page's corner) and text.
struct Old {
    kind: u16,
    at: [f32; 4],
    text: u32,
    table: Option<Table>,
}

/// The document of versions 97 to 2000: records in a list of their places,
/// with the numbers of their parents.
fn old_book(d: &[u8], quill: bool) -> Option<(Book, HashMap<u32, Old>)> {
    let at = u32_at(d, 0x16) as usize;
    let n = u16_at(d, at) as usize;
    let mut places: Vec<(u32, usize)> = (0..n).filter_map(|i| d.get(at + 4 + 10 * i..at + 14 + 10 * i)).map(|e| (u16_at(e, 0) as u32, u32_at(e, 4) as usize)).filter(|p| p.1 + 2 <= d.len()).collect();
    places.sort_by_key(|p| p.1);
    let mut chunks: HashMap<u32, &[u8]> = HashMap::new();
    for (i, (id, from)) in places.iter().enumerate() {
        chunks.insert(*id, &d[*from..places.get(i + 1).map_or(d.len(), |n| n.1)]);
    }
    // Lists of numbers: how many there are and can be, and their size.
    let list = |b: &[u8], from: usize| (from..b.len().saturating_sub(9)).find(|p| u16_at(b, *p) > 0 && u16_at(b, p + 2) >= u16_at(b, *p) && u16_at(b, p + 4) == 2 && u32_at(b, p + 6) == 0 && p + 10 + 2 * u16_at(b, *p) as usize <= b.len()).map_or(Vec::new(), |p| (0..u16_at(b, p) as usize).map(|i| u16_at(b, p + 10 + 2 * i) as u32).collect::<Vec<u32>>());
    let doc = chunks.values().find(|b| u16_at(b, 0) == 0x15)?;
    let size = (i32_at(doc, 20) as f32 / EMU, i32_at(doc, 24) as f32 / EMU);
    let size = if size.0 >= 10.0 && size.1 >= 10.0 && size.0 < 10_000.0 && size.1 < 10_000.0 { size } else { (612.0, 792.0) };
    let pages = list(doc, 60);
    let mut old = HashMap::new();
    for (id, b) in &chunks {
        let kind = u16_at(b, 0);
        if kind > 0x0A || b.len() < 40 {
            continue;
        }
        let mid = if quill { 0 } else { MIDDLE };
        let at: [f32; 4] = std::array::from_fn(|i| i32_at(b, 6 + 4 * i).saturating_sub(mid) as f32 / EMU + if i % 2 == 0 { size.0 } else { size.1 } / 2.0);
        let sides: Vec<(u32, u32)> = if kind == 0x0A && quill { (0..u16_at(b, 116).min(5000) as usize).map(|i| (u32_at(b, 126 + 8 * i), u32_at(b, 130 + 8 * i))).collect() } else { Vec::new() };
        // Sides of rows begin again from the top.
        let cols = sides.windows(2).position(|w| w[1].0 < w[0].0).map_or(sides.len(), |p| p + 1);
        let table = (kind == 0x0A && quill).then(|| Table::sides(sides.len() - cols, cols, &sides));
        old.insert(*id, Old { kind, at, text: u16_at(b, if kind == 0x0A { 102 } else { 88 }) as u32, table });
    }
    let shown = |i: usize, b: &[u8]| if quill { u32_at(b, 20) != 0 } else { i >= 2 };
    let master = pages.get(1).and_then(|m| chunks.get(m)).map_or(Vec::new(), |b| list(b, 24));
    let sheets = pages.iter().enumerate().filter_map(|(i, p)| chunks.get(p).filter(|b| shown(i, b))).map(|b| Sheet { items: list(b, 24), master: master.clone() }).collect();
    let scheme = vec![[0; 3], [0, 0, 255], [255, 204, 0], [255, 102, 0], [204; 3], [0, 102, 255], [102, 51, 204], [255; 3]];
    Some((Book { size, scheme, items: HashMap::new(), sheets }, old))
}

struct Reader<'a> {
    book: Book,
    quill: Option<Quill<'a>>,
    fonts: Fonts,
    /// The frames that each text goes through.
    frames: HashMap<u32, Vec<Frame>>,
    /// Where shapes are on their pages, by their numbers.
    places: HashMap<u32, Rect>,
    /// The parts of the texts in them, by the page for those of one frame,
    /// which may have its number.
    dealt: HashMap<(u32, usize), Vec<Vec<Para>>>,
}

impl Reader<'_> {
    /// Finds the frames of the texts, and what they go around.
    fn frames(&mut self, shapes: &[(&Shape, [f32; 4])]) {
        // Only texts that start at the top of upright boxes do that here.
        let boxes: HashMap<u32, [f32; 4]> = shapes.iter().filter(|(x, _)| x.turn() == 0.0 && matches!(x.props.get(0x87), None | Some(0 | 3))).filter_map(|(x, at)| Some((number(x.data)?, *at))).collect();
        let mut all: HashMap<u32, Vec<(u32, Frame)>> = HashMap::new();
        for (id, i) in &self.book.items {
            let Some((text, part)) = i.text else { continue };
            let holes = boxes.get(id).map_or(Vec::new(), |at| {
                let (x, y) = (at[0] + INSET, at[1] + INSET);
                i.around.iter().filter_map(|o| self.places.get(o)).map(|r| Rect::new(r.x0 - x, r.y0 - y, r.x1 - x, r.y1 - y)).filter(|r| r.x0 < i.size.0 && r.x1 > 0.0 && r.y0 < i.size.1 && r.y1 > 0.0).collect()
            });
            all.entry(text).or_default().push((part, Frame { w: i.size.0 - 2.0 * INSET, h: i.size.1 - 2.0 * INSET, holes }));
        }
        self.frames = all
            .into_iter()
            .map(|(k, mut v)| {
                v.sort_by_key(|f| f.0);
                (k, v.into_iter().map(|f| f.1).collect())
            })
            .collect();
    }

    fn story(&mut self, id: u32, part: usize, page: usize) -> Vec<Para> {
        let Some((q, &(from, to, _))) = self.quill.as_ref().and_then(|q| Some((q, q.texts.get(&id)?))) else { return Vec::new() };
        let Some(frames) = self.frames.get(&id).filter(|f| f.iter().all(|f| f.w > 5.0 && f.h > 5.0)) else { return q.paragraphs(from, to, page) };
        let fonts = &self.fonts;
        let key = (id, if frames.len() > 1 { 0 } else { page });
        self.dealt.entry(key).or_insert_with(|| fit(fonts, q.paragraphs(from, to, page), frames)).get(part).cloned().unwrap_or_default()
    }

    fn table(&self, t: &Table, text: u32, at: [f32; 4], page: usize) -> String {
        let mut s = String::new();
        let (cols, rows) = (t.cols.len(), t.rows.len());
        if cols == 0 || rows == 0 || cols * rows > 100_000 {
            return s;
        }
        let w: f32 = t.cols.iter().sum();
        let _ = write!(s, "<graphicFrame><xfrm><off x=\"{}\" y=\"{}\"/><ext cx=\"{}\" cy=\"{}\"/></xfrm><graphic><graphicData><tbl><tblPr/><tblGrid>", emu(at[0]), emu(at[1]), emu(w), emu(at[3] - at[1]));
        for c in &t.cols {
            let _ = write!(s, "<gridCol w=\"{}\"/>", emu(*c));
        }
        s.push_str("</tblGrid>");
        let mut grid: Vec<Option<(usize, bool)>> = vec![None; cols * rows];
        for (i, c) in t.cells.iter().enumerate() {
            for r in c[0]..=c[1].min(rows - 1) {
                for k in c[2]..=c[3].min(cols - 1) {
                    grid[r * cols + k].get_or_insert((i, r == c[0] && k == c[2]));
                }
            }
        }
        let place = self.quill.as_ref().and_then(|q| Some((q, q.texts.get(&text)?)));
        for (r, line) in grid.chunks(cols).enumerate() {
            let _ = write!(s, "<tr h=\"{}\">", emu(t.rows[r]));
            for (k, cell) in line.iter().enumerate() {
                let _ = match cell {
                    Some((_, false)) => write!(s, "<tc {}=\"1\">", if r > 0 && grid[(r - 1) * cols + k].map(|c| c.0) == cell.map(|c| c.0) { "vMerge" } else { "hMerge" }),
                    Some((i, true)) => write!(s, "<tc gridSpan=\"{}\" rowSpan=\"{}\">", t.cells[*i][3].min(cols - 1) + 1 - k, t.cells[*i][1].min(rows - 1) + 1 - r),
                    None => write!(s, "<tc>"),
                };
                s.push_str("<txBody><bodyPr/>");
                let words = match (cell, place) {
                    (Some((i, true)), Some((q, (from, to, ends)))) => {
                        let start = if *i == 0 { *from } else { ends.get(i - 1).map_or(*to, |e| e + 1) };
                        // The last one has the end of the text.
                        q.paragraphs(start, ends.get(*i).map_or(*to, |e| *e).max(start), page)
                    }
                    _ => Vec::new(),
                };
                if words.is_empty() { s.push_str("<p/>") } else { write(&mut s, &words) }
                let _ = write!(s, "</txBody><tcPr marL=\"{0}\" marR=\"{0}\" marT=\"{0}\" marB=\"{0}\"/></tc>", 36_576);
            }
            s.push_str("</tr>");
        }
        s + "</tbl></graphicData></graphic></graphicFrame>"
    }
}

/// The number that the data of a shape gives (its record in `Contents`, or
/// its text).
fn number(d: Option<&[u8]>) -> Option<u32> {
    num(&blocks(d?.get(4..)?), 1)
}

pub fn is_publisher(c: &Cfb) -> bool {
    c.stream("Contents").is_some_and(|d| d.starts_with(&[0xE8, 0xAC]) && matches!(d.get(2), Some(0x22 | 0x2C)))
}

pub fn read(c: &Cfb) -> Result<Package> {
    let bad = || Error::Unsupported("this version of Publisher".into());
    let d = c.stream("Contents").ok_or_else(bad)?;
    let words = c.stream("Quill/QuillSub/CONTENTS").unwrap_or_default();
    let (title, author) = c.summary();
    let new = d.get(2) == Some(&0x2C);
    let (book, old) = if new { (new_book(&d).ok_or_else(bad)?, HashMap::new()) } else { old_book(&d, !words.is_empty()).ok_or_else(bad)? };
    let quill = Quill::read(&words, &book.scheme);
    let mut r = Reader { book, quill, fonts: Fonts::new(), frames: HashMap::new(), places: HashMap::new(), dealt: HashMap::new() };
    let size = r.book.size;
    let mut deck = Deck::new(size.0, size.1);
    (deck.title, deck.author) = (title, author);
    if new {
        let (stm, delay) = (c.stream("Escher/EscherStm").unwrap_or_default(), c.stream("Escher/EscherDelayStm").unwrap_or_default());
        shapes(&mut r, &stm, &delay, &mut deck);
    } else {
        let loose = if r.quill.is_none() { loose(&d) } else { Vec::new() };
        objects(&mut r, &old, loose, &mut deck);
    }
    if deck.len() == 0 {
        deck.page("", "", Some(size), true);
    }
    Ok(deck.finish())
}

/// For a shape and those in it, the colours of a fill that names only one:
/// it is between the two of the fill, as a property with all three.
fn middles(x: &Shape) -> Vec<Vec<u8>> {
    let p = &x.props;
    let one = p.data(0x197).filter(|d| u16_at(d, 0) == 1 && d.len() >= 14 && matches!(p.get(0x180), Some(4..=7))).map_or(Vec::new(), |d| {
        let (color, at) = (u32_at(d, 6), u32_at(d, 10).min(0x1_0000));
        let (fore, back) = (p.get(0x181).unwrap_or(0xFF_FFFF), p.get(0x183).unwrap_or(0xFF_FFFF));
        let stops = if p.int(0x18C).unwrap_or(0).abs() < 50 { [back, 0, color, 0x1_0000 - at, fore, 0x1_0000] } else { [fore, 0, color, at, back, 0x1_0000] };
        let head = [0x97, 0x81, 30, 0, 0, 0, 3, 0, 3, 0, 8, 0];
        head.into_iter().chain(stops.iter().flat_map(|v| v.to_le_bytes())).collect()
    });
    let kids = x.group.iter().flat_map(|g| &g.1).flat_map(middles);
    std::iter::once(one).chain(kids).collect()
}

/// Puts those in place, and pictures for patterns: `tile` makes one of a
/// pattern and its two colours.
fn fills<'a>(x: &mut Shape<'a>, middles: &mut std::slice::Iter<'a, Vec<u8>>, tile: &mut dyn FnMut(u32, [u32; 2]) -> Option<u32>) {
    if let Some(m) = middles.next().filter(|m| !m.is_empty()) {
        x.props.add(&escher::Record { instance: 1, kind: 0xF00B, body: m });
    }
    let colors = [0x181, 0x183].map(|i| x.props.get(i).unwrap_or(0xFF_FFFF));
    if let (Some(1), Some(n @ 1..), true) = (x.props.get(0x180), x.props.get(0x186), colors.iter().all(|c| c >> 24 & 0x10 == 0)) {
        if let Some(n) = tile(n, colors) {
            x.props.set(0x180, 2);
            x.props.set(0x186, n);
        }
    }
    for k in x.group.iter_mut().flat_map(|g| &mut g.1) {
        fills(k, middles, tile);
    }
}

/// A pattern (a bitmap of one bit) in two colours, the first where it is
/// white, as a larger tile.
fn pattern(d: &[u8], colors: [[u8; 3]; 2]) -> Option<Vec<u8>> {
    let (at, w, h) = (u32_at(d, 10) as usize, u32_at(d, 18) as usize, u32_at(d, 22) as usize);
    if !d.starts_with(b"BM") || u16_at(d, 28) != 1 || !(1..=64).contains(&w) || !(1..=64).contains(&h) {
        return None;
    }
    let row = w.div_ceil(32) * 4;
    let bits = d.get(at..at.checked_add(row * h)?)?;
    let (wide, high) = (w * 64usize.div_ceil(w), h * 64usize.div_ceil(h));
    let px: Vec<u8> = (0..wide * high)
        .flat_map(|i| {
            let (x, y) = (i % wide % w, h - 1 - i / wide % h);
            colors[(bits[y * row + x / 8] >> (7 - x % 8) & 1) as usize]
        })
        .collect();
    Some(crate::codec::png::encode_png(wide as u32, high as u32, 3, &px, 6))
}

/// The pages with the shapes of `Escher`.
fn shapes(r: &mut Reader, stm: &[u8], delay: &[u8], deck: &mut Deck) {
    // First what they have in common, then drawings with a number before
    // each.
    let mut usual = Props::default();
    let (mut pictures, mut drawings) = (Vec::new(), Vec::new());
    let mut p = 0;
    while p + 8 <= stm.len() {
        let kind = u16_at(stm, p + 2);
        if !matches!(kind, 0xF000 | 0xF002) || stm[p] & 15 != 15 {
            p += 1;
            continue;
        }
        let Some(rec) = records(&stm[p..]).next() else { break };
        if kind == 0xF000 {
            if let Some(o) = rec.child(0xF00B) {
                usual.add(&o);
            }
            pictures = rec.child(0xF001).map(|s| escher::blips(&s, delay)).unwrap_or_default();
        } else {
            drawings.push(escher::shapes(&rec, 0));
        }
        p += 8 + rec.body.len();
    }
    let scheme = r.book.scheme.clone();
    let middles: Vec<Vec<u8>> = drawings.iter().flatten().flat_map(middles).collect();
    let mut at = middles.iter();
    let mut made = HashMap::new();
    for x in drawings.iter_mut().flatten() {
        fills(x, &mut at, &mut |n, colors| {
            // Patterns have the numbers after those of the pictures.
            let next = pictures.len() as u32 + 1;
            let n = *made.entry((n, colors)).or_insert_with(|| if pictures.get(n as usize - 1).and_then(|p| p.as_deref()).and_then(|p| pattern(p, colors.map(|c| color(c, &scheme)))).map(|p| pictures.push(Some(p))).is_some() { next } else { 0 });
            Some(n).filter(|n| *n > 0)
        });
    }
    let pictures: Vec<Option<String>> = pictures.into_iter().map(|b| b.map(|b| deck.media(b))).collect();
    let paint = |v: u32| color(v, &scheme);
    let picture = |n: usize| n.checked_sub(1).and_then(|n| pictures.get(n)).cloned().flatten();
    let look = Look { color: &paint, picture: &picture };
    let (w, h) = r.book.size;
    let place = |x: &Shape| {
        let a = blocks(x.anchor.and_then(|a| a.get(4..)).unwrap_or(&[]));
        std::array::from_fn(|i| points(num(&a, i as u8 + 1).unwrap_or(0)) + if i % 2 == 0 { w } else { h } / 2.0)
    };
    // Those in groups are measured from them.
    fn all<'s, 'a>(x: &'s Shape<'a>, at: [f32; 4], out: &mut Vec<(&'s Shape<'a>, [f32; 4])>) {
        out.push((x, at));
        if let Some((g, items)) = &x.group {
            items.iter().for_each(|i| if let Some(c) = i.child_anchor { all(i, escher::inside(*g, at, c), out) });
        }
    }
    let mut every = Vec::new();
    drawings.iter().flatten().filter(|x| x.anchor.is_some()).for_each(|x| all(x, place(x), &mut every));
    for (x, [l, t, right, b]) in &every {
        if let Some(n) = number(x.data) {
            // With its distance to the text.
            let far = |i: u16| x.props.int(i).or(usual.int(i)).unwrap_or(0).clamp(0, 2_000_000) as f32 / EMU;
            r.places.insert(n, Rect::new(l - far(0x384), t - far(0x385), right + far(0x386), b + far(0x387)));
        }
    }
    r.frames(&every);
    fn complete<'a>(x: &mut Shape<'a>, usual: &Props<'a>) {
        let plain = x.picture().is_some() && x.props.get(0x1FF).is_none();
        x.props.inherit(usual);
        if plain {
            x.props.set(0x1FF, 0x8_0000);
        }
        if let Some((_, items)) = &mut x.group {
            items.iter_mut().for_each(|i| complete(i, usual));
        }
    }
    let size = r.book.size;
    let sheets = std::mem::take(&mut r.book.sheets);
    for (n, sheet) in sheets.iter().enumerate().take(5000) {
        let (mut back, mut out) = (String::new(), String::new());
        for set in [&sheet.master, &sheet.items] {
            for list in &drawings {
                let here = |x: &Shape| number(x.data).is_some_and(|i| set.contains(&i));
                // The ground of a page is a shape of its drawing.
                if let Some(b) = list.iter().find(|x| x.flags & 0x400 != 0).filter(|_| list.iter().any(here)) {
                    if b.props.flag(0x1BF, 4) == Some(true) {
                        back.clear();
                        let mut b = b.clone();
                        b.props.inherit(&usual);
                        escher::paint(&mut back, &b, &look, true, false);
                        back.truncate(back.find("<ln>").unwrap_or(back.len()));
                    }
                }
                for x in list.iter().filter(|x| x.flags & 0x400 == 0 && here(x)) {
                    let at: [f32; 4] = place(x);
                    let mut x = x.clone();
                    complete(&mut x, &usual);
                    if escher::art_text(&x).is_some() {
                        // Its fill is that of the letters.
                        x.props.set(0x1BF, 0x10_0000);
                        x.props.set(0x1FF, 0x8_0000);
                        x.props.set(0x87, 4);
                        x.props.set(0x85, 2);
                    }
                    if x.hidden() {
                        continue;
                    }
                    if let Some(letters) = arch(r, &x, at) {
                        out.push_str(&letters);
                        continue;
                    }
                    let r = std::cell::RefCell::new(&mut *r);
                    let mut text = |x: &Shape| body(&mut r.borrow_mut(), x, n + 1);
                    let mut object = |x: &Shape| {
                        let r = r.borrow();
                        let i = r.book.items.get(&number(x.data)?)?;
                        Some(r.table(i.table.as_ref()?, i.text?.0, at, n + 1))
                    };
                    out.push_str(&escher::plain_drawing(&x, at, &look, &mut text, &mut object));
                }
            }
        }
        deck.page(&back, &out, Some(size), true);
    }
}

/// Text art along the upper or lower half of the ellipse in its box: each
/// letter is a shape of its own, its middle on the curve.
fn arch(r: &Reader, x: &Shape, at: [f32; 4]) -> Option<String> {
    let (text, font, size, bold, italic) = escher::art_text(x).filter(|t| !t.0.contains(['\r', '\n']))?;
    // Where the curve starts, clockwise from the right; it ends as far on
    // the other side of the top.
    let start = match (x.kind, x.props.int(0x147)) {
        (144, a) => a.map_or(180.0, |a| (a as f32 / 65536.0 - 90.0).rem_euclid(360.0) + 90.0),
        (145, None) => 180.0,
        _ => return None,
    };
    if !(90.0..269.0).contains(&start) {
        return None;
    }
    let [l, t, right, b] = escher::xfrm(&mut String::new(), x, at);
    let (cx, cy, rx, ry) = ((l + right) / 2.0, (t + b) / 2.0, (right - l) / 2.0, (b - t) / 2.0);
    let down = if x.kind == 145 { -1.0 } else { 1.0 };
    let points: Vec<(f32, f32)> = (0..=400).map(|i| (start + (270.0 - start) * i as f32 / 200.0).to_radians()).map(|a| (rx * a.cos(), ry * a.sin() * down)).collect();
    let long = |p: &[(f32, f32)]| (p[1].0 - p[0].0).hypot(p[1].1 - p[0].1);
    let length: f32 = points.windows(2).map(long).sum();
    let face = r.fonts.face(&font, bold, italic);
    let letters: Vec<(char, f32)> = text.chars().map(|c| (c, r.fonts.glyph(&face, c, true).map_or(0.5, |g| g.2))).collect();
    let wide: f32 = letters.iter().map(|l| l.1).sum();
    if !(length > 0.0 && wide > 0.0) {
        return None;
    }
    let size = size.min(length / wide).clamp(1.0, 1000.0);
    let run = Run { font, size, bold, italic, color: Some(color(x.props.get(0x181).unwrap_or(0), &r.book.scheme)), ..Run::default() };
    let (sin, cos) = x.turn().to_radians().sin_cos();
    let mut s = String::new();
    let (mut step, mut before, mut done) = (0, 0.0, 0.0);
    for (c, w) in letters {
        let middle = (done + w / 2.0) / wide * length;
        done += w;
        while step + 2 < points.len() && before + long(&points[step..]) < middle {
            before += long(&points[step..]);
            step += 1;
        }
        if c.is_whitespace() {
            continue;
        }
        let ((ax, ay), (bx, by)) = (points[step], points[step + 1]);
        let part = ((middle - before) / long(&points[step..]).max(1e-6)).clamp(0.0, 1.0);
        let (px, py) = (ax + (bx - ax) * part, ay + (by - ay) * part);
        let turn = x.turn() + (by - ay).atan2(bx - ax).to_degrees();
        let (px, py) = (cx + px * cos - py * sin, cy + px * sin + py * cos);
        let _ = write!(
            s,
            "<sp><spPr><xfrm rot=\"{}\"><off x=\"{}\" y=\"{}\"/><ext cx=\"{}\" cy=\"{}\"/></xfrm><prstGeom prst=\"rect\"/><noFill/><ln><noFill/></ln></spPr><txBody><bodyPr tIns=\"0\" rIns=\"0\" bIns=\"0\" lIns=\"0\" anchor=\"ctr\" anchorCtr=\"1\" wrap=\"none\"/>",
            (turn.rem_euclid(360.0) * 60_000.0) as i64,
            emu(px - w * size / 2.0),
            emu(py - size / 2.0),
            emu(w * size),
            emu(size)
        );
        paragraph(&mut s, &Lines { align: "ctr", ..Lines::default() }, &[(run.clone(), c.to_string())], &run);
        s.push_str("</txBody></sp>");
    }
    Some(s)
}

/// The text in a shape.
fn body(r: &mut Reader, x: &Shape, page: usize) -> Option<String> {
    let mut s = format!("<txBody>{}", escher::body_props(x));
    if let Some((t, font, _, bold, italic)) = escher::art_text(x) {
        // It is as large as its box.
        let a = blocks(x.anchor.and_then(|a| a.get(4..)).unwrap_or(&[]));
        let side = |i: u8| (points(num(&a, i + 2).unwrap_or(0)) - points(num(&a, i).unwrap_or(0))).abs();
        let turned = (45.0..135.0).contains(&x.turn().rem_euclid(180.0));
        let (w, h) = if turned { (side(2), side(1)) } else { (side(1), side(2)) };
        let unit = |l: &str| longest(&r.fonts, &Para { lines: Lines::default(), runs: vec![(Run { font: font.clone(), size: 1.0, bold, italic, ..Run::default() }, l.replace(' ', "n"))] });
        let wide = t.split(['\r', '\n']).map(unit).fold(0.1, f32::max);
        let size = (w * 0.95 / wide).min(h * 0.8 / t.split(['\r', '\n']).count() as f32).clamp(4.0, 1000.0);
        let run = Run { font, size, bold, italic, color: Some(color(x.props.get(0x181).unwrap_or(0), &r.book.scheme)), ..Run::default() };
        for l in t.split(['\r', '\n']) {
            paragraph(&mut s, &Lines { align: "ctr", ..Lines::default() }, &[(run.clone(), l.to_string())], &run);
        }
        return Some(s + "</txBody>");
    }
    let text = number(x.text)?;
    let part = number(x.data).and_then(|i| r.book.items.get(&i)).and_then(|i| i.text).map_or(0, |t| t.1);
    let paras = r.story(text, part as usize, page);
    if paras.is_empty() {
        return None;
    }
    let holes = r.frames.get(&text).and_then(|f| f.get(part as usize)).map_or(&[][..], |f| &f.holes);
    if let Some(b) = s.strip_suffix("/>").filter(|_| !holes.is_empty()).map(str::to_string) {
        s = b + ">";
        for h in holes {
            let _ = write!(s, "<madeHole l=\"{}\" t=\"{}\" r=\"{}\" b=\"{}\"/>", h.x0, h.y0, h.x1, h.y1);
        }
        s.push_str("</bodyPr>");
    }
    write(&mut s, &paras);
    Some(s + "</txBody>")
}

/// The texts of version 97: one after the other, up to a form feed each.
fn loose(d: &[u8]) -> Vec<Vec<Para>> {
    let at = u32_at(d, 0x12) as usize;
    let text = d.get(u32_at(d, at.saturating_add(14)) as usize..u32_at(d, at.saturating_add(18)) as usize).unwrap_or(&[]);
    // Words of letters with accents only are Cyrillic.
    let page = if text.windows(3).any(|w| w.iter().all(|c| *c >= 0xC0)) { 1251 } else { 1252 };
    let run = Run { font: "Times New Roman".into(), size: 10.0, ..Run::default() };
    text.split(|c| *c == 12).map(|t| codepage::decode(page, t).replace("\r\n", "\r").trim_end_matches('\r').split('\r').map(|l| Para { lines: Lines::default(), runs: vec![(run.clone(), l.to_string())] }).collect()).collect()
}

/// The pages of versions 97 to 2000.
fn objects(r: &mut Reader, old: &HashMap<u32, Old>, loose: Vec<Vec<Para>>, deck: &mut Deck) {
    let mut loose = loose.into_iter();
    let sheets = std::mem::take(&mut r.book.sheets);
    for (n, sheet) in sheets.iter().enumerate().take(5000) {
        let mut out = String::new();
        for o in sheet.master.iter().chain(&sheet.items).filter_map(|i| old.get(i)) {
            if let Some(t) = &o.table {
                out.push_str(&r.table(t, o.text, o.at, n + 1));
                continue;
            }
            let words = match (&r.quill, o.kind) {
                (Some(_), 8) => r.story(o.text, 0, n + 1),
                (None, 0) => loose.next().unwrap_or_default(),
                _ => Vec::new(),
            };
            let shape = match o.kind {
                0 | 8 => "rect\"/><noFill/><ln><noFill/></ln>",
                5 => "rect\"/><noFill/><ln w=\"9525\"><solidFill><srgbClr val=\"000000\"/></solidFill></ln>",
                _ => continue,
            };
            let [l, t, right, b] = o.at;
            let _ = write!(out, "<sp><spPr><xfrm><off x=\"{}\" y=\"{}\"/><ext cx=\"{}\" cy=\"{}\"/></xfrm><prstGeom prst=\"{shape}</spPr>", emu(l), emu(t), emu(right - l), emu(b - t));
            if !words.is_empty() {
                let _ = write!(out, "<txBody><bodyPr anchor=\"t\" lIns=\"{0}\" tIns=\"{0}\" rIns=\"{0}\" bIns=\"{0}\"/>", 36_576);
                write(&mut out, &words);
                out.push_str("</txBody>");
            }
            out.push_str("</sp>");
        }
        deck.page("", &out, Some(r.book.size), true);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::AnyDocument;

    fn num2(v: &[u16]) -> Vec<u8> {
        v.iter().flat_map(|v| v.to_le_bytes()).collect()
    }

    fn num4(v: &[i32]) -> Vec<u8> {
        v.iter().flat_map(|v| v.to_le_bytes()).collect()
    }

    /// A block: a number, or others.
    fn one(id: u8, kind: u8, v: u32) -> Vec<u8> {
        [&[id, kind][..], &v.to_le_bytes()].concat()
    }

    fn many(id: u8, kind: u8, inner: &[Vec<u8>]) -> Vec<u8> {
        let b = inner.concat();
        [&[id, kind][..], &(b.len() as u32 + 4).to_le_bytes(), &b].concat()
    }

    #[test]
    fn blocks_and_colours() {
        let d = [vec![1, 0x0A], one(2, 0x22, 7), many(3, 0x8A, &[vec![4, 0x12, 5, 0], vec![6, 2]]), many(7, 0xC0, &[vec![65, 0]])].concat();
        let b = blocks(&d);
        assert_eq!((num(&b, 1), num(&b, 2), b.len()), (Some(1), Some(7), 4));
        assert_eq!((num(&find(&b, 3).unwrap().inner(), 4), num(&find(&b, 3).unwrap().inner(), 6)), (Some(5), Some(0)));
        (0..d.len()).for_each(|n| drop(blocks(&d[..n])));
        let scheme = vec![[0; 3], [1, 2, 3]];
        assert_eq!([0x0800_0001, 0xE0E4_0001, 0x0003_0201, 0x0800_0009].map(|v| color(v, &scheme)), [[1, 2, 3], [1, 2, 3], [1, 2, 3], [0; 3]]);
    }

    /// `Contents` of version 2002 and later with a page and its shape.
    fn contents() -> Vec<u8> {
        let mut d = vec![0xE8, 0xAC, 0x2C, 0];
        d.resize(0x40, 0);
        let size = many(0x12, 0x88, &[one(1, 0x20, 2_540_000), one(2, 0x20, 1_270_000)]);
        let refs = |v: &[u32]| many(2, 0xA0, &v.iter().map(|v| one(0, 0x70, *v)).collect::<Vec<_>>());
        let cell = |r: u32, c: u32, to: u32| many(0, 0x88, &[one(1, 0x20, r), one(2, 0x20, r), one(3, 0x20, c), one(4, 0x20, to)]);
        let side = |at: u32, n: u32| many(0, 0x88, &[one(1, 0x20, at), one(2, 0x20, n)]);
        let parts: Vec<(u32, Vec<Vec<u8>>)> = vec![
            (0x44, vec![refs(&[1, 2, 3, 4, 5, 6]), size]),
            (0x43, vec![one(0x10, 0x20, 3), refs(&[9])]),
            (0x43, vec![one(0x10, 0x20, 5), one(0x0D, 0x68, 1), refs(&[7])]),
            (0x43, vec![]),
            (0x43, vec![]),
            (0x43, vec![]),
            (0x43, vec![]),
            (0x10, vec![one(0x27, 0x20, 3), one(0x66, 0x20, 2), one(0x67, 0x20, 2), one(0x6B, 0x70, 8), many(0x6D, 0x90, &[side(127_000, 127_000), side(381_000, 254_000), side(63_500, 63_500), side(127_000, 63_500)])]),
            (0x63, vec![many(2, 0xA0, &[cell(0, 0, 1), cell(1, 0, 0), cell(1, 1, 1)])]),
        ];
        let mut list = Vec::new();
        for (kind, b) in parts {
            let b = b.concat();
            list.push(many(0, 0x88, &[[&[2, 0x18][..], &num2(&[kind as u16])].concat(), one(4, 0xB8, d.len() as u32)]));
            d.extend((b.len() as u32 + 4).to_le_bytes());
            d.extend(b);
        }
        let at = d.len() as u32;
        d[0x1A..0x1E].copy_from_slice(&at.to_le_bytes());
        let end = many(3, 0x90, &list);
        d.extend((end.len() as u32 + 4).to_le_bytes());
        d.extend(end);
        d
    }

    #[test]
    fn pages_and_tables() {
        let d = contents();
        let b = new_book(&d).unwrap();
        assert_eq!((b.size, b.sheets.len()), ((200.0, 100.0), 1));
        assert_eq!((b.sheets[0].items.as_slice(), b.sheets[0].master.as_slice()), (&[7][..], &[9][..]));
        let t = b.items[&7].table.clone().unwrap();
        assert_eq!((t.cols.as_slice(), t.rows.as_slice(), t.cells.len()), (&[10.0, 20.0][..], &[5.0, 5.0][..], 3));
        (0..d.len()).for_each(|n| drop(new_book(&d[..n])));
        let r = Reader { book: b, quill: None, fonts: Fonts::new(), frames: HashMap::new(), places: HashMap::new(), dealt: HashMap::new() };
        let x = r.table(&t, 3, [0.0, 0.0, 30.0, 10.0], 1);
        assert!(x.contains("<tc gridSpan=\"2\" rowSpan=\"1\">") && x.matches("hMerge").count() == 1 && x.matches("<tr ").count() == 2, "{x}");
    }

    /// The stream of texts: two of them, the second in italics and of a
    /// style of its own.
    fn quill() -> Vec<u8> {
        let text: Vec<u16> = "One\rtwo\rThree\r".encode_utf16().collect();
        let page = |ends: &[usize], looks: &[Vec<u8>]| {
            let mut p = num2(&[ends.len() as u16, 1, 0, 0]);
            p.extend(num4(&ends.iter().map(|e| 0x200 + 2 * *e as i32).collect::<Vec<_>>()));
            let mut at = 100;
            let mut tail = Vec::new();
            for l in looks {
                p.extend(num2(&[at as u16]));
                tail.extend((l.len() as u32 + 4).to_le_bytes());
                tail.extend(l);
                at = 100 + tail.len();
            }
            p.resize(100, 0);
            p.extend(tail);
            p.resize(512, 0);
            p
        };
        let chars = page(&[8, 14], &[one(0x0C, 0x22, 254_000), [vec![3, 0x0A], one(0x0C, 0x22, 127_000)].concat()]);
        let paras = page(&[4, 8, 14], &[[vec![4, 0x12, 2, 0x5A], one(0x34, 0x22, 2_438_401)].concat(), one(0x13, 0x22, 12_700), vec![0x19, 0x12, 1, 0]]);
        // Two styles: of characters and of paragraphs each.
        let styles = [one(0x0C, 0x22, 114_300), one(0x34, 0x22, 1_450_850), vec![2, 0x0A], vec![]];
        let mut places = Vec::new();
        let mut list = Vec::new();
        for s in &styles {
            places.push(4 * styles.len() as i32 + list.len() as i32);
            list.extend([&num2(&[0])[..], &(s.len() as u32 + 4).to_le_bytes(), s].concat());
        }
        let styles = [num4(&[0, 4, 0, 0, 0]), num4(&places), list].concat();
        let parts = [(b"TEXT", num2(&text)), (b"FDPP", paras), (b"FDPC", chars), (b"SYID", num4(&[9, 2, 5, 9])), (b"STRS", num4(&[2, 8, 255, 8, 6])), (b"STSH", styles)];
        let mut d = [&b"CHNKINK "[..], &[0; 16], &num2(&[0x1F8, 5]), &[255; 4]].concat();
        let mut at = 0x200;
        for (name, b) in &parts {
            d.extend([&num2(&[0x18])[..], *name, &[(*name == b"STSH") as u8, 0, 1, 0, 0, 0], *name, &num4(&[at, b.len() as i32])].concat());
            at += b.len() as i32;
        }
        d.resize(0x200, 0);
        parts.iter().for_each(|p| d.extend(&p.1));
        d
    }

    #[test]
    fn texts_and_their_looks() {
        let d = quill();
        let q = Quill::read(&d, &Vec::new()).unwrap();
        let (from, to, _) = &q.texts[&5];
        let p = q.paragraphs(*from, *to, 1);
        assert_eq!(p.iter().map(|p| p.runs[0].1.as_str()).collect::<Vec<_>>(), ["One", "two"]);
        assert_eq!((p[0].lines.align, p[1].lines.after, p[0].runs[0].0.size, p[0].runs[0].0.italic), ("ctr", -1.0, 20.0, false));
        let (from, to, _) = &q.texts[&9];
        let p = q.paragraphs(*from, *to, 1);
        assert_eq!((p.len(), p[0].runs[0].1.as_str(), p[0].runs[0].0.italic), (1, "Three", true));
        assert!(p[0].runs[0].0.bold && p[0].lines.line == 1.0);
        for n in (0..d.len()).step_by(3) {
            if let Some(q) = Quill::read(&d[..n], &Vec::new()) {
                q.texts.values().for_each(|t| drop(q.paragraphs(t.0, t.1, 1)));
            }
        }
    }

    #[test]
    fn looks_of_styles() {
        let d = quill();
        let mut q = Quill::read(&d, &Vec::new()).unwrap();
        // Without looks of its own a text has those of its style; a style
        // that names no size has the usual one.
        q.looks[0].clear();
        let p = q.paragraphs(0, 14, 1);
        let seen: Vec<_> = p.iter().map(|p| (p.runs[0].0.size, p.runs[0].0.bold, p.lines.line, p.lines.tab)).collect();
        assert_eq!(seen[0], (9.0, false, -24.0, 36.0));
        assert!((seen[1].2 - 1.19).abs() < 1e-4 && seen[1].0 == 9.0);
        assert_eq!(seen[2], (12.0, true, 1.0, 36.0));
        // Exact distances are not those of the letters.
        assert_eq!(fill(&Fonts::new(), &p[0], &Frame { w: 500.0, h: f32::MAX, holes: Vec::new() }, 0.0).0, 24.0);
    }

    #[test]
    fn patterns_and_fills() {
        // Stripes of 2 by 2, the upper row of which is black.
        let dib = [num4(&[40, 2, 2]), num2(&[1, 1]), num4(&[0, 8, 0, 0, 2, 2, 0xFF_FFFF, 0]), vec![0, 0, 0, 0, 0xC0, 0, 0, 0]].concat();
        let bmp = escher::dib(&dib).unwrap();
        let png = crate::codec::png::decode_png(&pattern(&bmp, [[1, 2, 3], [4, 5, 6]]).unwrap()).unwrap();
        assert_eq!((png.width, png.height), (64, 64));
        assert!((0..bmp.len()).all(|n| pattern(&bmp[..n], [[0; 3]; 2]).is_none()));
        // A gradient that names the colour between its two, and a pattern.
        let props = |v: &[(u16, u32)], data: &[u8]| [v.iter().flat_map(|(i, v)| [&i.to_le_bytes()[..], &v.to_le_bytes()].concat()).collect::<Vec<u8>>(), data.to_vec()].concat();
        let one = [num2(&[1, 4, 8]), num4(&[0x22, 0x4000])].concat();
        let a = props(&[(0x180, 7), (0x181, 0x11), (0x183, 0x33), (0x8197, 14)], &one);
        let b = props(&[(0x180, 1), (0x181, 5), (0x183, 6), (0x186, 1)], &[]);
        let record = |d: &[u8]| [&num2(&[0x43, 0xF00B])[..], &(d.len() as u32).to_le_bytes(), d].concat();
        let (a, b) = (record(&a), record(&b));
        let shape = |d| escher::shape(&escher::Record { instance: 0, kind: 0xF004, body: d });
        let mut v = [shape(&a), shape(&b)];
        let m: Vec<Vec<u8>> = v.iter().flat_map(middles).collect();
        let mut at = m.iter();
        let mut asked = Vec::new();
        for x in &mut v {
            fills(x, &mut at, &mut |n, c| {
                asked.push((n, c));
                Some(9)
            });
        }
        let t = v[0].props.data(0x197).unwrap();
        // From the second colour at its start to the first.
        assert_eq!((6..30).step_by(4).map(|p| u32_at(t, p)).collect::<Vec<_>>(), [0x33, 0, 0x22, 0xC000, 0x11, 0x1_0000]);
        assert_eq!((asked, v[1].props.get(0x180), v[1].props.get(0x186)), (vec![(1, [5, 6])], Some(2), Some(9)));
    }

    #[test]
    fn art_on_an_arch() {
        let r = Reader { book: new_book(&contents()).unwrap(), quill: None, fonts: Fonts::new(), frames: HashMap::new(), places: HashMap::new(), dealt: HashMap::new() };
        let word: Vec<u8> = "HI H\0".encode_utf16().flat_map(u16::to_le_bytes).collect();
        let options = [&num2(&[0x23, 0xF00B])[..], &(12 + word.len() as u32).to_le_bytes(), &0xC0C0u16.to_le_bytes(), &(word.len() as u32).to_le_bytes(), &0xC3u16.to_le_bytes(), &(20u32 << 16).to_le_bytes(), &word].concat();
        let mut x = escher::shape(&escher::Record { instance: 0, kind: 0xF004, body: &options });
        // Turn and middle of each letter.
        let letters = |x: &Shape| -> Option<Vec<[i64; 3]>> {
            let s = arch(&r, x, [100.0, 100.0, 300.0, 200.0])?;
            let number = |s: &str, k: &str| s.split_once(k).and_then(|s| s.1.split('"').next()?.parse::<i64>().ok()).unwrap();
            Some(s.split("<sp>").skip(1).map(|s| [number(s, "rot=\"") / 60_000, (number(s, " x=\"") + number(s, "cx=\"") / 2) / 12_700, (number(s, " y=\"") + number(s, "cy=\"") / 2) / 12_700]).collect())
        };
        assert_eq!(letters(&x), None);
        x.kind = 144;
        let up = letters(&x).unwrap();
        // The space takes room only; the first and the last mirror each other.
        assert_eq!(up.len(), 3);
        assert!(up[0][0] > 270 && up[2][0] < 90 && (up[0][0] + up[2][0] - 360).abs() <= 1, "{up:?}");
        assert!((up[0][1] + up[2][1] - 400).abs() <= 1 && up.iter().all(|l| (100..150).contains(&l[2])), "{up:?}");
        x.kind = 145;
        let down = letters(&x).unwrap();
        assert!(down[0][0] < 90 && down[2][0] > 270 && down.iter().all(|l| (150..=200).contains(&l[2])), "{down:?}");
        // A curve from the lower left; and none at all.
        x.kind = 144;
        x.props.set(0x147, 120 << 16);
        assert!(letters(&x).unwrap()[0][2] > 150);
        x.props.set(0x147, 270 << 16);
        assert_eq!(letters(&x), None);
    }

    #[test]
    fn texts_go_through_frames() {
        let fonts = Fonts::new();
        let run = Run { size: 10.0, ..Run::default() };
        let words = "word ".repeat(60);
        let p = Para { lines: Lines::default(), runs: vec![(run.clone(), words.clone()), (run, "end".into())] };
        let parts = deal(&fonts, vec![p.clone(), p], &[(60.0, 40.0), (60.0, 40.0), (60.0, 1000.0)].map(|(w, h)| Frame { w, h, holes: Vec::new() }));
        assert_eq!(parts.len(), 3);
        let all: String = parts.iter().flatten().flat_map(|p| &p.runs).map(|r| r.1.as_str()).collect();
        assert_eq!(all, format!("{words}end{words}end"));
        assert!(parts[0].iter().flat_map(|p| &p.runs).map(|r| r.1.len()).sum::<usize>() < 80);
    }

    #[test]
    fn text_goes_around_things() {
        // On the left at the top, on the right below, and in the middle.
        let holes = [Rect::new(-5.0, 0.0, 40.0, 20.0), Rect::new(60.0, 20.0, 110.0, 40.0), Rect::new(20.0, 50.0, 85.0, 70.0)];
        let at = |y: f32| around(&holes, 100.0, y, 10.0);
        assert_eq!((at(5.0), at(25.0)), ((40.0, 100.0, 0.0), (0.0, 60.0, 0.0)));
        // Too little room on both sides: below it. A little of one does not
        // count.
        assert_eq!((at(55.0), at(41.0), at(19.0)), ((0.0, 100.0, 15.0), (0.0, 100.0, 0.0), (0.0, 60.0, 0.0)));
        // A frame that is half covered has room for half the text.
        let fonts = Fonts::new();
        let p = Para { lines: Lines::default(), runs: vec![(Run { size: 10.0, ..Run::default() }, "word ".repeat(60))] };
        let frame = |holes: Vec<Rect>| Frame { w: 100.0, h: 100.0, holes };
        let first = |holes| deal(&fonts, vec![p.clone()], &[frame(holes), frame(Vec::new())])[0][0].runs[0].1.len() as f32;
        let part = first(vec![Rect::new(50.0, 0.0, 100.0, 100.0)]) / first(Vec::new());
        assert!((0.3..0.6).contains(&part), "{part}");
    }

    #[test]
    fn version_97() {
        // The document, two pages that are not shown, one that is and the
        // text on it.
        let doc = [num2(&[0x15, 0, 0, 0, 0, 0, 0, 0, 0, 0]), num4(&[2_540_000, 1_270_000]), vec![0; 40], num2(&[3, 3, 2, 0, 0, 2, 3, 4])].concat();
        let page = |list: &[u16]| [num2(&[0x14]), vec![0; 26], num2(&[list.len() as u16, list.len() as u16, 2, 0, 0]), num2(list)].concat();
        let at = |x: i32, y: i32| [MIDDLE + x * 12_700, MIDDLE + y * 12_700];
        let shape = [num2(&[0, 0, 0]), num4(&[at(-90, -40), at(90, 40)].concat()), vec![0; 80]].concat();
        let chunks = [(1u16, doc), (2, page(&[])), (3, page(&[])), (4, page(&[5])), (5, shape)];
        let mut d = vec![0xE8, 0xAC, 0x22, 0];
        d.resize(0x22, 0);
        let text = b"\xcf\xf0\xe8\xe2\xe5\xf2\r\n\x0c";
        let head = [vec![0; 14], num4(&[0x22 + 22, 0x22 + 22 + text.len() as i32])].concat();
        d.extend(&head);
        d.extend(text);
        let list = d.len();
        d[0x12..0x16].copy_from_slice(&0x22u32.to_le_bytes());
        d[0x16..0x1A].copy_from_slice(&(list as u32).to_le_bytes());
        d.extend(num2(&[5, 5]));
        let mut place = list + 4 + 50;
        for (id, b) in &chunks {
            d.extend([num2(&[*id, 1]), num4(&[place as i32]), num2(&[0])].concat());
            place += b.len();
        }
        chunks.iter().for_each(|c| d.extend(&c.1));
        let file = super::super::cfb::make(&[("Contents", &d)]);
        let doc = AnyDocument::from_bytes(file, "pub").unwrap();
        assert_eq!((doc.format(), doc.page_count(), doc.page_size(0)), ("PUB", 1, (200.0, 100.0)));
        assert_eq!(doc.text(0).trim(), "Привет");
        for n in (4..d.len()).step_by(5) {
            drop(old_book(&d[..n], false));
            drop(loose(&d[..n]));
        }
    }
}
