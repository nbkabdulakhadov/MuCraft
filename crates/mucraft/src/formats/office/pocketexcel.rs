//! Workbooks of Pocket Excel (`.pxl`): records of a byte for their kind and
//! no length. The records are those that the xmerge converter of Apache
//! OpenOffice reads and writes.

use super::book::{Book, Column, Font, Look, Sheet, Value};
use super::package::Package;
use crate::{Error, Result};

pub fn is_pxl(d: &[u8]) -> bool {
    d.len() > 5 && d[0] == 9 && d[2..5] == [1, 5, 0]
}

/// The bytes of a file, one record after another.
struct Bytes<'a> {
    d: &'a [u8],
    p: usize,
}

impl<'a> Bytes<'a> {
    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        let b = self.d.get(self.p..self.p.checked_add(n)?)?;
        self.p += n;
        Some(b)
    }

    fn u8(&mut self) -> Option<u8> {
        self.take(1).map(|b| b[0])
    }

    fn u16(&mut self) -> Option<u16> {
        self.take(2).map(|b| u16::from_le_bytes([b[0], b[1]]))
    }

    /// Text of so many characters.
    fn text(&mut self, n: usize) -> Option<String> {
        let b = self.take(n * 2)?;
        Some(String::from_utf16_lossy(&b.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect::<Vec<_>>()))
    }

    /// Row, column and look of a cell.
    fn cell(&mut self) -> Option<(u32, u32, usize)> {
        Some((self.u16()? as u32, self.u8()? as u32, self.u16()? as usize))
    }
}

fn color(n: u16) -> Option<[u8; 3]> {
    Some(match n {
        0 => [0, 0, 0],
        1 => [255, 255, 255],
        2 => [255, 0, 0],
        3 => [0, 255, 0],
        4 => [0, 0, 255],
        5 => [255, 255, 0],
        6 => [255, 0, 255],
        7 => [0, 255, 255],
        8 => [128, 0, 0],
        9 => [0, 128, 0],
        10 => [0, 0, 128],
        11 => [128, 128, 0],
        12 => [128, 0, 128],
        13 => [0, 128, 128],
        14 => [128, 128, 128],
        15 => [192, 192, 192],
        _ => return None,
    })
}

/// Points of a column's width.
fn width(n: u16) -> f32 {
    n as f32 / 50.0
}

fn error(n: u8) -> &'static str {
    match n {
        0 => "#NULL!",
        7 => "#DIV/0!",
        15 => "#VALUE!",
        23 => "#REF!",
        29 => "#NAME?",
        36 => "#NUM!",
        _ => "#N/A",
    }
}

fn font(r: &mut Bytes) -> Option<Font> {
    let b = r.take(14)?;
    let n = r.u8()? as usize;
    let at = |p: usize| u16::from_le_bytes([b[p], b[p + 1]]);
    Some(Font { name: r.text(n)?, size: at(0) as f32 / 20.0, italic: b[2] & 2 != 0, color: color(at(4)), bold: at(6) >= 600, underline: b[10] & 1 != 0, ..Font::default() })
}

fn look(r: &mut Bytes, fonts: &[Font]) -> Option<Look> {
    let b = r.take(22)?;
    let at = |p: usize| u16::from_le_bytes([b[p], b[p + 1]]);
    let edge = |n: u8| (b[11] & n != 0).then_some(("thin", [0; 3]));
    Some(Look {
        font: fonts.get(at(0) as usize).cloned().unwrap_or_else(|| plain().font),
        fill: color(at(14)),
        borders: [edge(1), edge(8), edge(4), edge(2)],
        format: match at(2) {
            1 => "0",
            2 => "0.00",
            3 => "#,##0",
            4 => "#,##0.00",
            0x12 => "m/d/yyyy",
            0x1E => "h:mm:ss",
            _ => "",
        }
        .into(),
        across: ["", "left", "center", "right"][b[10] as usize & 3],
        down: ["bottom", "top", "center", "bottom"][b[10] as usize >> 4 & 3],
        wrap: b[10] & 8 != 0,
        ..Look::default()
    })
}

