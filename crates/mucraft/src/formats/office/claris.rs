//! Spreadsheets and databases of ClarisWorks and AppleWorks 5 and 6
//! (`.cwk`): zones with their size before them, whose tables say how many
//! entries of which size they have.

use super::book::{Book, Column, Font, Look, Page, Row, Sheet, Value};
use super::package::Package;
use crate::error::{Error, Result};
use crate::util::codepage;

pub fn is_claris(d: &[u8]) -> bool {
    d.get(4..8) == Some(b"BOBO") && d.len() > 0x40
}

/// The code page of the Macintosh.
const MAC: u16 = 10000;

fn u16_at(d: &[u8], p: usize) -> usize {
    d.get(p..p + 2).map_or(0, |b| u16::from_be_bytes([b[0], b[1]]) as usize)
}

fn u32_at(d: &[u8], p: usize) -> usize {
    d.get(p..p + 4).map_or(0, |b| u32::from_be_bytes([b[0], b[1], b[2], b[3]]) as usize)
}

/// Text with its length before it.
fn text(d: &[u8]) -> String {
    let n = d.first().map_or(0, |n| *n as usize);
    codepage::decode(MAC, d.get(1..1 + n).unwrap_or(&[]))
}

/// A number of ten bytes.
fn number(d: &[u8]) -> Option<f64> {
    let b = d.get(..10)?;
    let e = u16_at(b, 0);
    let m = u64::from_be_bytes(b[2..].try_into().ok()?);
    let v = m as f64 * 2f64.powi((e & 0x7FFF) as i32 - 16383 - 63);
    Some(if e & 0x8000 != 0 { -v } else { v }).filter(|v| v.is_finite())
}

/// A table: its header, and its entries.
struct Entries<'a> {
    head: &'a [u8],
    size: usize,
    all: &'a [u8],
}

impl<'a> Entries<'a> {
    /// The table whose size is at `p`, and where it ends.
    fn read(d: &'a [u8], p: usize) -> Option<(Entries<'a>, usize)> {
        let n = u32_at(d, p);
        let z = d.get(p + 4..(p + 4).checked_add(n)?)?;
        let (count, size, head) = (u16_at(z, 0), u16_at(z, 6), u16_at(z, 8));
        if n < 12 || size == 0 || 12 + head + count * size > n {
            return None;
        }
        Some((Entries { head: &z[12..12 + head], size, all: &z[12 + head..12 + head + count * size] }, p + 4 + n))
    }

    fn get(&self, n: usize) -> &'a [u8] {
        self.all.get(n * self.size..(n + 1) * self.size).unwrap_or(&[])
    }
}

/// The styles of cells: a list of numbers, the styles they stand for, and
/// what those are made of.
#[derive(Default)]
struct Styles<'a> {
    lookup: Option<Entries<'a>>,
    styles: Option<Entries<'a>>,
    chars: Option<Entries<'a>>,
    cells: Option<Entries<'a>>,
    fonts: Option<Entries<'a>>,
}

