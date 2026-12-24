//! Spreadsheets (SpreadsheetML, ECMA-376 part 1, chapter 18), divided into
//! pages as they are printed. Pages are made when they are drawn, so long
//! tables open quickly.

use super::body::Context;
use super::docx::picture;
use super::dom::{is_on, Dom, El};
use super::draw::{draw_line, lost_fonts, text_of, Draw, Pen, Places, Resources};
use super::drawing::{emu, hex, rgb, Colors, Theme, Xfrm};
use super::flow::draw_border;
use super::fonts::Fonts;
use super::formula::{self, Calc, Cells, Content, Criterion, Value};
use super::{locale, numfmt};
use super::package::{Package, Rels};
use super::props::{Border, BorderKind};
use super::text::{Align, CharStyle, Line, LineStyle, Piece, Shaped, Spot, Underline};
use crate::codec::par_map;
use crate::error::{Error, Result};
use crate::formats::{Comment, Field, Flow, Heading, Info, Link, PagedDocument};
use crate::geom::{Matrix, Rect};
use crate::raster::path::Path;
use crate::render::cache::DocCaches;
use crate::render::device::Device;
use std::collections::{BTreeSet, HashMap};
use std::ops::Range;
use std::sync::Arc;

/// Pixels of the screen grid in points.
const PX: f32 = 0.75;
/// Room left and right of a cell's text.
const INSET: f32 = 1.5;

#[derive(Clone, Copy, PartialEq, Debug, Default)]
enum Across {
    #[default]
    General,
    Left,
    Center,
    Right,
    Fill,
    Justify,
    /// Centred over the empty cells that follow.
    Over,
}

#[derive(Clone, Copy, PartialEq, Debug, Default)]
enum Down {
    Top,
    Center,
    #[default]
    Bottom,
    Justify,
}

/// A font as the file gives it.
#[derive(Clone, Debug)]
struct Font {
    name: String,
    size: f32,
    bold: bool,
    italic: bool,
    underline: Option<Underline>,
    strike: bool,
    /// 1 raised, -1 lowered.
    script: i32,
    color: Option<[u8; 3]>,
}

/// Formatting of cells.
#[derive(Clone)]
struct Style {
    font: Font,
    face: Arc<CharStyle>,
    fill: Option<[u8; 3]>,
    /// Top, right, bottom, left, falling and rising diagonal.
    borders: [Option<Border>; 6],
    across: Across,
    down: Down,
    wrap: bool,
    shrink: bool,
    indent: f32,
    /// More room before the text, in points.
    margin: f32,
    /// Between the edges and the text: top, right, bottom, left.
    pad: [f32; 4],
    turn: i32,
    format: Arc<str>,
}

/// The usual room around text.
const PAD: [f32; 4] = [0.5, INSET, 0.5, INSET];

#[derive(Default, Clone)]
struct CellData {
    col: u32,
    style: u32,
    value: Value,
    /// Text in several fonts.
    rich: Option<Arc<Vec<(Arc<CharStyle>, String)>>>,
    /// What a number showed when the document was saved.
    shown: Option<Arc<str>>,
}

struct Row {
    index: u32,
    cells: Vec<CellData>,
}

/// What a conditional format changes.
#[derive(Clone, Default)]
struct Change {
    fill: Option<[u8; 3]>,
    color: Option<[u8; 3]>,
    bold: Option<bool>,
    italic: Option<bool>,
    strike: Option<bool>,
    underline: Option<Underline>,
    borders: [Option<Border>; 4],
    /// Share of the cell's width and colour of a bar.
    bar: Option<(f32, [u8; 3])>,
    icon: Option<(u8, u8, bool)>,
    hide_value: bool,
}

struct Sheet {
    name: String,
    /// Left edges of columns and top edges of rows, in points.
    xs: Edges,
    ys: Edges,
    rows: Vec<Row>,
    col_styles: Vec<(u32, u32, u32)>,
    merges: Merges,
    changes: HashMap<(u32, u32), Change>,
    drawings: Vec<(Rect, Vec<Draw>)>,
    setup: Setup,
    zeros: bool,
    /// Cells that are links.
    links: Vec<([u32; 4], Arc<str>)>,
    comments: Vec<((u32, u32), Arc<Comment>)>,
}

struct Setup {
    size: (f32, f32),
    /// Top, right, bottom, left, header, footer.
    margin: [f32; 6],
    scale: f32,
    center: (bool, bool),
    grid: bool,
    headings: bool,
    /// Header and footer: first page, even pages, others.
    header: [Option<String>; 3],
    footer: [Option<String>; 3],
    first_number: Option<i32>,
}

/// Merged cells (first row and column, last row and column), by the rows
/// they cover.
#[derive(Default)]
struct Merges {
    by_row: HashMap<u32, Vec<[u32; 4]>>,
    /// Those over very many rows.
    tall: Vec<[u32; 4]>,
}

impl Merges {
    fn new(list: &[[u32; 4]]) -> Merges {
        let mut m = Merges::default();
        for a in list {
            if a[2] - a[0] > 1000 {
                m.tall.push(*a);
            } else {
                (a[0]..=a[2]).for_each(|r| m.by_row.entry(r).or_default().push(*a));
            }
        }
        m
    }

    fn at(&self, r: u32, c: u32) -> Option<&[u32; 4]> {
        let row = self.by_row.get(&r).into_iter().flatten();
        row.chain(&self.tall).find(|m| (m[0]..=m[2]).contains(&r) && (m[1]..=m[3]).contains(&c))
    }
}

/// Positions along the rows or the columns of a sheet: those that differ
/// from the usual size, so that a million rows cost nothing.
struct Edges {
    usual: f32,
    /// Sizes of single ones, by index.
    own: Vec<(u32, f32)>,
    /// Sum of the differences before each of them.
    sums: Vec<f32>,
}

impl Edges {
    fn new(usual: f32, mut own: Vec<(u32, f32)>) -> Edges {
        own.sort_by_key(|o| o.0);
        own.dedup_by_key(|o| o.0);
        let mut t = 0.0;
        let sums = own
            .iter()
            .map(|o| {
                let s = t;
                t += o.1 - usual;
                s
            })
            .chain([0.0])
            .collect::<Vec<f32>>();
        let mut e = Edges { usual, own, sums };
        *e.sums.last_mut().unwrap() = t;
        e
    }

    fn size(&self, i: u32) -> f32 {
        self.own.binary_search_by_key(&i, |o| o.0).map_or(self.usual, |k| self.own[k].1)
    }

    /// Where number `i` starts.
    fn at(&self, i: u32) -> f32 {
        let k = self.own.partition_point(|o| o.0 < i);
        i as f32 * self.usual + self.sums[k]
    }
}

struct PageSpec {
    sheet: usize,
    rows: Range<u32>,
    cols: Range<u32>,
    /// Rows and columns repeated on every page.
    title_rows: Range<u32>,
    title_cols: Range<u32>,
    number: i32,
    first: bool,
    /// A chart on a sheet of its own.
    whole: Option<usize>,
}

pub struct Workbook {
    kind: &'static str,
    sheets: Vec<Sheet>,
    styles: Vec<Style>,
    pages: Vec<PageSpec>,
    /// Width of a digit in the usual font, and that font.
    digit: f32,
    usual: Arc<CharStyle>,
    base1904: bool,
    res: Resources,
    /// Where each sheet starts.
    places: Places,
    outline: bool,
    /// Form fields were asked for.
    fields: bool,
}

// --- reading ---------------------------------------------------------------

const INDEXED: [u32; 64] = [
    0x000000, 0xFFFFFF, 0xFF0000, 0x00FF00, 0x0000FF, 0xFFFF00, 0xFF00FF, 0x00FFFF, 0x000000, 0xFFFFFF, 0xFF0000, 0x00FF00, 0x0000FF, 0xFFFF00, 0xFF00FF, 0x00FFFF, 0x800000, 0x008000, 0x000080, 0x808000,
    0x800080, 0x008080, 0xC0C0C0, 0x808080, 0x9999FF, 0x993366, 0xFFFFCC, 0xCCFFFF, 0x660066, 0xFF8080, 0x0066CC, 0xCCCCFF, 0x000080, 0xFF00FF, 0xFFFF00, 0x00FFFF, 0x800080, 0x800000, 0x008080, 0x0000FF,
    0x00CCFF, 0xCCFFFF, 0xCCFFCC, 0xFFFF99, 0x99CCFF, 0xFF99CC, 0xCC99FF, 0xFFCC99, 0x3366FF, 0x33CCCC, 0x99CC00, 0xFFCC00, 0xFF9900, 0xFF6600, 0x666699, 0x969696, 0x003366, 0x339966, 0x003300, 0x333300,
    0x993300, 0x993366, 0x333399, 0x333333,
];

struct Palette<'a> {
    theme: &'a Theme,
    indexed: Vec<[u8; 3]>,
}

impl Palette<'_> {
    fn color(&self, e: Option<El>) -> Option<[u8; 3]> {
        let e = e?;
        let c = if let Some(v) = e.attr("rgb") {
            hex(v)?
        } else if let Some(t) = e.num::<usize>("theme") {
            let n = ["lt1", "dk1", "lt2", "dk2", "accent1", "accent2", "accent3", "accent4", "accent5", "accent6", "hlink", "folHlink"].get(t)?;
            self.theme.color(n)?
        } else if let Some(i) = e.num::<usize>("indexed") {
            *self.indexed.get(i)?
        } else {
            return None;
        };
        let t = e.num::<f32>("tint").unwrap_or(0.0);
        Some(if t == 0.0 { c } else { super::drawing::lighter(c, t) })
    }
}

fn flag(e: Option<El>) -> bool {
    e.is_some_and(|e| e.attr("val").is_none_or(is_on))
}

fn read_font(e: El, p: &Palette, base: &Font) -> Font {
    let mut f = Font { color: None, bold: false, italic: false, underline: None, strike: false, script: 0, ..base.clone() };
    for k in e.elements() {
        match k.name() {
            "name" | "rFont" => f.name = k.attr_text("val").unwrap_or_default().into_owned(),
            "sz" => f.size = k.num::<f32>("val").unwrap_or(11.0).clamp(1.0, 500.0),
            "b" => f.bold = flag(Some(k)),
            "i" => f.italic = flag(Some(k)),
            "strike" => f.strike = flag(Some(k)),
            "u" => {
                f.underline = match k.attr("val") {
                    Some("none") => None,
                    Some("double" | "doubleAccounting") => Some(Underline::Double),
                    _ => Some(Underline::Single),
                }
            }
            "vertAlign" => {
                f.script = match k.attr("val") {
                    Some("superscript") => 1,
                    Some("subscript") => -1,
                    _ => 0,
                }
            }
            "color" => f.color = p.color(Some(k)),
            _ => {}
        }
    }
    f
}

fn char_style(fonts: &Fonts, f: &Font) -> Arc<CharStyle> {
    let mut s = CharStyle::plain(fonts, &f.name, if f.script != 0 { f.size * 0.66 } else { f.size });
    let face = fonts.face(&f.name, f.bold, f.italic);
    (s.face, s.east, s.complex) = (face.clone(), face.clone(), face);
    s.color = f.color.unwrap_or([0; 3]);
    s.underline = f.underline;
    s.strike = f.strike as u8;
    s.rise = f.script as f32 * f.size * if f.script > 0 { 0.33 } else { 0.14 };
    if matches!(f.name.to_lowercase().as_str(), "symbol" | "wingdings" | "wingdings 2" | "wingdings 3" | "webdings") {
        s.symbol = Some(f.name.as_str().into());
    }
    Arc::new(s)
}

fn read_border(e: Option<El>, p: &Palette) -> Option<Border> {
    let e = e?;
    let (usual, kind) = match e.attr("style")? {
        "hair" => (0.25, BorderKind::Dotted),
        "thin" => (0.6, BorderKind::Single),
        "dotted" => (0.6, BorderKind::Dotted),
        "dashed" | "dashDot" | "dashDotDot" => (0.6, BorderKind::Dashed),
        "medium" => (1.5, BorderKind::Single),
        "mediumDashed" | "mediumDashDot" | "mediumDashDotDot" | "slantDashDot" => (1.5, BorderKind::Dashed),
        "thick" => (2.25, BorderKind::Single),
        "double" => (0.6, BorderKind::Double),
        _ => return None,
    };
    // In points, where another format has widths of its own.
    let width = e.num("points").unwrap_or(usual);
    Some(Border { width, kind, color: p.color(e.child("color")).unwrap_or([0; 3]), space: 0.0 })
}

fn read_fill(e: El, p: &Palette, differs: bool) -> Option<[u8; 3]> {
    if let Some(g) = e.child("gradientFill") {
        // The mean of a gradient's ends.
        let c: Vec<[u8; 3]> = g.elements().filter_map(|s| p.color(s.child("color"))).collect();
        let (a, b) = (c.first()?, c.last()?);
        return Some(std::array::from_fn(|i| ((a[i] as u16 + b[i] as u16) / 2) as u8));
    }
    let f = e.child("patternFill")?;
    let (fg, bg) = (p.color(f.child("fgColor")), p.color(f.child("bgColor")));
    match f.attr("patternType") {
        // Differences give a solid colour as background.
        None | Some("solid") if differs => bg.or(fg),
        None | Some("none") => None,
        Some("solid") => fg.or(Some([255; 3])),
        Some(k) => {
            let share = match k {
                "gray125" => 0.125,
                "gray0625" => 0.0625,
                "lightGray" | "lightGrid" | "lightTrellis" => 0.25,
                "darkGray" | "darkGrid" | "darkTrellis" => 0.75,
                "mediumGray" => 0.5,
                _ => 0.3,
            };
            let (fg, bg) = (fg.unwrap_or([0; 3]), bg.unwrap_or([255; 3]));
            Some(std::array::from_fn(|i| (bg[i] as f32 + (fg[i] as f32 - bg[i] as f32) * share) as u8))
        }
    }
}

