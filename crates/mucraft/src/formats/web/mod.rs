//! HTML with CSS as browsers lay it out for print: the cascade, blocks,
//! lines, floats, placed boxes, flexible boxes, grids, tables and columns,
//! cut into pages.

pub mod boxes;
mod breaks;
pub mod color;
pub mod css;
pub mod flex;
pub mod fonts;
pub mod grid;
pub mod inline;
pub mod layout;
mod leaf;
mod margin;
pub mod page;
pub mod paint;
pub mod script;
pub mod style;
pub mod table;
pub mod tree;
pub mod value;

use super::xml::Element;
use super::{Flow, Heading, Info, Link, PagedDocument, Target};
use crate::geom::{Matrix, Rect};
use super::svg::Css;
use crate::render::device::Device;
use crate::util::net::Url;
use crate::util::stop;
use css::{Media, Sheet};
use fonts::Fonts;
use layout::Engine;
pub use leaf::sheet;
use leaf::{Leaf, Leaves};
use paint::Item;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::{Arc, OnceLock};
use style::*;
use tree::{Dom, Kind, Load, Maker, Node, Pic, Picture};

/// The paper, its size and margins (top, right, bottom, left) in points.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Paper {
    pub w: f32,
    pub h: f32,
    pub margin: [f32; 4],
}

/// A4 with nearly a centimetre around it, as browsers print.
pub const SHEET: Paper = Paper { w: 595.28, h: 841.89, margin: [28.0; 4] };
/// The page of a book.
pub const BOOK: Paper = Paper { w: 420.0, h: 595.0, margin: [27.0; 4] };

struct Page {
    size: (f32, f32),
    items: Vec<Item>,
    text: String,
}

/// A laid-out document.
pub struct WebDocument {
    kind: &'static str,
    pages: Vec<Page>,
    pub info: Info,
    /// Headings become no bookmarks.
    pub no_outline: bool,
    places: OnceLock<HashMap<Arc<str>, (usize, f32)>>,
}

/// Points to a pixel.
const PT: f32 = 0.75;

/// How a document is laid out.
pub struct Options<'a> {
    pub kind: &'static str,
    pub paper: Paper,
    /// For paper, or for the screen of a reader.
    pub print: bool,
    /// Rules that come before those of the document.
    pub css: &'a str,
    /// How much it is laid out as old browsers did: not at all, only the
    /// lines of pictures, or all.
    pub quirks: u8,
    /// What the reader wants.
    pub flow: &'a Flow,
    /// What scripts drew, by the numbers of the elements.
    pub drawings: Option<&'a HashMap<u32, Arc<dyn PagedDocument>>>,
    /// What is wider than the page does not make it smaller.
    pub rigid: bool,
}

impl Options<'_> {
    /// The paper before the document's own rules.
    fn usual(&self) -> Paper {
        let mut p = self.paper;
        if let Some((w, h)) = self.flow.size {
            // Margins in proportion, when the paper is much smaller.
            let k = (w.min(h) / p.w.min(p.h)).min(1.0);
            p = Paper { w, h, margin: p.margin.map(|m| m * k) };
        }
        for (m, own) in p.margin.iter_mut().zip(self.flow.margin) {
            *m = own.unwrap_or(*m);
        }
        p
    }

    /// The rules before those of the document.
    fn first_rules(&self) -> String {
        self.flow.font_size.map_or(String::new(), |s| format!("html {{ font-size: {s}pt }}\n")) + self.css
    }
}

/// Whether a page is from the time before standards, by its document type.
pub fn quirks_of(text: &str) -> u8 {
    let mut t = text.trim_start_matches('\u{FEFF}').trim_start();
    while let Some(r) = t.strip_prefix("<!--").and_then(|r| r.split_once("-->")).or_else(|| t.strip_prefix("<?").and_then(|r| r.split_once('>'))) {
        t = r.1.trim_start();
    }
    let Some(d) = t.get(..9).filter(|d| d.eq_ignore_ascii_case("<!doctype")).and_then(|_| t[9..].split('>').next()) else { return 2 };
    let d = d.to_ascii_lowercase();
    if !d.trim_start().starts_with("html") {
        return 2;
    }
    if !d.contains("public") {
        return 0;
    }
    let old = ["html 4.01 frameset", "html 4.01 transitional"].iter().any(|n| d.contains(n));
    let xhtml = d.contains("xhtml 1.0 frameset") || d.contains("xhtml 1.0 transitional");
    let system = d.matches('"').count() + d.matches('\'').count() >= 4;
    match (old, xhtml) {
        (true, _) => if system { 1 } else { 2 },
        (_, true) => 1,
        _ if d.contains("xhtml") || d.contains("html 4.01//") || d.contains("html 4.0//") || d.contains("iso/iec 15445") => 0,
        _ => 2,
    }
}

/// The bytes of a `data:` address.
pub fn data_uri(src: &str) -> Option<Vec<u8>> {
    let rest = src.trim().strip_prefix("data:")?;
    let (meta, data) = rest.split_once(',')?;
    let plain = percent(data);
    if meta.trim_end().ends_with(";base64") {
        return Some(crate::util::base64_decode(&String::from_utf8_lossy(&plain)));
    }
    Some(plain)
}

