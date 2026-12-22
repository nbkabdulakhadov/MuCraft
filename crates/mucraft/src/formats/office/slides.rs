//! Presentations (PresentationML, ECMA-376 part 1, chapter 19): slides with
//! what they have from their layout and master.

use super::body::{self, BodyFormat, Context, Defaults};
use super::docx::picture;
use super::dom::{Dom, El};
use super::draw::{Draw, Fill, OfficeDocument, Page, Pen, Resources};
use super::drawing::{self, color_in, emu, Colors, Geometry, Rgba, ShapeStyle, Theme, Xfrm, EMU};
use super::fonts::Fonts;
use super::package::{Package, Rels};
use super::text::{Align, Spot};
use crate::codec::par_map;
use crate::error::{Error, Result};
use crate::formats::{Comment, Flow, Motion};
use crate::geom::{Matrix, Rect};
use std::collections::HashMap;
use std::sync::Arc;

/// A slide, layout or master part.
struct Sheet {
    dom: Dom,
    rels: Rels,
}

impl Sheet {
    fn load(p: &Package, part: &str) -> Option<Sheet> {
        Some(Sheet { dom: p.xml(part)?, rels: p.rels(part) })
    }

    fn tree(&self) -> Option<El<'_>> {
        self.dom.root().at(&["cSld", "spTree"])
    }
}

struct Master {
    sheet: Sheet,
    theme: Theme,
    map: HashMap<String, String>,
}

/// Everything slides are drawn with.
struct Deck<'a> {
    package: &'a Package,
    fonts: &'a Fonts,
    default_text: Option<El<'a>>,
    table_styles: Option<&'a Dom>,
}

/// The sheets of one slide.
struct Slide<'a> {
    deck: &'a Deck<'a>,
    number: usize,
    colors: Colors<'a>,
    layout: Option<&'a Sheet>,
    master: Option<&'a Sheet>,
    /// The slide itself, for its place on the page with its notes.
    image: Option<(&'a Arc<Vec<Draw>>, (f32, f32))>,
}

