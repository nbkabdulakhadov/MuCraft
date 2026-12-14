//! The device interface: the content interpreter drives a `Device` with
//! high-level drawing calls (like MuPDF's device model). Implementations
//! rasterize (draw), extract text, compute bounds, etc.

use super::font::PdfFont;
use super::image::Image;
use super::shading::Shading;
use crate::geom::{Matrix, Rect};
use crate::raster::path::Path;
use crate::raster::pixmap::BlendMode;
use crate::raster::stroke::StrokeState;
use std::sync::Arc;

/// What a fill or stroke is painted with.
#[derive(Clone, Debug)]
pub enum Paint {
    Solid([u8; 3]),
    /// Shading pattern: the shading and its pattern-space-to-device matrix.
    Shading(Arc<Shading>, Matrix),
}

#[derive(Clone, Debug)]
pub struct PaintState {
    pub paint: Paint,
    pub alpha: f32,
    pub blend: BlendMode,
}

impl PaintState {
    pub fn solid(rgb: [u8; 3]) -> Self {
        PaintState { paint: Paint::Solid(rgb), alpha: 1.0, blend: BlendMode::Normal }
    }
}

/// One positioned glyph.
#[derive(Clone, Debug)]
pub struct GlyphPos {
    /// Character code in the font's encoding.
    pub code: u32,
    /// Glyph index in the font program.
    pub gid: u32,
    /// Byte length of the character code.
    pub len: u8,
    /// Maps glyph outline space (1 unit = 1 em of text space) to device space.
    pub trm: Matrix,
    /// Advance in em units (horizontal, or vertical for wmode 1).
    pub adv: f32,
}

/// A run of glyphs shown with one font by a single text-showing operator.
#[derive(Clone, Debug)]
pub struct TextRun {
    pub font: Arc<PdfFont>,
    pub glyphs: Vec<GlyphPos>,
    pub wmode: u8,
}

pub trait Device {
    fn fill_path(&mut self, path: &Path, even_odd: bool, ctm: &Matrix, ps: &PaintState);
    fn stroke_path(&mut self, path: &Path, stroke: &StrokeState, ctm: &Matrix, ps: &PaintState);
    fn clip_path(&mut self, path: &Path, even_odd: bool, ctm: &Matrix);
    fn clip_stroke_path(&mut self, path: &Path, stroke: &StrokeState, ctm: &Matrix);

    fn fill_text(&mut self, run: &TextRun, ps: &PaintState);
    fn stroke_text(&mut self, run: &TextRun, stroke: &StrokeState, ctm: &Matrix, ps: &PaintState);
    /// Intersects the clip with the union of the glyphs of `runs`.
    fn clip_text(&mut self, runs: &[TextRun]);
    /// Text that is not drawn by this call (invisible text, Type 3 glyphs
    /// drawn separately); used by text extraction.
    fn ignore_text(&mut self, _run: &TextRun) {}

    fn fill_image(&mut self, img: &Image, ctm: &Matrix, alpha: f32, blend: BlendMode);
    fn fill_image_mask(&mut self, img: &Image, ctm: &Matrix, ps: &PaintState);
    fn clip_image_mask(&mut self, img: &Image, ctm: &Matrix);
    fn fill_shade(&mut self, shade: &Shading, ctm: &Matrix, alpha: f32, blend: BlendMode);

    /// Removes the most recent clip (any kind, including soft masks).
    fn pop_clip(&mut self);

    /// Starts rendering a soft mask over `area` (device space). Contents up to
    /// `end_softmask` define the mask; afterwards it acts as a clip.
    fn begin_softmask(&mut self, _area: Rect, _luminosity: bool, _backdrop: [f32; 3]) {}
    fn end_softmask(&mut self, _transfer: Option<&dyn Fn(f32) -> f32>) {}

    fn begin_group(&mut self, _area: Rect, _isolated: bool, _knockout: bool, _blend: BlendMode, _alpha: f32) {}
    fn end_group(&mut self) {}

    /// Device-space bounds of the current clip (used to skip invisible work).
    fn clip_bounds(&self) -> Rect {
        Rect::INFINITE
    }

    /// Whether the device needs the actual glyph/vector content (false for
    /// pure text extraction, letting the interpreter skip images etc.).
    fn wants_graphics(&self) -> bool {
        true
    }
}
