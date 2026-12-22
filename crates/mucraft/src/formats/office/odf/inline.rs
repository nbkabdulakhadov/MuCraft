//! What paragraphs have in them, and the labels of lists, for documents of
//! all kinds.

use super::super::dom::{Child, El};
use super::super::word::Chars;
use super::{attr_in, len, numeral, squeeze, Odf, Scope};
use std::collections::HashMap;

/// Takes the pieces of a paragraph.
pub trait Sink<'a> {
    fn text(&mut self, c: &Chars, t: &str);
    /// The number of the page ("PAGE"), of all pages ("NUMPAGES") or the
    /// name of the sheet ("SHEET").
    fn field(&mut self, c: &Chars, code: &'static str, shown: &str);
    /// Starts a link, or ends it.
    fn link(&mut self, to: Option<&str>);
    /// A frame, a shape, a note or a mark.
    fn other(&mut self, e: El<'a>, c: &Chars);
}

/// Reads the text of an element; `space` tells whether it follows one.
pub fn walk<'a>(o: &Odf<'a>, scope: Scope, e: El<'a>, c: &Chars, space: &mut bool, sink: &mut dyn Sink<'a>) {
    for n in e.nodes() {
        let k = match n {
            Child::Text(t) => {
                let mut s = String::with_capacity(t.len());
                squeeze(&mut s, &t, space);
                if !s.is_empty() {
                    sink.text(c, &s);
                }
                continue;
            }
            Child::Element(k) => k,
        };
        let mut fixed = |sink: &mut dyn Sink<'a>, t: &str| {
            *space = false;
            sink.text(c, t);
        };
        match k.name() {
            "span" | "meta" | "meta-field" | "placeholder" | "ruby" | "ruby-base" | "toc-mark" | "conditional-text" | "database-display" | "expression" => {
                let c = match k.attr("style-name").filter(|_| k.name() == "span") {
                    Some(s) => o.chars(c, &named(o, scope, s)),
                    None => c.clone(),
                };
                walk(o, scope, k, &c, space, sink);
            }
            "a" => {
                let to = k.attr_text("href").unwrap_or_default();
                let c = match k.attr("style-name") {
                    Some(s) => o.chars(c, &named(o, scope, s)),
                    None => c.clone(),
                };
                // Bookmarks and headings have more than their names.
                let to = match to.strip_prefix('#').and_then(|t| t.rsplit_once('|')) {
                    Some((name, _)) => format!("#{name}"),
                    None => to.into_owned(),
                };
                sink.link(Some(&to));
                walk(o, scope, k, &c, space, sink);
                sink.link(None);
            }
            "s" => fixed(sink, &" ".repeat(k.num::<usize>("c").unwrap_or(1).min(2000))),
            "tab" | "tab-stop" => fixed(sink, "\t"),
            "line-break" => {
                *space = true;
                sink.text(c, "\n");
            }
            "page-number" => {
                *space = false;
                // Pages before and after this one have their numbers in the text.
                if matches!(k.attr("select-page"), None | Some("current")) {
                    sink.field(c, "PAGE", &k.text());
                } else {
                    sink.text(c, &k.text());
                }
            }
            "page-count" => {
                *space = false;
                let t = o.fields.borrow().get("page-count").cloned();
                sink.field(c, "NUMPAGES", &t.unwrap_or_else(|| k.text()));
            }
            // Dates that are not fixed are those of today in presentations.
            "date" | "time" if k.attr("fixed") != Some("true") && o.fields.borrow().contains_key("today") => {
                *space = false;
                sink.text(c, &super::pages::today(o, k));
            }
            // What the page says of itself on its master.
            "header" | "footer" | "date-time" => {
                let t = o.fields.borrow().get(k.name()).cloned();
                if let Some(t) = t.filter(|t| !t.is_empty()) {
                    *space = false;
                    sink.text(c, &t);
                }
            }
            "sheet-name" => {
                *space = false;
                sink.field(c, "SHEET", &k.text());
            }
            // What is not printed.
            "annotation-end" | "ruby-text" | "tracked-changes" | "soft-page-break" | "script" | "event-listeners" | "alphabetical-index-mark" | "alphabetical-index-mark-start" | "alphabetical-index-mark-end" | "user-index-mark" | "toc-mark-start" | "toc-mark-end" | "reference-mark-end" | "bookmark-end" => {}
            "hidden-text" if k.attr("is-hidden") != Some("false") => {}
            "annotation" | "change" | "change-start" | "change-end" | "note" | "footnote" | "endnote" | "bookmark" | "bookmark-start" | "reference-mark" | "reference-mark-start" | "hidden-paragraph" => sink.other(k, c),
            n if is_shape(n) => {
                *space = false;
                sink.other(k, c);
            }
            // Fields show what they did last.
            _ => {
                let mut t = String::new();
                squeeze(&mut t, &k.text(), space);
                if !t.is_empty() {
                    sink.text(c, &t);
                }
            }
        }
    }
}

