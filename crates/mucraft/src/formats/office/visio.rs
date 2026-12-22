//! Visio drawings in XML: packages (`.vsdx`, `.vsdm`, `.vstx`, `.vssx`) and
//! the single files before them (`.vdx`, `.vtx`, `.vsx`).
//!
//! A shape is a sheet of cells, where what a cell does not say comes from the
//! shape's master and then from its styles.

use super::deck::{paragraph, Bullet, Deck, Lines, Run};
use super::dom::{Child, Dom, El};
use super::draw::{Fill, GradientKind, Pen};
use super::drawing::{color_in, fill, line, Colors, Theme};
use super::package::{Package, Rels};
use super::word::{emu, hex};
use crate::error::{Error, Result};
use crate::geom::Matrix;
use crate::raster::path::{Path, Verb};
use std::collections::{BTreeMap, HashMap};
use std::fmt::Write;

type Cells = HashMap<String, String>;

/// A row of a section: its kind (of geometry) and its cells.
#[derive(Clone, Default, Debug)]
pub(super) struct Line {
    pub(super) kind: String,
    pub(super) cells: Cells,
    pub(super) gone: bool,
}

#[derive(Clone, Default, Debug)]
pub(super) struct Section {
    pub(super) cells: Cells,
    pub(super) rows: BTreeMap<u32, Line>,
    pub(super) gone: bool,
}

#[derive(Clone, Debug)]
pub(super) enum Piece {
    Text(String),
    /// What a field shows, by its number.
    Field(usize),
    /// What follows is in this row of the character or paragraph section.
    Char(u32),
    Para(u32),
}

#[derive(Clone, Default, Debug)]
pub(super) struct Shape {
    pub(super) id: u32,
    pub(super) master: Option<u32>,
    pub(super) master_shape: Option<u32>,
    pub(super) group: bool,
    pub(super) gone: bool,
    pub(super) cells: Cells,
    /// By name and number.
    pub(super) sections: BTreeMap<(String, u32), Section>,
    /// Line, fill and text style.
    pub(super) styles: [Option<u32>; 3],
    pub(super) text: Option<Vec<Piece>>,
    pub(super) fields: Vec<String>,
    /// The bytes of a picture.
    pub(super) picture: Option<Vec<u8>>,
    pub(super) inner: Vec<Shape>,
    /// Geometry, characters and paragraphs are given as a whole or not at
    /// all, not only where they differ from the master's.
    pub(super) whole: bool,
}

pub(super) struct Page {
    id: u32,
    back: Option<u32>,
    is_back: bool,
    sheet: Shape,
    shapes: Vec<Shape>,
}

pub(super) struct Drawing {
    styles: HashMap<u32, Shape>,
    masters: HashMap<u32, Shape>,
    colors: Vec<[u8; 3]>,
    fonts: HashMap<u32, String>,
    look: Look,
    pages: Vec<Page>,
}

/// What "Themed" cells stand for: the theme, its variants' colours and the
/// numbers (fill, line, effect, font) that the variants' styles refer to.
#[derive(Default)]
struct Look {
    theme: Theme,
    colors: Vec<Vec<[u8; 3]>>,
    styles: Vec<Vec<[usize; 4]>>,
    back: Option<[u8; 3]>,
}

impl Look {
    fn new(data: Vec<u8>) -> Look {
        let theme = Theme::parse(Some(data));
        let c = Colors::plain(&theme);
        let list = |n: &str| theme.root().and_then(|r| r.find(n)).into_iter().flat_map(|l| l.elements()).collect::<Vec<_>>();
        let colors = list("variationClrSchemeLst").iter().map(|v| v.elements().filter_map(|e| Some(color_in(e, &c)?.0)).collect()).collect();
        let styles = list("variationStyleSchemeLst").iter().map(|v| v.elements().map(|e| ["fillIdx", "lineIdx", "effectIdx", "fontIdx"].map(|n| e.num(n).unwrap_or(0))).collect()).collect();
        let back = theme.root().and_then(|r| r.find("clrScheme")).and_then(|r| r.find("bkgnd")).and_then(|e| color_in(e, &c)).map(|c| c.0);
        Look { colors, styles, back, theme }
    }
}

pub fn is_vdx(head: &str) -> bool {
    head.contains("<VisioDocument") || head.contains("schemas.microsoft.com/visio/2003/core") || head.contains("urn:schemas-microsoft-com:office:visio")
}

/// Files of `Package`s are named by relationships, those of old drawings are
/// in the XML.
type Files<'f> = &'f dyn Fn(&str) -> Option<Vec<u8>>;

fn cell_name(n: &str) -> &str {
    match n {
        // Names that single files have for the same.
        "Char" => "Character",
        "Para" => "Paragraph",
        "Geom" => "Geometry",
        n => n,
    }
}

impl Shape {
    fn read(e: El, files: Files, depth: u8) -> Shape {
        let mut s = Shape {
            id: e.num("ID").unwrap_or(0),
            master: e.num("Master"),
            master_shape: e.num("MasterShape"),
            group: e.attr("Type") == Some("Group"),
            gone: e.attr("Del") == Some("1"),
            styles: ["LineStyle", "FillStyle", "TextStyle"].map(|n| e.num(n)),
            ..Shape::default()
        };
        for c in e.elements() {
            match c.name() {
                "Cell" => {
                    if let (Some(n), Some(v)) = (c.attr("N"), c.attr_text("V")) {
                        s.cells.insert(n.to_string(), v.into_owned());
                    }
                }
                "Section" => {
                    let mut t = Section { gone: c.attr("Del") == Some("1"), ..Section::default() };
                    for (k, r) in c.elements().enumerate() {
                        match r.name() {
                            "Cell" => drop(r.attr("N").zip(r.attr_text("V")).map(|(n, v)| t.cells.insert(n.to_string(), v.into_owned()))),
                            "Row" => {
                                let mut l = Line { kind: r.attr("T").unwrap_or("").to_string(), gone: r.attr("Del") == Some("1"), ..Line::default() };
                                for x in r.elements().filter(|x| x.name() == "Cell") {
                                    if let (Some(n), Some(v)) = (x.attr("N"), x.attr_text("V")) {
                                        l.cells.insert(n.to_string(), v.into_owned());
                                    }
                                }
                                t.rows.insert(r.num("IX").unwrap_or(k as u32), l);
                            }
                            _ => {}
                        }
                    }
                    s.sections.insert((c.attr("N").unwrap_or("").to_string(), c.num("IX").unwrap_or(0)), t);
                }
                "Shapes" if depth < 40 => s.inner = c.elements().filter(|x| x.name() == "Shape").map(|x| Shape::read(x, files, depth + 1)).collect(),
                "Text" => s.text = Some(text(c)),
                "ForeignData" => {
                    s.picture = match c.child("Rel") {
                        Some(r) => r.rel("id").and_then(files),
                        None => Some(crate::util::base64_decode(&c.text())).filter(|d| !d.is_empty()),
                    };
                    if let Some(d) = &mut s.picture {
                        bitmap(d);
                    }
                }
                "Geom" | "Char" | "Para" | "Tabs" | "Layer" | "User" | "Prop" | "Scratch" | "Connection" | "Control" | "Act" | "Field" | "Hyperlink" | "SmartTagDef" => {
                    let ix = c.num::<u32>("IX").unwrap_or(0);
                    let gone = c.attr("Del") == Some("1");
                    if c.name() == "Geom" {
                        let mut t = Section { gone, ..Section::default() };
                        for (k, r) in c.elements().enumerate() {
                            if r.elements().next().is_none() {
                                t.cells.insert(r.name().to_string(), r.text().trim().to_string());
                            } else {
                                let cells = r.elements().map(|x| (x.name().to_string(), value(x))).collect();
                                t.rows.insert(r.num("IX").unwrap_or(k as u32), Line { kind: r.name().to_string(), cells, gone: r.attr("Del") == Some("1") });
                            }
                        }
                        s.sections.insert(("Geometry".into(), ix), t);
                    } else {
                        // Each element is a row.
                        let t = s.sections.entry((cell_name(c.name()).to_string(), 0)).or_default();
                        let cells = c.elements().map(|x| (x.name().to_string(), value(x))).collect();
                        t.rows.insert(ix, Line { kind: String::new(), cells, gone });
                    }
                }
                // Groups of cells with a name of their own.
                _ => s.cells.extend(c.elements().filter(|x| x.elements().next().is_none()).map(|x| (x.name().to_string(), value(x)))),
            }
        }
        s
    }

    /// Fills in what the master's shape says and this one does not.
    fn inherit(&mut self, m: &Shape) {
        for (k, v) in &m.cells {
            self.cells.entry(k.clone()).or_insert_with(|| v.clone());
        }
        let mut had: Vec<String> = if self.whole { self.sections.keys().map(|k| k.0.clone()).collect() } else { Vec::new() };
        had.dedup();
        for (k, v) in m.sections.iter().filter(|(k, _)| !had.contains(&k.0)) {
            let own = self.sections.entry(k.clone()).or_default();
            for (n, c) in &v.cells {
                own.cells.entry(n.clone()).or_insert_with(|| c.clone());
            }
            for (ix, r) in &v.rows {
                let l = own.rows.entry(*ix).or_default();
                if l.kind.is_empty() {
                    l.kind = r.kind.clone();
                }
                // A row of another kind is not the same row.
                if l.kind == r.kind {
                    for (n, c) in &r.cells {
                        l.cells.entry(n.clone()).or_insert_with(|| c.clone());
                    }
                }
            }
        }
        for (a, b) in self.styles.iter_mut().zip(m.styles) {
            *a = a.or(b);
        }
        self.group |= m.group;
        if self.text.is_none() {
            self.text = m.text.clone();
        }
        if self.fields.is_empty() {
            self.fields = m.fields.clone();
        }
        if self.picture.is_none() {
            self.picture = m.picture.clone();
        }
    }
}

/// Puts the file header before a bitmap that is without it.
pub(super) fn bitmap(d: &mut Vec<u8>) {
    if !d.starts_with(&[40, 0, 0, 0]) || d.len() < 40 {
        return;
    }
    let bits = u16::from_le_bytes([d[14], d[15]]);
    let used = u32::from_le_bytes([d[32], d[33], d[34], d[35]]);
    // Colour masks or a palette lie before the bits.
    let masks = if d[16] == 3 { 12 } else { 0 };
    let table = masks + 4 * if used > 0 { used.min(256) } else if bits <= 8 { 1 << bits } else { 0 };
    let mut f = b"BM".to_vec();
    f.extend((d.len() as u32 + 14).to_le_bytes());
    f.extend([0; 4]);
    f.extend((54 + table).to_le_bytes());
    f.append(d);
    *d = f;
}

