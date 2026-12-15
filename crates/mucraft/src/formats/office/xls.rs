//! Excel workbooks before the zip packages (MS-XLS): BIFF8 of Excel 97 to
//! 2003, BIFF5 of Excel 5 and 95, and the single sheets of Excel 2 to 4.

use super::book::{self, Book, Column, Font, Look, Sheet, Value};
use super::escher::{self, i16_at, u16_at, u32_at, Shape};
use super::package::Package;
use super::word::{escape, hex};
use crate::error::{Error, Result};
use crate::util::codepage;
use std::fmt::Write;

#[derive(Clone, Copy)]
struct Record<'a> {
    kind: u16,
    body: &'a [u8],
}

fn records(d: &[u8], from: usize) -> Vec<(usize, Record<'_>)> {
    let mut out = Vec::new();
    let mut p = from;
    while let Some(h) = d.get(p..p + 4) {
        let n = u16_at(h, 2) as usize;
        let kind = u16_at(h, 0);
        if kind == 0 && n == 0 {
            break;
        }
        out.push((p, Record { kind, body: &d[p + 4..(p + 4 + n).min(d.len())] }));
        p += 4 + n;
    }
    out
}

/// A sheet or workbook without the file system around it.
pub fn is_bare(d: &[u8]) -> bool {
    matches!(d.get(..4), Some([9, 0, 4, 0] | [9, 2, 6, 0] | [9, 4, 6, 0] | [9, 8, 8 | 16, 0]))
}

const COLORS: [u32; 56] = [
    0x000000, 0xFFFFFF, 0xFF0000, 0x00FF00, 0x0000FF, 0xFFFF00, 0xFF00FF, 0x00FFFF, 0x800000, 0x008000, 0x000080, 0x808000, 0x800080, 0x008080, 0xC0C0C0, 0x808080, 0x9999FF, 0x993366, 0xFFFFCC, 0xCCFFFF, 0x660066, 0xFF8080,
    0x0066CC, 0xCCCCFF, 0x000080, 0xFF00FF, 0xFFFF00, 0x00FFFF, 0x800080, 0x800000, 0x008080, 0x0000FF, 0x00CCFF, 0xCCFFFF, 0xCCFFCC, 0xFFFF99, 0x99CCFF, 0xFF99CC, 0xCC99FF, 0xFFCC99, 0x3366FF, 0x33CCCC, 0x99CC00, 0xFFCC00,
    0xFF9900, 0xFF6600, 0x666699, 0x969696, 0x003366, 0x339966, 0x003300, 0x333300, 0x993300, 0x993366, 0x333399, 0x333333,
];

/// The colours that indices stand for, from 8 on.
pub fn palette() -> Vec<[u8; 3]> {
    COLORS.iter().map(|c| [(c >> 16) as u8, (c >> 8) as u8, *c as u8]).collect()
}

struct Reader {
    /// 2, 3, 4, 5 or 8.
    version: u8,
    page: u16,
    palette: Vec<[u8; 3]>,
    fonts: Vec<Font>,
    formats: Vec<(u16, String)>,
    /// Numbers of the cells' looks in the new workbook.
    looks: Vec<(Look, u32)>,
    strings: Vec<Value>,
    /// Pictures by number.
    pictures: Vec<Option<String>>,
    /// Charts to make when all sheets are read: their parts and records.
    charts: std::cell::RefCell<Vec<(String, Vec<(u16, Vec<u8>)>)>>,
}

pub fn error_name(b: u8) -> &'static str {
    match b {
        0 => "#NULL!",
        7 => "#DIV/0!",
        15 => "#VALUE!",
        23 => "#REF!",
        29 => "#NAME?",
        36 => "#NUM!",
        _ => "#N/A",
    }
}

fn rk(v: u32) -> f64 {
    let n = if v & 2 != 0 { (v as i32 >> 2) as f64 } else { f64::from_bits(((v & !3) as u64) << 32) };
    if v & 1 != 0 { n / 100.0 } else { n }
}

fn f64_at(d: &[u8], p: usize) -> f64 {
    d.get(p..p + 8).map_or(0.0, |b| f64::from_le_bytes(b.try_into().unwrap()))
}

pub fn read(d: &[u8], (title, author): (String, String)) -> Result<Package> {
    let all = records(d, 0);
    let first = all.first().ok_or_else(|| Error::Syntax("empty workbook".into()))?.1;
    let version = match first.kind {
        0x009 => 2,
        0x209 => 3,
        0x409 => 4,
        0x809 if u16_at(first.body, 0) == 0x0500 => 5,
        0x809 => 8,
        _ => return Err(Error::Syntax("not an Excel workbook".into())),
    };
    let mut r = Reader { version, page: 1252, palette: palette(), fonts: Vec::new(), formats: Vec::new(), looks: Vec::new(), strings: Vec::new(), pictures: Vec::new(), charts: Default::default() };
    let globals: Vec<Record> = all.iter().map(|x| x.1).skip(1).take_while(|x| x.kind != 0x0A || version < 5).collect();
    if globals.iter().any(|g| g.kind == 0x2F) {
        return Err(Error::Unsupported("this workbook is encrypted".into()));
    }
    // What other records depend on comes first.
    let mut sheets: Vec<(usize, u8, u8, String)> = Vec::new();
    let mut base1904 = false;
    for g in &globals {
        let b = g.body;
        match g.kind {
            0x42 => r.page = match u16_at(b, 0) { 0x8000 => 10000, 0x8001 => 1252, 1200 => 1252, p => p },
            0x92 => {
                for i in 0..(u16_at(b, 0) as usize).min(56) {
                    if let Some(c) = b.get(2 + 4 * i..5 + 4 * i) {
                        r.palette[i] = [c[0], c[1], c[2]];
                    }
                }
            }
            0x22 => base1904 = u16_at(b, 0) != 0,
            _ => {}
        }
    }
    for g in &globals {
        let b = g.body;
        match g.kind {
            0x31 | 0x231 => {
                let f = r.font(b);
                r.fonts.push(f);
                // The fifth is left out of the count.
                if r.fonts.len() == 4 {
                    let f = r.fonts[0].clone();
                    r.fonts.push(f);
                }
            }
            0x41E | 0x1E => {
                let (id, at) = if version >= 4 { (u16_at(b, 0), 2) } else { (r.formats.len() as u16, 0) };
                let s = if version == 8 { r.wide(b, at, 2).0 } else { r.bytes(b, at, 1) };
                r.formats.push((id, s));
            }
            0x85 => {
                let (name, _) = if version == 8 { r.wide(b, 6, 1) } else { (r.bytes(b, 6, 1), 0) };
                sheets.push((u32_at(b, 0) as usize, b.get(4).copied().unwrap_or(0) & 3, b.get(5).copied().unwrap_or(0), name));
            }
            _ => {}
        }
    }
    let usual = Look { font: r.fonts.first().cloned().unwrap_or_default(), ..Look::default() };
    let mut book = Book::new(usual);
    (book.base1904, book.title, book.author) = (base1904, title, author);
    for g in &globals {
        if matches!(g.kind, 0xE0 | 0x43 | 0x243 | 0x443) {
            let l = r.look(g.body);
            let n = book.look(&l);
            r.looks.push((l, n));
        }
    }
    // Shared strings and pictures may go on in further records.
    let joined = |kind: u16| -> Vec<&[u8]> {
        let mut out = Vec::new();
        let mut on = false;
        for g in &globals {
            on = g.kind == kind || g.kind == 0x3C && on;
            if on {
                out.push(g.body);
            }
        }
        out
    };
    r.read_strings(&joined(0xFC));
    let art: Vec<u8> = joined(0xEB).concat();
    if let Some(store) = escher::records(&art).next().and_then(|d| d.child(0xF001)) {
        r.pictures = escher::blips(&store, &[]).into_iter().map(|b| b.map(|b| book.media(b))).collect();
    }
    if version < 5 || sheets.is_empty() {
        let rec: Vec<Record> = all.iter().map(|x| x.1).skip(1).collect();
        let mut s = Sheet::new("Sheet1");
        r.sheet(&rec, &mut s, &mut book);
        book.sheets.push(s);
        return Ok(book.finish());
    }
    let mut made = Vec::new();
    for (at, state, kind, name) in &sheets {
        let mut s = Sheet::new(name);
        s.hidden = *state != 0 || !matches!(kind, 0 | 2);
        let rec: Vec<Record> = records(d, *at).into_iter().map(|x| x.1).collect();
        if rec.first().is_some_and(|f| f.kind == 0x809) {
            if *kind == 2 {
                // A chart that fills the sheet.
                s.chart_only = true;
                let end = end_of(&rec, 0);
                r.page_setup(&rec[1..end], &mut s);
                let id = r.later(&mut book, &rec[1..end]);
                s.drawing = book::place(0.0, 0.0, 100.0, 100.0, &book::chart_frame(&id));
            } else {
                r.sheet(&rec[1..], &mut s, &mut book);
            }
        }
        made.push(s);
    }
    // Names for what is printed.
    let links = r.links(&globals);
    for g in globals.iter().filter(|g| g.kind == 0x18) {
        r.name(g.body, &links, &mut made);
    }
    for (part, rec) in r.charts.take() {
        let rec: Vec<Record> = rec.iter().map(|(kind, body)| Record { kind: *kind, body }).collect();
        let x = r.chart(&rec, &made, &links);
        book.package.put(&part, x.into_bytes());
    }
    book.sheets = made;
    Ok(book.finish())
}

