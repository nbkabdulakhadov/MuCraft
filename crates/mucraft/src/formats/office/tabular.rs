//! Tables as text and in old database and spreadsheet files: CSV, DIF,
//! SYLK, dBASE, Lotus 1-2-3, Quattro Pro and Works.

use super::book::{Book, Column, Font, Look, Page, Sheet, Value};
use super::package::Package;
use crate::util::codepage;

/// Reads a file of one of these kinds; the name of the kind comes first.
pub fn read(d: &[u8], ext: &str) -> Option<(&'static str, Package)> {
    if let Some(p) = lotus(d) {
        return Some(p);
    }
    if d.starts_with(b"ID;") && d.windows(2).any(|w| w == b"\nC" || w == b"\rC" || w == b"\nF" || w == b"\nB") {
        return Some(("SLK", sylk(&lines(d))));
    }
    let head = &d[..d.len().min(64)];
    if head.starts_with(b"TABLE\r") || head.starts_with(b"TABLE\n") {
        return Some(("DIF", dif(&lines(d))));
    }
    match ext {
        "csv" | "tsv" | "tab" => Some(("CSV", csv(&text(d), ext))),
        "dbf" => dbf(d).map(|p| ("DBF", p)),
        _ => None,
    }
}

/// Text of lines that may end in any way.
fn lines(d: &[u8]) -> String {
    text(d).replace("\r\n", "\n").replace('\r', "\n")
}

/// Text in whatever encoding it is in.
pub fn text(d: &[u8]) -> String {
    let wide = |le: bool| {
        let u: Vec<u16> = d[2..].chunks_exact(2).map(|b| if le { u16::from_le_bytes([b[0], b[1]]) } else { u16::from_be_bytes([b[0], b[1]]) }).collect();
        String::from_utf16_lossy(&u)
    };
    match d {
        [0xFF, 0xFE, ..] => wide(true),
        [0xFE, 0xFF, ..] => wide(false),
        [0xEF, 0xBB, 0xBF, r @ ..] => String::from_utf8_lossy(r).into_owned(),
        _ => match std::str::from_utf8(d) {
            Ok(s) => s.to_string(),
            Err(_) => codepage::decode(guess(d), d),
        },
    }
}

/// A likely code page of text that is not UTF-8: Cyrillic where most high
/// bytes are its letters.
fn guess(d: &[u8]) -> u16 {
    let high = d.iter().filter(|b| **b >= 0x80).count();
    let cyrillic = d.windows(2).filter(|w| w[0] >= 0xC0 && w[1] >= 0xC0).count();
    if high > 0 && cyrillic * 2 > high { 1251 } else { 1252 }
}

/// The look of cells without any: that of a plain sheet.
fn plain() -> Look {
    Look { font: Font { name: "Liberation Sans".into(), size: 10.0, ..Font::default() }, ..Look::default() }
}

/// Number formats of dates and the like that cells are made of.
const FORMATS: [&str; 5] = ["", "yyyy-mm-dd", "0%", "0.00%", "h:mm:ss"];

/// What a piece of text stands for: a number, a date or itself, and the
/// index of its format.
fn value(t: &str) -> (Value, usize) {
    let s = t.trim();
    if s.is_empty() {
        return (if t.is_empty() { Value::Blank } else { Value::Text(t.into()) }, 0);
    }
    let number = |s: &str| {
        let ok = s.bytes().all(|b| b.is_ascii_digit() || matches!(b, b'.' | b'-' | b'+' | b'e' | b'E')) && s.bytes().any(|b| b.is_ascii_digit());
        // Codes such as 007 stay text only when quoted.
        ok.then(|| s.parse::<f64>().ok()).flatten().filter(|v| v.is_finite())
    };
    if let Some(v) = number(s) {
        return (Value::Num(v), 0);
    }
    if let Some(v) = s.strip_suffix('%').and_then(|s| number(s.trim_end())) {
        return (Value::Num(v / 100.0), if s.contains('.') { 3 } else { 2 });
    }
    // Numbers with separators of thousands.
    if s.contains(',') && s.split(',').skip(1).all(|p| p.split('.').next().is_some_and(|p| p.len() == 3)) && s.split(',').next().is_some_and(|p| (1..=4).contains(&p.len())) {
        if let Some(v) = number(&s.replace(',', "")) {
            return (Value::Num(v), 0);
        }
    }
    if let &[y, m, d] = &s.split('-').collect::<Vec<_>>()[..] {
        if let (4, Ok(y), Ok(m), Ok(d)) = (y.len(), y.parse::<i64>(), m.parse::<i64>(), d.parse::<i64>()) {
            if (1900..10000).contains(&y) && (1..=12).contains(&m) && (1..=31).contains(&d) {
                return (Value::Num(serial(y, m, d)), 1);
            }
        }
    }
    (Value::Text(t.to_string()), 0)
}