pub fn open(package: Package, main: &str, kind: &'static str, asked: &Flow) -> Result<OfficeDocument> {
    let dom = package.xml(main).ok_or_else(|| Error::Syntax("no presentation part".into()))?;
    let rels = package.rels(main);
    let root = dom.root();
    let size_in = |e: El| e.child("sldSz").map(|s| (emu(s, "cx"), emu(s, "cy"))).map(|s| (s.0.clamp(10.0, 20_000.0), s.1.clamp(10.0, 20_000.0)));
    let size = size_in(root).unwrap_or((720.0, 540.0));
    let fonts = Fonts::new();
    fonts.kinds(package.xml("fonts.xml"));
    let table_styles = rels.of_kind("tableStyles").and_then(|p| package.xml(p));
    let parts: Vec<Arc<str>> = root.child("sldIdLst").into_iter().flat_map(|l| l.elements()).filter_map(|s| rels.part(s.rel("id")).cloned()).collect();
    // Sheets that several slides have in common are read once.
    let slides: Vec<Option<Sheet>> = par_map(&parts, |p| Sheet::load(&package, p));
    let mut layouts: HashMap<Arc<str>, Option<Sheet>> = HashMap::new();
    let mut masters: HashMap<Arc<str>, Option<Master>> = HashMap::new();
    let master_of = |m: &Arc<str>| {
        let sheet = Sheet::load(&package, m)?;
        let theme = Theme::parse(sheet.rels.of_kind("theme").and_then(|t| package.part(t)));
        let map = sheet.dom.root().child("clrMap").map(super::docx::color_map).unwrap_or_default();
        Some(Master { sheet, theme, map })
    };
    for s in slides.iter().flatten() {
        let Some(l) = s.rels.of_kind("slideLayout") else { continue };
        let layout = layouts.entry(l.clone()).or_insert_with(|| Sheet::load(&package, l));
        let Some(m) = layout.as_ref().and_then(|l| l.rels.of_kind("slideMaster")) else { continue };
        masters.entry(m.clone()).or_insert_with(|| master_of(m));
    }
    let no_theme = Theme::parse(None);
    let deck = Deck { package: &package, fonts: &fonts, default_text: root.child("defaultTextStyle"), table_styles: table_styles.as_ref() };
    let shown: Vec<(usize, &Sheet)> = slides.iter().enumerate().filter_map(|(i, s)| Some((i + 1, s.as_ref()?))).filter(|s| asked.hidden_slides || s.1.dom.root().flag("show") != Some(false)).collect();
    // Pages for notes: their size, their master and what they are without
    // notes of their own.
    let notes_size = root.child("notesSz").map(|s| (emu(s, "cx"), emu(s, "cy"))).filter(|s| s.0 >= 10.0 && s.1 >= 10.0).unwrap_or((540.0, 720.0));
    let notes_master = rels.of_kind("notesMaster").filter(|_| asked.notes).and_then(&master_of);
    let bare = Sheet { dom: Dom::parse(notes_page(notes_size, size, "").into_bytes()), rels: Rels::default() };
    let mut people: HashMap<String, String> = HashMap::new();
    for d in ["commentAuthors", "authors"].iter().filter(|_| asked.comments).filter_map(|k| package.xml(rels.of_kind(k)?)) {
        people.extend(d.root().elements().filter_map(|a| Some((a.attr("id")?.to_string(), a.attr_text("name")?.into_owned()))));
    }
    let made = par_map(&shown, |(number, s)| {
        let layout = s.rels.of_kind("slideLayout").and_then(|l| layouts.get(l)).and_then(|l| l.as_ref());
        let master = layout.and_then(|l| l.rels.of_kind("slideMaster")).and_then(|m| masters.get(m)).and_then(|m| m.as_ref());
        // A slide or its layout may map the colours anew.
        let other = [Some(*s), layout].into_iter().flatten().find_map(|s| s.dom.root().at(&["clrMapOvr", "overrideClrMapping"])).map(super::docx::color_map);
        let colors = Colors { theme: master.map_or(&no_theme, |m| &m.theme), map: other.as_ref().or(master.map(|m| &m.map)), placeholder: None };
        let slide = Slide { deck: &deck, number: *number, colors, layout, master: master.map(|m| &m.sheet), image: None };
        // Other formats have pages of several sizes.
        let size = size_in(s.dom.root()).unwrap_or(size);
        // Links lead to slides by the names of their parts.
        let mut spots = vec![Draw::Spot { y: 0.0, spot: Spot::Name(parts[*number - 1].clone()) }];
        spots.extend(slide.title(s).map(|t| Draw::Spot { y: 0.0, spot: Spot::Heading(1, t) }));
        let drawn = Arc::new(slide.draw(s, size));
        let notes = asked.notes.then(|| {
            let own = s.rels.of_kind("notesSlide").and_then(|p| Sheet::load(&package, p));
            let colors = Colors { theme: notes_master.as_ref().map_or(colors.theme, |m| &m.theme), map: notes_master.as_ref().map(|m| &m.map).or(colors.map), placeholder: None };
            let page = Slide { deck: &deck, number: *number, colors, layout: notes_master.as_ref().map(|m| &m.sheet), master: None, image: Some((&drawn, size)) };
            let mut items = if asked.only_notes { spots.clone() } else { Vec::new() };
            items.extend(page.draw(own.as_ref().unwrap_or(&bare), notes_size));
            Page { size: notes_size, items, ..Default::default() }
        });
        if asked.only_notes && notes.is_some() {
            return (None, notes);
        }
        spots.push(Draw::at(&drawn, 0.0, 0.0));
        if asked.comments {
            spots.extend(notes_on(s, &package, &people));
        }
        // On other paper as large as there is room for it.
        let paper = asked.paper(size);
        if paper != size {
            let k = (paper.0 / size.0).min(paper.1 / size.1);
            let m = Matrix::new(k, 0.0, 0.0, k, (paper.0 - size.0 * k) / 2.0, (paper.1 - size.1 * k) / 2.0);
            spots = vec![Draw::Group { m, clip: Some(Rect::new(0.0, 0.0, size.0, size.1)), items: Arc::new(spots) }];
        }
        (Some(Page { size: paper, items: spots, motion: motion(s.dom.root()).filter(|_| asked.motion), ..Default::default() }), notes)
    });
    let (own, notes): (Vec<_>, Vec<_>) = made.into_iter().unzip();
    let pages: Vec<Page> = own.into_iter().chain(notes).flatten().collect();
    drop(shown);
    drop(deck);
    drop((layouts, masters, notes_master, bare, slides, dom, table_styles));
    if pages.is_empty() {
        return Err(Error::Syntax("presentation without slides".into()));
    }
    Ok(OfficeDocument::new(kind, pages, Resources::new(package, fonts), asked))
}

/// The comments on a slide.
fn notes_on(s: &Sheet, package: &Package, people: &HashMap<String, String>) -> Vec<Draw> {
    let Some(d) = s.rels.of_kind("comments").and_then(|p| package.xml(p)) else { return Vec::new() };
    let mut out = Vec::new();
    for c in d.root().elements().filter(|c| c.name() == "cm") {
        let says = |e: El| Comment {
            author: e.attr("authorId").and_then(|i| people.get(i)).cloned().unwrap_or_default(),
            date: e.attr("dt").or(e.attr("created")).unwrap_or("").into(),
            text: e.child("txBody").map(super::extras::words).or_else(|| e.child("text").map(|t| t.text())).unwrap_or_default(),
        };
        // Those of today say where on the slide only at times; they stand
        // below each other then.
        let at = c.child("pos").map_or((8.0, 8.0 + 24.0 * out.len() as f32), |p| {
            let k = if c.attr("created").is_some() { drawing::EMU } else { 0.125 };
            (p.num::<f32>("x").unwrap_or(0.0) * k, p.num::<f32>("y").unwrap_or(0.0) * k)
        });
        let answers = c.child("replyLst").into_iter().flat_map(|l| l.elements());
        out.extend(std::iter::once(c).chain(answers).map(|e| Draw::Note { x: at.0, y: at.1, note: Arc::new(says(e)) }));
    }
    out
}

