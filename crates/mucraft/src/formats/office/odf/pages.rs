//! Presentations and drawings.

use super::super::deck::Deck;
use super::super::fonts;
use super::super::dom::{Dom, El};
use super::super::numfmt;
use super::super::package::Package;
use super::super::word::{emu, hex, Chars};
use super::body;
use super::formats;
use super::inline::is_shape;
use super::shapes::{self, Style, Target};
use super::text::gather;
use super::{attr_in, border, color, get2, len, prop, Chain, Odf, Scope};
use crate::error::{Error, Result};
use std::collections::{HashMap, HashSet};
use std::fmt::Write;

struct Pages<'r, 'a> {
    o: &'r Odf<'a>,
    deck: Deck,
    images: HashMap<String, Option<String>>,
    links: HashMap<String, String>,
    /// The pages by their names.
    places: HashMap<String, usize>,
    /// Styles are looked up for the pages (0) or for their masters (1).
    scope: Scope,
}

const PAGE: &str = "drawing-page-properties";

pub fn read<'a>(o: &Odf<'a>, body: El<'a>, info: (String, String)) -> Result<Package> {
    let pages: Vec<El> = body.elements().filter(|p| p.name() == "page").collect();
    let first = pages.iter().find_map(|p| p.attr("master-page-name").and_then(|m| o.master(m))).or(o.masters.first().copied());
    let size = |m: Option<El<'a>>| {
        let l = m.and_then(|m| o.layout(m))?;
        let v = |n: &str| attr_in(l, "page-layout-properties", n).and_then(len).filter(|v| *v > 1.0);
        Some((v("page-width")?, v("page-height")?))
    };
    let whole = size(first).unwrap_or(if body.name() == "drawing" { (595.3, 841.9) } else { (793.7, 446.5) });
    let mut r = Pages { o, deck: Deck::new(whole.0, whole.1), images: HashMap::new(), links: HashMap::new(), places: HashMap::new(), scope: 0 };
    (r.deck.title, r.deck.author) = info;
    r.deck.package.put("fonts.xml", fonts::table(&o.font_kinds()));
    if pages.is_empty() {
        return Err(Error::Syntax("no pages in the document".into()));
    }
    for (i, p) in pages.iter().enumerate() {
        for n in [p.attr_text("name").map(|n| n.into_owned()), p.attr("id").map(|n| n.to_string()), Some(format!("page{}", i + 1)), Some(format!("Slide {}", i + 1))].into_iter().flatten() {
            r.places.entry(n).or_insert(i);
        }
    }
    // Layers that are not printed.
    let layers: Vec<El> = o.layers.iter().flat_map(|l| l.elements()).collect();
    let mut off: HashSet<&str> = layers.iter().filter(|l| matches!(l.attr("display"), Some("none" | "screen"))).filter_map(|l| l.attr("name")).collect();
    // The settings have a bit for each.
    if let Some(d) = o.files.get("settings.xml").map(Dom::parse) {
        let bits = find_setting(d.root(), "PrintableLayers", 0).map(|t| crate::util::base64_decode(&t)).unwrap_or_default();
        if !bits.is_empty() {
            off.extend(layers.iter().enumerate().filter(|(i, _)| bits.get(i / 8).is_none_or(|b| b >> (i % 8) & 1 == 0)).filter_map(|l| l.1.attr("name")));
        }
    }
    o.fields.borrow_mut().insert("page-count", pages.len().to_string());
    o.fields.borrow_mut().insert("today", String::new());
    for p in &pages {
        let style = o.chain(0, "drawing-page", p.attr("style-name").unwrap_or(""));
        let get = |n: &str| prop(&style, PAGE, n);
        let master = p.attr("master-page-name").and_then(|m| o.master(m)).or(o.masters.first().copied());
        // What headers and footers say on this page.
        for (field, name) in [("header", "use-header-name"), ("footer", "use-footer-name"), ("date-time", "use-date-time-name")] {
            let decl = p.attr(name).and_then(|n| body.elements().find(|d| d.name().strip_suffix("-decl") == Some(field) && d.attr("name") == Some(n)));
            let text = match decl {
                Some(d) if d.attr("source") == Some("current-date") => today(o, d),
                Some(d) => d.text(),
                None => String::new(),
            };
            o.fields.borrow_mut().insert(field, text);
        }
        let mut out = String::new();
        let mut back = String::new();
        if let Some(m) = master {
            let own = o.chain(1, "drawing-page", m.attr("style-name").unwrap_or(""));
            r.scope = 1;
            let covered = get("fill").is_some_and(|f| f != "none");
            if get("background-visible") != Some("false") && !covered {
                r.background(&own, master, &mut back, &mut out);
            }
            if get("background-objects-visible") != Some("false") {
                for e in m.elements().filter(|e| is_shape(e.name()) || e.name() == "a") {
                    // Places for titles and text are there for pages to fill.
                    if e.attr("placeholder") == Some("true") || matches!(e.attr("class"), Some("title" | "outline" | "subtitle" | "notes" | "text" | "object" | "page")) || off.contains(e.attr("layer").unwrap_or("")) {
                        continue;
                    }
                    let shown = match e.attr("class") {
                        Some("footer") => get("display-footer"),
                        Some("header") => get("display-header"),
                        Some("page-number") => get("display-page-number"),
                        Some("date-time") => get("display-date-time"),
                        _ => Some("true"),
                    };
                    if shown == Some("true") {
                        shapes::draw(o, 1, e, (0.0, 0.0), &mut r, 0, &mut out);
                    }
                }
            }
        }
        r.scope = 0;
        if get("fill").is_some_and(|f| f != "none") {
            let mut under = String::new();
            r.background(&style, master, &mut back, &mut under);
            out.insert_str(0, &under);
        }
        let mut list: Vec<(i64, El)> = p.elements().filter(|e| is_shape(e.name()) || e.name() == "a").enumerate().map(|(i, e)| (e.num("z-index").unwrap_or(i as i64), e)).collect();
        // Either all shapes have their order or none of them.
        if list.iter().all(|e| e.1.attr("z-index").is_some()) {
            list.sort_by_key(|e| e.0);
        }
        for (_, e) in list {
            if e.attr("placeholder") == Some("true") || off.contains(e.attr("layer").unwrap_or("")) {
                continue;
            }
            shapes::draw(o, 0, e, (0.0, 0.0), &mut r, 0, &mut out);
        }
        for a in p.elements().filter(|a| o.asked.comments && a.name() == "annotation") {
            let at = |n: &str| a.attr(n).and_then(len).unwrap_or(0.0);
            out.push_str(&super::super::extras::note(&o.comment(a), (at("x"), at("y"))));
        }
        let own = size(master).filter(|s| (s.0 - whole.0).abs() > 0.1 || (s.1 - whole.1).abs() > 0.1);
        r.deck.motion = motion(&get);
        r.deck.notes = p.child("notes").map(notes).unwrap_or_default();
        r.deck.page(&back, &out, own, get("visibility") != Some("hidden"));
    }
    Ok(r.deck.finish())
}

