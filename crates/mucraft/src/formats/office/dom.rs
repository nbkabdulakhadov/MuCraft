//! A compact read-only XML tree for Office parts, which can be tens of
//! megabytes: nodes are small records pointing into the source text, so
//! parsing allocates four vectors in all.
//!
//! Names are looked at without their namespace prefix; the few attributes
//! that need one (`r:id` beside `id`) have [`El::rel`].

use std::borrow::Cow;

const NONE: u32 = u32::MAX;

#[derive(Clone, Copy)]
struct Node {
    /// The local name; for text, the text (entities not replaced).
    start: u32,
    len: u32,
    first: u32,
    next: u32,
    attrs: u32,
    nattrs: u16,
    text: bool,
}

#[derive(Clone, Copy)]
struct Attr {
    name: u32,
    /// Length of the whole name and of its prefix (with the colon).
    name_len: u16,
    prefix: u16,
    value: u32,
    value_len: u32,
}

pub struct Dom {
    src: String,
    nodes: Vec<Node>,
    attrs: Vec<Attr>,
}

/// An element of a [`Dom`].
#[derive(Clone, Copy)]
pub struct El<'a> {
    dom: &'a Dom,
    id: u32,
}

impl PartialEq for El<'_> {
    fn eq(&self, o: &Self) -> bool {
        self.id == o.id && std::ptr::eq(self.dom, o.dom)
    }
}

fn decode(d: Vec<u8>) -> String {
    let wide = |le: bool| {
        let u: Vec<u16> = d[2..].chunks_exact(2).map(|c| if le { u16::from_le_bytes([c[0], c[1]]) } else { u16::from_be_bytes([c[0], c[1]]) }).collect();
        String::from_utf16_lossy(&u)
    };
    match d.get(..2) {
        Some([0xFF, 0xFE]) => wide(true),
        Some([0xFE, 0xFF]) => wide(false),
        _ => String::from_utf8(d).unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned()),
    }
}