/// A text style without the defaults of its family.
fn named<'a>(o: &Odf<'a>, scope: Scope, name: &'a str) -> Vec<El<'a>> {
    o.chain(scope, "text", name).iter().filter(|s| s.name() != "default-style").copied().collect()
}

/// The elements that are drawn.
pub fn is_shape(name: &str) -> bool {
    matches!(name, "frame" | "rect" | "line" | "polyline" | "polygon" | "regular-polygon" | "path" | "circle" | "ellipse" | "connector" | "custom-shape" | "caption" | "measure" | "g" | "scene" | "control" | "text-box" | "image" | "object" | "object-ole")
}

/// How far lists have counted.
#[derive(Default)]
pub struct Lists {
    now: [i32; 10],
    last: [i32; 10],
    known: HashMap<String, [i32; 10]>,
    pub outline: [i32; 10],
}

/// What is written before a paragraph of a list.
#[derive(Clone, Debug, Default)]
pub struct Label {
    pub text: String,
    /// A bullet, not a number.
    pub bullet: bool,
    pub left: f32,
    pub first: f32,
    /// "\t", " " or nothing between label and text.
    pub follow: &'static str,
    pub tab: Option<f32>,
    /// The paragraph's own indents add to these (in older files).
    pub adds: bool,
}

impl Lists {
    /// Starts a list.
    pub fn open(&mut self, list: El, style: Option<El>, depth: usize) {
        let level = depth.clamp(1, 10);
        let on = list.attr("continue-numbering") == Some("true");
        if depth == 1 {
            self.now = match list.attr("continue-list").and_then(|i| self.known.get(i)) {
                Some(v) => *v,
                None if on => self.last,
                None => [i32::MIN; 10],
            };
        } else if !on {
            self.now[level - 1..].fill(i32::MIN);
        }
        self.start(style, level);
    }

    /// The level's first number, when it has not counted yet.
    fn start(&mut self, style: Option<El>, level: usize) {
        for l in 1..=level {
            if self.now[l - 1] == i32::MIN {
                self.now[l - 1] = style.and_then(|s| level_of(s, l)).and_then(|s| s.num::<i32>("start-value")).unwrap_or(1).saturating_sub(1);
            }
        }
    }

    pub fn close(&mut self, list: El, depth: usize) {
        if depth == 1 {
            self.last = self.now;
            if let Some(i) = list.attr("id") {
                self.known.insert(i.to_string(), self.now);
            }
        }
    }

    /// Counts an item.
    pub fn item(&mut self, item: El, style: Option<El>, depth: usize) {
        let level = depth.clamp(1, 10);
        self.start(style, level);
        self.now[level - 1] = match item.num::<i32>("start-value") {
            Some(v) => v,
            None => self.now[level - 1].saturating_add(1),
        };
        self.now[level..].fill(i32::MIN);
    }

