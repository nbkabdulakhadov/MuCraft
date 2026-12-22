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
use crate::render::device::Device;
use crate::util::net::Url;
use css::{Decl, Media, Sheet};
use fonts::Fonts;
use layout::{Engine, Space};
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
fn sheets(root: &Element, path: &str, load: Load, media: &Media, flow: &Flow) -> (Sheet, String) {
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
    (sheet, all)
}

/// What `@page` rules say of the paper: for all pages, and for the first.
/// They do not change the size when it is `given`.
fn papers(sheet: &Sheet, usual: Paper, given: bool, turn: bool) -> (Paper, [f32; 4]) {
    let mut p = Paper { w: usual.w / PT, h: usual.h / PT, margin: usual.margin.map(|m| m / PT) };
    let mut first = None;
    let u = value::Units { em: 16.0, rem: 16.0, ex: 8.0, ch: 8.0, lh: 18.0, vw: p.w, vh: p.h, color: color::BLACK };
    let read = |d: &[Decl], p: &mut Paper, size: bool| {
        for d in d {
            let v = &d.value;
            match &*d.name {
                "size" if size => {
                    let mut sides = Vec::new();
                    let mut wide = None;
                    for t in v.iter() {
                        let mm = |a: f32, b: f32| Some((a * 96.0 / 25.4, b * 96.0 / 25.4));
                        let named = match t.ident() {
                            Some("a3") => mm(297.0, 420.0),
                            Some("a4") => mm(210.0, 297.0),
                            Some("a5") => mm(148.0, 210.0),
                            Some("a6") => mm(105.0, 148.0),
                            Some("a2") => mm(420.0, 594.0),
                            Some("a1") => mm(594.0, 841.0),
                            Some("a0") => mm(841.0, 1189.0),
                            Some("b4") => mm(250.0, 353.0),
                            Some("b5") => mm(176.0, 250.0),
                            Some("jis-b4") => mm(257.0, 364.0),
                            Some("jis-b5") => mm(182.0, 257.0),
                            Some("letter") => Some((816.0, 1056.0)),
                            Some("legal") => Some((816.0, 1344.0)),
                            Some("ledger" | "tabloid") => Some((1056.0, 1632.0)),
                            _ => None,
                        };
                        match (named, t.ident()) {
                            (Some(s), _) => (p.w, p.h) = s,
                            (_, Some("landscape")) => wide = Some(true),
                            (_, Some("portrait")) => wide = Some(false),
                            _ => sides.extend(u.px(t).filter(|v| *v > 10.0)),
                        }
                    }
                    if let Some(w) = sides.first() {
                        (p.w, p.h) = (*w, *sides.last().unwrap());
                    }
                    if wide.is_some_and(|w| w != (p.w > p.h)) {
                        (p.w, p.h) = (p.h, p.w);
                    }
                }
                n if n.starts_with("margin") => {
                    let l: Vec<Option<f32>> = v.iter().map(|t| if t.is("auto") { Some(0.0) } else { u.len(t).map(|l| l.of(p.w)) }).collect();
                    let g = |i: usize| l.get(i).copied().flatten();
                    let m = &mut p.margin;
                    match n {
                        "margin" => {
                            if let Some(a) = g(0) {
                                let b = g(1).unwrap_or(a);
                                let c = g(2).unwrap_or(a);
                                *m = [a, b, c, g(3).unwrap_or(b)];
                            }
                        }
                        "margin-top" => m[0] = g(0).unwrap_or(m[0]),
                        "margin-right" => m[1] = g(0).unwrap_or(m[1]),
                        "margin-bottom" => m[2] = g(0).unwrap_or(m[2]),
                        "margin-left" => m[3] = g(0).unwrap_or(m[3]),
                        _ => {}
                    }
                }
                _ => {}
            }
        }
    };
    for r in sheet.pages.iter().filter(|r| r.pseudo.is_empty() && r.name.is_empty()) {
        read(&r.decls, &mut p, !given);
    }
    if given && turn {
        // Only which way the paper lies.
        let mut own = Paper { w: 0.0, h: 0.0, margin: p.margin };
        sheet.pages.iter().filter(|r| r.pseudo.is_empty() && r.name.is_empty()).for_each(|r| read(&r.decls, &mut own, true));
        if own.w > 0.0 && own.w != own.h && p.w != p.h && (own.w > own.h) != (p.w > p.h) {
            (p.w, p.h) = (p.h, p.w);
        }
    }
    let mut q = p;
    for r in sheet.pages.iter().filter(|r| r.pseudo == "first" && r.name.is_empty()) {
        read(&r.decls, &mut q, false);
        first = Some(q.margin);
    }
    let least = if given { 1.0 } else { 40.0 };
    (p.w, p.h) = (p.w.clamp(least, 20_000.0), p.h.clamp(least, 20_000.0));
    let fix = |m: &mut [f32; 4]| {
        // Some room for the text remains.
        m.iter_mut().for_each(|v| *v = v.max(0.0));
        if m[1] + m[3] > p.w - 20.0 {
            (m[1], m[3]) = (0.0, 0.0);
        }
        if m[0] + m[2] > p.h - 20.0 {
            (m[0], m[2]) = (0.0, 0.0);
        }
    };
    fix(&mut p.margin);
    let mut f = first.unwrap_or(p.margin);
    fix(&mut f);
    (p, f)
}

