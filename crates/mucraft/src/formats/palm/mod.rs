//! Databases of Palm OS that hold documents: PalmDOC, zTXT and TealDoc
//! texts, books of eReader (Peanut Press), Plucker, Mobipocket and the
//! Kindle. Each is read into chapters of HTML, which are laid out like
//! those of an EPUB.

mod ereader;
mod mobi;
mod plucker;

use super::Flow;
use super::epub::Book;
use super::web::WebDocument;
use super::office::word::escape;
use crate::error::{Error, Result};
use crate::util::codepage;

fn u16_at(d: &[u8], p: usize) -> usize {
    d.get(p..p + 2).map_or(0, |b| u16::from_be_bytes([b[0], b[1]]) as usize)
}

fn u32_at(d: &[u8], p: usize) -> usize {
    d.get(p..p + 4).map_or(0, |b| u32::from_be_bytes([b[0], b[1], b[2], b[3]]) as usize)
}

/// The records of a database.
pub struct Records<'a> {
    d: &'a [u8],
    at: Vec<usize>,
}

impl<'a> Records<'a> {
    fn open(d: &'a [u8]) -> Option<Records<'a>> {
        let n = u16_at(d, 76);
        let mut at: Vec<usize> = d.get(78..78 + 8 * n)?.chunks_exact(8).map(|r| u32_at(r, 0)).collect();
        if n == 0 || at[0] < 78 + 8 * n || !at.is_sorted() {
            return None;
        }
        at.push(d.len());
        Some(Records { d, at })
    }

    fn len(&self) -> usize {
        self.at.len() - 1
    }

    fn get(&self, i: usize) -> &'a [u8] {
        match (self.at.get(i), self.at.get(i + 1)) {
            (Some(&a), Some(&b)) => self.d.get(a..b.min(self.d.len())).unwrap_or(&[]),
            _ => &[],
        }
    }
}

/// A document in a database of Palm OS, told by its type and creator.
pub fn open(d: &[u8], flow: &Flow) -> Option<Result<WebDocument>> {
    let kind = d.get(60..68)?;
    if !matches!(kind, b"TEXtREAd" | b"TEXtTlDc" | b"TEXtTlPt" | b"zTXTGPlm" | b"PNRdPPrs" | b"PDctPPrs" | b"DataPlkr" | b"BOOKMOBI" | b"TEXtMOBI") {
        return None;
    }
    let Some(r) = Records::open(d) else { return Some(Err(Error::Syntax("bad Palm database".into()))) };
    let name = codepage::decode(1252, &d[..d[..32].iter().position(|b| *b == 0).unwrap_or(32)]);
    let book = match kind {
        b"PNRdPPrs" | b"PDctPPrs" => ereader::read(&r),
        b"DataPlkr" => plucker::read(&r),
        b"BOOKMOBI" | b"TEXtMOBI" => mobi::read(&r),
        b"zTXTGPlm" => Ok(plain(&ztxt(&r), "zTXT")),
        _ => palmdoc(&r).map(|t| plain(&t, if kind == b"TEXtTlDc" { "TealDoc" } else { "PalmDOC" })),
    };
    Some(book.map(|mut b| {
        if b.title.is_empty() {
            b.title = name;
        }
        b.open(flow)
    }))
}

/// One record of PalmDOC's compression: bytes as they are, copies of what
/// came before, and a space with a letter in one byte.
fn unpack(d: &[u8], out: &mut Vec<u8>) {
    let start = out.len();
    let mut p = 0;
    while p < d.len() {
        let c = d[p];
        p += 1;
        match c {
            1..=8 => {
                let n = (c as usize).min(d.len() - p);
                out.extend_from_slice(&d[p..p + n]);
                p += n;
            }
            0x80..=0xBF => {
                let v = (c as usize) << 8 | d.get(p).copied().unwrap_or(0) as usize;
                p += 1;
                let (back, n) = (v >> 3 & 0x7FF, (v & 7) + 3);
                if back == 0 || back > out.len() - start {
                    continue;
                }
                for _ in 0..n {
                    out.push(out[out.len() - back]);
                }
            }
            0xC0.. => out.extend([b' ', c ^ 0x80]),
            _ => out.push(c),
        }
    }
}

fn palmdoc(r: &Records) -> Result<Vec<u8>> {
    let head = r.get(0);
    if u16_at(head, 12) != 0 {
        return Err(Error::Unsupported("encrypted Palm document".into()));
    }
    let mut out = Vec::new();
    for i in 1..=u16_at(head, 8).min(r.len() - 1) {
        match u16_at(head, 0) & 0xFF {
            1 => out.extend_from_slice(r.get(i)),
            2 => unpack(r.get(i), &mut out),
            _ => return Err(Error::Unsupported("compression of a Palm document".into())),
        }
    }
    Ok(out)
}

fn ztxt(r: &Records) -> Vec<u8> {
    let head = r.get(0);
    let d: Vec<u8> = (1..=u16_at(head, 2).min(r.len() - 1)).flat_map(|i| r.get(i)).copied().collect();
    let size = u32_at(head, 4).min(d.len().saturating_mul(40));
    crate::filter::inflate::zlib_decode(&d, size).0
}

const PLAIN: &str = "p { margin: 0 } .hr { border-top: 1px solid #000000; margin: 4px 0 }";

