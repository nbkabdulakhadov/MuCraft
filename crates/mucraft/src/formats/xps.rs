//! XPS (OpenXPS / Microsoft XPS) documents: package structure, FixedPage
//! markup (Canvas, Path, Glyphs), geometry mini-language and
//! PathGeometry, solid/gradient/image brushes, transforms, clips, opacity,
//! static resources, and embedded (optionally obfuscated) fonts.

use super::svg::parse_path;
use super::xml::{self, Element};
use super::zip::{resolve_path, Zip};
use super::{image_doc::decode_image_file, PagedDocument, TextFont};
use crate::error::{Error, Result};
use crate::geom::Matrix;
use crate::raster::path::Path;
use crate::raster::pixmap::BlendMode;
use crate::raster::stroke::{LineCap, LineJoin, StrokeState};
use crate::render::device::{Device, GlyphPos, Paint, PaintState, TextRun};
use crate::render::font::FontProgram;
use crate::render::image::Image;
use crate::render::shading::{ShadeKind, Shading};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

struct PageRef {
    path: String,
    w: f32,
    h: f32,
}

pub struct XpsDocument {
    zip: Zip,
    pages: Vec<PageRef>,
    fonts: Mutex<HashMap<String, Option<Arc<TextFont>>>>,
    images: Mutex<HashMap<String, Option<Arc<Image>>>>,
}

const UNIT: f32 = 0.75; // 1/96 inch -> points

fn read_xml(z: &Zip, path: &str) -> Option<Element> {
    let d = z.read_name(path)?;
    xml::parse(&xml::decode_text(&d))
}

fn nums(s: &str) -> Vec<f32> {
    s.split(|c: char| c == ',' || c.is_whitespace()).filter(|t| !t.is_empty()).filter_map(|t| t.parse().ok()).collect()
}

fn matrix_attr(s: &str) -> Matrix {
    let v = nums(s);
    if v.len() >= 6 {
        Matrix::new(v[0], v[1], v[2], v[3], v[4], v[5])
    } else {
        Matrix::IDENTITY
    }
}

/// Parses "#AARRGGBB", "#RRGGBB" or "sc#a,r,g,b" (scRGB, linear).
fn parse_color(s: &str) -> Option<([u8; 3], f32)> {
    let s = s.trim();
    if let Some(h) = s.strip_prefix('#') {
        let v = u32::from_str_radix(h, 16).ok()?;
        return Some(match h.len() {
            8 => ([(v >> 16) as u8, (v >> 8) as u8, v as u8], (v >> 24) as f32 / 255.0),
            6 => ([(v >> 16) as u8, (v >> 8) as u8, v as u8], 1.0),
            _ => return None,
        });
    }
    if let Some(sc) = s.strip_prefix("sc#") {
        let v = nums(sc);
        let g = |x: f32| {
            let x = x.clamp(0.0, 1.0);
            let e = if x <= 0.003_130_8 { 12.92 * x } else { 1.055 * x.powf(1.0 / 2.4) - 0.055 };
            (e * 255.0 + 0.5) as u8
        };
        return Some(match v.len() {
            4 => ([g(v[1]), g(v[2]), g(v[3])], v[0]),
            3 => ([g(v[0]), g(v[1]), g(v[2])], 1.0),
            _ => return None,
        });
    }
    None
}

/// Undoes font obfuscation (OPC/XPS): XOR of the first 32 bytes with the
/// GUID in the part name.
fn deobfuscate(name: &str, data: &mut [u8]) {
    let base = name.rsplit('/').next().unwrap_or(name);
    let hex: Vec<u8> = base.split('.').next().unwrap_or("").bytes().filter(|c| c.is_ascii_hexdigit()).collect();
    if hex.len() != 32 {
        return;
    }
    let bytes: Vec<u8> = hex.chunks(2).map(|p| u8::from_str_radix(std::str::from_utf8(p).unwrap_or("00"), 16).unwrap_or(0)).collect();
    // The GUID's bytes in their string order, applied in reverse.
    let key: Vec<u8> = (0..16).map(|i| bytes[15 - i]).collect();
    for i in 0..32.min(data.len()) {
        data[i] ^= key[i % 16];
    }
}

struct Ctx<'a> {
    dev: &'a mut dyn Device,
    page_path: String,
    resources: Vec<HashMap<String, Element>>,
    text: &'a mut String,
    /// Nesting of visual brushes (a visual may use visual brushes).
    brush_depth: u32,
}