impl Dom {
    /// Parses a part. Damaged markup gives what was understood of it.
    pub fn parse(data: Vec<u8>) -> Dom {
        let mut src = decode(data);
        if src.len() >= NONE as usize {
            src = String::new();
        }
        let b = src.as_bytes();
        let mut nodes = Vec::with_capacity(b.len() / 24 + 16);
        let mut attrs: Vec<Attr> = Vec::with_capacity(b.len() / 40 + 16);
        // The document node, and the open elements with their last child.
        nodes.push(Node { start: 0, len: 0, first: NONE, next: NONE, attrs: 0, nattrs: 0, text: false });
        let mut open: Vec<(u32, u32)> = vec![(0, NONE)];
        fn add(nodes: &mut Vec<Node>, open: &mut [(u32, u32)], n: Node) -> u32 {
            let id = nodes.len() as u32;
            nodes.push(n);
            let (parent, last) = open.last_mut().unwrap();
            if *last == NONE {
                nodes[*parent as usize].first = id;
            } else {
                nodes[*last as usize].next = id;
            }
            *last = id;
            id
        }
        let find = |from: usize, c: u8| b[from.min(b.len())..].iter().position(|&x| x == c).map_or(b.len(), |i| from + i);
        let mut i = find(0, b'<');
        while i < b.len() {
            crate::util::stop::check();
            match b.get(i + 1) {
                Some(b'/') => {
                    if open.len() > 1 {
                        open.pop();
                    }
                    i = find(i, b'>') + 1;
                }
                Some(b'?') => i = find(i, b'>') + 1,
                Some(b'!') => {
                    if src[i..].starts_with("<!--") {
                        i = src[i..].find("-->").map_or(b.len(), |j| i + j + 3);
                    } else if src[i..].starts_with("<![CDATA[") {
                        let end = src[i..].find("]]>").map_or(b.len(), |j| i + j);
                        // Kept apart from text with entities by its position:
                        // what precedes it is the CDATA mark.
                        let s = (i + 9).min(end);
                        add(&mut nodes, &mut open, Node { start: s as u32, len: (end - s) as u32, first: NONE, next: NONE, attrs: 1, nattrs: 0, text: true });
                        i = (end + 3).min(b.len());
                    } else {
                        i = find(i, b'>') + 1;
                    }
                }
                Some(_) => {
                    let is_name = |c: u8| !matches!(c, b' ' | b'\t' | b'\r' | b'\n' | b'/' | b'>' | b'=');
                    let s = i + 1;
                    let mut p = s;
                    let mut local = s;
                    while p < b.len() && is_name(b[p]) {
                        if b[p] == b':' {
                            local = p + 1;
                        }
                        p += 1;
                    }
                    let name_end = p;
                    let first_attr = attrs.len();
                    let mut closed = false;
                    while p < b.len() {
                        match b[p] {
                            b'>' => {
                                p += 1;
                                break;
                            }
                            b'/' => {
                                closed = true;
                                p += 1;
                            }
                            b' ' | b'\t' | b'\r' | b'\n' | b'=' => p += 1,
                            _ => {
                                let a = p;
                                let mut prefix = 0;
                                while p < b.len() && is_name(b[p]) {
                                    if b[p] == b':' {
                                        prefix = p + 1 - a;
                                    }
                                    p += 1;
                                }
                                let name_len = p - a;
                                while p < b.len() && matches!(b[p], b' ' | b'=' | b'\t' | b'\r' | b'\n') {
                                    p += 1;
                                }
                                closed = false;
                                if let Some(&q @ (b'"' | b'\'')) = b.get(p) {
                                    let v = p + 1;
                                    let e = find(v, q);
                                    attrs.push(Attr { name: a as u32, name_len: name_len.min(65535) as u16, prefix: prefix.min(65535) as u16, value: v as u32, value_len: (e - v) as u32 });
                                    p = e + 1;
                                }
                            }
                        }
                    }
                    let n = Node {
                        start: local as u32,
                        len: (name_end - local) as u32,
                        first: NONE,
                        next: NONE,
                        attrs: first_attr as u32,
                        nattrs: (attrs.len() - first_attr).min(65535) as u16,
                        text: false,
                    };
                    let id = add(&mut nodes, &mut open, n);
                    if !closed {
                        open.push((id, NONE));
                    }
                    i = p;
                }
                None => break,
            }
            let s = i.min(b.len());
            i = find(s, b'<');
            if i > s {
                add(&mut nodes, &mut open, Node { start: s as u32, len: (i - s) as u32, first: NONE, next: NONE, attrs: 0, nattrs: 0, text: true });
            }
        }
        Dom { src, nodes, attrs }
    }

    /// The root element (an empty one when there is none).
    pub fn root(&self) -> El<'_> {
        let d = El { dom: self, id: 0 };
        d.elements().next().unwrap_or(d)
    }
}

pub struct Children<'a> {
    dom: &'a Dom,
    next: u32,
}

impl<'a> Iterator for Children<'a> {
    type Item = El<'a>;
    fn next(&mut self) -> Option<El<'a>> {
        while self.next != NONE {
            let id = self.next;
            let n = &self.dom.nodes[id as usize];
            self.next = n.next;
            if !n.text {
                return Some(El { dom: self.dom, id });
            }
        }
        None
    }
}

