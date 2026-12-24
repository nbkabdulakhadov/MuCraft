//! Word documents (WordprocessingML, ECMA-376 part 1, chapter 17).

use super::dom::{Dom, El};
use super::draw::{Draw, Fill, OfficeDocument, Page, Pen, Resources};
use super::drawing::{self, emu, Colors, Geometry, ShapeStyle, Theme, Xfrm, EMU};
use super::flow::{self, Anchor, Block, Break, Cell, Flow, Para, Place, Rel, Row, Rules, Section, SectionStart, Table, Wrap};
use super::extras::{self, Control};
use super::fonts::{Fonts, Hint};
use super::package::{Package, Rels};
use super::props::{border, measure, number, twips, Border, Counters, Lists, ParaProps, RunProps, Styles, VertAlign, TWIP};
use super::text::{Caps, CharStyle, LineStyle, Piece, Shaped, Spot};
use crate::codec::par_map;
use crate::error::{Error, Result};
use crate::formats::{Comment, FieldKind, Flow as Asked};
use crate::geom::{Matrix, Rect};
use crate::render::fontsub::Family;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

/// What everything in the document is read with.
pub(super) struct Doc<'a> {
    package: &'a Package,
    pub(super) fonts: &'a Fonts,
    pub(super) theme: &'a Theme,
    map: HashMap<String, String>,
    pub(super) styles: Styles<'a>,
    pub(super) lists: Lists<'a>,
    default_tab: f32,
    /// Word 2013 and later place tables by their edge, earlier ones by their
    /// text.
    pub(super) modern: bool,
    add_spaces: bool,
    /// A paragraph that ends right after a page break has its end on the new
    /// page, as in Word 2003 and before.
    split_breaks: bool,
    /// Labels of numbered paragraphs, and numbers of notes by their id.
    labels: HashMap<(usize, u32), String>,
    footnotes: HashMap<String, usize>,
    endnotes: HashMap<String, usize>,
    styles_made: Mutex<HashMap<StyleKey, Arc<CharStyle>>>,
    pub asked: &'a Asked,
    comments: HashMap<String, Arc<Comment>>,
    /// Who changed something, in order.
    authors: Vec<String>,
    /// Paragraphs that are form fields as a whole.
    controls: HashMap<u32, Arc<Control>>,
    /// The numbers of pages that have a bookmark.
    refs: HashMap<String, String>,
}

type StyleKey = (String, [u32; 14]);

/// The part being read: its relationships, and what page it is laid out for.
#[derive(Clone, Copy)]
pub(super) struct Part<'a> {
    rels: &'a Rels,
    /// Tells parts apart in the list of labels.
    id: usize,
    page: Option<PageNumbers<'a>>,
    /// The number of the note that is being read.
    note: Option<&'a str>,
}

#[derive(Clone, Copy)]
struct PageNumbers<'a> {
    page: &'a str,
    pages: usize,
    section_pages: usize,
}

/// Formatting that a table gives to what is in its cells.
#[derive(Clone)]
pub(super) struct Base<'a> {
    pub(super) para: ParaProps<'a>,
    pub(super) run: RunProps<'a>,
    /// Background of the cell, which decides what "automatic" colour is.
    pub(super) back: Option<[u8; 3]>,
    /// In a table's cell, where a page break starts no page.
    pub(super) cell: bool,
}

/// Opens a document that was made from another format.
pub fn open_made(package: Package, kind: &'static str, asked: &Asked) -> Result<OfficeDocument> {
    let mut d = open(package, "word/document.xml", asked)?;
    d.kind = kind;
    Ok(d)
}

pub fn open(package: Package, main: &str, asked: &Asked) -> Result<OfficeDocument> {
    let mut made = lay_out(&package, main, asked, &HashMap::new())?;
    // Again with the numbers that pages came to have, for tables of contents.
    if asked.indexes && made.refers {
        let mut refs = HashMap::new();
        for (p, label) in made.pages.iter().zip(&made.labels) {
            for n in super::draw::names(&p.items) {
                refs.entry(n).or_insert_with(|| label.clone());
            }
        }
        drop(made);
        made = lay_out(&package, main, asked, &refs)?;
    }
    Ok(OfficeDocument::new("DOCX", made.pages, Resources::new(package, made.fonts), asked))
}

struct LaidOut {
    pages: Vec<Page>,
    labels: Vec<String>,
    fonts: Fonts,
    /// Has fields that show the numbers of other pages.
    refers: bool,
}

fn lay_out(package: &Package, main: &str, asked: &Asked, refs: &HashMap<String, String>) -> Result<LaidOut> {
    let dom = package.xml(main).ok_or_else(|| Error::Syntax("no document part".into()))?;
    let body = dom.root().child("body").ok_or_else(|| Error::Syntax("no document body".into()))?;
    let rels = package.rels(main);
    let part = |kind: &str| rels.of_kind(kind).and_then(|p| package.xml(p));
    let (styles, numbering, settings, font_table) = (part("styles"), part("numbering"), part("settings"), part("fontTable"));
    let notes = [part("footnotes"), part("endnotes")];
    let theme = Theme::parse(rels.of_kind("theme").and_then(|p| package.part(p)));
    let fonts = Fonts::new();
    if let Some(t) = &font_table {
        read_font_table(package, &rels, t, &fonts);
    }
    let set = settings.as_ref().map(|d| d.root());
    let compat = set.and_then(|s| s.child("compat")).and_then(|c| c.elements().find(|e| e.name() == "compatSetting" && e.attr("name") == Some("compatibilityMode"))).and_then(|e| e.num::<i32>("val"));
    let as_before = |what: &str| set.and_then(|s| s.child("compat")).and_then(|c| c.child(what)).is_some_and(|e| e.attr("val").is_none_or(super::dom::is_on));
    let mut doc = Doc {
        package,
        fonts: &fonts,
        theme: &theme,
        map: set.and_then(|s| s.child("clrSchemeMapping")).map(color_map).unwrap_or_default(),
        styles: Styles::new(styles.as_ref()),
        lists: Lists::new(numbering.as_ref()),
        default_tab: set.and_then(|s| s.child("defaultTabStop")).and_then(|e| twips(e, "val")).filter(|t| *t > 1.0).unwrap_or(36.0),
        modern: compat.unwrap_or(12) >= 15,
        add_spaces: as_before("doNotUseHTMLParagraphAutoSpacing"),
        split_breaks: as_before("splitPgBreakAndParaMark"),
        labels: HashMap::new(),
        footnotes: HashMap::new(),
        endnotes: HashMap::new(),
        styles_made: Mutex::default(),
        asked,
        comments: HashMap::new(),
        authors: Vec::new(),
        controls: HashMap::new(),
        refs: refs.clone(),
    };
    if asked.comments || asked.margin_comments {
        for c in part("comments").iter().flat_map(|d| d.root().elements()) {
            let get = |n: &str| c.attr_text(n).unwrap_or_default().into_owned();
            doc.comments.insert(get("id"), Arc::new(Comment { author: get("author"), date: get("date"), text: extras::words(c) }));
        }
    }
    if asked.fields || asked.tracked {
        doc.survey(body, 0);
    }
    let even_odd = set.and_then(|s| s.child("evenAndOddHeaders")).is_some_and(|e| e.attr("val").is_none_or(super::dom::is_on));
    doc.count(body);

    let main_part = Part { rels: &rels, id: 0, page: None, note: None };
    // Sections end in the paragraphs that hold their properties.
    let blocks = body.content();
    let blocks = flatten(&blocks);
    let mut ends: Vec<(usize, El)> = Vec::new();
    for (i, e) in blocks.iter().enumerate() {
        match e.name() {
            "p" => ends.extend(e.at(&["pPr", "sectPr"]).map(|s| (i, s))),
            "sectPr" => ends.push((i, *e)),
            _ => {}
        }
    }
    let props: Vec<Option<El>> = if ends.is_empty() { vec![None] } else { ends.iter().map(|e| Some(e.1)).collect() };
    let mut sections: Vec<Section> = props.iter().map(|p| section(*p, asked)).collect();

    // Headers and footers first: high ones push the text away.
    let parts = HeaderParts::load(&doc, &rels, &props);
    for (i, s) in sections.iter_mut().enumerate() {
        s.title = parts.title[i];
        s.room = parts.heights(&doc, i, s).map(|(top, bottom)| (s.margin[0].max(top), s.margin[2].max(bottom)));
        if !even_odd {
            s.room[1] = s.room[2];
        }
    }

    let width_of = |s: &Section| s.cols[0].1;
    let note_flows = doc.notes(&notes, &rels, width_of(&sections[0]));

    // Paragraphs and tables are measured on all cores, then put on pages in
    // order.
    let mut s = 0;
    let jobs: Vec<(El, f32)> = blocks
        .iter()
        .enumerate()
        .map(|(i, e)| {
            let w = width_of(&sections[s.min(sections.len() - 1)]);
            if ends.get(s).is_some_and(|x| x.0 == i) {
                s += 1;
            }
            (*e, w)
        })
        .collect();
    let base = doc.base();
    let chunks: Vec<&[(El, f32)]> = jobs.chunks(16).collect();
    let made = par_map(&chunks, |c| c.iter().map(|(e, w)| doc.block(*e, *w, &main_part, &base)).collect::<Vec<_>>());
    let mut all: Vec<Block> = Vec::new();
    let mut s = 0;
    for (i, b) in made.into_iter().flatten().enumerate() {
        all.extend(b);
        if ends.get(s).is_some_and(|x| x.0 == i) {
            all.push(Block::SectionEnd(s));
            s += 1;
        }
    }
    attach_frames(&mut all);
    // Endnotes follow the text.
    let first_end = doc.footnotes.len();
    if note_flows.len() > first_end {
        let last = all.iter().rposition(|b| !matches!(b, Block::SectionEnd(_))).map_or(0, |i| i + 1);
        let rows = note_flows[first_end..].iter().map(|f| plain_row(f, width_of(sections.last().unwrap()))).collect();
        let t = Table { x: 0.0, align: None, width: width_of(sections.last().unwrap()), rows, headers: 0, float: None };
        all.insert(last, Block::Table(Box::new(t)));
    }
    drop_last_empty(&mut all);

    let mut raw = flow::paginate(&all, &sections, Rules { notes: &note_flows, ..doc.rules() });
    raw.retain(|p| !p.blank || !asked.no_blank);
    drop(all);
    let total = raw.len();
    let mut per_section = vec![0usize; sections.len()];
    for p in &raw {
        per_section[p.section] += 1;
    }
    let formats: Vec<&str> = props.iter().map(|p| p.and_then(|p| p.child("pgNumType")).and_then(|e| e.attr("fmt")).unwrap_or("decimal")).collect();
    let dressing = par_map(&raw, |p| {
        let text = number(p.number, formats[p.section]);
        let n = PageNumbers { page: &text, pages: total, section_pages: per_section[p.section] };
        let s = &sections[p.section];
        let kind = s.kind(p.first, even_odd && p.number % 2 == 0);
        let mut d = page_borders(props[p.section], s, s.room[kind]);
        d.extend(parts.draw(&doc, p.section, s, kind, n));
        d
    });
    let labels = raw.iter().map(|p| number(p.number, formats[p.section])).collect();
    let refers = asked.indexes && refs.is_empty() && dom.root().mentions("PAGEREF");
    let back = dom.root().child("background").and_then(|b| b.attr("color")).and_then(drawing::hex).filter(|_| set.and_then(|s| s.child("displayBackgroundShape")).is_some());
    let pages = raw
        .into_iter()
        .zip(dressing)
        .map(|(p, dress)| {
            let size = sections[p.section].size;
            let mut items: Vec<Draw> = Vec::new();
            if let Some(c) = back {
                items.push(Draw::Rect { r: Rect::new(0.0, 0.0, size.0, size.1), color: c, alpha: 1.0 });
            }
            items.extend(dress);
            items.extend(p.behind.into_iter().map(|d| d.1));
            items.extend(p.parts);
            items.extend(p.front.into_iter().map(|d| d.1));
            Page { size, items, ..Default::default() }
        })
        .collect();
    drop(parts);
    drop(doc);
    Ok(LaidOut { pages, labels, fonts, refers })
}

