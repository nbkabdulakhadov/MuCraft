//! Pages as SVG: glyphs, paths, gradients, masks and groups stay what they
//! are; images are in the file, JPEG and PNG as they came. Only shadings
//! that SVG has nothing for become pictures.

use super::device::pieces;
use crate::codec::jpeg;
use crate::codec::png::encode_png;
use crate::formats::AnyDocument;
use crate::geom::{IRect, Matrix, Rect};
use crate::raster::path::{Path, Verb};
use crate::raster::pixmap::{BlendMode, Pixmap};
use crate::raster::stroke::{LineCap, LineJoin, StrokeState};
use crate::render::device::{Device, Paint, PaintState, TextRun};
use crate::render::draw::DrawDevice;
use crate::render::image::Image;
use crate::render::shading::{ShadeKind, Shading};
use crate::util::{base64_encode, FxHashMap};
use std::fmt::Write;
use std::sync::Arc;

/// A page as an SVG file.
pub fn page(doc: &AnyDocument, page: usize) -> crate::error::Result<String> {
    let (w, h) = doc.page_size(page);
    let mut dev = SvgDevice { page: Rect::new(0.0, 0.0, w, h), defs: String::new(), body: String::new(), open: vec![Open { clip: None, mask: None, area: Rect::new(0.0, 0.0, w, h), group: false }], wrapped: None, masks: Vec::new(), names: 0, glyphs: Default::default(), images: Default::default() };
    doc.run_page(page, &mut dev)?;
    while dev.open.len() > 1 {
        if dev.open.iter().any(|o| o.group) { dev.end_group() } else { dev.pop_clip() }
    }
    dev.unwrap();
    Ok(format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{0}pt\" height=\"{1}pt\" viewBox=\"0 0 {0} {1}\">\n<defs>\n{2}</defs>\n{3}</svg>\n",
        Num(w, 3),
        Num(h, 3),
        dev.defs,
        dev.body
    ))
}

/// A number with at most so many decimals, and no more signs than it needs.
struct Num(f32, usize);

impl std::fmt::Display for Num {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let v = if self.0.is_finite() { self.0 } else { 0.0 };
        let s = format!("{v:.*}", self.1);
        let s = if s.contains('.') { s.trim_end_matches('0').trim_end_matches('.') } else { &s };
        f.write_str(if s == "-0" || s.is_empty() { "0" } else { s })
    }
}

/// The clip and the mask that things are drawn through. Each goes on from
/// the one before it, so that one `<g>` around an element does: in groups
/// within groups, blend modes would not see what is below.
#[derive(Clone, Copy)]
struct Open {
    clip: Option<u32>,
    mask: Option<u32>,
    /// What the clips so far leave of the page.
    area: Rect,
    /// Whether it is the inside of a transparency group.
    group: bool,
}

struct Mask {
    /// What was drawn before it, and the `<g>` that is open there.
    outer: String,
    wrapped: Option<(Option<u32>, Option<u32>)>,
    area: Rect,
    luminosity: bool,
    backdrop: [f32; 3],
}

struct SvgDevice {
    page: Rect,
    defs: String,
    body: String,
    open: Vec<Open>,
    /// The `<g>` of a clip and a mask that is open, with theirs.
    wrapped: Option<(Option<u32>, Option<u32>)>,
    masks: Vec<Mask>,
    /// Names given so far.
    names: u32,
    /// Glyphs by font and number, images by where their pixels are.
    glyphs: FxHashMap<(usize, u32), Option<u32>>,
    images: FxHashMap<(usize, u32), (u32, Arc<Vec<u8>>)>,
}

fn path_data(out: &mut String, p: &Path, m: &Matrix, digits: usize) {
    let mut i = 0;
    let mut at = |out: &mut String, n: usize| {
        for q in p.pts[i..i + n].iter() {
            let (x, y) = m.transform_xy(q.x, q.y);
            let _ = write!(out, "{} {} ", Num(x, digits), Num(y, digits));
        }
        i += n;
        out.pop();
    };
    for v in &p.verbs {
        let (c, n) = match v {
            Verb::Move => ('M', 1),
            Verb::Line => ('L', 1),
            Verb::Quad => ('Q', 2),
            Verb::Cubic => ('C', 3),
            Verb::Close => {
                out.push('Z');
                continue;
            }
        };
        out.push(c);
        at(out, n);
    }
}

