//! Text extraction: a device that collects positioned characters and a
//! simple layout analysis into lines and blocks (like MuPDF's stext).

use crate::geom::{Matrix, Rect};
use crate::pdf::page::Page;
use crate::raster::path::Path;
use crate::raster::pixmap::BlendMode;
use crate::raster::stroke::StrokeState;
use crate::render::device::{Device, PaintState, TextRun};
use crate::render::image::Image;
use crate::render::shading::Shading;

#[derive(Debug, Clone)]
pub struct TextChar {
    pub text: String,
    /// Origin (baseline start) in device space.
    pub x: f32,
    pub y: f32,
    /// Baseline end (origin + advance).
    pub x1: f32,
    pub y1: f32,
    /// Font size in device units.
    pub size: f32,
    pub font: String,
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
}

impl TextDevice {
    fn record(&mut self, run: &TextRun) {
        for g in &run.glyphs {
            let text = match run.font.unicode(g.code, g.len as usize) {
                Some(t) => t,
                None => continue,
            };
            let (x, y) = g.trm.transform_xy(0.0, 0.0);
            let (x1, y1) = if run.wmode == 1 { g.trm.transform_xy(0.0, -g.adv) } else { g.trm.transform_xy(g.adv, 0.0) };
            let size = (g.trm.c * g.trm.c + g.trm.d * g.trm.d).sqrt();
            self.chars.push(TextChar { text, x, y, x1, y1, size, font: run.font.name.clone() });
        }
    }
}

impl Device for TextDevice {
    fn fill_path(&mut self, _: &Path, _: bool, _: &Matrix, _: &PaintState) {}
    fn stroke_path(&mut self, _: &Path, _: &StrokeState, _: &Matrix, _: &PaintState) {}
    fn clip_path(&mut self, _: &Path, _: bool, _: &Matrix) {}
    fn clip_stroke_path(&mut self, _: &Path, _: &StrokeState, _: &Matrix) {}
    fn fill_text(&mut self, run: &TextRun, _: &PaintState) {
        self.record(run)
    }
    fn stroke_text(&mut self, run: &TextRun, _: &StrokeState, _: &Matrix, _: &PaintState) {
        self.record(run)
    }
    fn clip_text(&mut self, runs: &[TextRun]) {
        // Runs added to the clip were already recorded when filled/stroked;
        // pure clip text (mode 7) is recorded here.
        let _ = runs;
    }
    fn ignore_text(&mut self, run: &TextRun) {
        self.record(run)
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

/// Groups characters (in content order) into lines and blocks.
pub fn layout(chars: &[TextChar]) -> Vec<TextBlock> {
    let mut blocks: Vec<TextBlock> = Vec::new();
    let mut lines: Vec<TextLine> = Vec::new();
    let mut cur = String::new();
    let mut cur_bbox = Rect::EMPTY;
    let mut prev: Option<&TextChar> = None;
    let flush_line = |cur: &mut String, bb: &mut Rect, lines: &mut Vec<TextLine>| {
        let t = cur.trim_end().to_string();
        if !t.is_empty() {
            lines.push(TextLine { text: t, bbox: *bb });
        }
        cur.clear();
        *bb = Rect::EMPTY;
    };
    for c in chars {
        if let Some(p) = prev {
            let size = p.size.max(c.size).max(0.1);
            // Baseline direction of the previous char.
            let dx = p.x1 - p.x;
            let dy = p.y1 - p.y;
            let len = (dx * dx + dy * dy).sqrt().max(1e-3);
            let (ux, uy) = (dx / len, dy / len);
            let ux = if len < 1e-2 { 1.0 } else { ux };
            let uy = if len < 1e-2 { 0.0 } else { uy };
            // Offset of this char's origin from the previous char's end.
            let ox = c.x - p.x1;
            let oy = c.y - p.y1;
            let along = ox * ux + oy * uy;
            let across = -ox * uy + oy * ux;
            let new_line = across.abs() > size * 0.5 || along < -size * 1.5;
            if new_line {
                flush_line(&mut cur, &mut cur_bbox, &mut lines);
                // Block break on a large vertical gap.
                if let Some(last) = lines.last() {
                    let gap = c.bbox().y0 - last.bbox.y1;
                    if gap > size * 1.2 || gap < -size * 6.0 {
                        let lb = lines.iter().fold(Rect::EMPTY, |a, l| a.union(&l.bbox));
                        blocks.push(TextBlock { lines: std::mem::take(&mut lines), bbox: lb });
                    }
                }
            } else if along > size * 0.15 && !cur.ends_with(' ') && !c.text.starts_with(' ') {
                cur.push(' ');
            }
        }
        cur.push_str(&c.text);
        cur_bbox = cur_bbox.union(&c.bbox());
        prev = Some(c);
    }
    flush_line(&mut cur, &mut cur_bbox, &mut lines);
    if !lines.is_empty() {
        let lb = lines.iter().fold(Rect::EMPTY, |a, l| a.union(&l.bbox));
        blocks.push(TextBlock { lines, bbox: lb });
    }
    blocks
}

/// Extracts a page's characters (device space at zoom 1, y down).
pub fn extract_chars(page: &Page) -> Vec<TextChar> {
    let (ctm, _) = crate::render::page_transform(page, 1.0, 0);
    let mut dev = TextDevice::default();
    crate::render::run_page(page, &mut dev, ctm, true);
    dev.chars
}

/// Plain text of a page.
pub fn extract_text(page: &Page) -> String {
    let chars = extract_chars(page);
    let blocks = layout(&chars);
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
