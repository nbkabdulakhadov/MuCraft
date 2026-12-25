//! A device that writes what it is given as PDF page content: text as
//! text, paths as paths, images as images.

use super::image::{array, ImageObject, ImageStore};
use crate::geom::{Matrix, Rect};
use crate::pdf::object::{Dict, Object};
use crate::raster::path::{Path, Verb};
use crate::raster::pixmap::BlendMode;
use crate::raster::stroke::StrokeState;
use crate::render::device::{Device, Paint, PaintState, TextRun};
use crate::render::font::PdfFont;
use crate::render::image::Image;
use crate::render::shading::{ShadeKind, Shading};
use std::io::Write;
use std::sync::Arc;

/// A glyph in a content stream whose two-byte code is not known yet.
pub struct Glyph {
    /// Where the code goes.
    pub at: u32,
    /// Index into the page's fonts.
    pub font: u16,
    pub gid: u32,
    /// What it stands for (0: unknown).
    pub text: u32,
}

#[derive(Default)]
pub struct Content {
    pub data: Vec<u8>,
    pub glyphs: Vec<Glyph>,
}

/// A transparency group.
pub struct Form {
    pub content: Content,
    pub bbox: Rect,
    pub isolated: bool,
    pub knockout: bool,
}

/// An ExtGState.
#[derive(Clone, PartialEq)]
pub enum State {
    Paint { alpha: f32, blend: BlendMode },
    Mask { form: usize, luminosity: bool, backdrop: [f32; 3], transfer: Option<Vec<u8>> },
}

/// A page with what its content refers to, by index.
#[derive(Default)]
pub struct PageContent {
    pub content: Content,
    pub forms: Vec<Form>,
    pub fonts: Vec<Arc<PdfFont>>,
    pub images: Vec<Arc<ImageObject>>,
    pub states: Vec<State>,
    pub shadings: Vec<(Dict, Option<Vec<u8>>)>,
}

#[derive(Clone, PartialEq)]
struct Gfx {
    fill: [u8; 3],
    stroke: [u8; 3],
    alpha: f32,
    blend: BlendMode,
    pen: StrokeState,
    font: Option<(u16, f32)>,
    mode: u8,
}

/// An open text object.
struct Text {
    font: u16,
    /// Glyph to page matrix of its glyphs, without the translation.
    m: Matrix,
    /// How far from `m`'s origin the pen is, in ems.
    pen: f32,
    /// Whether a string is open.
    string: bool,
}

struct Layer {
    content: Content,
    g: Gfx,
    saved: Vec<Gfx>,
    clips: Vec<Rect>,
    text: Option<Text>,
    area: Rect,
    group: (bool, bool, BlendMode, f32),
    mask: Option<(bool, [f32; 3])>,
}

pub struct PdfDevice<'a> {
    images: &'a ImageStore,
    height: f32,
    page: PageContent,
    cur: Layer,
    outer: Vec<Layer>,
}

/// A number with at most `digits` decimals.
pub fn num(out: &mut Vec<u8>, v: f32, digits: u32) {
    let k = 10i64.pow(digits);
    let n = (v as f64 * k as f64).round();
    if !n.is_finite() {
        out.push(b'0');
        return;
    }
    let mut n = n.clamp(-1e15, 1e15) as i64;
    if n < 0 {
        out.push(b'-');
        n = -n;
    }
    let (int, mut frac) = (n / k, n % k);
    let mut buf = [0u8; 20];
    let mut i = buf.len();
    let mut v = int;
    loop {
        i -= 1;
        buf[i] = b'0' + (v % 10) as u8;
        v /= 10;
        if v == 0 {
            break;
        }
    }
    out.extend_from_slice(&buf[i..]);
    if frac > 0 {
        out.push(b'.');
        let mut unit = k / 10;
        while frac > 0 {
            out.push(b'0' + (frac / unit) as u8);
            frac %= unit;
            unit /= 10;
        }
    }
}

fn nums(out: &mut Vec<u8>, v: &[f32], digits: u32) {
    for &x in v {
        num(out, x, digits);
        out.push(b' ');
    }
}

/// Decimals of coordinates, in points.
const COORD: u32 = 3;

fn matrix(out: &mut Vec<u8>, m: &Matrix) {
    nums(out, &[m.a, m.b, m.c, m.d], 5);
    nums(out, &[m.e, m.f], COORD);
}

