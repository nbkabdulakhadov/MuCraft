//! `<canvas>`: what scripts draw on it stays lines, areas and text, and is
//! put on the page as such.

use super::bind::id_of;
use super::{arg, Page};
use crate::ecma::{make, Interp, Key, Kind, ObjRc, Value, CHANGE, LIST, R};
use crate::formats::web::color;
use crate::formats::web::css;
use crate::formats::web::fonts::Fonts;
use crate::formats::web::inline::Run;
use crate::formats::web::layout::{Engine, Frag, What};
use crate::formats::web::paint::Painter;
use crate::formats::web::style::{Context, Display, Font, Style};
use crate::formats::web::tree::{Kind as Is, Node, Picture};
use crate::formats::{AnyDocument, PagedDocument};
use crate::geom::{Matrix, Rect};
use crate::raster::path::Path;
use crate::raster::stroke::{LineCap, LineJoin, StrokeState};
use crate::raster::pixmap::BlendMode;
use crate::render::device::{Device, Paint, PaintState, TextRun};
use crate::render::image::Image;
use crate::render::shading::{ShadeKind, Shading, Vertex};
use crate::render::RenderOptions;
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;

type Color = [u8; 4];

/// The fonts of a page, for text on a canvas.
pub struct Faces {
    fonts: Fonts<'static>,
    /// By what the font is called.
    styles: RefCell<HashMap<String, Option<Rc<Font>>>>,
    /// Shaped text: its runs with their places, and its width.
    shaped: RefCell<HashMap<(String, String), Rc<Line>>>,
}

struct Line {
    runs: Vec<(Run, f32)>,
    width: f32,
    /// Over and under the baseline: of the font, and of an em.
    font: (f32, f32),
    em: (f32, f32),
    size: f32,
}

impl Faces {
    fn new(page: &Page) -> Faces {
        let root = page.t.borrow().elements(0).next();
        let html = root.map(|r| page.layout_of(r, false)).unwrap_or_default();
        let base = crate::formats::web::base_of(&html, &page.path);
        let load = page.loader();
        let media = css::Media { width: page.view.0, height: page.view.1, print: false, features: Rc::default() };
        let (sheet, _) = crate::formats::web::sheets(&html, &base, &load, &media, &page.flow);
        let load = page.loader();
        let from = base.clone();
        let mut fonts = Fonts::new(page.shared.clone(), &base, move |u: &str| crate::formats::web::data_uri(u).or_else(|| load(&crate::formats::web::resolve(&from, u))));
        for f in &sheet.faces {
            fonts.add(f);
        }
        Faces { fonts, styles: RefCell::default(), shaped: RefCell::default() }
    }

    /// The font that a text like `bold 12px Arial` names.
    fn font(&self, text: &str) -> Option<Rc<Font>> {
        if let Some(f) = self.styles.borrow().get(text) {
            return f.clone();
        }
        let d = css::declarations(&format!("font: {text}"));
        let mut parent = Style::root();
        parent.text.font = Rc::new(Font { size: 10.0, ..(*parent.text.font).clone() });
        let mut s = parent.child();
        let metrics = |f: &Font| self.fonts.units(f);
        let c = Context { rem: 16.0, vw: 800.0, vh: 600.0, metrics: &metrics, attr: &|_| None };
        let known = d.first().is_some_and(|d| s.set("font", &d.value, &parent, &c));
        let f = known.then(|| s.text.font.clone());
        self.styles.borrow_mut().insert(text.into(), f.clone());
        f
    }

    fn line(&self, text: &str, name: &str, font: &Rc<Font>) -> Rc<Line> {
        let key = (text.to_string(), name.to_string());
        if let Some(l) = self.shaped.borrow().get(&key) {
            return l.clone();
        }
        let mut s = Style::root();
        s.text.font = font.clone();
        (s.text.collapse, s.text.wrap, s.text.newlines) = (false, false, false);
        s.own.display = Display::Block;
        s.own.border = [0.0; 4];
        let clean: String = text.chars().map(|c| if matches!(c, '\n' | '\t' | '\r' | '\u{C}') { ' ' } else { c }).collect();
        let s = Rc::new(s);
        let inner = Rc::new(s.child());
        let node = Node { kids: vec![Node::new(inner, Is::Text(clean))], ..Node::new(s, Is::Box) };
        let mut e = Engine::new(&self.fonts, (1e6, 1e6));
        let f = e.layout_atom(&node, 1e6, None);
        let mut runs = Vec::new();
        fn walk(f: &Frag, x: f32, out: &mut Vec<(Run, f32)>) {
            if let What::Text(r) = &f.what {
                out.push(((**r).clone(), x));
            }
            f.kids.iter().for_each(|k| walk(&k.frag, x + k.x, out));
        }
        walk(&f, 0.0, &mut runs);
        let width = runs.iter().map(|(r, x)| x + r.width).fold(0.0, f32::max);
        let set = self.fonts.set(font);
        let l = Rc::new(Line { runs, width, font: (set.ascent, set.descent), em: self.fonts.em(font), size: font.size });
        self.shaped.borrow_mut().insert(key, l.clone());
        l
    }
}

#[derive(Clone)]
enum Ink {
    Color(Color),
    Gradient(Rc<Gradient>),
    Pattern(Rc<Tile>),
}

struct Gradient {
    kind: [f32; 6],
    /// 0 straight, 1 rings, 2 around a point.
    form: u8,
    stops: RefCell<Vec<(f32, Color)>>,
}

struct Tile {
    pic: Picture,
    w: f32,
    h: f32,
    across: bool,
    down: bool,
}

/// How a thing is painted.
#[derive(Clone)]
enum Tint {
    Color(Color),
    Shade { shade: Arc<Shading>, mask: Option<Arc<Shading>>, m: Matrix },
    Tile { pic: Picture, w: f32, h: f32, across: bool, down: bool, m: Matrix },
}

#[derive(Clone)]
enum Op {
    Fill { path: Path, odd: bool, tint: Tint, alpha: f32, blend: BlendMode },
    Stroke { path: Path, m: Matrix, line: StrokeState, tint: Tint, alpha: f32, blend: BlendMode },
    Text { run: TextRun, bold: bool, m: Matrix, line: Option<StrokeState>, tint: Tint, alpha: f32, blend: BlendMode },
    Picture { pic: Picture, m: Matrix, alpha: f32, blend: BlendMode },
    Clip(Path, bool),
    Pop,
}

#[derive(Clone)]
struct State {
    m: Matrix,
    fill: Ink,
    stroke: Ink,
    /// As scripts read them.
    named: [Value; 2],
    alpha: f32,
    line: StrokeState,
    font: String,
    align: String,
    baseline: String,
    direction: String,
    shadow: (Color, f32, f32, f32),
    shadow_name: String,
    mode: String,
    smooth: bool,
    clips: Vec<(Path, bool)>,
    letter: f32,
}

impl State {
    fn new() -> State {
        State {
            m: Matrix::IDENTITY,
            fill: Ink::Color([0, 0, 0, 255]),
            stroke: Ink::Color([0, 0, 0, 255]),
            named: ["#000000".into(), "#000000".into()],
            alpha: 1.0,
            line: StrokeState { width: 1.0, miter_limit: 10.0, ..StrokeState::default() },
            font: "10px sans-serif".into(),
            align: "start".into(),
            baseline: "alphabetic".into(),
            direction: "ltr".into(),
            shadow: ([0; 4], 0.0, 0.0, 0.0),
            shadow_name: "rgba(0, 0, 0, 0)".into(),
            mode: "source-over".into(),
            smooth: true,
            clips: Vec::new(),
            letter: 0.0,
        }
    }
}