impl XpsDocument {
    pub fn open(zip: Zip) -> Result<Box<dyn PagedDocument>> {
        // Find the fixed document sequence.
        let mut seq = None;
        if let Some(rels) = read_xml(&zip, "_rels/.rels") {
            for r in rels.elements() {
                if r.attr("Type").map(|t| t.ends_with("fixedrepresentation")).unwrap_or(false) {
                    seq = r.attr("Target").map(|t| resolve_path("", t));
                }
            }
        }
        let seq = seq.or_else(|| zip.entries.iter().find(|e| e.name.ends_with(".fdseq")).map(|e| e.name.clone())).ok_or_else(|| Error::Syntax("no XPS document sequence".into()))?;
        let seq_xml = read_xml(&zip, &seq).ok_or_else(|| Error::Syntax("bad .fdseq".into()))?;
        let mut pages = Vec::new();
        for dref in seq_xml.elements().filter(|e| e.tag() == "DocumentReference") {
            let Some(src) = dref.attr("Source") else { continue };
            let doc_path = resolve_path(&seq, src);
            let Some(doc) = read_xml(&zip, &doc_path) else { continue };
            for pc in doc.elements().filter(|e| e.tag() == "PageContent") {
                let Some(ps) = pc.attr("Source") else { continue };
                let path = resolve_path(&doc_path, ps);
                let w = pc.attr("Width").and_then(|v| v.parse::<f32>().ok());
                let h = pc.attr("Height").and_then(|v| v.parse::<f32>().ok());
                let (w, h) = match (w, h) {
                    (Some(w), Some(h)) => (w, h),
                    _ => {
                        let fp = read_xml(&zip, &path);
                        let g = |a: &str| fp.as_ref().and_then(|e| e.attr(a)).and_then(|v| v.parse::<f32>().ok());
                        (g("Width").unwrap_or(816.0), g("Height").unwrap_or(1056.0))
                    }
                };
                pages.push(PageRef { path, w: w * UNIT, h: h * UNIT });
            }
        }
        if pages.is_empty() {
            return Err(Error::Syntax("XPS document has no pages".into()));
        }
        Ok(Box::new(XpsDocument { zip, pages, fonts: Mutex::new(HashMap::new()), images: Mutex::new(HashMap::new()) }))
    }

    fn font(&self, path: &str) -> Option<Arc<TextFont>> {
        if let Some(f) = self.fonts.lock().unwrap().get(path) {
            return f.clone();
        }
        let f = self.zip.read_name(path).and_then(|mut d| {
            let lower = path.to_ascii_lowercase();
            if lower.ends_with(".odttf") || lower.contains("obfuscated") {
                deobfuscate(path, &mut d);
            }
            FontProgram::from_file_bytes(d).map(|p| Arc::new(TextFont::new(Arc::new(p))))
        });
        self.fonts.lock().unwrap().insert(path.to_string(), f.clone());
        f
    }

    fn image(&self, path: &str) -> Option<Arc<Image>> {
        if let Some(i) = self.images.lock().unwrap().get(path) {
            return i.clone();
        }
        let img = self.zip.read_name(path).and_then(|d| decode_image_file(&d)).map(Arc::new);
        self.images.lock().unwrap().insert(path.to_string(), img.clone());
        img
    }

    fn lookup<'e>(&self, ctx: &'e Ctx<'_>, key: &str) -> Option<&'e Element> {
        ctx.resources.iter().rev().find_map(|r| r.get(key))
    }

    /// Resolves an attribute or property element value (handles
    /// `{StaticResource key}`).
    fn prop(&self, ctx: &Ctx<'_>, e: &Element, name: &str) -> Option<PropVal> {
        let tag = e.tag().to_string();
        if let Some(v) = e.attr(name) {
            if let Some(k) = v.trim().strip_prefix("{StaticResource ").and_then(|r| r.strip_suffix('}')) {
                return self.lookup(ctx, k.trim()).map(|x| PropVal::Elem(x.clone()));
            }
            return Some(PropVal::Str(v.to_string()));
        }
        let pname = format!("{tag}.{name}");
        e.elements().find(|c| c.tag() == pname).and_then(|c| c.elements().next()).map(|x| PropVal::Elem(x.clone()))
    }