fn color(out: &mut Vec<u8>, c: [u8; 3], ops: [&[u8]; 2]) {
    let gray = c[0] == c[1] && c[1] == c[2];
    for v in &c[..if gray { 1 } else { 3 }] {
        num(out, *v as f32 / 255.0, 4);
        out.push(b' ');
    }
    out.extend_from_slice(ops[!gray as usize]);
}

fn path(out: &mut Vec<u8>, p: &Path, m: &Matrix, line: bool) {
    // A line along three sides of a rectangle does not close it.
    if let (Some(r), true) = (p.as_rect(), m.is_rectilinear() && (!line || p.verbs.last() == Some(&Verb::Close))) {
        let r = m.transform_rect(&r);
        // Corners are rounded, not sizes, so that neighbours still meet.
        let f = |v: f32| (v * 1000.0).round() / 1000.0;
        let (x, y) = (f(r.x0), f(r.y0));
        nums(out, &[x, y, f(r.x1) - x, f(r.y1) - y], COORD);
        out.extend_from_slice(b"re\n");
        return;
    }
    let mut i = 0;
    let pt = |out: &mut Vec<u8>, x: f32, y: f32| {
        let (x, y) = m.transform_xy(x, y);
        nums(out, &[x, y], COORD);
    };
    for v in &p.verbs {
        match v {
            Verb::Move | Verb::Line => {
                pt(out, p.pts[i].x, p.pts[i].y);
                out.extend_from_slice(if *v == Verb::Move { b"m\n" } else { b"l\n" });
                i += 1;
            }
            Verb::Quad => {
                let (a, b, c) = (p.pts[i - 1], p.pts[i], p.pts[i + 1]);
                pt(out, a.x + (b.x - a.x) * 2.0 / 3.0, a.y + (b.y - a.y) * 2.0 / 3.0);
                pt(out, c.x + (b.x - c.x) * 2.0 / 3.0, c.y + (b.y - c.y) * 2.0 / 3.0);
                pt(out, c.x, c.y);
                out.extend_from_slice(b"c\n");
                i += 2;
            }
            Verb::Cubic => {
                for k in 0..3 {
                    pt(out, p.pts[i + k].x, p.pts[i + k].y);
                }
                out.extend_from_slice(b"c\n");
                i += 3;
            }
            Verb::Close => out.extend_from_slice(b"h\n"),
        }
    }
}

/// The advance of a glyph in thousandths of the em, as the file gives it.
pub fn glyph_width(f: &PdfFont, gid: u32) -> f32 {
    let w = f.program.as_ref().and_then(|p| p.advance(gid)).unwrap_or(0.0) * f.matrix.a * 1000.0;
    (w * 10.0).round() / 10.0
}

fn index<T>(v: &mut Vec<T>, same: impl Fn(&T) -> bool, new: impl FnOnce() -> T) -> usize {
    v.iter().position(same).unwrap_or_else(|| {
        v.push(new());
        v.len() - 1
    })
}

/// The scale of a matrix that keeps shapes.
fn similarity(m: &Matrix) -> Option<f32> {
    let (x, y) = (m.a.hypot(m.b), m.c.hypot(m.d));
    let skew = (m.a * m.c + m.b * m.d).abs();
    ((x - y).abs() <= 1e-3 * x.max(y) && skew <= 1e-3 * x * y).then_some(x)
}

