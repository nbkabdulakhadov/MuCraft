//! The text of shapes on sheets and slides, as DrawingML bodies.

use super::super::dom::El;
use super::super::word::{emu, escape, hex, Chars, LineHeight, Para};
use super::inline::{is_shape, level_of, walk, Label, Lists, Sink};
use super::shapes::{self, Style, Target};
use super::text::{indent, symbols};
use super::{color, is_dark, percent, Odf};
use std::fmt::Write;

/// Formatted text is gathered here.
#[derive(Default)]
pub struct Runs {
    pub list: Vec<(Chars, String, Option<String>)>,
    pub link: Option<String>,
    /// The numbers of pages are fields, not their last values.
    pub fields: bool,
    /// Shapes and marks within the text.
    pub others: bool,
}

/// Stands for the number of a page in a run.
pub const PAGE: &str = "\u{1}";

impl<'a> Sink<'a> for Runs {
    fn text(&mut self, c: &Chars, t: &str) {
        if c.hidden {
            return;
        }
        if let Some(l) = self.list.last_mut().filter(|l| !l.1.starts_with(PAGE) && l.2 == self.link && l.0 == *c) {
            l.1.push_str(t);
            return;
        }
        self.list.push((c.clone(), t.to_string(), self.link.clone()));
    }

    fn field(&mut self, c: &Chars, code: &'static str, shown: &str) {
        if self.fields && code == "PAGE" {
            self.list.push((c.clone(), PAGE.into(), self.link.clone()));
        } else {
            self.text(c, shown);
        }
    }

    fn link(&mut self, to: Option<&str>) {
        self.link = to.filter(|t| !t.is_empty()).map(|t| t.to_string());
    }

    fn other(&mut self, e: El<'a>, _: &Chars) {
        self.others |= is_shape(e.name());
    }
}

struct Body<'r, 'a> {
    o: &'r Odf<'a>,
    style: &'r Style<'a>,
    t: &'r mut dyn Target<'a>,
    /// Formatting that the shape gives.
    base: Chars,
    /// The colour of text that has none.
    auto: Option<[u8; 3]>,
    lists: Lists,
    out: String,
    depth: usize,
}

/// The text of a shape with its body properties, or nothing when it has none.
pub fn write<'a>(o: &Odf<'a>, e: El<'a>, style: &Style<'a>, start: &Chars, t: &mut dyn Target<'a>) -> String {
    if !e.elements().any(|c| matches!(c.name(), "p" | "h" | "list" | "ordered-list" | "unordered-list" | "section")) {
        return String::new();
    }
    let mut start = start.clone();
    // Automatic text is white on dark shapes.
    let solid = match style.get("fill") {
        Some(f) => f == "solid",
        None => style.get("fill-color").is_some() && !matches!(e.name(), "text-box" | "image"),
    };
    // Of a gradient the middle counts.
    let middle = style.get("fill").filter(|f| *f == "gradient").and_then(|_| o.named("gradient", style.get("fill-gradient-name")?)).and_then(|g| {
        let (a, b) = (g.attr("start-color").and_then(color)?, g.attr("end-color").and_then(color)?);
        Some(std::array::from_fn(|i| ((a[i] as u16 + b[i] as u16) / 2) as u8))
    });
    if middle.or(style.get("fill-color").and_then(color).filter(|_| solid)).is_some_and(is_dark) {
        start.color = Some([255; 3]);
    }
    let base = o.chars(&start, &style.chain);
    // Saying that it is automatic changes nothing.
    let base = Chars { color: base.color.or(start.color), ..base };
    let mut b = Body { o, style, t, base, auto: start.color, lists: Lists::default(), out: String::new(), depth: 0 };
    b.blocks(e, None);
    let text = b.out;
    format!("<txBody>{}{text}</txBody>", shapes::body_props(e, style, o.old))
}

