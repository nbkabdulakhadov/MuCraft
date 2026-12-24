//! From elements to boxes: which rules are for an element, what its style
//! is, and the boxes that it and what rules add to it make.

use super::color::Color;
use super::css::{Comb, Decl, Import, Media, Selector, Sheet, Simple, Tok, Unit};
use super::fonts::Fonts;
use super::style::*;
use super::value::{Image as Source, Len, Size, Units};
use crate::formats::image_doc::decode_image_file;
use crate::formats::svg::{Css, SvgDocument};
use crate::formats::xml::{self, Element};
use crate::formats::PagedDocument;
use crate::render::image::Image;
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;

/// A picture that takes the place of an element or fills a background.
#[derive(Clone)]
pub enum Picture {
    Raster(Arc<Image>),
    Drawing(Arc<dyn PagedDocument>),
}

/// A picture and its size in pixels, as far as it has one.
#[derive(Clone)]
pub struct Pic {
    pub what: Picture,
    pub w: Option<f32>,
    pub h: Option<f32>,
    pub ratio: Option<f32>,
    /// How deep it goes under the line (formulas).
    pub depth: f32,
}

pub enum Kind {
    Box,
    Text(String),
    Break,
    /// A place where a line may end.
    Chance,
    Picture(Option<Rc<Pic>>),
    /// A box to tick: round, and ticked.
    Check(bool, bool),
    /// The mark of a list item beside it.
    Marker,
    /// A sign of a list, drawn.
    Dot(Dot),
    /// Around the title of a group of fields.
    Legend,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Dot {
    Disc,
    Circle,
    Square,
    /// Of a part that can be opened.
    Closed,
    Open,
}

/// A box to be laid out.
pub struct Node {
    pub style: Rc<Style>,
    pub kind: Kind,
    pub kids: Vec<Node>,
    /// The names by which links find it.
    pub names: Vec<Arc<str>>,
    pub heading: Option<(u8, Arc<str>)>,
    pub span: (u32, u32),
    /// The lines that the cells of a table have together.
    pub shared: Option<Box<super::boxes::Shared>>,
}

impl Node {
    pub fn new(style: Rc<Style>, kind: Kind) -> Node {
        Node { style, kind, kids: Vec::new(), names: Vec::new(), heading: None, span: (1, 1), shared: None }
    }

    /// A box around others that has no element.
    pub fn around(parent: &Style, display: Display, kids: Vec<Node>) -> Node {
        let mut s = parent.child();
        s.own.display = display;
        Node { kids, ..Node::new(Rc::new(s), Kind::Box) }
    }

    pub fn is_block(&self) -> bool {
        matches!(self.kind, Kind::Box | Kind::Picture(_) | Kind::Check(..) | Kind::Dot(_) | Kind::Legend) && !self.style.own.display.inline()
    }

    /// Out of the flow: floats and what is placed.
    pub fn is_out(&self) -> bool {
        self.is_placed() || self.style.own.float != Side::None && !matches!(self.kind, Kind::Text(_))
    }

    pub fn is_placed(&self) -> bool {
        !matches!(self.kind, Kind::Text(_)) && matches!(self.style.own.position, Position::Absolute | Position::Fixed)
    }

    /// Text that shows nothing between blocks.
    pub fn is_blank(&self) -> bool {
        matches!(&self.kind, Kind::Text(t) if self.style.text.collapse && t.chars().all(|c| matches!(c, ' ' | '\n' | '\t' | '\r' | '\u{C}')))
    }
}

// ---------------------------------------------------------------------------
// Elements

struct Item<'a> {
    el: &'a Element,
    tag: &'a str,
    id: Option<&'a str>,
    classes: Vec<&'a str>,
    parent: usize,
    prev: usize,
    next: usize,
    child: usize,
    /// Its place among the children, and among those of its name; and how
    /// many there are.
    index: (u32, u32),
    of: (u32, u32),
}

const NONE: usize = usize::MAX;

pub struct Dom<'a> {
    items: Vec<Item<'a>>,
}