/// Where the part that starts at `i` ends.
fn end_of(rec: &[Record], i: usize) -> usize {
    let mut depth = 0;
    for (k, r) in rec.iter().enumerate().skip(i) {
        match r.kind {
            0x809 => depth += 1,
            0x0A => {
                depth -= 1;
                if depth == 0 {
                    return k;
                }
            }
            _ => {}
        }
    }
    rec.len()
}

impl Reader {
    // --- strings ---------------------------------------------------------

    /// A string of bytes with its length in one or two bytes.
    fn bytes(&self, b: &[u8], at: usize, size: usize) -> String {
        let n = if size == 2 { u16_at(b, at) as usize } else { b.get(at).copied().unwrap_or(0) as usize };
        codepage::decode(self.page, b.get(at + size..(at + size + n).min(b.len())).unwrap_or(&[]))
    }

    /// A string of BIFF8, and where it ends.
    fn wide(&self, b: &[u8], at: usize, size: usize) -> (String, usize) {
        let n = if size == 2 { u16_at(b, at) as usize } else { b.get(at).copied().unwrap_or(0) as usize };
        let flags = b.get(at + size).copied().unwrap_or(0);
        let mut p = at + size + 1;
        let runs = if flags & 8 != 0 { p += 2; u16_at(b, p - 2) as usize } else { 0 };
        let ext = if flags & 4 != 0 { p += 4; u32_at(b, p - 4) as usize } else { 0 };
        let (s, len) = chars(b.get(p..).unwrap_or(&[]), n, flags & 1 != 0);
        (s, p + len + 4 * runs + ext)
    }

    /// The table of strings, which breaks off in any place and goes on in
    /// the next record.
    fn read_strings(&mut self, parts: &[&[u8]]) {
        let Some(first) = parts.first() else { return };
        let total = u32_at(first, 4) as usize;
        let mut c = Parts { parts, i: 0, p: 8 };
        for _ in 0..total.min(1 << 22) {
            if c.at_end() {
                break;
            }
            let n = c.u16() as usize;
            let flags = c.u8();
            let runs = if flags & 8 != 0 { c.u16() as usize } else { 0 };
            let ext = if flags & 4 != 0 { c.u32() as usize } else { 0 };
            let text = c.chars(n, flags & 1 != 0);
            let mut marks = Vec::with_capacity(runs.min(1024));
            for _ in 0..runs {
                marks.push((c.u16() as usize, c.u16() as usize));
            }
            c.skip(ext);
            let v = self.rich(&text, &marks);
            self.strings.push(v);
        }
    }

    /// Text in which fonts change at some characters.
    fn rich(&self, text: &[u16], marks: &[(usize, usize)]) -> Value {
        if marks.is_empty() {
            return Value::Text(String::from_utf16_lossy(text));
        }
        let mut out = Vec::new();
        let first = marks[0].0.min(text.len());
        if first > 0 {
            out.push((None, String::from_utf16_lossy(&text[..first])));
        }
        for (i, &(at, font)) in marks.iter().enumerate() {
            let end = marks.get(i + 1).map_or(text.len(), |m| m.0).min(text.len());
            if at < end {
                out.push((self.fonts.get(font).cloned(), String::from_utf16_lossy(&text[at..end])));
            }
        }
        Value::Rich(out)
    }

    // --- looks -----------------------------------------------------------

    fn color(&self, i: usize) -> Option<[u8; 3]> {
        match i {
            0..=7 => self.palette.get(i).copied(),
            8..=63 => self.palette.get(i - 8).copied(),
            _ => None,
        }
    }

    fn font(&self, b: &[u8]) -> Font {
        let flags = u16_at(b, 2);
        let mut f = Font { size: (u16_at(b, 0) as f32 / 20.0).clamp(1.0, 409.0), italic: flags & 2 != 0, underline: flags & 4 != 0 && self.version < 5, strike: flags & 8 != 0, bold: flags & 1 != 0 && self.version < 5, ..Font::default() };
        if self.version >= 5 {
            f.color = self.color(u16_at(b, 4) as usize);
            f.bold = u16_at(b, 6) >= 600;
            f.script = match u16_at(b, 8) { 1 => 1, 2 => -1, _ => 0 };
            let u = b.get(10).copied().unwrap_or(0);
            (f.underline, f.double_underline) = (u != 0, u & 2 != 0);
            f.name = if self.version == 8 { self.wide(b, 14, 1).0 } else { self.bytes(b, 14, 1) };
        } else if self.version > 2 {
            f.color = self.color(u16_at(b, 4) as usize);
            f.name = self.bytes(b, 6, 1);
        } else {
            f.name = self.bytes(b, 4, 1);
        }
        f
    }

