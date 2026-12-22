//! AbiWord documents (AWML), also packed with gzip.

use super::dom::{Child, Dom, El};
use super::odf::len;
use super::package::Package;
use super::word::{Cell, Chars, Float, Line, LineHeight, Para, Row, Section, Spot, TabStop, Table, Word};
use std::collections::HashMap;

/// The document in a gzip file.
pub fn gunzip(d: &[u8]) -> Option<Vec<u8>> {
    if d.get(..3)? != [0x1F, 0x8B, 8] {
        return None;
    }
    let flags = d[3];
    let mut at = 10;
    if flags & 4 != 0 {
        at += 2 + u16::from_le_bytes([*d.get(at)?, *d.get(at + 1)?]) as usize;
    }
    // A name and a remark, each ending in a zero.
    for bit in [8, 16] {
        if flags & bit != 0 {
            at += d.get(at..)?.iter().position(|b| *b == 0)? + 1;
        }
    }
    if flags & 2 != 0 {
        at += 2;
    }
    let out = crate::filter::inflate::inflate_raw(d.get(at..)?, d.len() * 4).0;
    (!out.is_empty()).then_some(out)
}

pub fn is_abw(head: &str) -> bool {
    head.contains("<abiword") || head.contains("<awml") || head.contains("abisource.com/awml.dtd")
}

/// `name: value; name: value`
type Props = HashMap<String, String>;

fn props(e: El) -> Props {
    e.attr_text("props").map(|p| p.split(';').filter_map(|d| d.split_once(':')).map(|(k, v)| (k.trim().to_string(), v.trim().to_string())).collect()).unwrap_or_default()
}

fn color(v: &str) -> Option<[u8; 3]> {
    super::drawing::hex(v.trim().trim_start_matches('#'))
}

struct Reader<'a> {
    w: Word,
    styles: HashMap<&'a str, El<'a>>,
    data: HashMap<&'a str, El<'a>>,
    images: HashMap<&'a str, Option<(u32, f32, f32)>>,
    /// The lists by their ids: kind, first number, text around it, the list
    /// that it is in.
    lists: HashMap<&'a str, El<'a>>,
    counts: HashMap<&'a str, i32>,
    width: f32,
    depth: u8,
    break_page: bool,
}

