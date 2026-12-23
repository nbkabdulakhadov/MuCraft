//! Text extraction: a device that collects positioned characters and a
//! simple layout analysis into lines and blocks (like MuPDF's stext).

pub mod markdown;
pub mod page;

use crate::codec::par_map;
use crate::error::{Error, Result};
use crate::formats::AnyDocument;
use crate::geom::{Matrix, Rect};
use crate::pdf::page::Page;
use crate::raster::path::Path;
use crate::raster::pixmap::BlendMode;
use crate::raster::stroke::StrokeState;
use crate::render::device::{Device, PaintState, TextRun};
use crate::render::image::Image;
use crate::render::shading::Shading;
use crate::util::letters::Letters;
use std::sync::Arc;

#[derive(Debug, Clone)]
pub struct TextChar {
    pub text: Letters,
    /// Origin (baseline start) in device space.
    pub x: f32,
    pub y: f32,
    /// Baseline end (origin + advance).
    pub x1: f32,
    pub y1: f32,
    /// Font size in device units.
    pub size: f32,
    pub font: Arc<str>,
}

impl TextChar {
    pub fn bbox(&self) -> Rect {
        let mut r = Rect::new(self.x, self.y, self.x, self.y);
        r.include_point(self.x1, self.y1);
        r.y0 -= self.size * 0.8;
        r.y1 += self.size * 0.2;
        r
    }
}

#[derive(Default)]
pub struct TextDevice {
    pub chars: Vec<TextChar>,
    /// Text that does not show is left out.
    pub visible_only: bool,
    /// Text that is marked as belonging to the page only is left out.
    pub no_artifacts: bool,
    /// Such content that is open.
    artifacts: u32,
    filled: Filled,
}

/// The text that was filled last: its outline may be drawn over it, which is
/// the same text once more.
#[derive(Default)]
pub(crate) struct Filled(Vec<Matrix>);

impl Filled {
    pub(crate) fn note(&mut self, run: &TextRun) {
        self.0.clear();
        self.0.extend(run.glyphs.iter().map(|g| g.trm));
    }

    pub(crate) fn is(&self, run: &TextRun) -> bool {
        !run.glyphs.is_empty() && self.0.iter().eq(run.glyphs.iter().map(|g| &g.trm))
    }
}

impl TextDevice {
    fn record(&mut self, run: &TextRun) {
        if self.no_artifacts && self.artifacts > 0 {
            return;
        }
        let font = match self.chars.last() {
            Some(c) if *c.font == *run.font.name => c.font.clone(),
            _ => run.font.name.as_str().into(),
        };
        self.chars.reserve(run.glyphs.len());
        for g in &run.glyphs {
            let Some(text) = run.font.unicode(g.code, g.len as usize) else { continue };
            let (x, y) = g.trm.transform_xy(0.0, 0.0);
            let (x1, y1) = if run.wmode == 1 { g.trm.transform_xy(0.0, -g.adv) } else { g.trm.transform_xy(g.adv, 0.0) };
            let size = (g.trm.c * g.trm.c + g.trm.d * g.trm.d).sqrt();
            self.chars.push(TextChar { text, x, y, x1, y1, size, font: font.clone() });
        }
    }
}