/// The value of a cell that is an element.
fn value(x: El) -> String {
    x.text().trim().to_string()
}

/// The text of a shape with the changes of format in it.
fn text(e: El) -> Vec<Piece> {
    let mut v = Vec::new();
    for n in e.nodes() {
        match n {
            Child::Text(t) => v.push(Piece::Text(t.replace(['\u{2028}', '\u{B}'], "\n"))),
            Child::Element(k) => match k.name() {
                "cp" => v.push(Piece::Char(k.num("IX").unwrap_or(0))),
                "pp" => v.push(Piece::Para(k.num("IX").unwrap_or(0))),
                "fld" => v.push(Piece::Text(k.text())),
                _ => {}
            },
        }
    }
    v
}

/// The colours that numbers stand for when a drawing does not say.
const PALETTE: [[u8; 3]; 24] = [
    [0, 0, 0], [255, 255, 255], [255, 0, 0], [0, 255, 0], [0, 0, 255], [255, 255, 0], [255, 0, 255], [0, 255, 255],
    [128, 0, 0], [0, 128, 0], [0, 0, 128], [128, 128, 0], [128, 0, 128], [0, 128, 128], [192, 192, 192], [230, 230, 230],
    [205, 205, 205], [179, 179, 179], [154, 154, 154], [128, 128, 128], [102, 102, 102], [77, 77, 77], [51, 51, 51], [26, 26, 26],
];

fn color_of(v: &str) -> Option<[u8; 3]> {
    super::drawing::hex(v.trim().strip_prefix('#')?)
}

impl Drawing {
    fn base(root: El) -> Drawing {
        let mut colors = PALETTE.to_vec();
        for c in root.child("Colors").into_iter().flat_map(|c| c.elements()) {
            if let (Some(i), Some(v)) = (c.num::<usize>("IX").filter(|i| *i < 4096), c.attr("RGB").and_then(color_of)) {
                if i >= colors.len() {
                    colors.resize(i + 1, [0; 3]);
                }
                colors[i] = v;
            }
        }
        let none: Files = &|_| None;
        Drawing {
            styles: root.child("StyleSheets").into_iter().flat_map(|s| s.elements()).map(|s| (s.num("ID").unwrap_or(0), Shape::read(s, none, 0))).collect(),
            masters: HashMap::new(),
            colors,
            fonts: root.child("FaceNames").or(root.child("Fonts")).into_iter().flat_map(|f| f.elements()).enumerate().filter_map(|(i, f)| Some((f.num("ID").unwrap_or(i as u32), f.attr_text("Name").or(f.attr_text("NameU"))?.into_owned()))).collect(),
            look: Look::default(),
            pages: Vec::new(),
        }
    }

    /// Takes the shapes of masters over into those that are made from them.
    fn settle(&self, s: &mut Shape, master: Option<u32>, depth: u8) {
        if depth > 40 {
            return;
        }
        let master = s.master.or(master);
        let from = master.and_then(|m| self.masters.get(&m));
        let like = match (from, s.master, s.master_shape) {
            (Some(m), _, Some(id)) => find(m, id),
            (Some(m), Some(_), None) => m.inner.first(),
            _ => None,
        };
        if let Some(m) = like {
            // Parts of the master that the shape does not mention.
            if s.inner.is_empty() && s.master_shape.is_none() {
                s.inner = m.inner.iter().map(|x| Shape { master_shape: Some(x.id), id: x.id, ..Shape::default() }).collect();
            }
            s.inherit(m);
        }
        for x in &mut s.inner {
            self.settle(x, master, depth + 1);
        }
    }

    /// A cell of a shape or of its styles, of the kind 0 (line), 1 (fill) or
    /// 2 (text).
    fn cell<'s>(&'s self, s: &'s Shape, kind: usize, name: &str) -> Option<&'s str> {
        if let Some(v) = s.cells.get(name) {
            return Some(v);
        }
        let mut at = s.styles[kind].or(Some(0));
        for _ in 0..20 {
            let st = self.styles.get(&at?)?;
            if let Some(v) = st.cells.get(name) {
                return Some(v);
            }
            at = st.styles[kind].filter(|n| Some(*n) != at);
        }
        None
    }

    fn num(&self, s: &Shape, kind: usize, name: &str) -> Option<f32> {
        self.cell(s, kind, name)?.trim().parse::<f32>().ok().filter(|v| v.is_finite())
    }

    /// The row of a section: the shape's own, then the first of its styles.
    fn row<'s>(&'s self, s: &'s Shape, section: &str, ix: u32, name: &str) -> Option<&'s str> {
        let key = (section.to_string(), 0);
        if let Some(v) = s.sections.get(&key).and_then(|t| t.rows.get(&ix).or_else(|| t.rows.values().next())).and_then(|r| r.cells.get(name)) {
            return Some(v);
        }
        let mut at = s.styles[2].or(Some(0));
        for _ in 0..20 {
            let st = self.styles.get(&at?)?;
            if let Some(v) = st.sections.get(&key).and_then(|t| t.rows.values().next()).and_then(|r| r.cells.get(name)) {
                return Some(v);
            }
            at = st.styles[2].filter(|n| Some(*n) != at);
        }
        None
    }

    /// A colour: written out, a number, or one that the theme decides.
    fn color(&self, v: &str, themed: Option<[u8; 3]>) -> Option<[u8; 3]> {
        let v = v.trim();
        if v.starts_with('#') {
            return color_of(v);
        }
        if let Some(a) = v.strip_prefix("RGB(").and_then(|a| a.strip_suffix(')')) {
            let p: Vec<u8> = a.split(',').filter_map(|n| n.trim().parse().ok()).collect();
            return p.try_into().ok();
        }
        match v.parse::<f32>() {
            Ok(i) => self.colors.get(i as usize).copied(),
            Err(_) => themed,
        }
    }

    /// The variant of the theme that a shape or its page has.
    fn variant(&self, s: &Shape, page: &Shape, name: &str) -> usize {
        [s, page].iter().find_map(|s| s.cells.get(name)?.parse::<usize>().ok().filter(|v| *v < 100)).unwrap_or(0)
    }

    /// The theme's colour by the number that quick styles use.
    fn quick(&self, s: &Shape, page: &Shape, kind: usize, name: &str) -> [u8; 3] {
        const NAMES: [&str; 8] = ["dk1", "lt1", "accent1", "accent2", "accent3", "accent4", "accent5", "accent6"];
        let l = &self.look;
        match self.num(s, kind, name).unwrap_or(100.0) as usize {
            n @ 0..=7 => l.theme.color(NAMES[n]),
            8 => l.back.or(Some([255; 3])),
            n => {
                let v = l.colors.get(self.variant(s, page, "VariationColorIndex")).or(l.colors.first());
                v.and_then(|v| v.get(n % 100).or(v.first()).copied())
            }
        }
        .unwrap_or([91, 155, 213])
    }

    /// The element of a list of the theme's styles that a quick style names:
    /// 0 for fill, 1 line, 2 effect, 3 font.
    fn style(&self, s: &Shape, page: &Shape, what: usize) -> Option<(El<'_>, usize)> {
        let name = ["QuickStyleFillMatrix", "QuickStyleLineMatrix", "QuickStyleEffectsMatrix", "QuickStyleFontMatrix"][what];
        let n = self.num(s, [1, 0, 1, 2][what], name).unwrap_or(100.0) as usize;
        let n = if n >= 100 {
            let v = self.look.styles.get(self.variant(s, page, "VariationStyleIndex")).or(self.look.styles.first())?;
            v.get(n - 100).or(v.first())?[what]
        } else {
            n
        };
        let n = n.checked_sub(1)?;
        let root = self.look.theme.root()?;
        let wired = match self.num(s, 1, "QuickStyleType").unwrap_or(0.0) as i32 {
            0 => s.cells.contains_key("BeginX"),
            k => k == 1,
        };
        let list = match (what, wired) {
            (3, true) => root.find("connectorFontStyles")?,
            (3, false) => root.find("fontStyles")?,
            (_, true) => root.find("fmtConnectorScheme")?.child(["fillStyleLst", "lnStyleLst", "effectStyleLst"][what])?,
            (_, false) => root.find("fmtScheme")?.child(["fillStyleLst", "lnStyleLst", "effectStyleLst"][what])?,
        };
        list.elements().nth(n).or(list.elements().last()).map(|e| (e, n))
    }

    /// Runs `f` with the colours of the theme and the one a style is for.
    fn colors<T>(&self, s: &Shape, page: &Shape, kind: usize, name: &str, f: impl FnOnce(&Colors) -> T) -> T {
        f(&Colors { placeholder: Some((self.quick(s, page, kind, name), 1.0)), ..Colors::plain(&self.look.theme) })
    }

    fn themed_fill(&self, s: &Shape, page: &Shape) -> Option<Fill> {
        let e = self.style(s, page, 0)?.0;
        self.colors(s, page, 1, "QuickStyleFillColor", |c| fill(e, c, &Rels::default())?)
    }

    fn themed_line(&self, s: &Shape, page: &Shape) -> Option<Pen> {
        let e = self.style(s, page, 1)?.0;
        self.colors(s, page, 0, "QuickStyleLineColor", |c| line(e, c, None)?)
    }

    /// The colour of text, and its style (1 bold, 2 italic, 4 underlined).
    fn themed_text(&self, s: &Shape, page: &Shape) -> Option<([u8; 3], u32)> {
        let e = self.style(s, page, 3)?.0;
        let c = self.colors(s, page, 2, "QuickStyleFontColor", |c| color_in(e.child("color")?, c))?;
        let mut c = c.0;
        // Text on the page itself may have to be another colour to be seen.
        let bare = self.num(s, 1, "FillPattern") == Some(0.0) || s.cells.contains_key("BeginX");
        if bare && self.num(s, 1, "QuickStyleVariation").is_some_and(|v| v as u32 & 2 != 0) {
            let light = |c: [u8; 3]| c.iter().copied().max().unwrap_or(0) as i32 + c.iter().copied().min().unwrap_or(0) as i32;
            let back = light(self.look.back.unwrap_or([255; 3]));
            let seen = |c: &[u8; 3]| (light(*c) - back).abs() >= 85;
            if !seen(&c) {
                let fill = self.themed_fill(s, page).and_then(|f| if let Fill::Solid(c, _) = f { Some(c) } else { None });
                let found = [fill, Some(self.quick(s, page, 2, "QuickStyleFontColor")), self.themed_line(s, page).map(|p| p.color)].into_iter().flatten().find(seen);
                c = found.unwrap_or(if back > 255 { [0; 3] } else { [255; 3] });
            }
        }
        Some((c, e.num("style").unwrap_or(0)))
    }
}

