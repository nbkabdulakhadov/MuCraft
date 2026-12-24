//! The tree of a page that its scripts read and change.

use crate::ecma::{Key, ObjRc, Str};
use crate::formats::htmltree::{self, Item, Slot};
use crate::formats::web::css::{Comb, Selector, Simple};
use crate::formats::xml;

pub type Id = u32;
pub const NONE: Id = u32::MAX;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum What {
    Element,
    Text,
    Comment,
    Document,
    Doctype,
    /// Nodes without a parent: also what a template holds, and the inner
    /// tree of an element.
    Fragment,
}

/// The language of an element.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Space {
    Html,
    Svg,
    Math,
    Other,
}

pub struct Node {
    pub what: What,
    pub space: Space,
    pub name: Str,
    pub attrs: Vec<(Str, Str)>,
    pub text: Str,
    pub parent: Id,
    pub first: Id,
    pub last: Id,
    pub prev: Id,
    pub next: Id,
    /// What scripts have of it.
    pub wrap: Option<ObjRc>,
    /// What a template holds, or the inner tree of an element.
    pub inner: Id,
    /// Whose inner tree it is.
    pub host: Id,
    /// A script that has run or shall not; a custom element that is one.
    pub done: bool,
    /// What a field holds now, or the rules that scripts gave a sheet.
    pub value: Option<Str>,
    /// Whether it is ticked or chosen now.
    pub on: Option<bool>,
}

pub struct Tree {
    pub n: Vec<Node>,
    /// Goes up with each change.
    pub version: u64,
}

/// A text that is there only once.
pub fn word(s: &str) -> Str {
    Key::from(s).text()
}

const VOID: &[&str] = &["area", "base", "basefont", "bgsound", "br", "col", "embed", "frame", "hr", "img", "input", "keygen", "link", "meta", "param", "source", "track", "wbr"];
const RAW: &[&str] = &["style", "script", "xmp", "iframe", "noembed", "noframes", "plaintext", "noscript"];

impl Tree {
    /// A tree with an empty document, which is node 0.
    pub fn new() -> Tree {
        let mut t = Tree { n: Vec::new(), version: 0 };
        t.make(What::Document, Space::Other, "#document".into());
        t
    }

    pub fn make(&mut self, what: What, space: Space, name: Str) -> Id {
        self.n.push(Node { what, space, name, attrs: Vec::new(), text: "".into(), parent: NONE, first: NONE, last: NONE, prev: NONE, next: NONE, wrap: None, inner: NONE, host: NONE, done: false, value: None, on: None });
        self.n.len() as Id - 1
    }

    /// An element; a template gets the fragment that it holds.
    pub fn element(&mut self, space: Space, name: Str) -> Id {
        let holds = space == Space::Html && &*name == "template";
        let i = self.make(What::Element, space, name);
        if holds {
            let f = self.make(What::Fragment, Space::Other, "#document-fragment".into());
            self.at(i).inner = f;
        }
        i
    }

    pub fn text(&mut self, s: Str) -> Id {
        let i = self.make(What::Text, Space::Other, word("#text"));
        self.at(i).text = s;
        i
    }

    pub fn of(&self, i: Id) -> &Node {
        &self.n[i as usize]
    }

    pub fn at(&mut self, i: Id) -> &mut Node {
        &mut self.n[i as usize]
    }

    pub fn is(&self, i: Id, name: &str) -> bool {
        i != NONE && self.of(i).what == What::Element && self.of(i).space == Space::Html && &*self.of(i).name == name
    }

    pub fn is_element(&self, i: Id) -> bool {
        i != NONE && self.of(i).what == What::Element
    }

    /// Puts a node that has no parent before another one, or at the end.
    pub fn link(&mut self, parent: Id, i: Id, before: Id) {
        self.version += 1;
        let prev = if before == NONE { self.of(parent).last } else { self.of(before).prev };
        let n = self.at(i);
        (n.parent, n.prev, n.next) = (parent, prev, before);
        match prev {
            NONE => self.at(parent).first = i,
            p => self.at(p).next = i,
        }
        match before {
            NONE => self.at(parent).last = i,
            b => self.at(b).prev = i,
        }
    }

