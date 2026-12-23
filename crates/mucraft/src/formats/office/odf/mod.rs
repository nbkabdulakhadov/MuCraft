//! OpenDocument files (ISO/IEC 26300) and those of OpenOffice.org 1 that
//! they come from: texts, spreadsheets, presentations, drawings and
//! formulas, as packages or as single XML files.

mod body;
mod chart;
mod formats;
mod inline;
pub(crate) mod math;
mod pages;
mod shapes;
mod sheets;
mod text;

use super::dom::{Dom, El};
use super::locked::Locks;
use super::word::{Chars, Line, LineHeight, Para, TabStop};
use super::{docx, slides, xlsx};
use crate::error::{Error, Result};
use crate::formats::zip::Zip;
use crate::formats::{Comment, Flow, PagedDocument};
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

/// Whether a zip archive holds such a document.
pub fn is_odf(z: &Zip) -> bool {
    let kind = z.read_name("mimetype").unwrap_or_default();
    kind.starts_with(b"application/vnd.oasis.opendocument") || kind.starts_with(b"application/vnd.sun.xml") || z.find("content.xml").is_some() && (z.find("META-INF/manifest.xml").is_some() || z.find("styles.xml").is_some())
}

/// Whether text is such a document in one file.
pub fn is_flat(head: &str) -> bool {
    head.contains("urn:oasis:names:tc:opendocument") && head.contains("document")
}

/// The files of a document.
pub struct Files {
    zip: Option<Zip>,
    locks: Option<Locks>,
}

impl Files {
    /// What a reference leads to.
    pub fn get(&self, href: &str) -> Option<Vec<u8>> {
        let name = href.trim_start_matches('#').trim_start_matches("./");
        if name.is_empty() || name.contains(':') {
            return None;
        }
        let z = self.zip.as_ref()?;
        let whole = crate::formats::xml::unescape(name);
        let (name, d) = z.read_name(name).map(|d| (name, d)).or_else(|| Some((&whole[..], z.read_name(&whole)?)))?;
        let d = match &self.locks {
            Some(l) => l.open(name, d).ok()?,
            None => d,
        };
        Some(d).filter(|d| !d.is_empty())
    }
}

pub fn open(z: Zip, flow: &Flow) -> Result<Box<dyn PagedDocument>> {
    let kind = String::from_utf8_lossy(&z.read_name("mimetype").unwrap_or_default()).into_owned();
    let locks = z.read_name("META-INF/manifest.xml").and_then(|m| Locks::new(m, &flow.password));
    // Those of today are packages within a protected package.
    if let (Some(l), Some(d)) = (&locks, z.read_name("encrypted-package")) {
        let inner = Zip::open(l.open("encrypted-package", d)?.into()).ok_or_else(|| Error::Syntax("the protected package is no package".into()))?;
        if inner.find("encrypted-package").is_some() {
            return Err(Error::Syntax("a protected package within another".into()));
        }
        return open(inner, flow);
    }
    let part = |n: &str| {
        let d = z.read_name(n).unwrap_or_default();
        Ok::<_, Error>(Dom::parse(match &locks {
            Some(l) => l.open(n, d)?,
            None => d,
        }))
    };
    let (content, styles, meta) = (part("content.xml")?, part("styles.xml")?, part("meta.xml")?);
    let files = Files { zip: Some(z), locks };
    read(&content, &styles, &meta, &files, &kind, flow)
}

/// Whether text is a formula in MathML by itself.
pub fn is_math(head: &str) -> bool {
    // The first element, after declarations and remarks.
    let mut t = head.trim_start_matches('\u{FEFF}').trim_start();
    while let Some(r) = t.strip_prefix("<?").or_else(|| t.strip_prefix("<!")) {
        let end = if r.starts_with("--") { r.find("-->").map(|i| i + 3) } else { r.find('>').map(|i| i + 1) };
        match end {
            Some(i) => t = r[i..].trim_start(),
            None => return false,
        }
    }
    let name = t.strip_prefix('<').unwrap_or("").split(|c: char| c.is_whitespace() || c == '>' || c == '/').next().unwrap_or("");
    name.rsplit(':').next() == Some("math")
}

pub fn open_flat(d: &[u8], flow: &Flow) -> Result<Box<dyn PagedDocument>> {
    let dom = Dom::parse(d.to_vec());
    let kind = dom.root().attr("mimetype").unwrap_or("").to_string();
    read(&dom, &dom, &dom, &Files { zip: None, locks: None }, &kind, flow)
}

