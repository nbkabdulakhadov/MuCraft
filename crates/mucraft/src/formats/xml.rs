//! Small, tolerant XML parser producing an element tree.

use std::collections::HashMap;

#[derive(Debug, Clone)]
pub enum Node {
    Element(Element),
    Text(String),
}

#[derive(Debug, Clone, Default)]
pub struct Element {
    /// Qualified name as written (may include a prefix).
    pub name: String,
    pub attrs: Vec<(String, String)>,
    pub children: Vec<Node>,
}

fn local(n: &str) -> &str {
    n.rsplit(':').next().unwrap_or(n)
}

impl Element {
    /// Name without namespace prefix.
    pub fn tag(&self) -> &str {
        local(&self.name)
    }

    /// Attribute by local name.
    pub fn attr(&self, name: &str) -> Option<&str> {
        self.attrs.iter().find(|(k, _)| k == name || local(k) == name).map(|(_, v)| v.as_str())
    }

    pub fn elements(&self) -> impl Iterator<Item = &Element> {
        self.children.iter().filter_map(|n| match n {
            Node::Element(e) => Some(e),
            _ => None,
        })
    }

    pub fn child(&self, tag: &str) -> Option<&Element> {
        self.elements().find(|e| e.tag() == tag)
    }

    /// Depth-first search for the first element with this tag.
    pub fn find(&self, tag: &str) -> Option<&Element> {
        if self.tag() == tag {
            return Some(self);
        }
        self.elements().find_map(|e| e.find(tag))
    }

    /// All text below this element.
    pub fn text(&self) -> String {
        let mut s = String::new();
        for c in &self.children {
            match c {
                Node::Text(t) => s.push_str(t),
                Node::Element(e) => s.push_str(&e.text()),
            }
        }
        s
    }
}

fn entity(name: &str, extra: &HashMap<String, String>) -> Option<String> {
    Some(match name {
        "lt" => "<".into(),
        "gt" => ">".into(),
        "amp" => "&".into(),
        "quot" => "\"".into(),
        "apos" => "'".into(),
        "nbsp" => "\u{a0}".into(),
        "copy" => "©".into(),
        "mdash" => "—".into(),
        "ndash" => "–".into(),
        "hellip" => "…".into(),
        "laquo" => "«".into(),
        "raquo" => "»".into(),
        "rsquo" => "’".into(),
        "lsquo" => "‘".into(),
        "rdquo" => "”".into(),
        "ldquo" => "“".into(),
        n if n.starts_with("#x") || n.starts_with("#X") => char::from_u32(u32::from_str_radix(&n[2..], 16).ok()?)?.to_string(),
        n if n.starts_with('#') => char::from_u32(n[1..].parse().ok()?)?.to_string(),
        n => extra.get(n)?.clone(),
    })
}

pub fn unescape(s: &str) -> String {
    unescape_with(s, &HashMap::new())
}

fn unescape_with(s: &str, extra: &HashMap<String, String>) -> String {
    if !s.contains('&') {
        return s.to_string();
    }
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(i) = rest.find('&') {
        out.push_str(&rest[..i]);
        let r = &rest[i + 1..];
        match r.find(';').filter(|&j| j <= 12) {
            Some(j) => match entity(&r[..j], extra) {
                Some(e) => {
                    out.push_str(&e);
                    rest = &r[j + 1..];
                }
                None => {
                    out.push('&');
                    rest = r;
                }
            },
            None => {
                out.push('&');
                rest = r;
            }
        }
    }
    out.push_str(rest);
    out
}

