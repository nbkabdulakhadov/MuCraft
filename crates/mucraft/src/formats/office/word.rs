//! Builds Word documents in memory: readers of other text formats describe
//! what they find, and the result is laid out like any `.docx` file.

use super::package::Package;
use std::fmt::Write;

/// Formatting of characters. Sizes and distances are in points.
#[derive(Clone, Debug, PartialEq)]
pub struct Chars {
    pub font: String,
    /// For East Asian text, when it has a font of its own.
    pub east: String,
    pub size: f32,
    pub bold: bool,
    pub italic: bool,
    /// As WordprocessingML names the kinds ("" for none).
    pub underline: &'static str,
    pub underline_color: Option<[u8; 3]>,
    pub strike: bool,
    pub double_strike: bool,
    pub caps: bool,
    pub small_caps: bool,
    pub hidden: bool,
    pub color: Option<[u8; 3]>,
    /// Opacity (text of shapes only).
    pub alpha: f32,
    pub back: Option<[u8; 3]>,
    /// 1 superscript, -1 subscript.
    pub vert: i8,
    pub rise: f32,
    pub spacing: f32,
    /// Width of the characters (1: as they are).
    pub stretch: f32,
    pub rtl: bool,
    /// Added, or taken out (`true`), since the last version, and by whom.
    pub change: Option<(bool, String)>,
}

impl Default for Chars {
    fn default() -> Chars {
        Chars {
            font: "Times New Roman".into(),
            east: String::new(),
            size: 12.0,
            bold: false,
            italic: false,
            underline: "",
            underline_color: None,
            strike: false,
            double_strike: false,
            caps: false,
            small_caps: false,
            hidden: false,
            color: None,
            alpha: 1.0,
            back: None,
            vert: 0,
            rise: 0.0,
            spacing: 0.0,
            stretch: 1.0,
            rtl: false,
            change: None,
        }
    }
}

/// A line of a border: its kind, width, colour and distance from the text.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Line {
    pub kind: &'static str,
    pub width: f32,
    pub color: [u8; 3],
    pub space: f32,
}

