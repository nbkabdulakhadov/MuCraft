//! WordPerfect 6 to X9: a table of packets (fonts, styles, notes, boxes),
//! then the text with its codes.

use super::super::escher::{i16_at, u16_at, u32_at};
use super::super::package::Package;
use super::super::word::{Cell, Float, Line, LineHeight, Para, Spot, TabStop, Word};
use super::flow::{border, Flow};
use super::wp::{attribute, font_name, page, pt, set_look, shade, Heads};
use super::wpchars;
use crate::error::Result;

struct Packet<'a> {
    kind: u8,
    data: &'a [u8],
}

#[derive(Clone, Default)]
struct Column {
    width: f32,
    gutters: (f32, f32),
    attrs: u32,
    just: u8,
}

struct Grid {
    place: (u8, f32),
    columns: Vec<Column>,
    /// Lines between cells, and around the table.
    line: Option<Line>,
    outer: [Option<Line>; 4],
    open: bool,
    attrs: u32,
    /// Height and whether it is repeated of the open row.
    row: (Option<(f32, bool)>, bool),
    /// For each cell the columns it covers, the sides that have no line,
    /// and those that have one of their own.
    sides: Vec<Vec<(usize, usize, [bool; 4], [bool; 4])>>,
}

/// A line between two cells is there only if neither says no, unless one
/// of them has its own.
fn settle(rows: &mut [super::super::word::Row], sides: &[Vec<(usize, usize, [bool; 4], [bool; 4])>]) {
    for (i, r) in sides.iter().enumerate() {
        for (k, a) in r.iter().enumerate() {
            let mut clear = |row: usize, k: usize, side: usize| {
                if let Some(c) = rows.get_mut(row).and_then(|r| r.cells.get_mut(k)) {
                    c.borders[side] = None;
                }
            };
            if let Some(b) = r.get(k + 1).filter(|b| (a.2[1] || b.2[3]) && !a.3[1] && !b.3[3]) {
                let _ = b;
                clear(i, k, 1);
                clear(i, k + 1, 3);
            }
            for (j, b) in sides.get(i + 1).into_iter().flatten().enumerate().filter(|(_, b)| b.0 < a.0 + a.1 && a.0 < b.0 + b.1) {
                if (a.2[2] || b.2[0]) && !a.3[2] && !b.3[0] {
                    clear(i, k, 2);
                    clear(i + 1, j, 0);
                }
            }
        }
    }
}

struct Reader<'a> {
    packets: Vec<Packet<'a>>,
    f: Flow,
    attrs: u32,
    /// Within text that was deleted, or that only shows a number.
    deleted: u32,
    number: bool,
    note: Option<bool>,
    grid: Option<Grid>,
    heads: Heads,
    depth: u32,
}

/// A code with its parts.
struct Code<'a> {
    group: u8,
    sub: u8,
    ids: Vec<usize>,
    /// What the writer needs, and what it can work out again.
    data: &'a [u8],
    more: &'a [u8],
}

pub fn read(d: &[u8]) -> Result<Package> {
    let body = (u32_at(d, 4) as usize).min(d.len());
    let index = u16_at(d, 14) as usize;
    let count = u16_at(d, index + 2) as usize;
    let mut packets = vec![Packet { kind: 0, data: &[] }];
    for e in d.get(index + 14..).unwrap_or(&[]).chunks_exact(14).take(count.saturating_sub(1)) {
        let (size, at) = (u32_at(e, 6) as usize, u32_at(e, 10) as usize);
        packets.push(Packet { kind: e[1], data: d.get(at..at.saturating_add(size).min(d.len())).unwrap_or(&[]) });
    }
    let mut r = Reader { packets, f: Flow::new(page()), attrs: 0, deleted: 0, number: false, note: None, grid: None, heads: Heads::default(), depth: 0 };
    // The font that a document starts with is the first one.
    if let Some(i) = r.packets.iter().position(|p| p.kind == 0x55) {
        r.font(i, 0.0);
    }
    r.walk(&d[body..]);
    r.close_table();
    Ok(r.f.finish())
}

