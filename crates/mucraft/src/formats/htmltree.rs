//! The parsing algorithm of the HTML standard: every text has a tree, the
//! same one that browsers make of it, however its tags are nested.

use super::html::{entity, unescape};
use super::xml::{Element, Node};

/// A token of the text.
enum Token {
    Start { name: String, attrs: Vec<(String, String)>, closed: bool },
    End(String),
    Text(String),
    Comment(String),
}

struct Tokens<'a> {
    s: &'a str,
    p: usize,
    /// Text up to the end tag of this element is not markup.
    raw: Option<(String, bool)>,
    plain: bool,
    /// Whether comments are part of the tree.
    keep: bool,
}

fn find(s: &str, from: usize, what: &str) -> Option<usize> {
    s.get(from..)?.find(what).map(|i| i + from)
}

/// The same, whatever the case of letters.
fn find_tag(s: &str, from: usize, name: &str) -> Option<usize> {
    let mut p = from;
    while let Some(i) = find(s, p, "</") {
        let after = i + 2 + name.len();
        if s.get(i + 2..after).is_some_and(|n| n.eq_ignore_ascii_case(name)) && s.as_bytes().get(after).is_none_or(|b| b.is_ascii_whitespace() || matches!(b, b'>' | b'/')) {
            return Some(i);
        }
        p = i + 2;
    }
    None
}

impl Tokens<'_> {
    fn text(t: &str) -> Token {
        // Line ends are all the same.
        let t = if t.contains('\r') { t.replace("\r\n", "\n").replace('\r', "\n") } else { t.to_string() };
        Token::Text(if t.contains('&') { unescape(&t) } else { t })
    }

    fn next(&mut self, foreign: bool) -> Option<Token> {
        let b = self.s.as_bytes();
        loop {
            if self.p >= b.len() {
                return None;
            }
            let start = self.p;
            if self.plain {
                self.p = b.len();
                return Some(Token::Text(self.s[start..].into()));
            }
            if let Some((name, plain)) = self.raw.take() {
                let mut end = find_tag(self.s, start, &name).unwrap_or(b.len());
                if name == "script" {
                    // Scripts may have a comment with tags of their own.
                    if let Some(c) = self.s[start..end].find("<!--") {
                        let t = &self.s[start + c..end];
                        if t.contains("<script") && !t.contains("-->") {
                            end = find_tag(self.s, end + 2, &name).unwrap_or(b.len());
                        }
                    }
                }
                self.p = end;
                if end > start {
                    let t = &self.s[start..end];
                    return Some(if plain { Token::Text(t.replace("\r\n", "\n")) } else { Self::text(t) });
                }
                continue;
            }
            if b[start] != b'<' {
                let end = find(self.s, start, "<").unwrap_or(b.len());
                self.p = end;
                return Some(Self::text(&self.s[start..end]));
            }
            let rest = &self.s[start..];
            if let Some(r) = rest.strip_prefix("<!--") {
                let end = if r.starts_with('>') {
                    1
                } else if r.starts_with("->") {
                    2
                } else {
                    // The other end is looked for only up to the usual one:
                    // most documents have none, and many comments.
                    let usual = r.find("-->");
                    r[..usual.unwrap_or(r.len())].find("--!>").map(|i| i + 4).or(usual.map(|i| i + 3)).unwrap_or(r.len())
                };
                self.p = start + 4 + end;
                if self.keep {
                    let t = r[..end].trim_end_matches('>').trim_end_matches('!');
                    return Some(Token::Comment(t.strip_suffix("--").unwrap_or(t).into()));
                }
                continue;
            }
            if foreign && rest.starts_with("<![CDATA[") {
                let end = find(self.s, start, "]]>").unwrap_or(b.len());
                self.p = (end + 3).min(b.len());
                return Some(Token::Text(self.s[start + 9..end.max(start + 9)].into()));
            }
            let close = b.get(start + 1) == Some(&b'/');
            let at = start + 1 + close as usize;
            match b.get(at) {
                Some(c) if c.is_ascii_alphabetic() => {}
                // What is no tag: a comment of some kind, or a sign.
                Some(b'!' | b'?') if !close => {
                    let end = find(self.s, start, ">").unwrap_or(b.len());
                    self.p = (end + 1).min(b.len());
                    let t = &self.s[at..end.max(at)];
                    if self.keep && !t.get(..8).is_some_and(|t| t.eq_ignore_ascii_case("!doctype")) {
                        return Some(Token::Comment(t.strip_prefix('!').unwrap_or(t).into()));
                    }
                    continue;
                }
                Some(c) if close => {
                    self.p = if *c == b'>' { at + 1 } else { find(self.s, start, ">").map_or(b.len(), |i| i + 1) };
                    continue;
                }
                _ => {
                    let end = find(self.s, start + 1, "<").unwrap_or(b.len());
                    self.p = end;
                    return Some(Self::text(&self.s[start..end]));
                }
            }
            let mut p = at;
            while p < b.len() && !b[p].is_ascii_whitespace() && !matches!(b[p], b'>' | b'/') {
                p += 1;
            }
            let name = self.s[at..p].to_ascii_lowercase();
            let mut attrs: Vec<(String, String)> = Vec::new();
            let mut closed = false;
            loop {
                while p < b.len() && b[p].is_ascii_whitespace() {
                    p += 1;
                }
                match b.get(p) {
                    None => break,
                    Some(b'>') => {
                        p += 1;
                        break;
                    }
                    Some(b'/') => {
                        closed = b.get(p + 1) == Some(&b'>');
                        p += 1;
                        continue;
                    }
                    _ => {}
                }
                let from = p;
                p += 1;
                while p < b.len() && !b[p].is_ascii_whitespace() && !matches!(b[p], b'=' | b'>' | b'/') {
                    p += 1;
                }
                let key = self.s[from..p].to_ascii_lowercase();
                while p < b.len() && b[p].is_ascii_whitespace() {
                    p += 1;
                }
                let mut value = "";
                if b.get(p) == Some(&b'=') {
                    p += 1;
                    while p < b.len() && b[p].is_ascii_whitespace() {
                        p += 1;
                    }
                    match b.get(p) {
                        Some(&q @ (b'"' | b'\'')) => {
                            let end = find(self.s, p + 1, if q == b'"' { "\"" } else { "'" }).unwrap_or(b.len());
                            value = &self.s[p + 1..end];
                            p = (end + 1).min(b.len());
                        }
                        Some(b'>') | None => {}
                        _ => {
                            let from = p;
                            while p < b.len() && !b[p].is_ascii_whitespace() && b[p] != b'>' {
                                p += 1;
                            }
                            value = &self.s[from..p];
                        }
                    }
                }
                if !attrs.iter().any(|a| a.0 == key) {
                    let v = if value.contains('&') { attribute(value) } else { value.to_string() };
                    attrs.push((key, v));
                }
            }
            self.p = p;
            if p >= b.len() && b.last() != Some(&b'>') {
                // A tag without an end is none.
                return None;
            }
            return Some(if close { Token::End(name) } else { Token::Start { name, attrs, closed } });
        }
    }
}

