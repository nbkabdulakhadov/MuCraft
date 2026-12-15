//! WordPerfect 5.0 and 5.1 (also 5.2 for Windows): index blocks with
//! fonts and pictures, then the text with its codes.

use super::super::escher::{i16_at, u16_at, u32_at};
use super::super::package::Package;
use super::super::word::{Cell, Float, Line, LineHeight, Para, Spot, TabStop, Word};
use super::flow::{border, Flow};
use super::wp::{attribute, date, font_name, page, pt, set_look, shade, Heads};
use super::wpchars;
use crate::error::Result;
use std::collections::HashMap;

/// Lengths of the codes from C0 to CF.
const FIXED: [usize; 16] = [4, 9, 11, 3, 3, 5, 6, 7, 4, 5, 6, 6, 8, 10, 10, 12];

#[derive(Clone, Default)]
struct Column {
    width: f32,
    attrs: u32,
    just: u8,
}

struct Grid {
    place: (u8, f32),
    columns: Vec<Column>,
    pad: [f32; 4],
    /// Rows at the top that are repeated.
    headers: usize,
    rows: usize,
    open: bool,
    attrs: u32,
    height: Option<(f32, bool)>,
    /// Lines of the cells of this row and whether they are shaded.
    sides: Vec<([Option<Line>; 4], bool)>,
}

struct Reader<'a> {
    /// Names and sizes of the fonts.
    fonts: Vec<(String, f32)>,
    pictures: Vec<&'a [u8]>,
    f: Flow,
    attrs: u32,
    note: Option<bool>,
    /// Text that the program made stands for a code.
    number: bool,
    grid: Option<Grid>,
    heads: Heads,
    depth: u32,
}

fn text_of(d: &[u8], at: usize) -> String {
    d.get(at..).unwrap_or(&[]).iter().take_while(|b| **b != 0).map(|b| *b as char).collect()
}

pub fn read(d: &[u8]) -> Result<Package> {
    let body = (u32_at(d, 4) as usize).min(d.len());
    let mut packets: HashMap<u16, &[u8]> = HashMap::new();
    let mut pictures = Vec::new();
    let mut block = 16;
    for _ in 0..4096 {
        if u16_at(d, block) != 0xFFFB {
            break;
        }
        for i in 1..(u16_at(d, block + 2) as usize).min(64) {
            let e = block + i * 10;
            let (kind, size, at) = (u16_at(d, e), u32_at(d, e + 2) as usize, u32_at(d, e + 6) as usize);
            if kind == 8 {
                let mut p = at + 2 + 4 * u16_at(d, at) as usize;
                for k in 0..u16_at(d, at) as usize {
                    let n = u32_at(d, at + 2 + k * 4) as usize;
                    pictures.push(d.get(p..p.saturating_add(n).min(d.len())).unwrap_or(&[]));
                    p = p.saturating_add(n);
                }
            } else if let Some(v) = d.get(at..at.saturating_add(size)).filter(|_| kind != 0 && kind != 0xFFFF) {
                packets.entry(kind).or_insert(v);
            }
        }
        let next = u32_at(d, block + 6) as usize;
        if next <= block {
            break;
        }
        block = next;
    }
    let names = packets.get(&7).copied().unwrap_or(&[]);
    let (list, size_at) = match packets.get(&15) {
        Some(l) => (*l, 47),
        None => (packets.get(&2).copied().unwrap_or(&[]), 22),
    };
    let fonts = list.chunks_exact(86).map(|e| (text_of(names, u16_at(e, 18) as usize), u16_at(e, size_at) as f32 / 50.0)).collect();
    let mut r = Reader { fonts, pictures, f: Flow::new(page()), attrs: 0, note: None, number: false, grid: None, heads: Heads::default(), depth: 0 };
    r.font(0, 0.0);
    if let Some(codes) = packets.get(&3) {
        r.walk(codes);
    }
    r.walk(&d[body..]);
    r.close_table();
    Ok(r.f.finish())
}