fn plain() -> Look {
    Look { font: Font { name: "Tahoma".into(), size: 10.0, ..Font::default() }, down: "bottom", ..Look::default() }
}

pub fn read(d: &[u8]) -> Result<Package> {
    let mut b = Book::new(plain());
    let mut r = Bytes { d, p: 0 };
    let mut names = Vec::new();
    // What is there of a file that ends early is shown.
    let _ = records(&mut r, &mut b, &mut names);
    if b.sheets.is_empty() {
        return Err(Error::Syntax("no sheets in the Pocket Excel workbook".into()));
    }
    Ok(b.finish())
}

fn records(r: &mut Bytes, b: &mut Book, names: &mut Vec<String>) -> Option<()> {
    let (mut fonts, mut looks) = (Vec::new(), Vec::new());
    // The sheet that is being read, and the cell whose text comes next.
    let mut open = false;
    let mut waits = None;
    // Takes what is outside of the sheets.
    let mut none = Sheet::new("");
    loop {
        let kind = r.u8()?;
        if kind == 9 {
            r.u16()?;
            open = r.u16()? == 16;
            if open {
                let n = b.sheets.len();
                b.sheets.push(Sheet::new(&names.get(n).cloned().unwrap_or_else(|| format!("Sheet{}", n + 1))));
            }
            continue;
        }
        let set = |b: &mut Book, (row, col, look): (u32, u32, usize), v: Value| {
            let style = looks.get(look).copied().unwrap_or(0);
            if let Some(s) = b.sheets.last_mut().filter(|_| open) {
                s.set(row, col, v, style);
            }
        };
        match kind {
            1 => {
                let c = r.cell()?;
                set(b, c, Value::Blank);
            }
            3 => {
                let c = r.cell()?;
                set(b, c, Value::Num(f64::from_le_bytes(r.take(8)?.try_into().ok()?)));
            }
            4 => {
                let c = r.cell()?;
                let n = r.u16()? as usize;
                set(b, c, Value::Text(r.text(n)?));
            }
            5 => {
                let c = r.cell()?;
                let (n, wrong) = (r.u8()?, r.u8()? != 0);
                set(b, c, if wrong { Value::Error(error(n)) } else { Value::Bool(n != 0) });
            }
            // A formula: its result is a number, or says what it is.
            6 => {
                let c = r.cell()?;
                let n = r.take(8)?;
                r.u8()?;
                let long = r.u16()? as usize;
                r.take(long)?;
                let v = match (n[6..] == [255, 255], n[0]) {
                    (true, 0) => {
                        waits = Some(c);
                        Value::Blank
                    }
                    (true, 1) => Value::Bool(n[2] != 0),
                    (true, 2) => Value::Error(error(n[2])),
                    (true, _) => Value::Blank,
                    _ => Value::Num(f64::from_le_bytes(n.try_into().ok()?)),
                };
                set(b, c, v);
            }
            7 => {
                let n = r.u16()? as usize;
                let t = r.text(n)?;
                if let Some(c) = waits.take() {
                    set(b, c, Value::Text(t));
                }
            }
            8 => {
                let (row, height, on) = (r.u16()? as u32, r.u16()?, r.u16()?);
                r.u16()?;
                let row = b.sheets.last_mut().filter(|_| open).unwrap_or(&mut none).rows.entry(row).or_default();
                row.height = Some(height as f32 / 20.0);
                row.hidden = on & 0x20 != 0;
            }
            10 => open = false,
            0x18 => {
                r.u16()?;
                let n = r.u8()? as usize;
                let long = r.u16()? as usize;
                r.u16()?;
                r.take(n * 2 + long)?;
            }
            0x1D => drop(r.take(9)?),
            0x1E => {
                let n = r.u8()? as usize;
                r.text(n)?;
            }
            0x25 => {
                let height = r.take(4)?;
                b.sheets.last_mut().filter(|_| open).unwrap_or(&mut none).usual.1 = Some(u16::from_le_bytes([height[2], height[3]]) as f32 / 20.0);
            }
            0x31 => fonts.push(font(r)?),
            0x3D => drop(r.take(4)?),
            0x3E => drop(r.take(5)?),
            0x41 => drop(r.take(9)?),
            0x42 => drop(r.take(7)?),
            0x55 => {
                r.u16()?;
                b.sheets.last_mut().filter(|_| open).unwrap_or(&mut none).usual.0 = Some(-width(r.u16()?));
                r.u16()?;
            }
            0x7D => {
                let (first, last, wide) = (r.u16()? as u32, r.u16()? as u32, r.u16()?);
                let style = looks.get(r.u16()? as usize).copied().unwrap_or(0);
                let hidden = r.u8()? & 1 != 0;
                let c = Column { first, last: last.min(255), width: Some(-width(wide)), hidden, style };
                b.sheets.last_mut().filter(|_| open && first <= c.last).unwrap_or(&mut none).columns.push(c);
            }
            0x85 => {
                r.u8()?;
                let n = r.u8()? as usize;
                names.push(r.text(n)?);
            }
            0xE0 => {
                let l = look(r, &fonts)?;
                looks.push(b.look(&l));
            }
            // Without a length nothing can be read after one that is not known.
            _ => return None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::AnyDocument;

    fn wide(t: &str) -> Vec<u8> {
        t.encode_utf16().flat_map(|c| c.to_le_bytes()).collect()
    }

    #[test]
    fn workbook() {
        let mut d = b"\x09\x0F\x01\x05\0\x42\xE4\x04\x8C\x01\0\x01\0\x3D\0\0\0\0".to_vec();
        // Two fonts and two looks: the usual one, dates in bold.
        for weight in [400u16, 700] {
            d.extend(b"\x31\xC8\0\0\0\xFF\0");
            d.extend(weight.to_le_bytes());
            d.extend(b"\0\0\0\0\0\0\x06");
            d.extend(wide("Tahoma"));
        }
        for (font, format) in [(0, 0), (1, 0x12)] {
            d.extend([0xE0, font, 0, format, 0, 255, 255, 255, 255, 2, 0, 0x31, 0, 255, 0, 255, 0, 255, 255, 255, 255, 0, 0]);
        }
        d.extend(b"\x85\0\x05");
        d.extend(wide("First"));
        d.extend(b"\x0A\x09\x0F\x01\x10\0\x55\0\0\0\x09\0\0\x7D\0\0\x01\0\x10\x0E\0\0\0\x25\0\0\xFF\0\x08\0\0\xD0\x02\0\0\0\0");
        d.extend(b"\x04\0\0\0\0\0\x05\0");
        d.extend(wide("Салом"));
        d.extend(b"\x03\0\0\x01\x01\0");
        d.extend(38017f64.to_le_bytes());
        // A formula that gives a text, one that gives an error, a truth.
        d.extend(b"\x06\x01\0\0\0\0\0\0\0\0\0\0\xFF\xFF\0\x03\0\x17\x01a\x07\x02\0");
        d.extend(wide("ab"));
        d.extend(b"\x06\x01\0\x01\0\0\x02\0\x07\0\0\0\xFF\xFF\0\0\0\x05\x02\0\0\0\0\x01\0\x0A");
        let t = AnyDocument::from_bytes(d.clone(), "pxl").unwrap().text(0);
        assert_eq!(t.split_whitespace().collect::<Vec<_>>(), ["Салом", "1/31/2004", "ab", "#DIV/0!", "TRUE"], "{t}");
        for n in 5..d.len() {
            let _ = read(&d[..n]);
        }
    }
}