impl<'a> Dom<'a> {
    pub fn new(root: &'a Element) -> Dom<'a> {
        let mut d = Dom { items: Vec::new() };
        d.add(root, NONE);
        (d.items[0].index, d.items[0].of) = ((1, 1), (1, 1));
        d
    }

    fn add(&mut self, el: &'a Element, parent: usize) -> usize {
        let at = self.items.len();
        let tag = el.tag();
        self.items.push(Item {
            el,
            tag,
            id: el.attr("id"),
            classes: el.attr("class").map(|c| c.split_ascii_whitespace().collect()).unwrap_or_default(),
            parent,
            prev: NONE,
            next: NONE,
            child: NONE,
            index: (0, 0),
            of: (0, 0),
        });
        let mut last = NONE;
        let mut kinds: HashMap<&str, u32> = HashMap::new();
        let mut kids = Vec::new();
        for c in el.elements() {
            let k = self.add(c, at);
            self.items[k].prev = last;
            if last == NONE {
                self.items[at].child = k;
            } else {
                self.items[last].next = k;
            }
            last = k;
            let n = kinds.entry(c.tag()).or_default();
            *n += 1;
            self.items[k].index = (kids.len() as u32 + 1, *n);
            kids.push(k);
        }
        for &k in &kids {
            self.items[k].of = (kids.len() as u32, kinds[self.items[k].tag]);
        }
        at
    }

    pub fn len(&self) -> usize {
        self.items.len()
    }

    pub fn matches(&self, s: &Selector, e: usize) -> bool {
        self.part(s, 0, e)
    }

    /// Whether an element is what a part says, and those related to it
    /// what the parts after it say.
    fn part(&self, s: &Selector, i: usize, e: usize) -> bool {
        let Some((simple, comb)) = s.parts.get(i) else { return true };
        if !simple.iter().all(|s| self.simple(s, e)) {
            return false;
        }
        let it = &self.items[e];
        let walk = |mut at: usize, next: &dyn Fn(usize) -> usize| {
            while at != NONE {
                if self.part(s, i + 1, at) {
                    return true;
                }
                at = next(at);
            }
            false
        };
        match comb {
            None => true,
            Some(Comb::Child) => it.parent != NONE && self.part(s, i + 1, it.parent),
            Some(Comb::Next) => it.prev != NONE && self.part(s, i + 1, it.prev),
            Some(Comb::Descendant) => walk(it.parent, &|e| self.items[e].parent),
            Some(Comb::Later) => walk(it.prev, &|e| self.items[e].prev),
        }
    }

    fn simple(&self, s: &Simple, e: usize) -> bool {
        let it = &self.items[e];
        let any = |l: &[Selector]| l.iter().any(|s| self.matches(s, e));
        match s {
            Simple::Any => true,
            Simple::Tag(t) => it.tag.eq_ignore_ascii_case(t),
            Simple::Id(i) => it.id == Some(i),
            Simple::Class(c) => it.classes.contains(&&**c),
            Simple::Attr(n, op, v, plain) => {
                let Some(have) = it.el.attr(n) else { return false };
                let (low, want);
                let (have, v) = if *plain || matches!(&**n, "type" | "align" | "dir" | "valign" | "lang") {
                    (low, want) = (have.to_lowercase(), v.to_lowercase());
                    (&low[..], &want[..])
                } else {
                    (have, &**v)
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
            Simple::Root => it.parent == NONE,
            Simple::Empty => it.el.children.iter().all(|c| matches!(c, xml::Node::Text(t) if t.is_empty())),
            Simple::Nth { a, b, last, of_type, of } => {
                let n = if let Some(of) = of {
                    if !any(of) {
                        return false;
                    }
                    let (mut n, mut at) = (1, e);
                    loop {
                        at = if *last { self.items[at].next } else { self.items[at].prev };
                        if at == NONE {
                            break n;
                        }
                        n += of.iter().any(|s| self.matches(s, at)) as u32;
                    }
                } else {
                    let (i, n) = if *of_type { (it.index.1, it.of.1) } else { (it.index.0, it.of.0) };
                    if *last { n + 1 - i } else { i }
                } as i32;
                if *a == 0 { n == *b } else { (n - b) % a == 0 && (n - b) / a >= 0 }
            }
            Simple::Only { of_type } => if *of_type { it.of.1 == 1 } else { it.of.0 == 1 },
            Simple::Link => matches!(it.tag, "a" | "area") && it.el.attr("href").is_some(),
            Simple::Checked => it.el.attr("checked").is_some() || it.el.attr("selected").is_some(),
            Simple::Enabled(on) => matches!(it.tag, "input" | "button" | "select" | "textarea" | "option" | "fieldset") && it.el.attr("disabled").is_none() == *on,
            Simple::Lang(l) => {
                let mut at = e;
                while at != NONE {
                    if let Some(have) = self.items[at].el.attr("lang") {
                        let have = have.to_ascii_lowercase();
                        return l.iter().any(|l| have.strip_prefix(&**l).is_some_and(|r| r.is_empty() || r.starts_with('-')) || &**l == "*");
                    }
                    at = self.items[at].parent;
                }
                false
            }
            Simple::Dir(rtl) => {
                let mut at = e;
                while at != NONE {
                    if let Some(d) = self.items[at].el.attr("dir") {
                        return d.eq_ignore_ascii_case("rtl") == *rtl;
                    }
                    at = self.items[at].parent;
                }
                !rtl
            }
            Simple::Is(l) | Simple::Where(l) => any(l),
            Simple::Not(l) => !any(l),
            Simple::Has(l) => l.iter().any(|(k, s)| match k {
                Comb::Descendant => self.below(e, &|d| self.matches(s, d)),
                Comb::Child => self.after(it.child).any(|d| self.matches(s, d)),
                Comb::Next => it.next != NONE && self.matches(s, it.next),
                Comb::Later => self.after(it.next).any(|d| self.matches(s, d)),
            }),
            Simple::Never => false,
        }
    }

    /// An element and its siblings after it.
    fn after(&self, e: usize) -> impl Iterator<Item = usize> + '_ {
        std::iter::successors(Some(e).filter(|e| *e != NONE), |e| Some(self.items[*e].next).filter(|e| *e != NONE))
    }

    fn below(&self, e: usize, test: &dyn Fn(usize) -> bool) -> bool {
        // Elements are in the order of the document.
        let mut end = e;
        while end != NONE && self.items[end].next == NONE {
            end = self.items[end].parent;
        }
        let end = if end == NONE { self.items.len() } else { self.items[end].next };
        (e + 1..end).any(test)
    }
}

// ---------------------------------------------------------------------------
// Rules by what they ask of the last element

#[derive(Default)]
struct Index {
    ids: HashMap<Rc<str>, Vec<u32>>,
    classes: HashMap<Rc<str>, Vec<u32>>,
    tags: HashMap<Rc<str>, Vec<u32>>,
    rest: Vec<u32>,
}

impl Index {
    fn new(s: &Sheet) -> Index {
        let mut x = Index::default();
        for (i, r) in s.rules.iter().enumerate() {
            let i = i as u32;
            let last = &r.sel.parts[0].0;
            let id = last.iter().find_map(|s| if let Simple::Id(n) = s { Some(n) } else { None });
            let class = last.iter().find_map(|s| if let Simple::Class(n) = s { Some(n) } else { None });
            let tag = last.iter().find_map(|s| if let Simple::Tag(n) = s { Some(n) } else { None });
            match (id, class, tag) {
                (Some(n), ..) => x.ids.entry(n.clone()).or_default().push(i),
                (_, Some(n), _) => x.classes.entry(n.clone()).or_default().push(i),
                (_, _, Some(n)) => x.tags.entry(n.clone()).or_default().push(i),
                _ => x.rest.push(i),
            }
        }
        x
    }
}

/// What reads the files that a page names.
pub type Load<'a> = &'a (dyn Fn(&str) -> Option<Vec<u8>> + Sync);

pub struct Maker<'a> {
    pub dom: &'a Dom<'a>,
    sheets: [(Sheet, Index); 2],
    pub fonts: &'a Fonts<'a>,
    load: Load<'a>,
    /// What addresses in the page start from, and its name in a book.
    pub path: String,
    media: Media,
    rem: f32,
    counters: Vec<(Rc<str>, i32)>,
    /// Where those start that the children of the open element make.
    level: usize,
    quotes: usize,
    pics: RefCell<HashMap<String, Option<Rc<Pic>>>>,
    /// The sheets as drawings in the page take them.
    css: Arc<Css>,
    depth: u32,
    styles: Styles,
    /// Laid out as old browsers did.
    old: bool,
    /// Without the styles of elements.
    pub plain: bool,
    /// The element whose place is asked for.
    pub pick: Option<usize>,
    /// Elements get names that say which node of a script each is, and
    /// their styles are kept.
    pub marks: Option<HashMap<u32, Rc<Style>>>,
    /// What scripts have drawn, by the nodes.
    pub drawings: Option<&'a HashMap<u32, Arc<dyn PagedDocument>>>,
}

/// The attribute that says which node of a script an element is; names of
/// boxes with that number start with it, too.
pub const MARK: char = '\u{1}';

/// The sheet of the browser itself.
const BROWSER: &str = include_str!("html.css");

impl<'a> Maker<'a> {
    #[allow(clippy::too_many_arguments)]
    pub fn new(dom: &'a Dom<'a>, browser: &str, author: Sheet, css: Arc<Css>, fonts: &'a Fonts<'a>, load: Load<'a>, path: &str, media: Media, quirks: u8) -> Maker<'a> {
        let mut own = Sheet::default();
        let none: Import = &|_| None;
        own.add(BROWSER, &media, none);
        own.add(browser, &media, none);
        if quirks > 1 {
            own.add("table { font-size: initial; font-weight: initial; font-style: initial; font-variant: initial; line-height: initial; white-space: initial; text-align: initial }", &media, none);
        }
        let sheets = [own, author].map(|s| {
            let x = Index::new(&s);
            (s, x)
        });
        Maker { dom, sheets, fonts, load, path: path.into(), media, rem: 16.0, counters: Vec::new(), level: 0, quotes: 0, pics: RefCell::default(), css, depth: 0, styles: Styles::default(), old: quirks > 1, plain: false, pick: None, marks: None, drawings: None }
    }

    /// The declarations for an element (or for a part that rules add to
    /// it), the strongest last.
    fn cascade(&self, e: usize, pseudo: Option<&str>) -> Vec<(Decl, bool)> {
        let it = &self.dom.items[e];
        // Origin and importance, layer, weight, order.
        type Key = (u8, u32, (u32, u32, u32), u32);
        let mut found: Vec<(Key, &Decl)> = Vec::new();
        for (origin, (sheet, x)) in self.sheets.iter().enumerate() {
            let lower;
            let tag = if it.tag.bytes().any(|b| b.is_ascii_uppercase()) {
                lower = it.tag.to_ascii_lowercase();
                &lower[..]
            } else {
                it.tag
            };
            let lists = [it.id.and_then(|i| x.ids.get(i)), x.tags.get(tag), Some(&x.rest)].into_iter().chain(it.classes.iter().map(|c| x.classes.get(*c)));
            for &r in lists.flatten().flatten() {
                let r = &sheet.rules[r as usize];
                if r.sel.pseudo.as_deref() != pseudo || !self.dom.matches(&r.sel, e) {
                    continue;
                }
                for d in r.decls.iter() {
                    let key = match (origin, d.important) {
                        (0, false) => (0, r.layer, r.sel.weight, r.order),
                        (_, false) => (2, r.layer, r.sel.weight, r.order),
                        // The first layer is the strongest of these.
                        (_, true) if origin == 1 => (4, u32::MAX - r.layer, r.sel.weight, r.order),
                        _ => (6, 0, r.sel.weight, r.order),
                    };
                    found.push((key, d));
                }
            }
        }
        let mut own = Vec::new();
        if pseudo.is_none() {
            let hints = hints(self.dom, e);
            own.extend(hints.into_iter().map(|d| ((1, 0, (0, 0, 0), 0), d)));
            if let Some(s) = it.el.attr("style").filter(|_| !self.plain) {
                own.extend(super::css::declarations(s).into_iter().map(|d| ((if d.important { 5 } else { 3 }, 0, (0, 0, 0), 0), d)));
            }
        }
        let mut all: Vec<(Key, &Decl)> = found;
        all.extend(own.iter().map(|o| (o.0, &o.1)));
        all.sort_by_key(|a| a.0);
        all.into_iter().map(|a| (a.1.clone(), matches!(a.0 .0, 0 | 6))).collect()
    }

    fn style(&self, e: usize, pseudo: Option<&str>, parent: &Style, root: bool) -> Option<Style> {
        let found = self.cascade(e, pseudo);
        let margin = |side: &str| found.iter().rev().find(|d| matches!(&*d.0.name, "margin" | "margin-block") || *d.0.name == *side).is_some_and(|d| d.1);
        // Only text has such a margin after it.
        let usual = (margin("margin-top"), margin("margin-bottom") && matches!(self.dom.items[e].tag, "p" | "pre" | "listing" | "xmp" | "plaintext"));
        let mut decls: Vec<Decl> = found.into_iter().map(|d| d.0).collect();
        if pseudo.is_some_and(|p| matches!(p, "before" | "after")) && !decls.iter().any(|d| &*d.name == "content") {
            return None;
        }
        if pseudo.is_some() && decls.is_empty() {
            return None;
        }
        // Where an animation ends is what stays on paper, or where it starts
        // when it has no end.
        if let Some(d) = decls.iter().rev().find(|d| matches!(&*d.name, "animation" | "animation-name")) {
            let ends = d.value.iter().any(|t| t.is("forwards") || t.is("both")) || decls.iter().any(|d| &*d.name == "animation-fill-mode" && d.value.iter().any(|t| t.is("forwards") || t.is("both")));
            let endless = d.value.iter().any(|t| t.is("infinite")) || decls.iter().any(|d| &*d.name == "animation-iteration-count" && d.value.iter().any(|t| t.is("infinite")));
            let frames = d.value.iter().filter_map(|t| t.ident()).find_map(|n| self.sheets[1].0.frames.get(n));
            if let (true, Some(f)) = (ends || endless, frames) {
                decls.extend(f[!endless as usize].iter().cloned());
            }
        }
        let mut s = parent.start();
        let el = self.dom.items[e].el;
        let attr = |n: &str| el.attr(n).map(String::from);
        let metrics = |f: &Font| self.fonts.units(f);
        let c = Context { rem: self.rem, vw: self.media.width, vh: self.media.height, metrics: &metrics, attr: &attr };
        let list: Vec<&Decl> = decls.iter().collect();
        s.apply(&list, parent, &c);
        s.settle(root);
        // What is in a grid or a flexible box can be over others as it is.
        if s.own.z.is_some() && s.own.position == Position::Static && matches!(parent.own.display, Display::Flex | Display::InlineFlex | Display::Grid | Display::InlineGrid) {
            s.own.position = Position::Relative;
            s.own.inset = Default::default();
        }
        s.own.usual = usual;
        if let Some(l) = el.attr("lang") {
            s.text.lang = l.to_ascii_lowercase().into();
        }
        Some(s)
    }

    /// The boxes of the whole page.
    pub fn make(&mut self) -> Node {
        let start = Style::root();
        let root = self.style(0, None, &start, true).unwrap_or_else(|| start.child());
        self.rem = root.text.font.size;
        let mut v = Vec::new();
        self.element(0, &start, &mut v);
        v.into_iter().find(|n| matches!(n.kind, Kind::Box)).unwrap_or_else(|| Node::around(&start, Display::Block, Vec::new()))
    }

    /// The sheets of the page itself.
    pub fn into_sheet(self) -> (Sheet, Arc<Css>) {
        let [_, (sheet, _)] = self.sheets;
        (sheet, self.css)
    }

    /// The margins and the paper that the sheets ask for.
    pub fn sheet(&self) -> &Sheet {
        &self.sheets[1].0
    }

    pub fn units(&self) -> Units {
        Units { em: 16.0, rem: self.rem, ex: 8.0, ch: 8.0, lh: 18.0, vw: self.media.width, vh: self.media.height, color: super::color::BLACK }
    }

    /// The address that a link leads to: `#` and a place in the book, or
    /// something outside.
    fn target(&self, href: &str) -> Option<Arc<str>> {
        let href = href.trim();
        if href.split_once(':').is_some_and(|(s, _)| s.len() > 1 && s.bytes().all(|c| c.is_ascii_alphanumeric() || matches!(c, b'+' | b'-' | b'.'))) {
            return (!href.to_ascii_lowercase().starts_with("javascript:")).then(|| href.into());
        }
        let (file, id) = href.split_once('#').unwrap_or((href, ""));
        if self.path.starts_with("http") {
            if let Some(u) = crate::util::net::Url::parse(&self.path).ok().and_then(|p| p.join(file)).map(|u| u.to_string()).filter(|u| *u != self.path) {
                return Some(if href.contains('#') { format!("{u}#{id}") } else { u }.into());
            }
        }
        let file = if file.is_empty() { self.path.clone() } else { super::resolve(&self.path, file) };
        (!href.is_empty()).then(|| format!("#{file}#{id}").into())
    }

    pub fn file(&self, src: &str) -> Option<Vec<u8>> {
        super::data_uri(src).or_else(|| (self.load)(&super::resolve(&self.path, src.split('#').next().unwrap_or(src))))
    }

    /// The picture at an address.
    pub fn picture(&self, src: &str) -> Option<Rc<Pic>> {
        if let Some(p) = self.pics.borrow().get(src) {
            return p.clone();
        }
        let p = self.file(src).and_then(|d| self.read_picture(&d)).map(Rc::new);
        self.pics.borrow_mut().insert(src.into(), p.clone());
        p
    }

    fn read_picture(&self, d: &[u8]) -> Option<Pic> {
        let head = &d[..d.len().min(1024)];
        if head.windows(4).any(|w| w == b"<svg") || d.starts_with(b"<?xml") {
            let text = xml::decode_text(d);
            return drawing(xml::parse(&text)?, &Css::new(String::new()), [0, 0, 0], &|_| None);
        }
        let i = decode_image_file(d)?;
        let (w, h) = (i.w.max(1) as f32, i.h.max(1) as f32);
        Some(Pic { what: Picture::Raster(Arc::new(i)), w: Some(w), h: Some(h), ratio: Some(w / h), depth: 0.0 })
    }

    fn counter(&mut self, name: &Rc<str>, v: i32, from: usize) {
        // One of the same parent is the same counter.
        match self.counters[from..].iter().position(|c| c.0 == *name) {
            Some(i) => self.counters[from + i].1 = v,
            None => self.counters.push((name.clone(), v)),
        }
    }

    /// Counts what an element says; `from` is where the counters start that
    /// its siblings made.
    fn count(&mut self, s: &Style, from: usize) {
        for (n, v) in s.own.reset.iter() {
            self.counter(n, *v, from);
        }
        for (n, v) in s.own.increment.iter() {
            match self.counters.iter().rposition(|c| c.0 == *n) {
                Some(i) => self.counters[i].1 = self.counters[i].1.saturating_add(*v),
                None => self.counter(n, *v, from),
            }
        }
        for (n, v) in s.own.set.iter() {
            match self.counters.iter().rposition(|c| c.0 == *n) {
                Some(i) => self.counters[i].1 = *v,
                None => self.counter(n, *v, from),
            }
        }
    }

    fn element(&mut self, e: usize, parent: &Style, out: &mut Vec<Node>) {
        crate::util::stop::check();
        if self.depth > super::DEEP {
            return;
        }
        let Some(mut s) = self.style(e, None, parent, e == 0) else { return };
        if let Some(m) = &mut self.marks {
            if let Some(id) = self.dom.items[e].el.attr("\u{1}").and_then(|i| i.parse().ok()) {
                m.insert(id, Rc::new(s.clone()));
            }
        }
        if s.own.display == Display::None {
            return;
        }
        let dom = self.dom;
        let it = &dom.items[e];
        let el = it.el;
        if it.tag == "a" || it.tag == "area" {
            s.text.link = el.attr("href").and_then(|h| self.target(h)).or(s.text.link);
        }
        let from = self.level;
        let list = matches!(it.tag, "ol" | "ul" | "menu" | "dir");
        if list {
            let start = el.attr("start").and_then(|v| v.trim().parse::<i32>().ok());
            let first = if el.attr("reversed").is_some() {
                let n = dom.after(it.child).filter(|c| dom.items[*c].tag == "li").count() as i32;
                start.unwrap_or(n).saturating_add(1)
            } else {
                start.unwrap_or(1).saturating_sub(1)
            };
            // A rule may say more counters, or this one itself.
            if !s.own.reset.iter().any(|r| &*r.0 == "list-item") {
                let mut v = s.own.reset.to_vec();
                v.push(("list-item".into(), first));
                s.own.reset = v.into();
            }
        }
        if s.own.display == Display::ListItem && it.tag != "summary" && !s.own.increment.iter().any(|i| &*i.0 == "list-item") {
            let back = it.parent != NONE && self.dom.items[it.parent].el.attr("reversed").is_some();
            let mut v = s.own.increment.to_vec();
            v.push(("list-item".into(), if back { -1 } else { 1 }));
            s.own.increment = v.into();
            if let Some(v) = el.attr("value").and_then(|v| v.trim().parse().ok()) {
                let mut l = s.own.set.to_vec();
                l.push(("list-item".into(), v));
                s.own.set = l.into();
            }
        }
        self.count(&s, from);
        // The background of the page and its body is drawn elsewhere, so no
        // other box may pass for them.
        let s = if self.depth < 2 { Rc::new(s) } else { self.styles.one(s) };
        let mut n = Node::new(s.clone(), Kind::Box);
        let id = it.id.or_else(|| el.attr("name").filter(|_| it.tag == "a"));
        if let Some(id) = id.filter(|i| !i.is_empty()) {
            n.names.push(format!("{}#{id}", self.path).into());
        }
        if self.marks.is_some() {
            if let Some(id) = el.attr("\u{1}") {
                n.names.push(format!("{MARK}{id}").into());
            }
        }
        if self.pick == Some(e) {
            n.names.push(super::paint::PICK.into());
        }
        if let Some(l) = it.tag.strip_prefix('h').and_then(|l| l.parse::<u8>().ok()).filter(|l| (1..=6).contains(l)) {
            let t = el.text().split_whitespace().collect::<Vec<_>>().join(" ");
            if !t.is_empty() {
                n.heading = Some((l, t.into()));
            }
        }
        let number = |a: &str| el.attr(a).and_then(|v| v.trim().parse::<u32>().ok());
        if matches!(it.tag, "td" | "th") {
            n.span = (number("colspan").unwrap_or(1).clamp(1, 1000), number("rowspan").unwrap_or(1).min(65534));
        } else if matches!(it.tag, "col" | "colgroup") {
            n.span.0 = number("span").unwrap_or(1).clamp(1, 1000);
        }
        let mine = self.counters.len();
        self.level = mine;
        self.depth += 1;
        self.fill(e, &s, &mut n);
        self.depth -= 1;
        self.counters.truncate(mine);
        self.level = from;
        if let Some(l) = &s.own.content {
            // An element whose content is a picture.
            if let [Content::Image(Source::Url(u))] = &l[..] {
                n.kind = Kind::Picture(self.picture(u));
                n.kids.clear();
            }
        }
        if s.own.display == Display::Contents && matches!(n.kind, Kind::Box) {
            out.append(&mut n.kids);
        } else {
            out.push(n);
        }
    }

    /// A picture that is not there: its text, with a sign before it.
    fn missing(&self, el: &Element, named: bool, inline: bool, n: &mut Node) {
        let mut s = (*n.style).clone();
        let alt = el.attr("alt");
        let text = alt.or(el.attr("title")).unwrap_or("");
        let given = |v: &Size| matches!(v, Size::Len(_));
        let size = (given(&s.own.width), given(&s.own.height));
        // One whose size is known keeps it.
        let boxed = if self.old { size.0 || size.1 } else { size.0 && size.1 && alt.is_none_or(str::is_empty) };
        let child = |s: &Style, f: &dyn Fn(&mut Own)| {
            let mut c = s.child();
            f(&mut c.own);
            Rc::new(c)
        };
        let mut sign = !text.is_empty() || alt.is_none() && named;
        if boxed {
            if !size.0 {
                s.own.width = s.own.height.clone();
            }
            if !size.1 {
                s.own.height = s.own.width.clone();
            }
            let small = |v: &Size| matches!(v, Size::Len(Len::Px(v)) if *v < 18.0);
            sign &= !small(&s.own.width) && !small(&s.own.height);
            s.own.hidden = true;
        } else if inline {
            (s.own.width, s.own.height) = (Size::Auto, Size::Auto);
        }
        let mut kids = Vec::new();
        if sign {
            let style = child(&s, &|o| {
                (o.display, o.float) = (Display::Block, Side::Left);
                (o.width, o.height) = (Size::Len(Len::Px(16.0)), Size::Len(Len::Px(16.0)));
            });
            let sign = drawing(xml::parse(SIGN).unwrap_or_default(), &Css::new(String::new()), [0, 0, 0], &|_| None);
            kids.push(Node::new(style, Kind::Picture(sign.map(Rc::new))));
        }
        if !text.is_empty() {
            kids.push(Node::new(child(&s, &|_| {}), Kind::Text(text.into())));
        }
        if boxed {
            let whole = Size::Len(Len::Pct(1.0));
            let style = child(&s, &|o| {
                o.display = Display::Block;
                (o.width, o.height) = (whole.clone(), whole.clone());
                (o.border_box, o.border, o.pens) = (true, [1.0; 4], [Pen::Solid; 4]);
                o.border_colors = [Some([192, 192, 192, 255]); 4];
                o.padding = std::array::from_fn(|_| Len::Px(1.0));
            });
            kids = vec![Node { kids, ..Node::new(style, Kind::Box) }];
        }
        n.style = Rc::new(s);
        n.kids = kids;
    }

    /// What is in an element.
    fn fill(&mut self, e: usize, s: &Rc<Style>, n: &mut Node) {
        let dom = self.dom;
        let it = &dom.items[e];
        let el = it.el;
        match it.tag {
            "br" => {
                n.kind = Kind::Break;
                return;
            }
            "wbr" => {
                n.kind = Kind::Chance;
                return;
            }
            "img" | "image" | "embed" | "object" | "video" | "input" if it.tag != "input" || el.attr("type").is_some_and(|t| t.eq_ignore_ascii_case("image")) => {
                let src = self.source(e);
                let pic = src.as_deref().and_then(|s| self.picture(s));
                let inline = s.own.display == Display::Inline;
                if inline {
                    let mut b = (**s).clone();
                    b.own.display = Display::InlineBlock;
                    n.style = Rc::new(b);
                }
                if pic.is_none() && matches!(it.tag, "img" | "image" | "input") && self.media.print {
                    self.missing(el, src.is_some(), inline, n);
                    return;
                }
                if pic.is_none() && it.tag == "object" {
                    // What it has for those who cannot show it.
                    self.children(e, s, n);
                    return;
                }
                if pic.is_none() && it.tag != "video" {
                    if let Some(alt) = el.attr("alt").filter(|a| !a.is_empty()) {
                        n.kids.push(Node::new(Rc::new(s.child()), Kind::Text(alt.into())));
                        return;
                    }
                }
                n.kind = Kind::Picture(pic);
                return;
            }
            "svg" => {
                let resolve = |href: &str| self.file(href);
                let c = s.text.color;
                n.kind = Kind::Picture(drawing(el.clone(), &self.css, [c[0], c[1], c[2]], &resolve).map(Rc::new));
                return;
            }
            "math" => {
                n.kind = Kind::Picture(super::formula(el, s).map(Rc::new));
                return;
            }
            "canvas" | "iframe" | "audio" => {
                let len = |a: &str, d: f32| el.attr(a).and_then(|v| v.trim().trim_end_matches("px").parse().ok()).unwrap_or(d);
                if it.tag == "canvas" {
                    let drawn = self.drawings.zip(el.attr("\u{1}")).and_then(|(d, id)| d.get(&id.parse().ok()?));
                    let what = drawn.map_or_else(|| Picture::Raster(Arc::new(crate::formats::image_from_pixels(1, 1, 4, vec![0; 4]))), |d| Picture::Drawing(d.clone()));
                    let (w, h) = (len("width", 300.0), len("height", 150.0));
                    n.kind = Kind::Picture(Some(Rc::new(Pic { what, w: Some(w), h: Some(h), ratio: Some(w / h.max(1.0)), depth: 0.0 })));
                }
                return;
            }
            "input" => {
                let kind = el.attr("type").unwrap_or("text").to_ascii_lowercase();
                match &kind[..] {
                    "checkbox" | "radio" => n.kind = Kind::Check(kind == "radio", el.attr("checked").is_some()),
                    _ => {
                        let usual = match &kind[..] {
                            "submit" => "Submit",
                            "reset" => "Reset",
                            "file" => "Choose File",
                            _ => "",
                        };
                        let value = el.attr("value").unwrap_or(usual);
                        let hint = value.is_empty().then(|| el.attr("placeholder")).flatten();
                        let shown = match &kind[..] {
                            "password" => "•".repeat(value.chars().count()),
                            "range" | "color" => String::new(),
                            _ => hint.unwrap_or(value).to_string(),
                        };
                        let mut t = s.child();
                        if hint.is_some() {
                            t = self.style(e, Some("placeholder"), s, false).unwrap_or(t);
                            if t.text.color == s.text.color {
                                t.text.color = [117, 117, 117, 255];
                            }
                        }
                        // Without text it still has a line.
                        let shown = if shown.is_empty() { "\u{200B}".into() } else { shown };
                        n.kids.push(Node::new(Rc::new(t), Kind::Text(shown)));
                    }
                }
                return;
            }
            "textarea" => {
                let t = el.text();
                let t = t.strip_prefix('\n').unwrap_or(&t);
                let hint = if t.is_empty() { el.attr("placeholder") } else { None };
                let mut st = s.child();
                if hint.is_some() {
                    st.text.color = [117, 117, 117, 255];
                }
                n.kids.push(Node::new(Rc::new(st), Kind::Text(hint.unwrap_or(t).into())));
                return;
            }
            "select" if el.attr("multiple").is_none() => {
                let mut options = Vec::new();
                fn walk<'e>(e: &'e Element, out: &mut Vec<&'e Element>) {
                    for c in e.elements() {
                        if c.tag() == "option" { out.push(c) } else { walk(c, out) }
                    }
                }
                walk(el, &mut options);
                let chosen = options.iter().find(|o| o.attr("selected").is_some()).or(options.first());
                let name = |o: &Element| o.attr("label").map_or_else(|| o.text().split_whitespace().collect::<Vec<_>>().join(" "), String::from);
                let line = |t: String, seen: bool| {
                    let mut b = s.child();
                    b.own.display = Display::Block;
                    if !seen {
                        // The others only make it as wide as they are.
                        (b.own.height, b.own.hidden, b.text.visible) = (Size::Len(Len::Px(0.0)), true, false);
                    }
                    Node { kids: vec![Node::new(Rc::new(b.child()), Kind::Text(t))], ..Node::new(Rc::new(b), Kind::Box) }
                };
                n.kids.push(line(chosen.map_or(String::new(), |o| name(o)), true));
                n.kids.extend(options.iter().take(400).map(|o| line(name(o), false)));
                // The arrow.
                let arrow = r#"<svg xmlns="http://www.w3.org/2000/svg" width="10" height="10" viewBox="0 0 10 10"><path d="M1.5 3l3.5 3.8L8.500 3" stroke="black" stroke-width="2" fill="none"/></svg>"#;
                let mut p = s.child();
                (p.own.display, p.own.position) = (Display::Block, Position::Absolute);
                p.own.inset = [Size::Len(Len::Pct(0.5)), Size::Len(Len::Px(3.0)), Size::Auto, Size::Auto];
                p.own.margin[0] = Size::Len(Len::Px(-5.0));
                n.kids.push(Node::new(Rc::new(p), Kind::Picture(self.read_picture(arrow.as_bytes()).map(Rc::new))));
                return;
            }
            "progress" | "meter" => {
                let get = |a: &str, d: f32| el.attr(a).and_then(|v| v.trim().parse::<f32>().ok()).unwrap_or(d);
                let (min, max) = (get("min", 0.0), get("max", 1.0));
                let part = if max > min { ((get("value", 0.0) - min) / (max - min)).clamp(0.0, 1.0) } else { 0.0 };
                let mut b = s.child();
                (b.own.display, b.own.width, b.own.height) = (Display::Block, Size::Len(Len::Pct(part)), Size::Len(Len::Pct(1.0)));
                b.own.back = if it.tag == "meter" { [16, 124, 16, 255] } else { [0, 117, 255, 255] };
                n.kids.push(Node::new(Rc::new(b), Kind::Box));
                return;
            }
            _ => {}
        }
        if s.own.display == Display::ListItem {
            self.marker(e, s, n);
        }
        self.added(e, "before", s, n);
        if it.tag == "details" && el.attr("open").is_none() {
            // Only the summary is seen.
            let first = self.dom.after(it.child).find(|c| self.dom.items[*c].tag == "summary");
            match first {
                Some(c) => self.element(c, s, &mut n.kids),
                None => n.kids.push(Node::new(Rc::new(s.child()), Kind::Text("▸ Details".into()))),
            }
        } else {
            self.children(e, s, n);
        }
        self.added(e, "after", s, n);
        if it.tag == "fieldset" {
            if let Some(i) = self.dom.after(it.child).next().filter(|c| self.dom.items[*c].tag == "legend").and(n.kids.iter().position(|k| matches!(k.kind, Kind::Box))) {
                let l = n.kids.remove(i);
                let around = Node { kids: vec![l], ..Node::new(Rc::new({ let mut b = s.child(); b.own.display = Display::Block; b }), Kind::Legend) };
                n.kids.insert(0, around);
            }
        }
        if let Some(f) = self.style(e, Some("first-letter"), s, false).filter(|_| s.own.display != Display::Inline) {
            first_letter(&mut n.kids, &Rc::new(f));
        }
    }