impl<'a> PdfDevice<'a> {
    /// For a page of this size, whose origin is at the bottom left.
    pub fn new(images: &'a ImageStore, w: f32, h: f32) -> PdfDevice<'a> {
        let area = Rect::new(0.0, 0.0, w, h);
        PdfDevice { images, height: h, page: PageContent::default(), cur: Self::layer(area, area), outer: Vec::new() }
    }

    fn layer(area: Rect, clip: Rect) -> Layer {
        let pen = StrokeState::default();
        let g = Gfx { fill: [0; 3], stroke: [0; 3], alpha: 1.0, blend: BlendMode::Normal, pen, font: None, mode: 0 };
        Layer { content: Content::default(), g, saved: Vec::new(), clips: vec![clip], text: None, area, group: (true, false, BlendMode::Normal, 1.0), mask: None }
    }

    pub fn finish(mut self) -> PageContent {
        while !self.outer.is_empty() {
            if self.cur.mask.is_some() {
                self.end_softmask(None);
            } else {
                self.end_group();
            }
        }
        self.close();
        self.page.content = std::mem::take(&mut self.cur.content);
        self.page
    }

    fn out(&mut self) -> &mut Vec<u8> {
        &mut self.cur.content.data
    }

    fn op(&mut self, s: &[u8]) {
        self.cur.content.data.extend_from_slice(s);
    }

    fn end_text(&mut self) {
        if let Some(t) = self.cur.text.take() {
            self.op(if t.string { b")]TJ\nET\n" } else { b"ET\n" });
        }
    }

    fn save(&mut self) {
        self.end_text();
        self.op(b"q\n");
        self.cur.saved.push(self.cur.g.clone());
    }

    fn restore(&mut self) {
        self.end_text();
        if let Some(g) = self.cur.saved.pop() {
            self.cur.g = g;
            self.op(b"Q\n");
        }
    }

    /// Ends what is open in a layer.
    fn close(&mut self) {
        self.end_text();
        while !self.cur.saved.is_empty() {
            self.restore();
        }
    }

    fn push_clip(&mut self, r: Rect) {
        let c = self.clip_bounds().intersect(&r);
        self.cur.clips.push(c);
    }

    fn state(&mut self, s: State) {
        let i = index(&mut self.page.states, |t| *t == s, || s.clone());
        let _ = write!(self.out(), "/G{i} gs\n");
    }

    fn paint(&mut self, alpha: f32, blend: BlendMode) {
        let alpha = alpha.clamp(0.0, 1.0);
        if self.cur.g.alpha != alpha || self.cur.g.blend != blend {
            self.in_text_or_not();
            (self.cur.g.alpha, self.cur.g.blend) = (alpha, blend);
            self.state(State::Paint { alpha, blend });
        }
    }

    /// Operators that set state may stand in a text object, but not within
    /// the operand of one.
    fn in_text_or_not(&mut self) {
        if let Some(t) = &mut self.cur.text {
            if t.string {
                t.string = false;
                self.cur.content.data.extend_from_slice(b")]TJ\n");
            }
        }
    }

    fn fill_color(&mut self, c: [u8; 3]) {
        if self.cur.g.fill != c {
            self.in_text_or_not();
            self.cur.g.fill = c;
            color(self.out(), c, [b"g\n", b"rg\n"]);
        }
    }

    fn stroke_color(&mut self, c: [u8; 3]) {
        if self.cur.g.stroke != c {
            self.in_text_or_not();
            self.cur.g.stroke = c;
            color(self.out(), c, [b"G\n", b"RG\n"]);
        }
    }

    /// A form starts with the colours and lines of where it is used: they
    /// have to be those that its content takes for granted.
    fn plain(&mut self) {
        self.end_text();
        self.fill_color([0; 3]);
        self.stroke_color([0; 3]);
        self.pen(&StrokeState::default(), 1.0);
        if self.cur.g.mode != 0 {
            self.cur.g.mode = 0;
            self.op(b"0 Tr\n");
        }
    }

    fn pen(&mut self, p: &StrokeState, scale: f32) {
        let new = StrokeState { width: p.width * scale, dash: p.dash.iter().map(|d| d * scale).collect(), dash_phase: p.dash_phase * scale, ..p.clone() };
        let old = std::mem::replace(&mut self.cur.g.pen, new.clone());
        if old == new {
            return;
        }
        self.in_text_or_not();
        let out = &mut self.cur.content.data;
        if old.width != new.width {
            num(out, new.width, 4);
            out.extend_from_slice(b" w\n");
        }
        if old.cap != new.cap {
            let _ = write!(out, "{} J\n", new.cap as u8);
        }
        if old.join != new.join {
            let _ = write!(out, "{} j\n", new.join as u8);
        }
        if old.miter_limit != new.miter_limit {
            num(out, new.miter_limit.max(1.0), 3);
            out.extend_from_slice(b" M\n");
        }
        if old.dash != new.dash || old.dash_phase != new.dash_phase {
            out.push(b'[');
            // An array of zeros is not allowed.
            if new.dash.iter().any(|&d| d > 0.0005) {
                new.dash.iter().for_each(|d| nums(out, &[d.max(0.0)], COORD));
            }
            out.push(b']');
            num(out, new.dash_phase, COORD);
            out.extend_from_slice(b" d\n");
        }
    }

    /// Shows glyphs in a text rendering mode.
    fn show(&mut self, run: &TextRun, mode: u8) {
        if run.font.program.is_none() {
            return;
        }
        if let Some(runs) = run.font.parts(run) {
            return runs.iter().for_each(|r| self.show(r, mode));
        }
        let font = index(&mut self.page.fonts, |f| f.id == run.font.id, || run.font.clone()) as u16;
        for g in &run.glyphs {
            let t = &g.trm;
            let size = t.c.hypot(t.d);
            if !t.is_finite() || size < 1e-4 || t.a.hypot(t.b) < 1e-4 {
                continue;
            }
            let m = Matrix { e: 0.0, f: 0.0, ..*t };
            let same = self.cur.text.as_ref().is_some_and(|x| x.font == font && Matrix { e: 0.0, f: 0.0, ..x.m } == m) && self.cur.g.mode == mode;
            let mut adjust = None;
            if let (true, Some(x)) = (same, &self.cur.text) {
                let (dx, dy) = (t.e - x.m.e, t.f - x.m.f);
                let len = t.a * t.a + t.b * t.b;
                let along = (dx * t.a + dy * t.b) / len;
                let off = (dx * t.b - dy * t.a).abs() / len.sqrt();
                let back = (x.pen - along) * 1000.0;
                if off < 0.004 * size.max(1.0) && back.abs() < 3000.0 {
                    adjust = Some(back.round());
                }
            }
            if adjust.is_none() {
                if self.cur.text.is_none() {
                    self.op(b"BT\n");
                }
                self.in_text_or_not();
                if self.cur.g.mode != mode {
                    self.cur.g.mode = mode;
                    let _ = write!(self.out(), "{mode} Tr\n");
                }
                if self.cur.g.font != Some((font, size)) {
                    self.cur.g.font = Some((font, size));
                    let out = self.out();
                    let _ = write!(out, "/F{font} ");
                    num(out, size, 4);
                    out.extend_from_slice(b" Tf\n");
                }
                matrix(self.out(), &Matrix::new(t.a / size, t.b / size, t.c / size, t.d / size, t.e, t.f));
                self.op(b"Tm\n");
                self.cur.text = Some(Text { font, m: *t, pen: 0.0, string: false });
            }
            let Some(x) = &mut self.cur.text else { continue };
            let out = &mut self.cur.content;
            let back = adjust.unwrap_or(0.0);
            if !x.string {
                out.data.push(b'[');
            }
            if back != 0.0 {
                if x.string {
                    out.data.push(b')');
                }
                num(&mut out.data, back, 0);
                out.data.push(b'(');
                x.pen -= back / 1000.0;
            } else if !x.string {
                out.data.push(b'(');
            }
            x.string = true;
            x.pen += glyph_width(&run.font, g.gid) / 1000.0;
            out.glyphs.push(Glyph { at: out.data.len() as u32, font, gid: g.gid, text: run.font.character(g.code, g.len as usize) });
            out.data.extend_from_slice(b"??");
        }
    }

    fn shading(&mut self, s: &Shading) -> Option<usize> {
        let mut d = Dict::new();
        d.set(b"ColorSpace", Object::name(b"DeviceRGB"));
        let reals = |v: &[f32]| array(v.iter().map(|&x| Object::Real(x as f64)));
        let mut data = None;
        match &s.kind {
            ShadeKind::Axial { extend, .. } | ShadeKind::Radial { extend, .. } => {
                let (kind, coords): (i64, &[f32]) = match &s.kind {
                    ShadeKind::Axial { coords, .. } => (2, coords),
                    ShadeKind::Radial { coords, .. } => (3, coords),
                    _ => return None,
                };
                d.set(b"ShadingType", Object::Int(kind));
                d.set(b"Coords", reals(coords));
                d.set(b"Extend", array([Object::Bool(extend.0), Object::Bool(extend.1)]));
                d.set(b"Function", function(&s.lut));
            }
            kind => {
                let tris: Vec<[(f32, f32, [u8; 3]); 3]> = match kind {
                    ShadeKind::Mesh { tris } => tris.iter().map(|t| t.map(|v| (v.x, v.y, s.eval_vertex(&v.c)))).collect(),
                    ShadeKind::Function { domain: [x0, x1, y0, y1], matrix } => {
                        const N: usize = 48;
                        let at = |i: usize, j: usize| {
                            let (x, y) = (x0 + (x1 - x0) * i as f32 / N as f32, y0 + (y1 - y0) * j as f32 / N as f32);
                            let p = matrix.transform_xy(x, y);
                            (p.0, p.1, s.eval_xy(x, y).map(|v| (v * 255.0 + 0.5) as u8))
                        };
                        (0..N * N)
                            .flat_map(|k| {
                                let (i, j) = (k % N, k / N);
                                let q = [at(i, j), at(i + 1, j), at(i, j + 1), at(i + 1, j + 1)];
                                [[q[0], q[1], q[2]], [q[1], q[3], q[2]]]
                            })
                            .collect()
                    }
                    _ => return None,
                };
                let mut b = Rect::EMPTY;
                tris.iter().flatten().filter(|v| v.0.is_finite() && v.1.is_finite()).for_each(|v| b.include_point(v.0, v.1));
                if tris.is_empty() || b.is_empty() {
                    return None;
                }
                d.set(b"ShadingType", Object::Int(4));
                for (k, v) in [(&b"BitsPerCoordinate"[..], 24), (b"BitsPerComponent", 8), (b"BitsPerFlag", 8)] {
                    d.set(k, Object::Int(v));
                }
                d.set(b"Decode", reals(&[b.x0, b.x1, b.y0, b.y1, 0.0, 1.0, 0.0, 1.0, 0.0, 1.0]));
                let mut v = Vec::with_capacity(tris.len() * 30);
                for (x, y, c) in tris.iter().flatten() {
                    v.push(0);
                    for (p, a, e) in [(x, b.x0, b.x1), (y, b.y0, b.y1)] {
                        let q = ((p - a) as f64 / (e - a).max(1e-9) as f64 * 0xFF_FFFF as f64).clamp(0.0, 0xFF_FFFF as f64) as u32;
                        v.extend_from_slice(&q.to_be_bytes()[1..]);
                    }
                    v.extend_from_slice(c);
                }
                data = Some(v);
            }
        }
        if let Some(b) = s.bbox {
            d.set(b"BBox", reals(&[b.x0, b.y0, b.x1, b.y1]));
        }
        self.page.shadings.push((d, data));
        Some(self.page.shadings.len() - 1)
    }

    fn push_layer(&mut self, area: Rect) {
        self.end_text();
        let clip = self.clip_bounds();
        let area = if area.is_infinite() { clip } else { area.intersect(&clip) };
        let new = Self::layer(area, area);
        self.outer.push(std::mem::replace(&mut self.cur, new));
    }

    /// Ends a layer and keeps it as a form.
    fn pop_layer(&mut self) -> Option<(Layer, usize)> {
        let outer = self.outer.pop()?;
        self.close();
        let mut l = std::mem::replace(&mut self.cur, outer);
        let (isolated, knockout, ..) = l.group;
        self.page.forms.push(Form { content: std::mem::take(&mut l.content), bbox: l.area, isolated, knockout });
        Some((l, self.page.forms.len() - 1))
    }

    fn draw_image(&mut self, o: Option<Arc<ImageObject>>, m: &Matrix, alpha: f32, blend: BlendMode) {
        let Some(o) = o else { return };
        if !m.is_finite() {
            return;
        }
        self.end_text();
        self.paint(alpha, blend);
        let i = index(&mut self.page.images, |x| Arc::ptr_eq(x, &o), || o.clone());
        let out = self.out();
        out.extend_from_slice(b"q\n");
        matrix(out, m);
        let _ = write!(out, "cm\n/I{i} Do\nQ\n");
    }
}

/// The entries of a table between which straight pieces follow it, as few as
/// do.
pub fn pieces(lut: &[[u8; 3]]) -> Vec<usize> {
    let last = lut.len().saturating_sub(1);
    let fits = |a: usize, b: usize| {
        (a..=b).all(|i| (0..3).all(|k| {
            let t = (i - a) as f32 / (b - a) as f32;
            (lut[a][k] as f32 + (lut[b][k] as f32 - lut[a][k] as f32) * t - lut[i][k] as f32).abs() <= 1.0
        }))
    };
    let mut at = vec![0];
    while let Some(&a) = at.last().filter(|&&a| a < last) {
        let (mut lo, mut hi) = (a + 1, last);
        while lo < hi {
            let mid = (lo + hi).div_ceil(2);
            if fits(a, mid) {
                lo = mid;
            } else {
                hi = mid - 1;
            }
        }
        at.push(lo);
    }
    at
}

/// A function from 0..1 to the colours of a table.
fn function(lut: &[[u8; 3]]) -> Object {
    let mut d = Dict::new();
    d.set(b"Domain", array([Object::Int(0), Object::Int(1)]));
    let c = |c: [u8; 3]| array(c.map(|v| Object::Real((v as f64 / 255.0 * 1e4).round() / 1e4)));
    let segment = |a: usize, b: usize| {
        let mut d = Dict::new();
        d.set(b"FunctionType", Object::Int(2));
        d.set(b"Domain", array([Object::Int(0), Object::Int(1)]));
        d.set(b"C0", c(lut[a]));
        d.set(b"C1", c(lut[b]));
        d.set(b"N", Object::Int(1));
        Object::Dict(Arc::new(d))
    };
    let last = lut.len().saturating_sub(1);
    if last == 0 {
        let mut one = vec![lut.first().copied().unwrap_or([0; 3]); 2];
        one.truncate(2);
        return function(&one);
    }
    let at = pieces(lut);
    if at.len() == 2 {
        return segment(0, last);
    }
    d.set(b"FunctionType", Object::Int(3));
    d.set(b"Functions", array(at.windows(2).map(|w| segment(w[0], w[1]))));
    d.set(b"Bounds", array(at[1..at.len() - 1].iter().map(|&i| Object::Real(i as f64 / last as f64))));
    d.set(b"Encode", array(at[1..].iter().flat_map(|_| [Object::Int(0), Object::Int(1)])));
    Object::Dict(Arc::new(d))
}

impl Device for PdfDevice<'_> {
    fn fill_path(&mut self, p: &Path, even_odd: bool, ctm: &Matrix, ps: &PaintState) {
        let Paint::Solid(c) = ps.paint else { return };
        if ps.alpha <= 0.0 || p.is_empty() {
            return;
        }
        self.end_text();
        self.paint(ps.alpha, ps.blend);
        self.fill_color(c);
        path(self.out(), p, ctm, false);
        self.op(if even_odd { b"f*\n" } else { b"f\n" });
    }

