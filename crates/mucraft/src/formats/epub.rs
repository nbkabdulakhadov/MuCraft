//! Books: EPUB packages, FictionBook files and those that other readers
//! take out of their containers. Their chapters are HTML, which is laid
//! out by [`super::web`].

use super::web::{WebDocument, Options, BOOK};
use super::xml::{self, Element, Node};
use super::zip::Zip;
use super::{Flow, PagedDocument};
use crate::error::{Error, Result};

/// Pages of books start at the edge of their paper's margin.
const PLAIN: &str = "body { margin: 0 }";

fn options<'a>(kind: &'static str, css: &'a str, flow: &'a Flow) -> Options<'a> {
    Options { kind, paper: BOOK, print: false, css, quirks: 0, flow, drawings: None, rigid: false }
}

/// Opens an EPUB package.
pub fn open(zip: Zip, flow: &Flow) -> Result<Box<dyn PagedDocument>> {
    let container = zip.read_name("META-INF/container.xml").and_then(|d| xml::parse(&xml::decode_text(&d)));
    let path = container
        .as_ref()
        .and_then(|c| c.find("rootfile"))
        .and_then(|r| r.attr("full-path"))
        .map(String::from)
        .or_else(|| zip.entries.iter().find(|e| e.name.ends_with(".opf")).map(|e| e.name.clone()))
        .ok_or_else(|| Error::Syntax("EPUB without package document".into()))?;
    let opf = zip.read_name(&path).and_then(|d| xml::parse(&xml::decode_text(&d))).ok_or_else(|| Error::Syntax("bad OPF".into()))?;
    let get = |n: &str| opf.find(n).map(|t| t.text().trim().to_string()).unwrap_or_default();
    let mut files = std::collections::HashMap::new();
    for i in opf.find("manifest").iter().flat_map(|m| m.elements()) {
        if let (Some(id), Some(href)) = (i.attr("id"), i.attr("href")) {
            files.insert(id.to_string(), super::web::resolve(&path, href));
        }
    }
    let spine: Vec<String> = opf.find("spine").iter().flat_map(|s| s.elements()).filter_map(|i| files.get(i.attr("idref")?).cloned()).collect();
    if spine.is_empty() {
        return Err(Error::Syntax("EPUB has an empty spine".into()));
    }
    let d = WebDocument::chapters(get("title"), get("creator"), &spine, &|p| zip.read_name(p), &options("EPUB", PLAIN, flow));
    Ok(Box::new(d))
}

/// A book whose files were taken out of a container of another kind.
pub struct Book {
    pub kind: &'static str,
    pub title: String,
    pub author: String,
    /// The names of its chapters in order.
    pub spine: Vec<String>,
    pub files: std::collections::HashMap<String, Vec<u8>>,
    /// The style that everything starts from.
    pub css: &'static str,
}

impl Book {
    /// A book without chapters.
    pub fn new(kind: &'static str, css: &'static str) -> Book {
        Book { kind, title: String::new(), author: String::new(), spine: Vec::new(), files: Default::default(), css }
    }

    pub fn chapter(&mut self, name: &str, html: &str) {
        // This says that it is UTF-8, whatever the file says itself.
        self.files.insert(name.to_string(), ["\u{FEFF}", html].concat().into_bytes());
        self.spine.push(name.to_string());
    }
}


impl Book {
    pub fn open(&self, flow: &Flow) -> WebDocument {
        let css = [PLAIN, self.css].concat();
        WebDocument::chapters(self.title.clone(), self.author.clone(), &self.spine, &|p| self.files.get(p).cloned(), &options(self.kind, &css, flow))
    }
}

/// The user-agent style of converted FictionBook documents.
const FB2_CSS: &str = "
body { margin: 0 }
.section1 { page-break-before: always }
.title { text-align: center; font-weight: bold; font-size: 1.3em; margin: 1em 0 0.8em 0 }
.title p { text-indent: 0; margin: 0.15em 0 }
p { text-indent: 1.5em; margin: 0 }
.subtitle { text-align: center; font-weight: bold; text-indent: 0; margin: 0.6em 0 }
.epigraph { margin: 0.8em 0 0.8em 30%; font-style: italic }
.epigraph p { text-indent: 0 }
.author { text-align: right; font-style: italic; text-indent: 0; margin: 0.3em 0 }
.poem { margin: 0.8em 2em }
.stanza { margin: 0.6em 0 }
.v { text-indent: 0 }
blockquote { margin: 0.8em 2em }
.empty { height: 1em }
.cover { text-align: center; page-break-after: always }
.notes { page-break-before: always; font-size: 0.9em }
td, th { padding: 2px }
";

/// Opens a FictionBook 2 document.
pub fn open_fb2(data: &[u8], flow: &Flow) -> Result<WebDocument> {
    let root = xml::parse(&super::html::decode(data)).ok_or_else(|| Error::Syntax("bad FictionBook XML".into()))?;
    let html = fb2_to_html(&root);
    let css = [PLAIN, FB2_CSS].concat();
    let mut d = WebDocument::open(&html, "book.fb2", &|_| None, &options("FB2", &css, flow));
    let info = root.find("title-info");
    let get = |n: &str| info.and_then(|i| i.find(n)).map(|t| t.text().split_whitespace().collect::<Vec<_>>().join(" ")).unwrap_or_default();
    (d.info.title, d.info.author) = (get("book-title"), get("author"));
    Ok(d)
}