fn line_kind(v: u16) -> Option<Line> {
    let (kind, w) = match v & 7 {
        1 => ("single", 0.75),
        2 => ("double", 0.5),
        3 => ("dashed", 0.75),
        4 => ("dotted", 0.75),
        5 => ("single", 2.0),
        6 => ("single", 4.0),
        _ => return None,
    };
    Some(Line { kind, ..border(w) })
}

impl<'a> Reader<'a> {
    fn font(&mut self, n: usize, size: f32) {
        let (name, own) = self.fonts.get(n).cloned().unwrap_or_default();
        if !name.is_empty() {
            font_name(&mut self.f, &name);
        }
        let size = if size > 0.0 { size } else { own };
        if size > 0.0 {
            self.f.look.size = size.min(200.0);
        }
        self.restyle();
    }

    fn restyle(&mut self) {
        set_look(&mut self.f.look, self.attrs | self.grid.as_ref().filter(|g| g.open).map_or(0, |g| g.attrs));
    }

    fn walk(&mut self, d: &'a [u8]) {
        if self.depth > 8 {
            return;
        }
        self.depth += 1;
        let mut p = 0;
        while let Some(&c) = d.get(p) {
            match c {
                0..0xC0 => {
                    let n = d[p..].iter().position(|c| !(0x20..0x7F).contains(c)).unwrap_or(d.len() - p);
                    if n > 0 {
                        if !self.number {
                            self.f.text(std::str::from_utf8(&d[p..p + n]).unwrap_or(""));
                        }
                        p += n;
                    } else {
                        self.single(c);
                        p += 1;
                    }
                }
                0xC0..=0xCF => {
                    let n = FIXED[c as usize - 0xC0];
                    let Some(b) = d.get(p..p + n).filter(|b| b[n - 1] == c) else {
                        p += 1;
                        continue;
                    };
                    p += n;
                    self.fixed(b);
                }
                _ => {
                    let n = u16_at(d, p + 2) as usize + 4;
                    let Some(b) = d.get(p..p + n).filter(|b| n >= 8 && b[n - 1] == c && b[n - 2] == b[1]) else {
                        p += 1;
                        continue;
                    };
                    p += n;
                    self.group(c, b[1], &b[4..n - 4]);
                }
            }
        }
        self.depth -= 1;
    }

    fn single(&mut self, c: u8) {
        match c {
            2 => self.f.field("PAGE", "1"),
            0x0A | 0x8C => self.f.enter(),
            0x0B | 0x0D => self.f.push(' '),
            0x0C => self.f.page_break(),
            0x81 => self.f.look.align = "both",
            0x82 => self.f.look.align = "left",
            0x88 | 0xAF | 0xB0 => self.f.columns(Vec::new()),
            0x8D => {
                if let Some(end) = self.note {
                    self.f.note_mark(end);
                }
            }
            0x93..=0x95 => self.f.push(' '),
            0xA0 => self.f.push('\u{A0}'),
            0xA9..=0xAB => self.f.push('-'),
            0xAC..=0xAE => self.f.push('\u{1F}'),
            _ => {}
        }
    }

    fn fixed(&mut self, b: &[u8]) {
        let v = |i: usize| (u16_at(b, i) != 0).then(|| pt(u16_at(b, i)));
        match b[0] {
            0xC0 if !self.number => self.f.push(wpchars::char_of(b[2], b[1]).unwrap_or(' ')),
            0xC1 => {
                let leader = if b[1] & 0x10 != 0 { "dot" } else { "" };
                let edges = b[1] & 0x20 != 0;
                let to = v(4).filter(|_| b.len() >= 9);
                match b[1] >> 6 {
                    0 if b[1] & 8 == 0 => self.f.tab(to, "left", leader),
                    0 => self.f.tab(to, "right", leader),
                    1 if edges => self.f.align("right", leader),
                    1 if b[1] & 8 != 0 => self.f.tab(to, "right", leader),
                    1 => self.f.tab(to, "decimal", leader),
                    2 => self.f.release(to),
                    _ if edges => self.f.align("center", leader),
                    _ => self.f.tab(to, "center", leader),
                }
            }
            0xC2 => self.f.indent(v(6), b[1] & 1 != 0),
            0xC3 | 0xC4 => {
                attribute(&mut self.attrs, b[1], b[0] == 0xC3);
                self.restyle();
            }
            _ => {}
        }
    }