pub struct Canvas {
    w: f32,
    h: f32,
    ops: Vec<Op>,
    s: State,
    stack: Vec<State>,
    path: Path,
    /// Whether anything was asked for that can be seen.
    pub element: Value,
}

pub type Shared = Rc<RefCell<Canvas>>;

/// A canvas as a page of its own.
struct Drawn {
    w: f32,
    h: f32,
    ops: Vec<Op>,
}

pub fn finish(c: &Shared) -> Arc<dyn PagedDocument> {
    let c = c.borrow();
    let mut ops = c.ops.clone();
    ops.extend(c.s.clips.iter().map(|_| Op::Pop));
    Arc::new(Drawn { w: c.w, h: c.h, ops })
}

impl PagedDocument for Drawn {
    fn format(&self) -> &'static str {
        "canvas"
    }
    fn page_count(&self) -> usize {
        1
    }
    fn page_size(&self, _: usize) -> (f32, f32) {
        (self.w, self.h)
    }
    fn run_page(&self, _: usize, dev: &mut dyn Device, ctm: &Matrix) {
        for o in &self.ops {
            match o {
                Op::Fill { path, odd, tint, alpha, blend } => paint(dev, tint, *alpha, *blend, ctm, &path.transformed_bounds(ctm), &mut |d, p| d.fill_path(path, *odd, ctm, p), &mut |d| d.clip_path(path, *odd, ctm)),
                Op::Stroke { path, m, line, tint, alpha, blend } => {
                    let m = m.concat(ctm);
                    let b = path.transformed_bounds(&m);
                    let w = line.width * m.max_expansion() * line.miter_limit.max(1.0);
                    let b = Rect::new(b.x0 - w, b.y0 - w, b.x1 + w, b.y1 + w);
                    paint(dev, tint, *alpha, *blend, ctm, &b, &mut |d, p| d.stroke_path(path, line, &m, p), &mut |d| d.clip_stroke_path(path, line, &m));
                }
                Op::Text { run, bold, m, line, tint, alpha, blend } => {
                    let mut r = run.clone();
                    r.glyphs.iter_mut().for_each(|g| g.trm = g.trm.concat(&m.concat(ctm)));
                    let b = r.glyphs.iter().map(|g| g.trm.transform_rect(&Rect::new(-0.5, -0.5, 1.5, 1.5))).reduce(|a, b| a.union(&b)).unwrap_or(Rect::new(0.0, 0.0, 0.0, 0.0));
                    match line {
                        None => paint(dev, tint, *alpha, *blend, ctm, &b, &mut |d, p| if *bold { d.fill_text_bold(&r, 0.025, p) } else { d.fill_text(&r, p) }, &mut |d| d.clip_text(std::slice::from_ref(&r))),
                        Some(l) => {
                            let m = m.concat(ctm);
                            paint(dev, tint, *alpha, *blend, ctm, &b, &mut |d, p| d.stroke_text(&r, l, &m, p), &mut |d| d.clip_text(std::slice::from_ref(&r)))
                        }
                    }
                }
                Op::Picture { pic, m, alpha, blend } => picture(dev, pic, &m.concat(ctm), *alpha, *blend),
                Op::Clip(p, odd) => dev.clip_path(p, *odd, ctm),
                Op::Pop => dev.pop_clip(),
            }
        }
    }
}

type Painting<'a> = &'a mut dyn FnMut(&mut dyn Device, &PaintState);
type Clipping<'a> = &'a mut dyn FnMut(&mut dyn Device);

/// Paints a shape with a colour, a gradient or a pattern.
#[allow(clippy::too_many_arguments)]
fn paint(dev: &mut dyn Device, t: &Tint, alpha: f32, blend: BlendMode, ctm: &Matrix, area: &Rect, draw: Painting, clip: Clipping) {
    let state = |paint: Paint, alpha: f32| PaintState { paint, alpha, blend, ink: None };
    match t {
        Tint::Color(c) => {
            if c[3] > 0 && alpha > 0.0 {
                draw(dev, &state(Paint::Solid([c[0], c[1], c[2]]), alpha * c[3] as f32 / 255.0));
            }
        }
        Tint::Shade { shade, mask, m } => {
            let m = m.concat(ctm);
            if let Some(k) = mask {
                dev.begin_softmask(*area, true, [0.0; 3]);
                dev.fill_shade(k, &m, 1.0, BlendMode::Normal);
                dev.end_softmask(None);
            }
            clip(dev);
            dev.fill_shade(shade, &m, alpha, blend);
            dev.pop_clip();
            if mask.is_some() {
                dev.pop_clip();
            }
        }
        Tint::Tile { pic, w, h, across, down, m } => {
            let m = m.concat(ctm);
            let Some(back) = m.invert() else { return };
            let r = back.transform_rect(area);
            clip(dev);
            let range = |on: bool, a: f32, b: f32, s: f32| if on { ((a / s).floor() as i32, (b / s).ceil() as i32) } else { (0, 1) };
            let (x0, x1) = range(*across, r.x0, r.x1, *w);
            let (y0, y1) = range(*down, r.y0, r.y1, *h);
            if (x1 - x0) as i64 * ((y1 - y0) as i64) < 40_000 {
                for y in y0..y1 {
                    for x in x0..x1 {
                        picture(dev, pic, &Matrix::new(*w, 0.0, 0.0, *h, x as f32 * w, y as f32 * h).concat(&m), alpha, blend);
                    }
                }
            }
            dev.pop_clip();
        }
    }
}

/// Draws a picture on the unit square, its top at 0.
fn picture(dev: &mut dyn Device, pic: &Picture, m: &Matrix, alpha: f32, blend: BlendMode) {
    match pic {
        Picture::Raster(i) => dev.fill_image(i, &Matrix::new(1.0, 0.0, 0.0, -1.0, 0.0, 1.0).concat(m), alpha, blend),
        Picture::Drawing(d) => {
            let (w, h) = d.page_size(0);
            let m = Matrix::scale(1.0 / w.max(1e-3), 1.0 / h.max(1e-3)).concat(m);
            let mut p = Path::new();
            p.rect(0.0, 0.0, w, h);
            dev.clip_path(&p, false, &m);
            let group = alpha < 1.0 || blend != BlendMode::Normal;
            if group {
                dev.begin_group(m.transform_rect(&Rect::new(0.0, 0.0, w, h)), true, false, blend, alpha);
            }
            d.run_page(0, dev, &m);
            if group {
                dev.end_group();
            }
            dev.pop_clip();
        }
    }
}

// ---------------------------------------------------------------------------
// Paths

fn arc(p: &mut Path, cx: f32, cy: f32, rx: f32, ry: f32, turn: f32, from: f32, to: f32, back: bool) {
    let full = std::f32::consts::TAU;
    let mut sweep = to - from;
    if !back && sweep >= full || back && -sweep >= full {
        sweep = if back { -full } else { full };
    } else {
        sweep = sweep.rem_euclid(full);
        if back && sweep > 0.0 {
            sweep -= full;
        }
        if (to - from).abs() < 1e-7 {
            sweep = 0.0;
        }
    }
    let (s, c) = turn.sin_cos();
    let at = |a: f32| {
        let (y, x) = a.sin_cos();
        let (x, y) = (x * rx, y * ry);
        (cx + x * c - y * s, cy + x * s + y * c)
    };
    let start = at(from);
    if p.current_point().is_some() && !p.is_empty() { p.line_to(start.0, start.1) } else { p.move_to(start.0, start.1) }
    let n = (sweep.abs() / (full / 4.0) - 1e-4).ceil().max(1.0) as i32;
    if sweep == 0.0 {
        return;
    }
    let step = sweep / n as f32;
    let k = 4.0 / 3.0 * (step / 4.0).tan();
    for i in 0..n {
        let (a, b) = (from + step * i as f32, from + step * (i + 1) as f32);
        let ((sa, ca), (sb, cb)) = (a.sin_cos(), b.sin_cos());
        let point = |x: f32, y: f32| {
            let (x, y) = (x * rx, y * ry);
            (cx + x * c - y * s, cy + x * s + y * c)
        };
        let (p1, p2, p3) = (point(ca - k * sa, sa + k * ca), point(cb + k * sb, sb - k * cb), point(cb, sb));
        p.curve_to(p1.0, p1.1, p2.0, p2.1, p3.0, p3.1);
    }
}

