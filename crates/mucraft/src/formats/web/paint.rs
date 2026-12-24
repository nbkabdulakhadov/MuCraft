//! Draws the placed boxes: backgrounds, borders, shadows, text and
//! pictures, in the order that CSS stacks them, as lists for each page.

use super::color::Color;
use super::inline::Run;
use super::layout::{Stroke, What};
use super::page::{Pages, Placed};
use super::style::*;
use super::tree::{Dot, Pic, Picture};
use super::value::{Area, Extent, Fit, Gradient, Image as Source, Layer, Len, Shape, Step, Tiling};
use crate::geom::{Matrix, Rect};
use crate::raster::path::Path;
use crate::raster::pixmap::BlendMode;
use crate::raster::stroke::{LineCap, LineJoin, StrokeState};
use crate::render::device::{Device, GlyphPos, Paint, PaintState, TextRun};
use crate::render::image::Image;
use crate::render::shading::{ShadeKind, Shading};
use std::rc::Rc;
use std::sync::Arc;

/// One thing to draw, in pixels from the corner of the page's content.
pub enum Item {
    Text { run: TextRun, color: Color, bold: bool, stroke: Option<(f32, Color)> },
    Fill { path: Path, odd: bool, color: Color },
    Line { path: Path, stroke: StrokeState, color: Color },
    Shade { clip: Option<Path>, shade: Arc<Shading>, m: Matrix, alpha: f32 },
    Picture { pic: Picture, m: Matrix, alpha: f32 },
    /// Only what is within a path is seen, up to `Pop`.
    Clip(Path, bool),
    ClipText(Vec<TextRun>),
    /// What these show in gray is how much is seen of what follows.
    Mask(Rect, Vec<Item>),
    Pop,
    /// Moved, turned or scaled, up to `Back`.
    Space(Matrix),
    Back,
    Group(Rect, f32, BlendMode),
    EndGroup,
    Link(Rect, Arc<str>),
    Place(f32, f32, Arc<str>),
    Heading(f32, u8, Arc<str>),
    /// Where the element is that was asked for.
    Spot(Rect),
}

/// The name of the element that was asked for.
pub const PICK: &str = "mucraft:pick";

fn solid(c: Color) -> PaintState {
    PaintState { paint: Paint::Solid([c[0], c[1], c[2]]), alpha: c[3] as f32 / 255.0, blend: BlendMode::Normal, ink: None }
}

/// Draws a list.
pub fn draw(items: &[Item], dev: &mut dyn Device, ctm: &Matrix) {
    let mut stack = vec![*ctm];
    let place = |r: &TextRun, m: &Matrix| {
        let mut r = r.clone();
        r.glyphs.iter_mut().for_each(|g| g.trm = g.trm.concat(m));
        r
    };
    for i in items {
        let m = *stack.last().unwrap();
        match i {
            Item::Text { run, color, bold, stroke } => {
                let r = place(run, &m);
                if color[3] > 0 {
                    if *bold { dev.fill_text_bold(&r, 0.025, &solid(*color)) } else { dev.fill_text(&r, &solid(*color)) }
                }
                if let Some((w, c)) = stroke {
                    dev.stroke_text(&r, &StrokeState { width: *w, join: LineJoin::Round, ..StrokeState::default() }, &m, &solid(*c));
                }
            }
            Item::Fill { path, odd, color } => dev.fill_path(path, *odd, &m, &solid(*color)),
            Item::Line { path, stroke, color } => dev.stroke_path(path, stroke, &m, &solid(*color)),
            Item::Shade { clip, shade, m: own, alpha } => {
                if let Some(c) = clip {
                    dev.clip_path(c, false, &m);
                }
                dev.fill_shade(shade, &own.concat(&m), *alpha, BlendMode::Normal);
                if clip.is_some() {
                    dev.pop_clip();
                }
            }
            Item::Picture { pic, m: own, alpha } => {
                let m = own.concat(&m);
                match pic {
                    Picture::Raster(i) => dev.fill_image(i, &Matrix::new(1.0, 0.0, 0.0, -1.0, 0.0, 1.0).concat(&m), *alpha, BlendMode::Normal),
                    Picture::Drawing(d) => {
                        let (w, h) = d.page_size(0);
                        let m = Matrix::scale(1.0 / w.max(1e-3), 1.0 / h.max(1e-3)).concat(&m);
                        let mut p = Path::new();
                        p.rect(0.0, 0.0, w, h);
                        dev.clip_path(&p, false, &m);
                        if *alpha < 1.0 {
                            dev.begin_group(m.transform_rect(&Rect::new(0.0, 0.0, w, h)), true, false, BlendMode::Normal, *alpha);
                        }
                        d.run_page(0, dev, &m);
                        if *alpha < 1.0 {
                            dev.end_group();
                        }
                        dev.pop_clip();
                    }
                }
            }
            Item::Clip(p, odd) => dev.clip_path(p, *odd, &m),
            Item::ClipText(r) => dev.clip_text(&r.iter().map(|r| place(r, &m)).collect::<Vec<_>>()),
            Item::Mask(area, list) => {
                dev.begin_softmask(m.transform_rect(area), true, [0.0; 3]);
                draw(list, dev, &m);
                dev.end_softmask(None);
            }
            Item::Pop => dev.pop_clip(),
            Item::Space(own) => stack.push(own.concat(&m)),
            Item::Back => {
                if stack.len() > 1 {
                    stack.pop();
                }
            }
            Item::Group(area, alpha, blend) => dev.begin_group(m.transform_rect(area), true, false, *blend, *alpha),
            Item::EndGroup => dev.end_group(),
            Item::Link(..) | Item::Place(..) | Item::Heading(..) | Item::Spot(..) => {}
        }
    }
}

/// What turns the box at a place as its style says.
pub fn transform(s: &Style, x: f32, y: f32, w: f32, h: f32) -> Matrix {
    let o = &s.own;
    let (ox, oy) = (x + o.origin.0.of(w), y + o.origin.1.of(h));
    let mut m = Matrix::translate(-ox, -oy);
    // The last one is the first that is done.
    for t in o.own_steps.iter().flatten().chain(o.steps.iter()).collect::<Vec<_>>().into_iter().rev() {
        let t = match t {
            Step::Move(x, y) => Matrix::translate(x.of(w), y.of(h)),
            Step::Scale(x, y) => Matrix::scale(*x, *y),
            Step::Turn(a) => {
                let (s, c) = a.to_radians().sin_cos();
                Matrix::new(c, s, -s, c, 0.0, 0.0)
            }
            Step::Skew(a, b) => Matrix::new(1.0, b.to_radians().tan(), a.to_radians().tan(), 1.0, 0.0, 0.0),
            Step::Matrix(v) => Matrix::new(v[0], v[1], v[2], v[3], v[4], v[5]),
        };
        m = m.concat(&t);
    }
    m.concat(&Matrix::translate(ox, oy))
}

type Radii = [(f32, f32); 4];

/// A rectangle with round corners.
fn round(r: &Rect, c: &Radii) -> Path {
    let mut p = Path::new();
    if c.iter().all(|c| c.0 <= 0.01 || c.1 <= 0.01) {
        p.rect(r.x0, r.y0, r.width(), r.height());
        return p;
    }
    add_round(&mut p, r, c);
    p
}

fn add_round(p: &mut Path, r: &Rect, c: &Radii) {
    const K: f32 = 0.552_285;
    let (x0, y0, x1, y1) = (r.x0, r.y0, r.x1, r.y1);
    let [a, b, c, d] = *c;
    p.move_to(x0 + a.0, y0);
    p.line_to(x1 - b.0, y0);
    p.curve_to(x1 - b.0 * (1.0 - K), y0, x1, y0 + b.1 * (1.0 - K), x1, y0 + b.1);
    p.line_to(x1, y1 - c.1);
    p.curve_to(x1, y1 - c.1 * (1.0 - K), x1 - c.0 * (1.0 - K), y1, x1 - c.0, y1);
    p.line_to(x0 + d.0, y1);
    p.curve_to(x0 + d.0 * (1.0 - K), y1, x0, y1 - d.1 * (1.0 - K), x0, y1 - d.1);
    p.line_to(x0, y0 + a.1);
    p.curve_to(x0, y0 + a.1 * (1.0 - K), x0 + a.0 * (1.0 - K), y0, x0 + a.0, y0);
    p.close();
}

/// The corners of a style, made smaller where they would meet.
fn corners(o: &Own, r: &Rect) -> Radii {
    let (w, h) = (r.width(), r.height());
    let mut c: Radii = std::array::from_fn(|i| (o.radius[i].0.of(w).max(0.0), o.radius[i].1.of(h).max(0.0)));
    let k = [(w, c[0].0 + c[1].0), (w, c[2].0 + c[3].0), (h, c[0].1 + c[3].1), (h, c[1].1 + c[2].1)].iter().map(|(l, s)| if *s > *l && *s > 0.0 { l / s } else { 1.0 }).fold(1.0, f32::min);
    if k < 1.0 {
        c.iter_mut().for_each(|c| *c = (c.0 * k, c.1 * k));
    }
    c
}

/// The corners of a box within another.
fn inner(c: &Radii, by: &[f32; 4]) -> Radii {
    let [t, r, b, l] = *by;
    let f = |v: f32, d: f32| (v - d).max(0.0);
    [(f(c[0].0, l), f(c[0].1, t)), (f(c[1].0, r), f(c[1].1, t)), (f(c[2].0, r), f(c[2].1, b)), (f(c[3].0, l), f(c[3].1, b))]
}

fn shrink(r: &Rect, by: &[f32; 4]) -> Rect {
    let (x0, y0) = (r.x0 + by[3], r.y0 + by[0]);
    Rect::new(x0, y0, (r.x1 - by[1]).max(x0), (r.y1 - by[2]).max(y0))
}

pub struct Painter<'a> {
    pub out: Vec<Item>,
    /// The part of the flow that is on the page, and where it starts.
    range: (f32, f32),
    shift: f32,
    pub pictures: &'a dyn Fn(&str) -> Option<Rc<Pic>>,
    filters: Vec<Filter>,
    /// The link of the box around.
    link: Option<Arc<str>>,
    depth: u32,
    /// Backgrounds and shadows are drawn.
    pub page: (f32, f32),
    /// How far down the background of the page goes, if not to the end of
    /// its part of the flow.
    pub high: Option<f32>,
    /// The styles of boxes whose background is left out.
    pub bare: Vec<Rc<Style>>,
}

#[derive(Default)]
struct Layers<'p> {
    /// Placed boxes and others with a level of their own, with what cuts
    /// them off.
    list: Vec<(i32, &'p Placed, Vec<&'p Placed>)>,
}