pub fn read(d: Vec<u8>) -> Package {
    let dom = Dom::parse(d);
    let root = dom.root();
    let all = |group: &str, name: &'static str| root.elements().filter(|e| e.name() == group).flat_map(|g| g.elements()).filter(move |e| e.name() == name).collect::<Vec<_>>();
    let mut r = Reader {
        w: Word::new(),
        styles: all("styles", "s").into_iter().filter_map(|s| Some((s.attr("name")?, s))).collect(),
        data: all("data", "d").into_iter().filter_map(|s| Some((s.attr("name")?, s))).collect(),
        images: HashMap::new(),
        lists: all("lists", "l").into_iter().filter_map(|s| Some((s.attr("id")?, s))).collect(),
        counts: HashMap::new(),
        width: 468.0,
        depth: 0,
        break_page: false,
    };
    for m in all("metadata", "m") {
        match m.attr("key") {
            Some("dc.title") => r.w.title = m.text(),
            Some("dc.creator") => r.w.author = m.text(),
            _ => {}
        }
    }
    let mut page = Section::default();
    if let Some(p) = root.child("pagesize") {
        let unit = p.attr("units").unwrap_or("in");
        let size = |n: &str| p.attr(n).and_then(|v| len(&format!("{v}{unit}"))).filter(|v| *v > 20.0);
        if let (Some(w), Some(h)) = (size("width"), size("height")) {
            (page.width, page.height) = (w, h);
        }
        if p.attr("orientation") == Some("landscape") && page.width < page.height {
            (page.width, page.height) = (page.height, page.width);
        }
    }
    let sections: Vec<El> = root.elements().filter(|s| s.name() == "section").collect();
    let body: Vec<El> = sections.iter().filter(|s| matches!(s.attr("type"), None | Some("" | "doc"))).copied().collect();
    let mut last = page.clone();
    for (i, s) in body.iter().enumerate() {
        let mut g = page.clone();
        let p = props(*s);
        let size = |n: &str| p.get(n).and_then(|v| len(v));
        for (k, n) in ["page-margin-top", "page-margin-right", "page-margin-bottom", "page-margin-left"].into_iter().enumerate() {
            g.margin[k] = size(n).unwrap_or(72.0).max(0.0);
        }
        g.header = size("page-margin-header").unwrap_or(36.0);
        g.footer = size("page-margin-footer").unwrap_or(36.0);
        let room = (g.width - g.margin[1] - g.margin[3]).max(20.0);
        let n = p.get("columns").and_then(|c| c.parse::<usize>().ok()).unwrap_or(1).clamp(1, 12);
        if n > 1 {
            let gap = size("column-gap").unwrap_or(18.0).max(0.0);
            let w = ((room - gap * (n - 1) as f32) / n as f32).max(10.0);
            g.columns = (0..n).map(|k| (w, if k + 1 < n { gap } else { 0.0 })).collect();
            g.col_line = p.get("column-line").is_some_and(|v| v == "on");
        }
        r.width = room;
        for (k, (head, foot)) in [("header-first", "footer-first"), ("header-even", "footer-even"), ("header", "footer")].into_iter().enumerate() {
            for (n, slot, footer) in [(head, &mut g.headers[k], false), (foot, &mut g.footers[k], true)] {
                let Some(h) = s.attr(n).and_then(|id| sections.iter().find(|h| h.attr("id") == Some(id))) else { continue };
                r.w.open();
                r.blocks(*h);
                let t = r.w.close();
                *slot = Some(r.w.header(&t, footer));
                (g.title, r.w.even_odd) = (g.title | (k == 0), r.w.even_odd | (k == 1));
            }
        }
        r.blocks(*s);
        if i + 1 < body.len() {
            r.w.section(&g);
        }
        last = g;
    }
    r.w.finish(&last)
}

impl<'a> Reader<'a> {
    /// The properties of a style with those that it is based on.
    fn style(&self, name: &str, depth: u8) -> Props {
        let Some(s) = self.styles.get(name).filter(|_| depth < 20) else { return Props::new() };
        let mut p = s.attr("basedon").map(|b| self.style(b, depth + 1)).unwrap_or_default();
        p.extend(props(*s));
        p
    }

    fn blocks(&mut self, e: El<'a>) {
        if self.depth > 40 {
            return;
        }
        self.depth += 1;
        for c in e.elements() {
            match c.name() {
                "p" => self.para(c),
                "table" => self.table(c),
                "frame" | "section" => self.blocks(c),
                _ => {}
            }
        }
        self.depth -= 1;
    }