fn word_text(d: &[u8]) -> String {
    d.chunks_exact(2).take_while(|c| c[0] != 0 || c[1] != 0).filter_map(|c| wpchars::char_of(c[1], c[0])).collect()
}

/// The line that a style of lines describes.
fn line_of(d: &[u8]) -> Option<Line> {
    let n = *d.get(15)?;
    let width = pt(u16_at(d, 13));
    if n == 0 || width <= 0.0 {
        return None;
    }
    let c = d.get(23..27).map_or([0; 3], |c| shade([c[0], c[1], c[2]], c[3]));
    Some(Line { kind: if n > 1 { "double" } else { "single" }, color: c, ..border(if n > 1 { width / 3.0 } else { width }) })
}

impl<'a> Reader<'a> {
    fn packet(&self, id: Option<&usize>, kind: u8) -> Option<&'a [u8]> {
        self.packets.get(*id?).filter(|p| p.kind == kind && !p.data.is_empty()).map(|p| p.data)
    }

    /// The text blocks of a packet.
    fn block(&self, id: usize) -> Option<&'a [u8]> {
        let d = self.packet(Some(&id), 8)?;
        let n = u16_at(d, 0) as usize;
        let at = u32_at(d, 2) as usize;
        let size: usize = (0..n.min(64)).map(|i| u32_at(d, 6 + i * 4) as usize).fold(0, |a, b| a.saturating_add(b));
        d.get(at..at.saturating_add(size).min(d.len()))
    }

    fn font(&mut self, id: usize, size: f32) {
        if let Some(d) = self.packet(Some(&id), 0x55) {
            let n = u16_at(d, 22) as usize;
            let name = d.get(24..24 + n).map(word_text).unwrap_or_default();
            if !name.is_empty() {
                font_name(&mut self.f, &name);
            }
        }
        if size > 0.0 {
            self.f.look.size = size;
        }
        self.restyle();
    }

    fn restyle(&mut self) {
        set_look(&mut self.f.look, self.attrs | self.grid.as_ref().filter(|g| g.open).map_or(0, |g| g.attrs));
    }

    /// Goes through text with codes.
    fn walk(&mut self, d: &'a [u8]) {
        if self.depth > 8 {
            return;
        }
        self.depth += 1;
        let mut p = 0;
        while let Some(&c) = d.get(p) {
            let shown = self.deleted == 0 && !self.number;
            match c {
                0x80..=0xCF => {
                    if shown {
                        self.single(c);
                    }
                    p += 1;
                }
                0xD0..=0xEF => {
                    let n = u16_at(d, p + 2) as usize;
                    let Some(b) = d.get(p..p.saturating_add(n)).filter(|b| b.len() >= 8 && b[n - 1] == c) else {
                        p += 1;
                        continue;
                    };
                    p += n;
                    let mut q = 5;
                    let mut ids = Vec::new();
                    if b[4] & 0x80 != 0 {
                        let k = b[5] as usize;
                        ids = (0..k).map(|i| u16_at(b, 6 + i * 2) as usize).collect();
                        q = 6 + k * 2;
                    }
                    let size = u16_at(b, q) as usize;
                    let rest = b.get(q + 2..n - 3).unwrap_or(&[]);
                    let (data, more) = rest.split_at(size.min(rest.len()));
                    let code = Code { group: c, sub: b[1], ids, data, more };
                    if self.number {
                        self.number = !matches!((c, b[1]), (0xDA, s) | (0xD7, s) if s % 2 == 1);
                    } else if self.deleted == 0 {
                        self.code(&code);
                    }
                }
                0xF0..=0xFF => {
                    let n = [4, 5, 3, 3, 3, 3, 4, 4, 4, 5, 5, 6, 6, 8, 8, 1][c as usize - 0xF0];
                    let Some(b) = d.get(p..p + n).filter(|b| b[n - 1] == c && n > 1) else {
                        p += 1;
                        continue;
                    };
                    p += n;
                    match c {
                        0xF1 if b[1] == 0 => self.deleted += 1,
                        0xF1 if b[1] == 1 => self.deleted = self.deleted.saturating_sub(1),
                        0xF0 if shown => {
                            if let Some(c) = wpchars::char_of(b[2], b[1]) {
                                self.f.push(c);
                            }
                        }
                        0xF2 | 0xF3 if self.deleted == 0 => {
                            attribute(&mut self.attrs, b[1], c == 0xF2);
                            self.restyle();
                        }
                        _ => {}
                    }
                }
                _ => {
                    let n = d[p..].iter().position(|c| !(0x21..0x7F).contains(c)).unwrap_or(d.len() - p).max(1);
                    if shown {
                        if c > 0x20 {
                            self.f.text(std::str::from_utf8(&d[p..p + n]).unwrap_or(""));
                        } else if let Some(c) = wpchars::short(c) {
                            self.f.push(c);
                        }
                    }
                    p += n;
                }
            }
        }
        self.depth -= 1;
    }

    fn single(&mut self, c: u8) {
        match c {
            0x80 => self.f.push(' '),
            0x81 => self.f.push('\u{A0}'),
            0x82 => self.f.push('\u{1F}'),
            0x84 => self.f.push('-'),
            0xB7..=0xCF => self.end(0xD0 - c, &Code { group: 0xD0, sub: 0, ids: Vec::new(), data: &[], more: &[] }),
            _ => {}
        }
    }

    /// The ends of lines, columns, pages, cells and rows.
    fn end(&mut self, kind: u8, c: &Code) {
        match kind {
            1..=3 => self.f.push(' '),
            4..=6 => self.f.enter(),
            7 | 8 => self.f.column_break(),
            9 => self.f.page_break(),
            10 => self.cell(c, false),
            11..=16 => self.cell(c, true),
            17..=19 => self.close_table(),
            _ => {}
        }
    }

    fn code(&mut self, c: &Code<'a>) {
        let d = c.data;
        let byte = |i: usize| d.get(i).copied().unwrap_or(0);
        let at = |i: usize| pt(u16_at(d, i));
        let signed = |i: usize| i16_at(d, i) as f32 * 0.06;
        match (c.group, c.sub) {
            (0xD0, s) => self.end(s, c),
            (0xD1, 0) => self.heads.margin(&mut self.f, false, at(0)),
            (0xD1, 1) => self.heads.margin(&mut self.f, true, at(0)),
            (0xD1, 2) => {
                let hidden = |bit: u8| byte(0) >> bit & 1 != 0;
                self.heads.suppress(&mut self.f, [hidden(2), hidden(3), hidden(4), hidden(5), hidden(1) || hidden(0)]);
            }
            (0xD1, 3) => {
                let size = u16_at(d, 5) as f32 / 50.0;
                self.f.enter_story();
                if let Some(id) = c.ids.first() {
                    self.font(*id, size);
                }
                let chars = self.f.look.chars.clone();
                self.f.leave_story();
                self.heads.numbers(&mut self.f, byte(7), chars);
            }
            (0xD1, 0x11) => {
                let (h, w) = (at(3), at(5));
                if h > 72.0 && w > 72.0 {
                    let right = self.f.section().margin[1];
                    self.f.pages(|s| (s.width, s.height) = (w, h));
                    self.f.margins(None, Some(right));
                }
            }
            (0xD2, 0) => self.f.margins(Some(at(0)), None),
            (0xD2, 1) => self.f.margins(None, Some(at(0))),
            (0xD2, 2) => {
                let n = byte(5) as usize;
                let width = {
                    let s = self.f.section();
                    s.width - s.margin[1] - s.margin[3]
                };
                let parts: Vec<(bool, f32)> = d.get(6..).unwrap_or(&[]).chunks_exact(3).map(|e| (e[0] == 0, u16_at(e, 1) as f32)).collect();
                let fixed: f32 = parts.iter().filter(|p| !p.0).map(|p| p.1 * 0.06).sum();
                let size = |i: usize| parts.get(i).map_or(0.0, |p| if p.0 { p.1 / 65536.0 * (width - fixed) } else { p.1 * 0.06 });
                self.f.columns(if n > 1 && n <= 24 { (0..n).map(|i| (size(i * 2), size(i * 2 + 1))).collect() } else { Vec::new() });
            }
            (0xD3, 1) if d.len() >= 4 => self.f.look.line = LineHeight::Times((u32_at(d, 0) as f32 / 65536.0).clamp(0.2, 10.0)),
            (0xD3, 4) => {
                let shift = if byte(0) & 1 != 0 { self.f.look.left - at(1) } else { 0.0 };
                let mut tabs: Vec<TabStop> = Vec::new();
                for e in d.get(4..).unwrap_or(&[]).chunks_exact(3).take(byte(3) as usize) {
                    let v = pt(u16_at(e, 1));
                    if e[0] & 0x80 != 0 {
                        let Some(last) = tabs.last().cloned() else { continue };
                        tabs.extend((1..=e[0] & 0x7F).map(|i| TabStop { at: last.at + v * i as f32, ..last.clone() }));
                    } else {
                        tabs.push(TabStop { at: v + shift, align: ["left", "center", "right", "decimal"][(e[0] & 3) as usize], leader: if e[0] & 0x70 != 0 { "dot" } else { "" } });
                    }
                }
                self.f.look.tabs = tabs;
            }
            (0xD3, 5) => self.f.look.align = justified(byte(0)),
            (0xD3, 0x0A) if d.len() >= 6 => self.f.look.after = at(4),
            (0xD3, 0x0B) => self.f.look.first = signed(0),
            (0xD3, 0x0C) => self.f.look.add_left = signed(0),
            (0xD3, 0x0D) => self.f.look.add_right = signed(0),
            (0xD4, 0x18) if d.len() >= 3 => self.f.look.chars.color = Some(shade([byte(0), byte(1), byte(2)], d.get(3).copied().unwrap_or(100))).filter(|c| *c != [0; 3]),
            (0xD4, 0x1A | 0x1B) => {
                if let Some(id) = c.ids.first() {
                    self.font(*id, u16_at(d, 0) as f32 / 50.0);
                }
            }
            (0xD4, 0x2A) => {
                self.close_table();
                let line = self.packet(c.ids.get(2), 0x42).and_then(line_of);
                let mut outer = [None; 4];
                if let Some(b) = self.packet(c.ids.get(1), 0x44).filter(|b| b[0] == 4) {
                    // Left, right, top and bottom.
                    for (i, side) in [3, 1, 0, 2].into_iter().enumerate() {
                        outer[side] = self.packet(Some(&(u16_at(b, 1 + i * 2) as usize)), 0x42).and_then(line_of);
                    }
                }
                self.grid = Some(Grid { place: (byte(1) & 7, at(2)), columns: Vec::new(), line, outer, open: false, attrs: 0, row: (None, false), sides: Vec::new() });
            }
            (0xD4, 0x2C) => {
                if let Some(g) = self.grid.as_mut().filter(|g| !g.open && g.columns.len() < 64) {
                    g.columns.push(Column { width: at(1), gutters: (at(3), at(5)), attrs: u32_at(d, 7), just: byte(11) & 7 });
                }
            }
            (0xD6, s @ 0..=3) => {
                let text = c.ids.first().and_then(|i| self.block(*i)).filter(|_| byte(0) & 3 != 0);
                if self.depth > 4 {
                    return;
                }
                let t = text.map(|t| {
                    let (attrs, grid) = (std::mem::take(&mut self.attrs), self.grid.take());
                    self.f.enter_story();
                    self.restyle();
                    self.walk(t);
                    self.close_table();
                    (self.attrs, self.grid) = (attrs, grid);
                    self.f.leave_story()
                });
                self.heads.set(&mut self.f, s as usize, byte(0) & 3, t.unwrap_or_default());
            }
            (0xD7, s @ (0 | 2)) => {
                if let Some(t) = c.ids.first().and_then(|i| self.block(*i)).filter(|_| self.note.is_none() && self.depth < 4) {
                    let (attrs, grid) = (std::mem::take(&mut self.attrs), self.grid.take());
                    self.note = Some(s == 2);
                    self.f.enter_story();
                    self.restyle();
                    self.walk(t);
                    self.close_table();
                    let t = self.f.leave_story();
                    (self.attrs, self.grid, self.note) = (attrs, grid, None);
                    self.f.note(&t, s == 2);
                }
                self.number = true;
            }
            (0xD8, 2) if d.len() >= 4 => {
                let n = u16_at(d, 2) as i32;
                if self.f.at_top() {
                    self.f.pages(|s| s.first_number = Some(n));
                }
            }
            (0xDA, 4) => {
                self.f.field("PAGE", "1");
                self.number = true;
            }
            (0xDA, 0x0C | 0x0E | 0x10) => {
                if let Some(end) = self.note {
                    self.f.note_mark(end);
                    self.number = true;
                }
            }
            (0xDF, 0..=2) => self.boxed(c),
            (0xDF, 3) if c.more.first() == Some(&0x45) => {
                let v = |i: usize| pt(u16_at(c.more, i));
                let ink = d.get(d.len().wrapping_sub(3)).map_or(100, |s| if *s == 0 { 100 } else { *s });
                self.rule(v(1), v(3), v(7), v(5), shade([0; 3], ink));
            }
            (0xE0, s) => self.tab(s, c.more),
            _ => {}
        }
    }

    fn tab(&mut self, sub: u8, d: &[u8]) {
        let v = |i: usize| (d.len() >= i + 2 && u16_at(d, i) != 0).then(|| pt(u16_at(d, i)));
        let leader = if sub & 2 != 0 { "dot" } else { "" };
        match sub >> 3 {
            0 | 1 => self.f.release(v(0)),
            2 => self.f.tab(v(0), "left", leader),
            6 | 7 => self.f.indent(v(0), sub >> 3 == 7),
            8 | 9 => self.f.align("center", leader),
            10 => self.f.tab(v(6), "center", leader),
            16 | 17 => self.f.align("right", leader),
            18 | 19 => self.f.tab(v(6), "right", leader),
            26 | 27 => self.f.tab(v(6), "decimal", leader),
            _ => {}
        }
    }

    fn close_table(&mut self) {
        if let Some(g) = self.grid.take().filter(|g| g.open) {
            self.f.end_row(g.row.0, g.row.1);
            // Lines around the whole.
            if let Some(rows) = self.f.rows() {
                settle(rows, &g.sides);
                super::wp::frame(rows, &g.outer);
            }
            self.f.end_table();
            self.restyle();
        }
    }

    fn cell(&mut self, c: &Code, row: bool) {
        let Some(g) = self.grid.as_mut().filter(|g| !g.columns.is_empty()) else {
            // Cells of a table that nothing described.
            return if row { self.f.enter() } else { self.f.tab(None, "left", "") };
        };
        if !g.open {
            let (l, r) = (self.f.look.left, self.f.look.right);
            let mut widths: Vec<f32> = g.columns.iter().map(|c| c.width.max(4.0)).collect();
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
            self.f.table(left, widths, [6.0, 6.0, 2.9, 6.0]);
            g.open = true;
        } else if row {
            self.f.end_row(g.row.0, g.row.1);
        }
        if row {
            g.row = (None, false);
            g.sides.push(Vec::new());
        }
        let mut cell = Cell::default();
        let col = g.columns.get(self.f.column()).cloned().unwrap_or_default();
        let (mut just, mut attrs, mut off) = (col.just, col.attrs, 0);
        // Text that fits exactly must not break because of rounding.
        cell.pad = Some([6.0, (col.gutters.1 - 0.8).max(0.0), 2.9, col.gutters.0]);
        cell.borders = [g.line; 4];
        // What the formatter kept comes first.
        let mut b = c.data.get(2 + u16_at(c.data, 0) as usize..).unwrap_or(&[]);
        while let Some(&tag) = b.first() {
            let n = match tag {
                0x80 => 5,
                0x81 => u16_at(b, 1) as usize,
                0x82 | 0x83 | 0x85 | 0x88 => 4,
                0x84 => 9,
                0x86 => 10,
                0x87 => 6,
                0x89 => 11,
                _ => 3,
            };
            let Some(v) = b.get(..n).filter(|v| n > 2 && v[n - 1] == tag) else { break };
            b = &b[n..];
            match tag {
                0x80 => g.row = ((v[1] & 2 == 0 && u16_at(v, 2) > 0).then(|| (pt(u16_at(v, 2)), true)), v[1] & 4 != 0),
                0x82 => cell.pad.as_mut().unwrap()[0] = pt(u16_at(v, 1)),
                0x83 => cell.pad.as_mut().unwrap()[2] = pt(u16_at(v, 1)),
                0x84 => {
                    if v[1] & 1 != 0 {
                        attrs = u32_at(v, 4);
                    }
                    if v[1] & 2 != 0 {
                        just = v[2] & 7;
                    }
                    cell.valign = match v[2] >> 4 & 3 {
                        1 => "center",
                        2 => "bottom",
                        _ => "",
                    };
                }
                0x85 => {
                    cell.span = (v[1] & 0x7F).max(1) as usize;
                    cell.merge = if v[1] & 0x80 != 0 { Some(false) } else { (v[2] > 1).then_some(true) };
                }
                0x86 => cell.shade = Some(shade([v[1], v[2], v[3]], v[4])).filter(|c| *c != [255; 3] && v[4] > 0),
                0x8B => off = v[1],
                _ => {}
            }
        }
        // Left, right, top, bottom without a line.
        let (mut none, mut own) = ([false; 4], [false; 4]);
        for (bit, side) in [3, 1, 0, 2].into_iter().enumerate() {
            if off >> bit & 1 != 0 {
                cell.borders[side] = None;
                none[side] = true;
            }
        }
        g.attrs = attrs;
        if let Some(s) = g.sides.last_mut() {
            s.push((self.f.column(), cell.span.max(1), none, own));
        }
        for (i, side) in [0, 3, 2, 1].into_iter().enumerate() {
            if let Some(l) = self.packet(c.ids.get(i), 0x42) {
                cell.borders[side] = line_of(l);
                own[side] = true;
            }
        }
        if let Some(d) = self.packet(c.ids.get(4), 0x43).filter(|d| d.len() >= 21) {
            let c = if d[16] > 0 { shade([0; 3], d[16]) } else { [d[17], d[18], d[19]] };
            cell.shade = Some(c).filter(|c| *c != [255; 3]);
        }
        if let Some(s) = self.grid.as_mut().and_then(|g| g.sides.last_mut()).and_then(|s| s.last_mut()) {
            s.3 = own;
        }
        self.f.cell(cell);
        self.f.look.align = justified(just);
        self.restyle();
    }

    /// A filled rectangle at a place of the page.
    fn rule(&mut self, x: f32, y: f32, w: f32, h: f32, ink: [u8; 3]) {
        self.f.begin();
        let (w, h) = (w.max(0.5), h.max(0.5));
        let b = Word::text_box(w, h, Some(ink), None, [0.0; 4], false, "");
        // Lines across go with the text, others stay where they are.
        let down = if h > w { ("page", Spot::At(y)) } else { ("paragraph", Spot::At(self.f.look.chars.size * 0.8)) };
        self.f.w.float(w, h, &Float { across: ("page", Spot::At(x)), down, wrap: "None", ..Float::default() }, &b);
    }

    /// A picture, a text box or an equation, with its caption.
    fn boxed(&mut self, c: &Code<'a>) {
        let ids = |kind: u8| c.ids.iter().copied().filter(|i| self.packets.get(*i).is_some_and(|p| p.kind == kind)).collect::<Vec<_>>();
        let (mut texts, pictures, formula) = (ids(8), ids(0x40), !ids(0x64).is_empty());
        let m = c.more;
        if m.first() != Some(&0x45) || m.get(1) != Some(&2) || self.depth > 4 {
            return;
        }
        let v = |i: usize| pt(u16_at(m, 2 + i * 2));
        let (x, y, w, h) = (v(0), v(1), v(2).max(1.0), v(3).max(1.0));
        let (cx, _, cw, ch) = (v(4), v(5), v(6).max(1.0), v(7).max(1.0));
        let image = pictures.first().and_then(|i| {
            let d = self.packets[*i].data;
            (0..u16_at(d, 0) as usize).find_map(|k| self.packet(Some(&(u16_at(d, 2 + k * 2) as usize)), 0x6F))
        });
        let content = if pictures.is_empty() && !texts.is_empty() { Some(texts.remove(0)) } else { None };
        let (attrs, grid) = (std::mem::take(&mut self.attrs), self.grid.take());
        self.f.enter_box(w);
        self.restyle();
        if let Some(image) = image {
            let id = self.f.w.media(image.to_vec());
            self.f.w.inline(cw, ch, &Word::picture(id, cw, ch, [0.0; 4], 0.0));
            let chars = self.f.look.chars.clone();
            self.f.w.para(&Para { left: cx, ..Para::default() }, &chars);
        }
        if let Some(t) = content.and_then(|i| self.block(i)) {
            if formula {
                let mut plain = Plain::default();
                plain.walk(t);
                self.f.w.raw(&super::equation::wordperfect(&plain.0));
                // Its number stands at the right.
                if let Some(t) = texts.first().and_then(|i| self.block(*i)) {
                    texts.clear();
                    self.f.look.left = cx;
                    self.f.align("right", "");
                    self.walk(t);
                } else {
                    self.f.look.align = "center";
                }
            } else {
                self.walk(t);
                self.close_table();
            }
            if self.f.in_para() {
                self.f.enter();
            }
        }
        for t in texts {
            if let Some(t) = self.block(t) {
                self.walk(t);
                if self.f.in_para() {
                    self.f.enter();
                }
            }
        }
        let t = self.f.leave_story();
        (self.attrs, self.grid) = (attrs, grid);
        self.restyle();
        let b = Word::text_box(w, h, None, None, [0.0; 4], true, &t);
        self.f.begin();
        let wrap = "Square";
        match c.sub {
            0 => self.f.w.inline(w, h, &b),
            _ if w > (self.f.look.right - self.f.look.left) * 0.8 => self.f.block(x, w, h, b),
            2 => self.f.w.float(w, h, &Float { across: ("page", Spot::At(x)), down: ("page", Spot::At(y)), wrap, ..Float::default() }, &b),
            _ => self.f.w.float(w, h, &Float { across: ("page", Spot::At(x)), wrap, ..Float::default() }, &b),
        }
    }
}

fn justified(v: u8) -> &'static str {
    ["left", "both", "center", "right", "distribute", "right", "left", "left"][(v & 7) as usize]
}

/// The text of an equation without its codes.
#[derive(Default)]
struct Plain(String);

impl Plain {
    fn walk(&mut self, d: &[u8]) {
        let mut p = 0;
        while let Some(&c) = d.get(p) {
            p += match c {
                0x80 | 0x81 | 0xB7..=0xCF => {
                    self.0.push(' ');
                    1
                }
                0x84 => {
                    self.0.push('-');
                    1
                }
                0xD0..=0xEF => {
                    if c == 0xD0 {
                        self.0.push(' ');
                    }
                    (u16_at(d, p + 2) as usize).max(1)
                }
                0xF0 => {
                    if let Some(b) = d.get(p..p + 4) {
                        self.0.extend(wpchars::char_of(b[2], b[1]));
                    }
                    4
                }
                0xF1..=0xFF => [5, 3, 3, 3, 3, 4, 4, 4, 5, 5, 6, 6, 8, 8, 1][c as usize - 0xF1],
                0x20..=0x7E => {
                    self.0.push(c as char);
                    1
                }
                _ => 1,
            };
        }
    }
}