fn read_change(d: El, p: &Palette, base: &Font) -> Change {
    let mut c = Change::default();
    if let Some(f) = d.child("font") {
        let g = read_font(f, p, base);
        (c.color, c.underline) = (g.color, g.underline);
        c.bold = f.child("b").map(|_| g.bold);
        c.italic = f.child("i").map(|_| g.italic);
        c.strike = f.child("strike").map(|_| g.strike);
    }
    c.fill = d.child("fill").and_then(|f| read_fill(f, p, true));
    if let Some(b) = d.child("border") {
        c.borders = ["top", "right", "bottom", "left"].map(|n| read_border(b.child(n), p));
    }
    c
}

/// Row and column of `B7`.
fn cell_ref(s: &str) -> Option<(u32, u32)> {
    let s = s.trim().trim_start_matches('$');
    let n = s.find(|c: char| !c.is_ascii_alphabetic())?;
    let col = s[..n].bytes().try_fold(0u32, |a, c| a.checked_mul(26)?.checked_add((c.to_ascii_uppercase() - b'A') as u32 + 1))?;
    let row: u32 = s[n..].trim_start_matches('$').parse().ok()?;
    (n > 0 && n <= 3 && row > 0 && row <= 1 << 21).then(|| (row - 1, col - 1))
}

/// `A1:C5`, as first row and column, last row and column.
fn area_ref(s: &str) -> Option<[u32; 4]> {
    let (a, b) = s.split_once(':').unwrap_or((s, s));
    let ((r0, c0), (r1, c1)) = (cell_ref(a)?, cell_ref(b)?);
    Some([r0.min(r1), c0.min(c1), r0.max(r1), c0.max(c1)])
}

/// Formulas and values of all sheets, for working out what is missing.
struct Book {
    names: Vec<String>,
    sheets: Vec<SheetCells>,
    defined: HashMap<String, String>,
    base1904: bool,
}

#[derive(Default)]
struct SheetCells {
    /// Column, value, and whether a formula stands in for it.
    rows: Vec<Vec<(u32, Value, bool)>>,
    row_of: HashMap<u32, usize>,
    /// Formulas as text, kept for the cells.
    formulas: HashMap<(u32, u32), (String, i64, i64)>,
    extent: (u32, u32),
}

impl Cells for Book {
    fn sheet(&self, name: &str) -> Option<usize> {
        self.names.iter().position(|n| n.eq_ignore_ascii_case(name))
    }
    fn cell(&self, sheet: usize, row: u32, col: u32) -> Content<'_> {
        let Some(s) = self.sheets.get(sheet) else { return Content::Value(Value::Error("#REF!")) };
        let found = s.row_of.get(&row).and_then(|r| s.rows[*r].binary_search_by_key(&col, |c| c.0).ok().map(|i| &s.rows[*r][i]));
        match found {
            Some((_, Value::Empty, true)) => match s.formulas.get(&(row, col)) {
                Some((f, dr, dc)) => Content::Formula(f, *dr, *dc),
                None => Content::Value(Value::Empty),
            },
            Some((_, v, _)) => Content::Value(v.clone()),
            None => Content::Value(Value::Empty),
        }
    }
    fn extent(&self, sheet: usize) -> (u32, u32) {
        self.sheets.get(sheet).map_or((0, 0), |s| s.extent)
    }
    fn name(&self, name: &str) -> Option<&str> {
        self.defined.get(&name.to_lowercase()).map(|s| s.as_str())
    }
    fn base1904(&self) -> bool {
        self.base1904
    }
}

type Rich = Option<Arc<Vec<(Arc<CharStyle>, String)>>>;

/// A string item: its text, and its runs when they are formatted.
fn read_string(e: El, p: &Palette, fonts: &Fonts, base: &Font) -> (Arc<str>, Rich) {
    let mut text = String::new();
    let mut runs: Vec<(Option<El>, String)> = Vec::new();
    for k in e.elements() {
        match k.name() {
            "t" => k.push_text(&mut text),
            "r" => {
                let t = k.child("t").map(|t| t.text()).unwrap_or_default();
                text.push_str(&t);
                runs.push((k.child("rPr"), t));
            }
            _ => {}
        }
    }
    if text.contains("_x") {
        text = unescape_x(&text);
    }
    let rich = runs.iter().any(|r| r.0.is_some()).then(|| Arc::new(runs.into_iter().map(|(r, t)| (char_style(fonts, &r.map_or_else(|| base.clone(), |r| read_font(r, p, base))), unescape_x(&t))).collect()));
    (text.into(), rich)
}

/// Characters written as `_x000D_`.
fn unescape_x(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(i) = rest.find("_x") {
        out.push_str(&rest[..i]);
        let code = rest.get(i + 2..i + 6).filter(|_| rest.as_bytes().get(i + 6) == Some(&b'_')).and_then(|h| u32::from_str_radix(h, 16).ok()).and_then(char::from_u32);
        match code {
            Some(c) => {
                out.push(c);
                rest = &rest[i + 7..];
            }
            None => {
                out.push_str("_x");
                rest = &rest[i + 2..];
            }
        }
    }
    out.push_str(rest);
    out
}

/// Opens a workbook; `kind` is the name of its format.
pub fn open(package: Package, main: &str, kind: &'static str, asked: &Flow) -> Result<Box<dyn PagedDocument>> {
    let dom = package.xml(main).ok_or_else(|| Error::Syntax("no workbook part".into()))?;
    let rels = package.rels(main);
    let root = dom.root();
    let theme = Theme::parse(rels.of_kind("theme").and_then(|p| package.part(p)));
    let place = locale::find(&asked.locale);
    let mut fonts = Fonts::new();
    fonts.place = place;
    fonts.kinds(package.xml("fonts.xml"));
    let base1904 = root.child("workbookPr").and_then(|p| p.flag("date1904")).unwrap_or(false);

    // Styles.
    let styles_dom = rels.of_kind("styles").and_then(|p| package.xml(p));
    let st = styles_dom.as_ref().map(|d| d.root());
    let mut indexed: Vec<[u8; 3]> = INDEXED.iter().map(|c| rgb(*c)).collect();
    for (i, c) in st.and_then(|s| s.at(&["colors", "indexedColors"])).into_iter().flat_map(|c| c.elements()).enumerate() {
        if let (Some(slot), Some(v)) = (indexed.get_mut(i), c.attr("rgb").and_then(hex)) {
            *slot = v;
        }
    }
    indexed.extend([[0; 3], [255; 3]]);
    let palette = Palette { theme: &theme, indexed };
    let plain = Font { name: "Calibri".into(), size: 11.0, bold: false, italic: false, underline: None, strike: false, script: 0, color: None };
    let list = |n: &str| st.and_then(|s| s.child(n)).into_iter().flat_map(|l| l.elements());
    let font_list: Vec<Font> = list("fonts").map(|f| read_font(f, &palette, &plain)).collect();
    let fills: Vec<Option<[u8; 3]>> = list("fills").map(|f| read_fill(f, &palette, false)).collect();
    let borders: Vec<[Option<Border>; 6]> = list("borders")
        .map(|b| {
            let side = |a: &str, z: &str| read_border(b.child(a).or_else(|| b.child(z)), &palette);
            let diagonal = read_border(b.child("diagonal"), &palette);
            [side("top", "top"), side("right", "end"), side("bottom", "bottom"), side("left", "start"), diagonal.filter(|_| b.flag("diagonalDown") == Some(true)), diagonal.filter(|_| b.flag("diagonalUp") == Some(true))]
        })
        .collect();
    let codes: HashMap<u32, Arc<str>> = list("numFmts").filter_map(|n| Some((n.num("numFmtId")?, n.attr_text("formatCode")?.as_ref().into()))).collect();
    let default_font = font_list.first().cloned().unwrap_or(plain);
    let usual = char_style(&fonts, &default_font);
    let mut styles: Vec<Style> = list("cellXfs")
        .map(|x| {
            let font = x.num::<usize>("fontId").and_then(|i| font_list.get(i)).cloned().unwrap_or_else(|| default_font.clone());
            let id = x.num::<u32>("numFmtId").unwrap_or(0);
            let a = x.child("alignment");
            let get = |n: &str| a.and_then(|a| a.attr(n));
            let exact = x.child("exact");
            let points = |n: &str, d: f32| exact.and_then(|e| e.num(n)).unwrap_or(d);
            Style {
                margin: points("margin", 0.0),
                pad: [points("top", PAD[0]), points("right", PAD[1]), points("bottom", PAD[2]), points("left", PAD[3])],
                face: char_style(&fonts, &font),
                font,
                fill: x.num::<usize>("fillId").and_then(|i| fills.get(i)).copied().flatten(),
                borders: x.num::<usize>("borderId").and_then(|i| borders.get(i)).copied().unwrap_or_default(),
                across: match get("horizontal") {
                    Some("left") => Across::Left,
                    Some("center") => Across::Center,
                    Some("right") => Across::Right,
                    Some("fill") => Across::Fill,
                    Some("justify" | "distributed") => Across::Justify,
                    Some("centerContinuous") => Across::Over,
                    _ => Across::General,
                },
                down: match get("vertical") {
                    Some("top") => Down::Top,
                    Some("center") => Down::Center,
                    Some("justify" | "distributed") => Down::Justify,
                    _ => Down::Bottom,
                },
                wrap: get("wrapText").is_some_and(is_on) || matches!(get("horizontal"), Some("justify" | "distributed")),
                shrink: get("shrinkToFit").is_some_and(is_on),
                indent: get("indent").and_then(|v| v.parse::<f32>().ok()).unwrap_or(0.0).clamp(0.0, 250.0),
                turn: get("textRotation").and_then(|v| v.parse().ok()).unwrap_or(0),
                format: codes.get(&id).cloned().unwrap_or_else(|| place.and_then(|l| l.builtin(id)).map_or_else(|| numfmt::builtin(id).into(), |f| f.into())),
            }
        })
        .collect();
    if styles.is_empty() {
        styles.push(Style { face: usual.clone(), font: default_font.clone(), fill: None, borders: [None; 6], across: Across::General, down: Down::Bottom, wrap: false, shrink: false, indent: 0.0, margin: 0.0, pad: PAD, turn: 0, format: "General".into() });
    }
    let dxfs: Vec<Change> = list("dxfs").map(|d| read_change(d, &palette, &default_font)).collect();
    let digit_px = (usual.face.glyph('0').map_or(0.5, |g| g.1) * default_font.size * 96.0 / 72.0).round().max(1.0);

    let strings: Vec<(Arc<str>, Rich)> = match rels.of_kind("sharedStrings").and_then(|p| package.xml(p)) {
        Some(d) => {
            let items: Vec<El> = d.root().elements().filter(|e| e.name() == "si").collect();
            let chunks: Vec<&[El]> = items.chunks(512).collect();
            par_map(&chunks, |c| c.iter().map(|e| read_string(*e, &palette, &fonts, &default_font)).collect::<Vec<_>>()).into_iter().flatten().collect()
        }
        None => Vec::new(),
    };

    // Sheets: first their cells, for formulas reach across them.
    let listed: Vec<(String, Arc<str>, bool)> = root
        .child("sheets")
        .into_iter()
        .flat_map(|s| s.elements())
        .filter_map(|s| Some((s.attr_text("name")?.into_owned(), rels.part(s.rel("id"))?.clone(), !matches!(s.attr("state"), Some("hidden" | "veryHidden")))))
        .collect();
    let doms: Vec<Option<Dom>> = par_map(&listed, |l| package.xml(&l.1));
    let mut book = Book { names: listed.iter().map(|l| l.0.clone()).collect(), sheets: Vec::new(), defined: HashMap::new(), base1904 };
    let mut print: HashMap<(usize, bool), String> = HashMap::new();
    for d in root.child("definedNames").into_iter().flat_map(|d| d.elements()) {
        let Some(n) = d.attr_text("name") else { continue };
        match (n.as_ref(), d.num::<usize>("localSheetId")) {
            ("_xlnm.Print_Area", Some(i)) => print.insert((i, false), d.text()),
            ("_xlnm.Print_Titles", Some(i)) => print.insert((i, true), d.text()),
            _ => book.defined.insert(n.to_lowercase(), d.text()),
        };
    }
    let read: Vec<(SheetCells, Vec<Row>)> = par_map(&doms, |d| d.as_ref().map(|d| read_cells(d.root(), &strings, &palette, &fonts, &default_font)).unwrap_or_default());
    let mut all_rows = Vec::new();
    for (c, r) in read {
        book.sheets.push(c);
        all_rows.push(r);
    }
    // Formulas saved without a result.
    if book.sheets.iter().any(|s| !s.formulas.is_empty()) {
        let calc = Calc::new(&book);
        for (i, rows) in all_rows.iter_mut().enumerate() {
            let open = &book.sheets[i].formulas;
            if open.is_empty() {
                continue;
            }
            for r in rows.iter_mut() {
                crate::util::stop::check();
                for c in r.cells.iter_mut().filter(|c| c.value == Value::Empty) {
                    if open.contains_key(&(r.index, c.col)) {
                        c.value = calc.value(i, r.index, c.col);
                    }
                }
            }
        }
    }

    let colors = Colors::plain(&theme);
    let jobs: Vec<(usize, Vec<Row>)> = all_rows.into_iter().enumerate().collect();
    let jobs: Vec<std::sync::Mutex<Option<(usize, Vec<Row>)>>> = jobs.into_iter().map(|j| std::sync::Mutex::new(Some(j))).collect();
    let people: HashMap<String, String> = rels.of_kind("person").filter(|_| asked.comments).and_then(|p| package.xml(p)).map(|d| d.root().elements().filter_map(|a| Some((a.attr("id")?.to_string(), a.attr_text("displayName")?.into_owned()))).collect()).unwrap_or_default();
    let made: Vec<Option<(Sheet, Vec<PageSpec>)>> = par_map(&jobs, |j| {
        let (i, rows) = j.lock().unwrap().take()?;
        let d = doms[i].as_ref()?;
        if !listed[i].2 && !asked.whole_sheets {
            return None;
        }
        let cx = SheetContext { package: &package, fonts: &fonts, colors, palette: &palette, dxfs: &dxfs, styles: &styles, digit_px, usual: &usual, book: &book, index: i, asked, people: &people };
        cx.sheet(d.root(), &listed[i].1, &listed[i].0, rows, print.get(&(i, false)).map(|s| s.as_str()).filter(|_| !asked.whole_sheets), print.get(&(i, true)).map(|s| s.as_str()).filter(|_| !asked.whole_sheets))
    });
    let mut sheets = Vec::new();
    let mut pages: Vec<PageSpec> = Vec::new();
    for (s, p) in made.into_iter().flatten() {
        let next = pages.last().map_or(1, |p| p.number + 1);
        let from = s.setup.first_number.unwrap_or(next);
        for (k, mut p) in p.into_iter().enumerate() {
            p.sheet = sheets.len();
            p.number = from + k as i32;
            p.first = k == 0;
            pages.push(p);
        }
        sheets.push(s);
    }
    if pages.is_empty() {
        // A workbook with nothing in it is one empty page.
        if sheets.is_empty() {
            return Err(Error::Syntax("workbook without sheets".into()));
        }
        pages.push(PageSpec { sheet: 0, rows: 0..0, cols: 0..0, title_rows: 0..0, title_cols: 0..0, number: 1, first: true, whole: None });
    }
    drop(book);
    drop((doms, styles_dom, dom));
    let starts: Vec<Vec<Draw>> = pages
        .iter()
        .enumerate()
        .map(|(i, p)| {
            if i > 0 && pages[i - 1].sheet == p.sheet {
                return Vec::new();
            }
            let name: Arc<str> = sheets[p.sheet].name.as_str().into();
            [Spot::Name(name.clone()), Spot::Heading(1, name)].map(|spot| Draw::Spot { y: 0.0, spot }).into()
        })
        .collect();
    let places = Places::new(starts.iter().map(|s| &s[..]));
    Ok(Box::new(Workbook { kind, sheets, styles, pages, places, outline: !asked.no_outline, fields: asked.fields, digit: digit_px * PX, usual, base1904, res: Resources::new(package, fonts) }))
}