/// One step of a path; `m` is the space that its numbers are in.
fn step(p: &mut Path, m: &Matrix, what: &str, n: &[f32], back: bool) {
    // In the space of the numbers, joined to what is there.
    let start = m.invert().and_then(|i| p.current_point().map(|c| i.transform_point(c)));
    let mut q = Path::new();
    let g = |i: usize| n.get(i).copied().unwrap_or(0.0);
    let to = |x: f32, y: f32| m.transform_xy(x, y);
    match what {
        "moveTo" => {
            let a = to(g(0), g(1));
            p.move_to(a.0, a.1);
        }
        "lineTo" => {
            let a = to(g(0), g(1));
            if start.is_some() { p.line_to(a.0, a.1) } else { p.move_to(a.0, a.1) }
        }
        "quadraticCurveTo" => {
            let (a, b) = (to(g(0), g(1)), to(g(2), g(3)));
            if start.is_none() {
                p.move_to(a.0, a.1);
            }
            p.quad_to(a.0, a.1, b.0, b.1);
        }
        "bezierCurveTo" => {
            let (a, b, c) = (to(g(0), g(1)), to(g(2), g(3)), to(g(4), g(5)));
            if start.is_none() {
                p.move_to(a.0, a.1);
            }
            p.curve_to(a.0, a.1, b.0, b.1, c.0, c.1);
        }
        "closePath" => p.close(),
        "rect" => {
            q.rect(g(0), g(1), g(2), g(3));
            p.append(&q.transformed(m));
        }
        "roundRect" => {
            let (x, y, w, h) = (g(0), g(1), g(2), g(3));
            let r: [f32; 4] = match n.len() {
                ..=4 => [0.0; 4],
                5 => [g(4); 4],
                6 => [g(4), g(5), g(4), g(5)],
                7 => [g(4), g(5), g(6), g(5)],
                _ => [g(4), g(5), g(6), g(7)],
            };
            let k = [(r[0] + r[1], w.abs()), (r[1] + r[2], h.abs()), (r[2] + r[3], w.abs()), (r[3] + r[0], h.abs())].iter().map(|(s, l)| if s > l { l / s } else { 1.0 }).fold(1.0, f32::min);
            let r = r.map(|r| r * k);
            let c = 0.5523;
            q.move_to(x + r[0], y);
            q.line_to(x + w - r[1], y);
            q.curve_to(x + w - r[1] * (1.0 - c), y, x + w, y + r[1] * (1.0 - c), x + w, y + r[1]);
            q.line_to(x + w, y + h - r[2]);
            q.curve_to(x + w, y + h - r[2] * (1.0 - c), x + w - r[2] * (1.0 - c), y + h, x + w - r[2], y + h);
            q.line_to(x + r[3], y + h);
            q.curve_to(x + r[3] * (1.0 - c), y + h, x, y + h - r[3] * (1.0 - c), x, y + h - r[3]);
            q.line_to(x, y + r[0]);
            q.curve_to(x, y + r[0] * (1.0 - c), x + r[0] * (1.0 - c), y, x + r[0], y);
            q.close();
            p.append(&q.transformed(m));
        }
        "arc" | "ellipse" | "arcTo" => {
            if let Some(s) = start {
                q.move_to(s.x, s.y);
            }
            match what {
                "arc" => arc(&mut q, g(0), g(1), g(2).max(0.0), g(2).max(0.0), 0.0, g(3), g(4), back),
                "ellipse" => arc(&mut q, g(0), g(1), g(2), g(3), g(4), g(5), g(6), back),
                _ => {
                    let s = start.map_or((g(0), g(1)), |s| (s.x, s.y));
                    let (a, b, r) = ((g(0), g(1)), (g(2), g(3)), g(4));
                    let unit = |x: f32, y: f32| { let l = x.hypot(y).max(1e-9); (x / l, y / l) };
                    let (u, v) = (unit(s.0 - a.0, s.1 - a.1), unit(b.0 - a.0, b.1 - a.1));
                    let (cos, sin) = (u.0 * v.0 + u.1 * v.1, u.0 * v.1 - u.1 * v.0);
                    if start.is_none() {
                        q.move_to(a.0, a.1);
                    } else if sin.abs() < 1e-5 || r <= 0.0 {
                        q.line_to(a.0, a.1);
                    } else {
                        let d = r / ((1.0 - cos) / (1.0 + cos)).max(1e-12).sqrt();
                        let mid = unit(u.0 + v.0, u.1 + v.1);
                        let far = (d * d + r * r).sqrt();
                        let c = (a.0 + mid.0 * far, a.1 + mid.1 * far);
                        let (p1, p2) = ((a.0 + u.0 * d, a.1 + u.1 * d), (a.0 + v.0 * d, a.1 + v.1 * d));
                        let (a0, a1) = ((p1.1 - c.1).atan2(p1.0 - c.0), (p2.1 - c.1).atan2(p2.0 - c.0));
                        arc(&mut q, c.0, c.1, r, r, 0.0, a0, a1, sin > 0.0);
                    }
                }
            }
            // The piece without its start, which is there already.
            let mut t = q.transformed(m);
            if start.is_some() {
                t = without_start(&t);
                if p.is_empty() {
                    let s = m.transform_xy(start.unwrap().x, start.unwrap().y);
                    p.move_to(s.0, s.1);
                }
            }
            p.append(&t);
        }
        _ => {}
    }
}

/// The most pixels that a canvas is drawn with.
const LARGEST: f32 = 1e8;

fn without_start(p: &Path) -> Path {
    let mut out = p.clone();
    out.drop_start();
    out
}

fn table(stops: &[(f32, Color)], of: &dyn Fn(Color) -> [f32; 3]) -> Vec<[u8; 3]> {
    (0..256).map(|i| {
        let t = i as f32 / 255.0;
        let k = stops.iter().position(|s| s.0 > t);
        let c = match k {
            Some(0) => of(stops[0].1),
            None => stops.last().map_or([0.0; 3], |s| of(s.1)),
            Some(k) => {
                let (a, b) = (stops[k - 1], stops[k]);
                let f = (t - a.0) / (b.0 - a.0).max(1e-9);
                let (x, y) = (of(a.1), of(b.1));
                std::array::from_fn(|i| x[i] + (y[i] - x[i]) * f)
            }
        };
        c.map(|v| v.round().clamp(0.0, 255.0) as u8)
    }).collect()
}