    fn stroke_path(&mut self, p: &Path, stroke: &StrokeState, ctm: &Matrix, ps: &PaintState) {
        let Paint::Solid(c) = ps.paint else { return };
        if ps.alpha <= 0.0 || p.is_empty() {
            return;
        }
        self.end_text();
        self.paint(ps.alpha, ps.blend);
        self.stroke_color(c);
        match similarity(ctm) {
            Some(k) => {
                self.pen(stroke, k);
                path(self.out(), p, ctm, true);
                self.op(b"S\n");
            }
            None => {
                self.save();
                matrix(self.out(), ctm);
                self.op(b"cm\n");
                self.pen(stroke, 1.0);
                path(self.out(), p, &Matrix::IDENTITY, true);
                self.op(b"S\n");
                self.restore();
            }
        }
    }

    fn clip_path(&mut self, p: &Path, even_odd: bool, ctm: &Matrix) {
        self.save();
        if p.is_empty() {
            self.op(b"0 0 0 0 re\n");
        } else {
            path(self.out(), p, ctm, false);
        }
        self.op(if even_odd { b"W* n\n" } else { b"W n\n" });
        self.push_clip(p.transformed_bounds(ctm));
    }

    fn clip_stroke_path(&mut self, p: &Path, stroke: &StrokeState, ctm: &Matrix) {
        let grow = stroke.width * ctm.max_expansion() * stroke.miter_limit.clamp(1.0, 10.0);
        let b = p.transformed_bounds(ctm);
        self.begin_softmask(Rect::new(b.x0 - grow, b.y0 - grow, b.x1 + grow, b.y1 + grow), true, [0.0; 3]);
        self.stroke_path(p, stroke, ctm, &PaintState::solid([255; 3]));
        self.end_softmask(None);
    }