fn read(content: &Dom, styles: &Dom, meta: &Dom, files: &Files, kind: &str, flow: &Flow) -> Result<Box<dyn PagedDocument>> {
    let mut o = Odf::new(content.root(), Some(styles.root()), files, flow);
    // Old documents tell their class, and some have no type beside it.
    let class = content.root().attr("class").unwrap_or("");
    let old = kind.contains("sun.xml") || !class.is_empty();
    o.old = old;
    let get = |n: &str| meta.root().find(n).map(|e| e.text()).unwrap_or_default();
    let info = (get("title"), get("initial-creator"));
    // The kinds of old documents are known by their names only.
    if content.root().name() == "math" {
        return math::open(content.root(), info, flow);
    }
    let body = o.body.ok_or_else(|| Error::Syntax("no text in the document".into()))?;
    let part = body.elements().find(|e| matches!(e.name(), "text" | "spreadsheet" | "presentation" | "drawing" | "chart"));
    let what = match part.map(|p| p.name()) {
        Some(n) => n,
        None if kind.contains("calc") || class == "spreadsheet" => "spreadsheet",
        None if kind.contains("impress") || class == "presentation" => "presentation",
        None if kind.contains("draw") || class == "drawing" => "drawing",
        None => "text",
    };
    let body = part.unwrap_or(body);
    let names = match (what, old) {
        ("spreadsheet", false) => "ODS",
        ("spreadsheet", true) => "SXC",
        ("presentation", false) => "ODP",
        ("presentation", true) => "SXI",
        ("drawing", false) => "ODG",
        ("drawing", true) => "SXD",
        ("text", true) => "SXW",
        _ => "ODT",
    };
    match what {
        "spreadsheet" => xlsx::open(sheets::read(&o, body, info), "xl/workbook.xml", names, flow),
        "presentation" | "drawing" | "chart" => Ok(Box::new(slides::open(pages::read(&o, body, info)?, "ppt/presentation.xml", names, flow)?)),
        _ => Ok(Box::new(docx::open_made(text::read(&o, body, info), names, flow)?)),
    }
}

/// Where automatic styles are looked up: those of the text, or those of
/// headers and master pages.
pub type Scope = usize;

type Names<'a> = HashMap<(&'a str, &'a str), El<'a>>;

pub struct Odf<'a> {
    pub files: &'a Files,
    pub body: Option<El<'a>>,
    styles: Names<'a>,
    auto: [Names<'a>; 2],
    defaults: HashMap<&'a str, El<'a>>,
    /// List styles by name, also by scope.
    lists: [HashMap<&'a str, El<'a>>; 3],
    pub outline: Option<El<'a>>,
    pub layouts: HashMap<&'a str, El<'a>>,
    pub masters: Vec<El<'a>>,
    /// The families of fonts by their names here, and their kinds.
    fonts: HashMap<&'a str, (String, &'static str)>,
    /// Gradients, pictures, dashes and the like by kind and name.
    named: Names<'a>,
    /// Styles of numbers.
    pub data: HashMap<&'a str, El<'a>>,
    chains: RefCell<HashMap<(Scope, &'a str, &'a str), Chain<'a>>>,
    chars: RefCell<HashMap<(Scope, &'a str), Rc<Chars>>>,
    /// Distance of the usual tab stops.
    pub tab: f32,
    /// A document of OpenOffice.org 1.
    pub old: bool,
    /// The layers of drawings.
    pub layers: Vec<El<'a>>,
    /// What fields say on the page that is read.
    pub fields: RefCell<HashMap<&'static str, String>>,
    /// The controls of forms by their names.
    controls: HashMap<&'a str, El<'a>>,
    pub asked: &'a Flow,
}

/// The elements of a style and of those it comes from, its own first.
pub type Chain<'a> = Rc<Vec<El<'a>>>;