/// Wedges around a point, from an angle on.
fn around(stops: &[(f32, Color)], [from, x, y, ..]: [f32; 6], far: f32, of: &dyn Fn(Color) -> [f32; 3]) -> ShadeKind {
    let all = table(stops, of);
    let color = |t: f32| {
        let c = all[(t * 255.0).round() as usize].map(|v| v as f32 / 255.0);
        [c[0], c[1], c[2], 0.0]
    };
    let mut cuts: Vec<f32> = (0..=128).map(|i| i as f32 / 128.0).chain(stops.iter().map(|s| s.0)).collect();
    cuts.sort_by(f32::total_cmp);
    let at = |t: f32, c: [f32; 4]| {
        let (s, k) = (from + t * std::f32::consts::TAU).sin_cos();
        Vertex { x: x + k * far, y: y + s * far, c }
    };
    let tris = cuts.windows(2).filter(|w| w[1] - w[0] > 1e-5).map(|w| {
        // The colours just within, for those that jump.
        let e = (w[1] - w[0]) * 0.01;
        [Vertex { x, y, c: color((w[0] + w[1]) / 2.0) }, at(w[0], color(w[0] + e)), at(w[1], color(w[1] - e))]
    });
    ShadeKind::Mesh { tris: tris.collect() }
}

impl Canvas {
    fn tint(&self, i: &Ink) -> Tint {
        match i {
            Ink::Color(c) => Tint::Color(*c),
            Ink::Gradient(g) => {
                let mut stops = g.stops.borrow().clone();
                stops.sort_by(|a, b| a.0.total_cmp(&b.0));
                if stops.is_empty() {
                    return Tint::Color([0; 4]);
                }
                let k = g.kind;
                let turn = |of: &dyn Fn(Color) -> [f32; 3]| around(&stops, k, 4.0 * (self.w + self.h), of);
                let kind = || match g.form {
                    0 => ShadeKind::Axial { coords: [k[0], k[1], k[2], k[3]], extend: (true, true) },
                    _ => ShadeKind::Radial { coords: k, extend: (true, true) },
                };
                let shade = |of: &dyn Fn(Color) -> [f32; 3]| Arc::new(if g.form == 2 { Shading::from_lut(turn(of), Vec::new()) } else { Shading::from_lut(kind(), table(&stops, of)) });
                let clear = stops.iter().any(|s| s.1[3] < 255);
                Tint::Shade { shade: shade(&|c| [c[0] as f32, c[1] as f32, c[2] as f32]), mask: clear.then(|| shade(&|c| [c[3] as f32; 3])), m: self.s.m }
            }
            Ink::Pattern(t) => Tint::Tile { pic: t.pic.clone(), w: t.w, h: t.h, across: t.across, down: t.down, m: self.s.m },
        }
    }

    fn blend(&self) -> BlendMode {
        match &self.s.mode[..] {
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
        }
    }

    /// Takes away what is drawn within a path.
    fn erase(&mut self, path: &Path, all: bool) {
        if all && self.s.clips.is_empty() && self.stack.iter().all(|s| s.clips.is_empty()) {
            self.ops.clear();
            return;
        }
        if self.ops.iter().all(|o| matches!(o, Op::Clip(..) | Op::Pop)) {
            return;
        }
        let mut around = Path::new();
        around.rect(-1.0, -1.0, self.w + 2.0, self.h + 2.0);
        around.append(path);
        let mut ops = vec![Op::Clip(around, true)];
        ops.append(&mut self.ops);
        ops.extend(self.s.clips.iter().map(|_| Op::Pop));
        ops.push(Op::Pop);
        ops.extend(self.s.clips.iter().map(|c| Op::Clip(c.0.clone(), c.1)));
        self.ops = ops;
    }

    fn add(&mut self, op: Op) {
        match &self.s.mode[..] {
            "destination-out" => {
                if let Op::Fill { path, .. } = &op {
                    let p = path.clone();
                    self.erase(&p, false);
                }
                return;
            }
            "destination-over" => {
                self.ops.insert(0, op);
                return;
            }
            "copy" => self.ops.clear(),
            _ => {}
        }
        let (c, blur, x, y) = self.s.shadow;
        if c[3] > 0 && (blur > 0.0 || x != 0.0 || y != 0.0) {
            // A soft shadow is several faint ones around its place.
            let spread: Vec<(f32, f32, f32)> = if blur < 1.0 { vec![(0.0, 0.0, 1.0)] } else {
                let r = blur / 2.0;
                (0..12).map(|i| { let a = i as f32 * 0.5236; let d = if i % 2 == 0 { r } else { r * 0.5 }; (a.cos() * d, a.sin() * d, 1.0 / 9.0) }).collect()
            };
            for (dx, dy, k) in spread {
                let m = Matrix::translate(x + dx, y + dy);
                let tint = Tint::Color([c[0], c[1], c[2], (c[3] as f32 * k) as u8]);
                let mut o = op.clone();
                match &mut o {
                    Op::Fill { path, tint: t, .. } => {
                        path.transform(&m);
                        *t = tint;
                    }
                    Op::Stroke { m: own, tint: t, .. } | Op::Text { m: own, tint: t, .. } => {
                        *own = own.concat(&m);
                        *t = tint;
                    }
                    _ => continue,
                }
                self.ops.push(o);
            }
        }
        self.ops.push(op);
    }

    fn fill(&mut self, path: Path, odd: bool) {
        let op = Op::Fill { path, odd, tint: self.tint(&self.s.fill), alpha: self.s.alpha, blend: self.blend() };
        self.add(op);
    }

    /// Draws the line of a path that is in the canvas's own space.
    fn stroke(&mut self, path: &Path) {
        let Some(back) = self.s.m.invert() else { return };
        let op = Op::Stroke { path: path.transformed(&back), m: self.s.m, line: self.s.line.clone(), tint: self.tint(&self.s.stroke), alpha: self.s.alpha, blend: self.blend() };
        self.add(op);
    }

    fn pixels(&self, r: [i32; 4]) -> Vec<u8> {
        let (w, h) = (r[2].max(0) as usize, r[3].max(0) as usize);
        let mut out = vec![0; w * h * 4];
        if self.w * self.h > LARGEST {
            return out;
        }
        let mut ops = self.ops.clone();
        ops.extend(self.s.clips.iter().map(|_| Op::Pop));
        let d = AnyDocument::Other(Box::new(Drawn { w: self.w, h: self.h, ops }));
        let Ok(p) = d.render(0, &RenderOptions { zoom: 1.0, alpha: true, ..Default::default() }) else { return out };
        for y in 0..h as i32 {
            for x in 0..w as i32 {
                let (sx, sy) = (x + r[0], y + r[1]);
                if sx < 0 || sy < 0 || sx >= p.w || sy >= p.h {
                    continue;
                }
                let i = (sy as usize * p.w as usize + sx as usize) * p.n;
                let o = (y as usize * w + x as usize) * 4;
                let px = &p.data[i..i + p.n];
                let a = if p.n == 4 { px[3] } else { 255 };
                for k in 0..3 {
                    // Without the share of the alpha.
                    out[o + k] = if a == 0 { 0 } else { ((px[k] as u32 * 255 + a as u32 / 2) / a as u32).min(255) as u8 };
                }
                out[o + 3] = a;
            }
        }
        out
    }
}

// ---------------------------------------------------------------------------
// For scripts

fn of(it: &mut Interp, v: &Value) -> R<Shared> {
    let c = v.as_obj().and_then(|o| if let Kind::Own(a) = &o.borrow().kind { a.downcast_ref::<Shared>().cloned() } else { None });
    c.ok_or_else(|| it.type_error("Illegal invocation"))
}

fn own<T: 'static>(v: &Value) -> Option<Rc<T>> {
    match &v.as_obj()?.borrow().kind {
        Kind::Own(a) => a.clone().downcast::<T>().ok(),
        _ => None,
    }
}

