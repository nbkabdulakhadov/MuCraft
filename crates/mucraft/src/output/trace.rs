//! What a page tells a device to do, as XML: to see what is in it, and in
//! which order.

use crate::formats::AnyDocument;
use crate::geom::{Matrix, Rect};
use crate::raster::path::{Path, Verb};
use crate::raster::pixmap::BlendMode;
use crate::raster::stroke::StrokeState;
use crate::render::device::{Device, Paint, PaintState, TextRun};
use crate::render::image::Image;
use crate::render::shading::{ShadeKind, Shading};
use crate::text::page::escaped;
use std::fmt::Write;

/// The calls that draw a page.
pub fn page(doc: &AnyDocument, page: usize) -> crate::error::Result<String> {
    let (w, h) = doc.page_size(page);
    let mut t = Trace { out: format!("<page number=\"{}\" mediabox=\"0 0 {w} {h}\">\n", page + 1), depth: 1 };
    doc.run_page(page, &mut t)?;
    Ok(t.out + "</page>\n")
}

struct Trace {
    out: String,
    depth: usize,
}

fn matrix(m: &Matrix) -> String {
    format!("{} {} {} {} {} {}", m.a, m.b, m.c, m.d, m.e, m.f)
}

fn rect(r: &Rect) -> String {
    if r.is_infinite() { "infinite".into() } else { format!("{} {} {} {}", r.x0, r.y0, r.x1, r.y1) }
}

fn paint(ps: &PaintState) -> String {
    let mut s = match &ps.paint {
        Paint::Solid([r, g, b]) => format!(" color=\"#{r:02x}{g:02x}{b:02x}\""),
        Paint::Shading(..) => " color=\"shading\"".into(),
    };
    s += &effects(ps.alpha, ps.blend);
    if let Some(i) = &ps.ink {
        let _ = write!(s, " inks=\"{:?}\"", i.replace);
    }
    s
}

fn effects(alpha: f32, blend: BlendMode) -> String {
    let mut s = String::new();
    if alpha < 1.0 {
        let _ = write!(s, " alpha=\"{alpha}\"");
    }
    if blend != BlendMode::Normal {
        let _ = write!(s, " blendmode=\"{blend:?}\"");
    }
    s
}

fn pen(s: &StrokeState) -> String {
    let mut o = format!(" linewidth=\"{}\" miterlimit=\"{}\" linecap=\"{:?}\" linejoin=\"{:?}\"", s.width, s.miter_limit, s.cap, s.join);
    if !s.dash.is_empty() {
        let d: Vec<String> = s.dash.iter().map(|v| v.to_string()).collect();
        let _ = write!(o, " dash=\"{}\" dashphase=\"{}\"", d.join(" "), s.dash_phase);
    }
    o
}

impl Trace {
    fn line(&mut self, s: &str) {
        let _ = writeln!(self.out, "{:1$}{s}", "", self.depth * 2);
    }

    /// An element with a path in it.
    fn path(&mut self, name: &str, attributes: &str, p: &Path, ctm: &Matrix) {
        self.line(&format!("<{name}{attributes} transform=\"{}\">", matrix(ctm)));
        self.depth += 1;
        let mut i = 0;
        for v in &p.verbs {
            let (n, name) = match v {
                Verb::Move => (1, "moveto"),
                Verb::Line => (1, "lineto"),
                Verb::Quad => (2, "quadto"),
                Verb::Cubic => (3, "curveto"),
                Verb::Close => (0, "closepath"),
            };
            let at: Vec<String> = p.pts[i..i + n].iter().map(|p| format!("{} {}", p.x, p.y)).collect();
            i += n;
            self.line(&if n == 0 { format!("<{name}/>") } else { format!("<{name} to=\"{}\"/>", at.join(", ")) });
        }
        self.depth -= 1;
        self.line(&format!("</{name}>"));
    }

    fn text(&mut self, name: &str, attributes: &str, run: &TextRun) {
        self.line(&format!("<{name}{attributes} font=\"{}\" wmode=\"{}\">", escaped(&run.font.name), run.wmode));
        self.depth += 1;
        for g in &run.glyphs {
            let text = run.font.unicode(g.code, g.len as usize).map_or(String::new(), |t| format!(" unicode=\"{}\"", escaped(&t)));
            self.line(&format!("<g{text} code=\"{}\" glyph=\"{}\" trm=\"{}\" adv=\"{}\"/>", g.code, g.gid, matrix(&g.trm), g.adv));
        }
        self.depth -= 1;
        self.line(&format!("</{name}>"));
    }

