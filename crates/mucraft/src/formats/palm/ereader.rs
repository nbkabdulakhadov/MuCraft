//! Books of eReader (Peanut Press), whose text is marked up with codes like
//! `\i` for italics.

use super::{u16_at, unpack, Records};
use crate::error::{Error, Result};
use crate::formats::epub::Book;
use crate::formats::office::word::escape;
use crate::util::codepage;

const CSS: &str = "p { margin: 0 } .page { page-break-before: always } .c { text-align: center } .r { text-align: right } .t { margin-left: 2em } \
    .l { font-size: 1.3em } .s { font-size: 0.85em } .o { text-decoration: line-through } .k { font-variant: small-caps } h1, h2, h3, h4, h5 { text-align: center }";

pub fn read(r: &Records) -> Result<Book> {
    let head = r.get(0);
    let packed = u16_at(head, 0);
    if !matches!(packed, 2 | 10) {
        return Err(Error::Unsupported("encrypted eReader book".into()));
    }
    // Text, then what else there is; the longer header tells of it.
    let full = head.len() >= 132;
    let texts = if full { u16_at(head, 12).saturating_sub(1) } else { u16_at(head, 8) };
    let mut text = Vec::new();
    for i in 1..=texts.min(r.len() - 1) {
        if packed == 10 {
            text.extend(crate::filter::inflate::zlib_decode(r.get(i), 1 << 13).0);
        } else {
            unpack(r.get(i), &mut text);
        }
    }
    let mut b = Book::new("eReader", CSS);
    let mut notes = [String::new(), String::new()];
    if full {
        for i in u16_at(head, 40)..u16_at(head, 40) + u16_at(head, 20) {
            let p = r.get(i);
            if p.starts_with(b"PNG ") && p.len() > 62 {
                let name = &p[4..36];
                let name = String::from_utf8_lossy(&name[..name.iter().position(|b| *b == 0).unwrap_or(32)]).into_owned();
                b.files.insert(name, p[62..].to_vec());
            }
        }
        if u16_at(head, 24) == 1 {
            let mut v = r.get(u16_at(head, 44)).split(|b| *b == 0).map(|s| codepage::decode(1252, s));
            (b.title, b.author) = (v.next().unwrap_or_default(), v.next().unwrap_or_default());
        }
        // Notes: a record with their names, then one for each.
        for (k, (count, at)) in [(28, 48), (30, 50)].into_iter().enumerate() {
            let (n, at) = (u16_at(head, count), u16_at(head, at));
            if n == 0 || at == 0 {
                continue;
            }
            let names = r.get(at);
            let mut p = 0;
            for i in 1..=n.min(r.len()) {
                // Each has two bytes before its length.
                let len = names.get(p + 2).copied().unwrap_or(0) as usize;
                let Some(name) = names.get(p + 3..p + 3 + len) else { break };
                p += 4 + len;
                let note = r.get(at + i);
                let note = if packed == 10 { crate::filter::inflate::zlib_decode(note, 1 << 12).0 } else { note.to_vec() };
                notes[k].push_str(&format!("<div id=\"{}\">", id(&codepage::decode(1252, name))));
                notes[k].push_str(&to_html(&codepage::decode(1252, &note)));
                notes[k].push_str("</div>");
            }
        }
    }
    let mut html = String::from("<body>");
    html.push_str(&to_html(&codepage::decode(1252, &text)));
    for n in notes.iter().filter(|n| !n.is_empty()) {
        html.push_str("<div class=\"page\">");
        html.push_str(n);
        html.push_str("</div>");
    }
    b.chapter("index.html", &html);
    Ok(b)
}

fn id(n: &str) -> String {
    let mut s = String::new();
    escape(&mut s, n.trim_start_matches('#'));
    s
}

