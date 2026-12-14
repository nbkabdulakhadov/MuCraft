//! Glyph outline sink shared by all font program parsers.
//!
//! Coordinates are in the font's own design units (TrueType: units-per-em
//! grid, CFF/Type1: glyph space mapped to text space by the font matrix,
//! usually 1/1000 em). Y grows upwards.

/// Receives glyph outline segments from a font program interpreter.
pub trait OutlineSink {
    fn move_to(&mut self, x: f32, y: f32);
    fn line_to(&mut self, x: f32, y: f32);
    fn quad_to(&mut self, x1: f32, y1: f32, x: f32, y: f32);
    fn curve_to(&mut self, x1: f32, y1: f32, x2: f32, y2: f32, x: f32, y: f32);
    fn close(&mut self);
}

/// An outline sink that just records segments; handy for tests and caching.
#[derive(Debug, Clone, PartialEq)]
pub enum Seg {
    Move(f32, f32),
    Line(f32, f32),
    Quad(f32, f32, f32, f32),
    Cubic(f32, f32, f32, f32, f32, f32),
    Close,
}

#[derive(Debug, Default, Clone)]
pub struct RecordingSink {
    pub segs: Vec<Seg>,
}

impl OutlineSink for RecordingSink {
    fn move_to(&mut self, x: f32, y: f32) { self.segs.push(Seg::Move(x, y)); }
    fn line_to(&mut self, x: f32, y: f32) { self.segs.push(Seg::Line(x, y)); }
    fn quad_to(&mut self, x1: f32, y1: f32, x: f32, y: f32) { self.segs.push(Seg::Quad(x1, y1, x, y)); }
    fn curve_to(&mut self, x1: f32, y1: f32, x2: f32, y2: f32, x: f32, y: f32) {
        self.segs.push(Seg::Cubic(x1, y1, x2, y2, x, y));
    }
    fn close(&mut self) { self.segs.push(Seg::Close); }
}
