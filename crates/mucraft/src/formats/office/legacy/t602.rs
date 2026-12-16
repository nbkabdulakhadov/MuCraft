//! Text602, the word processor of DOS in Czechoslovakia: lines of text as
//! they were set, with control characters that switch the kind of print and
//! lines that start with `@` or `.` and tell of the pages.

use super::super::package::Package;
use super::super::word::{Chars, LineHeight, Para, Section, Word};
use crate::util::codepage;

/// The characters of the bytes 80 to AF in the code page of the brothers
/// Kamenický; the rest is like code page 437.
const KAMENICKY: &str = "ČüéďäĎŤčěĚĹÍľĺÄÁÉžŽôöÓůÚýÖÜŠĽÝŘťáíóúňŇŮÔšřŕŔ¼§«»";
/// Letters from C0 in KOI8-CS, small ones first (`.`: none).
const KOI: &str = ".á.čďěŕ.üíůĺľöňóôäřšťú.é.ýž.....";

#[derive(Clone, Copy, PartialEq, Debug)]
enum Page {
    Kamenicky,
    Dos,
    Koi,
    Windows,
}

fn decode(page: Page, b: u8) -> char {
    match page {
        _ if b < 0x80 => b as char,
        Page::Kamenicky if b < 0xB0 => KAMENICKY.chars().nth(b as usize - 0x80).unwrap(),
        Page::Kamenicky => codepage::char_of(437, b),
        Page::Dos => codepage::char_of(852, b),
        Page::Windows => codepage::char_of(1250, b),
        Page::Koi => match KOI.chars().nth(b as usize & 0x1F) {
            Some(c) if b >= 0xC0 && c != '.' => if b >= 0xE0 { c.to_uppercase().next().unwrap_or(c) } else { c },
            _ => codepage::char_of(437, b),
        },
    }
}

/// The code page in which most of the bytes are letters of Czech.
fn guess(d: &[u8]) -> Page {
    let mut counts = [0u32; 256];
    d.iter().for_each(|b| counts[*b as usize] += 1);
    let score = |p: Page| -> u32 { (0x80..=255u8).filter(|b| "áäčďéěíľĺňóôřšťúůýž".contains(decode(p, *b))).map(|b| counts[b as usize]).sum() };
    let pages = [Page::Koi, Page::Windows, Page::Dos, Page::Kamenicky];
    pages.into_iter().max_by_key(|p| score(*p)).unwrap()
}

pub fn is_t602(d: &[u8], ext: &str) -> bool {
    let known = [&b"@CT "[..], b"@LM ", b"@RM ", b"@PL ", b"@TB ", b"@LH "].iter().any(|k| d.starts_with(k));
    known || ext == "602" && !d.is_empty() && !d[..d.len().min(4096)].contains(&0)
}

/// Switches of the print.
const BOLD: u8 = 1;
const ITALIC: u8 = 2;
const WIDE: u8 = 4;
const TALL: u8 = 8;
const LARGE: u8 = 16;
const UNDER: u8 = 32;
const UP: u8 = 64;
const DOWN: u8 = 128;

const SIZE: f32 = 10.0;
const MARGIN: f32 = 56.7;

fn chars(a: u8, size: f32) -> Chars {
    let big = a & (TALL | LARGE) != 0;
    Chars {
        font: "Courier New".into(),
        size: if big { size * 2.0 } else { size },
        bold: a & (BOLD | WIDE | TALL | LARGE) != 0,
        italic: a & ITALIC != 0,
        underline: if a & UNDER != 0 { "single" } else { "" },
        vert: if a & UP != 0 { 1 } else if a & DOWN != 0 { -1 } else { 0 },
        stretch: if a & WIDE != 0 && !big { 2.0 } else if a & TALL != 0 && a & (WIDE | LARGE) == 0 { 0.5 } else { 1.0 },
        ..Chars::default()
    }
}

struct Reader {
    w: Word,
    page: Page,
    attrs: u8,
    size: f32,
    para: Para,
}