/// A page of notes: the slide in the upper half, and paragraphs of text (as
/// they are in a shape) below.
pub fn notes_page((w, h): (f32, f32), slide: (f32, f32), text: &str) -> String {
    let k = (w * 0.8 / slide.0).min(h * 0.42 / slide.1);
    let (iw, ih) = (slide.0 * k, slide.1 * k);
    let place = |x: f32, y: f32, w: f32, h: f32| {
        let [x, y, w, h] = [x, y, w, h].map(super::word::emu);
        format!("<spPr><xfrm><off x=\"{x}\" y=\"{y}\"/><ext cx=\"{w}\" cy=\"{h}\"/></xfrm></spPr>")
    };
    let mut s = format!("<notes><cSld><spTree><sp><nvSpPr><nvPr><ph type=\"sldImg\"/></nvPr></nvSpPr>{}</sp>", place((w - iw) / 2.0, h * 0.07, iw, ih));
    if !text.is_empty() {
        s += &format!("<sp><nvSpPr><nvPr/></nvSpPr>{}<txBody><bodyPr wrap=\"square\"/>{text}</txBody></sp>", place(w * 0.1, h * 0.53, w * 0.8, h * 0.4));
    }
    s + "</spTree></cSld></notes>"
}

/// The transition to a slide.
fn motion(root: El) -> Option<Motion> {
    let t = root.content().into_iter().find(|e| e.name() == "transition")?;
    let wait = t.num::<f32>("advTm").map(|v| (v / 1000.0).clamp(0.0, 86_400.0));
    let seconds = t.num::<f32>("dur").map(|v| (v / 1000.0).clamp(0.0, 60.0)).unwrap_or(match t.attr("spd") {
        Some("slow") => 1.0,
        Some("med") => 0.75,
        _ => 0.5,
    });
    let mut m = Motion { style: "R", seconds, wait, ..Motion::default() };
    let Some(e) = t.elements().find(|e| !matches!(e.name(), "sndAc" | "extLst")) else { return wait.map(|_| m) };
    let dir = e.attr("dir").unwrap_or("l");
    let upright = dir.starts_with(['u', 'd']);
    // Only wiping goes in all directions.
    let along = if upright { 270 } else { 0 };
    let lines = if dir == "vert" { "V" } else { "H" };
    match e.name() {
        "wipe" | "strips" | "wheelReverse" => (m.style, m.angle) = ("Wipe", Some(match dir.as_bytes()[0] {
            b'r' => 0,
            b'u' => 90,
            b'd' => 270,
            _ => 180,
        })),
        "push" | "pan" | "gallery" | "conveyor" => (m.style, m.angle) = ("Push", Some(along)),
        "cover" => (m.style, m.angle) = ("Cover", Some(along)),
        "pull" | "reveal" => (m.style, m.angle) = ("Uncover", Some(along)),
        "split" | "doors" | "window" => (m.style, m.lines, m.inward) = ("Split", Some(if e.attr("orient") == Some("vert") { "V" } else { "H" }), Some(e.attr("dir") == Some("in"))),
        "blinds" | "comb" | "randomBar" => (m.style, m.lines) = ("Blinds", Some(lines)),
        "checker" | "dissolve" | "newsflash" => m.style = "Dissolve",
        "circle" | "diamond" | "plus" | "wedge" | "wheel" | "zoom" | "warp" => (m.style, m.inward) = ("Box", Some(e.attr("dir") == Some("in"))),
        "cut" | "random" => {}
        _ => m.style = "Fade",
    }
    Some(m)
}

/// What a placeholder is: its kind and number.
#[derive(Clone, Copy, PartialEq)]
struct Holder<'a> {
    kind: &'a str,
    idx: Option<&'a str>,
}

fn holder<'a>(sp: El<'a>) -> Option<Holder<'a>> {
    let nv = sp.elements().find(|e| matches!(e.name(), "nvSpPr" | "nvPicPr" | "nvGraphicFramePr" | "nvCxnSpPr"))?;
    let ph = nv.at(&["nvPr", "ph"])?;
    Some(Holder { kind: ph.attr("type").unwrap_or("obj"), idx: ph.attr("idx") })
}

/// The placeholder of a sheet that `h` takes after.
fn parent_of<'a>(sheet: &'a Sheet, h: Holder, by_kind: bool) -> Option<El<'a>> {
    let all = || sheet.tree().into_iter().flat_map(|t| t.elements()).filter(|e| e.name() == "sp");
    let alike = |k: &str| match h.kind {
        "ctrTitle" | "title" => matches!(k, "title" | "ctrTitle"),
        "subTitle" | "obj" | "body" | "tbl" | "chart" | "pic" | "dgm" | "media" | "clipArt" => matches!(k, "body" | "obj") || k == h.kind,
        x => k == x,
    };
    if !by_kind {
        if let Some(i) = h.idx.filter(|i| *i != "0") {
            if let Some(e) = all().find(|e| holder(*e).is_some_and(|p| p.idx == Some(i))) {
                return Some(e);
            }
        }
        if let Some(e) = all().find(|e| holder(*e).is_some_and(|p| p.kind == h.kind)) {
            return Some(e);
        }
    }
    all().find(|e| holder(*e).is_some_and(|p| alike(p.kind)))
}

