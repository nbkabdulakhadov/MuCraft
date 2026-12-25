//! The device interface: the content interpreter drives a `Device` with
//! high-level drawing calls (like MuPDF's device model). Implementations
//! rasterize (draw), extract text, compute bounds, etc.

use super::cache::GlyphBitmap;
use super::font::PdfFont;
use super::image::Image;
use super::shading::Shading;
use crate::geom::{IRect, Matrix, Rect};
use crate::pdf::object::ObjRef;
use crate::raster::path::Path;
use crate::raster::pixmap::{BlendMode, Pixmap};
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
    /// The process inks painted, for overprint simulation (None: derived
    /// from the RGB colour, painting all inks).
    pub ink: Option<Ink>,
}

impl PaintState {
    pub fn solid(rgb: [u8; 3]) -> Self {
        PaintState { paint: Paint::Solid(rgb), alpha: 1.0, blend: BlendMode::Normal, ink: None }
    }
}

/// What an element does to the CMYK inks of the page: the channels in
/// `mask` (bit 0 = cyan … bit 3 = black) are set to `replace`; then `mix`
/// (a spot colour's process equivalent) is printed over all channels.
/// With overprint off every channel is replaced (knocked out).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Ink {
    pub replace: [u8; 4],
    pub mask: u8,
    pub mix: Option<[u8; 4]>,
}

impl Ink {
    /// Whether underlying inks show through (overprint).
    pub fn overprints(&self) -> bool {
        self.mask != 0xF || self.mix.is_some()
    }

    /// The inks of a pixel after painting with coverage `a` (0..=255).
    pub fn apply(&self, old: [u8; 4], a: u32) -> [u8; 4] {
        if a == 255 && self.mask == 0xF && self.mix.is_none() {
            return self.replace;
        }
        let mut out = old;
        for c in 0..4 {
            if self.mask & (1 << c) != 0 {
                let (o, v) = (old[c] as u32, self.replace[c] as u32);
                out[c] = ((v * a + o * (255 - a) + 127) / 255) as u8;
            }
        }
        if let Some(m) = self.mix {
            // Inks printed over each other add up (to full coverage).
            for c in 0..4 {
                out[c] = (out[c] as u32 + (m[c] as u32 * a + 127) / 255).min(255) as u8;
            }
        }
        out
    }
}

/// Converts CMYK inks (0..=255) to the RGB they look like.
pub type CmykConv = dyn Fn([u8; 4]) -> [u8; 3] + Send + Sync;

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
    /// Text of a font without a bold face, its strokes made wider by
    /// `extra` ems.
    fn fill_text_bold(&mut self, run: &TextRun, extra: f32, ps: &PaintState) {
        self.fill_text(run, ps);
        // A second time, a little to the right.
        let mut again = run.clone();
        for g in &mut again.glyphs {
            (g.trm.e, g.trm.f) = (g.trm.e + g.trm.a * extra, g.trm.f + g.trm.b * extra);
        }
        self.fill_text(&again, ps);
    }
    /// Text that is not drawn by this call (invisible text, Type 3 glyphs
    /// drawn separately); used by text extraction.
    fn ignore_text(&mut self, _run: &TextRun) {}

    /// Content that belongs to the page, not to what it says, starts or
    /// ends: headers, page numbers and the like.
    fn marked(&mut self, _artifact: bool) {}
    /// Told of each image that is an object before it is decoded; returns
    /// whether it is wanted.
    fn image_object(&mut self, _id: ObjRef, _ctm: &Matrix) -> bool {
        true
    }
    fn fill_image(&mut self, img: &Image, ctm: &Matrix, alpha: f32, blend: BlendMode);
    /// Paints an image file without decoding it, when the device can keep
    /// it; returns whether it did.
    fn fill_image_file(&mut self, _data: &[u8], _ctm: &Matrix, _alpha: f32) -> bool {
        false
    }
    /// Whether [`fill_image_file`](Self::fill_image_file) is worth trying.
    fn keeps_image_files(&self) -> bool {
        false
    }
    fn fill_image_mask(&mut self, img: &Image, ctm: &Matrix, ps: &PaintState);
    fn clip_image_mask(&mut self, img: &Image, ctm: &Matrix);
    fn fill_shade(&mut self, shade: &Shading, ctm: &Matrix, alpha: f32, blend: BlendMode);
    /// Covers `area` (device space) with copies of `cell`, each touching the
    /// next; `m` maps its pixels to device space, with sides that stay level
    /// and upright.
    fn fill_cells(&mut self, _cell: &Pixmap, _m: &Matrix, _area: Rect, _alpha: f32, _blend: BlendMode) {}
    /// Paints `cell` with its corner at (`x`, `y`), but nothing beyond `clip`.
    fn fill_cell(&mut self, _cell: &Pixmap, _x: i32, _y: i32, _clip: IRect) {}
    /// Paints through a shape that has its corner at (`x`, `y`).
    fn fill_shape(&mut self, _shape: &GlyphBitmap, _x: i32, _y: i32, _state: &PaintState) {}
    /// Whether [`fill_cells`](Self::fill_cells), `fill_cell` and
    /// `fill_shape` do anything.
    fn paints_cells(&self) -> bool {
        false
    }

    /// Removes the most recent clip (any kind, including soft masks).
    fn pop_clip(&mut self);

    /// Starts rendering a soft mask over `area` (device space). Contents up to
    /// `end_softmask` define the mask; afterwards it acts as a clip.
    fn begin_softmask(&mut self, _area: Rect, _luminosity: bool, _backdrop: [f32; 3]) {}
    fn end_softmask(&mut self, _transfer: Option<&dyn Fn(f32) -> f32>) {}

    fn begin_group(&mut self, _area: Rect, _isolated: bool, _knockout: bool, _blend: BlendMode, _alpha: f32) {}
    fn end_group(&mut self) {}

    /// Maps device space to pixels with y down, for what can only be drawn
    /// as an image.
    fn pixel_space(&self) -> Matrix {
        Matrix::IDENTITY
    }

    /// Whether the device simulates overprinting (and wants `PaintState::ink`).
    fn simulates_overprint(&self) -> bool {
        false
    }

    /// Device-space bounds of the current clip (used to skip invisible work).
    fn clip_bounds(&self) -> Rect {
        Rect::INFINITE
    }

    /// Whether images may have what [`Image::extra`] says; others are given
    /// with their colours.
    fn takes_samples(&self) -> bool {
        false
    }

    /// Whether the device needs the actual glyph/vector content (false for
    /// pure text extraction, letting the interpreter skip images etc.).
    fn wants_graphics(&self) -> bool {
        true
    }
}