/// The value of an attribute: `&copy=1` in an address is no character.
fn attribute(v: &str) -> String {
    let mut out = String::with_capacity(v.len());
    let mut rest = v;
    while let Some(i) = rest.find('&') {
        out.push_str(&rest[..i]);
        rest = &rest[i..];
        let n = rest[1..].find(|c: char| !c.is_ascii_alphanumeric()).map_or(rest.len(), |n| n + 1);
        let next = rest[n..].chars().next();
        if n > 1 && next != Some(';') && (next == Some('=') || entity(&rest[1..n]).is_none()) {
            out.push_str(&rest[..n]);
            rest = &rest[n..];
            continue;
        }
        let end = if rest.starts_with("&#") { rest[2..].find(|c: char| !c.is_ascii_alphanumeric()).map_or(rest.len(), |n| n + 2) } else { n };
        let end = if rest[end..].starts_with(';') { end + 1 } else { end };
        if end <= 1 {
            out.push('&');
            rest = &rest[1..];
            continue;
        }
        out.push_str(&unescape(&rest[..end]));
        rest = &rest[end..];
    }
    out.push_str(rest);
    out
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Mode {
    BeforeHead,
    InHead,
    AfterHead,
    Body,
    Table,
    Caption,
    Columns,
    Rows,
    Row,
    Cell,
    Frames,
    /// In a template: what comes first says as what the rest is read.
    Template,
}

pub enum Item {
    Element { name: String, attrs: Vec<(String, String)>, foreign: bool },
    Text(String),
    Comment(String),
}

/// A part of the tree: an element, a text or a comment.
pub struct Slot {
    pub item: Item,
    parent: usize,
    pub kids: Vec<usize>,
    /// It is in [`Tree::under`].
    under: bool,
}

const NONE: usize = usize::MAX;

/// Elements that are nested deeper than this are beside each other, as in
/// browsers.
pub const DEEP: usize = 512;

/// After so many elements that were opened again only the last ones are:
/// a page with thousands of `<font>` without an end would have millions.
const AGAIN: usize = 100_000;

const SPECIAL: &[&str] = &[
    "address", "applet", "area", "article", "aside", "base", "basefont", "bgsound", "blockquote", "body", "br", "button", "caption", "center", "col", "colgroup", "dd", "details", "dir", "div", "dl", "dt", "embed", "fieldset",
    "figcaption", "figure", "footer", "form", "frame", "frameset", "h1", "h2", "h3", "h4", "h5", "h6", "head", "header", "hgroup", "hr", "html", "iframe", "img", "input", "keygen", "li", "link", "listing", "main", "marquee",
    "menu", "meta", "nav", "noembed", "noframes", "noscript", "object", "ol", "p", "param", "plaintext", "pre", "script", "search", "section", "select", "source", "style", "summary", "table", "tbody", "td", "template",
    "textarea", "tfoot", "th", "thead", "title", "tr", "track", "ul", "wbr", "xmp",
];
const FORMAT: &[&str] = &["a", "b", "big", "code", "em", "font", "i", "nobr", "s", "small", "strike", "strong", "tt", "u"];
const SCOPE: &[&str] = &["applet", "caption", "html", "table", "td", "th", "marquee", "object", "template"];
const VOID: &[&str] = &["area", "base", "basefont", "bgsound", "br", "col", "embed", "frame", "hr", "img", "input", "keygen", "link", "meta", "param", "source", "track", "wbr"];
/// Tags of HTML that end a drawing or formula they are in.
const BREAKOUT: &[&str] = &[
    "b", "big", "blockquote", "body", "br", "center", "code", "dd", "div", "dl", "dt", "em", "embed", "h1", "h2", "h3", "h4", "h5", "h6", "head", "hr", "i", "img", "li", "listing", "menu", "meta", "nobr", "ol", "p", "pre",
    "ruby", "s", "small", "span", "strong", "strike", "sub", "sup", "table", "tt", "u", "ul", "var",
];

struct Tree<'a> {
    t: Tokens<'a>,
    n: Vec<Slot>,
    /// The open elements, `DEEP` of them at most.
    open: Vec<usize>,
    /// Open elements that have no place there: they come before the last.
    under: Vec<usize>,
    /// Elements like `<b>` that go on after others have ended; `NONE` is a
    /// mark that those before are not looked at.
    active: Vec<usize>,
    mode: Mode,
    body: usize,
    head: usize,
    form: bool,
    /// Text goes before the table that it is in.
    foster: bool,
    newline: bool,
    /// So many elements were opened again.
    again: usize,
    /// How it goes on after each of the templates that are open.
    outer: Vec<Mode>,
}

/// The tree of a text, with `html` at its root.
pub fn parse(s: &str) -> Element {
    let mut t = Tree::new(s, false);
    t.run();
    t.build(0)
}

/// The same as a list of its parts, the first being `html`, with comments.
pub fn parts(s: &str) -> Vec<Slot> {
    let mut t = Tree::new(s, true);
    t.run();
    t.n
}

/// What a text makes within an element of this name: the parts, and which
/// of them has them all.
pub fn within(s: &str, name: &str, foreign: bool) -> (Vec<Slot>, usize) {
    let mut t = Tree::new(s, true);
    (t.head, t.body) = (0, 0);
    t.mode = Mode::Body;
    let i = t.push_in(name, Vec::new(), foreign);
    match name {
        "template" => t.mode = Mode::Template,
        "title" | "textarea" => t.t.raw = Some((name.into(), false)),
        "style" | "xmp" | "iframe" | "noembed" | "noframes" | "script" | "noscript" => t.t.raw = Some((name.into(), true)),
        "head" => t.mode = Mode::Body,
        _ if !foreign => t.reset(),
        _ => {}
    }
    while let Some(tok) = t.t.next(t.current_foreign()) {
        t.token(tok);
        if t.open.len() < 2 {
            t.open.push(i);
        }
    }
    (t.n, i)
}

fn start(s: &str, keep: bool) -> Tree<'_> {
    let root = Slot { item: Item::Element { name: "html".into(), attrs: Vec::new(), foreign: false }, parent: NONE, kids: Vec::new(), under: false };
    Tree {
        t: Tokens { s, p: 0, raw: None, plain: false, keep },
        n: vec![root],
        open: vec![0],
        under: Vec::new(),
        active: Vec::new(),
        mode: Mode::BeforeHead,
        body: NONE,
        head: NONE,
        form: false,
        foster: false,
        newline: false,
        again: 0,
        outer: Vec::new(),
    }
}