impl<'a> Slide<'a> {
    /// The text of the title on a slide.
    fn title(&self, s: &'a Sheet) -> Option<Arc<str>> {
        let e = s.tree()?.elements().find(|e| holder(*e).is_some_and(|h| matches!(h.kind, "title" | "ctrTitle")))?;
        let mut t = String::new();
        for p in e.child("txBody")?.elements().filter(|p| p.name() == "p") {
            t.push(' ');
            for r in p.elements() {
                match r.child("t") {
                    Some(x) => x.push_text(&mut t),
                    None => t.push(' '),
                }
            }
        }
        let t = t.split_whitespace().collect::<Vec<_>>().join(" ");
        (!t.is_empty()).then(|| t.into())
    }

    fn draw(&self, s: &'a Sheet, size: (f32, f32)) -> Vec<Draw> {
        let mut out = Vec::new();
        let sheets = [Some(s), self.layout, self.master];
        if let Some((bg, rels)) = sheets.iter().flatten().find_map(|s| Some((s.dom.root().at(&["cSld", "bg"])?, &s.rels))) {
            let fill = match (bg.child("bgPr"), bg.child("bgRef")) {
                (Some(p), _) => drawing::fill_in(p, &self.colors, rels).flatten(),
                (_, Some(r)) => {
                    let c = Colors { placeholder: color_in(r, &self.colors), ..self.colors };
                    self.colors.theme.background(r.num("idx").unwrap_or(0), &c, rels)
                }
                _ => None,
            };
            if let Some(f) = fill {
                let g = Geometry::Preset("rect".into(), Vec::new());
                out.extend(g.draws(size.0, size.1, Some(&f), None).0);
            }
        }
        let shows = |s: &Sheet| s.dom.root().flag("showMasterSp") != Some(false);
        if let Some(l) = self.layout.filter(|_| shows(s)) {
            if let Some(m) = self.master.filter(|_| shows(l)) {
                self.tree(m, false, &mut out);
            }
            self.tree(l, false, &mut out);
        }
        self.tree(s, true, &mut out);
        out
    }

    /// The shapes of a sheet; those of layouts and masters without their
    /// placeholders.
    fn tree(&self, s: &'a Sheet, own: bool, out: &mut Vec<Draw>) {
        if let Some(t) = s.tree() {
            self.shapes(t, &s.rels, own, out);
        }
    }