    fn children(&mut self, e: usize, s: &Rc<Style>, n: &mut Node) {
        let dom = self.dom;
        let it = &dom.items[e];
        let mut next = it.child;
        let text = self.styles.child(s);
        for c in &it.el.children {
            match c {
                xml::Node::Text(t) if !t.is_empty() => n.kids.push(Node::new(text.clone(), Kind::Text(t.clone()))),
                xml::Node::Text(_) => {}
                xml::Node::Element(_) => {
                    let at = next;
                    next = self.dom.items[at].next;
                    self.element(at, s, &mut n.kids);
                }
            }
        }
    }

    /// The address of the picture of an element: the best of several.
    fn source(&self, e: usize) -> Option<String> {
        let it = &self.dom.items[e];
        let best = |set: &str| -> Option<String> {
            // The one that is large enough for print.
            let mut v: Vec<(f32, &str)> = Vec::new();
            for c in set.split(", ").flat_map(|c| c.split(",\n")) {
                let mut p = c.split_whitespace();
                let u = p.next()?.trim_end_matches(',');
                let d = p.next().map_or(1.0, |d| {
                    let n: f32 = d[..d.len() - 1].parse().unwrap_or(1.0);
                    if d.ends_with('w') { n / 700.0 } else { n }
                });
                v.push((d, u));
            }
            v.sort_by(|a, b| a.0.total_cmp(&b.0));
            v.iter().find(|v| v.0 >= 1.0).or(v.last()).map(|v| v.1.to_string())
        };
        if it.parent != NONE && self.dom.items[it.parent].tag == "picture" {
            for c in self.dom.after(self.dom.items[it.parent].child).filter(|c| self.dom.items[*c].tag == "source") {
                let s = self.dom.items[c].el;
                if s.attr("media").is_some_and(|m| !super::css::applies(m, &self.media)) {
                    continue;
                }
                let found = s.attr("srcset").and_then(best);
                if found.as_ref().is_some_and(|f| self.picture(f).is_some()) {
                    return found;
                }
            }
        }
        let a = |n| it.el.attr(n).filter(|v: &&str| !v.trim().is_empty());
        let set = a("srcset").and_then(best).filter(|s| self.picture(s).is_some());
        set.or_else(|| a("src").or(a("data")).or(a("href")).or(a("poster")).map(|s| s.trim().to_string()))
    }