    fn para(&mut self, e: El<'a>) {
        let mut v = self.style(e.attr("style").unwrap_or("Normal"), 0);
        v.extend(props(e));
        let c = chars(&Chars::default(), &v);
        let get = |n: &str| v.get(n).map(|v| v.as_str());
        let size = |n: &str| get(n).and_then(len);
        let mut p = Para {
            left: size("margin-left").unwrap_or(0.0),
            right: size("margin-right").unwrap_or(0.0),
            first: size("text-indent").unwrap_or(0.0),
            before: size("margin-top").unwrap_or(0.0),
            after: size("margin-bottom").unwrap_or(0.0),
            rtl: get("dom-dir") == Some("rtl"),
            keep_next: get("keep-with-next") == Some("yes"),
            keep_lines: get("keep-together") == Some("yes"),
            widow: get("widows").is_some_and(|w| w != "0"),
            shade: get("background-color").or(get("shading-foreground-color")).and_then(color).filter(|_| get("shading-pattern") != Some("0")),
            page_break_before: std::mem::take(&mut self.break_page),
            ..Para::default()
        };
        p.align = match (get("text-align"), p.rtl) {
            (Some("center"), _) => "center",
            (Some("justify"), _) => "both",
            (Some("right"), false) | (Some("left"), true) => "right",
            _ => "left",
        };
        p.line = match get("line-height") {
            Some(l) => match (l.strip_suffix('+'), l.parse::<f32>()) {
                (Some(l), _) => len(l).map_or(LineHeight::Times(1.0), LineHeight::AtLeast),
                (_, Ok(k)) if k > 0.0 => LineHeight::Times(k.min(50.0)),
                _ => len(l).filter(|l| *l > 0.0).map_or(LineHeight::Times(1.0), LineHeight::Exactly),
            },
            None => LineHeight::Times(1.0),
        };
        // `1.5in/R0,3in/L`: a place, a kind and what fills the room.
        for t in get("tabstops").unwrap_or("").split(',') {
            let (at, kind) = t.trim().split_once('/').unwrap_or((t.trim(), "L"));
            let Some(at) = len(at) else { continue };
            let align = match kind.chars().next() {
                Some('C') => "center",
                Some('R') => "right",
                Some('D') => "decimal",
                _ => "left",
            };
            let leader = match kind.chars().nth(1) {
                Some('1') => "dot",
                Some('2') => "hyphen",
                Some('3') => "underscore",
                _ => "",
            };
            p.tabs.push(TabStop { at, align, leader });
        }
        p.outline = e.attr("style").and_then(|s| s.strip_prefix("Heading ")).and_then(|n| n.parse::<u8>().ok()).unwrap_or(0).min(9);
        self.label(e, &c);
        self.runs(e, &c, &v);
        self.w.para(&p, &c);
    }

    /// The number or bullet of a paragraph in a list.
    fn label(&mut self, e: El<'a>, c: &Chars) {
        let Some(id) = e.attr("listid").filter(|i| *i != "0") else { return };
        // The file has a field where the label goes, or it is left out.
        let Some(l) = self.lists.get(id).copied() else { return };
        let kind = l.num::<u32>("type").unwrap_or(0);
        let n = *self.counts.entry(id).and_modify(|n| *n += 1).or_insert_with(|| l.num("start-value").unwrap_or(1));
        // Lists further in start again.
        let inner: Vec<&'a str> = self.lists.iter().filter(|x| x.1.attr("parentid") == Some(id)).map(|x| *x.0).collect();
        for i in inner {
            self.counts.remove(i);
        }
        let mark = match kind {
            5 => "•",
            6 => "-",
            7 => "■",
            8 => "▲",
            9 => "♦",
            10 => "*",
            11 => "⇒",
            12 => "✓",
            13 => "❏",
            14 => "☞",
            15 => "♥",
            16 => "➔",
            _ => "",
        };
        let number = |n: i32| match kind {
            1 => super::props::number(n, "lowerLetter"),
            2 => super::props::number(n, "upperLetter"),
            3 => super::props::number(n, "lowerRoman"),
            4 => super::props::number(n, "upperRoman"),
            _ => n.to_string(),
        };
        let t = if mark.is_empty() { l.attr_text("list-delim").unwrap_or("%L".into()).replace("%L", &number(n)) } else { mark.to_string() };
        self.w.text(&Chars { underline: "", strike: false, ..c.clone() }, &format!("{t}\t"));
    }

