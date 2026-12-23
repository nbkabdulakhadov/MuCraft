//! Drawings in formats other than the Windows metafiles, each read into a
//! list of drawings in points with y down.

mod cgm;
mod dxf;
mod met;
mod pict;
mod svm;
mod wpg;
mod wpg2;

pub use pict::is_picture;

use super::draw::{Draw, Fill, OfficeDocument, Page, Pen, Resources};
use super::fonts::{symbol_char, Face, Fonts};
use super::package::Package;
use super::text::{CharStyle, Frag};
use crate::geom::{Matrix, Rect};
use crate::raster::path::Path;
use crate::render::image::Image;
use std::sync::Arc;

/// Pages of drawings: width, height and what is on them.
pub type Pages = Vec<(f32, f32, Vec<Draw>)>;

/// Drawings beyond this many are left out.
const MAX_ITEMS: usize = 400_000;

/// Opens a drawing by its contents; `None` when it is of no known format.
pub fn open(d: &[u8], ext: &str) -> Option<OfficeDocument> {
    let fonts = Fonts::new();
    let (kind, pages) = read(d, ext, &fonts)?;
    let pages = pages
        .into_iter()
        .map(|(w, h, items)| {
            // Nothing without a size, nor posters of a kilometre.
            let sound = |v: f32| if v.is_finite() { v.clamp(1.0, 14_400.0) } else { 1.0 };
            let k = (14_400.0 / w.max(h).max(1.0)).min(1.0);
            let items = if k < 1.0 { vec![Draw::group(Matrix::scale(k, k), items)] } else { items };
            Page { size: (sound(w * k), sound(h * k)), items, ..Default::default() }
        })
        .collect();
    Some(OfficeDocument::new(kind, pages, Resources::new(Package::empty(), fonts), &Default::default()))
}

/// Whether the bytes look like one of these, Windows metafiles aside.
pub fn known(d: &[u8]) -> bool {
    d.starts_with(b"VCLMTF") || cgm::is_cgm(d, "") || met::is_met(d) || wpg::is_wpg(d) || dxf::is_dxf(d)
}

/// The format and pages of a drawing.
pub fn read(d: &[u8], ext: &str, fonts: &Fonts) -> Option<(&'static str, Pages)> {
    if let Some((w, h, items)) = super::metafile::parse(d, fonts) {
        return Some((if d.get(40..44) == Some(b" EMF") { "EMF" } else { "WMF" }, vec![(w, h, items)]));
    }
    if let Some(p) = svm::read(d, fonts) {
        return Some(("SVM", vec![p]));
    }
    if let Some(p) = cgm::read(d, ext, fonts) {
        return Some(("CGM", p));
    }
    if let Some(p) = met::read(d, fonts) {
        return Some(("MET", p));
    }
    if let Some(p) = wpg::read(d, fonts) {
        return Some(("WPG", p));
    }
    if let Some(p) = dxf::read(d, fonts) {
        return Some(("DXF", p));
    }
    if matches!(ext, "pct" | "pict" | "pic") || pict::is_pict(d) {
        if let Some(p) = pict::read(d, fonts) {
            return Some(("PICT", vec![p]));
        }
    }
    None
}