fn matrix(m: &Matrix) -> String {
    format!("matrix({} {} {} {} {} {})", Num(m.a, 6), Num(m.b, 6), Num(m.c, 6), Num(m.d, 6), Num(m.e, 3), Num(m.f, 3))
}

fn color(c: [u8; 3]) -> String {
    let [r, g, b] = c;
    if c.iter().all(|v| v >> 4 == v & 15) {
        format!("#{:x}{:x}{:x}", r & 15, g & 15, b & 15)
    } else {
        format!("#{r:02x}{g:02x}{b:02x}")
    }
}

fn blend_name(b: BlendMode) -> Option<&'static str> {
    Some(match b {
        BlendMode::Normal => return None,
        BlendMode::Multiply => "multiply",
        BlendMode::Screen => "screen",
        BlendMode::Overlay => "overlay",
        BlendMode::Darken => "darken",
        BlendMode::Lighten => "lighten",
        BlendMode::ColorDodge => "color-dodge",
        BlendMode::ColorBurn => "color-burn",
        BlendMode::HardLight => "hard-light",
        BlendMode::SoftLight => "soft-light",
        BlendMode::Difference => "difference",
        BlendMode::Exclusion => "exclusion",
        BlendMode::Hue => "hue",
        BlendMode::Saturation => "saturation",
        BlendMode::Color => "color",
        BlendMode::Luminosity => "luminosity",
    })
}

/// How much a matrix enlarges when it does so evenly.
fn even(m: &Matrix) -> Option<f32> {
    let k = m.expansion();
    ((m.a * m.c + m.b * m.d).abs() < 1e-4 * k * k && ((m.a.hypot(m.b) - m.c.hypot(m.d)).abs()) < 1e-4 * k).then_some(k)
}

fn opacity(alpha: f32) -> String {
    if alpha < 1.0 { format!(" opacity=\"{}\"", Num(alpha, 4)) } else { String::new() }
}

fn pen(s: &StrokeState, k: f32) -> String {
    let mut o = if s.width * k < 0.01 { " stroke-width=\"1\" vector-effect=\"non-scaling-stroke\"".to_string() } else { format!(" stroke-width=\"{}\"", Num(s.width * k, 4)) };
    match s.cap {
        LineCap::Round => o.push_str(" stroke-linecap=\"round\""),
        LineCap::Square => o.push_str(" stroke-linecap=\"square\""),
        _ => {}
    }
    match s.join {
        LineJoin::Round => o.push_str(" stroke-linejoin=\"round\""),
        LineJoin::Bevel => o.push_str(" stroke-linejoin=\"bevel\""),
        _ => {
            let _ = write!(o, " stroke-miterlimit=\"{}\"", Num(s.miter_limit.max(1.0), 2));
        }
    }
    if !s.dash.is_empty() {
        let d: Vec<String> = s.dash.iter().map(|v| Num(v * k, 4).to_string()).collect();
        let _ = write!(o, " stroke-dasharray=\"{}\" stroke-dashoffset=\"{}\"", d.join(" "), Num(s.dash_phase * k, 4));
    }
    o
}

/// Images of few pixels are drawn as such, unless they ask for more.
fn blocks(i: &Image, m: &Matrix) -> &'static str {
    let large = m.a.hypot(m.b) > 1.5 * i.w as f32 || m.c.hypot(m.d) > 1.5 * i.h as f32;
    if large && !i.interpolate { " image-rendering=\"pixelated\"" } else { "" }
}

/// An image as a file that every viewer reads; stencils have `ink`.
pub(crate) fn encoded(i: &Image, ink: [u8; 3]) -> String {
    if let Some(f) = i.file.as_deref().and_then(|f| kept(f)) {
        return f;
    }
    let png = |n: u8, d: &[u8]| format!("data:image/png;base64,{}", base64_encode(&encode_png(i.w, i.h, n, d, 6)));
    match i.n {
        1 if i.gray => png(1, &i.data),
        1 if ink == [0; 3] => png(2, &i.data.iter().flat_map(|&a| [0, a]).collect::<Vec<u8>>()),
        1 => png(4, &i.data.iter().flat_map(|&a| [ink[0], ink[1], ink[2], a]).collect::<Vec<u8>>()),
        3 => png(3, &i.data),
        _ => png(4, &straight(&i.data)),
    }
}