/// Opens a file of HTML; `dir` is where the files are that it names.
pub fn open_html(data: &[u8], dir: Option<std::path::PathBuf>, flow: &Flow) -> crate::error::Result<WebDocument> {
    let text = super::html::decode(data);
    // Files called HTML are read as that, even when they look like XML.
    let html = super::html::parse_html(&text);
    let quirks = quirks_of(&super::html::decode(&data[..data.len().min(4096)]));
    let load = move |p: &str| -> Option<Vec<u8>> { std::fs::read(dir.as_ref()?.join(p)).ok() };
    if !script::has_scripts(&html) {
        return Ok(WebDocument::open(&html, "index.html", &load, &Options { kind: "HTML", paper: SHEET, print: true, css: "", quirks, flow, drawings: None }));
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
    let o = Options { kind: "HTML", paper: SHEET, print: true, css: "", quirks, flow, drawings: None };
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

/// What goes into the margin at the top or at the bottom of a page.
#[allow(clippy::too_many_arguments)]
fn strip(template: &Element, bottom: bool, values: &[(&str, String)], size: (f32, f32), media: &Media, shared: &Arc<fonts::Shared>) -> Vec<Item> {
    use super::xml::Node as Part;
    fn styles(e: &Element, out: &mut Vec<Part>) {
        match e.tag() {
            "style" => out.push(Part::Element(e.clone())),
            _ => e.elements().for_each(|c| styles(c, out)),
        }
    }
    fn filled(e: &Element, values: &[(&str, String)]) -> Element {
        let class = e.attr("class").unwrap_or("");
        let value = class.split_ascii_whitespace().find_map(|c| values.iter().find(|v| v.0 == c));
        let children = match value {
            Some((_, v)) => vec![Part::Text(v.clone())],
            None => e.children.iter().filter(|c| !matches!(c, Part::Element(e) if matches!(e.tag(), "style" | "script" | "link"))).map(|c| if let Part::Element(e) = c { Part::Element(filled(e, values)) } else { c.clone() }).collect(),
        };
        Element { name: e.name.clone(), attrs: e.attrs.clone(), children }
    }
    let make = |name: &str, style: &str, children: Vec<Part>| Element { name: name.into(), attrs: vec![("style".into(), style.into())], children };
    let mut head = Vec::new();
    styles(template, &mut head);
    let body = filled(template.find("body").unwrap_or(template), values);
    let place = if bottom { "bottom: 0; padding-bottom: 0.4cm; align-items: flex-end" } else { "top: 0; padding-top: 0.4cm; align-items: flex-start" };
    let strip = make("div", &format!("position: absolute; left: 0; width: 100%; box-sizing: border-box; display: flex; {place}"), body.children);
    let html = make("html", "font-size: 10px; margin: 0", vec![Part::Element(make("head", "", head)), Part::Element(make("body", "margin: 0", vec![Part::Element(strip)]))]);
    // As high as the page, of which the strip has the top or the bottom.
    let flow = Flow { size: Some(size), margin: [Some(0.0); 4], screen: !media.print, features: media.features.to_vec(), ..Flow::default() };
    let o = Options { kind: "HTML", paper: SHEET, print: true, css: "", quirks: 0, flow: &flow, drawings: None };
    lay_out(&html, "header.html", &|_| None, &o, shared).into_iter().next().map(|p| p.items).unwrap_or_default()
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

/// The pages of one file, made with room for deeply nested elements.
fn pages_of(html: &Element, path: &str, load: Load, o: &Options, shared: &Arc<fonts::Shared>) -> Vec<Page> {
    std::thread::scope(|s| {
        let made = std::thread::Builder::new().stack_size(128 << 20).spawn_scoped(s, || lay_out(html, path, load, o, shared));
        match made {
            Ok(t) => t.join().unwrap_or_else(|e| std::panic::resume_unwind(e)),
            Err(_) => Vec::new(),
        }
    })
}

/// The pages of one file.
fn lay_out(html: &Element, path: &str, load: Load, o: &Options, shared: &Arc<fonts::Shared>) -> Vec<Page> {
    let mut pages_out = Vec::new();
    let base = base_of(html, path);
    // The paper decides what rules apply, and rules what paper it is.
    let usual = o.usual();
    let zoom = o.flow.scale.filter(|s| *s > 0.0).unwrap_or(1.0);
    let mut media = Media { width: (usual.w - usual.margin[1] - usual.margin[3]) / PT / zoom, height: (usual.h - usual.margin[0] - usual.margin[2]) / PT / zoom, print: o.print && !o.flow.screen, features: Rc::new(o.flow.features.clone()) };
    let (mut sheet, mut text) = sheets(html, &base, load, &media, o.flow);
    if o.flow.no_page_rules {
        sheet.pages.clear();
    }
    let (paper, first) = papers(&sheet, usual, o.flow.size.is_some() && !o.flow.prefer_css, o.flow.css_turns);
    // Whole pixels, as browsers print: what flows has the one that is
    // begun, too, what is placed on the sheet has not.
    let whole = |v: f32| if o.print { (v - 0.01).ceil() } else { v };
    let room = ((paper.w - paper.margin[1] - paper.margin[3]) / zoom, (paper.h - paper.margin[0] - paper.margin[2]) / zoom);
    let size = (whole(room.0), whole(room.1));
    let view = if o.print { ((room.0 + 0.01).floor(), (room.1 + 0.01).floor()) } else { room };
    if (view.0 - media.width).abs() > 0.1 || (view.1 - media.height).abs() > 0.1 {
        (media.width, media.height) = view;
        (sheet, text) = sheets(html, &base, load, &media, o.flow);
        if o.flow.no_page_rules {
            sheet.pages.clear();
        }
    }
    let read = |u: &str| data_uri(u).or_else(|| load(&resolve(&base, u)));
    let mut fonts = Fonts::new(shared.clone(), &base, read);
    fonts.serif = !o.print;
    for f in &sheet.faces {
        fonts.add(f);
    }
    let pages_rules = sheet.pages.clone();
    let wrapped;
    let html = if html.tag() == "html" || html.find("body").is_none() {
        html
    } else {
        wrapped = html.find("html").unwrap_or(html);
        wrapped
    };
    let dom = Dom::new(html);
    let mut maker = Maker::new(&dom, &o.first_rules(), sheet, text, &fonts, load, &base, media.clone(), o.quirks);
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
    // Wider than the page: all of it is made smaller, as browsers do.
    let mut width = size.0;
    let mut scale = 1.0;
    let mut engine = Engine::new(&fonts, size);
    engine.sheet = view;
    engine.quirks = o.quirks > 0;
    let (mut flow, mut fixed) = engine.run(&root);
    let wide = reach(&flow, 0.0, 0).min(size.0 * 1.5);
    if o.print && wide > size.0 + 1.0 {
        scale = size.0 / wide;
        width = wide;
        engine = Engine::new(&fonts, (width, size.1 / scale));
        engine.sheet = (view.0 / scale, view.1 / scale);
        engine.quirks = o.quirks > 0;
        (flow, fixed) = engine.run(&root);
    }
    let height = size.1 / scale;
    let first_height = whole((paper.h - first[0] - first[2]) / zoom) / scale;
    let mut pages = page::Pages::new(first_height, height);
    let (mut placed, _) = page::set(&flow, 0.0, 0.0, &pages);
    let (mut paper, mut first) = (paper, first);
    if let Some(least) = o.flow.one_page {
        pages = page::Pages::endless();
        placed = page::set(&flow, 0.0, 0.0, &pages).0;
        first = paper.margin;
        let end = placed.h.max(content_end(&placed, 0)).ceil() * scale * zoom;
        paper.h = (end + first[0] + first[2]).max(least / PT);
        pages = page::Pages::endless();
    }
    // From here on both sizes in one.
    let scale = scale * zoom;
    let fixed: Vec<page::Placed> = fixed.iter().map(|k| page::set(&k.frag, k.x, k.y, &page::Pages::endless()).0).collect();
    let count = if o.flow.one_page.is_some() { 1 } else { pages.number((placed.h.max(content_end(&placed, 0)) - 0.5).max(0.0)) + 1 };
    let pictures = |u: &str| maker.picture(u);
    // The background of the root is that of the page.
    let back = [Some(&root), root.kids.iter().find(|k| k.style.own.display != Display::Inline && matches!(k.kind, Kind::Box))].into_iter().flatten().map(|n| &n.style).find(|s| s.own.back[3] > 0 || !s.own.layers.is_empty()).filter(|_| !o.flow.no_canvas).cloned();
    let bare: Vec<Rc<Style>> = if o.flow.no_canvas { [Some(&root), root.kids.iter().find(|k| matches!(k.kind, Kind::Box))].into_iter().flatten().map(|n| n.style.clone()).collect() } else { Vec::new() };
    for n in 0..count {
        let m = (if n == 0 { first } else { paper.margin }).map(|v| if o.print { v.round() } else { v });
        // On one page the background goes to its end.
        let high = if o.flow.one_page.is_some() { (paper.h - m[0] - m[2]) / scale } else { height };
        let mut p = paint::Painter::new(&pictures, (width, high));
        p.high = o.flow.one_page.map(|_| high);
        p.bare = bare.clone();
        p.page(&placed, &fixed, &pages, n, back.as_deref());
        let mut items = vec![Item::Space(Matrix::new(PT * scale, 0.0, 0.0, PT * scale, m[3] * PT, m[0] * PT))];
        let mut cut = crate::raster::path::Path::new();
        cut.rect(-m[3] / scale, 0.0, paper.w / scale, if o.flow.one_page.is_some() { high } else { pages.start(n + 1) - pages.start(n) });
        items.push(Item::Clip(cut, false));
        if n == 0 {
            items.push(Item::Place(0.0, 0.0, format!("{base}#").into()));
        }
        items.append(&mut p.out);
        items.push(Item::Pop);
        items.push(Item::Back);
        pages_out.push(Page { size: (paper.w * PT, paper.h * PT), items, text: page_text(&placed, pages.start(n), pages.start(n + 1)) });
    }
    margins(&mut pages_out, &pages_rules, &maker, &fonts, &paper, &first, &pictures);
    let strips: Vec<(Element, bool)> = [(&o.flow.header, false), (&o.flow.footer, true)].into_iter().filter(|s| !s.0.trim().is_empty()).map(|(t, b)| (super::html::parse_html(t), b)).collect();
    if !strips.is_empty() {
        let title = html.find("title").map(|t| t.text().split_whitespace().collect::<Vec<_>>().join(" ")).unwrap_or_default();
        let (count, date) = (pages_out.len(), today());
        for (n, p) in pages_out.iter_mut().enumerate() {
            let values = [("date", date.clone()), ("title", title.clone()), ("url", o.flow.url.clone()), ("pageNumber", (n + 1).to_string()), ("totalPages", count.to_string())];
            for (t, bottom) in &strips {
                p.items.extend(strip(t, *bottom, &values, p.size, &media, shared));
            }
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
    let (sheet, text) = sheets(html, &base, load, &media, flow);
    let read = |u: &str| data_uri(u).or_else(|| load(&resolve(&base, u)));
    let mut fonts = Fonts::new(shared.clone(), &base, read);
    for f in &sheet.faces {
        fonts.add(f);
    }
    let dom = Dom::new(html);
    let mut maker = Maker::new(&dom, "", sheet, text, &fonts, load, &base, media, quirks);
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

/// What `@page` rules put in the margins.
#[allow(clippy::too_many_arguments)]
fn margins(pages: &mut [Page], rules: &[css::PageRule], maker: &Maker, fonts: &Fonts, paper: &Paper, first: &[f32; 4], pictures: &dyn Fn(&str) -> Option<Rc<Pic>>) {
    if rules.iter().all(|r| r.boxes.is_empty()) {
        return;
    }
    let count = pages.len();
    for n in 0..count {
        let m = if n == 0 { *first } else { paper.margin };
        let applies = |r: &&css::PageRule| r.name.is_empty() && match &r.pseudo[..] {
            "" => true,
            "first" => n == 0,
            "left" => n % 2 == 1,
            "right" => n % 2 == 0,
            _ => false,
        };
        let mut found: HashMap<&str, Vec<&Decl>> = HashMap::new();
        let mut list: Vec<&css::PageRule> = rules.iter().filter(applies).collect();
        list.sort_by_key(|r| match &r.pseudo[..] {
            "" => 0,
            "first" => 2,
            _ => 1,
        });
        let mut own: Vec<&Decl> = Vec::new();
        for r in list {
            own.extend(&r.decls);
            for (name, d) in &r.boxes {
                found.entry(name).or_default().extend(d);
            }
        }
        let (iw, ih) = (paper.w - m[1] - m[3], paper.h - m[0] - m[2]);
        for (name, decls) in found {
            let (area, align, down) = match name {
                "top-left-corner" => ((0.0, 0.0, m[3], m[0]), Align::Right, 0.5),
                "top-left" => ((m[3], 0.0, iw, m[0]), Align::Left, 0.5),
                "top-center" => ((m[3], 0.0, iw, m[0]), Align::Center, 0.5),
                "top-right" => ((m[3], 0.0, iw, m[0]), Align::Right, 0.5),
                "top-right-corner" => ((paper.w - m[1], 0.0, m[1], m[0]), Align::Left, 0.5),
                "bottom-left-corner" => ((0.0, paper.h - m[2], m[3], m[2]), Align::Right, 0.5),
                "bottom-left" => ((m[3], paper.h - m[2], iw, m[2]), Align::Left, 0.5),
                "bottom-center" => ((m[3], paper.h - m[2], iw, m[2]), Align::Center, 0.5),
                "bottom-right" => ((m[3], paper.h - m[2], iw, m[2]), Align::Right, 0.5),
                "bottom-right-corner" => ((paper.w - m[1], paper.h - m[2], m[1], m[2]), Align::Left, 0.5),
                "left-top" => ((0.0, m[0], m[3], ih), Align::Center, 0.0),
                "left-middle" => ((0.0, m[0], m[3], ih), Align::Center, 0.5),
                "left-bottom" => ((0.0, m[0], m[3], ih), Align::Center, 1.0),
                "right-top" => ((paper.w - m[1], m[0], m[1], ih), Align::Center, 0.0),
                "right-middle" => ((paper.w - m[1], m[0], m[1], ih), Align::Center, 0.5),
                "right-bottom" => ((paper.w - m[1], m[0], m[1], ih), Align::Center, 1.0),
                _ => continue,
            };
            let parent = Style::root();
            let metrics = |f: &Font| fonts.units(f);
            let c = Context { rem: 16.0, vw: paper.w, vh: paper.h, metrics: &metrics, attr: &|_| None };
            let mut page = parent.child();
            page.apply(&own.iter().copied().filter(|d| !d.name.starts_with("margin") && &*d.name != "size").collect::<Vec<_>>(), &parent, &c);
            let mut s = Style { text: page.text.clone(), own: Own::default() };
            (s.own.display, s.text.align) = (Display::Block, align);
            s.apply(&decls, &page, &c);
            s.settle(false);
            let Some(content) = s.own.content.clone().filter(|c| !c.is_empty()) else { continue };
            let s = Rc::new(s);
            let mut node = Node::new(s.clone(), Kind::Box);
            let inner = Rc::new(s.child());
            for c in content.iter() {
                let text = match c {
                    Content::Text(t) => t.to_string(),
                    Content::Counter(n2, _, st) => match &**n2 {
                        "page" => maker.number(n as i32 + 1, st),
                        "pages" => maker.number(count as i32, st),
                        _ => maker.number(0, st),
                    },
                    Content::Image(value::Image::Url(u)) => {
                        let mut p = s.child();
                        p.own.display = Display::InlineBlock;
                        node.kids.push(Node::new(Rc::new(p), Kind::Picture(pictures(u))));
                        continue;
                    }
                    _ => continue,
                };
                node.kids.push(Node::new(inner.clone(), Kind::Text(text)));
            }
            boxes::arrange(&mut node);
            let mut e = Engine::new(fonts, (area.2, area.3));
            let frame = e.margins(&node, area.2);
            let f = e.layout(&node, Space::of(area.2, Some(area.3)));
            let down = match s.own.valign {
                VAlign::Top => 0.0,
                VAlign::Bottom => 1.0,
                VAlign::Middle => 0.5,
                _ => down,
            };
            let y = area.1 + frame[0] + ((area.3 - f.h - frame[0] - frame[2]) * down).max(0.0);
            let (b, _) = page::set(&f, area.0 + frame[3], y, &page::Pages::endless());
            let mut p = paint::Painter::new(pictures, (paper.w, paper.h));
            p.page(&b, &[], &page::Pages::endless(), 0, None);
            let page = &mut pages[n];
            page.items.push(Item::Space(Matrix::scale(PT, PT)));
            page.items.append(&mut p.out);
            page.items.push(Item::Back);
        }
    }
}

/// How far to the right what is in a box goes.
fn reach(f: &layout::Frag, x: f32, depth: u32) -> f32 {
    let o = &f.style.own;
    let own = x + f.w;
    if depth > 200 || o.hidden && matches!(f.what, layout::What::Box) || !o.steps.is_empty() {
        return own;
    }
    if matches!(f.what, layout::What::Text(_)) {
        return own;
    }
    f.kids.iter().filter(|k| !(matches!(k.frag.what, layout::What::Box) && k.frag.style.own.position == Position::Absolute)).map(|k| reach(&k.frag, x + k.x, depth + 1)).fold(if depth == 0 { 0.0 } else { own }, f32::max)
}

/// How far down there is something to see.
fn content_end(p: &page::Placed, depth: u32) -> f32 {
    let o = &p.frag.style.own;
    let mut end = p.y + p.h;
    if depth < 200 && !o.hidden {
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
            layout::What::Columns(f, _) => {
                walk(f, f32::MIN, f32::MAX, out);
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
        assert_eq!(with(Flow { size: Some((225.0, 300.0)), css_turns: true, ..base.clone() }).page_size(0), (300.0, 225.0));
        let long = format!("{html}<div style='height: 2000px'></div>");
        let one = open_live(long.as_bytes(), "", &|_| None, &|_| None, &Flow { one_page: Some(0.0), ..base.clone() }, &script::Rules::default(), &|_| {}).0;
        assert!(one.page_count() == 1 && one.page_size(0).1 > 1500.0);
        let picked = with(Flow { pick: "div, h1".into(), ..base.clone() }).picked().unwrap();
        assert_eq!((picked.0, picked.1), (0, Rect::new(30.0, 45.0, 105.0, 82.5)));
        let d = with(Flow { header: "<style>p { color: red }</style><p class=x><span class=pageNumber></span>/<span class=totalPages>?</span> <b class=title></b></p>".into(), footer: "<p style='margin-left: auto'>end</p>".into(), no_outline: true, ..base });
        let mut texts = Vec::new();
        walk(&d.pages[0].items, &mut |i, m| {
            if let Item::Text { run, .. } = i {
                let s: String = run.glyphs.iter().filter_map(|g| run.font.unicode(g.code, g.len as usize)).collect();
                texts.push((s, run.glyphs[0].trm.concat(m).f, run.glyphs[0].trm.concat(m).e));
            }
        });
        assert!(d.headings().is_empty());
        let at = |s: &str| texts.iter().find(|t| t.0.contains(s)).unwrap_or_else(|| panic!("{s}: {texts:?}"));
        assert!(at("The").1 < 40.0 && at("end").1 > 190.0 && at("end").2 > 250.0, "{texts:?}");
        assert!(texts.iter().any(|t| t.0.starts_with('1')));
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