/// The text of the notes to a slide, as paragraphs of a shape.
fn notes(e: El) -> String {
    fn walk(e: El, out: &mut String) {
        for c in e.elements() {
            if matches!(c.name(), "p" | "h") {
                out.push_str("<p><r><rPr sz=\"1200\"/><t>");
                super::super::word::escape(out, &c.text());
                out.push_str("</t></r></p>");
            } else if c.attr("class").is_none_or(|k| matches!(k, "notes" | "outline")) {
                walk(c, out);
            }
        }
    }
    let mut s = String::new();
    walk(e, &mut s);
    s
}

/// The transition to a slide in the words of presentations of today.
fn motion<'a>(get: &dyn Fn(&str) -> Option<&'a str>) -> String {
    let speed = match get("transition-speed") {
        Some("slow") => "slow",
        Some("medium") => "med",
        _ => "fast",
    };
    let of = get("subtype").unwrap_or("");
    let from = |what: &str| of.starts_with(what);
    let dir = if from("fromLeft") || from("leftToRight") {
        "r"
    } else if from("fromTop") || from("topToBottom") {
        "d"
    } else if from("fromBottom") {
        "u"
    } else {
        "l"
    };
    let lines = if of.to_ascii_lowercase().contains("vertical") { "vert" } else { "horz" };
    let kind = match get("type") {
        Some("barWipe" | "boxWipe" | "fourBoxWipe" | "diagonalWipe" | "waterfallWipe") => format!("<wipe dir=\"{dir}\"/>"),
        Some("pushWipe") => format!("<push dir=\"{dir}\"/>"),
        Some("slideWipe") => format!("<{} dir=\"{dir}\"/>", if get("direction") == Some("reverse") { "pull" } else { "cover" }),
        Some("blindsWipe" | "randomBarWipe") => format!("<blinds dir=\"{lines}\"/>"),
        Some("barnDoorWipe") => format!("<split orient=\"{lines}\" dir=\"{}\"/>", if get("direction") == Some("reverse") { "in" } else { "out" }),
        Some("irisWipe" | "ellipseWipe" | "fanWipe" | "pinWheelWipe") => format!("<zoom dir=\"{}\"/>", if get("direction") == Some("reverse") { "in" } else { "out" }),
        Some("dissolve" | "checkerBoardWipe") => "<dissolve/>".into(),
        Some(_) => "<fade/>".into(),
        None => String::new(),
    };
    // PT00H00M03S
    let wait = get("duration").filter(|_| get("transition-type") == Some("automatic")).map(|d| {
        d.trim_start_matches("PT").split_inclusive(['H', 'M', 'S']).filter_map(|p| Some((p.get(..p.len() - 1)?.replace(',', ".").parse::<f64>().ok()?, p.as_bytes()[p.len() - 1]))).map(|(v, u)| v * if u == b'H' { 3600.0 } else if u == b'M' { 60.0 } else { 1.0 }).sum::<f64>()
    });
    if kind.is_empty() && wait.is_none() {
        return String::new();
    }
    let wait = wait.map(|w| format!(" advTm=\"{}\"", (w * 1000.0) as i64)).unwrap_or_default();
    format!("<transition spd=\"{speed}\"{wait}>{kind}</transition>")
}