impl<'a> Styles<'a> {
    fn read(d: &'a [u8]) -> Styles<'a> {
        let mut s = Styles::default();
        let start = d.windows(4).enumerate().filter(|w| w.1 == b"STYL").map(|w| w.0 + 8).find(|p| Entries::read(d, p + 4).or_else(|| Entries::read(d, *p)).is_some_and(|e| e.0.head.starts_with(b"STYL")));
        let Some(mut p) = start else { return s };
        while p + 4 <= d.len() {
            if u32_at(d, p) == 0 {
                p += 4;
                continue;
            }
            let Some((e, end)) = Entries::read(d, p) else { break };
            let slot = match e.head.get(..4) {
                Some(b"STYL") => &mut s.styles,
                Some(b"CHAR") => &mut s.chars,
                Some(b"CELL") => &mut s.cells,
                Some(b"LKUP") => &mut s.lookup,
                Some(b"FNTM") => &mut s.fonts,
                _ => {
                    p = end;
                    continue;
                }
            };
            slot.get_or_insert(e);
            p = end;
        }
        s
    }

    fn look(&self, n: usize) -> Look {
        let mut l = plain();
        let (Some(lookup), Some(styles)) = (&self.lookup, &self.styles) else { return l };
        let s = styles.get(u16_at(lookup.get(n), 0));
        if s.len() < 24 {
            return l;
        }
        if let Some(c) = self.chars.as_ref().map(|c| c.get(u16_at(s, 18))).filter(|c| c.len() >= 20) {
            if let Some(f) = self.fonts.as_ref().map(|f| text(f.get(u16_at(c, 14)).get(4..).unwrap_or(&[]))).filter(|f| !f.is_empty()) {
                l.font.name = f;
            }
            let on = u16_at(c, 16);
            (l.font.bold, l.font.italic, l.font.underline) = (on & 1 != 0, on & 2 != 0, on & 4 != 0 || u16_at(c, 20) == 1);
            if c[18] > 0 {
                l.font.size = c[18] as f32;
            }
            // The other colours are not known.
            l.font.color = match c[19] {
                6 => Some([0xDD, 0, 0]),
                0xC4 => Some([0, 0xCC, 0xCC]),
                0xEA => Some([0, 0x88, 0]),
                _ => None,
            };
        }
        if let Some(c) = self.cells.as_ref().map(|c| c.get(u16_at(s, 20))).filter(|c| c.len() >= 14) {
            let dot = |n: u8| if n == 0 { String::new() } else { format!(".{}", "0".repeat(n.min(15) as usize)) };
            let digits = dot(c[11]);
            l.format = match c[10] {
                1 => format!("\"$\"#,##0{digits}"),
                2 => format!("0{digits}%"),
                3 => format!("0{digits}E+00"),
                4 => format!("0{digits}"),
                5 => DATE.into(),
                6 => "mmm d, yyyy".into(),
                7 => "mmmm d, yyyy".into(),
                8 => "ddd, mmm d, yyyy".into(),
                9 => "dddd, mmmm d, yyyy".into(),
                14 => "h:mm AM/PM".into(),
                15 => "h:mm:ss AM/PM".into(),
                16 => "hh:mm".into(),
                17 => TIME.into(),
                _ => String::new(),
            };
            l.across = ["", "left", "center", "right"].get(c[12] as usize).copied().unwrap_or("");
        }
        l
    }
}

const DATE: &str = "m/d/yyyy";
const TIME: &str = "hh:mm:ss";

fn plain() -> Look {
    Look { font: Font { name: "Geneva".into(), size: 9.0, ..Font::default() }, down: "bottom", ..Look::default() }
}

/// Rows of a piece of a column.
const PIECE: usize = 64;

pub fn read(d: &[u8]) -> Result<Package> {
    let set = d.windows(4).position(|w| w == b"DSET").filter(|p| *p >= 4).ok_or_else(|| Error::Unsupported("this version of ClarisWorks".into()))?;
    let (head, mut p) = Entries::read(d, set + 4).ok_or_else(|| Error::Unsupported("this version of ClarisWorks".into()))?;
    let base = match u16_at(head.head, 0) >> 8 {
        2 => false,
        3 => true,
        _ => return Err(Error::Unsupported("texts, drawings and presentations of ClarisWorks".into())),
    };
    let styles = Styles::read(d);
    let mut b = Book::new(plain());
    b.base1904 = true;
    let mut s = Sheet::new("Sheet1");
    let at = |p: usize| u16_at(d, p) as f32;
    // The page: its size, its margins from the top around to the left.
    let (height, width) = (at(0x1E), at(0x20));
    if (72.0..5000.0).contains(&width) && (72.0..5000.0).contains(&height) {
        let edge = |p: usize, whole: f32| at(p).min(whole / 3.0);
        s.page = Page { size: Some((width, height)), margin: [edge(0x22, height), edge(0x28, width), edge(0x26, height), edge(0x24, width), 0.0, 0.0], ..Page::default() };
    }
    // Fields of a database: text, numbers, dates and times.
    let mut fields: Vec<u8> = Vec::new();
    if base {
        while u32_at(d, p) == 0 && p < d.len() {
            p += 4;
        }
        if let Some((f, end)) = Entries::read(d, p) {
            fields = f.all.chunks_exact(f.size).map(|f| f.get(64).copied().unwrap_or(0)).collect();
            p = end;
        }
        for c in 0..fields.len().max(1) as u32 {
            s.columns.push(Column { first: c, last: c, width: Some(if c == 0 { -144.0 } else { -72.0 }), hidden: false, style: 0 });
        }
    } else if let Some(w) = width_table(head.head) {
        for (c, w) in w.iter().enumerate().filter(|w| *w.1 > 0) {
            s.columns.push(Column { first: c as u32, last: c as u32, width: Some(-(*w as f32) * 2.0), hidden: false, style: 0 });
        }
    }
    s.usual = (Some(-72.0), Some(14.0));
    let kinds: Vec<u32> = (0..4).map(|k| b.look(&Look { font: Font { size: 12.0, ..plain().font }, format: ["", "", DATE, TIME][k].into(), ..plain() })).collect();
    let mut known: std::collections::HashMap<usize, (u32, f32)> = Default::default();
    // The places of the columns' pieces, of 256 columns at a time.
    let Some(table) = d[p..].windows(4).position(|w| w == b"CTAB").map(|n| p + n) else { return Ok(done(b, s)) };
    p = (table - 4) + 4 + u32_at(d, table - 4);
    for column in (0..256).filter(|c| u32_at(d, table + 8 + c * 4) != 0) {
        if d.get(p + 4..p + 8) != Some(b"COLM") {
            break;
        }
        let first = u16_at(d, p + 8);
        p += 4 + u32_at(d, p);
        let mut piece = first;
        while d.get(p + 4..p + 8) == Some(b"CHNK") {
            let n = u32_at(d, p);
            let Some(z) = d.get(p + 4..(p + 4).saturating_add(n)) else { break };
            for r in 0..PIECE {
                let at = u16_at(z, 12 + r * 2);
                let Some(cell) = z.get(at + 2..at + 2 + u16_at(z, at)).filter(|c| at >= 12 + PIECE * 2 && c.len() > 1) else { continue };
                let row = (piece * PIECE + r) as u32;
                let (v, style) = if base {
                    let kind = fields.get(column).copied().unwrap_or(0).min(3);
                    let v = if kind == 0 {
                        let t = cell.get(2..2 + u16_at(cell, 0)).unwrap_or(&[]);
                        Some(Value::Text(codepage::decode(MAC, t).replace('\r', "\n")))
                    } else {
                        number(&cell[2.min(cell.len())..]).map(Value::Num)
                    };
                    (v, (kinds[kind as usize], 12.0))
                } else {
                    let n = u16_at(cell, 2);
                    let style = *known.entry(n).or_insert_with(|| {
                        let l = styles.look(n);
                        (b.look(&l), l.font.size)
                    });
                    (value(cell[0], cell.get(4..).unwrap_or(&[])), style)
                };
                let Some(v) = v else { continue };
                s.set(row, column as u32, v, style.0);
                if style.1 > 11.0 {
                    let h = style.1 * 1.35;
                    let row: &mut Row = s.rows.entry(row).or_default();
                    row.height = Some(row.height.map_or(h, |v| v.max(h)));
                }
            }
            piece += 1;
            p += 4 + n;
        }
    }
    if base {
        // Records that are gone leave no empty rows.
        s.rows = std::mem::take(&mut s.rows).into_values().zip(0..).map(|(r, n)| (n, r)).collect();
    }
    Ok(done(b, s))
}

fn done(mut b: Book, mut s: Sheet) -> Package {
    // Columns that the paper is wide enough for go on one page.
    let used = s.rows.values().filter_map(|r| r.cells.keys().next_back()).max().map_or(0, |c| c + 1);
    let wide: f32 = (0..used).map(|c| s.columns.iter().find(|k| k.first == c).and_then(|k| k.width).map_or(72.0, |w| -w)).sum();
    if let Some((width, _)) = s.page.size {
        let m = &mut s.page.margin;
        let room = (width - wide - 1.0) / 2.0;
        if m[1] + m[3] > room * 2.0 && room >= 12.0 {
            (m[1], m[3]) = (room, room);
        }
    }
    b.sheets.push(s);
    b.finish()
}

/// Half the widths of 256 columns: they follow the usual width and height.
fn width_table(h: &[u8]) -> Option<&[u8]> {
    let p = (16..h.len().saturating_sub(272)).step_by(2).find(|p| (1..=1000).contains(&u16_at(h, *p)) && (6..=100).contains(&u16_at(h, p + 2)) && h[p + 4..p + 12] == [0; 8] && h[p + 16] as usize * 2 <= 2 * u16_at(h, *p).max(127))?;
    h.get(p + 16..p + 272)
}

/// The value of a cell of a spreadsheet.
fn value(kind: u8, d: &[u8]) -> Option<Value> {
    match kind {
        0 | 1 => d.get(..2).map(|b| Value::Num(i16::from_be_bytes([b[0], b[1]]) as f64)),
        2 => number(d).map(Value::Num),
        3 => Some(Value::Text(text(d).replace('\r', "\n"))),
        // A formula: its bytes with their length before them, then its
        // result with its kind.
        4 => {
            let p = 3 + *d.get(2)? as usize;
            let kind = *d.get(p)?;
            value(if kind == 4 { return None } else { kind }, &d[p + 1..])
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::AnyDocument;

    fn w(v: &[u16]) -> Vec<u8> {
        v.iter().flat_map(|v| v.to_be_bytes()).collect()
    }

    /// A table with its size before it.
    fn table(head: &[u8], size: usize, all: &[&[u8]]) -> Vec<u8> {
        let mut b = ((12 + head.len() + size * all.len()) as u32).to_be_bytes().to_vec();
        b.extend(w(&[all.len() as u16, 0xFFFF, 0, size as u16, head.len() as u16, 1]));
        b.extend(head);
        for e in all {
            b.extend(*e);
            b.resize(b.len() + size - e.len(), 0);
        }
        b
    }

    fn zone(name: &[u8], b: &[u8]) -> Vec<u8> {
        [&((name.len() + b.len()) as u32).to_be_bytes(), name, b].concat()
    }

    /// Columns with the cells of their first rows.
    fn columns(all: &[&[&[u8]]]) -> Vec<u8> {
        let mut head = w(&[0, 2]);
        for c in 0..256 {
            head.extend(((c < all.len()) as u32).to_be_bytes());
        }
        let mut d = [&[0, 0, 0x20, 0, 0, 1][..], &zone(b"CTAB", &head)].concat();
        for c in all {
            d.extend(zone(b"COLM", &[0, 0, 0, 0, 0, 0, 0, 1]));
            let (mut places, mut cells) = (Vec::new(), Vec::new());
            for v in *c {
                places.push(if v.is_empty() { 0 } else { 140 + cells.len() as u16 });
                cells.extend(w(&[v.len() as u16]));
                cells.extend(*v);
            }
            places.resize(PIECE, 0);
            d.extend(zone(b"CHNK", &[w(&[1, 0x200, 0, 0]), w(&places), cells].concat()));
        }
        d
    }

    fn start() -> Vec<u8> {
        let mut d = b"\x05\x81\x76\0BOBO".to_vec();
        d.resize(0x1E, 0);
        d.extend(w(&[400, 500, 20, 20, 20, 20]));
        d.resize(0x60, 0);
        d
    }

    fn page(d: &[u8]) -> String {
        AnyDocument::from_bytes(d.to_vec(), "cwk").unwrap().text(0)
    }

    #[test]
    fn spreadsheet() {
        let mut d = start();
        d.extend(b"DSET");
        d.extend(table(&w(&[0x200, 1]), 0x30, &[&[]]));
        let fifth = [0x3F, 0xFC, 0xCC, 0xCC, 0xCC, 0xCC, 0xCC, 0xCC, 0xD0, 0];
        d.extend(columns(&[&[b"\x03\0\0\x01\x04caf\x8E", b"", b"\x04\0\0\0\0\0\x04\x10\0\x02\x1F\0\0\x07"], &[&[&[2, 0, 0, 1][..], &fifth].concat()]]));
        // Style 1 is a percentage of one digit in bold.
        let style = [&[0; 18][..], &w(&[0, 1, 0, 0, 0])].concat();
        let bold = [&[0; 16][..], &[0, 1, 12, 1]].concat();
        let share = [&[0; 10][..], &[2, 1, 0, 0]].concat();
        let all = [
            vec![0; 4],
            table(b"STYL", 28, &[&style]),
            table(b"CHAR", 20, &[&bold]),
            table(b"CELL", 20, &[&[], &share]),
            table(b"LKUP", 2, &[&[0, 1], &[0, 0]]),
            table(b"FNTM", 68, &[b"\0\x03\0\x02\x06Geneva"]),
        ]
        .concat();
        d.extend(b"STYL");
        d.extend((all.len() as u32).to_be_bytes());
        d.extend(all);
        let t = page(&d);
        assert_eq!(t.split_whitespace().collect::<Vec<_>>(), ["café", "20.0%", "7"], "{t}");
        for n in (8..d.len()).step_by(11) {
            let _ = read(&d[..n]);
        }
    }

    #[test]
    fn database() {
        let mut d = start();
        d.extend(b"DSET");
        d.extend(table(&w(&[0x300, 1]), 0x2A, &[&[]]));
        d.extend([0; 4]);
        let field = |name: &[u8], kind: u8| {
            let mut f = name.to_vec();
            f.resize(64, 0);
            f.push(kind);
            f
        };
        d.extend(table(&[], 172, &[&field(b"\x04name", 0), &field(b"\x04date", 2)]));
        d.extend(columns(&[&[b"\0\x02it", b"", b"\0\x02is"], &[&[0, 0, 0x40, 0x0E, 0x8E, 0xAD, 0, 0, 0, 0, 0, 0]]]));
        let t = page(&d);
        assert_eq!(t.split_whitespace().collect::<Vec<_>>(), ["it", "1/1/2004", "is"], "{t}");
        // Texts are not read yet.
        let at = d.windows(4).position(|w| w == b"DSET").unwrap() + 20;
        d[at] = 1;
        assert!(read(&d).is_err());
    }
}