/// The shape with a number in a master.
fn find(s: &Shape, id: u32) -> Option<&Shape> {
    s.inner.iter().find_map(|x| if x.id == id { Some(x) } else { find(x, id) })
}

/// Drawings in a package.
pub fn open(p: &Package, main: &str) -> Result<Package> {
    let dom = p.xml(main).ok_or_else(|| Error::Syntax("no drawing in the package".into()))?;
    let rels = p.rels(main);
    let mut d = Drawing::base(dom.root());
    if let Some(t) = rels.of_kind("theme").and_then(|t| p.part(t)) {
        d.look = Look::new(t);
    }
    let sheets = |part: &std::sync::Arc<str>, what: &str, f: &mut dyn FnMut(El, Vec<Shape>)| {
        let Some(list) = p.xml(part) else { return };
        let of = p.rels(part);
        for m in list.root().elements().filter(|m| m.name() == what) {
            let Some(part) = m.child("Rel").and_then(|r| of.part(r.rel("id"))) else { continue };
            let Some(x) = p.xml(part) else { continue };
            let own = p.rels(part);
            let files = |id: &str| own.part(Some(id)).and_then(|f| p.part(f));
            let shapes = x.root().child("Shapes").into_iter().flat_map(|s| s.elements()).filter(|s| s.name() == "Shape").map(|s| Shape::read(s, &files, 0)).collect();
            f(m, shapes);
        }
    };
    if let Some(m) = rels.of_kind("masters") {
        sheets(m, "Master", &mut |m, inner| drop(d.masters.insert(m.num("ID").unwrap_or(0), Shape { inner, ..Shape::default() })));
    }
    if let Some(m) = rels.of_kind("pages") {
        sheets(m, "Page", &mut |m, shapes| d.pages.push(page(m, shapes)));
    }
    let info = p.info();
    d.write((info.title, info.author))
}

/// Drawings in one file.
pub fn read(data: Vec<u8>) -> Result<Package> {
    let dom = Dom::parse(data);
    let root = dom.root();
    let mut d = Drawing::base(root);
    let none: Files = &|_| None;
    let shapes = |e: El| -> Vec<Shape> { e.child("Shapes").into_iter().flat_map(|s| s.elements()).filter(|s| s.name() == "Shape").map(|s| Shape::read(s, none, 0)).collect() };
    for m in root.child("Masters").into_iter().flat_map(|m| m.elements()).filter(|m| m.name() == "Master") {
        d.masters.insert(m.num("ID").unwrap_or(0), Shape { inner: shapes(m), ..Shape::default() });
    }
    for p in root.child("Pages").into_iter().flat_map(|m| m.elements()).filter(|m| m.name() == "Page") {
        d.pages.push(page(p, shapes(p)));
    }
    let get = |n: &str| root.child("DocumentProperties").and_then(|p| p.child(n)).map(|t| t.text()).unwrap_or_default();
    d.write((get("Title"), get("Creator")))
}

fn page(e: El, shapes: Vec<Shape>) -> Page {
    let none: Files = &|_| None;
    Page { id: e.num("ID").unwrap_or(0), back: e.num("BackPage"), is_back: e.attr("Background") == Some("1"), sheet: e.child("PageSheet").map(|s| Shape::read(s, none, 0)).unwrap_or_default(), shapes }
}

pub(super) fn page_of(id: u32, back: Option<u32>, is_back: bool, sheet: Shape, shapes: Vec<Shape>) -> Page {
    Page { id, back, is_back, sheet, shapes }
}

struct Output<'d> {
    d: &'d Drawing,
    /// The sheet of the page.
    sheet: &'d Shape,
    deck: Deck,
    out: String,
    /// Points for each unit of the page's measures.
    unit: f32,
    /// Layers that are not printed.
    off: Vec<String>,
}

impl Drawing {
    pub(super) fn new(styles: HashMap<u32, Shape>, masters: HashMap<u32, Shape>, own: Vec<[u8; 3]>, fonts: HashMap<u32, String>, pages: Vec<Page>) -> Drawing {
        let mut colors = PALETTE.to_vec();
        for (i, c) in own.into_iter().enumerate() {
            if i < colors.len() {
                colors[i] = c;
            } else {
                colors.push(c);
            }
        }
        Drawing { styles, masters, colors, fonts, look: Look::default(), pages }
    }

    pub(super) fn write(mut self, (title, author): (String, String)) -> Result<Package> {
        let mut pages = std::mem::take(&mut self.pages);
        for p in &mut pages {
            for s in &mut p.shapes {
                self.settle(s, None, 0);
            }
        }
        let shown: Vec<&Page> = if pages.iter().any(|p| !p.is_back) { pages.iter().filter(|p| !p.is_back).collect() } else { pages.iter().collect() };
        if shown.is_empty() {
            return Err(Error::Syntax("drawing without pages".into()));
        }
        // Measures are those of what is drawn, which may be to a scale.
        let size = |p: &Page| {
            let get = |n: &str| self.num(&p.sheet, 1, n).filter(|v| *v > 0.0);
            let scale = get("PageScale").unwrap_or(1.0) / get("DrawingScale").unwrap_or(1.0);
            let unit = 72.0 * scale;
            ((get("PageWidth").unwrap_or(8.5) * unit).clamp(10.0, 14_400.0), (get("PageHeight").unwrap_or(11.0) * unit).clamp(10.0, 14_400.0), unit)
        };
        let first = size(shown[0]);
        let mut o = Output { d: &self, sheet: &shown[0].sheet, deck: Deck::new(first.0, first.1), out: String::new(), unit: first.2, off: Vec::new() };
        (o.deck.title, o.deck.author) = (title, author);
        for p in shown {
            let (w, h, _) = size(p);
            o.out.clear();
            // What lies behind it, the farthest first.
            let mut behind = Vec::new();
            let mut at = p.back;
            while let Some(b) = at.and_then(|id| pages.iter().find(|x| x.id == id)).filter(|_| behind.len() < 20) {
                behind.push(b);
                at = b.back;
            }
            for q in behind.iter().rev().copied().chain([p]) {
                let qu = size(q).2;
                o.unit = qu;
                o.sheet = &q.sheet;
                let layers = q.sheet.sections.get(&("Layer".to_string(), 0));
                o.off = layers.iter().flat_map(|l| &l.rows).filter(|(_, r)| ["Visible", "Print"].iter().any(|n| r.cells.get(*n).is_some_and(|v| v == "0"))).map(|(i, _)| i.to_string()).collect();
                // Up is down here.
                let m = Matrix::new(qu, 0.0, 0.0, -qu, 0.0, h);
                for s in &q.shapes {
                    o.shape(s, &m, 0);
                }
            }
            let out = std::mem::take(&mut o.out);
            o.deck.page("", &out, Some((w, h)), true);
        }
        Ok(o.deck.finish())
    }
}

