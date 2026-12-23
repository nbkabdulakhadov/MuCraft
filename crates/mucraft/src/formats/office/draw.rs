//! Laid-out pages as lists of things to draw, in points with y down.

use super::package::Package;
use super::text::{Frag, Line, Spot, Underline};
use crate::formats::{Comment, Field, Flow, Heading, Info, Link, Motion, PagedDocument, Target};
use crate::geom::{Matrix, Rect};
use crate::raster::path::Path;
use crate::raster::pixmap::BlendMode;
use crate::raster::stroke::{LineCap, LineJoin, StrokeState};
use crate::render::cache::DocCaches;
use crate::render::device::{Device, GlyphPos, PaintState, TextRun};
use crate::render::image::Image;
use crate::render::shading::{ShadeKind, Shading};
use std::collections::{BTreeSet, HashMap};
use std::sync::{Arc, Mutex};

#[derive(Clone, Debug)]
pub struct Gradient {
    /// Position (0 to 1), colour and opacity.
    pub stops: Vec<(f32, [u8; 3], f32)>,
    pub kind: GradientKind,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum GradientKind {
    /// Clockwise angle in degrees of the direction it runs in.
    Linear(f32),
    /// From the point (fractions of the box) outwards.
    Radial(f32, f32),
}

#[derive(Clone, Debug)]
pub enum Fill {
    Solid([u8; 3], f32),
    Gradient(Arc<Gradient>),
    /// An image part stretched over the shape, with what is cut off its
    /// sides (left, top, right, bottom), and opacity; or tiled at a scale.
    Picture { part: Arc<str>, crop: [f32; 4], alpha: f32, tile: Option<(f32, f32)> },
    /// Lines over a background.
    Hatch(Arc<Hatch>),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Hatch {
    pub color: [u8; 3],
    pub alpha: f32,
    pub back: Option<([u8; 3], f32)>,
    /// The directions of the lines (degrees against the clock), their
    /// distances and their widths.
    pub lines: Vec<(f32, f32, f32)>,
}

#[derive(Clone, Debug)]
pub struct Pen {
    pub color: [u8; 3],
    pub alpha: f32,
    pub width: f32,
    /// Dash lengths in line widths.
    pub dash: Vec<f32>,
    pub round: bool,
    pub cap: LineCap,
    /// Arrow heads at the start and end: kind, width and length in line widths.
    pub arrows: [Option<(Arrow, f32, f32)>; 2],
}

#[derive(Clone, Debug)]
pub enum Arrow {
    /// Drawn with the line itself, in points: the tip at the origin and the
    /// line behind it, to the left; and the colour inside.
    Lines(Arc<Path>, Option<[u8; 3]>),
    Triangle,
    Stealth,
    Diamond,
    Oval,
    Open,
    /// An outline of its own, one unit wide, with its tip at the origin and
    /// pointing to the right.
    Shape(Arc<Path>),
}

impl Pen {
    pub fn new(color: [u8; 3], width: f32) -> Pen {
        Pen { color, alpha: 1.0, width, dash: Vec::new(), round: false, cap: LineCap::Butt, arrows: [None, None] }
    }

    fn stroke(&self) -> StrokeState {
        let w = self.width.max(0.05);
        StrokeState {
            width: w,
            cap: self.cap,
            join: if self.round { LineJoin::Round } else { LineJoin::Miter },
            dash: self.dash.iter().map(|d| d * w.max(0.25)).collect(),
            ..StrokeState::default()
        }
    }
}

#[derive(Clone)]
pub enum Draw {
    /// Text at the left end of its baseline.
    Text { x: f32, y: f32, frag: Box<Frag> },
    Rect { r: Rect, color: [u8; 3], alpha: f32 },
    Path { path: Arc<Path>, even_odd: bool, fill: Option<Fill>, pen: Option<Pen>, m: Matrix },
    /// An image part; the matrix maps the unit square (y down) to the page.
    Picture { part: Arc<str>, crop: [f32; 4], alpha: f32, m: Matrix, clip: Option<Arc<Path>> },
    /// An image at hand; the matrix maps the unit square (y down).
    Image { img: Arc<Image>, m: Matrix },
    /// Nothing to see: a place at a height, and an area that is a link.
    Spot { y: f32, spot: Spot },
    Area { r: Rect, link: Arc<str> },
    Note { x: f32, y: f32, note: Arc<Comment> },
    Field { r: Rect, field: Arc<super::extras::Control> },
    /// Other drawings within a path.
    Clip { path: Arc<Path>, even_odd: bool, items: Arc<Vec<Draw>> },
    /// Other drawings moved, turned or clipped (in their own space).
    Group { m: Matrix, clip: Option<Rect>, items: Arc<Vec<Draw>> },
}

impl Draw {
    pub fn group(m: Matrix, items: Vec<Draw>) -> Draw {
        Draw::Group { m, clip: None, items: Arc::new(items) }
    }