impl Reader {
    /// A line of text; `number` when it is a header, where # is the number
    /// of the page.
    fn line(&mut self, d: &[u8], number: bool) {
        // Lines that the program broke itself end like this, and their last
        // word with a hyphen of its own.
        let d = d.strip_suffix(b"\x8D").unwrap_or(d);
        let (d, hyphen) = d.strip_suffix(b"\xAD").map_or((d, false), |d| (d, true));
        let mut t = String::new();
        let flush = |r: &mut Reader, t: &mut String| {
            r.w.text(&chars(r.attrs, r.size), t);
            t.clear();
        };
        for &b in d {
            let bit = match b {
                0x02 => BOLD,
                0x04 => ITALIC,
                0x0F => WIDE,
                0x10 => TALL,
                0x13 => UNDER,
                0x14 => UP,
                0x16 => DOWN,
                0x1D => LARGE,
                b'#' if number => {
                    flush(self, &mut t);
                    self.w.field(&chars(self.attrs, self.size), "PAGE", "1");
                    continue;
                }
                0x20.. | 9 => {
                    t.push(decode(self.page, b));
                    continue;
                }
                _ => continue,
            };
            flush(self, &mut t);
            self.attrs ^= bit;
        }
        if hyphen {
            t.push('-');
        }
        flush(self, &mut t);
        self.w.para(&self.para, &chars(0, self.size));
        self.para.page_break_before = false;
    }
}

pub fn read(d: &[u8]) -> Package {
    let d = &d[..d.iter().position(|b| *b == 0x1A).unwrap_or(d.len())];
    let lines: Vec<&[u8]> = d
        .split(|b| *b == b'\n')
        .map(|l| l.strip_suffix(b"\r").unwrap_or(l))
        .collect();
    let command = |l: &[u8]| -> Option<([u8; 2], String)> {
        let name = [*l.get(1)?, *l.get(2)?];
        (l[0] == b'@' && name.iter().all(u8::is_ascii_uppercase)).then(|| (name, String::from_utf8_lossy(&l[3..]).trim().to_string()))
    };
    let dot = |l: &[u8]| l.starts_with(b".") && l.get(1..3).is_some_and(|n| n.iter().all(u8::is_ascii_uppercase));
    // The widest line has room on the paper.
    let widest = lines.iter().filter(|l| command(l).is_none() && !dot(l)).map(|l| l.iter().filter(|b| **b >= 0x20).count()).max().unwrap_or(0);
    let room = 595.3 - MARGIN - 28.0;
    let size = SIZE.min(room / (widest as f32 * 0.6)).max(4.0);
    let mut r = Reader { w: Word::new(), page: guess(d), attrs: 0, size, para: Para { widow: false, ..Para::default() } };
    let (mut rows, mut top, mut bottom, mut spacing) = (60.0f32, 0.0f32, 2.0f32, 1.0f32);
    let mut sect = Section { width: 595.3, height: 841.9, margin: [MARGIN, 28.0, MARGIN, MARGIN], ..Section::default() };
    let mut started = false;
    for (i, l) in lines.iter().enumerate() {
        if let Some((name, v)) = command(l) {
            let n: f32 = v.parse().unwrap_or(0.0);
            match &name {
                b"CT" => match v.as_str() {
                    "0" => r.page = Page::Kamenicky,
                    "1" => r.page = Page::Dos,
                    "2" => r.page = Page::Koi,
                    _ => {}
                },
                b"LH" if n >= 1.0 => spacing = (6.0 / n).clamp(0.5, 6.0),
                b"PL" if (10.0..=200.0).contains(&n) && !started => rows = n,
                b"MT" if (0.0..40.0).contains(&n) && !started => top = n,
                b"MB" if (0.0..40.0).contains(&n) && !started => bottom = n,
                b"PN" if n >= 1.0 && !started => sect.first_number = Some(n as i32),
                b"HE" | b"FO" if !v.is_empty() => {
                    let old = std::mem::take(&mut r.attrs);
                    r.w.open();
                    r.line(l[3..].strip_prefix(b" ").unwrap_or(&l[3..]), true);
                    let content = r.w.close();
                    r.attrs = old;
                    let id = r.w.header(&content, &name == b"FO");
                    let place = if &name == b"FO" { &mut sect.footers } else { &mut sect.headers };
                    place[2] = Some(id);
                }
                _ => {}
            }
            continue;
        }
        if dot(l) {
            match &l[1..3] {
                b"PA" => r.para.page_break_before = started,
                b"EN" | b"ST" => break,
                _ => {}
            }
            continue;
        }
        if i + 1 == lines.len() && l.is_empty() {
            break;
        }
        r.para.line = LineHeight::Times(spacing);
        started = true;
        r.line(l, false);
    }
    // A page holds its lines without those of the margins.
    let body = (rows - top - bottom).max(5.0) * size * 1.1328 + 1.0;
    if rows * 12.0 > sect.height {
        // Paper for more lines.
        sect.height = rows * 12.0 + 2.0 * 28.0;
    }
    sect.margin[0] = MARGIN.min((sect.height - body) / 2.0).max(28.0) + top * 12.0;
    sect.margin[2] = (sect.height - sect.margin[0] - body).max(28.0);
    r.w.finish(&sect)
}