impl Output<'_> {
    fn shape(&mut self, s: &Shape, at: &Matrix, depth: u8) {
        let d = self.d;
        // Guides and the like are not for paper.
        if depth > 40 || s.gone || s.cells.get("NonPrinting").is_some_and(|v| v == "1") {
            return;
        }
        // In layers that are all off.
        if let Some(l) = s.cells.get("LayerMember").filter(|l| !l.is_empty()) {
            if l.split(';').all(|l| self.off.iter().any(|o| o == l.trim())) {
                return;
            }
        }
        let get = |n: &str, usual: f32| d.num(s, 1, n).unwrap_or(usual);
        let (w, h) = (get("Width", 0.0), get("Height", 0.0));
        let pin = (get("PinX", 0.0), get("PinY", 0.0));
        let loc = (get("LocPinX", w / 2.0), get("LocPinY", h / 2.0));
        let (fx, fy) = (get("FlipX", 0.0) != 0.0, get("FlipY", 0.0) != 0.0);
        let angle = get("Angle", 0.0);
        let (sin, cos) = angle.sin_cos();
        let m = Matrix::translate(-loc.0, -loc.1)
            .concat(&Matrix::scale(if fx { -1.0 } else { 1.0 }, if fy { -1.0 } else { 1.0 }))
            .concat(&Matrix::new(cos, sin, -sin, cos, 0.0, 0.0))
            .concat(&Matrix::translate(pin.0, pin.1))
            .concat(at);
        // Groups may show themselves before, after or without their members.
        let mode = get("DisplayMode", 2.0);
        if s.group && mode == 2.0 || !s.group || mode == 1.0 {
            if !(s.group && mode == 1.0) {
                self.outline(s, &m, (w, h));
                self.picture(s, &m, (w, h));
            }
        }
        for x in &s.inner {
            self.shape(x, &m, depth + 1);
        }
        if s.group && mode == 1.0 {
            self.outline(s, &m, (w, h));
            self.picture(s, &m, (w, h));
        }
        self.text(s, &m, (w, h));
    }

    /// The paths of a shape with their fill and line.
    fn outline(&mut self, s: &Shape, m: &Matrix, size: (f32, f32)) {
        let d = self.d;
        let (theme_fill, theme_line) = (d.themed_fill(s, self.sheet), d.themed_line(s, self.sheet));
        for g in s.sections.iter().filter(|g| g.0 .0 == "Geometry" && !g.1.gone).map(|g| g.1) {
            let on = |n: &str| g.cells.get(n).is_some_and(|v| v == "1");
            if on("NoShow") {
                continue;
            }
            let mut p = geometry(g, size);
            if let Some(r) = d.num(s, 0, "Rounding").filter(|r| *r > 0.0) {
                p = rounded(&p, r);
            }
            let p = p.transformed(m);
            if p.is_empty() {
                continue;
            }
            let closed = !on("NoFill") && p.verbs.len() > 2;
            let pattern = d.num(s, 1, "FillPattern").unwrap_or(1.0) as i32;
            let line = d.num(s, 0, "LinePattern").unwrap_or(1.0) as i32;
            let (filled, lined) = (closed && pattern != 0, !on("NoLine") && line != 0);
            if !filled && !lined {
                continue;
            }
            let b = p.bounds();
            let (bw, bh) = (b.width(), b.height());
            let o = &mut self.out;
            let _ = write!(o, "<sp><spPr><xfrm><off x=\"{}\" y=\"{}\"/><ext cx=\"{}\" cy=\"{}\"/></xfrm><custGeom><pathLst>", emu(b.x0), emu(b.y0), emu(bw), emu(bh));
            path_xml(o, &p.transformed(&Matrix::translate(-b.x0, -b.y0)), bw, bh, filled);
            o.push_str("</pathLst></custGeom>");
            if filled {
                let seen = |n: &str| 1.0 - d.num(s, 1, n).unwrap_or(0.0).clamp(0.0, 1.0);
                let own = d.cell(s, 1, "FillForegnd").and_then(|v| d.color(v, None));
                let stops: Vec<(f32, [u8; 3], f32)> = match s.sections.get(&("FillGradient".to_string(), 0)) {
                    Some(t) if d.num(s, 1, "FillGradientEnabled") == Some(1.0) => {
                        let of = |r: &Line, n: &str| r.cells.get(n).and_then(|v| v.trim().parse::<f32>().ok());
                        let mut v: Vec<_> = t.rows.values().filter(|r| !r.gone).filter_map(|r| Some((of(r, "GradientStopPosition").unwrap_or(0.0).clamp(0.0, 1.0), d.color(r.cells.get("GradientStopColor")?, None)?, 1.0 - of(r, "GradientStopColorTrans").unwrap_or(0.0).clamp(0.0, 1.0)))).collect();
                        v.sort_by(|a, b| a.0.total_cmp(&b.0));
                        v
                    }
                    _ => Vec::new(),
                };
                if stops.len() > 1 {
                    let kind = match d.num(s, 1, "FillGradientDir").unwrap_or(0.0) as i32 {
                        0 => GradientKind::Linear(-d.num(s, 1, "FillGradientAngle").unwrap_or(0.0).to_degrees()),
                        1 | 8 => GradientKind::Radial(1.0, 1.0),
                        2 | 9 => GradientKind::Radial(0.0, 1.0),
                        4 | 11 => GradientKind::Radial(1.0, 0.0),
                        5 | 12 => GradientKind::Radial(0.0, 0.0),
                        _ => GradientKind::Radial(0.5, 0.5),
                    };
                    gradient_xml(o, &stops, kind);
                } else {
                    match (own, &theme_fill) {
                        (None, Some(Fill::Gradient(g))) => gradient_xml(o, &g.stops, g.kind),
                        (own, t) => {
                            let t = if let Some(Fill::Solid(c, _)) = t { Some(*c) } else { None };
                            let back = d.cell(s, 1, "FillBkgnd").and_then(|v| d.color(v, None)).unwrap_or([255; 3]);
                            fill_xml(o, pattern, own.or(t).unwrap_or([255; 3]), back, seen("FillForegndTrans"), seen("FillBkgndTrans"));
                        }
                    }
                }
            } else {
                o.push_str("<noFill/>");
            }
            if lined {
                let t = theme_line.as_ref();
                let c = d.cell(s, 0, "LineColor").and_then(|v| d.color(v, None)).or(t.map(|p| p.color)).unwrap_or([0; 3]);
                let wide = d.num(s, 0, "LineWeight").map(|w| w * 72.0).or(t.map(|p| p.width)).unwrap_or(0.75).clamp(0.24, 500.0);
                let cap = match d.num(s, 0, "LineCap").unwrap_or(0.0) as i32 {
                    0 => "rnd",
                    1 => "flat",
                    _ => "sq",
                };
                let seen = 1.0 - d.num(s, 0, "LineColorTrans").unwrap_or(0.0).clamp(0.0, 1.0);
                let _ = write!(o, "<ln w=\"{}\" cap=\"{cap}\"><solidFill><srgbClr val=\"{}\"><alpha val=\"{}\"/></srgbClr></solidFill>", emu(wide), hex(c), (seen * 100_000.0) as i64);
                let dash: &[f32] = match line {
                    2 | 16 => &[6.0, 3.0],
                    3 | 10 | 23 => &[1.0, 3.0],
                    4 | 11 => &[6.0, 3.0, 1.0, 3.0],
                    5 | 12 => &[6.0, 3.0, 1.0, 3.0, 1.0, 3.0],
                    6 | 13 => &[6.0, 3.0, 6.0, 3.0, 1.0, 3.0],
                    7 | 14 => &[14.0, 3.0, 6.0, 3.0],
                    8 | 15 => &[14.0, 3.0, 6.0, 3.0, 6.0, 3.0],
                    9 => &[3.0, 2.0],
                    17 => &[11.0, 5.0],
                    18 => &[11.0, 5.0, 2.0, 5.0],
                    19..=22 => &[22.0, 5.0, 8.0, 5.0],
                    _ => &[],
                };
                if !dash.is_empty() {
                    o.push_str("<custDash>");
                    for d in dash.chunks(2) {
                        let _ = write!(o, "<ds d=\"{}\" sp=\"{}\"/>", (d[0] * 100_000.0) as i64, (d[1] * 100_000.0) as i64);
                    }
                    o.push_str("</custDash>");
                }
                o.push_str(if cap == "rnd" { "<round/>" } else { "<miter/>" });
                // Only open paths have ends.
                if !p.verbs.contains(&Verb::Close) {
                    for (tag, n, sz) in [("headEnd", "BeginArrow", "BeginArrowSize"), ("tailEnd", "EndArrow", "EndArrowSize")] {
                        let kind = d.num(s, 0, n).unwrap_or(0.0) as i32;
                        if kind == 0 || kind == 254 {
                            continue;
                        }
                        let k = [0.55f32, 0.75, 1.0, 1.4, 2.0, 3.0, 4.5][d.num(s, 0, sz).unwrap_or(2.0).clamp(0.0, 6.0) as usize];
                        let (path, inside) = line_end(kind, (3.5 * wide.max(0.75) + 2.0) * k);
                        let _ = write!(o, "<{tag} type=\"lines\" d=\"{path}\"");
                        match inside {
                            Inside::Line => drop(write!(o, " fill=\"{}\"", hex(c))),
                            Inside::White => o.push_str(" fill=\"FFFFFF\""),
                            Inside::None => {}
                        }
                        o.push_str("/>");
                    }
                }
                o.push_str("</ln>");
            } else {
                o.push_str("<ln><noFill/></ln>");
            }
            if filled && d.num(s, 1, "ShdwPattern").is_some_and(|p| p > 0.0) {
                let shown = d.num(s, 1, "ShapeShdwShow") != Some(2.0);
                let c = d.cell(s, 1, "ShdwForegnd").and_then(|v| d.color(v, None));
                let off = |n: &str| d.num(s, 1, n).unwrap_or(0.0) * 72.0;
                let (x, y) = (off("ShapeShdwOffsetX"), -off("ShapeShdwOffsetY"));
                let (x, y) = if x == 0.0 && y == 0.0 { (8.5, 8.5) } else { (x, y) };
                if let (Some(c), true) = (c, shown) {
                    let seen = 1.0 - d.num(s, 1, "ShdwForegndTrans").unwrap_or(0.0).clamp(0.0, 1.0);
                    let _ = write!(o, "<effectLst><outerShdw rotWithShape=\"0\" blurRad=\"{}\" dist=\"{}\" dir=\"{}\"><srgbClr val=\"{}\"><alpha val=\"{}\"/></srgbClr></outerShdw></effectLst>", emu(off("ShapeShdwBlur")), emu(x.hypot(y)), (y.atan2(x).to_degrees().rem_euclid(360.0) * 60_000.0) as i64, hex(c), (seen * 100_000.0) as i64);
                }
            }
            o.push_str("</spPr></sp>");
        }
    }

    fn picture(&mut self, s: &Shape, m: &Matrix, (w, h): (f32, f32)) {
        let Some(data) = s.picture.as_ref().filter(|d| super::draw::readable(d)) else { return };
        let id = self.deck.media(data.clone());
        let d = self.d;
        let get = |n: &str, usual: f32| d.num(s, 1, n).unwrap_or(usual);
        let (iw, ih) = (get("ImgWidth", w), get("ImgHeight", h));
        let (ix, iy) = (get("ImgOffsetX", 0.0), get("ImgOffsetY", 0.0));
        // The part of the picture that is in the shape.
        let cut = if iw > 0.0 && ih > 0.0 { [-ix / iw, 1.0 - (h - iy) / ih, 1.0 - (w - ix) / iw, -iy / ih] } else { [0.0; 4] }.map(|c| (c.clamp(-1.0, 0.99) * 100_000.0) as i64);
        let (x, turn, flip) = placed(m, (0.0, 0.0, w, h));
        let _ = write!(self.out, "<pic><blipFill><blip r:embed=\"{id}\"/><srcRect l=\"{}\" t=\"{}\" r=\"{}\" b=\"{}\"/><stretch/></blipFill><spPr><xfrm rot=\"{turn}\" flipV=\"{}\"><off x=\"{}\" y=\"{}\"/><ext cx=\"{}\" cy=\"{}\"/></xfrm><prstGeom prst=\"rect\"/></spPr></pic>", cut[0], cut[1], cut[2], cut[3], flip as u8, x[0], x[1], x[2], x[3]);
    }

    fn text(&mut self, s: &Shape, m: &Matrix, (w, h): (f32, f32)) {
        let d = self.d;
        let t = s.text.iter().flatten().map(|p| match p {
            Piece::Field(i) => Piece::Text(s.fields.get(*i).cloned().unwrap_or_default()),
            p => p.clone(),
        });
        let t: Vec<Piece> = t.collect();
        if !t.iter().any(|p| matches!(p, Piece::Text(t) if !t.trim().is_empty())) {
            return;
        }
        if s.cells.get("HideText").is_some_and(|v| v == "1") {
            return;
        }
        let get = |n: &str, usual: f32| d.num(s, 2, n).unwrap_or(usual);
        // The block of text has a place and a turn of its own in the shape.
        let (tw, th) = (get("TxtWidth", w), get("TxtHeight", h));
        let pin = (get("TxtPinX", w / 2.0), get("TxtPinY", h / 2.0));
        let loc = (get("TxtLocPinX", tw / 2.0), get("TxtLocPinY", th / 2.0));
        let (sin, cos) = get("TxtAngle", 0.0).sin_cos();
        let n = Matrix::translate(-loc.0, -loc.1).concat(&Matrix::new(cos, sin, -sin, cos, 0.0, 0.0)).concat(&Matrix::translate(pin.0, pin.1)).concat(m);
        // Text is never mirrored.
        let (x, turn, _) = placed(&n, (0.0, 0.0, tw, th));
        let pad = ["LeftMargin", "TopMargin", "RightMargin", "BottomMargin"].map(|n| emu(get(n, 0.0556) * 72.0));
        let anchor = match get("VerticalAlign", 1.0) as i32 {
            0 => "t",
            2 => "b",
            _ => "ctr",
        };
        let vert = if get("TextDirection", 0.0) != 0.0 { " vert=\"vert\"" } else { "" };
        let mut body = format!("<bodyPr lIns=\"{}\" tIns=\"{}\" rIns=\"{}\" bIns=\"{}\" anchor=\"{anchor}\"{vert}/>", pad[0], pad[1], pad[2], pad[3]);
        // Behind the lines of the text, not its whole block.
        let back = d.cell(s, 2, "TextBkgnd").and_then(|v| match v.parse::<f32>() {
            Ok(v) if v > 0.0 && v < 255.0 => d.colors.get(v as usize - 1).copied(),
            Ok(_) => None,
            Err(_) => color_of(v),
        });
        let back = back.filter(|_| d.num(s, 2, "TextBkgndTrans").unwrap_or(0.0) < 0.99);
        let (mut ci, mut pi) = (0, 0);
        let mut runs: Vec<(Run, String)> = Vec::new();
        let all: String = t.iter().map(|p| if let Piece::Text(t) = p { t.as_str() } else { "" }).collect();
        // The line end at the very end starts no paragraph.
        let mut left = all.strip_suffix('\n').map_or(all.len(), |t| t.len());
        for p in &t {
            match p {
                Piece::Field(_) => {}
                Piece::Char(i) => ci = *i,
                Piece::Para(i) => pi = *i,
                Piece::Text(t) => {
                    let t = &t[..(0..=t.len().min(left)).rev().find(|i| t.is_char_boundary(*i)).unwrap_or(0)];
                    left -= t.len();
                    let mut r = self.run(s, ci);
                    r.back = back;
                    for (k, line) in t.split('\n').enumerate() {
                        if k > 0 {
                            paragraph(&mut body, &self.lines(s, pi, &r), &std::mem::take(&mut runs), &r);
                        }
                        if !line.is_empty() {
                            runs.push((r.clone(), line.to_string()));
                        }
                    }
                }
            }
        }
        let r = self.run(s, ci);
        paragraph(&mut body, &self.lines(s, pi, &r), &runs, &r);
        let _ = write!(self.out, "<sp><spPr><xfrm rot=\"{turn}\"><off x=\"{}\" y=\"{}\"/><ext cx=\"{}\" cy=\"{}\"/></xfrm><prstGeom prst=\"rect\"/><noFill/><ln><noFill/></ln></spPr><txBody>{body}</txBody></sp>", x[0], x[1], x[2], x[3]);
    }

    fn run(&self, s: &Shape, ix: u32) -> Run {
        let d = self.d;
        let get = |n: &str| d.row(s, "Character", ix, n);
        let num = |n: &str| get(n).and_then(|v| v.trim().parse::<f32>().ok());
        let theme = d.themed_text(s, self.sheet);
        let style = num("Style").map(|v| v as u32).or(theme.map(|t| t.1)).unwrap_or(0);
        let font = match get("Font") {
            Some(f) => match f.trim().parse::<u32>() {
                Ok(i) => d.fonts.get(&i).cloned(),
                Err(_) => Some(f.to_string()).filter(|f| f != "Themed"),
            },
            None => None,
        };
        Run {
            font: font.or_else(|| Some(d.look.theme.font(false, "latin")?.to_string())).unwrap_or_else(|| "Calibri".into()),
            size: (num("Size").unwrap_or(1.0 / 6.0) * 72.0).clamp(1.0, 2000.0),
            bold: style & 1 != 0,
            italic: style & 2 != 0,
            underline: style & 4 != 0,
            strike: num("Strikethru") == Some(1.0),
            color: get("Color").and_then(|v| d.color(v, theme.map(|t| t.0))),
            rise: match num("Pos").unwrap_or(0.0) as i32 {
                1 => 0.33,
                2 => -0.2,
                _ => 0.0,
            },
            spacing: num("Letterspace").unwrap_or(0.0) * 72.0,
            ..Run::default()
        }
    }

    fn lines(&self, s: &Shape, ix: u32, r: &Run) -> Lines {
        let d = self.d;
        let num = |n: &str| d.row(s, "Paragraph", ix, n).and_then(|v| v.trim().parse::<f32>().ok());
        let dist = |n: &str| num(n).unwrap_or(0.0) * 72.0;
        // Below zero it is a share of the usual height.
        let space = num("SpLine").unwrap_or(-1.2);
        let bullet = match num("Bullet").unwrap_or(0.0) as i32 {
            0 => None,
            k => {
                let own = d.row(s, "Paragraph", ix, "BulletStr").filter(|t| !t.is_empty() && *t != "Themed");
                Some(Bullet { text: own.unwrap_or(match k { 2 => "○", 3 => "■", 4 => "□", 5 => "❖", 6 => "➢", 7 => "✓", _ => "•" }).to_string(), number: None, font: String::new(), color: None, size: 1.0 })
            }
        };
        Lines {
            align: match num("HorzAlign").unwrap_or(1.0) as i32 {
                0 => "l",
                2 => "r",
                3 | 4 => "just",
                _ => "ctr",
            },
            left: dist("IndLeft"),
            right: dist("IndRight"),
            first: dist("IndFirst"),
            before: -dist("SpBefore").max(0.0),
            after: -dist("SpAfter").max(0.0),
            line: if space > 0.0 { -(space * 72.0).max(r.size * 0.5) } else { (-space / 1.2).clamp(0.2, 10.0) },
            bullet,
            ..Lines::default()
        }
    }
}