    fn look(&self, b: &[u8]) -> Look {
        let mut l = Look::default();
        let across = |v: u8| ["", "left", "center", "right", "fill", "justify", "centerContinuous", "distributed"][(v & 7) as usize];
        let down = |v: u8| ["top", "center", "", "justify", "distributed", "", "", ""][(v & 7) as usize];
        let fill = |kind: u32, fore: usize, back: usize| {
            let share = match kind {
                0 => return None,
                1 => 1.0,
                2 => 0.5,
                3 => 0.75,
                4 => 0.25,
                17 => 0.125,
                18 => 0.0625,
                _ => 0.3,
            };
            let (f, b) = (self.color(fore).unwrap_or(if kind == 1 { [255; 3] } else { [0; 3] }), self.color(back).unwrap_or([255; 3]));
            Some(std::array::from_fn(|i| (b[i] as f32 + (f[i] as f32 - b[i] as f32) * share + 0.5) as u8))
        };
        let line = |kind: u32, color: usize| {
            let k = match kind {
                1 => "thin",
                2 => "medium",
                3 => "dashed",
                4 => "dotted",
                5 => "thick",
                6 => "double",
                7 => "hair",
                8 => "mediumDashed",
                9 => "dashDot",
                10 => "mediumDashDot",
                11 => "dashDotDot",
                12 => "mediumDashDotDot",
                13 => "slantDashDot",
                _ => return None,
            };
            Some((k, self.color(color).unwrap_or([0; 3])))
        };
        let (font, format) = if self.version >= 5 { (u16_at(b, 0) as usize, u16_at(b, 2)) } else { (b.first().copied().unwrap_or(0) as usize, b.get(if self.version == 2 { 2 } else { 1 }).map_or(0, |v| *v as u16 & 0x3F)) };
        l.font = self.fonts.get(font).or(self.fonts.first()).cloned().unwrap_or_default();
        l.format = self.formats.iter().find(|f| f.0 == format).map(|f| f.1.clone()).unwrap_or_else(|| super::numfmt::builtin(format as u32).to_string());
        match self.version {
            8 => {
                let a = b.get(6).copied().unwrap_or(0);
                (l.across, l.wrap, l.down) = (across(a), a & 8 != 0, down(a >> 4));
                l.turn = b.get(7).copied().unwrap_or(0);
                let i = b.get(8).copied().unwrap_or(0);
                (l.indent, l.shrink) = (i & 15, i & 16 != 0);
                let (x, y, c) = (u32_at(b, 10), u32_at(b, 14), u16_at(b, 18) as usize);
                let col = |v: u32, s: u32| (v >> s & 0x7F) as usize;
                l.borders = [line(x >> 8 & 15, col(y, 0)), line(x >> 4 & 15, col(x, 23)), line(x >> 12 & 15, col(y, 7)), line(x & 15, col(x, 16))];
                l.fill = fill(y >> 26, c & 0x7F, c >> 7 & 0x7F);
            }
            5 => {
                let a = u16_at(b, 6);
                (l.across, l.wrap, l.down) = (across(a as u8), a & 8 != 0, down((a >> 4) as u8));
                l.turn = [0, 255, 90, 180][(a >> 8 & 3) as usize];
                let (c, p, q, s) = (u16_at(b, 8) as usize, u16_at(b, 10) as u32, u16_at(b, 12) as u32, u16_at(b, 14) as usize);
                l.fill = fill(p & 63, c & 0x7F, c >> 7 & 0x7F);
                l.borders = [line(q & 7, (q >> 9) as usize), line(q >> 6 & 7, s >> 7 & 0x7F), line(p >> 6 & 7, (p >> 9) as usize), line(q >> 3 & 7, s & 0x7F)];
            }
            3 | 4 => {
                let a = if self.version == 3 { b.get(4).copied().unwrap_or(0) } else { b.get(4).copied().unwrap_or(0) };
                (l.across, l.wrap) = (across(a), a & 8 != 0);
                let (f, x) = (u16_at(b, 6) as u32, u32_at(b, 8));
                l.fill = fill(f & 63, (f >> 6 & 31) as usize, (f >> 11 & 31) as usize);
                let side = |s: u32| line(x >> s & 7, (x >> (s + 3) & 31) as usize);
                l.borders = [side(0), side(24), side(16), side(8)];
            }
            _ => {
                let a = b.get(3).copied().unwrap_or(0);
                l.across = across(a);
                let on = |bit: u8| (a & bit != 0).then_some(("thin", [0; 3]));
                l.borders = [on(0x20), on(0x10), on(0x40), on(0x08)];
            }
        }
        l
    }

    // --- cells -----------------------------------------------------------

    fn sheet(&self, rec: &[Record], s: &mut Sheet, book: &mut Book) {
        let mut art: Vec<u8> = Vec::new();
        let mut objects: Vec<(u16, Option<String>)> = Vec::new();
        let mut texts: Vec<String> = Vec::new();
        let mut waiting: Option<(u32, u32, u32)> = None;
        let mut gap = None;
        let mut standard = None;
        self.page_setup(rec, s);
        let style = |x: u16| self.looks.get(x as usize).map_or(0, |l| l.1);
        let mut i = 0;
        while i < rec.len() {
            let Record { kind, body: b } = rec[i];
            let (row, col, xf) = (u16_at(b, 0) as u32, u16_at(b, 2) as u32, u16_at(b, 4));
            // Excel 2 has three bytes of attributes in place of the look.
            let (st, at) = if self.version == 2 { (style(b.get(4).map_or(0, |v| *v as u16 & 63)), 7) } else { (style(xf), 6) };
            match kind {
                0x0A => break,
                0x809 => {
                    // Charts stand within the sheet.
                    let end = end_of(rec, i);
                    let id = self.later(book, &rec[i + 1..end]);
                    match objects.last_mut().filter(|o| o.0 == 5 && o.1.is_none()) {
                        Some(o) => o.1 = Some(id),
                        None => objects.push((5, Some(id))),
                    }
                    i = end + 1;
                    continue;
                }
                0x203 | 0x03 => s.set(row, col, Value::Num(f64_at(b, at)), st),
                0x02 => s.set(row, col, Value::Num(u16_at(b, 7) as f64), st),
                0x27E => s.set(row, col, Value::Num(rk(u32_at(b, 6))), st),
                0xBD => {
                    for k in 0..b.len().saturating_sub(6) / 6 {
                        s.set(row, col + k as u32, Value::Num(rk(u32_at(b, 6 + 6 * k))), style(u16_at(b, 4 + 6 * k)));
                    }
                }
                0x201 | 0x01 => s.set(row, col, Value::Blank, st),
                0xBE => {
                    for k in 0..b.len().saturating_sub(6) / 2 {
                        s.set(row, col + k as u32, Value::Blank, style(u16_at(b, 4 + 2 * k)));
                    }
                }
                0xFD => s.set(row, col, self.strings.get(u32_at(b, 6) as usize).cloned().unwrap_or(Value::Blank), st),
                0x204 | 0x04 | 0xD6 => {
                    let v = if self.version == 8 {
                        Value::Text(self.wide(b, 6, 2).0)
                    } else if kind == 0xD6 {
                        // With the fonts of its parts after it.
                        let n = u16_at(b, 6) as usize;
                        let t: Vec<u16> = codepage::decode(self.page, b.get(8..(8 + n).min(b.len())).unwrap_or(&[])).encode_utf16().collect();
                        let m = b.get(8 + n).copied().unwrap_or(0) as usize;
                        let marks: Vec<(usize, usize)> = (0..m).filter_map(|k| b.get(9 + n + 2 * k..11 + n + 2 * k)).map(|b| (b[0] as usize, b[1] as usize)).collect();
                        self.rich(&t, &marks)
                    } else {
                        Value::Text(self.bytes(b, at, if self.version == 2 { 1 } else { 2 }))
                    };
                    s.set(row, col, v, st);
                }
                0x205 | 0x05 => {
                    let v = b.get(at).copied().unwrap_or(0);
                    s.set(row, col, if b.get(at + 1) == Some(&1) { Value::Error(error_name(v)) } else { Value::Bool(v != 0) }, st);
                }
                0x06 | 0x206 | 0x406 => {
                    let v = b.get(at..at + 8).unwrap_or(&[0; 8]);
                    let v = if v[6] == 0xFF && v[7] == 0xFF {
                        match v[0] {
                            0 => {
                                waiting = Some((row, col, st));
                                Value::Blank
                            }
                            1 => Value::Bool(v[2] != 0),
                            2 => Value::Error(error_name(v[2])),
                            _ => Value::Text(String::new()),
                        }
                    } else {
                        Value::Num(f64_at(v, 0))
                    };
                    s.set(row, col, v, st);
                }
                0x207 | 0x07 => {
                    if let Some((r, c, st)) = waiting.take() {
                        let t = if self.version == 8 {
                            let n = u16_at(b, 0) as usize;
                            let mut c = Parts { parts: &[b], i: 0, p: 3 };
                            let more: Vec<&[u8]> = std::iter::once(b).chain(rec[i + 1..].iter().take_while(|r| r.kind == 0x3C).map(|r| r.body)).collect();
                            if more.len() > 1 {
                                c = Parts { parts: &more, i: 0, p: 3 };
                            }
                            String::from_utf16_lossy(&c.chars(n, b.get(2).is_some_and(|f| f & 1 != 0)))
                        } else {
                            self.bytes(b, 0, if self.version == 2 { 1 } else { 2 })
                        };
                        s.set(r, c, Value::Text(t), st);
                    }
                }
                0x208 | 0x08 => {
                    let h = u16_at(b, 6);
                    let flags = u16_at(b, 12);
                    let r = s.rows.entry(row).or_default();
                    if h & 0x8000 == 0 && h > 0 {
                        r.height = Some(h as f32 / 20.0);
                    }
                    r.hidden = self.version > 2 && flags & 0x20 != 0;
                }
                0x7D => s.columns.push(Column { first: row, last: col.min(255), width: Some(u16_at(b, 4) as f32 / 256.0), hidden: u16_at(b, 8) & 1 != 0, style: style(u16_at(b, 6)) }),
                0x24 => s.columns.push(Column { first: b.first().map_or(0, |v| *v as u32), last: b.get(1).map_or(0, |v| *v as u32), width: Some(u16_at(b, 2) as f32 / 256.0), hidden: false, style: 0 }),
                0x55 => gap = Some(u16_at(b, 0) as f32),
                0x99 => standard = Some(u16_at(b, 0) as f32 / 256.0),
                0x225 => s.usual.1 = Some(u16_at(b, 2) as f32 / 20.0),
                0xE5 => {
                    for k in 0..u16_at(b, 0) as usize {
                        if let Some(m) = b.get(2 + 8 * k..10 + 8 * k) {
                            s.merges.push([u16_at(m, 0), u16_at(m, 4), u16_at(m, 2), u16_at(m, 6)].map(|v| v as u32));
                        }
                    }
                }
                0x1B8 => {
                    if let Some(l) = link(b) {
                        s.links.push(([u16_at(b, 0), u16_at(b, 4), u16_at(b, 2), u16_at(b, 6)].map(|v| v as u32), l));
                    }
                }
                0x23E => s.zeros = u16_at(b, 0) & 0x10 != 0,
                0xEC => {
                    art.extend_from_slice(b);
                }
                0x3C => {
                    // Goes on with the record before the object.
                    if matches!(rec.get(i.wrapping_sub(1)).map(|r| r.kind), Some(0xEC | 0x5D | 0x3C)) && art.len() > 8 && rec[i - 1].kind != 0x1B6 {
                        art.extend_from_slice(b);
                    }
                }
                0x5D => objects.push((if self.version == 8 { u16_at(b, 4) } else { u16_at(b, 4) }, None)),
                0x1B6 => {
                    let t = self.text_object(b, &rec[i + 1..]);
                    texts.push(t);
                    while rec.get(i + 1).is_some_and(|r| r.kind == 0x3C) {
                        i += 1;
                    }
                }
                _ => {}
            }
            i += 1;
        }
        s.usual.0 = standard.or(gap.filter(|g| *g != 8.0).map(|g| g + 0.71));
        if s.usual.1 == Some(0.0) {
            s.usual.1 = None;
        }
        s.rows.retain(|_, r| !r.cells.is_empty() || r.hidden || r.height.is_some());
        self.drawings(&art, &objects, &texts, s);
    }