/// Pixels whose colours are not multiplied by their opacity.
fn straight(d: &[u8]) -> Vec<u8> {
    let one = |&[r, g, b, a]: &[u8; 4]| {
        let of = |v: u8| ((v as u32 * 255 + a as u32 / 2) / (a as u32).max(1)).min(255) as u8;
        [of(r), of(g), of(b), a]
    };
    d.as_chunks::<4>().0.iter().flat_map(one).collect()
}

/// A file that can be in an SVG as it is.
pub(crate) fn kept(d: &[u8]) -> Option<String> {
    let kind = if d.starts_with(b"\x89PNG\r\n\x1a\n") {
        "png"
    } else if d.starts_with(&[0xFF, 0xD8]) && jpeg::read_info(d).is_ok_and(|i| matches!(i.components, 1 | 3) && i.bits == 8) {
        "jpeg"
    } else {
        return None;
    };
    Some(format!("data:image/{kind};base64,{}", base64_encode(d)))
}

impl SvgDevice {
    fn name(&mut self) -> u32 {
        self.names += 1;
        self.names
    }

    fn area(&self) -> Rect {
        self.open.last().map_or(self.page, |o| o.area)
    }

    fn unwrap(&mut self) {
        if self.wrapped.take().is_some() {
            self.body.push_str("</g>\n");
        }
    }

    /// The start of a `<g>` with the clip and mask of now.
    fn through(&self) -> String {
        let o = self.open.last().copied();
        let mut s = String::from("<g");
        if let Some(n) = o.and_then(|o| o.clip) {
            let _ = write!(s, " clip-path=\"url(#c{n})\"");
        }
        if let Some(n) = o.and_then(|o| o.mask) {
            let _ = write!(s, " mask=\"url(#m{n})\"");
        }
        s
    }

    /// Adds an element, drawn through the clip and mask of now.
    fn put(&mut self, blend: BlendMode, element: &str) {
        let Some(o) = self.open.last().copied() else { return };
        if let Some(b) = blend_name(blend) {
            self.unwrap();
            let g = self.through();
            let _ = writeln!(self.body, "{g} style=\"mix-blend-mode:{b}\">{element}</g>");
            return;
        }
        let now = (o.clip, o.mask);
        if self.wrapped != Some(now).filter(|n| *n != (None, None)) {
            self.unwrap();
            if now != (None, None) {
                let g = self.through();
                let _ = writeln!(self.body, "{g}>");
                self.wrapped = Some(now);
            }
        }
        self.body.push_str(element);
        self.body.push('\n');
    }

    fn enter(&mut self, clip: Option<u32>, mask: Option<u32>, area: Rect) {
        let area = if area.is_infinite() { self.area() } else { area.intersect(&self.area()) };
        self.open.push(Open { clip, mask, area, group: false });
    }

    /// Starts a clip by the paths in `inside`.
    fn clip(&mut self, inside: &str, area: Rect) {
        let n = self.name();
        let (clip, mask) = self.open.last().map_or((None, None), |o| (o.clip, o.mask));
        let also = clip.map_or(String::new(), |c| format!(" clip-path=\"url(#c{c})\""));
        let _ = writeln!(self.defs, "<clipPath id=\"c{n}\"{also}>{inside}</clipPath>");
        self.enter(Some(n), mask, area);
    }

    fn glyph(&mut self, run: &TextRun, gid: u32) -> Option<u32> {
        let key = (run.font.id, gid);
        if let Some(n) = self.glyphs.get(&key) {
            return *n;
        }
        let n = run.font.outline(gid).map(|p| {
            let n = self.name();
            let _ = write!(self.defs, "<path id=\"g{n}\" d=\"");
            // In thousandths of the em.
            path_data(&mut self.defs, &p, &Matrix::scale(1000.0, 1000.0), 1);
            self.defs.push_str("\"/>\n");
            n
        });
        self.glyphs.insert(key, n);
        n
    }