fn boxed(p: &Placed) -> bool {
    matches!(p.frag.what, What::Box | What::Picture(..) | What::Check(..) | What::Dot(_) | What::Columns(..))
}

/// Whether a box is drawn with all that is in it, at a level of its own.
fn context(p: &Placed) -> bool {
    let o = &p.frag.style.own;
    boxed(p) && (o.opacity < 1.0 || !o.steps.is_empty() || o.own_steps.iter().any(|s| s.is_some()) || !o.filters.is_empty() || o.clip.is_some() || &*o.blend != "normal" || o.isolate || o.position != Position::Static && o.z.is_some() || matches!(o.position, Position::Fixed | Position::Sticky))
}

fn positioned(p: &Placed) -> bool {
    boxed(p) && p.frag.style.own.position != Position::Static
}

/// A box with its edges on whole pixels, unless nothing would remain.
fn snap(r: Rect) -> Rect {
    let side = |a: f32, b: f32| if a.round() == b.round() { (a, b) } else { (a.round(), b.round()) };
    let ((x0, x1), (y0, y1)) = (side(r.x0, r.x1), side(r.y0, r.y1));
    Rect::new(x0, y0, x1, y1)
}

impl<'a> Painter<'a> {
    pub fn new(pictures: &'a dyn Fn(&str) -> Option<Rc<Pic>>, page: (f32, f32)) -> Painter<'a> {
        Painter { out: Vec::new(), range: (0.0, 0.0), shift: 0.0, pictures, filters: Vec::new(), link: None, depth: 0, page, high: None, bare: Vec::new() }
    }

    /// The background of a sheet, over all of `r`, with its pictures by a
    /// box at `at` with this border and padding.
    pub fn sheet(&mut self, s: &Style, r: &Rect, at: &Rect, border: &[f32; 4], pad: &[f32; 4]) {
        let mut s = s.clone();
        s.own.radius = Own::default().radius;
        self.range = (f32::MIN, f32::MAX);
        s.own.layers = s.own.layers.iter().map(|l| Layer { clip: Area::Border, ..l.clone() }).collect();
        self.background(&s, r, at, border, pad, None);
    }

    /// Draws what is on a page.
    pub fn page(&mut self, root: &Placed, fixed: &[Placed], pages: &Pages, n: usize) {
        self.range = (pages.start(n), pages.start(n + 1));
        self.shift = self.range.0;
        self.stack(root, true, fixed);
    }

    /// What is on every page, up to this level.
    fn still(&mut self, fixed: &mut std::iter::Peekable<std::vec::IntoIter<&Placed>>, below: i32) {
        while let Some(f) = fixed.next_if(|f| f.frag.style.own.z.unwrap_or(0) < below) {
            let old = (std::mem::replace(&mut self.range, (0.0, f32::MAX)), std::mem::take(&mut self.shift));
            self.context(f, true);
            (self.range, self.shift) = old;
        }
    }

    fn seen(&self, p: &Placed) -> bool {
        p.bottom > self.range.0 - 0.01 && p.top < self.range.1 - 0.02 || p.h == 0.0 && p.y >= self.range.0 - 0.01 && p.y < self.range.1
    }

    /// A box with a level of its own, and all in it.
    fn context(&mut self, p: &Placed, force: bool) {
        self.stack(p, force, &[]);
    }

    /// The same with those that are fixed to the page, at their levels.
    fn stack(&mut self, p: &Placed, force: bool, fixed: &[Placed]) {
        crate::util::stop::check();
        if !self.seen(p) && !force || self.depth > super::DEEP {
            return;
        }
        let s = &p.frag.style;
        let o = &s.own;
        let own = boxed(p);
        let area = Rect::new(p.left - 1.0, p.top - self.shift - 1.0, p.right + 1.0, p.bottom - self.shift + 1.0);
        let range = self.range;
        let turned = own && (!o.steps.is_empty() || o.own_steps.iter().any(|s| s.is_some()));
        if turned {
            let m = transform(s, p.x, p.y - self.shift, p.frag.w, p.h);
            if m.a * m.d - m.b * m.c == 0.0 {
                return;
            }
            self.out.push(Item::Space(m));
            self.range = (f32::MIN, f32::MAX);
        }
        let blend = match &*o.blend {
            "multiply" => BlendMode::Multiply,
            "screen" => BlendMode::Screen,
            "overlay" => BlendMode::Overlay,
            "darken" => BlendMode::Darken,
            "lighten" => BlendMode::Lighten,
            "color-dodge" => BlendMode::ColorDodge,
            "color-burn" => BlendMode::ColorBurn,
            "hard-light" => BlendMode::HardLight,
            "soft-light" => BlendMode::SoftLight,
            "difference" => BlendMode::Difference,
            "exclusion" => BlendMode::Exclusion,
            "hue" => BlendMode::Hue,
            "saturation" => BlendMode::Saturation,
            "color" => BlendMode::Color,
            "luminosity" => BlendMode::Luminosity,
            _ => BlendMode::Normal,
        };
        let alpha = o.opacity * o.filters.iter().map(|f| if let Filter::Opacity(v) = f { *v } else { 1.0 }).product::<f32>();
        let group = own && (alpha < 1.0 || blend != BlendMode::Normal);
        if alpha <= 0.0 && own {
            if turned {
                self.out.push(Item::Back);
                self.range = range;
            }
            return;
        }
        if group {
            self.out.push(Item::Group(area, alpha, blend));
        }
        let clip = o.clip.as_ref().filter(|_| own).map(|c| clip_path(c, &Rect::new(p.x, p.y - self.shift, p.x + p.frag.w, p.y - self.shift + p.h)));
        if let Some(c) = &clip {
            self.out.push(Item::Clip(c.clone(), false));
        }
        let filters = self.filters.len();
        if own {
            self.filters.extend(o.filters.iter().filter(|f| !matches!(f, Filter::Opacity(_) | Filter::Blur(_) | Filter::Shadow(_))).cloned());
        }
        self.depth += 1;
        let mut layers = Layers::default();
        gather(p, &mut layers, &mut Vec::new(), true, 0, self.range);
        if !force && !context(p) {
            // Others are at the level of what is around.
            layers.list.retain(|l| l.0 == 0);
        }
        layers.list.sort_by_key(|l| l.0);
        self.own(p);
        let cut = self.cut(p);
        let mut rest = layers.list.into_iter().peekable();
        let mut fixed: Vec<&Placed> = fixed.iter().collect();
        fixed.sort_by_key(|f| f.frag.style.own.z.unwrap_or(0));
        let mut fixed = fixed.into_iter().peekable();
        while let Some((_, q, cuts)) = rest.next_if(|l| l.0 < 0) {
            self.layer(q, &cuts);
        }
        self.still(&mut fixed, 0);
        self.blocks(p);
        self.floats(p);
        self.texts(p);
        for (z, q, cuts) in rest {
            self.still(&mut fixed, z);
            self.layer(q, &cuts);
        }
        self.still(&mut fixed, i32::MAX);
        if cut {
            self.out.push(Item::Pop);
        }
        self.depth -= 1;
        self.filters.truncate(filters);
        if clip.is_some() {
            self.out.push(Item::Pop);
        }
        if group {
            self.out.push(Item::EndGroup);
        }
        if turned {
            self.out.push(Item::Back);
            self.range = range;
        }
    }

    /// A box of a higher level, with what cuts it off around it.
    fn layer(&mut self, p: &Placed, cuts: &[&Placed]) {
        if !self.seen(p) {
            return;
        }
        let n = cuts.iter().filter(|c| self.cut(c)).count();
        self.context(p, false);
        (0..n).for_each(|_| self.out.push(Item::Pop));
    }

    /// Cuts off what goes beyond a box, where its style asks for that.
    fn cut(&mut self, p: &Placed) -> bool {
        let o = &p.frag.style.own;
        if !boxed(p) || !o.hidden || matches!(o.display, Display::Table | Display::Row | Display::RowGroup) {
            return false;
        }
        let r = Rect::new(p.x, p.y - self.shift, p.x + p.frag.w, p.y - self.shift + p.h);
        let c = corners(o, &r);
        self.out.push(Item::Clip(round(&shrink(&r, &o.border), &inner(&c, &o.border)), false));
        true
    }

    /// Backgrounds and borders of the blocks in the flow.
    fn blocks(&mut self, p: &Placed) {
        for k in p.within(self.range) {
            if !self.seen(k) || skips(k) || k.frag.style.own.float != Side::None && boxed(k) {
                continue;
            }
            if matches!(k.frag.what, What::Line | What::Text(_) | What::Span(..) | What::Rules(_)) && !k.kids.iter().any(|k| matches!(k.frag.what, What::Box)) || alone(k) {
                continue;
            }
            if boxed(k) {
                self.own(k);
            }
            let cut = self.cut(k);
            self.blocks(k);
            if cut {
                self.out.push(Item::Pop);
            }
        }
    }

    fn floats(&mut self, p: &Placed) {
        for k in p.within(self.range) {
            if !self.seen(k) || skips(k) || alone(k) {
                continue;
            }
            if boxed(k) && k.frag.style.own.float != Side::None {
                self.context(k, false);
                continue;
            }
            let cut = self.cut(k);
            self.floats(k);
            if cut {
                self.out.push(Item::Pop);
            }
        }
    }

    /// Text, pictures and what else is in lines.
    fn texts(&mut self, p: &Placed) {
        match &p.frag.what {
            What::Columns(flow, cols) => {
                let (range, shift) = (self.range, self.shift);
                for c in cols {
                    // What of it is on this page.
                    let on = ((c.from + range.0 - p.y).max(c.from), (c.from + range.1 - p.y).min(c.to));
                    if on.0 >= on.1 {
                        continue;
                    }
                    let mut r = Path::new();
                    r.rect(p.x + c.x - 1e4, p.y - shift, c.w + 2e4, c.to - c.from);
                    self.out.push(Item::Clip(r, false));
                    self.out.push(Item::Space(Matrix::translate(p.x + c.x, p.y - shift)));
                    (self.range, self.shift) = (on, c.from);
                    self.context(flow, true);
                    (self.range, self.shift) = (range, shift);
                    self.out.push(Item::Back);
                    self.out.push(Item::Pop);
                }
            }
            What::Turned(f) => {
                // As if read with the head to the right.
                let m = Matrix::new(0.0, 1.0, -1.0, 0.0, p.x + p.frag.w, p.y - self.shift);
                self.out.push(Item::Space(m));
                let (range, shift) = (self.range, self.shift);
                (self.range, self.shift) = ((f32::MIN, f32::MAX), 0.0);
                let (b, _) = super::page::set(f, 0.0, 0.0, &Pages::endless());
                self.context(&b, true);
                (self.range, self.shift) = (range, shift);
                self.out.push(Item::Back);
            }
            _ => {}
        }
        for k in p.within(self.range) {
            if !self.seen(k) || skips(k) || k.frag.style.own.float != Side::None && boxed(k) {
                continue;
            }
            match &k.frag.what {
                What::Text(r) => {
                    // Letters are on the page that their middle is on.
                    let middle = k.y + r.base - r.size * 0.3;
                    if middle >= self.range.0 && middle < self.range.1 {
                        self.text(k, r);
                    }
                }
                What::Span(a, b) => self.span(k, *a, *b),
                What::Rules(v) => self.rules(k, v),
                _ if alone(k) => self.context(k, false),
                What::Picture(pic, at) => self.picture(k, pic.as_deref(), at),
                What::Check(..) | What::Dot(_) => {
                    if k.frag.style.own.display.inline() {
                        self.own(k);
                    }
                }
                _ => {
                    let cut = self.cut(k);
                    let link = self.link.clone();
                    if boxed(k) {
                        self.link = k.frag.style.text.link.clone();
                    }
                    self.texts(k);
                    self.link = link;
                    if cut {
                        self.out.push(Item::Pop);
                    }
                }
            }
        }
    }

    fn color(&self, c: Color) -> Color {
        self.filters.iter().fold(c, |c, f| filter(f, c))
    }

    fn rect(&self, p: &Placed) -> Rect {
        let y = p.y - self.shift;
        snap(Rect::new(p.x, y, p.x + p.frag.w, y + p.h))
    }

    /// The box itself: shadow, background, border, outline.
    fn own(&mut self, p: &Placed) {
        let s = &p.frag.style;
        let r = self.rect(p);
        let here = p.y >= self.range.0 - 0.02 && p.y < self.range.1 - 0.02;
        if here {
            for n in &p.frag.names {
                self.out.push(if &**n == PICK { Item::Spot(r) } else { Item::Place(r.x0, r.y0, n.clone()) });
            }
            if let Some((l, t)) = &p.frag.heading {
                self.out.push(Item::Heading(r.y0, *l, t.clone()));
            }
        }
        if let (Some(l), true) = (&s.text.link, s.text.link != self.link && boxed(p)) {
            self.out.push(Item::Link(r, l.clone()));
        }
        if !s.text.visible || s.text.hide_empty && !s.text.collapse_borders && s.own.display == Display::Cell && p.kids.is_empty() {
            return;
        }
        let o = &s.own;
        let c = corners(o, &r);
        // The border of a group goes through its title, with a gap there.
        let gap = p.frag.legend.filter(|l| l.height() > 0.0);
        let r = match gap {
            Some(l) => Rect::new(r.x0, r.y0 + ((l.height() - o.border[0]) / 2.0).max(0.0).floor(), r.x1, r.y1),
            None => r,
        };
        if let Some(l) = gap {
            let mut path = Path::new();
            path.rect(r.x0 - 100.0, r.y0 - 100.0, r.width() + 200.0, r.height() + 200.0);
            path.rect(p.x + l.x0, p.y - self.shift + l.y0, l.width(), l.height());
            self.out.push(Item::Clip(path, true));
        }
        self.shadows(o, &r, &c);
        let pad: [f32; 4] = std::array::from_fn(|i| (p.frag.frame[i] - o.border[i]).max(0.0));
        let clips_text = o.layers.iter().any(|l| l.clip == Area::Text);
        if !self.bare.iter().any(|b| Rc::ptr_eq(b, s)) {
            self.background(s, &r, &r, &o.border, &pad, clips_text.then_some(p));
        }
        self.borders(s, &r, &c, [true; 4]);
        if gap.is_some() {
            self.out.push(Item::Pop);
        }
        self.outline(o, s, &r, &c);
        if let What::Picture(pic, at) = &p.frag.what {
            // A picture that is a block.
            if alone(p) || !self.in_lines(p) {
                self.image(p, pic.as_deref(), at);
            }
        }
        match &p.frag.what {
            What::Check(round, on) => self.tick(&r, *round, *on),
            What::Dot(d) => self.dot(&r, *d, s),
            _ => {}
        }
    }

    fn in_lines(&self, p: &Placed) -> bool {
        !alone(p) && p.frag.style.own.display.inline()
    }

    /// A picture in a line.
    fn picture(&mut self, p: &Placed, pic: Option<&Pic>, at: &[f32; 4]) {
        if p.frag.style.own.display.inline() {
            self.own(p);
            self.image(p, pic, at);
        }
    }

    /// The sign of a list.
    fn dot(&mut self, r: &Rect, d: Dot, s: &Style) {
        let color = self.color(s.text.color);
        let half = (r.width() / 2.0, r.height() / 2.0);
        match d {
            Dot::Disc => self.out.push(Item::Fill { path: round(r, &[half; 4]), odd: false, color }),
            Dot::Closed | Dot::Open => {
                let mut p = Path::new();
                p.move_to(r.x0, r.y0);
                if d == Dot::Open {
                    p.line_to(r.x1, r.y0);
                    p.line_to(r.x0 + half.0, r.y1);
                } else {
                    p.line_to(r.x1, r.y0 + half.1);
                    p.line_to(r.x0, r.y1);
                }
                p.close();
                self.out.push(Item::Fill { path: p, odd: false, color });
            }
            Dot::Square => self.out.push(Item::Fill { path: round(r, &[(0.0, 0.0); 4]), odd: false, color }),
            Dot::Circle => {
                let b = shrink(r, &[0.5; 4]);
                let path = round(&b, &[(half.0 - 0.5, half.1 - 0.5); 4]);
                self.out.push(Item::Line { path, stroke: StrokeState::default(), color });
            }
        }
    }

    fn image(&mut self, p: &Placed, pic: Option<&Pic>, at: &[f32; 4]) {
        let s = &p.frag.style;
        let Some(pic) = pic.filter(|_| s.text.visible && at[2] > 0.0 && at[3] > 0.0) else { return };
        let o = &s.own;
        let r = self.rect(p);
        let y = p.y - self.shift;
        let b = snap(Rect::new(p.x + at[0], y + at[1], p.x + at[0] + at[2], y + at[1] + at[3]));
        let (w, h) = (b.width(), b.height());
        let ratio = pic.ratio.unwrap_or(w / h);
        let natural = (pic.w.unwrap_or(w), pic.h.unwrap_or(pic.w.unwrap_or(w) / ratio));
        let fit = |cover: bool| if (w / h > ratio) == cover { (w, w / ratio) } else { (h * ratio, h) };
        let (iw, ih) = match o.fit {
            ObjectFit::Fill => (w, h),
            ObjectFit::Contain => fit(false),
            ObjectFit::Cover => fit(true),
            ObjectFit::None => natural,
            ObjectFit::ScaleDown => if natural.0 > w || natural.1 > h { fit(false) } else { natural },
        };
        // Drawings keep their shape by themselves.
        let (iw, ih) = if matches!(pic.what, Picture::Drawing(_)) && o.fit == ObjectFit::Fill && pic.ratio.is_some() { fit(false) } else { (iw, ih) };
        let (x, y) = (b.x0 + o.fit_at.0.of(w - iw), b.y0 + o.fit_at.1.of(h - ih));
        let c = inner(&corners(o, &r), &p.frag.frame);
        let cut = iw > w + 0.1 || ih > h + 0.1 || c.iter().any(|c| c.0 > 0.0 && c.1 > 0.0);
        if cut {
            self.out.push(Item::Clip(round(&b, &c), false));
        }
        let what = self.filtered(&pic.what);
        self.out.push(Item::Picture { pic: what, m: Matrix::new(iw, 0.0, 0.0, ih, x, y), alpha: 1.0 });
        if cut {
            self.out.push(Item::Pop);
        }
    }

    /// A picture in the colours that filters make of it.
    fn filtered(&self, p: &Picture) -> Picture {
        match p {
            Picture::Raster(i) if !self.filters.is_empty() => {
                let n = i.data.len() / (i.w as usize * i.h as usize).max(1);
                let mut out = Vec::with_capacity(i.data.len());
                let gray = n < 3;
                for px in i.data.chunks_exact(n.max(1)) {
                    let c = if gray { [px[0], px[0], px[0], 255] } else { [px[0], px[1], px[2], 255] };
                    let f = self.color(c);
                    let a = if n == 2 { px[1] } else if n == 4 { px[3] } else { 255 };
                    out.extend([f[0], f[1], f[2], a]);
                }
                Picture::Raster(Arc::new(crate::formats::image_from_pixels(i.w, i.h, 4, out)))
            }
            p => p.clone(),
        }
    }

    fn tick(&mut self, r: &Rect, circle: bool, on: bool) {
        let (w, h) = (r.width(), r.height());
        let blue = self.color([0, 117, 255, 255]);
        let gray = self.color([118, 118, 118, 255]);
        let k = if circle { (w / 2.0, h / 2.0) } else { (2.0, 2.0) };
        let outer = Rect::new(r.x0, r.y0, r.x1, r.y1);
        let mut ring = round(&outer, &[k; 4]);
        if circle {
            let line = w / 13.0;
            add_round(&mut ring, &shrink(&outer, &[line; 4]), &[(k.0 - line, k.1 - line); 4]);
            self.out.push(Item::Fill { path: ring, odd: true, color: if on { blue } else { gray } });
            if on {
                let d = w * 0.23;
                let b = shrink(&outer, &[d; 4]);
                self.out.push(Item::Fill { path: round(&b, &[(b.width() / 2.0, b.height() / 2.0); 4]), odd: false, color: blue });
            }
        } else if on {
            self.out.push(Item::Fill { path: ring, odd: false, color: blue });
            let mut p = Path::new();
            p.move_to(r.x0 + w * 0.2, r.y0 + h * 0.52);
            p.line_to(r.x0 + w * 0.42, r.y0 + h * 0.73);
            p.line_to(r.x0 + w * 0.8, r.y0 + h * 0.28);
            self.out.push(Item::Line { path: p, stroke: StrokeState { width: w * 0.13, ..StrokeState::default() }, color: [255; 4] });
        } else {
            let line = w / 13.0;
            add_round(&mut ring, &shrink(&outer, &[line; 4]), &[(1.0, 1.0); 4]);
            self.out.push(Item::Fill { path: ring, odd: true, color: gray });
        }
    }

    // --- Text -------------------------------------------------------------

    /// A run of text with its start at a point.
    pub fn run(r: &Run, x: f32, y: f32) -> TextRun {
        let skew = if r.face.fake_italic { r.size * 0.2 } else { 0.0 };
        let m = Matrix::new(r.size * r.face.squeeze, 0.0, skew, -r.size, 0.0, 0.0);
        let glyphs = r.glyphs.iter().map(|&(gid, dx, dy, code)| GlyphPos { code, gid, len: 1, trm: Matrix { e: x + dx, f: y - dy, ..m }, adv: 0.0 }).collect();
        TextRun { font: r.face.font.clone(), glyphs, wmode: 0 }
    }

    fn text(&mut self, p: &Placed, r: &Run) {
        let s = &p.frag.style;
        let t = &s.text;
        let (x, y) = (p.x, (p.y - self.shift + r.base).round());
        if let Some(l) = &t.link {
            let b = Rect::new(x, y - r.set.ascent, x + r.width, y + r.set.descent);
            // It goes on from the word before.
            match self.out.iter_mut().rev().take(12).find_map(|i| if let Item::Link(b, l) = i { Some((b, l)) } else { None }) {
                Some((last, to)) if to == l && (last.y0 - b.y0).abs() < 0.5 && (last.x1 - b.x0).abs() < r.size => last.x1 = b.x1,
                _ if self.link.as_ref() != Some(l) => self.out.push(Item::Link(b, l.clone())),
                _ => {}
            }
        }
        if !t.visible {
            return;
        }
        let width = r.width - r.tail;
        for d in t.rules.iter() {
            self.rule(d, r, x, y, width, true);
        }
        if !r.glyphs.is_empty() {
            let run = Self::run(r, x, y);
            let color = t.fill.unwrap_or(t.color);
            for sh in t.shadows.iter().rev().filter(|s| s.color[3] > 0) {
                let moved = Self::run(r, x + sh.x, y + sh.y);
                // A soft shadow is paler.
                let mut c = self.color(sh.color);
                if sh.blur > 0.0 {
                    c[3] = (c[3] as f32 / (1.0 + sh.blur / 4.0)) as u8;
                }
                self.out.push(Item::Text { run: moved, color: c, bold: r.face.fake_bold, stroke: None });
            }
            let stroke = t.stroke.filter(|s| s.0 > 0.0).map(|s| (s.0, self.color(s.1)));
            self.out.push(Item::Text { run, color: self.color(color), bold: r.face.fake_bold, stroke });
        }
        for d in t.rules.iter() {
            self.rule(d, r, x, y, width, false);
        }
    }

    /// The lines under, over and through text.
    fn rule(&mut self, d: &Rule, r: &Run, x: f32, y: f32, w: f32, before: bool) {
        let c = self.color(d.color);
        if c[3] == 0 || w <= 0.0 {
            return;
        }
        let thick = d.width.unwrap_or((r.size / 16.0).max(r.set.under.1.min(r.size / 10.0))).max(0.5);
        let put = |e: &mut Self, at: f32| {
            let mut p = Path::new();
            match d.kind {
                Pen::Wavy => {
                    let (a, step) = (thick * 1.5, thick * 4.0);
                    p.move_to(x, at);
                    let mut q = x;
                    while q < x + w {
                        p.curve_to(q + step * 0.25, at - a, q + step * 0.25, at - a, q + step * 0.5, at);
                        p.curve_to(q + step * 0.75, at + a, q + step * 0.75, at + a, q + step, at);
                        q += step;
                    }
                    e.out.push(Item::Line { path: p, stroke: StrokeState { width: thick, ..StrokeState::default() }, color: c });
                }
                Pen::Dotted | Pen::Dashed => {
                    p.move_to(x, at);
                    p.line_to(x + w, at);
                    let dash = if d.kind == Pen::Dotted { vec![thick, thick] } else { vec![thick * 3.0, thick * 3.0] };
                    e.out.push(Item::Line { path: p, stroke: StrokeState { width: thick, dash, ..StrokeState::default() }, color: c });
                }
                _ => {
                    p.rect(x, at - thick / 2.0, w, thick);
                    if d.kind == Pen::Double {
                        p.rect(x, at + thick * 1.5, w, thick);
                    }
                    e.out.push(Item::Fill { path: p, odd: false, color: c });
                }
            }
        };
        if before {
            if d.under {
                let off = d.offset.map_or(r.set.under.0.max(thick), |o| o + thick / 2.0);
                put(self, y + off + thick * 0.25);
            }
            if d.over {
                put(self, y - r.set.ascent + thick / 2.0);
            }
        } else if d.through {
            put(self, y - r.set.strike - thick / 2.0);
        }
    }

    fn span(&mut self, p: &Placed, first: bool, last: bool) {
        let s = &p.frag.style;
        let r = self.rect(p);
        for n in &p.frag.names {
            self.out.push(if &**n == PICK { Item::Spot(r) } else { Item::Place(r.x0, r.y0, n.clone()) });
        }
        if !s.text.visible {
            return;
        }
        let o = &s.own;
        let mut c = corners(o, &r);
        let rtl = s.text.rtl;
        let (left, right) = if rtl { (last, first) } else { (first, last) };
        if !left {
            (c[0], c[3]) = ((0.0, 0.0), (0.0, 0.0));
        }
        if !right {
            (c[1], c[2]) = ((0.0, 0.0), (0.0, 0.0));
        }
        self.shadows(o, &r, &c);
        let mut plain = (**s).clone();
        plain.own.radius = std::array::from_fn(|i| (Len::Px(c[i].0), Len::Px(c[i].1)));
        self.background(&plain, &r, &r, &o.border, &[0.0; 4], None);
        self.borders(s, &r, &c, [true, right, true, left]);
        self.outline(o, s, &r, &c);
    }

    // --- Backgrounds ------------------------------------------------------

    /// Colour and pictures; `at` is what pictures are placed by.
    fn background(&mut self, s: &Style, r: &Rect, at: &Rect, border: &[f32; 4], pad: &[f32; 4], text: Option<&Placed>) {
        let o = &s.own;
        if r.width() <= 0.0 || r.height() <= 0.0 {
            return;
        }
        let c = corners(o, r);
        let all: [f32; 4] = std::array::from_fn(|i| border[i] + pad[i]);
        let area = |a: Area| match a {
            Area::Border | Area::Text => [0.0; 4],
            Area::Padding => *border,
            Area::Content => all,
        };
        if let Some(p) = text {
            let mut runs = Vec::new();
            fn walk(p: &Placed, shift: f32, out: &mut Vec<TextRun>) {
                if let What::Text(r) = &p.frag.what {
                    out.push(Painter::run(r, p.x, p.y - shift + r.base));
                }
                p.kids.iter().for_each(|k| walk(k, shift, out));
            }
            walk(p, self.shift, &mut runs);
            self.out.push(Item::ClipText(runs));
        }
        if o.back[3] > 0 {
            let by = area(o.layers.last().map_or(Area::Border, |l| l.clip));
            let color = self.color(o.back);
            self.out.push(Item::Fill { path: round(&shrink(r, &by), &inner(&c, &by)), odd: false, color });
        }
        for l in o.layers.iter().rev() {
            let Some(image) = &l.image else { continue };
            let by = area(l.clip);
            let cut = shrink(r, &by);
            let path = round(&cut, &inner(&c, &by));
            self.tiles(l, image, &shrink(at, &area(l.origin)), &cut, path);
        }
        if text.is_some() {
            self.out.push(Item::Pop);
        }
    }

    /// A picture over and over, or once, behind a box.
    fn tiles(&mut self, l: &Layer, image: &Source, place: &Rect, cut: &Rect, path: Path) {
        let (w, h) = (place.width(), place.height());
        if w <= 0.0 || h <= 0.0 || cut.is_empty() {
            return;
        }
        let pic = match image {
            Source::Url(u) => match (self.pictures)(u) {
                Some(p) => Some(p),
                None => return,
            },
            Source::Gradient(_) => None,
        };
        let natural = pic.as_ref().map_or((None, None, None), |p| (p.w, p.h, p.ratio));
        let (mut tw, mut th) = match &l.size {
            Fit::Cover | Fit::Contain => match natural.2 {
                Some(r) => if (w / h > r) == (l.size == Fit::Cover) { (w, w / r) } else { (h * r, h) },
                None => (w, h),
            },
            Fit::Sides(a, b) => match (a.as_ref().map(|a| a.of(w)), b.as_ref().map(|b| b.of(h))) {
                (Some(a), Some(b)) => (a, b),
                (Some(a), None) => (a, natural.2.map_or(natural.1.unwrap_or(h), |r| a / r)),
                (None, Some(b)) => (natural.2.map_or(natural.0.unwrap_or(w), |r| b * r), b),
                (None, None) => match natural {
                    (Some(a), Some(b), _) => (a, b),
                    (Some(a), _, Some(r)) => (a, a / r),
                    (_, Some(b), Some(r)) => (b * r, b),
                    (_, _, Some(r)) => if w / h > r { (h * r, h) } else { (w, w / r) },
                    _ => (w, h),
                },
            },
        };
        if tw < 0.05 || th < 0.05 {
            return;
        }
        let (tx, ty) = l.tiling;
        if tx == Tiling::Round {
            let n = (w / tw).round().max(1.0);
            let k = w / n / tw;
            tw *= k;
            if matches!(l.size, Fit::Sides(_, None)) && ty != Tiling::Round {
                th *= k;
            }
        }
        if ty == Tiling::Round {
            th = h / (h / th).round().max(1.0);
        }
        // Where they start and how far they are apart, along each side.
        let run = |how: Tiling, at: &Len, size: f32, room: f32, from: f32, a: f32, b: f32| -> Vec<f32> {
            let first = from + at.of(room - size);
            match how {
                Tiling::Once => vec![first],
                Tiling::Space => {
                    let n = (room / size).floor();
                    if n < 2.0 {
                        return vec![first];
                    }
                    let step = (room - size) / (n - 1.0);
                    (0..n as usize).map(|i| from + i as f32 * step).collect()
                }
                _ => {
                    let first = if how == Tiling::Round { from } else { first };
                    let start = first - ((first - a) / size).ceil() * size;
                    let n = (((b - start) / size).ceil() as usize).min(3000);
                    (0..n).map(|i| start + i as f32 * size).collect()
                }
            }
        };
        let xs = run(tx, &l.at.0, tw, w, place.x0, cut.x0, cut.x1);
        let top = cut.y0.max(self.range.0 - self.shift - th);
        let bottom = cut.y1.min(self.range.1 - self.shift);
        let ys = run(ty, &l.at.1, th, h, place.y0, cut.y0, cut.y1);
        self.out.push(Item::Clip(path, false));
        let mut count = 0;
        let all = self.range.1 == f32::MAX;
        for &y in ys.iter().filter(|y| **y + th > top && **y < bottom || all) {
            for &x in xs.iter().filter(|x| **x + tw > cut.x0 && **x < cut.x1) {
                count += 1;
                if count > 20_000 {
                    break;
                }
                match (image, &pic) {
                    (_, Some(p)) => {
                        let what = self.filtered(&p.what);
                        self.out.push(Item::Picture { pic: what, m: Matrix::new(tw, 0.0, 0.0, th, x, y), alpha: 1.0 });
                    }
                    (Source::Gradient(g), _) => {
                        let r = Rect::new(x, y, x + tw, y + th);
                        self.gradient(g, &r);
                    }
                    _ => {}
                }
            }
        }
        self.out.push(Item::Pop);
    }

    fn gradient(&mut self, g: &Gradient, r: &Rect) {
        let clear = g.stops.iter().any(|s| s.color[3] < 255);
        let mut body = Vec::new();
        self.shades(g, r, &|c| [c[0], c[1], c[2], 255], &mut body);
        if clear {
            let mut mask = Vec::new();
            self.shades(g, r, &|c| [c[3], c[3], c[3], 255], &mut mask);
            self.out.push(Item::Mask(*r, mask));
        }
        self.out.append(&mut body);
        if clear {
            self.out.push(Item::Pop);
        }
    }

    /// A gradient as shades between each two of its stops.
    fn shades(&self, g: &Gradient, r: &Rect, color: &dyn Fn(Color) -> Color, out: &mut Vec<Item>) {
        let (w, h) = (r.width(), r.height());
        let (cx, cy) = ((r.x0 + r.x1) / 2.0, (r.y0 + r.y1) / 2.0);
        // What lies along: its length in pixels.
        enum Line {
            Straight((f32, f32), (f32, f32)),
            Rings(f32, f32, f32, f32),
            Turn(f32, f32, f32),
        }
        let (line, length) = match &g.shape {
            Shape::Linear(angle, corner) => {
                let (dx, dy) = match angle {
                    Some(a) => {
                        let (s, c) = a.to_radians().sin_cos();
                        (s, -c)
                    }
                    None => {
                        let (a, b) = (corner.0 * h, corner.1 * w);
                        let l = a.hypot(b).max(1e-6);
                        (a / l, b / l)
                    }
                };
                let l = (w * dx).abs() + (h * dy).abs();
                (Line::Straight((cx - dx * l / 2.0, cy - dy * l / 2.0), (dx, dy)), l)
            }
            Shape::Radial { circle, size, at } => {
                let (x, y) = (at.0.of(w), at.1.of(h));
                let (near_x, far_x) = (x.abs().min((w - x).abs()), x.abs().max((w - x).abs()));
                let (near_y, far_y) = (y.abs().min((h - y).abs()), y.abs().max((h - y).abs()));
                let (rx, ry) = match (size, circle) {
                    (Extent::Radii(a, b), _) => (a.of(w), b.of(h)),
                    (Extent::ClosestSide, true) => (near_x.min(near_y), near_x.min(near_y)),
                    (Extent::FarthestSide, true) => (far_x.max(far_y), far_x.max(far_y)),
                    (Extent::ClosestCorner, true) => (near_x.hypot(near_y), near_x.hypot(near_y)),
                    (Extent::FarthestCorner, true) => (far_x.hypot(far_y), far_x.hypot(far_y)),
                    (Extent::ClosestSide, _) => (near_x, near_y),
                    (Extent::FarthestSide, _) => (far_x, far_y),
                    // The shape of the sides, through the corner.
                    (Extent::ClosestCorner, _) => (near_x * std::f32::consts::SQRT_2, near_y * std::f32::consts::SQRT_2),
                    (Extent::FarthestCorner, _) => (far_x * std::f32::consts::SQRT_2, far_y * std::f32::consts::SQRT_2),
                };
                let (rx, ry) = (rx.max(0.01), ry.max(0.01));
                (Line::Rings(r.x0 + x, r.y0 + y, rx, ry), rx)
            }
            Shape::Conic { from, at } => (Line::Turn(r.x0 + at.0.of(w), r.y0 + at.1.of(h), *from), 1.0),
        };
        // Places of the stops, from 0 to 1.
        let mut at: Vec<Option<f32>> = g.stops.iter().map(|s| s.at.as_ref().map(|a| if matches!(line, Line::Turn(..)) { a.of(1.0) } else { a.of(length) / length.max(1e-6) })).collect();
        let n = at.len();
        if at[0].is_none() {
            at[0] = Some(0.0);
        }
        if at[n - 1].is_none() {
            at[n - 1] = Some(at.iter().flatten().fold(1.0f32, |a, b| a.max(*b)));
        }
        let mut most = f32::NEG_INFINITY;
        for a in at.iter_mut().flatten() {
            most = most.max(*a);
            *a = most;
        }
        let mut i = 1;
        while i < n {
            if at[i].is_none() {
                let j = (i..n).find(|&j| at[j].is_some()).unwrap();
                let (a, b) = (at[i - 1].unwrap(), at[j].unwrap());
                for k in i..j {
                    at[k] = Some(a + (b - a) * (k - i + 1) as f32 / (j - i + 1) as f32);
                }
                i = j;
            }
            i += 1;
        }
        let mut stops: Vec<(f32, Color)> = Vec::new();
        for k in 0..n {
            if g.stops[k].hint && k > 0 && k + 1 < n {
                // Half way by here: a few stops along the curve.
                let (a, m, b) = (at[k - 1].unwrap(), at[k].unwrap(), at[k + 1].unwrap());
                let (ca, cb) = (g.stops[k - 1].color, g.stops[k + 1].color);
                let p = ((m - a) / (b - a).max(1e-6)).clamp(0.01, 0.99);
                for s in 1..8 {
                    let t = s as f32 / 8.0;
                    let v = t.powf((0.5f32).ln() / p.ln());
                    stops.push((a + (b - a) * t, mix(ca, cb, v)));
                }
            } else {
                stops.push((at[k].unwrap(), g.stops[k].color));
            }
        }
        // How far it has to go, in lengths.
        let reach = match &line {
            Line::Straight(..) | Line::Turn(..) => (0.0, 1.0),
            Line::Rings(x, y, rx, ry) => {
                let far = [(r.x0, r.y0), (r.x1, r.y0), (r.x0, r.y1), (r.x1, r.y1)].iter().map(|c| ((c.0 - x) / rx).hypot((c.1 - y) / ry)).fold(0.0, f32::max);
                (0.0, far)
            }
        };
        let (first, last) = (stops[0], stops[stops.len() - 1]);
        let span = last.0 - first.0;
        let mut parts: Vec<(f32, f32, Color, Color)> = Vec::new();
        if g.repeat && span > 1e-4 {
            let a = ((reach.0 - first.0) / span).floor() as i32;
            let b = ((reach.1 - first.0) / span).ceil() as i32;
            for k in a..b.min(a + 3000) {
                let by = k as f32 * span;
                parts.extend(stops.windows(2).filter(|w| w[1].0 > w[0].0).map(|w| (w[0].0 + by, w[1].0 + by, w[0].1, w[1].1)));
            }
        } else {
            parts.extend(stops.windows(2).filter(|w| w[1].0 > w[0].0).map(|w| (w[0].0, w[1].0, w[0].1, w[1].1)));
        }
        let col = |c: Color| self.color(color(c));
        let lut = |a: Color, b: Color| -> Vec<[u8; 3]> {
            // Mixed with their opacity, as browsers do.
            (0..256).map(|i| { let c = col(mix(a, b, i as f32 / 255.0)); [c[0], c[1], c[2]] }).collect()
        };
        let whole = |c: Color| {
            let mut p = Path::new();
            p.rect(r.x0, r.y0, w, h);
            Item::Fill { path: p, odd: false, color: col(c) }
        };
        match line {
            Line::Straight((x, y), (dx, dy)) => {
                let far = w + h;
                let strip = |a: f32, b: f32| {
                    // Across the line from a to b, a little over the next.
                    let (xa, ya, xb, yb) = (x + dx * a * length, y + dy * a * length, x + dx * b * length, y + dy * b * length);
                    let (nx, ny) = (-dy * far, dx * far);
                    let mut p = Path::new();
                    p.move_to(xa + nx, ya + ny);
                    p.line_to(xb + nx, yb + ny);
                    p.line_to(xb - nx, yb - ny);
                    p.line_to(xa - nx, ya - ny);
                    p.close();
                    p
                };
                let mut b = Path::new();
                b.rect(r.x0, r.y0, w, h);
                out.push(Item::Clip(b, false));
                if !g.repeat {
                    out.push(whole(last.1));
                    if first.0 > 0.0 {
                        out.push(Item::Fill { path: strip(-2.0, first.0), odd: false, color: col(first.1) });
                    }
                }
                let smooth = !g.repeat && stops.windows(2).all(|w| w[1].0 > w[0].0) && parts.len() > 1 && stops.len() < 12;
                if smooth {
                    let table: Vec<[u8; 3]> = (0..256)
                        .map(|i| {
                            let t = first.0 + span * i as f32 / 255.0;
                            let k = parts.iter().position(|p| t <= p.1).unwrap_or(parts.len() - 1);
                            let p = &parts[k];
                            let c = col(mix(p.2, p.3, ((t - p.0) / (p.1 - p.0)).clamp(0.0, 1.0)));
                            [c[0], c[1], c[2]]
                        })
                        .collect();
                    parts = vec![(first.0, last.0, first.1, last.1)];
                    let (a, b) = (first.0 * length, last.0 * length);
                    let kind = ShadeKind::Axial { coords: [x + dx * a, y + dy * a, x + dx * b, y + dy * b], extend: (true, true) };
                    out.push(Item::Shade { clip: None, shade: Arc::new(Shading::from_lut(kind, table)), m: Matrix::IDENTITY, alpha: 1.0 });
                    parts.clear();
                }
                let one = parts.len() == 1 && !g.repeat;
                for (a, b, ca, cb) in parts {
                    if b < 0.0 || a > 1.0 {
                        continue;
                    }
                    if ca == cb {
                        out.push(Item::Fill { path: strip(a, b), odd: false, color: col(ca) });
                        continue;
                    }
                    let (la, lb) = (a * length, b * length);
                    let kind = ShadeKind::Axial { coords: [x + dx * la, y + dy * la, x + dx * lb, y + dy * lb], extend: (true, true) };
                    out.push(Item::Shade { clip: (!one).then(|| strip(a, b)), shade: Arc::new(Shading::from_lut(kind, lut(ca, cb))), m: Matrix::IDENTITY, alpha: 1.0 });
                }
                out.push(Item::Pop);
            }
            Line::Rings(x, y, rx, ry) => {
                let mut b = Path::new();
                b.rect(r.x0, r.y0, w, h);
                out.push(Item::Clip(b, false));
                if !g.repeat {
                    out.push(whole(last.1));
                }
                // Inwards, each over the one around it.
                let m = Matrix::new(1.0, 0.0, 0.0, ry / rx, x, y);
                let circle = |t: f32| {
                    let t = t * rx;
                    round(&Rect::new(x - t, y - t * ry / rx, x + t, y + t * ry / rx), &[(t, t * ry / rx); 4])
                };
                for (a, b, ca, cb) in parts.iter().rev() {
                    if *b <= 0.0 || *a > reach.1 {
                        continue;
                    }
                    if ca == cb {
                        out.push(Item::Fill { path: circle(*b), odd: false, color: col(*ca) });
                        continue;
                    }
                    let (ca, a) = if *a < 0.0 { (mix(*ca, *cb, -a / (b - a)), 0.0) } else { (*ca, *a) };
                    let kind = ShadeKind::Radial { coords: [0.0, 0.0, a * rx, 0.0, 0.0, b * rx], extend: (true, false) };
                    out.push(Item::Shade { clip: None, shade: Arc::new(Shading::from_lut(kind, lut(ca, *cb))), m, alpha: 1.0 });
                }
                if !g.repeat && first.0 > 0.0 {
                    out.push(Item::Fill { path: circle(first.0), odd: false, color: col(first.1) });
                }
                out.push(Item::Pop);
            }
            Line::Turn(x, y, from) => {
                let far = w + h;
                let mut b = Path::new();
                b.rect(r.x0, r.y0, w, h);
                out.push(Item::Clip(b, false));
                let at = |t: f32| -> Color {
                    if t <= parts.first().map_or(0.0, |p| p.0) {
                        return first.1;
                    }
                    parts.iter().find(|p| t <= p.1).map_or(last.1, |p| mix(p.2, p.3, ((t - p.0) / (p.1 - p.0)).clamp(0.0, 1.0)))
                };
                // Wedges, with an edge wherever the colour jumps.
                let mut cuts: Vec<f32> = (0..=240).map(|i| i as f32 / 240.0).collect();
                cuts.extend(parts.iter().flat_map(|p| [p.0, p.1]).filter(|t| (0.0..1.0).contains(t)));
                cuts.sort_by(f32::total_cmp);
                for (i, c) in cuts.windows(2).enumerate() {
                    if c[1] - c[0] < 1e-5 {
                        continue;
                    }
                    let color = col(at((c[0] + c[1]) / 2.0));
                    let over = if i + 2 < cuts.len() { 0.004 } else { 0.0 };
                    let dir = |t: f32| {
                        let (s, c) = (from + t * 360.0).to_radians().sin_cos();
                        (x + s * far, y - c * far)
                    };
                    let (a, b) = (dir(c[0]), dir(c[1] + over));
                    let mut p = Path::new();
                    p.move_to(x, y);
                    p.line_to(a.0, a.1);
                    p.line_to(b.0, b.1);
                    p.close();
                    out.push(Item::Fill { path: p, odd: false, color });
                }
                out.push(Item::Pop);
            }
        }
    }

    // --- Shadows ----------------------------------------------------------

    fn shadows(&mut self, o: &Own, r: &Rect, c: &Radii) {
        for s in o.shadows.iter().rev().filter(|s| !s.inset) {
            let color = self.color(s.color);
            let b = Rect::new(r.x0 + s.x - s.spread, r.y0 + s.y - s.spread, r.x1 + s.x + s.spread, r.y1 + s.y + s.spread);
            if color[3] == 0 || b.width() <= 0.0 || b.height() <= 0.0 {
                continue;
            }
            let grown = c.map(|c| (if c.0 > 0.0 { (c.0 + s.spread).max(0.0) } else { 0.0 }, if c.1 > 0.0 { (c.1 + s.spread).max(0.0) } else { 0.0 }));
            // Nothing of it under the box itself.
            let e = s.blur + 2.0;
            let mut out = Path::new();
            let (x0, y0, x1, y1) = (b.x0.min(r.x0) - e, b.y0.min(r.y0) - e, b.x1.max(r.x1) + e, b.y1.max(r.y1) + e);
            out.rect(x0, y0, x1 - x0, y1 - y0);
            add_round(&mut out, r, c);
            self.out.push(Item::Clip(out, true));
            if s.blur <= 0.0 {
                self.out.push(Item::Fill { path: round(&b, &grown), odd: false, color });
            } else {
                self.blurred(&b, &grown, s.blur, color, false);
            }
            self.out.push(Item::Pop);
        }
    }

    /// A soft shape, as pictures of its opacity: the corners, and the sides
    /// between them; or what is around a soft hole.
    fn blurred(&mut self, b: &Rect, c: &Radii, blur: f32, color: Color, hole: bool) {
        let e = blur + 1.0;
        // So much of the box differs from its middle.
        let k = c.iter().fold(0.0f32, |m, c| m.max(c.0).max(c.1)) + blur + 1.0;
        // Along the long sides nothing changes: a short box will do.
        let (cut_x, cut_y) = (b.width() > 2.0 * k + 2.0, b.height() > 2.0 * k + 2.0);
        let (sw, sh) = (if cut_x { 2.0 * k + 2.0 } else { b.width() }, if cut_y { 2.0 * k + 2.0 } else { b.height() });
        let small = Rect::new(0.0, 0.0, sw, sh);
        let (w, h) = (sw + 2.0 * e, sh + 2.0 * e);
        // A very soft thing needs fewer pixels.
        let scale = (12.0 / blur.max(1.0)).clamp(0.25, 2.0).min((1.5e6 / (w * h)).sqrt());
        let (pw, ph) = (((w * scale).ceil() as usize).max(1), ((h * scale).ceil() as usize).max(1));
        let (kx, ky) = (pw as f32 / w, ph as f32 / h);
        let mut a = vec![0f32; pw * ph];
        for y in 0..ph {
            for x in 0..pw {
                // Four samples to a pixel.
                let one = |d: &(f32, f32)| inside(&small, c, (x as f32 + d.0) / kx - e, (y as f32 + d.1) / ky - e) as u32;
                a[y * pw + x] = [(0.25, 0.25), (0.75, 0.25), (0.25, 0.75), (0.75, 0.75)].iter().map(one).sum::<u32>() as f32 / 4.0;
            }
        }
        // Three passes of a box are close to what is asked for.
        let sigma = blur / 2.0;
        for (across, count, len, k) in [(true, ph, pw, kx), (false, pw, ph, ky)] {
            let size = ((sigma * k * 3.0 * (2.0 * std::f32::consts::PI).sqrt() / 4.0 + 0.5).floor() as usize).max(1);
            let mut line = vec![0f32; len];
            for i in 0..count {
                let at = |j: usize| if across { i * pw + j } else { j * pw + i };
                for pass in 0..3 {
                    let left = if size % 2 == 1 { size / 2 } else { size / 2 - (pass == 1) as usize };
                    line.iter_mut().enumerate().for_each(|(j, l)| *l = a[at(j)]);
                    let get = |j: i64| if j >= 0 && (j as usize) < len { line[j as usize] } else { 0.0 };
                    let mut sum: f32 = (0..size as i64).map(|j| get(j - left as i64)).sum();
                    for j in 0..len as i64 {
                        a[at(j as usize)] = sum / size as f32;
                        sum += get(j + 1 - left as i64 + size as i64 - 1) - get(j - left as i64);
                    }
                }
            }
        }
        let seen = |v: f32| ((if hole { 1.0 - v } else { v }) * color[3] as f32 + 0.5) as u8;
        // The parts: where they are in the small one, and on the page.
        let side = |cut: bool, p: usize, k1: f32, a: f32, b: f32| -> Vec<(usize, usize, f32, f32)> {
            if !cut {
                return vec![(0, p, a - e, b + e)];
            }
            let n = ((e + k) * k1).round() as usize;
            let m = n as f32 / k1;
            vec![(0, n, a - e, a - e + m), (p / 2, p / 2 + 1, a - e + m, b + e - m), (p - n, p, b + e - m, b + e)]
        };
        let (xs, ys) = (side(cut_x, pw, kx, b.x0, b.x1), side(cut_y, ph, ky, b.y0, b.y1));
        for (j, &(v0, v1, y0, y1)) in ys.iter().enumerate() {
            for (i, &(u0, u1, x0, x1)) in xs.iter().enumerate() {
                if i == 1 && j == 1 {
                    let mid = seen(a[(ph / 2) * pw + pw / 2]);
                    if mid > 0 {
                        let mut p = Path::new();
                        p.rect(x0, y0, x1 - x0, y1 - y0);
                        self.out.push(Item::Fill { path: p, odd: false, color: [color[0], color[1], color[2], mid] });
                    }
                    continue;
                }
                let mut px = Vec::with_capacity((u1 - u0) * (v1 - v0) * 4);
                for y in v0..v1 {
                    px.extend(a[y * pw + u0..y * pw + u1].iter().flat_map(|v| [color[0], color[1], color[2], seen(*v)]));
                }
                let i: Image = crate::formats::image_from_pixels((u1 - u0) as u32, (v1 - v0) as u32, 4, px);
                let i = Image { interpolate: true, ..i };
                self.out.push(Item::Picture { pic: Picture::Raster(Arc::new(i)), m: Matrix::new(x1 - x0, 0.0, 0.0, y1 - y0, x0, y0), alpha: 1.0 });
            }
        }
    }

    // --- Borders ----------------------------------------------------------

    fn borders(&mut self, s: &Style, r: &Rect, c: &Radii, sides: [bool; 4]) {
        let o = &s.own;
        let b = o.border;
        // Shadows within the box lie over its background.
        for sh in o.shadows.iter().rev().filter(|s| s.inset) {
            let p = shrink(r, &b);
            let pc = inner(c, &b);
            let color = self.color(sh.color);
            if color[3] == 0 || p.is_empty() {
                continue;
            }
            let hole = Rect::new(p.x0 + sh.x + sh.spread, p.y0 + sh.y + sh.spread, p.x1 + sh.x - sh.spread, p.y1 + sh.y - sh.spread);
            let hc = pc.map(|c| ((c.0 - sh.spread).max(0.0), (c.1 - sh.spread).max(0.0)));
            self.out.push(Item::Clip(round(&p, &pc), false));
            let far = sh.blur + 2.0;
            let mut ring = Path::new();
            let (x0, y0, x1, y1) = (p.x0.min(hole.x0) - far - 10.0, p.y0.min(hole.y0) - far - 10.0, p.x1.max(hole.x1) + far + 10.0, p.y1.max(hole.y1) + far + 10.0);
            ring.rect(x0, y0, x1 - x0, y1 - y0);
            if hole.x1 <= hole.x0 || hole.y1 <= hole.y0 {
                self.out.push(Item::Fill { path: ring, odd: false, color });
            } else if sh.blur <= 0.0 {
                add_round(&mut ring, &hole, &hc);
                self.out.push(Item::Fill { path: ring, odd: true, color });
            } else {
                let e = sh.blur + 1.0;
                let area = Rect::new(hole.x0 - e, hole.y0 - e, hole.x1 + e, hole.y1 + e);
                ring.rect(area.x0, area.y0, area.width(), area.height());
                self.out.push(Item::Fill { path: ring, odd: true, color });
                self.blurred(&hole, &hc, sh.blur, color, true);
            }
            self.out.push(Item::Pop);
        }
        if let Some(i) = o.border_image.clone() {
            if self.border_image(&i, r, &b) {
                return;
            }
        }
        let on = |i: usize| sides[i] && b[i] > 0.0 && !matches!(o.pens[i], Pen::None | Pen::Hidden);
        if !(0..4).any(on) {
            return;
        }
        let colors: [Color; 4] = std::array::from_fn(|i| self.color(s.border_color(i)));
        let drawn: Vec<usize> = (0..4).filter(|&i| on(i) && colors[i][3] > 0).collect();
        let Some(&f) = drawn.first() else { return };
        let same = drawn.len() == 4 && drawn.iter().all(|&i| o.pens[i] == o.pens[f] && colors[i] == colors[f]);
        let widths: [f32; 4] = std::array::from_fn(|i| if sides[i] { b[i] } else { 0.0 });
        let ring = |a: f32, z: f32| {
            let (p, q) = (widths.map(|w| w * a), widths.map(|w| w * z));
            let mut path = Path::new();
            let outer = shrink(r, &p);
            let oc = inner(c, &p);
            add_round(&mut path, &outer, &oc);
            let ir = shrink(r, &q);
            if ir.width() > 0.0 && ir.height() > 0.0 {
                add_round(&mut path, &ir, &inner(c, &q));
            }
            path
        };
        let dashed = matches!(o.pens[f], Pen::Dashed | Pen::Dotted);
        if same && o.pens[f] == Pen::Solid {
            self.out.push(Item::Fill { path: ring(0.0, 1.0), odd: true, color: colors[f] });
            return;
        }
        if same && o.pens[f] == Pen::Double && b[f] >= 3.0 {
            self.out.push(Item::Fill { path: ring(0.0, 1.0 / 3.0), odd: true, color: colors[f] });
            self.out.push(Item::Fill { path: ring(2.0 / 3.0, 1.0), odd: true, color: colors[f] });
            return;
        }
        let rounded = c.iter().any(|c| c.0 > 0.5 && c.1 > 0.5);
        if same && dashed && rounded {
            let w = b[f];
            let mid = [w / 2.0; 4];
            let path = round(&shrink(r, &mid), &inner(c, &mid));
            let dash = if o.pens[f] == Pen::Dotted { vec![0.0, w * 2.0] } else { vec![w * 2.0, w * 2.0] };
            let cap = if o.pens[f] == Pen::Dotted { LineCap::Round } else { LineCap::Butt };
            self.out.push(Item::Line { path, stroke: StrokeState { width: w, dash, cap, ..StrokeState::default() }, color: colors[f] });
            return;
        }
        let ir = shrink(r, &widths);
        for i in drawn {
            let w = b[i];
            // The part of the border that is this side's.
            let (o0, o1, i1, i0) = match i {
                0 => ((r.x0, r.y0), (r.x1, r.y0), (ir.x1, ir.y0), (ir.x0, ir.y0)),
                1 => ((r.x1, r.y0), (r.x1, r.y1), (ir.x1, ir.y1), (ir.x1, ir.y0)),
                2 => ((r.x1, r.y1), (r.x0, r.y1), (ir.x0, ir.y1), (ir.x1, ir.y1)),
                _ => ((r.x0, r.y1), (r.x0, r.y0), (ir.x0, ir.y0), (ir.x0, ir.y1)),
            };
            let side = |a: f32, z: f32| {
                let at = |p: (f32, f32), q: (f32, f32), t: f32| (p.0 + (q.0 - p.0) * t, p.1 + (q.1 - p.1) * t);
                let (a0, a1, z1, z0) = (at(o0, i0, a), at(o1, i1, a), at(o1, i1, z), at(o0, i0, z));
                let mut p = Path::new();
                p.move_to(a0.0, a0.1);
                p.line_to(a1.0, a1.1);
                p.line_to(z1.0, z1.1);
                p.line_to(z0.0, z0.1);
                p.close();
                p
            };
            let c0 = colors[i];
            let shade = |c: Color, dark: bool| {
                let most = c[0].max(c[1]).max(c[2]) as f32 / 255.0;
                if most < 0.13 {
                    // Black cannot be darker: the other sides are lighter.
                    return if dark { c } else { [84, 84, 84, c[3]] };
                }
                if !dark {
                    return c;
                }
                let k = ((most - 0.33) / most).max(0.0);
                [0, 1, 2, 3].map(|i| if i < 3 { (c[i] as f32 * k).round() as u8 } else { c[i] })
            };
            let sunk = matches!(i, 0 | 3);
            let parts: Vec<(f32, f32, Color)> = match o.pens[i] {
                Pen::Double if w >= 3.0 => vec![(0.0, 1.0 / 3.0, c0), (2.0 / 3.0, 1.0, c0)],
                Pen::Inset => vec![(0.0, 1.0, shade(c0, sunk))],
                Pen::Outset => vec![(0.0, 1.0, shade(c0, !sunk))],
                Pen::Groove => vec![(0.0, 0.5, shade(c0, sunk)), (0.5, 1.0, shade(c0, !sunk))],
                Pen::Ridge => vec![(0.0, 0.5, shade(c0, !sunk)), (0.5, 1.0, shade(c0, sunk))],
                _ => vec![(0.0, 1.0, c0)],
            };
            if rounded {
                // Cut where it meets its neighbours, along the line from
                // the outer corner through the inner one.
                let far = r.width().max(r.height());
                let deep = |o: (f32, f32), i: (f32, f32)| {
                    let (dx, dy) = (i.0 - o.0, i.1 - o.1);
                    let k = far / dx.abs().max(dy.abs()).max(0.01) / 2.0;
                    (o.0 + dx * k, o.1 + dy * k)
                };
                let deep = (deep(o0, i0), deep(o1, i1));
                let mut p = Path::new();
                p.move_to(o0.0, o0.1);
                p.line_to(o1.0, o1.1);
                p.line_to(deep.1 .0, deep.1 .1);
                p.line_to(deep.0 .0, deep.0 .1);
                p.close();
                self.out.push(Item::Clip(p, false));
                for (a, z, color) in parts {
                    self.out.push(Item::Fill { path: ring(a, z), odd: true, color });
                }
                self.out.push(Item::Pop);
                continue;
            }
            if matches!(o.pens[i], Pen::Dashed | Pen::Dotted) {
                let mid = |p: (f32, f32), q: (f32, f32)| ((p.0 + q.0) / 2.0, (p.1 + q.1) / 2.0);
                let (a, z) = if i % 2 == 0 { ((o0.0, mid(o0, i0).1), (o1.0, mid(o1, i1).1)) } else { ((mid(o0, i0).0, o0.1), (mid(o1, i1).0, o1.1)) };
                self.stroke(a, z, w, o.pens[i], c0);
                continue;
            }
            for (a, z, color) in parts {
                self.out.push(Item::Fill { path: side(a, z), odd: false, color });
            }
        }
    }

    /// A picture cut into nine, for the corners and the sides.
    fn border_image(&mut self, i: &(Source, [f32; 4], bool, [Option<f32>; 4]), r: &Rect, b: &[f32; 4]) -> bool {
        let (source, cut, _, wide) = i;
        let w: [f32; 4] = std::array::from_fn(|k| match wide[k] {
            Some(v) if v < 0.0 => -v * b[k],
            Some(v) => v,
            None => b[k],
        });
        if let Source::Gradient(g) = source {
            // Seen through the border only.
            let mut p = Path::new();
            p.rect(r.x0, r.y0, r.width(), r.height());
            let k = shrink(r, &w);
            p.rect(k.x0, k.y0, k.width(), k.height());
            self.out.push(Item::Clip(p, true));
            self.gradient(g, r);
            self.out.push(Item::Pop);
            return true;
        }
        let Source::Url(u) = source else { return false };
        let Some(pic) = (self.pictures)(u) else { return false };
        let (pw, ph) = (pic.w.unwrap_or(100.0), pic.h.unwrap_or(100.0));
        let part = |v: f32, full: f32| if v < 0.0 { -v } else { (v / full).min(1.0) };
        let s = [part(cut[0], ph), part(cut[1], pw), part(cut[2], ph), part(cut[3], pw)];
        let xs = [r.x0, r.x0 + w[3], r.x1 - w[1], r.x1];
        let ys = [r.y0, r.y0 + w[0], r.y1 - w[2], r.y1];
        let us = [0.0, s[3], 1.0 - s[1], 1.0];
        let vs = [0.0, s[0], 1.0 - s[2], 1.0];
        for y in 0..3 {
            for x in 0..3 {
                let (du, dv) = (us[x + 1] - us[x], vs[y + 1] - vs[y]);
                let (dw, dh) = (xs[x + 1] - xs[x], ys[y + 1] - ys[y]);
                if x == 1 && y == 1 || du <= 0.0 || dv <= 0.0 || dw <= 0.0 || dh <= 0.0 {
                    continue;
                }
                let mut p = Path::new();
                p.rect(xs[x], ys[y], dw, dh);
                self.out.push(Item::Clip(p, false));
                let (fw, fh) = (dw / du, dh / dv);
                self.out.push(Item::Picture { pic: pic.what.clone(), m: Matrix::new(fw, 0.0, 0.0, fh, xs[x] - us[x] * fw, ys[y] - vs[y] * fh), alpha: 1.0 });
                self.out.push(Item::Pop);
            }
        }
        true
    }

    /// A straight line of a pen.
    fn stroke(&mut self, a: (f32, f32), z: (f32, f32), w: f32, pen: Pen, color: Color) {
        let length = (z.0 - a.0).hypot(z.1 - a.1);
        if length <= 0.0 {
            return;
        }
        let mut p = Path::new();
        let mut s = StrokeState { width: w, ..StrokeState::default() };
        match pen {
            Pen::Dashed => {
                // Whole dashes at both ends.
                let dash = if w >= 3.0 { w * 2.0 } else { w * 3.0 };
                let gap = if w >= 3.0 { w } else { w * 2.0 };
                let n = ((length + gap) / (dash + gap)).round().max(1.0);
                let gap = if n > 1.0 { (length - n * dash) / (n - 1.0) } else { 0.0 };
                if gap > 0.0 {
                    s.dash = vec![dash, gap];
                }
                p.move_to(a.0, a.1);
                p.line_to(z.0, z.1);
            }
            Pen::Dotted => {
                let n = (length / (w * 2.0)).round().max(1.0);
                let step = (length - w) / n;
                let (dx, dy) = ((z.0 - a.0) / length, (z.1 - a.1) / length);
                s.cap = LineCap::Round;
                s.dash = vec![0.0, step.max(w * 1.2)];
                p.move_to(a.0 + dx * w / 2.0, a.1 + dy * w / 2.0);
                p.line_to(z.0 - dx * w / 2.0 + dx * 0.01, z.1 - dy * w / 2.0 + dy * 0.01);
            }
            _ => {
                p.move_to(a.0, a.1);
                p.line_to(z.0, z.1);
            }
        }
        self.out.push(Item::Line { path: p, stroke: s, color });
    }

    /// The lines between the cells of a table.
    fn rules(&mut self, p: &Placed, v: &[Stroke]) {
        let y = p.y - self.shift;
        // Those at the end of a row that has become higher are there.
        let at = |v: f32| y + if v > p.frag.h - 0.01 { v + p.h - p.frag.h } else { v };
        for s in v {
            let color = self.color(s.color);
            let (a, z) = ((s.from.0 + p.x, at(s.from.1)), (s.to.0 + p.x, at(s.to.1)));
            let flat = (a.1 - z.1).abs() < 0.01;
            match s.pen {
                Pen::Dashed | Pen::Dotted => self.stroke(a, z, s.width, s.pen, color),
                pen => {
                    let mut p = Path::new();
                    let mut bar = |off: f32, w: f32| {
                        let b = if flat { Rect::new(a.0.min(z.0), a.1 + off, a.0.max(z.0), a.1 + off + w) } else { Rect::new(a.0 + off, a.1, a.0 + off + w, z.1) };
                        let b = snap(b);
                        p.rect(b.x0, b.y0, b.width(), b.height());
                    };
                    if pen == Pen::Double && s.width >= 3.0 {
                        bar(-s.width / 2.0, s.width / 3.0);
                        bar(s.width / 6.0, s.width / 3.0);
                    } else {
                        bar(-s.width / 2.0, s.width);
                    }
                    self.out.push(Item::Fill { path: p, odd: false, color });
                }
            }
        }
    }

    fn outline(&mut self, o: &Own, s: &Style, r: &Rect, c: &Radii) {
        let (w, pen, color, off) = o.outline;
        if w <= 0.0 || matches!(pen, Pen::None | Pen::Hidden) {
            return;
        }
        let color = self.color(color.unwrap_or(s.text.color));
        let g = off + w;
        let out = Rect::new(r.x0 - g, r.y0 - g, r.x1 + g, r.y1 + g);
        let grow = c.map(|c| if c.0 > 0.0 { (c.0 + g, c.1 + g) } else { c });
        if matches!(pen, Pen::Dashed | Pen::Dotted) {
            let m = shrink(&out, &[w / 2.0; 4]);
            let pts = [(m.x0, m.y0), (m.x1, m.y0), (m.x1, m.y1), (m.x0, m.y1)];
            (0..4).for_each(|i| self.stroke(pts[i], pts[(i + 1) % 4], w, pen, color));
            return;
        }
        let mut p = Path::new();
        add_round(&mut p, &out, &grow);
        add_round(&mut p, &shrink(&out, &[w; 4]), &inner(&grow, &[w; 4]));
        self.out.push(Item::Fill { path: p, odd: true, color });
    }
}

/// Boxes that are drawn at another time: placed ones, and those with a
/// level of their own.
fn skips(p: &Placed) -> bool {
    positioned(p) || context(p)
}

/// Boxes in lines, which are drawn whole when it is their turn.
fn alone(p: &Placed) -> bool {
    matches!(p.frag.what, What::Box | What::Columns(..)) && p.frag.style.own.display.inline()
}

/// Finds the boxes with levels in a box.
fn gather<'p>(p: &'p Placed, out: &mut Layers<'p>, cuts: &mut Vec<&'p Placed>, top: bool, depth: u32, range: (f32, f32)) {
    if depth > super::DEEP {
        return;
    }
    let cut = !top && boxed(p) && p.frag.style.own.hidden;
    if cut {
        cuts.push(p);
    }
    for k in p.within(range) {
        if k.bottom < range.0 - 0.1 || k.top > range.1 + 0.1 {
            continue;
        }
        if skips(k) {
            let z = k.frag.style.own.z.filter(|_| positioned(k)).unwrap_or(0);
            out.list.push((z, k, cuts.clone()));
            if !context(k) {
                // Those in it are at the same level as it.
                let start = out.list.len();
                gather(k, out, cuts, false, depth + 1, range);
                // They are found again when it is drawn.
                out.list.drain(start..).filter(|l| l.0 != 0).collect::<Vec<_>>().into_iter().for_each(|l| out.list.push(l));
            }
        } else if !alone(k) && !(boxed(k) && k.frag.style.own.float != Side::None) {
            gather(k, out, cuts, false, depth + 1, range);
        }
    }
    if cut {
        cuts.pop();
    }
}