    fn context(&self, rels: &'a Rels) -> Context<'a> {
        Context { fonts: self.deck.fonts, colors: self.colors, rels, slide: self.number }
    }

    fn shapes(&self, t: El<'a>, rels: &'a Rels, own: bool, out: &mut Vec<Draw>) {
        for e in t.content() {
            let hidden = e.elements().next().and_then(|n| n.child("cNvPr")).is_some_and(|c| c.flag("hidden") == Some(true));
            if hidden || !own && holder(e).is_some() {
                continue;
            }
            if let Some(l) = e.elements().next().and_then(|n| n.at(&["cNvPr", "hlinkClick"])).and_then(|l| super::body::link(l, rels)) {
                if let Some(x) = self.place(e) {
                    out.push(Draw::group(x.matrix(), vec![Draw::Area { r: Rect::new(0.0, 0.0, x.w, x.h), link: l }]));
                }
            }
            match e.name() {
                "sp" | "cxnSp" => self.shape(e, rels, out),
                "madeNote" => out.push(super::extras::note_of(e)),
                "pic" => {
                    let Some(sp) = e.child("spPr") else { continue };
                    if let Some(x) = self.place(e) {
                        picture(e, sp, &x, rels, &self.colors, out);
                    }
                }
                "grpSp" => {
                    let x = e.at(&["grpSpPr", "xfrm"]).map(Xfrm::parse).unwrap_or_default();
                    let mut items = Vec::new();
                    self.shapes(e, rels, own, &mut items);
                    out.push(Draw::group(x.group_matrix(), items));
                }
                "graphicFrame" => {
                    let x = e.child("xfrm").map(Xfrm::parse).or_else(|| self.place(e)).unwrap_or_default();
                    let mut items = Vec::new();
                    for g in e.at(&["graphic", "graphicData"]).into_iter().flat_map(|d| d.content()) {
                        self.graphic(g, &x, rels, &mut items);
                    }
                    out.push(Draw::group(Matrix::translate(x.x, x.y), items));
                }
                _ => {}
            }
        }
    }

    /// The elements a shape takes after, the nearest first: its own, those
    /// of the layout and of the master.
    fn line_of(&self, e: El<'a>) -> Vec<El<'a>> {
        let mut v = vec![e];
        if let Some(h) = holder(e) {
            let on_layout = self.layout.and_then(|l| parent_of(l, h, false));
            v.extend(on_layout);
            let h = on_layout.and_then(holder).unwrap_or(h);
            v.extend(self.master.and_then(|m| parent_of(m, h, true)));
        }
        v
    }

    fn place(&self, e: El<'a>) -> Option<Xfrm> {
        self.line_of(e).iter().find_map(|s| s.at(&["spPr", "xfrm"])).map(Xfrm::parse)
    }

    fn shape(&self, e: El<'a>, rels: &'a Rels, out: &mut Vec<Draw>) {
        let line = self.line_of(e);
        let Some(x) = line.iter().find_map(|s| s.at(&["spPr", "xfrm"])).map(Xfrm::parse) else { return };
        if let Some(f) = e.child("formField") {
            return out.push(super::extras::Control::draw(f, &x));
        }
        if let Some((slide, size)) = self.image.filter(|_| holder(e).is_some_and(|h| h.kind == "sldImg")) {
            let k = (x.w / size.0).min(x.h / size.1);
            let m = Matrix::new(k, 0.0, 0.0, k, x.x + (x.w - size.0 * k) / 2.0, x.y + (x.h - size.1 * k) / 2.0);
            let area = Rect::new(0.0, 0.0, size.0, size.1);
            let r = m.transform_rect(&area);
            out.push(Draw::Rect { r: Rect::new(r.x0 - 0.4, r.y0 - 0.4, r.x1 + 0.4, r.y1 + 0.4), color: [0; 3], alpha: 1.0 });
            out.push(Draw::Group { m, clip: Some(area), items: Arc::new(vec![Draw::Rect { r: area, color: [255; 3], alpha: 1.0 }, Draw::at(slide, 0.0, 0.0)]) });
            return;
        }
        let c = self.context(rels);
        let style = ShapeStyle::parse(e.child("style"), &self.colors, rels);
        let props = || line.iter().filter_map(|s| s.child("spPr"));
        let geo = props().find_map(|p| Geometry::parse(p, x.w, x.h)).unwrap_or_else(|| Geometry::Preset("rect".into(), Vec::new()));
        let fill = if e.flag("useBgFill") == Some(true) { None } else { props().find_map(|p| drawing::fill_in(p, &self.colors, rels)).unwrap_or(style.fill.clone()) };
        // Lines from the most basic on, each on top of the last.
        let mut pen: Option<Pen> = style.pen.clone();
        for l in line.iter().rev().filter_map(|s| s.child("spPr")?.child("ln")) {
            if let Some(p) = drawing::line(l, &self.colors, pen.as_ref()) {
                pen = p;
            }
        }
        out.extend(props().find(|p| p.child("effectLst").is_some()).and_then(|p| drawing::shadow(p, &self.colors, &geo, &x, fill.as_ref(), pen.as_ref())));
        let (draws, area) = geo.draws(x.w, x.h, fill.as_ref(), pen.as_ref());
        if !draws.is_empty() {
            out.push(Draw::group(x.matrix(), draws));
        }
        if let Some(body) = e.child("txBody") {
            let kind = holder(e).map(|h| line.iter().rev().filter_map(|s| holder(*s)).map(|h| h.kind).find(|k| *k != "obj").unwrap_or(h.kind));
            let items = self.text(&c, body, &line, kind, &style, x.text_area(area));
            if !items.is_empty() {
                out.push(Draw::group(x.text_matrix(), items));
            }
        }
    }

    fn text(&self, c: &Context<'a>, body: El<'a>, line: &[El<'a>], kind: Option<&str>, style: &ShapeStyle, area: [f32; 4]) -> Vec<Draw> {
        let master = self.master.and_then(|m| m.dom.root().child("txStyles"));
        let mut styles: Vec<El<'a>> = Vec::new();
        styles.extend(self.deck.default_text);
        styles.extend(master.and_then(|t| {
            t.child(match kind {
                Some("title" | "ctrTitle") => "titleStyle",
                Some("body" | "subTitle" | "obj" | "tbl" | "chart" | "pic" | "dgm" | "media" | "clipArt") => "bodyStyle",
                _ => "otherStyle",
            })
        }));
        styles.extend(self.layout.filter(|_| self.image.is_some()).and_then(|l| l.dom.root().child("notesStyle")));
        styles.extend(line[1..].iter().rev().filter_map(|s| s.at(&["txBody", "lstStyle"])));
        let formats: Vec<El<'a>> = line.iter().filter_map(|s| s.at(&["txBody", "bodyPr"])).collect();
        let mut d = Defaults::new(&self.colors);
        if let Some(t) = style.text {
            d.color = t;
        }
        d.major = style.major_font.unwrap_or(false);
        // The style's colour goes over those of the presentation's defaults.
        if style.text.is_some() && kind.is_none() {
            styles.clear();
            styles.extend(self.deck.default_text);
            let c2 = Context { colors: self.colors, ..*c };
            return body::fill(&c2, body, &strip_colors(&styles), &formats, d, area);
        }
        body::fill(c, body, &styles, &formats, d, area)
    }

    fn graphic(&self, g: El<'a>, x: &Xfrm, rels: &'a Rels, out: &mut Vec<Draw>) {
        match g.name() {
            "tbl" => self.table(g, rels, out),
            "chart" => {
                if let Some(p) = rels.part(g.rel("id")) {
                    if let Some(d) = self.deck.package.xml(p) {
                        out.extend(super::chart::draw(&d, (x.w, x.h), &self.colors, self.deck.fonts, &self.deck.package.rels(p)));
                    }
                }
            }
            "relIds" => {
                let data = rels.part(g.rel("dm"));
                let id = data.and_then(|p| self.deck.package.xml(p)).and_then(|d| d.root().find("dataModelExt").and_then(|e| e.attr("relId").map(|s| s.to_string())));
                if let Some(p) = id.and_then(|i| rels.part(Some(&i)).cloned()).or_else(|| rels.of_kind("diagramDrawing").cloned()) {
                    if let Some(d) = self.deck.package.xml(&p) {
                        out.extend(diagram(&d, &self.colors, self.deck.fonts, &self.deck.package.rels(&p)));
                    }
                }
            }
            "oleObj" => {
                // The object's picture.
                let pic = g.content().into_iter().find(|e| e.name() == "pic").or_else(|| g.find("pic"));
                if let Some((p, sp)) = pic.and_then(|p| Some((p, p.child("spPr")?))) {
                    picture(p, sp, &Xfrm { x: 0.0, y: 0.0, ..*x }, rels, &self.colors, out);
                }
            }
            _ => {}
        }
    }

    fn table(&self, t: El<'a>, rels: &'a Rels, out: &mut Vec<Draw>) {
        let c = self.context(rels);
        let pr = t.child("tblPr");
        let flag = |n: &str| pr.and_then(|p| p.flag(n)).unwrap_or(false);
        let style = TableStyle::find(pr.and_then(|p| p.child("tableStyleId")).map(|i| i.text()).unwrap_or_default().trim(), self.deck.table_styles);
        let grid: Vec<f32> = t.child("tblGrid").into_iter().flat_map(|g| g.elements()).map(|g| emu(g, "w").max(0.0)).collect();
        let mut xs = vec![0.0];
        for w in &grid {
            xs.push(xs.last().unwrap() + w);
        }
        let rows: Vec<El> = t.elements().filter(|r| r.name() == "tr").collect();
        let (nr, nc) = (rows.len(), grid.len());
        let mut heights: Vec<f32> = rows.iter().map(|r| emu(*r, "h").max(1.0)).collect();
        struct Cell {
            r: usize,
            c: usize,
            rows: usize,
            cols: usize,
            fill: Option<Fill>,
            lines: [Option<Pen>; 4],
            block: Option<body::Block>,
            format: BodyFormat,
        }
        let mut cells: Vec<Cell> = Vec::new();
        for (r, row) in rows.iter().enumerate() {
            for (k, tc) in row.elements().filter(|e| e.name() == "tc").enumerate().take(nc) {
                if tc.flag("hMerge") == Some(true) || tc.flag("vMerge") == Some(true) {
                    continue;
                }
                let span = |n: &str, max: usize| tc.num::<usize>(n).unwrap_or(1).clamp(1, max.max(1));
                let (cs, rs) = (span("gridSpan", nc - k), span("rowSpan", nr - r));
                let (first_row, last_row) = (flag("firstRow") && r == 0, flag("lastRow") && r + 1 == nr);
                let (first_col, last_col) = (flag("firstCol") && k == 0, flag("lastCol") && k + cs == nc);
                let mut parts = vec!["wholeTbl"];
                let body_row = r - flag("firstRow").min(r > 0) as usize;
                if flag("bandRow") && !first_row && !last_row {
                    parts.push(if body_row % 2 == 0 { "band1H" } else { "band2H" });
                }
                if flag("bandCol") && !first_col && !last_col {
                    parts.push(if (k - flag("firstCol").min(k > 0) as usize) % 2 == 0 { "band1V" } else { "band2V" });
                }
                for (is, n) in [(first_col, "firstCol"), (last_col, "lastCol"), (last_row, "lastRow"), (first_row, "firstRow")] {
                    if is {
                        parts.push(n);
                    }
                }
                let look = style.look(&parts, &self.colors, rels, [r == 0, k + cs == nc, r + rs == nr, k == 0]);
                let tp = tc.child("tcPr");
                let fill = tp.and_then(|p| drawing::fill_in(p, &self.colors, rels)).unwrap_or(look.fill);
                let mut lines = look.lines;
                for (l, n) in lines.iter_mut().zip(["lnT", "lnR", "lnB", "lnL"]) {
                    if let Some(e) = tp.and_then(|p| p.child(n)) {
                        if let Some(v) = drawing::line(e, &self.colors, None) {
                            *l = v;
                        }
                    }
                }
                let mut format = BodyFormat::new(&[]);
                for (i, n) in ["marL", "marT", "marR", "marB"].into_iter().enumerate() {
                    if let Some(v) = tp.and_then(|p| p.num::<f32>(n)) {
                        format.inset[i] = v * EMU;
                    }
                }
                format.anchor = match tp.and_then(|p| p.attr("anchor")) {
                    Some("ctr") => 0.5,
                    Some("b") => 1.0,
                    _ => 0.0,
                };
                let w = xs[k + cs] - xs[k] - format.inset[0] - format.inset[2];
                let mut d = Defaults::new(&self.colors);
                d.color = look.color.unwrap_or(d.color);
                d.bold = look.bold;
                let styles: Vec<El<'a>> = self.deck.default_text.into_iter().collect();
                let styles = if look.color.is_some() { strip_colors(&styles) } else { styles };
                let block = tc.child("txBody").map(|b| body::set(&c, b, &styles, d, w.max(1.0), &format));
                if let (Some(b), 1) = (&block, rs) {
                    heights[r] = heights[r].max(b.h + format.inset[1] + format.inset[3]);
                }
                cells.push(Cell { r, c: k, rows: rs, cols: cs, fill, lines, block, format });
            }
        }
        let mut ys = vec![0.0];
        for h in &heights {
            ys.push(ys.last().unwrap() + h);
        }
        let mut lines: Vec<Draw> = Vec::new();
        let mut texts: Vec<Draw> = Vec::new();
        for cell in cells {
            let (x0, x1, y0, y1) = (xs[cell.c], xs[cell.c + cell.cols], ys[cell.r], ys[cell.r + cell.rows]);
            if let Some(f) = &cell.fill {
                let g = Geometry::Preset("rect".into(), Vec::new());
                out.push(Draw::group(Matrix::translate(x0, y0), g.draws(x1 - x0, y1 - y0, Some(f), None).0));
            }
            for (p, l) in cell.lines.iter().zip([[x0, y0, x1, y0], [x1, y0, x1, y1], [x0, y1, x1, y1], [x0, y0, x0, y1]]) {
                if let Some(p) = p {
                    let mut path = crate::raster::path::Path::new();
                    path.move_to(l[0], l[1]);
                    path.line_to(l[2], l[3]);
                    lines.push(Draw::Path { path: Arc::new(path), even_odd: false, fill: None, pen: Some(p.clone()), m: Matrix::IDENTITY });
                }
            }
            if let Some(b) = cell.block {
                let f = &cell.format;
                let room = y1 - y0 - f.inset[1] - f.inset[3] - b.h;
                texts.extend(b.draws(x0 + f.inset[0], y0 + f.inset[1] + room.max(0.0) * f.anchor));
            }
        }
        out.extend(lines);
        out.extend(texts);
    }
}

/// Styles without the colours in them: a shape's own style decides.
fn strip_colors<'a>(_: &[El<'a>]) -> Vec<El<'a>> {
    Vec::new()
}