    /// The glyphs of a run as elements, in groups of one size and direction.
    fn show(&mut self, run: &TextRun, attributes: &str, ps: &PaintState) {
        let fx = opacity(ps.alpha);
        let mut out = String::new();
        let mut last: Option<(Matrix, Matrix)> = None;
        for g in &run.glyphs {
            let m = Matrix::scale(0.001, 0.001).concat(&g.trm);
            let flat = Matrix { e: 0.0, f: 0.0, ..m };
            let Some(n) = self.glyph(run, g.gid) else { continue };
            let back = match &last {
                Some((l, back)) if *l == flat => *back,
                _ => {
                    let Some(back) = flat.invert() else { continue };
                    if last.is_some() {
                        out.push_str("</g>\n");
                    }
                    let _ = write!(out, "<g transform=\"{}\"{attributes}{fx}>", matrix(&flat));
                    last = Some((flat, back));
                    back
                }
            };
            let (x, y) = back.transform_xy(m.e, m.f);
            let _ = write!(out, "<use href=\"#g{n}\" x=\"{}\" y=\"{}\"/>", Num(x, 1), Num(y, 1));
        }
        if last.is_some() {
            out.push_str("</g>");
            self.put(ps.blend, &out);
        }
    }

    /// Outlines of glyphs where they are on the page.
    fn outlines(runs: &[TextRun]) -> (String, Rect) {
        let (mut d, mut area) = (String::new(), Rect::EMPTY);
        for r in runs {
            for g in &r.glyphs {
                if let Some(p) = r.font.outline(g.gid) {
                    path_data(&mut d, &p, &g.trm, 3);
                    area = area.union(&p.transformed_bounds(&g.trm));
                }
            }
        }
        (d, area)
    }

    fn image(&mut self, i: &Image, ink: [u8; 3]) -> u32 {
        let data = i.file.as_ref().unwrap_or(&i.data);
        let key = (Arc::as_ptr(data) as usize, if i.is_stencil() { u32::from_be_bytes([1, ink[0], ink[1], ink[2]]) } else { 0 });
        if let Some((n, _)) = self.images.get(&key) {
            return *n;
        }
        let n = self.name();
        let _ = writeln!(self.defs, "<image id=\"i{n}\" width=\"1\" height=\"1\" preserveAspectRatio=\"none\" href=\"{}\"/>", encoded(i, ink));
        // Kept, so that nothing else comes to be at the same place.
        self.images.insert(key, (n, data.clone()));
        n
    }

    /// Image space has y up, and the image fills its unit square.
    fn place(m: &Matrix) -> String {
        matrix(&Matrix::new(1.0, 0.0, 0.0, -1.0, 0.0, 1.0).concat(m))
    }

    fn gradient(&mut self, s: &Shading, ctm: &Matrix) -> Option<u32> {
        let (kind, mut extend, reversed, places) = match &s.kind {
            ShadeKind::Axial { coords: [x0, y0, x1, y1], extend } => ("linear", *extend, false, format!("x1=\"{}\" y1=\"{}\" x2=\"{}\" y2=\"{}\"", Num(*x0, 5), Num(*y0, 5), Num(*x1, 5), Num(*y1, 5))),
            ShadeKind::Radial { coords, extend } => {
                let [x0, y0, r0, x1, y1, r1] = *coords;
                // One circle is to be in the other, the smaller one first.
                if (x1 - x0).hypot(y1 - y0) + r0.min(r1) > r0.max(r1) * 1.0001 {
                    return None;
                }
                let reversed = r0 > r1;
                let [x0, y0, r0, x1, y1, r1] = if reversed { [x1, y1, r1, x0, y0, r0] } else { *coords };
                ("radial", *extend, reversed, format!("cx=\"{}\" cy=\"{}\" r=\"{}\" fx=\"{}\" fy=\"{}\" fr=\"{}\"", Num(x1, 5), Num(y1, 5), Num(r1, 5), Num(x0, 5), Num(y0, 5), Num(r0, 5)))
            }
            _ => return None,
        };
        if s.lut.is_empty() {
            return None;
        }
        let n = self.name();
        let mut lut = s.lut.clone();
        if reversed {
            lut.reverse();
            extend = (extend.1, extend.0);
        }
        let _ = write!(self.defs, "<{kind}Gradient id=\"s{n}\" gradientUnits=\"userSpaceOnUse\" {places} gradientTransform=\"{}\">", matrix(ctm));
        let last = (lut.len() - 1).max(1) as f32;
        if !extend.0 {
            self.defs.push_str("<stop offset=\"0\" stop-opacity=\"0\"/>");
        }
        for i in pieces(&lut) {
            let _ = write!(self.defs, "<stop offset=\"{}\" stop-color=\"{}\"/>", Num(i as f32 / last, 4), color(lut[i]));
        }
        if !extend.1 {
            self.defs.push_str("<stop offset=\"1\" stop-opacity=\"0\"/>");
        }
        let _ = writeln!(self.defs, "</{kind}Gradient>");
        Some(n)
    }