/// Reads the rows of a sheet, with formulas for the cells without values.
fn read_cells(ws: El, strings: &[(Arc<str>, Rich)], p: &Palette, fonts: &Fonts, base: &Font) -> (SheetCells, Vec<Row>) {
    let mut out = SheetCells::default();
    // Formulas that other cells share, with their place.
    let mut shared: HashMap<&str, (String, u32, u32)> = HashMap::new();
    let mut rows: Vec<Row> = Vec::new();
    let mut next_row = 0u32;
    for r in ws.child("sheetData").into_iter().flat_map(|d| d.elements()) {
        let index = r.num::<u32>("r").map_or(next_row, |v| v.saturating_sub(1)).min(1 << 21);
        next_row = index + 1;
        let mut cells: Vec<CellData> = Vec::new();
        let mut known: Vec<(u32, Value, bool)> = Vec::new();
        let mut next_col = 0u32;
        for c in r.elements() {
            let col = c.attr("r").and_then(cell_ref).map_or(next_col, |r| r.1);
            next_col = col + 1;
            let style = c.num::<u32>("s").unwrap_or(0);
            let v = c.child("v").map(|v| v.text()).filter(|v| !v.is_empty());
            let f = c.child("f");
            let mut rich = None;
            let value = match (c.attr("t"), v) {
                (Some("s"), Some(v)) => match v.trim().parse::<usize>().ok().and_then(|i| strings.get(i)) {
                    Some((t, r)) => {
                        rich = r.clone();
                        Value::Text(t.clone())
                    }
                    None => Value::Empty,
                },
                (Some("inlineStr"), _) => match c.child("is") {
                    Some(s) => {
                        let (t, r) = read_string(s, p, fonts, base);
                        rich = r;
                        Value::Text(t)
                    }
                    None => Value::Empty,
                },
                (Some("str"), Some(v)) => Value::Text(v.into()),
                (Some("str"), None) if f.is_some() => Value::Text("".into()),
                (Some("b"), Some(v)) => Value::Bool(is_on(v.trim())),
                (Some("e"), Some(v)) => Value::Error(formula::error_code(v.trim())),
                (Some("d"), Some(v)) => Value::Text(v.into()),
                (_, Some(v)) => v.trim().parse().map(Value::Num).unwrap_or(Value::Text(v.into())),
                _ => Value::Empty,
            };
            let mut open = false;
            if let Some(f) = f {
                let text = f.text();
                let si = f.attr("si").filter(|_| f.attr("t") == Some("shared"));
                if let (Some(si), false) = (si, text.is_empty()) {
                    shared.insert(si, (text.clone(), index, col));
                }
                if value == Value::Empty {
                    let own = if !text.is_empty() { Some((text, 0, 0)) } else { si.and_then(|s| shared.get(s)).map(|(t, r, c)| (t.clone(), index as i64 - *r as i64, col as i64 - *c as i64)) };
                    if let Some(o) = own {
                        out.formulas.insert((index, col), o);
                        open = true;
                    }
                }
            }
            if value != Value::Empty || open {
                out.extent = (out.extent.0.max(index), out.extent.1.max(col));
                known.push((col, value.clone(), open));
            }
            let shown = c.child("shown").map(|s| s.text().into());
            cells.push(CellData { col, style, value, rich, shown });
        }
        cells.sort_by_key(|c| c.col);
        known.sort_by_key(|c| c.0);
        out.row_of.insert(index, out.rows.len());
        out.rows.push(known);
        rows.push(Row { index, cells });
    }
    rows.sort_by_key(|r| r.index);
    (out, rows)
}

struct SheetContext<'a> {
    package: &'a Package,
    fonts: &'a Fonts,
    colors: Colors<'a>,
    palette: &'a Palette<'a>,
    dxfs: &'a [Change],
    styles: &'a [Style],
    digit_px: f32,
    usual: &'a Arc<CharStyle>,
    book: &'a Book,
    index: usize,
    asked: &'a Flow,
    /// The names of those who commented, by their ids.
    people: &'a HashMap<String, String>,
}

