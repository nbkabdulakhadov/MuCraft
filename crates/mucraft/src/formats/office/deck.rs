//! Builds presentations in memory: readers of other formats give the shapes
//! on each slide as DrawingML, and the result is laid out like any `.pptx`.

use super::package::Package;
use super::word::{emu, escape};
use std::fmt::Write;

/// The size of pages with notes.
const NOTES: (f32, f32) = (595.3, 841.9);

pub struct Deck {
    pub package: Package,
    /// Width and height of the slides.
    pub size: (f32, f32),
    slides: Vec<String>,
    /// Of the next slide: its notes, as paragraphs, and its transition.
    pub notes: String,
    pub motion: String,
    /// The notes of slides by their numbers.
    noted: Vec<(usize, String)>,
    /// Relationships by their numbers.
    rels: Vec<String>,
    pub title: String,
    pub author: String,
}

/// Formatting of characters in a paragraph of a shape.
#[derive(Clone, Debug, PartialEq)]
pub struct Run {
    pub font: String,
    pub east: String,
    pub size: f32,
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
    pub strike: bool,
    pub color: Option<[u8; 3]>,
    /// Above or below the line, as a share of the size.
    pub rise: f32,
    pub spacing: f32,
    /// The colour behind the characters.
    pub back: Option<[u8; 3]>,
    /// A relationship to a link's target.
    pub link: Option<String>,
}