/// How a piece of text is to look.
#[derive(Clone, Debug, PartialEq)]
pub struct Label {
    pub family: String,
    /// Size of the em.
    pub size: f32,
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
    pub strike: bool,
    pub color: [u8; 3],
    /// Counterclockwise, in degrees.
    pub angle: f32,
    /// Where the reference point is along the text: 0 its start, 1 its end.
    pub across: f32,
    pub down: Anchor,
    /// Scales the width.
    pub stretch: f32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Anchor {
    Baseline,
    Top,
    Bottom,
    Middle,
}

impl Label {
    pub fn new(family: &str, size: f32) -> Label {
        Label { family: family.to_string(), size, bold: false, italic: false, underline: false, strike: false, color: [0; 3], angle: 0.0, across: 0.0, down: Anchor::Baseline, stretch: 1.0 }
    }
}

/// Characters as glyphs of a face and its spares, at the advances in `dx`
/// (where it has none, the font's); and the width of them all.
pub fn runs(fonts: &Fonts, face: &Arc<Face>, family: &str, st: &Arc<CharStyle>, em: f32, chars: &[char], dx: &[f32]) -> (Vec<Frag>, f32) {
    let mut frags: Vec<Frag> = Vec::new();
    let mut pen = 0f32;
    for (i, &c) in chars.iter().enumerate() {
        let shown = symbol_char(family, c).unwrap_or(match c as u32 {
            v @ 0xF020..=0xF0FF => char::from_u32(v - 0xF000).unwrap_or(c),
            _ => c,
        });
        let g = fonts.glyph(face, shown, true);
        let adv = dx.get(i).copied().unwrap_or_else(|| g.as_ref().map_or(0.5, |g| g.2) * em);
        if let Some((gf, gid, w)) = g {
            if frags.last().is_none_or(|f: &Frag| !Arc::ptr_eq(&f.face, &gf)) {
                frags.push(Frag { x: pen, width: 0.0, face: gf, style: st.clone(), size: em, glyphs: Vec::new(), text: String::new() });
            }
            let fr = frags.last_mut().unwrap();
            fr.glyphs.push((gid, pen - fr.x, 0.0, shown as u32));
            fr.text.push(shown);
            fr.width = pen + w * em - fr.x;
        }
        pen += adv;
    }
    (frags, pen)
}

/// Collects drawings.
pub struct Sketch<'a> {
    pub fonts: &'a Fonts,
    items: Vec<Draw>,
    /// What was drawn before each open clip, and the clip.
    open: Vec<(Vec<Draw>, Arc<Path>, bool)>,
    count: usize,
}

