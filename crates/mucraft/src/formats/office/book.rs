//! Builds workbooks in memory: readers of other spreadsheet formats fill in
//! cells and styles, and the result is laid out like any `.xlsx` file.

use super::package::Package;
use super::word::{emu, escape, hex};
use crate::formats::Comment;
use std::collections::{BTreeMap, HashMap};
use std::fmt::Write;

#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    Blank,
    Num(f64),
    /// A number, date or the like with the text that it showed.
    Shown(f64, String),
    Text(String),
    /// Pieces of text with fonts of their own (where they have one).
    Rich(Vec<(Option<Font>, String)>),
    Bool(bool),
    Error(&'static str),
    /// A formula in A1 notation, to be worked out.
    Formula(String),
}

#[derive(Clone, Debug)]
pub struct Font {
    pub name: String,
    pub size: f32,
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
    pub double_underline: bool,
    pub strike: bool,
    pub color: Option<[u8; 3]>,
    /// 1 superscript, -1 subscript.
    pub script: i8,
}

impl Default for Font {
    fn default() -> Font {
        Font { name: "Arial".into(), size: 10.0, bold: false, italic: false, underline: false, double_underline: false, strike: false, color: None, script: 0 }
    }
}

impl PartialEq for Font {
    fn eq(&self, o: &Font) -> bool {
        self.name == o.name
            && self.size.to_bits() == o.size.to_bits()
            && (self.bold, self.italic, self.underline, self.double_underline, self.strike, self.color, self.script) == (o.bold, o.italic, o.underline, o.double_underline, o.strike, o.color, o.script)
    }
}