    fn fill_text(&mut self, run: &TextRun, ps: &PaintState) {
        let Paint::Solid(c) = ps.paint else { return };
        if ps.alpha <= 0.0 {
            return;
        }
        self.paint(ps.alpha, ps.blend);
        self.fill_color(c);
        self.show(run, 0);
    }

    fn fill_text_bold(&mut self, run: &TextRun, extra: f32, ps: &PaintState) {
        let (Paint::Solid(c), Some(g)) = (&ps.paint, run.glyphs.first()) else { return };
        self.paint(ps.alpha, ps.blend);
        self.fill_color(*c);
        self.stroke_color(*c);
        self.pen(&StrokeState { width: extra * g.trm.c.hypot(g.trm.d), ..StrokeState::default() }, 1.0);
        self.show(run, 2);
    }

    fn stroke_text(&mut self, run: &TextRun, stroke: &StrokeState, ctm: &Matrix, ps: &PaintState) {
        let Paint::Solid(c) = ps.paint else { return };
        self.paint(ps.alpha, ps.blend);
        self.stroke_color(c);
        self.pen(stroke, ctm.expansion());
        self.show(run, 1);
    }

    fn clip_text(&mut self, runs: &[TextRun]) {
        self.save();
        for r in runs {
            self.show(r, 7);
        }
        self.end_text();
        self.push_clip(Rect::INFINITE);
    }