    /// The text of `content`, as boxes.
    fn contents(&mut self, list: &[Content], s: &Rc<Style>, out: &mut Vec<Node>) {
        let usual = || -> Rc<[(Rc<str>, Rc<str>)]> { quotes(&s.text.lang) };
        let mut text = String::new();
        for c in list {
            match c {
                Content::Text(t) => text.push_str(t),
                Content::Counter(n, sep, style) => {
                    let all: Vec<i32> = self.counters.iter().filter(|c| c.0 == *n).map(|c| c.1).collect();
                    let one = |v: i32| self.number(v, style);
                    match sep {
                        Some(sep) if !all.is_empty() => text.push_str(&all.iter().map(|v| one(*v)).collect::<Vec<_>>().join(sep)),
                        _ => text.push_str(&one(all.last().copied().unwrap_or(0))),
                    }
                }
                Content::Open | Content::Close | Content::NoOpen | Content::NoClose => {
                    let q = s.text.quotes.clone().unwrap_or_else(usual);
                    let close = matches!(c, Content::Close | Content::NoClose);
                    if close {
                        self.quotes = self.quotes.saturating_sub(1);
                    }
                    if let (Some(q), Content::Open | Content::Close) = (q.get(self.quotes.min(q.len().max(1) - 1)), c) {
                        text.push_str(if close { &q.1 } else { &q.0 });
                    }
                    if !close {
                        self.quotes += 1;
                    }
                }
                Content::Image(i) => {
                    if !text.is_empty() {
                        out.push(Node::new(s.clone(), Kind::Text(std::mem::take(&mut text))));
                    }
                    if let Source::Url(u) = i {
                        let mut p = s.child();
                        p.own.display = Display::InlineBlock;
                        out.push(Node::new(Rc::new(p), Kind::Picture(self.picture(u))));
                    }
                }
                Content::Target(..) => {}
            }
        }
        if !text.is_empty() {
            out.push(Node::new(s.clone(), Kind::Text(text)));
        }
    }