fn mix(a: Color, b: Color, t: f32) -> Color {
    let (pa, pb) = (a[3] as f32, b[3] as f32);
    let alpha = pa + (pb - pa) * t;
    let one = |i: usize| {
        if alpha <= 0.0 {
            return if t < 0.5 { a[i] } else { b[i] };
        }
        ((a[i] as f32 * pa * (1.0 - t) + b[i] as f32 * pb * t) / alpha).round().clamp(0.0, 255.0) as u8
    };
    [one(0), one(1), one(2), alpha.round() as u8]
}

/// Whether a point is in a rectangle with round corners.
fn inside(r: &Rect, c: &Radii, x: f32, y: f32) -> bool {
    if x < r.x0 || x >= r.x1 || y < r.y0 || y >= r.y1 {
        return false;
    }
    let corner = |c: (f32, f32), dx: f32, dy: f32| c.0 <= 0.0 || c.1 <= 0.0 || dx >= c.0 || dy >= c.1 || ((c.0 - dx) / c.0).powi(2) + ((c.1 - dy) / c.1).powi(2) <= 1.0;
    let (a, b, d, e) = (x - r.x0, r.x1 - x, y - r.y0, r.y1 - y);
    corner(c[0], a, d) && corner(c[1], b, d) && corner(c[2], b, e) && corner(c[3], a, e)
}