/// What pieces of a paragraph say.
fn text_of(p: &[Piece]) -> String {
    let mut s = String::new();
    for p in p {
        match p {
            Piece::Text(_, t) => s.push_str(t),
            Piece::Tab(_) | Piece::Break(_) => s.push(' '),
            _ => {}
        }
    }
    s.trim_matches(['\u{2002}', ' ']).to_string()
}

fn plain_row(f: &Flow, w: f32) -> Row {
    let parts = f.parts.iter().map(|p| flow::Part { top: p.top, bottom: p.bottom, draws: p.draws.clone() }).collect();
    let cell = Cell { x: 0.0, w, pad: [0.0; 4], shade: None, fill: None, valign: 0.0, flow: Flow { parts, h: f.h, floats: Vec::new() }, full: None };
    Row { h: f.h, cells: vec![cell], cant_split: false, keep_next: false, top: Vec::new(), bottom: Vec::new(), sides: Vec::new() }
}

pub fn color_map(e: El) -> HashMap<String, String> {
    // Names of Word's mapping are the long ones.
    let long = |v: &str| match v {
        "dark1" => "dk1".to_string(),
        "light1" => "lt1".to_string(),
        "dark2" => "dk2".to_string(),
        "light2" => "lt2".to_string(),
        "hyperlink" => "hlink".to_string(),
        "followedHyperlink" => "folHlink".to_string(),
        v => v.to_string(),
    };
    ["bg1", "tx1", "bg2", "tx2", "accent1", "accent2", "accent3", "accent4", "accent5", "accent6", "hlink", "folHlink", "hyperlink", "followedHyperlink"]
        .into_iter()
        .filter_map(|n| Some((n.to_string(), long(e.attr(n).or_else(|| if n.len() == 3 { None } else { e.attr(n) })?))))
        .collect()
}

fn read_font_table(package: &Package, rels: &Rels, t: &Dom, fonts: &Fonts) {
    let from = rels.of_kind("fontTable").map(|p| package.rels(p)).unwrap_or_default();
    for f in t.root().elements().filter(|e| e.name() == "font") {
        let Some(name) = f.attr_text("name") else { continue };
        let kind = match f.val("family") {
            Some("roman") => Some(Family::Serif),
            Some("swiss") => Some(Family::Sans),
            Some("modern") => Some(Family::Mono),
            _ => None,
        };
        fonts.hint(&name, Hint { alt: f.child("altName").and_then(|a| a.attr_text("val")).map(|a| a.into_owned()), kind });
        for (e, bold, italic) in [("embedRegular", false, false), ("embedBold", true, false), ("embedItalic", false, true), ("embedBoldItalic", true, true)] {
            let Some(e) = f.child(e) else { continue };
            let Some(mut d) = from.part(e.rel("id")).and_then(|p| package.part(p)) else { continue };
            // The first 32 bytes are mixed with the key in the font's entry.
            let key: Vec<u8> = e.attr("fontKey").unwrap_or("").chars().filter_map(|c| c.to_digit(16)).map(|d| d as u8).collect();
            if key.len() == 32 && d.len() > 32 {
                let key: Vec<u8> = key.chunks(2).map(|h| h[0] << 4 | h[1]).rev().collect();
                for i in 0..32 {
                    d[i] ^= key[i % 16];
                }
            }
            fonts.embed(&name, bold, italic, d);
        }
    }
}

/// The block elements, with content controls and the like taken out of the way.
pub(super) fn flatten<'a>(els: &[El<'a>]) -> Vec<El<'a>> {
    let mut out = Vec::with_capacity(els.len());
    for e in els {
        match e.name() {
            "sdt" => {
                if let Some(c) = e.child("sdtContent") {
                    out.extend(flatten(&c.content()));
                }
            }
            "customXml" | "ins" | "moveTo" | "smartTag" => out.extend(flatten(&e.content())),
            "p" | "tbl" | "sectPr" => out.push(*e),
            _ => {}
        }
    }
    out
}

/// Page size, margins and columns of a section.
fn section(e: Option<El>, asked: &Asked) -> Section {
    let get = |el: Option<El>, n: &str, d: f32| el.and_then(|x| twips(x, n)).unwrap_or(d);
    let (size, mar, cols) = (e.and_then(|e| e.child("pgSz")), e.and_then(|e| e.child("pgMar")), e.and_then(|e| e.child("cols")));
    let (w, h) = (get(size, "w", 612.0).clamp(20.0, 15000.0), get(size, "h", 792.0).clamp(20.0, 15000.0));
    let (w, h) = asked.paper((w, h));
    let gutter = get(mar, "gutter", 0.0);
    let margin = [get(mar, "top", 72.0).abs(), get(mar, "right", 72.0), get(mar, "bottom", 72.0).abs(), get(mar, "left", 72.0) + gutter];
    // Small paper has at least some room for the text.
    let k = (w * 0.9 / (margin[1] + margin[3]).max(1.0)).min(h * 0.9 / (margin[0] + margin[2]).max(1.0)).min(1.0);
    let margin = if asked.sheet.is_some() && k < 1.0 { margin.map(|m| m * k) } else { margin };
    let text = (w - margin[1] - margin[3]).max(20.0);
    let n = cols.and_then(|c| c.num::<usize>("num")).unwrap_or(1).clamp(1, 45);
    let mut list: Vec<(f32, f32)> = Vec::new();
    if let Some(c) = cols.filter(|c| c.flag("equalWidth") == Some(false)) {
        let mut x = 0.0;
        for k in c.elements().filter(|k| k.name() == "col") {
            let w = get(Some(k), "w", 72.0).max(5.0);
            list.push((x, w));
            x += w + get(Some(k), "space", 0.0);
        }
    }
    if list.is_empty() {
        let space = get(cols, "space", 36.0);
        let w = ((text - space * (n - 1) as f32) / n as f32).max(5.0);
        list = (0..n).map(|i| (i as f32 * (w + space), w)).collect();
    }
    Section {
        size: (w, h),
        margin,
        cols: list,
        col_line: cols.and_then(|c| c.flag("sep")).unwrap_or(false),
        start: match e.and_then(|e| e.val("type")) {
            Some("continuous") => SectionStart::Continuous,
            Some("evenPage") => SectionStart::Even,
            Some("oddPage") => SectionStart::Odd,
            Some("nextColumn") => SectionStart::Column,
            _ => SectionStart::Page,
        },
        first_number: e.and_then(|e| e.child("pgNumType")).and_then(|p| p.num("start")),
        room: [(margin[0], margin[2]); 3],
        title: false,
        valign: match e.and_then(|e| e.val("vAlign")) {
            Some("center") => 0.5,
            Some("bottom") => 1.0,
            _ => 0.0,
        },
    }
}

fn page_borders(e: Option<El>, s: &Section, (mt, mb): (f32, f32)) -> Vec<Draw> {
    let mut out = Vec::new();
    let Some(b) = e.and_then(|e| e.child("pgBorders")) else { return out };
    let from_page = b.attr("offsetFrom") == Some("page");
    let get = |n: &str| b.child(n).and_then(border);
    let (w, h) = s.size;
    let [_, mr, _, ml] = s.margin;
    let at = |b: Option<Border>, m: f32| {
        let sp = b.map_or(0.0, |b| b.space);
        if from_page { sp } else { m - sp }
    };
    let (t, r, bt, l) = (get("top"), get("right"), get("bottom"), get("left"));
    let (x0, y0, x1, y1) = (at(l, ml), at(t, mt), w - at(r, mr), h - at(bt, mb));
    for (b, p) in [(t, [x0, y0, x1, y0]), (bt, [x0, y1, x1, y1]), (l, [x0, y0, x0, y1]), (r, [x1, y0, x1, y1])] {
        if let Some(b) = b {
            flow::draw_border(&mut out, &b, p[0], p[1], p[2], p[3]);
        }
    }
    out
}

// --- headers and footers ---------------------------------------------------

struct Story {
    dom: Dom,
    rels: Rels,
    id: usize,
    /// Has page numbers, so that it differs from page to page.
    counts: bool,
    made: Mutex<HashMap<(u32, u32), Arc<Laid>>>,
}

/// A header or footer laid out.
struct Laid {
    /// From the left margin and the top of the story.
    draws: Vec<Draw>,
    /// Objects placed on the page by themselves.
    on_page: Vec<Draw>,
    h: f32,
}

/// The header and footer parts, and those of every section: first page, even
/// pages, others.
struct HeaderParts {
    stories: Vec<Story>,
    headers: Vec<[Option<usize>; 3]>,
    footers: Vec<[Option<usize>; 3]>,
    /// Sections with a first page of their own; distances from the edges.
    title: Vec<bool>,
    dist: Vec<(f32, f32)>,
    fixed: Vec<(bool, bool)>,
}