/// What is open around the text: the code, and the HTML that starts and
/// ends it.
type Span = (char, String, &'static str);

struct Writer {
    html: String,
    /// The line so far, and how it is set.
    line: String,
    class: &'static str,
    page: bool,
    spans: Vec<Span>,
    hidden: bool,
}

impl Writer {
    /// Opens what a code starts, or closes it.
    fn switch(&mut self, code: char, start: String, end: &'static str) {
        match self.spans.iter().rposition(|s| s.0 == code) {
            Some(i) => {
                self.spans[i..].iter().rev().for_each(|s| self.line.push_str(s.2));
                self.spans.remove(i);
                self.spans[i..].iter().for_each(|s| self.line.push_str(&s.1));
            }
            None => {
                self.line.push_str(&start);
                self.spans.push((code, start, end));
            }
        }
    }

    fn end_line(&mut self) {
        self.spans.iter().rev().for_each(|s| self.line.push_str(s.2));
        let l = std::mem::take(&mut self.line);
        let empty = !l.contains("<img") && !l.contains("<hr") && strip(&l).trim().is_empty();
        self.html.push_str(&format!("<p class=\"{}{}\">", self.class, if std::mem::take(&mut self.page) { " page" } else { "" }));
        self.html.push_str(&l);
        self.html.push_str(if empty { "\u{A0}</p>" } else { "</p>" });
        self.spans.iter().for_each(|s| self.line.push_str(&s.1));
    }
}

/// The text of HTML, without its tags.
fn strip(h: &str) -> String {
    let mut tag = false;
    h.chars()
        .filter(|c| {
            let was = tag;
            tag = if *c == '<' { true } else { tag && *c != '>' };
            !was && !tag
        })
        .collect()
}

fn to_html(text: &str) -> String {
    let mut w = Writer { html: String::new(), line: String::new(), class: "", page: false, spans: Vec::new(), hidden: false };
    let text = text.replace("\r\n", "\n").replace('\r', "\n");
    let mut c = text.trim_end_matches(['\0', '\n']).chars().peekable();
    while let Some(ch) = c.next() {
        if ch == '\n' {
            w.end_line();
            continue;
        }
        if ch != '\\' {
            if !w.hidden && (ch >= ' ' || ch == '\t') {
                escape(&mut w.line, ch.encode_utf8(&mut [0; 4]));
            }
            continue;
        }
        let Some(code) = c.next() else { break };
        let mut digits = |n: usize, base: u32| -> Option<char> {
            let mut v = 0;
            for _ in 0..n {
                v = v * base + c.next()?.to_digit(base)?;
            }
            if base == 10 { Some(codepage::char_of(1252, v as u8)) } else { char::from_u32(v) }
        };
        match code {
            'a' => w.line.extend(digits(3, 10).filter(|c| *c >= ' ')),
            'U' => w.line.extend(digits(4, 16).filter(|c| *c >= ' ')),
            '\\' => w.line.push('\\'),
            '-' => w.line.push('\u{AD}'),
            'v' => w.hidden = !w.hidden,
            'p' => {
                if !strip(&w.line).trim().is_empty() {
                    w.end_line();
                }
                w.page = true;
            }
            'c' | 'r' | 't' => {
                // They hold from here to the same code.
                let class = match code {
                    'c' => "c",
                    'r' => "r",
                    _ => "t",
                };
                if w.class == class {
                    // The rest of the line is still of it.
                    if c.peek().is_none_or(|n| *n == '\n') {
                        c.next();
                    }
                    w.end_line();
                    w.class = "";
                } else {
                    if !strip(&w.line).trim().is_empty() {
                        w.end_line();
                    }
                    w.class = class;
                }
            }
            'i' => w.switch('i', "<i>".into(), "</i>"),
            'u' => w.switch('u', "<u>".into(), "</u>"),
            'b' | 'B' => w.switch('b', "<b>".into(), "</b>"),
            'o' => w.switch('o', "<span class=\"o\">".into(), "</span>"),
            'k' => w.switch('k', "<span class=\"k\">".into(), "</span>"),
            'l' => w.switch('l', "<span class=\"l\">".into(), "</span>"),
            's' => w.switch('s', "<span class=\"s\">".into(), "</span>"),
            'n' => {
                for k in ['l', 's', 'b'] {
                    if w.spans.iter().any(|s| s.0 == k) {
                        w.switch(k, String::new(), "");
                    }
                }
            }
            'x' => {
                w.page = w.page || w.spans.iter().all(|s| s.0 != 'x');
                w.switch('x', "<b class=\"l\">".into(), "</b>");
            }
            'X' => {
                c.next();
                w.switch('x', "<b class=\"l\">".into(), "</b>");
            }
            'S' => match c.next() {
                Some('p') => w.switch('p', "<sup>".into(), "</sup>"),
                Some('b') => w.switch('q', "<sub>".into(), "</sub>"),
                Some('d') => link(&mut w, &mut c, 'd'),
                _ => {}
            },
            'F' => {
                c.next();
                link(&mut w, &mut c, 'f');
            }
            'q' => link(&mut w, &mut c, 'l'),
            'Q' => {
                let v = value(&mut c).unwrap_or_default();
                w.line.push_str(&format!("<a id=\"{}\"></a>", id(&v)));
            }
            'm' => {
                let mut name = String::new();
                escape(&mut name, &value(&mut c).unwrap_or_default());
                w.line.push_str(&format!("<img src=\"{name}\"/>"));
            }
            'w' => {
                let v: f32 = value(&mut c).and_then(|v| v.trim_end_matches('%').parse().ok()).unwrap_or(100.0);
                w.end_line();
                w.html.push_str(&format!("<hr style=\"width: {}%\"/>", v.clamp(1.0, 100.0)));
            }
            'T' => {
                value(&mut c);
                w.line.push('\u{2003}');
            }
            'C' => {
                c.next();
                value(&mut c);
            }
            'I' => {}
            _ => {}
        }
    }
    w.end_line();
    w.html
}

type Chars<'a> = std::iter::Peekable<std::str::Chars<'a>>;

/// The value of a code, as in `="value"`.
fn value(c: &mut Chars<'_>) -> Option<String> {
    c.next_if_eq(&'=')?;
    c.next_if_eq(&'"')?;
    Some(c.by_ref().take_while(|c| *c != '"').collect())
}

fn link(w: &mut Writer, c: &mut Chars<'_>, code: char) {
    let to = value(c).map(|v| {
        let t = id(&v);
        if v.contains("://") { format!("<a href=\"{t}\">") } else { format!("<a href=\"#{t}\">") }
    });
    if to.is_some() != w.spans.iter().any(|s| s.0 == code) {
        w.switch(code, to.unwrap_or_default(), "</a>");
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::pages;

    #[test]
    fn peanut_book() {
        let mut h = vec![0u8; 132];
        (h[1], h[13], h[21], h[41]) = (10, 2, 1, 2);
        let text = b"\\vTITLE=\"T\"\\v\\x1. One\\x\r\\cmiddle\\c\rA \\ibook\\i with caf\\a233 \\U2014\\p\\m=\"a.png\"next";
        let mut image = b"PNG a.png".to_vec();
        image.resize(62, 0);
        image.extend(b"not a picture");
        let p = pages(b"PNRdPPrs", &[h, crate::filter::flate_encode(text, 6), image]);
        assert_eq!(p, ["1. One\nmiddle\nA book with café —\n", "next\n"]);
    }
}
