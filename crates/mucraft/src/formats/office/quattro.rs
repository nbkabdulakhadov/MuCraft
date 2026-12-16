//! Quattro Pro for Windows: `.wb1` and `.wb2`, a plain stream of records,
//! and the same stream inside a compound file for `.wb3` and `.qpw`.

use super::book::{column, Book, Column, Font, Look, Sheet, Value};
use super::package::Package;
use crate::util::codepage;
use std::collections::HashMap;

/// Colours of a new notebook, for files that have no palette.
const PALETTE: [[u8; 3]; 16] = [
    [255, 255, 255],
    [192, 192, 192],
    [128, 128, 128],
    [0, 0, 0],
    [255, 0, 0],
    [0, 255, 0],
    [0, 0, 255],
    [0, 255, 255],
    [255, 0, 255],
    [255, 255, 0],
    [128, 0, 128],
    [0, 128, 0],
    [128, 128, 0],
    [0, 0, 128],
    [128, 0, 0],
    [0, 128, 128],
];

fn u16_at(d: &[u8], p: usize) -> u16 {
    d.get(p..p + 2).map_or(0, |b| u16::from_le_bytes([b[0], b[1]]))
}

fn u32_at(d: &[u8], p: usize) -> u32 {
    u16_at(d, p) as u32 | (u16_at(d, p + 2) as u32) << 16
}

fn f64_at(d: &[u8], p: usize) -> f64 {
    d.get(p..p + 8).and_then(|b| b.try_into().ok()).map_or(0.0, f64::from_le_bytes)
}

/// The look of cells without any.
fn plain() -> Look {
    Look { font: Font { name: "Arial".into(), size: 10.0, ..Font::default() }, ..Look::default() }
}

/// Text up to its final zero.
fn text(b: &[u8]) -> String {
    codepage::decode(1252, &b[..b.iter().position(|c| *c == 0).unwrap_or(b.len())])
}

/// Records one after another: the type and what it holds.
fn records(d: &[u8]) -> impl Iterator<Item = (u16, &[u8])> {
    let mut p = 0;
    std::iter::from_fn(move || {
        let h = d.get(p..p + 4)?;
        let start = p + 4;
        p = start + u16_at(h, 2) as usize;
        Some((u16_at(h, 0), &d[start..p.min(d.len())]))
    })
}

/// Reads a notebook; the name of its kind comes first.
pub fn read(d: &[u8]) -> Option<(&'static str, Package)> {
    if d.get(4..8) == Some(b"QPW9") {
        return qpw(d).map(|p| ("QPW", p));
    }
    let kind = match (u16_at(d, 0), u16_at(d, 2), u16_at(d, 4)) {
        (0, 2, 0x1001) => "WB1",
        (0, 2, 0x1002) => "WB2",
        (0, 2, 0x1006..=0x1008) => "WB3",
        _ => return None,
    };
    notebook(d).map(|p| (kind, p))
}

/// The format codes: the kind in three bits, digits in four.
fn format(f: u8, user: &HashMap<u8, String>) -> String {
    let digits = (f & 15) as usize;
    let zeros = if digits > 0 { format!("0.{}", "0".repeat(digits)) } else { "0".into() };
    match f >> 4 & 7 {
        1 => zeros,
        2 => zeros + "E+00",
        3 => format!("$#,##{zeros};($#,##{zeros})"),
        4 => zeros + "%",
        5 => format!("#,##{zeros};(#,##{zeros})"),
        7 => user.get(&(f & 15)).cloned().unwrap_or_default(),
        0 => match digits {
            4 => ";;;",
            5 => "dd-mmm-yy",
            6 => "dd-mmm",
            7 => "mmm-yy",
            8 => "mm/dd/yy",
            9 => "mm/dd",
            10 => "hh:mm:ss AM/PM",
            11 => "hh:mm AM/PM",
            12 => "hh:mm:ss",
            13 => "hh:mm",
            _ => "",
        }
        .into(),
        _ => String::new(),
    }
}