/// The place of a box under a matrix: its unturned corner and size, the turn
/// in DrawingML's units, and whether it is mirrored.
fn placed(m: &Matrix, (x0, y0, x1, y1): (f32, f32, f32, f32)) -> ([i64; 4], i64, bool) {
    let (w, h) = (m.a.hypot(m.b) * (x1 - x0), m.c.hypot(m.d) * (y1 - y0));
    let c = m.transform_xy((x0 + x1) / 2.0, (y0 + y1) / 2.0);
    // The y axis of the page leads up, so what is not mirrored looks so.
    let flip = m.a * m.d - m.b * m.c > 0.0;
    let turn = m.b.atan2(m.a).to_degrees().rem_euclid(360.0);
    ([c.0 - w / 2.0, c.1 - h / 2.0, w, h].map(emu), (turn * 60_000.0) as i64, flip)
}

fn path_xml(s: &mut String, p: &Path, w: f32, h: f32, filled: bool) {
    let k = |v: f32| if v > 0.01 { 100.0 } else { 1.0 };
    let (kx, ky) = (k(w), k(h));
    let side = |v: f32| ((v * 100.0) as i64).max(1);
    let _ = write!(s, "<path evenodd=\"1\" w=\"{}\" h=\"{}\" fill=\"{}\">", side(w), side(h), if filled { "norm" } else { "none" });
    let mut at = 0;
    for v in &p.verbs {
        let (tag, n) = match v {
            Verb::Move => ("moveTo", 1),
            Verb::Line => ("lnTo", 1),
            Verb::Quad => ("quadBezTo", 2),
            Verb::Cubic => ("cubicBezTo", 3),
            Verb::Close => {
                s.push_str("<close/>");
                continue;
            }
        };
        let _ = write!(s, "<{tag}>");
        for q in &p.pts[at..at + n] {
            let _ = write!(s, "<pt x=\"{}\" y=\"{}\"/>", (q.x * kx).round() as i64, (q.y * ky).round() as i64);
        }
        at += n;
        let _ = write!(s, "</{tag}>");
    }
    s.push_str("</path>");
}

/// Fills by their number: 1 is plain, 2 to 24 are hatches and grids, 25 to 40
/// gradients.
fn fill_xml(o: &mut String, pattern: i32, fore: [u8; 3], back: [u8; 3], a: f32, b: f32) {
    let one = |o: &mut String, c: [u8; 3], a: f32| {
        let _ = write!(o, "<srgbClr val=\"{}\"><alpha val=\"{}\"/></srgbClr>", hex(c), (a * 100_000.0) as i64);
    };
    match pattern {
        2..=24 => {
            let lines: &[(f32, f32, f32)] = match pattern {
                2 => &[(45.0, 5.0, 0.7)],
                3 => &[(0.0, 6.0, 0.7), (90.0, 6.0, 0.7)],
                4 => &[(45.0, 6.0, 0.7), (135.0, 6.0, 0.7)],
                5 => &[(135.0, 5.0, 0.7)],
                6 => &[(0.0, 5.0, 0.7)],
                7 => &[(90.0, 5.0, 0.7)],
                8..=12 => &[(45.0, 1.8, 0.9)],
                13 => &[(0.0, 3.0, 1.4)],
                14 => &[(90.0, 3.0, 1.4)],
                15 => &[(135.0, 3.0, 1.4)],
                16 => &[(45.0, 3.0, 1.4)],
                19 => &[(0.0, 3.0, 0.5)],
                20 => &[(90.0, 3.0, 0.5)],
                21 => &[(135.0, 3.0, 0.5)],
                22 => &[(45.0, 3.0, 0.5)],
                23 => &[(0.0, 3.0, 0.5), (90.0, 3.0, 0.5)],
                24 => &[(45.0, 3.0, 0.5), (135.0, 3.0, 0.5)],
                _ => &[(45.0, 2.5, 1.0), (135.0, 2.5, 1.0)],
            };
            o.push_str("<hatch>");
            one(o, fore, a);
            o.push_str("<back>");
            one(o, back, b);
            o.push_str("</back>");
            for l in lines {
                let _ = write!(o, "<line angle=\"{}\" step=\"{}\" w=\"{}\"/>", l.0, l.1, l.2);
            }
            o.push_str("</hatch>");
        }
        25..=40 => {
            let gs = |o: &mut String, p: i64, c: [u8; 3], a: f32| {
                let _ = write!(o, "<gs pos=\"{p}\">");
                one(o, c, a);
                o.push_str("</gs>");
            };
            o.push_str("<gradFill><gsLst>");
            // In the middle the other colour, for those that go both ways.
            if matches!(pattern, 26 | 29) {
                gs(o, 0, back, b);
                gs(o, 50_000, fore, a);
                gs(o, 100_000, back, b);
            } else {
                gs(o, 0, fore, a);
                gs(o, 100_000, back, b);
            }
            o.push_str("</gsLst>");
            let angle = match pattern {
                25 | 26 => 0,
                27 => 180,
                28 | 29 => 90,
                30 => 270,
                31 => 45,
                32 => 135,
                33 => 315,
                34 => 225,
                _ => -1,
            };
            if angle >= 0 {
                let _ = write!(o, "<lin ang=\"{}\"/>", angle * 60_000);
            } else {
                let (l, t) = match pattern {
                    36 => (0, 0),
                    37 => (100_000, 0),
                    38 => (0, 100_000),
                    39 => (100_000, 100_000),
                    _ => (50_000, 50_000),
                };
                let _ = write!(o, "<path path=\"{}\"><fillToRect l=\"{l}\" t=\"{t}\" r=\"{}\" b=\"{}\"/></path>", if pattern == 40 { "circle" } else { "rect" }, 100_000 - l, 100_000 - t);
            }
            o.push_str("</gradFill>");
        }
        _ => {
            o.push_str("<solidFill>");
            one(o, fore, a);
            o.push_str("</solidFill>");
        }
    }
}