    fn rect(&self, r: &Rect) -> String {
        format!("x=\"{}\" y=\"{}\" width=\"{}\" height=\"{}\"", Num(r.x0, 3), Num(r.y0, 3), Num(r.x1 - r.x0, 3), Num(r.y1 - r.y0, 3))
    }
}

impl Device for SvgDevice {
    fn fill_path(&mut self, p: &Path, even_odd: bool, ctm: &Matrix, ps: &PaintState) {
        let Paint::Solid(c) = ps.paint else { return };
        if ps.alpha <= 0.0 || p.is_empty() {
            return;
        }
        let mut s = String::from("<path d=\"");
        path_data(&mut s, p, ctm, 3);
        let _ = write!(s, "\" fill=\"{}\"{}{}/>", color(c), if even_odd { " fill-rule=\"evenodd\"" } else { "" }, opacity(ps.alpha));
        self.put(ps.blend, &s);
    }

    fn stroke_path(&mut self, p: &Path, stroke: &StrokeState, ctm: &Matrix, ps: &PaintState) {
        let Paint::Solid(c) = ps.paint else { return };
        if ps.alpha <= 0.0 || p.is_empty() {
            return;
        }
        let (m, k, place) = match even(ctm) {
            Some(k) => (*ctm, k, String::new()),
            None => (Matrix::IDENTITY, 1.0, format!(" transform=\"{}\"", matrix(ctm))),
        };
        let mut s = String::from("<path d=\"");
        path_data(&mut s, p, &m, if place.is_empty() { 3 } else { 5 });
        let _ = write!(s, "\" fill=\"none\" stroke=\"{}\"{}{place}{}/>", color(c), pen(stroke, k), opacity(ps.alpha));
        self.put(ps.blend, &s);
    }

    fn clip_path(&mut self, p: &Path, even_odd: bool, ctm: &Matrix) {
        let mut s = String::from("<path d=\"");
        path_data(&mut s, p, ctm, 3);
        s.push_str(if even_odd { "\" clip-rule=\"evenodd\"/>" } else { "\"/>" });
        let area = if p.is_empty() { Rect::new(0.0, 0.0, 0.0, 0.0) } else { p.transformed_bounds(ctm) };
        self.clip(&s, area);
    }

    fn clip_stroke_path(&mut self, p: &Path, stroke: &StrokeState, ctm: &Matrix) {
        self.begin_softmask(Rect::INFINITE, true, [0.0; 3]);
        self.stroke_path(p, stroke, ctm, &PaintState::solid([255; 3]));
        self.end_softmask(None);
    }

    fn fill_text(&mut self, run: &TextRun, ps: &PaintState) {
        let Paint::Solid(c) = ps.paint else { return };
        if ps.alpha > 0.0 {
            self.show(run, &format!(" fill=\"{}\"", color(c)), ps);
        }
    }

    fn stroke_text(&mut self, run: &TextRun, stroke: &StrokeState, ctm: &Matrix, ps: &PaintState) {
        let Paint::Solid(c) = ps.paint else { return };
        if ps.alpha > 0.0 {
            let d = Self::outlines(std::slice::from_ref(run)).0;
            self.put(ps.blend, &format!("<path d=\"{d}\" fill=\"none\" stroke=\"{}\"{}{}/>", color(c), pen(stroke, ctm.expansion()), opacity(ps.alpha)));
        }
    }

    fn clip_text(&mut self, runs: &[TextRun]) {
        let (d, area) = Self::outlines(runs);
        self.clip(&format!("<path d=\"{d}\"/>"), area);
    }