    /// A function of variable length; `d` is what is between its lengths.
    fn group(&mut self, c: u8, sub: u8, d: &'a [u8]) {
        let byte = |i: usize| d.get(i).copied().unwrap_or(0);
        let word = |i: usize| u16_at(d, i);
        match (c, sub) {
            (0xD0, 1) => self.f.margins(Some(pt(word(4))), Some(pt(word(6)))),
            (0xD0, 2) if d.len() >= 4 => self.f.look.line = LineHeight::Times((word(2) as f32 / 256.0).clamp(0.2, 10.0)),
            (0xD0, 4) if d.len() >= 200 => {
                let n = &d[100..200];
                let shift = if d.len() >= 204 && !matches!(word(202), 0 | 0xFFFF) { self.f.look.left - pt(word(202)) } else { 0.0 };
                self.f.look.tabs = (0..40)
                    .map_while(|i| {
                        let at = u16_at(n, i * 2);
                        let kind = n[80 + i / 2] >> (4 - i % 2 * 4) & 15;
                        (at != 0xFFFF).then(|| TabStop { at: pt(at) + shift, align: ["left", "center", "right", "decimal"][(kind & 3) as usize], leader: if kind & 4 != 0 { "dot" } else { "" } })
                    })
                    .collect();
            }
            (0xD0, 5) => {
                self.heads.margin(&mut self.f, false, pt(word(4)));
                self.heads.margin(&mut self.f, true, pt(word(6)));
            }
            (0xD0, 6) => self.f.look.align = ["left", "both", "center", "right"][(byte(1) & 3) as usize],
            (0xD0, 7) => {
                let v = byte(d.len().saturating_sub(1));
                let hidden = |bit: u8| v >> bit & 1 != 0 || v & 1 != 0;
                let headers = v & 8 != 0;
                self.heads.suppress(&mut self.f, [hidden(4) || headers, hidden(5) || headers, hidden(6), hidden(7), hidden(1)]);
            }
            (0xD0, 8) => {
                let chars = self.f.look.chars.clone();
                self.heads.numbers(&mut self.f, byte(d.len().saturating_sub(1)), chars);
            }
            (0xD0, 0x0B) => {
                // The second half has the new form; its length and width
                // are the first two that can be those of paper.
                let n = &d[d.len() / 2..];
                let paper = 2400..=30000u16;
                let size = (0..n.len().saturating_sub(3)).map(|i| (u16_at(n, i), u16_at(n, i + 2))).find(|s| paper.contains(&s.0) && paper.contains(&s.1));
                if let Some((h, w)) = size {
                    let right = self.f.section().margin[1];
                    self.f.pages(|s| (s.width, s.height) = (pt(w), pt(h)));
                    self.f.margins(None, Some(right));
                }
            }
            (0xD1, 0) => self.f.look.chars.color = Some([byte(3), byte(4), byte(5)]).filter(|c| *c != [0; 3]),
            (0xD1, 1) if d.len() >= 28 => {
                let size = if d.len() >= 30 { word(28) } else { word(1) };
                self.font(byte(25) as usize, size as f32 / 50.0);
            }
            (0xD2, 1) if d.len() >= 102 => {
                let n = (byte(97) & 31) as usize;
                let v = |i: usize| pt(word(98 + i * 2));
                if n > 1 && n <= 24 {
                    self.f.columns((0..n).map(|i| ((v(i * 2 + 1) - v(i * 2)).max(10.0), if i + 1 < n { (v(i * 2 + 2) - v(i * 2 + 1)).max(0.0) } else { 0.0 })).collect());
                }
            }
            (0xD2, 0x0B) => self.define_table(d),
            (0xD3, 4) => {
                let n = (word(2) & 0x7FFF) as i32;
                let roman = word(2) & 0x8000 != 0 || d.len() >= 6 && byte(5) == 1;
                if self.f.at_top() {
                    self.f.pages(|s| {
                        s.first_number = Some(n);
                        s.number_format = if roman { "lowerRoman" } else { "decimal" };
                    });
                }
            }
            (0xD5, s @ 0..=3) => {
                let pages = match byte(7) {
                    1 => 3,
                    2 => 1,
                    4 => 2,
                    _ => 0,
                };
                let t = self.story(d.get(18..).filter(|_| pages != 0));
                self.heads.set(&mut self.f, s as usize, pages, t);
            }
            (0xD6, s @ (0 | 1)) if self.note.is_none() => {
                let at = if s == 1 { 7 } else { 4 + (byte(3) as usize + 1) * 2 + 9 };
                self.note = Some(s == 1);
                let t = self.story(d.get(at..));
                self.note = None;
                self.f.note(&t, s == 1);
            }
            (0xD8, 0) => self.f.text(&date(d)),
            // A number: what it showed.
            (0xD8, 1) => {
                let t = d.get(17..).unwrap_or(&[]);
                self.walk(t);
            }
            (0xD8, 2) => {
                // Characters over each other: the first that shows.
                if let Some(c) = overstrike(d.get(2..).unwrap_or(&[])) {
                    self.f.text(&c);
                }
            }
            (0xDA, 0..=4) => self.boxed(sub, d),
            (0xDA, s @ (5 | 6)) if d.len() >= 33 => {
                let (w, h, x, y) = (pt(word(4)), pt(word(6)), pt(word(8)), pt(word(10)));
                let ink = shade([0; 3], byte(32));
                let (w, h) = (w.max(0.5), h.max(0.5));
                self.f.begin();
                let b = Word::text_box(w, h, Some(ink), None, [0.0; 4], false, "");
                let down = if s == 6 { ("page", Spot::At(y)) } else { ("paragraph", Spot::At(self.f.look.chars.size * 0.8)) };
                let across = if x > 0.0 { ("page", Spot::At(x)) } else { ("column", Spot::Align(["left", "right", "center", "left"][(byte(3) & 3) as usize])) };
                self.f.w.float(w, h, &Float { across, down, wrap: "None", ..Float::default() }, &b);
            }
            (0xDC, 0) => self.cell(d),
            (0xDC, 1) | (0xDD, 1 | 3) => self.row(d),
            (0xDC, 2) | (0xDD, 2) => self.close_table(),
            _ => {}
        }
    }