/// What an element holds: text or another element.
pub enum Child<'a> {
    Text(Cow<'a, str>),
    Element(El<'a>),
}

impl<'a> El<'a> {
    /// Text and elements in their order.
    pub fn nodes(&self) -> impl Iterator<Item = Child<'a>> {
        let dom = self.dom;
        let mut next = if self.node().text { NONE } else { self.node().first };
        std::iter::from_fn(move || {
            if next == NONE {
                return None;
            }
            let id = next;
            let n = &dom.nodes[id as usize];
            next = n.next;
            let t = &dom.src[n.start as usize..(n.start + n.len) as usize];
            Some(match (n.text, n.attrs) {
                (false, _) => Child::Element(El { dom, id }),
                (true, 1) => Child::Text(Cow::Borrowed(t)),
                (true, _) => Child::Text(unescape(t)),
            })
        })
    }

    fn node(&self) -> &'a Node {
        &self.dom.nodes[self.id as usize]
    }

    fn slice(&self, start: u32, len: u32) -> &'a str {
        &self.dom.src[start as usize..(start + len) as usize]
    }

    /// A number that tells the element from others of its tree.
    pub fn key(&self) -> u32 {
        self.id
    }

    /// Whether its attributes or its text have a word in them.
    pub fn mentions(&self, word: &str) -> bool {
        self.elements().any(|e| match e.name() {
            "instrText" => e.text().contains(word),
            "fldSimple" => e.attr("instr").is_some_and(|i| i.contains(word)),
            _ => e.mentions(word),
        })
    }

    /// The name, without its prefix.
    pub fn name(&self) -> &'a str {
        let n = self.node();
        self.slice(n.start, n.len)
    }

    fn attrs(&self) -> &'a [Attr] {
        let n = self.node();
        &self.dom.attrs[n.attrs as usize..n.attrs as usize + n.nattrs as usize]
    }

    /// The value as written, of the attribute with this local name (one
    /// without a prefix if there are several).
    pub fn attr(&self, name: &str) -> Option<&'a str> {
        let mut found = None;
        for a in self.attrs() {
            if self.slice(a.name + a.prefix as u32, (a.name_len - a.prefix) as u32) == name {
                if a.prefix == 0 {
                    return Some(self.slice(a.value, a.value_len));
                }
                found.get_or_insert(a);
            }
        }
        found.map(|a| self.slice(a.value, a.value_len))
    }

    /// A value that may hold any text.
    pub fn attr_text(&self, name: &str) -> Option<Cow<'a, str>> {
        self.attr(name).map(unescape)
    }

    /// A relationship id: the attribute with this local name and a prefix.
    pub fn rel(&self, name: &str) -> Option<&'a str> {
        self.attrs()
            .iter()
            .find(|a| a.prefix > 0 && self.slice(a.name + a.prefix as u32, (a.name_len - a.prefix) as u32) == name)
            .map(|a| self.slice(a.value, a.value_len))
    }

    /// The attributes with this local name: their prefixes and values.
    pub fn attrs_named<'n>(&self, name: &'n str) -> impl Iterator<Item = (&'a str, &'a str)> + 'n
    where
        'a: 'n,
    {
        let e = *self;
        self.attrs().iter().filter(move |a| e.slice(a.name + a.prefix as u32, (a.name_len - a.prefix) as u32) == name).map(move |a| (e.slice(a.name, a.prefix.saturating_sub(1) as u32), e.slice(a.value, a.value_len)))
    }

    /// All attributes: their local names and their values as written.
    pub fn all_attrs(&self) -> impl Iterator<Item = (&'a str, &'a str)> {
        let e = *self;
        self.attrs().iter().map(move |a| (e.slice(a.name + a.prefix as u32, (a.name_len - a.prefix) as u32), e.slice(a.value, a.value_len)))
    }

    pub fn num<T: std::str::FromStr>(&self, name: &str) -> Option<T> {
        self.attr(name)?.trim().parse().ok()
    }

    /// An on/off attribute.
    pub fn flag(&self, name: &str) -> Option<bool> {
        self.attr(name).map(is_on)
    }

    /// The child elements.
    pub fn elements(&self) -> Children<'a> {
        Children { dom: self.dom, next: if self.node().text { NONE } else { self.node().first } }
    }

    pub fn child(&self, name: &str) -> Option<El<'a>> {
        self.elements().find(|e| e.name() == name)
    }

    /// The descendant reached by child names.
    pub fn at(&self, path: &[&str]) -> Option<El<'a>> {
        path.iter().try_fold(*self, |e, n| e.child(n))
    }

    /// The first descendant with this name.
    pub fn find(&self, name: &str) -> Option<El<'a>> {
        self.elements().find_map(|e| if e.name() == name { Some(e) } else { e.find(name) })
    }

    /// `val` of a child element.
    pub fn val(&self, child: &str) -> Option<&'a str> {
        self.child(child)?.attr("val")
    }

    /// Appends the text below this element.
    pub fn push_text(&self, out: &mut String) {
        let mut c = self.node().first;
        while c != NONE {
            let n = &self.dom.nodes[c as usize];
            if n.text {
                let t = self.slice(n.start, n.len);
                if n.attrs == 1 { out.push_str(t) } else { out.push_str(&unescape(t)) }
            } else {
                El { dom: self.dom, id: c }.push_text(out);
            }
            c = n.next;
        }
    }

    pub fn text(&self) -> String {
        let mut s = String::new();
        self.push_text(&mut s);
        s
    }

    /// The children to read, for files with markup of several versions:
    /// the content of `AlternateContent` is that of its first understood
    /// choice, else of its fallback.
    pub fn content(&self) -> Vec<El<'a>> {
        let mut out = Vec::new();
        self.add_content(&mut out);
        out
    }

    fn add_content(&self, out: &mut Vec<El<'a>>) {
        for e in self.elements() {
            if e.name() != "AlternateContent" {
                out.push(e);
                continue;
            }
            let known = |r: &str| r.split_whitespace().all(|p| matches!(p, "wps" | "wpg" | "wpc" | "wp14" | "wp15" | "w14" | "w15" | "a14" | "p14" | "x14" | "x15" | "c14" | "v" | "a16" | "asvg" | "wp" | "c16r2"));
            let choice = e.elements().find(|c| c.name() == "Choice" && c.attr("Requires").is_none_or(known));
            if let Some(c) = choice.or_else(|| e.child("Fallback")) {
                c.add_content(out);
            }
        }
    }
}