/// The path of a `Path2D`.
struct Track(RefCell<Path>);

fn numbers(it: &mut Interp, a: &[Value]) -> R<Option<Vec<f32>>> {
    let mut v = Vec::with_capacity(a.len());
    for x in a {
        let n = it.to_number(x)? as f32;
        if !n.is_finite() {
            return Ok(None);
        }
        v.push(n);
    }
    Ok(Some(v))
}

fn read_color(s: &str) -> Option<Color> {
    let t = css::tokens(s.trim());
    if t.len() != 1 { None } else { color::parse(&t[0], [0, 0, 0, 255]) }
}

const STEPS: &[&str] = &["moveTo", "lineTo", "quadraticCurveTo", "bezierCurveTo", "closePath", "rect", "roundRect", "arc", "ellipse", "arcTo"];

/// The numbers of a step, and whether an arc goes back.
fn step_of(it: &mut Interp, name: &str, a: &[Value]) -> R<Option<(Vec<f32>, bool)>> {
    let plain = match name {
        "arc" => 5,
        "ellipse" => 7,
        "roundRect" => 4,
        _ => a.len(),
    };
    let back = matches!(name, "arc" | "ellipse") && arg(a, plain).truthy();
    let Some(mut n) = numbers(it, &a[..plain.min(a.len())])? else { return Ok(None) };
    if name == "roundRect" {
        let r = arg(a, 4);
        let l = if r.is_undef() { Vec::new() } else if matches!(r.as_obj().map(|o| matches!(o.borrow().kind, Kind::Array(_))), Some(true)) { it.items(&r)? } else { vec![r] };
        for v in l {
            let v = if v.as_obj().is_some() { it.get(&v, "x".into())? } else { v };
            n.push(it.to_number(&v)? as f32);
        }
    }
    Ok(Some((n, back)))
}

pub fn install(it: &mut Interp, page: &Rc<Page>, to: &ObjRc) {
    // Fills the prototype of contexts and of paths.
    let p = page.clone();
    it.method(to, "canvas", 0, move |it, _, a| {
        if let Some(o) = arg(a, 0).as_obj() {
            context(it, &p, o);
        }
        if let Some(o) = arg(a, 1).as_obj() {
            for n in STEPS {
                it.method(o, n, 0, move |it, this, a| {
                    let (Some(t), Some((v, back))) = (own::<Track>(this), step_of(it, n, a)?) else { return Ok(Value::Undef) };
                    step(&mut t.0.borrow_mut(), &Matrix::IDENTITY, n, &v, back);
                    Ok(Value::Undef)
                });
            }
        }
        Ok(Value::Undef)
    });
    // The context of an element; again with a new size.
    let p = page.clone();
    it.method(to, "context", 0, move |it, _, a| {
        let Some(i) = id_of(&arg(a, 0)) else { return Ok(Value::Null) };
        let (w, h) = (it.to_number(&arg(a, 2))? as f32, it.to_number(&arg(a, 3))? as f32);
        let old = p.drawings.borrow().get(&i).cloned();
        if let Some(c) = old {
            let mut c = c.borrow_mut();
            (c.w, c.h, c.s, c.path) = (w, h, State::new(), Path::new());
            c.ops.clear();
            c.stack.clear();
            return Ok(Value::Null);
        }
        let c: Shared = Rc::new(RefCell::new(Canvas { w, h, ops: Vec::new(), s: State::new(), stack: Vec::new(), path: Path::new(), element: arg(a, 0) }));
        p.drawings.borrow_mut().insert(i, c.clone());
        Ok(make(Kind::Own(Rc::new(c)), "CanvasRenderingContext2D", arg(a, 1).as_obj().cloned()).into())
    });
    it.method(to, "track", 0, |it, _, a| {
        let from = arg(a, 1);
        let p = match own::<Track>(&from) {
            Some(t) => t.0.borrow().clone(),
            None if from.is_undef() => Path::new(),
            None => crate::formats::svg::parse_path(&it.to_text(&from)?),
        };
        Ok(make(Kind::Own(Rc::new(Track(RefCell::new(p)))), "Path2D", arg(a, 0).as_obj().cloned()).into())
    });
    it.method(to, "trackAdd", 0, |it, _, a| {
        if let (Some(t), Some(o)) = (own::<Track>(&arg(a, 0)), own::<Track>(&arg(a, 1))) {
            let m = if arg(a, 2).is_nullish() { Matrix::IDENTITY } else { matrix_of(it, &arg(a, 2))? };
            let q = o.0.borrow().transformed(&m);
            t.0.borrow_mut().append(&q);
        }
        Ok(Value::Undef)
    });
    // The image of a canvas as a file.
    let p = page.clone();
    it.method(to, "file", 0, move |_, _, a| {
        let Some(c) = id_of(&arg(a, 0)).and_then(|i| p.drawings.borrow().get(&i).cloned()) else { return Ok(Value::Null) };
        let (kind, quality) = (arg(a, 1).to_str(), arg(a, 2).to_num());
        let c = c.borrow();
        if c.w * c.h > LARGEST {
            return Ok(Value::Null);
        }
        let mut ops = c.ops.clone();
        ops.extend(c.s.clips.iter().map(|_| Op::Pop));
        let d = AnyDocument::Other(Box::new(Drawn { w: c.w, h: c.h, ops }));
        use crate::output::raster::{encode, Colors, Format};
        let (format, alpha, name) = if kind == "image/jpeg" {
            let q = if (0.0..=1.0).contains(&quality) { quality * 100.0 } else { 92.0 };
            (Format::Jpeg(crate::codec::jpeg::encode::EncodeOptions { quality: (q as u8).max(1), ..Default::default() }), false, "image/jpeg")
        } else {
            (Format::Png, true, "image/png")
        };
        let Ok(x) = d.render(0, &RenderOptions { zoom: 1.0, alpha, ..Default::default() }) else { return Ok(Value::Null) };
        let b = encode(&x, format, Colors::Rgb, 6).unwrap_or_default();
        Ok(format!("data:{name};base64,{}", crate::util::base64_encode(&b)).into())
    });
}

fn matrix_of(it: &mut Interp, v: &Value) -> R<Matrix> {
    let mut n = [1.0, 0.0, 0.0, 1.0, 0.0, 0.0];
    for (i, k) in ["a", "b", "c", "d", "e", "f"].iter().enumerate() {
        let x = it.get(v, Key::from(*k))?;
        if !x.is_undef() {
            n[i] = it.to_number(&x)? as f32;
        }
    }
    Ok(Matrix::from_array(n))
}

/// A picture that a script names: an image, another canvas.
fn source(it: &mut Interp, p: &Rc<Page>, v: &Value) -> R<Option<(Picture, f32, f32)>> {
    let i = match id_of(v) {
        Some(i) => i,
        None => match it.get(v, "_canvas".into()).ok().and_then(|c| id_of(&c)) {
            Some(i) => i,
            None => return Ok(None),
        },
    };
    if let Some(c) = p.drawings.borrow().get(&i) {
        let (w, h) = (c.borrow().w, c.borrow().h);
        return Ok(Some((Picture::Drawing(finish(c)), w, h)));
    }
    let src = p.t.borrow().attr(i, "src").cloned();
    let Some(src) = src else { return Ok(None) };
    if let Some(x) = p.pictures.borrow().get(&*src) {
        return Ok(x.clone());
    }
    let h = p.hook(it, "whole", &[src.clone().into()])?.to_str();
    let d = crate::formats::web::data_uri(&h).or_else(|| p.loader()(&h));
    let x = d.and_then(|d| {
        let (w, h) = super::look::picture_size(&d)?;
        let head = &d[..d.len().min(1024)];
        let pic = if head.windows(4).any(|w| w == b"<svg") {
            let e = crate::formats::xml::parse(&crate::formats::xml::decode_text(&d))?;
            Picture::Drawing(crate::formats::svg::SvgDocument::of(if e.tag() == "svg" { e } else { e.find("svg")?.clone() }, &crate::formats::svg::Css::new(String::new()), [0, 0, 0], &|_| None).ok()?.into())
        } else {
            Picture::Raster(Arc::new(crate::formats::image_doc::decode_image_file(&d)?))
        };
        Some((pic, w, h))
    });
    p.pictures.borrow_mut().insert(src.to_string(), x.clone());
    Ok(x)
}