/// A setting of the program for the document.
fn find_setting(e: El, name: &str, depth: u8) -> Option<String> {
    e.elements().find_map(|c| if c.attr("name") == Some(name) { Some(c.text()) } else if depth < 8 { find_setting(c, name, depth + 1) } else { None })
}

/// Today in the format that a date asks for.
pub fn today(o: &Odf, d: El) -> String {
    let now = crate::util::local_time();
    let code = d.attr("data-style-name").map(|n| formats::code(o, n, 0)).filter(|c| !c.is_empty()).unwrap_or_else(|| "yyyy-mm-dd".into());
    numfmt::format(&code, now / 86_400.0 + 25_569.0, false).text
}

impl<'a> Pages<'_, 'a> {
    /// The fill of a page, as a background or, when it keeps to the margins,
    /// as a shape.
    fn background(&mut self, chain: &Chain<'a>, master: Option<El<'a>>, back: &mut String, out: &mut String) {
        let o = self.o;
        let layout = master.and_then(|m| o.layout(m));
        if !matches!(prop(chain, PAGE, "fill"), None | Some("none")) {
            let mut s = String::new();
            shapes::fill(o, chain, PAGE, false, self, &mut s);
            let side = |n: &str| layout.and_then(|l| attr_in(l, "page-layout-properties", n).or_else(|| attr_in(l, "page-layout-properties", "margin"))).and_then(len).unwrap_or(0.0).max(0.0);
            let m = ["margin-top", "margin-right", "margin-bottom", "margin-left"].map(side);
            // Pages are as their masters in this.
            let border = prop(chain, PAGE, "background-size").or_else(|| master.and_then(|m| prop(&o.chain(1, "drawing-page", m.attr("style-name").unwrap_or("")), PAGE, "background-size"))) == Some("border");
            if border && m.iter().any(|m| *m > 0.5) {
                let (w, h) = self.deck.size;
                let b = [m[3], m[0], (w - m[1] - m[3]).max(1.0), (h - m[0] - m[2]).max(1.0)].map(emu);
                let _ = write!(out, "<sp><spPr><xfrm><off x=\"{}\" y=\"{}\"/><ext cx=\"{}\" cy=\"{}\"/></xfrm><prstGeom prst=\"rect\"/>{s}<ln><noFill/></ln></spPr></sp>", b[0], b[1], b[2], b[3]);
                back.clear();
            } else {
                *back = s;
            }
        }
    }

    /// The style of a cell by its place, from the template of the table.
    fn template(&self, t: El<'a>, at: (usize, usize), size: (usize, usize)) -> Vec<&'a str> {
        let Some(m) = t.attr("template-name").and_then(|n| self.o.named("table-template", n)) else { return Vec::new() };
        let on = |n: &str| t.attr(n) == Some("true");
        let part = |n: &str| m.elements().find(|p| p.name() == n).and_then(|p| p.attr("style-name"));
        let mut v = Vec::new();
        if on("use-first-row-styles") && at.0 == 0 {
            v.extend(part("first-row"));
        }
        if on("use-last-row-styles") && at.0 + 1 == size.0 {
            v.extend(part("last-row"));
        }
        if on("use-first-column-styles") && at.1 == 0 {
            v.extend(part("first-column"));
        }
        if on("use-last-column-styles") && at.1 + 1 == size.1 {
            v.extend(part("last-column"));
        }
        let row = at.0 - (on("use-first-row-styles") && at.0 > 0) as usize;
        if on("use-banding-rows-styles") {
            v.extend(part(if row % 2 == 0 { "odd-rows" } else { "even-rows" }));
        }
        if on("use-banding-columns-styles") {
            v.extend(part(if at.1 % 2 == 0 { "odd-columns" } else { "even-columns" }));
        }
        v.extend(part("body"));
        v
    }
}