/// How a table style shows a cell.
#[derive(Default)]
struct Look {
    fill: Option<Fill>,
    /// Top, right, bottom, left.
    lines: [Option<Pen>; 4],
    color: Option<Rgba>,
    bold: bool,
}

enum TableStyle<'a> {
    None,
    Grid,
    /// "Medium Style 2", which presentations use without defining it, in a
    /// scheme colour.
    Medium(&'static str),
    Given(El<'a>),
}

impl<'a> TableStyle<'a> {
    fn find(id: &str, dom: Option<&'a Dom>) -> TableStyle<'a> {
        if let Some(s) = dom.and_then(|d| d.root().elements().find(|s| s.attr("styleId") == Some(id))) {
            return TableStyle::Given(s);
        }
        match id {
            "{5C22544A-7EE6-4342-B048-85BDC9FD1C3A}" => TableStyle::Medium("accent1"),
            "{21E4AEA4-8DFA-4A89-87EB-49C32662AFE0}" => TableStyle::Medium("accent2"),
            "{F5AB1C69-6EDB-4FF4-983F-18BD219EF322}" => TableStyle::Medium("accent3"),
            "{00A15C55-8517-42AA-B614-E9B94910E393}" => TableStyle::Medium("accent4"),
            "{7DF18680-E054-41AD-8BC1-D1AEF772440D}" => TableStyle::Medium("accent5"),
            "{93296810-A885-4BE3-A3E7-6D5BEEA58F35}" => TableStyle::Medium("accent6"),
            "{073A0DAA-6AF3-43AB-8588-CEC1D06C72B9}" => TableStyle::Medium("dk1"),
            "{5940675A-B579-460E-94D1-54222C63F5DA}" => TableStyle::Grid,
            _ => TableStyle::None,
        }
    }

    /// The look of a cell in the given parts of the table; `edge` tells
    /// which of its sides are the table's.
    fn look(&self, parts: &[&str], c: &Colors, rels: &Rels, edge: [bool; 4]) -> Look {
        let mut l = Look::default();
        match self {
            TableStyle::None => {}
            TableStyle::Grid => l.lines = std::array::from_fn(|_| Some(Pen::new(c.scheme("tx1").unwrap_or([0; 3]), 1.0))),
            TableStyle::Medium(name) => {
                let accent = c.scheme(name).unwrap_or([68, 114, 196]);
                let white = c.scheme("lt1").unwrap_or([255; 3]);
                let tint = |k: f32| drawing::tinted(accent, k);
                let thin = Some(Pen::new(white, 1.0));
                l.lines = std::array::from_fn(|_| thin.clone());
                l.color = c.scheme("dk1").map(|c| (c, 1.0));
                for p in parts {
                    match *p {
                        "wholeTbl" => l.fill = Some(Fill::Solid(tint(0.2), 1.0)),
                        "band1H" | "band1V" => l.fill = Some(Fill::Solid(tint(0.4), 1.0)),
                        "firstRow" | "lastRow" | "firstCol" | "lastCol" => {
                            l.fill = Some(Fill::Solid(accent, 1.0));
                            (l.color, l.bold) = (Some((white, 1.0)), true);
                            match *p {
                                "firstRow" => l.lines[2] = Some(Pen::new(white, 3.0)),
                                "lastRow" => l.lines[0] = Some(Pen::new(white, 3.0)),
                                _ => {}
                            }
                        }
                        _ => {}
                    }
                }
            }
            TableStyle::Given(s) => {
                for p in parts {
                    let Some(e) = s.child(p) else { continue };
                    if let Some(t) = e.child("tcTxStyle") {
                        l.color = color_in(t, c).or(l.color);
                        l.bold = t.attr("b").map_or(l.bold, |b| b == "on");
                    }
                    let Some(t) = e.child("tcStyle") else { continue };
                    if let Some(f) = t.child("fill").and_then(|f| drawing::fill_in(f, c, rels)) {
                        l.fill = f;
                    }
                    let Some(b) = t.child("tcBdr") else { continue };
                    // Rows and columns have their inner lines within.
                    let whole = *p == "wholeTbl";
                    let row = whole || matches!(*p, "firstRow" | "lastRow" | "band1H" | "band2H");
                    let col = whole || matches!(*p, "firstCol" | "lastCol" | "band1V" | "band2V");
                    for (i, (outer, inner, within)) in [("top", "insideH", col), ("right", "insideV", row), ("bottom", "insideH", col), ("left", "insideV", row)].into_iter().enumerate() {
                        let n = if within && !edge[i] { inner } else { outer };
                        let Some(e) = b.child(n) else { continue };
                        let pen = match (e.child("ln"), e.child("lnRef")) {
                            (Some(x), _) => drawing::line(x, c, None).flatten(),
                            (_, Some(r)) => color_in(r, c).map(|v| Pen::new(v.0, 1.0)),
                            _ => None,
                        };
                        l.lines[i] = pen;
                    }
                }
            }
        }
        l
    }
}

/// Smart art, from the drawing that is kept beside its data.
pub fn diagram(d: &Dom, colors: &Colors, fonts: &Fonts, rels: &Rels) -> Vec<Draw> {
    fn shapes<'a>(t: El<'a>, c: &Context<'a>, out: &mut Vec<Draw>) {
        for e in t.content() {
            match e.name() {
                "grpSp" => {
                    let x = e.at(&["grpSpPr", "xfrm"]).map(Xfrm::parse).unwrap_or_default();
                    let mut items = Vec::new();
                    shapes(e, c, &mut items);
                    out.push(Draw::group(x.group_matrix(), items));
                }
                "sp" => plain_shape(e, c, out),
                _ => {}
            }
        }
    }
    let mut out = Vec::new();
    if let Some(t) = d.root().child("spTree") {
        shapes(t, &Context { fonts, colors: *colors, rels, slide: 0 }, &mut out);
    }
    out
}

/// A shape that stands for itself, as in smart art and spreadsheets.
pub fn plain_shape<'a>(e: El<'a>, c: &Context<'a>, out: &mut Vec<Draw>) {
    let Some(sp) = e.child("spPr") else { return };
    let Some(x) = sp.child("xfrm").map(Xfrm::parse) else { return };
    shape_at(e, sp, &x, c, out);
}