    /// Text of its own, as paragraphs.
    fn story(&mut self, d: Option<&'a [u8]>) -> String {
        let Some(d) = d.filter(|_| self.depth < 5) else { return String::new() };
        let (attrs, grid) = (std::mem::take(&mut self.attrs), self.grid.take());
        self.f.enter_story();
        self.restyle();
        self.walk(d);
        self.close_table();
        (self.attrs, self.grid) = (attrs, grid);
        let t = self.f.leave_story();
        self.restyle();
        t
    }

    fn define_table(&mut self, d: &[u8]) {
        self.close_table();
        // The old values come first, with five bytes for each column.
        let at = 24 + 5 * u16_at(d, 2) as usize;
        let Some(n) = d.get(at..).filter(|n| n.len() >= 24) else { return };
        let count = u16_at(n, 2) as usize;
        if count == 0 || count > 32 || n.len() < 24 + count * 5 {
            return;
        }
        let columns = (0..count)
            .map(|i| Column { width: pt(u16_at(n, 24 + i * 2)).max(4.0), attrs: u16_at(n, 24 + count * 2 + i * 2) as u32, just: [0, 1, 2, 3, 4, 0, 0, 0][(n[24 + count * 4 + i] & 7) as usize] })
            .collect();
        let v = |i: usize| pt(u16_at(n, i));
        self.grid = Some(Grid { place: (n[0] & 7, v(22)), columns, pad: [v(12), (v(10) - 0.8).max(0.0), v(14), v(8)], headers: u16_at(n, 16) as usize, rows: 0, open: false, attrs: 0, height: None, sides: Vec::new() });
    }

    fn close_table(&mut self) {
        if let Some(g) = self.grid.take().filter(|g| g.open) {
            self.f.end_row(g.height, g.rows <= g.headers);
            self.f.end_table();
            self.restyle();
        }
    }