impl Line {
    pub fn single(width: f32, color: [u8; 3]) -> Line {
        Line { kind: "single", width, color, space: 0.0 }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum LineHeight {
    Times(f32),
    Exactly(f32),
    AtLeast(f32),
}

/// A tab stop: where, "left", "center", "right" or "decimal", and what
/// fills it ("dot", "hyphen", "underscore" or "").
#[derive(Clone, Debug, PartialEq)]
pub struct TabStop {
    pub at: f32,
    pub align: &'static str,
    pub leader: &'static str,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Para {
    /// "left", "center", "right", "both" or "distribute".
    pub align: &'static str,
    pub left: f32,
    pub right: f32,
    pub first: f32,
    pub before: f32,
    pub after: f32,
    pub line: LineHeight,
    pub tabs: Vec<TabStop>,
    pub keep_next: bool,
    pub keep_lines: bool,
    pub page_break_before: bool,
    pub widow: bool,
    /// Lines may end within Korean words.
    pub break_words: bool,
    /// No space between paragraphs of the same style.
    pub contextual: bool,
    /// The name of the style, for that.
    pub style: String,
    /// Top, right, bottom, left, between.
    pub borders: [Option<Line>; 5],
    pub shade: Option<[u8; 3]>,
    pub rtl: bool,
    /// Level of a heading, from 1 (0: none).
    pub outline: u8,
    pub frame: Option<Frame>,
}

/// The place of a paragraph, or of a table, that text flows around.
#[derive(Clone, Debug, PartialEq)]
pub struct Frame {
    pub x: f32,
    pub y: f32,
    /// Alignments instead of distances ("" for none).
    pub align: &'static str,
    pub valign: &'static str,
    pub w: f32,
    pub h: f32,
    /// What it is measured from: "text", "margin" or "page".
    pub across: &'static str,
    pub down: &'static str,
    /// Distance to the text, across and down.
    pub dist: (f32, f32),
    /// "drop" or "margin" for drop capitals.
    pub drop: &'static str,
}

impl Default for Frame {
    fn default() -> Frame {
        Frame { x: 0.0, y: 0.0, align: "", valign: "", w: 0.0, h: 0.0, across: "text", down: "text", dist: (0.0, 0.0), drop: "" }
    }
}

impl Default for Para {
    fn default() -> Para {
        Para {
            align: "left",
            left: 0.0,
            right: 0.0,
            first: 0.0,
            before: 0.0,
            after: 0.0,
            line: LineHeight::Times(1.0),
            tabs: Vec::new(),
            keep_next: false,
            keep_lines: false,
            page_break_before: false,
            widow: true,
            break_words: false,
            contextual: false,
            style: String::new(),
            borders: [None; 5],
            shade: None,
            rtl: false,
            outline: 0,
            frame: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Section {
    pub width: f32,
    pub height: f32,
    /// Top, right, bottom, left.
    pub margin: [f32; 4],
    pub header: f32,
    pub footer: f32,
    /// Columns: their widths and the space after each; empty for one.
    pub columns: Vec<(f32, f32)>,
    pub col_line: bool,
    /// "nextPage", "continuous", "evenPage", "oddPage" or "nextColumn".
    pub start: &'static str,
    pub first_number: Option<i32>,
    pub number_format: &'static str,
    /// Ids of the headers and footers for first, even and other pages.
    pub headers: [Option<u32>; 3],
    pub footers: [Option<u32>; 3],
    /// The first page has a header and footer of its own.
    pub title: bool,
    pub valign: &'static str,
    /// Borders around the page: top, right, bottom, left, with their
    /// distance from its edge.
    pub borders: [Option<Line>; 4],
}

impl Default for Section {
    fn default() -> Section {
        Section {
            width: 612.0,
            height: 792.0,
            margin: [72.0; 4],
            header: 36.0,
            footer: 36.0,
            columns: Vec::new(),
            col_line: false,
            start: "nextPage",
            first_number: None,
            number_format: "decimal",
            headers: [None; 3],
            footers: [None; 3],
            title: false,
            valign: "top",
            borders: [None; 4],
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct Cell {
    pub width: f32,
    /// Grid columns it covers (0 counts as 1).
    pub span: usize,
    /// Starts or goes on with a cell over several rows.
    pub merge: Option<bool>,
    /// Top, right, bottom, left.
    pub borders: [Option<Line>; 4],
    pub shade: Option<[u8; 3]>,
    /// A fill of DrawingML, for a gradient or a picture.
    pub fill: String,
    pub pad: Option<[f32; 4]>,
    pub valign: &'static str,
    /// "btLr" or "tbRl" for turned text.
    pub turn: &'static str,
    /// Its paragraphs, as [`Word::close`] returns them.
    pub content: String,
}

#[derive(Clone, Debug, Default)]
pub struct Row {
    pub cells: Vec<Cell>,
    /// At least this high, or exactly.
    pub height: Option<(f32, bool)>,
    pub header: bool,
    pub cant_split: bool,
}

#[derive(Clone, Debug, Default)]
pub struct Table {
    pub rows: Vec<Row>,
    /// Widths of the grid's columns.
    pub grid: Vec<f32>,
    pub indent: f32,
    pub align: &'static str,
    /// Cell margins: top, right, bottom, left.
    pub pad: [f32; 4],
    pub rtl: bool,
    /// Where it floats.
    pub place: Option<Frame>,
}

/// Where something floats: from what and how far, or how it is aligned.
#[derive(Clone, Debug)]
pub struct Float {
    pub across: (&'static str, Spot),
    pub down: (&'static str, Spot),
    /// "None", "Square" or "TopAndBottom".
    pub wrap: &'static str,
    /// Distance to the text: top, right, bottom, left.
    pub dist: [f32; 4],
    pub behind: bool,
    pub z: u32,
}

#[derive(Clone, Copy, Debug)]
pub enum Spot {
    At(f32),
    Align(&'static str),
}

impl Default for Float {
    fn default() -> Float {
        Float { across: ("column", Spot::At(0.0)), down: ("paragraph", Spot::At(0.0)), wrap: "Square", dist: [0.0, 7.0, 0.0, 7.0], behind: false, z: 0 }
    }
}

/// Writes text with the characters that mean something in XML replaced.
pub fn escape(out: &mut String, t: &str) {
    for c in t.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\t' | '\n' | '\r' | ' '.. => out.push(c),
            _ => {}
        }
    }
}

pub fn hex(c: [u8; 3]) -> String {
    format!("{:02X}{:02X}{:02X}", c[0], c[1], c[2])
}

/// Points in twentieths, without useless decimals.
fn tw(v: f32) -> f32 {
    let v = if v.is_finite() { v.clamp(-40_000.0, 40_000.0) } else { 0.0 };
    (v * 200.0).round() / 10.0
}

pub fn emu(v: f32) -> i64 {
    (v.clamp(-1e6, 1e6) as f64 * 12700.0).round() as i64
}

#[derive(Default)]
struct Story {
    body: String,
    runs: String,
    /// Where section properties would go into the last paragraph.
    last: Option<usize>,
}

pub struct Word {
    pub package: Package,
    story: Story,
    open: Vec<Story>,
    rels: String,
    ids: u32,
    notes: [(String, u32); 2],
    /// The formatting of the run before, with its XML.
    format: Option<(Chars, String)>,
    pub even_odd: bool,
    /// The spaces after a paragraph and before the next count both, not only
    /// the larger.
    pub add_spaces: bool,
    /// The end of a paragraph after a page break is on the new page.
    pub split_breaks: bool,
    /// The colour of the pages.
    pub back: Option<[u8; 3]>,
    /// Distance of the usual tab stops, when not half an inch.
    pub tab: f32,
    /// Kinds of fonts ("roman", "swiss" or "modern"), to replace missing
    /// ones by.
    pub fonts: Vec<(String, &'static str)>,
    pub title: String,
    pub author: String,
    links: Vec<usize>,
    /// Parts that use the document's relationships, too.
    shared: Vec<String>,
}

impl Word {
    pub fn new() -> Word {
        Word {
            package: Package::empty(),
            story: Story::default(),
            open: Vec::new(),
            rels: String::new(),
            ids: 0,
            notes: Default::default(),
            format: None,
            even_odd: false,
            add_spaces: true,
            split_breaks: false,
            back: None,
            tab: 36.0,
            fonts: Vec::new(),
            title: String::new(),
            author: String::new(),
            links: Vec::new(),
            shared: Vec::new(),
        }
    }

    fn id(&mut self) -> u32 {
        self.ids += 1;
        self.ids
    }

    /// Whether the open paragraph has anything in it.
    pub fn in_para(&self) -> bool {
        !self.story.runs.is_empty()
    }

    fn run_format(&mut self, c: &Chars) {
        if self.format.as_ref().is_none_or(|f| f.0 != *c) {
            let mut s = String::from("<rPr>");
            char_props(&mut s, c);
            s.push_str("</rPr>");
            self.format = Some((c.clone(), s));
        }
        self.story.runs.push_str(&self.format.as_ref().unwrap().1);
    }

    fn run(&mut self, c: &Chars, inner: &str) {
        self.story.runs.push_str("<r>");
        self.run_format(c);
        self.story.runs.push_str(inner);
        self.story.runs.push_str("</r>");
    }

    /// Text; tabs, line ends and the Word characters for hyphens in it are
    /// what they stand for.
    pub fn text(&mut self, c: &Chars, t: &str) {
        if t.is_empty() {
            return;
        }
        if let Some((gone, by)) = &c.change {
            self.story.runs.push_str(if *gone { "<del author=\"" } else { "<ins author=\"" });
            escape(&mut self.story.runs, by);
            self.story.runs.push_str("\">");
        }
        self.story.runs.push_str("<r>");
        self.run_format(c);
        for part in t.split_inclusive(['\t', '\n', '\u{1E}', '\u{1F}']) {
            let (plain, mark) = match part.char_indices().last() {
                Some((i, m @ ('\t' | '\n' | '\u{1E}' | '\u{1F}'))) => (&part[..i], Some(m)),
                _ => (part, None),
            };
            if !plain.is_empty() {
                self.story.runs.push_str("<t xml:space=\"preserve\">");
                escape(&mut self.story.runs, plain);
                self.story.runs.push_str("</t>");
            }
            self.story.runs.push_str(match mark {
                Some('\t') => "<tab/>",
                Some('\n') => "<br/>",
                Some('\u{1E}') => "<noBreakHyphen/>",
                Some(_) => "<softHyphen/>",
                None => "",
            });
        }
        self.story.runs.push_str("</r>");
        if let Some((gone, _)) = &c.change {
            self.story.runs.push_str(if *gone { "</del>" } else { "</ins>" });
        }
    }

    /// "begin", "separate" or "end" of a form's field, with its data.
    pub fn field_mark(&mut self, c: &Chars, kind: &str, data: &str) {
        self.run(c, &format!("<fldChar fldCharType=\"{kind}\">{data}</fldChar>"));
    }

    /// Adds what is already markup of runs.
    pub fn raw(&mut self, xml: &str) {
        self.story.runs.push_str(xml);
    }

    /// Adds paragraphs, as [`close`](Self::close) returns them.
    pub fn paragraphs(&mut self, xml: &str) {
        self.story.last = None;
        self.story.body.push_str(xml);
    }

    /// Takes the runs of the open paragraph out, to put them elsewhere.
    pub fn take_runs(&mut self) -> String {
        std::mem::take(&mut self.story.runs)
    }

    /// "page" or "column".
    pub fn break_to(&mut self, kind: &str) {
        let _ = write!(self.story.runs, "<r><br type=\"{kind}\"/></r>");
    }

    /// A field that depends on the page ("PAGE", "NUMPAGES"), with what it
    /// showed last.
    pub fn field(&mut self, c: &Chars, code: &str, shown: &str) {
        self.story.runs.push_str("<fldSimple instr=\"");
        escape(&mut self.story.runs, code);
        self.story.runs.push_str("\">");
        self.text(c, if shown.is_empty() { "1" } else { shown });
        self.story.runs.push_str("</fldSimple>");
    }

    pub fn bookmark(&mut self, name: &str) {
        self.story.runs.push_str("<bookmarkStart name=\"");
        escape(&mut self.story.runs, name);
        self.story.runs.push_str("\"/>");
    }

    /// Starts a link to an address, or to a bookmark after `#`.
    pub fn link(&mut self, to: &str) {
        self.links.push(self.story.runs.len());
        self.story.runs.push_str("<hyperlink");
        match to.strip_prefix('#') {
            Some(n) => {
                self.story.runs.push_str(" anchor=\"");
                escape(&mut self.story.runs, n);
            }
            None => {
                let id = self.id();
                let _ = write!(self.rels, "<Relationship Id=\"r{id}\" Type=\"/hyperlink\" TargetMode=\"External\" Target=\"");
                escape(&mut self.rels, to);
                self.rels.push_str("\"/>");
                let _ = write!(self.story.runs, " r:id=\"r{id}");
            }
        }
        self.story.runs.push_str("\">");
    }

    pub fn end_link(&mut self) {
        if self.links.pop().is_some() {
            self.story.runs.push_str("</hyperlink>");
        }
    }

    /// Ends the open paragraph; `end` is the formatting of its mark.
    pub fn para(&mut self, p: &Para, end: &Chars) {
        crate::util::stop::check();
        while !self.links.is_empty() {
            self.end_link();
        }
        self.story.body.push_str("<p><pPr>");
        para_props(&mut self.story.body, p);
        self.story.body.push_str("<rPr>");
        char_props(&mut self.story.body, end);
        if let Some((gone, by)) = &end.change {
            self.story.body.push_str(if *gone { "<del author=\"" } else { "<ins author=\"" });
            escape(&mut self.story.body, by);
            self.story.body.push_str("\"/>");
        }
        self.story.body.push_str("</rPr>");
        self.story.last = Some(self.story.body.len());
        self.story.body.push_str("</pPr>");
        let runs = std::mem::take(&mut self.story.runs);
        self.story.body.push_str(&runs);
        self.story.body.push_str("</p>");
    }

    /// Starts a story of its own: a cell, a header, a note or a text box.
    pub fn open(&mut self) {
        self.open.push(std::mem::take(&mut self.story));
    }

    /// Ends it and returns its paragraphs.
    pub fn close(&mut self) -> String {
        if !self.story.runs.is_empty() {
            self.para(&Para::default(), &Chars::default());
        }
        let outer = self.open.pop().unwrap_or_default();
        std::mem::replace(&mut self.story, outer).body
    }

    pub fn table(&mut self, t: &Table) {
        if t.rows.iter().all(|r| r.cells.is_empty()) {
            return;
        }
        let b = &mut self.story.body;
        self.story.last = None;
        b.push_str("<tbl><tblPr><tblLayout type=\"fixed\"/>");
        let _ = write!(b, "<tblInd w=\"{}\"/>", tw(t.indent));
        if !t.align.is_empty() {
            let _ = write!(b, "<jc val=\"{}\"/>", t.align);
        }
        if t.rtl {
            b.push_str("<bidiVisual/>");
        }
        if let Some(f) = &t.place {
            let _ = write!(b, "<tblpPr horzAnchor=\"{}\" vertAnchor=\"{}\" leftFromText=\"180\" rightFromText=\"180\" ", f.across, f.down);
            let _ = if f.align.is_empty() { write!(b, "tblpX=\"{}\" ", tw(f.x)) } else { write!(b, "tblpXSpec=\"{}\" ", f.align) };
            let _ = if f.valign.is_empty() { write!(b, "tblpY=\"{}\"/>", tw(f.y)) } else { write!(b, "tblpYSpec=\"{}\"/>", f.valign) };
        }
        b.push_str("<tblCellMar>");
        sides(b, &t.pad);
        b.push_str("</tblCellMar></tblPr><tblGrid>");
        for w in &t.grid {
            let _ = write!(b, "<gridCol w=\"{}\"/>", tw(*w));
        }
        b.push_str("</tblGrid>");
        for r in &t.rows {
            b.push_str("<tr><trPr>");
            if let Some((h, exact)) = r.height {
                let _ = write!(b, "<trHeight val=\"{}\"{}/>", tw(h), if exact { " hRule=\"exact\"" } else { "" });
            }
            if r.header {
                b.push_str("<tblHeader/>");
            }
            if r.cant_split {
                b.push_str("<cantSplit/>");
            }
            b.push_str("</trPr>");
            for c in &r.cells {
                let _ = write!(b, "<tc><tcPr><tcW w=\"{}\" type=\"dxa\"/>", tw(c.width));
                if c.span > 1 {
                    let _ = write!(b, "<gridSpan val=\"{}\"/>", c.span);
                }
                match c.merge {
                    Some(true) => b.push_str("<vMerge val=\"restart\"/>"),
                    Some(false) => b.push_str("<vMerge/>"),
                    None => {}
                }
                if c.borders.iter().any(|l| l.is_some()) {
                    b.push_str("<tcBorders>");
                    for (n, l) in ["top", "right", "bottom", "left"].into_iter().zip(&c.borders) {
                        line(b, n, l);
                    }
                    b.push_str("</tcBorders>");
                }
                shade(b, c.shade);
                if !c.fill.is_empty() {
                    let _ = write!(b, "<cellFill>{}</cellFill>", c.fill);
                }
                if let Some(p) = &c.pad {
                    b.push_str("<tcMar>");
                    sides(b, p);
                    b.push_str("</tcMar>");
                }
                if !c.turn.is_empty() {
                    let _ = write!(b, "<textDirection val=\"{}\"/>", c.turn);
                }
                if !c.valign.is_empty() {
                    let _ = write!(b, "<vAlign val=\"{}\"/>", c.valign);
                }
                b.push_str("</tcPr>");
                b.push_str(if c.content.is_empty() { "<p/>" } else { &c.content });
                b.push_str("</tc>");
            }
            b.push_str("</tr>");
        }
        b.push_str("</tbl>");
    }

    /// Adds an image file; returns the id to show it by.
    pub fn media(&mut self, data: Vec<u8>) -> u32 {
        // Metafiles are told from their names when text is extracted.
        let ext = match &data[..data.len().min(4)] {
            [1, 0, 0, 0] if data.get(40..44) == Some(b" EMF") => "emf",
            [0xD7, 0xCD, 0xC6, 0x9A] | [1, 0, 9, 0] => "wmf",
            _ => "img",
        };
        self.media_of(data, ext)
    }

    /// Adds an image file of a kind that its content does not tell.
    pub fn media_of(&mut self, data: Vec<u8>, ext: &str) -> u32 {
        let id = self.id();
        let name = format!("word/media/i{id}.{ext}");
        self.package.put(&name, data);
        let _ = write!(self.rels, "<Relationship Id=\"r{id}\" Type=\"/image\" Target=\"/{name}\"/>");
        id
    }

    /// Adds a chart (a `chartSpace`); returns the id to show it by.
    pub fn chart(&mut self, xml: String) -> u32 {
        let id = self.id();
        let name = format!("word/charts/c{id}.xml");
        self.package.put(&name, xml.into_bytes());
        let _ = write!(self.rels, "<Relationship Id=\"r{id}\" Type=\"/chart\" Target=\"/{name}\"/>");
        id
    }

    /// The drawing of a picture: its size, what is cut off its sides (left,
    /// top, right, bottom, as shares) and the clockwise turn in degrees.
    pub fn picture(id: u32, w: f32, h: f32, crop: [f32; 4], turn: f32) -> String {
        let mut s = format!("<pic><blipFill><blip r:embed=\"r{id}\"/>");
        if crop.iter().any(|c| *c != 0.0) {
            let c = crop.map(|c| (c * 100_000.0) as i64);
            let _ = write!(s, "<srcRect l=\"{}\" t=\"{}\" r=\"{}\" b=\"{}\"/>", c[0], c[1], c[2], c[3]);
        }
        let _ = write!(
            s,
            "<stretch/></blipFill><spPr><xfrm rot=\"{}\"><off x=\"0\" y=\"0\"/><ext cx=\"{}\" cy=\"{}\"/></xfrm><prstGeom prst=\"rect\"/></spPr></pic>",
            (turn * 60_000.0) as i64,
            emu(w),
            emu(h)
        );
        s
    }

    /// Puts a drawing (`pic`, `wsp` and the like) into the line.
    pub fn inline(&mut self, w: f32, h: f32, drawing: &str) {
        if w > 0.0 && h > 0.0 {
            let _ = write!(self.story.runs, "<r><drawing><inline><extent cx=\"{}\" cy=\"{}\"/><graphic><graphicData>{drawing}</graphicData></graphic></inline></drawing></r>", emu(w), emu(h));
        }
    }

    /// Lets a drawing float, anchored at the open paragraph.
    pub fn float(&mut self, w: f32, h: f32, f: &Float, drawing: &str) {
        let r = &mut self.story.runs;
        let d = f.dist.map(emu);
        let _ = write!(r, "<r><drawing><anchor distT=\"{}\" distR=\"{}\" distB=\"{}\" distL=\"{}\" relativeHeight=\"{}\" behindDoc=\"{}\">", d[0], d[1], d[2], d[3], f.z, f.behind as u8);
        for (n, (from, at)) in [("positionH", f.across), ("positionV", f.down)] {
            let _ = write!(r, "<{n} relativeFrom=\"{from}\">");
            let _ = match at {
                Spot::At(v) => write!(r, "<posOffset>{}</posOffset>", emu(v)),
                Spot::Align(a) => write!(r, "<align>{a}</align>"),
            };
            let _ = write!(r, "</{n}>");
        }
        let _ = write!(r, "<extent cx=\"{}\" cy=\"{}\"/><wrap{}/><graphic><graphicData>{drawing}</graphicData></graphic></anchor></drawing></r>", emu(w), emu(h), f.wrap);
    }

    /// A text box: a rectangle with paragraphs in it.
    pub fn text_box(w: f32, h: f32, fill: Option<[u8; 3]>, pen: Option<(f32, [u8; 3])>, inset: [f32; 4], grow: bool, content: &str) -> String {
        let mut s = format!("<wsp><spPr><xfrm><off x=\"0\" y=\"0\"/><ext cx=\"{}\" cy=\"{}\"/></xfrm><prstGeom prst=\"rect\"/>", emu(w), emu(h));
        match fill {
            Some(c) => drop(write!(s, "<solidFill><srgbClr val=\"{}\"/></solidFill>", hex(c))),
            None => s.push_str("<noFill/>"),
        }
        match pen {
            Some((w, c)) => drop(write!(s, "<ln w=\"{}\"><solidFill><srgbClr val=\"{}\"/></solidFill></ln>", emu(w), hex(c))),
            None => s.push_str("<ln><noFill/></ln>"),
        }
        let i = inset.map(emu);
        let _ = write!(s, "</spPr><txbx><txbxContent>{content}</txbxContent></txbx><bodyPr tIns=\"{}\" rIns=\"{}\" bIns=\"{}\" lIns=\"{}\">{}</bodyPr></wsp>", i[0], i[1], i[2], i[3], if grow { "<spAutoFit/>" } else { "" });
        s
    }

    /// Adds a comment at this place of the text.
    pub fn comment(&mut self, c: &crate::formats::Comment) {
        let _ = write!(self.story.runs, "<r>{}</r>", super::extras::note(c, (0.0, 0.0)));
    }

    /// Adds a note with the given paragraphs and refers to it.
    pub fn note(&mut self, c: &Chars, content: &str, end: bool) {
        let n = &mut self.notes[end as usize];
        n.1 += 1;
        let id = n.1;
        let tag = if end { "endnote" } else { "footnote" };
        let _ = write!(n.0, "<{tag} id=\"{id}\">{content}</{tag}>");
        let raised = Chars { vert: 1, ..c.clone() };
        self.run(&raised, &format!("<{tag}Reference id=\"{id}\"/>"));
    }

    /// Within a note: its number.
    pub fn note_mark(&mut self, c: &Chars, end: bool) {
        let raised = Chars { vert: 1, ..c.clone() };
        self.run(&raised, if end { "<endnoteRef/>" } else { "<footnoteRef/>" });
    }

    /// Adds a header or footer with the given paragraphs; returns its id.
    /// Pictures are known in it by the same ids.
    pub fn header(&mut self, content: &str, footer: bool) -> u32 {
        let id = self.id();
        let tag = if footer { "footer" } else { "header" };
        let name = format!("word/h{id}.xml");
        self.package.put(&name, format!("<{0}>{content}</{0}>", if footer { "ftr" } else { "hdr" }).into_bytes());
        let _ = write!(self.rels, "<Relationship Id=\"r{id}\" Type=\"/{tag}\" Target=\"/{name}\"/>");
        self.shared.push(name);
        id
    }

    /// Ends a section after the last paragraph.
    pub fn section(&mut self, s: &Section) {
        if self.in_para() || self.story.last.is_none() {
            let tiny = Chars { size: 1.0, ..Chars::default() };
            self.para(&Para { line: LineHeight::Exactly(1.0), ..Para::default() }, &tiny);
        }
        let mut x = String::new();
        section_props(&mut x, s);
        if let Some(at) = self.story.last.take() {
            self.story.body.insert_str(at, &x);
        }
    }

    /// The finished document, whose last section is `last`.
    pub fn finish(mut self, last: &Section) -> Package {
        while !self.open.is_empty() {
            self.close();
        }
        if self.in_para() || self.story.body.is_empty() {
            self.para(&Para::default(), &Chars::default());
        }
        let mut x = std::mem::take(&mut self.story.body);
        let back = self.back.map(|c| format!("<background color=\"{}\"/>", hex(c))).unwrap_or_default();
        x.insert_str(0, &format!("<document>{back}<body>"));
        section_props(&mut x, last);
        x.push_str("</body></document>");
        let mut p = self.package;
        p.put("word/document.xml", x.into_bytes());
        for (i, (n, (text, count))) in ["footnotes", "endnotes"].into_iter().zip(&self.notes).enumerate() {
            if *count > 0 {
                let _ = write!(self.rels, "<Relationship Id=\"n{i}\" Type=\"/{n}\" Target=\"/word/{n}.xml\"/>");
                p.put(&format!("word/{n}.xml"), format!("<{n}>{text}</{n}>").into_bytes());
                self.shared.push(format!("word/{n}.xml"));
            }
        }
        let _ = write!(self.rels, "<Relationship Id=\"set\" Type=\"/settings\" Target=\"/word/settings.xml\"/>");
        let mut kinds = String::from("<fonts>");
        for (n, k) in &self.fonts {
            kinds.push_str("<font name=\"");
            escape(&mut kinds, n);
            let _ = write!(kinds, "\"><family val=\"{k}\"/></font>");
        }
        kinds.push_str("</fonts>");
        p.put("word/fontTable.xml", kinds.into_bytes());
        let _ = write!(self.rels, "<Relationship Id=\"fonts\" Type=\"/fontTable\" Target=\"/word/fontTable.xml\"/>");
        let even = if self.even_odd { "<evenAndOddHeaders/>" } else { "" };
        let add = if self.add_spaces { "<doNotUseHTMLParagraphAutoSpacing/>" } else { "" };
        let split = if self.split_breaks { "<splitPgBreakAndParaMark/>" } else { "" };
        let shown = if self.back.is_some() { "<displayBackgroundShape/>" } else { "" };
        p.put("word/settings.xml", format!("<settings>{shown}{even}<defaultTabStop val=\"{}\"/><compat>{add}{split}<compatSetting name=\"compatibilityMode\" val=\"15\"/></compat></settings>", tw(self.tab)).into_bytes());
        let rels = format!("<Relationships>{}</Relationships>", self.rels).into_bytes();
        for part in self.shared {
            p.put(&format!("word/_rels/{}.rels", part.trim_start_matches("word/")), rels.clone());
        }
        p.put("word/_rels/document.xml.rels", rels);
        let mut core = String::from("<coreProperties><title>");
        escape(&mut core, &self.title);
        core.push_str("</title><creator>");
        escape(&mut core, &self.author);
        core.push_str("</creator></coreProperties>");
        p.put("docProps/core.xml", core.into_bytes());
        p.put("_rels/.rels", b"<Relationships><Relationship Id=\"d\" Type=\"/officeDocument\" Target=\"word/document.xml\"/><Relationship Id=\"c\" Type=\"/core-properties\" Target=\"docProps/core.xml\"/></Relationships>".to_vec());
        p
    }
}

fn sides(b: &mut String, p: &[f32; 4]) {
    for (n, v) in ["top", "right", "bottom", "left"].into_iter().zip(p) {
        let _ = write!(b, "<{n} w=\"{}\" type=\"dxa\"/>", tw(*v));
    }
}

fn line(b: &mut String, name: &str, l: &Option<Line>) {
    if let Some(l) = l {
        let _ = write!(b, "<{name} val=\"{}\" sz=\"{}\" color=\"{}\" space=\"{}\"/>", l.kind, (l.width * 8.0).clamp(2.0, 96.0), hex(l.color), l.space.max(0.0));
    }
}

fn shade(b: &mut String, c: Option<[u8; 3]>) {
    if let Some(c) = c {
        let _ = write!(b, "<shd val=\"clear\" fill=\"{}\"/>", hex(c));
    }
}

fn char_props(s: &mut String, c: &Chars) {
    s.push_str("<rFonts");
    for n in ["ascii", "hAnsi", "cs", "eastAsia"] {
        let f = if n == "eastAsia" && !c.east.is_empty() { &c.east } else { &c.font };
        let _ = write!(s, " {n}=\"");
        escape(s, f);
        s.push('"');
    }
    s.push_str("/>");
    let mut on = |v: bool, n: &str| {
        if v {
            s.push_str(n);
        }
    };
    on(c.bold, "<b/><bCs/>");
    on(c.italic, "<i/><iCs/>");
    on(c.strike, "<strike/>");
    on(c.double_strike, "<dstrike/>");
    on(c.caps, "<caps/>");
    on(c.small_caps, "<smallCaps/>");
    on(c.hidden, "<vanish/>");
    on(c.rtl, "<rtl/>");
    let z = (c.size * 2.0).clamp(1.0, 3276.0);
    let _ = write!(s, "<sz val=\"{z}\"/><szCs val=\"{z}\"/>");
    if !c.underline.is_empty() {
        let _ = write!(s, "<u val=\"{}\"", c.underline);
        if let Some(c) = c.underline_color {
            let _ = write!(s, " color=\"{}\"", hex(c));
        }
        s.push_str("/>");
    }
    if let Some(v) = c.color {
        let _ = write!(s, "<color val=\"{}\"/>", hex(v));
    }
    shade(s, c.back);
    if c.vert != 0 {
        let _ = write!(s, "<vertAlign val=\"{}\"/>", if c.vert > 0 { "superscript" } else { "subscript" });
    }
    if c.rise != 0.0 {
        let _ = write!(s, "<position val=\"{}\"/>", c.rise * 2.0);
    }
    if c.spacing != 0.0 {
        let _ = write!(s, "<spacing val=\"{}\"/>", tw(c.spacing));
    }
    if c.stretch != 1.0 {
        let _ = write!(s, "<w val=\"{}\"/>", c.stretch * 100.0);
    }
}

fn para_props(s: &mut String, p: &Para) {
    if !p.style.is_empty() {
        s.push_str("<pStyle val=\"");
        escape(s, &p.style);
        s.push_str("\"/>");
    }
    let mut on = |v: bool, n: &str| {
        if v {
            s.push_str(n);
        }
    };
    on(p.keep_next, "<keepNext/>");
    on(p.keep_lines, "<keepLines/>");
    on(p.page_break_before, "<pageBreakBefore/>");
    on(p.contextual, "<contextualSpacing/>");
    on(p.rtl, "<bidi/>");
    if let Some(f) = &p.frame {
        s.push_str("<framePr");
        if !f.drop.is_empty() {
            let _ = write!(s, " dropCap=\"{}\"", f.drop);
        } else {
            let _ = if f.align.is_empty() { write!(s, " x=\"{}\"", tw(f.x)) } else { write!(s, " xAlign=\"{}\"", f.align) };
            let _ = if f.valign.is_empty() { write!(s, " y=\"{}\"", tw(f.y)) } else { write!(s, " yAlign=\"{}\"", f.valign) };
        }
        if f.w > 0.0 {
            let _ = write!(s, " w=\"{}\"", tw(f.w));
        }
        if f.h > 0.0 {
            let _ = write!(s, " h=\"{}\"", tw(f.h));
        }
        let _ = write!(s, " hSpace=\"{}\" vSpace=\"{}\" hAnchor=\"{}\" vAnchor=\"{}\"/>", tw(f.dist.0), tw(f.dist.1), f.across, f.down);
    }
    let mut on = |v: bool, n: &str| {
        if v {
            s.push_str(n);
        }
    };
    on(p.widow, "<widowControl/>");
    on(!p.widow, "<widowControl val=\"0\"/>");
    on(p.break_words, "<wordWrap val=\"0\"/>");
    if p.borders.iter().any(|b| b.is_some()) {
        s.push_str("<pBdr>");
        for (n, l) in ["top", "right", "bottom", "left", "between"].into_iter().zip(&p.borders) {
            line(s, n, l);
        }
        s.push_str("</pBdr>");
    }
    shade(s, p.shade);
    if !p.tabs.is_empty() {
        s.push_str("<tabs>");
        for t in &p.tabs {
            let _ = write!(s, "<tab val=\"{}\" pos=\"{}\"", t.align, tw(t.at));
            if !t.leader.is_empty() {
                let _ = write!(s, " leader=\"{}\"", t.leader);
            }
            s.push_str("/>");
        }
        s.push_str("</tabs>");
    }
    let (rule, v) = match p.line {
        LineHeight::Times(v) => ("auto", (v * 240.0).max(1.0)),
        LineHeight::Exactly(v) => ("exact", tw(v)),
        LineHeight::AtLeast(v) => ("atLeast", tw(v)),
    };
    let _ = write!(s, "<spacing before=\"{}\" after=\"{}\" line=\"{v}\" lineRule=\"{rule}\"/>", tw(p.before.max(0.0)), tw(p.after.max(0.0)));
    let _ = write!(s, "<ind left=\"{}\" right=\"{}\" ", tw(p.left), tw(p.right));
    let _ = if p.first < 0.0 { write!(s, "hanging=\"{}\"/>", tw(-p.first)) } else { write!(s, "firstLine=\"{}\"/>", tw(p.first)) };
    let _ = write!(s, "<jc val=\"{}\"/>", p.align);
    if p.outline > 0 {
        let _ = write!(s, "<outlineLvl val=\"{}\"/>", p.outline - 1);
    }
}

fn section_props(s: &mut String, x: &Section) {
    s.push_str("<sectPr>");
    for (tag, set) in [("headerReference", &x.headers), ("footerReference", &x.footers)] {
        for (kind, id) in ["first", "even", "default"].into_iter().zip(set) {
            if let Some(id) = id {
                let _ = write!(s, "<{tag} type=\"{kind}\" r:id=\"r{id}\"/>");
            }
        }
    }
    // Broken files may leave no room for text.
    let (w, h) = (x.width.max(72.0), x.height.max(72.0));
    let fit = |a: f32, b: f32, size: f32| if a + b > size - 36.0 { (size - 36.0) / (a + b) } else { 1.0 };
    let (kx, ky) = (fit(x.margin[1], x.margin[3], w), fit(x.margin[0].abs(), x.margin[2].abs(), h));
    let m = [x.margin[0] * ky, x.margin[1] * kx, x.margin[2] * ky, x.margin[3] * kx].map(tw);
    let _ = write!(
        s,
        "<type val=\"{}\"/><pgSz w=\"{}\" h=\"{}\"/><pgMar top=\"{}\" right=\"{}\" bottom=\"{}\" left=\"{}\" header=\"{}\" footer=\"{}\"/><pgNumType fmt=\"{}\"",
        x.start,
        tw(w),
        tw(h),
        m[0],
        m[1],
        m[2],
        m[3],
        tw(x.header),
        tw(x.footer),
        x.number_format
    );
    if let Some(n) = x.first_number {
        let _ = write!(s, " start=\"{n}\"");
    }
    s.push_str("/>");
    if x.columns.len() > 1 {
        let _ = write!(s, "<cols num=\"{}\" equalWidth=\"0\"{}>", x.columns.len(), if x.col_line { " sep=\"1\"" } else { "" });
        for (w, g) in &x.columns {
            let _ = write!(s, "<col w=\"{}\" space=\"{}\"/>", tw(*w), tw(*g));
        }
        s.push_str("</cols>");
    }
    if x.borders.iter().any(|b| b.is_some()) {
        s.push_str("<pgBorders offsetFrom=\"page\">");
        for (n, b) in ["top", "right", "bottom", "left"].into_iter().zip(&x.borders) {
            line(s, n, b);
        }
        s.push_str("</pgBorders>");
    }
    let _ = write!(s, "<vAlign val=\"{}\"/>", x.valign);
    if x.title {
        s.push_str("<titlePg/>");
    }
    s.push_str("</sectPr>");
}

/// A row of a table whose cells are given by where they end.
#[derive(Clone, Debug, Default)]
pub struct EdgeRow {
    pub left: f32,
    /// Each cell with the place of its right edge.
    pub cells: Vec<(f32, Cell)>,
    pub height: Option<(f32, bool)>,
    pub header: bool,
    pub cant_split: bool,
}

impl Table {
    /// A table of rows whose cells end anywhere: the grid has a line at
    /// every place where some cell ends.
    pub fn from_edges(rows: Vec<EdgeRow>) -> Table {
        let mut edges: Vec<f32> = rows.iter().flat_map(|r| std::iter::once(r.left).chain(r.cells.iter().map(|c| c.0))).filter(|v| v.is_finite()).collect();
        edges.sort_by(f32::total_cmp);
        // Lines that nearly meet are one.
        edges.dedup_by(|a, b| (*a - *b).abs() < 0.6);
        let place = |v: f32| edges.partition_point(|e| *e < v - 0.6);
        let left = edges.first().copied().unwrap_or(0.0);
        let mut t = Table { grid: edges.windows(2).map(|w| w[1] - w[0]).collect(), indent: left, ..Table::default() };
        for r in rows {
            let mut at = 0;
            let mut cells = Vec::with_capacity(r.cells.len() + 1);
            let start = place(r.left);
            if start > 0 {
                cells.push(Cell { width: r.left - left, span: start, ..Cell::default() });
                at = start;
            }
            let mut x = r.left;
            for (right, c) in r.cells {
                let k = place(right).max(at + 1);
                cells.push(Cell { width: (right - x).max(0.0), span: k - at, ..c });
                (at, x) = (k, right);
            }
            t.rows.push(Row { cells, height: r.height, header: r.header, cant_split: r.cant_split });
        }
        t
    }
}

/// Tables whose text comes as a stream of paragraphs, each of which says
/// how many tables it is in.
#[derive(Default)]
pub struct Tables {
    open: Vec<Open>,
}

#[derive(Default)]
struct Open {
    rows: Vec<EdgeRow>,
    cells: Vec<String>,
    /// Whether a cell's story is open.
    inside: bool,
    shape: Table,
}

impl Tables {
    pub fn level(&self) -> usize {
        self.open.len()
    }

    /// Opens and closes tables until text goes to a cell `level` tables deep.
    pub fn enter(&mut self, w: &mut Word, level: usize) {
        let level = level.min(32);
        self.leave(w, level);
        loop {
            if let Some(t) = self.open.last_mut().filter(|t| !t.inside) {
                t.inside = true;
                w.open();
            }
            if self.open.len() >= level {
                break;
            }
            self.open.push(Open::default());
        }
    }

    /// Ends the open cell.
    pub fn cell(&mut self, w: &mut Word) {
        if let Some(t) = self.open.last_mut() {
            let s = if t.inside { w.close() } else { String::new() };
            t.inside = false;
            t.cells.push(s);
        }
    }

    /// Forgets cells of the open row that are part of others.
    pub fn drop_cells(&mut self, which: &[usize]) {
        if let Some(t) = self.open.last_mut() {
            for i in which.iter().rev().filter(|i| **i < t.cells.len()).collect::<Vec<_>>() {
                t.cells.remove(*i);
            }
        }
    }

    /// Ends a row of the innermost table; `row` describes its cells, and
    /// `shape` the table.
    pub fn row(&mut self, w: &mut Word, row: EdgeRow, shape: Table) {
        let Some(t) = self.open.last_mut() else { return };
        if t.inside {
            // The mark that ends a row is not in a cell.
            t.inside = false;
            w.close();
        }
        let cells = std::mem::take(&mut t.cells);
        if cells.is_empty() {
            return;
        }
        if t.rows.is_empty() {
            t.shape = shape;
        }
        t.rows.push(with_text(row, cells));
    }

    pub fn leave(&mut self, w: &mut Word, level: usize) {
        while self.open.len() > level {
            let t = self.open.last_mut().unwrap();
            if t.inside {
                t.inside = false;
                let s = w.close();
                if !s.is_empty() {
                    t.cells.push(s);
                }
            }
            let mut t = self.open.pop().unwrap();
            if !t.cells.is_empty() {
                // A row that never ended.
                let like = t.rows.last().map(|r| EdgeRow { left: r.left, cells: r.cells.iter().map(|c| (c.0, Cell { content: String::new(), ..c.1.clone() })).collect(), ..EdgeRow::default() }).unwrap_or_default();
                t.rows.push(with_text(like, t.cells));
            }
            if !t.rows.is_empty() {
                let made = Table::from_edges(t.rows);
                w.table(&Table { rows: made.rows, grid: made.grid, indent: made.indent, ..t.shape });
            }
        }
    }
}

fn with_text(mut row: EdgeRow, texts: Vec<String>) -> EdgeRow {
    let mut x = row.cells.last().map_or(row.left, |c| c.0);
    for (i, t) in texts.into_iter().enumerate() {
        match row.cells.get_mut(i) {
            Some(c) => c.1.content = t,
            None => {
                x += 72.0;
                row.cells.push((x, Cell { content: t, ..Cell::default() }));
            }
        }
    }
    row
}