impl<'a> Body<'_, 'a> {
    fn blocks(&mut self, e: El<'a>, list: Option<El<'a>>) {
        for c in e.elements() {
            match c.name() {
                "p" | "h" => self.para(c, None),
                "list" | "ordered-list" | "unordered-list" if self.depth < 30 => self.list(c, list),
                "section" | "index-body" if self.depth < 30 => {
                    self.depth += 1;
                    self.blocks(c, list);
                    self.depth -= 1;
                }
                _ => {}
            }
        }
    }

    fn list(&mut self, e: El<'a>, outer: Option<El<'a>>) {
        self.depth += 1;
        let depth = self.depth;
        let own = e.attr("style-name").and_then(|n| self.o.list(self.style.scope, n));
        let style = own.or(outer).or_else(|| shapes::own_list(&self.style.chain));
        self.lists.open(e, style, depth);
        for i in e.elements() {
            let mut bare = match i.name() {
                "list-item" => {
                    self.lists.item(i, style, depth);
                    false
                }
                "list-header" => true,
                _ => continue,
            };
            for c in i.elements() {
                match c.name() {
                    "p" | "h" => {
                        let l = style.map(|s| (s, depth, (!bare).then(|| self.lists.label(s, depth))));
                        bare = true;
                        self.para(c, l);
                    }
                    "list" | "ordered-list" | "unordered-list" if depth < 30 => self.list(c, style),
                    _ => {}
                }
            }
        }
        self.lists.close(e, depth);
        self.depth -= 1;
    }

    fn para(&mut self, e: El<'a>, item: Option<(El<'a>, usize, Option<Label>)>) {
        let (o, scope) = (self.o, self.style.scope);
        // The paragraph's own style, the shape's for paragraphs, the shape's.
        let mut own: Vec<El> = Vec::new();
        for n in [e.attr("style-name"), self.style.text].into_iter().flatten() {
            own.extend(o.chain(scope, "paragraph", n).iter().filter(|s| s.name() != "default-style"));
        }
        let shape = shapes::outline_style(o, scope, self.style, self.depth.max(1));
        let all: Vec<El> = own.iter().chain(shape.iter()).copied().collect();
        let mut p = o.para(&all);
        let base = if std::rc::Rc::ptr_eq(&shape, &self.style.chain) { self.base.clone() } else { o.chars(&self.base, &shape) };
        let c = o.chars(&base, &own);
        let left = p.left;
        p.tabs.iter_mut().for_each(|t| t.at += left);
        let mut bullet = None;
        if let Some((style, depth, l)) = item {
            let place = l.clone().unwrap_or_else(|| self.lists.label(style, depth));
            indent(&mut p, &all, &place);
            bullet = l.filter(|l| !l.text.trim().is_empty()).map(|l| (l, level_of(style, depth)));
        }
        // Subtitles are lists that do not look like any.
        if self.style.class == "subtitle" {
            (bullet, p.left, p.first) = (None, 0.0, 0.0);
        }
        let mut runs = Runs { fields: true, ..Runs::default() };
        let mut space = true;
        walk(o, scope, e, &c, &mut space, &mut runs);
        // Empty paragraphs have no bullets.
        if runs.list.iter().all(|r| r.1.is_empty()) {
            bullet = None;
        }
        self.start(&p, bullet, &c, runs.list.first().map(|r| &r.0));
        for (c, t, link) in &runs.list {
            let link = link.as_ref().and_then(|l| self.t.link(l));
            let c = &Chars { color: c.color.or(self.auto), ..c.clone() };
            run(&mut self.out, c, t, link.as_deref());
        }
        props(&mut self.out, &c, "endParaRPr", None);
        self.out.push_str("</p>");
    }

    fn start(&mut self, p: &Para, bullet: Option<(Label, Option<El<'a>>)>, c: &Chars, first: Option<&Chars>) {
        let s = &mut self.out;
        let align = match (p.align, p.rtl) {
            ("center", _) => "ctr",
            ("right", false) | ("left", true) => "r",
            ("both", _) => "just",
            _ => "l",
        };
        let _ = write!(s, "<p><pPr algn=\"{align}\" marL=\"{}\" marR=\"{}\" indent=\"{}\" defTabSz=\"{}\" rtl=\"{}\">", emu(p.left), emu(p.right), emu(p.first), emu(self.o.tab), p.rtl as u8);
        match p.line {
            LineHeight::Times(k) => drop(write!(s, "<lnSpc><spcPct val=\"{}\"/></lnSpc>", (k * 100_000.0) as i64)),
            LineHeight::Exactly(v) => drop(write!(s, "<lnSpc><spcPts val=\"{}\"/></lnSpc>", (v * 100.0) as i64)),
            LineHeight::AtLeast(v) => {
                if v > c.size * 1.2 {
                    let _ = write!(s, "<lnSpc><spcPts val=\"{}\"/></lnSpc>", (v * 100.0) as i64);
                }
            }
        }
        let _ = write!(s, "<spcBef><spcPts val=\"{}\"/></spcBef><spcAft><spcPts val=\"{}\"/></spcAft>", (p.before * 100.0) as i64, (p.after * 100.0) as i64);
        match bullet {
            None => s.push_str("<buNone/>"),
            Some((l, level)) => {
                // Labels look like the text after them unless they say so.
                let mut f = Chars { underline: "", strike: false, double_strike: false, ..first.unwrap_or(c).clone() };
                let mut share = 1.0;
                let mut font = None;
                for t in level.into_iter().flat_map(|e| e.elements()).filter(|t| matches!(t.name(), "text-properties" | "properties")) {
                    let size = f.size;
                    self.o.text_props(&mut f, t);
                    share = t.attr("font-size").and_then(percent).unwrap_or(1.0);
                    f.size = size;
                    font = t.attr("font-name").or(t.attr("font-family")).map(|_| f.font.clone());
                }
                if let Some(c) = f.color {
                    let _ = write!(s, "<buClr><srgbClr val=\"{}\"/></buClr>", hex(c));
                }
                let _ = write!(s, "<buSzPct val=\"{}\"/>", (share.clamp(0.05, 4.0) * 100_000.0) as i64);
                if let Some(n) = font.filter(|n| !n.to_lowercase().contains("symbol")) {
                    s.push_str("<buFont typeface=\"");
                    escape(s, &n);
                    s.push_str("\"/>");
                }
                s.push_str("<buChar char=\"");
                escape(s, &if l.bullet { symbols(&l.text) } else { l.text });
                s.push_str("\"/>");
            }
        }
        if !p.tabs.is_empty() {
            s.push_str("<tabLst>");
            for t in &p.tabs {
                let _ = write!(s, "<tab pos=\"{}\" algn=\"{}\"/>", emu(t.at), match t.align {
                    "center" => "ctr",
                    "right" => "r",
                    "decimal" => "dec",
                    _ => "l",
                });
            }
            s.push_str("</tabLst>");
        }
        s.push_str("</pPr>");
    }
}