impl Device for TextDevice {
    fn fill_path(&mut self, _: &Path, _: bool, _: &Matrix, _: &PaintState) {}
    fn stroke_path(&mut self, _: &Path, _: &StrokeState, _: &Matrix, _: &PaintState) {}
    fn clip_path(&mut self, _: &Path, _: bool, _: &Matrix) {}
    fn clip_stroke_path(&mut self, _: &Path, _: &StrokeState, _: &Matrix) {}
    fn fill_text(&mut self, run: &TextRun, _: &PaintState) {
        self.record(run);
        self.filled.note(run);
    }
    fn fill_text_bold(&mut self, run: &TextRun, _: f32, ps: &PaintState) {
        self.fill_text(run, ps)
    }
    fn stroke_text(&mut self, run: &TextRun, _: &StrokeState, _: &Matrix, _: &PaintState) {
        if !self.filled.is(run) {
            self.record(run)
        }
    }
    fn clip_text(&mut self, runs: &[TextRun]) {
        // Runs added to the clip were already recorded when filled/stroked;
        // pure clip text (mode 7) is recorded here.
        let _ = runs;
    }
    fn ignore_text(&mut self, run: &TextRun) {
        // The glyphs of Type 3 fonts are drawn on their own.
        if !self.visible_only || run.font.is_type3() {
            self.record(run)
        }
    }
    fn marked(&mut self, artifact: bool) {
        self.artifacts = if artifact { self.artifacts + 1 } else { self.artifacts.saturating_sub(1) };
    }
    fn fill_image(&mut self, _: &Image, _: &Matrix, _: f32, _: BlendMode) {}
    fn fill_image_mask(&mut self, _: &Image, _: &Matrix, _: &PaintState) {}
    fn clip_image_mask(&mut self, _: &Image, _: &Matrix) {}
    fn fill_shade(&mut self, _: &Shading, _: &Matrix, _: f32, _: BlendMode) {}
    fn pop_clip(&mut self) {}
    fn wants_graphics(&self) -> bool {
        false
    }
}

#[derive(Debug, Clone)]
pub struct TextLine {
    pub text: String,
    pub bbox: Rect,
}

#[derive(Debug, Clone)]
pub struct TextBlock {
    pub lines: Vec<TextLine>,
    pub bbox: Rect,
}

/// What comes next when characters are put into lines and blocks.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Step {
    Char(usize),
    /// A space that is only seen, by the distance.
    Space,
    /// The line so far ends.
    Line,
    /// The block so far ends, after its last line.
    Block,
}

/// Puts characters (in content order) into lines and blocks.
pub fn arrange(chars: &[TextChar], step: &mut dyn FnMut(Step)) {
    // The line so far: where it is, whether anything in it shows, and
    // whether it ends with a space.
    let (mut line, mut shows, mut spaced) = (Rect::EMPTY, false, false);
    let mut last: Option<Rect> = None;
    let mut prev: Option<&TextChar> = None;
    for (i, c) in chars.iter().enumerate() {
        if let Some(p) = prev {
            let size = p.size.max(c.size).max(0.1);
            // Baseline direction of the previous char.
            let (dx, dy) = (p.x1 - p.x, p.y1 - p.y);
            let len = (dx * dx + dy * dy).sqrt().max(1e-3);
            let (ux, uy) = if len < 1e-2 { (1.0, 0.0) } else { (dx / len, dy / len) };
            // Offset of this char's origin from the previous char's end.
            let (ox, oy) = (c.x - p.x1, c.y - p.y1);
            let along = ox * ux + oy * uy;
            let across = -ox * uy + oy * ux;
            if across.abs() > size * 0.5 || along < -size * 1.5 {
                step(Step::Line);
                if shows {
                    last = Some(line);
                }
                (line, shows, spaced) = (Rect::EMPTY, false, false);
                // Block break on a large vertical gap.
                if let Some(l) = last {
                    let gap = c.bbox().y0 - l.y1;
                    if gap > size * 1.2 || gap < -size * 6.0 {
                        step(Step::Block);
                        last = None;
                    }
                }
            } else if along > size * 0.15 && !spaced && !c.text.starts_with(' ') {
                step(Step::Space);
                spaced = true;
            }
        }
        step(Step::Char(i));
        if !c.text.is_empty() {
            shows |= !c.text.trim_end().is_empty();
            spaced = c.text.ends_with(' ');
        }
        line = line.union(&c.bbox());
        prev = Some(c);
    }
    if prev.is_some() {
        step(Step::Line);
        step(Step::Block);
    }
}