/// A format of the user's own: `N` or `T` for numbers or times, then
/// its pattern with literals in single quotes.
fn pattern(t: &str) -> String {
    let (time, t) = match t.as_bytes().first() {
        Some(b'T' | b't') => (true, &t[1..]),
        Some(b'N' | b'n') => (false, &t[1..]),
        _ => return String::new(),
    };
    const WORDS: [(&str, &str); 16] = [
        ("weekday", "dddd"),
        ("wday", "ddd"),
        ("month", "mmmm"),
        ("mon", "mmm"),
        ("ampm", "AM/PM"),
        ("yyyy", "yyyy"),
        ("yy", "yy"),
        ("dd", "dd"),
        ("d", "d"),
        ("hh", "hh"),
        ("h", "h"),
        ("mo", "m"),
        ("mi", "m"),
        ("mm", "mm"),
        ("ss", "ss"),
        ("s", "s"),
    ];
    let (mut out, mut rest) = (String::new(), t);
    while let Some(c) = rest.chars().next() {
        if c == '\'' {
            let (inner, after) = rest[1..].split_once('\'').unwrap_or((&rest[1..], ""));
            out += &format!("\"{}\"", inner.replace('"', ""));
            rest = after;
            continue;
        }
        let word = WORDS.iter().find(|(w, _)| time && rest.get(..w.len()).is_some_and(|r| r.eq_ignore_ascii_case(w)));
        if let Some((w, code)) = word {
            out += code;
            rest = &rest[w.len()..];
            continue;
        }
        out.push(if c == '9' && !time { '#' } else { c });
        rest = &rest[c.len_utf8()..];
    }
    out
}

/// A look by its record: the format, where text stands, colours, the font
/// and lines.
fn style(r: &[u8], fonts: &[Font], palette: &[[u8; 3]; 16], user: &HashMap<u8, String>) -> Look {
    let at = |i: usize| r.get(i).copied().unwrap_or(0);
    let color = |i: u8| palette[(i & 15) as usize];
    let mut font = (at(4) as usize).checked_sub(1).and_then(|i| fonts.get(i)).cloned().unwrap_or(plain().font);
    font.color = Some(color(at(3) >> 4)).filter(|c| *c != [0; 3]);
    // Two colours and how much of the second there is, in sixths.
    let (back, front) = (color(at(2) >> 4), color(at(2)));
    let share = [0, 6, 3, 1, 2, 5, 4, 0][(at(3) & 7) as usize];
    let fill: [u8; 3] = std::array::from_fn(|i| ((back[i] as u32 * (6 - share) + front[i] as u32 * share) / 6) as u8);
    // Two bits a side: left, top, right and bottom.
    let edges = if r.len() >= 12 { u16_at(r, 8) } else { 0x3333 };
    let line = |n: usize| ["", "thin", "double", "thick"].get((at(5) >> (2 * n) & 3) as usize).filter(|k| !k.is_empty()).map(|k| (*k, color((edges >> (4 * n)) as u8)));
    Look {
        font,
        fill: Some(fill).filter(|c| *c != [255; 3]),
        borders: [line(1), line(2), line(3), line(0)],
        format: format(at(0), user),
        across: ["", "left", "center", "right", "", "", "centerContinuous", ""][(at(1) & 7) as usize],
        ..plain()
    }
}