    /// Moved by a distance.
    pub fn at(items: &Arc<Vec<Draw>>, x: f32, y: f32) -> Draw {
        Draw::Group { m: Matrix::translate(x, y), clip: None, items: items.clone() }
    }
}

/// Adds a line of text whose top left corner is at `(x, y)`.
pub fn draw_line(out: &mut Vec<Draw>, mut line: Line, x: f32, y: f32) {
    let base = y + line.base;
    if line.frags.iter().any(|f| f.style.changed) {
        out.push(Draw::Rect { r: Rect::new(x - 10.0, y, x - 9.25, y + line.height), color: [0; 3], alpha: 1.0 });
    }
    for f in &line.frags {
        if let Some(c) = f.style.back {
            let x = x + f.x;
            out.push(Draw::Rect { r: Rect::new(x, y, x + f.width, y + line.height), color: c, alpha: 1.0 });
        }
    }
    for f in line.frags.drain(..) {
        let (st, fx) = (f.style.clone(), x + f.x);
        let width = f.width;
        let by = base - st.rise;
        if let Some(u) = st.underline {
            underline(out, u, st.underline_color.unwrap_or(st.color), fx, by, width, st.size);
        }
        let (n, size) = (st.strike, f.size);
        let color = st.color;
        if !f.glyphs.is_empty() || !f.text.trim().is_empty() {
            out.push(Draw::Text { x: fx, y: by, frag: Box::new(f) });
        }
        let t = (size * 0.05).max(0.4);
        for k in 0..n {
            let mid = by - size * 0.26 + if n == 2 { (k as f32 - 0.5) * 2.4 * t } else { 0.0 };
            out.push(Draw::Rect { r: Rect::new(fx, mid - t / 2.0, fx + width, mid + t / 2.0), color, alpha: st.alpha });
        }
    }
    for (ox, depth, draws) in &line.objects {
        out.push(Draw::at(draws, x + ox, base + depth));
    }
}

fn underline(out: &mut Vec<Draw>, kind: Underline, color: [u8; 3], x: f32, base: f32, w: f32, size: f32) {
    let t = (size * 0.05).max(0.4) * if kind == Underline::Thick { 2.0 } else { 1.0 };
    let y = base + size * 0.1;
    let mut bar = |x0: f32, x1: f32, y: f32| out.push(Draw::Rect { r: Rect::new(x0, y, x1, y + t), color, alpha: 1.0 });
    match kind {
        Underline::Single | Underline::Thick => bar(x, x + w, y),
        Underline::Double => {
            bar(x, x + w, y);
            bar(x, x + w, y + 2.0 * t);
        }
        Underline::Dotted | Underline::Dashed => {
            let (on, step) = if kind == Underline::Dotted { (t * 1.5, t * 3.0) } else { (t * 5.0, t * 8.0) };
            let mut p = (x / step).ceil() * step;
            while p < x + w {
                bar(p, (p + on).min(x + w), y);
                p += step;
            }
        }
        Underline::Wave => {
            let mut path = Path::new();
            let a = (size * 0.05).max(0.5);
            path.move_to(x, y + a);
            let mut p = x;
            let mut up = true;
            while p < x + w {
                path.quad_to(p + a, if up { y - a } else { y + 3.0 * a }, p + 2.0 * a, y + a);
                p += 2.0 * a;
                up = !up;
            }
            out.push(Draw::Path { path: Arc::new(path), even_odd: false, fill: None, pen: Some(Pen::new(color, t)), m: Matrix::default() });
        }
    }
}

/// An image part ready to draw.
pub enum Pic {
    Raster(Image),
    /// Windows metafiles: drawings in a space of this size.
    Drawn { w: f32, h: f32, items: Vec<Draw> },
    Page(Box<dyn PagedDocument>),
    /// The first page of a PDF.
    Pdf(Box<crate::pdf::document::Document>),
    Unreadable,
}

const PICTURE_CACHE: usize = 96 << 20;

/// What drawing needs besides the list: the package's images, and caches.
pub struct Resources {
    pub package: Package,
    pub caches: DocCaches,
    pub fonts: super::fonts::Fonts,
    pictures: Mutex<(HashMap<Arc<str>, Arc<Pic>>, usize)>,
}

impl Resources {
    pub fn new(package: Package, fonts: super::fonts::Fonts) -> Resources {
        Resources { package, caches: DocCaches::default(), fonts, pictures: Mutex::default() }
    }