    fn row(&mut self, d: &[u8]) {
        let Some(g) = self.grid.as_mut() else { return self.f.enter() };
        if !g.open {
            let (l, r) = (self.f.look.left, self.f.look.right);
            let mut widths: Vec<f32> = g.columns.iter().map(|c| c.width).collect();
            let total: f32 = widths.iter().sum();
            let left = match g.place.0 {
                1 => r - total,
                2 => (l + r - total) / 2.0,
                3 => {
                    widths.iter_mut().for_each(|w| *w *= (r - l) / total);
                    l
                }
                4 => g.place.1,
                _ => l,
            };
            self.f.table(left, widths, g.pad);
            g.open = true;
        } else {
            self.f.end_row(g.height, g.rows <= g.headers);
        }
        g.rows += 1;
        // Old height and lines, then the new ones.
        let old = (d.get(3).copied().unwrap_or(0) & 0x7F) as usize;
        let n = d.get(4 + old..).unwrap_or(&[]);
        let flags = n.first().copied().unwrap_or(2);
        let h = pt(u16_at(n, 1));
        g.height = (flags & 2 == 0 && h > 0.0).then_some((h, true));
        g.sides.clear();
        let size = n.get(3).copied().unwrap_or(0);
        let list = n.get(4..).unwrap_or(&[]);
        let list = &list[..list.len().min((size & 0x7F) as usize)];
        let mut times = 1;
        for v in list.chunks_exact(2).map(|v| u16_at(v, 0)) {
            if v & 0x8000 != 0 {
                times = (v & 0x7FFF).min(32);
                continue;
            }
            let s = ([line_kind(v), line_kind(v >> 11), line_kind(v >> 8), line_kind(v >> 3)], v & 0x4000 != 0);
            g.sides.extend(std::iter::repeat_n(s, times as usize));
            times = 1;
        }
    }

    fn cell(&mut self, d: &[u8]) {
        let byte = |i: usize| d.get(i).copied().unwrap_or(0);
        if self.grid.as_ref().is_some_and(|g| !g.open) {
            self.row(&[]);
        }
        let Some(g) = self.grid.as_mut() else { return self.f.tab(None, "left", "") };
        let col = g.columns.get(self.f.column()).cloned().unwrap_or_default();
        let flags = byte(0);
        let just = if flags & 1 != 0 { [0, 1, 2, 3, 4, 0, 0, 0][(byte(10) & 7) as usize] } else { col.just };
        g.attrs = if flags & 2 != 0 { u16_at(d, 8) as u32 } else { col.attrs };
        let span = (byte(2) & 63).max(1) as usize;
        let mut cell = Cell { span, merge: if byte(2) & 0x80 != 0 { Some(false) } else { (byte(3) > 1).then_some(true) }, ..Cell::default() };
        cell.valign = ["", "bottom", "center", ""][(flags >> 2 & 3) as usize];
        let at = self.f.column();
        if let Some(s) = g.sides.get(at) {
            cell.borders = s.0;
            if let Some(e) = g.sides.get(at + span - 1) {
                cell.borders[1] = e.0[1];
            }
            cell.shade = s.1.then_some([0xE6; 3]);
        }
        self.f.cell(cell);
        self.f.look.align = ["left", "both", "center", "right", "right"][just as usize];
        self.restyle();
    }

