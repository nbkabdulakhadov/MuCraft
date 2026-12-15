//! Binary workbooks in zip packages (`.xlsb`, MS-XLSB): the parts with the
//! cells and styles are lists of records; drawings are as in `.xlsx`.

use super::book::{Book, Column, Font, Look, Sheet, Value};
use super::escher::{u16_at, u32_at};
use super::package::Package;
use super::xls::error_name;
use crate::error::{Error, Result};

/// Records by their number, each with its data.
fn records(d: &[u8]) -> impl Iterator<Item = (u32, &[u8])> {
    let mut p = 0;
    std::iter::from_fn(move || {
        let mut id = *d.get(p)? as u32;
        p += 1;
        if id & 0x80 != 0 {
            id = (id & 0x7F) | (*d.get(p)? as u32 & 0x7F) << 7;
            p += 1;
        }
        let mut n = 0usize;
        for k in 0..4 {
            let b = *d.get(p)? as usize;
            p += 1;
            n |= (b & 0x7F) << (7 * k);
            if b & 0x80 == 0 {
                break;
            }
        }
        let b = &d[p.min(d.len())..p.saturating_add(n).min(d.len())];
        p = p.saturating_add(n);
        Some((id, b))
    })
}

/// A string with its length before it, and where it ends.
fn string(b: &[u8], p: usize) -> (String, usize) {
    let n = u32_at(b, p) as usize;
    if n == 0xFFFF_FFFF {
        return (String::new(), p + 4);
    }
    let e = (p + 4).saturating_add(n.saturating_mul(2));
    let u: Vec<u16> = b.get(p + 4..e.min(b.len())).unwrap_or(&[]).chunks_exact(2).map(|b| u16::from_le_bytes([b[0], b[1]])).collect();
    (String::from_utf16_lossy(&u), e)
}

fn f64_at(d: &[u8], p: usize) -> f64 {
    d.get(p..p + 8).map_or(0.0, |b| f64::from_le_bytes(b.try_into().unwrap()))
}

struct Reader {
    palette: Vec<[u8; 3]>,
    fonts: Vec<Font>,
    strings: Vec<Value>,
    looks: Vec<u32>,
}

impl Reader {
    /// A colour of eight bytes: how it is given, its index, tint and value.
    fn color(&self, b: &[u8]) -> Option<[u8; 3]> {
        let kind = b.first()? >> 1;
        match kind {
            1 => match *b.get(1)? {
                i @ 0..=7 => self.palette.get(i as usize).copied(),
                i @ 8..=63 => self.palette.get(i as usize - 8).copied(),
                _ => None,
            },
            // Themes have their colour beside, too.
            2 | 3 if b.len() >= 8 && (kind == 2 || b[7] != 0 || b[4..7] != [0; 3]) => Some([b[4], b[5], b[6]]),
            3 => Some([[255; 3], [0; 3], [0xE7, 0xE6, 0xE6], [0x44, 0x54, 0x6A], [0x44, 0x72, 0xC4], [0xED, 0x7D, 0x31], [0xA5; 3], [0xFF, 0xC0, 0], [0x5B, 0x9B, 0xD5], [0x70, 0xAD, 0x47]].get(*b.get(1)? as usize).copied()?),
            _ => None,
        }
    }
}