impl Default for Run {
    fn default() -> Run {
        Run { font: "Arial".into(), east: String::new(), size: 18.0, bold: false, italic: false, underline: false, strike: false, color: None, rise: 0.0, spacing: 0.0, back: None, link: None }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Bullet {
    pub text: String,
    /// For numbers: their scheme and the first.
    pub number: Option<(&'static str, i32)>,
    pub font: String,
    pub color: Option<[u8; 3]>,
    /// Share of the text's size.
    pub size: f32,
}

/// Formatting of a paragraph; distances are in points.
#[derive(Clone, Debug, PartialEq)]
pub struct Lines {
    /// "l", "ctr", "r" or "just".
    pub align: &'static str,
    pub left: f32,
    pub right: f32,
    pub first: f32,
    /// Shares of the line's height, or points when negative.
    pub line: f32,
    pub before: f32,
    pub after: f32,
    pub bullet: Option<Bullet>,
    pub tabs: Vec<(f32, &'static str)>,
    /// Distance of the usual tab stops, when not an inch.
    pub tab: f32,
    pub rtl: bool,
}

impl Default for Lines {
    fn default() -> Lines {
        Lines { align: "l", left: 0.0, right: 0.0, first: 0.0, line: 1.0, before: 0.0, after: 0.0, bullet: None, tabs: Vec::new(), tab: 72.0, rtl: false }
    }
}

/// Writes a paragraph; runs may hold line ends as `\n` and tabs.
pub fn paragraph(s: &mut String, p: &Lines, runs: &[(Run, String)], end: &Run) {
    let _ = write!(s, "<p><pPr algn=\"{}\" marL=\"{}\" marR=\"{}\" indent=\"{}\" defTabSz=\"{}\" rtl=\"{}\">", p.align, emu(p.left), emu(p.right), emu(p.first), emu(p.tab), p.rtl as u8);
    for (n, v) in [("lnSpc", p.line), ("spcBef", p.before), ("spcAft", p.after)] {
        let _ = if v < 0.0 { write!(s, "<{n}><spcPts val=\"{}\"/></{n}>", (-v * 100.0) as i32) } else { write!(s, "<{n}><spcPct val=\"{}\"/></{n}>", (v * 100_000.0) as i32) };
    }
    match &p.bullet {
        None => s.push_str("<buNone/>"),
        Some(b) => {
            if let Some(c) = b.color {
                let _ = write!(s, "<buClr><srgbClr val=\"{}\"/></buClr>", super::word::hex(c));
            }
            let _ = write!(s, "<buSzPct val=\"{}\"/>", (b.size * 100_000.0) as i32);
            if !b.font.is_empty() {
                s.push_str("<buFont typeface=\"");
                escape(s, &b.font);
                s.push_str("\"/>");
            }
            if let Some((kind, first)) = b.number {
                let _ = write!(s, "<buAutoNum type=\"{kind}\" startAt=\"{first}\"/>");
            } else {
                s.push_str("<buChar char=\"");
                escape(s, &b.text);
                s.push_str("\"/>");
            }
        }
    }
    if !p.tabs.is_empty() {
        s.push_str("<tabLst>");
        for (at, a) in &p.tabs {
            let _ = write!(s, "<tab pos=\"{}\" algn=\"{a}\"/>", emu(*at));
        }
        s.push_str("</tabLst>");
    }
    s.push_str("</pPr>");
    for (r, t) in runs {
        for (i, line) in t.split('\n').enumerate() {
            if i > 0 {
                s.push_str("<br>");
                run(s, r, "rPr");
                s.push_str("</br>");
            }
            if !line.is_empty() {
                s.push_str("<r>");
                run(s, r, "rPr");
                s.push_str("<t>");
                escape(s, line);
                s.push_str("</t></r>");
            }
        }
    }
    run(s, end, "endParaRPr");
    s.push_str("</p>");
}

fn run(s: &mut String, r: &Run, tag: &str) {
    let _ = write!(s, "<{tag} sz=\"{}\" b=\"{}\" i=\"{}\" u=\"{}\" strike=\"{}\" baseline=\"{}\" spc=\"{}\">", (r.size * 100.0) as i32, r.bold as u8, r.italic as u8, if r.underline { "sng" } else { "none" }, if r.strike { "sngStrike" } else { "noStrike" }, (r.rise * 100_000.0) as i32, (r.spacing * 100.0) as i32);
    if let Some(l) = &r.link {
        let _ = write!(s, "<hlinkClick r:id=\"{l}\"/>");
    }
    if let Some(c) = r.color {
        let _ = write!(s, "<solidFill><srgbClr val=\"{}\"/></solidFill>", super::word::hex(c));
    }
    if let Some(c) = r.back {
        let _ = write!(s, "<highlight><srgbClr val=\"{}\"/></highlight>", super::word::hex(c));
    }
    for (n, f) in [("latin", &r.font), ("cs", &r.font), ("ea", if r.east.is_empty() { &r.font } else { &r.east })] {
        let _ = write!(s, "<{n} typeface=\"");
        escape(s, f);
        s.push_str("\"/>");
    }
    let _ = write!(s, "</{tag}>");
}

impl Deck {
    pub fn new(w: f32, h: f32) -> Deck {
        Deck { package: Package::empty(), size: (w, h), slides: Vec::new(), notes: String::new(), motion: String::new(), noted: Vec::new(), rels: Vec::new(), title: String::new(), author: String::new() }
    }

    fn rel(&mut self, kind: &str, target: &str) -> String {
        let id = format!("r{}", self.rels.len());
        self.rels.push(format!("<Relationship Id=\"{id}\" Type=\"/{kind}\" {target}/>"));
        id
    }

    /// Adds an image file; returns its relationship.
    pub fn media(&mut self, data: Vec<u8>) -> String {
        let ext = match &data[..data.len().min(4)] {
            [1, 0, 0, 0] if data.get(40..44) == Some(b" EMF") => "emf",
            [0xD7, 0xCD, 0xC6, 0x9A] | [1, 0, 9, 0] => "wmf",
            _ => "img",
        };
        let name = format!("ppt/media/m{}.{ext}", self.rels.len());
        self.package.put(&name, data);
        self.rel("image", &format!("Target=\"/{name}\""))
    }

    /// Adds a chart (a `chartSpace`); returns its relationship.
    pub fn chart(&mut self, xml: String) -> String {
        let name = format!("ppt/charts/c{}.xml", self.rels.len());
        self.package.put(&name, xml.into_bytes());
        self.rel("chart", &format!("Target=\"/{name}\""))
    }

    /// Adds a link to an address, or to slide `#n` (from 0).
    pub fn link(&mut self, to: &str) -> String {
        match to.strip_prefix('#').and_then(|n| n.parse::<usize>().ok()) {
            Some(n) => self.rel("slide", &format!("Target=\"/ppt/slides/s{n}.xml\"")),
            None => {
                let mut t = String::from("TargetMode=\"External\" Target=\"");
                escape(&mut t, to);
                t.push('"');
                self.rel("hyperlink", &t)
            }
        }
    }

    /// Adds a slide: its background (a fill) and its shapes.
    pub fn slide(&mut self, background: &str, shapes: &str) {
        self.page(background, shapes, None, true);
    }

    /// The same with a size of its own, or one that is not shown.
    pub fn page(&mut self, background: &str, shapes: &str, size: Option<(f32, f32)>, shown: bool) {
        let size = size.map(|s| format!("<sldSz cx=\"{}\" cy=\"{}\"/>", emu(s.0), emu(s.1))).unwrap_or_default();
        let bg = if background.is_empty() { String::new() } else { format!("<bg><bgPr>{background}</bgPr></bg>") };
        if !self.notes.is_empty() {
            self.noted.push((self.slides.len(), std::mem::take(&mut self.notes)));
        }
        let motion = std::mem::take(&mut self.motion);
        self.slides.push(format!("<sld show=\"{}\">{size}<cSld>{bg}<spTree>{shapes}</spTree></cSld>{motion}</sld>", shown as u8));
    }

    pub fn len(&self) -> usize {
        self.slides.len()
    }

    pub fn finish(self) -> Package {
        let mut p = self.package;
        let (mut list, mut rels) = (String::new(), String::from("<Relationships>"));
        for (i, s) in self.slides.into_iter().enumerate() {
            let _ = write!(list, "<sldId id=\"{}\" r:id=\"s{i}\"/>", 256 + i);
            let _ = write!(rels, "<Relationship Id=\"s{i}\" Type=\"/slide\" Target=\"/ppt/slides/s{i}.xml\"/>");
            // Those that the slide names.
            let mut used: Vec<usize> = s.split("\"r").skip(1).filter_map(|t| t.split_once('"')?.0.parse().ok()).collect();
            used.sort_unstable();
            used.dedup();
            let mut own: String = used.into_iter().filter_map(|n| self.rels.get(n)).map(|r| r.as_str()).collect();
            if let Ok(k) = self.noted.binary_search_by_key(&i, |n| n.0) {
                let _ = write!(own, "<Relationship Id=\"notes\" Type=\"/notesSlide\" Target=\"/ppt/notesSlides/n{i}.xml\"/>");
                p.put(&format!("ppt/notesSlides/n{i}.xml"), super::slides::notes_page(NOTES, self.size, &self.noted[k].1).into_bytes());
            }
            p.put(&format!("ppt/slides/s{i}.xml"), s.into_bytes());
            p.put(&format!("ppt/slides/_rels/s{i}.xml.rels"), format!("<Relationships>{own}</Relationships>").into_bytes());
        }
        rels.push_str("</Relationships>");
        let x = format!("<presentation><sldIdLst>{list}</sldIdLst><sldSz cx=\"{}\" cy=\"{}\"/><notesSz cx=\"{}\" cy=\"{}\"/></presentation>", emu(self.size.0), emu(self.size.1), emu(NOTES.0), emu(NOTES.1));
        p.put("ppt/presentation.xml", x.into_bytes());
        p.put("ppt/_rels/presentation.xml.rels", rels.into_bytes());
        let mut core = String::from("<coreProperties><title>");
        escape(&mut core, &self.title);
        core.push_str("</title><creator>");
        escape(&mut core, &self.author);
        core.push_str("</creator></coreProperties>");
        p.put("docProps/core.xml", core.into_bytes());
        p.put("_rels/.rels", b"<Relationships><Relationship Id=\"d\" Type=\"/officeDocument\" Target=\"ppt/presentation.xml\"/><Relationship Id=\"c\" Type=\"/core-properties\" Target=\"docProps/core.xml\"/></Relationships>".to_vec());
        p
    }
}