fn clip_path(c: &Clip, r: &Rect) -> Path {
    let (w, h) = (r.width(), r.height());
    let ellipse = |x: f32, y: f32, rx: f32, ry: f32| round(&Rect::new(x - rx, y - ry, x + rx, y + ry), &[(rx, ry); 4]);
    match c {
        Clip::Inset(s, c) => {
            let by = [s[0].of(h), s[1].of(w), s[2].of(h), s[3].of(w)];
            let b = shrink(r, &by);
            let radii: Radii = std::array::from_fn(|i| (c[i].0.of(w).min(b.width() / 2.0), c[i].1.of(h).min(b.height() / 2.0)));
            round(&b, &radii)
        }
        Clip::Circle(s, at) => {
            let (x, y) = (at.0.of(w), at.1.of(h));
            let d = s.as_ref().map_or(x.min(w - x).min(y).min(h - y), |s| s.of(w.hypot(h) / std::f32::consts::SQRT_2));
            ellipse(r.x0 + x, r.y0 + y, d, d)
        }
        Clip::Ellipse(s, at) => {
            let (x, y) = (at.0.of(w), at.1.of(h));
            let (a, b) = s.as_ref().map_or((x.min(w - x), y.min(h - y)), |s| (s.0.of(w), s.1.of(h)));
            ellipse(r.x0 + x, r.y0 + y, a, b)
        }
        Clip::Polygon(v) => {
            let mut p = Path::new();
            for (i, (x, y)) in v.iter().enumerate() {
                let (x, y) = (r.x0 + x.of(w), r.y0 + y.of(h));
                if i == 0 { p.move_to(x, y) } else { p.line_to(x, y) }
            }
            p.close();
            p
        }
    }
}