    fn ignore_text(&mut self, run: &TextRun) {
        self.show(run, 3);
    }

    fn fill_image(&mut self, img: &Image, ctm: &Matrix, alpha: f32, blend: BlendMode) {
        let o = match &img.file {
            Some(d) => self.images.file(d),
            None => None,
        };
        let o = o.or_else(|| self.images.image(img, [0; 3]));
        self.draw_image(o, ctm, alpha, blend);
    }

    fn fill_image_file(&mut self, data: &[u8], ctm: &Matrix, alpha: f32) -> bool {
        let o = self.images.file(data);
        let known = o.is_some();
        self.draw_image(o, ctm, alpha, BlendMode::Normal);
        known
    }

    fn keeps_image_files(&self) -> bool {
        true
    }

    fn fill_image_mask(&mut self, img: &Image, ctm: &Matrix, ps: &PaintState) {
        let Paint::Solid(c) = ps.paint else { return };
        let o = self.images.image(img, c);
        self.draw_image(o, ctm, ps.alpha, ps.blend);
    }

    fn clip_image_mask(&mut self, img: &Image, ctm: &Matrix) {
        self.begin_softmask(ctm.transform_rect(&Rect::new(0.0, 0.0, 1.0, 1.0)), true, [0.0; 3]);
        let o = self.images.image(&Image { gray: true, file: None, ..img.clone() }, [0; 3]);
        self.draw_image(o, ctm, 1.0, BlendMode::Normal);
        self.end_softmask(None);
    }