    fn page_setup(&self, rec: &[Record], s: &mut Sheet) {
        let p = &mut s.page;
        let mut depth = 0;
        let mut fit = false;
        let mut pages = (1, 1);
        let inch = |b: &[u8]| (f64_at(b, 0) as f32 * 72.0).clamp(0.0, 2000.0);
        p.margin = [72.0, 54.0, 72.0, 54.0, 36.0, 36.0];
        for r in rec {
            let b = r.body;
            match r.kind {
                0x809 => depth += 1,
                0x0A => {
                    if depth == 0 {
                        break;
                    }
                    depth -= 1;
                }
                _ if depth > 0 => {}
                0x14 | 0x15 if !b.is_empty() => {
                    let t = if self.version == 8 { self.wide(b, 0, 2).0 } else { self.bytes(b, 0, 1) };
                    *(if r.kind == 0x14 { &mut p.header } else { &mut p.footer }) = t;
                }
                0x26 => p.margin[3] = inch(b),
                0x27 => p.margin[1] = inch(b),
                0x28 => p.margin[0] = inch(b),
                0x29 => p.margin[2] = inch(b),
                0x83 => p.center.0 = u16_at(b, 0) != 0,
                0x84 => p.center.1 = u16_at(b, 0) != 0,
                0x2A => p.headings = u16_at(b, 0) != 0,
                0x2B => p.grid = u16_at(b, 0) != 0,
                0x81 => fit = u16_at(b, 0) & 0x100 != 0,
                0xA1 => {
                    let flags = u16_at(b, 10);
                    p.across_first = flags & 1 != 0;
                    // Paper, scale and direction may be left to the printer.
                    if flags & 4 == 0 {
                        (p.paper, p.scale) = (u16_at(b, 0) as u32, (u16_at(b, 2) as u32).clamp(10, 400));
                        if flags & 0x40 == 0 {
                            p.landscape = flags & 2 == 0;
                        }
                    }
                    if flags & 0x80 != 0 {
                        p.first_number = Some(i16_at(b, 4) as i32);
                    }
                    pages = (u16_at(b, 6) as u32, u16_at(b, 8) as u32);
                    if b.len() >= 32 {
                        (p.margin[4], p.margin[5]) = (inch(&b[16..]), inch(&b[24..]));
                    }
                }
                0x1B | 0x1A => {
                    let size = if self.version == 8 { 6 } else { 2 };
                    let list = (0..u16_at(b, 0) as usize).filter_map(|k| b.get(2 + size * k..)).map(|b| u16_at(b, 0) as u32).filter(|v| *v > 0).collect();
                    *(if r.kind == 0x1B { &mut s.row_breaks } else { &mut s.col_breaks }) = list;
                }
                _ => {}
            }
        }
        p.fit = fit.then_some(pages);
    }

    /// Which sheet each external reference leads to.
    fn links(&self, globals: &[Record]) -> Vec<usize> {
        if self.version != 8 {
            return Vec::new();
        }
        let Some(b) = globals.iter().find(|g| g.kind == 0x17).map(|g| g.body) else { return Vec::new() };
        (0..u16_at(b, 0) as usize).map(|i| u16_at(b, 4 + 6 * i) as usize).collect()
    }

    /// Names of areas to print and of titles to repeat.
    fn name(&self, b: &[u8], links: &[usize], sheets: &mut [Sheet]) {
        let flags = u16_at(b, 0);
        if flags & 0x20 == 0 {
            return;
        }
        let (n, size) = (b.get(3).copied().unwrap_or(0) as usize, u16_at(b, 4) as usize);
        let tab = u16_at(b, 8) as usize;
        let at = if self.version == 8 { 15 } else { 14 };
        let kind = b.get(at).copied().unwrap_or(0);
        let wide = self.version == 8 && b.get(14).is_some_and(|f| f & 1 != 0);
        let f = b.get(at + n * if wide { 2 } else { 1 }..).unwrap_or(&[]);
        let f = &f[..size.min(f.len())];
        if !matches!(kind, 6 | 7) {
            return;
        }
        let mut areas = Vec::new();
        let mut p = 0;
        while let Some(&t) = f.get(p) {
            p += 1;
            match t & 0x7F {
                0x3B | 0x5B if self.version == 8 => {
                    let a = &f[p.min(f.len())..];
                    areas.push((links.get(u16_at(a, 0) as usize).copied(), [u16_at(a, 2), u16_at(a, 6) & 0x3FFF, u16_at(a, 4), u16_at(a, 8) & 0x3FFF].map(|v| v as u32)));
                    p += 10;
                }
                0x3B | 0x5B => {
                    let a = &f[p.min(f.len())..];
                    areas.push((Some(u16_at(a, 10) as usize), [u16_at(a, 14) as u32 & 0x3FFF, a.get(18).map_or(0, |v| *v as u32), u16_at(a, 16) as u32 & 0x3FFF, a.get(19).map_or(0, |v| *v as u32)]));
                    p += 20;
                }
                0x3A | 0x5A if self.version == 8 => {
                    let a = &f[p.min(f.len())..];
                    let (r, c) = (u16_at(a, 2) as u32, u16_at(a, 4) as u32 & 0x3FFF);
                    areas.push((links.get(u16_at(a, 0) as usize).copied(), [r, c, r, c]));
                    p += 6;
                }
                0x29 | 0x49 | 0x69 => p += 2,
                0x10 | 0x11 | 0x15 | 0x0F => {}
                _ => break,
            }
        }
        let sheet = tab.checked_sub(1).or_else(|| areas.first().and_then(|a| a.0));
        let Some(s) = sheet.and_then(|i| sheets.get_mut(i)) else { return };
        for (_, a) in areas {
            if kind == 6 {
                s.print.push(a);
            } else if a[1] == 0 && a[3] >= 255 {
                s.titles.0 = Some((a[0], a[2]));
            } else {
                s.titles.1 = Some((a[1], a[3]));
            }
        }
    }