/// Parses a document; returns the root element.
pub fn parse(src: &str) -> Option<Element> {
    let b = src.as_bytes();
    let mut i = 0;
    let mut stack: Vec<Element> = vec![Element { name: "#document".into(), ..Default::default() }];
    let ents = HashMap::new();
    while i < b.len() {
        if b[i] == b'<' {
            crate::util::stop::check();
            if src[i..].starts_with("<!--") {
                i = src[i..].find("-->").map(|j| i + j + 3).unwrap_or(b.len());
                continue;
            }
            if src[i..].starts_with("<![CDATA[") {
                let end = src[i..].find("]]>").map(|j| i + j).unwrap_or(b.len());
                stack.last_mut().unwrap().children.push(Node::Text(src[i + 9..end].to_string()));
                i = (end + 3).min(b.len());
                continue;
            }
            if src[i..].starts_with("<!") || src[i..].starts_with("<?") {
                // DOCTYPE (may contain [...] internal subset) or processing instruction.
                let mut depth = 0;
                let mut j = i;
                while j < b.len() {
                    match b[j] {
                        b'[' => depth += 1,
                        b']' => depth -= 1,
                        b'>' if depth <= 0 => break,
                        _ => {}
                    }
                    j += 1;
                }
                i = j + 1;
                continue;
            }
            if src[i..].starts_with("</") {
                let end = src[i..].find('>').map(|j| i + j).unwrap_or(b.len());
                let name = src[i + 2..end].trim();
                // Pop to the matching element (tolerating unclosed tags).
                if let Some(pos) = stack.iter().rposition(|e| e.name == name) {
                    if pos > 0 {
                        while stack.len() > pos {
                            let e = stack.pop().unwrap();
                            stack.last_mut().unwrap().children.push(Node::Element(e));
                        }
                    }
                }
                i = end + 1;
                continue;
            }
            // Start tag.
            let mut j = i + 1;
            while j < b.len() && !b[j].is_ascii_whitespace() && b[j] != b'>' && b[j] != b'/' {
                j += 1;
            }
            let name = src[i + 1..j].to_string();
            let mut attrs = Vec::new();
            let mut self_close = false;
            loop {
                while j < b.len() && b[j].is_ascii_whitespace() {
                    j += 1;
                }
                if j >= b.len() {
                    break;
                }
                if b[j] == b'>' {
                    j += 1;
                    break;
                }
                if b[j] == b'/' {
                    self_close = true;
                    j += 1;
                    continue;
                }
                let ks = j;
                while j < b.len() && b[j] != b'=' && !b[j].is_ascii_whitespace() && b[j] != b'>' && b[j] != b'/' {
                    j += 1;
                }
                let key = src[ks..j].to_string();
                while j < b.len() && b[j].is_ascii_whitespace() {
                    j += 1;
                }
                let mut val = String::new();
                if j < b.len() && b[j] == b'=' {
                    j += 1;
                    while j < b.len() && b[j].is_ascii_whitespace() {
                        j += 1;
                    }
                    if j < b.len() && (b[j] == b'"' || b[j] == b'\'') {
                        let q = b[j];
                        let vs = j + 1;
                        j += 1;
                        while j < b.len() && b[j] != q {
                            j += 1;
                        }
                        val = unescape_with(&src[vs..j.min(b.len())], &ents);
                        j += 1;
                    } else {
                        let vs = j;
                        while j < b.len() && !b[j].is_ascii_whitespace() && b[j] != b'>' {
                            j += 1;
                        }
                        val = unescape_with(&src[vs..j], &ents);
                    }
                }
                if !key.is_empty() {
                    attrs.push((key, val));
                }
                if stack.len() > 512 {
                    return None;
                }
            }
            let el = Element { name, attrs, children: Vec::new() };
            let void = matches!(el.tag(), "br" | "img" | "hr" | "meta" | "link" | "input" | "area" | "base" | "col" | "wbr");
            if self_close || void {
                stack.last_mut().unwrap().children.push(Node::Element(el));
            } else {
                stack.push(el);
            }
            i = j;
        } else {
            let end = src[i..].find('<').map(|j| i + j).unwrap_or(b.len());
            let t = unescape_with(&src[i..end], &ents);
            if !t.is_empty() {
                stack.last_mut().unwrap().children.push(Node::Text(t));
            }
            i = end;
        }
    }
    while stack.len() > 1 {
        let e = stack.pop().unwrap();
        stack.last_mut().unwrap().children.push(Node::Element(e));
    }
    let doc = stack.pop()?;
    doc.children.into_iter().find_map(|n| match n {
        Node::Element(e) => Some(e),
        _ => None,
    })
}

/// Decodes bytes as UTF-8 or UTF-16 (BOM).
pub fn decode_text(d: &[u8]) -> String {
    if d.len() >= 2 && (d[0] == 0xFF && d[1] == 0xFE || d[0] == 0xFE && d[1] == 0xFF) {
        let le = d[0] == 0xFF;
        let u: Vec<u16> = d[2..].chunks_exact(2).map(|c| if le { u16::from_le_bytes([c[0], c[1]]) } else { u16::from_be_bytes([c[0], c[1]]) }).collect();
        return String::from_utf16_lossy(&u);
    }
    let d = d.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(d);
    String::from_utf8_lossy(d).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_basic() {
        let e = parse("<?xml version='1.0'?><!-- c --><a x='1' y=\"&lt;2&gt;\"><b>hi &amp; bye</b><br/><c:d/><![CDATA[<raw>]]></a>").unwrap();
        assert_eq!(e.tag(), "a");
        assert_eq!(e.attr("y"), Some("<2>"));
        assert_eq!(e.child("b").unwrap().text(), "hi & bye");
        assert!(e.child("d").is_some());
        assert_eq!(e.text(), "hi & bye<raw>");
    }
}