/// Groups characters (in content order) into lines and blocks.
pub fn layout(chars: &[TextChar]) -> Vec<TextBlock> {
    let mut blocks: Vec<TextBlock> = Vec::new();
    let mut lines: Vec<TextLine> = Vec::new();
    let (mut cur, mut bbox) = (String::new(), Rect::EMPTY);
    arrange(chars, &mut |s| match s {
        Step::Char(i) => {
            cur.push_str(&chars[i].text);
            bbox = bbox.union(&chars[i].bbox());
        }
        Step::Space => cur.push(' '),
        Step::Line => {
            let t = cur.trim_end();
            if !t.is_empty() {
                lines.push(TextLine { text: t.to_string(), bbox });
            }
            cur.clear();
            bbox = Rect::EMPTY;
        }
        Step::Block => {
            if !lines.is_empty() {
                let bbox = lines.iter().fold(Rect::EMPTY, |a, l| a.union(&l.bbox));
                blocks.push(TextBlock { lines: std::mem::take(&mut lines), bbox });
            }
        }
    });
    blocks
}

/// Extracts a page's characters (device space at zoom 1, y down).
pub fn extract_chars(page: &Page) -> Vec<TextChar> {
    let (ctm, _) = crate::render::page_transform(page, 1.0, 0);
    let mut dev = TextDevice::default();
    crate::render::run_page(page, &mut dev, ctm, true);
    dev.chars
}

/// Where a text is among characters: for each time that it is found, the
/// corners of its parts, one for each line (upper left, upper right, lower
/// left, lower right). A space in it also stands for the end of a line.
pub fn find(chars: &[TextChar], needle: &str, ignore_case: bool) -> Vec<Vec<[f32; 8]>> {
    let fold = |c: char| if ignore_case { c.to_lowercase().next().unwrap_or(c) } else { c };
    let needle: Vec<char> = needle.chars().map(fold).collect();
    let mut out = Vec::new();
    if needle.is_empty() {
        return out;
    }
    // The text with the number of the character that each letter is of (None
    // for spaces that are only seen).
    let mut text: Vec<(char, Option<usize>)> = Vec::new();
    for (ci, c) in chars.iter().enumerate() {
        if let Some(p) = ci.checked_sub(1).map(|j| &chars[j]) {
            let gap = ((c.x - p.x1).powi(2) + (c.y - p.y1).powi(2)).sqrt();
            let new_line = (c.y - p.y).abs() > c.size * 0.5;
            if (gap > c.size.max(1.0) * 0.15 || new_line) && !p.text.ends_with(' ') && !c.text.starts_with(' ') {
                text.push((' ', None));
            }
        }
        text.extend(c.text.chars().map(|ch| (fold(ch), Some(ci))));
    }
    let corners = |ci: usize| {
        let b = chars[ci].bbox();
        [b.x0, b.y0, b.x1, b.y0, b.x0, b.y1, b.x1, b.y1]
    };
    let mut k = 0;
    while k + needle.len() <= text.len() {
        let here = &text[k..k + needle.len()];
        if !here.iter().zip(&needle).all(|(t, n)| t.0 == *n || (*n == ' ' && t.0.is_whitespace())) {
            k += 1;
            continue;
        }
        let mut found: Vec<usize> = here.iter().filter_map(|t| t.1).collect();
        found.dedup();
        // Whether the next one is on the line that this one began.
        let goes_on = |from: usize, here: usize, next: usize| (chars[next].y - chars[from].y).abs() <= chars[from].size * 0.5 && chars[next].x >= chars[here].x - chars[from].size * 0.1;
        let mut quads: Vec<[f32; 8]> = Vec::new();
        let mut first = None;
        for (i, &ci) in found.iter().enumerate() {
            let from = *first.get_or_insert(ci);
            if found.get(i + 1).is_none_or(|&next| !goes_on(from, ci, next)) {
                let (a, b) = (corners(from), corners(ci));
                quads.push([a[0], a[1], b[2], b[3], a[4], a[5], b[6], b[7]]);
                first = None;
            }
        }
        out.push(quads);
        k += needle.len();
    }
    out
}