    fn picture(&self, part: &Arc<str>) -> Arc<Pic> {
        if let Some(p) = self.pictures.lock().unwrap().0.get(part) {
            return p.clone();
        }
        let pic = Arc::new(self.package.part(part).map_or(Pic::Unreadable, |d| self.decode(&d, if part.ends_with(".pct") { "pct" } else { "" })));
        let size = match &*pic {
            Pic::Raster(i) => i.data.len(),
            Pic::Drawn { items, .. } => items.len() * std::mem::size_of::<Draw>(),
            _ => 64,
        };
        let mut c = self.pictures.lock().unwrap();
        if c.1 + size > PICTURE_CACHE {
            c.0.clear();
            c.1 = 0;
        }
        c.1 += size;
        c.0.insert(part.clone(), pic.clone());
        pic
    }

    fn decode(&self, d: &[u8], ext: &str) -> Pic {
        if let Some((w, h, items)) = super::vector::read(d, ext, &self.fonts).and_then(|p| p.1.into_iter().next()) {
            return Pic::Drawn { w, h, items };
        }
        if let Some(i) = crate::formats::image_doc::decode_image_file(d) {
            return Pic::Raster(i);
        }
        let head = String::from_utf8_lossy(&d[..d.len().min(1024)]).to_lowercase();
        if head.contains("<svg") {
            if let Ok(s) = crate::formats::svg::SvgDocument::parse(d) {
                return Pic::Page(s);
            }
        }
        let made = crate::formats::ps::is_ps(d).then(|| crate::formats::ps::to_pdf(d).unwrap_or_default());
        let d = made.as_deref().unwrap_or(d);
        if d[..d.len().min(1024)].windows(5).any(|w| w == b"%PDF-") {
            if let Ok(p) = crate::pdf::document::Document::from_bytes(d.to_vec()) {
                if p.page_count() > 0 {
                    return Pic::Pdf(Box::new(p));
                }
            }
        }
        Pic::Unreadable
    }

    /// Draws a list through `ctm`.
    pub fn draw(&self, items: &[Draw], dev: &mut dyn Device, ctm: &Matrix) {
        for it in items {
            match it {
                Draw::Text { x, y, frag } => draw_text(dev, *x, *y, frag, ctm),
                Draw::Rect { r, color, alpha } => {
                    let mut p = Path::new();
                    p.rect(r.x0, r.y0, r.width(), r.height());
                    dev.fill_path(&p, false, ctm, &solid(*color, *alpha));
                }
                Draw::Path { path, even_odd, fill, pen, m } => {
                    let m = m.concat(ctm);
                    if let Some(f) = fill {
                        self.fill(dev, path, *even_odd, f, &m);
                    }
                    if let Some(p) = pen {
                        dev.stroke_path(path, &p.stroke(), &m, &solid(p.color, p.alpha));
                        draw_arrows(dev, path, p, &m);
                    }
                }
                Draw::Picture { part, crop, alpha, m, clip } => {
                    let m = m.concat(ctm);
                    if let Some(c) = clip {
                        dev.clip_path(c, false, &m);
                    }
                    self.draw_picture(dev, part, *crop, *alpha, &m);
                    if clip.is_some() {
                        dev.pop_clip();
                    }
                }
                Draw::Spot { .. } | Draw::Area { .. } | Draw::Note { .. } | Draw::Field { .. } => {}
                Draw::Clip { path, even_odd, items } => {
                    dev.clip_path(path, *even_odd, ctm);
                    self.draw(items, dev, ctm);
                    dev.pop_clip();
                }
                Draw::Image { img, m } => {
                    let m = Matrix::new(1.0, 0.0, 0.0, -1.0, 0.0, 1.0).concat(m).concat(ctm);
                    dev.fill_image(img, &m, 1.0, BlendMode::Normal);
                }
                Draw::Group { m, clip, items } => {
                    let m = m.concat(ctm);
                    if let Some(c) = clip {
                        let mut p = Path::new();
                        p.rect(c.x0, c.y0, c.width(), c.height());
                        dev.clip_path(&p, false, &m);
                    }
                    self.draw(items, dev, &m);
                    if clip.is_some() {
                        dev.pop_clip();
                    }
                }
            }
        }
    }