    fn geometry(&self, ctx: &Ctx<'_>, v: &PropVal) -> Option<(Path, bool)> {
        match v {
            PropVal::Str(s) => Some(parse_geometry_string(s)),
            PropVal::Elem(g) => {
                let mut path = Path::new();
                let mut eo = true;
                if g.tag() == "PathGeometry" {
                    if g.attr("FillRule") == Some("NonZero") {
                        eo = false;
                    }
                    if let Some(f) = g.attr("Figures") {
                        let (p, e2) = parse_geometry_string(f);
                        path.append(&p);
                        if f.trim_start().starts_with('F') {
                            eo = e2;
                        }
                    }
                    for fig in g.elements().filter(|c| c.tag() == "PathFigure") {
                        let sp = nums(fig.attr("StartPoint").unwrap_or("0,0"));
                        let (mut cx, mut cy) = (sp.first().copied().unwrap_or(0.0), sp.get(1).copied().unwrap_or(0.0));
                        path.move_to(cx, cy);
                        for seg in fig.elements() {
                            let pts = nums(seg.attr("Points").or_else(|| seg.attr("Point")).unwrap_or(""));
                            match seg.tag() {
                                "PolyLineSegment" => {
                                    for p in pts.chunks_exact(2) {
                                        path.line_to(p[0], p[1]);
                                        cx = p[0];
                                        cy = p[1];
                                    }
                                }
                                "PolyBezierSegment" => {
                                    for p in pts.chunks_exact(6) {
                                        path.curve_to(p[0], p[1], p[2], p[3], p[4], p[5]);
                                        cx = p[4];
                                        cy = p[5];
                                    }
                                }
                                "PolyQuadraticBezierSegment" => {
                                    for p in pts.chunks_exact(4) {
                                        path.quad_to(p[0], p[1], p[2], p[3]);
                                        cx = p[2];
                                        cy = p[3];
                                    }
                                }
                                "ArcSegment" => {
                                    let size = nums(seg.attr("Size").unwrap_or("0,0"));
                                    let rot = seg.attr("RotationAngle").and_then(|v| v.parse::<f32>().ok()).unwrap_or(0.0);
                                    let large = seg.attr("IsLargeArc") == Some("true");
                                    let sweep = seg.attr("SweepDirection") == Some("Clockwise");
                                    if pts.len() >= 2 && size.len() >= 2 {
                                        let d = format!("M{cx},{cy} A{},{} {} {} {} {},{}", size[0], size[1], rot, large as u8, sweep as u8, pts[0], pts[1]);
                                        let arc = parse_path(&d);
                                        // Drop the leading move.
                                        let mut it = Path::new();
                                        it.verbs = arc.verbs[1..].to_vec();
                                        it.pts = arc.pts[1..].to_vec();
                                        path.append(&it);
                                        cx = pts[0];
                                        cy = pts[1];
                                    }
                                }
                                _ => {}
                            }
                        }
                        if fig.attr("IsClosed") == Some("true") {
                            path.close();
                        }
                    }
                    if let Some(t) = g.attr("Transform") {
                        path.transform(&matrix_attr(t));
                    }
                }
                let _ = ctx;
                Some((path, eo))
            }
        }
    }

    fn transform(&self, ctx: &Ctx<'_>, e: &Element) -> Matrix {
        match self.prop(ctx, e, "RenderTransform") {
            Some(PropVal::Str(s)) => matrix_attr(&s),
            Some(PropVal::Elem(m)) => m.attr("Matrix").map(matrix_attr).unwrap_or_default(),
            None => Matrix::IDENTITY,
        }
    }