enum Inside {
    Line,
    White,
    None,
}

/// The line end with a number, of this length in points; its tip is at the
/// origin and the line comes from the left.
fn line_end(kind: i32, l: f32) -> (String, Inside) {
    let (h, r) = (l / 2.0, l * 0.35);
    let open = |x: f32, y: f32| format!("M{} {} L0 0 L{} {}", -x, y, -x, -y);
    let tri = |x: f32, y: f32| format!("M0 0 L{} {} L{} {} Z", -x, y, -x, -y);
    let stealth = |x: f32, y: f32| format!("M0 0 L{} {} L{} 0 L{} {} Z", -x, y, -x * 0.7, -x, -y);
    let bent = |x: f32, y: f32| format!("M0 0 Q{0} {1} {2} {3} L{2} {4} Q{0} {5} 0 0 Z", -x * 0.6, y * 0.25, -x, y, -y, -y * 0.25);
    let ring = |x: f32, r: f32| format!("M{} 0 A{r} {r} 0 1 0 {} 0 A{r} {r} 0 1 0 {} 0 Z", x - r, x + r, x - r);
    let square = |r: f32| format!("M{0} {0} L{1} {0} L{1} {1} L{0} {1} Z", -r, r);
    let rhomb = |r: f32| format!("M{} 0 L0 {r} L{r} 0 L0 {} Z", -r, -r);
    let bar = |x: f32| format!("M{x} {} L{x} {h}", -h);
    let foot = format!("M0 {} L{} 0 L0 {h}", -h, -l);
    let a = l * 0.4;
    use Inside::*;
    match kind {
        1 => (open(l, l * 0.25), None),
        2 => (tri(l, l * 0.25), Line),
        3 => (open(h, h), None),
        4 => (tri(l * 0.7, h), Line),
        5 => (stealth(l, l * 0.45), Line),
        6 | 8 => (bent(l, h), Line),
        7 => (format!("M{0} {1} Q{2} {3} 0 0 Q{2} {4} {0} {5}", -l, -h, -l * 0.6, -h * 0.25, h * 0.25, h), None),
        9 => (format!("M{0} {a} L{a} {0}", -a), None),
        10 => (ring(0.0, r), Line),
        11 => (square(r), Line),
        12 => (open(l * 0.87, h), None),
        14 => (tri(l, h), White),
        15 => (tri(l, l * 0.25), White),
        16 => (tri(l * 0.7, h), White),
        17 => (stealth(l, l * 0.3), Line),
        18 => (stealth(l, l * 0.45), White),
        19 => (bent(l, h), White),
        20 => (ring(0.0, r), White),
        21 => (square(r), White),
        22 => (rhomb(l * 0.45), Line),
        23 => (format!("M{0} {0} L{a} {a}", -a), None),
        24 => (bar(-h), None),
        25 => (format!("{} {}", bar(-l * 0.4), bar(-l * 0.75)), None),
        26 => (format!("{foot} {}", bar(0.0)), None),
        27 => (foot, None),
        28 => (format!("{foot} {}", bar(-l * 1.3)), None),
        29 | 31 => (format!("{foot} {}", ring(-l - r, r)), White),
        30 => (format!("{} {}", bar(-l * 0.4), ring(-l * 0.4 - r * 1.8, r)), White),
        32..=38 => (rhomb(l * 0.45), White),
        39 => (format!("{} M{2} 0 L{3} {h} L{3} {1} Z", tri(l * 0.7, h), -h, -l * 0.7, -l * 1.4), Line),
        40 => (format!("{} M{2} 0 L{3} {h} L{3} {1} Z", tri(l * 0.7, h), -h, -l * 0.7, -l * 1.4), White),
        41 => (ring(0.0, r * 0.6), Line),
        42 => (ring(-r, r), White),
        43 => (ring(-r, r), Line),
        _ => (tri(l, l * 0.4), Line),
    }
}

fn gradient_xml(o: &mut String, stops: &[(f32, [u8; 3], f32)], kind: GradientKind) {
    o.push_str("<gradFill><gsLst>");
    for (p, c, a) in stops {
        let _ = write!(o, "<gs pos=\"{}\"><srgbClr val=\"{}\"><alpha val=\"{}\"/></srgbClr></gs>", (p * 100_000.0) as i64, hex(*c), (a * 100_000.0) as i64);
    }
    o.push_str("</gsLst>");
    let _ = match kind {
        GradientKind::Linear(a) => write!(o, "<lin ang=\"{}\"/>", (a.rem_euclid(360.0) * 60_000.0) as i64),
        GradientKind::Radial(x, y) => write!(o, "<path path=\"circle\"><fillToRect l=\"{0}\" t=\"{1}\" r=\"{2}\" b=\"{3}\"/></path>", x * 1e5, y * 1e5, (1.0 - x) * 1e5, (1.0 - y) * 1e5),
    };
    o.push_str("</gradFill>");
}

/// A path whose corners between straight lines are arcs of this radius.
fn rounded(p: &Path, r: f32) -> Path {
    let mut out = Path::new();
    let mut at = 0;
    let mut i = 0;
    while i < p.verbs.len() {
        // A run of straight lines from a move on, closed or not.
        let n = p.verbs[i..].iter().skip(1).take_while(|v| **v == Verb::Line).count();
        let closed = p.verbs.get(i + 1 + n) == Some(&Verb::Close);
        let ends = closed || p.verbs.get(i + 1 + n).is_none_or(|v| *v == Verb::Move);
        if p.verbs[i] != Verb::Move || n < 2 || !ends {
            let (v, k) = (p.verbs[i], match p.verbs[i] { Verb::Move | Verb::Line => 1, Verb::Quad => 2, Verb::Cubic => 3, Verb::Close => 0 });
            out.verbs.push(v);
            out.pts.extend_from_slice(&p.pts[at..at + k]);
            (i, at) = (i + 1, at + k);
            continue;
        }
        let mut q = p.pts[at..at + n + 1].to_vec();
        (i, at) = (i + 1 + n + closed as usize, at + n + 1);
        if closed && q.len() > 3 && (q[0].x - q[n].x).hypot(q[0].y - q[n].y) < 1e-4 {
            q.pop();
        }
        let m = q.len();
        for k in 0..m {
            let (a, b, c) = (q[(k + m - 1) % m], q[k], q[(k + 1) % m]);
            let corner = closed || k > 0 && k + 1 < m;
            let (u, v) = ((a.x - b.x, a.y - b.y), (c.x - b.x, c.y - b.y));
            let (lu, lv) = (u.0.hypot(u.1), v.0.hypot(v.1));
            let cos = if lu > 1e-6 && lv > 1e-6 { ((u.0 * v.0 + u.1 * v.1) / (lu * lv)).clamp(-1.0, 1.0) } else { -1.0 };
            let half = cos.acos() / 2.0;
            let to = |out: &mut Path, x: f32, y: f32| if k == 0 { out.move_to(x, y) } else { out.line_to(x, y) };
            if !corner || half < 0.01 || half > std::f32::consts::FRAC_PI_2 - 0.01 {
                to(&mut out, b.x, b.y);
                continue;
            }
            // No arc takes more than half of a side.
            let t = (r / half.tan()).min(lu / 2.0).min(lv / 2.0);
            let turn = std::f32::consts::PI - 2.0 * half;
            let h = t - 4.0 / 3.0 * (turn / 4.0).tan() * t * half.tan();
            let on = |w: (f32, f32), l: f32, t: f32| (b.x + w.0 / l * t, b.y + w.1 / l * t);
            let (s, e, f, g) = (on(u, lu, t), on(v, lv, t), on(u, lu, h), on(v, lv, h));
            to(&mut out, s.0, s.1);
            out.curve_to(f.0, f.1, g.0, g.1, e.0, e.1);
        }
        if closed {
            out.close();
        }
    }
    out
}