impl HeaderParts {
    fn load(doc: &Doc, rels: &Rels, props: &[Option<El>]) -> HeaderParts {
        let mut h = HeaderParts { stories: Vec::new(), headers: Vec::new(), footers: Vec::new(), title: Vec::new(), dist: Vec::new(), fixed: Vec::new() };
        let mut known: HashMap<Arc<str>, usize> = HashMap::new();
        let (mut head, mut foot) = ([None; 3], [None; 3]);
        for p in props {
            for e in p.iter().flat_map(|p| p.elements()) {
                let set = match e.name() {
                    "headerReference" => &mut head,
                    "footerReference" => &mut foot,
                    _ => continue,
                };
                let kind = match e.attr("type") {
                    Some("first") => 0,
                    Some("even") => 1,
                    _ => 2,
                };
                let Some(part) = rels.part(e.rel("id")) else { continue };
                let i = match known.get(part) {
                    Some(i) => *i,
                    None => {
                        let Some(dom) = doc.package.xml(part) else { continue };
                        let mut text = String::new();
                        fields(dom.root(), &mut text);
                        let counts = text.to_ascii_uppercase().contains("PAGE");
                        h.stories.push(Story { dom, rels: doc.package.rels(part), id: 1000 + h.stories.len(), counts, made: Mutex::default() });
                        known.insert(part.clone(), h.stories.len() - 1);
                        h.stories.len() - 1
                    }
                };
                set[kind] = Some(i);
            }
            // What a section does not say, it has from the one before.
            h.headers.push(head);
            h.footers.push(foot);
            h.title.push(p.and_then(|p| p.child("titlePg")).is_some_and(|e| e.attr("val").is_none_or(super::dom::is_on)));
            let m = p.and_then(|p| p.child("pgMar"));
            let get = |n: &str, d: f32| m.and_then(|m| twips(m, n)).unwrap_or(d);
            h.dist.push((get("header", 36.0), get("footer", 36.0)));
            h.fixed.push((get("top", 72.0) < 0.0, get("bottom", 72.0) < 0.0));
        }
        h
    }

    /// How far down headers and how far up footers reach, on each kind of page.
    fn heights(&self, doc: &Doc, i: usize, s: &Section) -> [(f32, f32); 3] {
        let n = PageNumbers { page: "1", pages: 1, section_pages: 1 };
        let height = |story: Option<usize>| story.map_or(0.0, |k| self.stories[k].lay(doc, s, n).h);
        let ((dh, df), (fh, ff)) = (self.dist[i], self.fixed[i]);
        std::array::from_fn(|k| {
            let (h, f) = (height(self.headers[i][k]), height(self.footers[i][k]));
            (if h > 0.0 && !fh { dh + h } else { 0.0 }, if f > 0.0 && !ff { df + f } else { 0.0 })
        })
    }

    fn draw(&self, doc: &Doc, i: usize, s: &Section, kind: usize, n: PageNumbers) -> Vec<Draw> {
        let mut out = Vec::new();
        let x = s.margin[3];
        if let Some(h) = self.headers[i][kind].map(|h| &self.stories[h]) {
            let f = h.lay(doc, s, n);
            out.extend(f.on_page.iter().cloned());
            out.push(Draw::group(Matrix::translate(x, self.dist[i].0), f.draws.clone()));
        }
        if let Some(h) = self.footers[i][kind].map(|h| &self.stories[h]) {
            let f = h.lay(doc, s, n);
            out.extend(f.on_page.iter().cloned());
            out.push(Draw::group(Matrix::translate(x, s.size.1 - self.dist[i].1 - f.h), f.draws.clone()));
        }
        out
    }
}

impl Story {
    fn lay(&self, doc: &Doc, s: &Section, n: PageNumbers) -> Arc<Laid> {
        let width = s.size.0 - s.margin[1] - s.margin[3];
        let key = (width.to_bits(), s.margin[3].to_bits());
        if !self.counts {
            if let Some(m) = self.made.lock().unwrap().get(&key) {
                return m.clone();
            }
        }
        let part = Part { rels: &self.rels, id: self.id, page: Some(n), note: None };
        let f = doc.flow(&self.dom.root(), width, &part, &doc.base());
        let h = f.h;
        // Positions on the page, seen from here.
        let area = flow::Area { page: s.size, margin: s.margin, column: (s.margin[3], s.size.0 - s.margin[1]) };
        let (mut behind, mut front, mut on_page) = (Vec::new(), Vec::new(), Vec::new());
        for (a, top) in &f.floats {
            let (x, y) = area.place(a, *top);
            if !matches!(a.down.0, Rel::Paragraph | Rel::Column) {
                on_page.push(Draw::at(&a.draws, x, y));
            } else if a.behind {
                behind.push(Draw::at(&a.draws, x - s.margin[3], y));
            } else {
                front.push(Draw::at(&a.draws, x - s.margin[3], y));
            }
        }
        let mut draws = behind;
        draws.extend(f.parts.into_iter().flat_map(|p| p.draws));
        draws.append(&mut front);
        let made = Arc::new(Laid { draws, on_page, h });
        if !self.counts {
            self.made.lock().unwrap().insert(key, made.clone());
        }
        made
    }
}

/// Collects the codes of fields.
fn fields(e: El, out: &mut String) {
    for c in e.elements() {
        match c.name() {
            "instrText" => c.push_text(out),
            "fldSimple" => {
                out.push_str(c.attr("instr").unwrap_or(""));
                fields(c, out);
            }
            _ => fields(c, out),
        }
    }
}

/// An empty paragraph at the very end does not make a page of its own.
fn drop_last_empty(all: &mut Vec<Block>) {
    let last = all.iter().rposition(|b| !matches!(b, Block::SectionEnd(_)));
    if let Some(i) = last.filter(|i| *i > 0) {
        if let (Block::Para(p), Block::Table(_)) = (&all[i], &all[i - 1]) {
            if p.shaped.is_empty() && p.anchors.is_empty() {
                all.remove(i);
            }
        }
    }
}

/// Paragraphs in frames become objects of the paragraph after them.
fn attach_frames(all: &mut Vec<Block>) {
    let mut i = 0;
    while i + 1 < all.len() {
        let frame = match &all[i] {
            Block::Table(t) if t.rows.is_empty() => t.float.clone(),
            _ => None,
        };
        if let (Some(a), Block::Para(p)) = (frame, &mut all[i + 1]) {
            p.anchors.push(a);
            all.remove(i);
            continue;
        }
        i += 1;
    }
}

// --- text --------------------------------------------------------------------

/// What a paragraph's runs are collected into.
struct Runs {
    pieces: Vec<Piece>,
    anchors: Vec<Arc<Anchor>>,
    notes: Vec<(u32, usize)>,
    spots: Vec<(u32, Spot)>,
    marks: u32,
    /// Where the text of open HYPERLINK fields starts, and its address.
    links: Vec<(usize, usize, Arc<str>)>,
    /// Nested fields: their codes while those are read, `None` in results;
    /// and whether the result is replaced.
    fields: Vec<(Option<String>, bool)>,
    /// Form fields that are open: how deep, where they start, what they are.
    forms: Vec<(usize, usize, Control)>,
    /// Pieces before this one are not added to.
    apart: usize,
    /// Within a change: the colour of its author, and whether it is gone.
    change: Option<([u8; 3], bool)>,
    /// Ended paragraphs, where page breaks divide it.
    done: Vec<(Vec<Piece>, Vec<Arc<Anchor>>, Vec<(u32, usize)>, Break)>,
}

/// The address in the code of a HYPERLINK field.
pub(super) fn link_in(code: &str) -> Option<Arc<str>> {
    let rest = code.trim_start();
    let rest = rest.get(..9).filter(|w| w.eq_ignore_ascii_case("HYPERLINK")).map(|_| &rest[9..])?;
    let (mut url, mut place) = (String::new(), None);
    let mut it = rest.split('"');
    // Outside quotation marks, then within them, in turn.
    while let Some(out) = it.next() {
        let quoted = it.next();
        let switch = out.trim().rsplit(char::is_whitespace).next().unwrap_or("");
        match (quoted, switch) {
            (Some(q), "\\l") => place = Some(q),
            (Some(q), "") if url.is_empty() => url = q.replace("\\\\", "\\"),
            (None, _) if url.is_empty() && place.is_none() => url = out.split_whitespace().next().filter(|w| !w.starts_with('\\')).unwrap_or("").to_string(),
            _ => {}
        }
    }
    if let Some(p) = place {
        url = format!("{url}#{p}");
    }
    (!url.is_empty()).then(|| url.into())
}

impl Runs {
    /// Where a link or a field starts: its text does not join what is
    /// before it.
    fn start(&mut self) -> usize {
        self.apart = self.pieces.len();
        self.apart
    }

    /// Makes the pieces from `from` on a link.
    fn link(&mut self, from: usize, to: &Arc<str>) {
        self.restyle(from, &|s| s.link = Some(to.clone()));
    }

    /// Makes them a form field.
    fn field(&mut self, from: usize, f: &Arc<Control>) {
        self.restyle(from, &|s| s.field = Some(f.clone()));
    }

    fn restyle(&mut self, from: usize, set: &dyn Fn(&mut CharStyle)) {
        let mut last: Option<(Arc<CharStyle>, Arc<CharStyle>)> = None;
        for p in self.pieces.iter_mut().skip(from) {
            let Piece::Text(st, _) = p else { continue };
            let new = match &last {
                Some((old, new)) if Arc::ptr_eq(old, st) => new.clone(),
                _ => {
                    let mut s = (**st).clone();
                    set(&mut s);
                    Arc::new(s)
                }
            };
            last = Some((std::mem::replace(st, new.clone()), new));
        }
    }

    fn spot(&mut self, s: Spot) {
        self.spots.push((self.marks, s));
        self.pieces.push(Piece::Mark(self.marks));
        self.marks += 1;
    }

    fn hidden(&self) -> bool {
        self.fields.iter().any(|f| f.0.is_some() || f.1)
    }
}