    fn runs(&mut self, e: El<'a>, c: &Chars, v: &Props) {
        // A label is followed by a tab in the file too.
        let mut skip_tab = e.attr("listid").is_some_and(|i| i != "0");
        for n in e.nodes() {
            let k = match n {
                Child::Text(t) => {
                    let t = t.replace(['\n', '\r'], "");
                    let t = if skip_tab { t.strip_prefix('\t').unwrap_or(&t) } else { &t };
                    if !t.is_empty() {
                        skip_tab = false;
                        self.w.text(c, t);
                    }
                    continue;
                }
                Child::Element(k) => k,
            };
            match k.name() {
                "c" => {
                    let mut own = k.attr("style").map(|s| self.style(s, 0)).unwrap_or_default();
                    own.extend(props(k));
                    let c = chars(c, &own);
                    if skip_tab && k.text() == "\t" {
                        skip_tab = false;
                        continue;
                    }
                    self.runs(k, &c, v);
                }
                "a" => {
                    let to = k.attr_text("href").unwrap_or_default().into_owned();
                    if !to.is_empty() {
                        self.w.link(&to);
                    }
                    self.runs(k, c, v);
                    if !to.is_empty() {
                        self.w.end_link();
                    }
                }
                "br" => self.w.text(c, "\n"),
                "pbr" => self.w.break_to("page"),
                "cbr" => self.w.break_to("column"),
                "bookmark" => {
                    if let Some(n) = k.attr_text("name").filter(|_| k.attr("type") != Some("end")) {
                        self.w.bookmark(&n);
                    }
                }
                "field" => match k.attr("type") {
                    Some("page_number") => self.w.field(c, "PAGE", "1"),
                    Some("page_count") => self.w.field(c, "NUMPAGES", "1"),
                    Some("list_label") | Some("footnote_anchor") | Some("endnote_anchor") | Some("footnote_ref") | Some("endnote_ref") => {}
                    _ => {
                        let mut own = v.clone();
                        own.extend(props(k));
                        self.runs(k, &chars(c, &own), v);
                    }
                },
                "image" => self.image(k),
                "foot" | "endnote" => {
                    let end = k.name() == "endnote";
                    self.w.open();
                    self.w.note_mark(c, end);
                    self.w.text(c, " ");
                    self.blocks(k);
                    let t = self.w.close();
                    self.w.note(c, &t, end);
                }
                "frame" => self.frame(k),
                "table" => {}
                _ => self.runs(k, c, v),
            }
        }
    }

    fn picture(&mut self, name: &'a str) -> Option<(u32, f32, f32)> {
        if let Some(i) = self.images.get(name) {
            return *i;
        }
        let i = self.data.get(name).and_then(|d| {
            let t = d.text();
            // SVG and formulas stand there as they are.
            let b = if d.attr("base64") == Some("yes") { crate::util::base64_decode(&t) } else { t.into_bytes() };
            if b.is_empty() || !super::draw::readable(&b) {
                return None;
            }
            let (w, h) = crate::formats::image_doc::natural_size(&b).unwrap_or((200.0, 200.0));
            Some((self.w.media(b), w, h))
        });
        self.images.insert(name, i);
        i
    }

    fn image(&mut self, e: El<'a>) {
        let Some((id, w, h)) = e.attr("dataid").and_then(|n| self.picture(n)) else { return };
        let p = props(e);
        let size = |n: &str| p.get(n).and_then(|v| len(v)).filter(|v| *v > 0.5);
        let (w, h) = match (size("width"), size("height")) {
            (Some(a), Some(b)) => (a, b),
            (Some(a), None) => (a, h * a / w.max(0.1)),
            (None, Some(b)) => (w * b / h.max(0.1), b),
            _ => (w, h),
        };
        let k = (self.width / w).min(1.0);
        self.w.inline(w * k, h * k, &Word::picture(id, w * k, h * k, [0.0; 4], 0.0));
    }