    fn image(&mut self, name: &str, attributes: &str, i: &Image, ctm: &Matrix) {
        self.line(&format!("<{name}{attributes} width=\"{}\" height=\"{}\" channels=\"{}\" transform=\"{}\"/>", i.w, i.h, i.n, matrix(ctm)));
    }

    fn open(&mut self, s: &str) {
        self.line(s);
        self.depth += 1;
    }

    fn close(&mut self, s: &str) {
        self.depth = self.depth.saturating_sub(1).max(1);
        self.line(s);
    }
}

fn winding(even_odd: bool) -> &'static str {
    if even_odd { " winding=\"eofill\"" } else { " winding=\"nonzero\"" }
}

impl Device for Trace {
    fn fill_path(&mut self, p: &Path, even_odd: bool, ctm: &Matrix, ps: &PaintState) {
        self.path("fill_path", &(winding(even_odd).to_string() + &paint(ps)), p, ctm);
    }
    fn stroke_path(&mut self, p: &Path, stroke: &StrokeState, ctm: &Matrix, ps: &PaintState) {
        self.path("stroke_path", &(pen(stroke) + &paint(ps)), p, ctm);
    }
    fn clip_path(&mut self, p: &Path, even_odd: bool, ctm: &Matrix) {
        self.path("clip_path", winding(even_odd), p, ctm);
    }
    fn clip_stroke_path(&mut self, p: &Path, stroke: &StrokeState, ctm: &Matrix) {
        self.path("clip_stroke_path", &pen(stroke), p, ctm);
    }
    fn fill_text(&mut self, run: &TextRun, ps: &PaintState) {
        self.text("fill_text", &paint(ps), run);
    }
    fn fill_text_bold(&mut self, run: &TextRun, extra: f32, ps: &PaintState) {
        self.text("fill_text", &(format!(" embolden=\"{extra}\"") + &paint(ps)), run);
    }
    fn stroke_text(&mut self, run: &TextRun, stroke: &StrokeState, _: &Matrix, ps: &PaintState) {
        self.text("stroke_text", &(pen(stroke) + &paint(ps)), run);
    }
    fn clip_text(&mut self, runs: &[TextRun]) {
        self.open("<clip_text>");
        runs.iter().for_each(|r| self.text("text", "", r));
        self.close("</clip_text>");
    }
    fn ignore_text(&mut self, run: &TextRun) {
        self.text("ignore_text", "", run);
    }
    fn fill_image(&mut self, img: &Image, ctm: &Matrix, alpha: f32, blend: BlendMode) {
        self.image("fill_image", &effects(alpha, blend), img, ctm);
    }
    fn fill_image_mask(&mut self, img: &Image, ctm: &Matrix, ps: &PaintState) {
        self.image("fill_image_mask", &paint(ps), img, ctm);
    }
    fn clip_image_mask(&mut self, img: &Image, ctm: &Matrix) {
        self.image("clip_image_mask", "", img, ctm);
    }
    fn fill_shade(&mut self, s: &Shading, ctm: &Matrix, alpha: f32, blend: BlendMode) {
        let kind = match &s.kind {
            ShadeKind::Function { .. } => "function".to_string(),
            ShadeKind::Axial { coords, extend } => format!("linear\" coords=\"{coords:?}\" extend=\"{} {}", extend.0, extend.1),
            ShadeKind::Radial { coords, extend } => format!("radial\" coords=\"{coords:?}\" extend=\"{} {}", extend.0, extend.1),
            ShadeKind::Mesh { tris } => format!("mesh\" triangles=\"{}", tris.len()),
        };
        self.line(&format!("<fill_shade type=\"{kind}\"{} transform=\"{}\"/>", effects(alpha, blend), matrix(ctm)));
    }
    fn pop_clip(&mut self) {
        self.line("<pop_clip/>");
    }
    fn begin_softmask(&mut self, area: Rect, luminosity: bool, backdrop: [f32; 3]) {
        self.open(&format!("<mask area=\"{}\" type=\"{}\" backdrop=\"{backdrop:?}\">", rect(&area), if luminosity { "luminosity" } else { "alpha" }));
    }
    fn end_softmask(&mut self, transfer: Option<&dyn Fn(f32) -> f32>) {
        self.close(if transfer.is_some() { "</mask><!-- with a transfer function -->" } else { "</mask>" });
    }
    fn begin_group(&mut self, area: Rect, isolated: bool, knockout: bool, blend: BlendMode, alpha: f32) {
        self.open(&format!("<group area=\"{}\" isolated=\"{}\" knockout=\"{}\"{}>", rect(&area), isolated as u8, knockout as u8, effects(alpha, blend)));
    }
    fn end_group(&mut self) {
        self.close("</group>");
    }
}