    // --- drawings --------------------------------------------------------

    /// The text of a box, as a `txBody` without its properties.
    fn text_object(&self, b: &[u8], next: &[Record]) -> String {
        let align = u16_at(b, 0) >> 1 & 7;
        let (n, size) = (u16_at(b, 10) as usize, u16_at(b, 12) as usize);
        let more: Vec<&[u8]> = next.iter().take_while(|r| r.kind == 0x3C).map(|r| r.body).collect();
        if more.is_empty() || n == 0 {
            return String::new();
        }
        let mut c = Parts { parts: &more, i: 0, p: 1 };
        let text = c.chars(n, more[0].first().is_some_and(|f| f & 1 != 0));
        let runs = more.last().copied().unwrap_or(&[]);
        let marks: Vec<(usize, usize)> = (0..size / 8).map(|i| (u16_at(runs, 8 * i) as usize, u16_at(runs, 8 * i + 2) as usize)).collect();
        let mut out = String::new();
        let start = |out: &mut String| {
            let _ = write!(out, "<p><pPr algn=\"{}\"/>", ["l", "l", "ctr", "r", "just", "l", "l", "l"][align as usize]);
        };
        start(&mut out);
        for (i, &(at, font)) in marks.iter().enumerate() {
            let end = marks.get(i + 1).map_or(text.len(), |m| m.0).min(text.len());
            if at >= end {
                continue;
            }
            let f = self.fonts.get(font).cloned().unwrap_or_default();
            let t = String::from_utf16_lossy(&text[at..end]);
            for (k, line) in t.split(['\n', '\r']).enumerate() {
                if k > 0 {
                    out.push_str("</p>");
                    start(&mut out);
                }
                if line.is_empty() {
                    continue;
                }
                let _ = write!(out, "<r><rPr sz=\"{}\" b=\"{}\" i=\"{}\"{}>", (f.size * 100.0) as i32, f.bold as u8, f.italic as u8, if f.underline { " u=\"sng\"" } else { "" });
                let _ = write!(out, "<solidFill><srgbClr val=\"{}\"/></solidFill><latin typeface=\"", hex(f.color.unwrap_or([0; 3])));
                escape(&mut out, &f.name);
                out.push_str("\"/></rPr><t>");
                escape(&mut out, line);
                out.push_str("</t></r>");
            }
        }
        out.push_str("</p>");
        out
    }

    fn drawings(&self, art: &[u8], objects: &[(u16, Option<String>)], texts: &[String], s: &mut Sheet) {
        let shapes: Vec<Shape> = escher::records(art).filter(|r| r.kind == 0xF002).flat_map(|r| escher::shapes(&r, 0)).collect();
        let color = |v: u32| {
            let i = (v & 0xFFFF) as usize;
            match v >> 24 {
                8 => self.color(i).unwrap_or(if i == 65 { [255; 3] } else { [0; 3] }),
                0x10 => [0; 3],
                _ => [v as u8, (v >> 8) as u8, (v >> 16) as u8],
            }
        };
        let picture = |n: usize| self.pictures.get(n - 1).cloned().flatten();
        let look = escher::Look { color: &color, picture: &picture };
        // Objects and texts come in the order of their shapes.
        let (mut next, mut text) = (0, 0);
        let mut find = Numbers::default();
        for x in &shapes {
            number(x, &mut next, &mut text, &mut find);
        }
        for x in &shapes {
            let Some(a) = x.anchor.filter(|a| a.len() >= 18 && !x.hidden()) else { continue };
            let kind = find.object(x).and_then(|i| objects.get(i)).map_or(0, |o| o.0);
            // Notes and the arrows of filters are not printed.
            if matches!(kind, 0x19 | 0x14) {
                continue;
            }
            // About the size that the cells give: groups scale to it, but the
            // text in them does not.
            let v = |i: usize| u16_at(a, 2 * i) as u32;
            let width = |c: u32| s.columns.iter().find(|k| (k.first..=k.last).contains(&c)).map_or(s.usual.0, |k| k.width).unwrap_or(8.43) * 5.25 + 3.0;
            let height = |r: u32| s.rows.get(&r).and_then(|r| r.height).or(s.usual.1).unwrap_or(12.75);
            let across = (v(1)..v(5).min(v(1) + 300)).map(width).sum::<f32>() + v(6) as f32 / 1024.0 * width(v(5)) - v(2) as f32 / 1024.0 * width(v(1));
            let down = (v(3)..v(7).min(v(3) + 3000)).map(height).sum::<f32>() + v(8) as f32 / 256.0 * height(v(7)) - v(4) as f32 / 256.0 * height(v(3));
            let at = if x.group.is_some() { [0.0, 0.0, across.max(1.0), down.max(1.0)] } else { [0.0; 4] };
            let mut body = |x: &Shape| {
                let t = texts.get(find.text(x)?)?;
                Some(format!("<txBody>{}{t}</txBody>", escher::body_props(x)))
            };
            let mut object = |x: &Shape| objects.get(find.object(x)?)?.1.as_ref().map(|id| book::chart_frame(id));
            let d = escher::plain_drawing(x, at, &look, &mut body, &mut object);
            let corner = |n: &str, i: usize| format!("<{n}><col>{}</col><colPart>{}</colPart><row>{}</row><rowPart>{}</rowPart></{n}>", v(i), v(i + 1) as f32 / 1024.0, v(i + 2), v(i + 3) as f32 / 256.0);
            let _ = write!(s.drawing, "<twoCellAnchor>{}{}{d}</twoCellAnchor>", corner("from", 1), corner("to", 5));
        }
        // Charts of Excel 5 are not in such drawings.
        if self.version < 8 {
            for (k, o) in objects.iter().filter_map(|o| o.1.as_ref()).enumerate() {
                let y = 20.0 + 260.0 * k as f32;
                s.drawing.push_str(&book::place(20.0, y, 420.0, 240.0, &book::chart_frame(o)));
            }
        }
    }

    // --- charts ----------------------------------------------------------

    /// Keeps a chart for when the cells it shows are known.
    fn later(&self, book: &mut Book, rec: &[Record]) -> String {
        let id = book.chart(String::new());
        self.charts.borrow_mut().push((format!("xl/charts/c{}.xml", &id[1..]), rec.iter().map(|r| (r.kind, r.body.to_vec())).collect()));
        id
    }