impl<'a> Odf<'a> {
    /// From the root of the contents and, when they are apart, of the styles.
    pub fn new(content: El<'a>, styles: Option<El<'a>>, files: &'a Files, asked: &'a Flow) -> Odf<'a> {
        let mut o = Odf {
            files,
            body: content.child("body"),
            styles: HashMap::new(),
            auto: Default::default(),
            defaults: HashMap::new(),
            lists: Default::default(),
            outline: None,
            layouts: HashMap::new(),
            masters: Vec::new(),
            fonts: HashMap::new(),
            named: HashMap::new(),
            data: HashMap::new(),
            chains: RefCell::default(),
            chars: RefCell::default(),
            tab: 35.45,
            old: false,
            layers: Vec::new(),
            fields: RefCell::default(),
            controls: HashMap::new(),
            asked,
        };
        if let Some(b) = o.body {
            o.find_controls(b, 0);
        }
        let same = styles == Some(content);
        for (root, scope) in styles.map(|s| (s, 1)).into_iter().chain([(content, 0)]) {
            for part in root.elements() {
                match part.name() {
                    "font-face-decls" | "font-decls" => o.add_fonts(part),
                    "styles" if scope == 1 || !same => o.add(part, 2),
                    "automatic-styles" => {
                        o.add(part, scope);
                        // In a single file both are the same.
                        if same {
                            o.add(part, 1);
                        }
                    }
                    "master-styles" if o.masters.is_empty() => {
                        o.masters = part.elements().filter(|m| m.name() == "master-page").collect();
                        o.layers = part.elements().filter(|m| m.name() == "layer-set").collect();
                    }
                    _ => {}
                }
            }
        }
        o.tab = o.defaults.get("paragraph").and_then(|s| attr_in(*s, "paragraph-properties", "tab-stop-distance")).and_then(len).filter(|t| *t > 1.0).unwrap_or(35.45);
        o
    }

    /// Forms stand before the text, the sheets or the shapes of a page.
    fn find_controls(&mut self, e: El<'a>, depth: u8) {
        for c in e.elements() {
            match c.name() {
                "forms" | "form" if depth < 20 => self.find_controls(c, depth + 1),
                // Fields for text are called like texts.
                "text" | "spreadsheet" | "presentation" | "drawing" | "page" | "table" if depth < 4 && !matches!(e.name(), "form" | "forms") => self.find_controls(c, depth + 1),
                _ if matches!(e.name(), "form" | "forms") => {
                    // Old files have what a control is within it.
                    let what = if c.name() == "control" { c.elements().next().unwrap_or(c) } else { c };
                    if let Some(id) = c.attr("id") {
                        self.controls.insert(id, what);
                    }
                }
                _ => {}
            }
        }
    }

    /// What shapes are filled with that name no colour.
    pub fn blue(&self) -> [u8; 3] {
        if self.old { [0x99, 0xCC, 0xFF] } else { [0x72, 0x9F, 0xCF] }
    }

    /// What an annotation says.
    pub fn comment(&self, e: El) -> Comment {
        let get = |new: &str, old: &str| e.child(new).map(|c| c.text()).or_else(|| e.attr_text(old).map(|t| t.into_owned())).unwrap_or_default();
        Comment { author: get("creator", "author"), date: get("date", "create-date"), text: super::extras::words(e) }
    }

    pub fn control(&self, e: El) -> Option<El<'a>> {
        self.controls.get(e.attr("control").or(e.attr("id"))?).copied()
    }

    fn add_fonts(&mut self, e: El<'a>) {
        for f in e.elements() {
            let Some(name) = f.attr("name") else { continue };
            let family = f.attr_text("font-family").map(|t| family(&t)).filter(|f| !f.is_empty()).unwrap_or_else(|| name.to_string());
            let kind = match (f.attr("font-family-generic"), f.attr("font-pitch")) {
                (Some("roman"), _) => "roman",
                (Some("swiss"), _) => "swiss",
                (Some("modern"), _) => "modern",
                (_, Some("fixed")) => "modern",
                _ => "",
            };
            self.fonts.insert(name, (family, kind));
        }
    }

    fn add(&mut self, e: El<'a>, scope: usize) {
        for s in e.elements() {
            let name = s.attr("name").unwrap_or("");
            match s.name() {
                "style" => {
                    let key = (s.attr("family").unwrap_or(""), name);
                    // Some name styles as they are shown.
                    if let Some(n) = s.attr("display-name").filter(|n| *n != name && scope == 2) {
                        self.styles.entry((key.0, n)).or_insert(s);
                    }
                    if scope == 2 {
                        self.styles.insert(key, s);
                    } else {
                        self.auto[scope].insert(key, s);
                    }
                }
                "default-style" => drop(self.defaults.insert(s.attr("family").unwrap_or(""), s)),
                "list-style" => drop(self.lists[scope].insert(name, s)),
                "outline-style" => self.outline = Some(s),
                "page-layout" | "page-master" => drop(self.layouts.insert(name, s)),
                "gradient" | "fill-image" | "stroke-dash" | "marker" | "hatch" | "opacity" | "transparency" | "table-template" => drop(self.named.insert((s.name(), name), s)),
                n if n.ends_with("-style") => drop(self.data.insert(name, s)),
                _ => {}
            }
        }
    }

    pub fn named(&self, kind: &'a str, name: &'a str) -> Option<El<'a>> {
        self.named.get(&(kind, name)).copied()
    }

    pub fn style(&self, scope: Scope, family: &'a str, name: &'a str) -> Option<El<'a>> {
        self.auto[scope].get(&(family, name)).or_else(|| self.styles.get(&(family, name))).copied()
    }

    /// Whether a style is one of the document's, not an automatic one.
    pub fn is_common(&self, family: &str, name: &str) -> bool {
        self.styles.contains_key(&(family, name))
    }

    /// A style with what it comes from; the defaults of its family are last.
    pub fn chain(&self, scope: Scope, family: &'a str, name: &'a str) -> Chain<'a> {
        if let Some(c) = self.chains.borrow().get(&(scope, family, name)) {
            return c.clone();
        }
        let mut v: Vec<El<'a>> = Vec::new();
        let mut next = self.style(scope, family, name);
        while let Some(s) = next.filter(|_| v.len() < 64) {
            v.push(s);
            next = s.attr("parent-style-name").and_then(|p| self.styles.get(&(family, p))).copied();
        }
        // Shapes and placeholders have their defaults in common.
        v.extend(self.defaults.get(if family == "presentation" { "graphic" } else { family }).or_else(|| if family == "graphic" { self.defaults.get("graphics") } else { None }).copied());
        let c = Rc::new(v);
        self.chains.borrow_mut().insert((scope, family, name), c.clone());
        c
    }

    /// The names of the document's styles of a family.
    pub fn names_of<'s>(&'s self, family: &'s str) -> impl Iterator<Item = &'a str> + 's {
        self.styles.keys().filter(move |k| k.0 == family).map(|k| k.1)
    }

    pub fn list(&self, scope: Scope, name: &str) -> Option<El<'a>> {
        self.lists[scope].get(name).or_else(|| self.lists[2].get(name)).copied().or_else(|| self.outline.filter(|_| name == "Outline"))
    }

    pub fn master(&self, name: &str) -> Option<El<'a>> {
        self.masters.iter().find(|m| m.attr("name") == Some(name)).copied()
    }

    /// The layout of a master page: the properties of its pages.
    pub fn layout(&self, master: El<'a>) -> Option<El<'a>> {
        self.layouts.get(master.attr("page-layout-name").or(master.attr("page-master-name"))?).copied()
    }

    /// The fonts with their kinds.
    pub fn font_kinds(&self) -> Vec<(String, &'static str)> {
        self.fonts.values().filter(|f| !f.1.is_empty()).cloned().collect()
    }

    fn font(&self, name: &str) -> String {
        self.fonts.get(name).map_or_else(|| family(name), |f| f.0.clone())
    }

    /// The formatting of text in a paragraph style of the document.
    pub fn para_chars(&self, scope: Scope, name: &'a str) -> Rc<Chars> {
        if let Some(c) = self.chars.borrow().get(&(scope, name)) {
            return c.clone();
        }
        let c = Rc::new(self.chars(&Chars::default(), &self.chain(scope, "paragraph", name)));
        self.chars.borrow_mut().insert((scope, name), c.clone());
        c
    }

    /// `base` with what a style and its parents change.
    pub fn chars(&self, base: &Chars, chain: &[El<'a>]) -> Chars {
        let mut c = base.clone();
        for s in chain.iter().rev() {
            for p in s.elements().filter(|p| matches!(p.name(), "text-properties" | "properties")) {
                self.text_props(&mut c, p);
            }
        }
        c
    }

    pub fn text_props(&self, c: &mut Chars, p: El<'a>) {
        let on = |v: Option<&str>| v.is_some_and(|v| v != "none");
        if let Some(f) = p.attr("font-name") {
            c.font = self.font(&super::dom::unescape(f));
        } else if let Some(f) = p.attr_text("font-family") {
            c.font = family(&f);
        }
        if let Some(f) = p.attr("font-name-asian") {
            c.east = self.font(&super::dom::unescape(f));
        } else if let Some(f) = p.attr_text("font-family-asian") {
            c.east = family(&f);
        }
        if let Some(v) = p.attr("font-size") {
            if let Some(k) = percent(v) {
                c.size *= k;
            } else if let Some(v) = len(v).filter(|v| *v > 0.0) {
                c.size = v;
            }
        }
        if let Some(v) = p.attr("font-size-rel").and_then(len) {
            c.size = (c.size + v).max(1.0);
        }
        if let Some(v) = p.attr("font-weight") {
            c.bold = v == "bold" || v.parse::<u32>().is_ok_and(|w| w >= 600);
        }
        if let Some(v) = p.attr("font-style") {
            c.italic = matches!(v, "italic" | "oblique");
        }
        let (style, kind, old) = (p.attr("text-underline-style"), p.attr("text-underline-type"), p.attr("text-underline"));
        if style.is_some() || kind.is_some() || old.is_some() {
            let heavy = matches!(p.attr("text-underline-width"), Some("bold" | "thick")) || old.is_some_and(|o| o.starts_with("bold"));
            c.underline = match (style.or(old).unwrap_or("solid"), kind) {
                ("none", _) | (_, Some("none")) => "",
                ("solid" | "single", Some("double")) | ("double", _) => "double",
                ("dotted" | "bold-dotted", _) => if heavy { "dottedHeavy" } else { "dotted" },
                ("dash" | "bold-dash", _) => if heavy { "dashedHeavy" } else { "dash" },
                ("long-dash" | "bold-long-dash", _) => if heavy { "dashLongHeavy" } else { "dashLong" },
                ("dot-dash" | "bold-dot-dash", _) => if heavy { "dashDotHeavy" } else { "dotDash" },
                ("dot-dot-dash" | "bold-dot-dot-dash", _) => if heavy { "dashDotDotHeavy" } else { "dotDotDash" },
                ("wave" | "small-wave" | "bold-wave" | "double-wave", _) => if heavy { "wavyHeavy" } else { "wave" },
                _ => if heavy { "thick" } else { "single" },
            };
        }
        if let Some(v) = p.attr("text-underline-color") {
            c.underline_color = color(v);
        }
        let (line, kind, old) = (p.attr("text-line-through-style"), p.attr("text-line-through-type"), p.attr("text-crossing-out"));
        if line.is_some() || kind.is_some() || old.is_some() {
            let any = on(line.or(old).or(Some("solid"))) && kind != Some("none");
            c.double_strike = any && (kind == Some("double") || old == Some("double-line"));
            c.strike = any && !c.double_strike;
        }
        if let Some(v) = p.attr("font-variant") {
            c.small_caps = v == "small-caps";
        }
        if let Some(v) = p.attr("text-transform") {
            c.caps = v == "uppercase";
        }
        if let Some(v) = p.attr("color") {
            c.color = color(v);
        }
        if let Some(v) = p.attr("opacity").and_then(percent) {
            // Nothing at all is what some write for an automatic colour.
            c.alpha = if v <= 0.0 { 1.0 } else { v.min(1.0) };
        }
        if p.attr("use-window-font-color") == Some("true") {
            c.color = None;
        }
        // Names of text backgrounds meet those of paragraphs in old files.
        if let Some(v) = p.attr("text-background-color").or_else(|| if p.name() == "text-properties" { p.attr("background-color") } else { None }) {
            c.back = color(v);
        }
        if let Some(v) = p.attr("text-position") {
            let mut w = v.split_whitespace();
            let (place, size) = (w.next().unwrap_or(""), w.next().and_then(percent));
            (c.vert, c.rise) = (0, 0.0);
            let share = match place {
                "super" => 0.33,
                "sub" => -0.33,
                v => percent(v).unwrap_or(0.0),
            };
            let size = size.unwrap_or(0.58).clamp(0.05, 1.0);
            if share != 0.0 {
                if size < 0.9 {
                    c.vert = if share > 0.0 { 1 } else { -1 };
                } else {
                    c.rise = share * c.size;
                }
            }
        }
        if let Some(v) = p.attr("letter-spacing") {
            c.spacing = len(v).unwrap_or(0.0);
        }
        if let Some(v) = p.attr("text-scale").and_then(percent) {
            c.stretch = v.clamp(0.05, 10.0);
        }
        if let Some(v) = p.attr("display") {
            c.hidden = v == "none";
        }
    }

    /// What a chain of paragraph styles says about paragraphs.
    pub fn para(&self, chain: &[El<'a>]) -> Para {
        let get = |n: &str| prop(chain, "paragraph-properties", n);
        let size = |n: &str| get(n).and_then(len);
        let side = |n: &str| get2(chain, "paragraph-properties", n, "margin").and_then(len).unwrap_or(0.0);
        let mut p = Para {
            left: side("margin-left"),
            right: side("margin-right"),
            before: side("margin-top"),
            after: side("margin-bottom"),
            first: size("text-indent").unwrap_or(0.0),
            widow: get("widows").or(get("orphans")).is_some_and(|v| v != "0" && v != "1"),
            keep_next: matches!(get("keep-with-next"), Some("always" | "true")),
            keep_lines: get("keep-together") == Some("always"),
            contextual: get("contextual-spacing") == Some("true"),
            rtl: get("writing-mode").is_some_and(|v| v.starts_with("rl")),
            shade: get("background-color").and_then(color),
            page_break_before: get("break-before") == Some("page"),
            ..Para::default()
        };
        // "left" is where lines start in Word documents.
        p.align = match get("text-align") {
            Some("end") => "right",
            Some("right") => if p.rtl { "left" } else { "right" },
            Some("center") => "center",
            Some("justify") => "both",
            Some("left") => if p.rtl { "right" } else { "left" },
            _ => "left",
        };
        if get("auto-text-indent") == Some("true") {
            p.first = 12.0;
        }
        p.line = match get("line-height") {
            Some(v) => match (percent(v), len(v)) {
                (Some(k), _) => LineHeight::Times(k.clamp(0.06, 100.0)),
                (_, Some(v)) if v > 0.0 => LineHeight::Exactly(v),
                _ => LineHeight::Times(1.0),
            },
            None => match size("line-height-at-least").filter(|v| *v > 0.0) {
                Some(v) => LineHeight::AtLeast(v),
                None => LineHeight::Times(1.0),
            },
        };
        for (i, n) in ["border-top", "border-right", "border-bottom", "border-left"].into_iter().enumerate() {
            let pad = get2(chain, "paragraph-properties", ["padding-top", "padding-right", "padding-bottom", "padding-left"][i], "padding").and_then(len).unwrap_or(0.0);
            p.borders[i] = get2(chain, "paragraph-properties", n, "border").and_then(border).map(|b| Line { space: pad, ..b });
        }
        if let Some(t) = chain.iter().find_map(|s| s.elements().find_map(|g| if matches!(g.name(), "paragraph-properties" | "properties") { g.child("tab-stops") } else { None })) {
            for t in t.elements() {
                p.tabs.push(TabStop {
                    at: t.attr("position").and_then(len).unwrap_or(0.0),
                    align: match t.attr("type") {
                        Some("center") => "center",
                        Some("right") => "right",
                        Some("char") => "decimal",
                        _ => "left",
                    },
                    leader: match (t.attr("leader-style"), t.attr("leader-text").or(t.attr("leader-char"))) {
                        (Some("none"), _) => "",
                        (_, Some(".")) | (Some("dotted"), _) => "dot",
                        (_, Some("_")) | (Some("solid"), _) => "underscore",
                        (_, Some("-")) | (Some("dash"), _) => "hyphen",
                        _ => "",
                    },
                });
            }
        }
        p
    }
}

/// The value of a property in a chain of styles: the nearest counts.
pub fn prop<'a>(chain: &[El<'a>], group: &str, name: &str) -> Option<&'a str> {
    chain.iter().find_map(|s| attr_in(*s, group, name))
}