fn percent(s: &str) -> Vec<u8> {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' {
            if let Some(v) = s.get(i + 1..i + 3).and_then(|h| u8::from_str_radix(h, 16).ok()) {
                out.push(v);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    out
}

/// A name in the document's files, seen from the file `base`.
pub fn resolve(base: &str, href: &str) -> String {
    if let Some(h) = href.strip_prefix(WHOLE) {
        return h.to_string();
    }
    if let Ok(u) = Url::parse(href) {
        return u.to_string();
    }
    if let Ok(b) = Url::parse(base) {
        return b.join(href).map_or_else(|| href.to_string(), |u| u.to_string());
    }
    let href = href.split(['#', '?']).next().unwrap_or("");
    let href = String::from_utf8_lossy(&percent(href)).into_owned();
    if let Some(p) = href.strip_prefix("file://") {
        return p.to_string();
    }
    if href.starts_with('/') {
        return href;
    }
    let mut parts: Vec<&str> = base.split('/').collect();
    parts.pop();
    for p in href.split('/') {
        match p {
            "" | "." => {}
            ".." => {
                if parts.last().is_none_or(|l| *l == "..") { parts.push("..") } else { parts.pop(); }
            }
            p => parts.push(p),
        }
    }
    parts.join("/")
}

/// What the names in a page are seen from: its own name, or what `<base>`
/// says.
pub fn base_of(html: &Element, path: &str) -> String {
    match html.find("base").and_then(|b| b.attr("href")) {
        Some(h) if Url::parse(h).is_ok() || Url::parse(path).is_ok() => resolve(path, h),
        Some(h) if !h.contains("://") => resolve(path, h) + if h.ends_with('/') { "/" } else { "" },
        _ => path.to_string(),
    }
}

/// What names in sheets start with once they are whole ones.
const WHOLE: &str = "whole:";

/// Makes the addresses in the sheet of a file whole: they are seen from
/// there, not from the page.
fn rebase(css: &str, file: &str) -> String {
    let mut out = String::with_capacity(css.len());
    let mut rest = css;
    while let Some(i) = rest.find("url(") {
        let (a, b) = rest.split_at(i + 4);
        out.push_str(a);
        let t = b.trim_start();
        let q = t.chars().next().filter(|c| matches!(c, '"' | '\''));
        let u = &t[q.map_or(0, |_| 1)..];
        let end = u.find(|c| q.map_or(c == ')', |q| c == q)).unwrap_or(u.len());
        let name = u[..end].trim();
        let far = name.split_once(':').is_some_and(|(s, _)| s.len() > 1 && s.bytes().all(|b| b.is_ascii_alphanumeric()));
        if !name.is_empty() && !far && !name.starts_with('#') && !name.contains('\\') {
            out.extend(q);
            out.push_str(WHOLE);
            out.push_str(&resolve(file, name));
            rest = &u[end..];
        } else {
            rest = b;
        }
    }
    out.push_str(rest);
    out
}

/// The sheets of a page: their text in order, and all in one.
fn sheets(root: &Element, path: &str, load: Load, media: &Media, flow: &Flow) -> (Sheet, Arc<Css>) {
    let mut sheet = Sheet::default();
    let mut all = String::new();
    fn walk(e: &Element, path: &str, load: Load, media: &Media, sheet: &mut Sheet, all: &mut String) {
        let on = e.attr("media").is_none_or(|m| css::applies(m, media));
        match e.tag() {
            "style" if on => {
                let t = e.text();
                add(sheet, &t, path, load, media);
                all.push_str(&t);
            }
            "link" if on && e.attr("rel").is_some_and(|r| r.to_ascii_lowercase().split_ascii_whitespace().any(|r| r == "stylesheet") && !r.to_ascii_lowercase().contains("alternate")) => {
                if let Some(h) = e.attr("href") {
                    let name = resolve(path, h);
                    if let Some(d) = data_uri(h).or_else(|| load(&name)) {
                        let t = rebase(&super::html::decode(&d), &name);
                        add(sheet, &t, &name, load, media);
                        all.push_str(&t);
                    }
                }
            }
            _ => e.elements().for_each(|c| walk(c, path, load, media, sheet, all)),
        }
    }
    /// The rules of a file, whose addresses start from its own place.
    fn add(sheet: &mut Sheet, text: &str, path: &str, load: Load, media: &Media) {
        let here = path.to_string();
        let import = |u: &str| -> Option<String> {
            let name = resolve(&here, u);
            let d = data_uri(u).or_else(|| load(&name))?;
            Some(rebase(&super::html::decode(&d), &name))
        };
        sheet.add(text, media, &import);
    }
    if !flow.plain {
        walk(root, path, load, media, &mut sheet, &mut all);
    }
    add(&mut sheet, &flow.css, path, load, media);
    all.push_str(&flow.css);
    (sheet, Css::new(all))
}

/// The name of the pages that a document starts on: that of the first box in
/// it that has one.
fn first_name(n: &Node, around: &Rc<str>, depth: u32) -> Rc<str> {
    let own = if n.style.own.page.is_empty() { around } else { &n.style.own.page };
    if depth > 100 || !matches!(n.style.own.display, Display::Block | Display::FlowRoot | Display::ListItem) {
        return own.clone();
    }
    match n.kids.iter().find(|k| !k.is_blank() && !k.is_out() && !matches!(k.kind, Kind::Marker)) {
        Some(k) if !matches!(k.kind, Kind::Text(_)) && !k.style.own.display.inline() => first_name(k, own, depth + 1),
        _ => own.clone(),
    }
}

/// Opens a file of HTML; `dir` is where the files are that it names.
pub fn open_html(data: &[u8], dir: Option<std::path::PathBuf>, flow: &Flow) -> crate::error::Result<WebDocument> {
    let text = super::html::decode(data);
    // Files called HTML are read as that, even when they look like XML.
    let html = super::html::parse_html(&text);
    let quirks = quirks_of(&super::html::decode(&data[..data.len().min(4096)]));
    let load = move |p: &str| flow.load.as_ref().and_then(|l| (l.0)(p)).or_else(|| std::fs::read(dir.as_ref()?.join(p)).ok());
    if !script::has_scripts(&html) {
        return Ok(WebDocument::open(&html, "index.html", &load, &Options { kind: "HTML", paper: SHEET, print: true, css: "", quirks, flow, drawings: None, rigid: false }));
    }
    let fetch = |a: &script::Ask| load(&a.url).map(|body| script::Reply { status: 200, headers: Vec::new(), body, url: a.url.clone() });
    Ok(open_live(data, "index.html", &load, &fetch, flow, &script::Rules::default(), &|_| {}).0)
}

/// The same with `load` reading the files that it names, seen from `path`,
/// which can be an http address, and `fetch` asking servers for its
/// scripts; with what became of these. `first` gets the page before that.
pub fn open_live(data: &[u8], path: &str, load: Load, fetch: script::Fetch, flow: &Flow, rules: &script::Rules, first: &dyn Fn(&Element)) -> (WebDocument, script::Outcome) {
    let text = super::html::decode(data);
    let quirks = quirks_of(&super::html::decode(&data[..data.len().min(4096)]));
    let html = super::html::parse_html(&text);
    first(&html);
    let shared = Arc::default();
    let idle = !script::has_scripts(&html) && rules.selector.is_none() && rules.expression.is_none() && rules.status.is_none();
    let o = Options { kind: "HTML", paper: SHEET, print: true, css: "", quirks, flow, drawings: None, rigid: false };
    match (!idle).then(|| script::run(&text, path, load, fetch, quirks, flow, rules, &shared)).flatten() {
        Some(m) => (WebDocument::open_with(&m.html, path, load, &Options { drawings: Some(&m.drawings), ..o }, &shared), m.outcome),
        None => (WebDocument::open_with(&html, path, load, &o, &shared), script::Outcome::default()),
    }
}

/// `11/1/26, 5:55 PM`, as browsers write the time of a print.
fn today() -> String {
    let t = crate::js::date::now_ms();
    let Some(p) = crate::js::date::parts(t + crate::js::date::local_offset(t)) else { return String::new() };
    let h = if p.hour % 12 == 0 { 12 } else { p.hour % 12 };
    format!("{}/{}/{:02}, {h}:{:02} {}", p.month + 1, p.day, p.year % 100, p.min, if p.hour < 12 { "AM" } else { "PM" })
}

/// What goes into the margins at the top and at the bottom of a page: both
/// templates are parts of one page of its size, as in browsers, whose styles
/// are those of either.
fn strips(templates: &[Option<Element>; 2], values: &[(&str, String)], size: (f32, f32), media: &Media, shared: &Arc<fonts::Shared>) -> Vec<Item> {
    use super::xml::Node as Part;
    fn filled(e: &Element, values: &[(&str, String)]) -> Element {
        let class = e.attr("class").unwrap_or("");
        let value = class.split_ascii_whitespace().find_map(|c| values.iter().find(|v| v.0 == c));
        let children = match value {
            Some((_, v)) => vec![Part::Text(v.clone())],
            None => e.children.iter().filter(|c| !matches!(c, Part::Element(e) if matches!(e.tag(), "script" | "link" | "title"))).map(|c| if let Part::Element(e) = c { Part::Element(filled(e, values)) } else { c.clone() }).collect(),
        };
        Element { name: e.name.clone(), attrs: e.attrs.clone(), children }
    }
    let make = |name: &str, id: &str, children: Vec<Part>| Part::Element(Element { name: name.into(), attrs: vec![("id".into(), id.into())], children });
    let strip = |t: &Option<Element>, id: &str| {
        // The tags of the document, its head and its body are not there.
        let parts = t.iter().flat_map(|t| [t.find("head"), Some(t.find("body").unwrap_or(t))]).flatten();
        make("div", id, parts.flat_map(|e| filled(e, values).children).collect())
    };
    let high = size.1 / PT;
    let css = format!("html {{ font: 1px sans-serif }} body {{ margin: 0; height: {high}px; display: flex; flex-direction: column; justify-content: space-between }} #header, #footer {{ display: flex }} #header {{ padding-top: 20px }} #footer {{ padding-bottom: 20px }}");
    let body = vec![strip(&templates[0], "header"), strip(&templates[1], "footer")];
    let head = vec![Part::Element(Element { name: "style".into(), attrs: Vec::new(), children: vec![Part::Text(css)] })];
    let Part::Element(html) = make("html", "", vec![make("head", "", head), make("body", "", body)]) else { return Vec::new() };
    let flow = Flow { size: Some(size), margin: [Some(0.0); 4], screen: !media.print, features: media.features.to_vec(), one_page: Some(0.0), ..Flow::default() };
    let o = Options { kind: "HTML", paper: SHEET, print: true, css: "", quirks: 0, flow: &flow, drawings: None, rigid: true };
    lay_out(&html, "header.html", &|_| None, &o, shared, None).into_iter().next().map(|p| p.items).unwrap_or_default()
}

/// A formula as a picture.
pub fn formula(e: &Element, s: &Style) -> Option<Pic> {
    use crate::formats::office::word::escape;
    fn write(e: &Element, out: &mut String) {
        let name = e.tag();
        out.push_str(&format!("<{name}"));
        for (k, v) in &e.attrs {
            if !k.contains(':') && !k.starts_with("xmlns") {
                out.push_str(&format!(" {k}=\""));
                escape(out, v);
                out.push('"');
            }
        }
        out.push('>');
        for c in &e.children {
            match c {
                super::xml::Node::Element(e) => write(e, out),
                super::xml::Node::Text(t) => escape(out, t),
            }
        }
        out.push_str(&format!("</{name}>"));
    }
    let mut x = String::new();
    write(e, &mut x);
    let c = s.text.color;
    let (d, [w, h, depth]) = crate::formats::office::odf::math::alone(&x, s.text.font.size, [c[0], c[1], c[2]])?;
    Some(Pic { what: Picture::Drawing(Arc::new(d)), w: Some(w), h: Some(h), ratio: Some(w / h), depth })
}

impl WebDocument {
    /// Lays out one file of HTML; `load` reads those that it names.
    pub fn open(html: &Element, path: &str, load: Load, o: &Options) -> WebDocument {
        WebDocument::open_with(html, path, load, o, &Arc::default())
    }

    fn open_with(html: &Element, path: &str, load: Load, o: &Options, shared: &Arc<fonts::Shared>) -> WebDocument {
        let mut d = WebDocument { kind: o.kind, pages: Vec::new(), info: Info::default(), no_outline: o.flow.no_outline, places: OnceLock::new() };
        d.info.title = html.find("title").map(|t| t.text().split_whitespace().collect::<Vec<_>>().join(" ")).unwrap_or_default();
        fn metas(e: &Element, info: &mut Info) {
            if e.tag() == "meta" {
                if let (Some(n), Some(c)) = (e.attr("name"), e.attr("content")) {
                    match &n.to_ascii_lowercase()[..] {
                        "author" => info.author = c.trim().into(),
                        "description" | "subject" => info.subject = c.trim().into(),
                        "keywords" => info.keywords = c.trim().into(),
                        _ => {}
                    }
                }
            }
            e.elements().filter(|e| matches!(e.tag(), "head" | "meta")).for_each(|c| metas(c, info));
        }
        metas(html, &mut d.info);
        d.pages = pages_of(html, path, load, o, shared);
        d
    }

    /// Books of several files, each on pages of its own.
    pub fn chapters(title: String, author: String, spine: &[String], load: Load, o: &Options) -> WebDocument {
        let mut d = WebDocument { kind: o.kind, pages: Vec::new(), info: Info { title, author, ..Info::default() }, no_outline: o.flow.no_outline, places: OnceLock::new() };
        let shared = Arc::new(fonts::Shared::default());
        // Chapters have nothing to do with each other.
        for p in crate::codec::par_map(&spine.iter().collect::<Vec<_>>(), |p| {
            let html = load(p).and_then(|b| super::html::parse_document(&b))?;
            Some(pages_of(&html, p, load, o, &shared))
        }) {
            d.pages.extend(p.unwrap_or_default());
        }
        if d.pages.is_empty() {
            d.pages.push(Page { size: (o.usual().w, o.usual().h), items: Vec::new(), text: String::new() });
        }
        d
    }
}

/// How deep boxes are nested at most: elements are as deep as
/// [`super::htmltree::DEEP`], and some are boxes in boxes.
const DEEP: u32 = 1600;

/// The pages of one file, made with room for deeply nested elements.
fn pages_of(html: &Element, path: &str, load: Load, o: &Options, shared: &Arc<fonts::Shared>) -> Vec<Page> {
    let flag = stop::flag();
    std::thread::scope(|s| {
        let made = std::thread::Builder::new().stack_size(256 << 20).spawn_scoped(s, || stop::with(flag, || lay_out(html, path, load, o, shared, None)));
        match made {
            Ok(t) => t.join().unwrap_or_else(|e| std::panic::resume_unwind(e)),
            Err(_) => Vec::new(),
        }
    })
}

/// What of a document decides how its first page looks, the style of its root
/// and the name of the page, and its style sheets, read to know them.
struct Start {
    style: Rc<Style>,
    name: Rc<str>,
    sheet: Sheet,
    css: Arc<Css>,
}

/// The pages of one file. What is not known of its start is found first.
fn lay_out(html: &Element, path: &str, load: Load, o: &Options, shared: &Arc<fonts::Shared>, start: Option<Start>) -> Vec<Page> {
    let mut pages_out = Vec::new();
    let base = base_of(html, path);
    let usual = o.usual();
    let zoom = o.flow.scale.filter(|s| *s > 0.0).unwrap_or(1.0);
    // Whole pixels, as browsers print: what flows has the one that is
    // begun, too, what is placed on the sheet has not.
    let whole = |v: f32| if o.print { (v - 0.01).ceil() } else { v };
    let seen = |(w, h): (f32, f32)| if o.print { ((w + 0.01).floor(), (h + 0.01).floor()) } else { (w, h) };
    // Rules for some papers go by the usual one, whatever `@page` says.
    let sight = seen(((usual.w - usual.margin[1] - usual.margin[3]) / PT / zoom, (usual.h - usual.margin[0] - usual.margin[2]) / PT / zoom));
    let mut media = Media { width: sight.0, height: sight.1, print: o.print && !o.flow.screen, features: Rc::new(o.flow.features.clone()) };
    let (known, start) = match start {
        Some(s) => (true, s),
        None => {
            let (sheet, css) = sheets(html, &base, load, &media, o.flow);
            (sheet.pages.is_empty() || o.flow.no_page_rules, Start { style: Rc::new(Style::root()), name: "".into(), sheet, css })
        }
    };
    let Start { style, name, mut sheet, css } = start;
    if o.flow.no_page_rules {
        sheet.pages.clear();
    }
    let read = |u: &str| data_uri(u).or_else(|| load(&resolve(&base, u)));
    let mut fonts = Fonts::new(shared.clone(), &base, read);
    fonts.serif = !o.print;
    for f in &sheet.faces {
        fonts.add(f);
    }
    let rules = sheet.pages.clone();
    let metrics = |f: &Font| fonts.units(f);
    let mut leaves = Leaves::new(&rules, usual, o.flow.size.is_some() && !o.flow.prefer_css, o.flow.chromium, style.clone(), &metrics);
    // One page is as high as it needs to be.
    leaves.fits = o.flow.one_page.is_none();
    let first = leaves.leaf(0, &name, false);
    let room = |l: &Leaf| (l.room().0 / zoom, l.room().1 / zoom);
    // The first page can be of another size than most.
    let most = leaves.leaf(1, &name, false);
    let size = (whole(room(&most).0), whole(room(&first).1));
    let view = seen(room(&first));
    (media.width, media.height) = view;
    let wrapped;
    let html = if html.tag() == "html" || html.find("body").is_none() {
        html
    } else {
        wrapped = html.find("html").unwrap_or(html);
        wrapped
    };
    let dom = Dom::new(html);
    let mut maker = Maker::new(&dom, &o.first_rules(), sheet, css, &fonts, load, &base, media.clone(), o.quirks);
    maker.plain = o.flow.plain;
    maker.drawings = o.drawings;
    maker.pick = css::selectors(&o.flow.pick).iter().find_map(|s| (0..dom.len()).find(|e| dom.matches(s, *e)));
    let mut root = maker.make();
    boxes::arrange(&mut root);
    if o.quirks > 1 {
        boxes::quirks(&mut root, false);
        if let Some(b) = root.kids.iter_mut().find(|k| matches!(k.kind, Kind::Box)) {
            boxes::quirks(b, true);
        }
    }
    if !known {
        let name = first_name(&root, &"".into(), 0);
        let same = |a: &Style, b: &Style| a.text.font.size == b.text.font.size && a.text.rtl == b.text.rtl && a.text.vars.is_empty() && b.text.vars.is_empty() && a.own.margin == b.own.margin && a.text.color == b.text.color && a.own.reset == b.own.reset;
        if !name.is_empty() || !same(&style, &root.style) {
            let (sheet, css) = maker.into_sheet();
            let start = Start { style: root.style.clone(), name, sheet, css };
            return lay_out(html, path, load, o, shared, Some(start));
        }
    }
    // Wider than the page: all of it is made smaller, as browsers do.
    let mut width = size.0;
    let mut scale = 1.0;
    let wide = |name: &Rc<str>| whole(room(&leaves.leaf(1, name, false)).0);
    let engine = |size: (f32, f32), view: (f32, f32), leaves| {
        let mut e = Engine::new(&fonts, size);
        (e.sheet, e.quirks, e.leaves, e.leaf, e.paged) = (view, o.quirks > 0, leaves, name.clone(), o.print && o.flow.one_page.is_none());
        e
    };
    let varied = !rules.is_empty() && o.flow.one_page.is_none();
    let named = varied && rules.iter().any(|r| !r.name.is_empty());
    let mut e = engine(size, view, named.then_some(&wide as &dyn Fn(&Rc<str>) -> f32));
    let wider = whole(room(&first).0) - wide(&name);
    if varied && wider != 0.0 {
        e.first = Some((whole(room(&first).1), wider));
    }
    let (mut flow, mut fixed) = e.run(&root);
    let reached = reach(&flow, 0.0, 0.0, 0).x1.min(size.0 * 1.5);
    if o.print && !o.rigid && reached > size.0 + 1.0 && !named && wider <= 0.0 {
        scale = size.0 / reached;
        width = reached;
        e = engine((width, size.1 / scale), (view.0 / scale, view.1 / scale), None);
        (flow, fixed) = e.run(&root);
    }
    let high = |n: usize, name: &Rc<str>, blank: bool| whole(room(&leaves.leaf(n, name, blank)).1) / scale;
    let mut pages = page::Pages::book(&high, leaves.left(0), &name);
    let (mut placed, _) = page::set(&flow, 0.0, 0.0, &pages);
    // The height of one page for everything.
    let mut one = None;
    if let Some(least) = o.flow.one_page {
        pages = page::Pages::endless();
        placed = page::set(&flow, 0.0, 0.0, &pages).0;
        let end = placed.h.max(content_end(&placed, 0)).ceil() * scale * zoom;
        let m = first.around();
        one = Some((end + m[0] + m[2]).max(least / PT));
    }
    // What is only a margin at the end needs no page.
    let end = placed.kids.iter().map(|k| last_end(k)).fold(0.0, f32::max);
    // Browsers leave an empty page after the last break, books do not.
    let count = if one.is_some() { 1 } else { pages.number((end - 0.5).max(0.0)).max(if o.print { pages.last() } else { 0 }) + 1 };
    let endless = page::Pages::endless();
    let fixed: Vec<page::Placed> = fixed.iter().map(|k| page::set(&k.frag, k.x, k.y, &endless).0).collect();
    // From here on both sizes in one.
    let shown = scale * zoom;
    let pictures = |u: &str| maker.picture(u);
    // The background of the root is that of the page.
    let back = [Some(&root), root.kids.iter().find(|k| k.style.own.display != Display::Inline && matches!(k.kind, Kind::Box))].into_iter().flatten().map(|n| &n.style).find(|s| s.own.back[3] > 0 || !s.own.layers.is_empty()).filter(|_| !o.flow.no_canvas).cloned();
    let bare: Vec<Rc<Style>> = if let Some(b) = &back { vec![b.clone()] } else if o.flow.no_canvas { [Some(&root), root.kids.iter().find(|k| matches!(k.kind, Kind::Box))].into_iter().flatten().map(|n| n.style.clone()).collect() } else { Vec::new() };
    let mut kinds = Vec::new();
    for n in 0..count {
        let (name, blank) = if one.is_some() { (name.clone(), false) } else { pages.name(n) };
        let leaf = leaves.leaf(n, &name, blank);
        let (pw, ph) = (leaf.w, one.unwrap_or(leaf.h));
        let round = |v: f32| if o.print { v.round() } else { v };
        let m = leaf.around().map(round);
        // On one page the background goes to its end.
        let high = if one.is_some() { (ph - m[0] - m[2]) / shown } else { pages.start(n + 1) - pages.start(n) };
        let wide = if varied { whole(room(&leaf).0) / scale } else { width };
        let mut items = Vec::new();
        if !root.kids.is_empty() || root.style.own.display != Display::Block {
            around(&mut items, &leaf, (pw, ph), &pictures);
        }
        let start = items.len();
        items.push(Item::Space(Matrix::new(PT * shown, 0.0, 0.0, PT * shown, m[3] * PT, m[0] * PT)));
        let mut p = paint::Painter::new(&pictures, (wide, high));
        p.high = one.map(|_| high);
        p.bare = bare.clone();
        if let Some(s) = &back {
            // Up to the border of the page, with its pictures by the root.
            let b = &leaf.style.own.border;
            let pad: [f32; 4] = std::array::from_fn(|i| (leaf.frame[i] - b[i]).max(0.0) / shown);
            let r = Rect::new(-pad[3], -pad[0], wide + pad[1], high + pad[2]);
            // Margins of what is in the root are in it.
            let top = if let value::Size::Len(l) = &root.style.own.margin[0] { l.of(width) } else { 0.0 } - pages.start(n);
            let at = placed.kids.first().map_or(r, |k| Rect::new(k.x, top, k.x + k.frag.w, (k.y + k.h - pages.start(n)).max(top + 1.0)));
            let b = root.style.own.border;
            let frame = placed.kids.first().map_or([0.0; 4], |k| k.frag.frame);
            p.sheet(s, &r, &at, &b, &std::array::from_fn(|i| frame[i] - b[i]));
            items.append(&mut p.out);
        }
        p.page(&placed, &fixed, &pages, n);
        let mut cut = crate::raster::path::Path::new();
        cut.rect(-m[3] / shown, 0.0, pw / shown, high);
        items.push(Item::Clip(cut, false));
        if n == 0 {
            items.push(Item::Place(0.0, 0.0, format!("{base}#").into()));
        }
        items.append(&mut p.out);
        items.push(Item::Pop);
        items.push(Item::Back);
        pages_out.push(Page { size: (pw * PT, ph * PT), items, text: page_text(&placed, pages.start(n), pages.start(n + 1)) });
        kinds.push((leaf, name, blank, start));
    }
    margin::fill(&mut pages_out, &leaves, &kinds, &mut maker, &fonts);
    for (p, (leaf, ..)) in pages_out.iter_mut().zip(&kinds).filter(|p| p.1.0.turn != 0) {
        let (w, h) = p.size;
        let m = if leaf.turn == 1 { Matrix::new(0.0, 1.0, -1.0, 0.0, h, 0.0) } else { Matrix::new(0.0, -1.0, 1.0, 0.0, 0.0, w) };
        p.items.insert(0, Item::Space(m));
        p.items.push(Item::Back);
        p.size = (h, w);
    }
    for (p, (leaf, ..)) in pages_out.iter_mut().zip(&kinds) {
        let (Some((k, x, y)), Some((w, h))) = (leaf.fit(), leaf.paper) else { continue };
        p.items.insert(0, Item::Space(Matrix::new(k, 0.0, 0.0, k, x * PT, y * PT)));
        p.items.push(Item::Back);
        p.size = (w * PT, h * PT);
    }
    let templates = [&o.flow.header, &o.flow.footer].map(|t| Some(t.trim()).filter(|t| !t.is_empty()).map(super::html::parse_html));
    if templates.iter().any(|t| t.is_some()) {
        let title = html.find("title").map(|t| t.text().split_whitespace().collect::<Vec<_>>().join(" ")).unwrap_or_default();
        let (count, date) = (pages_out.len(), today());
        for (n, p) in pages_out.iter_mut().enumerate() {
            let values = [("date", date.clone()), ("title", title.clone()), ("url", o.flow.url.clone()), ("pageNumber", (n + 1).to_string()), ("totalPages", count.to_string())];
            p.items.extend(strips(&templates, &values, p.size, &media, shared));
        }
    }
    pages_out
}

/// Where an element is, for the scripts of its page, in pixels.
#[derive(Clone)]
pub struct Spot {
    /// Before anything turns it.
    pub flat: Rect,
    /// Its boxes as they are seen: several for text over several lines.
    pub seen: Vec<Rect>,
    /// Its border and padding.
    pub frame: [f32; 4],
    /// How far what is in it reaches, from its corner.
    pub reach: (f32, f32),
    pub fixed: bool,
}

/// A page laid out for its scripts.
pub struct Places {
    pub spots: HashMap<u32, Spot>,
    pub styles: HashMap<u32, Rc<Style>>,
    pub view: (f32, f32),
    pub height: f32,
}

/// Lays a page out as on a screen of this size, for its scripts.
pub fn places(html: &Element, path: &str, load: Load, view: (f32, f32), quirks: u8, flow: &Flow, shared: &Arc<fonts::Shared>) -> Places {
    let base = base_of(html, path);
    let media = Media { width: view.0, height: view.1, print: !flow.screen, features: Rc::new(flow.features.clone()) };
    let (sheet, css) = sheets(html, &base, load, &media, flow);
    let read = |u: &str| data_uri(u).or_else(|| load(&resolve(&base, u)));
    let mut fonts = Fonts::new(shared.clone(), &base, read);
    for f in &sheet.faces {
        fonts.add(f);
    }
    let dom = Dom::new(html);
    let mut maker = Maker::new(&dom, "", sheet, css, &fonts, load, &base, media, quirks);
    maker.marks = Some(HashMap::new());
    let mut root = maker.make();
    boxes::arrange(&mut root);
    if quirks > 1 {
        boxes::quirks(&mut root, false);
        if let Some(b) = root.kids.iter_mut().find(|k| matches!(k.kind, Kind::Box)) {
            boxes::quirks(b, true);
        }
    }
    let mut engine = Engine::new(&fonts, view);
    engine.sheet = view;
    engine.quirks = quirks > 0;
    let (flowing, fixed) = engine.run(&root);
    let endless = page::Pages::endless();
    let placed = page::set(&flowing, 0.0, 0.0, &endless).0;
    let mut spots = HashMap::new();
    fn walk(p: &page::Placed, m: &Matrix, fixed: bool, out: &mut HashMap<u32, Spot>) {
        let s = &p.frag.style;
        let inner = if matches!(p.frag.what, layout::What::Box | layout::What::Picture(..)) && (!s.own.steps.is_empty() || s.own.own_steps.iter().any(|s| s.is_some())) { paint::transform(s, p.x, p.y, p.frag.w, p.h).concat(m) } else { *m };
        for n in p.frag.names.iter().filter_map(|n| n.strip_prefix(tree::MARK)).filter_map(|n| n.parse().ok()) {
            let flat = Rect::new(p.x, p.y, p.x + p.frag.w, p.y + p.h);
            let seen = inner.transform_rect(&flat);
            let frame = if matches!(p.frag.what, layout::What::Span(..)) { [0.0; 4] } else { p.frag.frame };
            let new = Spot { flat, seen: Vec::new(), frame, reach: (p.right - p.x, content_end(p, 0) - p.y), fixed };
            let s = out.entry(n).or_insert(new);
            s.flat = s.flat.union(&flat);
            s.seen.push(seen);
        }
        if let layout::What::Columns(f, _) = &p.frag.what {
            walk(f, &Matrix::translate(p.x, p.y).concat(&inner), fixed, out);
        }
        p.kids.iter().for_each(|k| walk(k, &inner, fixed, out));
    }
    walk(&placed, &Matrix::IDENTITY, false, &mut spots);
    for k in &fixed {
        walk(&page::set(&k.frag, k.x, k.y, &endless).0, &Matrix::IDENTITY, true, &mut spots);
    }
    Places { spots, styles: maker.marks.take().unwrap_or_default(), view, height: placed.h.max(content_end(&placed, 0)) }
}

/// What a page has of its own around the text: its background, its border
/// and its outline.
fn around(items: &mut Vec<Item>, leaf: &Leaf, (w, h): (f32, f32), pictures: &dyn Fn(&str) -> Option<Rc<Pic>>) {
    let o = &leaf.style.own;
    let (back, line) = (o.back[3] > 0 || !o.layers.is_empty(), o.border.iter().any(|b| *b > 0.0) || o.outline.0 > 0.0 || !o.shadows.is_empty());
    if !back && !line {
        return;
    }
    let m = &leaf.margin;
    let mut p = paint::Painter::new(pictures, (w, h));
    if back {
        let at = Rect::new(m[3], m[0], w - m[1], h - m[2]);
        p.sheet(&leaf.style, &Rect::new(0.0, 0.0, w, h), &at, &o.border, &std::array::from_fn(|i| leaf.frame[i] - o.border[i]));
    }
    if line {
        let mut s = (*leaf.style).clone();
        (s.own.back, s.own.layers) = (color::CLEAR, Rc::new([]));
        let mut f = layout::Frag::new(w - m[1] - m[3], h - m[0] - m[2], Rc::new(s), layout::What::Box);
        f.frame = leaf.frame;
        let endless = page::Pages::endless();
        p.page(&page::set(&Rc::new(f), m[3], m[0], &endless).0, &[], &endless, 0);
    }
    items.push(Item::Space(Matrix::scale(PT, PT)));
    items.append(&mut p.out);
    items.push(Item::Back);
}

/// How far a box and what is in it go, as a window that shows them all has
/// to be.
fn reach(f: &layout::Frag, x: f32, y: f32, depth: u32) -> Rect {
    let o = &f.style.own;
    let is_box = matches!(f.what, layout::What::Box | layout::What::Picture(..));
    let mut r = Rect::new(x, y, if depth == 0 { x } else { x + f.w }, y + f.h);
    if depth <= DEEP && !(o.hidden && is_box) && !matches!(f.what, layout::What::Text(_)) {
        for k in &f.kids {
            let k = reach(&k.frag, x + k.x, y + k.y, depth + 1);
            r = Rect::new(r.x0.min(k.x0), r.y0.min(k.y0), r.x1.max(k.x1), r.y1.max(k.y1));
        }
    }
    if is_box && (!o.steps.is_empty() || o.own_steps.iter().any(|s| s.is_some())) {
        r = paint::transform(&f.style, x, y, f.w, f.h).transform_rect(&r);
    }
    r
}

/// Where the page ends, but for the margins at its end.
fn last_end(p: &page::Placed) -> f32 {
    let o = &p.frag.style.own;
    if o.hidden || o.height != value::Size::Auto || !matches!(o.min_height, value::Size::Auto) || !matches!(p.frag.what, layout::What::Box) || o.display != Display::Block || p.kids.is_empty() {
        // An empty box at the end is nothing.
        return if p.h > 0.0 || !p.kids.is_empty() { content_end(p, 0) } else { 0.0 };
    }
    let end = p.kids.iter().map(last_end).fold(p.y, f32::max);
    end + p.frag.frame[2]
}

/// How far down there is something to see.
fn content_end(p: &page::Placed, depth: u32) -> f32 {
    let o = &p.frag.style.own;
    let mut end = p.y + p.h;
    if depth < DEEP && !o.hidden {
        for k in &p.kids {
            end = end.max(content_end(k, depth + 1));
        }
    }
    end
}

/// The text between two heights, a line to a line.
fn page_text(p: &page::Placed, from: f32, to: f32) -> String {
    let mut out = String::new();
    fn walk(p: &page::Placed, from: f32, to: f32, out: &mut String) {
        if p.bottom < from || p.top >= to {
            return;
        }
        match &p.frag.what {
            layout::What::Text(r) => {
                if p.y >= from - 0.1 && p.y < to - 0.1 && p.frag.style.text.visible {
                    out.push_str(&r.text);
                }
                return;
            }
            layout::What::Columns(f, cols) => {
                for c in cols {
                    walk(f, (c.from + from - p.y).max(c.from), (c.from + to - p.y).min(c.to), out);
                }
                return;
            }
            _ => {}
        }
        let before = out.len();
        let cell = p.frag.style.own.display == Display::Cell && matches!(p.frag.what, layout::What::Box);
        // Boxes in lines, and the marks of lists.
        let inline = matches!(p.frag.what, layout::What::Box) && p.frag.style.own.display.inline();
        // Rows of tables are one line.
        let row = p.frag.style.own.display == Display::Row && matches!(p.frag.what, layout::What::Box);
        p.within((from, to)).for_each(|k| walk(k, from, to, out));
        if out.len() == before {
            return;
        }
        if matches!(p.frag.what, layout::What::Line) || row {
            let l = out.trim_end_matches([' ', '\n', '\t']).len();
            out.truncate(l.max(before));
            if !out.ends_with('\n') {
                out.push('\n');
            }
        } else if inline {
            let l = out.trim_end_matches('\n').len();
            out.truncate(l.max(before));
            if !out.ends_with(' ') {
                out.push(' ');
            }
        } else if cell {
            let l = out.trim_end_matches('\n').len();
            out.truncate(l.max(before));
            out.push('\t');
        }
    }
    walk(p, from, to, &mut out);
    out
}

impl WebDocument {
    /// Where the element is that was asked for: its page and place, in
    /// points.
    pub fn picked(&self) -> Option<(usize, Rect)> {
        self.pages.iter().enumerate().find_map(|(i, p)| {
            let mut found = None;
            walk(&p.items, &mut |it, at| {
                if let Item::Spot(r) = it {
                    let r = at.transform_rect(r);
                    found = Some(found.map_or(r, |f: Rect| f.union(&r)));
                }
            });
            found.filter(|r| r.width() > 0.0 && r.height() > 0.0).map(|r| (i, r))
        })
    }
}

impl PagedDocument for WebDocument {
    fn format(&self) -> &'static str {
        self.kind
    }
    fn page_count(&self) -> usize {
        self.pages.len()
    }
    fn page_size(&self, i: usize) -> (f32, f32) {
        self.pages.get(i).map_or((0.0, 0.0), |p| p.size)
    }
    fn run_page(&self, i: usize, dev: &mut dyn Device, ctm: &Matrix) {
        if let Some(p) = self.pages.get(i) {
            paint::draw(&p.items, dev, ctm);
        }
    }
    fn page_text(&self, i: usize) -> String {
        self.pages.get(i).map(|p| p.text.clone()).unwrap_or_default()
    }
    fn links(&self, i: usize) -> Vec<Link> {
        let places = self.places.get_or_init(|| {
            let mut m = HashMap::new();
            for (i, p) in self.pages.iter().enumerate() {
                walk(&p.items, &mut |it, at| {
                    if let Item::Place(x, y, n) = it {
                        m.entry(n.clone()).or_insert((i, at.transform_xy(*x, *y).1));
                    }
                });
            }
            m
        });
        let mut v = Vec::new();
        if let Some(p) = self.pages.get(i) {
            walk(&p.items, &mut |it, at| {
                let Item::Link(r, to) = it else { return };
                let target = match to.strip_prefix('#') {
                    // The start of the file when the place is not known.
                    Some(n) => match places.get(n).or_else(|| places.get(&n[..n.rfind('#').map_or(0, |i| i + 1)])) {
                        Some(&(p, y)) => Target::Page(p, y),
                        None => return,
                    },
                    None => Target::Uri(to.to_string()),
                };
                v.push(Link { rect: at.transform_rect(r), target });
            });
        }
        v
    }
    fn headings(&self) -> Vec<Heading> {
        let mut v = Vec::new();
        if self.no_outline {
            return v;
        }
        for (page, p) in self.pages.iter().enumerate() {
            walk(&p.items, &mut |it, at| {
                if let Item::Heading(y, level, title) = it {
                    v.push(Heading { title: title.to_string(), level: *level, page, y: at.transform_xy(0.0, *y).1 });
                }
            });
        }
        v
    }
    fn info(&self) -> Info {
        self.info.clone()
    }
}