    /// Draws an image part over the unit square of `m` (y down).
    fn draw_picture(&self, dev: &mut dyn Device, part: &Arc<str>, crop: [f32; 4], alpha: f32, m: &Matrix) {
        // Off the visible area: not even decoded.
        let b = m.transform_rect(&Rect::new(0.0, 0.0, 1.0, 1.0)).intersect(&dev.clip_bounds());
        if b.is_empty() && !dev.clip_bounds().is_infinite() {
            return;
        }
        let [l, t, r, b] = crop;
        let cropped = crop.iter().any(|c| *c != 0.0);
        let (kw, kh) = (1.0 - l - r, 1.0 - t - b);
        if kw <= 1e-4 || kh <= 1e-4 {
            return;
        }
        // The whole image, so that its kept part covers the square.
        let whole = Matrix::new(1.0 / kw, 0.0, 0.0, 1.0 / kh, -l / kw, -t / kh).concat(m);
        if cropped {
            let mut p = Path::new();
            p.rect(0.0, 0.0, 1.0, 1.0);
            dev.clip_path(&p, false, m);
        }
        let up = Matrix::new(1.0, 0.0, 0.0, -1.0, 0.0, 1.0).concat(&whole);
        if dev.keeps_image_files() && self.package.part(part).is_some_and(|d| dev.fill_image_file(&d, &up, alpha)) {
            if cropped {
                dev.pop_clip();
            }
            return;
        }
        match &*self.picture(part) {
            Pic::Raster(i) => dev.fill_image(i, &up, alpha, BlendMode::Normal),
            Pic::Drawn { w, h, items } => self.draw(items, dev, &Matrix::scale(1.0 / w.max(1e-3), 1.0 / h.max(1e-3)).concat(&whole)),
            Pic::Pdf(d) => {
                if let Ok(p) = d.page(0) {
                    let (m, r) = crate::render::page_transform(&p, 1.0, 0);
                    let (w, h) = (r.width().max(1) as f32, r.height().max(1) as f32);
                    let mut box_ = Path::new();
                    box_.rect(0.0, 0.0, 1.0, 1.0);
                    dev.clip_path(&box_, false, &whole);
                    crate::render::run_page(&p, dev, m.concat(&Matrix::scale(1.0 / w, 1.0 / h)).concat(&whole), true);
                    dev.pop_clip();
                }
            }
            Pic::Page(p) => {
                let (w, h) = p.page_size(0);
                p.run_page(0, dev, &Matrix::scale(1.0 / w.max(1e-3), 1.0 / h.max(1e-3)).concat(&whole));
            }
            Pic::Unreadable => {}
        }
        if cropped {
            dev.pop_clip();
        }
    }