impl<'a> Tree<'a> {
    fn new(s: &'a str, keep: bool) -> Tree<'a> {
        start(s, keep)
    }

    fn run(&mut self) {
        loop {
            let foreign = self.current_foreign();
            let Some(tok) = self.t.next(foreign) else { break };
            crate::util::stop::check();
            self.token(tok);
        }
        if self.head == NONE {
            self.head = self.push("head", Vec::new());
            self.open.pop();
        }
        if self.body == NONE {
            self.start_body(Vec::new());
        }
    }

    /// Takes the tree apart into elements, without going deep.
    fn build(mut self, root: usize) -> Element {
        fn one(n: &mut [Slot], i: usize, depth: usize) -> Node {
            let kids = std::mem::take(&mut n[i].kids);
            match std::mem::replace(&mut n[i].item, Item::Text(String::new())) {
                Item::Text(t) | Item::Comment(t) => Node::Text(t),
                Item::Element { name, attrs, .. } => {
                    let children = if depth <= DEEP { kids.into_iter().map(|k| one(n, k, depth + 1)).collect() } else { Vec::new() };
                    Node::Element(Element { name, attrs, children })
                }
            }
        }
        match one(&mut self.n, root, 0) {
            Node::Element(e) => e,
            Node::Text(_) => Element::default(),
        }
    }

    fn name(&self, i: usize) -> &str {
        match &self.n[i].item {
            Item::Element { name, .. } => name,
            _ => "",
        }
    }

    fn is_open(&self, i: usize) -> bool {
        self.n[i].under || self.open.contains(&i)
    }

    fn current(&self) -> usize {
        *self.open.last().unwrap_or(&0)
    }

    fn current_foreign(&self) -> bool {
        matches!(&self.n[self.current()].item, Item::Element { foreign: true, .. })
    }

    fn is(&self, names: &[&str]) -> bool {
        names.contains(&self.name(self.current()))
    }

    /// Where the next thing goes: a parent, and before which child.
    fn place(&self, under: usize) -> (usize, Option<usize>) {
        if self.foster && matches!(self.name(under), "table" | "tbody" | "tfoot" | "thead" | "tr") {
            if let Some(i) = self.open.iter().rposition(|&i| self.name(i) == "table") {
                let table = self.open[i];
                let parent = self.n[table].parent;
                if parent != NONE {
                    return (parent, self.n[parent].kids.iter().rposition(|k| *k == table));
                }
                return (self.open[i.saturating_sub(1)], None);
            }
        }
        (under, None)
    }

    fn put(&mut self, item: Item, (parent, at): (usize, Option<usize>)) -> usize {
        let i = self.n.len();
        self.n.push(Slot { item, parent, kids: Vec::new(), under: false });
        match at {
            Some(at) => self.n[parent].kids.insert(at, i),
            None => self.n[parent].kids.push(i),
        }
        i
    }

    fn push(&mut self, name: &str, attrs: Vec<(String, String)>) -> usize {
        self.push_in(name, attrs, false)
    }

    fn push_in(&mut self, name: &str, attrs: Vec<(String, String)>, foreign: bool) -> usize {
        if self.open.len() >= DEEP {
            let last = self.open.pop().unwrap();
            self.n[last].under = true;
            self.under.push(last);
        }
        let place = self.place(self.current());
        let i = self.put(Item::Element { name: name.into(), attrs, foreign }, place);
        self.open.push(i);
        i
    }

    fn text(&mut self, t: &str) {
        if t.is_empty() {
            return;
        }
        let (parent, at) = self.place(self.current());
        let before = match at {
            Some(at) => at.checked_sub(1).map(|i| self.n[parent].kids[i]),
            None => self.n[parent].kids.last().copied(),
        };
        if let Some(Item::Text(old)) = before.map(|b| &mut self.n[b].item) {
            old.push_str(t);
            return;
        }
        self.put(Item::Text(t.into()), (parent, at));
    }

    fn in_scope(&self, names: &[&str], more: &[&str]) -> bool {
        for &i in self.open.iter().rev() {
            let n = self.name(i);
            if names.contains(&n) {
                return true;
            }
            if SCOPE.contains(&n) || more.contains(&n) || matches!(&self.n[i].item, Item::Element { foreign: true, name, .. } if name == "foreignObject" || name == "foreignobject") {
                return false;
            }
        }
        false
    }

    fn in_table(&self, names: &[&str]) -> bool {
        self.open.iter().rev().map(|&i| self.name(i)).take_while(|n| !matches!(*n, "html" | "table" | "template") || names.contains(n)).any(|n| names.contains(&n))
    }

    fn pop_to(&mut self, names: &[&str]) {
        while self.open.len() > 1 {
            let i = self.open.pop().unwrap();
            if names.contains(&self.name(i)) {
                break;
            }
        }
    }

    /// Ends elements whose end tags may be left out.
    fn implied(&mut self, but: &str) {
        while self.open.len() > 1 && self.is(&["dd", "dt", "li", "optgroup", "option", "p", "rb", "rp", "rt", "rtc"]) && !self.is(&[but]) {
            self.open.pop();
        }
    }

    fn close_p(&mut self) {
        if self.in_scope(&["p"], &["button"]) {
            self.implied("p");
            self.pop_to(&["p"]);
        }
    }

    fn clear_to(&mut self, names: &[&str]) {
        while self.open.len() > 1 && !self.is(names) && !self.is(&["template"]) {
            self.open.pop();
        }
    }

    fn clear_active(&mut self) {
        while self.active.pop().is_some_and(|i| i != NONE) {}
    }

    /// Opens again what formats text, after what it was in has ended.
    fn reopen(&mut self) {
        let Some(last) = self.active.last() else { return };
        if *last == NONE || self.is_open(*last) {
            return;
        }
        let mut from = self.active.iter().rposition(|i| *i == NONE || self.is_open(*i)).map_or(0, |i| i + 1);
        if self.again > AGAIN {
            from = from.max(self.active.len().saturating_sub(4));
        }
        self.again += self.active.len() - from;
        for k in from..self.active.len() {
            let Item::Element { name, attrs, .. } = &self.n[self.active[k]].item else { continue };
            let (name, attrs) = (name.clone(), attrs.clone());
            self.active[k] = self.push(&name, attrs);
        }
    }

    fn format(&mut self, name: &str, attrs: Vec<(String, String)>) {
        // No more than three of the same.
        let same = |t: &Self, i: usize| matches!(&t.n[i].item, Item::Element { name: n, attrs: a, .. } if n == name && *a == attrs);
        let from = self.active.iter().rposition(|i| *i == NONE).map_or(0, |i| i + 1);
        let all: Vec<usize> = (from..self.active.len()).filter(|&k| same(self, self.active[k])).collect();
        if all.len() >= 3 {
            self.active.remove(all[0]);
        }
        if self.active.len() >= DEEP {
            self.active.remove(0);
        }
        let i = self.push(name, attrs);
        self.active.push(i);
    }

    /// The end of an element that formats, where others are still open in
    /// it (the adoption agency).
    fn adopt(&mut self, name: &str) {
        let cur = self.current();
        if self.name(cur) == name && !self.active.contains(&cur) {
            self.open.pop();
            return;
        }
        for _ in 0..8 {
            let from = self.active.iter().rposition(|i| *i == NONE).map_or(0, |i| i + 1);
            let Some(a) = (from..self.active.len()).rev().find(|&k| self.name(self.active[k]) == name) else {
                return self.end_other(name);
            };
            let format = self.active[a];
            let Some(o) = self.open.iter().position(|i| *i == format) else {
                self.active.remove(a);
                return;
            };
            if !self.in_scope(&[name], &[]) {
                return;
            }
            let Some(f) = (o + 1..self.open.len()).find(|&k| SPECIAL.contains(&self.name(self.open[k]))) else {
                self.open.truncate(o);
                self.active.remove(a);
                return;
            };
            let furthest = self.open[f];
            let ancestor = self.open[o - 1];
            let mut mark = a;
            let (mut k, mut last) = (f, furthest);
            let mut inner = 0;
            loop {
                inner += 1;
                k -= 1;
                let node = self.open[k];
                if node == format {
                    break;
                }
                let Some(mut at) = self.active.iter().position(|i| *i == node) else {
                    self.open.remove(k);
                    continue;
                };
                if inner > 3 {
                    self.active.remove(at);
                    if at < mark {
                        mark -= 1;
                    }
                    self.open.remove(k);
                    continue;
                }
                let copy = self.copy(node, ancestor);
                self.active[at] = copy;
                self.open[k] = copy;
                if last == furthest {
                    at += 1;
                    mark = at;
                }
                self.move_to(last, copy, None);
                last = copy;
            }
            let (parent, at) = {
                let old = std::mem::replace(&mut self.foster, true);
                let p = self.place(ancestor);
                self.foster = old;
                p
            };
            self.move_to(last, parent, at);
            let copy = self.copy(format, furthest);
            let kids = std::mem::take(&mut self.n[furthest].kids);
            kids.iter().for_each(|&c| self.n[c].parent = copy);
            self.n[copy].kids = kids;
            self.n[furthest].kids.push(copy);
            if let Some(i) = self.active.iter().position(|i| *i == format) {
                self.active.remove(i);
                if i < mark {
                    mark -= 1;
                }
            }
            self.active.insert(mark.min(self.active.len()), copy);
            self.open.retain(|i| *i != format);
            let f = self.open.iter().position(|i| *i == furthest).unwrap_or(self.open.len() - 1);
            self.open.insert(f + 1, copy);
        }
    }

    /// An element like another one, not in the tree yet.
    fn copy(&mut self, i: usize, parent: usize) -> usize {
        let item = match &self.n[i].item {
            Item::Element { name, attrs, foreign } => Item::Element { name: name.clone(), attrs: attrs.clone(), foreign: *foreign },
            Item::Text(t) => Item::Text(t.clone()),
            Item::Comment(t) => Item::Comment(t.clone()),
        };
        self.n.push(Slot { item, parent, kids: Vec::new(), under: false });
        self.n.len() - 1
    }

    fn move_to(&mut self, i: usize, parent: usize, at: Option<usize>) {
        let old = self.n[i].parent;
        let mut at = at;
        if old != NONE {
            if let Some(k) = self.n[old].kids.iter().rposition(|c| *c == i) {
                self.n[old].kids.remove(k);
                if old == parent && at.is_some_and(|a| a > k) {
                    at = at.map(|a| a - 1);
                }
            }
        }
        self.n[i].parent = parent;
        match at {
            Some(a) => self.n[parent].kids.insert(a, i),
            None => self.n[parent].kids.push(i),
        }
    }

    /// Any other end tag.
    fn end_other(&mut self, name: &str) {
        for k in (1..self.open.len()).rev() {
            let n = self.name(self.open[k]);
            if n == name {
                self.implied(name);
                let k = k.min(self.open.len());
                self.open.truncate(k.max(1));
                return;
            }
            if SPECIAL.contains(&n) {
                return;
            }
        }
    }

    fn start_body(&mut self, attrs: Vec<(String, String)>) {
        self.open.truncate(1);
        self.body = self.push("body", attrs);
        self.mode = Mode::Body;
    }

    fn token(&mut self, t: Token) {
        self.take(t);
        while self.open.len() < DEEP {
            let Some(i) = self.under.pop() else { break };
            self.n[i].under = false;
            self.open.push(i);
        }
    }

    fn take(&mut self, t: Token) {
        let skip = std::mem::take(&mut self.newline);
        let t = match t {
            // The line break right after `<pre>` does not count.
            Token::Text(s) if skip && s.starts_with('\n') => Token::Text(s[1..].into()),
            t => t,
        };
        if let Token::Comment(c) = t {
            let place = self.place(self.current());
            self.put(Item::Comment(c), place);
            return;
        }
        if self.current_foreign() && self.foreign(&t) {
            return;
        }
        if matches!(&t, Token::End(n) if n == "template") {
            if let Some(m) = self.outer.pop() {
                self.pop_to(&["template"]);
                self.clear_active();
                self.mode = m;
            }
            return;
        }
        if self.mode == Mode::Template {
            match &t {
                Token::Start { name, .. } => {
                    self.mode = match &name[..] {
                        "td" | "th" => Mode::Row,
                        "tr" => Mode::Rows,
                        "caption" | "colgroup" | "tbody" | "tfoot" | "thead" => Mode::Table,
                        "col" => Mode::Columns,
                        "base" | "link" | "meta" | "script" | "style" | "title" | "template" => return self.in_any(t),
                        _ => Mode::Body,
                    }
                }
                Token::Text(s) => {
                    let s = s.clone();
                    return self.text(&s);
                }
                _ => return,
            }
        }
        match self.mode {
            Mode::BeforeHead | Mode::InHead | Mode::AfterHead => self.head(t),
            Mode::Body => self.body(t),
            Mode::Frames => match t {
                Token::Start { name, attrs, .. } if matches!(&name[..], "frameset" | "frame") => {
                    self.push(&name, attrs);
                    if name == "frame" {
                        self.open.pop();
                    }
                }
                Token::End(n) if n == "frameset" && self.open.len() > 1 => {
                    self.open.pop();
                }
                Token::Start { name, attrs, .. } if name == "noframes" => {
                    self.start_body(attrs);
                }
                _ => {}
            },
            _ => self.table(t),
        }
    }

    /// Drawings and formulas, whose tags are all their own.
    fn foreign(&mut self, t: &Token) -> bool {
        match t {
            Token::Comment(_) => true,
            Token::Text(s) => {
                self.text(s);
                true
            }
            Token::Start { name, attrs, closed } => {
                let font = name == "font" && attrs.iter().any(|a| matches!(&a.0[..], "color" | "face" | "size"));
                let inside = matches!(self.name(self.current()), "foreignobject" | "desc" | "title" | "mi" | "mo" | "mn" | "ms" | "mtext" | "annotation-xml");
                if inside && !matches!(&name[..], "mglyph" | "malignmark") {
                    return false;
                }
                if BREAKOUT.contains(&&name[..]) || font {
                    while self.open.len() > 1 && self.current_foreign() {
                        self.open.pop();
                    }
                    return false;
                }
                self.push_in(name, attrs.clone(), true);
                if *closed {
                    self.open.pop();
                }
                true
            }
            Token::End(name) => {
                if matches!(&name[..], "br" | "p") {
                    while self.open.len() > 1 && self.current_foreign() {
                        self.open.pop();
                    }
                    return false;
                }
                for k in (1..self.open.len()).rev() {
                    if !matches!(&self.n[self.open[k]].item, Item::Element { foreign: true, .. }) {
                        return false;
                    }
                    if self.name(self.open[k]).eq_ignore_ascii_case(name) {
                        self.open.truncate(k);
                        return true;
                    }
                }
                true
            }
        }
    }

    fn head(&mut self, t: Token) {
        if let Token::Text(s) = &t {
            // Spaces before the body are of no use.
            let rest = s.trim_start_matches([' ', '\n', '\t', '\r', '\u{C}']);
            if rest.is_empty() {
                return;
            }
            if self.mode == Mode::InHead && self.open.len() > 2 {
                self.text(s);
                return;
            }
            let rest = rest.to_string();
            self.leave_head();
            return self.body(Token::Text(rest));
        }
        match &t {
            Token::Comment(_) => return,
            Token::Start { name, attrs, .. } => match &name[..] {
                "html" => {
                    self.more_attrs(0, attrs);
                    return;
                }
                "head" if self.mode == Mode::BeforeHead => {
                    self.head = self.push("head", attrs.clone());
                    self.mode = Mode::InHead;
                    return;
                }
                "head" => return,
                "body" => {
                    self.leave_head_only();
                    self.start_body(attrs.clone());
                    return;
                }
                "frameset" => {
                    self.leave_head_only();
                    self.open.truncate(1);
                    self.body = self.push("frameset", attrs.clone());
                    self.mode = Mode::Frames;
                    return;
                }
                "base" | "basefont" | "bgsound" | "link" | "meta" | "title" | "style" | "script" | "noscript" | "template" | "noframes" => {
                    if self.mode == Mode::BeforeHead {
                        self.head = self.push("head", Vec::new());
                        self.mode = Mode::InHead;
                    }
                    let after = self.mode == Mode::AfterHead;
                    if after {
                        self.open.push(self.head);
                    }
                    self.in_any(t);
                    if after {
                        let h = self.head;
                        self.open.retain(|i| *i != h);
                    }
                    return;
                }
                _ if self.open.len() > 2 => {
                    // Within a `<noscript>` or `<template>` of the head.
                    if self.is(&["noscript"]) {
                        self.leave_head();
                    }
                }
                _ => {}
            },
            Token::End(name) => {
                match &name[..] {
                    "head" if self.mode == Mode::InHead => {
                        self.open.truncate(1);
                        self.mode = Mode::AfterHead;
                        return;
                    }
                    "noscript" | "template" | "title" | "style" | "script" | "noframes" if self.open.len() > 2 => {
                        self.open.pop();
                        return;
                    }
                    "body" | "html" | "br" => {}
                    _ => return,
                }
            }
            Token::Text(_) => {}
        }
        self.leave_head();
        self.body(t);
    }

    fn leave_head_only(&mut self) {
        if self.head == NONE {
            self.head = self.push("head", Vec::new());
        }
        self.open.truncate(1);
    }

    fn leave_head(&mut self) {
        self.leave_head_only();
        self.start_body(Vec::new());
    }

    fn more_attrs(&mut self, i: usize, new: &[(String, String)]) {
        if let Item::Element { attrs, .. } = &mut self.n[i].item {
            for a in new {
                if !attrs.iter().any(|b| b.0 == a.0) {
                    attrs.push(a.clone());
                }
            }
        }
    }

    /// Elements that are the same wherever they are.
    fn in_any(&mut self, t: Token) {
        let Token::Start { name, attrs, .. } = t else { return };
        self.push(&name, attrs);
        match &name[..] {
            "title" | "textarea" => self.t.raw = Some((name, false)),
            "style" | "script" | "xmp" | "iframe" | "noembed" | "noframes" => self.t.raw = Some((name, true)),
            "noscript" => {}
            "template" => {
                self.outer.push(self.mode);
                self.active.push(NONE);
                self.mode = Mode::Template;
            }
            _ => {
                self.open.pop();
            }
        }
    }

    fn body(&mut self, t: Token) {
        let (name, attrs, closed) = match t {
            Token::Comment(_) => return,
            Token::Text(s) => {
                self.reopen();
                self.text(&s);
                return;
            }
            Token::End(n) => return self.body_end(&n),
            Token::Start { name, attrs, closed } => (name, attrs, closed),
        };
        let n = &name[..];
        match n {
            "html" => self.more_attrs(0, &attrs),
            "body" => {
                let b = self.body;
                self.more_attrs(b, &attrs);
            }
            "base" | "basefont" | "bgsound" | "link" | "meta" | "title" | "style" | "script" | "template" | "noframes" | "noembed" => self.in_any(Token::Start { name, attrs, closed }),
            "head" | "frameset" | "frame" => {}
            "address" | "article" | "aside" | "blockquote" | "center" | "details" | "dialog" | "dir" | "div" | "dl" | "fieldset" | "figcaption" | "figure" | "footer" | "header" | "hgroup" | "main" | "menu" | "nav" | "ol" | "p"
            | "search" | "section" | "summary" | "ul" => {
                self.close_p();
                self.push(n, attrs);
            }
            "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => {
                self.close_p();
                if self.is(&["h1", "h2", "h3", "h4", "h5", "h6"]) {
                    self.open.pop();
                }
                self.push(n, attrs);
            }
            "pre" | "listing" => {
                self.close_p();
                self.push(n, attrs);
                self.newline = true;
            }
            "form" => {
                if !self.form {
                    self.close_p();
                    self.push(n, attrs);
                    self.form = true;
                }
            }
            "li" | "dd" | "dt" => {
                let ends: &[&str] = if n == "li" { &["li"] } else { &["dd", "dt"] };
                for k in (1..self.open.len()).rev() {
                    let o = self.name(self.open[k]).to_string();
                    if ends.contains(&&o[..]) {
                        self.implied(&o);
                        self.pop_to(&[&o]);
                        break;
                    }
                    if SPECIAL.contains(&&o[..]) && !matches!(&o[..], "address" | "div" | "p") {
                        break;
                    }
                }
                self.close_p();
                self.push(n, attrs);
            }
            "plaintext" => {
                self.close_p();
                self.push(n, attrs);
                self.t.plain = true;
            }
            "button" => {
                if self.in_scope(&["button"], &[]) {
                    self.implied("");
                    self.pop_to(&["button"]);
                }
                self.reopen();
                self.push(n, attrs);
            }
            "a" => {
                let from = self.active.iter().rposition(|i| *i == NONE).map_or(0, |i| i + 1);
                if let Some(&old) = self.active[from..].iter().find(|&&i| self.name(i) == "a") {
                    self.adopt("a");
                    self.active.retain(|i| *i != old);
                    self.open.retain(|i| *i != old);
                }
                self.reopen();
                self.format(n, attrs);
            }
            "nobr" => {
                self.reopen();
                if self.in_scope(&["nobr"], &[]) {
                    self.adopt("nobr");
                    self.reopen();
                }
                self.format(n, attrs);
            }
            _ if FORMAT.contains(&n) => {
                self.reopen();
                self.format(n, attrs);
            }
            "applet" | "marquee" | "object" => {
                self.reopen();
                self.push(n, attrs);
                self.active.push(NONE);
            }
            "table" => {
                self.close_p();
                self.push(n, attrs);
                self.mode = Mode::Table;
            }
            "area" | "br" | "embed" | "img" | "keygen" | "wbr" | "input" => {
                self.reopen();
                self.push(n, attrs);
                self.open.pop();
            }
            "image" => {
                self.reopen();
                self.push("img", attrs);
                self.open.pop();
            }
            "param" | "source" | "track" => {
                self.push(n, attrs);
                self.open.pop();
            }
            "hr" => {
                self.close_p();
                if self.is(&["option", "optgroup"]) {
                    self.implied("");
                }
                self.push(n, attrs);
                self.open.pop();
            }
            "textarea" => {
                self.push(n, attrs);
                self.t.raw = Some((name, false));
                self.newline = true;
            }
            "xmp" => {
                self.close_p();
                self.reopen();
                self.push(n, attrs);
                self.t.raw = Some((name, true));
            }
            "iframe" => {
                self.push(n, attrs);
                self.t.raw = Some((name, true));
            }
            "select" => {
                self.reopen();
                self.push(n, attrs);
            }
            "option" | "optgroup" => {
                if self.in_scope(&["select"], &[]) {
                    self.implied(if n == "option" { "optgroup" } else { "" });
                } else if self.is(&["option"]) {
                    self.open.pop();
                }
                self.reopen();
                self.push(n, attrs);
            }
            "rb" | "rtc" | "rp" | "rt" => {
                if self.in_scope(&["ruby"], &[]) {
                    self.implied(if matches!(n, "rp" | "rt") { "rtc" } else { "" });
                }
                self.push(n, attrs);
            }
            "math" | "svg" => {
                self.reopen();
                self.push_in(n, attrs, true);
                if closed {
                    self.open.pop();
                }
            }
            "caption" | "col" | "colgroup" | "tbody" | "td" | "tfoot" | "th" | "thead" | "tr" => {}
            _ => {
                self.reopen();
                self.push(n, attrs);
                if VOID.contains(&n) {
                    self.open.pop();
                }
            }
        }
    }