impl<'a> Doc<'a> {
    fn base(&self) -> Base<'a> {
        let (para, run) = self.styles.defaults(self.theme, &self.lists);
        Base { para, run, back: None, cell: false }
    }

    pub(super) fn rules(&self) -> Rules<'static> {
        Rules { add_spaces: self.add_spaces, ..Rules::default() }
    }

    /// The DrawingML fill within an element.
    pub fn fill(&self, e: El, part: &Part<'_>) -> Option<super::draw::Fill> {
        drawing::fill_in(e, &self.colors(), part.rels).flatten()
    }

    fn colors(&self) -> Colors<'_> {
        Colors { theme: self.theme, map: if self.map.is_empty() { None } else { Some(&self.map) }, placeholder: None }
    }

    /// Finds who changed the document, and paragraphs that are form fields.
    fn survey(&mut self, e: El<'a>, depth: u32) {
        for k in e.content() {
            match k.name() {
                "ins" | "del" | "moveTo" | "moveFrom" => {
                    let a = k.attr("author").unwrap_or("");
                    if !self.authors.iter().any(|n| n == a) {
                        self.authors.push(a.to_string());
                    }
                }
                "sdt" if self.asked.fields && matches!(e.name(), "body" | "tc" | "tr" | "sdtContent" | "txbxContent") => {
                    // Down to its only paragraph.
                    let mut at = k.child("sdtContent");
                    while let Some(c) = at.filter(|c| c.name() != "p") {
                        let mut inner = c.content().into_iter().filter(|c| c.name() != "tcPr");
                        at = inner.next().filter(|_| inner.next().is_none()).filter(|c| matches!(c.name(), "p" | "tc"));
                    }
                    if let Some((p, f)) = at.zip(Control::of_content(k)) {
                        self.controls.insert(p.key(), Arc::new(f));
                    }
                }
                _ => {}
            }
            if depth < 200 {
                self.survey(k, depth + 1);
            }
        }
    }

    /// The colour of who made a change.
    fn author(&self, change: El) -> [u8; 3] {
        const COLORS: [[u8; 3]; 8] = [[0xC0, 0x1C, 0x28], [0x1A, 0x5F, 0xB4], [0x26, 0x7F, 0x4B], [0x81, 0x3D, 0x9C], [0xB3, 0x5C, 0], [0, 0x7A, 0x87], [0x98, 0x6A, 0x44], [0xB0, 0x2A, 0x7B]];
        let a = change.attr("author").unwrap_or("");
        COLORS[self.authors.iter().position(|n| n == a).unwrap_or(0) % COLORS.len()]
    }

    /// Numbers lists and notes, which go through the whole document.
    fn count(&mut self, body: El<'a>) {
        let mut c = Counters::default();
        let mut labels = std::mem::take(&mut self.labels);
        let (mut foot, mut end) = (Vec::new(), Vec::new());
        self.count_in(body, 0, &mut c, &mut labels, &mut foot, &mut end);
        self.labels = labels;
        self.footnotes = foot.iter().enumerate().map(|(i, s)| (s.to_string(), i)).collect();
        self.endnotes = end.iter().enumerate().map(|(i, s)| (s.to_string(), i)).collect();
    }

    fn count_in(&self, e: El<'a>, part: usize, c: &mut Counters, labels: &mut HashMap<(usize, u32), String>, foot: &mut Vec<&'a str>, end: &mut Vec<&'a str>) {
        for k in e.content() {
            match k.name() {
                "p" => {
                    let ppr = k.child("pPr");
                    let style = ppr.and_then(|p| p.val("pStyle"));
                    // Only those with a list of their own or of their style.
                    let own = ppr.and_then(|p| p.child("numPr"));
                    if own.is_some() || self.style_lists(style) {
                        let (mut p, mut r) = (ParaProps::default(), RunProps::default());
                        self.styles.apply_para(style, &mut p, &mut r, self.theme, &self.lists);
                        if let Some(x) = ppr {
                            p.apply(x, &self.lists);
                        }
                        let hidden = ppr.and_then(|p| p.at(&["rPr", "vanish"])).is_some() && k.child("r").is_none();
                        if let (Some((id, level)), false) = (p.num, hidden) {
                            if let Some(l) = c.next(&self.lists, id, level) {
                                labels.insert((part, k.key()), l);
                            }
                        }
                    }
                    self.count_in(k, part, c, labels, foot, end);
                }
                "footnoteReference" => foot.extend(k.attr("id").filter(|i| !foot.contains(i))),
                "endnoteReference" => end.extend(k.attr("id").filter(|i| !end.contains(i))),
                "pPr" | "rPr" | "t" | "del" | "moveFrom" => {}
                _ => self.count_in(k, part, c, labels, foot, end),
            }
        }
    }

    fn style_lists(&self, style: Option<&str>) -> bool {
        style.is_some_and(|s| self.styles.chain(s).iter().any(|e| e.child("pPr").is_some_and(|p| p.child("numPr").is_some())))
    }

    /// Footnotes, then endnotes, laid out in the order of their numbers.
    fn notes(&self, parts: &[Option<Dom>; 2], rels: &Rels, width: f32) -> Vec<Flow> {
        let mut out = Vec::new();
        for (k, (dom, ids)) in parts.iter().zip([&self.footnotes, &self.endnotes]).enumerate() {
            let kind = if k == 0 { "footnotes" } else { "endnotes" };
            let rels = rels.of_kind(kind).map(|p| self.package.rels(p)).unwrap_or_default();
            let mut flows: Vec<Flow> = (0..ids.len()).map(|_| Flow::default()).collect();
            if let Some(d) = dom {
                for n in d.root().elements() {
                    let Some(i) = n.attr("id").and_then(|id| ids.get(id)) else { continue };
                    let label = number(*i as i32 + 1, if k == 0 { "decimal" } else { "lowerRoman" });
                    let part = Part { rels: &rels, id: 1 + k, page: None, note: Some(&label) };
                    flows[*i] = self.flow(&n, width, &part, &self.base());
                }
            }
            out.extend(flows);
        }
        out
    }

    /// Lays out the paragraphs and tables in an element.
    fn flow(&self, e: &El<'a>, width: f32, part: &Part<'_>, base: &Base<'a>) -> Flow {
        let mut blocks: Vec<Block> = flatten(&e.content()).into_iter().flat_map(|b| self.block(b, width, part, base)).collect();
        attach_frames(&mut blocks);
        // In headers and footers text goes over objects.
        flow::fill(&blocks, width, Rules { over: part.page.is_some(), ..self.rules() })
    }

    pub(super) fn block(&self, e: El<'a>, width: f32, part: &Part<'_>, base: &Base<'a>) -> Vec<Block> {
        match e.name() {
            "p" => self.para(e, width, part, base),
            "tbl" => self.table(e, width, part, base).into_iter().map(|t| Block::Table(Box::new(t))).collect(),
            _ => Vec::new(),
        }
    }

    /// The finished style of a run, the same object for the same formatting.
    fn char_style(&self, r: &RunProps<'a>, back: Option<[u8; 3]>) -> Arc<CharStyle> {
        let cs = r.rtl;
        let (bold, italic, size) = if cs { (r.bold_cs, r.italic_cs, r.size_cs) } else { (r.bold, r.italic, r.size) };
        // Automatic text is white on a dark ground.
        let ground = r.shade.or(back);
        let dark = ground.is_some_and(|c| 0.299 * c[0] as f32 + 0.587 * c[1] as f32 + 0.114 * c[2] as f32 <= 60.0);
        let color = r.color.unwrap_or(if dark && r.highlight.is_none() { [255; 3] } else { [0; 3] });
        let pack = |c: Option<[u8; 3]>| c.map_or(u32::MAX, |c| (c[0] as u32) << 16 | (c[1] as u32) << 8 | c[2] as u32);
        let flags = bold as u32 | (italic as u32) << 1 | (r.strike as u32) << 2 | (r.double_strike as u32) << 3 | (r.caps as u32) << 4 | (r.small_caps as u32) << 5 | (r.vert as u32) << 6 | (cs as u32) << 8;
        let key: StyleKey = (
            format!("{}|{}|{}|{}", r.ascii, r.hansi, r.east, r.cs),
            [
                flags,
                size.to_bits(),
                pack(Some(color)),
                r.underline.map_or(99, |u| u as u32),
                pack(r.underline_color),
                pack(r.highlight.or(r.shade)),
                r.position.to_bits(),
                r.spacing.to_bits(),
                r.stretch.to_bits(),
                r.changed as u32,
                0,
                0,
                0,
                0,
            ],
        );
        if let Some(s) = self.styles_made.lock().unwrap().get(&key) {
            return s.clone();
        }
        let name = if cs { r.cs } else { r.ascii };
        let face = self.fonts.face(name, bold, italic);
        let other = |f: &str| if f.is_empty() { face.clone() } else { self.fonts.face(f, bold, italic) };
        let symbol = matches!(name.to_lowercase().as_str(), "symbol" | "wingdings" | "wingdings 2" | "wingdings 3" | "webdings" | "mt extra").then(|| Arc::from(name));
        let (scale, rise) = match r.vert {
            VertAlign::None => (1.0, 0.0),
            VertAlign::Super => (0.65, size * 0.33),
            VertAlign::Sub => (0.65, -size * 0.14),
        };
        let st = Arc::new(CharStyle {
            east: other(r.east),
            complex: other(r.cs),
            serif: crate::render::fontsub::classify(name, 0, None, 0.0).family == Family::Serif,
            face,
            symbol,
            size: (size * scale).clamp(0.5, 1638.0),
            alpha: 1.0,
            color,
            underline: r.underline,
            underline_color: r.underline_color,
            strike: if r.double_strike { 2 } else { r.strike as u8 },
            caps: if r.caps {
                Caps::All
            } else if r.small_caps {
                Caps::Small
            } else {
                Caps::None
            },
            back: r.highlight.or(r.shade),
            rise: rise + r.position,
            spacing: r.spacing,
            stretch: r.stretch,
            link: None,
            field: None,
            changed: r.changed,
        });
        self.styles_made.lock().unwrap().entry(key).or_insert(st).clone()
    }

    fn para(&self, e: El<'a>, width: f32, part: &Part<'_>, base: &Base<'a>) -> Vec<Block> {
        crate::util::stop::check();
        let ppr = e.child("pPr");
        // One that was deleted as a whole leaves no empty line.
        let gone = |n: &str| ppr.and_then(|p| p.at(&["rPr", n])).is_some();
        if !self.asked.tracked && (gone("del") || gone("moveFrom")) && e.content().iter().all(|k| matches!(k.name(), "pPr" | "del" | "moveFrom" | "bookmarkStart" | "bookmarkEnd" | "proofErr") || k.name().contains("Range")) {
            return Vec::new();
        }
        let (mut p, mut run) = (base.para.clone(), base.run);
        self.styles.apply_para(ppr.and_then(|p| p.val("pStyle")), &mut p, &mut run, self.theme, &self.lists);
        if let Some(x) = ppr {
            p.apply(x, &self.lists);
        }
        let mut end = run;
        if let Some(r) = ppr.and_then(|p| p.child("rPr")) {
            if let Some(s) = r.val("rStyle") {
                self.styles.apply_char(s, &mut end, self.theme);
            }
            end.apply(r, self.theme);
        }
        let back = p.shade.or(base.back);
        let mut runs = Runs { pieces: Vec::new(), anchors: Vec::new(), notes: Vec::new(), spots: Vec::new(), marks: 0, links: Vec::new(), fields: Vec::new(), forms: Vec::new(), change: None, apart: 0, done: Vec::new() };
        let mut shift = 0.0;
        if p.outline > 0 {
            runs.spot(Spot::Heading(p.outline, "".into()));
        }
        if let Some((label, (id, level))) = self.labels.get(&(part.id, e.key())).zip(p.num) {
            shift = self.label(label, id, level, &end, back, &mut runs, &p);
        }
        let from = runs.pieces.len();
        self.inlines(e, part, &run, back, width, &mut runs);
        if let Some(f) = self.controls.get(&e.key()).filter(|_| part.id == 0 && runs.done.is_empty()) {
            runs.field(from, f);
        }

        if p.outline > 0 {
            let all = runs.done.iter().flat_map(|d| &d.0).chain(&runs.pieces);
            let mut title = String::new();
            for p in all {
                match p {
                    Piece::Text(_, t) => title.push_str(t),
                    Piece::Tab(_) | Piece::Break(_) => title.push(' '),
                    _ => {}
                }
            }
            let title = title.split_whitespace().collect::<Vec<_>>().join(" ");
            if title.is_empty() {
                runs.spots.remove(0);
            } else {
                runs.spots[0].1 = Spot::Heading(p.outline, title.into());
            }
        }
        let end_style = self.char_style(&end, back);
        let ls = LineStyle { align: p.align, left: p.left, right: p.right, first: p.first + shift, line: p.line, tabs: p.tabs.clone(), tab: self.default_tab, rtl: p.rtl, nowrap: false, gap_above: true };
        let Runs { pieces, anchors, notes, spots, mut done, .. } = runs;
        // Nothing after a page break but the paragraph's end: that mostly
        // stays before the break.
        let split = self.split_breaks && !base.cell;
        let ends_here = !done.is_empty() && !(split && done.last().is_some_and(|d| matches!(d.3, Break::Page))) && pieces.iter().all(|p| matches!(p, Piece::Mark(_)));
        let last_break = if ends_here { done.last().map(|d| d.3) } else { None };
        if ends_here {
            let l = done.last_mut().unwrap();
            l.0.extend(pieces);
            l.1.extend(anchors);
            l.2.extend(notes);
        } else {
            done.push((pieces, anchors, notes, Break::Page));
        }
        let n = done.len();
        let frame = ppr.and_then(|p| p.child("framePr"));
        let style: Arc<str> = p.style.into();
        let blocks: Vec<Block> = done
            .into_iter()
            .enumerate()
            .map(|(i, (pieces, anchors, notes, then))| {
                let shaped = Shaped::new(self.fonts, &pieces, &end_style, p.rtl);
                let shaped = if p.break_words { shaped } else { shaped.keep_words() };
                let mut ls = ls.clone();
                if i > 0 {
                    ls.first = 0.0;
                }
                // A page break alone takes no room where the paragraph's end
                // is on the new page.
                let alone = split && i + 1 < n && then == Break::Page && anchors.is_empty() && notes.is_empty() && pieces.iter().all(|p| matches!(p, Piece::Mark(_)));
                let lines = if alone { Vec::new() } else { shaped.lines(&ls, &mut |_, _| (0.0, width, 0.0)) };
                Block::Para(Box::new(Para {
                    style: style.clone(),
                    ls,
                    before: p.before,
                    after: p.after,
                    auto: p.auto,
                    contextual: p.contextual,
                    keep_next: p.keep_next,
                    keep_lines: p.keep_lines,
                    page_break_before: p.page_break_before && i == 0,
                    widow: p.widow,
                    borders: p.borders,
                    shade: p.shade,
                    shaped,
                    lines,
                    width,
                    anchors,
                    notes,
                    spots: spots.clone(),
                    then: if i + 1 < n { Some(then) } else { last_break },
                    continued: i > 0,
                }))
            })
            .collect();
        match frame {
            Some(f) if f.attr("dropCap").is_none_or(|d| d == "none") && f.attr("w").is_none() && f.attr("x").is_none() && f.attr("y").is_none() && f.attr("xAlign").is_none() && f.attr("yAlign").is_none() => blocks,
            Some(f) => vec![self.frame(f, blocks, width)],
            None => blocks,
        }
    }

    /// Paragraphs placed freely on the page (frames and drop capitals), as a
    /// table without rows that only holds the floating object.
    fn frame(&self, f: El, blocks: Vec<Block>, width: f32) -> Block {
        let natural = blocks.iter().map(|b| if let Block::Para(p) = b { p.shaped.widths().1 + p.ls.left + p.ls.right + p.ls.first.max(0.0) } else { 0.0 }).fold(0.0, f32::max);
        let w = twips(f, "w").unwrap_or(natural + 0.5).min(width.max(20.0));
        let flow = flow::fill(&blocks, w, self.rules());
        let h = twips(f, "h").unwrap_or(0.0).max(flow.h);
        let rel = |n: &str, d: Rel| match f.attr(n) {
            Some("page") => Rel::Page,
            Some("margin") => Rel::Margin,
            Some("text") => if n == "vAnchor" { Rel::Paragraph } else { Rel::Column },
            _ => d,
        };
        let align = |n: &str| {
            f.attr(n).and_then(|a| match a {
                "left" | "top" | "inside" => Some(Place::Align(0.0)),
                "center" => Some(Place::Align(0.5)),
                "right" | "bottom" | "outside" => Some(Place::Align(1.0)),
                _ => None,
            })
        };
        let drop = f.attr("dropCap");
        let (hs, vs) = (twips(f, "hSpace").unwrap_or(0.0), twips(f, "vSpace").unwrap_or(0.0));
        let x = align("xAlign").unwrap_or(Place::Offset(if drop == Some("margin") { -w } else { twips(f, "x").unwrap_or(0.0) }));
        let y = align("yAlign").unwrap_or(Place::Offset(twips(f, "y").unwrap_or(0.0)));
        let a = Anchor {
            mark: u32::MAX,
            w,
            h,
            draws: Arc::new(flow.into_draws(w, h)),
            across: (rel("hAnchor", if drop.is_some() { Rel::Column } else { Rel::Page }), x),
            down: (rel("vAnchor", if drop.is_some() { Rel::Paragraph } else { Rel::Page }), y),
            wrap: if f.attr("wrap") == Some("notBeside") { Wrap::TopBottom } else { Wrap::Square },
            dist: [vs, hs, vs, hs],
            behind: false,
            z: 0,
        };
        Block::Table(Box::new(Table { x: 0.0, align: None, width: w, rows: Vec::new(), headers: 0, float: Some(Arc::new(a)) }))
    }

    /// The number or bullet of a list paragraph; what the first line moves by.
    #[allow(clippy::too_many_arguments)]
    fn label(&self, label: &str, id: i32, level: usize, end: &RunProps<'a>, back: Option<[u8; 3]>, runs: &mut Runs, p: &ParaProps) -> f32 {
        let Some(l) = self.lists.level(id, level) else { return 0.0 };
        let mut r = *end;
        (r.underline, r.highlight) = (None, None);
        if let Some(e) = l.el.child("rPr") {
            r.apply(e, self.theme);
        }
        if r.hidden {
            return 0.0;
        }
        let st = self.char_style(&r, back);
        let mut shift = 0.0;
        if !label.is_empty() {
            let piece = Piece::Text(st.clone(), label.to_string());
            if let Some(k) = match l.el.val("lvlJc") {
                Some("right" | "end") => Some(1.0),
                Some("center") => Some(0.5),
                _ => None,
            } {
                shift = -Shaped::new(self.fonts, std::slice::from_ref(&piece), &st, false).widths().1 * k;
            }
            runs.pieces.push(piece);
        }
        match l.el.val("suff") {
            Some("nothing") => {}
            Some("space") => runs.pieces.push(Piece::Text(st, " ".into())),
            _ if label.is_empty() && p.first >= 0.0 => {}
            _ => runs.pieces.push(Piece::Tab(st)),
        }
        shift
    }

    /// Reads the runs in an element.
    fn inlines(&self, e: El<'a>, part: &Part<'_>, para: &RunProps<'a>, back: Option<[u8; 3]>, width: f32, out: &mut Runs) {
        for k in e.content() {
            match k.name() {
                "r" => self.run(k, part, para, back, width, out),
                "hyperlink" => {
                    let (from, pages) = (out.start(), out.done.len());
                    self.inlines(k, part, para, back, width, out);
                    let place = k.attr_text("anchor").filter(|a| !a.is_empty());
                    let url = part.rels.address(k.rel("id"));
                    let to = match (url, place) {
                        (Some(u), Some(p)) => format!("{u}#{p}").into(),
                        (Some(u), None) => u.clone(),
                        (None, Some(p)) => format!("#{p}").into(),
                        _ => continue,
                    };
                    out.link(if out.done.len() == pages { from } else { 0 }, &to);
                }
                "bookmarkStart" => {
                    if let Some(n) = k.attr_text("name").filter(|n| *n != "_GoBack") {
                        out.spot(Spot::Name((&*n).into()));
                    }
                }
                "ins" | "moveTo" | "del" | "moveFrom" if self.asked.tracked => {
                    let was = out.change;
                    out.change = Some((self.author(k), matches!(k.name(), "del" | "moveFrom")));
                    self.inlines(k, part, para, back, width, out);
                    out.change = was;
                }
                "ins" | "moveTo" | "smartTag" | "customXml" | "bdo" | "dir" => self.inlines(k, part, para, back, width, out),
                "sdt" => {
                    if let Some(c) = k.child("sdtContent") {
                        let (from, pages) = (out.start(), out.done.len());
                        self.inlines(c, part, para, back, width, out);
                        if let Some(f) = Some(k).filter(|_| self.asked.fields && part.id == 0 && pages == out.done.len()).and_then(Control::of_content) {
                            out.field(from, &Arc::new(f));
                        }
                    }
                }
                "fldSimple" => match self.field(k.attr("instr").unwrap_or(""), part) {
                    Some(t) => {
                        let mut r = *para;
                        if let Some(x) = k.child("r").and_then(|r| r.child("rPr")) {
                            self.direct(x, &mut r);
                        }
                        out.pieces.push(Piece::Text(self.char_style(&r, back), t));
                    }
                    None => self.inlines(k, part, para, back, width, out),
                },
                "oMath" | "oMathPara" => {
                    let m = super::math::read(k);
                    let st = |italic: bool, scale: f32| {
                        let mut r = RunProps { ascii: "Cambria Math", hansi: "Cambria Math", italic, ..*para };
                        r.size *= scale;
                        self.char_style(&r, back)
                    };
                    out.pieces.push(super::math::object(self.fonts, &m, &st, false));
                }
                _ => {}
            }
        }
    }

    fn direct(&self, rpr: El<'a>, r: &mut RunProps<'a>) {
        if let Some(s) = rpr.val("rStyle") {
            self.styles.apply_char(s, r, self.theme);
        }
        r.apply(rpr, self.theme);
    }

    /// What a field shows, for those that depend on the page.
    fn field(&self, code: &str, part: &Part<'_>) -> Option<String> {
        let mut w = code.split_whitespace();
        let name = w.next()?.to_ascii_uppercase();
        if name == "PAGEREF" {
            return self.refs.get(w.next()?).cloned();
        }
        let p = part.page?;
        let format = code.split("\\*").nth(1).and_then(|f| f.split_whitespace().next()).unwrap_or("");
        let styled = |n: usize| match format {
            "roman" => number(n as i32, "lowerRoman"),
            "ROMAN" | "Roman" => number(n as i32, "upperRoman"),
            "alphabetic" => number(n as i32, "lowerLetter"),
            "ALPHABETIC" => number(n as i32, "upperLetter"),
            _ => n.to_string(),
        };
        match name.as_str() {
            "PAGE" => Some(match p.page.parse() {
                Ok(n) => styled(n),
                Err(_) => p.page.to_string(),
            }),
            "NUMPAGES" => Some(styled(p.pages)),
            "SECTIONPAGES" => Some(styled(p.section_pages)),
            _ => None,
        }
    }

    fn run(&self, e: El<'a>, part: &Part<'_>, para: &RunProps<'a>, back: Option<[u8; 3]>, width: f32, out: &mut Runs) {
        let mut r = *para;
        if let Some(x) = e.child("rPr") {
            self.direct(x, &mut r);
            r.changed = self.asked.tracked && x.child("rPrChange").is_some();
        }
        if let Some((color, gone)) = out.change {
            (r.color, r.changed) = (Some(color), true);
            if gone { r.strike = true } else { (r.underline, r.underline_color) = (Some(super::text::Underline::Single), None) }
        }
        let mut st: Option<Arc<CharStyle>> = None;
        let mut style = || st.get_or_insert_with(|| self.char_style(&r, back)).clone();
        let hidden = r.hidden;
        let add = |out: &mut Runs, st: Arc<CharStyle>, t: &str| {
            if t.is_empty() {
                return;
            }
            let joins = out.pieces.len() > out.apart;
            if let Some(Piece::Text(s, text)) = out.pieces.last_mut().filter(|_| joins) {
                if Arc::ptr_eq(s, &st) {
                    text.push_str(t);
                    return;
                }
            }
            out.pieces.push(Piece::Text(st, t.to_string()));
        };
        for k in e.content() {
            match k.name() {
                "fldChar" => match k.attr("fldCharType") {
                    Some("begin") => {
                        out.fields.push((Some(String::new()), false));
                        if let Some(f) = k.child("ffData").and_then(Control::of_old) {
                            let from = out.start();
                            out.forms.push((out.fields.len(), from, f));
                        }
                    }
                    Some("separate") => {
                        let code = out.fields.last_mut().and_then(|f| f.0.take());
                        if let Some(l) = code.as_deref().and_then(link_in) {
                            let from = out.start();
                            out.links.push((out.fields.len(), from, l));
                        }
                        if let Some(t) = code.and_then(|c| self.field(&c, part)) {
                            if !out.hidden() && !hidden {
                                add(out, style(), &t);
                            }
                            out.fields.last_mut().unwrap().1 = true;
                        }
                    }
                    Some("end") => {
                        if let Some((_, from, f)) = out.forms.pop_if(|f| f.0 == out.fields.len()) {
                            let shown = match f.kind {
                                FieldKind::Check => f.mark().to_string(),
                                FieldKind::Choice { .. } if out.pieces.len() == from => f.value.clone(),
                                _ => String::new(),
                            };
                            if !shown.is_empty() && !hidden && !out.fields[..out.fields.len() - 1].iter().any(|f| f.0.is_some() || f.1) {
                                out.pieces.push(Piece::Text(style(), shown));
                            }
                            if self.asked.fields && part.id == 0 {
                                let value = if f.kind == (FieldKind::Text { lines: false }) { text_of(&out.pieces[from.min(out.pieces.len())..]) } else { f.value.clone() };
                                out.field(from, &Arc::new(Control { value, ..f }));
                            }
                        }
                        if let Some((_, from, to)) = out.links.pop_if(|l| l.0 == out.fields.len()) {
                            out.link(from, &to);
                        }
                        // A field without a result shows what it comes to.
                        if let Some((Some(code), _)) = out.fields.pop() {
                            if let (Some(t), false, false) = (self.field(&code, part), out.hidden(), hidden) {
                                add(out, style(), &t);
                            }
                        }
                    }
                    _ => {}
                },
                "instrText" => {
                    if let Some((Some(c), _)) = out.fields.last_mut() {
                        k.push_text(c);
                    }
                }
                _ if hidden || out.hidden() => {}
                "t" | "delText" => {
                    let mut t = String::new();
                    k.push_text(&mut t);
                    if t.contains(['\n', '\r', '\t']) {
                        t = t.replace(['\n', '\r', '\t'], " ");
                    }
                    let t = if k.attr("space") == Some("preserve") { &t[..] } else { t.trim_matches(' ') };
                    add(out, style(), t);
                }
                "tab" | "ptab" => out.pieces.push(Piece::Tab(style())),
                "noBreakHyphen" => add(out, style(), "\u{2011}"),
                "softHyphen" => add(out, style(), "\u{AD}"),
                "cr" => out.pieces.push(Piece::Break(style())),
                "br" => match k.attr("type") {
                    Some(t @ ("page" | "column")) => {
                        let b = if t == "page" { Break::Page } else { Break::Column };
                        out.apart = 0;
                        let done = (std::mem::take(&mut out.pieces), std::mem::take(&mut out.anchors), std::mem::take(&mut out.notes), b);
                        out.done.push(done);
                    }
                    _ => out.pieces.push(Piece::Break(style())),
                },
                "sym" => {
                    let f = k.attr_text("font").unwrap_or_default().into_owned();
                    if let Some(c) = k.attr("char").and_then(|c| u32::from_str_radix(c, 16).ok()).and_then(char::from_u32) {
                        let mut s = (*style()).clone();
                        s.face = self.fonts.face(&f, r.bold, r.italic);
                        s.symbol = Some(f.as_str().into());
                        out.pieces.push(Piece::Text(Arc::new(s), c.to_string()));
                    }
                }
                "footnoteReference" | "endnoteReference" => {
                    let foot = k.name() == "footnoteReference";
                    let set = if foot { &self.footnotes } else { &self.endnotes };
                    let Some(n) = k.attr("id").and_then(|i| set.get(i)) else { continue };
                    if k.flag("customMarkFollows") != Some(true) {
                        add(out, style(), &number(*n as i32 + 1, if foot { "decimal" } else { "lowerRoman" }));
                    }
                    if foot {
                        out.notes.push((out.marks, *n));
                        out.pieces.push(Piece::Mark(out.marks));
                        out.marks += 1;
                    }
                }
                "commentReference" => {
                    if let Some(c) = k.attr("id").and_then(|i| self.comments.get(i)) {
                        out.pieces.push(Piece::Object { w: 0.0, h: 0.0, depth: 0.0, draws: Arc::new(vec![Draw::Note { x: 0.0, y: 0.0, note: c.clone() }]) });
                    }
                }
                "madeNote" => out.pieces.push(Piece::Object { w: 0.0, h: 0.0, depth: 0.0, draws: Arc::new(vec![extras::note_of(k)]) }),
                "footnoteRef" | "endnoteRef" => add(out, style(), part.note.unwrap_or("")),
                "drawing" => {
                    for o in k.elements() {
                        self.drawing(o, part, back, out);
                    }
                }
                "pict" | "object" => self.vml(k, part, width, out),
                "ruby" => {
                    if let Some(b) = k.child("rubyBase") {
                        self.inlines(b, part, para, back, width, out);
                    }
                }
                _ => {}
            }
        }
    }

    // --- drawings --------------------------------------------------------

    /// `wp:inline` or `wp:anchor`.
    fn drawing(&self, o: El<'a>, part: &Part<'_>, back: Option<[u8; 3]>, out: &mut Runs) {
        let Some(ext) = o.child("extent") else { return };
        let (w, h) = (emu(ext, "cx"), emu(ext, "cy"));
        let data = o.at(&["graphic", "graphicData"]);
        let mut draws = Vec::new();
        for c in data.into_iter().flat_map(|d| d.content()) {
            self.graphic(c, part, (w, h), back, &mut draws);
        }
        if o.name() == "inline" {
            // Shadows and the like around it take room in the line, too.
            let [l, t, r, b] = ["l", "t", "r", "b"].map(|n| o.child("effectExtent").map_or(0.0, |e| emu(e, n)).clamp(0.0, 1000.0));
            let up = Draw::group(Matrix::translate(l, -h - b), draws);
            out.pieces.push(Piece::Object { w: l + w + r, h: t + h + b, depth: 0.0, draws: Arc::new(vec![up]) });
            return;
        }
        if o.child("docPr").and_then(|d| d.flag("hidden")) == Some(true) {
            return;
        }
        let place = |n: &str, def: Rel| {
            let Some(p) = o.child(n) else { return (def, Place::Offset(0.0)) };
            let rel = match p.attr("relativeFrom").unwrap_or("") {
                "page" => Rel::Page,
                "margin" => Rel::Margin,
                "leftMargin" | "topMargin" | "insideMargin" => Rel::Before,
                "rightMargin" | "bottomMargin" | "outsideMargin" => Rel::After,
                "column" | "character" => Rel::Column,
                _ => Rel::Paragraph,
            };
            let at = if let Some(a) = p.child("align") {
                Place::Align(match a.text().trim() {
                    "center" => 0.5,
                    "right" | "bottom" | "outside" => 1.0,
                    _ => 0.0,
                })
            } else if let Some(v) = p.child("pctPosHOffset").or_else(|| p.child("pctPosVOffset")) {
                Place::Part(v.text().trim().parse::<f32>().unwrap_or(0.0) / 100_000.0)
            } else {
                Place::Offset(p.child("posOffset").and_then(|v| v.text().trim().parse::<f64>().ok()).unwrap_or(0.0) as f32 * EMU)
            };
            (rel, at)
        };
        let (mut across, mut down) = (place("positionH", Rel::Column), place("positionV", Rel::Paragraph));
        if o.flag("simplePos") == Some(true) {
            if let Some(p) = o.child("simplePos") {
                across = (Rel::Page, Place::Offset(emu(p, "x")));
                down = (Rel::Page, Place::Offset(emu(p, "y")));
            }
        }
        let wrap = o.elements().find_map(|e| match e.name() {
            "wrapNone" => Some(Wrap::None),
            "wrapSquare" | "wrapTight" | "wrapThrough" => Some(Wrap::Square),
            "wrapTopAndBottom" => Some(Wrap::TopBottom),
            _ => None,
        });
        let a = Anchor {
            mark: out.marks,
            w,
            h,
            draws: Arc::new(draws),
            across,
            down,
            wrap: wrap.unwrap_or(Wrap::None),
            dist: ["distT", "distR", "distB", "distL"].map(|n| emu(o, n)),
            behind: o.flag("behindDoc") == Some(true),
            z: o.num("relativeHeight").unwrap_or(0),
        };
        out.anchors.push(Arc::new(a));
        out.pieces.push(Piece::Mark(out.marks));
        out.marks += 1;
    }

    /// The content of a drawing, in a box of size `(w, h)`.
    fn graphic(&self, g: El<'a>, part: &Part<'_>, (w, h): (f32, f32), back: Option<[u8; 3]>, out: &mut Vec<Draw>) {
        let c = self.colors();
        match g.name() {
            "pic" => {
                let Some(sp) = g.child("spPr") else { return };
                let mut x = sp.child("xfrm").map(Xfrm::parse).unwrap_or_default();
                // The frame's size rules, turned pictures keep their own.
                if x.rot == 0.0 || x.w <= 0.0 || x.h <= 0.0 {
                    (x.w, x.h) = (w, h);
                }
                (x.x, x.y) = ((w - x.w) / 2.0, (h - x.h) / 2.0);
                self.picture(g, sp, &x, part.rels, &c, out);
            }
            "wsp" => {
                let Some(sp) = g.child("spPr") else { return };
                let mut x = sp.child("xfrm").map(Xfrm::parse).unwrap_or_default();
                if x.rot == 0.0 || x.w <= 0.0 && x.h <= 0.0 {
                    (x.w, x.h) = (w, h);
                }
                (x.x, x.y) = ((w - x.w) / 2.0, (h - x.h) / 2.0);
                self.shape(g, sp, &x, part, back, out);
            }
            "wgp" | "wpc" => {
                let x = g.child("grpSpPr").and_then(|p| p.child("xfrm")).map(Xfrm::parse);
                let x = match x {
                    Some(x) if g.name() == "wgp" => Xfrm { x: 0.0, y: 0.0, w, h, ..x },
                    _ => Xfrm { w, h, ..Xfrm::default() },
                };
                let mut items = Vec::new();
                self.group(g, part, back, &mut items);
                out.push(Draw::group(x.group_matrix(), items));
            }
            "chart" => {
                if let Some(p) = part.rels.part(g.rel("id")) {
                    if let Some(d) = self.package.xml(p) {
                        out.extend(super::chart::draw(&d, (w, h), &c, self.fonts, &self.package.rels(p)));
                    }
                }
            }
            "relIds" => {
                // Smart art: drawn from the copy kept as shapes.
                let data = part.rels.part(g.rel("dm"));
                let id = data.and_then(|p| self.package.xml(p)).and_then(|d| d.root().find("dataModelExt").and_then(|e| e.attr("relId").map(|s| s.to_string())));
                let drawing = id.and_then(|i| part.rels.part(Some(&i)).cloned()).or_else(|| part.rels.of_kind("diagramDrawing").cloned());
                if let Some(p) = drawing {
                    if let Some(d) = self.package.xml(&p) {
                        out.extend(super::slides::diagram(&d, &c, self.fonts, &self.package.rels(&p)));
                    }
                }
            }
            "lockedCanvas" => self.group(g, part, back, out),
            _ => {}
        }
    }

    fn group(&self, g: El<'a>, part: &Part<'_>, back: Option<[u8; 3]>, out: &mut Vec<Draw>) {
        let c = self.colors();
        for k in g.content() {
            let sp = k.child("spPr");
            let x = sp.and_then(|s| s.child("xfrm")).map(Xfrm::parse);
            match (k.name(), sp, x) {
                ("wsp" | "sp" | "cxnSp", Some(sp), Some(x)) => self.shape(k, sp, &x, part, back, out),
                ("pic", Some(sp), Some(x)) => self.picture(k, sp, &x, part.rels, &c, out),
                ("grpSp" | "wgp", ..) => {
                    let x = k.child("grpSpPr").and_then(|p| p.child("xfrm")).map(Xfrm::parse).unwrap_or_default();
                    let mut items = Vec::new();
                    self.group(k, part, back, &mut items);
                    out.push(Draw::group(x.group_matrix(), items));
                }
                ("graphicFrame", ..) => {
                    if let (Some(x), Some(d)) = (k.child("xfrm").map(Xfrm::parse), k.at(&["graphic", "graphicData"])) {
                        let mut items = Vec::new();
                        for c in d.content() {
                            self.graphic(c, part, (x.w, x.h), back, &mut items);
                        }
                        out.push(Draw::group(Matrix::translate(x.x, x.y), items));
                    }
                }
                _ => {}
            }
        }
    }

    fn picture(&self, g: El, sp: El, x: &Xfrm, rels: &Rels, c: &Colors, out: &mut Vec<Draw>) {
        picture(g, sp, x, rels, c, out);
    }

    fn shape(&self, g: El<'a>, sp: El<'a>, x: &Xfrm, part: &Part<'_>, back: Option<[u8; 3]>, out: &mut Vec<Draw>) {
        if let Some(f) = g.child("formField") {
            return out.push(Control::draw(f, x));
        }
        let c = self.colors();
        let style = ShapeStyle::parse(g.child("style"), &c, part.rels);
        let (fill, pen) = drawing::paint(sp, &style, &c, part.rels);
        let geo = Geometry::parse(sp, x.w, x.h).unwrap_or_else(|| Geometry::Preset("rect".into(), Vec::new()));
        out.extend(drawing::shadow(sp, &c, &geo, x, fill.as_ref(), pen.as_ref()));
        let (draws, text) = geo.draws(x.w, x.h, fill.as_ref(), pen.as_ref());
        let text = x.text_area(text);
        out.push(Draw::group(x.matrix(), draws));
        let Some(content) = g.at(&["txbx", "txbxContent"]) else { return };
        let body = g.child("bodyPr");
        let inset = |n: &str, d: f32| body.and_then(|b| b.num::<f32>(n)).map_or(d, |v| v * EMU);
        let (l, t, r, b) = (inset("lIns", 7.2), inset("tIns", 3.6), inset("rIns", 7.2), inset("bIns", 3.6));
        let (bw, bh) = ((text[2] - text[0] - l - r).max(1.0), (text[3] - text[1] - t - b).max(1.0));
        let turned = match body.and_then(|b| b.attr("vert")) {
            Some("vert" | "eaVert") => 90.0,
            Some("vert270") => 270.0,
            _ => 0.0,
        };
        let (w, h) = if turned == 0.0 { (bw, bh) } else { (bh, bw) };
        let mut base = self.base();
        base.back = match &fill {
            Some(Fill::Solid(c, a)) if *a > 0.5 => Some(*c),
            _ => back,
        };
        if let Some((rgb, _)) = style.text {
            base.run.color = Some(rgb);
        }
        let f = self.flow(&content, w, part, &base);
        let room = h - f.h;
        let off = match body.and_then(|b| b.attr("anchor")) {
            Some("ctr") => room / 2.0,
            Some("b") => room,
            _ => 0.0,
        };
        let items = f.into_draws(w, h);
        let mut m = Matrix::translate(0.0, off);
        if turned != 0.0 {
            m = m.concat(&Matrix::translate(-w / 2.0, -h / 2.0)).concat(&Matrix::rotate(turned)).concat(&Matrix::translate(bw / 2.0, bh / 2.0));
        }
        out.push(Draw::group(m.concat(&Matrix::translate(text[0] + l, text[1] + t)).concat(&x.text_matrix()), items));
    }

    // --- VML ---------------------------------------------------------------

    /// Shapes of the older drawing language, and embedded objects' pictures.
    fn vml(&self, e: El<'a>, part: &Part<'_>, width: f32, out: &mut Runs) {
        for s in e.content() {
            if !matches!(s.name(), "shape" | "rect" | "roundrect" | "oval" | "line" | "group" | "polyline" | "arc") {
                continue;
            }
            let css = vml_style(s);
            let get = |n: &str| css.get(n).map(|v| v.as_str());
            let len = |n: &str| get(n).and_then(vml_len);
            if get("visibility") == Some("hidden") {
                continue;
            }
            let rule = s.flag("hr") == Some(true);
            let (w, h) = (len("width").filter(|w| *w > 0.0).unwrap_or(if rule { width } else { 0.0 }), len("height").unwrap_or(if rule { 1.5 } else { 0.0 }));
            let mut draws = Vec::new();
            self.vml_shape(s, part, (w, h), &mut draws);
            if get("position") != Some("absolute") {
                let up = Draw::group(Matrix::translate(0.0, -h), draws);
                // Formulas say how deep they go below the line.
                out.pieces.push(Piece::Object { w, h, depth: 0.0, draws: Arc::new(vec![up]) });
                continue;
            }
            let rel = |n: &str, def: Rel| match get(n) {
                Some("page") => Rel::Page,
                Some("margin") => Rel::Margin,
                Some("text" | "char" | "line") => def,
                _ => def,
            };
            let align = |n: &str, off: f32| match get(n) {
                Some("left" | "top" | "inside") => Place::Align(0.0),
                Some("center") => Place::Align(0.5),
                Some("right" | "bottom" | "outside") => Place::Align(1.0),
                _ => Place::Offset(off),
            };
            let wrap = s.elements().find(|e| e.name() == "wrap").and_then(|w| w.attr("type"));
            let z = get("z-index").and_then(|z| z.parse::<i64>().ok()).unwrap_or(0);
            let (x, y) = (len("margin-left").or(len("left")).unwrap_or(0.0), len("margin-top").or(len("top")).unwrap_or(0.0));
            let a = Anchor {
                mark: out.marks,
                w,
                h,
                draws: Arc::new(draws),
                across: (rel("mso-position-horizontal-relative", Rel::Column), align("mso-position-horizontal", x)),
                down: (rel("mso-position-vertical-relative", Rel::Paragraph), align("mso-position-vertical", y)),
                wrap: match wrap {
                    Some("square" | "tight" | "through") => Wrap::Square,
                    Some("topAndBottom") => Wrap::TopBottom,
                    _ => Wrap::None,
                },
                dist: [0.0, 9.0, 0.0, 9.0],
                behind: z < 0,
                z,
            };
            out.anchors.push(Arc::new(a));
            out.pieces.push(Piece::Mark(out.marks));
            out.marks += 1;
        }
    }

    fn vml_shape(&self, s: El<'a>, part: &Part<'_>, (w, h): (f32, f32), out: &mut Vec<Draw>) {
        let css = vml_style(s);
        if let Some(i) = s.child("imagedata") {
            if let Some(p) = part.rels.part(i.rel("id").or_else(|| i.rel("pict"))) {
                let cut = |n: &str| {
                    i.attr(n).map_or(0.0, |v| match v.strip_suffix('f') {
                        Some(f) => f.parse::<f32>().unwrap_or(0.0) / 65536.0,
                        None => v.parse().unwrap_or(0.0),
                    })
                };
                let crop = [cut("cropleft"), cut("croptop"), cut("cropright"), cut("cropbottom")];
                out.push(Draw::Picture { part: p.clone(), crop, alpha: 1.0, m: Matrix::scale(w, h), clip: None });
            }
        }
        if s.name() == "group" {
            let pair = |n: &str, d: (f32, f32)| s.attr(n).and_then(|v| v.split_once(',')).map_or(d, |(a, b)| (a.trim().parse().unwrap_or(d.0), b.trim().parse().unwrap_or(d.1)));
            let (ox, oy) = pair("coordorigin", (0.0, 0.0));
            let (cw, ch) = pair("coordsize", (1000.0, 1000.0));
            let (kx, ky) = (w / cw.max(1.0), h / ch.max(1.0));
            for c in s.content() {
                let css = vml_style(c);
                let n = |n: &str| css.get(n).and_then(|v| v.trim_end_matches(char::is_alphabetic).parse::<f32>().ok()).unwrap_or(0.0);
                let (x, y) = ((n("left") - ox) * kx, (n("top") - oy) * ky);
                let mut items = Vec::new();
                self.vml_shape(c, part, (n("width") * kx, n("height") * ky), &mut items);
                out.push(Draw::group(Matrix::translate(x, y), items));
            }
            return;
        }
        let picture = s.child("imagedata").is_some();
        let off = |n: &str| matches!(s.attr(n), Some("f" | "false"));
        let on = |n: &str| matches!(s.attr(n), Some("t" | "true"));
        let color = |v: Option<&str>, d: [u8; 3]| v.and_then(|v| v.split_whitespace().next()).and_then(|v| drawing::hex(v).or_else(|| drawing::named(v))).unwrap_or(d);
        let fill = (!off("filled") && !picture && s.name() != "line").then(|| Fill::Solid(color(s.attr("fillcolor"), [255; 3]), 1.0));
        let stroked = !off("stroked") && (!picture || on("stroked")) && (s.name() != "shape" || s.attr("type").is_some() || s.attr("path").is_some());
        // Text boxes drawn as plain shapes refer to a type without a line.
        let text_box = s.attr("type").is_some_and(|t| t.contains("t202"));
        let pen = (stroked && !(s.name() == "shape" && !text_box && s.attr("strokecolor").is_none() && s.attr("strokeweight").is_none()))
            .then(|| Pen::new(color(s.attr("strokecolor"), [0; 3]), s.attr("strokeweight").and_then(vml_len).unwrap_or(0.75)));
        let turn = css.get("rotation").and_then(|r| r.parse::<f32>().ok()).unwrap_or(0.0);
        let x = Xfrm { w, h, rot: turn, ..Xfrm::default() };
        if s.name() == "line" {
            let at = |n: &str| s.attr(n).and_then(|v| v.split_once(',')).map(|(a, b)| (vml_len(a).unwrap_or(0.0), vml_len(b).unwrap_or(0.0))).unwrap_or_default();
            let (a, b) = (at("from"), at("to"));
            let mut p = crate::raster::path::Path::new();
            p.move_to(a.0, a.1);
            p.line_to(b.0, b.1);
            out.push(Draw::Path { path: Arc::new(p), even_odd: false, fill: None, pen, m: Matrix::IDENTITY });
            return;
        }
        let name = match s.name() {
            "roundrect" => "roundRect",
            "oval" => "ellipse",
            _ => "rect",
        };
        let adj = s.attr("arcsize").map(|a| if let Some(f) = a.strip_suffix('f') { f.parse::<f64>().unwrap_or(0.0) / 65536.0 } else { a.parse().unwrap_or(0.2) } * 100_000.0);
        if !picture {
            out.push(Draw::group(x.matrix(), Geometry::Preset(name.into(), adj.into_iter().collect()).draws(w, h, fill.as_ref(), pen.as_ref()).0));
        }
        if let Some(t) = s.child("textbox") {
            let inset: Vec<f32> = t.attr("inset").unwrap_or("").split(',').map(|v| vml_len(v).unwrap_or(f32::NAN)).collect();
            let side = |i: usize, d: f32| inset.get(i).copied().filter(|v| v.is_finite()).unwrap_or(d);
            let (l, tp, r, b) = (side(0, 7.2), side(1, 3.6), side(2, 7.2), side(3, 3.6));
            if let Some(c) = t.child("txbxContent") {
                let iw = (w - l - r).max(1.0);
                let f = self.flow(&c, iw, part, &self.base());
                let room = h - tp - b - f.h;
                let off = match css.get("v-text-anchor").map(|v| v.as_str()) {
                    Some("middle") => room / 2.0,
                    Some("bottom") => room,
                    _ => 0.0,
                };
                out.push(Draw::group(Matrix::translate(l, tp + off), f.into_draws(iw, h)));
            }
        }
        if let Some(t) = s.child("textpath").and_then(|t| t.attr_text("string")) {
            // Text art, as used for watermarks: stretched over the shape.
            let st = Arc::new(CharStyle { color: color(s.attr("fillcolor"), [192; 3]), ..CharStyle::plain(self.fonts, "Arial", 100.0) });
            let sh = Shaped::new(self.fonts, &[Piece::Text(st.clone(), t.into_owned())], &st, false);
            let (tw, th) = (sh.widths().1.max(1.0), st.face.ascent * 100.0);
            let mut items = Vec::new();
            for l in sh.lines(&LineStyle { nowrap: true, ..LineStyle::default() }, &mut |_, _| (0.0, 1e6, 0.0)) {
                super::draw::draw_line(&mut items, l, 0.0, 0.0);
            }
            out.push(Draw::group(Matrix::scale(w / tw, h / th).concat(&x.matrix()), items));
        }
    }

    // --- tables ----------------------------------------------------------

    fn table(&self, e: El<'a>, width: f32, part: &Part<'_>, base: &Base<'a>) -> Option<Table> {
        super::table::build(self, e, width, part, base)
    }
}