/// The number of a day as spreadsheets count them.
fn serial(y: i64, m: i64, d: i64) -> f64 {
    let (y, m) = if m <= 2 { (y - 1, m + 12) } else { (y, m) };
    let days = 365 * y + y.div_euclid(4) - y.div_euclid(100) + y.div_euclid(400) + (153 * (m - 3) + 2) / 5 + d - 1;
    (days - 693_899) as f64
}

fn finish(mut b: Book, mut s: Sheet) -> Package {
    if s.columns.is_empty() {
        // Columns as wide as what is in them, within reason.
        let mut widths: std::collections::BTreeMap<u32, usize> = Default::default();
        for (c, (v, _)) in s.rows.values().flat_map(|r| &r.cells) {
            let n = match v {
                Value::Text(t) => t.lines().map(|l| l.chars().count()).max().unwrap_or(0).min(48),
                Value::Num(n) => n.to_string().len().clamp(10, 12),
                _ => 0,
            };
            let w = widths.entry(*c).or_default();
            *w = (*w).max(n);
        }
        s.columns = widths.into_iter().filter(|w| w.1 > 7).map(|(c, w)| Column { first: c, last: c, width: Some(w as f32 + 1.5), hidden: false, style: 0 }).collect();
    }
    b.sheets.push(s);
    b.finish()
}

// --- CSV ---------------------------------------------------------------------

/// The character between fields: the one that is there most evenly.
fn separator(t: &str, ext: &str) -> char {
    if let Some(s) = t.lines().next().and_then(|l| l.strip_prefix("sep=")).and_then(|s| s.chars().next()) {
        return s;
    }
    if ext != "csv" {
        return '\t';
    }
    let count = |c: char| {
        let mut quoted = false;
        let mut lines = vec![0usize];
        for x in t.chars().take(20_000) {
            match x {
                '"' => quoted = !quoted,
                '\n' if !quoted => lines.push(0),
                x if x == c && !quoted => *lines.last_mut().unwrap() += 1,
                _ => {}
            }
        }
        let used = lines.iter().filter(|n| **n > 0).count();
        // Lines with the same number of fields count more.
        let same = lines.iter().filter(|n| **n > 0 && **n == lines[0]).count();
        used + 2 * same
    };
    // In the order of likelihood.
    [',', ';', '\t', '|'].into_iter().rev().max_by_key(|c| count(*c)).filter(|c| count(*c) > 0).unwrap_or(',')
}

fn csv(t: &str, ext: &str) -> Package {
    let sep = separator(t, ext);
    let mut b = Book::new(plain());
    let formats: Vec<u32> = FORMATS.iter().map(|f| b.look(&Look { format: f.to_string(), ..plain() })).collect();
    let mut s = Sheet::new("Sheet1");
    let (mut row, mut col) = (0u32, 0u32);
    let mut it = t.chars().peekable();
    if t.starts_with("sep=") {
        while it.next().is_some_and(|c| c != '\n') {}
    }
    let mut field = String::new();
    let (mut quoted, mut was) = (false, false);
    loop {
        let c = it.next();
        match c {
            Some('"') if quoted => {
                if it.peek() == Some(&'"') {
                    it.next();
                    field.push('"');
                } else {
                    quoted = false;
                }
            }
            Some('"') if field.trim().is_empty() && !was => {
                field.clear();
                (quoted, was) = (true, true);
            }
            Some(c) if quoted || c != sep && c != '\n' && c != '\r' => field.push(c),
            _ => {
                let f = std::mem::take(&mut field);
                let (v, k) = match f.strip_prefix('=') {
                    _ if was => (Value::Text(f), 0),
                    Some(e) if !e.trim().is_empty() => (Value::Formula(e.to_string()), 0),
                    _ => value(&f),
                };
                was = false;
                if v != Value::Blank && col < 16384 {
                    s.set(row, col, v, formats[k]);
                }
                match c {
                    Some(c) if c == sep => col += 1,
                    Some(c) => {
                        if c == '\r' && it.peek() == Some(&'\n') {
                            it.next();
                        }
                        (row, col) = (row + 1, 0);
                        if row >= 1 << 20 {
                            break;
                        }
                    }
                    None => break,
                }
            }
        }
    }
    finish(b, s)
}

// --- DIF -----------------------------------------------------------------------