/// Gives the prototype of contexts what they can do.
fn context(it: &mut Interp, page: &Rc<Page>, to: &ObjRc) {
    macro_rules! m {
        ($name:literal, |$it:ident, $c:ident, $a:ident| $body:expr) => {
            it.method(to, $name, 0, move |$it, this, $a| {
                let $c = of($it, this)?;
                $body;
                #[allow(unreachable_code)]
                Ok(Value::Undef)
            })
        };
    }
    for n in STEPS {
        it.method(to, n, 0, move |it, this, a| {
            let c = of(it, this)?;
            if let Some((v, back)) = step_of(it, n, a)? {
                let c = &mut *c.borrow_mut();
                step(&mut c.path, &c.s.m, n, &v, back);
            }
            Ok(Value::Undef)
        });
    }
    m!("save", |_it, c, _a| {
        let c = &mut *c.borrow_mut();
        c.stack.push(c.s.clone());
    });
    m!("restore", |_it, c, _a| {
        let c = &mut *c.borrow_mut();
        if let Some(s) = c.stack.pop() {
            for _ in s.clips.len()..c.s.clips.len() {
                c.ops.push(Op::Pop);
            }
            c.s = s;
        }
    });
    m!("reset", |_it, c, _a| {
        let mut c = c.borrow_mut();
        (c.s, c.path) = (State::new(), Path::new());
        c.ops.clear();
        c.stack.clear();
    });
    m!("beginPath", |_it, c, _a| c.borrow_mut().path = Path::new());
    // --- The space
    m!("translate", |it, c, a| if let Some(n) = numbers(it, a)? {
        let s = &mut c.borrow_mut().s;
        s.m = Matrix::translate(n.first().copied().unwrap_or(0.0), n.get(1).copied().unwrap_or(0.0)).concat(&s.m);
    });
    m!("scale", |it, c, a| if let Some(n) = numbers(it, a)? {
        let s = &mut c.borrow_mut().s;
        s.m = Matrix::scale(n.first().copied().unwrap_or(1.0), n.get(1).copied().unwrap_or(1.0)).concat(&s.m);
    });
    m!("rotate", |it, c, a| if let Some(n) = numbers(it, a)? {
        let s = &mut c.borrow_mut().s;
        let (y, x) = n.first().copied().unwrap_or(0.0).sin_cos();
        s.m = Matrix::new(x, y, -y, x, 0.0, 0.0).concat(&s.m);
    });
    m!("transform", |it, c, a| if let Some(n) = numbers(it, a)?.filter(|n| n.len() >= 6) {
        let s = &mut c.borrow_mut().s;
        s.m = Matrix::from_array([n[0], n[1], n[2], n[3], n[4], n[5]]).concat(&s.m);
    });
    m!("setTransform", |it, c, a| {
        let m = match a {
            [] => Matrix::IDENTITY,
            [v, ..] if v.as_obj().is_some() => matrix_of(it, v)?,
            a => match numbers(it, a)?.filter(|n| n.len() >= 6) {
                Some(n) => Matrix::from_array([n[0], n[1], n[2], n[3], n[4], n[5]]),
                None => return Ok(Value::Undef),
            },
        };
        c.borrow_mut().s.m = m;
    });
    m!("resetTransform", |_it, c, _a| c.borrow_mut().s.m = Matrix::IDENTITY);
    m!("_matrix", |it, c, _a| {
        let m = c.borrow().s.m;
        return Ok(it.array([m.a, m.b, m.c, m.d, m.e, m.f].iter().map(|v| (*v as f64).into()).collect()));
    });
    // --- Areas and lines
    fn shape(c: &Shared, a: &[Value]) -> (Path, bool) {
        let (path, rule) = match own::<Track>(&arg(a, 0)) {
            Some(t) => (t.0.borrow().transformed(&c.borrow().s.m), arg(a, 1)),
            None => (c.borrow().path.clone(), arg(a, 0)),
        };
        (path, rule.to_str() == "evenodd")
    }
    m!("fill", |_it, c, a| {
        let (p, odd) = shape(&c, a);
        c.borrow_mut().fill(p, odd);
    });
    m!("stroke", |_it, c, a| {
        let (p, _) = shape(&c, a);
        c.borrow_mut().stroke(&p);
    });
    m!("clip", |_it, c, a| {
        let (p, odd) = shape(&c, a);
        let c = &mut *c.borrow_mut();
        c.ops.push(Op::Clip(p.clone(), odd));
        c.s.clips.push((p, odd));
    });
    fn square(it: &mut Interp, c: &Shared, a: &[Value]) -> R<Option<Path>> {
        let Some(n) = numbers(it, a)?.filter(|n| n.len() >= 4) else { return Ok(None) };
        let mut p = Path::new();
        p.rect(n[0], n[1], n[2], n[3]);
        Ok(Some(p.transformed(&c.borrow().s.m)))
    }
    m!("fillRect", |it, c, a| if let Some(p) = square(it, &c, a)? {
        c.borrow_mut().fill(p, false);
    });
    m!("strokeRect", |it, c, a| if let Some(p) = square(it, &c, a)? {
        c.borrow_mut().stroke(&p);
    });
    m!("clearRect", |it, c, a| if let Some(p) = square(it, &c, a)? {
        let mut c = c.borrow_mut();
        let b = p.bounds();
        let all = b.x0 <= 0.01 && b.y0 <= 0.01 && b.x1 >= c.w - 0.01 && b.y1 >= c.h - 0.01 && p.as_rect().is_some();
        c.erase(&p, all);
    });
    m!("isPointInPath", |it, c, a| {
        let (p, rest) = match own::<Track>(&arg(a, 0)) {
            Some(t) => (t.0.borrow().transformed(&c.borrow().s.m), &a[1..]),
            None => (c.borrow().path.clone(), a),
        };
        let (x, y) = (it.to_number(&arg(rest, 0))? as f32, it.to_number(&arg(rest, 1))? as f32);
        return Ok(inside(&p, x, y).into());
    });
    m!("setLineDash", |it, c, a| {
        let l = it.items(&arg(a, 0))?;
        if let Some(mut n) = numbers(it, &l)? {
            if n.len() % 2 == 1 {
                n.extend(n.clone());
            }
            if n.iter().all(|v| *v == 0.0) {
                n.clear();
            }
            c.borrow_mut().s.line.dash = n;
        }
    });
    m!("getLineDash", |it, c, _a| {
        let l = c.borrow().s.line.dash.iter().map(|v| (*v as f64).into()).collect();
        return Ok(it.array(l));
    });
    // --- Gradients and patterns
    for (name, form) in [("createLinearGradient", 0), ("createRadialGradient", 1), ("createConicGradient", 2)] {
        it.method(to, name, 0, move |it, _, a| {
            let Some(n) = numbers(it, a)? else { return Err(it.type_error(&format!("Failed to execute '{name}': The provided double value is non-finite."))) };
            let g = |i: usize| n.get(i).copied().unwrap_or(0.0);
            let g = Rc::new(Gradient { kind: [g(0), g(1), g(2), g(3), g(4), g(5)], form, stops: RefCell::default() });
            let o = make(Kind::Own(g), "CanvasGradient", it.object().borrow().proto.clone());
            it.method(&o, "addColorStop", 2, |it, this, a| {
                let (at, name) = (it.to_number(&arg(a, 0))? as f32, it.to_text(&arg(a, 1))?);
                let Some(c) = read_color(&name) else { return Err(it.error("SyntaxError", &format!("The value provided ('{name}') could not be parsed as a color."))) };
                if let Some(g) = own::<Gradient>(this) {
                    g.stops.borrow_mut().push((at.clamp(0.0, 1.0), c));
                }
                Ok(Value::Undef)
            });
            Ok(o.into())
        });
    }
    let p = page.clone();
    it.method(to, "createPattern", 2, move |it, _, a| {
        let Some((pic, w, h)) = source(it, &p, &arg(a, 0))? else { return Ok(Value::Null) };
        let how = if arg(a, 1).is_nullish() { "repeat".into() } else { arg(a, 1).to_str() };
        let t = Tile { pic, w, h, across: matches!(&how[..], "" | "repeat" | "repeat-x"), down: matches!(&how[..], "" | "repeat" | "repeat-y") };
        Ok(make(Kind::Own(Rc::new(t)), "CanvasPattern", it.object().borrow().proto.clone()).into())
    });
    // --- Text
    let line_of = |p: &Rc<Page>, c: &Shared, text: &str| -> Option<Rc<Line>> {
        let known = p.fonts.borrow().clone();
        let faces = known.unwrap_or_else(|| {
            let f = Rc::new(Faces::new(p));
            *p.fonts.borrow_mut() = Some(f.clone());
            f
        });
        let name = c.borrow().s.font.clone();
        let font = faces.font(&name)?;
        Some(faces.line(text, &name, &font))
    };
    for (name, stroke) in [("fillText", false), ("strokeText", true)] {
        let p = page.clone();
        it.method(to, name, 3, move |it, this, a| {
            let c = of(it, this)?;
            let text = it.to_text(&arg(a, 0))?;
            let (x, y) = (it.to_number(&arg(a, 1))? as f32, it.to_number(&arg(a, 2))? as f32);
            if !x.is_finite() || !y.is_finite() || text.is_empty() {
                return Ok(Value::Undef);
            }
            let Some(l) = line_of(&p, &c, &text) else { return Ok(Value::Undef) };
            let c = &mut *c.borrow_mut();
            let most = arg(a, 3).to_num() as f32;
            let k = if most.is_finite() && most > 0.0 && l.width > most { most / l.width } else { 1.0 };
            let rtl = c.s.direction == "rtl";
            let dx = match &c.s.align[..] {
                "center" => 0.5,
                "right" => 1.0,
                "end" => if rtl { 0.0 } else { 1.0 },
                "start" => if rtl { 1.0 } else { 0.0 },
                _ => 0.0,
            } * l.width * k;
            let dy = match &c.s.baseline[..] {
                "top" => l.em.0,
                "hanging" => l.font.0 * 0.8,
                "middle" => (l.em.0 - l.em.1) / 2.0,
                "bottom" | "ideographic" => -l.em.1,
                _ => 0.0,
            };
            let m = Matrix::new(k, 0.0, 0.0, 1.0, x - dx, y + dy).concat(&c.s.m);
            let tint = c.tint(if stroke { &c.s.stroke } else { &c.s.fill });
            for (r, at) in &l.runs {
                let run = Painter::run(r, *at, 0.0);
                let op = Op::Text { run, bold: r.face.fake_bold, m, line: stroke.then(|| c.s.line.clone()), tint: tint.clone(), alpha: c.s.alpha, blend: c.blend() };
                c.add(op);
            }
            Ok(Value::Undef)
        });
    }
    let p = page.clone();
    it.method(to, "_measure", 1, move |it, this, a| {
        let c = of(it, this)?;
        let text = it.to_text(&arg(a, 0))?;
        let Some(l) = line_of(&p, &c, &text) else { return Ok(Value::Null) };
        let up = text.chars().any(|c| !matches!(c, 'a' | 'c' | 'e' | 'g' | 'm'..='s' | 'u'..='z' | ' ' | '.' | ',' | '-' | '_'));
        let down = text.chars().any(|c| matches!(c, 'g' | 'j' | 'p' | 'q' | 'y' | 'Q' | ',' | ';' | '(' | ')'));
        let v = [l.width, l.size * if up { 0.725 } else { 0.53 }, l.size * if down { 0.21 } else { 0.01 }, l.font.0, l.font.1, l.em.0, l.em.1];
        Ok(it.array(v.iter().map(|v| (*v as f64).into()).collect()))
    });
    // --- Pictures and pixels
    let p = page.clone();
    it.method(to, "drawImage", 3, move |it, this, a| {
        let c = of(it, this)?;
        let Some((pic, w, h)) = source(it, &p, &arg(a, 0))? else { return Ok(Value::Undef) };
        let Some(n) = numbers(it, &a[1..])? else { return Ok(Value::Undef) };
        let (from, to) = match n[..] {
            [x, y] => ([0.0, 0.0, w, h], [x, y, w, h]),
            [x, y, dw, dh] => ([0.0, 0.0, w, h], [x, y, dw, dh]),
            [a, b, c, d, x, y, dw, dh] => ([a, b, c, d], [x, y, dw, dh]),
            _ => return Ok(Value::Undef),
        };
        if from[2] == 0.0 || from[3] == 0.0 {
            return Ok(Value::Undef);
        }
        let c = &mut *c.borrow_mut();
        let (kx, ky) = (to[2] / from[2], to[3] / from[3]);
        let m = Matrix::new(w * kx, 0.0, 0.0, h * ky, to[0] - from[0] * kx, to[1] - from[1] * ky).concat(&c.s.m);
        let part = from != [0.0, 0.0, w, h];
        if part {
            let mut q = Path::new();
            q.rect(to[0], to[1], to[2], to[3]);
            c.ops.push(Op::Clip(q.transformed(&c.s.m), false));
        }
        let op = Op::Picture { pic, m, alpha: c.s.alpha, blend: c.blend() };
        c.add(op);
        if part {
            c.ops.push(Op::Pop);
        }
        Ok(Value::Undef)
    });
    m!("_pixels", |it, c, a| {
        let n: Vec<i32> = numbers(it, a)?.unwrap_or_default().iter().map(|v| *v as i32).collect();
        if n.len() < 4 || n[2] as i64 * n[3] as i64 > 1 << 26 {
            return Ok(Value::Null);
        }
        let d = c.borrow().pixels([n[0], n[1], n[2], n[3]]);
        let len = d.len();
        return Ok(it.typed_on(Rc::new(RefCell::new(d)), 0, len, crate::ecma::Elem::Clamped));
    });
    m!("_put", |it, c, a| {
        let Some(d) = Interp::bytes_of(&arg(a, 0)) else { return Ok(Value::Undef) };
        let n = numbers(it, &a[1..])?.unwrap_or_default();
        if let [w, h, x, y] = n[..] {
            if !(w >= 1.0 && h >= 1.0 && w as usize * h as usize * 4 <= d.len()) {
                return Ok(Value::Undef);
            }
            let image: Image = crate::formats::image_from_pixels(w as u32, h as u32, 4, d);
            let mut c = c.borrow_mut();
            let mut q = Path::new();
            q.rect(x, y, w, h);
            let all = x <= 0.0 && y <= 0.0 && x + w >= c.w && y + h >= c.h;
            c.erase(&q, all);
            c.ops.push(Op::Picture { pic: Picture::Raster(Arc::new(image)), m: Matrix::new(w, 0.0, 0.0, h, x, y), alpha: 1.0, blend: BlendMode::Normal });
        }
    });
    // --- What can be set
    fn prop(it: &Interp, to: &ObjRc, name: &str, get: fn(&Canvas) -> Value, set: fn(&mut Interp, &Shared, &Value) -> R<()>) {
        let g = it.native(name, 0, move |it, this, _| Ok(get(&of(it, this)?.borrow())));
        let s = it.native(name, 1, move |it, this, a| {
            let c = of(it, this)?;
            set(it, &c, &arg(a, 0))?;
            Ok(Value::Undef)
        });
        to.borrow_mut().props.put(Key::from(name), LIST | CHANGE, Value::Pair(Rc::new((g.into(), s.into()))));
    }
    fn ink(it: &mut Interp, c: &Shared, v: &Value, k: usize) -> R<()> {
        let i = if let Some(g) = own::<Gradient>(v) {
            Ink::Gradient(g)
        } else if let Some(t) = own::<Tile>(v) {
            Ink::Pattern(t)
        } else {
            let s = it.to_text(v)?;
            match read_color(&s) {
                Some(c) => Ink::Color(c),
                None => return Ok(()),
            }
        };
        let mut c = c.borrow_mut();
        // Colours are read back as browsers write them.
        c.s.named[k] = match &i {
            Ink::Color(c) if c[3] == 255 => format!("#{:02x}{:02x}{:02x}", c[0], c[1], c[2]).into(),
            Ink::Color(c) => format!("rgba({}, {}, {}, {})", c[0], c[1], c[2], (c[3] as f64 / 255.0 * 1000.0).round() / 1000.0).into(),
            _ => v.clone(),
        };
        if k == 0 { c.s.fill = i } else { c.s.stroke = i }
        Ok(())
    }
    prop(it, to, "fillStyle", |c| c.s.named[0].clone(), |it, c, v| ink(it, c, v, 0));
    prop(it, to, "strokeStyle", |c| c.s.named[1].clone(), |it, c, v| ink(it, c, v, 1));
    macro_rules! number {
        ($name:literal, |$c:ident| $place:expr, $ok:expr) => {
            prop(it, to, $name, |$c| ($place as f64).into(), |it, c, v| {
                let n = it.to_number(v)? as f32;
                let ok: fn(f32) -> bool = $ok;
                if ok(n) {
                    let $c = &mut *c.borrow_mut();
                    $place = n;
                }
                Ok(())
            })
        };
    }
    number!("globalAlpha", |c| c.s.alpha, |n| (0.0..=1.0).contains(&n));
    number!("lineWidth", |c| c.s.line.width, |n| n > 0.0 && n.is_finite());
    number!("miterLimit", |c| c.s.line.miter_limit, |n| n > 0.0 && n.is_finite());
    number!("lineDashOffset", |c| c.s.line.dash_phase, |n| n.is_finite());
    number!("shadowBlur", |c| c.s.shadow.1, |n| n >= 0.0 && n.is_finite());
    number!("shadowOffsetX", |c| c.s.shadow.2, |n| n.is_finite());
    number!("shadowOffsetY", |c| c.s.shadow.3, |n| n.is_finite());
    macro_rules! word {
        ($name:literal, |$c:ident| $place:expr, $l:expr) => {
            prop(it, to, $name, |$c| $place.as_str().into(), |it, c, v| {
                let s = it.to_text(v)?;
                let l: &[&str] = $l;
                if l.contains(&&*s) {
                    let $c = &mut *c.borrow_mut();
                    $place = s.to_string();
                }
                Ok(())
            })
        };
    }
    word!("textAlign", |c| c.s.align, &["start", "end", "left", "right", "center"]);
    word!("textBaseline", |c| c.s.baseline, &["top", "hanging", "middle", "alphabetic", "ideographic", "bottom"]);
    word!("direction", |c| c.s.direction, &["ltr", "rtl", "inherit"]);
    word!("globalCompositeOperation", |c| c.s.mode, &["source-over", "source-in", "source-out", "source-atop", "destination-over", "destination-in", "destination-out", "destination-atop", "lighter", "copy", "xor", "multiply", "screen", "overlay", "darken", "lighten", "color-dodge", "color-burn", "hard-light", "soft-light", "difference", "exclusion", "hue", "saturation", "color", "luminosity"]);
    prop(it, to, "lineCap", |c| match c.s.line.cap { LineCap::Round => "round", LineCap::Square => "square", _ => "butt" }.into(), |it, c, v| {
        let s = it.to_text(v)?;
        c.borrow_mut().s.line.cap = match &*s { "round" => LineCap::Round, "square" => LineCap::Square, "butt" => LineCap::Butt, _ => return Ok(()) };
        Ok(())
    });
    prop(it, to, "lineJoin", |c| match c.s.line.join { LineJoin::Round => "round", LineJoin::Bevel => "bevel", _ => "miter" }.into(), |it, c, v| {
        let s = it.to_text(v)?;
        c.borrow_mut().s.line.join = match &*s { "round" => LineJoin::Round, "bevel" => LineJoin::Bevel, "miter" => LineJoin::Miter, _ => return Ok(()) };
        Ok(())
    });
    prop(it, to, "shadowColor", |c| c.s.shadow_name.as_str().into(), |it, c, v| {
        let s = it.to_text(v)?;
        if let Some(x) = read_color(&s) {
            let mut c = c.borrow_mut();
            (c.s.shadow.0, c.s.shadow_name) = (x, s.to_string());
        }
        Ok(())
    });
    prop(it, to, "imageSmoothingEnabled", |c| c.s.smooth.into(), |_, c, v| {
        c.borrow_mut().s.smooth = v.truthy();
        Ok(())
    });
    prop(it, to, "canvas", |c| c.element.clone(), |_, _, _| Ok(()));
    prop(it, to, "font", |c| c.s.font.as_str().into(), |it, c, v| {
        let s = it.to_text(v)?;
        // What is no font leaves the old one.
        if s.split_whitespace().any(|w| w.starts_with(|c: char| c.is_ascii_digit() || c == '.')) && s.trim().contains(' ') && !s.contains("undefined") && !s.contains("NaN") {
            c.borrow_mut().s.font = s.trim().to_string();
        }
        Ok(())
    });
    prop(it, to, "letterSpacing", |c| format!("{}px", c.s.letter).into(), |it, c, v| {
        let s = it.to_text(v)?;
        c.borrow_mut().s.letter = s.trim_end_matches("px").parse().unwrap_or(0.0);
        Ok(())
    });
}

/// Whether a point is within a path.
fn inside(p: &Path, x: f32, y: f32) -> bool {
    let mut wind = 0;
    p.flatten(&Matrix::IDENTITY, 0.25, &mut |pts, _| {
        for i in 0..pts.len() {
            let (a, b) = (pts[i].p, pts[(i + 1) % pts.len()].p);
            if (a.y <= y) != (b.y <= y) {
                let at = a.x + (y - a.y) / (b.y - a.y) * (b.x - a.x);
                if at > x {
                    wind += if b.y > a.y { 1 } else { -1 };
                }
            }
        }
    });
    wind != 0
}