fn run(s: &mut String, c: &Chars, t: &str, link: Option<&str>) {
    if t == PAGE {
        s.push_str("<fld type=\"slidenum\">");
        props(s, c, "rPr", link);
        s.push_str("<t>1</t></fld>");
        return;
    }
    for (i, line) in t.split('\n').enumerate() {
        if i > 0 {
            s.push_str("<br>");
            props(s, c, "rPr", link);
            s.push_str("</br>");
        }
        if !line.is_empty() {
            s.push_str("<r>");
            props(s, c, "rPr", link);
            s.push_str("<t>");
            escape(s, line);
            s.push_str("</t></r>");
        }
    }
}

/// The paragraphs of an element in one look, centred: titles of charts.
pub fn centred<'a>(o: &Odf<'a>, e: El<'a>, base: &Chars) -> String {
    let mut s = String::new();
    for p in e.elements().filter(|p| p.name() == "p") {
        let mut runs = Runs::default();
        let mut space = true;
        walk(o, 0, p, base, &mut space, &mut runs);
        s.push_str("<p><pPr algn=\"ctr\"/>");
        runs.list.iter().for_each(|(c, t, _)| run(&mut s, c, t, None));
        s.push_str("</p>");
    }
    s
}

/// The properties of a run.
pub fn props(s: &mut String, c: &Chars, tag: &str, link: Option<&str>) {
    let line = match c.underline {
        "" => "none",
        "single" => "sng",
        "double" => "dbl",
        "thick" => "heavy",
        "dotted" => "dotted",
        "dottedHeavy" => "dottedHeavy",
        "wave" => "wavy",
        "wavyHeavy" => "wavyHeavy",
        _ => "dash",
    };
    let strike = if c.double_strike { "dblStrike" } else if c.strike { "sngStrike" } else { "noStrike" };
    let caps = if c.caps { "all" } else if c.small_caps { "small" } else { "none" };
    let base = match c.vert {
        0 if c.rise != 0.0 => c.rise / c.size.max(1.0),
        0 => 0.0,
        // As high and as low as the text around it.
        v => if v > 0 { 0.36 } else { -0.12 },
    };
    let _ = write!(s, "<{tag} sz=\"{}\" b=\"{}\" i=\"{}\" u=\"{line}\" strike=\"{strike}\" cap=\"{caps}\" baseline=\"{}\" spc=\"{}\">", (c.size * 100.0) as i64, c.bold as u8, c.italic as u8, (base * 100_000.0) as i64, (c.spacing * 100.0) as i64);
    if let Some(l) = link {
        let _ = write!(s, "<hlinkClick r:id=\"{l}\"/>");
    }
    if c.color.is_some() || c.alpha < 1.0 {
        let _ = write!(s, "<solidFill><srgbClr val=\"{}\"><alpha val=\"{}\"/></srgbClr></solidFill>", hex(c.color.unwrap_or([0; 3])), (c.alpha * 100_000.0) as i64);
    }
    if let Some(c) = c.back {
        let _ = write!(s, "<highlight><srgbClr val=\"{}\"/></highlight>", hex(c));
    }
    for (n, f) in [("latin", &c.font), ("cs", &c.font), ("ea", if c.east.is_empty() { &c.font } else { &c.east })] {
        let _ = write!(s, "<{n} typeface=\"");
        escape(s, f);
        s.push_str("\"/>");
    }
    let _ = write!(s, "</{tag}>");
}