fn dif(t: &str) -> Package {
    let mut b = Book::new(plain());
    let mut s = Sheet::new("Sheet1");
    let mut l = t.lines().map(|l| l.trim_end_matches('\r'));
    let mut l = std::iter::from_fn(|| l.next());
    // Headers of three lines, up to the one named DATA.
    while let Some(h) = l.next() {
        let data = h.trim() == "DATA";
        (l.next(), l.next());
        if data {
            break;
        }
    }
    let (mut row, mut col) = (0u32, 0u32);
    let mut begun = false;
    while let (Some(a), Some(v)) = (l.next(), l.next()) {
        let (kind, n) = a.split_once(',').unwrap_or((a, ""));
        match kind.trim() {
            "-1" => {
                if v.trim() != "BOT" {
                    break;
                }
                if begun {
                    row += 1;
                }
                (begun, col) = (true, 0);
                continue;
            }
            "0" => {
                let n = n.trim().parse::<f64>().ok();
                let v = match (v.trim(), n) {
                    ("TRUE", _) => Value::Bool(true),
                    ("FALSE", _) => Value::Bool(false),
                    ("NA", _) => Value::Error("#N/A"),
                    ("ERROR", _) => Value::Error("#VALUE!"),
                    (_, Some(n)) => Value::Num(n),
                    _ => Value::Blank,
                };
                if v != Value::Blank {
                    s.set(row, col, v, 0);
                }
            }
            _ => {
                let v = v.trim();
                let v = v.strip_prefix('"').and_then(|v| v.strip_suffix('"')).unwrap_or(v).replace("\"\"", "\"");
                if !v.is_empty() {
                    s.set(row, col, Value::Text(v), 0);
                }
            }
        }
        col += 1;
    }
    let _ = &mut b;
    finish(b, s)
}

// --- SYLK ------------------------------------------------------------------------

fn sylk(t: &str) -> Package {
    let mut b = Book::new(plain());
    let mut s = Sheet::new("Sheet1");
    let (mut row, mut col) = (0u32, 0u32);
    let mut formats: Vec<String> = Vec::new();
    let mut looks: std::collections::HashMap<(u32, u32), u32> = Default::default();
    for line in t.lines() {
        // Semicolons that mean themselves are doubled.
        let line = line.trim_end_matches('\r').replace(";;", "\u{1}");
        let mut f = line.split(';');
        let kind = f.next().unwrap_or("");
        let mut v = None;
        let mut look: Option<Look> = None;
        let mut formula = None;
        let (mut column, mut width) = (None, None);
        for p in f {
            let Some(c) = p.chars().next() else { continue };
            let a = p[c.len_utf8()..].replace('\u{1}', ";");
            match (kind, c) {
                ("C" | "F", 'X') => col = a.parse::<u32>().unwrap_or(1).clamp(1, 16384) - 1,
                ("C" | "F", 'Y') => row = a.parse::<u32>().unwrap_or(1).clamp(1, 1 << 20) - 1,
                ("C", 'K') => {
                    v = Some(match a.as_str() {
                        "TRUE" => Value::Bool(true),
                        "FALSE" => Value::Bool(false),
                        a if a.starts_with('#') => Value::Error(super::formula::error_code(a)),
                        a => match a.strip_prefix('"') {
                            Some(t) => Value::Text(escapes(t.strip_suffix('"').unwrap_or(t))),
                            None => a.parse().map(Value::Num).unwrap_or_else(|_| Value::Text(a.into())),
                        },
                    })
                }
                ("C", 'E') => formula = Some(a),
                ("P", 'P') => formats.push(escapes(&a)),
                ("F", 'P') => {
                    look.get_or_insert_with(plain).format = a.parse::<usize>().ok().and_then(|i| formats.get(i)).cloned().unwrap_or_default();
                }
                ("F", 'F') => {
                    // A letter for the kind, digits, and one for the side.
                    let mut k = a.chars();
                    let first = k.next().unwrap_or('D');
                    let side = a.chars().last().unwrap_or('D');
                    let digits: usize = a.chars().filter(|c| c.is_ascii_digit()).collect::<String>().parse().unwrap_or(0);
                    let l = look.get_or_insert_with(plain);
                    let zeros = if digits > 0 { format!("0.{}", "0".repeat(digits.min(30))) } else { "0".into() };
                    l.format = match first {
                        'F' => zeros,
                        '%' => zeros + "%",
                        '$' => format!("$#,##{zeros}"),
                        'E' => zeros + "E+00",
                        _ => l.format.clone(),
                    };
                    l.across = match side { 'L' => "left", 'R' => "right", 'C' => "center", _ => "" };
                }
                ("F", 'S') => {
                    let l = look.get_or_insert_with(plain);
                    for c in a.chars() {
                        match c {
                            'D' => l.font.bold = true,
                            'I' => l.font.italic = true,
                            'T' => l.borders[0] = Some(("thin", [0; 3])),
                            'R' => l.borders[1] = Some(("thin", [0; 3])),
                            'B' => l.borders[2] = Some(("thin", [0; 3])),
                            'L' => l.borders[3] = Some(("thin", [0; 3])),
                            'S' => l.fill = Some([224; 3]),
                            _ => {}
                        }
                    }
                }
                ("F", 'W') => width = Some(a.split_whitespace().filter_map(|v| v.parse::<f32>().ok()).collect::<Vec<_>>()),
                ("F", 'C') => column = a.parse::<u32>().ok(),
                _ => {}
            }
        }
        if let Some(w) = width.filter(|w| w.len() == 3) {
            s.columns.push(Column { first: (w[0] as u32).max(1) - 1, last: (w[1] as u32).max(1) - 1, width: Some(w[2] + 0.71), hidden: false, style: 0 });
        }
        let _ = column;
        if kind == "F" && width_only(&line) {
            continue;
        }
        if let Some(l) = look {
            let n = b.look(&l);
            looks.insert((row, col), n);
            if let Some(c) = s.rows.get_mut(&row).and_then(|r| r.cells.get_mut(&col)) {
                c.1 = n;
            }
        }
        if kind == "C" {
            let style = looks.get(&(row, col)).copied().unwrap_or(0);
            if let Some(v) = v.or(formula.map(|_| Value::Blank)) {
                s.set(row, col, v, style);
            }
        }
        if kind == "E" {
            break;
        }
    }
    finish(b, s)
}