/// The look of a cell.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct Look {
    pub font: Font,
    pub fill: Option<[u8; 3]>,
    /// Top, right, bottom, left: the kind of line and its colour.
    pub borders: [Option<(&'static str, [u8; 3])>; 4],
    /// Number format code ("" for General).
    pub format: String,
    /// As SpreadsheetML names them ("" for the usual).
    pub across: &'static str,
    pub down: &'static str,
    pub wrap: bool,
    pub shrink: bool,
    pub indent: u8,
    /// 0 to 90 counterclockwise, 91 to 180 clockwise, 255 stacked.
    pub turn: u8,
    /// For formats that say more than Excel does.
    pub exact: Option<Exact>,
}

/// Measures in points.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct Exact {
    /// Between the edges and the text: top, right, bottom, left.
    pub pad: [f32; 4],
    /// More room before the text.
    pub margin: f32,
    /// Widths of the borders.
    pub widths: [f32; 4],
    /// Lines from the top left and from the bottom left corner: their kind,
    /// colour and width.
    pub diagonal: [Option<(&'static str, [u8; 3], f32)>; 2],
}

#[derive(Clone, Debug, Default)]
pub struct Row {
    pub height: Option<f32>,
    pub hidden: bool,
    pub cells: BTreeMap<u32, (Value, u32)>,
}

#[derive(Clone, Debug)]
pub struct Column {
    pub first: u32,
    pub last: u32,
    /// In characters of the usual font, or in points below zero.
    pub width: Option<f32>,
    pub hidden: bool,
    pub style: u32,
}

#[derive(Clone, Debug)]
pub struct Page {
    /// Number of the paper, or its size in points.
    pub paper: u32,
    pub size: Option<(f32, f32)>,
    pub landscape: bool,
    pub scale: u32,
    /// Pages across and down to fit on (0: as many as needed).
    pub fit: Option<(u32, u32)>,
    /// In points: top, right, bottom, left, header, footer.
    pub margin: [f32; 6],
    /// In Excel's codes, such as `&C&P`.
    pub header: String,
    pub footer: String,
    /// Header and footer of the first page and of even pages, when they have
    /// their own.
    pub first: Option<(String, String)>,
    pub even: Option<(String, String)>,
    pub grid: bool,
    pub headings: bool,
    pub center: (bool, bool),
    pub first_number: Option<i32>,
    pub across_first: bool,
}

impl Default for Page {
    fn default() -> Page {
        Page {
            paper: 9,
            size: None,
            landscape: false,
            scale: 100,
            fit: None,
            margin: [54.0, 50.4, 54.0, 50.4, 21.6, 21.6],
            header: String::new(),
            footer: String::new(),
            first: None,
            even: None,
            grid: false,
            headings: false,
            center: (false, false),
            first_number: None,
            across_first: false,
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct Sheet {
    pub name: String,
    pub hidden: bool,
    pub rows: BTreeMap<u32, Row>,
    pub columns: Vec<Column>,
    /// Width of other columns (as in [`Column`]), height of other rows.
    pub usual: (Option<f32>, Option<f32>),
    /// First row and column, last row and column.
    pub merges: Vec<[u32; 4]>,
    pub links: Vec<([u32; 4], String)>,
    pub row_breaks: Vec<u32>,
    pub col_breaks: Vec<u32>,
    pub page: Page,
    /// The areas to print, and the rows and columns to repeat.
    pub print: Vec<[u32; 4]>,
    pub titles: (Option<(u32, u32)>, Option<(u32, u32)>),
    /// Anchored objects of DrawingML.
    pub drawing: String,
    /// Or a part of the package that has them.
    pub drawing_part: Option<String>,
    /// A chart that fills the sheet.
    pub chart_only: bool,
    pub zeros: bool,
    /// Comments on cells, by row and column.
    pub comments: Vec<((u32, u32), Comment)>,
    /// Conditional formats, as SpreadsheetML has them.
    pub conditional: String,
}

impl Sheet {
    pub fn new(name: &str) -> Sheet {
        Sheet { name: name.to_string(), zeros: true, ..Sheet::default() }
    }

    pub fn set(&mut self, row: u32, col: u32, v: Value, style: u32) {
        self.rows.entry(row).or_default().cells.insert(col, (v, style));
    }
}

pub struct Book {
    pub package: Package,
    pub sheets: Vec<Sheet>,
    looks: Vec<Look>,
    known: HashMap<String, u32>,
    /// Formats that conditions give (`dxf`).
    changes: Vec<String>,
    rels: String,
    ids: u32,
    pub base1904: bool,
    pub title: String,
    pub author: String,
    pub names: Vec<(String, String)>,
}

impl Book {
    /// `usual` is the look of cells that have none, whose font also gives
    /// the width of columns.
    pub fn new(usual: Look) -> Book {
        let mut b = Book {
            package: Package::empty(),
            sheets: Vec::new(),
            looks: Vec::new(),
            known: HashMap::new(),
            changes: Vec::new(),
            rels: String::new(),
            ids: 0,
            base1904: false,
            title: String::new(),
            author: String::new(),
            names: Vec::new(),
        };
        b.look(&usual);
        b
    }

    /// The number of a look.
    pub fn look(&mut self, l: &Look) -> u32 {
        let key = format!("{l:?}");
        *self.known.entry(key).or_insert_with(|| {
            self.looks.push(l.clone());
            self.looks.len() as u32 - 1
        })
    }

    /// The number of what a condition changes in the look of a cell (the
    /// borders count when there are any).
    pub fn change(&mut self, l: &Look) -> usize {
        let mut s = String::from("<dxf><font>");
        let f = &l.font;
        let _ = write!(s, "<b val=\"{}\"/><i val=\"{}\"/><strike val=\"{}\"/><u val=\"{}\"/>", f.bold as u8, f.italic as u8, f.strike as u8, if f.double_underline { "double" } else if f.underline { "single" } else { "none" });
        if let Some(c) = f.color {
            let _ = write!(s, "<color rgb=\"FF{}\"/>", hex(c));
        }
        s.push_str("</font>");
        if let Some(c) = l.fill {
            let _ = write!(s, "<fill><patternFill patternType=\"solid\"><bgColor rgb=\"FF{}\"/></patternFill></fill>", hex(c));
        }
        if l.borders.iter().any(|b| b.is_some()) {
            borders(&mut s, l);
        }
        s.push_str("</dxf>");
        match self.changes.iter().position(|c| *c == s) {
            Some(i) => i,
            None => {
                self.changes.push(s);
                self.changes.len() - 1
            }
        }
    }

    /// Adds an image for use in drawings; returns its relationship.
    pub fn media(&mut self, data: Vec<u8>) -> String {
        self.part("xl/media/i", "img", "image", data)
    }

    /// Adds a chart (a `chartSpace`); returns its relationship.
    pub fn chart(&mut self, xml: String) -> String {
        self.part("xl/charts/c", "xml", "chart", xml.into_bytes())
    }

    fn part(&mut self, path: &str, ext: &str, kind: &str, data: Vec<u8>) -> String {
        self.ids += 1;
        let name = format!("{path}{}.{ext}", self.ids);
        self.package.put(&name, data);
        let _ = write!(self.rels, "<Relationship Id=\"r{}\" Type=\"/{kind}\" Target=\"/{name}\"/>", self.ids);
        format!("r{}", self.ids)
    }

    pub fn finish(mut self) -> Package {
        if self.sheets.is_empty() {
            self.sheets.push(Sheet::new("Sheet1"));
        }
        let mut p = self.package;
        p.put("xl/styles.xml", styles(&self.looks, &self.changes).into_bytes());
        let (mut list, mut rels, mut names) = (String::new(), String::from("<Relationships><Relationship Id=\"st\" Type=\"/styles\" Target=\"/xl/styles.xml\"/>"), String::new());
        for (n, v) in &self.names {
            names.push_str("<definedName name=\"");
            escape(&mut names, n);
            names.push_str("\">");
            escape(&mut names, v);
            names.push_str("</definedName>");
        }
        for (i, s) in self.sheets.iter().enumerate() {
            list.push_str("<sheet name=\"");
            escape(&mut list, &s.name);
            let _ = write!(list, "\" r:id=\"s{i}\"{}/>", if s.hidden { " state=\"hidden\"" } else { "" });
            let _ = write!(rels, "<Relationship Id=\"s{i}\" Type=\"/worksheet\" Target=\"/xl/worksheets/s{i}.xml\"/>");
            if !s.print.is_empty() {
                let a: Vec<String> = s.print.iter().map(|a| format!("S!{}", area(a))).collect();
                let _ = write!(names, "<definedName name=\"_xlnm.Print_Area\" localSheetId=\"{i}\">{}</definedName>", a.join(","));
            }
            let mut t = Vec::new();
            if let Some((a, b)) = s.titles.0 {
                t.push(format!("S!${}:${}", a + 1, b + 1));
            }
            if let Some((a, b)) = s.titles.1 {
                t.push(format!("S!${}:${}", column(a), column(b)));
            }
            if !t.is_empty() {
                let _ = write!(names, "<definedName name=\"_xlnm.Print_Titles\" localSheetId=\"{i}\">{}</definedName>", t.join(","));
            }
            let mut links = String::new();
            p.put(&format!("xl/worksheets/s{i}.xml"), sheet(s, &mut links).into_bytes());
            if !s.drawing.is_empty() {
                p.put(&format!("xl/drawings/d{i}.xml"), format!("<wsDr>{}</wsDr>", s.drawing).into_bytes());
                p.put(&format!("xl/drawings/_rels/d{i}.xml.rels"), format!("<Relationships>{}</Relationships>", self.rels).into_bytes());
                let _ = write!(links, "<Relationship Id=\"dr\" Type=\"/drawing\" Target=\"/xl/drawings/d{i}.xml\"/>");
            }
            if let Some(d) = &s.drawing_part {
                let _ = write!(links, "<Relationship Id=\"dr\" Type=\"/drawing\" Target=\"/{d}\"/>");
            }
            if !s.comments.is_empty() {
                let (mut by, mut x) = (String::new(), String::new());
                for (k, ((r, c), n)) in s.comments.iter().enumerate() {
                    by.push_str("<author>");
                    escape(&mut by, &n.author);
                    by.push_str("</author>");
                    let _ = write!(x, "<comment ref=\"{}{}\" authorId=\"{k}\" date=\"", column(*c), r + 1);
                    escape(&mut x, &n.date);
                    x.push_str("\"><text><t>");
                    escape(&mut x, &n.text);
                    x.push_str("</t></text></comment>");
                }
                p.put(&format!("xl/comments{i}.xml"), format!("<comments><authors>{by}</authors><commentList>{x}</commentList></comments>").into_bytes());
                let _ = write!(links, "<Relationship Id=\"notes\" Type=\"/comments\" Target=\"/xl/comments{i}.xml\"/>");
            }
            p.put(&format!("xl/worksheets/_rels/s{i}.xml.rels"), format!("<Relationships>{links}</Relationships>").into_bytes());
        }
        rels.push_str("</Relationships>");
        let x = format!("<workbook><workbookPr date1904=\"{}\"/><sheets>{list}</sheets><definedNames>{names}</definedNames></workbook>", self.base1904 as u8);
        p.put("xl/workbook.xml", x.into_bytes());
        p.put("xl/_rels/workbook.xml.rels", rels.into_bytes());
        let mut core = String::from("<coreProperties><title>");
        escape(&mut core, &self.title);
        core.push_str("</title><creator>");
        escape(&mut core, &self.author);
        core.push_str("</creator></coreProperties>");
        p.put("docProps/core.xml", core.into_bytes());
        p.put("_rels/.rels", b"<Relationships><Relationship Id=\"d\" Type=\"/officeDocument\" Target=\"xl/workbook.xml\"/><Relationship Id=\"c\" Type=\"/core-properties\" Target=\"docProps/core.xml\"/></Relationships>".to_vec());
        p
    }
}

/// The letters of a column.
pub fn column(c: u32) -> String {
    let mut n = c as i64;
    let mut s = String::new();
    while n >= 0 {
        s.insert(0, (b'A' + (n % 26) as u8) as char);
        n = n / 26 - 1;
    }
    s
}

pub fn area(a: &[u32; 4]) -> String {
    format!("{}{}:{}{}", column(a[1]), a[0] + 1, column(a[3]), a[2] + 1)
}

fn font(s: &mut String, f: &Font, name: &str) {
    let _ = write!(s, "<{name} val=\"");
    escape(s, &f.name);
    let _ = write!(s, "\"/><sz val=\"{}\"/>", f.size);
    for (on, t) in [(f.bold, "<b/>"), (f.italic, "<i/>"), (f.strike, "<strike/>"), (f.double_underline, "<u val=\"double\"/>"), (f.underline && !f.double_underline, "<u/>"), (f.script > 0, "<vertAlign val=\"superscript\"/>"), (f.script < 0, "<vertAlign val=\"subscript\"/>")] {
        if on {
            s.push_str(t);
        }
    }
    if let Some(c) = f.color {
        let _ = write!(s, "<color rgb=\"FF{}\"/>", hex(c));
    }
}

fn borders(s: &mut String, l: &Look) {
    let exact = l.exact.as_ref();
    s.push_str("<border");
    for (n, on) in ["diagonalDown", "diagonalUp"].into_iter().zip(exact.map_or([false; 2], |e| e.diagonal.map(|d| d.is_some()))) {
        if on {
            let _ = write!(s, " {n}=\"1\"");
        }
    }
    s.push('>');
    for (i, (n, b)) in ["top", "right", "bottom", "left"].into_iter().zip(&l.borders).enumerate() {
        if let Some((k, c)) = b {
            let _ = write!(s, "<{n} style=\"{k}\"");
            if let Some(e) = exact {
                let _ = write!(s, " points=\"{}\"", e.widths[i]);
            }
            let _ = write!(s, "><color rgb=\"FF{}\"/></{n}>", hex(*c));
        }
    }
    if let Some((k, c, w)) = exact.and_then(|e| e.diagonal.iter().flatten().next()) {
        let _ = write!(s, "<diagonal style=\"{k}\" points=\"{w}\"><color rgb=\"FF{}\"/></diagonal>", hex(*c));
    }
    s.push_str("</border>");
}

fn styles(looks: &[Look], changes: &[String]) -> String {
    let (mut fonts, mut fills, mut lines, mut formats, mut xfs) = (String::new(), String::new(), String::new(), String::new(), String::new());
    for (i, l) in looks.iter().enumerate() {
        fonts.push_str("<font>");
        font(&mut fonts, &l.font, "name");
        fonts.push_str("</font>");
        match l.fill {
            Some(c) => drop(write!(fills, "<fill><patternFill patternType=\"solid\"><fgColor rgb=\"FF{}\"/></patternFill></fill>", hex(c))),
            None => fills.push_str("<fill><patternFill patternType=\"none\"/></fill>"),
        }
        borders(&mut lines, l);
        let format = if l.format.is_empty() || l.format.eq_ignore_ascii_case("general") {
            0
        } else {
            let _ = write!(formats, "<numFmt numFmtId=\"{}\" formatCode=\"", 200 + i);
            escape(&mut formats, &l.format);
            formats.push_str("\"/>");
            200 + i
        };
        let _ = write!(xfs, "<xf numFmtId=\"{format}\" fontId=\"{i}\" fillId=\"{i}\" borderId=\"{i}\"><alignment");
        if !l.across.is_empty() {
            let _ = write!(xfs, " horizontal=\"{}\"", l.across);
        }
        if !l.down.is_empty() {
            let _ = write!(xfs, " vertical=\"{}\"", l.down);
        }
        let _ = write!(xfs, " wrapText=\"{}\" shrinkToFit=\"{}\" indent=\"{}\" textRotation=\"{}\"/></xf>", l.wrap as u8, l.shrink as u8, l.indent, l.turn);
        if let Some(e) = &l.exact {
            let at = xfs.len() - "</xf>".len();
            xfs.truncate(at);
            let _ = write!(xfs, "<exact top=\"{}\" right=\"{}\" bottom=\"{}\" left=\"{}\" margin=\"{}\"/></xf>", e.pad[0], e.pad[1], e.pad[2], e.pad[3], e.margin);
        }
    }
    format!("<styleSheet><numFmts>{formats}</numFmts><fonts>{fonts}</fonts><fills>{fills}</fills><borders>{lines}</borders><cellXfs>{xfs}</cellXfs><dxfs>{}</dxfs></styleSheet>", changes.concat())
}

fn sheet(s: &Sheet, rels: &mut String) -> String {
    let mut x = String::from(if s.chart_only { "<chartsheet>" } else { "<worksheet>" });
    let g = &s.page;
    if g.fit.is_some() {
        x.push_str("<sheetPr><pageSetUpPr fitToPage=\"1\"/></sheetPr>");
    }
    if !s.zeros {
        x.push_str("<sheetViews><sheetView showZeros=\"0\"/></sheetViews>");
    }
    x.push_str("<sheetFormatPr");
    if let Some(w) = s.usual.0 {
        let _ = write!(x, " defaultColWidth=\"{w}\"");
    }
    if let Some(h) = s.usual.1 {
        let _ = write!(x, " defaultRowHeight=\"{h}\"");
    }
    x.push_str("/>");
    if !s.columns.is_empty() {
        x.push_str("<cols>");
        for c in &s.columns {
            let _ = write!(x, "<col min=\"{}\" max=\"{}\" style=\"{}\" hidden=\"{}\"", c.first + 1, c.last + 1, c.style, c.hidden as u8);
            if let Some(w) = c.width {
                let _ = write!(x, " width=\"{w}\"");
            }
            x.push_str("/>");
        }
        x.push_str("</cols>");
    }
    x.push_str("<sheetData>");
    for (r, row) in &s.rows {
        let _ = write!(x, "<row r=\"{}\"", r + 1);
        if let Some(h) = row.height {
            let _ = write!(x, " ht=\"{h}\" customHeight=\"1\"");
        }
        if row.hidden {
            x.push_str(" hidden=\"1\"");
        }
        x.push('>');
        for (c, (v, style)) in &row.cells {
            let _ = write!(x, "<c r=\"{}{}\" s=\"{style}\"", column(*c), r + 1);
            match v {
                Value::Blank => x.push_str("/>"),
                Value::Num(n) => drop(write!(x, "><v>{n}</v></c>")),
                Value::Shown(n, t) => {
                    let _ = write!(x, "><v>{n}</v><shown>");
                    escape(&mut x, t);
                    x.push_str("</shown></c>");
                }
                Value::Bool(b) => drop(write!(x, " t=\"b\"><v>{}</v></c>", *b as u8)),
                Value::Error(e) => drop(write!(x, " t=\"e\"><v>{e}</v></c>")),
                Value::Text(t) => {
                    x.push_str(" t=\"str\"><v>");
                    escape(&mut x, t);
                    x.push_str("</v></c>");
                }
                Value::Formula(f) => {
                    x.push_str("><f>");
                    escape(&mut x, f);
                    x.push_str("</f></c>");
                }
                Value::Rich(runs) => {
                    x.push_str(" t=\"inlineStr\"><is>");
                    for (f, t) in runs {
                        x.push_str("<r>");
                        if let Some(f) = f {
                            x.push_str("<rPr>");
                            font(&mut x, f, "rFont");
                            x.push_str("</rPr>");
                        }
                        x.push_str("<t xml:space=\"preserve\">");
                        escape(&mut x, t);
                        x.push_str("</t></r>");
                    }
                    x.push_str("</is></c>");
                }
            }
        }
        x.push_str("</row>");
    }
    x.push_str("</sheetData>");
    if !s.merges.is_empty() {
        x.push_str("<mergeCells>");
        for m in &s.merges {
            let _ = write!(x, "<mergeCell ref=\"{}\"/>", area(m));
        }
        x.push_str("</mergeCells>");
    }
    x.push_str(&s.conditional);
    if !s.links.is_empty() {
        x.push_str("<hyperlinks>");
        for (i, (a, to)) in s.links.iter().enumerate() {
            let _ = write!(x, "<hyperlink ref=\"{}\"", area(a));
            match to.strip_prefix('#') {
                Some(l) => {
                    x.push_str(" location=\"");
                    escape(&mut x, l);
                    x.push('"');
                }
                None => {
                    let _ = write!(x, " r:id=\"l{i}\"");
                    let _ = write!(rels, "<Relationship Id=\"l{i}\" Type=\"/hyperlink\" TargetMode=\"External\" Target=\"");
                    escape(rels, to);
                    rels.push_str("\"/>");
                }
            }
            x.push_str("/>");
        }
        x.push_str("</hyperlinks>");
    }
    let _ = write!(
        x,
        "<printOptions gridLines=\"{}\" headings=\"{}\" horizontalCentered=\"{}\" verticalCentered=\"{}\"/>",
        g.grid as u8, g.headings as u8, g.center.0 as u8, g.center.1 as u8
    );
    let m = g.margin.map(|v| v / 72.0);
    let _ = write!(x, "<pageMargins top=\"{}\" right=\"{}\" bottom=\"{}\" left=\"{}\" header=\"{}\" footer=\"{}\"/>", m[0], m[1], m[2], m[3], m[4], m[5]);
    let _ = write!(x, "<pageSetup paperSize=\"{}\" scale=\"{}\"", g.paper, g.scale);
    if let Some((w, h)) = g.size {
        let _ = write!(x, " paperWidth=\"{w}pt\" paperHeight=\"{h}pt\"");
    }
    if let Some((w, h)) = g.fit {
        let _ = write!(x, " fitToWidth=\"{w}\" fitToHeight=\"{h}\"");
    }
    if g.landscape {
        x.push_str(" orientation=\"landscape\"");
    }
    if let Some(n) = g.first_number {
        let _ = write!(x, " useFirstPageNumber=\"1\" firstPageNumber=\"{n}\"");
    }
    if g.across_first {
        x.push_str(" pageOrder=\"overThenDown\"");
    }
    x.push_str("/>");
    let odd = (g.header.clone(), g.footer.clone());
    if !g.header.is_empty() || !g.footer.is_empty() || g.first.is_some() || g.even.is_some() {
        let _ = write!(x, "<headerFooter differentFirst=\"{}\" differentOddEven=\"{}\">", g.first.is_some() as u8, g.even.is_some() as u8);
        for (n, t) in [("odd", Some(&odd)), ("first", g.first.as_ref()), ("even", g.even.as_ref())] {
            let Some((h, f)) = t else { continue };
            for (k, t) in [("Header", h), ("Footer", f)] {
                let _ = write!(x, "<{n}{k}>");
                escape(&mut x, t);
                let _ = write!(x, "</{n}{k}>");
            }
        }
        x.push_str("</headerFooter>");
    }
    for (n, list) in [("rowBreaks", &s.row_breaks), ("colBreaks", &s.col_breaks)] {
        if !list.is_empty() {
            let _ = write!(x, "<{n}>");
            for b in list {
                let _ = write!(x, "<brk id=\"{b}\"/>");
            }
            let _ = write!(x, "</{n}>");
        }
    }
    if !s.drawing.is_empty() || s.drawing_part.is_some() {
        x.push_str("<drawing r:id=\"dr\"/>");
    }
    x.push_str(if s.chart_only { "</chartsheet>" } else { "</worksheet>" });
    x
}

/// Anchors an object at a distance from the sheet's corner.
pub fn place(x: f32, y: f32, w: f32, h: f32, object: &str) -> String {
    format!("<absoluteAnchor><pos x=\"{}\" y=\"{}\"/><ext cx=\"{}\" cy=\"{}\"/>{object}</absoluteAnchor>", emu(x), emu(y), emu(w), emu(h))
}

/// A frame that shows a chart.
pub fn chart_frame(id: &str) -> String {
    format!("<graphicFrame><graphic><graphicData><chart r:id=\"{id}\"/></graphicData></graphic></graphicFrame>")
}