impl SheetContext<'_> {
    /// Width of a column given in characters.
    fn width(&self, chars: f32) -> f32 {
        // Or, below zero, in points.
        if chars < 0.0 {
            return -chars;
        }
        let d = self.digit_px;
        ((256.0 * chars + (128.0 / d).trunc()) / 256.0 * d).trunc() * PX
    }

    fn sheet(&self, ws: El, part: &str, name: &str, rows: Vec<Row>, area: Option<&str>, titles: Option<&str>) -> Option<(Sheet, Vec<PageSpec>)> {
        let rels = self.package.rels(part);
        let mut setup = read_setup(ws, self.asked.letter());
        setup.size = self.asked.paper(setup.size);
        let drawing = ws.child("drawing").and_then(|d| rels.part(d.rel("id"))).cloned();
        if ws.name() == "chartsheet" {
            setup.scale = 1.0;
            if self.asked.sheet.is_none() && ws.child("pageSetup").is_none_or(|p| p.attr("orientation").is_none()) {
                setup.size = (setup.size.0.max(setup.size.1), setup.size.0.min(setup.size.1));
            }
            let [t, r, b, l, ..] = setup.margin;
            let full = Rect::new(0.0, 0.0, setup.size.0 - l - r, setup.size.1 - t - b);
            let edges = || Edges::new(48.0, Vec::new());
            let drawings = drawing.map(|d| self.drawings(&d, &edges(), &edges(), Some(full))).unwrap_or_default();
            let s = Sheet { name: name.into(), xs: edges(), ys: edges(), rows, col_styles: Vec::new(), merges: Merges::default(), changes: HashMap::new(), drawings, setup, zeros: true, links: Vec::new(), comments: Vec::new() };
            let p = PageSpec { sheet: 0, rows: 0..0, cols: 0..0, title_rows: 0..0, title_cols: 0..0, number: 1, first: true, whole: Some(0) };
            return Some((s, vec![p]));
        }

        // Columns and rows.
        let fp = ws.child("sheetFormatPr");
        let get = |n: &str| fp.and_then(|f| f.num::<f32>(n));
        let usual_w = match get("defaultColWidth") {
            Some(w) => self.width(w),
            None => {
                let px = get("baseColWidth").unwrap_or(8.0) * self.digit_px + 5.0;
                (px / 8.0).ceil() * 8.0 * PX
            }
        };
        let mut widths = Vec::new();
        let mut col_styles = Vec::new();
        for c in ws.child("cols").into_iter().flat_map(|c| c.elements()) {
            let (a, b) = (c.num::<u32>("min").unwrap_or(1).max(1) - 1, c.num::<u32>("max").unwrap_or(1).clamp(1, 16384) - 1);
            let w = if c.flag("hidden") == Some(true) { 0.0 } else { c.num::<f32>("width").map_or(usual_w, |w| self.width(w)) };
            if (w - usual_w).abs() > 0.01 {
                widths.extend((a..=b).map(|i| (i, w)));
            }
            if let Some(s) = c.num::<u32>("style").filter(|s| *s > 0) {
                col_styles.push((a, b, s));
            }
        }
        let xs = Edges::new(usual_w, widths);
        let usual_h = if fp.and_then(|f| f.flag("zeroHeight")) == Some(true) { 0.0 } else { get("defaultRowHeight").unwrap_or_else(|| self.text_height(self.usual)) };
        let merges: Vec<[u32; 4]> = ws.child("mergeCells").into_iter().flat_map(|m| m.elements()).filter_map(|m| area_ref(m.attr("ref")?)).collect();
        let given: HashMap<u32, Option<f32>> = ws
            .child("sheetData")
            .into_iter()
            .flat_map(|d| d.elements())
            .filter_map(|r| {
                let i = r.num::<u32>("r")?.checked_sub(1)?;
                if r.flag("hidden") == Some(true) { Some((i, Some(0.0))) } else { Some((i, Some(r.num::<f32>("ht")?))) }
            })
            .collect();
        let merged = Merges::new(&merges);
        let chunks: Vec<&[Row]> = rows.chunks(256).collect();
        let heights: Vec<(u32, f32)> = par_map(&chunks, |c| {
            c.iter()
                .filter_map(|r| {
                    let h = given.get(&r.index).copied().flatten().unwrap_or_else(|| self.row_height(r, &xs, &merged, usual_h));
                    ((h - usual_h).abs() > 0.01).then_some((r.index, h))
                })
                .collect::<Vec<_>>()
        })
        .into_iter()
        .flatten()
        .collect();
        let ys = Edges::new(usual_h, heights);

        let drawings = drawing.map(|d| self.drawings(&d, &xs, &ys, None)).unwrap_or_default();
        let mut changes = self.conditional(ws, &rows);
        for t in ws.child("tableParts").into_iter().flat_map(|t| t.elements()) {
            if let Some(d) = rels.part(t.rel("id")).and_then(|p| self.package.xml(p)) {
                self.table_style(d.root(), &mut changes);
            }
        }

        // What is printed: the area asked for, or all that is used.
        let areas: Vec<[u32; 4]> = match area {
            Some(a) => split_areas(a),
            None => {
                let mut used: Option<[u32; 4]> = None;
                let mut add = |r0: u32, c0: u32, r1: u32, c1: u32| {
                    used = Some(used.map_or([0, 0, r1, c1], |u| [u[0].min(r0), u[1].min(c0), u[2].max(r1), u[3].max(c1)]));
                };
                for r in &rows {
                    for c in &r.cells {
                        let s = self.styles.get(c.style as usize);
                        if c.value != Value::Empty || s.is_some_and(|s| s.fill.is_some() || s.borders.iter().any(|b| b.is_some())) {
                            add(0, 0, r.index, c.col);
                        }
                    }
                }
                for (r, c) in changes.keys() {
                    add(0, 0, *r, *c);
                }
                for (b, _) in &drawings {
                    let last = |e: &Edges, v: f32| (0..1u32 << 15).find(|i| e.at(i + 1) >= v - 0.1).unwrap_or(0);
                    add(0, 0, last(&ys, b.y1), last(&xs, b.x1));
                }
                // So do columns that the text of the last one goes on into.
                if let Some(u) = &mut used {
                    u[3] = u[3].max(self.reach(&rows, &xs, &merged, u[3]));
                }
                // Merged cells count with all they cover.
                if let Some(u) = used {
                    let m = merges.iter().filter(|m| m[0] <= u[2] && m[1] <= u[3]).fold(u, |u, m| [u[0], u[1], u[2].max(m[2]), u[3].max(m[3])]);
                    used = Some(m);
                }
                used.into_iter().collect()
            }
        };
        let (mut title_rows, mut title_cols) = (0..0, 0..0);
        for t in titles.into_iter().flat_map(|t| t.split(',')) {
            let r = t.rsplit('!').next().unwrap_or("").replace('$', "");
            let Some((a, b)) = r.split_once(':') else { continue };
            match (a.parse::<u32>(), b.parse::<u32>()) {
                (Ok(a), Ok(b)) if a > 0 && b >= a => title_rows = a - 1..b,
                _ => {
                    if let (Some((_, a)), Some((_, b))) = (cell_ref(&format!("{a}1")), cell_ref(&format!("{b}1"))) {
                        title_cols = a..b + 1;
                    }
                }
            }
        }
        let breaks = |n: &str| -> Vec<u32> { ws.child(n).into_iter().flat_map(|b| b.elements()).filter_map(|b| b.num::<u32>("id")).collect() };
        let (row_breaks, col_breaks) = (breaks("rowBreaks"), breaks("colBreaks"));
        let whole = self.asked.whole_sheets;
        let (row_breaks, col_breaks) = if whole { Default::default() } else { (row_breaks, col_breaks) };
        let [t, r, b, l, ..] = setup.margin;
        let room = ((setup.size.0 - l - r).max(20.0), (setup.size.1 - t - b).max(20.0));
        let ps = ws.child("pageSetup");
        if whole {
            // Paper that all of it fits on, though no larger than PDF has it.
            let side = if setup.headings { (self.digit_px * PX * 5.0, usual_h) } else { (0.0, 0.0) };
            let (w, h) = areas.iter().fold((0f32, 0f32), |m, a| (m.0.max(xs.at(a[3] + 1) - xs.at(a[1])), m.1.max(ys.at(a[2] + 1) - ys.at(a[0]))));
            let (w, h) = (w + side.0 + 0.5, h + side.1 + 0.5);
            setup.scale = ((14_400.0 - l - r) / w).min((14_400.0 - t - b) / h).min(1.0);
            setup.size = ((w * setup.scale + l + r).max(72.0), (h * setup.scale + t + b).max(72.0));
        }
        let room = if whole { (setup.size.0 - l - r, setup.size.1 - t - b) } else { room };
        if !whole && ws.at(&["sheetPr", "pageSetUpPr"]).and_then(|p| p.flag("fitToPage")) == Some(true) {
            let n = |k: &str| ps.and_then(|p| p.num::<f32>(k)).unwrap_or(1.0);
            let (fw, fh) = (n("fitToWidth"), n("fitToHeight"));
            let (mut k, mut ok) = (1f32, false);
            for a in &areas {
                let (w, h) = (xs.at(a[3] + 1) - xs.at(a[1]), ys.at(a[2] + 1) - ys.at(a[0]));
                if fw > 0.0 {
                    k = k.min(room.0 * fw / w.max(1.0));
                }
                if fh > 0.0 {
                    k = k.min(room.1 * fh / h.max(1.0));
                }
                ok = true;
            }
            // Whole numbers of pages need a little less than that.
            while ok && k > 0.1 {
                let fits = areas.iter().all(|a| {
                    let w = cut(&xs, a[1]..a[3] + 1, &title_cols, room.0 / k, &[]).len() as f32;
                    let h = cut(&ys, a[0]..a[2] + 1, &title_rows, room.1 / k, &[]).len() as f32;
                    (fw <= 0.0 || w <= fw) && (fh <= 0.0 || h <= fh)
                });
                if fits {
                    break;
                }
                k *= 0.99;
            }
            setup.scale = k.clamp(0.1, 1.0);
        }
        let k = setup.scale;
        let side = if setup.headings { (self.digit_px * PX * 5.0, usual_h) } else { (0.0, 0.0) };
        let mut parts = Vec::new();
        for a in areas {
            let cols = cut(&xs, a[1]..a[3] + 1, &title_cols, room.0 / k - side.0, &col_breaks);
            let rows = cut(&ys, a[0]..a[2] + 1, &title_rows, room.1 / k - side.1, &row_breaks);
            parts.push((rows, cols));
        }
        let over = ps.and_then(|p| p.attr("pageOrder")) == Some("overThenDown");
        let links = ws
            .child("hyperlinks")
            .into_iter()
            .flat_map(|h| h.elements())
            .filter_map(|h| {
                let to = match (rels.address(h.rel("id")), h.attr_text("location")) {
                    (Some(u), Some(l)) => format!("{u}#{l}").into(),
                    (Some(u), None) => u.clone(),
                    // Within the workbook: to the sheet.
                    (None, Some(l)) => format!("#{}", l.rsplit_once('!').map_or(name, |l| l.0.trim_matches('\''))).into(),
                    _ => return None,
                };
                Some((area_ref(h.attr("ref")?)?, to))
            })
            .collect();
        let s = Sheet { name: name.into(), xs, ys, rows, col_styles, merges: merged, changes, drawings, links, comments: if self.asked.comments { self.comments(&rels) } else { Vec::new() }, setup, zeros: ws.at(&["sheetViews", "sheetView"]).and_then(|v| v.flag("showZeros")) != Some(false) };
        let mut pages = Vec::new();
        for (rows, cols) in parts {
            let spec = |r: &Range<u32>, c: &Range<u32>| PageSpec {
                sheet: 0,
                rows: r.clone(),
                cols: c.clone(),
                title_rows: if r.start >= title_rows.end { title_rows.clone() } else { 0..0 },
                title_cols: if c.start >= title_cols.end { title_cols.clone() } else { 0..0 },
                number: 1,
                first: false,
                whole: None,
            };
            // Pages with nothing on them are not printed.
            let mut at: Vec<(usize, usize)> = match area {
                None => s.printed(&rows, &cols, self.styles).into_iter().collect(),
                Some(_) => (0..rows.len()).flat_map(|r| (0..cols.len()).map(move |c| (r, c))).take(MOST_PAGES).collect(),
            };
            if !over {
                at.sort_by_key(|p| (p.1, p.0));
            }
            pages.extend(at.iter().map(|&(r, c)| spec(&rows[r], &cols[c])));
        }
        Some((s, pages))
    }

    /// The last column that text reaches into when it does not fit its cell.
    fn reach(&self, rows: &[Row], xs: &Edges, merges: &Merges, last: u32) -> u32 {
        let end = xs.at(last + 1);
        let mut far = end;
        for r in rows {
            let Some(c) = r.cells.iter().rev().find(|c| c.value != Value::Empty) else { continue };
            let (Value::Text(t), Some(s)) = (&c.value, self.styles.get(c.style as usize)) else { continue };
            let from = xs.at(c.col);
            // A rough measure spares most the exact one.
            if s.wrap || s.turn != 0 || s.shrink || !matches!(s.across, Across::General | Across::Left) || from + t.chars().count() as f32 * s.font.size * 1.1 <= far || t.contains('\n') || merges.at(r.index, c.col).is_some() {
                continue;
            }
            let w = Shaped::new(self.fonts, &pieces(c, s, t, None), &s.face, false).widths().1;
            far = far.max(from + w + s.pad[1] + s.pad[3]);
        }
        let mut c = last;
        while xs.at(c + 1) < far - 0.5 && c < last + 100 {
            c += 1;
        }
        c
    }

    /// Height a row needs for text of a style.
    fn text_height(&self, st: &CharStyle) -> f32 {
        let h = (st.face.ascent + st.face.descent + st.face.gap) * st.size;
        // Whole pixels, with one above and one below.
        ((h / PX).ceil() + 1.0) * PX
    }

    /// The height of a row that does not give its own.
    fn row_height(&self, r: &Row, xs: &Edges, merges: &Merges, usual: f32) -> f32 {
        crate::util::stop::check();
        let mut h = usual;
        for c in r.cells.iter().filter(|c| c.value != Value::Empty) {
            let Some(s) = self.styles.get(c.style as usize) else { continue };
            let merged = merges.at(r.index, c.col).is_some();
            let one = self.text_height(&s.face);
            let mut need = if one > usual + 0.5 { one } else { 0.0 };
            if let (Value::Text(t), false) = (&c.value, merged) {
                if s.wrap || t.contains('\n') {
                    let w = (xs.size(c.col) - s.pad[1] - s.pad[3] - s.margin - s.indent * self.digit_px * PX).max(4.0);
                    let sh = Shaped::new(self.fonts, &pieces(c, s, t, None), &s.face, false);
                    let ls = LineStyle { nowrap: !s.wrap, ..LineStyle::default() };
                    let n = sh.lines(&ls, &mut |_, _| (0.0, w, 0.0)).iter().map(|l| l.height).sum::<f32>();
                    need = need.max(((n / PX).ceil() + 1.0) * PX);
                }
                if s.turn != 0 && s.turn != 255 {
                    let a = (if s.turn > 90 { s.turn - 90 } else { s.turn } as f32).to_radians();
                    let w = Shaped::new(self.fonts, &pieces(c, s, t, None), &s.face, false).widths().1;
                    need = need.max((w * a.sin() + one * a.cos()).min(409.0));
                }
            }
            h = h.max(need);
        }
        h
    }

    /// Pictures, shapes and charts with their place on the sheet.
    /// The comments on the cells of a sheet.
    fn comments(&self, rels: &Rels) -> Vec<((u32, u32), Arc<Comment>)> {
        let mut out = Vec::new();
        let part = |kind: &str| rels.of_kind(kind).and_then(|p| self.package.xml(p));
        let cell = |c: El| c.attr("ref").and_then(area_ref).map(|a| (a[0], a[1]));
        // The new kind has a copy of the old one for older programs.
        if let Some(d) = part("threadedComment") {
            for c in d.root().elements() {
                let Some(at) = cell(c) else { continue };
                let author = c.attr("personId").and_then(|i| self.people.get(i)).cloned().unwrap_or_default();
                out.push((at, Arc::new(Comment { author, date: c.attr("dT").unwrap_or("").into(), text: c.child("text").map(|t| t.text()).unwrap_or_default() })));
            }
        }
        let new: Vec<(u32, u32)> = out.iter().map(|c| c.0).collect();
        if let Some(d) = part("comments") {
            let by: Vec<String> = d.root().child("authors").into_iter().flat_map(|a| a.elements()).map(|a| a.text()).collect();
            for c in d.root().child("commentList").into_iter().flat_map(|l| l.elements()) {
                let Some(at) = cell(c).filter(|a| !new.contains(a)) else { continue };
                let author = c.num::<usize>("authorId").and_then(|i| by.get(i)).cloned().unwrap_or_default();
                out.push((at, Arc::new(Comment { author, date: c.attr("date").unwrap_or("").into(), text: c.child("text").map(|t| t.text()).unwrap_or_default() })));
            }
        }
        out
    }

    fn drawings(&self, part: &str, xs: &Edges, ys: &Edges, full: Option<Rect>) -> Vec<(Rect, Vec<Draw>)> {
        let Some(d) = self.package.xml(part) else { return Vec::new() };
        let rels = self.package.rels(part);
        let c = Context { fonts: self.fonts, colors: self.colors, rels: &rels, slide: 0 };
        let mut out = Vec::new();
        for a in d.root().content() {
            let corner = |n: &str| {
                let e = a.child(n)?;
                let v = |n: &str| e.child(n).and_then(|v| v.text().trim().parse::<f64>().ok()).unwrap_or(0.0);
                let (col, row) = (v("col").clamp(0.0, 16383.0) as u32, v("row").clamp(0.0, 2e6) as u32);
                let (dx, dy) = ((v("colOff") / 12700.0) as f32, (v("rowOff") / 12700.0) as f32);
                // Or as shares of the cell.
                let part = |n: &str| e.child(n).map(|_| v(n) as f32);
                let (dx, dy) = (part("colPart").map_or(dx, |p| p * xs.size(col)), part("rowPart").map_or(dy, |p| p * ys.size(row)));
                Some((xs.at(col) + dx.clamp(0.0, xs.size(col)), ys.at(row) + dy.clamp(0.0, ys.size(row))))
            };
            let ext = a.child("ext").map(|e| (emu(e, "cx"), emu(e, "cy")));
            let r = match (a.name(), full) {
                (_, Some(f)) => f,
                ("twoCellAnchor", _) => {
                    let (Some((x0, y0)), Some((x1, y1))) = (corner("from"), corner("to")) else { continue };
                    Rect::new(x0, y0, x1.max(x0), y1.max(y0))
                }
                ("oneCellAnchor", _) => {
                    let (Some((x, y)), Some((w, h))) = (corner("from"), ext) else { continue };
                    Rect::new(x, y, x + w, y + h)
                }
                ("absoluteAnchor", _) => {
                    let (Some(p), Some((w, h))) = (a.child("pos"), ext) else { continue };
                    let (x, y) = (emu(p, "x"), emu(p, "y"));
                    Rect::new(x, y, x + w, y + h)
                }
                _ => continue,
            };
            let mut items = Vec::new();
            for e in a.content() {
                self.object(e, Some(r), &c, &mut items);
            }
            if !items.is_empty() {
                out.push((r, items));
            }
        }
        out
    }

    /// One object; `r` is its place when that comes from the cells.
    fn object<'b>(&self, e: El<'b>, r: Option<Rect>, c: &Context<'b>, out: &mut Vec<Draw>) {
        let frame = |sp: Option<El>| {
            let own = sp.and_then(|s| s.child("xfrm")).map(Xfrm::parse);
            match r {
                Some(r) => {
                    let mut x = Xfrm { x: r.x0, y: r.y0, w: r.width(), h: r.height(), ..own.unwrap_or_default() };
                    // The cells give the place of a turned object before turning.
                    if (x.rot.rem_euclid(180.0) - 90.0).abs() < 45.0 {
                        let (cx, cy) = (x.x + x.w / 2.0, x.y + x.h / 2.0);
                        (x.w, x.h) = (x.h, x.w);
                        (x.x, x.y) = (cx - x.w / 2.0, cy - x.h / 2.0);
                    }
                    x
                }
                None => own.unwrap_or_default(),
            }
        };
        match e.name() {
            "pic" => {
                if let Some(sp) = e.child("spPr") {
                    picture(e, sp, &frame(Some(sp)), c.rels, &c.colors, out);
                }
            }
            "sp" | "cxnSp" => {
                if let (Some(f), Some(sp)) = (e.child("formField"), e.child("spPr")) {
                    out.push(super::extras::Control::draw(f, &frame(Some(sp))));
                } else if let Some(sp) = e.child("spPr") {
                    super::slides::shape_at(e, sp, &frame(Some(sp)), c, out);
                }
            }
            "grpSp" => {
                let x = frame(e.child("grpSpPr"));
                let mut items = Vec::new();
                for k in e.content() {
                    self.object(k, None, c, &mut items);
                }
                out.push(Draw::group(x.group_matrix(), items));
            }
            "graphicFrame" => {
                let x = match r {
                    Some(_) => frame(None),
                    None => e.child("xfrm").map(Xfrm::parse).unwrap_or_default(),
                };
                for g in e.at(&["graphic", "graphicData"]).into_iter().flat_map(|d| d.content()).filter(|g| g.name() == "chart") {
                    let Some(p) = c.rels.part(g.rel("id")) else { continue };
                    let Some(d) = self.package.xml(p) else { continue };
                    let mut items = Vec::new();
                    if d.root().child("spPr").is_none() {
                        // Charts on sheets are white with a thin frame.
                        let b = Border { width: 0.5, color: [200; 3], kind: BorderKind::Single, space: 0.0 };
                        items.push(Draw::Rect { r: Rect::new(0.0, 0.0, x.w, x.h), color: [255; 3], alpha: 1.0 });
                        for [a, s, d, f] in [[0.0, 0.0, x.w, 0.0], [0.0, x.h, x.w, x.h], [0.0, 0.0, 0.0, x.h], [x.w, 0.0, x.w, x.h]] {
                            draw_border(&mut items, &b, a, s, d, f);
                        }
                    }
                    items.extend(super::chart::draw(&d, (x.w, x.h), &c.colors, self.fonts, &self.package.rels(p)));
                    out.push(Draw::group(x.matrix(), items));
                }
            }
            _ => {}
        }
    }

    // --- conditional formats ----------------------------------------------

    fn conditional(&self, ws: El, rows: &[Row]) -> HashMap<(u32, u32), Change> {
        let mut out: HashMap<(u32, u32), Change> = HashMap::new();
        let mut stop: std::collections::HashSet<(u32, u32)> = Default::default();
        let by_row: HashMap<u32, &Row> = rows.iter().map(|r| (r.index, r)).collect();
        let calc = Calc::new(self.book);
        let mut rules: Vec<(i64, Vec<[u32; 4]>, El)> = Vec::new();
        for f in ws.elements().filter(|e| e.name() == "conditionalFormatting") {
            let areas: Vec<[u32; 4]> = f.attr("sqref").unwrap_or("").split_whitespace().filter_map(area_ref).collect();
            for r in f.elements().filter(|r| r.name() == "cfRule") {
                rules.push((r.num("priority").unwrap_or(i64::MAX), areas.clone(), r));
            }
        }
        rules.sort_by_key(|r| r.0);
        let last_row = rows.last().map_or(0, |r| r.index);
        for (_, areas, r) in rules {
            let Some(first) = areas.first() else { continue };
            // Cells with something in them; others only for formulas.
            let kind = r.attr("type").unwrap_or("");
            let blanks = matches!(kind, "expression" | "containsBlanks" | "notContainsErrors");
            let mut cells: Vec<(u32, u32, Value)> = Vec::new();
            for a in &areas {
                for i in a[0]..=a[2].min(last_row.max(a[0] + if blanks { 200 } else { 0 })) {
                    let row = by_row.get(&i);
                    if blanks {
                        for c in a[1]..=a[3].min(a[1] + 500) {
                            let v = row.and_then(|r| r.cells.binary_search_by_key(&c, |c| c.col).ok().map(|k| r.cells[k].value.clone()));
                            cells.push((i, c, v.unwrap_or_default()));
                        }
                    } else if let Some(r) = row {
                        cells.extend(r.cells.iter().filter(|c| (a[1]..=a[3]).contains(&c.col) && c.value != Value::Empty).map(|c| (i, c.col, c.value.clone())));
                    }
                }
            }
            let nums: Vec<f64> = {
                let mut v: Vec<f64> = cells.iter().filter_map(|c| if let Value::Num(n) = c.2 { Some(n) } else { None }).collect();
                v.sort_by(f64::total_cmp);
                v
            };
            let limit = |o: El| -> Option<f64> {
                let v = || o.attr_text("val").map(|v| v.into_owned()).or_else(|| o.child("f").map(|f| f.text()));
                let worked = |s: String| s.trim().parse::<f64>().ok().or_else(|| formula::number(&calc.eval(&s, self.index, first[0], first[1], 0, 0)).ok());
                let (lo, hi) = (*nums.first()?, *nums.last()?);
                Some(match o.attr("type")? {
                    "min" | "autoMin" => lo,
                    "max" | "autoMax" => hi,
                    "percent" => lo + (hi - lo) * worked(v()?)? / 100.0,
                    "percentile" => {
                        let p = worked(v()?)?.clamp(0.0, 100.0) / 100.0 * (nums.len() - 1) as f64;
                        let (a, b) = (nums[p.floor() as usize], nums[p.ceil() as usize]);
                        a + (b - a) * p.fract()
                    }
                    _ => worked(v()?)?,
                })
            };
            let mut set = |at: (u32, u32), c: &Change| {
                if stop.contains(&at) {
                    return;
                }
                let o = out.entry(at).or_default();
                o.fill = o.fill.or(c.fill);
                o.color = o.color.or(c.color);
                o.bold = o.bold.or(c.bold);
                o.italic = o.italic.or(c.italic);
                o.strike = o.strike.or(c.strike);
                o.underline = o.underline.or(c.underline);
                for (a, b) in o.borders.iter_mut().zip(c.borders) {
                    *a = a.or(b);
                }
                o.bar = o.bar.or(c.bar);
                o.icon = o.icon.or(c.icon);
                o.hide_value |= c.hide_value;
                if r.flag("stopIfTrue") == Some(true) {
                    stop.insert(at);
                }
            };
            match kind {
                "colorScale" => {
                    let Some(s) = r.child("colorScale") else { continue };
                    let at: Vec<f64> = s.elements().filter(|e| e.name() == "cfvo").filter_map(limit).collect();
                    let colors: Vec<[u8; 3]> = s.elements().filter(|e| e.name() == "color").filter_map(|c| self.palette.color(Some(c))).collect();
                    if at.len() < 2 || at.len() != colors.len() {
                        continue;
                    }
                    for (i, c, v) in &cells {
                        let Value::Num(v) = v else { continue };
                        let k = at.iter().position(|a| v <= a).unwrap_or(at.len() - 1).max(1);
                        let (a, b) = (at[k - 1], at[k]);
                        let t = if b > a { ((v - a) / (b - a)).clamp(0.0, 1.0) as f32 } else { 1.0 };
                        let fill = std::array::from_fn(|j| (colors[k - 1][j] as f32 + (colors[k][j] as f32 - colors[k - 1][j] as f32) * t + 0.5) as u8);
                        set((*i, *c), &Change { fill: Some(fill), ..Change::default() });
                    }
                }
                "dataBar" => {
                    let Some(s) = r.child("dataBar") else { continue };
                    let at: Vec<f64> = s.elements().filter(|e| e.name() == "cfvo").filter_map(limit).collect();
                    let color = self.palette.color(s.child("color")).unwrap_or([99, 142, 198]);
                    let [a, b] = at[..] else { continue };
                    let a = if s.elements().next().and_then(|c| c.attr("type")) == Some("min") && a > 0.0 { 0.0 } else { a };
                    for (i, c, v) in &cells {
                        let Value::Num(v) = v else { continue };
                        let t = if b > a { ((v - a) / (b - a)).clamp(0.0, 1.0) as f32 } else { 0.0 };
                        set((*i, *c), &Change { bar: Some((t, color)), hide_value: s.flag("showValue") == Some(false), ..Change::default() });
                    }
                }
                "iconSet" => {
                    let Some(s) = r.child("iconSet") else { continue };
                    let at: Vec<(f64, bool)> = s.elements().filter(|e| e.name() == "cfvo").filter_map(|o| Some((limit(o)?, o.flag("gte") != Some(false)))).collect();
                    let arrows = s.attr("iconSet").unwrap_or("3TrafficLights1").contains("Arrow");
                    let n = at.len() as u8;
                    for (i, c, v) in &cells {
                        let Value::Num(v) = v else { continue };
                        let k = at.iter().rposition(|(a, or)| if *or { v >= a } else { v > a }).unwrap_or(0) as u8;
                        let k = if s.flag("reverse") == Some(true) { n - 1 - k } else { k };
                        set((*i, *c), &Change { icon: Some((k, n, arrows)), hide_value: s.flag("showValue") == Some(false), ..Change::default() });
                    }
                }
                _ => {
                    let Some(change) = r.num::<usize>("dxfId").and_then(|i| self.dxfs.get(i)) else { continue };
                    let formulas: Vec<String> = r.elements().filter(|f| f.name() == "formula").map(|f| f.text()).collect();
                    let at = |k: usize, i: u32, c: u32| formulas.get(k).map(|f| calc.eval(f, self.index, i, c, i as i64 - first[0] as i64, c as i64 - first[1] as i64)).unwrap_or_default();
                    let text = r.attr_text("text").unwrap_or_default().to_lowercase();
                    let counts: HashMap<String, usize> = if matches!(kind, "duplicateValues" | "uniqueValues") {
                        cells.iter().fold(HashMap::new(), |mut m, c| {
                            *m.entry(formula::text(&c.2).to_lowercase()).or_default() += 1;
                            m
                        })
                    } else {
                        HashMap::new()
                    };
                    let mean = nums.iter().sum::<f64>() / nums.len().max(1) as f64;
                    let dev = (nums.iter().map(|v| (v - mean) * (v - mean)).sum::<f64>() / nums.len().max(1) as f64).sqrt() * r.num::<f64>("stdDev").unwrap_or(0.0);
                    let top = {
                        let n = r.num::<f64>("rank").unwrap_or(10.0);
                        let n = if r.flag("percent") == Some(true) { (nums.len() as f64 * n / 100.0).floor().max(1.0) } else { n } as usize;
                        let bottom = r.flag("bottom") == Some(true);
                        let k = if bottom { nums.get(n.clamp(1, nums.len().max(1)) - 1) } else { nums.len().checked_sub(n.max(1)).map_or(nums.first(), |i| nums.get(i)) };
                        (k.copied(), bottom)
                    };
                    for (i, c, v) in &cells {
                        use std::cmp::Ordering::*;
                        let (i, c) = (*i, *c);
                        let lower = || formula::text(v).to_lowercase();
                        let hit = match kind {
                            "cellIs" => {
                                let a = at(0, i, c);
                                let o = formula::compare(v, &a);
                                match r.attr("operator").unwrap_or("equal") {
                                    "equal" => o == Equal,
                                    "notEqual" => o != Equal,
                                    "lessThan" => o == Less,
                                    "lessThanOrEqual" => o != Greater,
                                    "greaterThan" => o == Greater,
                                    "greaterThanOrEqual" => o != Less,
                                    k @ ("between" | "notBetween") => {
                                        let b = at(1, i, c);
                                        let (a, b) = if formula::compare(&a, &b) == Greater { (b, a) } else { (a, b) };
                                        (formula::compare(v, &a) != Less && formula::compare(v, &b) != Greater) == (k == "between")
                                    }
                                    _ => false,
                                }
                            }
                            "expression" => formula::truth(&at(0, i, c)).unwrap_or(false),
                            "containsText" => lower().contains(&text),
                            "notContainsText" => !lower().contains(&text),
                            "beginsWith" => lower().starts_with(&text),
                            "endsWith" => lower().ends_with(&text),
                            "containsBlanks" => lower().trim().is_empty(),
                            "notContainsBlanks" => !lower().trim().is_empty(),
                            "containsErrors" => matches!(v, Value::Error(_)),
                            "notContainsErrors" => !matches!(v, Value::Error(_)),
                            "duplicateValues" => counts.get(&lower()).is_some_and(|n| *n > 1),
                            "uniqueValues" => counts.get(&lower()).is_some_and(|n| *n == 1),
                            "top10" => matches!((v, top), (Value::Num(v), (Some(k), bottom)) if if bottom { *v <= k } else { *v >= k }),
                            "aboveAverage" => {
                                let Value::Num(v) = v else { continue };
                                let (above, or) = (r.flag("aboveAverage") != Some(false), r.flag("equalAverage") == Some(true));
                                let m = if above { mean + dev } else { mean - dev };
                                if above { *v > m || or && *v == m } else { *v < m || or && *v == m }
                            }
                            "timePeriod" => formula::truth(&at(0, i, c)).unwrap_or(false),
                            _ => Criterion::new(&at(0, i, c)).holds(v),
                        };
                        if hit {
                            set((i, c), change);
                        }
                    }
                }
            }
        }
        out
    }

    /// The colours of a table (list object) by the name of its style.
    fn table_style(&self, t: El, out: &mut HashMap<(u32, u32), Change>) {
        let Some(a) = t.attr("ref").and_then(area_ref) else { return };
        let Some(info) = t.child("tableStyleInfo") else { return };
        let Some(name) = info.attr("name") else { return };
        let on = |n: &str| info.flag(n) == Some(true);
        let digits = name.find(|c: char| c.is_ascii_digit()).unwrap_or(name.len());
        let Ok(n) = name[digits..].parse::<usize>() else { return };
        let family = name[..digits].trim_start_matches("TableStyle");
        let accent = match (n + 6) % 7 {
            0 => self.colors.scheme("dk1"),
            k => self.colors.scheme(["accent1", "accent2", "accent3", "accent4", "accent5", "accent6"][k - 1]),
        }
        .unwrap_or([68, 114, 196]);
        let tint = |k: f32| super::drawing::lighter(accent, k);
        let black = [0; 3];
        let line = |c: [u8; 3], w: f32| Some(Border { width: w, color: c, kind: BorderKind::Single, space: 0.0 });
        let heads = t.num::<u32>("headerRowCount").unwrap_or(1);
        let totals = t.num::<u32>("totalsRowCount").unwrap_or(0);
        let group = (n - n.min(1)) / 7;
        for r in a[0]..=a[2].min(a[0] + 200_000) {
            for c in a[1]..=a[3] {
                let mut ch = Change::default();
                let head = r < a[0] + heads;
                let total = totals > 0 && r > a[2] - totals;
                let band = !head && !total && (on("showRowStripes") && (r - a[0] - heads) % 2 == 0 || on("showColumnStripes") && (c - a[1]) % 2 == 0);
                let edge = on("showFirstColumn") && c == a[1] || on("showLastColumn") && c == a[3];
                ch.bold = (head || total || edge).then_some(true);
                match (family, group) {
                    ("Light", 0) => {
                        ch.color = Some(super::drawing::lighter(accent, -0.25)).filter(|_| n > 1);
                        ch.fill = band.then(|| tint(0.8));
                        if r == a[0] || head && r + 1 == a[0] + heads {
                            (ch.borders[0], ch.borders[2]) = (line(accent, 0.6), line(accent, 0.6));
                        }
                        if r == a[2] {
                            ch.borders[2] = line(accent, 0.6);
                        }
                    }
                    ("Light", 1) => {
                        if head {
                            (ch.fill, ch.color) = (Some(accent), Some([255; 3]));
                        }
                        ch.borders[0] = line(accent, 0.6).filter(|_| r == a[0] || band);
                        ch.borders[2] = line(accent, 0.6).filter(|_| r == a[2] || band);
                        ch.borders[3] = line(accent, 0.6).filter(|_| c == a[1]);
                        ch.borders[1] = line(accent, 0.6).filter(|_| c == a[3]);
                    }
                    ("Light", _) => {
                        ch.borders = [line(accent, 0.6); 4];
                        ch.fill = band.then(|| tint(0.8));
                        if head {
                            ch.borders[2] = line(accent, 1.5);
                        }
                    }
                    ("Medium", 0) => {
                        if head {
                            (ch.fill, ch.color) = (Some(accent), Some([255; 3]));
                        } else {
                            ch.fill = band.then(|| tint(0.8));
                        }
                        ch.borders[0] = line(tint(0.4), 0.6);
                        ch.borders[2] = line(tint(0.4), 0.6);
                        ch.borders[3] = line(tint(0.4), 0.6).filter(|_| c == a[1]);
                        ch.borders[1] = line(tint(0.4), 0.6).filter(|_| c == a[3]);
                        if total {
                            ch.borders[0] = Some(Border { kind: BorderKind::Double, ..line(accent, 0.6).unwrap() });
                        }
                    }
                    ("Medium", 1) => {
                        ch.borders = [line([255; 3], 0.6); 4];
                        if head || total || edge {
                            (ch.fill, ch.color) = (Some(accent), Some([255; 3]));
                        } else {
                            ch.fill = Some(tint(if band { 0.6 } else { 0.8 }));
                        }
                    }
                    ("Medium", 2) => {
                        if head || edge {
                            (ch.fill, ch.color) = (Some(accent), Some([255; 3]));
                        } else if band {
                            ch.fill = Some([217; 3]);
                        }
                        ch.borders[0] = line(black, 1.5).filter(|_| r == a[0] || total);
                        ch.borders[2] = line(black, 1.5).filter(|_| r == a[2]);
                    }
                    ("Medium", _) => {
                        ch.borders = [line(tint(0.4), 0.6); 4];
                        ch.fill = Some(tint(if band { 0.6 } else { 0.8 }));
                        ch.color = Some(black);
                    }
                    ("Dark", _) => {
                        ch.color = Some([255; 3]);
                        ch.fill = Some(if head { black } else { super::drawing::lighter(accent, if band { -0.25 } else { 0.0 }) });
                    }
                    _ => return,
                }
                let o = out.entry((r, c)).or_default();
                // Conditional formats go over it.
                let cond = std::mem::take(o);
                *o = Change {
                    fill: cond.fill.or(ch.fill),
                    color: cond.color.or(ch.color),
                    bold: cond.bold.or(ch.bold),
                    borders: std::array::from_fn(|i| cond.borders[i].or(ch.borders[i])),
                    ..cond
                };
            }
        }
    }
}