fn width_only(l: &str) -> bool {
    l.starts_with("F;W")
}

/// Characters written as `ESC N x y` and line ends as `ESC :`.
fn escapes(t: &str) -> String {
    let mut out = String::new();
    let mut it = t.chars().peekable();
    while let Some(c) = it.next() {
        if c != '\u{1B}' {
            out.push(c);
            continue;
        }
        match it.next() {
            Some(' ') if it.peek() == Some(&':') => {
                it.next();
                out.push('\n');
            }
            Some('N') => {
                // An accent and its letter.
                let (a, l) = (it.next().unwrap_or(' '), it.peek().copied().unwrap_or(' '));
                let mark = match a { 'A' => '\u{300}', 'B' => '\u{301}', 'C' => '\u{302}', 'D' => '\u{303}', 'H' => '\u{308}', 'J' => '\u{30A}', 'K' => '\u{327}', _ => ' ' };
                let made = match (a, l) {
                    ('H', 'a') => 'ä', ('H', 'o') => 'ö', ('H', 'u') => 'ü', ('H', 'A') => 'Ä', ('H', 'O') => 'Ö', ('H', 'U') => 'Ü', ('H', 'e') => 'ë', ('H', 'i') => 'ï',
                    ('B', 'a') => 'á', ('B', 'e') => 'é', ('B', 'i') => 'í', ('B', 'o') => 'ó', ('B', 'u') => 'ú', ('B', 'E') => 'É',
                    ('A', 'a') => 'à', ('A', 'e') => 'è', ('A', 'u') => 'ù', ('C', 'a') => 'â', ('C', 'e') => 'ê', ('C', 'i') => 'î', ('C', 'o') => 'ô', ('C', 'u') => 'û',
                    ('K', 'c') => 'ç', ('D', 'n') => 'ñ', ('J', 'a') => 'å',
                    _ => '\0',
                };
                if made != '\0' {
                    it.next();
                    out.push(made);
                } else if a == '{' {
                    out.push('ß');
                } else if mark != ' ' {
                    out.push(l);
                    out.push(mark);
                    it.next();
                }
            }
            Some(x) => {
                // Two characters that make up a byte of Latin 1.
                if let Some(y) = it.next() {
                    out.push(char::from_u32(((x as u32 & 15) << 4) | (y as u32 & 15)).unwrap_or(' '));
                }
            }
            None => {}
        }
    }
    out
}

// --- dBASE -------------------------------------------------------------------------

