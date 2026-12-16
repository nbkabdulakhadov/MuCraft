//! A tolerant HTML parser (after the HTML Living Standard's tokenizer and
//! tree construction, simplified): character encodings, named and numeric
//! character references, void and raw-text elements, optional end tags
//! (paragraphs, list items, table parts, options, definition terms),
//! implicit `html`/`head`/`body`, and XHTML (`/>`, CDATA). XHTML files that
//! are well-formed XML are parsed as XML.

use super::xml::{self, Element};
use crate::util::codepage;

/// Windows-1252 bytes 0x80..0x9F.
const CP1252: [char; 32] = [
    '€', '\u{81}', '‚', 'ƒ', '„', '…', '†', '‡', 'ˆ', '‰', 'Š', '‹', 'Œ', '\u{8D}', 'Ž', '\u{8F}', '\u{90}', '‘', '’', '“', '”', '•', '–', '—', '˜', '™', 'š', '›', 'œ', '\u{9D}', 'ž', 'Ÿ',
];

/// Decodes a document: BOM, then the declared charset (XML declaration or
/// `<meta charset>`), else UTF-8 with Windows-1252 as the fallback.
pub fn decode(d: &[u8]) -> String {
    if d.starts_with(b"\xEF\xBB\xBF") || d.starts_with(b"\xFF\xFE") || d.starts_with(b"\xFE\xFF") {
        return xml::decode_text(d);
    }
    let head = String::from_utf8_lossy(&d[..d.len().min(2048)]).to_ascii_lowercase();
    let declared = head.find("charset=").or_else(|| head.find("encoding=")).map(|i| {
        let rest = &head[i..];
        let v = rest.split_once('=').map(|x| x.1).unwrap_or("");
        v.trim_start_matches(['"', '\'']).chars().take_while(|c| c.is_alphanumeric() || *c == '-' || *c == '_').collect::<String>()
    });
    let page = declared.as_deref().and_then(codepage::named).unwrap_or(65001);
    if page == 65001 {
        // Files do not always hold what they say.
        return match std::str::from_utf8(d) {
            Ok(s) => s.to_string(),
            Err(_) => codepage::decode(1252, d),
        };
    }
    codepage::decode(page, d)
}

/// Decodes character references in text.
pub fn unescape(s: &str) -> String {
    if !s.contains('&') {
        return s.to_string();
    }
    let mut out = String::with_capacity(s.len());
    let c: Vec<char> = s.chars().collect();
    let mut i = 0;
    while i < c.len() {
        if c[i] != '&' {
            out.push(c[i]);
            i += 1;
            continue;
        }
        if c.get(i + 1) == Some(&'#') {
            let hex = matches!(c.get(i + 2), Some('x' | 'X'));
            let start = i + if hex { 3 } else { 2 };
            let mut j = start;
            while j < c.len() && (if hex { c[j].is_ascii_hexdigit() } else { c[j].is_ascii_digit() }) {
                j += 1;
            }
            if j > start {
                let digits: String = c[start..j].iter().collect();
                let v = u32::from_str_radix(&digits, if hex { 16 } else { 10 }).unwrap_or(0xFFFD);
                // Windows-1252 numeric references.
                let ch = if (0x80..0xA0).contains(&v) { CP1252[(v - 0x80) as usize] } else { char::from_u32(v).filter(|_| v != 0).unwrap_or('\u{FFFD}') };
                out.push(ch);
                i = if c.get(j) == Some(&';') { j + 1 } else { j };
                continue;
            }
        } else {
            let mut j = i + 1;
            while j < c.len() && c[j].is_ascii_alphanumeric() && j - i <= 32 {
                j += 1;
            }
            let name: String = c[i + 1..j].iter().collect();
            let end = c.get(j) == Some(&';');
            // The longest known prefix (references may lack `;`).
            let mut k = name.len();
            while k > 0 {
                let whole = k == name.len() && end;
                if let Some((v, _)) = entity(&name[..k]).filter(|e| e.1 || whole) {
                    out.push_str(v);
                    i += 1 + k + whole as usize;
                    break;
                }
                k -= 1;
            }
            if k > 0 {
                continue;
            }
        }
        out.push('&');
        i += 1;
    }
    out
}

/// Parses an HTML or XHTML document into an element tree rooted at `html`.
pub fn parse_document(d: &[u8]) -> Option<Element> {
    let text = decode(d);
    let head = text[..(0..=text.len().min(1024)).rev().find(|i| text.is_char_boundary(*i)).unwrap_or(0)].to_ascii_lowercase();
    let xmlish = head.trim_start().starts_with("<?xml") || head.contains("xmlns=\"http://www.w3.org/1999/xhtml\"") || head.contains("<fictionbook");
    if xmlish {
        if let Some(e) = xml::parse(&text) {
            return Some(e);
        }
    }
    Some(parse_html(&text))
}

/// The HTML tree of a string (always succeeds).
pub fn parse_html(src: &str) -> Element {
    super::htmltree::parse(src)
}

/// The characters that a name stands for, and whether it may be written
/// without a `;`.
pub fn entity(name: &str) -> Option<(&'static str, bool)> {
    static T: std::sync::OnceLock<Vec<(&'static str, &'static str)>> = std::sync::OnceLock::new();
    let t = T.get_or_init(|| {
        let mut w = super::entities::NAMES.split(' ');
        std::iter::from_fn(|| Some((w.next()?, w.next()?))).collect()
    });
    let v = t[t.binary_search_by(|e| e.0.cmp(name)).ok()?].1;
    Some((&v[1..], v.starts_with('!')))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tolerant_html() {
        let h = parse_html("<!DOCTYPE html><title>T &amp; U</title><p>One<p>Two &mdash; &copy 2026<ul><li>a<li>b</ul><table><tr><td>1<td>2<tr><td>3</table><br><img src=x.png alt=pic><script>if (a < b) {}</script><p>&#x41;&#66;&nbsp;");
        let head = h.child("head").unwrap();
        assert_eq!(head.child("title").unwrap().text(), "T & U");
        let body = h.child("body").unwrap();
        let tags: Vec<&str> = body.elements().map(|e| e.tag()).collect();
        assert_eq!(tags, vec!["p", "p", "ul", "table", "br", "img", "script", "p"]);
        let ps: Vec<String> = body.elements().filter(|e| e.tag() == "p").map(|e| e.text()).collect();
        assert_eq!(ps, vec!["One", "Two — © 2026", "AB\u{A0}"]);
        assert_eq!(body.child("ul").unwrap().elements().count(), 2);
        let rows: Vec<usize> = body.find("tbody").unwrap().elements().map(|r| r.elements().count()).collect();
        assert_eq!(rows, vec![2, 1]);
        assert_eq!(body.child("img").unwrap().attr("alt"), Some("pic"));
        assert_eq!(body.child("script").unwrap().text(), "if (a < b) {}");
    }

    #[test]
    fn encodings() {
        assert_eq!(decode(b"<meta charset=\"windows-1252\">\x93hi\x94"), "<meta charset=\"windows-1252\">\u{201C}hi\u{201D}");
        assert_eq!(decode("<p>ä</p>".as_bytes()), "<p>ä</p>");
        assert_eq!(decode(b"<p>\xe4</p>"), "<p>ä</p>");
        assert_eq!(unescape("&lt;a&gt; &amp &#128; &unknown;"), "<a> & € &unknown;");
    }
}