impl<'a> Target<'a> for Pages<'_, 'a> {
    fn word(&self) -> bool {
        false
    }

    fn image(&mut self, key: &str, data: &mut dyn FnMut() -> Option<Vec<u8>>) -> Option<String> {
        if !self.images.contains_key(key) {
            let id = data().map(|d| self.deck.media(d));
            self.images.insert(key.to_string(), id);
        }
        self.images[key].clone()
    }

    fn chart(&mut self, xml: String) -> String {
        self.deck.chart(xml)
    }

    fn text(&mut self, e: El<'a>, style: &Style<'a>) -> String {
        let start = Chars { font: "Liberation Sans".into(), size: 18.0, ..Chars::default() };
        body::write(self.o, e, style, &start, self)
    }

    fn link(&mut self, to: &str) -> Option<String> {
        if let Some(l) = self.links.get(to) {
            return Some(l.clone());
        }
        let address = match to.strip_prefix('#') {
            Some(n) => format!("#{}", self.places.get(n)?),
            None => to.to_string(),
        };
        let id = self.deck.link(&address);
        self.links.insert(to.to_string(), id.clone());
        Some(id)
    }

    fn table(&mut self, t: El<'a>, p: [f32; 4]) -> String {
        let (o, scope) = (self.o, self.scope);
        let mut cols: Vec<(f32, Option<&'a str>)> = Vec::new();
        let mut rows: Vec<El<'a>> = Vec::new();
        gather(t, false, &mut |e, _| {
            if e.name() == "table-row" {
                let n = e.num::<usize>("number-rows-repeated").unwrap_or(1).clamp(1, 200);
                rows.extend(std::iter::repeat_n(e, n));
                return;
            }
            let c = o.chain(scope, "table-column", e.attr("style-name").unwrap_or(""));
            let w = prop(&c, "table-column-properties", "column-width").and_then(len).unwrap_or(0.0);
            let n = e.num::<usize>("number-columns-repeated").unwrap_or(1).clamp(1, 200);
            cols.extend(std::iter::repeat_n((w, e.attr("default-cell-style-name")), n));
        });
        if cols.is_empty() || rows.is_empty() {
            return String::new();
        }
        // Columns without a width share what is left.
        let (given, open) = (cols.iter().map(|c| c.0).sum::<f32>(), cols.iter().filter(|c| c.0 <= 0.0).count());
        for c in cols.iter_mut().filter(|c| c.0 <= 0.0) {
            c.0 = ((p[2] - given) / open as f32).max(10.0);
        }
        let heights: Vec<f32> = rows
            .iter()
            .map(|r| {
                let c = o.chain(scope, "table-row", r.attr("style-name").unwrap_or(""));
                ["row-height", "min-row-height"].into_iter().find_map(|n| prop(&c, "table-row-properties", n)).and_then(len).unwrap_or(p[3] / rows.len() as f32).max(1.0)
            })
            .collect();
        let b = p.map(emu);
        let mut s = format!("<graphicFrame><xfrm><off x=\"{}\" y=\"{}\"/><ext cx=\"{}\" cy=\"{}\"/></xfrm><graphic><graphicData><tbl><tblPr/><tblGrid>", b[0], b[1], b[2], b[3]);
        for c in &cols {
            let _ = write!(s, "<gridCol w=\"{}\"/>", emu(c.0));
        }
        s.push_str("</tblGrid>");
        let size = (rows.len(), cols.len());
        for (r, e) in rows.iter().enumerate() {
            let _ = write!(s, "<tr h=\"{}\">", emu(heights[r]));
            let mut k = 0;
            for c in e.elements().filter(|c| matches!(c.name(), "table-cell" | "covered-table-cell")) {
                let n = c.num::<usize>("number-columns-repeated").unwrap_or(1).clamp(1, 200);
                for _ in 0..n {
                    if k >= cols.len() {
                        break;
                    }
                    if c.name() == "covered-table-cell" {
                        s.push_str("<tc hMerge=\"1\"/>");
                        k += 1;
                        continue;
                    }
                    // Its own style, the row's, the column's, the template's.
                    let own = c.attr("style-name").or(e.attr("default-cell-style-name")).or(cols[k].1);
                    let mut chain: Vec<El<'a>> = own.map(|n| o.chain(scope, "table-cell", n).iter().filter(|s| s.name() != "default-style").copied().collect()).unwrap_or_default();
                    for n in self.template(t, (r, k), size) {
                        chain.extend(o.chain(scope, "table-cell", n).iter().filter(|s| s.name() != "default-style"));
                    }
                    chain.extend(o.defaults.get("graphic").copied());
                    let style = Style { scope, chain: Chain::new(chain), text: None, class: "" };
                    let _ = write!(s, "<tc gridSpan=\"{}\" rowSpan=\"{}\">", c.num::<u32>("number-columns-spanned").unwrap_or(1).max(1), c.num::<u32>("number-rows-spanned").unwrap_or(1).max(1));
                    let text = self.text(c, &style);
                    s.push_str(&text);
                    let pad = shapes::insets(&style).map(emu);
                    let anchor = match style.get("textarea-vertical-align").or_else(|| prop(&style.chain, "table-cell-properties", "vertical-align")) {
                        Some("middle") => "ctr",
                        Some("bottom") => "b",
                        _ => "t",
                    };
                    let _ = write!(s, "<tcPr marT=\"{}\" marR=\"{}\" marB=\"{}\" marL=\"{}\" anchor=\"{anchor}\">", pad[0], pad[1], pad[2], pad[3]);
                    for (n, tag) in [("border-left", "lnL"), ("border-right", "lnR"), ("border-top", "lnT"), ("border-bottom", "lnB")] {
                        let l = get2(&style.chain, "paragraph-properties", n, "border").or_else(|| get2(&style.chain, "table-cell-properties", n, "border"));
                        match l.map(border) {
                            Some(Some(l)) => drop(write!(s, "<{tag} w=\"{}\"><solidFill><srgbClr val=\"{}\"/></solidFill></{tag}>", emu(l.width), hex(l.color))),
                            _ => drop(write!(s, "<{tag}><noFill/></{tag}>")),
                        }
                    }
                    let seen = style.get("fill").is_some() || style.get("fill-color").is_some();
                    if let (Some(c), true) = (prop(&style.chain, "table-cell-properties", "background-color").and_then(color), style.chain.first().is_none_or(|s| attr_in(*s, "graphic-properties", "fill").is_none())) {
                        let _ = write!(s, "<solidFill><srgbClr val=\"{}\"/></solidFill>", hex(c));
                    } else if seen {
                        shapes::fill(o, &style.chain, "graphic-properties", style.get("fill").is_none(), self, &mut s);
                    } else {
                        s.push_str("<noFill/>");
                    }
                    s.push_str("</tcPr></tc>");
                    k += 1;
                }
            }
            s.push_str("</tr>");
        }
        s.push_str("</tbl></graphicData></graphic></graphicFrame>");
        s
    }
}