/// Values of on/off properties.
pub fn is_on(v: &str) -> bool {
    !matches!(v, "0" | "false" | "off" | "none")
}

pub fn unescape(s: &str) -> Cow<'_, str> {
    if s.contains('&') { Cow::Owned(crate::formats::xml::unescape(s)) } else { Cow::Borrowed(s) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tree_names_attributes_and_text() {
        let d = Dom::parse(
            b"<?xml version='1.0'?><!-- c --><w:a xmlns:w='x' id='1' r:id=\"rId2\"><w:b w:val='a&amp;b'/><w:t xml:space='preserve'> x &lt; y </w:t><![CDATA[<&amp;]]><c>1<d>2</d>3</c></w:a>".to_vec(),
        );
        let r = d.root();
        assert_eq!((r.name(), r.attr("id"), r.rel("id")), ("a", Some("1"), Some("rId2")));
        assert_eq!(r.elements().map(|e| e.name()).collect::<Vec<_>>(), ["b", "t", "c"]);
        assert_eq!(r.child("b").unwrap().attr_text("val").unwrap(), "a&b");
        assert_eq!(r.child("t").unwrap().text(), " x < y ");
        assert_eq!(r.text(), " x < y <&amp;123");
        assert_eq!(r.find("d").unwrap().text(), "2");
    }

    #[test]
    fn alternate_content() {
        let d = Dom::parse(b"<r><mc:AlternateContent><mc:Choice Requires='zz'><a/></mc:Choice><mc:Choice Requires='wps'><b/></mc:Choice><mc:Fallback><c/></mc:Fallback></mc:AlternateContent><d/></r>".to_vec());
        assert_eq!(d.root().content().iter().map(|e| e.name()).collect::<Vec<_>>(), ["b", "d"]);
    }

    #[test]
    fn damaged_markup_does_not_panic() {
        let src = b"<a b='1' c><d/></e></a></a><f g=\"2\" <h>&#xZ; <![CDATA[ <!-- ".to_vec();
        for n in 0..=src.len() {
            let d = Dom::parse(src[..n].to_vec());
            let _ = (d.root().text(), d.root().content().len());
        }
        let mut wide = vec![0xFF, 0xFE];
        wide.extend("<a>й</a>".encode_utf16().flat_map(|u| u.to_le_bytes()));
        assert_eq!(Dom::parse(wide).root().text(), "й");
    }
}