    /// The cells that a formula in a chart refers to.
    fn cells<'a>(&self, f: &[u8], sheets: &'a [Sheet], links: &[usize]) -> Vec<Option<&'a Value>> {
        let mut out = Vec::new();
        let mut p = 0;
        while let Some(&t) = f.get(p) {
            p += 1;
            let a = f.get(p..).unwrap_or(&[]);
            let (sheet, b, n) = match (t & 0x7F, self.version) {
                (0x3B | 0x5B | 0x7B, 8) => (links.get(u16_at(a, 0) as usize).copied(), [u16_at(a, 2), u16_at(a, 6) & 0xFF, u16_at(a, 4), u16_at(a, 8) & 0xFF], 10),
                (0x3A | 0x5A | 0x7A, 8) => (links.get(u16_at(a, 0) as usize).copied(), [u16_at(a, 2), u16_at(a, 4) & 0xFF, u16_at(a, 2), u16_at(a, 4) & 0xFF], 6),
                (0x3B | 0x5B | 0x7B, _) => (Some(u16_at(a, 10) as usize), [u16_at(a, 14) & 0x3FFF, a.get(18).map_or(0, |v| *v as u16), u16_at(a, 16) & 0x3FFF, a.get(19).map_or(0, |v| *v as u16)], 20),
                (0x3A | 0x5A | 0x7A, _) => (Some(u16_at(a, 10) as usize), [u16_at(a, 14) & 0x3FFF, a.get(16).map_or(0, |v| *v as u16), u16_at(a, 14) & 0x3FFF, a.get(16).map_or(0, |v| *v as u16)], 17),
                (0x29 | 0x49 | 0x69, _) => {
                    p += 2;
                    continue;
                }
                (0x10 | 0x15, _) => continue,
                _ => break,
            };
            p += n;
            let Some(s) = sheet.and_then(|i| sheets.get(i)) else { continue };
            for r in b[0]..=b[2].max(b[0]) {
                for c in b[1]..=b[3].max(b[1]) {
                    if out.len() < 32_000 {
                        out.push(s.rows.get(&(r as u32)).and_then(|row| row.cells.get(&(c as u32))).map(|c| &c.0));
                    }
                }
            }
        }
        out
    }

    /// A chart as a `chartSpace`.
    fn chart(&self, rec: &[Record], sheets: &[Sheet], links: &[usize]) -> String {
        #[derive(Default, Clone)]
        struct Series {
            name: Option<String>,
            group: usize,
            fill: Option<Option<[u8; 3]>>,
            line: Option<(Option<[u8; 3]>, f32)>,
            marker: Option<u16>,
            values: Vec<(u32, f64)>,
            categories: Vec<(u32, String)>,
            sizes: Vec<(u32, f64)>,
            numeric: bool,
            /// Colours of single points.
            points: Vec<(u32, [u8; 3])>,
        }
        #[derive(Default, Clone)]
        struct Group {
            kind: &'static str,
            attrs: String,
            second: bool,
            labels: bool,
        }
        #[derive(Default, Clone)]
        struct Axis {
            scale: String,
            grid: bool,
            shown: bool,
            title: Option<String>,
            format: String,
        }
        let (mut series, mut groups): (Vec<Series>, Vec<Group>) = (Vec::new(), Vec::new());
        let mut axes = [[Axis::default(), Axis::default()], [Axis::default(), Axis::default()]];
        let (mut title, mut legend) = (None, None);
        let mut stack: Vec<u16> = Vec::new();
        let mut last = 0u16;
        let (mut parent, mut axis) = (0usize, 0usize);
        let (mut point, mut at, mut text) = (true, 0, None::<String>);
        let mut index = 0;
        #[allow(clippy::type_complexity)]
        let mut cache: Vec<(Vec<(u32, f64)>, Vec<(u32, String)>, bool)> = Vec::new();
        let mut plot_fill = None;
        for r in rec {
            let b = r.body;
            let inside = |k: u16| stack.contains(&k);
            match r.kind {
                0x1033 => stack.push(last),
                0x1034 => {
                    stack.pop();
                }
                0x1003 => series.push(Series::default()),
                // What is shown, as cells; values kept in the chart go over them.
                0x1051 if b.get(1) == Some(&2) && inside(0x1003) => {
                    let v = self.cells(b.get(8..).unwrap_or(&[]), sheets, links);
                    let Some(s) = series.last_mut() else { continue };
                    let shown = |v: &Value| match v {
                        Value::Text(t) => Some(t.clone()),
                        Value::Rich(r) => Some(r.iter().map(|r| &r.1[..]).collect()),
                        Value::Num(n) => Some(n.to_string()),
                        _ => None,
                    };
                    let number = |v: &Value| if let Value::Num(n) = v { Some(*n) } else { None };
                    let all = || v.iter().enumerate().filter_map(|(i, v)| Some((i as u32, (*v)?)));
                    match b[0] {
                        0 => s.name = Some(all().filter_map(|v| shown(v.1)).collect::<Vec<_>>().join(" ")).filter(|n| !n.is_empty()).or(s.name.take()),
                        1 => s.values = all().filter_map(|(i, v)| Some((i, number(v)?))).collect(),
                        2 => {
                            s.numeric = !v.is_empty() && all().all(|v| number(v.1).is_some());
                            s.categories = all().filter_map(|(i, v)| Some((i, shown(v)?))).collect();
                        }
                        _ => s.sizes = all().filter_map(|(i, v)| Some((i, number(v)?))).collect(),
                    }
                }
                0x1045 => {
                    if let Some(s) = series.last_mut() {
                        s.group = u16_at(b, 0) as usize;
                    }
                }
                0x100D => {
                    let t = if self.version == 8 { self.wide(b, 2, 1).0 } else { self.bytes(b, 2, 1) };
                    if inside(0x1025) {
                        text = Some(t);
                    } else if let Some(s) = series.last_mut().filter(|s| s.name.is_none()) {
                        s.name = Some(t);
                    }
                }
                0x1027 => {
                    // What the text before belongs to.
                    match u16_at(b, 0) {
                        1 => title = text.take(),
                        2 => axes[parent.min(1)][1].title = text.take(),
                        3 => axes[parent.min(1)][0].title = text.take(),
                        _ => {}
                    }
                }
                0x1025 => text = None,
                // Formats of the whole series, not of single points.
                0x1006 => (point, at) = (u16_at(b, 0) != 0xFFFF, u16_at(b, 0) as u32),
                0x100A if inside(0x1006) && inside(0x1003) && !point => {
                    if let Some(s) = series.last_mut().filter(|_| u16_at(b, 10) & 1 == 0) {
                        s.fill = Some((u16_at(b, 8) != 0).then(|| [b[0], b[1], b[2]]));
                    }
                }
                0x100A if inside(0x1006) && inside(0x1003) => {
                    if let Some(s) = series.last_mut().filter(|_| point && u16_at(b, 10) & 1 == 0 && u16_at(b, 8) != 0 && b.len() > 2) {
                        s.points.push((at, [b[0], b[1], b[2]]));
                    }
                }
                0x100A if inside(0x1035) => {
                    if u16_at(b, 10) & 1 == 0 && u16_at(b, 8) != 0 && b.len() > 2 {
                        plot_fill = Some([b[0], b[1], b[2]]);
                    }
                }
                0x1007 if inside(0x1006) && inside(0x1003) && !point => {
                    if let Some(s) = series.last_mut().filter(|_| u16_at(b, 8) & 1 == 0 && b.len() > 2) {
                        let w = [0.25, 0.75, 1.5, 2.25][(i16_at(b, 6) + 1).clamp(0, 3) as usize];
                        s.line = Some(((u16_at(b, 4) != 5).then(|| [b[0], b[1], b[2]]), w));
                    }
                }
                0x1009 if inside(0x1006) && inside(0x1003) && !point => {
                    if let Some(s) = series.last_mut().filter(|_| u16_at(b, 10) & 1 == 0) {
                        s.marker = Some(u16_at(b, 8));
                    }
                }
                0x1041 => parent = u16_at(b, 0) as usize,
                0x101D => {
                    axis = (u16_at(b, 0) as usize).min(1);
                    axes[parent.min(1)][axis].shown = true;
                }
                0x101F => {
                    let flags = u16_at(b, 40);
                    let a = &mut axes[parent.min(1)][axis];
                    a.scale.push_str(if flags & 0x40 != 0 { "<scaling><orientation val=\"maxMin\"/>" } else { "<scaling>" });
                    if flags & 0x20 != 0 {
                        a.scale.push_str("<logBase val=\"10\"/>");
                    }
                    if flags & 2 == 0 {
                        let _ = write!(a.scale, "<max val=\"{}\"/>", f64_at(b, 8));
                    }
                    if flags & 1 == 0 {
                        let _ = write!(a.scale, "<min val=\"{}\"/>", f64_at(b, 0));
                    }
                    a.scale.push_str("</scaling>");
                    if flags & 4 == 0 {
                        let _ = write!(a.scale, "<majorUnit val=\"{}\"/>", f64_at(b, 16));
                    }
                }
                0x1020 if u16_at(b, 6) & 4 != 0 => axes[parent.min(1)][axis].scale = "<scaling><orientation val=\"maxMin\"/></scaling>".into(),
                0x1021 if u16_at(b, 0) == 1 => axes[parent.min(1)][axis].grid = true,
                0x104E if inside(0x101D) => {
                    let id = u16_at(b, 0);
                    axes[parent.min(1)][axis].format = self.formats.iter().find(|f| f.0 == id).map(|f| f.1.clone()).unwrap_or_else(|| super::numfmt::builtin(id as u32).into());
                }
                0x1014 => groups.push(Group { second: parent == 1, ..Group::default() }),
                0x1015 => legend = Some(b.get(16).copied().unwrap_or(3)),
                0x100C if !point || !inside(0x1003) => {
                    if let Some(g) = groups.last_mut().filter(|_| u16_at(b, 0) & 3 != 0) {
                        g.labels = true;
                    }
                }
                0x1017..=0x101B | 0x103E | 0x103F | 0x1040 => {
                    if let Some(g) = groups.last_mut() {
                        let f = |at: usize| {
                            let v = u16_at(b, at);
                            if v & 4 != 0 || r.kind != 0x1017 && v & 2 != 0 { "percentStacked" } else if v & if r.kind == 0x1017 { 2 } else { 1 } != 0 { "stacked" } else { "" }
                        };
                        match r.kind {
                            0x1017 => {
                                let way = f(4);
                                g.kind = "barChart";
                                g.attrs = format!("<barDir val=\"{}\"/><grouping val=\"{}\"/>", if u16_at(b, 4) & 1 != 0 { "bar" } else { "col" }, if way.is_empty() { "clustered" } else { way });
                            }
                            0x1018 | 0x101A => {
                                let way = f(0);
                                g.kind = if r.kind == 0x1018 { "lineChart" } else { "areaChart" };
                                g.attrs = format!("<grouping val=\"{}\"/>", if way.is_empty() { "standard" } else { way });
                            }
                            0x1019 => {
                                let hole = u16_at(b, 2);
                                g.kind = if hole > 0 { "doughnutChart" } else { "pieChart" };
                                g.attrs = format!("<varyColors val=\"1\"/><firstSliceAng val=\"{}\"/><holeSize val=\"{hole}\"/>", u16_at(b, 0));
                            }
                            0x101B => {
                                g.kind = if u16_at(b, 4) & 1 != 0 { "bubbleChart" } else { "scatterChart" };
                                g.attrs = "<scatterStyle val=\"lineMarker\"/>".into();
                            }
                            0x103F => (g.kind, g.attrs) = ("areaChart", "<grouping val=\"standard\"/>".into()),
                            _ => {
                                g.kind = "radarChart";
                                g.attrs = format!("<radarStyle val=\"{}\"/>", if r.kind == 0x1040 { "filled" } else { "marker" });
                            }
                        }
                        // Gaps between bars are last in the element.
                        if r.kind == 0x1017 {
                            g.attrs.push_str(&format!("\0<gapWidth val=\"{}\"/><overlap val=\"{}\"/>", u16_at(b, 2), -i16_at(b, 0)));
                        }
                    }
                }
                // The values as they were last.
                0x1065 => {
                    index = u16_at(b, 0);
                    cache = vec![(Vec::new(), Vec::new(), false); series.len()];
                }
                0x203 | 0x204 | 0x205 | 0x201 if index > 0 => {
                    let (row, col) = (u16_at(b, 0) as u32, u16_at(b, 2) as usize);
                    let (Some(s), Some(c)) = (series.get_mut(col), cache.get_mut(col)) else { continue };
                    match r.kind {
                        0x203 => {
                            c.0.push((row, f64_at(b, 6)));
                            c.1.push((row, f64_at(b, 6).to_string()));
                            c.2 = true;
                        }
                        0x204 => c.1.push((row, if self.version == 8 { self.wide(b, 6, 2).0 } else { self.bytes(b, 6, 2) })),
                        _ => continue,
                    }
                    match index {
                        1 => s.values = c.0.clone(),
                        2 => (s.categories, s.numeric) = (c.1.clone(), c.2),
                        _ => s.sizes = c.0.clone(),
                    }
                }
                _ => {}
            }
            if !matches!(r.kind, 0x1033 | 0x1034) {
                last = r.kind;
            }
        }
        // Put together.
        let cached = |tag: &str, v: &[(u32, String)], numeric: bool| {
            let (a, b) = if numeric { ("numRef", "numCache") } else { ("strRef", "strCache") };
            let n = v.iter().map(|p| p.0 + 1).max().unwrap_or(0);
            let mut x = format!("<{tag}><{a}><{b}><ptCount val=\"{n}\"/>");
            for (i, t) in v {
                let _ = write!(x, "<pt idx=\"{i}\"><v>");
                escape(&mut x, t);
                x.push_str("</v></pt>");
            }
            let _ = write!(x, "</{b}></{a}></{tag}>");
            x
        };
        let rich = |t: &str, size: u32| {
            let mut x = format!("<title><tx><rich><bodyPr/><p><pPr><defRPr sz=\"{size}\"/></pPr><r><rPr sz=\"{size}\" b=\"1\"/><t>");
            escape(&mut x, t);
            x.push_str("</t></r></p></rich></tx></title>");
            x
        };
        let mut x = String::from("<chartSpace><chart>");
        match title.filter(|t| !t.is_empty()) {
            Some(t) => x.push_str(&rich(&t, 1200)),
            None => x.push_str("<autoTitleDeleted val=\"1\"/>"),
        }
        x.push_str("<plotArea>");
        for (k, g) in groups.iter().enumerate().filter(|g| !g.1.kind.is_empty()) {
            let xy = matches!(g.kind, "scatterChart" | "bubbleChart");
            let (head, tail) = g.attrs.split_once('\0').unwrap_or((&g.attrs, ""));
            let _ = write!(x, "<{}>{head}", g.kind);
            for (i, s) in series.iter().enumerate().filter(|s| s.1.group == k && !s.1.values.is_empty()) {
                let _ = write!(x, "<ser><idx val=\"{i}\"/><order val=\"{i}\"/>");
                if let Some(n) = &s.name {
                    x.push_str(&cached("tx", &[(0, n.clone())], false));
                }
                // Excel's own colours for what is automatic.
                let auto = |from: usize, i: usize| self.palette.get(from + i % 8).copied();
                let lines = matches!(g.kind, "lineChart" | "scatterChart" | "radarChart");
                let pie = matches!(g.kind, "pieChart" | "doughnutChart");
                let mut s = s.clone();
                if !lines {
                    s.fill = s.fill.or(Some(auto(16, i)));
                    s.line = s.line.or(Some((Some([0; 3]), 0.5)));
                } else {
                    s.line = s.line.or(Some((auto(24, i), 0.75)));
                }
                if pie {
                    for (k, _) in &s.values {
                        if !s.points.iter().any(|p| p.0 == *k) {
                            s.points.extend(auto(16, *k as usize).map(|c| (*k, c)));
                        }
                    }
                }
                if s.fill.is_some() || s.line.is_some() {
                    x.push_str("<spPr>");
                    match s.fill {
                        Some(Some(c)) => drop(write!(x, "<solidFill><srgbClr val=\"{}\"/></solidFill>", hex(c))),
                        Some(None) => x.push_str("<noFill/>"),
                        None => {}
                    }
                    match s.line {
                        Some((Some(c), w)) => drop(write!(x, "<ln w=\"{}\"><solidFill><srgbClr val=\"{}\"/></solidFill></ln>", (w * 12700.0) as i64, hex(c))),
                        Some((None, _)) => x.push_str("<ln><noFill/></ln>"),
                        None => {}
                    }
                    x.push_str("</spPr>");
                }
                for (k, c) in &s.points {
                    let _ = write!(x, "<dPt><idx val=\"{k}\"/><spPr><solidFill><srgbClr val=\"{}\"/></solidFill></spPr></dPt>", hex(*c));
                }
                if let Some(m) = s.marker {
                    let name = ["none", "square", "diamond", "triangle", "x", "star", "dash", "dash", "circle", "plus"].get(m as usize).unwrap_or(&"square");
                    let _ = write!(x, "<marker><symbol val=\"{name}\"/></marker>");
                }
                if !s.categories.is_empty() {
                    x.push_str(&cached(if xy { "xVal" } else { "cat" }, &s.categories, s.numeric));
                }
                let v: Vec<(u32, String)> = s.values.iter().map(|v| (v.0, v.1.to_string())).collect();
                x.push_str(&cached(if xy { "yVal" } else { "val" }, &v, true));
                if !s.sizes.is_empty() {
                    let v: Vec<(u32, String)> = s.sizes.iter().map(|v| (v.0, v.1.to_string())).collect();
                    x.push_str(&cached("bubbleSize", &v, true));
                }
                x.push_str("</ser>");
            }
            if g.labels {
                let pie = matches!(g.kind, "pieChart" | "doughnutChart");
                let _ = write!(x, "<dLbls><showVal val=\"{}\"/><showPercent val=\"{}\"/></dLbls>", !pie as u8, pie as u8);
            }
            x.push_str(tail);
            if !matches!(g.kind, "pieChart" | "doughnutChart") {
                let a = if g.second { (3, 4) } else { (1, 2) };
                let _ = write!(x, "<axId val=\"{}\"/><axId val=\"{}\"/>", a.0, a.1);
            }
            let _ = write!(x, "</{}>", g.kind);
        }
        for second in [false, true] {
            let Some(g) = groups.iter().find(|g| g.second == second && !g.kind.is_empty() && !matches!(g.kind, "pieChart" | "doughnutChart")) else { continue };
            let xy = matches!(g.kind, "scatterChart" | "bubbleChart");
            let bars = g.attrs.contains("\"bar\"");
            let ids = if second { [3, 4] } else { [1, 2] };
            for (k, a) in axes[second as usize].iter().enumerate() {
                let tag = if k == 0 && !xy { "catAx" } else { "valAx" };
                let scale = if a.scale.is_empty() { "<scaling/>" } else { &a.scale };
                let (scaling, unit) = scale.split_once("<majorUnit").map_or((scale, String::new()), |(a, b)| (a, format!("<majorUnit{b}")));
                let side = match (k == 0, bars, second) {
                    (true, false, _) => "b",
                    (true, true, _) => "l",
                    (false, true, _) => "b",
                    (false, false, false) => "l",
                    (false, false, true) => "r",
                };
                let hidden = !a.shown || second && k == 0;
                let _ = write!(x, "<{tag}><axId val=\"{}\"/>{scaling}<delete val=\"{}\"/><axPos val=\"{side}\"/>", ids[k], hidden as u8);
                if a.grid {
                    x.push_str("<majorGridlines/>");
                }
                if let Some(t) = a.title.as_ref().filter(|t| !t.is_empty()) {
                    x.push_str(&rich(t, 1000));
                }
                if !a.format.is_empty() {
                    x.push_str("<numFmt formatCode=\"");
                    escape(&mut x, &a.format);
                    x.push_str("\" sourceLinked=\"0\"/>");
                }
                let _ = write!(x, "<crossAx val=\"{}\"/>{}{unit}</{tag}>", ids[1 - k], if second && k == 1 { "<crosses val=\"max\"/>" } else { "" });
            }
        }
        if let Some(c) = plot_fill {
            let _ = write!(x, "<spPr><solidFill><srgbClr val=\"{}\"/></solidFill></spPr>", hex(c));
        }
        x.push_str("</plotArea>");
        if let Some(l) = legend {
            let _ = write!(x, "<legend><legendPos val=\"{}\"/></legend>", ["b", "tr", "t", "r", "l"].get(l as usize).unwrap_or(&"r"));
        }
        x.push_str("</chart></chartSpace>");
        x
    }
}