/// Goes over a list with the space that each thing is in.
fn walk(items: &[Item], f: &mut dyn FnMut(&Item, &Matrix)) {
    let mut stack = vec![Matrix::IDENTITY];
    for i in items {
        let m = *stack.last().unwrap();
        match i {
            Item::Space(own) => stack.push(own.concat(&m)),
            Item::Back => {
                stack.pop();
            }
            i => f(i, &m),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A page of 600 by 800 pixels without margins.
    fn page(css: &str, body: &str) -> WebDocument {
        let html = format!("<!DOCTYPE html><style>@page {{ size: 600px 800px; margin: 0 }} body {{ margin: 0; font: 16px/20px Arial }} {css}</style>{body}");
        open_html(html.as_bytes(), None, &Flow::default()).unwrap()
    }

    /// The areas filled with a colour on a page, in pixels: x, y, width and
    /// height.
    fn fills(d: &WebDocument, page: usize, c: [u8; 3]) -> Vec<[i32; 4]> {
        let mut v = Vec::new();
        walk(&d.pages[page].items, &mut |i, m| {
            if let Item::Fill { path, color, .. } = i {
                if color[..3] == c {
                    let r = path.transformed_bounds(m);
                    v.push([r.x0, r.y0, r.width(), r.height()].map(|v| (v / PT).round() as i32));
                }
            }
        });
        v
    }

    const RED: [u8; 3] = [255, 0, 0];
    const LIME: [u8; 3] = [0, 255, 0];
    const BLUE: [u8; 3] = [0, 0, 255];

    #[test]
    fn boxes_and_margins() {
        let d = page(".a { margin: 10px auto; width: 100px; padding: 5px 10px; border: 2px solid; background: red } .b { margin: 30px 0 0 20px; height: 10px; background: lime }", "<div class=a>x</div><div class=b></div>");
        // Padding and border are outside the width; margins meet.
        assert_eq!(fills(&d, 0, RED), [[238, 10, 124, 34]]);
        assert_eq!(fills(&d, 0, LIME), [[20, 74, 580, 10]]);
        let d = page("* { box-sizing: border-box } .a { width: 50%; min-height: 40px; padding: 5px; background: red } .b { height: calc(100% - 10px); background: lime } .c { height: 60px }", "<div class=a></div><div class=c><div class=b></div></div>");
        assert_eq!(fills(&d, 0, RED), [[0, 0, 300, 40]]);
        assert_eq!(fills(&d, 0, LIME), [[0, 40, 600, 50]]);
        // The margin of the first child is that of the parent.
        let d = page(".a { background: red } p { margin: 20px 0 }", "<div class=a><p>x</p></div>");
        assert_eq!(fills(&d, 0, RED), [[0, 20, 600, 20]]);
    }

    #[test]
    fn floats_and_placed_boxes() {
        let d = page(".f { float: right; width: 100px; height: 50px; background: red } .g { overflow: hidden; background: lime } .p { position: relative; height: 100px } .q { position: absolute; right: 10px; bottom: 5px; width: 20px; height: 10px; background: blue }", "<div class=f></div><div class=g>beside</div><div class=p><i class=q></i></div>");
        assert_eq!(fills(&d, 0, RED), [[500, 0, 100, 50]]);
        assert_eq!(fills(&d, 0, LIME), [[0, 0, 500, 20]]);
        assert_eq!(fills(&d, 0, BLUE), [[570, 105, 20, 10]]);
        let d = page(".f { float: left; width: 50px; height: 50px } .c { clear: both; height: 5px; background: red }", "<div class=f></div><div class=c></div>");
        assert_eq!(fills(&d, 0, RED), [[0, 50, 600, 5]]);
    }

    #[test]
    fn flexible_boxes() {
        let css = ".r { display: flex; gap: 10px; width: 400px; height: 60px } .r > * { background: red } .a { width: 50px } .b { flex: 1 } .c { flex: 2; align-self: center; height: 20px }";
        let d = page(css, "<div class=r><div class=a></div><div class=b></div><div class=c></div></div>");
        assert_eq!(fills(&d, 0, RED), [[0, 0, 50, 60], [60, 0, 110, 60], [180, 20, 220, 20]]);
        let d = page(".r { display: flex; justify-content: space-between; flex-wrap: wrap; width: 100px } .r > * { background: red; width: 40px; height: 10px }", "<div class=r><i></i><i></i><i></i></div>");
        assert_eq!(fills(&d, 0, RED), [[0, 0, 40, 10], [60, 0, 40, 10], [0, 10, 40, 10]]);
        // Items shrink, but not below what is in them.
        let d = page(".r { display: flex; width: 100px } .r > * { background: red; width: 80px; height: 10px } .r > :first-child { flex-shrink: 0 }", "<div class=r><i></i><i></i></div>");
        assert_eq!(fills(&d, 0, RED), [[0, 0, 80, 10], [80, 0, 20, 10]]);
        let d = page(".r { display: flex; flex-direction: column; height: 100px; width: 50px } .r > * { background: red } .b { flex: 1 } .c { margin-left: auto; width: 10px; height: 10px }", "<div class=r><div style='height: 20px'></div><div class=b></div><div class=c></div></div>");
        assert_eq!(fills(&d, 0, RED), [[0, 0, 50, 20], [0, 20, 50, 70], [40, 90, 10, 10]]);
    }

    #[test]
    fn grids() {
        let d = page(".g { display: grid; grid-template-columns: 100px 1fr 2fr; gap: 10px; width: 420px; grid-auto-rows: 30px } .g > * { background: red } .w { grid-column: 2 / -1 }", "<div class=g><i></i><i class=w></i><i></i></div>");
        assert_eq!(fills(&d, 0, RED), [[0, 0, 100, 30], [110, 0, 310, 30], [0, 40, 100, 30]]);
        let d = page(".g { display: grid; grid-template: \"h h\" 20px \"s m\" 1fr / 50px auto; height: 100px } .g > * { background: red } .m { grid-area: m } .h { grid-area: h }", "<div class=g><i class=m></i><i class=h></i></div>");
        assert_eq!(fills(&d, 0, RED), [[50, 20, 550, 80], [0, 0, 600, 20]]);
        let d = page(".g { display: grid; grid-template-columns: repeat(auto-fill, minmax(150px, 1fr)) } .g > * { background: red; height: 5px }", "<div class=g><i></i><i></i></div>");
        assert_eq!(fills(&d, 0, RED), [[0, 0, 150, 5], [150, 0, 150, 5]]);
    }

    #[test]
    fn tables() {
        let d = page("table { border-spacing: 5px; width: 200px } td { padding: 0; background: red; height: 10px } .a { width: 50px }", "<table><tr><td class=a><td><tr><td colspan=2></table>");
        assert_eq!(fills(&d, 0, RED), [[5, 5, 50, 10], [60, 5, 135, 10], [5, 20, 190, 10]]);
        let d = page("table { border-collapse: collapse } td { border: 2px solid blue; padding: 0; width: 30px; height: 10px }", "<table><tr><td rowspan=2><td><tr><td></table>");
        assert_eq!(d.page_count(), 1);
        assert!(fills(&d, 0, BLUE).contains(&[0, 0, 66, 2]));
        assert_eq!(page("", "<table><tr><td>a<td>b<tr><td>c</table>").page_text(0), "a\tb\nc\n");
    }

    #[test]
    fn pages() {
        // Lines are not cut, and two of them stay together.
        let d = page("div { height: 770px } p { margin: 0; background: red }", "<div></div><p>one<br>two<br>three<br>four</p>");
        assert_eq!((d.page_count(), d.page_text(0).as_str(), d.page_text(1).as_str()), (2, "", "one\ntwo\nthree\nfour\n"));
        let d = page("h1 { break-before: page } .k { break-inside: avoid; height: 500px }", "<p>a</p><h1>b</h1><div class=k>c</div><div class=k>d</div>");
        assert_eq!(d.page_count(), 3);
        // The head of a table is on each of its pages, and what is fixed too.
        let rows = "<tr><td>r</td></tr>".repeat(60);
        let d = page("footer { position: fixed; bottom: 0; height: 10px; width: 10px; background: lime }", &format!("<footer></footer><table><thead><tr><th>HEAD</th></tr></thead>{rows}</table>"));
        assert!(d.page_count() == 2 && d.page_text(1).starts_with("HEAD"), "{}", d.page_text(1));
        assert!((0..2).all(|i| fills(&d, i, LIME) == [[0, 790, 10, 10]]));
    }

    /// Sheets with names, sides, borders and margins of their own.
    #[test]
    fn sheets_of_their_own() {
        let d = page("@page wide { size: 900px 400px; margin: 50px 100px } @page :left { margin-top: 30px } i { display: block; height: 20px; background: red } .w { page: wide }", "<i></i><div><div class=w><i></i></div></div><i></i>");
        let size = |n: usize| (d.pages[n].size.0 / PT, d.pages[n].size.1 / PT);
        assert_eq!((d.pages.len(), size(0), size(1), size(2)), (3, (600.0, 800.0), (900.0, 400.0), (600.0, 800.0)));
        // A name counts more than a side.
        assert_eq!((fills(&d, 0, RED), fills(&d, 1, RED), fills(&d, 2, RED)), (vec![[0, 0, 600, 20]], vec![[100, 50, 700, 20]], vec![[0, 0, 600, 20]]));
        // Border, padding and background of the sheet, and that of the root
        // up to its border.
        let d = page("@page { margin: 10px; border: 5px solid blue; padding: 20px; background: red } html { background: lime }", "x");
        assert_eq!((fills(&d, 0, RED), fills(&d, 0, LIME)), (vec![[0, 0, 600, 800]], vec![[15, 15, 570, 770]]));
        // The first page is as wide as it is, others as they are.
        let d = page("@page :first { margin: 0 100px } i { display: block; height: 700px; background: red; break-inside: avoid }", "<i></i><i></i>");
        assert_eq!((fills(&d, 0, RED), fills(&d, 1, RED)), (vec![[100, 0, 400, 700]], vec![[0, 0, 600, 700]]));
        // Turned, and one left blank.
        let d = page("@page t { page-orientation: rotate-right } @page :blank { size: 100px }", "a<p style='page: t'>b<p style='page: t; break-before: right'>c<p style='page: t; break-before: right'>d");
        assert_eq!(d.pages.iter().map(|p| (p.size.0 / PT, p.text.trim().to_string())).collect::<Vec<_>>(), [(600.0, "a".to_string()), (800.0, "b".to_string()), (800.0, "c".to_string()), (100.0, String::new()), (800.0, "d".to_string())]);
        // A break after nothing, and margins that end with a page.
        assert_eq!(page("", "<div style='break-after: page'></div>x").pages.len(), 2);
        assert_eq!(page("", "<div style='height: 500px; margin-bottom: 900px'></div>").pages.len(), 1);
    }

    /// Rows of tables and lines of flexible boxes over the end of a page.
    #[test]
    fn rows_over_pages() {
        // The lines of a cell go on; what was in the middle begins at the top.
        let css = "table { border-spacing: 0 } td { padding: 0; vertical-align: middle } p { margin: 0; height: 500px } b, i { display: block; height: 200px; background: red } i { background: lime }";
        let d = page(css, "<p></p><table width=100%><tr><td><b></b><b></b><td><i></i></table>");
        let wide = |v: Vec<[i32; 4]>| v.into_iter().map(|r| (r[1], r[3])).collect::<Vec<_>>();
        assert_eq!((d.pages.len(), wide(fills(&d, 0, RED)), wide(fills(&d, 1, RED)), wide(fills(&d, 0, LIME))), (2, vec![(500, 200), (700, 200)], vec![(-100, 200)], vec![(500, 200)]));
        // One that is not to be cut goes to the next page, a forced break
        // after it or not.
        let d = page(css, "<p></p><table width=100%><tr style='break-inside: avoid'><td><b></b><b></b><tr style='break-before: page'><td><i></i></table>");
        assert_eq!((d.pages.len(), fills(&d, 0, RED).len(), fills(&d, 1, RED).len(), fills(&d, 2, LIME).len()), (3, 0, 2, 1));
        // What is taller than a page begins on one of its own, but not after
        // the border of what it is in.
        let tall = "<div style='contain: size; height: 1000px; background: red'></div>";
        assert_eq!((page(css, &format!("<i></i>{tall}")).pages.len(), page("", &format!("<div style='border-top: 9px solid'>{tall}</div>")).pages.len()), (3, 2));
        // A break by one box is for its whole line.
        let d = page(&format!("{css} div {{ display: flex; flex-wrap: wrap }} b, i {{ width: 50% }}"), "<div><b></b><b></b><i></i><i style='break-before: page'></i></div>");
        assert_eq!((fills(&d, 0, LIME), fills(&d, 1, LIME)), (vec![], vec![[0, 0, 300, 200], [300, 0, 300, 200]]));
    }

    /// The boxes in the margins share their side by what they need.
    #[test]
    fn boxes_in_margins() {
        let d = page("@page { margin: 100px; counter-increment: page 2; @top-left { content: ''; background: red } @top-right { content: ''; width: 25%; background: lime } @bottom-center { content: ''; width: 100px; height: 20px; margin-bottom: auto; background: blue } @left-middle { content: counter(page) '/' counter(pages) } }", "a<p style='break-before: page'>b");
        assert_eq!((fills(&d, 0, RED), fills(&d, 0, LIME), fills(&d, 0, BLUE)), (vec![[100, 0, 300, 100]], vec![[400, 0, 100, 100]], vec![[250, 700, 100, 20]]));
        let d = crate::formats::AnyDocument::Other(Box::new(d));
        let text = |n: usize| crate::output::trace::page(&d, n).unwrap().split("unicode=\"").skip(1).filter_map(|t| t.chars().next()).collect::<String>();
        assert_eq!((text(0), text(1)), ("a2/2".to_string(), "b4/2".to_string()));
    }

    #[test]
    fn whole_pixels() {
        // What flows has the pixel that is begun, what is placed has not.
        let html = "<!DOCTYPE html><style>@page { size: 500px 400px; margin: 50.4px } body { margin: 0 } i { position: absolute; width: 100%; height: 5px; top: 20px; background: lime } p { margin: 0; height: 5.3px; background: red }</style><i></i><p></p><p></p>";
        let d = open_html(html.as_bytes(), None, &Flow::default()).unwrap();
        assert_eq!((fills(&d, 0, RED), fills(&d, 0, LIME)), (vec![[50, 50, 400, 5], [50, 55, 400, 6]], vec![[50, 70, 399, 5]]));
        // The line of an item of a list without text is there for its mark.
        let d = page("li { font: 16px/20px Arial } ul { margin: 0 } p { margin: 0; height: 5px; background: red }", "<ul><li><a></a></ul><p></p>");
        assert_eq!(fills(&d, 0, RED), [[0, 20, 600, 5]]);
    }

    #[test]
    fn missing_pictures_and_formulas() {
        let at = |b: &str| fills(&page("i { display: inline-block; width: 7px; height: 5px; background: red }", b), 0, RED)[0][0];
        assert_eq!((at("<img src=no.png><i></i>"), at("<img src=no.png alt=''><i></i>"), at("<img src=no.png width=50 height=40><i></i>")), (16, 0, 50));
        assert!(page("", "<img src=no.png alt='a cat'>").page_text(0).contains("a cat"));
        assert!(at("<math><mfrac><mi>a</mi><mn>2</mn></mfrac></math><i></i>") > 4);
    }

    #[test]
    fn links_and_headings() {
        let d = page("", "<a href='https://example.com/'>x</a> <a href='#far'>y</a><div style='height:900px'></div><h2 id=far>Far <b>away</b></h2>");
        let l = d.links(0);
        assert_eq!(l.len(), 2);
        assert_eq!(l[0].target, Target::Uri("https://example.com/".into()));
        assert!(matches!(l[1].target, Target::Page(1, _)));
        assert_eq!(d.headings(), [Heading { title: "Far away".into(), level: 2, page: 1, y: d.headings()[0].y }]);
    }

    #[test]
    fn text_and_lists() {
        assert_eq!(page("ol { counter-reset: n } li::before { content: counters(n, '.') ' '; counter-increment: n }", "<ol><li>a<ol><li>b</ol><li>c</ol>").page_text(0), "1. 1 a\n1. 1.1 b\n2. 2 c\n");
        assert_eq!(page("b { text-transform: uppercase }", "<p>one\n  <b>two </b> three</p><pre>a\n b</pre>").page_text(0), "one TWO three\na\n b\n");
        assert_eq!(page("q { quotes: '<' '>' }", "<q>x</q>").page_text(0), "<x>\n");
        let d = page("", "<p dir=rtl>\u{5D0}\u{5D1} 12</p>");
        assert!(d.page_text(0).contains("12"));
    }

    #[test]
    fn put_as_the_reader_wants() {
        let html = format!("<!doctype html><style>@page {{ size: 200px 100px; margin: 0 }} p {{ background: red }}</style><div style='background: lime'>x</div><p>{}</p>", "word ".repeat(300));
        let with = |f: Flow| open_html(html.as_bytes(), None, &f).unwrap();
        let base = Flow { size: Some((300.0, 400.0)), ..Flow::default() };
        assert_eq!(with(Flow::default()).page_size(0), (150.0, 75.0));
        assert_eq!(with(Flow { prefer_css: true, ..base.clone() }).page_size(0), (150.0, 75.0));
        let small = with(base.clone());
        assert_eq!(small.page_size(0), (300.0, 400.0));
        let large = with(Flow { font_size: Some(24.0), ..base.clone() });
        assert!(large.page_count() > small.page_count());
        assert_eq!(with(Flow { css: "body * { display: none }".into(), ..base.clone() }).page_text(0), "");
        let filled = |f: Flow| {
            let d = with(f);
            (fills(&d, 0, RED).len(), fills(&d, 0, LIME).len())
        };
        assert_eq!(filled(base.clone()), (1, 1));
        assert_eq!(filled(Flow { plain: true, ..base }), (0, 0));
    }

    /// On which page, and how far down there in pixels, the first letters of
    /// each line of text are.
    fn lines(d: &WebDocument) -> Vec<(usize, i32, String)> {
        let mut v = Vec::new();
        for (n, p) in d.pages.iter().enumerate() {
            walk(&p.items, &mut |i, m| {
                if let Item::Text { run, .. } = i {
                    let s: String = run.glyphs.iter().filter_map(|g| run.font.unicode(g.code, g.len as usize)).map(|t| t.to_string()).collect();
                    v.push((n, (run.glyphs[0].trm.concat(m).f / PT).round() as i32, s));
                }
            });
        }
        v
    }

    fn rows(n: usize) -> String {
        (1..=n).map(|i| format!("<tr><td>r{i}</td></tr>")).collect()
    }

    #[test]
    fn placed_parts_of_tables() {
        // They leave an empty cell where they would have been.
        let css = "table { border-collapse: collapse; width: 600px } td { padding: 0; width: 200px } i { display: block; height: 20px; background: lime } b { display: block; width: 30px; height: 10px; background: red } .p { position: absolute }";
        let d = page(css, "<table><tr><td><i></i><td><i></i><td><i></i><tr><td><i></i><td class=p><b></b><td><i></i></table>");
        assert_eq!(fills(&d, 0, RED), [[200, 20, 30, 10]]);
        assert_eq!(fills(&d, 0, LIME).last(), Some(&[400, 20, 200, 20]));
        let d = page(css, "<table><tr><td><i></i><tr class=p><td><b></b><tr><td><i></i></table>");
        assert_eq!((fills(&d, 0, RED), fills(&d, 0, LIME).len()), (vec![[0, 20, 30, 10]], 2));
        // A cell as high as its style says has its text in the middle.
        let at = |css: &str| lines(&page(&format!("table {{ border-spacing: 0 }} td {{ padding: 0; height: 60px; {css} }}"), "<table><tr><td>a</table>"))[0].1;
        assert_eq!((at("") - at("vertical-align: top"), at("vertical-align: bottom") - at("")), (20, 20));
        // A row can be the base of what is placed in it.
        let d = page(css, "<table><tr><td><i></i><tr style='position: relative'><td><i></i><td class=p style='right: 0; top: 5px'><b></b></table>");
        assert_eq!(fills(&d, 0, RED), [[400, 25, 30, 10]]);
    }

    #[test]
    fn what_goes_beyond_a_box_goes_on_pages() {
        let css = "table { border-collapse: collapse } td { padding: 20px 0; border-bottom: 2px solid red }";
        let starts = |css: &str, body: &str| {
            let l = lines(&page(css, body));
            (l.len(), l.iter().filter(|l| l.0 == 1).map(|l| l.2.clone()).next().unwrap_or_default(), l.last().unwrap().0)
        };
        let table = format!("<table>{}</table>", rows(30));
        // What the body cuts off, the window does.
        for more in ["", "body { height: 100vh; overflow-y: auto }", "body { height: 300px; overflow: hidden }", "html { height: 300px; overflow: hidden }", "body { height: 300px }", "body { height: 1000px }"] {
            assert_eq!(starts(&format!("{css} {more}"), &table), (30, "r13".into(), 2), "{more}");
        }
        // No row is cut, and the line between two pages is on both.
        let d = page(&format!("{css} body {{ height: 300px }}"), &table);
        assert_eq!(fills(&d, 0, RED).len(), 12);
        assert!(fills(&d, 1, RED)[0][1] <= 0);
        // What is under such a box is where that ends, however the pages are.
        let d = page(&format!("{css} div {{ height: 1000px }} p {{ margin: 0 }}"), &format!("<div>{table}</div><p>end</p>"));
        let end = lines(&d).into_iter().find(|l| l.2 == "end").unwrap();
        assert!(end.0 == 1 && (200..220).contains(&end.1), "{end:?}");
        // Boxes that scroll on a screen do not on paper.
        assert_eq!(starts(&format!("{css} div {{ overflow: auto }} p {{ height: 400px; margin: 0 }}"), &format!("<p>a</p><div>{table}</div>")).1, "r7");
    }

    #[test]
    fn the_end_of_a_box_stays_with_what_is_last_in_it() {
        let at = |css: &str, body: &str| lines(&page(css, body)).iter().map(|l| (l.0, l.2.clone())).collect::<Vec<_>>();
        let css = "#s { height: 740px } .c { padding-bottom: 30px }";
        let on = |v: Vec<(usize, String)>| v.iter().map(|l| l.0).collect::<Vec<_>>();
        // The line has room, but not what is under it.
        assert_eq!(on(at(css, "<div id=s></div><div class=c>a</div>")), [0]);
        let css = "#s { height: 760px } .c { padding-bottom: 30px }";
        assert_eq!(on(at(css, "<div id=s></div><div class=c>a</div>")), [1]);
        let css = "#s { height: 700px } .c { padding-bottom: 30px }";
        assert_eq!(on(at(css, "<div id=s></div><div class=c>a<br>b<br>c<br>d</div>")), [0, 0, 1, 1]);
        assert_eq!(on(at(css, "<div id=s></div><div class=c><div>a</div><div>b</div><div>c</div><div>d</div></div>")), [0, 0, 0, 1]);
        // Rows with several lines are cut between these, with all cells at
        // their top.
        let css = "#s { height: 720px } table { border-collapse: collapse } td { padding: 0 }";
        let d = page(css, "<div id=s></div><table><tr><td>a<br>b<br>c<br>d<br>e<br>f<br>g<br>h<td>x</table><p>end");
        let l = lines(&d);
        assert_eq!(l.iter().filter(|l| l.0 == 0).count(), 5);
        assert_eq!(l.iter().find(|l| l.2 == "x").map(|l| (l.0, l.1)), l.first().map(|l| (l.0, l.1)));
        assert!(l.last().unwrap().1 < 130, "{l:?}");
    }

    #[test]
    fn made_smaller_for_what_is_far() {
        // Placed boxes and moved ones count, those that are cut off do not.
        let wide = |css: &str, body: &str| fills(&page("#f { width: 100px; height: 60px; background: red } p { margin: 0; height: 100px; width: 100px; background: lime }", &format!("<style>{css}</style><p></p>{body}")), 0, LIME)[0][2];
        assert_eq!(wide("#f { position: absolute; left: 650px }", "<div id=f></div>"), 80);
        assert_eq!(wide("#f { transform: translateX(650px) }", "<div id=f></div>"), 80);
        assert_eq!(wide("#f { position: fixed; left: 650px }", "<div id=f></div>"), 100);
        assert_eq!(wide("#f { position: absolute; left: 650px } div { position: relative; overflow: hidden }", "<div><div id=f></div></div>"), 100);
        assert_eq!(wide("body { overflow-x: hidden } #f { width: 750px }", "<div id=f></div>"), 80);
    }

    #[test]
    fn deeply_nested_boxes_keep_their_text() {
        for (from, to) in [("<div>", "</div>"), ("<span>", "</span>"), ("<table><tr><td>", "</table>"), ("<div style='display: flex'>", "</div>"), ("<div style='display: grid'>", "</div>"), ("<div style='float: left'>", "</div>"), ("<div style='display: inline-block'>", "</div>")] {
            let d = page("td { padding: 0 } table { border-spacing: 0 }", &format!("{}in{}<p>after</p>", from.repeat(700), to.repeat(700)));
            let l: Vec<String> = lines(&d).into_iter().map(|l| l.2).collect();
            assert_eq!(l, ["in", "after"], "{from}");
        }
    }

    #[test]
    fn pages_of_absurd_heights() {
        for css in ["margin-top: 1e30px", "margin-top: 1e9px", "height: 3e38px", "padding: 1e12px 0"] {
            let d = page("@page { size: 100px 50px }", &format!("<p style='{css}'>a</p><p>b</p>"));
            assert!((1..=210_000).contains(&d.pages.len()), "{css}: {}", d.pages.len());
        }
        for h in ["1e9", "1e12", "3e38"] {
            let d = page("@page { size: 100px 50px } i { display: inline-block; width: 1px }", &format!("<p>a<br><i style='height: {h}px'></i><br>b<br>c<br><i style='height: {h}px'></i><br>d</p>"));
            assert!((1..=210_000).contains(&d.pages.len()), "{h}: {}", d.pages.len());
        }
    }

    #[test]
    fn printed_as_asked() {
        let html = "<!doctype html><title>The title</title><style>@page { size: 400px 300px; margin: 40px } body { margin: 0; background: lime } #b { background: red; width: 100px; height: 50px; margin-top: 20px } @media screen { #b { width: 50px } } @media (prefers-color-scheme: dark) { #b { height: 10px } }</style><div id=b></div><h1>Head</h1>";
        let with = |f: Flow| open_live(html.as_bytes(), "", &|_| None, &|_| None, &f, &script::Rules::default(), &|_| {}).0;
        let base = Flow { size: Some((300.0, 225.0)), ..Flow::default() };
        let plain = with(base.clone());
        assert_eq!((fills(&plain, 0, RED), plain.headings().len()), (vec![[40, 60, 100, 50]], 1));
        assert_eq!(fills(&with(Flow { scale: Some(0.5), ..base.clone() }), 0, RED), [[40, 50, 50, 25]]);
        assert_eq!(fills(&with(Flow { screen: true, ..base.clone() }), 0, RED)[0][2], 50);
        assert_eq!(fills(&with(Flow { features: vec![("prefers-color-scheme".into(), "dark".into())], ..base.clone() }), 0, RED)[0][3], 10);
        assert!(!fills(&plain, 0, LIME).is_empty() && fills(&with(Flow { no_canvas: true, ..base.clone() }), 0, LIME).is_empty());
        // The paper lies as the rule says.
        assert_eq!(with(Flow { size: Some((225.0, 300.0)), ..base.clone() }).page_size(0), (225.0, 300.0));
        let turned = with(Flow { size: Some((225.0, 300.0)), chromium: true, ..base.clone() });
        assert_eq!((turned.page_size(0), fills(&turned, 0, RED)), ((300.0, 225.0), vec![[40, 60, 100, 50]]));
        // A sheet that is larger than the paper is made smaller, one that is
        // not is in the middle.
        let half = with(Flow { size: Some((150.0, 150.0)), chromium: true, ..base.clone() });
        assert_eq!((half.page_size(0), fills(&half, 0, RED)), ((150.0, 150.0), vec![[20, 55, 50, 25]]));
        let much = with(Flow { size: Some((600.0, 525.0)), chromium: true, ..base.clone() });
        assert_eq!((much.page_size(0), fills(&much, 0, RED)), ((600.0, 525.0), vec![[240, 260, 100, 50]]));
        let long = format!("{html}<div style='height: 2000px'></div>");
        let one = open_live(long.as_bytes(), "", &|_| None, &|_| None, &Flow { one_page: Some(0.0), ..base.clone() }, &script::Rules::default(), &|_| {}).0;
        assert!(one.page_count() == 1 && one.page_size(0).1 > 1500.0);
        let picked = with(Flow { pick: "div, h1".into(), ..base.clone() }).picked().unwrap();
        assert_eq!((picked.0, picked.1), (0, Rect::new(30.0, 45.0, 105.0, 82.5)));
        let d = with(Flow { header: "<style>p { color: red }</style><p class=x><span class=pageNumber></span>/<span class=totalPages>?</span> <b class=title></b></p>".into(), footer: "<p style='margin-left: auto'>end</p>".into(), no_outline: true, ..base });
        let mut texts = Vec::new();
        walk(&d.pages[0].items, &mut |i, m| {
            if let Item::Text { run, .. } = i {
                let s: String = run.glyphs.iter().filter_map(|g| run.font.unicode(g.code, g.len as usize)).map(|t| t.to_string()).collect();
                texts.push((s, run.glyphs[0].trm.concat(m).f, run.glyphs[0].trm.concat(m).e));
            }
        });
        assert!(d.headings().is_empty());
        let at = |s: &str| texts.iter().find(|t| t.0.contains(s)).unwrap_or_else(|| panic!("{s}: {texts:?}"));
        assert!(at("The").1 < 40.0 && at("end").1 > 190.0 && at("end").2 > 250.0, "{texts:?}");
        assert!(texts.iter().any(|t| t.0.starts_with('1')));
    }

    #[test]
    fn margins_of_pages_as_in_browsers() {
        let base = Flow { size: Some((612.0, 792.0)), margin: [Some(108.0); 4], no_outline: true, ..Flow::default() };
        // Where text is, in pixels, and its size.
        let texts = |header: &str, footer: &str| {
            let d = open_live(b"<p>1", "", &|_| None, &|_| None, &Flow { header: header.into(), footer: footer.into(), ..base.clone() }, &script::Rules::default(), &|_| {}).0;
            let mut v = Vec::new();
            walk(&d.pages[0].items, &mut |i, m| {
                if let Item::Text { run, .. } = i {
                    let t = run.glyphs[0].trm.concat(m);
                    v.push(((t.e / PT).round() as i32, (t.f / PT).round() as i32, (t.a.abs().max(t.d.abs()) / PT).round() as i32));
                }
            });
            v.split_off(1)
        };
        // The rules for `body` are for that of a page around both, whose
        // text is one pixel high.
        let css = |c: &str| format!("<html><head><style>{c}</style></head><body><p>a</p></body></html>");
        assert_eq!(texts(&css("body { font-size: 8rem; margin: 4rem auto }"), ""), [(0, 39, 8)]);
        assert_eq!(texts(&css("body { font-size: 10px; margin: 0 20px }"), "<p>b"), [(20, 39, 10), (20, 1024, 10)]);
        assert_eq!(texts(&css("html { font-size: 20px } p { margin: 0 }"), ""), [(0, 38, 20)]);
        assert_eq!(texts("<body style='font-size: 50px'>a</body>", "<style>#footer { padding: 0 }</style><b style='font-size: 10px'>b</b>"), [(0, 21, 1), (0, 1054, 10)]);
    }

    #[test]
    fn addresses() {
        assert_eq!(resolve("a/b.html", "../c/d%20e.png#x"), "c/d e.png");
        assert_eq!(resolve("b.html", "c.css?v=1"), "c.css");
        assert_eq!(resolve("b.html", "https://h/c.css?v=1"), "https://h/c.css?v=1");
        assert_eq!(resolve("https://h/a/b", "../c.css?v=1#x"), "https://h/c.css?v=1");
        assert_eq!(rebase("a{b:url(c.png)}", "https://h/s/x.css"), "a{b:url(whole:https://h/s/c.png)}");
        assert_eq!(rebase("a{background:url(x.png)} b{src:url('data:,') url(\"../y.woff\")}", "css/m.css"), "a{background:url(whole:css/x.png)} b{src:url('data:,') url(\"whole:y.woff\")}");
        assert_eq!(data_uri("data:text/plain,a%20b").unwrap(), b"a b");
        assert_eq!(quirks_of("<!-- x --><!doctype html><p>"), 0);
        assert_eq!(quirks_of("<html>"), 2);
        assert_eq!(quirks_of("<!DOCTYPE HTML PUBLIC \"-//W3C//DTD HTML 4.01 Transitional//EN\" \"http://www.w3.org/TR/html4/loose.dtd\">"), 1);
    }
}