/// The parts `first..last` of `range` that fit a page each, with the titles
/// on those after them.
fn cut(e: &Edges, range: Range<u32>, titles: &Range<u32>, room: f32, breaks: &[u32]) -> Vec<Range<u32>> {
    let mut v = Vec::new();
    let mut a = range.start;
    let title = e.at(titles.end) - e.at(titles.start);
    while a < range.end {
        let room = if a >= titles.end && title < room * 0.8 { room - title } else { room };
        let from = e.at(a);
        // The furthest end that fits, by halving.
        let (mut lo, mut hi) = (a + 1, range.end);
        while lo < hi {
            let mid = lo + (hi - lo).div_ceil(2);
            if e.at(mid) - from <= room + 0.05 { lo = mid } else { hi = mid - 1 }
        }
        let b = breaks.iter().copied().filter(|b| *b > a && *b < lo).min().unwrap_or(lo);
        // Hidden ones alone make no page.
        if e.at(b) > from {
            v.push(a..b);
        }
        a = b;
        if v.len() > 100_000 {
            break;
        }
    }
    v
}

fn split_areas(s: &str) -> Vec<[u32; 4]> {
    let mut v = Vec::new();
    for p in s.split(',') {
        let r = p.rsplit('!').next().unwrap_or("").replace('$', "");
        if let Some(a) = area_ref(&r) {
            v.push(a);
        }
    }
    v
}