    pub fn label(&self, style: El, depth: usize) -> Label {
        label(style, depth.clamp(1, 10), &self.now)
    }

    /// Counts a heading; `None` when headings of its level have no number.
    pub fn heading(&mut self, style: El, level: usize, e: El) -> Option<Label> {
        let level = level.clamp(1, 10);
        for l in 1..=level {
            if self.outline[l - 1] == 0 && l < level {
                self.outline[l - 1] = level_of(style, l).and_then(|s| s.num::<i32>("start-value")).unwrap_or(1);
            }
        }
        self.outline[level - 1] = match e.num::<i32>("start-value").filter(|_| e.attr("restart-numbering") == Some("true")) {
            Some(v) => v,
            None if self.outline[level - 1] == 0 => level_of(style, level).and_then(|s| s.num::<i32>("start-value")).unwrap_or(1),
            None => self.outline[level - 1].saturating_add(1),
        };
        self.outline[level..].fill(0);
        let l = label(style, level, &self.outline);
        (!l.text.is_empty()).then_some(l)
    }
}

/// The element of a list style for a level, from 1.
pub fn level_of<'a>(style: El<'a>, level: usize) -> Option<El<'a>> {
    let mut best = None;
    for l in style.elements() {
        match l.num::<usize>("level") {
            Some(n) if n == level => return Some(l),
            Some(n) if n < level => best = Some(l),
            _ => {}
        }
    }
    best
}

fn label(style: El, level: usize, counts: &[i32; 10]) -> Label {
    let Some(l) = level_of(style, level) else { return Label { left: 18.0 * level as f32, follow: "\t", ..Label::default() } };
    let mut out = Label { follow: "\t", ..Label::default() };
    let text = |n: &str| l.attr_text(n).map(|t| t.into_owned()).unwrap_or_default();
    match l.name() {
        "list-level-style-bullet" => {
            out.bullet = true;
            out.text = text("num-prefix") + &text("bullet-char") + &text("num-suffix");
        }
        "list-level-style-image" => {
            out.bullet = true;
            out.text = "•".into();
        }
        _ => {
            let one = |k: usize| {
                let s = level_of(style, k).unwrap_or(l);
                numeral(counts[k - 1].max(0), s.attr("num-format").unwrap_or(""), s.attr("num-letter-sync") == Some("true"))
            };
            if let Some(f) = l.attr_text("num-list-format") {
                let mut t = f.into_owned();
                for k in 1..=level {
                    t = t.replace(&format!("%{k}%"), &one(k));
                }
                // Text without numbers, such as a wordless level.
                out.text = t;
            } else {
                let shown = l.num::<usize>("display-levels").unwrap_or(1).clamp(1, level);
                let parts: Vec<String> = (level + 1 - shown..=level).map(one).filter(|t| !t.is_empty()).collect();
                if !parts.is_empty() || !l.attr("num-format").unwrap_or("").is_empty() {
                    out.text = text("num-prefix") + &parts.join(".") + &text("num-suffix");
                }
            }
        }
    }
    let get = |n: &str| attr_in(l, "list-level-properties", n);
    let align = l.elements().find_map(|p| p.child("list-level-label-alignment"));
    match align {
        Some(a) => {
            let size = |n: &str| a.attr(n).and_then(len);
            (out.left, out.first) = (size("margin-left").unwrap_or(0.0), size("text-indent").unwrap_or(0.0));
            out.follow = match a.attr("label-followed-by") {
                Some("space") => " ",
                Some("nothing") => "",
                _ => "\t",
            };
            out.tab = size("list-tab-stop-position");
        }
        None => {
            let size = |n: &str| get(n).and_then(len).unwrap_or(0.0);
            let (before, width) = (size("space-before"), size("min-label-width"));
            out.left = before + width;
            out.first = -width;
            out.adds = true;
            if width <= 0.0 {
                out.follow = if size("min-label-distance") > 0.0 { " " } else { "" };
            }
        }
    }
    out
}