    fn body_end(&mut self, n: &str) {
        match n {
            "body" | "html" => {}
            "address" | "article" | "aside" | "blockquote" | "button" | "center" | "details" | "dialog" | "dir" | "div" | "dl" | "fieldset" | "figcaption" | "figure" | "footer" | "header" | "hgroup" | "listing" | "main" | "menu"
            | "nav" | "ol" | "pre" | "search" | "section" | "select" | "summary" | "ul" => {
                if self.in_scope(&[n], &[]) {
                    self.implied("");
                    self.pop_to(&[n]);
                }
            }
            "form" => {
                self.form = false;
                if self.in_scope(&["form"], &[]) {
                    self.implied("");
                    if let Some(i) = self.open.iter().rposition(|&i| self.name(i) == "form") {
                        self.open.remove(i);
                    }
                }
            }
            "p" => {
                if !self.in_scope(&["p"], &["button"]) {
                    self.push("p", Vec::new());
                }
                self.close_p();
            }
            "li" => {
                if self.in_scope(&["li"], &["ol", "ul"]) {
                    self.implied("li");
                    self.pop_to(&["li"]);
                }
            }
            "dd" | "dt" => {
                if self.in_scope(&[n], &[]) {
                    self.implied(n);
                    self.pop_to(&[n]);
                }
            }
            "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => {
                const H: &[&str] = &["h1", "h2", "h3", "h4", "h5", "h6"];
                if self.in_scope(H, &[]) {
                    self.implied("");
                    self.pop_to(H);
                }
            }
            "applet" | "marquee" | "object" => {
                if self.in_scope(&[n], &[]) {
                    self.implied("");
                    self.pop_to(&[n]);
                    self.clear_active();
                }
            }
            "br" => {
                self.reopen();
                self.push("br", Vec::new());
                self.open.pop();
            }
            "script" | "style" | "title" | "textarea" | "xmp" | "iframe" | "noembed" | "noframes" => {
                if self.is(&[n]) {
                    self.open.pop();
                }
            }
            _ if FORMAT.contains(&n) => self.adopt(n),
            _ => self.end_other(n),
        }
        if self.open.len() < 2 && self.body != NONE {
            self.open.push(self.body);
        }
    }

    /// The same as in the body, with what does not belong in a table going
    /// before it.
    fn outside(&mut self, t: Token) {
        let old = std::mem::replace(&mut self.foster, true);
        let mode = self.mode;
        self.body(t);
        self.foster = old;
        if self.mode == Mode::Body {
            self.mode = mode;
        }
    }

    /// What mode it is, from the elements that are open.
    fn reset(&mut self) {
        for &i in self.open.iter().rev() {
            self.mode = match self.name(i) {
                "td" | "th" => Mode::Cell,
                "tr" => Mode::Row,
                "tbody" | "thead" | "tfoot" => Mode::Rows,
                "caption" => Mode::Caption,
                "colgroup" => Mode::Columns,
                "table" => Mode::Table,
                "body" | "html" | "template" => Mode::Body,
                _ => continue,
            };
            return;
        }
    }

    fn end_cell(&mut self) {
        self.implied("");
        self.pop_to(&["td", "th"]);
        self.clear_active();
        self.mode = Mode::Row;
    }

    fn table(&mut self, t: Token) {
        // Other elements in a cell: as in the body until it ends.
        let inner = matches!(self.mode, Mode::Cell | Mode::Caption);
        match &t {
            Token::Comment(_) => {}
            Token::Text(s) => {
                if inner {
                    return self.body(t);
                }
                if s.chars().all(|c| c.is_ascii_whitespace()) && self.is(&["table", "tbody", "tfoot", "thead", "tr", "colgroup"]) {
                    let s = s.clone();
                    return self.text(&s);
                }
                if self.is(&["table", "tbody", "tfoot", "thead", "tr"]) {
                    return self.outside(t);
                }
                if self.mode == Mode::Columns {
                    self.open.pop();
                    self.mode = Mode::Table;
                    return self.token(t);
                }
                self.body(t)
            }
            Token::Start { name, attrs, .. } => {
                let (name, attrs) = (name.clone(), attrs.clone());
                let n = &name[..];
                match (self.mode, n) {
                    (Mode::Cell, "caption" | "col" | "colgroup" | "tbody" | "td" | "tfoot" | "th" | "thead" | "tr") => {
                        if self.in_table(&["td", "th"]) {
                            self.end_cell();
                            self.token(t);
                        }
                    }
                    (Mode::Caption, "caption" | "col" | "colgroup" | "tbody" | "td" | "tfoot" | "th" | "thead" | "tr") => {
                        if self.in_table(&["caption"]) {
                            self.implied("");
                            self.pop_to(&["caption"]);
                            self.clear_active();
                            self.mode = Mode::Table;
                            self.token(t);
                        }
                    }
                    (Mode::Cell | Mode::Caption, _) => {
                        self.body(t);
                    }
                    (Mode::Columns, "col") => {
                        self.push(n, attrs);
                        self.open.pop();
                    }
                    (Mode::Columns, _) => {
                        self.clear_to(&["colgroup", "html"]);
                        self.open.pop();
                        self.mode = Mode::Table;
                        self.token(t);
                    }
                    (Mode::Row, "td" | "th") => {
                        self.clear_to(&["tr", "html"]);
                        self.push(n, attrs);
                        self.mode = Mode::Cell;
                        self.active.push(NONE);
                    }
                    (Mode::Row, "caption" | "col" | "colgroup" | "tbody" | "tfoot" | "thead" | "tr") => {
                        if self.in_table(&["tr"]) {
                            self.clear_to(&["tr", "html"]);
                            self.open.pop();
                            self.mode = Mode::Rows;
                            self.token(t);
                        }
                    }
                    (Mode::Rows, "tr") => {
                        self.clear_to(&["tbody", "tfoot", "thead", "html"]);
                        self.push(n, attrs);
                        self.mode = Mode::Row;
                    }
                    (Mode::Rows, "td" | "th") => {
                        self.clear_to(&["tbody", "tfoot", "thead", "html"]);
                        self.push("tr", Vec::new());
                        self.mode = Mode::Row;
                        self.token(t);
                    }
                    (Mode::Rows, "caption" | "col" | "colgroup" | "tbody" | "tfoot" | "thead") => {
                        if self.in_table(&["tbody", "thead", "tfoot"]) {
                            self.clear_to(&["tbody", "tfoot", "thead", "html"]);
                            self.open.pop();
                            self.mode = Mode::Table;
                            self.token(t);
                        }
                    }
                    (_, "caption") => {
                        self.clear_to(&["table", "html"]);
                        self.active.push(NONE);
                        self.push(n, attrs);
                        self.mode = Mode::Caption;
                    }
                    (_, "colgroup") => {
                        self.clear_to(&["table", "html"]);
                        self.push(n, attrs);
                        self.mode = Mode::Columns;
                    }
                    (_, "col") => {
                        self.clear_to(&["table", "html"]);
                        self.push("colgroup", Vec::new());
                        self.mode = Mode::Columns;
                        self.token(t);
                    }
                    (_, "tbody" | "tfoot" | "thead") => {
                        self.clear_to(&["table", "html"]);
                        self.push(n, attrs);
                        self.mode = Mode::Rows;
                    }
                    (_, "td" | "th" | "tr") => {
                        self.clear_to(&["table", "html"]);
                        self.push("tbody", Vec::new());
                        self.mode = Mode::Rows;
                        self.token(t);
                    }
                    (_, "table") => {
                        if self.in_table(&["table"]) {
                            self.pop_to(&["table"]);
                            self.reset();
                            self.token(t);
                        }
                    }
                    (_, "style" | "script" | "template") => self.in_any(t),
                    (_, "input") if attrs.iter().any(|a| a.0 == "type" && a.1.eq_ignore_ascii_case("hidden")) => {
                        self.push(n, attrs);
                        self.open.pop();
                    }
                    (_, "form") => {
                        if !self.form {
                            self.form = true;
                            self.push(n, attrs);
                            self.open.pop();
                        }
                    }
                    _ if self.is(&["table", "tbody", "tfoot", "thead", "tr"]) => self.outside(t),
                    _ => self.body(t),
                }
            }
            Token::End(name) => {
                let name = name.clone();
                let n = &name[..];
                match (self.mode, n) {
                    (_, "script" | "style" | "template") => self.body_end(n),
                    (Mode::Cell, "td" | "th") => {
                        if self.in_table(&[n]) {
                            self.implied("");
                            self.pop_to(&[n]);
                            self.clear_active();
                            self.mode = Mode::Row;
                        }
                    }
                    (Mode::Cell, "table" | "tbody" | "tfoot" | "thead" | "tr") => {
                        if self.in_table(&[n]) {
                            self.end_cell();
                            self.token(t);
                        }
                    }
                    (Mode::Caption, "caption" | "table") => {
                        if self.in_table(&["caption"]) {
                            self.implied("");
                            self.pop_to(&["caption"]);
                            self.clear_active();
                            self.mode = Mode::Table;
                            if n == "table" {
                                self.token(t);
                            }
                        }
                    }
                    (_, "body" | "caption" | "col" | "html") | (Mode::Cell | Mode::Caption, "colgroup") => {}
                    (Mode::Cell | Mode::Caption, _) => self.body_end(n),
                    (Mode::Columns, "colgroup") => {
                        if self.is(&["colgroup"]) {
                            self.open.pop();
                        }
                        self.mode = Mode::Table;
                    }
                    (Mode::Columns, _) => {
                        if self.is(&["colgroup"]) {
                            self.open.pop();
                        }
                        self.mode = Mode::Table;
                        self.token(t);
                    }
                    (Mode::Row, "tr") => {
                        if self.in_table(&["tr"]) {
                            self.clear_to(&["tr", "html"]);
                            self.open.pop();
                            self.mode = Mode::Rows;
                        }
                    }
                    (Mode::Row, "table" | "tbody" | "tfoot" | "thead") => {
                        if self.in_table(&[n]) {
                            self.clear_to(&["tr", "html"]);
                            self.open.pop();
                            self.mode = Mode::Rows;
                            self.token(t);
                        }
                    }
                    (Mode::Rows, "tbody" | "tfoot" | "thead") => {
                        if self.in_table(&[n]) {
                            self.clear_to(&["tbody", "tfoot", "thead", "html"]);
                            self.open.pop();
                            self.mode = Mode::Table;
                        }
                    }
                    (Mode::Rows, "table") => {
                        self.clear_to(&["tbody", "tfoot", "thead", "html"]);
                        self.open.pop();
                        self.mode = Mode::Table;
                        self.token(t);
                    }
                    (_, "table") => {
                        if self.in_table(&["table"]) {
                            self.pop_to(&["table"]);
                            self.reset();
                        }
                    }
                    (_, "td" | "th" | "tr" | "tbody" | "tfoot" | "thead" | "colgroup") => {}
                    _ => self.outside(t),
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The tree as tags, for comparisons.
    fn shape(s: &str) -> String {
        fn walk(e: &Element, out: &mut String) {
            for c in &e.children {
                match c {
                    Node::Text(t) => out.push_str(t),
                    Node::Element(e) => {
                        out.push_str(&format!("<{}>", e.name));
                        walk(e, out);
                        out.push_str(&format!("</{}>", e.name));
                    }
                }
            }
        }
        let e = parse(s);
        let mut out = String::new();
        walk(e.child("body").expect("a body"), &mut out);
        out
    }

    #[test]
    fn misnested() {
        assert_eq!(shape("<p>1<b>2<i>3</b>4</i>5</p>"), "<p>1<b>2<i>3</i></b><i>4</i>5</p>");
        assert_eq!(shape("<b>1<p>2</b>3</p>"), "<b>1</b><p><b>2</b>3</p>");
        assert_eq!(shape("<a>1<a>2"), "<a>1</a><a>2</a>");
        assert_eq!(shape("<p>a<div>b</div>c"), "<p>a</p><div>b</div>c");
        assert_eq!(shape("<b><p>1<p>2"), "<b><p>1</p><p>2</p></b>");
        assert_eq!(shape("a</p>b"), "a<p></p>b");
    }

    #[test]
    fn tables() {
        assert_eq!(shape("<table>x<tr><td>1<td>2<tr><td>3</table>y"), "x<table><tbody><tr><td>1</td><td>2</td></tr><tr><td>3</td></tr></tbody></table>y");
        assert_eq!(shape("<table><tr><td><table><td>i</table>o"), "<table><tbody><tr><td><table><tbody><tr><td>i</td></tr></tbody></table>o</td></tr></tbody></table>");
        assert_eq!(shape("<table><b>x<tr><td>1</table>"), "<b>x</b><table><tbody><tr><td>1</td></tr></tbody></table>");
        assert_eq!(shape("<table><caption>c<col><tr><td>1"), "<table><caption>c</caption><colgroup><col></col></colgroup><tbody><tr><td>1</td></tr></tbody></table>");
    }

    #[test]
    fn comments() {
        assert_eq!(shape("a<!--b-->c<!--d--!>e-->f<!-->g<!--->h<!--!-->i<!--j--!>k<!--l"), "ace-->fghik");
        assert_eq!(shape("<script><!-- <script></script> --></script>a"), "a");
        assert_eq!(shape("<script><!-- <script> --></script>a<script><!-- </script>b"), "a<script><!-- </script>b");
        // As programs that make pages leave them; the time grows as their
        // number does.
        assert_eq!(shape(&"<!--!--><script></script>x".repeat(200_000)).matches('x').count(), 200_000);
    }

    #[test]
    fn deeper_than_anyone_goes() {
        let deep = |n: usize| format!("{}x{}y", "<div>".repeat(n), "</div>".repeat(n));
        fn depth(e: &Element) -> usize {
            1 + e.elements().map(depth).max().unwrap_or(0)
        }
        for n in [100, 600, 100_000] {
            let s = deep(n);
            let e = parse(&s);
            assert!(depth(&e) <= DEEP + 1);
            let t = e.text();
            assert!(t.contains('x') && t.ends_with('y'), "{n}");
        }
        // Elements that go on after others have ended are not opened again
        // for ever.
        let s: String = (0..5000).map(|i| format!("<font color={i}>x<p>")).collect();
        assert!(parts(&s).len() < 200_000);
    }

    #[test]
    fn text_and_tags() {
        assert_eq!(shape("<pre>\n\nx</pre><textarea>\n<b></textarea>"), "<pre>\nx</pre><textarea><b></textarea>");
        assert_eq!(shape("1 < 2 & 3 <> <3"), "1 < 2 & 3 <> <3");
        assert_eq!(shape("<ul><li>a<li>b<ul><li>c</ul><li>d</ul>"), "<ul><li>a</li><li>b<ul><li>c</li></ul></li><li>d</li></ul>");
        assert_eq!(shape("<svg viewBox='0 0 1 1'><path/><g><rect/></g></svg><p>x"), "<svg><path></path><g><rect></rect></g></svg><p>x</p>");
        assert_eq!(shape("<svg><b>x"), "<svg></svg><b>x</b>");
        assert_eq!(shape("<select><option>1<option>2</select>3"), "<select><option>1</option><option>2</option></select>3");
        let e = parse("<title>a</title>text<style>p{}</style><a href='?a=1&copy=2&amp;b'>x");
        assert_eq!(e.find("a").unwrap().attr("href"), Some("?a=1&copy=2&b"));
        assert_eq!(e.child("head").unwrap().child("title").unwrap().text(), "a");
    }
}