impl<'a> Sketch<'a> {
    pub fn new(fonts: &'a Fonts) -> Sketch<'a> {
        Sketch { fonts, items: Vec::new(), open: Vec::new(), count: 0 }
    }

    pub fn push(&mut self, d: Draw) {
        if self.count < MAX_ITEMS {
            self.count += 1;
            self.items.push(d);
        }
    }

    /// Whether more drawings are taken.
    pub fn full(&self) -> bool {
        self.count >= MAX_ITEMS
    }

    pub fn path(&mut self, p: Path, even_odd: bool, fill: Option<Fill>, pen: Option<Pen>) {
        if !p.is_empty() && (fill.is_some() || pen.is_some()) && p.pts.iter().all(|p| p.x.is_finite() && p.y.is_finite()) {
            self.push(Draw::Path { path: Arc::new(p), even_odd, fill, pen, m: Matrix::IDENTITY });
        }
    }

    pub fn fill(&mut self, p: Path, color: [u8; 3]) {
        self.path(p, false, Some(Fill::Solid(color, 1.0)), None);
    }

    /// Clips what follows, up to [`unclip`](Self::unclip).
    pub fn clip(&mut self, p: Path, even_odd: bool) {
        self.open.push((std::mem::take(&mut self.items), Arc::new(p), even_odd));
    }

    pub fn unclip(&mut self) {
        if let Some((before, path, even_odd)) = self.open.pop() {
            let items = std::mem::replace(&mut self.items, before);
            if !items.is_empty() {
                self.items.push(Draw::Clip { path, even_odd, items: Arc::new(items) });
            }
        }
    }

    /// How many clips are open.
    pub fn depth(&self) -> usize {
        self.open.len()
    }

    /// An image over the unit square of `m` (y down).
    pub fn image(&mut self, i: Image, m: Matrix) {
        if m.is_finite() {
            self.push(Draw::Image { img: Arc::new(i), m });
        }
    }

    /// Text at a point, through `m`; returns its width before that.
    pub fn text(&mut self, text: &str, x: f32, y: f32, l: &Label, dx: &[f32], m: &Matrix) -> f32 {
        let chars: Vec<char> = text.chars().filter(|c| *c >= ' ').collect();
        if chars.is_empty() || !(l.size > 1e-3 && l.size < 1e5) || !m.is_finite() {
            return 0.0;
        }
        let face = self.fonts.face(&l.family, l.bold, l.italic);
        let mut st = CharStyle::plain(self.fonts, &l.family, l.size);
        (st.face, st.color, st.stretch) = (face.clone(), l.color, 1.0);
        let (frags, width) = runs(self.fonts, &face, &l.family, &Arc::new(st), l.size, &chars, dx);
        let down = match l.down {
            Anchor::Baseline => 0.0,
            Anchor::Top => face.ascent * l.size,
            Anchor::Bottom => -face.descent * l.size,
            Anchor::Middle => (face.ascent - face.descent) / 2.0 * l.size,
        };
        let at = Matrix::translate(-width * l.across, down).concat(&Matrix::scale(l.stretch, 1.0)).concat(&Matrix::rotate(-l.angle)).concat(&Matrix::translate(x, y)).concat(m);
        let mut items: Vec<Draw> = Vec::new();
        let t = l.size * 0.05;
        for (on, y) in [(l.underline, l.size * 0.1), (l.strike, -l.size * 0.27)] {
            if on {
                items.push(Draw::Rect { r: Rect::new(0.0, y, width, y + t), color: l.color, alpha: 1.0 });
            }
        }
        items.extend(frags.into_iter().map(|f| Draw::Text { x: f.x, y: 0.0, frag: Box::new(f) }));
        self.push(Draw::group(at, items));
        width * l.stretch
    }

    pub fn finish(mut self) -> Vec<Draw> {
        while !self.open.is_empty() {
            self.unclip();
        }
        self.items
    }
}

/// Part of an ellipse from `a0` over `sweep` radians, clockwise on the
/// screen; `kind` 0: open, 1: closed by a chord, 2: a pie.
pub fn arc(p: &mut Path, [cx, cy, rx, ry]: [f32; 4], a0: f32, sweep: f32, kind: u8) {
    let n = (sweep.abs() / 0.8).ceil().max(1.0) as usize;
    let d = sweep / n as f32;
    let k = 4.0 / 3.0 * (d / 4.0).tan();
    let at = |x: f32, y: f32| (cx + rx * x, cy + ry * y);
    let (x, y) = at(a0.cos(), a0.sin());
    if kind == 0 && p.current_point().is_some_and(|c| (c.x - x).abs() + (c.y - y).abs() < 1e-3) {
        // Goes on from where the path is.
    } else {
        p.move_to(x, y);
    }
    for i in 0..n.min(10_000) {
        let (s0, c0) = (a0 + d * i as f32).sin_cos();
        let (s1, c1) = (a0 + d * (i + 1) as f32).sin_cos();
        let (a, b, c) = (at(c0 - k * s0, s0 + k * c0), at(c1 + k * s1, s1 - k * c1), at(c1, s1));
        p.curve_to(a.0, a.1, b.0, b.1, c.0, c.1);
    }
    if kind == 2 {
        p.line_to(cx, cy);
    }
    if kind > 0 {
        p.close();
    }
}

/// A rectangle with rounded corners of these radii.
pub fn round_rect(p: &mut Path, r: Rect, rx: f32, ry: f32) {
    let (rx, ry) = (rx.abs().min(r.width() / 2.0), ry.abs().min(r.height() / 2.0));
    if rx <= 0.0 || ry <= 0.0 {
        return p.rect(r.x0, r.y0, r.width(), r.height());
    }
    let (kx, ky) = (rx * 0.4477, ry * 0.4477);
    p.move_to(r.x0 + rx, r.y0);
    p.line_to(r.x1 - rx, r.y0);
    p.curve_to(r.x1 - kx, r.y0, r.x1, r.y0 + ky, r.x1, r.y0 + ry);
    p.line_to(r.x1, r.y1 - ry);
    p.curve_to(r.x1, r.y1 - ky, r.x1 - kx, r.y1, r.x1 - rx, r.y1);
    p.line_to(r.x0 + rx, r.y1);
    p.curve_to(r.x0 + kx, r.y1, r.x0, r.y1 - ky, r.x0, r.y1 - ry);
    p.line_to(r.x0, r.y0 + ry);
    p.curve_to(r.x0, r.y0 + ky, r.x0 + kx, r.y0, r.x0 + rx, r.y0);
    p.close();
}

pub fn polygon(pts: &[(f32, f32)], close: bool) -> Path {
    let mut p = Path::new();
    for (i, &(x, y)) in pts.iter().enumerate() {
        if i == 0 { p.move_to(x, y) } else { p.line_to(x, y) }
    }
    if close && !pts.is_empty() {
        p.close();
    }
    p
}

/// Reads numbers of either byte order one after the other; past the end
/// they are zero.
#[derive(Clone)]
pub struct Reader<'a> {
    pub d: &'a [u8],
    pub p: usize,
    pub big: bool,
}