pub fn read(p: Package, main: &str) -> Result<Package> {
    let wb = p.part(main).ok_or_else(|| Error::Syntax("no workbook part".into()))?;
    let rels = p.rels(main);
    let mut r = Reader { palette: super::xls::palette(), fonts: Vec::new(), strings: Vec::new(), looks: Vec::new() };
    // Styles.
    let st = rels.of_kind("styles").and_then(|s| p.part(s)).unwrap_or_default();
    let mut formats: Vec<(u16, String)> = Vec::new();
    let (mut fills, mut borders): (Vec<Option<[u8; 3]>>, Vec<[Option<(&'static str, [u8; 3])>; 4]>) = (Vec::new(), Vec::new());
    let mut xfs: Vec<&[u8]> = Vec::new();
    let mut cell_xfs = false;
    for (id, b) in records(&st) {
        match id {
            44 => formats.push((u16_at(b, 0), string(b, 2).0)),
            43 => {
                let u = b.get(8).copied().unwrap_or(0);
                let f = Font {
                    size: (u16_at(b, 0) as f32 / 20.0).clamp(1.0, 409.0),
                    italic: u16_at(b, 2) & 2 != 0,
                    strike: u16_at(b, 2) & 8 != 0,
                    bold: u16_at(b, 4) >= 600,
                    script: match u16_at(b, 6) { 1 => 1, 2 => -1, _ => 0 },
                    underline: u != 0,
                    double_underline: u & 2 != 0,
                    color: r.color(b.get(12..20).unwrap_or(&[])),
                    name: string(b, 21).0,
                };
                r.fonts.push(f);
            }
            45 => {
                let kind = u32_at(b, 0);
                let (f, g) = (r.color(b.get(4..12).unwrap_or(&[])), r.color(b.get(12..20).unwrap_or(&[])));
                fills.push(match kind {
                    0 | 40 => None,
                    1 => f,
                    k => {
                        let s = match k { 2 => 0.5, 3 => 0.75, 4 => 0.25, 17 => 0.125, 18 => 0.0625, _ => 0.3 };
                        let (f, g) = (f.unwrap_or([0; 3]), g.unwrap_or([255; 3]));
                        Some(std::array::from_fn(|i| (g[i] as f32 + (f[i] as f32 - g[i] as f32) * s) as u8))
                    }
                });
            }
            46 => {
                let side = |k: usize| {
                    let s = b.get(1 + 10 * k..11 + 10 * k)?;
                    let kind = ["", "thin", "medium", "dashed", "dotted", "thick", "double", "hair", "mediumDashed", "dashDot", "mediumDashDot", "dashDotDot", "mediumDashDotDot", "slantDashDot"].get(s[0] as usize).filter(|k| !k.is_empty())?;
                    Some((*kind, r.color(&s[2..]).unwrap_or([0; 3])))
                };
                // Top, bottom, left, right.
                borders.push([side(0), side(3), side(1), side(2)]);
            }
            617 => cell_xfs = true,
            618 => cell_xfs = false,
            47 if cell_xfs => xfs.push(b),
            _ => {}
        }
    }
    let usual = Look { font: r.fonts.first().cloned().unwrap_or(Font { name: "Calibri".into(), size: 11.0, ..Font::default() }), ..Look::default() };
    let mut book = Book::new(usual);
    for b in xfs {
        let format = u16_at(b, 2);
        let a = u16_at(b, 12);
        let l = Look {
            font: r.fonts.get(u16_at(b, 4) as usize).cloned().unwrap_or_default(),
            fill: fills.get(u16_at(b, 6) as usize).copied().flatten(),
            borders: borders.get(u16_at(b, 8) as usize).copied().unwrap_or_default(),
            format: formats.iter().find(|f| f.0 == format).map(|f| f.1.clone()).unwrap_or_else(|| super::numfmt::builtin(format as u32).into()),
            across: ["", "left", "center", "right", "fill", "justify", "centerContinuous", "distributed"][(a & 7) as usize],
            down: ["top", "center", "", "justify", "distributed", "", "", ""][(a >> 3 & 7) as usize],
            wrap: a & 0x40 != 0,
            shrink: a & 0x100 != 0,
            indent: b.get(11).copied().unwrap_or(0),
            turn: b.get(10).copied().unwrap_or(0),
            exact: None,
        };
        let n = book.look(&l);
        r.looks.push(n);
    }
    if let Some(d) = rels.of_kind("sharedStrings").and_then(|s| p.part(s)) {
        for (_, b) in records(&d).filter(|x| x.0 == 19) {
            let v = rich(b, 0, &r.fonts);
            r.strings.push(v);
        }
    }
    // Sheets, and the names of what is printed.
    let mut listed = Vec::new();
    let mut names = Vec::new();
    for (id, b) in records(&wb) {
        match id {
            153 => book.base1904 = u32_at(b, 0) & 1 != 0,
            156 => {
                let (rel, e) = string(b, 8);
                let (name, _) = string(b, e);
                listed.push((name, rel, u32_at(b, 0) != 0));
            }
            39 => names.push(b),
            _ => {}
        }
    }
    for (name, rel, hidden) in &listed {
        let mut s = Sheet::new(name);
        s.hidden = *hidden;
        if let Some(part) = rels.part(Some(rel)) {
            let own = p.rels(part);
            let d = p.part(part).unwrap_or_default();
            r.sheet(&d, &mut s, &own);
        }
        book.sheets.push(s);
    }
    for b in names {
        let flags = u32_at(b, 0);
        let tab = u32_at(b, 5) as usize;
        let (name, e) = string(b, 9);
        if flags & 0x20 == 0 || !matches!(&name[..], "_xlnm.Print_Area" | "_xlnm.Print_Titles" | "Print_Area" | "Print_Titles") {
            continue;
        }
        let f = b.get(e + 4..(e + 4).saturating_add(u32_at(b, e) as usize).min(b.len())).unwrap_or(&[]);
        let Some(s) = book.sheets.get_mut(tab) else { continue };
        let mut q = 0;
        while let Some(&t) = f.get(q) {
            q += 1;
            match t & 0x7F {
                0x3B | 0x5B => {
                    let a = &f[q.min(f.len())..];
                    let v = [u32_at(a, 2), u16_at(a, 10) as u32 & 0x3FFF, u32_at(a, 6), u16_at(a, 12) as u32 & 0x3FFF];
                    if name.ends_with("Area") {
                        s.print.push(v);
                    } else if v[1] == 0 && v[3] >= 0x3FFF {
                        s.titles.0 = Some((v[0], v[2]));
                    } else {
                        s.titles.1 = Some((v[1], v[3]));
                    }
                    q += 14;
                }
                0x29 | 0x49 => q += 2,
                0x10 | 0x15 => {}
                _ => break,
            }
        }
    }
    let i = p.info();
    (book.title, book.author) = (i.title, i.author);
    // Drawings and their pictures stay where they are.
    book.package = p;
    Ok(book.finish())
}

fn rich(b: &[u8], at: usize, fonts: &[Font]) -> Value {
    let flags = b.get(at).copied().unwrap_or(0);
    let (t, e) = string(b, at + 1);
    if flags & 1 == 0 {
        return Value::Text(t);
    }
    let u: Vec<u16> = t.encode_utf16().collect();
    let n = (u32_at(b, e) as usize).min(b.len() / 4);
    let marks: Vec<(usize, usize)> = (0..n).map(|i| (u16_at(b, e + 4 + 4 * i) as usize, u16_at(b, e + 6 + 4 * i) as usize)).collect();
    let mut out = Vec::new();
    let first = marks.first().map_or(u.len(), |m| m.0).min(u.len());
    if first > 0 {
        out.push((None, String::from_utf16_lossy(&u[..first])));
    }
    for (i, &(a, f)) in marks.iter().enumerate() {
        let z = marks.get(i + 1).map_or(u.len(), |m| m.0).min(u.len());
        if a < z {
            out.push((fonts.get(f).cloned(), String::from_utf16_lossy(&u[a..z])));
        }
    }
    Value::Rich(out)
}

impl Reader {
    fn sheet(&self, d: &[u8], s: &mut Sheet, rels: &super::package::Rels) {
        let mut row = 0;
        let mut fit = false;
        let mut pages = (1, 1);
        for (id, b) in records(d) {
            let (col, style) = (u32_at(b, 0) & 0x3FFF, self.looks.get((u32_at(b, 4) & 0xFF_FFFF) as usize).copied().unwrap_or(0));
            let mut set = |v: Value| s.set(row, col, v, style);
            match id {
                0 => {
                    row = u32_at(b, 0).min(1 << 20);
                    let flags = b.get(11).copied().unwrap_or(0);
                    let r = s.rows.entry(row).or_default();
                    if flags & 0x20 != 0 || u16_at(b, 8) > 0 {
                        r.height = Some(u16_at(b, 8) as f32 / 20.0);
                    }
                    r.hidden = flags & 0x10 != 0;
                }
                1 => set(Value::Blank),
                2 => {
                    let v = u32_at(b, 8);
                    let n = if v & 2 != 0 { (v as i32 >> 2) as f64 } else { f64::from_bits(((v & !3) as u64) << 32) };
                    set(Value::Num(if v & 1 != 0 { n / 100.0 } else { n }));
                }
                3 | 11 => set(Value::Error(error_name(b.get(8).copied().unwrap_or(42)))),
                4 | 10 => set(Value::Bool(b.get(8).is_some_and(|v| *v != 0))),
                5 | 9 => set(Value::Num(f64_at(b, 8))),
                6 | 8 => set(Value::Text(string(b, 8).0)),
                7 => set(self.strings.get(u32_at(b, 8) as usize).cloned().unwrap_or(Value::Blank)),
                62 => set(rich(b, 8, &self.fonts)),
                60 => s.columns.push(Column {
                    first: u32_at(b, 0).min(16383),
                    last: u32_at(b, 4).min(16383),
                    width: Some(u32_at(b, 8) as f32 / 256.0),
                    hidden: u16_at(b, 16) & 1 != 0,
                    style: self.looks.get(u32_at(b, 12) as usize).copied().unwrap_or(0),
                }),
                485 => {
                    let w = u32_at(b, 0);
                    s.usual.0 = (w != u32::MAX && w > 0).then(|| w as f32 / 256.0);
                    s.usual.1 = Some(u16_at(b, 6) as f32 / 20.0).filter(|h| *h > 0.0);
                }
                147 => fit = b.get(1).is_some_and(|f| f & 1 != 0),
                176 => s.merges.push([u32_at(b, 0), u32_at(b, 8), u32_at(b, 4), u32_at(b, 12)]),
                494 => {
                    let (rel, e) = string(b, 16);
                    let (place, _) = string(b, e);
                    let to = match rels.address(Some(&rel)) {
                        Some(u) => u.to_string(),
                        None if !place.is_empty() => format!("#{place}"),
                        None => continue,
                    };
                    s.links.push(([u32_at(b, 0), u32_at(b, 8), u32_at(b, 4), u32_at(b, 12)], to));
                }
                // Left, right, top, bottom, header, footer.
                476 => s.page.margin = [2, 1, 3, 0, 4, 5].map(|i| (f64_at(b, 8 * i) * 72.0) as f32),
                477 => {
                    let f = u16_at(b, 0);
                    (s.page.center, s.page.headings, s.page.grid) = ((f & 1 != 0, f & 2 != 0), f & 4 != 0, f & 8 != 0);
                }
                478 => {
                    let f = u16_at(b, 32);
                    (s.page.paper, s.page.scale) = (u32_at(b, 0), u32_at(b, 4).clamp(10, 400));
                    (s.page.across_first, s.page.landscape) = (f & 1 != 0, f & 2 != 0);
                    s.page.first_number = (f & 0x80 != 0).then(|| u32_at(b, 20) as i32);
                    pages = (u32_at(b, 24), u32_at(b, 28));
                }
                479 => {
                    let (h, e) = string(b, 2);
                    (s.page.header, s.page.footer) = (h, string(b, e).0);
                }
                392 | 394 => {}
                396 => {
                    // A break: the kind is told by the list it is in.
                    s.row_breaks.push(u32_at(b, 0));
                }
                550 => s.drawing_part = rels.part(Some(&string(b, 0).0)).map(|p| p.to_string()),
                _ => {}
            }
        }
        s.page.fit = fit.then_some(pages);
        s.rows.retain(|_, r| !r.cells.is_empty() || r.hidden || r.height.is_some());
    }
}