    /// The same where these counters are, outside of the document.
    pub fn words(&mut self, list: &[Content], s: &Rc<Style>, counters: Vec<(Rc<str>, i32)>) -> Vec<Node> {
        let mut out = Vec::new();
        (self.counters, self.quotes) = (counters, 0);
        self.contents(list, s, &mut out);
        out
    }

    /// A box that a rule adds before or after what is in an element.
    fn added(&mut self, e: usize, which: &str, parent: &Rc<Style>, n: &mut Node) {
        let Some(s) = self.style(e, Some(which), parent, false) else { return };
        let Some(list) = s.own.content.clone().filter(|_| s.own.display != Display::None) else { return };
        if list.is_empty() && s.own.content.as_ref().is_some_and(|c| c.is_empty()) && !matches!(self.cascade(e, Some(which)).iter().rev().find(|d| &*d.0.name == "content").map(|d| &d.0.value[..]), Some([Tok::Str(_)])) {
            return;
        }
        self.count(&s, self.level);
        let s = Rc::new(s);
        let mut b = Node::new(s.clone(), Kind::Box);
        let inner = Rc::new(s.child());
        self.contents(&list, &inner, &mut b.kids);
        n.kids.push(b);
    }

    /// A number in the way that a style for lists writes it.
    pub fn number(&self, v: i32, style: &str) -> String {
        if let Some(d) = self.sheets[1].0.counters.get(style) {
            let get = |n: &str| d.iter().rev().find(|d| &*d.name == n).map(|d| &d.value);
            let word = |t: &Tok| match t {
                Tok::Str(s) | Tok::Ident(s) => s.to_string(),
                _ => String::new(),
            };
            let symbols: Vec<String> = get("symbols").map(|v| v.iter().map(word).collect()).unwrap_or_default();
            if !symbols.is_empty() {
                let system = get("system").and_then(|s| s.first().map(word)).unwrap_or_default();
                let n = symbols.len() as i32;
                return match &system[..] {
                    "cyclic" | "" => symbols[(v - 1).rem_euclid(n) as usize].clone(),
                    "fixed" | "additive" if (1..=n).contains(&v) => symbols[v as usize - 1].clone(),
                    "symbolic" if v > 0 => symbols[((v - 1) % n) as usize].repeat(((v - 1) / n + 1) as usize),
                    "alphabetic" if v > 0 => digits(v, n, &|i| symbols[i as usize].clone(), true),
                    "numeric" if v >= 0 => digits(v, n, &|i| symbols[i as usize].clone(), false),
                    _ => v.to_string(),
                };
            }
        }
        number(v, style)
    }