    fn fill_image(&mut self, img: &Image, ctm: &Matrix, alpha: f32, blend: BlendMode) {
        if img.w == 0 || img.h == 0 || !ctm.is_finite() {
            return;
        }
        let n = self.image(img, [0; 3]);
        self.put(blend, &format!("<use href=\"#i{n}\" transform=\"{}\"{}{}/>", Self::place(ctm), blocks(img, ctm), opacity(alpha)));
    }

    fn fill_image_file(&mut self, data: &[u8], ctm: &Matrix, alpha: f32) -> bool {
        let Some(href) = kept(data) else { return false };
        self.put(BlendMode::Normal, &format!("<image width=\"1\" height=\"1\" preserveAspectRatio=\"none\" transform=\"{}\"{} href=\"{href}\"/>", Self::place(ctm), opacity(alpha)));
        true
    }

    fn keeps_image_files(&self) -> bool {
        true
    }

    fn fill_image_mask(&mut self, img: &Image, ctm: &Matrix, ps: &PaintState) {
        let Paint::Solid(c) = ps.paint else { return };
        if img.w == 0 || img.h == 0 || !ctm.is_finite() {
            return;
        }
        let n = self.image(img, c);
        self.put(ps.blend, &format!("<use href=\"#i{n}\" transform=\"{}\"{}{}/>", Self::place(ctm), blocks(img, ctm), opacity(ps.alpha)));
    }

    fn clip_image_mask(&mut self, img: &Image, ctm: &Matrix) {
        self.begin_softmask(ctm.transform_rect(&Rect::new(0.0, 0.0, 1.0, 1.0)), true, [0.0; 3]);
        self.fill_image(&Image { gray: true, file: None, ..img.clone() }, ctm, 1.0, BlendMode::Normal);
        self.end_softmask(None);
    }

    fn fill_shade(&mut self, shade: &Shading, ctm: &Matrix, alpha: f32, blend: BlendMode) {
        let area = shade.bbox.map_or(self.area(), |b| ctm.transform_rect(&b).intersect(&self.area())).intersect(&self.page);
        if area.is_empty() {
            return;
        }
        if let Some(n) = self.gradient(shade, ctm) {
            let at = self.rect(&area);
            return self.put(blend, &format!("<rect {at} fill=\"url(#s{n})\"{}/>", opacity(alpha)));
        }
        // Two pixels to the point.
        let grid = IRect::new((area.x0 * 2.0).floor() as i32, (area.y0 * 2.0).floor() as i32, (area.x1 * 2.0).ceil() as i32, (area.y1 * 2.0).ceil() as i32);
        let mut dev = DrawDevice::new(Pixmap::filled(grid, 4, true, 0), None);
        dev.fill_shade(shade, &ctm.concat(&Matrix::scale(2.0, 2.0)), 1.0, BlendMode::Normal);
        let p = dev.finish();
        let png = encode_png(p.w as u32, p.h as u32, 4, &p.to_rgba(), 6);
        let at = self.rect(&Rect::new(grid.x0 as f32 / 2.0, grid.y0 as f32 / 2.0, grid.x1 as f32 / 2.0, grid.y1 as f32 / 2.0));
        self.put(blend, &format!("<image {at} preserveAspectRatio=\"none\"{} href=\"data:image/png;base64,{}\"/>", opacity(alpha), base64_encode(&png)));
    }

    fn pop_clip(&mut self) {
        if self.open.len() > 1 && self.open.last().is_some_and(|o| !o.group) {
            self.open.pop();
        }
    }

    fn begin_softmask(&mut self, area: Rect, luminosity: bool, backdrop: [f32; 3]) {
        let area = if area.is_infinite() { self.area() } else { area.intersect(&self.area()) };
        self.masks.push(Mask { outer: std::mem::take(&mut self.body), wrapped: self.wrapped.take(), area, luminosity, backdrop });
        self.open.push(Open { clip: None, mask: None, area, group: true });
    }