    /// Boxes of text, and pictures, that stand beside the text.
    fn frame(&mut self, e: El<'a>) {
        let p = props(e);
        let size = |n: &str| p.get(n).and_then(|v| len(v));
        let (w, h) = (size("frame-width").unwrap_or(144.0).max(5.0), size("frame-height").unwrap_or(72.0).max(5.0));
        let page = p.get("position-to").is_some_and(|t| t == "page-above-text");
        let column = p.get("position-to").is_some_and(|t| t == "column-above-text");
        let at = |a: &str, b: &str, c: &str| if page { size(b) } else if column { size(c) } else { size(a) }.unwrap_or(0.0);
        let f = Float {
            across: (if page { "page" } else { "column" }, Spot::At(at("xpos", "frame-page-xpos", "frame-col-xpos"))),
            down: (if page { "page" } else { "paragraph" }, Spot::At(at("ypos", "frame-page-ypos", "frame-col-ypos"))),
            wrap: match p.get("wrap-mode").map(|w| w.as_str()) {
                Some("above-text" | "below-text") => "None",
                Some("wrapped-topbot") => "TopAndBottom",
                _ => "Square",
            },
            behind: p.get("wrap-mode").is_some_and(|w| w == "below-text"),
            ..Float::default()
        };
        let drawing = match e.attr("strux-image-dataid").filter(|_| p.get("frame-type").is_some_and(|t| t == "image")).and_then(|n| self.picture(n)) {
            Some((id, _, _)) => Word::picture(id, w, h, [0.0; 4], 0.0),
            None => {
                let keep = std::mem::replace(&mut self.width, w - 8.0);
                self.w.open();
                self.blocks(e);
                let t = self.w.close();
                self.width = keep;
                let pen = (p.get("top-style").is_none_or(|s| s != "0" && s != "none")).then(|| (size("top-thickness").unwrap_or(0.75), p.get("top-color").and_then(|c| color(c)).unwrap_or([0; 3])));
                Word::text_box(w, h, p.get("background-color").and_then(|c| color(c)), pen, [2.0, 4.0, 2.0, 4.0], false, &t)
            }
        };
        self.w.float(w, h, &f, &drawing);
    }