/// A value as a field shows it: in its unit (by Visio's numbers; lengths are
/// in inches, angles in radians) and after a format, which is the number of a
/// known one, or a picture like `0.00 u`, or a date's between braces.
pub(super) fn shown(v: f64, unit: u8, form: &str) -> String {
    let form = form.trim();
    let code = form.strip_prefix("esc(").and_then(|f| f.strip_suffix(')')).or_else(|| form.strip_prefix("{<")?.strip_suffix(">}")).unwrap_or(form);
    // The size of the unit, its sign and its name.
    let (size, short, long) = match unit {
        33 => (0.01, "%", "percent"),
        36 => (6_272_640.0, "acre", "acres"),
        37 => (15_500_031.0, "ha", "hectares"),
        43 => (7.0, "ew.", "weeks"),
        44 => (1.0, "ed.", "days"),
        45 => (1.0 / 24.0, "eh.", "hours"),
        46 => (1.0 / 1440.0, "em.", "minutes"),
        47 => (1.0 / 86_400.0, "es.", "seconds"),
        48..=50 => (1.0 / 72.0, "pt", "points"),
        51 => (1.0 / 6.0, "p.", "picas"),
        52..=53 => (0.014_83, "d.", "didots"),
        54 => (0.177_96, "c.", "ciceros"),
        65 | 73 => (1.0, "in", "inches"),
        66 | 67 => (12.0, "ft", "feet"),
        68 | 74 => (63_360.0, "mi", "miles"),
        69 => (1.0 / 2.54, "cm", "centimeters"),
        70 => (1.0 / 25.4, "mm", "millimeters"),
        71 => (1.0 / 0.0254, "m", "meters"),
        72 => (1000.0 / 0.0254, "km", "kilometers"),
        75 => (36.0, "yd", "yards"),
        76 => (72_913.4, "nm.", "nautical miles"),
        80..=82 => (std::f64::consts::PI / 180.0, "deg", "degrees"),
        83 => (1.0, "rad", "radians"),
        84 => (std::f64::consts::PI / 10_800.0, "min.", "minutes"),
        85 => (std::f64::consts::PI / 648_000.0, "sec.", "seconds"),
        _ => (1.0, "", ""),
    };
    let x = v / size;
    let date = |p: &str| super::numfmt::format(&p.replace("tt", "AM/PM").replace("gg", ""), v, false).text;
    let with = |t: String| if short.is_empty() { t } else if short == "%" { t + "%" } else { format!("{t} {short}") };
    // As a whole and a fraction with no larger denominator than this.
    let fraction = |most: i64| -> String {
        let (sign, a) = (if x < 0.0 { "-" } else { "" }, x.abs());
        let best = (1..=most).map(|d| ((a * d as f64).round() as i64, d)).min_by(|p, q| (p.0 as f64 / p.1 as f64 - a).abs().total_cmp(&(q.0 as f64 / q.1 as f64 - a).abs())).unwrap_or((0, 1));
        match (best.0 / best.1, best.0 % best.1) {
            (w, 0) => format!("{sign}{w}"),
            (0, n) => format!("{sign}{n}/{}", best.1),
            (w, n) => format!("{sign}{w} {n}/{}", best.1),
        }
    };
    let feet = |most: i64| -> String {
        let a = v.abs();
        let (mut f, mut i) = ((a / 12.0).floor(), a % 12.0);
        let (mut n, mut d) = ((i.fract() * most as f64).round() as i64, most);
        i = i.floor();
        if n == d {
            (i, n) = (i + 1.0, 0);
        }
        if i >= 12.0 {
            (f, i) = (f + 1.0, 0.0);
        }
        while n > 0 && n % 2 == 0 && d % 2 == 0 {
            (n, d) = (n / 2, d / 2);
        }
        let part = if n > 0 { format!(" {n}/{d}") } else { String::new() };
        format!("{}{f}' {i}{part}\"", if v < 0.0 { "-" } else { "" })
    };
    if let Ok(n) = code.parse::<u32>() {
        return match n {
            0 | 1 | 255.. | 37..=199 => {
                let t = super::numfmt::general((x * 1e4).round() / 1e4);
                if n == 0 { t } else { with(t) }
            }
            2..=9 => {
                let t = format!("{:.*}", (n as usize - 2) / 2, x);
                if n % 2 == 0 { t } else { with(t) }
            }
            10 => feet(1),
            11 => format!("{} rad", super::numfmt::general((v * 1e4).round() / 1e4)),
            12 => format!("{} deg", super::numfmt::general((v.to_degrees() * 1e4).round() / 1e4)),
            13 => feet(8),
            14 => feet(32),
            15 => fraction(9),
            16 => with(fraction(9)),
            17 => fraction(99),
            18 => with(fraction(99)),
            19..=36 | 200..=254 => date(match n {
                21 | 201 => "dddd, MMMM dd, yyyy",
                22 | 203 => "M/d/yy",
                23 => "MM/dd/yy",
                24 => "MMM d, yyyy",
                25 | 202 => "MMMM d, yyyy",
                26 => "d/M/yy",
                27 => "dd/MM/yy",
                28 => "d MMM, yyyy",
                29 => "d MMMM, yyyy",
                204 => "yyyy-MM-dd",
                205 => "d-MMM-yy",
                206 => "M.d.yyyy",
                207 => "MMM. d, yy",
                208 => "d MMMM yyyy",
                209 => "MMMM yy",
                210 => "MMM-yy",
                211 => "M/d/yyyy h:mm tt",
                212 => "M/d/yyyy h:mm:ss tt",
                30 | 31 | 35 | 213 => "h:mm tt",
                32 | 36 => "hh:mm tt",
                214 => "h:mm:ss tt",
                33 | 34 | 215 => "HH:mm",
                216 => "HH:mm:ss",
                _ => "M/d/yyyy",
            }),
        };
    }
    if let Some(p) = form.strip_prefix("{{").and_then(|f| f.strip_suffix("}}")) {
        return date(p);
    }
    if form.is_empty() || form == "@" {
        return super::numfmt::general((x * 1e4).round() / 1e4);
    }
    // `<separator,unit>` may come first; u, uu and U, UUU stand for the unit.
    let (x, short, long, form) = match form.strip_prefix('<').and_then(|f| f.split_once('>')) {
        Some((to, f)) => match to.rsplit_once(',').map_or(to, |t| t.1) {
            "$" => (v, "$", "US dollar", f),
            "%" => (v * 100.0, "%", "percent", f),
            _ => (x, short, long, f),
        },
        None => (x, short, long, form),
    };
    let n = form.chars().filter(|c| *c == 'u' || *c == 'U').count();
    let name = match n {
        1 => short,
        3 if short == "$" => "USD",
        _ => long,
    };
    let code: String = form.chars().filter(|c| *c != 'u' && *c != 'U').collect();
    let t = super::numfmt::format(&code, x, false).text;
    if n == 0 {
        t
    } else if form.trim_start().starts_with(['u', 'U']) {
        format!("{name}{t}")
    } else {
        format!("{t}{name}")
    }
}

/// The path of a geometry section, in the shape's own measures.
fn geometry(g: &Section, (w, h): (f32, f32)) -> Path {
    let mut p = Path::new();
    let mut cur = (0.0f32, 0.0f32);
    let mut start = cur;
    // A spline waits for all of its points: degree, knots, points.
    let mut spline: Option<(usize, Vec<f32>, Vec<(f32, f32)>, f32)> = None;
    let end = |p: &mut Path, s: &mut Option<(usize, Vec<f32>, Vec<(f32, f32)>, f32)>| {
        if let Some((deg, knots, pts, last)) = s.take() {
            nurbs(p, deg, knots, &pts.iter().map(|q| (q.0, q.1, 1.0)).collect::<Vec<_>>(), last);
        }
    };
    for r in g.rows.values().filter(|r| !r.gone) {
        let v = |n: &str| r.cells.get(n).and_then(|v| v.trim().parse::<f32>().ok()).filter(|v| v.is_finite()).unwrap_or(0.0);
        let (x, y) = (v("X"), v("Y"));
        if !matches!(r.kind.as_str(), "SplineKnot") {
            end(&mut p, &mut spline);
        }
        match r.kind.as_str() {
            "MoveTo" | "RelMoveTo" => {
                cur = if r.kind == "MoveTo" { (x, y) } else { (x * w, y * h) };
                start = cur;
                p.move_to(cur.0, cur.1);
                continue;
            }
            "LineTo" => p.line_to(x, y),
            "RelLineTo" => {
                p.line_to(x * w, y * h);
                cur = (x * w, y * h);
                close(&mut p, cur, start);
                continue;
            }
            "ArcTo" => {
                // A is how far the arc bows out.
                let a = v("A");
                let (dx, dy) = (x - cur.0, y - cur.1);
                let d = dx.hypot(dy);
                if a.abs() < 1e-6 || d < 1e-6 {
                    p.line_to(x, y);
                } else {
                    let mid = ((cur.0 + x) / 2.0 + a * dy / d, (cur.1 + y) / 2.0 - a * dx / d);
                    through(&mut p, cur, mid, (x, y), 0.0, 1.0);
                }
            }
            "EllipticalArcTo" => through(&mut p, cur, (v("A"), v("B")), (x, y), v("C"), v("D")),
            "RelEllipticalArcTo" => {
                through(&mut p, cur, (v("A") * w, v("B") * h), (x * w, y * h), v("C"), v("D"));
                cur = (x * w, y * h);
                close(&mut p, cur, start);
                continue;
            }
            "RelCubBezTo" => {
                p.curve_to(v("A") * w, v("B") * h, v("C") * w, v("D") * h, x * w, y * h);
                cur = (x * w, y * h);
                close(&mut p, cur, start);
                continue;
            }
            "RelQuadBezTo" => {
                p.quad_to(v("A") * w, v("B") * h, x * w, y * h);
                cur = (x * w, y * h);
                close(&mut p, cur, start);
                continue;
            }
            "Ellipse" => {
                // Its centre and the ends of two of its radii.
                let (a, b) = ((v("A") - x, v("B") - y), (v("C") - x, v("D") - y));
                let k = 0.552_284_8;
                let at = |s: f32, t: f32| (x + a.0 * s + b.0 * t, y + a.1 * s + b.1 * t);
                let o = at(1.0, 0.0);
                p.move_to(o.0, o.1);
                for (c, d, e) in [((1.0, k), (k, 1.0), (0.0, 1.0)), ((-k, 1.0), (-1.0, k), (-1.0, 0.0)), ((-1.0, -k), (-k, -1.0), (0.0, -1.0)), ((k, -1.0), (1.0, -k), (1.0, 0.0))] {
                    let (c, d, e) = (at(c.0, c.1), at(d.0, d.1), at(e.0, e.1));
                    p.curve_to(c.0, c.1, d.0, d.1, e.0, e.1);
                }
                p.close();
                continue;
            }
            "InfiniteLine" => {
                let (a, b) = (v("A"), v("B"));
                let (dx, dy) = (a - x, b - y);
                let d = dx.hypot(dy).max(1e-6);
                let far = 100.0 / d;
                p.move_to(x - dx * far, y - dy * far);
                p.line_to(x + dx * far, y + dy * far);
                continue;
            }
            "PolylineTo" => {
                let a: Vec<f32> = numbers(r.cells.get("A").or(r.cells.get("E")).map_or("", |v| v));
                let (kx, ky) = (if a.first() == Some(&0.0) { w } else { 1.0 }, if a.get(1) == Some(&0.0) { h } else { 1.0 });
                for q in a.get(2..).unwrap_or(&[]).chunks_exact(2) {
                    p.line_to(q[0] * kx, q[1] * ky);
                }
                p.line_to(x, y);
            }
            "NURBSTo" => {
                // NURBS(last knot, degree, x type, y type, x, y, knot, weight, …)
                let e: Vec<f32> = numbers(r.cells.get("E").map_or("", |v| v));
                if e.len() < 4 {
                    p.line_to(x, y);
                } else {
                    let (kx, ky) = (if e[2] == 0.0 { w } else { 1.0 }, if e[3] == 0.0 { h } else { 1.0 });
                    let mut pts = vec![(cur.0, cur.1, v("D"))];
                    let mut knots = vec![v("C")];
                    for q in e[4..].chunks_exact(4) {
                        pts.push((q[0] * kx, q[1] * ky, q[3]));
                        knots.push(q[2]);
                    }
                    pts.push((x, y, v("B")));
                    knots.push(v("A"));
                    nurbs(&mut p, (e[1] as usize).clamp(1, 25), knots, &pts, e[0]);
                }
            }
            "SplineStart" => {
                // A, B: the second and first knot; C: the last; D: the degree.
                spline = Some(((v("D") as usize).clamp(1, 25), vec![v("B"), v("A")], vec![cur, (x, y)], v("C")));
            }
            "SplineKnot" => {
                if let Some(s) = &mut spline {
                    s.1.push(v("A"));
                    s.2.push((x, y));
                }
            }
            _ => continue,
        }
        cur = (x, y);
        if spline.is_none() {
            close(&mut p, cur, start);
        }
    }
    end(&mut p, &mut spline);
    p
}