fn read_setup(ws: El, letter: bool) -> Setup {
    let ps = ws.child("pageSetup");
    let pm = ws.child("pageMargins");
    let m = |n: &str, d: f32| pm.and_then(|p| p.num::<f32>(n)).unwrap_or(d) * 72.0;
    let mm = |w: f32, h: f32| (w * 72.0 / 25.4, h * 72.0 / 25.4);
    // Letter is what a setup without a size means; without any setup it is
    // up to the program.
    let mut size = match ps.map_or(if letter { 1 } else { 9 }, |p| p.num::<u32>("paperSize").unwrap_or(1)) {
        1 | 2 => (612.0, 792.0),
        3 => (792.0, 1224.0),
        4 => (1224.0, 792.0),
        5 => (612.0, 1008.0),
        6 => (396.0, 612.0),
        7 => (522.0, 756.0),
        8 => mm(297.0, 420.0),
        11 => mm(148.0, 210.0),
        12 => mm(250.0, 354.0),
        13 => mm(182.0, 257.0),
        14 => (612.0, 936.0),
        66 => mm(420.0, 594.0),
        70 => mm(105.0, 148.0),
        _ => mm(210.0, 297.0),
    };
    // A size of its own.
    let own = |n: &str| ps.and_then(|p| p.attr(n)).and_then(super::props::measure).filter(|v| *v > 10.0);
    if let (Some(w), Some(h)) = (own("paperWidth"), own("paperHeight")) {
        size = (w, h);
    }
    if ps.and_then(|p| p.attr("orientation")) == Some("landscape") {
        size = (size.1, size.0);
    }
    let po = ws.child("printOptions");
    let on = |n: &str| po.and_then(|p| p.flag(n)).unwrap_or(false);
    let hf = ws.child("headerFooter");
    let text = |n: &str| hf.and_then(|h| h.child(n)).map(|t| t.text()).filter(|t| !t.is_empty());
    let (first, even) = (hf.and_then(|h| h.flag("differentFirst")) == Some(true), hf.and_then(|h| h.flag("differentOddEven")) == Some(true));
    let set = |k: &str| {
        let odd = text(&format!("odd{k}"));
        [if first { text(&format!("first{k}")) } else { odd.clone() }, if even { text(&format!("even{k}")) } else { odd.clone() }, odd]
    };
    Setup {
        size,
        margin: [m("top", 0.75), m("right", 0.7), m("bottom", 0.75), m("left", 0.7), m("header", 0.3), m("footer", 0.3)],
        scale: ps.and_then(|p| p.num::<f32>("scale")).filter(|s| *s >= 10.0).map_or(1.0, |s| s.min(400.0) / 100.0),
        center: (on("horizontalCentered"), on("verticalCentered")),
        grid: on("gridLines"),
        headings: on("headings"),
        header: set("Header"),
        footer: set("Footer"),
        first_number: ps.filter(|p| p.flag("useFirstPageNumber") == Some(true)).and_then(|p| p.num("firstPageNumber")),
    }
}

/// The text of a cell as pieces, with a style of another colour if asked.
fn pieces(c: &CellData, s: &Style, text: &str, face: Option<&Arc<CharStyle>>) -> Vec<Piece> {
    match (&c.rich, face) {
        (Some(r), None) => r.iter().map(|(st, t)| Piece::Text(st.clone(), t.replace('\r', ""))).collect(),
        _ => vec![Piece::Text(face.unwrap_or(&s.face).clone(), text.replace('\r', ""))],
    }
}

// --- drawing -----------------------------------------------------------------

/// Nobody prints more pages of a sheet, but damaged files ask for it.
const MOST_PAGES: usize = 200_000;

impl Sheet {
    /// The pages, by the numbers of their rows and columns, that have
    /// anything on them.
    fn printed(&self, rows: &[Range<u32>], cols: &[Range<u32>], styles: &[Style]) -> BTreeSet<(usize, usize)> {
        let find = |v: &[Range<u32>], i: u32| {
            let n = v.partition_point(|r| r.end <= i);
            v.get(n).filter(|r| r.contains(&i)).map(|_| n)
        };
        let mut out = BTreeSet::new();
        for r in &self.rows {
            let Some(y) = find(rows, r.index) else { continue };
            for c in &r.cells {
                let shown = c.value != Value::Empty || styles.get(c.style as usize).is_some_and(|s| s.fill.is_some() || s.borders.iter().any(|b| b.is_some()));
                if let Some(x) = find(cols, c.col).filter(|_| shown) {
                    out.insert((y, x));
                }
                // Long text goes on over the next pages.
                if let Value::Text(t) = &c.value {
                    let (from, long) = (self.xs.at(c.col), t.chars().count() as f32 * 3.0);
                    let next = cols.partition_point(|p| p.start <= c.col);
                    out.extend(cols[next..].iter().take_while(|p| self.xs.at(p.start) - from < long).enumerate().map(|(i, _)| (y, next + i)));
                }
            }
        }
        for ((r, c), v) in self.changes.iter() {
            if v.fill.is_some() || v.borders.iter().any(|b| b.is_some()) {
                out.extend(find(rows, *r).zip(find(cols, *c)));
            }
        }
        let meets = |v: &[Range<u32>], e: &Edges, a: f32, b: f32| {
            let from = v.partition_point(|r| e.at(r.end) <= a);
            from..v.partition_point(|r| e.at(r.start) < b).max(from)
        };
        for d in &self.drawings {
            let (ys, xs) = (meets(rows, &self.ys, d.0.y0, d.0.y1), meets(cols, &self.xs, d.0.x0, d.0.x1));
            out.extend(ys.flat_map(|y| xs.clone().map(move |x| (y, x))).take(MOST_PAGES));
        }
        while out.len() > MOST_PAGES {
            out.pop_last();
        }
        out
    }

    fn merge_at(&self, r: u32, c: u32) -> Option<&[u32; 4]> {
        self.merges.at(r, c)
    }
}