fn notebook(d: &[u8]) -> Option<Package> {
    let mut b = Book::new(plain());
    let mut sheets: Vec<Sheet> = Vec::new();
    let (mut fonts, mut palette, mut user, mut styles) = (Vec::new(), PALETTE, HashMap::new(), Vec::new());
    let mut looks: HashMap<(u16, &'static str), u32> = HashMap::new();
    let mut now = 0;
    // The cell whose formula comes to text that follows.
    let mut open: Option<(usize, u32, u32, u16)> = None;
    let mut sheet = |i: usize| {
        while sheets.len() <= i.min(255) {
            let mut s = Sheet::new(&column(sheets.len() as u32));
            s.usual.0 = Some(960.0 / 105.0);
            sheets.push(s);
        }
        i.min(255)
    };
    let mut cells: Vec<(usize, u32, u32, Value, u32)> = Vec::new();
    let mut sizes: Vec<(usize, u16, u16, u16)> = Vec::new();
    let mut names: Vec<(usize, String)> = Vec::new();
    for (id, r) in records(d) {
        let at = |i: usize| r.get(i).copied().unwrap_or(0);
        match id {
            1 => break,
            0xCF => {
                let f = at(2);
                fonts.push(Font { name: text(r.get(4..).unwrap_or(&[])), size: (u16_at(r, 0) as f32).clamp(4.0, 200.0), bold: f & 1 != 0, italic: f & 2 != 0, underline: f & 4 != 0, strike: f & 0x20 != 0, ..Font::default() });
            }
            0xE8 => {
                for (p, c) in palette.iter_mut().zip(r.chunks_exact(4)) {
                    *p = [c[0], c[1], c[2]];
                }
            }
            0xE6 => {
                user.insert(at(0), pattern(&text(r.get(2..).unwrap_or(&[]))));
            }
            0xCE => styles.push(style(r, &fonts, &palette, &user)),
            0xCA => now = sheet(at(0) as usize),
            0xCC => names.push((now, text(r))),
            // The usual height and width, then those of rows and columns.
            0xD2 | 0xD4 => sizes.push((now, id, 0, u16_at(r, 0))),
            0xD6 | 0xD8 => sizes.push((now, id, u16_at(r, 0), u16_at(r, 2))),
            0x0C..=0x10 | 0x33 if r.len() >= 6 => {
                let (col, page, row, own) = (at(0) as u32, sheet(at(1) as usize), u16_at(r, 2) as u32, u16_at(r, 4) >> 3);
                let (mut place, mut side) = ((page, row, col, own), "");
                let body = &r[6..];
                let v = match id {
                    0x0C => Value::Blank,
                    0x0D => Value::Num(u16_at(body, 0) as i16 as f64),
                    0x0E | 0x10 => {
                        let v = f64_at(body, 0);
                        if v.is_finite() {
                            Value::Num(v)
                        } else {
                            side = "right";
                            Value::Text("ERR".into())
                        }
                    }
                    _ => {
                        // Labels start with a character that says where they stand.
                        let known = match at(6) {
                            b'"' => Some("right"),
                            b'^' => Some("center"),
                            b'\\' => Some("fill"),
                            b'\'' | b'|' | 0 => Some(""),
                            _ => None,
                        };
                        side = known.unwrap_or("");
                        if id == 0x33 {
                            place = open.take().unwrap_or(place);
                        }
                        Value::Text(text(body.get(known.is_some() as usize..).unwrap_or(&[])))
                    }
                };
                open = (id == 0x10).then_some(place);
                let (page, row, col, own) = place;
                let st = *looks.entry((own, side)).or_insert_with(|| {
                    // Numbers of looks start at one; none is the first.
                    let mut l = styles.get((own as usize).saturating_sub(1)).cloned().unwrap_or(plain());
                    if l.across.is_empty() {
                        l.across = side;
                    }
                    b.look(&l)
                });
                cells.push((page, row, col, v, st));
            }
            _ => {}
        }
    }
    for (page, row, col, v, st) in cells {
        sheets[page].set(row, col, v, st);
    }
    for (page, id, n, v) in sizes {
        let Some(s) = sheets.get_mut(page) else { continue };
        // In twips; the top bit marks what the user chose.
        let v = (v & 0x7FFF) as f32;
        match id {
            0xD2 => s.usual.1 = Some(v / 20.0).filter(|v| *v > 0.0),
            0xD4 => s.usual.0 = Some(v / 105.0).filter(|v| *v > 0.0),
            0xD6 => {
                let r = s.rows.entry(n as u32).or_default();
                (r.height, r.hidden) = (Some(v / 20.0), v == 0.0);
            }
            _ => s.columns.push(Column { first: n as u32, last: n as u32, width: Some(v / 105.0), hidden: v == 0.0, style: 0 }),
        }
    }
    for (page, name) in names {
        if let Some(s) = sheets.get_mut(page).filter(|_| !name.is_empty()) {
            s.name = name;
        }
    }
    finish(b, sheets)
}

fn finish(mut b: Book, sheets: Vec<Sheet>) -> Option<Package> {
    if sheets.iter().all(|s| s.rows.values().all(|r| r.cells.is_empty())) {
        return None;
    }
    b.sheets = sheets;
    Some(b.finish())
}

/// Quattro Pro 9 and later: labels only, which are numbers into a table of
/// strings; other kinds of cells are not known yet.
fn qpw(d: &[u8]) -> Option<Package> {
    let mut strings: Vec<String> = Vec::new();
    let mut sheets: Vec<Sheet> = Vec::new();
    let mut col = 0;
    for (id, r) in records(d) {
        match id {
            0x407 => {
                // The length, a byte of flags, the text and a zero.
                let mut p = 12;
                while let Some(n) = r.get(p..p + 3).map(|h| u16_at(h, 0) as usize) {
                    strings.push(text(r.get(p + 3..p + 3 + n).unwrap_or(&[])));
                    p += n + 4;
                }
            }
            0x601 if sheets.len() < 256 => sheets.push(Sheet::new(&column(sheets.len() as u32))),
            0xA01 => col = u16_at(r, 0) as u32,
            0xC01 => {
                let Some(s) = sheets.last_mut() else { continue };
                let first = u32_at(r, 0);
                for (i, c) in r.get(8..).unwrap_or(&[]).chunks_exact(5).enumerate() {
                    let row = first.saturating_add(i as u32);
                    if c[0] != 7 || row >= 1_000_000 {
                        break;
                    }
                    if let Some(t) = (u32_at(c, 1) as usize).checked_sub(1).and_then(|i| strings.get(i)) {
                        s.set(row, col, Value::Text(t.clone()), 0);
                    }
                }
            }
            _ => {}
        }
    }
    finish(Book::new(plain()), sheets)
}

#[cfg(test)]
mod tests {
    use crate::AnyDocument;

    /// A record: its type, its length and what it holds.
    fn rec(id: u16, body: &[u8]) -> Vec<u8> {
        [&id.to_le_bytes()[..], &(body.len() as u16).to_le_bytes(), body].concat()
    }

    #[test]
    fn quattro_notebook() {
        let number = [&[2, 0, 0, 0, 16, 0][..], &0.5f64.to_le_bytes()].concat();
        let d = [
            rec(0, &[1, 0x10]),
            rec(0xCF, b"\x0a\0\0\0Arial\0"),
            rec(0xCE, &[2, 0, 3, 0x30, 1, 0, 0, 0]),
            rec(0xCE, &[0x41, 0, 3, 0x30, 1, 0, 0, 0]),
            rec(0xCA, &[0]),
            rec(0xD8, &[1, 0, 0x74, 0x84]),
            rec(0x0F, b"\0\0\0\0\x08\0'Name\0"),
            rec(0x0D, &[1, 0, 0, 0, 8, 0, 0xFE, 0xFF]),
            rec(0x0E, &number),
            rec(0x0E, &[0, 0]),
            rec(0xCB, &[0]),
            rec(1, &[]),
        ]
        .concat();
        assert_eq!(AnyDocument::from_bytes(d.clone(), "wb1").unwrap().text(0), "Name\t-2\t50.0%\n");
        // Cut short anywhere, it must not panic.
        for n in 0..d.len() {
            let _ = super::read(&d[..n]);
        }
        assert_eq!(super::pattern("TMonth' 'D', 'YYYY"), "mmmm\" \"d\", \"yyyy");
    }
}