    fn fill_shade(&mut self, shade: &Shading, ctm: &Matrix, alpha: f32, blend: BlendMode) {
        let Some(i) = self.shading(shade) else { return };
        self.end_text();
        self.paint(alpha, blend);
        let out = self.out();
        out.extend_from_slice(b"q\n");
        matrix(out, ctm);
        let _ = write!(out, "cm\n/S{i} sh\nQ\n");
    }

    fn pop_clip(&mut self) {
        if self.cur.clips.len() > 1 {
            self.cur.clips.pop();
        }
        self.restore();
    }

    fn begin_softmask(&mut self, area: Rect, luminosity: bool, backdrop: [f32; 3]) {
        self.push_layer(area);
        self.cur.mask = Some((luminosity, backdrop));
    }

    fn end_softmask(&mut self, transfer: Option<&dyn Fn(f32) -> f32>) {
        let Some((l, form)) = self.pop_layer() else { return };
        let (luminosity, backdrop) = l.mask.unwrap_or((true, [0.0; 3]));
        self.save();
        self.plain();
        let transfer = transfer.map(|f| (0..=255).map(|i| (f(i as f32 / 255.0) * 255.0).round() as u8).collect());
        self.state(State::Mask { form, luminosity, backdrop, transfer });
        self.push_clip(l.area);
    }

    fn begin_group(&mut self, area: Rect, isolated: bool, knockout: bool, blend: BlendMode, alpha: f32) {
        self.push_layer(area);
        self.cur.group = (isolated, knockout, blend, alpha);
    }

    fn end_group(&mut self) {
        let Some((l, form)) = self.pop_layer() else { return };
        let (_, _, blend, alpha) = l.group;
        self.plain();
        self.paint(alpha, blend);
        let _ = write!(self.out(), "/X{form} Do\n");
    }

    fn pixel_space(&self) -> Matrix {
        // 216 pixels to the inch.
        Matrix::new(3.0, 0.0, 0.0, -3.0, 0.0, 3.0 * self.height)
    }

    fn clip_bounds(&self) -> Rect {
        self.cur.clips.last().copied().unwrap_or(Rect::INFINITE)
    }
}