    fn end_softmask(&mut self, transfer: Option<&dyn Fn(f32) -> f32>) {
        let Some(m) = self.masks.pop() else { return };
        self.unwrap();
        while self.open.pop().is_some_and(|o| !o.group) {}
        let mut inside = std::mem::replace(&mut self.body, m.outer);
        self.wrapped = m.wrapped;
        let at = self.rect(&m.area);
        if m.luminosity && m.backdrop != [0.0; 3] {
            inside = format!("<rect {at} fill=\"{}\"/>\n{inside}", color(m.backdrop.map(|v| (v.clamp(0.0, 1.0) * 255.0 + 0.5) as u8)));
        }
        let n = self.name();
        if let Some(f) = transfer {
            let table: Vec<String> = (0..=32).map(|i| Num(f(i as f32 / 32.0), 3).to_string()).collect();
            let channels = if m.luminosity { "RGB" } else { "A" };
            let _ = write!(self.defs, "<filter id=\"t{n}\" filterUnits=\"userSpaceOnUse\" {at} color-interpolation-filters=\"sRGB\"><feComponentTransfer>");
            for c in channels.chars() {
                let _ = write!(self.defs, "<feFunc{c} type=\"table\" tableValues=\"{}\"/>", table.join(" "));
            }
            self.defs.push_str("</feComponentTransfer></filter>\n");
            // What is nowhere painted is black, and is to be turned, too.
            inside = format!("<g filter=\"url(#t{n})\">{}{inside}</g>", if m.luminosity { format!("<rect {at}/>") } else { String::new() });
        }
        let (clip, before) = self.open.last().map_or((None, None), |o| (o.clip, o.mask));
        if let Some(b) = before {
            inside = format!("<g mask=\"url(#m{b})\">{inside}</g>");
        }
        let kind = if m.luminosity { "luminance" } else { "alpha" };
        let _ = writeln!(self.defs, "<mask id=\"m{n}\" maskUnits=\"userSpaceOnUse\" {at} style=\"mask-type:{kind}\">\n{inside}</mask>");
        self.enter(clip, Some(n), m.area);
    }

    fn begin_group(&mut self, area: Rect, isolated: bool, _knockout: bool, blend: BlendMode, alpha: f32) {
        let mut style = String::new();
        if isolated {
            style.push_str("isolation:isolate;");
        }
        if let Some(b) = blend_name(blend) {
            let _ = write!(style, "mix-blend-mode:{b};");
        }
        self.unwrap();
        let g = self.through();
        self.body.push_str(&g);
        if !style.is_empty() {
            let _ = write!(self.body, " style=\"{style}\"");
        }
        self.body.push_str(&opacity(alpha));
        self.body.push_str(">\n");
        self.enter(None, None, area);
        if let Some(o) = self.open.last_mut() {
            o.group = true;
        }
    }

    fn end_group(&mut self) {
        self.unwrap();
        while self.open.len() > 1 && self.open.pop().is_some_and(|o| !o.group) {}
        self.body.push_str("</g>\n");
    }

    fn pixel_space(&self) -> Matrix {
        Matrix::scale(3.0, 3.0)
    }

    fn clip_bounds(&self) -> Rect {
        self.area()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::RenderOptions;

    /// Drawn again from the SVG, pages look as they did.
    #[test]
    fn the_same_again() {
        let there = concat!(env!("CARGO_MANIFEST_DIR"), "/../../tests/gen/");
        for name in ["paths", "patterns", "shading", "transparency", "images", "text"] {
            let Ok(doc) = AnyDocument::open(format!("{there}{name}.pdf")) else { continue };
            let svg = page(&doc, 0).unwrap();
            let again = AnyDocument::from_bytes(svg.into_bytes(), "svg").unwrap();
            let (a, b) = (doc.render(0, &RenderOptions::default()).unwrap(), again.render(0, &RenderOptions { zoom: 0.75, ..Default::default() }).unwrap());
            assert_eq!((a.w, a.h), (b.w, b.h), "{name}");
            let off = a.data.iter().zip(&b.data).map(|(a, b)| a.abs_diff(*b) as f32).sum::<f32>() / a.data.len() as f32;
            assert!(off < 2.5, "{name}: {off}");
        }
    }

    #[test]
    fn numbers() {
        let n = |v, d| Num(v, d).to_string();
        assert_eq!((n(1.50, 3), n(-0.0001, 3), n(100.0, 0), n(f32::NAN, 2), n(10.0, 2)), ("1.5".into(), "0".into(), "100".into(), "0".into(), "10".into()));
    }
}