/// Text with a paragraph to a line; that of TealDoc has tags of its own.
fn plain(d: &[u8], kind: &'static str) -> Book {
    let text = if std::str::from_utf8(d).is_ok() { String::from_utf8_lossy(d).into_owned() } else { codepage::decode(1252, d) };
    let start: String = text.trim_start().chars().take(200).collect::<String>().to_ascii_lowercase();
    if start.starts_with("<html") || start.starts_with("<!doctype html") {
        return one(kind, &text, "");
    }
    let mut html = String::from("<body>");
    for l in text.trim_end_matches(['\0', '\n', '\r']).split('\n') {
        let l = l.trim_end_matches('\r');
        if kind == "TealDoc" && l.contains('<') {
            teal(l, &mut html);
            continue;
        }
        html.push_str("<p>");
        line(l, &mut html);
        html.push_str("</p>");
    }
    one(kind, &html, PLAIN)
}

/// A book of one file.
fn one(kind: &'static str, html: &str, css: &'static str) -> Book {
    let mut b = Book::new(kind, css);
    b.chapter("index.html", html);
    b
}

/// Text whose spaces are kept, as HTML.
fn line(l: &str, html: &mut String) {
    if l.is_empty() {
        html.push('\u{A0}');
    }
    let mut spaces = true;
    let mut run = String::new();
    for c in l.chars() {
        run.push(match c {
            ' ' if spaces => '\u{A0}',
            '\t' => '\u{2003}',
            c if c < ' ' => continue,
            c => c,
        });
        spaces = c == ' ';
    }
    escape(html, &run);
}

/// A line with tags like `<HEADER TEXT="Title" ALIGN=CENTER FONT=2>`.
fn teal(l: &str, html: &mut String) {
    let mut rest = l;
    let mut open = false;
    let mut start = |html: &mut String, how: &str| {
        if std::mem::replace(&mut open, how.is_empty()) {
            html.push_str("</p>");
        }
        if how.is_empty() { html.push_str("<p>") } else { html.push_str(how) }
    };
    while !rest.is_empty() {
        let Some((before, tag, after)) = rest.find('<').and_then(|a| {
            let b = a + rest[a..].find('>')?;
            Some((&rest[..a], &rest[a + 1..b], &rest[b + 1..]))
        }) else {
            start(html, "");
            line(rest, html);
            break;
        };
        if !before.trim().is_empty() {
            start(html, "");
            line(before, html);
        }
        let name = tag.split_whitespace().next().unwrap_or("").to_ascii_uppercase();
        let value = |key: &str| -> Option<&str> {
            let at = tag.to_ascii_uppercase().find(&format!("{key}="))? + key.len() + 1;
            let v = tag.get(at..)?;
            Some(match v.strip_prefix('"') {
                Some(v) => v.split('"').next()?,
                None => v.split_whitespace().next()?,
            })
        };
        match &name[..] {
            "HEADER" | "LINK" | "LABEL" | "BOOKMARK" => {
                if let Some(t) = value("TEXT").filter(|_| matches!(&name[..], "HEADER" | "LINK")) {
                    let align = value("ALIGN").unwrap_or("LEFT").to_ascii_lowercase();
                    let big = value("FONT").is_some_and(|f| matches!(f, "1" | "2" | "3" | "7"));
                    start(html, &format!("<p align=\"{}\">", if matches!(&align[..], "center" | "right") { &align[..] } else { "left" }));
                    html.push_str(if big { "<b>" } else { "<span>" });
                    escape(html, t);
                    html.push_str(if big { "</b></p>" } else { "</span></p>" });
                }
            }
            "HRULE" => start(html, "<div class=\"hr\"></div>"),
            _ => {
                start(html, "");
                line(&format!("<{tag}>"), html);
            }
        }
        rest = after;
    }
    if open {
        html.push_str("</p>");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A database with these records.
    pub fn database(kind: &[u8; 8], records: &[Vec<u8>]) -> Vec<u8> {
        let mut d = b"Book".to_vec();
        d.resize(60, 0);
        d.extend(kind);
        d.resize(76, 0);
        d.extend((records.len() as u16).to_be_bytes());
        let mut at = 78 + 8 * records.len() + 2;
        for r in records {
            d.extend((at as u32).to_be_bytes());
            d.extend([0; 4]);
            at += r.len();
        }
        d.extend([0; 2]);
        records.iter().for_each(|r| d.extend(r));
        d
    }

    pub fn pages(kind: &[u8; 8], records: &[Vec<u8>]) -> Vec<String> {
        use crate::formats::PagedDocument;
        let b = open(&database(kind, records), &Flow::default()).unwrap().unwrap();
        (0..b.page_count()).map(|i| b.page_text(i)).collect()
    }

    fn head(compression: u16, len: usize, records: u16) -> Vec<u8> {
        let mut h = compression.to_be_bytes().to_vec();
        h.extend([0; 2]);
        h.extend((len as u32).to_be_bytes());
        h.extend(records.to_be_bytes());
        h.extend([16, 0, 0, 0, 0, 0]);
        h
    }

    #[test]
    fn palm_texts() {
        // "abcabcabc the\n": a copy from 3 back of 6, then " t".
        let packed = b"abc\x80\x1B\xF4he\n\x04caf\xE9".to_vec();
        assert_eq!(pages(b"TEXtREAd", &[head(2, 18, 1), packed]), ["abcabcabc the\ncafé\n"]);
        let stored = b"one<HEADER TEXT=\"Title\" ALIGN=CENTER FONT=2>two".to_vec();
        assert_eq!(pages(b"TEXtTlDc", &[head(1, 47, 1), stored]), ["one\nTitle\ntwo\n"]);
        let text = crate::filter::flate_encode(b"zipped text", 6);
        let mut h = vec![1, 0x2C, 0, 1, 0, 0, 0, 11, 0x20, 0];
        h.resize(32, 0);
        assert_eq!(pages(b"zTXTGPlm", &[h, text]), ["zipped text\n"]);
    }
}