    /// The mark of a list item.
    fn marker(&mut self, e: usize, s: &Rc<Style>, n: &mut Node) {
        let t = &s.text;
        let mut m = self.style(e, Some("marker"), s, false).unwrap_or_else(|| s.child());
        m.own.display = Display::InlineBlock;
        let list = m.own.content.take();
        (m.own.position, m.own.float) = (Position::Static, Side::None);
        m.text.rules = Rc::new([]);
        m.text.indent = Len::Px(0.0);
        (m.text.collapse, m.text.wrap, m.text.case) = (false, false, Case::None);
        let m = Rc::new(m);
        let mut kids = Vec::new();
        let count = self.counters.iter().rev().find(|c| &*c.0 == "list-item").map_or(0, |c| c.1);
        let plain = Rc::new(m.child());
        if let Some(l) = list {
            self.contents(&l, &plain, &mut kids);
        } else if let Some(pic) = t.marker_image.as_ref().and_then(|i| if let Source::Url(u) = i { self.picture(u) } else { None }) {
            let mut p = m.child();
            p.own.display = Display::InlineBlock;
            p.own.margin[1] = Size::Len(Len::Px(8.0));
            kids.push(Node::new(Rc::new(p), Kind::Picture(Some(pic))));
        } else {
            let dot = match &*t.marker {
                "disc" => Some(Dot::Disc),
                "circle" => Some(Dot::Circle),
                "square" => Some(Dot::Square),
                "disclosure-closed" => Some(Dot::Closed),
                "disclosure-open" => Some(Dot::Open),
                _ => None,
            };
            if let Some(d) = dot {
                // As large and as far away as browsers have them.
                let asc = self.fonts.set(&m.text.font).ascent;
                let off = (asc * 2.0 / 3.0).floor();
                let size = ((off + 1.0) / 2.0).floor();
                let top = 3.0 * (asc - off) / 2.0;
                let mut p = m.child();
                p.own.display = Display::InlineBlock;
                (p.own.width, p.own.height) = (Size::Len(Len::Px(size)), Size::Len(Len::Px(size)));
                let triangle = matches!(d, Dot::Closed | Dot::Open);
                let (size, top) = if triangle { (off + 1.0, asc - off - 1.0) } else { (size, top) };
                if triangle {
                    (p.own.width, p.own.height) = (Size::Len(Len::Px(size)), Size::Len(Len::Px(size)));
                }
                let after = match t.marker_inside {
                    true if triangle => m.text.font.size * 0.4,
                    true => m.text.font.size + 1.0,
                    _ => off + 7.0 - size,
                };
                p.own.margin[if t.rtl { 3 } else { 1 }] = Size::Len(Len::Px(after));
                p.own.valign = VAlign::Raise(Len::Px(asc - top - size));
                kids.push(Node::new(Rc::new(p), Kind::Dot(d)));
            }
            let text = match &*t.marker {
                "none" => return,
                _ if dot.is_some() => String::new(),
                w if w.starts_with('"') => w[1..].to_string(),
                w if is_sign(w) => format!("{} ", number(0, w)),
                w => {
                    let end = if matches!(w, "cjk-ideographic" | "simp-chinese-informal" | "trad-chinese-informal" | "cjk-decimal" | "hiragana" | "katakana" | "hiragana-iroha" | "katakana-iroha") { "、" } else { ". " };
                    self.number(count, w) + end
                }
            };
            if !text.is_empty() {
                kids.push(Node::new(plain, Kind::Text(text)));
            }
        }
        if kids.is_empty() {
            return;
        }
        if t.marker_inside {
            let mut inside = (*m).clone();
            inside.own.display = Display::Inline;
            n.kids.push(Node { kids, ..Node::new(Rc::new(inside), Kind::Box) });
        } else {
            n.kids.push(Node { kids, ..Node::new(m, Kind::Marker) });
        }
    }
}

/// Signs, which are not counted.
pub fn is_sign(w: &str) -> bool {
    matches!(w, "disc" | "circle" | "square" | "disclosure-open" | "disclosure-closed")
}

/// Gives the first letter of the text its own style.
fn first_letter(kids: &mut Vec<Node>, style: &Rc<Style>) -> bool {
    for i in 0..kids.len() {
        if kids[i].is_out() || matches!(kids[i].kind, Kind::Marker) {
            continue;
        }
        if let Kind::Text(t) = &kids[i].kind {
            let start = t.len() - t.trim_start().len();
            if start == t.len() {
                continue;
            }
            // Marks before the letter are part of it.
            let mut end = start;
            for c in t[start..].chars() {
                end += c.len_utf8();
                if c.is_alphanumeric() {
                    break;
                }
            }
            let (first, rest) = (t[start..end].to_string(), t[end..].to_string());
            let old = kids[i].style.clone();
            let letter = Node { kids: vec![Node::new(Rc::new(style.child()), Kind::Text(first))], ..Node::new(style.clone(), Kind::Box) };
            kids.splice(i..i + 1, [letter, Node::new(old, Kind::Text(rest))]);
            return true;
        }
        if matches!(kids[i].kind, Kind::Box) && first_letter(&mut kids[i].kids, style) {
            return true;
        }
        if !matches!(kids[i].kind, Kind::Box) {
            return true;
        }
    }
    false
}

const NAMES: &[&str] = &[
    "viewBox", "preserveAspectRatio", "gradientUnits", "gradientTransform", "patternUnits", "patternContentUnits", "patternTransform", "clipPathUnits", "maskUnits", "maskContentUnits", "markerWidth", "markerHeight",
    "markerUnits", "refX", "refY", "spreadMethod", "stdDeviation", "textLength", "lengthAdjust", "startOffset", "pathLength", "primitiveUnits", "filterUnits", "tableValues", "baseFrequency", "numOctaves", "edgeMode",
    "kernelMatrix", "surfaceScale", "specularConstant", "specularExponent", "diffuseConstant", "xChannelSelector", "yChannelSelector", "attributeName", "repeatCount",
];
const TAGS: &[&str] = &[
    "linearGradient", "radialGradient", "clipPath", "textPath", "foreignObject", "feBlend", "feColorMatrix", "feComponentTransfer", "feComposite", "feConvolveMatrix", "feDiffuseLighting", "feDisplacementMap",
    "feDistantLight", "feDropShadow", "feFlood", "feFuncA", "feFuncB", "feFuncG", "feFuncR", "feGaussianBlur", "feImage", "feMerge", "feMergeNode", "feMorphology", "feOffset", "fePointLight", "feSpecularLighting",
    "feSpotLight", "feTile", "feTurbulence",
];

/// The name of an element of a drawing with its capitals, which HTML does
/// not keep.
pub fn proper_tag(n: &str) -> &str {
    TAGS.iter().find(|t| t.eq_ignore_ascii_case(n)).copied().unwrap_or(n)
}

pub fn proper_attr(n: &str) -> &str {
    NAMES.iter().find(|t| t.eq_ignore_ascii_case(n)).copied().unwrap_or(n)
}

/// Names in drawings as they are written there; HTML makes them small.
fn recase(e: &mut Element) {
    e.name = proper_tag(&e.name).to_string();
    for a in &mut e.attrs {
        a.0 = proper_attr(&a.0).to_string();
    }
    for c in &mut e.children {
        if let xml::Node::Element(c) = c {
            recase(c);
        }
    }
}

/// A drawing in SVG as a picture.
/// The sign of a picture that is missing: a torn sheet with a hill.
const SIGN: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" width="16" height="16" viewBox="0 0 16 16"><path d="M1.5 1.5h8l5 5v2l-3 2.5-2.500-2-3 3-1.500-1-1.500 1.500h-1.500z" fill="#cfe3fb"/><path d="M1.500 12.500c2-4 5-4 7.500-2.500l-3 3-1.500-1-1.500 1.500z" fill="#5ba84a"/><path d="M1.500 14.500v-13h8l5 5v2M9.500 1.500v5h5M1.500 14.500l1.500-1 1.500-1.500 1.500 1 3-3 2.500 2 3-2.500" fill="none" stroke="#8a929b"/></svg>"##;

fn drawing(mut root: Element, css: &Arc<Css>, color: [u8; 3], load: &dyn Fn(&str) -> Option<Vec<u8>>) -> Option<Pic> {
    if root.tag() != "svg" {
        root = root.find("svg")?.clone();
    }
    recase(&mut root);
    let num = |v: &str| -> Option<f32> {
        let t = super::css::tokens(v);
        match t.first()? {
            Tok::Num(v) => Some(*v),
            Tok::Dim(v, Unit::Px) => Some(*v),
            Tok::Dim(v, Unit::Em | Unit::Rem) => Some(v * 16.0),
            _ => None,
        }
    };
    let (w, h) = (root.attr("width").and_then(num), root.attr("height").and_then(num));
    let view: Vec<f32> = root.attr("viewBox").map(|v| v.split(|c: char| c == ',' || c.is_whitespace()).filter_map(|n| n.parse().ok()).collect()).unwrap_or_default();
    let ratio = match (w, h, &view[..]) {
        (Some(w), Some(h), _) if h > 0.0 => Some(w / h),
        (_, _, [_, _, w, h]) if *w > 0.0 && *h > 0.0 => Some(w / h),
        _ => None,
    };
    // It fills what it is drawn in.
    let size = match (w, h, ratio) {
        (Some(w), Some(h), _) => (w, h),
        (Some(w), _, Some(r)) => (w, w / r),
        (_, Some(h), Some(r)) => (h * r, h),
        (_, _, Some(r)) => (300.0, 300.0 / r),
        _ => (w.unwrap_or(300.0), h.unwrap_or(150.0)),
    };
    root.attrs.retain(|a| a.0 != "width" && a.0 != "height");
    root.attrs.push(("width".into(), size.0.to_string()));
    root.attrs.push(("height".into(), size.1.to_string()));
    let d = SvgDocument::of(root, css, color, load).ok()?;
    Some(Pic { what: Picture::Drawing(d.into()), w, h, ratio, depth: 0.0 })
}

/// What attributes of old HTML say in the words of CSS.
fn hints(dom: &Dom, e: usize) -> Vec<Decl> {
    let it = &dom.items[e];
    let el = it.el;
    if el.attrs.is_empty() && !matches!(it.tag, "td" | "th" | "tr") {
        return Vec::new();
    }
    let mut v = Vec::new();
    let mut add = |n: &str, t: Vec<Tok>| v.push(Decl { name: n.into(), value: t.into(), important: false, vars: false });
    let len = |s: &str| -> Option<Vec<Tok>> {
        let s = s.trim();
        let n = s.find(|c: char| !(c.is_ascii_digit() || c == '.')).unwrap_or(s.len());
        let f: f32 = s[..n].parse().ok()?;
        Some(vec![if s[n..].trim_start().starts_with('%') { Tok::Pct(f / 100.0) } else { Tok::Dim(f, Unit::Px) }])
    };
    let color = |s: &str| -> Option<Vec<Tok>> {
        let t = super::css::tokens(s.trim());
        let ok = |t: &[Tok]| t.len() == 1 && super::color::parse(&t[0], [0; 4]).is_some();
        if ok(&t) {
            return Some(t);
        }
        // Numbers without their sign.
        let t = vec![Tok::Hash(s.trim().trim_start_matches('#').into())];
        ok(&t).then_some(t)
    };
    let ident = |s: &str| vec![Tok::Ident(s.to_ascii_lowercase().into())];
    let sized = matches!(it.tag, "img" | "svg" | "video" | "canvas" | "iframe" | "embed" | "object" | "table" | "td" | "th" | "col" | "colgroup" | "hr" | "input" | "marquee" | "image");
    let a = |n: &str| el.attr(n).filter(|v| !v.trim().is_empty());
    if sized && it.tag != "svg" {
        if let Some(t) = a("width").and_then(len).filter(|_| it.tag != "input" || a("type") == Some("image")) {
            add("width", t);
        }
    }
    if sized && it.tag != "svg" || it.tag == "tr" {
        if let Some(t) = a("height").and_then(len) {
            add("height", t);
        }
    }
    if let Some(c) = a("bgcolor").and_then(color) {
        add("background-color", c);
    }
    if let Some(u) = a("background").filter(|_| matches!(it.tag, "body" | "table" | "td" | "th" | "tr")) {
        add("background-image", vec![Tok::Url(u.into())]);
    }
    if let Some(al) = a("align") {
        let al = al.trim().to_ascii_lowercase();
        match (it.tag, &al[..]) {
            ("img" | "table" | "object" | "iframe" | "embed", "left" | "right") => add("float", ident(&al)),
            ("table", "center") => {
                add("margin-left", ident("auto"));
                add("margin-right", ident("auto"));
            }
            ("img" | "object" | "embed" | "input", "top" | "middle" | "bottom" | "absmiddle" | "texttop") => {
                add("vertical-align", ident(match &al[..] {
                    "absmiddle" => "middle",
                    "texttop" => "text-top",
                    "bottom" => "baseline",
                    o => o,
                }));
            }
            ("hr", "left") => add("margin-left", vec![Tok::Num(0.0)]),
            ("hr", "right") => add("margin-right", vec![Tok::Num(0.0)]),
            ("hr" | "img" | "table" | "legend", _) => {}
            ("caption", "bottom") => add("caption-side", ident("bottom")),
            (_, "center" | "middle") => add("text-align", ident("-webkit-center")),
            (_, "left" | "right") => add("text-align", ident(&format!("-webkit-{al}"))),
            (_, "justify") => add("text-align", ident("justify")),
            _ => {}
        }
    }
    if let Some(va) = a("valign").filter(|_| matches!(it.tag, "td" | "th" | "tr" | "tbody" | "thead" | "tfoot")) {
        add("vertical-align", ident(va.trim()));
    }
    if a("nowrap").is_some() || el.attr("nowrap").is_some() && matches!(it.tag, "td" | "th") {
        add("white-space", ident("nowrap"));
    }
    match it.tag {
        "font" | "basefont" => {
            if let Some(c) = a("color").and_then(color) {
                add("color", c);
            }
            if let Some(f) = a("face") {
                add("font-family", super::css::tokens(f));
            }
            if let Some(s) = a("size") {
                let s = s.trim();
                let n: i32 = s.trim_start_matches('+').parse().unwrap_or(3);
                let n = if s.starts_with(['+', '-']) { 3 + n } else { n };
                add("font-size", ident(["x-small", "small", "medium", "large", "x-large", "xx-large", "xxx-large"][(n.clamp(1, 7) - 1) as usize]));
            }
        }
        "body" => {
            if let Some(c) = a("text").and_then(color) {
                add("color", c);
            }
            for (n, sides) in [("marginwidth", ["margin-left", "margin-right"]), ("leftmargin", ["margin-left", "margin-right"]), ("marginheight", ["margin-top", "margin-bottom"]), ("topmargin", ["margin-top", "margin-bottom"])] {
                if let Some(l) = a(n).and_then(len) {
                    sides.iter().for_each(|s| add(s, l.clone()));
                }
            }
        }
        "img" | "object" | "embed" => {
            if let Some(l) = a("border").and_then(len) {
                add("border-width", l);
                add("border-style", ident("solid"));
            }
            for (n, sides) in [("hspace", ["margin-left", "margin-right"]), ("vspace", ["margin-top", "margin-bottom"])] {
                if let Some(l) = a(n).and_then(len) {
                    sides.iter().for_each(|s| add(s, l.clone()));
                }
            }
        }
        "ol" | "li" | "ul" => {
            if let Some(t) = a("type") {
                let t = match t {
                    "1" => "decimal",
                    "a" => "lower-alpha",
                    "A" => "upper-alpha",
                    "i" => "lower-roman",
                    "I" => "upper-roman",
                    o => o,
                };
                add("list-style-type", ident(t));
            }
        }
        "hr" => {
            if let Some(c) = a("color").and_then(color) {
                add("color", c);
                add("border-style", ident("solid"));
            }
            if let Some(Tok::Dim(v, _)) = a("size").and_then(len).map(|t| t[0].clone()) {
                if v <= 1.0 {
                    add("border-bottom-width", vec![Tok::Num(0.0)]);
                } else {
                    add("height", vec![Tok::Dim(v - 2.0, Unit::Px)]);
                }
            }
            if el.attr("noshade").is_some() {
                add("border-style", ident("solid"));
            }
        }
        "br" => {
            if let Some(c) = a("clear") {
                add("clear", ident(if c.eq_ignore_ascii_case("all") { "both" } else { c }));
            }
        }
        "table" => {
            if let Some(l) = a("cellspacing").and_then(len) {
                add("border-spacing", l);
            }
            if let Some(b) = el.attr("border") {
                let w: f32 = b.trim().parse().unwrap_or(1.0);
                if w > 0.0 {
                    add("border-width", vec![Tok::Dim(w, Unit::Px)]);
                    add("border-style", ident("outset"));
                    add("border-color", ident("gray"));
                }
            }
            if let Some(c) = a("bordercolor").and_then(color) {
                add("border-color", c);
            }
            match a("rules") {
                Some("all" | "rows" | "cols" | "groups" | "none") => add("border-collapse", ident("collapse")),
                _ => {}
            }
        }
        "textarea" => {
            let n = |a: Option<&str>, d: f32| a.and_then(|v| v.trim().parse::<f32>().ok()).unwrap_or(d);
            add("width", vec![Tok::Dim(n(a("cols"), 20.0) * 8.0 + 22.0, Unit::Px)]);
            add("height", vec![Tok::Dim(n(a("rows"), 2.0) * 15.0 + 6.0, Unit::Px)]);
        }
        "input" => {
            if let (Some(n), true) = (a("size").and_then(|v| v.trim().parse::<f32>().ok()), !matches!(a("type"), Some("checkbox" | "radio" | "submit" | "button"))) {
                add("width", vec![Tok::Dim(n * 8.0 + 25.0, Unit::Px)]);
            }
        }
        "td" | "th" => {
            // What the table says of its cells.
            let mut up = it.parent;
            while up != NONE && dom.items[up].tag != "table" {
                up = dom.items[up].parent;
            }
            if up != NONE {
                let t = dom.items[up].el;
                if let Some(l) = t.attr("cellpadding").and_then(len) {
                    add("padding", l);
                }
                let border = t.attr("border").map_or(0.0, |b| b.trim().parse::<f32>().unwrap_or(1.0));
                let rules = t.attr("rules").unwrap_or(if border > 0.0 { "all" } else { "none" });
                let sides: &[&str] = match rules {
                    "all" => &["border-top", "border-right", "border-bottom", "border-left"],
                    "rows" => &["border-top", "border-bottom"],
                    "cols" => &["border-left", "border-right"],
                    _ => &[],
                };
                for s in sides {
                    add(&format!("{s}-width"), vec![Tok::Dim(1.0, Unit::Px)]);
                    add(&format!("{s}-style"), ident(if t.attr("rules").is_some() { "solid" } else { "inset" }));
                    add(&format!("{s}-color"), ident("gray"));
                }
            }
        }
        _ => {}
    }
    if let Some(d) = a("dir").filter(|d| d.eq_ignore_ascii_case("auto")) {
        let _ = d;
        let rtl = el.text().chars().find(|c| c.is_alphabetic()).is_some_and(|c| matches!(c as u32, 0x590..=0x8FF | 0xFB1D..=0xFEFC));
        add("direction", ident(if rtl { "rtl" } else { "ltr" }));
    }
    v
}

/// The quotation marks of a language.
fn quotes(lang: &str) -> Rc<[(Rc<str>, Rc<str>)]> {
    let (a, b) = match lang.split('-').next().unwrap_or("") {
        "fr" => ("« »", "« »"),
        "de" | "cs" | "sk" | "sl" | "lt" | "bg" | "is" | "et" => ("„ “", "‚ ‘"),
        "ru" | "uk" | "be" => ("« »", "„ “"),
        "es" | "it" | "pt" | "el" | "no" | "nb" | "nn" | "hy" => ("« »", "“ ”"),
        "pl" | "ro" | "hu" | "hr" | "nl" => ("„ ”", "« »"),
        "sv" | "fi" => ("” ”", "’ ’"),
        "ja" | "zh" => ("「 」", "『 』"),
        _ => ("“ ”", "‘ ’"),
    };
    let cut = |s: &str| s.split_once(' ').map(|(a, b)| (a.into(), b.into())).unwrap();
    Rc::new([cut(a), cut(b)])
}

/// Digits of a number: from one on (letters), or from zero on.
fn digits(v: i32, base: i32, digit: &dyn Fn(i32) -> String, letters: bool) -> String {
    let (mut v, mut s) = (v, Vec::new());
    loop {
        if letters {
            v -= 1;
        }
        s.push(digit(v % base));
        v /= base;
        if v <= 0 || s.len() > 32 {
            break;
        }
    }
    s.reverse();
    s.concat()
}

/// A number as lists write it.
pub fn number(v: i32, style: &str) -> String {
    let from = |first: char| move |i: i32| char::from_u32(first as u32 + i as u32).unwrap_or('?').to_string();
    let row = |s: &'static str| move |i: i32| s.chars().nth(i as usize).unwrap_or('?').to_string();
    let roman = |v: i32| {
        const R: [(i32, &str); 13] = [(1000, "m"), (900, "cm"), (500, "d"), (400, "cd"), (100, "c"), (90, "xc"), (50, "l"), (40, "xl"), (10, "x"), (9, "ix"), (5, "v"), (4, "iv"), (1, "i")];
        let (mut v, mut s) = (v, String::new());
        for (n, t) in R {
            while v >= n {
                s.push_str(t);
                v -= n;
            }
        }
        s
    };
    const GREEK: &str = "αβγδεζηθικλμνξοπρστυφχψω";
    const HEBREW: &str = "אבגדהוזחטיכלמנסעפצקרשת";
    let zero = match style {
        "arabic-indic" => Some('٠'),
        "persian" | "urdu" => Some('۰'),
        "devanagari" => Some('०'),
        "bengali" => Some('০'),
        "gurmukhi" => Some('੦'),
        "gujarati" => Some('૦'),
        "oriya" => Some('୦'),
        "tamil" => Some('௦'),
        "telugu" => Some('౦'),
        "kannada" => Some('೦'),
        "malayalam" => Some('൦'),
        "thai" => Some('๐'),
        "lao" => Some('໐'),
        "tibetan" => Some('༠'),
        "myanmar" => Some('၀'),
        "khmer" | "cambodian" => Some('០'),
        "mongolian" => Some('᠐'),
        _ => None,
    };
    match style {
        "none" => String::new(),
        "disc" => "•".into(),
        "circle" => "◦".into(),
        "square" => "▪".into(),
        "disclosure-open" => "▾".into(),
        "disclosure-closed" => "▸".into(),
        "decimal-leading-zero" => format!("{v:02}"),
        "lower-roman" if (1..4000).contains(&v) => roman(v),
        "upper-roman" if (1..4000).contains(&v) => roman(v).to_uppercase(),
        "lower-alpha" | "lower-latin" if v > 0 => digits(v, 26, &from('a'), true),
        "upper-alpha" | "upper-latin" if v > 0 => digits(v, 26, &from('A'), true),
        "lower-greek" if v > 0 => digits(v, 24, &row(GREEK), true),
        "hebrew" if (1..=22).contains(&v) => row(HEBREW)(v - 1),
        "hiragana" if v > 0 => digits(v, 46, &row("あいうえおかきくけこさしすせそたちつてとなにぬねのはひふへほまみむめもやゆよらりるれろわをん"), true),
        "katakana" if v > 0 => digits(v, 46, &row("アイウエオカキクケコサシスセソタチツテトナニヌネノハヒフヘホマミムメモヤユヨラリルレロワヲン"), true),
        "cjk-decimal" if v >= 0 => digits(v, 10, &row("〇一二三四五六七八九"), false),
        "cjk-ideographic" | "simp-chinese-informal" | "trad-chinese-informal" | "japanese-informal" if (0..100).contains(&v) => {
            let d = row("零一二三四五六七八九");
            match (v / 10, v % 10) {
                (0, o) => d(o),
                (1, 0) => "十".into(),
                (1, o) => format!("十{}", d(o)),
                (t, 0) => format!("{}十", d(t)),
                (t, o) => format!("{}十{}", d(t), d(o)),
            }
        }
        "armenian" | "upper-armenian" if (1..=9999).contains(&v) => {
            let mut s = String::new();
            for (k, p) in [1000, 100, 10, 1].into_iter().enumerate() {
                let d = v / p % 10;
                if d > 0 {
                    s.push(char::from_u32(0x531 + (3 - k as u32) * 9 + d as u32 - 1).unwrap());
                }
            }
            s
        }
        "georgian" if (1..=33).contains(&v) => row("აბგდევზჱთიკლმნჲოპჟრსტუფქღყშჩცძწჭხ")(v - 1),
        _ => match zero {
            Some(z) if v >= 0 => digits(v, 10, &from(z), false),
            _ => v.to_string(),
        },
    }
}

/// A colour without its opacity.
pub fn solid(c: Color) -> [u8; 3] {
    [c[0], c[1], c[2]]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers() {
        assert_eq!(number(4, "lower-roman"), "iv");
        assert_eq!((number(26, "upper-alpha"), number(27, "lower-alpha"), number(703, "lower-alpha")), ("Z".into(), "aa".into(), "aaa".into()));
        assert_eq!(number(12, "cjk-ideographic"), "十二");
        assert_eq!(number(10, "arabic-indic"), "١٠");
        assert_eq!(number(-3, "lower-roman"), "-3");
    }

    #[test]
    fn selectors() {
        let html = crate::formats::html::parse_html("<body><div class='a b' id=x><p>1<p lang=en-US>2<span></span></div><h1>t</h1><p data-k='Foo bar'>3</body>");
        let dom = Dom::new(&html);
        let count = |s: &str| {
            let l = super::super::css::selectors(s);
            (0..dom.items.len()).filter(|e| l.iter().any(|s| dom.matches(s, *e))).map(|e| dom.items[e].tag).collect::<Vec<_>>().join(" ")
        };
        assert_eq!(count("div.a.b#x > p"), "p p");
        assert_eq!(count("h1 + p"), "p");
        assert_eq!(count("div ~ *"), "h1 p");
        assert_eq!(count("p:nth-child(2n)"), "p");
        assert_eq!(count("p:not(:first-child):not(:last-child)"), "");
        assert_eq!(count("p:has(span), div:has(> p)"), "div p");
        assert_eq!(count("[data-k~=bar], [data-k^=foo i]"), "p");
        assert_eq!(count(":lang(en)"), "p span");
        assert_eq!(count("span:empty"), "span");
        assert_eq!(count(":is(h1, span)"), "span h1");
        assert_eq!(count("p:nth-last-of-type(1)"), "p p");
    }
}