/// A colour as a filter shows it.
fn filter(f: &Filter, c: Color) -> Color {
    let v = [c[0] as f32 / 255.0, c[1] as f32 / 255.0, c[2] as f32 / 255.0];
    let mul = |m: [[f32; 3]; 3]| m.map(|r| r[0] * v[0] + r[1] * v[1] + r[2] * v[2]);
    let sat = |s: f32| mul([[0.213 + 0.787 * s, 0.715 - 0.715 * s, 0.072 - 0.072 * s], [0.213 - 0.213 * s, 0.715 + 0.285 * s, 0.072 - 0.072 * s], [0.213 - 0.213 * s, 0.715 - 0.715 * s, 0.072 + 0.928 * s]]);
    let v = match f {
        Filter::Brightness(k) => v.map(|v| v * k),
        Filter::Contrast(k) => v.map(|v| (v - 0.5) * k + 0.5),
        Filter::Gray(k) => sat(1.0 - k),
        Filter::Saturate(k) => sat(*k),
        Filter::Invert(k) => v.map(|v| k + v * (1.0 - 2.0 * k)),
        Filter::Sepia(k) => {
            let i = 1.0 - k;
            mul([[0.393 + 0.607 * i, 0.769 - 0.769 * i, 0.189 - 0.189 * i], [0.349 - 0.349 * i, 0.686 + 0.314 * i, 0.168 - 0.168 * i], [0.272 - 0.272 * i, 0.534 - 0.534 * i, 0.131 + 0.869 * i]])
        }
        Filter::Hue(a) => {
            let (s, c) = a.to_radians().sin_cos();
            mul([
                [0.213 + c * 0.787 - s * 0.213, 0.715 - c * 0.715 - s * 0.715, 0.072 - c * 0.072 + s * 0.928],
                [0.213 - c * 0.213 + s * 0.143, 0.715 + c * 0.285 + s * 0.140, 0.072 - c * 0.072 - s * 0.283],
                [0.213 - c * 0.213 - s * 0.787, 0.715 - c * 0.715 + s * 0.715, 0.072 + c * 0.928 + s * 0.072],
            ])
        }
        _ => v,
    };
    let v = v.map(|v| (v * 255.0).round().clamp(0.0, 255.0) as u8);
    [v[0], v[1], v[2], c[3]]
}