    /// A box with a picture, text or an equation.
    fn boxed(&mut self, sub: u8, d: &'a [u8]) {
        let word = |i: usize| u16_at(d, i);
        let v = |i: usize| pt(word(i));
        if d.len() < 117 || self.depth > 4 {
            return;
        }
        let (place, align, kind) = (d[2], d[3], d[48]);
        let (w, h, x, y) = (v(4).max(1.0), v(6).max(1.0), v(8), v(10));
        let inner = (v(20), v(22), v(24), v(26));
        let caption = word(115) as usize;
        let (caption, text) = d[117..].split_at(caption.min(d.len() - 117));
        let shown = (d[49..].iter().take(21).take_while(|b| **b != 0).count() > 0 || kind >= 0x80).then(|| self.pictures.get(word(109) as usize).copied()).flatten().filter(|p| !p.is_empty());
        let (attrs, grid) = (std::mem::take(&mut self.attrs), self.grid.take());
        self.f.enter_box(w);
        self.restyle();
        match kind {
            8 => {
                self.f.w.raw(&super::equation::wordperfect(&plain(text)));
                self.f.look.align = "center";
                self.f.enter();
            }
            0x10 | 0x11 => {
                self.walk(text);
                self.close_table();
                if self.f.in_para() {
                    self.f.enter();
                }
            }
            _ => {
                let (pw, ph) = ((w - inner.0 - inner.1).max(1.0), (h - inner.2 - inner.3).max(1.0));
                if let Some(p) = shown {
                    // Its own graphics are kept without their header.
                    let mut file = if kind == 0x80 && !p.starts_with(b"\xFFWPC") { b"\xFFWPC\x10\0\0\0\x01\x16\x01\0\0\0\0\0".to_vec() } else { Vec::new() };
                    file.extend_from_slice(p);
                    let id = self.f.w.media(file);
                    self.f.w.inline(pw, ph, &Word::picture(id, pw, ph, [0.0; 4], 0.0));
                    let chars = self.f.look.chars.clone();
                    self.f.w.para(&Para { left: inner.0, before: inner.2, ..Para::default() }, &chars);
                }
            }
        }
        if !caption.is_empty() {
            self.walk(caption);
            if self.f.in_para() {
                self.f.enter();
            }
        }
        let t = self.f.leave_story();
        (self.attrs, self.grid) = (attrs, grid);
        self.restyle();
        self.f.begin();
        let b = Word::text_box(w, h, None, None, [0.0; 4], true, &t);
        let width = self.f.look.right - self.f.look.left;
        let wrap = if align & 0x80 != 0 { "None" } else { "Square" };
        let wide = wrap != "None" && (w > width * 0.8 || sub == 4);
        let side = ["left", "right", "center", "left"][(align & 3) as usize];
        let across = if x > 0.0 { ("page", Spot::At(x)) } else { ("column", Spot::Align(side)) };
        match place & 3 {
            2 => self.f.w.inline(w, h, &b),
            _ if wide => self.f.block(if x > 0.0 { x } else { self.f.look.left }, w, h, b),
            1 => {
                let down = if y > 0.0 { ("page", Spot::At(y)) } else { ("margin", Spot::Align(["top", "top", "center", "bottom", "top", "top", "top", "top"][(place >> 2 & 7) as usize])) };
                self.f.w.float(w, h, &Float { across, down, wrap, ..Float::default() }, &b);
            }
            _ => self.f.w.float(w, h, &Float { across, down: ("paragraph", Spot::At(i16_at(d, 30).max(0) as f32 * 0.06)), wrap, ..Float::default() }, &b),
        }
    }
}

/// The characters of text without its codes.
fn plain(d: &[u8]) -> String {
    let mut s = String::new();
    let mut p = 0;
    while let Some(&c) = d.get(p) {
        p += match c {
            0x20..0x7F => {
                s.push(c as char);
                1
            }
            0x0A | 0x0D | 0xA0 => {
                s.push(' ');
                1
            }
            0xA9..=0xAB => {
                s.push('-');
                1
            }
            0xC0 => {
                if let Some(b) = d.get(p..p + 4) {
                    s.extend(wpchars::char_of(b[2], b[1]));
                }
                4
            }
            0xC1..=0xCF => FIXED[c as usize - 0xC0],
            // Equations keep their text in a function of its own.
            0xDF => {
                let n = u16_at(d, p + 2) as usize + 4;
                let (at, size) = (u16_at(d, p + 8) as usize, u16_at(d, p + 10) as usize);
                if let Some(t) = d.get(p + 12 + at..p + 12 + at + size) {
                    s.push_str(&plain_flat(t));
                }
                n
            }
            0xD0.. => u16_at(d, p + 2) as usize + 4,
            _ => 1,
        };
    }
    s
}

fn plain_flat(d: &[u8]) -> String {
    if d.contains(&0xDF) { String::new() } else { plain(d) }
}

fn overstrike(d: &[u8]) -> Option<String> {
    let s = plain(d);
    let mut c = s.chars();
    let first = c.next()?;
    Some(first.to_string())
}