/// Which object and which text each shape has, by its id.
#[derive(Default)]
struct Numbers(Vec<(u32, Option<usize>, Option<usize>)>);

impl Numbers {
    fn object(&self, x: &Shape) -> Option<usize> {
        self.0.iter().find(|n| n.0 == x.id)?.1
    }
    fn text(&self, x: &Shape) -> Option<usize> {
        self.0.iter().find(|n| n.0 == x.id)?.2
    }
}

fn number(x: &Shape, next: &mut usize, text: &mut usize, out: &mut Numbers) {
    let take = |on: bool, n: &mut usize| on.then(|| { *n += 1; *n - 1 });
    let o = take(x.data.is_some(), next);
    let t = take(x.text.is_some(), text);
    out.0.push((x.id, o, t));
    for i in x.group.iter().flat_map(|g| &g.1) {
        number(i, next, text, out);
    }
}

/// Characters of one or two bytes, and how many bytes they took.
fn chars(b: &[u8], n: usize, wide: bool) -> (String, usize) {
    if wide {
        let u: Vec<u16> = b.chunks_exact(2).take(n).map(|b| u16::from_le_bytes([b[0], b[1]])).collect();
        (String::from_utf16_lossy(&u), 2 * n)
    } else {
        (b.iter().take(n).map(|b| *b as char).collect(), n)
    }
}