/// Converts a FictionBook tree to HTML; images become `data:` URIs.
fn fb2_to_html(root: &Element) -> Element {
    let mut bins = std::collections::HashMap::new();
    for b in root.elements().filter(|e| e.tag() == "binary") {
        if let Some(id) = b.attr("id") {
            let mime = b.attr("content-type").unwrap_or("image/jpeg");
            let data: String = b.text().chars().filter(|c| !c.is_whitespace()).collect();
            bins.insert(id.to_string(), format!("data:{mime};base64,{data}"));
        }
    }
    let el = |name: &str, class: Option<&str>, children: Vec<Node>| -> Element {
        Element { name: name.into(), attrs: class.map(|c| vec![("class".to_string(), c.to_string())]).unwrap_or_default(), children }
    };
    fn conv(e: &Element, depth: u32, bins: &std::collections::HashMap<String, String>, el: &dyn Fn(&str, Option<&str>, Vec<Node>) -> Element) -> Vec<Node> {
        let mut out = Vec::new();
        for c in &e.children {
            match c {
                Node::Text(t) => out.push(Node::Text(t.clone())),
                Node::Element(ch) => {
                    let kids = |d: u32| conv(ch, d, bins, el);
                    let node = match ch.tag() {
                        "section" => el("div", Some(if depth == 0 { "section1" } else { "section" }), kids(depth + 1)),
                        "title" => el("div", Some("title"), kids(depth)),
                        "subtitle" => el("p", Some("subtitle"), kids(depth)),
                        "epigraph" => el("div", Some("epigraph"), kids(depth)),
                        "poem" => el("div", Some("poem"), kids(depth)),
                        "stanza" => el("div", Some("stanza"), kids(depth)),
                        "v" => el("p", Some("v"), kids(depth)),
                        "text-author" => el("p", Some("author"), kids(depth)),
                        "cite" => el("blockquote", None, kids(depth)),
                        "empty-line" => el("div", Some("empty"), Vec::new()),
                        "emphasis" => el("em", None, kids(depth)),
                        "strong" => el("strong", None, kids(depth)),
                        "strikethrough" => el("s", None, kids(depth)),
                        "sub" | "sup" | "code" | "p" | "table" | "tr" | "td" | "th" => el(ch.tag(), None, kids(depth)),
                        "a" => {
                            let mut a = el("a", None, kids(depth));
                            a.attrs.extend(ch.attr("href").map(|h| ("href".to_string(), h.to_string())));
                            a
                        }
                        "image" => {
                            let href = ch.attr("href").unwrap_or("");
                            let src = bins.get(href.trim_start_matches('#')).cloned().unwrap_or_default();
                            let mut i = el("img", None, Vec::new());
                            i.attrs.push(("src".into(), src));
                            if let Some(alt) = ch.attr("alt") {
                                i.attrs.push(("alt".into(), alt.to_string()));
                            }
                            i
                        }
                        "body" => el("div", if ch.attr("name").is_some() { Some("notes") } else { None }, kids(0)),
                        _ => el("div", None, kids(depth)),
                    };
                    let mut node = node;
                    node.attrs.extend(ch.attr("id").map(|i| ("id".to_string(), i.to_string())));
                    out.push(Node::Element(node));
                }
            }
        }
        out
    }
    let mut body = Vec::new();
    // The cover image.
    if let Some(cp) = root.find("description").and_then(|d| d.find("coverpage")) {
        for img in cp.elements().filter(|e| e.tag() == "image") {
            if let Some(src) = bins.get(img.attr("href").unwrap_or("").trim_start_matches('#')) {
                let mut i = el("img", None, Vec::new());
                i.attrs.push(("src".into(), src.clone()));
                body.push(Node::Element(el("div", Some("cover"), vec![Node::Element(i)])));
            }
        }
    }
    for b in root.elements().filter(|e| e.tag() == "body") {
        let class = if b.attr("name").is_some() { Some("notes") } else { None };
        body.push(Node::Element(el("div", class, conv(b, 0, &bins, &el))));
    }
    el("html", None, vec![Node::Element(el("head", None, Vec::new())), Node::Element(el("body", None, body))])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fiction_book() {
        let d = open_fb2("<FictionBook><description><title-info><author><first-name>A</first-name><last-name>B</last-name></author><book-title>Kitob</book-title></title-info></description><body><section id='s1'><title><p>Bir</p></title><p>matn <emphasis>urg'u</emphasis></p><poem><stanza><v>qator</v></stanza></poem></section><section><title><p>Ikki</p></title><p>oxiri</p></section></body><body name='notes'><section id='n1'><p>izoh</p></section></body></FictionBook>".as_bytes(), &Flow::default()).unwrap();
        assert_eq!((d.info().title, d.page_count()), ("Kitob".into(), 3));
        assert_eq!(d.page_text(0), "Bir\nmatn urg'u\nqator\n");
        assert_eq!(d.page_text(2), "izoh\n");
    }
}
