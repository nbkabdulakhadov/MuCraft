//! Spreadsheets of StarCalc: records with a number of two bytes and a
//! length of four, nested as sheets and columns are.

use super::super::book::{Book, Column, Font, Look, Sheet, Value};
use super::super::package::Package;
use super::pool::{bytes_at, text, u16_at, u32_at, Pool};

const TWIPS: f32 = 1.0 / 20.0;

struct Records<'a>(&'a [u8]);

impl<'a> Iterator for Records<'a> {
    type Item = (u16, &'a [u8]);

    fn next(&mut self) -> Option<Self::Item> {
        let id = u16_at(self.0, 0);
        let end = 6usize.checked_add(u32_at(self.0, 2) as usize)?;
        if id >> 8 != 0x42 {
            return None;
        }
        let body = self.0.get(6..end)?;
        self.0 = &self.0[end..];
        Some((id, body))
    }
}

/// The cells of a column, `sizes` being those of its formulas. Later files
/// have a byte more in each, for what is to come.
fn cells(b: &[u8], sizes: &[u8], more: usize, set: u16) -> Option<Vec<(u32, Value)>> {
    let mut v = Vec::new();
    let mut sizes = sizes.chunks_exact(4).map(|s| u32_at(s, 0) as usize);
    let mut p = 2;
    for _ in 0..u16_at(b, 0) {
        let row = u16_at(b, p) as u32;
        let kind = *b.get(p + 2)?;
        p += 3;
        if matches!(kind, 1 | 2 | 5) {
            p += more + if more > 0 { *b.get(p)? as usize } else { 0 };
        }
        let number = |p: usize| b.get(p..p + 8).map(|b| f64::from_le_bytes(b.try_into().unwrap_or_default()));
        match kind {
            1 => {
                v.push((row, Value::Num(number(p)?)));
                p += 8;
            }
            2 => {
                let (t, q) = bytes_at(b, p)?;
                v.push((row, Value::Text(text(t, set))));
                p = q;
            }
            3 => {
                // What it came to is before the formula itself.
                let f = b.get(p..p + sizes.next()?)?;
                if f.get(1)? & 8 != 0 {
                    v.push((row, Value::Num(number(p + 4)?)));
                } else if let Some((t, _)) = bytes_at(f, 4).filter(|_| f.get(3) == Some(&1)) {
                    v.push((row, Value::Text(text(t, set))));
                }
                p += f.len();
            }
            _ => return None,
        }
    }
    (p == b.len()).then_some(v)
}

/// Values that repeat, each with how often; the place after them.
fn runs(b: &[u8], mut p: usize, total: u32, wide: bool) -> (Vec<(u32, u16)>, usize) {
    let (mut v, mut n) = (Vec::new(), 0);
    while n < total && p + 3 <= b.len() {
        let count = u16_at(b, p) as u32;
        let value = if wide { u16_at(b, p + 2) } else { b[p + 2] as u16 };
        p += if wide { 4 } else { 3 };
        if count == 0 {
            break;
        }
        v.push((count, value));
        n += count;
    }
    (v, p)
}

pub fn read(d: &[u8], styles: &[u8]) -> Option<Package> {
    if u16_at(d, 0) != 0x422D {
        return None;
    }
    let pool = Pool::read(styles);
    let cell = pool.whole("Standard", 2);
    let sheet_style = pool.styles.iter().find(|s| s.family == 8).map(|s| pool.whole(&s.name, 8)).unwrap_or_default();
    let mut font = Font { name: "Arial".into(), size: 10.0, ..Font::default() };
    for (k, b) in &cell {
        match k {
            10007 => font.name = bytes_at(b, 3).map_or(font.name, |n| text(n.0, pool.set)),
            10015 if u16_at(b, 0) > 0 => font.size = u16_at(b, 0) as f32 * TWIPS,
            _ => {}
        }
    }
    let mut book = Book::new(Look { font, ..Look::default() });
    let body = d.get(6..)?;
    let mut version = 0;
    for (id, b) in Records(body) {
        match id {
            0x4221 => version = u16_at(b, 0),
            0x4222 => book.sheets.push(sheet(b, version, pool.set)),
            _ => {}
        }
    }
    for s in &mut book.sheets {
        let p = &mut s.page;
        p.margin = [0.79 * 72.0, 0.79 * 72.0, 0.79 * 72.0, 0.79 * 72.0, 36.0, 36.0];
        (p.header, p.footer) = ("&C&A".into(), "&CPage &P".into());
        for (k, b) in pool.usual.iter().map(|(k, b)| (*k, *b)).chain(sheet_style.iter().copied()) {
            let tw = |i: usize| u16_at(b, i) as f32 * TWIPS;
            match k {
                10048 if b.len() >= 8 => (p.margin[3], p.margin[1]) = (tw(0), tw(4)),
                10049 if b.len() >= 8 => (p.margin[0], p.margin[2]) = (tw(0), tw(4)),
                10051 if b.len() >= 8 => {
                    let (w, h) = (u32_at(b, 0) as f32 * TWIPS, u32_at(b, 4) as f32 * TWIPS);
                    if (72.0..4000.0).contains(&w) && (72.0..4000.0).contains(&h) {
                        p.size = Some((w, h));
                    }
                }
                _ => {}
            }
        }
        // The header stands at the margin, and the cells after it.
        (p.margin[4], p.margin[5]) = (p.margin[0], p.margin[2]);
        let high = if p.header.is_empty() { 0.0 } else { 28.35 };
        (p.margin[0], p.margin[2]) = (p.margin[0] + high, p.margin[2] + high);
    }
    (!book.sheets.is_empty()).then(|| book.finish())
}

fn sheet(b: &[u8], version: u16, set: u16) -> Sheet {
    let mut s = Sheet::new("");
    let list: Vec<(u16, &[u8])> = Records(b).collect();
    for (i, (id, b)) in list.iter().enumerate() {
        match id {
            0x4242 => s.name = bytes_at(b, 0).map(|n| text(n.0, set)).unwrap_or_default(),
            // The columns, whose sizes are in the next record.
            0x4240 => {
                let mut p = 0;
                for n in list.get(i + 1).filter(|r| r.0 == 0x4200).map_or(&[][..], |r| r.1).chunks_exact(4) {
                    let end = p + 1 + u32_at(n, 0) as usize;
                    let Some(c) = b.get(p + 1..end) else { break };
                    let col = b[p] as u32;
                    p = end;
                    let own: Vec<(u16, &[u8])> = Records(c).collect();
                    for (k, (_, data)) in own.iter().enumerate().filter(|r| r.1.0 == 0x4250) {
                        let sizes = own.get(k + 1).filter(|r| r.0 == 0x4200).map_or(&[][..], |r| r.1);
                        let found = cells(data, sizes, (version >= 0x100) as usize, set).or_else(|| cells(data, sizes, (version < 0x100) as usize, set));
                        for (row, v) in found.unwrap_or_default() {
                            s.set(row, col, v, 0);
                        }
                    }
                }
            }
            0x4241 => {
                let rows = if version >= 0x100 { 32000 } else { 8192 };
                let (widths, p) = runs(b, 0, 256, true);
                let (flags, p) = runs(b, p, 256, false);
                let (heights, p) = runs(b, p, rows, true);
                let (marks, _) = runs(b, p, rows, false);
                let mut at = 0;
                for (n, w) in widths {
                    s.columns.push(Column { first: at, last: at + n - 1, width: Some(-(w as f32) * TWIPS), hidden: false, style: 0 });
                    at += n;
                }
                at = 0;
                for (n, f) in flags {
                    if f & 1 != 0 {
                        s.columns.iter_mut().filter(|c| c.first >= at && c.last < at + n).for_each(|c| c.hidden = true);
                    }
                    at += n;
                }
                // Only those that a person set: others fit their text.
                let mark = |row: u32| {
                    let mut at = 0;
                    marks.iter().find(|m| {
                        at += m.0;
                        row < at
                    }).map_or(0, |m| m.1)
                };
                at = 0;
                for (n, h) in heights {
                    for r in at..at + n.min(2000) {
                        if mark(r) & 0x20 != 0 {
                            s.rows.entry(r).or_default().height = Some(h as f32 * TWIPS);
                        }
                    }
                    if n > 2000 {
                        s.usual.1 = Some(h as f32 * TWIPS);
                    }
                    at += n;
                }
            }
            _ => {}
        }
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cells_of_a_column() {
        // A text, a number and a formula that came to 3.
        let mut b = vec![3, 0, 0, 0, 2, 0, 2, 0, b'A', b'1', 4, 0, 1, 0];
        b.extend(1.5f64.to_le_bytes());
        b.extend([5, 0, 3, 0, 8, 0x10, 0]);
        b.extend(3f64.to_le_bytes());
        b.push(0xC0);
        let sizes = 13u32.to_le_bytes();
        let v = cells(&b, &sizes, 1, 1).unwrap();
        assert!(matches!(&v[..], [(0, Value::Text(t)), (4, Value::Num(a)), (5, Value::Num(c))] if t == "A1" && *a == 1.5 && *c == 3.0), "{v:?}");
        assert!(cells(&b, &sizes, 0, 1).is_none());
        assert!((0..b.len()).all(|n| cells(&b[..n], &sizes, 1, 1).is_none()));
        assert_eq!(runs(&[0, 1, 5, 5, 9], 0, 256, true), (vec![(256, 0x505)], 4));
    }
}