/// A picture element with its own outline, crop and frame.
pub fn picture(g: El, sp: El, x: &Xfrm, rels: &Rels, c: &Colors, out: &mut Vec<Draw>) {
    let Some((part, crop, alpha)) = g.child("blipFill").and_then(|b| drawing::blip(b, rels)) else { return };
    let style = ShapeStyle::parse(g.child("style"), c, rels);
    let (fill, pen) = drawing::paint(sp, &style, c, rels);
    let geo = Geometry::parse(sp, x.w, x.h).unwrap_or_else(|| Geometry::Preset("rect".into(), Vec::new()));
    let plain = matches!(&geo, Geometry::Preset(n, _) if n == "rect");
    out.extend(drawing::shadow(sp, c, &geo, x, Some(&Fill::Solid([0; 3], 1.0)), pen.as_ref()));
    let mut items = Vec::new();
    if fill.is_some() {
        items.extend(geo.draws(x.w, x.h, fill.as_ref(), None).0);
    }
    if plain {
        items.push(Draw::Picture { part, crop, alpha, m: Matrix::scale(x.w, x.h), clip: None });
    } else {
        items.extend(geo.draws(x.w, x.h, Some(&Fill::Picture { part, crop, alpha, tile: None }), None).0);
    }
    if pen.is_some() {
        items.extend(geo.draws(x.w, x.h, None, pen.as_ref()).0);
    }
    out.push(Draw::group(x.matrix(), items));
}

fn vml_style(e: El) -> HashMap<String, String> {
    e.attr_text("style").unwrap_or_default().split(';').filter_map(|d| d.split_once(':')).map(|(k, v)| (k.trim().to_lowercase(), v.trim().to_string())).collect()
}

/// A VML length: plain numbers are pixels.
fn vml_len(v: &str) -> Option<f32> {
    let v = v.trim();
    match v.parse::<f32>() {
        Ok(n) => Some(n * 0.75),
        Err(_) => measure(v),
    }
}

/// Widths in a table: twips, or fiftieths of a percent of `of`.
pub(super) fn table_width(e: Option<El>, of: f32) -> Option<f32> {
    let e = e?;
    let v = e.attr("w")?;
    match e.attr("type") {
        Some("pct") => Some(if let Some(p) = v.strip_suffix('%') { p.parse::<f32>().ok()? / 100.0 } else { v.parse::<f32>().ok()? / 5000.0 } * of),
        Some("auto" | "nil") => None,
        _ => v.parse::<f32>().ok().map(|v| v * TWIP).or_else(|| measure(v)),
    }
    .filter(|w| *w > 0.0)
}
