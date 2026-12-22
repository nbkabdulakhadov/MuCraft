//! Plain text, set as it is in a fixed-width font.

use super::package::Package;
use super::word::{Chars, Para, Section, Word};
use crate::error::Result;
use crate::formats::{Flow, PagedDocument};

/// Whether bytes are text that people read: without a type that tells, they
/// must have nothing in them that text does not.
pub fn is_text(d: &[u8], ext: &str) -> bool {
    if matches!(ext, "txt" | "text" | "log" | "bib" | "tex" | "ltx" | "md" | "markdown" | "xml" | "ini" | "conf" | "cfg" | "nfo" | "asc") {
        return !d.contains(&0) || matches!(d, [0xFF, 0xFE, ..] | [0xFE, 0xFF, ..]);
    }
    if d.is_empty() || matches!(d, [0xFF, 0xFE, ..] | [0xFE, 0xFF, ..]) {
        return d.len() > 2;
    }
    std::str::from_utf8(d).is_ok() && !d.iter().any(|b| *b < 32 && !matches!(b, b'\t' | b'\n' | b'\r' | 0x0C | 0x1B))
}

/// The text in whatever encoding it is in.
pub fn decode(d: &[u8]) -> String {
    super::tabular::text(d)
}

pub fn open(d: &[u8], flow: &Flow) -> Result<Box<dyn PagedDocument>> {
    Ok(Box::new(super::docx::open_made(read(d, flow), "TXT", flow)?))
}

fn read(d: &[u8], flow: &Flow) -> Package {
    let t = decode(d).replace("\r\n", "\n").replace('\r', "\n");
    let mut w = Word::new();
    let c = Chars { font: "Liberation Mono".into(), size: flow.font_size.unwrap_or(10.0), ..Chars::default() };
    let mut new_page = false;
    for (i, part) in t.split('\x0C').enumerate() {
        new_page |= i > 0;
        // A line end at the very end starts no line.
        for line in part.strip_suffix('\n').unwrap_or(part).split('\n') {
            let shown: String = line.chars().filter(|c| *c >= ' ' || *c == '\t').collect();
            w.text(&c, &shown);
            w.para(&Para { page_break_before: std::mem::take(&mut new_page), ..Para::default() }, &c);
        }
    }
    let (width, height) = flow.size.unwrap_or(if flow.letter() { (612.0, 792.0) } else { (595.3, 841.9) });
    // Two centimetres, or less on small paper.
    let usual = width.min(height).min(567.0) / 10.0;
    let paper = Section { width, height, margin: flow.margin.map(|m| m.unwrap_or(usual)), ..Section::default() };
    w.finish(&paper)
}