    fn fill(&self, dev: &mut dyn Device, path: &Path, even_odd: bool, f: &Fill, m: &Matrix) {
        match f {
            Fill::Hatch(h) => {
                let b = path.bounds();
                if b.is_empty() {
                    return;
                }
                if let Some((c, a)) = h.back {
                    dev.fill_path(path, even_odd, m, &solid(c, a));
                }
                dev.clip_path(path, even_odd, m);
                let (cx, cy, r) = ((b.x0 + b.x1) / 2.0, (b.y0 + b.y1) / 2.0, b.width().hypot(b.height()) / 2.0);
                for &(angle, step, width) in &h.lines {
                    let (s, c) = (-angle).to_radians().sin_cos();
                    let step = step.max(r / 1000.0).max(0.05);
                    let n = (r / step).ceil() as i32;
                    let mut p = Path::new();
                    for i in -n..=n {
                        let d = i as f32 * step;
                        let (x, y) = (cx - s * d, cy + c * d);
                        p.move_to(x - c * r, y - s * r);
                        p.line_to(x + c * r, y + s * r);
                    }
                    dev.stroke_path(&p, &Pen::new(h.color, width).stroke(), m, &solid(h.color, h.alpha));
                }
                dev.pop_clip();
            }
            Fill::Solid(c, a) => dev.fill_path(path, even_odd, m, &solid(*c, *a)),
            Fill::Gradient(g) => {
                let b = path.bounds();
                if b.is_empty() {
                    return;
                }
                let first = g.stops.first().map_or(1.0, |s| s.2);
                dev.clip_path(path, even_odd, m);
                if g.stops.iter().all(|s| (s.2 - first).abs() < 0.004) {
                    dev.fill_shade(&g.shading(&b), m, first, BlendMode::Normal);
                } else {
                    // The opacity changes too: a mask with it in gray.
                    let gray = |s: &(f32, [u8; 3], f32)| (s.0, [(s.2.clamp(0.0, 1.0) * 255.0 + 0.5) as u8; 3], 1.0);
                    let seen = Gradient { stops: g.stops.iter().map(gray).collect(), kind: g.kind };
                    dev.begin_softmask(m.transform_rect(&b), true, [0.0; 3]);
                    dev.fill_shade(&seen.shading(&b), m, 1.0, BlendMode::Normal);
                    dev.end_softmask(None);
                    dev.fill_shade(&g.shading(&b), m, 1.0, BlendMode::Normal);
                    dev.pop_clip();
                }
                dev.pop_clip();
            }
            Fill::Picture { part, crop, alpha, tile } => {
                let b = path.bounds();
                if b.is_empty() {
                    return;
                }
                dev.clip_path(path, even_odd, m);
                match tile {
                    None => self.draw_picture(dev, part, *crop, *alpha, &Matrix::new(b.width(), 0.0, 0.0, b.height(), b.x0, b.y0).concat(m)),
                    Some((sx, sy)) => {
                        // Pictures are 96 pixels to the inch here.
                        let (w, h) = match &*self.picture(part) {
                            Pic::Raster(i) => (i.w as f32 * 0.75, i.h as f32 * 0.75),
                            Pic::Drawn { w, h, .. } => (*w, *h),
                            _ => (b.width(), b.height()),
                        };
                        let (w, h) = ((w * sx).max(1.0), (h * sy).max(1.0));
                        let (nx, ny) = ((b.width() / w).ceil().min(400.0) as i32, (b.height() / h).ceil().min(400.0) as i32);
                        for j in 0..ny {
                            for i in 0..nx {
                                let at = Matrix::new(w, 0.0, 0.0, h, b.x0 + i as f32 * w, b.y0 + j as f32 * h);
                                self.draw_picture(dev, part, [0.0; 4], *alpha, &at.concat(m));
                            }
                        }
                    }
                }
                dev.pop_clip();
            }
        }
    }
}

/// Whether the bytes of a picture are of a kind that can be drawn.
pub fn readable(d: &[u8]) -> bool {
    let head = &d[..d.len().min(1024)];
    let has = |n: &[u8]| head.windows(n.len()).any(|w| w.eq_ignore_ascii_case(n));
    let metafile = d.get(40..44) == Some(b" EMF") || matches!(d.get(..4), Some([0xD7, 0xCD, 0xC6, 0x9A] | [1 | 2, 0, 9, 0]));
    metafile || super::vector::known(d) || crate::formats::ps::is_ps(d) || has(b"%PDF-") || has(b"<svg") || crate::formats::image_doc::natural_size(d).is_some()
}

impl Gradient {
    /// As a shading over `b`.
    fn shading(&self, b: &Rect) -> Shading {
        let lut: Vec<[u8; 3]> = (0..256)
            .map(|i| {
                let t = i as f32 / 255.0;
                let k = self.stops.iter().position(|s| s.0 >= t).unwrap_or(self.stops.len());
                match (k.checked_sub(1).and_then(|i| self.stops.get(i)), self.stops.get(k)) {
                    (Some(a), Some(b)) if b.0 > a.0 => {
                        let f = (t - a.0) / (b.0 - a.0);
                        std::array::from_fn(|c| (a.1[c] as f32 + (b.1[c] as f32 - a.1[c] as f32) * f + 0.5) as u8)
                    }
                    (_, Some(s)) | (Some(s), None) => s.1,
                    _ => [0; 3],
                }
            })
            .collect();
        let (cx, cy) = ((b.x0 + b.x1) / 2.0, (b.y0 + b.y1) / 2.0);
        let kind = match self.kind {
            GradientKind::Linear(a) => {
                let (s, c) = a.to_radians().sin_cos();
                // To the corners farthest along the direction.
                let half = (b.width() * c.abs() + b.height() * s.abs()) / 2.0;
                ShadeKind::Axial { coords: [cx - c * half, cy - s * half, cx + c * half, cy + s * half], extend: (true, true) }
            }
            GradientKind::Radial(fx, fy) => {
                let (x, y) = (b.x0 + fx * b.width(), b.y0 + fy * b.height());
                let r = (x - b.x0).max(b.x1 - x).hypot((y - b.y0).max(b.y1 - y));
                ShadeKind::Radial { coords: [x, y, 0.0, x, y, r.max(0.01)], extend: (true, true) }
            }
        };
        Shading::from_lut(kind, lut)
    }
}

fn solid(c: [u8; 3], alpha: f32) -> PaintState {
    PaintState { alpha, ..PaintState::solid(c) }
}

fn draw_text(dev: &mut dyn Device, x: f32, y: f32, f: &Frag, ctm: &Matrix) {
    if f.glyphs.is_empty() {
        return;
    }
    let sx = f.size * f.style.stretch * f.face.squeeze;
    let skew = if f.face.fake_italic { f.size * 0.2 } else { 0.0 };
    let mut run = TextRun { font: f.face.font.clone(), glyphs: Vec::with_capacity(f.glyphs.len()), wmode: 0 };
    let base = Matrix::new(sx, 0.0, skew, -f.size, 0.0, 0.0);
    let m = Matrix { e: 0.0, f: 0.0, ..base.concat(ctm) };
    for &(gid, dx, dy, code) in &f.glyphs {
        let (e, g) = ctm.transform_xy(x + dx, y - dy);
        run.glyphs.push(GlyphPos { code, gid, len: 1, trm: Matrix { e, f: g, ..m }, adv: 0.0 });
    }
    let ps = solid(f.style.color, f.style.alpha);
    if f.face.fake_bold {
        dev.fill_text_bold(&run, 0.025, &ps);
    } else {
        dev.fill_text(&run, &ps);
    }
}

/// Arrow heads at the ends of an open path.
fn draw_arrows(dev: &mut dyn Device, path: &Path, pen: &Pen, m: &Matrix) {
    if pen.arrows.iter().all(|a| a.is_none()) || path.pts.len() < 2 {
        return;
    }
    let p = &path.pts;
    let far = |tip: usize, mut it: Box<dyn Iterator<Item = usize>>| it.find(|&i| (p[i].x - p[tip].x).hypot(p[i].y - p[tip].y) > 0.01);
    let n = p.len();
    let ends = [(0, far(0, Box::new(1..n))), (n - 1, far(n - 1, Box::new((0..n - 1).rev())))];
    for ((tip, from), arrow) in ends.into_iter().zip(&pen.arrows) {
        let (Some(from), Some((kind, w, l))) = (from, arrow) else { continue };
        // In widths of the line, or in points below zero.
        let width = pen.width.max(0.75);
        let real = |v: f32| if v < 0.0 { -v } else { v * width };
        let (w, l) = (real(*w), real(*l));
        let (dx, dy) = (p[tip].x - p[from].x, p[tip].y - p[from].y);
        let d = dx.hypot(dy);
        let at = Matrix::new(dx / d, dy / d, -dy / d, dx / d, p[tip].x, p[tip].y).concat(m);
        let mut a = Path::new();
        let ps = solid(pen.color, pen.alpha);
        match kind {
            Arrow::Triangle | Arrow::Stealth => {
                a.move_to(0.0, 0.0);
                a.line_to(-l, w / 2.0);
                if matches!(kind, Arrow::Stealth) {
                    a.line_to(-l * 0.6, 0.0);
                }
                a.line_to(-l, -w / 2.0);
                a.close();
            }
            Arrow::Diamond => {
                a.move_to(l / 2.0, 0.0);
                a.line_to(0.0, w / 2.0);
                a.line_to(-l / 2.0, 0.0);
                a.line_to(0.0, -w / 2.0);
                a.close();
            }
            Arrow::Oval => ellipse(&mut a, 0.0, 0.0, l / 2.0, w / 2.0),
            Arrow::Lines(p, inside) => {
                if let Some(c) = inside {
                    dev.fill_path(p, false, &at, &solid(*c, pen.alpha));
                }
                dev.stroke_path(p, &Pen { round: false, ..Pen::new(pen.color, pen.width) }.stroke(), &at, &ps);
                continue;
            }
            Arrow::Shape(p) => a = p.transformed(&Matrix::scale(w, w)),
            Arrow::Open => {
                a.move_to(-l, w / 2.0);
                a.line_to(0.0, 0.0);
                a.line_to(-l, -w / 2.0);
                dev.stroke_path(&a, &Pen::new(pen.color, pen.width).stroke(), &at, &ps);
                continue;
            }
        }
        dev.fill_path(&a, matches!(kind, Arrow::Shape(_)), &at, &ps);
    }
}

pub fn ellipse(p: &mut Path, cx: f32, cy: f32, rx: f32, ry: f32) {
    const K: f32 = 0.552_284_8;
    let (kx, ky) = (rx * K, ry * K);
    p.move_to(cx + rx, cy);
    p.curve_to(cx + rx, cy + ky, cx + kx, cy + ry, cx, cy + ry);
    p.curve_to(cx - kx, cy + ry, cx - rx, cy + ky, cx - rx, cy);
    p.curve_to(cx - rx, cy - ky, cx - kx, cy - ry, cx, cy - ry);
    p.curve_to(cx + kx, cy - ry, cx + rx, cy - ky, cx + rx, cy);
    p.close();
}

/// The links on pages, and the places they lead to.
pub struct Places {
    names: HashMap<Arc<str>, (usize, f32)>,
    pub headings: Vec<Heading>,
}

impl Places {
    /// Gathers them from the pages in order.
    pub fn new<'a>(pages: impl Iterator<Item = &'a [Draw]>) -> Places {
        fn walk(items: &[Draw], m: &Matrix, page: usize, out: &mut Places) {
            for d in items {
                match d {
                    Draw::Group { m: g, items, .. } => walk(items, &g.concat(m), page, out),
                    Draw::Clip { items, .. } => walk(items, m, page, out),
                    Draw::Spot { y, spot } => {
                        let y = m.transform_xy(0.0, *y).1;
                        match spot {
                            Spot::Name(n) => {
                                out.names.entry(n.clone()).or_insert((page, y));
                            }
                            Spot::Heading(level, t) => out.headings.push(Heading { title: t.to_string(), level: *level, page, y }),
                        }
                    }
                    _ => {}
                }
            }
        }
        let mut out = Places { names: HashMap::new(), headings: Vec::new() };
        for (i, p) in pages.enumerate() {
            walk(p, &Matrix::IDENTITY, i, &mut out);
        }
        out
    }