impl Workbook {
    fn style_at<'s>(&'s self, s: &Sheet, row: Option<&Row>, c: u32) -> (&'s Style, Option<usize>) {
        if let Some((r, k)) = row.and_then(|r| r.cells.binary_search_by_key(&c, |c| c.col).ok().map(|k| (r, k))) {
            return (self.styles.get(r.cells[k].style as usize).unwrap_or(&self.styles[0]), Some(k));
        }
        let id = s.col_styles.iter().find(|x| (x.0..=x.1).contains(&c)).map_or(0, |x| x.2);
        (self.styles.get(id as usize).unwrap_or(&self.styles[0]), None)
    }

    fn page(&self, i: usize) -> Vec<Draw> {
        let Some(p) = self.pages.get(i) else { return Vec::new() };
        let s = &self.sheets[p.sheet];
        let set = &s.setup;
        let mut out = Vec::new();
        let [top, right, bottom, left, ..] = set.margin;
        if let Some(k) = p.whole {
            if let Some((_, d)) = s.drawings.get(k) {
                out.push(Draw::group(Matrix::translate(left, top), d.clone()));
            }
            self.header_footer(p, s, &mut out);
            return out;
        }
        let k = set.scale;
        // The titles, then the page's own cells.
        let col_runs = [p.title_cols.clone(), p.cols.clone()];
        let row_runs = [p.title_rows.clone(), p.rows.clone()];
        let width = |r: &Range<u32>| s.xs.at(r.end) - s.xs.at(r.start);
        let height = |r: &Range<u32>| s.ys.at(r.end) - s.ys.at(r.start);
        let heads = if set.headings { (self.digit * 5.0, s.ys.usual.max(10.0)) } else { (0.0, 0.0) };
        let (w, h) = (width(&col_runs[0]) + width(&col_runs[1]) + heads.0, height(&row_runs[0]) + height(&row_runs[1]) + heads.1);
        let (rw, rh) = (set.size.0 - left - right, set.size.1 - top - bottom);
        let x0 = left + if set.center.0 { ((rw - w * k) / 2.0).max(0.0) } else { 0.0 };
        let y0 = top + if set.center.1 { ((rh - h * k) / 2.0).max(0.0) } else { 0.0 };
        let mut sheet = Vec::new();
        let mut y = heads.1;
        for rows in &row_runs {
            let mut x = heads.0;
            for (last, cols) in [(false, &col_runs[0]), (true, &col_runs[1])] {
                if !rows.is_empty() && !cols.is_empty() {
                    let mut items = self.block(s, rows, cols);
                    for (a, link) in &s.links {
                        let (r0, r1) = (a[0].max(rows.start), (a[2] + 1).min(rows.end));
                        let (c0, c1) = (a[1].max(cols.start), (a[3] + 1).min(cols.end));
                        if r0 < r1 && c0 < c1 {
                            let (dx, dy) = (s.xs.at(cols.start), s.ys.at(rows.start));
                            items.push(Draw::Area { r: Rect::new(s.xs.at(c0) - dx, s.ys.at(r0) - dy, s.xs.at(c1) - dx, s.ys.at(r1) - dy), link: link.clone() });
                        }
                    }
                    for ((r, c), n) in s.comments.iter().filter(|n| rows.contains(&n.0.0) && cols.contains(&n.0.1)) {
                        let last = s.merge_at(*r, *c).map_or(*c, |m| m[3]) + 1;
                        items.push(Draw::Note { x: s.xs.at(last.min(cols.end)) - s.xs.at(cols.start), y: s.ys.at(*r) - s.ys.at(rows.start), note: n.clone() });
                    }
                    let (bw, bh) = (width(cols), height(rows));
                    // Lines at the edges reach over them by half their width.
                    // Text goes on into the empty part of the page.
                    let free = if last { (rw - (x0 - left)) / k - x } else { 0.0 };
                    let clip = Rect::new(-1.2, -1.2, bw.max(free) + 1.2, bh + 1.2);
                    sheet.push(Draw::Group { m: Matrix::translate(x, y), clip: Some(clip), items: Arc::new(items) });
                }
                x += width(cols);
            }
            y += height(rows);
        }
        if set.headings {
            self.headings(s, &row_runs, &col_runs, heads, &mut sheet);
        }
        out.push(Draw::group(Matrix::scale(k, k).concat(&Matrix::translate(x0, y0)), sheet));
        self.header_footer(p, s, &mut out);
        out
    }

    fn headings(&self, s: &Sheet, rows: &[Range<u32>; 2], cols: &[Range<u32>; 2], (hw, hh): (f32, f32), out: &mut Vec<Draw>) {
        let b = Border { width: 0.5, color: [0; 3], kind: BorderKind::Single, space: 0.0 };
        let mut put = |t: String, r: Rect| {
            for [a, c, d, e] in [[r.x0, r.y0, r.x1, r.y0], [r.x0, r.y1, r.x1, r.y1], [r.x0, r.y0, r.x0, r.y1], [r.x1, r.y0, r.x1, r.y1]] {
                draw_border(out, &b, a, c, d, e);
            }
            let st = &self.usual;
            let sh = Shaped::new(&self.res.fonts, &[Piece::Text(st.clone(), t)], st, false);
            for l in sh.lines(&LineStyle { align: Align::Center, nowrap: true, ..LineStyle::default() }, &mut |_, _| (r.x0, r.x1, 0.0)) {
                let y = r.y0 + (r.height() - l.height) / 2.0;
                draw_line(out, l, 0.0, y);
            }
        };
        let mut x = hw;
        for c in cols.iter().flat_map(|c| c.clone()) {
            let w = s.xs.size(c);
            let mut n = c as i64;
            let mut name = String::new();
            while n >= 0 {
                name.insert(0, (b'A' + (n % 26) as u8) as char);
                n = n / 26 - 1;
            }
            put(name, Rect::new(x, 0.0, x + w, hh));
            x += w;
        }
        let mut y = hh;
        for r in rows.iter().flat_map(|r| r.clone()) {
            let h = s.ys.size(r);
            put((r + 1).to_string(), Rect::new(0.0, y, hw, y + h));
            y += h;
        }
    }

    /// The cells of a rectangle, its corner at the origin.
    fn block(&self, s: &Sheet, rows: &Range<u32>, cols: &Range<u32>) -> Vec<Draw> {
        let (ox, oy) = (s.xs.at(cols.start), s.ys.at(rows.start));
        let place = |r0: u32, c0: u32, r1: u32, c1: u32| Rect::new(s.xs.at(c0) - ox, s.ys.at(r0) - oy, s.xs.at(c1 + 1) - ox, s.ys.at(r1 + 1) - oy);
        let (mut fills, mut grid, mut lines, mut texts) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
        let mut at = s.rows.partition_point(|r| r.index < rows.start);
        let mut merged: Vec<[u32; 4]> = Vec::new();
        for r in rows.clone() {
            if s.ys.size(r) <= 0.0 {
                while s.rows.get(at).is_some_and(|x| x.index <= r) {
                    at += 1;
                }
                continue;
            }
            let row = s.rows.get(at).filter(|x| x.index == r);
            at += row.is_some() as usize;
            for c in cols.clone() {
                if s.xs.size(c) <= 0.0 {
                    continue;
                }
                let m = s.merge_at(r, c).copied();
                if let Some(m) = m {
                    if !merged.contains(&m) {
                        merged.push(m);
                    }
                }
                let (st, k) = self.style_at(s, row, c);
                let ch = s.changes.get(&(r, c));
                let b = place(r, c, r, c);
                if m.is_none() {
                    if let Some(f) = ch.and_then(|c| c.fill).or(st.fill) {
                        fills.push(Draw::Rect { r: b, color: f, alpha: 1.0 });
                    } else if s.setup.grid {
                        let g = Border { width: 0.35, color: [160; 3], kind: BorderKind::Single, space: 0.0 };
                        draw_border(&mut grid, &g, b.x0, b.y1, b.x1, b.y1);
                        draw_border(&mut grid, &g, b.x1, b.y0, b.x1, b.y1);
                        draw_border(&mut grid, &g, b.x0, b.y0, b.x1, b.y0);
                        draw_border(&mut grid, &g, b.x0, b.y0, b.x0, b.y1);
                    }
                }
                // Lines within a merged cell are not drawn.
                let inner = m.map_or([false; 4], |m| [r > m[0], c < m[3], r < m[2], c > m[1]]);
                let sides = [[b.x0, b.y0, b.x1, b.y0], [b.x1, b.y0, b.x1, b.y1], [b.x0, b.y1, b.x1, b.y1], [b.x0, b.y0, b.x0, b.y1]];
                for i in 0..4 {
                    if let (Some(l), false) = (ch.and_then(|c| c.borders[i]).or(st.borders[i]), inner[i]) {
                        let [x0, y0, x1, y1] = sides[i];
                        let h = l.width / 2.0;
                        if i % 2 == 0 { draw_border(&mut lines, &l, x0 - h, y0, x1 + h, y1) } else { draw_border(&mut lines, &l, x0, y0, x1, y1) }
                    }
                }
                for (i, (y0, y1)) in [(4, (b.y0, b.y1)), (5, (b.y1, b.y0))] {
                    if let Some(l) = st.borders[i] {
                        let mut p = Path::new();
                        p.move_to(b.x0, y0);
                        p.line_to(b.x1, y1);
                        lines.push(Draw::Path { path: Arc::new(p), even_odd: false, fill: None, pen: Some(Pen::new(l.color, l.width)), m: Matrix::IDENTITY });
                    }
                }
                if let (Some(k), None) = (k, m) {
                    self.cell(s, row.unwrap(), k, st, ch, b, (ox, cols), &mut texts);
                }
            }
            // Text of cells left of here may reach in.
            if let Some(row) = row {
                for (k, c) in row.cells.iter().enumerate().filter(|(_, c)| c.col < cols.start && matches!(c.value, Value::Text(_))).rev().take(1) {
                    let st = self.styles.get(c.style as usize).unwrap_or(&self.styles[0]);
                    if s.merge_at(r, c.col).is_none() && !st.wrap {
                        self.cell(s, row, k, st, s.changes.get(&(r, c.col)), place(r, c.col, r, c.col), (ox, cols), &mut texts);
                    }
                }
            }
        }
        for m in merged {
            let b = place(m[0], m[1], m[2], m[3]);
            let row = s.rows.binary_search_by_key(&m[0], |r| r.index).ok().map(|i| &s.rows[i]);
            let (st, k) = self.style_at(s, row, m[1]);
            let ch = s.changes.get(&(m[0], m[1]));
            if let Some(f) = ch.and_then(|c| c.fill).or(st.fill) {
                fills.push(Draw::Rect { r: b, color: f, alpha: 1.0 });
            }
            if let Some(k) = k {
                self.cell(s, row.unwrap(), k, st, ch, b, (ox, cols), &mut texts);
            }
        }
        let mut out = grid;
        out.append(&mut fills);
        out.append(&mut lines);
        out.append(&mut texts);
        let area = Rect::new(ox, oy, s.xs.at(cols.end), s.ys.at(rows.end));
        for (r, d) in &s.drawings {
            if !r.intersect(&area).is_empty() {
                out.push(Draw::group(Matrix::translate(-ox, -oy), d.clone()));
            }
        }
        out
    }

    /// What a cell shows: text, colour of its format, and whether it is a
    /// number.
    fn shown(&self, c: &CellData, st: &Style, zeros: bool) -> (String, Option<[u8; 3]>, Option<f64>, Option<(usize, char)>) {
        match &c.value {
            Value::Empty => Default::default(),
            Value::Num(0.0) if !zeros => Default::default(),
            Value::Num(v) => {
                let f = numfmt::format_in(&st.format, *v, self.base1904, self.res.fonts.place);
                match &c.shown {
                    Some(t) => (t.to_string(), f.color, Some(*v), None),
                    None => (f.text, f.color, Some(*v), f.fill),
                }
            }
            Value::Text(t) => (if &*st.format == "General" || &*st.format == "@" { t.to_string() } else { numfmt::format_text(&st.format, t) }, None, None, None),
            v => (formula::text(v), None, None, None),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn cell(&self, s: &Sheet, row: &Row, k: usize, st: &Style, ch: Option<&Change>, b: Rect, (ox, page): (f32, &Range<u32>), out: &mut Vec<Draw>) {
        let c = &row.cells[k];
        let mut b = b;
        if let Some(ch) = ch {
            if let Some((t, color)) = ch.bar {
                let w = (b.width() - 2.0) * t;
                let mut p = Path::new();
                p.rect(b.x0 + 1.0, b.y0 + 1.0, w.max(0.5), (b.height() - 2.0).max(0.5));
                let stops = vec![(0.0, color, 1.0), (1.0, super::drawing::lighter(color, 0.7), 1.0)];
                let g = super::draw::Gradient { stops, kind: super::draw::GradientKind::Linear(0.0) };
                out.push(Draw::Path { path: Arc::new(p), even_odd: false, fill: Some(super::draw::Fill::Gradient(Arc::new(g))), pen: None, m: Matrix::IDENTITY });
            }
            if let Some(i) = ch.icon {
                let d = (b.height() - 2.0).min(st.font.size);
                icon(out, i, b.x0 + 2.0, b.y1 - 1.0 - d, d);
                b.x0 += d + 2.0;
            }
            if ch.hide_value {
                return;
            }
        }
        let (text, color, num, fill) = self.shown(c, st, s.zeros);
        if text.is_empty() {
            return;
        }
        let mut face = None;
        if let Some(ch) = ch.filter(|c| c.color.is_some() || c.bold.is_some() || c.italic.is_some() || c.strike.is_some() || c.underline.is_some()) {
            let f = Font {
                color: ch.color.or(st.font.color),
                bold: ch.bold.unwrap_or(st.font.bold),
                italic: ch.italic.unwrap_or(st.font.italic),
                strike: ch.strike.unwrap_or(st.font.strike),
                underline: ch.underline.or(st.font.underline),
                ..st.font.clone()
            };
            face = Some(char_style(&self.res.fonts, &f));
        }
        if let Some(c) = color {
            face = Some(Arc::new(CharStyle { color: c, ..(**face.as_ref().unwrap_or(&st.face)).clone() }));
        }
        let end = face.as_ref().unwrap_or(&st.face).clone();
        let fonts = &self.res.fonts;
        let across = match st.across {
            Across::General if num.is_some() => Across::Right,
            Across::General if matches!(c.value, Value::Bool(_) | Value::Error(_)) => Across::Center,
            Across::General if st.turn > 0 && st.turn <= 90 && st.turn != 255 => Across::Right,
            Across::General => Across::Left,
            a => a,
        };
        let indent = st.indent * self.digit * 1.3 + st.margin;
        let [above, after, below, before] = st.pad;
        if st.turn != 0 {
            return self.turned(c, st, &text, face.as_ref(), &end, b, across, out);
        }
        let wraps = st.wrap && num.is_none();
        let room = (b.width() - before - after - indent).max(1.0);
        let mut text = text;
        let mut shaped = Shaped::new(fonts, &pieces(c, st, &text, face.as_ref()), &end, false);
        let mut width = shaped.widths().1;
        let mut k = 1f32;
        // Excel sees whether numbers fit with digits of whole pixels.
        let digit = end.face.glyph('0').map_or(0.5, |g| g.1) * end.size;
        let whole = (digit * 96.0 / 72.0).round().max(1.0) * 72.0 / 96.0 / digit.max(0.1);
        if let (Some((at, ch)), true) = (fill, width < room) {
            // Filled up with a character, as accounting formats are.
            let one = Shaped::new(fonts, &[Piece::Text(end.clone(), ch.to_string())], &end, false).widths().1.max(0.5);
            let n = ((room - width) / one).floor().min(500.0) as usize;
            text.insert_str(at, &ch.to_string().repeat(n));
            shaped = Shaped::new(fonts, &pieces(c, st, &text, face.as_ref()), &end, false);
            width = shaped.widths().1;
        } else if st.shrink && width > room {
            k = room / width;
        } else if let (Some(v), true) = (num, width * whole > room + after) {
            // Numbers are not cut: fewer digits, or signs that they do not fit.
            let mut fits = false;
            if &*st.format == "General" {
                if let Some(t) = numfmt::general_in(v, ((room + after) / (digit * whole)) as usize) {
                    (text, fits) = (numfmt::local(t, self.res.fonts.place), true);
                }
            }
            if !fits {
                let one = end.face.glyph('#').map_or(0.55, |g| g.1) * end.size;
                text = "#".repeat(((room + after) / one).floor().max(1.0) as usize);
            }
            shaped = Shaped::new(fonts, &[Piece::Text(end.clone(), text.clone())], &end, false);
            width = shaped.widths().1;
        }
        let align = match across {
            Across::Center | Across::Over => Align::Center,
            Across::Right => Align::Right,
            Across::Justify => Align::Justify,
            _ => Align::Left,
        };
        let (mut x0, mut x1) = (b.x0 + before, b.x1 - after);
        match across {
            Across::Right => x1 -= indent,
            Across::Center | Across::Over => {}
            _ => x0 += indent,
        }
        // Long text goes over empty cells beside it.
        let mut clip = b;
        let merged = s.merge_at(row.index, c.col).is_some();
        if !wraps && width * k > x1 - x0 && num.is_none() && !merged && !text.contains('\n') {
            let filled = |col: u32| row.cells.binary_search_by_key(&col, |c| c.col).is_ok_and(|i| row.cells[i].value != Value::Empty) || s.merge_at(row.index, col).is_some();
            let mut more = width * k - (x1 - x0);
            if matches!(across, Across::Center | Across::Over) {
                more /= 2.0;
            }
            if across != Across::Right {
                let mut n = c.col + 1;
                while clip.x1 < x1 + more && n < page.end.max(c.col + 1) + 60 && !filled(n) {
                    clip.x1 = s.xs.at(n + 1) - ox;
                    n += 1;
                }
            }
            if matches!(across, Across::Right | Across::Center | Across::Over) {
                let mut n = c.col;
                while clip.x0 > x0 - more && n > 0 && !filled(n - 1) {
                    n -= 1;
                    clip.x0 = s.xs.at(n) - ox;
                }
            }
        }
        let ls = LineStyle { align: if wraps { align } else { Align::Left }, nowrap: !wraps, ..LineStyle::default() };
        let lines: Vec<Line> = shaped.lines(&ls, &mut |_, _| (0.0, x1 - x0, 0.0));
        let height: f32 = lines.iter().map(|l| l.height).sum::<f32>() * k;
        let mut y = match st.down {
            Down::Top | Down::Justify => b.y0 + above,
            Down::Center => (b.y0 + b.y1 - height) / 2.0,
            Down::Bottom => b.y1 - height - below,
        };
        if height > b.height() && st.down != Down::Bottom {
            y = y.max(b.y0);
        }
        let mut items = Vec::new();
        for l in lines {
            let x = match align {
                _ if wraps => x0,
                Align::Center => (b.x0 + b.x1 - l.width * k) / 2.0,
                Align::Right => x1 - l.width * k,
                _ => x0,
            };
            let h = l.height;
            if k == 1.0 {
                draw_line(&mut items, l, x, y);
            } else {
                let mut d = Vec::new();
                draw_line(&mut d, l, 0.0, 0.0);
                items.push(Draw::group(Matrix::scale(k, k).concat(&Matrix::translate(x, y)), d));
            }
            y += h * k;
        }
        let over = width * k > clip.width() - 0.5 || height > b.height() + 1.0;
        if over {
            out.push(Draw::Group { m: Matrix::IDENTITY, clip: Some(clip), items: Arc::new(items) });
        } else {
            out.append(&mut items);
        }
    }

    /// Text at an angle, or with its letters below each other.
    #[allow(clippy::too_many_arguments)]
    fn turned(&self, c: &CellData, st: &Style, text: &str, face: Option<&Arc<CharStyle>>, end: &Arc<CharStyle>, b: Rect, across: Across, out: &mut Vec<Draw>) {
        let fonts = &self.res.fonts;
        let mut items = Vec::new();
        if st.turn == 255 {
            let step = end.size * 1.15;
            let n = text.chars().count() as f32;
            let mut y = match st.down {
                Down::Top | Down::Justify => b.y0,
                Down::Center => (b.y0 + b.y1 - n * step) / 2.0,
                Down::Bottom => b.y1 - n * step,
            };
            for ch in text.chars() {
                let sh = Shaped::new(fonts, &[Piece::Text(end.clone(), ch.to_string())], end, false);
                for l in sh.lines(&LineStyle { align: Align::Center, nowrap: true, ..LineStyle::default() }, &mut |_, _| (b.x0, b.x1, 0.0)) {
                    draw_line(&mut items, l, 0.0, y);
                }
                y += step;
            }
            out.push(Draw::Group { m: Matrix::IDENTITY, clip: Some(b), items: Arc::new(items) });
            return;
        }
        // Counterclockwise up to 90; beyond that, clockwise.
        let a = if st.turn > 90 { (st.turn - 90) as f32 } else { -(st.turn as f32) };
        let sh = Shaped::new(fonts, &pieces(c, st, text, face), end, false);
        let wraps = st.wrap && a.abs() == 90.0;
        let [above, after, below, before] = st.pad;
        let len = if wraps { (b.height() - above.max(INSET) - below.max(INSET)).max(1.0) } else { sh.widths().1 };
        let lines = sh.lines(&LineStyle { align: if wraps { Align::Center } else { Align::Left }, nowrap: !wraps, ..LineStyle::default() }, &mut |_, _| (0.0, len, 0.0));
        let h: f32 = lines.iter().map(|l| l.height).sum();
        let mut y = 0.0;
        for l in lines {
            let k = l.height;
            draw_line(&mut items, l, 0.0, y);
            y += k;
        }
        // The turned box within the cell.
        let m = Matrix::translate(-len / 2.0, -h / 2.0).concat(&Matrix::rotate(a));
        let r = m.transform_rect(&Rect::new(0.0, 0.0, len, h));
        let x = match across {
            Across::Center | Across::Over => (b.x0 + b.x1) / 2.0,
            Across::Right => b.x1 - after - r.x1,
            _ => b.x0 + before - r.x0,
        };
        let y = match st.down {
            Down::Top | Down::Justify => b.y0 + above.max(INSET) - r.y0,
            Down::Center => (b.y0 + b.y1) / 2.0,
            Down::Bottom => b.y1 - below.max(INSET) - r.y1,
        };
        out.push(Draw::group(m.concat(&Matrix::translate(x, y)), items));
    }

    fn header_footer(&self, p: &PageSpec, s: &Sheet, out: &mut Vec<Draw>) {
        let set = &s.setup;
        let k = if p.first { 0 } else if p.number % 2 == 0 { 1 } else { 2 };
        let [_, right, _, left, head, foot] = set.margin;
        let (x0, x1) = (left, set.size.0 - right);
        for (code, top) in [(&set.header[k], true), (&set.footer[k], false)] {
            let Some(code) = code else { continue };
            for (i, runs) in self.header_parts(code, p, s).into_iter().enumerate() {
                if runs.is_empty() {
                    continue;
                }
                let end = self.usual.clone();
                let sh = Shaped::new(&self.res.fonts, &runs, &end, false);
                let ls = LineStyle { align: [Align::Left, Align::Center, Align::Right][i], nowrap: true, ..LineStyle::default() };
                let lines = sh.lines(&ls, &mut |_, _| (x0, x1, 0.0));
                let h: f32 = lines.iter().map(|l| l.height).sum();
                let mut y = if top { head } else { set.size.1 - foot - h };
                for l in lines {
                    let k = l.height;
                    draw_line(out, l, 0.0, y);
                    y += k;
                }
            }
        }
    }

    /// The left, middle and right part of a header or footer code.
    fn header_parts(&self, code: &str, p: &PageSpec, s: &Sheet) -> [Vec<Piece>; 3] {
        let mut out: [Vec<Piece>; 3] = Default::default();
        let base = Font { name: self.styles[0].font.name.clone(), size: self.usual.size, bold: false, italic: false, underline: None, strike: false, script: 0, color: None };
        let (mut at, mut f) = (1usize, base.clone());
        let mut text = String::new();
        let mut it = code.chars().peekable();
        let fonts = &self.res.fonts;
        let flush = |out: &mut [Vec<Piece>; 3], at: usize, text: &mut String, f: &Font| {
            if !text.is_empty() {
                out[at].push(Piece::Text(char_style(fonts, f), std::mem::take(text)));
            }
        };
        while let Some(c) = it.next() {
            if c != '&' {
                text.push(c);
                continue;
            }
            let Some(n) = it.next() else { break };
            match n {
                'L' | 'C' | 'R' => {
                    flush(&mut out, at, &mut text, &f);
                    at = match n {
                        'L' => 0,
                        'C' => 1,
                        _ => 2,
                    };
                    f = base.clone();
                }
                'P' => text.push_str(&p.number.to_string()),
                'N' => text.push_str(&self.pages.len().to_string()),
                'A' => text.push_str(&s.name),
                'D' | 'T' => {
                    let t = crate::util::local_time();
                    text.push_str(&numfmt::format(if n == 'D' { "yyyy-mm-dd" } else { "hh:mm" }, t / 86_400.0 + 25_569.0, false).text);
                }
                '&' => text.push('&'),
                'B' | 'I' | 'U' | 'E' | 'S' | 'X' | 'Y' => {
                    flush(&mut out, at, &mut text, &f);
                    match n {
                        'B' => f.bold = !f.bold,
                        'I' => f.italic = !f.italic,
                        'U' => f.underline = if f.underline.is_some() { None } else { Some(Underline::Single) },
                        'E' => f.underline = if f.underline.is_some() { None } else { Some(Underline::Double) },
                        'S' => f.strike = !f.strike,
                        'X' => f.script = if f.script == 1 { 0 } else { 1 },
                        _ => f.script = if f.script == -1 { 0 } else { -1 },
                    }
                }
                '"' => {
                    flush(&mut out, at, &mut text, &f);
                    let spec: String = it.by_ref().take_while(|c| *c != '"').collect();
                    let (name, style) = spec.split_once(',').unwrap_or((&spec, ""));
                    if name != "-" && !name.is_empty() {
                        f.name = name.into();
                    }
                    let l = style.to_lowercase();
                    (f.bold, f.italic) = (l.contains("bold"), l.contains("italic"));
                }
                'K' => {
                    flush(&mut out, at, &mut text, &f);
                    let v: String = std::iter::from_fn(|| it.next_if(|c| c.is_ascii_hexdigit())).take(6).collect();
                    f.color = hex(&v);
                }
                d if d.is_ascii_digit() => {
                    flush(&mut out, at, &mut text, &f);
                    let mut v = d.to_string();
                    while let Some(x) = it.next_if(|c| c.is_ascii_digit()) {
                        v.push(x);
                    }
                    f.size = v.parse::<f32>().unwrap_or(11.0).clamp(1.0, 409.0);
                }
                _ => {}
            }
        }
        flush(&mut out, at, &mut text, &f);
        out
    }
}

/// A mark of an icon set: number `i` of `n`, as an arrow or a dot.
fn icon(out: &mut Vec<Draw>, (i, n, arrow): (u8, u8, bool), x: f32, y: f32, d: f32) {
    let t = if n > 1 { i as f32 / (n - 1) as f32 } else { 1.0 };
    let color = if t < 0.34 { [192, 0, 0] } else if t < 0.67 { [255, 192, 0] } else { [0, 146, 69] };
    let mut p = Path::new();
    if arrow {
        let pts = [(0.5, 0.0), (1.0, 0.5), (0.7, 0.5), (0.7, 1.0), (0.3, 1.0), (0.3, 0.5), (0.0, 0.5)];
        for (k, (a, b)) in pts.into_iter().enumerate() {
            if k == 0 { p.move_to(a - 0.5, b - 0.5) } else { p.line_to(a - 0.5, b - 0.5) }
        }
        p.close();
        // Up for the highest, down for the lowest.
        p.transform(&Matrix::rotate((1.0 - t) * 180.0));
    } else {
        super::draw::ellipse(&mut p, 0.0, 0.0, 0.45, 0.45);
    }
    let m = Matrix::scale(d, d).concat(&Matrix::translate(x + d / 2.0, y + d / 2.0));
    out.push(Draw::Path { path: Arc::new(p), even_odd: false, fill: Some(super::draw::Fill::Solid(color, 1.0)), pen: None, m });
}

impl PagedDocument for Workbook {
    fn format(&self) -> &'static str {
        self.kind
    }

    fn page_count(&self) -> usize {
        self.pages.len()
    }

    fn page_size(&self, i: usize) -> (f32, f32) {
        self.pages.get(i).map_or((595.0, 842.0), |p| self.sheets[p.sheet].setup.size)
    }

    fn run_page(&self, i: usize, dev: &mut dyn Device, ctm: &Matrix) {
        self.res.draw(&self.page(i), dev, ctm);
    }

    fn links(&self, i: usize) -> Vec<Link> {
        if self.pages.get(i).is_none_or(|p| self.sheets[p.sheet].links.is_empty()) {
            return Vec::new();
        }
        self.places.links(&self.page(i))
    }

    fn headings(&self) -> Vec<Heading> {
        // A single sheet needs no outline.
        if self.outline && self.places.headings.len() > 1 { self.places.headings.clone() } else { Vec::new() }
    }

    fn info(&self) -> Info {
        self.res.package.info()
    }

    fn comments(&self, i: usize) -> Vec<((f32, f32), Arc<Comment>)> {
        if self.pages.get(i).is_none_or(|p| self.sheets[p.sheet].comments.is_empty()) {
            return Vec::new();
        }
        super::extras::comments(&self.page(i))
    }

    fn fields(&self, i: usize) -> Vec<Field> {
        if !self.fields || self.pages.get(i).is_none_or(|p| self.sheets[p.sheet].drawings.is_empty()) {
            return Vec::new();
        }
        let mut page = super::draw::Page { size: self.page_size(i), items: self.page(i), ..Default::default() };
        super::extras::take(&mut page);
        page.fields
    }

    fn missing_fonts(&self) -> Vec<String> {
        let lost = |s: &Style| s.face.face.lost.is_some();
        if !self.styles.iter().any(lost) && !self.sheets.iter().any(|s| !s.drawings.is_empty()) {
            return Vec::new();
        }
        let pages: Vec<usize> = (0..self.pages.len()).collect();
        let mut v = par_map(&pages, |i| lost_fonts([&self.page(*i)[..]].into_iter())).concat();
        v.sort();
        v.dedup();
        v
    }

    fn caches(&self) -> Option<&DocCaches> {
        Some(&self.res.caches)
    }

    fn page_text(&self, i: usize) -> String {
        text_of(&self.page(i), &self.res)
    }
}