fn dbf(d: &[u8]) -> Option<Package> {
    let u16_at = |p: usize| d.get(p..p + 2).map_or(0, |b| u16::from_le_bytes([b[0], b[1]]) as usize);
    let (count, head, size) = (d.get(4..8).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]) as usize)?, u16_at(8), u16_at(10));
    if !matches!(d[0], 2..=5 | 0x30..=0x32 | 0x43 | 0x63 | 0x83 | 0x8B | 0xCB | 0xF5 | 0xFB) || size == 0 || head < 33 {
        return None;
    }
    let page = match d.get(29).copied().unwrap_or(0) {
        1 | 9 | 0xB | 0xD => 437,
        2 | 0xA | 0xE..=0x12 => 850,
        0x13 => 932,
        0x1F | 0x23 | 0x40 | 0x64 | 0x87 => 852,
        0x26 | 0x65 => 866,
        0x57 | 3 | 0x58 | 0x59 => 1252,
        0x4D | 0x7A => 936,
        0x4E | 0x79 => 949,
        0x4F | 0x78 => 950,
        0xC8 => 1250,
        0xC9 => 1251,
        0xCA => 1254,
        0xCB => 1253,
        _ => 1252,
    };
    let mut fields = Vec::new();
    let mut p = 32;
    let mut at = 1;
    while let Some(f) = d.get(p..p + 32).filter(|f| f[0] != 0x0D && p < head) {
        let n = f[..11].iter().position(|b| *b == 0).unwrap_or(11);
        // Long text has its length in two bytes.
        let len = if f[11] == b'C' { f[16] as usize | (f[17] as usize) << 8 } else { f[16] as usize };
        fields.push((codepage::decode(page, &f[..n]), f[11], at, len, f[17] as usize));
        at += len;
        p += 32;
    }
    if fields.is_empty() {
        return None;
    }
    let mut b = Book::new(plain());
    let date = b.look(&Look { format: "yyyy-mm-dd".into(), ..plain() });
    let mut decimals = std::collections::HashMap::new();
    let mut s = Sheet::new("Sheet1");
    for (i, f) in fields.iter().enumerate() {
        s.set(0, i as u32, Value::Text(f.0.clone()), 0);
        s.columns.push(Column { first: i as u32, last: i as u32, width: Some((f.3.max(f.0.len()) as f32 + 2.5).clamp(6.0, 60.0)), hidden: false, style: 0 });
    }
    let mut row = 1;
    for r in 0..count.min(1 << 20) {
        let Some(rec) = d.get(head + r * size..).filter(|r| r.len() >= size.min(2)) else { break };
        // Deleted ones are marked by a star.
        if rec[0] == b'*' {
            continue;
        }
        for (i, (_, kind, at, len, places)) in fields.iter().enumerate() {
            let raw = rec.get(*at..(at + len).min(rec.len())).unwrap_or(&[]);
            let t = codepage::decode(page, raw);
            let t = t.trim_matches(|c| c == ' ' || c == '\0');
            let (v, st) = match kind {
                b'N' | b'F' => match t.parse::<f64>() {
                    Ok(v) => {
                        let st = *decimals.entry(*places).or_insert_with(|| b.look(&Look { format: if *places > 0 { format!("0.{}", "0".repeat((*places).min(15))) } else { "0".into() }, ..plain() }));
                        (Value::Num(v), st)
                    }
                    Err(_) if t.is_empty() => continue,
                    Err(_) => (Value::Text(t.into()), 0),
                },
                b'D' if t.len() == 8 && t.is_ascii() => {
                    let n = |a: usize, b: usize| t[a..b].parse::<i64>().unwrap_or(0);
                    (Value::Num(serial(n(0, 4), n(4, 6), n(6, 8))), date)
                }
                b'L' => match t {
                    "T" | "t" | "Y" | "y" => (Value::Bool(true), 0),
                    "F" | "f" | "N" | "n" => (Value::Bool(false), 0),
                    _ => continue,
                },
                b'I' if raw.len() == 4 => (Value::Num(i32::from_le_bytes([raw[0], raw[1], raw[2], raw[3]]) as f64), 0),
                b'B' | b'O' if raw.len() == 8 => (Value::Num(f64::from_le_bytes(raw.try_into().unwrap())), 0),
                b'Y' if raw.len() == 8 => (Value::Num(i64::from_le_bytes(raw.try_into().unwrap()) as f64 / 10_000.0), 0),
                b'M' | b'G' | b'P' => continue,
                _ if t.is_empty() => continue,
                _ => (Value::Text(t.into()), 0),
            };
            s.set(row, i as u32, v, st);
        }
        row += 1;
    }
    Some(finish(b, s))
}

// --- Lotus 1-2-3 and its kin ----------------------------------------------------------

/// A number of ten bytes.
fn f80(b: &[u8]) -> f64 {
    let Some(b) = b.get(..10) else { return 0.0 };
    let m = u64::from_le_bytes(b[..8].try_into().unwrap());
    let e = u16::from_le_bytes([b[8], b[9]]);
    if m == 0 {
        return 0.0;
    }
    let v = m as f64 * 2f64.powi((e & 0x7FFF) as i32 - 16383 - 63);
    if e & 0x8000 != 0 { -v } else { v }
}

/// A number packed into 16 bits: a whole one, or with a scale.
fn small(v: u16) -> f64 {
    let n = v as i16;
    if n & 1 == 0 {
        return (n >> 1) as f64;
    }
    let k = [5000.0, 500.0, 0.05, 0.005, 0.0005, 0.00005, 0.0625, 0.015625][(n >> 1 & 7) as usize];
    (n >> 4) as f64 * k
}

/// The same in 32 bits.
fn packed(v: u32) -> f64 {
    let n = (v >> 6) as f64;
    let e = (v & 15) as i32;
    let n = if v & 0x10 != 0 { n / 10f64.powi(e) } else { n * 10f64.powi(e) };
    if v & 0x20 != 0 { -n } else { n }
}

/// The format codes of Lotus: the kind in three bits, digits in four.
fn lotus_format(f: u8) -> String {
    let digits = (f & 15) as usize;
    let zeros = if digits > 0 { format!("0.{}", "0".repeat(digits)) } else { "0".into() };
    match f >> 4 & 7 {
        0 => zeros,
        1 => zeros + "E+00",
        2 => format!("$#,##{zeros}"),
        3 => zeros + "%",
        4 => format!("#,##{zeros}"),
        7 => match digits {
            2 => "dd-mmm-yy",
            3 => "dd-mmm",
            4 => "mmm-yy",
            6 => "@",
            7 => "hh:mm:ss AM/PM",
            8 => "hh:mm AM/PM",
            9 => "mm/dd/yy",
            10 => "mm/dd",
            11 => "hh:mm:ss",
            12 => "hh:mm",
            _ => "",
        }
        .into(),
        _ => String::new(),
    }
}