    /// The names that people gave, not programs.
    pub fn own(&self) -> Vec<(String, usize, f32)> {
        let mut v: Vec<_> = self.names.iter().filter(|n| !n.0.starts_with(['_', '/']) && !n.0.contains("slides/")).map(|(n, (p, y))| (n.to_string(), *p, *y)).collect();
        v.sort_by(|a, b| a.0.cmp(&b.0));
        v
    }

    /// The links among the drawings of a page.
    pub fn links(&self, items: &[Draw]) -> Vec<Link> {
        fn walk(items: &[Draw], m: &Matrix, out: &mut Vec<(Rect, Arc<str>)>) {
            for d in items {
                match d {
                    Draw::Group { m: g, items, .. } => walk(items, &g.concat(m), out),
                    Draw::Clip { items, .. } => walk(items, m, out),
                    Draw::Area { r, link } => out.push((m.transform_rect(r), link.clone())),
                    Draw::Text { x, y, frag } => {
                        let Some(link) = &frag.style.link else { continue };
                        let (up, down) = (frag.face.ascent * frag.size, frag.face.descent * frag.size);
                        let r = m.transform_rect(&Rect::new(*x, y - up, x + frag.width, y + down));
                        match out.last_mut() {
                            // Goes on in another font.
                            Some((l, t)) if t == link && (r.x0 - l.x1).abs() < 1.5 && r.y0 < l.y1 && l.y0 < r.y1 => *l = l.union(&r),
                            _ => out.push((r, link.clone())),
                        }
                    }
                    _ => {}
                }
            }
        }
        let mut v = Vec::new();
        walk(items, &Matrix::IDENTITY, &mut v);
        v.into_iter()
            .filter_map(|(rect, link)| {
                let target = match link.strip_prefix('#') {
                    Some(n) => self.names.get(n).map(|&(p, y)| Target::Page(p, y))?,
                    None => Target::Uri(link.to_string()),
                };
                Some(Link { rect, target })
            })
            .collect()
    }
}

#[derive(Default)]
pub struct Page {
    pub size: (f32, f32),
    pub items: Vec<Draw>,
    pub motion: Option<Motion>,
    pub fields: Vec<Field>,
}

/// A document laid out in full.
pub struct OfficeDocument {
    pub kind: &'static str,
    pub pages: Vec<Page>,
    pub res: Resources,
    outline: bool,
    named: bool,
    noted: bool,
    places: std::sync::OnceLock<Places>,
}

impl OfficeDocument {
    pub fn new(kind: &'static str, mut pages: Vec<Page>, res: Resources, asked: &Flow) -> OfficeDocument {
        super::extras::apply(&mut pages, &res.fonts, asked);
        OfficeDocument { kind, pages, res, outline: !asked.no_outline, named: asked.places, noted: asked.comments, places: Default::default() }
    }