/// The same, of a property that another sets along with others.
pub fn get2<'a>(chain: &[El<'a>], group: &str, name: &str, all: &str) -> Option<&'a str> {
    chain.iter().find_map(|s| attr_in(*s, group, name).or_else(|| attr_in(*s, group, all)))
}

pub fn attr_in<'a>(s: El<'a>, group: &str, name: &str) -> Option<&'a str> {
    s.elements().filter(|p| p.name() == group || p.name() == "properties").find_map(|p| p.attr(name))
}

/// A child of the properties in a chain, such as columns.
pub fn inner<'a>(chain: &[El<'a>], group: &str, name: &str) -> Option<El<'a>> {
    chain.iter().find_map(|s| s.elements().filter(|p| p.name() == group || p.name() == "properties").find_map(|p| p.child(name)))
}

/// The first of the families named, without quotes.
fn family(t: &str) -> String {
    let f = t.split([',', ';']).next().unwrap_or("").trim().trim_matches(['\'', '"']).trim();
    f.split(':').next().unwrap_or("").to_string()
}

/// A length in points.
pub fn len(v: &str) -> Option<f32> {
    let v = v.trim();
    let at = v.find(|c: char| !matches!(c, '0'..='9' | '.' | '-' | '+' | 'e' | 'E')).unwrap_or(v.len());
    // An exponent is none when a unit follows, as in "1em".
    let (n, unit) = v.split_at(at);
    let (n, unit) = match n.strip_suffix(['e', 'E']) {
        Some(m) => (m, "em"),
        None => (n, unit),
    };
    let n: f32 = n.parse().ok().filter(|n: &f32| n.is_finite())?;
    Some(match unit.trim() {
        "cm" => n * 72.0 / 2.54,
        "mm" => n * 72.0 / 25.4,
        "in" | "inch" => n * 72.0,
        "pt" => n,
        "pc" | "pi" => n * 12.0,
        "px" => n * 0.75,
        "em" => n * 12.0,
        "twip" => n / 20.0,
        "" if n == 0.0 => 0.0,
        _ => return None,
    })
}