/// The format codes of Works for Windows: digits in three bits, then the
/// kind in five.
fn works_format(f: u8) -> String {
    match (f & 31, f >> 5) {
        (k @ 0..=4, n) => lotus_format(k << 4 | n),
        (5, 4) => "h:mm".into(),
        (5, 5) => "h:mm:ss".into(),
        (6, 0) => "m/d/yyyy".into(),
        (10, n) => "0".repeat(n as usize + 1),
        _ => String::new(),
    }
}

/// Labels start with a character that says where they stand.
fn label(b: &[u8], page: u16) -> (String, &'static str) {
    let b = &b[..b.iter().position(|c| *c == 0).unwrap_or(b.len())];
    let (side, b) = match b.first() {
        Some(b'\'') => ("left", &b[1..]),
        Some(b'"') => ("right", &b[1..]),
        Some(b'^') => ("center", &b[1..]),
        Some(b'\\') => ("fill", &b[1..]),
        Some(b'|') => ("left", &b[1..]),
        _ => ("", b),
    };
    (codepage::decode(page, b), side)
}

fn lotus(d: &[u8]) -> Option<(&'static str, Package)> {
    let u16_at = |p: usize| d.get(p..p + 2).map_or(0, |b| u16::from_le_bytes([b[0], b[1]]));
    let version = match (u16_at(0), u16_at(2)) {
        (0, 2 | 0x1A..=0x1C) => u16_at(4),
        (0xFF, 2) => u16_at(4),
        (0x54FF, 2) => 0x0404,
        _ => return None,
    };
    // A database of Works 4 has its names of fields in a row of their own.
    let fields = u16_at(0) == 0x54FF;
    let works = u16_at(0) == 0xFF || fields;
    // Lotus 1 and 2, Symphony; Quattro; Lotus 3 and later.
    let kind = match version {
        0x0404..=0x0406 => "WK1",
        0x5120 | 0x5121 => "WQ1",
        0x1001 | 0x1002 if u16_at(2) == 2 => "WB",
        0x1000..=0x1005 => "WK3",
        _ => return None,
    };
    let quattro = matches!(version, 0x1001 | 0x1002) && u16_at(2) == 2;
    let new = !quattro && matches!(version, 0x1000..=0x1005) && u16_at(2) > 2;
    let mut b = Book::new(plain());
    let mut sheets: Vec<Sheet> = vec![Sheet::new("Sheet1")];
    let page = if new || quattro { 1252 } else { 437 };
    let mut looks: std::collections::HashMap<(String, &'static str), u32> = Default::default();
    let mut look = |b: &mut Book, f: String, side: &'static str| *looks.entry((f.clone(), side)).or_insert_with(|| b.look(&Look { format: f, across: side, ..plain() }));
    let mut p = 0;
    let mut open: Option<(usize, u32, u32)> = None;
    let mut usual = 9.0;
    // Fonts and looks of Works for Windows and of Quattro Pro for Windows.
    let mut fonts: Vec<Font> = Vec::new();
    let mut styles: Vec<u32> = Vec::new();
    let wq = version == 0x5120 || version == 0x5121;
    while let Some(h) = d.get(p..p + 4) {
        let (id, n) = (u16::from_le_bytes([h[0], h[1]]), u16::from_le_bytes([h[2], h[3]]) as usize);
        let r = &d[p + 4..(p + 4 + n).min(d.len())];
        p += 4 + n;
        let v16 = |i: usize| r.get(i..i + 2).map_or(0, |b| u16::from_le_bytes([b[0], b[1]]));
        if id == 1 {
            break;
        }
        match id {
            0x5456 if works => {
                // Flags, the name and the size in half points.
                let f = r.first().copied().unwrap_or(0);
                let name = r.get(2..).unwrap_or(&[]);
                let n = name.iter().position(|c| *c == 0).unwrap_or(0);
                // Colours go by the alphabet.
                let color = [None, None, Some([0, 0, 255]), Some([0, 255, 255]), Some([0, 255, 0]), Some([255, 0, 255]), Some([255, 0, 0]), Some([255, 255, 0])].get((f >> 4) as usize).copied().flatten();
                let size = if r.len() >= 38 { (v16(36) as f32 / 2.0).clamp(4.0, 200.0) } else { plain().font.size };
                fonts.push(Font { name: codepage::decode(1252, &name[..n]), size, color, bold: f & 1 != 0, italic: f & 2 != 0, underline: f & 4 != 0, ..plain().font });
                continue;
            }
            0x545A if works => {
                let across = match r.get(1).copied().unwrap_or(0) & 0x0C { 4 => "left", 8 => "center", 12 => "right", _ => "" };
                let l = Look { font: fonts.get(v16(4) as usize).cloned().unwrap_or(plain().font), format: works_format(r.first().copied().unwrap_or(0xFF)), across, ..plain() };
                styles.push(b.look(&l));
                continue;
            }
            0xCF if quattro => {
                let f = r.get(2).copied().unwrap_or(0);
                let name = r.get(4..).unwrap_or(&[]);
                let n = name.iter().position(|c| *c == 0).unwrap_or(0);
                fonts.push(Font { name: codepage::decode(1252, &name[..n]), size: (v16(0) as f32).clamp(4.0, 200.0), bold: f & 1 != 0, italic: f & 2 != 0, underline: f & 4 != 0, strike: f & 0x20 != 0, ..plain().font });
                continue;
            }
            0xCE if quattro => {
                let across = match r.get(2).copied().unwrap_or(0) & 7 { 1 => "left", 2 => "center", 3 => "", 4 => "right", _ => "" };
                let l = Look { font: (v16(4) as usize).checked_sub(1).and_then(|i| fonts.get(i)).cloned().unwrap_or(plain().font), format: lotus_format(r.first().copied().unwrap_or(0xFF)), across, ..plain() };
                styles.push(b.look(&l));
                continue;
            }
            _ => {}
        }
        if new {
            // Row, sheet and column in four bytes.
            let (row, sheet, col) = (v16(0) as u32, r.get(2).map_or(0, |v| *v as usize).min(255), r.get(3).map_or(0, |v| *v as u32));
            let mut set = |v: Value, st: u32| {
                while sheets.len() <= sheet {
                    let n = sheets.len();
                    sheets.push(Sheet::new(&super::book::column(n as u32)));
                }
                sheets[sheet].set(row, col, v, st);
            };
            match id {
                0x16 => {
                    let (t, side) = label(r.get(4..).unwrap_or(&[]), page);
                    let st = look(&mut b, String::new(), side);
                    set(Value::Text(t), st);
                }
                0x17 | 0x19 => set(Value::Num(f80(r.get(4..).unwrap_or(&[]))), 0),
                0x18 => set(Value::Num(small(v16(4))), 0),
                0x25 => set(Value::Num(packed(v16(4) as u32 | (v16(6) as u32) << 16)), 0),
                0x27 | 0x28 => set(Value::Num(r.get(4..12).map_or(0.0, |b| f64::from_le_bytes(b.try_into().unwrap()))), 0),
                0x1A => {
                    // The text that a formula comes to.
                    let (t, side) = label(r.get(4..).unwrap_or(&[]), page);
                    let st = look(&mut b, String::new(), side);
                    set(Value::Text(t), st);
                }
                0x07 => {
                    let sheet = r.first().map_or(0, |v| *v as usize);
                    for c in r.get(4..).unwrap_or(&[]).chunks_exact(2) {
                        if let Some(s) = sheets.get_mut(sheet) {
                            s.columns.push(Column { first: c[0] as u32, last: c[0] as u32, width: Some(c[1] as f32 + 0.71), hidden: false, style: 0 });
                        }
                    }
                }
                _ => {}
            }
            continue;
        }
        if quattro {
            // Column, sheet, row and attributes.
            let (col, sheet, row) = (r.first().map_or(0, |v| *v as u32), r.get(1).map_or(0, |v| *v as usize), v16(2) as u32);
            let body = r.get(6..).unwrap_or(&[]);
            let own = styles.get((v16(4) >> 3) as usize).copied();
            let mut set = |v: Value, st: u32| {
                let st = own.unwrap_or(st);
                while sheets.len() <= sheet {
                    let n = sheets.len();
                    sheets.push(Sheet::new(&super::book::column(n as u32)));
                }
                sheets[sheet].set(row & 0x1FFF, col, v, st);
            };
            match id {
                0x0D => set(Value::Num(i16::from_le_bytes([body.first().copied().unwrap_or(0), body.get(1).copied().unwrap_or(0)]) as f64), 0),
                0x0E | 0x10 => set(Value::Num(body.get(..8).map_or(0.0, |b| f64::from_le_bytes(b.try_into().unwrap()))), 0),
                0x0F | 0x33 => {
                    let (t, side) = label(body, page);
                    let st = look(&mut b, String::new(), side);
                    set(Value::Text(t), st);
                }
                _ => {}
            }
            continue;
        }
        if fields && id == 0x0B && n >= 24 {
            // A name of a whole column.
            let name = r.get(..16).unwrap_or(&[]);
            sheets[0].set(0, v16(16) as u32, Value::Text(label(name, 1252).0), 0);
            continue;
        }
        // Format, column and row come first in cells.
        let (format, col, row) = (r.first().copied().unwrap_or(0xF1), v16(1) as u32, v16(3) as u32);
        let s = &mut sheets[0];
        if works && !styles.is_empty() && matches!(id, 0x0D..=0x10 | 0x545B | 0x33) {
            // The look follows the place.
            let st = styles.get(v16(4) as usize).copied().unwrap_or(0);
            let (col, row) = (v16(0) as u32, v16(2) as u32 + fields as u32);
            let body = r.get(6..).unwrap_or(&[]);
            match id {
                0x0F => s.set(row, col, Value::Text(label(body, 1252).0), st),
                0x0E | 0x10 => {
                    let v = body.get(..8).map_or(0.0, |b| f64::from_le_bytes(b.try_into().unwrap()));
                    s.set(row, col, if v.is_nan() { Value::Blank } else { Value::Num(v) }, st);
                    open = (id == 0x10).then_some((0, row, col));
                }
                0x545B => {
                    // The upper half of a number.
                    let h = v16(6) as u64 | (v16(8) as u64) << 16;
                    s.set(row, col, Value::Num(f64::from_bits(h << 32)), st);
                }
                0x33 => {
                    if let Some((_, r, c)) = open.take() {
                        s.set(r, c, Value::Text(label(body, 1252).0), st);
                    }
                }
                _ => {}
            }
            continue;
        }
        match id {
            0x08 => s.columns.push(Column { first: v16(0) as u32, last: v16(0) as u32, width: Some(r.get(2).map_or(9.0, |w| *w as f32) + 0.71), hidden: false, style: 0 }),
            0x07 => usual = r.get(6).map_or(9.0, |w| *w as f32),
            0x0D | 0x0E | 0x10 => {
                let v = if id == 0x0D { v16(5) as i16 as f64 } else { r.get(5..13).map_or(0.0, |b| f64::from_le_bytes(b.try_into().unwrap())) };
                let st = look(&mut b, lotus_format(format), "");
                // Text of a formula follows; its number is none.
                s.set(row, col, if v.is_nan() { Value::Blank } else { Value::Num(v) }, st);
                open = (id == 0x10).then_some((0, row, col));
            }
            0x0F => {
                let t = r.get(5..).unwrap_or(&[]);
                let t = if wq && t.len() > 1 { [&t[..1], &t[2..]].concat() } else { t.to_vec() };
                let (t, side) = label(&t, page);
                let st = look(&mut b, String::new(), side);
                s.set(row, col, Value::Text(t), st);
            }
            0x33 => {
                let (t, side) = label(r.get(5..).unwrap_or(&[]), page);
                if let Some((_, r, c)) = open.take() {
                    let st = look(&mut b, String::new(), side);
                    s.set(r, c, Value::Text(t), st);
                }
            }
            _ => {}
        }
    }
    for s in &mut sheets {
        s.usual.0 = Some(usual + 0.71);
        s.page = Page { ..Page::default() };
    }
    if sheets.iter().all(|s| s.rows.is_empty()) {
        return None;
    }
    b.sheets = sheets;
    Some((if works { "WKS" } else { kind }, b.finish()))
}

#[cfg(test)]
mod tests {
    use crate::AnyDocument;

    fn page(d: &[u8], ext: &str) -> String {
        AnyDocument::from_bytes(d.to_vec(), ext).unwrap().text(0)
    }

    #[test]
    fn separated_values() {
        assert_eq!(page(b"a;b;c\n1,5;\"x;\"\"y\"\"\";2026-01-31\n", "csv"), "a\tb\tc\n1,5\tx;\"y\"\t2026-01-31\n");
        assert_eq!(page("имя,сон\nАли,12%\n".as_bytes(), "csv"), "имя\tсон\nАли\t12%\n");
        assert_eq!(super::serial(1900, 3, 1), 61.0);
    }

    #[test]
    fn interchange_formats() {
        assert_eq!(page(b"TABLE\n0,1\n\"\"\nDATA\n0,0\n\"\"\n-1,0\nBOT\n1,0\n\"two \"\"2\"\"\"\n0,2.5\nV\n-1,0\nEOD\n", "dif"), "two \"2\"\t2.5\n");
        assert_eq!(page(b"ID;PX\nP;PGeneral\nP;P0.00\nC;X1;Y1;K\"a;;b\"\nF;P1;X2\nC;X2;K3\nE\n", "slk"), "a;b\t3.00\n");
    }

    #[test]
    fn dbase() {
        let mut d = vec![3, 126, 1, 1, 2, 0, 0, 0, 97, 0, 8, 0];
        d.resize(32, 0);
        for (n, k, len) in [(&b"NAME"[..], b'C', 4u8), (b"QTY", b'N', 3)] {
            let mut f = n.to_vec();
            f.resize(11, 0);
            f.extend([k, 0, 0, 0, 0, len, 0]);
            f.resize(32, 0);
            d.extend(f);
        }
        d.push(13);
        d.extend(b" Ann  12*gone  1");
        assert_eq!(page(&d, "dbf"), "NAME QTY\nAnn\t12\n");
    }
}