/// Pages (from 0) of a document as `text`, `markdown`, `html`, `xhtml`,
/// `xml` (every character with its place), `json` (lines and spans) or
/// `words` (JSON, too: see [`page::Form::Words`]).
/// Pages of plain text have a form feed between them. `name` is what the
/// document is called in it.
pub fn export(doc: &AnyDocument, name: &str, pages: &[usize], format: &str) -> Result<String> {
    use page::Form;
    if let Some(&p) = pages.iter().find(|p| **p >= doc.page_count()) {
        return Err(Error::PageRange(p));
    }
    let form = match format {
        "text" | "txt" => return Ok(par_map(pages, |p| doc.text(*p)).join("\u{c}")),
        "markdown" | "md" => return Ok(markdown::markdown(doc, pages, 0)),
        "html" => Form::Html,
        "xhtml" => Form::Xhtml,
        "xml" | "stext" => Form::Xml,
        "json" => Form::Json,
        "words" => Form::Words,
        _ => return Err(Error::Other(format!("there is no form of text \"{format}\": text, markdown, html, xhtml, xml, json and words are known"))),
    };
    let parts = par_map(pages, |&p| page::read(doc, p, form.images()).map(|t| form.page(&t, p + 1, Some(&p) == pages.first())));
    let mut out = form.head(name);
    for p in parts {
        out += &p?;
    }
    Ok(out + form.tail())
}

/// Plain text of a page.
pub fn extract_text(page: &Page) -> String {
    arrange_text(&extract_chars(page))
}

/// Characters as plain text, blocks being an empty line apart.
pub fn arrange_text(chars: &[TextChar]) -> String {
    let blocks = layout(chars);
    let mut out = String::new();
    for b in blocks {
        for l in b.lines {
            out.push_str(&l.text);
            out.push('\n');
        }
        out.push('\n');
    }
    out
}

#[cfg(test)]
mod tests {
    use crate::pdf::document::Document;

    /// Text with an outline of its own is one text, also cut into runs.
    #[test]
    fn filled_and_stroked() {
        let c = "BT /F 20 Tf 2 Tr 10 50 Td [(T) 60 (itle)] TJ 1 Tr 0 -30 Td (outline) Tj 0 Tr 0 -10 Td (aa) Tj ET";
        let s = format!(
            "%PDF-1.7\n1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n2 0 obj\n<< /Type /Pages /Kids [3 0 R] /Count 1 >>\nendobj\n\
             3 0 obj\n<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 100] /Contents 4 0 R /Resources << /Font << /F << /Type /Font /Subtype /Type1 /BaseFont /Helvetica >> >> >> >>\nendobj\n\
             4 0 obj\n<< /Length {} >>\nstream\n{c}\nendstream\nendobj\ntrailer << /Root 1 0 R /Size 5 >>\n",
            c.len()
        );
        let doc = Document::from_bytes(s.into_bytes()).unwrap();
        assert_eq!(super::extract_text(&doc.page(0).unwrap()).split_whitespace().collect::<Vec<_>>(), ["Title", "outline", "aa"]);
        let t = super::page::read(&crate::AnyDocument::Pdf(doc), 0, false).unwrap();
        assert!(super::page::Form::Xhtml.page(&t, 1, true).contains("<p>Title\noutline\n"));
    }

    #[test]
    fn found_over_lines_and_exported() {
        let doc = crate::AnyDocument::from_bytes(b"One word\nand another Word\n\x0cmore".to_vec(), "txt").unwrap();
        let found = doc.search(0, "WORD", true).unwrap();
        assert_eq!((found.len(), doc.search(0, "word", false).unwrap().len(), doc.search(0, "", true).unwrap().len()), (2, 1, 0));
        // The end of a line is a space, and each line has its own corners.
        let over = doc.search(0, "word and", false).unwrap();
        assert_eq!((over.len(), over[0].len()), (1, 2));
        assert!(over[0][0][1] < over[0][1][1] && over[0][0][0] > over[0][1][0]);
        assert!(doc.search(9, "word", false).is_err());
        let export = |f: &str| super::export(&doc, "a.txt", &[0], f).unwrap();
        assert!(export("text").contains("another Word") && export("json").starts_with("{\"file\":\"a.txt\"") && export("xml").ends_with("</document>\n"));
        assert!(super::export(&doc, "", &[0], "docx").is_err() && super::export(&doc, "", &[7], "text").is_err());
    }
}