    /// Paints `path` (user space, transformed by `ctm`) with a brush.
    fn fill_brush(&self, ctx: &mut Ctx<'_>, brush: &PropVal, path: &Path, eo: bool, ctm: &Matrix, opacity: f32) {
        match brush {
            PropVal::Str(s) => {
                if let Some((rgb, a)) = parse_color(s) {
                    ctx.dev.fill_path(path, eo, ctm, &PaintState { paint: Paint::Solid(rgb), alpha: a * opacity, blend: BlendMode::Normal, ink: None });
                }
            }
            PropVal::Elem(b) => {
                let bo = b.attr("Opacity").and_then(|v| v.parse::<f32>().ok()).unwrap_or(1.0) * opacity;
                match b.tag() {
                    "SolidColorBrush" => {
                        if let Some((rgb, a)) = b.attr("Color").and_then(parse_color) {
                            ctx.dev.fill_path(path, eo, ctm, &PaintState { paint: Paint::Solid(rgb), alpha: a * bo, blend: BlendMode::Normal, ink: None });
                        }
                    }
                    "LinearGradientBrush" | "RadialGradientBrush" => {
                        let mut stops: Vec<(f32, [u8; 3])> = b
                            .find("GradientStopCollection")
                            .map(|c| c.elements().filter_map(|s| Some((s.attr("Offset")?.parse::<f32>().ok()?.clamp(0.0, 1.0), parse_color(s.attr("Color")?)?.0))).collect())
                            .unwrap_or_default();
                        if stops.is_empty() {
                            return;
                        }
                        stops.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));
                        let lut: Vec<[u8; 3]> = (0..256)
                            .map(|i| {
                                let t = i as f32 / 255.0;
                                match stops.iter().position(|s| s.0 >= t) {
                                    Some(0) => stops[0].1,
                                    None => stops.last().unwrap().1,
                                    Some(j) => {
                                        let (a, c) = (stops[j - 1], stops[j]);
                                        let f = if c.0 > a.0 { (t - a.0) / (c.0 - a.0) } else { 0.0 };
                                        [0, 1, 2].map(|k| (a.1[k] as f32 + (c.1[k] as f32 - a.1[k] as f32) * f) as u8)
                                    }
                                }
                            })
                            .collect();
                        let kind = if b.tag() == "LinearGradientBrush" {
                            let s = nums(b.attr("StartPoint").unwrap_or("0,0"));
                            let e = nums(b.attr("EndPoint").unwrap_or("1,0"));
                            ShadeKind::Axial { coords: [s[0], s[1], e[0], e[1]], extend: (true, true) }
                        } else {
                            let c = nums(b.attr("Center").unwrap_or("0,0"));
                            let o = nums(b.attr("GradientOrigin").unwrap_or("0,0"));
                            let rx = b.attr("RadiusX").and_then(|v| v.parse::<f32>().ok()).unwrap_or(1.0);
                            let ry = b.attr("RadiusY").and_then(|v| v.parse::<f32>().ok()).unwrap_or(rx);
                            // Elliptical radius via a scale about the centre.
                            let _ = ry;
                            ShadeKind::Radial { coords: [o[0], o[1], 0.0, c[0], c[1], rx], extend: (true, true) }
                        };
                        let mut gm = self.brush_transform(b);
                        if b.tag() == "RadialGradientBrush" {
                            let c = nums(b.attr("Center").unwrap_or("0,0"));
                            let rx = b.attr("RadiusX").and_then(|v| v.parse::<f32>().ok()).unwrap_or(1.0);
                            let ry = b.attr("RadiusY").and_then(|v| v.parse::<f32>().ok()).unwrap_or(rx);
                            if rx > 0.0 && (ry - rx).abs() > 1e-6 {
                                let sy = ry / rx;
                                gm = Matrix::translate(-c[0], -c[1]).concat(&Matrix::scale(1.0, sy)).concat(&Matrix::translate(c[0], c[1])).concat(&gm);
                            }
                        }
                        let sh = Shading::from_lut(kind, lut);
                        ctx.dev.clip_path(path, eo, ctm);
                        ctx.dev.fill_shade(&sh, &gm.concat(ctm), bo, BlendMode::Normal);
                        ctx.dev.pop_clip();
                    }
                    "ImageBrush" => {
                        let Some(src) = b.attr("ImageSource") else { return };
                        let ip = resolve_path(&ctx.page_path, src.trim_start_matches("{ColorConvertedBitmap ").split_whitespace().next().unwrap_or(src));
                        let Some(img) = self.image(&ip) else { return };
                        let vb = nums(b.attr("Viewbox").unwrap_or("0,0,1,1"));
                        let vp = nums(b.attr("Viewport").unwrap_or("0,0,1,1"));
                        if vb.len() < 4 || vp.len() < 4 || vb[2] == 0.0 || vb[3] == 0.0 {
                            return;
                        }
                        // Viewbox is in image units (1/96 in at 96 dpi = pixels here).
                        let (iw, ih) = (img.w as f32, img.h as f32);
                        let (vbx, vby, vbw, vbh) = if b.attr("ViewboxUnits") == Some("RelativeToBoundingBox") { (vb[0] * iw, vb[1] * ih, vb[2] * iw, vb[3] * ih) } else { (vb[0], vb[1], vb[2], vb[3]) };
                        let bt = self.brush_transform(b);
                        // Image unit square -> image pixels -> viewport.
                        let sx = vp[2] / vbw;
                        let sy = vp[3] / vbh;
                        let img_to_user = Matrix::new(iw * sx, 0.0, 0.0, -ih * sy, vp[0] - vbx * sx, vp[1] - vby * sy + ih * sy);
                        ctx.dev.clip_path(path, eo, ctm);
                        for tm in tiles(b, &vp, path, &bt) {
                            ctx.dev.fill_image(&img, &img_to_user.concat(&tm).concat(&bt).concat(ctm), bo, BlendMode::Normal);
                        }
                        ctx.dev.pop_clip();
                    }
                    "VisualBrush" => {
                        if ctx.brush_depth > 8 {
                            return;
                        }
                        let Some(PropVal::Elem(visual)) = self.prop(ctx, b, "Visual") else { return };
                        let vb = nums(b.attr("Viewbox").unwrap_or("0,0,1,1"));
                        let vp = nums(b.attr("Viewport").unwrap_or("0,0,1,1"));
                        if vb.len() < 4 || vp.len() < 4 || vb[2] <= 0.0 || vb[3] <= 0.0 {
                            return;
                        }
                        let bt = self.brush_transform(b);
                        // Viewbox (visual coordinates) -> viewport.
                        let (sx, sy) = (vp[2] / vb[2], vp[3] / vb[3]);
                        let vis_to_user = Matrix::new(sx, 0.0, 0.0, sy, vp[0] - vb[0] * sx, vp[1] - vb[1] * sy);
                        ctx.dev.clip_path(path, eo, ctm);
                        let group = bo < 1.0;
                        if group {
                            let area = ctm.transform_rect(&path.bounds());
                            ctx.dev.begin_group(area, true, false, BlendMode::Normal, bo);
                        }
                        ctx.brush_depth += 1;
                        for tm in tiles(b, &vp, path, &bt) {
                            // Each tile shows only its viewport.
                            let tile_ctm = tm.concat(&bt).concat(ctm);
                            let mut cell = Path::new();
                            cell.rect(vp[0], vp[1], vp[2], vp[3]);
                            ctx.dev.clip_path(&cell, false, &tile_ctm);
                            self.element(ctx, &visual, &vis_to_user.concat(&tile_ctm), 1.0, ctx.brush_depth * 8);
                            ctx.dev.pop_clip();
                        }
                        ctx.brush_depth -= 1;
                        if group {
                            ctx.dev.end_group();
                        }
                        ctx.dev.pop_clip();
                    }
                    _ => {}
                }
            }
        }
    }

    fn brush_transform(&self, b: &Element) -> Matrix {
        if let Some(t) = b.attr("Transform") {
            return matrix_attr(t);
        }
        let pname = format!("{}.Transform", b.tag());
        b.elements().find(|c| c.tag() == pname).and_then(|c| c.elements().next()).and_then(|m| m.attr("Matrix")).map(matrix_attr).unwrap_or_default()
    }

    fn resources(&self, ctx: &mut Ctx<'_>, e: &Element) -> bool {
        let rname = format!("{}.Resources", e.tag());
        let Some(r) = e.elements().find(|c| c.tag() == rname) else { return false };
        let mut map = HashMap::new();
        for dict in r.elements().filter(|c| c.tag() == "ResourceDictionary") {
            if let Some(src) = dict.attr("Source") {
                let p = resolve_path(&ctx.page_path, src);
                if let Some(remote) = read_xml(&self.zip, &p) {
                    for item in remote.elements() {
                        if let Some(k) = item.attr("Key") {
                            map.insert(k.to_string(), item.clone());
                        }
                    }
                }
            }
            for item in dict.elements() {
                if let Some(k) = item.attr("Key") {
                    map.insert(k.to_string(), item.clone());
                }
            }
        }
        ctx.resources.push(map);
        true
    }

    fn element(&self, ctx: &mut Ctx<'_>, e: &Element, ctm: &Matrix, opacity: f32, depth: u32) {
        if depth > 64 {
            return;
        }
        let tag = e.tag();
        if tag.contains('.') {
            return; // property elements
        }
        let pushed = self.resources(ctx, e);
        let m = self.transform(ctx, e).concat(ctm);
        let op = opacity * e.attr("Opacity").and_then(|v| v.parse::<f32>().ok()).unwrap_or(1.0);
        let clip = self.prop(ctx, e, "Clip").and_then(|c| self.geometry(ctx, &c));
        if let Some((cp, eo)) = &clip {
            ctx.dev.clip_path(cp, *eo, &m);
        }
        match tag {
            "Canvas" | "FixedPage" => {
                for c in e.elements() {
                    self.element(ctx, c, &m, op, depth + 1);
                }
            }
            "Path" => {
                if let Some((path, eo)) = self.prop(ctx, e, "Data").and_then(|d| self.geometry(ctx, &d)) {
                    if let Some(fill) = self.prop(ctx, e, "Fill") {
                        self.fill_brush(ctx, &fill, &path, eo, &m, op);
                    }
                    if let Some(stroke) = self.prop(ctx, e, "Stroke") {
                        let mut st = StrokeState { width: e.attr("StrokeThickness").and_then(|v| v.parse().ok()).unwrap_or(1.0), ..Default::default() };
                        st.join = match e.attr("StrokeLineJoin") {
                            Some("Round") => LineJoin::Round,
                            Some("Bevel") => LineJoin::Bevel,
                            _ => LineJoin::Miter,
                        };
                        st.cap = match e.attr("StrokeStartLineCap") {
                            Some("Round") => LineCap::Round,
                            Some("Square") => LineCap::Square,
                            _ => LineCap::Butt,
                        };
                        st.miter_limit = e.attr("StrokeMiterLimit").and_then(|v| v.parse().ok()).unwrap_or(10.0);
                        if let Some(d) = e.attr("StrokeDashArray") {
                            st.dash = nums(d).iter().map(|v| v * st.width).collect();
                            st.dash_phase = e.attr("StrokeDashOffset").and_then(|v| v.parse::<f32>().ok()).unwrap_or(0.0) * st.width;
                        }
                        match &stroke {
                            PropVal::Str(s) => {
                                if let Some((rgb, a)) = parse_color(s) {
                                    ctx.dev.stroke_path(&path, &st, &m, &PaintState { paint: Paint::Solid(rgb), alpha: a * op, blend: BlendMode::Normal, ink: None });
                                }
                            }
                            PropVal::Elem(b) if b.tag() == "SolidColorBrush" => {
                                if let Some((rgb, a)) = b.attr("Color").and_then(parse_color) {
                                    ctx.dev.stroke_path(&path, &st, &m, &PaintState { paint: Paint::Solid(rgb), alpha: a * op, blend: BlendMode::Normal, ink: None });
                                }
                            }
                            PropVal::Elem(_) => {
                                // Gradient/image strokes: paint the brush through the stroke outline.
                                ctx.dev.clip_stroke_path(&path, &st, &m);
                                let bb = path.bounds();
                                let mut whole = Path::new();
                                let g = st.width;
                                whole.rect(bb.x0 - g, bb.y0 - g, bb.width() + 2.0 * g, bb.height() + 2.0 * g);
                                self.fill_brush(ctx, &stroke, &whole, false, &m, op);
                                ctx.dev.pop_clip();
                            }
                        }
                    }
                }
            }
            "Glyphs" => self.glyphs(ctx, e, &m, op),
            _ => {}
        }
        if clip.is_some() {
            ctx.dev.pop_clip();
        }
        if pushed {
            ctx.resources.pop();
        }
    }

    fn glyphs(&self, ctx: &mut Ctx<'_>, e: &Element, m: &Matrix, op: f32) {
        let Some(uri) = e.attr("FontUri") else { return };
        let fpath = resolve_path(&ctx.page_path, uri);
        let Some(font) = self.font(&fpath) else { return };
        let size = e.attr("FontRenderingEmSize").and_then(|v| v.parse::<f32>().ok()).unwrap_or(12.0);
        let mut x = e.attr("OriginX").and_then(|v| v.parse::<f32>().ok()).unwrap_or(0.0);
        let y = e.attr("OriginY").and_then(|v| v.parse::<f32>().ok()).unwrap_or(0.0);
        let text: Vec<char> = e.attr("UnicodeString").unwrap_or("").trim_start_matches("{}").chars().collect();
        let indices: Vec<&str> = e.attr("Indices").map(|s| s.split(';').collect()).unwrap_or_default();
        let fill = self.prop(ctx, e, "Fill");
        let (rgb, alpha) = match &fill {
            Some(PropVal::Str(s)) => parse_color(s).unwrap_or(([0, 0, 0], 1.0)),
            Some(PropVal::Elem(b)) => b.attr("Color").and_then(parse_color).unwrap_or(([0, 0, 0], 1.0)),
            None => return,
        };
        let ps = PaintState { paint: Paint::Solid(rgb), alpha: alpha * op, blend: BlendMode::Normal, ink: None };
        let sim_italic = e.attr("StyleSimulations").map(|s| s.contains("Italic")).unwrap_or(false);
        let n = text.len().max(indices.len());
        let mut run = TextRun { font: font.font.clone(), glyphs: Vec::new(), wmode: 0 };
        let mut ci = 0usize;
        for i in 0..n {
            let spec = indices.get(i).copied().unwrap_or("");
            // Cluster mapping "(n:m)" prefix.
            let spec = match spec.find(')') {
                Some(p) if spec.starts_with('(') => &spec[p + 1..],
                _ => spec,
            };
            let parts: Vec<&str> = spec.split(',').collect();
            let ch = text.get(ci).copied();
            ci += 1;
            let gid = parts.first().and_then(|g| g.trim().parse::<u32>().ok()).unwrap_or_else(|| ch.map(|c| font.gid(c)).unwrap_or(0));
            let adv = parts.get(1).and_then(|a| a.trim().parse::<f32>().ok()).map(|a| a / 100.0 * size).unwrap_or_else(|| font.advance(gid) * size);
            let uoff = parts.get(2).and_then(|a| a.trim().parse::<f32>().ok()).unwrap_or(0.0) / 100.0 * size;
            let voff = parts.get(3).and_then(|a| a.trim().parse::<f32>().ok()).unwrap_or(0.0) / 100.0 * size;
            // Italic simulation slants glyphs by about 20%.
            let shear = if sim_italic { 0.2 * size } else { 0.0 };
            let trm = Matrix::new(size, 0.0, shear, -size, x + uoff, y - voff).concat(m);
            run.glyphs.push(GlyphPos { code: ch.map_or(0, |c| c as u32), gid, len: 1, trm, adv: 0.0 });
            x += adv;
        }
        ctx.dev.fill_text(&run, &ps);
        ctx.text.extend(text.iter());
        ctx.text.push('\n');
    }
}