    fn places(&self) -> &Places {
        self.places.get_or_init(|| Places::new(self.pages.iter().map(|p| &p.items[..])))
    }
}

impl PagedDocument for OfficeDocument {
    fn format(&self) -> &'static str {
        self.kind
    }

    fn page_count(&self) -> usize {
        self.pages.len()
    }

    fn page_size(&self, i: usize) -> (f32, f32) {
        self.pages.get(i).map_or((612.0, 792.0), |p| p.size)
    }

    fn run_page(&self, i: usize, dev: &mut dyn Device, ctm: &Matrix) {
        if let Some(p) = self.pages.get(i) {
            self.res.draw(&p.items, dev, ctm);
        }
    }

    fn links(&self, i: usize) -> Vec<Link> {
        self.pages.get(i).map(|p| self.places().links(&p.items)).unwrap_or_default()
    }

    fn headings(&self) -> Vec<Heading> {
        if self.outline { self.places().headings.clone() } else { Vec::new() }
    }

    fn info(&self) -> Info {
        self.res.package.info()
    }

    fn fields(&self, i: usize) -> Vec<Field> {
        self.pages.get(i).map(|p| p.fields.clone()).unwrap_or_default()
    }

    fn comments(&self, i: usize) -> Vec<((f32, f32), Arc<Comment>)> {
        self.pages.get(i).filter(|_| self.noted).map(|p| super::extras::comments(&p.items)).unwrap_or_default()
    }

    fn places(&self) -> Vec<(String, usize, f32)> {
        if self.named { self.places().own() } else { Vec::new() }
    }

    fn motion(&self, i: usize) -> Option<Motion> {
        self.pages.get(i)?.motion.clone()
    }

    fn missing_fonts(&self) -> Vec<String> {
        lost_fonts(self.pages.iter().map(|p| &p.items[..]))
    }