    pub fn unlink(&mut self, i: Id) {
        self.version += 1;
        let n = self.at(i);
        let (parent, prev, next) = (n.parent, n.prev, n.next);
        (n.parent, n.prev, n.next) = (NONE, NONE, NONE);
        if parent == NONE {
            return;
        }
        match prev {
            NONE => self.at(parent).first = next,
            p => self.at(p).next = next,
        }
        match next {
            NONE => self.at(parent).last = prev,
            n => self.at(n).prev = prev,
        }
    }

    pub fn kids(&self, i: Id) -> impl Iterator<Item = Id> + '_ {
        std::iter::successors(Some(self.of(i).first).filter(|i| *i != NONE), |i| Some(self.of(*i).next).filter(|i| *i != NONE))
    }

    pub fn elements(&self, i: Id) -> impl Iterator<Item = Id> + '_ {
        self.kids(i).filter(|k| self.is_element(*k))
    }

    /// The node after another in the order of the text, within `root`.
    pub fn after(&self, i: Id, root: Id) -> Id {
        if self.of(i).first != NONE {
            return self.of(i).first;
        }
        self.beyond(i, root)
    }

    /// The first node after another and all that is in it.
    pub fn beyond(&self, mut i: Id, root: Id) -> Id {
        while i != root && i != NONE {
            if self.of(i).next != NONE {
                return self.of(i).next;
            }
            i = self.of(i).parent;
        }
        NONE
    }

    /// All that is in a node, in the order of the text.
    pub fn below(&self, root: Id) -> impl Iterator<Item = Id> + '_ {
        std::iter::successors(Some(self.of(root).first).filter(|i| *i != NONE), move |i| Some(self.after(*i, root)).filter(|i| *i != NONE))
    }

    pub fn root(&self, mut i: Id) -> Id {
        while self.of(i).parent != NONE {
            i = self.of(i).parent;
        }
        i
    }

    /// Whether a node is in the document, also in the inner tree of an
    /// element there.
    pub fn is_seen(&self, i: Id) -> bool {
        let r = self.root(i);
        r == 0 || self.of(r).host != NONE && self.of(self.of(r).host).inner == r && !self.is(self.of(r).host, "template") && self.is_seen(self.of(r).host)
    }

    pub fn holds(&self, outer: Id, mut i: Id) -> bool {
        while i != NONE {
            if i == outer {
                return true;
            }
            i = self.of(i).parent;
        }
        false
    }

    pub fn attr(&self, i: Id, name: &str) -> Option<&Str> {
        self.of(i).attrs.iter().find(|a| &*a.0 == name).map(|a| &a.1)
    }

    pub fn set_attr(&mut self, i: Id, name: &Str, v: Option<Str>) {
        self.version += 1;
        let a = &mut self.at(i).attrs;
        match (a.iter().position(|x| x.0 == *name), v) {
            (Some(p), Some(v)) => a[p].1 = v,
            (None, Some(v)) => a.push((name.clone(), v)),
            (Some(p), None) => {
                a.remove(p);
            }
            _ => {}
        }
    }

    /// All text in a node.
    pub fn text_of(&self, i: Id) -> Str {
        let n = self.of(i);
        if matches!(n.what, What::Text | What::Comment) {
            return n.text.clone();
        }
        // Often it is one text only.
        if n.first != NONE && n.first == n.last && self.of(n.first).what == What::Text {
            return self.of(n.first).text.clone();
        }
        let mut s = String::new();
        for k in self.below(i).filter(|k| self.of(*k).what == What::Text) {
            s.push_str(&self.of(k).text);
        }
        s.into()
    }

    pub fn copy(&mut self, i: Id, deep: bool) -> Id {
        let n = self.of(i);
        let (what, space, name, attrs, text, inner) = (n.what, n.space, n.name.clone(), n.attrs.clone(), n.text.clone(), n.inner);
        let (value, on, done) = (n.value.clone(), n.on, n.done && &*n.name == "script");
        let c = if what == What::Element { self.element(space, name) } else { self.make(what, space, name) };
        let m = self.at(c);
        (m.attrs, m.text, m.value, m.on, m.done) = (attrs, text, value, on, done);
        if deep {
            let kids: Vec<Id> = self.kids(i).collect();
            for k in kids {
                let k = self.copy(k, true);
                self.link(c, k, NONE);
            }
            if inner != NONE && self.is(i, "template") {
                let to = self.of(c).inner;
                let kids: Vec<Id> = self.kids(inner).collect();
                for k in kids {
                    let k = self.copy(k, true);
                    self.link(to, k, NONE);
                }
            }
        }
        c
    }

    // --- From text and back

    /// The node that a part of the text stands for, without what is in it.
    pub fn from_part(&mut self, s: &Slot, parent: Id) -> Id {
        match &s.item {
            Item::Text(t) => self.text(t.as_str().into()),
            Item::Comment(t) => {
                let i = self.make(What::Comment, Space::Other, word("#comment"));
                self.at(i).text = t.as_str().into();
                i
            }
            Item::Element { name, attrs, foreign } => {
                let space = match (&name[..], foreign) {
                    (_, false) => Space::Html,
                    ("svg", _) => Space::Svg,
                    ("math", _) => Space::Math,
                    _ if parent != NONE && self.of(parent).space != Space::Html => self.of(parent).space,
                    _ => Space::Svg,
                };
                let i = self.element(space, word(if space == Space::Svg { crate::formats::web::tree::proper_tag(name) } else { name }));
                self.at(i).attrs = attrs.iter().map(|(n, v)| (word(if space == Space::Svg { crate::formats::web::tree::proper_attr(n) } else { n }), v.as_str().into())).collect();
                i
            }
        }
    }

    /// Makes a part of a text and all that is in it.
    fn graft(&mut self, slots: &[Slot], i: usize, parent: Id, depth: u32) {
        let n = self.from_part(&slots[i], parent);
        self.at(n).done = true;
        self.link(parent, n, NONE);
        let to = if self.is(n, "template") { self.of(n).inner } else { n };
        if depth < 2000 {
            slots[i].kids.iter().for_each(|k| self.graft(slots, *k, to, depth + 1));
        }
    }

    /// The nodes that a text makes in an element of this name, in a
    /// fragment. Scripts in it do not run.
    pub fn parse(&mut self, text: &str, name: &str, space: Space) -> Id {
        let f = self.make(What::Fragment, Space::Other, word("#document-fragment"));
        // Text alone, as it is often.
        if !text.contains(['<', '&', '\r', '\0']) && !matches!(name, "table" | "tbody" | "thead" | "tfoot" | "tr" | "colgroup") {
            if !text.is_empty() {
                let t = self.text(text.into());
                self.link(f, t, NONE);
            }
            return f;
        }
        let (slots, root) = htmltree::within(text, name, space != Space::Html);
        self.at(f).space = space;
        slots[root].kids.iter().for_each(|k| self.graft(&slots, *k, f, 0));
        f
    }

    /// The text of a node with its tags.
    pub fn write(&self, i: Id, out: &mut String) {
        let n = self.of(i);
        match n.what {
            What::Text => {
                let raw = self.of(i).parent != NONE && { let p = self.of(n.parent); p.space == Space::Html && RAW.contains(&&*p.name) };
                if raw {
                    out.push_str(&n.text);
                } else {
                    escape(out, &n.text, false);
                }
            }
            What::Comment => {
                out.push_str("<!--");
                out.push_str(&n.text);
                out.push_str("-->");
            }
            What::Doctype => {
                out.push_str("<!DOCTYPE ");
                out.push_str(&n.name);
                out.push('>');
            }
            What::Document | What::Fragment => self.write_inner(i, out),
            What::Element => {
                out.push('<');
                out.push_str(&n.name);
                for (k, v) in &n.attrs {
                    out.push(' ');
                    out.push_str(k);
                    out.push_str("=\"");
                    escape(out, v, true);
                    out.push('"');
                }
                out.push('>');
                if n.space == Space::Html && VOID.contains(&&*n.name) {
                    return;
                }
                self.write_inner(if self.is(i, "template") { n.inner } else { i }, out);
                out.push_str("</");
                out.push_str(&n.name);
                out.push('>');
            }
        }
    }

    pub fn write_inner(&self, i: Id, out: &mut String) {
        self.kids(i).for_each(|k| self.write(k, out));
    }

    // --- For the layout

    /// An element as the layout takes it, with what its fields hold now.
    /// `marks` gives each the number of its node.
    pub fn to_layout(&self, i: Id, marks: bool) -> xml::Element {
        self.laid(i, marks, 0)
    }

    fn laid(&self, i: Id, marks: bool, depth: u32) -> xml::Element {
        let n = self.of(i);
        let mut e = xml::Element { name: n.name.to_string(), attrs: n.attrs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect(), children: Vec::new() };
        if n.space == Space::Html {
            let mut put = |k: &str, v: Option<String>| {
                e.attrs.retain(|a| a.0 != k);
                e.attrs.extend(v.map(|v| (k.to_string(), v)));
            };
            match (&*n.name, &n.value) {
                ("input", v) => {
                    if let Some(v) = v {
                        put("value", Some(v.to_string()));
                    }
                    if let Some(on) = n.on {
                        put("checked", on.then(String::new));
                    }
                }
                ("option", _) => {
                    if let Some(on) = n.on {
                        put("selected", on.then(String::new));
                    }
                }
                ("textarea" | "style", Some(v)) => {
                    e.children.push(xml::Node::Text(v.to_string()));
                    if marks {
                        e.attrs.push(("\u{1}".into(), i.to_string()));
                    }
                    return e;
                }
                _ => {}
            }
        }
        if marks || self.is(i, "canvas") {
            e.attrs.push(("\u{1}".into(), i.to_string()));
        }
        self.inside(if n.inner != NONE && !self.is(i, "template") { n.inner } else { i }, i, (marks, depth + 1), &mut e.children);
        e
    }

    /// The children of a node, those that an inner tree shows in the
    /// places of its slots.
    fn inside(&self, i: Id, host: Id, (marks, depth): (bool, u32), out: &mut Vec<xml::Node>) {
        // As deep as pages can be when they are read.
        if depth as usize > crate::formats::htmltree::DEEP + 1 {
            return;
        }
        for k in self.kids(i) {
            let n = self.of(k);
            match n.what {
                What::Text => out.push(xml::Node::Text(n.text.to_string())),
                What::Element if self.is(k, "noscript") || self.is(k, "script") => {}
                What::Element if self.is(k, "slot") => {
                    let root = self.root(k);
                    let owner = self.of(root).host;
                    let name = self.attr(k, "name").map_or("", |n| n);
                    let given: Vec<Id> = if owner == NONE { Vec::new() } else { self.given(owner, name) };
                    if given.is_empty() {
                        self.inside(k, host, (marks, depth + 1), out);
                    }
                    for g in given {
                        match self.of(g).what {
                            What::Text => out.push(xml::Node::Text(self.of(g).text.to_string())),
                            _ => out.push(xml::Node::Element(self.laid(g, marks, depth))),
                        }
                    }
                }
                What::Element => out.push(xml::Node::Element(self.laid(k, marks, depth))),
                _ => {}
            }
        }
    }

    /// The children of an element that go into a slot of its inner tree.
    pub fn given(&self, owner: Id, name: &str) -> Vec<Id> {
        self.kids(owner).filter(|c| match self.of(*c).what {
            What::Text => name.is_empty(),
            What::Element => self.attr(*c, "slot").map_or("", |n| n) == name,
            _ => false,
        }).collect()
    }

    // --- Selectors

    pub fn matches(&self, l: &[Selector], e: Id, scope: Id) -> bool {
        l.iter().any(|s| s.pseudo.is_none() && self.part(s, 0, e, scope))
    }

    fn part(&self, s: &Selector, i: usize, e: Id, scope: Id) -> bool {
        let Some((simple, comb)) = s.parts.get(i) else { return true };
        if !simple.iter().all(|s| self.simple(s, e, scope)) {
            return false;
        }
        let walk = |mut at: Id, next: &dyn Fn(Id) -> Id| {
            while at != NONE {
                if self.is_element(at) && self.part(s, i + 1, at, scope) {
                    return true;
                }
                at = next(at);
            }
            false
        };
        let up = self.of(e).parent;
        match comb {
            None => true,
            Some(Comb::Child) => self.is_element(up) && self.part(s, i + 1, up, scope),
            Some(Comb::Next) => {
                let p = self.before(e);
                p != NONE && self.part(s, i + 1, p, scope)
            }
            Some(Comb::Descendant) => walk(up, &|e| self.of(e).parent),
            Some(Comb::Later) => walk(self.of(e).prev, &|e| self.of(e).prev),
        }
    }

    /// The element before another.
    pub fn before(&self, e: Id) -> Id {
        let mut p = self.of(e).prev;
        while p != NONE && !self.is_element(p) {
            p = self.of(p).prev;
        }
        p
    }

    pub fn following(&self, e: Id) -> Id {
        let mut p = self.of(e).next;
        while p != NONE && !self.is_element(p) {
            p = self.of(p).next;
        }
        p
    }

    fn simple(&self, s: &Simple, e: Id, scope: Id) -> bool {
        let n = self.of(e);
        let html = n.space == Space::Html;
        let any = |l: &[Selector], e: Id| self.matches(l, e, scope);
        match s {
            Simple::Any => true,
            Simple::Tag(t) => if html { *n.name == **t } else { n.name.eq_ignore_ascii_case(t) },
            Simple::Id(i) => self.attr(e, "id").is_some_and(|v| **v == **i),
            Simple::Class(c) => self.attr(e, "class").is_some_and(|v| v.split_ascii_whitespace().any(|x| *x == **c)),
            Simple::Attr(n, ']', ..) if &**n == "mucraft-scope" => e == scope || scope == 0 && self.of(e).parent == 0,
            Simple::Attr(name, op, v, plain) => {
                let have = match self.attr(e, name) {
                    Some(h) => h.clone(),
                    None => match n.attrs.iter().find(|a| a.0.eq_ignore_ascii_case(name)) {
                        Some(a) => a.1.clone(),
                        None => return false,
                    },
                };
                let (low, want);
                let (have, v) = if *plain || html && &**name == "type" {
                    (low, want) = (have.to_lowercase(), v.to_lowercase());
                    (&low[..], &want[..])
                } else {
                    (&*have, &**v)
                };
                match op {
                    ']' => true,
                    '=' => have == v,
                    '~' => !v.is_empty() && have.split_ascii_whitespace().any(|w| w == v),
                    '|' => have.strip_prefix(v).is_some_and(|r| r.is_empty() || r.starts_with('-')),
                    '^' => !v.is_empty() && have.starts_with(v),
                    '$' => !v.is_empty() && have.ends_with(v),
                    _ => !v.is_empty() && have.contains(v),
                }
            }
            Simple::Root => n.parent != NONE && self.of(n.parent).what == What::Document,
            Simple::Empty => self.kids(e).all(|k| match self.of(k).what {
                What::Text => self.of(k).text.is_empty(),
                What::Element => false,
                _ => true,
            }),
            Simple::Nth { a, b, last, of_type, of } => {
                if of.as_ref().is_some_and(|of| !any(of, e)) {
                    return false;
                }
                let mut c = 1;
                let mut at = e;
                loop {
                    at = if *last { self.following(at) } else { self.before(at) };
                    if at == NONE {
                        break;
                    }
                    c += of.as_ref().map_or(!of_type || self.of(at).name == n.name, |of| any(of, at)) as i32;
                }
                if *a == 0 { c == *b } else { (c - b) % a == 0 && (c - b) / a >= 0 }
            }
            Simple::Only { of_type } => {
                let same = |i: Id| !of_type || self.of(i).name == n.name;
                n.parent == NONE || self.elements(n.parent).filter(|i| same(*i)).count() == 1
            }
            Simple::Link => matches!(&*n.name, "a" | "area") && self.attr(e, "href").is_some(),
            Simple::Checked => self.ticked(e),
            Simple::Enabled(on) => matches!(&*n.name, "input" | "button" | "select" | "textarea" | "option" | "optgroup" | "fieldset") && self.attr(e, "disabled").is_none() == *on,
            Simple::Lang(l) => {
                let mut at = e;
                while at != NONE {
                    if let Some(have) = self.attr(at, "lang") {
                        let have = have.to_ascii_lowercase();
                        return l.iter().any(|l| have.strip_prefix(&**l).is_some_and(|r| r.is_empty() || r.starts_with('-')) || &**l == "*");
                    }
                    at = self.of(at).parent;
                }
                false
            }
            Simple::Dir(rtl) => {
                let mut at = e;
                while at != NONE {
                    if let Some(d) = self.attr(at, "dir") {
                        return d.eq_ignore_ascii_case("rtl") == *rtl;
                    }
                    at = self.of(at).parent;
                }
                !rtl
            }
            Simple::Is(l) | Simple::Where(l) => any(l, e),
            Simple::Not(l) => !any(l, e),
            Simple::Has(l) => l.iter().any(|(k, s)| {
                let s = std::slice::from_ref(s);
                match k {
                    Comb::Descendant => self.below(e).any(|d| self.is_element(d) && self.matches(s, d, scope)),
                    Comb::Child => self.elements(e).any(|d| self.matches(s, d, scope)),
                    Comb::Next => Some(self.following(e)).is_some_and(|d| d != NONE && self.matches(s, d, scope)),
                    Comb::Later => std::iter::successors(Some(self.following(e)), |d| Some(self.following(*d))).take_while(|d| *d != NONE).any(|d| self.matches(s, d, scope)),
                }
            }),
            Simple::Never => false,
        }
    }

    /// Whether a box is ticked, or an option chosen.
    pub fn ticked(&self, e: Id) -> bool {
        let n = self.of(e);
        match &*n.name {
            "input" => n.on.unwrap_or_else(|| self.attr(e, "checked").is_some()),
            "option" => n.on.unwrap_or_else(|| self.attr(e, "selected").is_some()) || {
                // The first of a list that is closed is chosen when none is.
                let mut s = n.parent;
                while s != NONE && !self.is(s, "select") {
                    s = self.of(s).parent;
                }
                s != NONE && self.attr(s, "multiple").is_none() && {
                    let own = |o: &Id| self.of(*o).on.unwrap_or_else(|| self.attr(*o, "selected").is_some());
                    let l: Vec<Id> = self.below(s).filter(|o| self.is(*o, "option")).collect();
                    l.first() == Some(&e) && !l.iter().any(own)
                }
            },
            _ => false,
        }
    }

    /// The elements in a node that selectors match.
    pub fn find(&self, root: Id, l: &[Selector], first: bool) -> Vec<Id> {
        let test = |e: &Id| self.is_element(*e) && self.matches(l, *e, root);
        if first { self.below(root).find(test).into_iter().collect() } else { self.below(root).filter(test).collect() }
    }
}

pub fn escape(out: &mut String, s: &str, attr: bool) {
    let mut from = 0;
    for (i, c) in s.char_indices() {
        let t = match c {
            '&' => "&amp;",
            '\u{A0}' => "&nbsp;",
            '"' if attr => "&quot;",
            '<' => "&lt;",
            '>' => "&gt;",
            _ => continue,
        };
        out.push_str(&s[from..i]);
        out.push_str(t);
        from = i + c.len_utf8();
    }
    out.push_str(&s[from..]);
}