/// The tile transforms (in brush space) that cover `path` for a tiled
/// brush with viewport `vp`: the TileMode (None, Tile, FlipX, FlipY,
/// FlipXY) decides repetition and mirroring.
fn tiles(b: &Element, vp: &[f32], path: &Path, bt: &Matrix) -> Vec<Matrix> {
    let mode = b.attr("TileMode").unwrap_or("None");
    let (tw, th) = (vp[2], vp[3]);
    if mode == "None" || tw <= 0.01 || th <= 0.01 {
        return vec![Matrix::IDENTITY];
    }
    // The area to cover, in brush space.
    let area = bt.invert().map(|inv| inv.transform_rect(&path.bounds())).unwrap_or_else(|| path.bounds());
    let i0 = ((area.x0 - vp[0]) / tw).floor() as i64;
    let i1 = ((area.x1 - vp[0]) / tw).ceil() as i64;
    let j0 = ((area.y0 - vp[1]) / th).floor() as i64;
    let j1 = ((area.y1 - vp[1]) / th).ceil() as i64;
    if (i1 - i0).saturating_mul(j1 - j0) > 10_000 || i1 < i0 || j1 < j0 {
        return vec![Matrix::IDENTITY];
    }
    let flip_x = matches!(mode, "FlipX" | "FlipXY");
    let flip_y = matches!(mode, "FlipY" | "FlipXY");
    let mut out = Vec::new();
    for j in j0..j1 {
        for i in i0..i1 {
            let mut m = Matrix::IDENTITY;
            // Mirror odd tiles about the viewport's centre.
            if flip_x && i.rem_euclid(2) == 1 {
                let cx = vp[0] + tw / 2.0;
                m = m.concat(&Matrix::new(-1.0, 0.0, 0.0, 1.0, 2.0 * cx, 0.0));
            }
            if flip_y && j.rem_euclid(2) == 1 {
                let cy = vp[1] + th / 2.0;
                m = m.concat(&Matrix::new(1.0, 0.0, 0.0, -1.0, 0.0, 2.0 * cy));
            }
            out.push(m.concat(&Matrix::translate(i as f32 * tw, j as f32 * th)));
        }
    }
    out
}