    fn table(&mut self, e: El<'a>) {
        let p = props(e);
        let cells: Vec<(El<'a>, Props, [usize; 4])> = e
            .elements()
            .filter(|c| c.name() == "cell")
            .filter_map(|c| {
                let v = props(c);
                let n = |k: &str| v.get(k).and_then(|v| v.parse::<usize>().ok()).filter(|n| *n < 2000);
                let at = [n("top-attach")?, n("right-attach")?, n("bot-attach")?, n("left-attach")?];
                (at[1] > at[3] && at[2] > at[0]).then_some((c, v, at))
            })
            .collect();
        let (nc, nr) = cells.iter().fold((0, 0), |m, c| (m.0.max(c.2[1]), m.1.max(c.2[2])));
        if nc == 0 || nc > 200 || self.depth > 30 {
            return;
        }
        let given: Vec<f32> = p.get("table-column-props").map(|s| s.split('/').filter_map(len).collect()).unwrap_or_default();
        let left = (self.width - given.iter().sum::<f32>()).max(0.0);
        let grid: Vec<f32> = (0..nc).map(|i| given.get(i).copied().unwrap_or(if given.len() < nc { (left / (nc - given.len()) as f32).max(20.0) } else { 50.0 })).collect();
        let side = |v: &Props, n: &str| -> Option<Line> {
            let get = |k: &str| v.get(&format!("{n}-{k}")).or_else(|| p.get(&format!("{n}-{k}")));
            if get("style").is_some_and(|s| s == "0" || s == "none") {
                return None;
            }
            Some(Line::single(get("thickness").and_then(|t| len(t)).unwrap_or(0.75), get("color").and_then(|c| color(c)).unwrap_or([0; 3])))
        };
        let mut rows = Vec::new();
        for r in 0..nr {
            let mut row = Row::default();
            let mut k = 0;
            while k < nc {
                let Some((c, v, at)) = cells.iter().find(|c| c.2[0] <= r && r < c.2[2] && c.2[3] <= k && k < c.2[1]) else {
                    row.cells.push(Cell { width: grid[k], content: "<p/>".into(), ..Cell::default() });
                    k += 1;
                    continue;
                };
                let width: f32 = grid[k..at[1].min(nc)].iter().sum();
                let first = at[0] == r;
                let content = if first {
                    let keep = std::mem::replace(&mut self.width, (width - 8.0).max(10.0));
                    self.w.open();
                    self.blocks(*c);
                    self.width = keep;
                    self.w.close()
                } else {
                    "<p/>".into()
                };
                let shade = v.get("background-color").or_else(|| p.get("background-color")).and_then(|c| color(c));
                row.cells.push(Cell {
                    width,
                    span: at[1] - k,
                    merge: (at[2] - at[0] > 1).then_some(first),
                    borders: ["top", "right", "bot", "left"].map(|n| side(v, n)),
                    shade,
                    valign: match v.get("vert-align").map(|a| a.as_str()) {
                        Some("50") => "center",
                        Some("100") => "bottom",
                        _ => "",
                    },
                    content,
                    ..Cell::default()
                });
                k = at[1];
            }
            rows.push(row);
        }
        let heights: Vec<Option<f32>> = p.get("table-row-heights").map(|s| s.split('/').map(len).collect()).unwrap_or_default();
        for (r, h) in rows.iter_mut().zip(heights) {
            r.height = h.map(|h| (h, false));
        }
        let pad = p.get("table-margin-left").and_then(|v| len(v)).unwrap_or(2.0);
        self.w.table(&Table { rows, grid, pad: [1.0, pad.max(2.0), 1.0, pad.max(2.0)], ..Table::default() });
    }
}

/// `base` with what properties change.
fn chars(base: &Chars, v: &Props) -> Chars {
    let mut c = base.clone();
    for (k, v) in v {
        match k.as_str() {
            "font-family" => c.font = v.clone(),
            "font-size" => c.size = len(v).filter(|s| *s > 0.0).unwrap_or(c.size),
            "font-weight" => c.bold = v == "bold",
            "font-style" => c.italic = v == "italic",
            "text-decoration" => {
                c.underline = if v.contains("underline") { "single" } else { "" };
                c.strike = v.contains("line-through");
            }
            "text-position" => {
                c.vert = match v.as_str() {
                    "superscript" => 1,
                    "subscript" => -1,
                    _ => 0,
                }
            }
            "text-transform" => c.caps = v == "uppercase",
            "font-variant" => c.small_caps = v == "small-caps",
            "color" => c.color = color(v),
            "bgcolor" => c.back = color(v),
            "display" => c.hidden = v == "none",
            _ => {}
        }
    }
    c
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::formats::PagedDocument;

    #[test]
    fn text_tables_and_lists() {
        let d = r##"<abiword xmlns="http://www.abisource.com/awml.dtd"><styles><s type="P" name="Normal" props="font-size:12pt"/><s type="P" name="Heading 1" basedon="Normal" props="font-weight:bold"/></styles>
<lists><l id="5" parentid="0" type="0" start-value="3" list-delim="%L."/></lists><pagesize pagetype="A5" orientation="portrait" width="148" height="210" units="mm" page-scale="1.0"/>
<section props="page-margin-left:1in"><p style="Heading 1">Title</p><p listid="5">first</p><p listid="5">second <c props="text-decoration:underline">word</c></p>
<table props="table-column-props:1in/1in/"><cell props="left-attach:0; right-attach:1; top-attach:0; bot-attach:1"><p>A</p></cell><cell props="left-attach:1; right-attach:2; top-attach:0; bot-attach:1"><p>B</p></cell></table></section></abiword>"##;
        let doc = super::super::docx::open_made(read(d.as_bytes().to_vec()), "ABW", &Default::default()).unwrap();
        let t = doc.page_text(0).split_whitespace().collect::<Vec<_>>().join(" ");
        assert_eq!((t.as_str(), doc.page_count()), ("Title 3. first 4. second word A B", 1));
        assert!((doc.page_size(0).0 - 419.5).abs() < 0.2);
        assert_eq!(gunzip(b"\x1F\x8B\x08\x08\0\0\0\0\0\x03n\0\x4B\x4C\x06\0").as_deref(), Some(&b"ac"[..]));
    }
}