pub fn shape_at<'a>(e: El<'a>, sp: El<'a>, x: &Xfrm, c: &Context<'a>, out: &mut Vec<Draw>) {
    let style = ShapeStyle::parse(e.child("style"), &c.colors, c.rels);
    let (fill, pen) = drawing::paint(sp, &style, &c.colors, c.rels);
    let geo = Geometry::parse(sp, x.w, x.h).unwrap_or_else(|| Geometry::Preset("rect".into(), Vec::new()));
    out.extend(drawing::shadow(sp, &c.colors, &geo, x, fill.as_ref(), pen.as_ref()));
    let (draws, mut area) = geo.draws(x.w, x.h, fill.as_ref(), pen.as_ref());
    out.push(Draw::group(x.matrix(), draws));
    let Some(b) = e.child("txBody") else { return };
    let mut d = Defaults::new(&c.colors);
    if let Some(t) = style.text {
        d.color = t;
    }
    d.major = style.major_font.unwrap_or(false);
    if e.child("style").is_some() && b.child("bodyPr").is_none_or(|p| p.attr("anchor").is_none()) {
        d.align = Align::Left;
    }
    let mut m = x.text_matrix();
    area = x.text_area(area);
    // Text may have a place of its own.
    if let Some(t) = e.child("txXfrm").map(Xfrm::parse) {
        area = [0.0, 0.0, t.w, t.h];
        m = t.text_matrix();
    }
    let formats: Vec<El> = b.child("bodyPr").into_iter().collect();
    let items = body::fill(c, b, &[], &formats, d, area);
    if !items.is_empty() {
        out.push(Draw::group(m, items));
    }
}