    fn caches(&self) -> Option<&DocCaches> {
        Some(&self.res.caches)
    }

    fn page_text(&self, i: usize) -> String {
        self.pages.get(i).map(|p| text_of(&p.items, &self.res)).unwrap_or_default()
    }
}

/// The names of the places among drawings.
pub fn names(items: &[Draw]) -> Vec<String> {
    let mut v = Vec::new();
    for d in items {
        match d {
            Draw::Group { items, .. } | Draw::Clip { items, .. } => v.extend(names(items)),
            Draw::Spot { spot: Spot::Name(n), .. } => v.push(n.to_string()),
            _ => {}
        }
    }
    v
}

/// The families that text is in without having them.
pub fn lost_fonts<'a>(pages: impl Iterator<Item = &'a [Draw]>) -> Vec<String> {
    fn walk(items: &[Draw], out: &mut BTreeSet<String>) {
        for d in items {
            match d {
                Draw::Group { items, .. } | Draw::Clip { items, .. } => walk(items, out),
                Draw::Text { frag, .. } => {
                    if let Some(n) = frag.style.face.lost.as_ref().filter(|n| !out.contains(&n[..])) {
                        out.insert(n.to_string());
                    }
                }
                _ => {}
            }
        }
    }
    let mut out = BTreeSet::new();
    pages.for_each(|p| walk(p, &mut out));
    out.into_iter().collect()
}

/// The text of a page.
pub fn text_of(items: &[Draw], res: &Resources) -> String {
    let mut t = TextOut { res, out: String::new(), last: None };
    t.add(items, &Matrix::default());
    t.finish()
}

/// Text of a page in drawing order, with line breaks where the baseline
/// changes and spaces (tabs when wide) where there is a gap.
struct TextOut<'a> {
    res: &'a Resources,
    out: String,
    /// Baseline, right end and size of the last piece.
    last: Option<(f32, f32, f32)>,
}

impl TextOut<'_> {
    fn add(&mut self, items: &[Draw], m: &Matrix) {
        for it in items {
            match it {
                Draw::Text { x, y, frag } => {
                    let (px, py) = m.transform_xy(*x, *y);
                    if let Some((ly, lx, size)) = self.last {
                        if (ly - py).abs() > size.max(frag.size) * 0.45 {
                            self.out.truncate(self.out.trim_end_matches([' ', '\t']).len());
                            self.out.push('\n');
                        } else if px - lx > size * 1.5 || px < lx - size {
                            self.out.push('\t');
                        } else if px - lx > size * 0.15 && !self.out.ends_with([' ', '\t']) {
                            self.out.push(' ');
                        }
                    }
                    self.out.extend(frag.text.chars().filter(|c| !matches!(c, '\u{200B}'..='\u{200F}' | '\u{AD}' | '\u{FEFF}')).map(|c| super::bidi::unshaped(c).unwrap_or(c)));
                    self.last = Some((py, px + frag.width * m.a.abs().max(m.b.abs()), frag.size));
                }
                Draw::Group { m: g, items, .. } => self.add(items, &g.concat(m)),
                Draw::Clip { items, .. } => self.add(items, m),
                // Formulas kept as metafiles have text, too.
                Draw::Picture { part, m: g, .. } if part.ends_with(".wmf") || part.ends_with(".emf") => {
                    if let Pic::Drawn { w, h, items } = &*self.res.picture(part) {
                        self.formula(items, &Matrix::scale(1.0 / w.max(1e-3), 1.0 / h.max(1e-3)).concat(g).concat(m));
                    }
                }
                _ => {}
            }
        }
    }

    /// The text of a picture in a line, its pieces one after the other.
    fn formula(&mut self, items: &[Draw], m: &Matrix) {
        fn gather(items: &[Draw], m: &Matrix, out: &mut Vec<(f32, String)>) {
            for d in items {
                match d {
                    Draw::Text { x, y, frag } => out.push((m.transform_xy(*x, *y).0, frag.text.clone())),
                    Draw::Group { m: g, items, .. } => gather(items, &g.concat(m), out),
                    _ => {}
                }
            }
        }
        let mut v = Vec::new();
        gather(items, m, &mut v);
        v.sort_by(|a, b| a.0.total_cmp(&b.0));
        let text: String = v.iter().map(|t| t.1.trim()).collect();
        if text.is_empty() {
            return;
        }
        if !self.out.is_empty() && !self.out.ends_with([' ', '\t', '\n']) {
            self.out.push(' ');
        }
        self.out.push_str(&text);
        if let Some(l) = &mut self.last {
            l.1 = l.1.max(m.e);
        }
    }

    fn finish(mut self) -> String {
        self.out.truncate(self.out.trim_end().len());
        if !self.out.is_empty() {
            self.out.push('\n');
        }
        self.out
    }
}