/// Whether text without a colour of its own is white on this one.
pub fn is_dark(c: [u8; 3]) -> bool {
    (c[0] as u32 * 76 + c[1] as u32 * 151 + c[2] as u32 * 29) >> 8 <= 145
}

/// An angle in degrees. Numbers without a unit are in parts of a degree, or
/// in radians where `turn` is 57.3.
pub fn degrees(v: &str, turn: f32) -> Option<f32> {
    let v = v.trim();
    let of = |s: &str, k: f32| s.trim().parse::<f32>().ok().filter(|v| v.is_finite()).map(|v| v * k);
    if let Some(d) = v.strip_suffix("deg") {
        of(d, 1.0)
    } else if let Some(g) = v.strip_suffix("grad") {
        of(g, 0.9)
    } else if let Some(r) = v.strip_suffix("rad") {
        of(r, 180.0 / std::f32::consts::PI)
    } else {
        of(v, turn)
    }
}

pub fn percent(v: &str) -> Option<f32> {
    v.trim().strip_suffix('%')?.trim().parse::<f32>().ok().filter(|v| v.is_finite()).map(|v| v / 100.0)
}

pub fn color(v: &str) -> Option<[u8; 3]> {
    super::drawing::hex(v.trim().strip_prefix('#')?)
}

/// A border: its width, kind and colour, in any order.
pub fn border(v: &str) -> Option<Line> {
    let mut l = Line::single(0.75, [0; 3]);
    let mut any = false;
    for w in v.split_whitespace() {
        match w {
            "none" | "hidden" => return None,
            "solid" => any = true,
            "double" | "double-thin" => (l.kind, any) = ("double", true),
            "dotted" => (l.kind, any) = ("dotted", true),
            "dashed" | "fine-dashed" => (l.kind, any) = ("dashed", true),
            "dash-dot" => (l.kind, any) = ("dotDash", true),
            "dash-dot-dot" => (l.kind, any) = ("dotDotDash", true),
            "inset" | "outset" | "groove" | "ridge" => any = true,
            w if w.starts_with('#') => l.color = color(w).unwrap_or([0; 3]),
            w => {
                if let Some(v) = len(w) {
                    l.width = v;
                }
            }
        }
    }
    (any && l.width > 0.0).then_some(l)
}