enum PropVal {
    Str(String),
    Elem(Element),
}

/// Abbreviated geometry syntax: optional "F0"/"F1" fill rule then path data.
fn parse_geometry_string(s: &str) -> (Path, bool) {
    let t = s.trim_start();
    let (eo, rest) = if let Some(r) = t.strip_prefix('F') {
        let r = r.trim_start();
        (r.starts_with('0'), r.get(1..).unwrap_or(""))
    } else {
        (true, t)
    };
    (parse_path(rest), eo)
}

impl PagedDocument for XpsDocument {
    fn format(&self) -> &'static str {
        "XPS"
    }
    fn page_count(&self) -> usize {
        self.pages.len()
    }
    fn page_size(&self, i: usize) -> (f32, f32) {
        self.pages.get(i).map(|p| (p.w, p.h)).unwrap_or((612.0, 792.0))
    }
    fn run_page(&self, i: usize, dev: &mut dyn Device, ctm: &Matrix) {
        let Some(p) = self.pages.get(i) else { return };
        let Some(root) = read_xml(&self.zip, &p.path) else { return };
        let mut text = String::new();
        let mut ctx = Ctx { dev, page_path: p.path.clone(), resources: Vec::new(), text: &mut text, brush_depth: 0 };
        let m = Matrix::scale(UNIT, UNIT).concat(ctm);
        self.element(&mut ctx, &root, &m, 1.0, 0);
    }
    fn page_text(&self, i: usize) -> String {
        let Some(p) = self.pages.get(i) else { return String::new() };
        let Some(root) = read_xml(&self.zip, &p.path) else { return String::new() };
        let mut out = String::new();
        fn walk(e: &Element, out: &mut String) {
            if e.tag() == "Glyphs" {
                if let Some(t) = e.attr("UnicodeString") {
                    out.push_str(t.trim_start_matches("{}"));
                    out.push('\n');
                }
            }
            for c in e.elements() {
                walk(c, out);
            }
        }
        walk(&root, &mut out);
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::geom::IRect;
    use crate::raster::pixmap::Pixmap;
    use crate::render::draw::DrawDevice;

    /// A stored ZIP of `files`.
    fn zip(files: &[(&str, &str)]) -> Vec<u8> {
        let crc32 = |d: &[u8]| {
            let mut c = 0xFFFF_FFFFu32;
            for &b in d {
                c ^= b as u32;
                for _ in 0..8 {
                    c = if c & 1 != 0 { (c >> 1) ^ 0xEDB8_8320 } else { c >> 1 };
                }
            }
            !c
        };
        let mut out = Vec::new();
        let mut central = Vec::new();
        for (name, data) in files {
            let (n, d) = (name.as_bytes(), data.as_bytes());
            let off = out.len() as u32;
            let crc = crc32(d);
            let hdr = |sig: u32, central: bool| {
                let mut h = sig.to_le_bytes().to_vec();
                if central {
                    h.extend(20u16.to_le_bytes());
                }
                h.extend(20u16.to_le_bytes());
                h.extend([0u8; 8]);
                h.extend(crc.to_le_bytes());
                h.extend((d.len() as u32).to_le_bytes());
                h.extend((d.len() as u32).to_le_bytes());
                h.extend((n.len() as u16).to_le_bytes());
                h.extend([0u8; 2]);
                if central {
                    h.extend([0u8; 10]);
                    h.extend(off.to_le_bytes());
                }
                h.extend(n);
                h
            };
            out.extend(hdr(0x0403_4b50, false));
            out.extend(d);
            central.extend(hdr(0x0201_4b50, true));
        }
        let cd = out.len() as u32;
        out.extend(&central);
        out.extend(0x0605_4b50u32.to_le_bytes());
        out.extend([0u8; 4]);
        out.extend((files.len() as u16).to_le_bytes());
        out.extend((files.len() as u16).to_le_bytes());
        out.extend((central.len() as u32).to_le_bytes());
        out.extend(cd.to_le_bytes());
        out.extend([0u8; 2]);
        out
    }

    #[test]
    fn visual_brush_tiles() {
        let page = r##"<FixedPage xmlns="http://schemas.microsoft.com/xps/2005/06" Width="100" Height="50">
            <Path Data="M 0,0 L 100,0 100,50 0,50 Z"><Path.Fill>
              <VisualBrush Viewbox="0,0,10,10" Viewport="0,0,20,20" TileMode="FlipX">
                <VisualBrush.Visual><Canvas><Path Data="M 0,0 L 5,0 5,10 0,10 Z" Fill="#FFFF0000"/><Path Data="M 5,0 L 10,0 10,10 5,10 Z" Fill="#FF0000FF"/></Canvas></VisualBrush.Visual>
              </VisualBrush></Path.Fill></Path></FixedPage>"##;
        let data = zip(&[
            ("_rels/.rels", "<Relationships><Relationship Type=\"http://schemas.microsoft.com/xps/2005/06/fixedrepresentation\" Target=\"/FixedDocumentSequence.fdseq\"/></Relationships>"),
            ("FixedDocumentSequence.fdseq", "<FixedDocumentSequence><DocumentReference Source=\"/Doc/FixedDocument.fdoc\"/></FixedDocumentSequence>"),
            ("Doc/FixedDocument.fdoc", "<FixedDocument><PageContent Source=\"Pages/1.fpage\"/></FixedDocument>"),
            ("Doc/Pages/1.fpage", page),
        ]);
        let doc = XpsDocument::open(Zip::open(Arc::from(data)).unwrap()).unwrap();
        let pix = Pixmap::filled(IRect::new(0, 0, 100, 50), 3, false, 255);
        let mut dev = DrawDevice::new(pix, None);
        doc.run_page(0, &mut dev, &Matrix::IDENTITY);
        let pix = dev.finish();
        let px = |x: i32, y: i32| {
            let r = pix.row(y, x);
            [r[0], r[1], r[2]]
        };
        // Page units are points (XPS units × 0.75). Tile 0: red then blue;
        // tile 1 (XPS x 20..40) mirrored: blue then red.
        let at = |x: f32, y: f32| px((x * 0.75) as i32, (y * 0.75) as i32);
        assert_eq!(at(5.0, 5.0), [255, 0, 0]);
        assert_eq!(at(15.0, 5.0), [0, 0, 255]);
        assert_eq!(at(25.0, 5.0), [0, 0, 255]);
        assert_eq!(at(35.0, 5.0), [255, 0, 0]);
        // Tiled down the page too.
        assert_eq!(at(45.0, 30.0), [255, 0, 0]);
    }
}