impl<'a> Reader<'a> {
    pub fn new(d: &'a [u8], big: bool) -> Reader<'a> {
        Reader { d, p: 0, big }
    }

    pub fn at(d: &'a [u8], p: usize, big: bool) -> Reader<'a> {
        Reader { d, p, big }
    }

    pub fn left(&self) -> usize {
        self.d.len().saturating_sub(self.p)
    }

    pub fn take(&mut self, n: usize) -> &'a [u8] {
        let a = self.p.min(self.d.len());
        let b = a.saturating_add(n).min(self.d.len());
        self.p = self.p.saturating_add(n);
        &self.d[a..b]
    }

    fn array<const N: usize>(&mut self) -> [u8; N] {
        let mut v = [0; N];
        let s = self.take(N);
        v[..s.len()].copy_from_slice(s);
        v
    }

    pub fn u8(&mut self) -> u8 {
        self.array::<1>()[0]
    }

    pub fn u16(&mut self) -> u16 {
        let a = self.array();
        if self.big { u16::from_be_bytes(a) } else { u16::from_le_bytes(a) }
    }

    pub fn i16(&mut self) -> i16 {
        self.u16() as i16
    }

    pub fn u32(&mut self) -> u32 {
        let a = self.array();
        if self.big { u32::from_be_bytes(a) } else { u32::from_le_bytes(a) }
    }

    pub fn i32(&mut self) -> i32 {
        self.u32() as i32
    }

    pub fn f32(&mut self) -> f32 {
        f32::from_bits(self.u32())
    }

    pub fn f64(&mut self) -> f64 {
        let a = self.array();
        if self.big { f64::from_be_bytes(a) } else { f64::from_le_bytes(a) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::raster::pixmap::Pixmap;

    fn draw(d: &[u8], ext: &str) -> Pixmap {
        crate::AnyDocument::from_bytes(d.to_vec(), ext).unwrap().render(0, &crate::RenderOptions::default()).unwrap()
    }

    fn at(p: &Pixmap, x: i32, y: i32) -> [u8; 3] {
        p.row(y, x)[..3].try_into().unwrap()
    }

    #[test]
    fn quickdraw() {
        let mut d = vec![0u8; 512];
        let mut words = |v: &[i16]| v.iter().for_each(|w| d.extend_from_slice(&w.to_be_bytes()));
        // A red filled rectangle in a frame of 40 by 30.
        words(&[0, 0, 0, 30, 40, 0x11, 0x2FF, 0x0C00]);
        words(&[0; 12]);
        words(&[0x1A, -1, 0, 0, 0x31, 5, 10, 25, 35, 0xFF]);
        let p = draw(&d, "pct");
        assert_eq!((p.w, p.h), (40, 30));
        assert_eq!((at(&p, 20, 15), at(&p, 5, 15)), ([255, 0, 0], [255; 3]));
    }

    #[test]
    fn starview() {
        let mut d = b"VCLMTF".to_vec();
        let block = |v: u16, b: &[u8]| [&v.to_le_bytes()[..], &(b.len() as u32).to_le_bytes(), b].concat();
        let ints = |v: &[i32]| v.iter().flat_map(|i| i.to_le_bytes()).collect::<Vec<u8>>();
        // In points, 50 by 20.
        let map = block(1, &[&[8, 0][..], &ints(&[0, 0, 1, 1, 1, 1]), &[0]].concat());
        d.extend(block(1, &[&ints(&[0])[..], &map, &ints(&[50, 20, 3])].concat()));
        for (kind, body) in [(132u16, [&ints(&[0])[..], &[0]].concat()), (133, [&ints(&[0x0000_FF00])[..], &[1]].concat()), (103, ints(&[10, 0, 29, 19]))] {
            d.extend(kind.to_le_bytes());
            d.extend(block(1, &body));
        }
        let p = draw(&d, "svm");
        assert_eq!((p.w, p.h), (50, 20));
        assert_eq!((at(&p, 15, 10), at(&p, 40, 10)), ([0, 255, 0], [255; 3]));
    }
}