/// Text as it counts: runs of spaces are one.
pub fn squeeze(out: &mut String, t: &str, space: &mut bool) {
    for c in t.chars() {
        if matches!(c, ' ' | '\t' | '\n' | '\r') {
            if !*space {
                out.push(' ');
            }
            *space = true;
        } else {
            out.push(c);
            *space = false;
        }
    }
}

/// A number in one of the formats of lists and pages.
pub fn numeral(n: i32, format: &str, sync: bool) -> String {
    let name = match format {
        "" => return String::new(),
        "a" if sync && n > 0 => return char::from(b'a' + ((n - 1) % 26) as u8).to_string().repeat(((n - 1) / 26 + 1).min(50) as usize),
        "A" if sync && n > 0 => return char::from(b'A' + ((n - 1) % 26) as u8).to_string().repeat(((n - 1) / 26 + 1).min(50) as usize),
        // Letters as the columns of sheets count, not doubled.
        "a" if n > 0 => return super::book::column(n as u32 - 1).to_lowercase(),
        "A" if n > 0 => return super::book::column(n as u32 - 1),
        "i" => "lowerRoman",
        "I" => "upperRoman",
        _ => "decimal",
    };
    super::props::number(n, name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn values() {
        assert_eq!((len("1in"), len("2.54cm"), len("1em"), len("12")), (Some(72.0), Some(72.0), Some(12.0), None));
        assert_eq!(border("0.5pt solid #ff0000").map(|b| (b.width, b.color)), Some((0.5, [255, 0, 0])));
        assert_eq!(border("none"), None);
        assert_eq!((numeral(27, "a", true), numeral(27, "a", false), numeral(4, "I", false)), ("aa".into(), "aa".into(), "IV".into()));
        let mut s = String::new();
        let mut space = true;
        squeeze(&mut s, "  a \n b", &mut space);
        assert_eq!(s, "a b");
    }

    /// Changes, comments and the controls of forms, when they are asked for.
    #[test]
    fn what_belongs_to_the_text() {
        let info = |n: &str| format!("<office:change-info><dc:creator>{n}</dc:creator></office:change-info>");
        let note = |t: &str, at: &str| format!("<office:annotation {at}><dc:creator>Eve</dc:creator><dc:date>2026-02-03T04:05:06</dc:date><text:p>{t}</text:p></office:annotation>");
        let whole = |kind: &str, body: &str| format!("<office:document xmlns:office='urn:oasis:names:tc:opendocument:xmlns:office:1.0' office:mimetype='application/vnd.oasis.opendocument.{kind}'><office:body><office:{kind}>{body}</office:{kind}></office:body></office:document>");
        let forms = "<office:forms><form:form><form:text form:name='First' form:id='c1' form:current-value='Ann'/><form:checkbox form:name='Yes' form:id='c2' form:label='I agree' form:current-state='checked'/></form:form></office:forms>";
        let control = |id: &str, y: u32| format!("<draw:control text:anchor-type='paragraph' draw:control='{id}' svg:x='1in' svg:y='{y}in' svg:width='2in' svg:height='0.3in'/>");
        let text = whole("text", &format!(
            "{forms}<text:tracked-changes><text:changed-region text:id='a'><text:insertion>{}</text:insertion></text:changed-region><text:changed-region text:id='b'><text:deletion>{}<text:p>old<text:change text:change-id='b'/></text:p></text:deletion></text:changed-region><text:changed-region text:id='c'><text:deletion>{}<text:p>A whole one.</text:p></text:deletion></text:changed-region></text:tracked-changes>\
             <text:p>With <text:change text:change-id='b'/><text:change-start text:change-id='a'/>new<text:change-end text:change-id='a'/> words{}.</text:p><text:change text:change-id='c'/><text:p>Form{}{}</text:p>",
            info("Bob"), info("Ann"), info("Ann"), note("Look", ""), control("c1", 1), control("c2", 2)));
        let open = |d: &str, f: Flow| open_flat(d.as_bytes(), &f).unwrap();
        let plain = open(&text, Flow::default());
        assert_eq!(plain.page_text(0).split_whitespace().collect::<Vec<_>>().join(" "), "With new words. Form Ann I agree");
        assert!(plain.comments(0).is_empty() && plain.fields(0).is_empty());
        let all = open(&text, Flow { tracked: true, comments: true, fields: true, ..Default::default() });
        assert_eq!(all.page_text(0).split_whitespace().collect::<Vec<_>>().join(" "), "With oldnew words. A whole one. Form I agree");
        let c = all.comments(0);
        assert_eq!((c.len(), &c[0].1.author[..], &c[0].1.date[..10], &c[0].1.text[..]), (1, "Eve", "2026-02-03", "Look"));
        let f: Vec<_> = all.fields(0).into_iter().map(|f| (f.name, f.value, f.rect.width().round())).collect();
        assert_eq!(f, [("First".into(), "Ann".into(), 146.0), ("Yes".into(), "Yes".into(), 9.0)]);
        // On slides and sheets.
        let d = whole("presentation", &format!("<draw:page>{forms}{}{}</draw:page>", control("c2", 1), note("Slide", "svg:x='1in' svg:y='2in'")));
        let d = open(&d, Flow { comments: true, fields: true, ..Default::default() });
        assert_eq!((d.comments(0)[0].0, d.fields(0).len()), ((72.0, 144.0), 1));
        let d = whole("spreadsheet", &format!("<table:table><table:table-row><table:table-cell office:value-type='string'>{}<text:p>x</text:p></table:table-cell></table:table-row></table:table>", note("Cell", "")));
        assert_eq!(open(&d, Flow { comments: true, ..Default::default() }).comments(0)[0].1.text, "Cell");
    }

    /// Styles come from their parents, lists count, notes and headers are
    /// where they belong.
    #[test]
    fn text_in_one_file() {
        let d = r##"<office:document xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0" office:mimetype="application/vnd.oasis.opendocument.text">
<office:styles><style:default-style style:family="paragraph"><style:text-properties fo:font-size="10pt"/></style:default-style>
<style:style style:name="Big" style:family="paragraph"><style:text-properties fo:font-size="200%"/></style:style></office:styles>
<office:automatic-styles><style:style style:name="P1" style:family="paragraph" style:parent-style-name="Big" style:master-page-name="M"/>
<text:list-style style:name="L"><text:list-level-style-number text:level="1" style:num-format="1" style:num-suffix="."/><text:list-level-style-number text:level="2" style:num-format="a" text:display-levels="2"/></text:list-style>
<style:page-layout style:name="pl"><style:page-layout-properties fo:page-width="10cm" fo:page-height="20cm" fo:margin="1cm"/></style:page-layout></office:automatic-styles>
<office:master-styles><style:master-page style:name="M" style:page-layout-name="pl"><style:header><text:p>Top <text:page-number>1</text:page-number></text:p></style:header></style:master-page></office:master-styles>
<office:body><office:text><text:p text:style-name="P1">Title</text:p><text:list text:style-name="L"><text:list-item><text:p>one</text:p><text:list><text:list-item><text:p>deep</text:p></text:list-item></text:list></text:list-item><text:list-item><text:p>two</text:p></text:list-item></text:list>
<table:table><table:table-column table:number-columns-repeated="2"/><table:table-row><table:table-cell><text:p>A</text:p></table:table-cell><table:table-cell><text:p>B</text:p></table:table-cell></table:table-row></table:table>
</office:text></office:body></office:document>"##;
        let doc = open_flat(d.as_bytes(), &Default::default()).unwrap();
        assert_eq!((doc.format(), doc.page_count()), ("ODT", 1));
        let (w, h) = doc.page_size(0);
        assert!((w - 283.5).abs() < 0.2 && (h - 566.9).abs() < 0.2, "{w} {h}");
        let words: Vec<String> = doc.page_text(0).split_whitespace().map(|s| s.to_string()).collect();
        assert_eq!(words.join(" "), "Top 1 Title 1.one 1.adeep 2.two A B");
    }

    /// Sheets show what cells showed, formulas without values are worked out,
    /// and charts take their numbers from the cells.
    #[test]
    fn sheets_in_one_file() {
        let d = r##"<office:document xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0" office:mimetype="application/vnd.oasis.opendocument.spreadsheet">
<office:automatic-styles><number:date-style style:name="N1"><number:day number:style="long"/><number:text>.</number:text></number:date-style>
<style:style style:name="c1" style:family="table-cell" style:data-style-name="N1"/></office:automatic-styles>
<office:body><office:spreadsheet><table:table table:name="Data"><table:table-row><table:table-cell table:style-name="c1" office:value-type="date" office:date-value="2018-01-07"><text:p>7 Jan</text:p></table:table-cell><table:table-cell office:value-type="float" office:value="2"/><table:table-cell table:formula="of:=[.B1]*21"/></table:table-row>
<table:table-row><table:table-cell office:value-type="string"><text:p>second</text:p><draw:frame svg:width="10cm" svg:height="8cm" svg:x="0cm" svg:y="1cm"><draw:object><office:document><office:body><office:chart><chart:chart chart:class="chart:bar" svg:width="10cm" svg:height="8cm"><chart:title svg:x="4cm" svg:y="0cm"><text:p>Bars</text:p></chart:title><chart:plot-area svg:x="1cm" svg:y="1cm" svg:width="8cm" svg:height="6cm"><chart:axis chart:dimension="x"/><chart:axis chart:dimension="y"/><chart:series chart:values-cell-range-address="Data.B1:Data.B1"/></chart:plot-area></chart:chart></office:chart></office:body></office:document></draw:object></draw:frame></table:table-cell></table:table-row></table:table>
<table:table table:name="Not" table:print="false"><table:table-row><table:table-cell office:value-type="string"><text:p>hidden</text:p></table:table-cell></table:table-row></table:table></office:spreadsheet></office:body></office:document>"##;
        let doc = open_flat(d.as_bytes(), &Default::default()).unwrap();
        assert_eq!((doc.format(), doc.page_count()), ("ODS", 1));
        let t = doc.page_text(0);
        for w in ["7 Jan", "42", "second", "Bars", "2.5"] {
            assert!(t.contains(w), "{w} in {t}");
        }
        assert!(!t.contains("hidden"));
    }

    /// Pages have what their masters show, places to fill in are left out,
    /// and hidden pages are not there.
    #[test]
    fn pages_in_one_file() {
        let d = r##"<office:document xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0" office:mimetype="application/vnd.oasis.opendocument.presentation">
<office:automatic-styles><style:page-layout style:name="pl"><style:page-layout-properties fo:page-width="10cm" fo:page-height="5cm"/></style:page-layout>
<style:style style:name="d1" style:family="drawing-page"><style:drawing-page-properties presentation:display-footer="true"/></style:style>
<style:style style:name="d2" style:family="drawing-page"><style:drawing-page-properties presentation:visibility="hidden"/></style:style></office:automatic-styles>
<office:master-styles><style:master-page style:name="M" style:page-layout-name="pl"><draw:frame presentation:class="title" presentation:placeholder="true" svg:width="5cm" svg:height="1cm"><draw:text-box><text:p>Click here</text:p></draw:text-box></draw:frame>
<draw:frame presentation:class="footer" svg:x="1cm" svg:y="4cm" svg:width="5cm" svg:height="1cm"><draw:text-box><text:p>Foot: <presentation:footer/></text:p></draw:text-box></draw:frame></style:master-page></office:master-styles>
<office:body><office:presentation><presentation:footer-decl presentation:name="f1">thanks</presentation:footer-decl>
<draw:page draw:style-name="d1" draw:master-page-name="M" presentation:use-footer-name="f1"><draw:custom-shape svg:x="1cm" svg:y="1cm" svg:width="4cm" svg:height="2cm"><text:list><text:list-item><text:p>Point <text:page-number/></text:p></text:list-item></text:list><draw:enhanced-geometry svg:viewBox="0 0 10 10" draw:enhanced-path="M 0 0 L 10 0 10 10 Z N"/></draw:custom-shape></draw:page>
<draw:page draw:style-name="d2" draw:master-page-name="M"><draw:frame svg:width="4cm" svg:height="2cm"><draw:text-box><text:p>hidden</text:p></draw:text-box></draw:frame></draw:page></office:presentation></office:body></office:document>"##;
        let doc = open_flat(d.as_bytes(), &Default::default()).unwrap();
        assert_eq!((doc.format(), doc.page_count()), ("ODP", 1));
        let (w, h) = doc.page_size(0);
        assert!((w - 283.5).abs() < 0.2 && (h - 141.7).abs() < 0.2, "{w} {h}");
        let t = doc.page_text(0).split_whitespace().collect::<Vec<_>>().join(" ");
        assert!(t.contains("Point 1") && t.contains("Foot: thanks") && !t.contains("Click"), "{t}");
    }
}