/// Reads over the borders of records that go on with each other.
struct Parts<'a> {
    parts: &'a [&'a [u8]],
    i: usize,
    p: usize,
}

impl Parts<'_> {
    fn at_end(&self) -> bool {
        self.i >= self.parts.len() || self.i + 1 == self.parts.len() && self.p >= self.parts[self.i].len()
    }
    fn u8(&mut self) -> u8 {
        while self.i < self.parts.len() && self.p >= self.parts[self.i].len() {
            (self.i, self.p) = (self.i + 1, 0);
        }
        let v = self.parts.get(self.i).and_then(|b| b.get(self.p)).copied().unwrap_or(0);
        self.p += 1;
        v
    }
    fn u16(&mut self) -> u16 {
        u16::from_le_bytes([self.u8(), self.u8()])
    }
    fn u32(&mut self) -> u32 {
        self.u16() as u32 | (self.u16() as u32) << 16
    }
    fn skip(&mut self, mut n: usize) {
        while n > 0 && !self.at_end() {
            let left = self.parts[self.i].len().saturating_sub(self.p);
            if left == 0 {
                (self.i, self.p) = (self.i + 1, 0);
                continue;
            }
            let k = left.min(n);
            self.p += k;
            n -= k;
        }
    }
    /// Characters; where a record ends within them, the next one starts
    /// with a byte that says how wide they are there.
    fn chars(&mut self, n: usize, wide: bool) -> Vec<u16> {
        let mut out = Vec::with_capacity(n.min(1 << 16));
        let mut wide = wide;
        while out.len() < n {
            let Some(b) = self.parts.get(self.i) else { break };
            if self.p >= b.len() {
                (self.i, self.p) = (self.i + 1, 1);
                match self.parts.get(self.i).and_then(|b| b.first()) {
                    Some(f) => wide = f & 1 != 0,
                    None => break,
                }
                continue;
            }
            if wide {
                out.push(u16_at(b, self.p));
                self.p += 2;
            } else {
                out.push(b[self.p] as u16);
                self.p += 1;
            }
        }
        out
    }
}

/// The address in a hyperlink record.
fn link(b: &[u8]) -> Option<String> {
    let flags = u32_at(b, 28);
    let mut p = 32;
    let wide = |p: &mut usize, bytes: bool| {
        let n = u32_at(b, *p) as usize * if bytes { 1 } else { 2 };
        let s = b.get(*p + 4..(*p + 4).checked_add(n)?.min(b.len()))?;
        *p += 4 + n;
        let u: Vec<u16> = s.chunks_exact(2).map(|b| u16::from_le_bytes([b[0], b[1]])).take_while(|c| *c != 0).collect();
        Some(String::from_utf16_lossy(&u))
    };
    if flags & 0x14 != 0 {
        wide(&mut p, false)?;
    }
    if flags & 0x80 != 0 {
        wide(&mut p, false)?;
    }
    let mut to = String::new();
    if flags & 1 != 0 {
        if flags & 0x100 != 0 {
            to = wide(&mut p, false)?;
        } else {
            let id = b.get(p..p + 4)?;
            p += 16;
            if id == [0xE0, 0xC9, 0xEA, 0x79] {
                to = wide(&mut p, true)?;
            } else {
                let n = u32_at(b, p + 2) as usize;
                to = b.get(p + 6..(p + 6).checked_add(n)?.min(b.len()))?.iter().take_while(|c| **c != 0).map(|c| *c as char).collect();
                p += 6 + n + 24;
                p += 4 + u32_at(b, p) as usize;
            }
        }
    }
    if flags & 8 != 0 {
        to = format!("{to}#{}", wide(&mut p, false)?);
    }
    (!to.is_empty()).then_some(to)
}