/// Closes a path that is back where it began.
fn close(p: &mut Path, at: (f32, f32), start: (f32, f32)) {
    if (at.0 - start.0).abs() < 1e-4 && (at.1 - start.1).abs() < 1e-4 && p.verbs.len() > 2 {
        p.close();
        p.move_to(at.0, at.1);
        // A move that nothing follows is none.
        p.verbs.pop();
        p.pts.pop();
    }
}

/// The numbers in `NAME(a, b, …)`.
fn numbers(v: &str) -> Vec<f32> {
    let v = v.split_once('(').map_or(v, |v| v.1);
    v.trim_end_matches(')').split(',').filter_map(|n| n.trim().parse::<f32>().ok()).filter(|v| v.is_finite()).collect()
}

/// An elliptical arc from `a` through `b` to `c`; the long axis of the
/// ellipse is at the angle `t` and `k` times as long as the other.
fn through(p: &mut Path, a: (f32, f32), b: (f32, f32), c: (f32, f32), t: f32, k: f32) {
    let k = if k.abs() < 1e-6 { 1.0 } else { k.abs() } as f64;
    let (s, o) = (t as f64).sin_cos();
    // Turned and squeezed, the ellipse is a circle.
    let to = |q: (f32, f32)| ((q.0 as f64 * o + q.1 as f64 * s) / k, -q.0 as f64 * s + q.1 as f64 * o);
    let back = |q: (f64, f64)| ((q.0 * k * o - q.1 * s) as f32, (q.0 * k * s + q.1 * o) as f32);
    let (a1, b1, c1) = (to(a), to(b), to(c));
    let d = 2.0 * (a1.0 * (b1.1 - c1.1) + b1.0 * (c1.1 - a1.1) + c1.0 * (a1.1 - b1.1));
    if d.abs() < 1e-12 {
        p.line_to(c.0, c.1);
        return;
    }
    let q = |v: (f64, f64)| v.0 * v.0 + v.1 * v.1;
    let m = ((q(a1) * (b1.1 - c1.1) + q(b1) * (c1.1 - a1.1) + q(c1) * (a1.1 - b1.1)) / d, (q(a1) * (c1.0 - b1.0) + q(b1) * (a1.0 - c1.0) + q(c1) * (b1.0 - a1.0)) / d);
    let r = (a1.0 - m.0).hypot(a1.1 - m.1);
    let angle = |v: (f64, f64)| (v.1 - m.1).atan2(v.0 - m.0);
    let tau = std::f64::consts::TAU;
    let (from, via, end) = (angle(a1), angle(b1), angle(c1));
    let mut sweep = (end - from).rem_euclid(tau);
    if (via - from).rem_euclid(tau) > sweep {
        sweep -= tau;
    }
    let n = (sweep.abs() / (tau / 8.0)).ceil().max(1.0) as usize;
    let step = sweep / n as f64;
    let h = 4.0 / 3.0 * (step / 4.0).tan() * r;
    for i in 0..n {
        let (s0, c0) = (from + step * i as f64).sin_cos();
        let (s1, c1) = (from + step * (i + 1) as f64).sin_cos();
        let u = back((m.0 + r * c0 - h * s0, m.1 + r * s0 + h * c0));
        let v = back((m.0 + r * c1 + h * s1, m.1 + r * s1 - h * c1));
        let e = back((m.0 + r * c1, m.1 + r * s1));
        p.curve_to(u.0, u.1, v.0, v.1, e.0, e.1);
    }
}

/// A curve by its points with their weights, as lines.
fn nurbs(p: &mut Path, degree: usize, mut knots: Vec<f32>, pts: &[(f32, f32, f32)], last: f32) {
    let n = pts.len();
    let degree = degree.min(n.saturating_sub(1)).max(1);
    if n < 2 || n > 20_000 {
        return;
    }
    while knots.len() < n + degree + 1 {
        knots.push(last);
    }
    for i in 1..knots.len() {
        knots[i] = knots[i].max(knots[i - 1]);
    }
    let (a, b) = (knots[degree], knots[n]);
    let steps = (n * 12).clamp(24, 2000);
    if b - a > 1e-9 {
        for i in 1..steps {
            let t = a + (b - a) * i as f32 / steps as f32;
            let k = (degree..n).rev().find(|k| knots[*k] <= t).unwrap_or(degree);
            // De Boor's steps with the weights as a third coordinate.
            let mut q: Vec<[f32; 3]> = (0..=degree).map(|j| pts[k + j - degree]).map(|v| { let w = if v.2 == 0.0 { 1.0 } else { v.2 }; [v.0 * w, v.1 * w, w] }).collect();
            for r in 1..=degree {
                for j in (r..=degree).rev() {
                    let i = k + j - degree;
                    let d = knots[i + degree + 1 - r] - knots[i];
                    let f = if d > 1e-12 { (t - knots[i]) / d } else { 0.0 };
                    for c in 0..3 {
                        q[j][c] = q[j - 1][c] * (1.0 - f) + q[j][c] * f;
                    }
                }
            }
            let v = q[degree];
            if v[2].abs() > 1e-12 {
                p.line_to(v[0] / v[2], v[1] / v[2]);
            }
        }
    }
    let e = pts[n - 1];
    p.line_to(e.0, e.1);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::formats::PagedDocument;

    #[test]
    fn curves_end_where_they_should() {
        let mut p = Path::new();
        p.move_to(1.0, 0.0);
        let s = std::f32::consts::FRAC_1_SQRT_2;
        through(&mut p, (1.0, 0.0), (s, s), (0.0, 1.0), 0.0, 1.0);
        let b = p.bounds();
        assert!((b.x0.abs() < 1e-4) && (b.y1 - 1.0).abs() < 1e-3 && (p.pts.last().unwrap().y - 1.0).abs() < 1e-5, "{p:?}");
        let mut q = Path::new();
        q.move_to(0.0, 0.0);
        nurbs(&mut q, 2, vec![0.0, 0.0, 0.0], &[(0.0, 0.0, 1.0), (1.0, 2.0, 1.0), (2.0, 0.0, 1.0)], 1.0);
        let top = q.pts.iter().map(|p| p.y).fold(0.0, f32::max);
        assert!((top - 1.0).abs() < 0.01, "{top}");
    }

    #[test]
    fn corners_get_round() {
        let mut p = Path::new();
        p.move_to(0.0, 0.0);
        for (x, y) in [(4.0, 0.0), (4.0, 2.0), (0.0, 2.0), (0.0, 0.0)] {
            p.line_to(x, y);
        }
        p.close();
        let r = rounded(&p, 0.5);
        assert_eq!(r.verbs.iter().filter(|v| **v == Verb::Cubic).count(), 4);
        // The middle of an arc is away from its corner by r·(√2 − 1).
        let (a, b, c, d) = (r.pts[0], r.pts[1], r.pts[2], r.pts[3]);
        let mid = ((a.x + 3.0 * b.x + 3.0 * c.x + d.x) / 8.0, (a.y + 3.0 * b.y + 3.0 * c.y + d.y) / 8.0);
        assert!((mid.0.hypot(mid.1) - 0.5 * 0.41421).abs() < 1e-3, "{mid:?}");
    }

    #[test]
    fn a_single_file() {
        let d = r##"<VisioDocument xmlns="http://schemas.microsoft.com/visio/2003/core"><FaceNames><FaceName ID="1" Name="Arial"/></FaceNames>
<StyleSheets><StyleSheet ID="0"><Line><LineWeight>0.01</LineWeight><LineColor>0</LineColor><LinePattern>1</LinePattern></Line><Fill><FillForegnd>1</FillForegnd><FillPattern>1</FillPattern></Fill></StyleSheet></StyleSheets>
<Masters><Master ID="3"><Shapes><Shape ID="5" Type="Shape"><XForm><Width>2</Width><Height>1</Height></XForm><Geom IX="0"><MoveTo IX="1"><X>0</X><Y>0</Y></MoveTo><LineTo IX="2"><X>2</X><Y>0</Y></LineTo><LineTo IX="3"><X>2</X><Y>1</Y></LineTo><LineTo IX="4"><X>0</X><Y>0</Y></LineTo></Geom><Text>from master</Text></Shape></Shapes></Master></Masters>
<Pages><Page ID="0"><PageSheet><PageProps><PageWidth>5</PageWidth><PageHeight>4</PageHeight></PageProps></PageSheet><Shapes><Shape ID="1" Master="3"><XForm><PinX>2</PinX><PinY>2</PinY></XForm></Shape><Shape ID="2" Master="3"><XForm><PinX>4</PinX><PinY>2</PinY></XForm><Char IX="0"><Font>1</Font><Size>0.2</Size></Char><Text><cp IX="0"/>own <fld IX="0">field</fld></Text></Shape></Shapes></Page></Pages></VisioDocument>"##;
        let doc = super::super::slides::open(read(d.as_bytes().to_vec()).unwrap(), "ppt/presentation.xml", "VDX", &Default::default()).unwrap();
        assert_eq!((doc.page_count(), doc.page_size(0)), (1, (360.0, 288.0)));
        let t = doc.page_text(0);
        assert!(t.contains("from master") && t.contains("own field"), "{t}");
    }
}
