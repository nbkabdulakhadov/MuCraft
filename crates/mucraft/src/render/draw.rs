//! The rasterizing device: paints into pixmaps with anti-aliasing, clip
//! masks, soft masks, transparency groups, a glyph cache and image sampling.

use super::cache::{DocCaches, GlyphBitmap, GlyphKey};
use super::device::{CmykConv, Device, Ink, Paint, PaintState, TextRun};
use super::image::Image;
use super::shading::{ShadeKind, Shading};
use crate::geom::{IRect, Matrix, Rect};
use crate::raster::path::Path;
use crate::raster::pixmap::{composite, fill_opaque, mul255, paint_rgba_span, paint_solid_span, BlendMode, Pixmap};
use crate::raster::rasterizer::{FillRule, Rasterizer};
use crate::raster::stroke::{stroke_path, StrokeState};
use std::sync::Arc;

const TOL: f32 = 0.25;
const MAX_CACHED_GLYPH_PX: f32 = 256.0;

#[derive(Clone)]
struct Clip {
    scissor: IRect,
    /// Alpha mask covering exactly `scissor`.
    mask: Option<Arc<Pixmap>>,
}

enum LayerKind {
    Base,
    Group {
        blend: BlendMode,
        alpha: f32,
        isolated: bool,
        knockout: bool,
        /// Knockout groups: the initial backdrop (None: transparent) and inks.
        initial: Option<(Option<Pixmap>, Option<Pixmap>)>,
        /// The group is one element of an enclosing knockout group.
        wrapped: bool,
    },
    SoftMask { luminosity: bool, backdrop: [f32; 3], clip_depth: usize },
    /// One element of a knockout group, painted over the group's initial
    /// backdrop and then merged by its shape.
    KoElement,
}

struct Layer {
    pix: Pixmap,
    kind: LayerKind,
    /// Accumulated shape (coverage) of what was painted (knockout elements).
    shape: Option<Pixmap>,
    /// Accumulated alpha of what was painted (non-isolated groups).
    galpha: Option<Pixmap>,
    /// CMYK inks (overprint simulation).
    ink: Option<Pixmap>,
}

impl Layer {
    fn new(pix: Pixmap, kind: LayerKind) -> Layer {
        Layer { pix, kind, shape: None, galpha: None, ink: None }
    }
}

/// What a span is painted with beyond its RGB colour.
struct Cx<'a> {
    conv: Option<&'a CmykConv>,
    ink: Option<Ink>,
}

fn rgb_to_ink(rgb: [u8; 3]) -> [u8; 4] {
    let v = super::colorspace::rgb_to_cmyk([rgb[0] as f32 / 255.0, rgb[1] as f32 / 255.0, rgb[2] as f32 / 255.0]);
    [(v[0] * 255.0 + 0.5) as u8, (v[1] * 255.0 + 0.5) as u8, (v[2] * 255.0 + 0.5) as u8, (v[3] * 255.0 + 0.5) as u8]
}

/// Paints an overprinting element: the inks change as `ink` says and the
/// pixel's colour changes by the difference in how the inks look.
fn overprint_span(layer: &mut Layer, y: i32, x: i32, cov: &[u8], mask: Option<&[u8]>, a8: u8, ink: &Ink, conv: &CmykConv) {
    let n = layer.pix.n;
    let alpha = layer.pix.alpha;
    let Some(ip) = layer.ink.as_mut() else { return };
    let irow = ip.row_mut(y, x);
    let prow = layer.pix.row_mut(y, x);
    for i in 0..cov.len().min(prow.len() / n) {
        let s = mask.map_or(cov[i] as u32, |m| mul255(cov[i] as u32, m[i] as u32));
        let a = mul255(s, a8 as u32);
        if a == 0 {
            continue;
        }
        let old: [u8; 4] = irow[i * 4..i * 4 + 4].try_into().unwrap();
        let new = ink.apply(old, a);
        if new == old && !(alpha && prow[i * n + 3] == 0) {
            continue;
        }
        let (d_old, d_new) = (conv(old), conv(new));
        let p = &mut prow[i * n..i * n + n];
        if alpha && n == 4 {
            let ao = p[3] as u32;
            let mut out = [0u8; 4];
            let an = a + mul255(ao, 255 - a);
            for c in 0..3 {
                let so = if ao > 0 { (p[c] as u32 * 255 / ao).min(255) as i32 } else { d_old[c] as i32 };
                let sn = (so + d_new[c] as i32 - d_old[c] as i32).clamp(0, 255) as u32;
                out[c] = mul255(sn, an) as u8;
            }
            out[3] = an as u8;
            p.copy_from_slice(&out);
        } else if n >= 3 {
            for c in 0..3 {
                p[c] = (p[c] as i32 + d_new[c] as i32 - d_old[c] as i32).clamp(0, 255) as u8;
            }
        }
        irow[i * 4..i * 4 + 4].copy_from_slice(&new);
    }
}

/// Paints a solid colour span on a layer, keeping its shape, alpha and inks.
#[allow(clippy::too_many_arguments)]
fn span_solid(layer: &mut Layer, y: i32, x: i32, cov: &[u8], mask: Option<&[u8]>, rgb: [u8; 3], a8: u8, blend: BlendMode, cx: &Cx) {
    let op = match (cx.conv, &cx.ink) {
        (Some(conv), Some(ink)) if layer.ink.is_some() && ink.overprints() => {
            overprint_span(layer, y, x, cov, mask, a8, ink, conv);
            true
        }
        _ => {
            paint_solid_span(&mut layer.pix, y, x, cov, mask, rgb, a8, blend);
            false
        }
    };
    let track_ink = !op && layer.ink.is_some();
    if layer.shape.is_none() && layer.galpha.is_none() && !track_ink {
        return;
    }
    let ink = cx.ink.unwrap_or(Ink { replace: rgb_to_ink(rgb), mask: 0xF, mix: None });
    let mut srow = layer.shape.as_mut().map(|p| p.row_mut(y, x));
    let mut grow = layer.galpha.as_mut().map(|p| p.row_mut(y, x));
    let mut irow = if track_ink { layer.ink.as_mut().map(|p| p.row_mut(y, x)) } else { None };
    for i in 0..cov.len() {
        let s = mask.map_or(cov[i] as u32, |m| mul255(cov[i] as u32, m[i] as u32));
        if s == 0 {
            continue;
        }
        let a = mul255(s, a8 as u32);
        if let Some(r) = srow.as_mut() {
            r[i] = (s + mul255(r[i] as u32, 255 - s)) as u8;
        }
        if let Some(r) = grow.as_mut() {
            r[i] = (a + mul255(r[i] as u32, 255 - a)) as u8;
        }
        if let Some(r) = irow.as_mut() {
            let old: [u8; 4] = r[i * 4..i * 4 + 4].try_into().unwrap();
            r[i * 4..i * 4 + 4].copy_from_slice(&ink.apply(old, a));
        }
    }
}

/// Paints premultiplied RGBA source pixels on a layer, keeping its shape,
/// alpha and inks (derived from the colours).
fn span_rgba(layer: &mut Layer, y: i32, x: i32, src: &[u8], mask: Option<&[u8]>, a8: u8, blend: BlendMode) {
    paint_rgba_span(&mut layer.pix, y, x, src, None, mask, a8, blend);
    if layer.shape.is_none() && layer.galpha.is_none() && layer.ink.is_none() {
        return;
    }
    let mut srow = layer.shape.as_mut().map(|p| p.row_mut(y, x));
    let mut grow = layer.galpha.as_mut().map(|p| p.row_mut(y, x));
    let mut irow = layer.ink.as_mut().map(|p| p.row_mut(y, x));
    for i in 0..src.len() / 4 {
        let sa = src[i * 4 + 3] as u32;
        let s = mask.map_or(sa, |m| mul255(sa, m[i] as u32));
        if s == 0 {
            continue;
        }
        let a = mul255(s, a8 as u32);
        if let Some(r) = srow.as_mut() {
            r[i] = (s + mul255(r[i] as u32, 255 - s)) as u8;
        }
        if let Some(r) = grow.as_mut() {
            r[i] = (a + mul255(r[i] as u32, 255 - a)) as u8;
        }
        if let Some(r) = irow.as_mut() {
            let un = |c: u8| ((c as u32 * 255 + sa / 2) / sa).min(255) as u8;
            let ink = Ink { replace: rgb_to_ink([un(src[i * 4]), un(src[i * 4 + 1]), un(src[i * 4 + 2])]), mask: 0xF, mix: None };
            let old: [u8; 4] = r[i * 4..i * 4 + 4].try_into().unwrap();
            r[i * 4..i * 4 + 4].copy_from_slice(&ink.apply(old, a));
        }
    }
}

/// A copy of `src` over `r` as premultiplied RGBA.
fn copy_rgba(src: &Pixmap, r: IRect) -> Pixmap {
    let mut out = Pixmap::new(r, 4, true);
    let rr = r.intersect(&src.rect());
    for y in rr.y0..rr.y1 {
        let s = src.row(y, rr.x0);
        let d = out.row_mut(y, rr.x0);
        for i in 0..rr.width() as usize {
            match (src.n, src.alpha) {
                (4, true) => d[i * 4..i * 4 + 4].copy_from_slice(&s[i * 4..i * 4 + 4]),
                (3, _) => {
                    d[i * 4..i * 4 + 3].copy_from_slice(&s[i * 3..i * 3 + 3]);
                    d[i * 4 + 3] = 255;
                }
                (1, true) => d[i * 4 + 3] = s[i],
                _ => {}
            }
        }
    }
    out
}

/// A copy of an n-channel pixmap over `r` (zeros outside it).
fn copy_plane(src: &Pixmap, r: IRect) -> Pixmap {
    let mut out = Pixmap::new(r, src.n, src.alpha);
    let rr = r.intersect(&src.rect());
    let n = src.n;
    for y in rr.y0..rr.y1 {
        let w = rr.width() as usize * n;
        out.row_mut(y, rr.x0)[..w].copy_from_slice(&src.row(y, rr.x0)[..w]);
    }
    out
}

pub struct DrawDevice<'a> {
    layers: Vec<Layer>,
    clips: Vec<Clip>,
    rast: Rasterizer,
    caches: Option<&'a DocCaches>,
    cov: Vec<u8>,
    rowbuf: Vec<u8>,
    /// Overprint simulation: CMYK inks to RGB.
    sim: Option<Arc<CmykConv>>,
    /// The inks of the element being painted.
    cur_ink: Option<Ink>,
}

impl<'a> DrawDevice<'a> {
    pub fn new(pix: Pixmap, caches: Option<&'a DocCaches>) -> Self {
        let r = pix.rect();
        DrawDevice {
            layers: vec![Layer::new(pix, LayerKind::Base)],
            clips: vec![Clip { scissor: r, mask: None }],
            rast: Rasterizer::new(),
            caches,
            cov: Vec::new(),
            rowbuf: Vec::new(),
            sim: None,
            cur_ink: None,
        }
    }

    /// Simulates overprinting, converting CMYK inks to RGB with `conv`.
    pub fn set_overprint(&mut self, conv: Arc<CmykConv>) {
        let base = &mut self.layers[0];
        base.ink = Some(Pixmap::new(base.pix.rect(), 4, false));
        self.sim = Some(conv);
    }

    /// Starts a knockout element when the current layer is a knockout group.
    fn ko_begin(&mut self, area: Rect) -> bool {
        let top = self.layers.last().unwrap();
        let LayerKind::Group { knockout: true, initial, .. } = &top.kind else { return false };
        let r = area.round_out().intersect(&top.pix.rect());
        let r = if r.is_empty() { IRect::new(0, 0, 0, 0) } else { r };
        let pix = match initial.as_ref().and_then(|i| i.0.as_ref()) {
            Some(ip) => copy_rgba(ip, r),
            None => Pixmap::new(r, 4, true),
        };
        let ink = initial.as_ref().and_then(|i| i.1.as_ref()).map(|ip| copy_plane(ip, r));
        let galpha = top.galpha.as_ref().map(|_| Pixmap::new(r, 1, true));
        let mut l = Layer::new(pix, LayerKind::KoElement);
        l.shape = Some(Pixmap::new(r, 1, true));
        l.galpha = galpha;
        l.ink = ink;
        self.layers.push(l);
        true
    }

    /// Merges a knockout element into its group by the element's shape.
    fn ko_end(&mut self) {
        if !matches!(self.layers.last().map(|l| &l.kind), Some(LayerKind::KoElement)) || self.layers.len() < 2 {
            return;
        }
        let e = self.layers.pop().unwrap();
        let g = self.layers.last_mut().unwrap();
        let r = e.pix.rect().intersect(&g.pix.rect());
        let Some(shape) = &e.shape else { return };
        let lerp = |d: &mut u8, s: u8, w: u32| *d = ((s as u32 * w + *d as u32 * (255 - w) + 127) / 255) as u8;
        for y in r.y0..r.y1 {
            let w = r.width() as usize;
            let sh = &shape.row(y, r.x0)[..w];
            let ep = &e.pix.row(y, r.x0)[..w * 4];
            let gp = g.pix.row_mut(y, r.x0);
            for i in 0..w {
                let k = sh[i] as u32;
                if k == 0 {
                    continue;
                }
                for c in 0..4 {
                    lerp(&mut gp[i * 4 + c], ep[i * 4 + c], k);
                }
            }
            if let (Some(eg), Some(gg)) = (&e.galpha, g.galpha.as_mut()) {
                let er = &eg.row(y, r.x0)[..w];
                let grw = gg.row_mut(y, r.x0);
                for i in 0..w {
                    lerp(&mut grw[i], er[i], sh[i] as u32);
                }
            }
            if let (Some(ei), Some(gi)) = (&e.ink, g.ink.as_mut()) {
                let er = &ei.row(y, r.x0)[..w * 4];
                let grw = gi.row_mut(y, r.x0);
                for i in 0..w {
                    for c in 0..4 {
                        lerp(&mut grw[i * 4 + c], er[i * 4 + c], sh[i] as u32);
                    }
                }
            }
        }
    }

    pub fn finish(mut self) -> Pixmap {
        // Close unbalanced layers.
        while self.layers.len() > 1 {
            self.end_layer_generic();
        }
        self.layers.pop().unwrap().pix
    }

    fn end_layer_generic(&mut self) {
        match self.layers.last().map(|l| &l.kind) {
            Some(LayerKind::Group { .. }) => self.end_group(),
            Some(LayerKind::SoftMask { .. }) => self.end_softmask(None),
            Some(LayerKind::KoElement) => self.ko_end(),
            _ => {}
        }
    }

    #[inline]
    fn clip(&self) -> &Clip {
        self.clips.last().unwrap()
    }

    /// Current drawing bounds: clip scissor ∩ target layer.
    fn scissor(&self) -> IRect {
        self.clip().scissor.intersect(&self.layers.last().unwrap().pix.rect())
    }

    fn push_clip(&mut self, c: Clip) {
        self.clips.push(c);
    }

    /// Paints the rasterizer's coverage with a solid colour.
    fn render_solid(&mut self, rule: FillRule, rgb: [u8; 3], alpha: f32, blend: BlendMode) {
        let sc = self.scissor();
        let a8 = (alpha.clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
        let clip = self.clips.last().unwrap().clone();
        let cx = Cx { conv: self.sim.as_deref(), ink: self.cur_ink };
        let layer = self.layers.last_mut().unwrap();
        self.rast.render(rule, &mut |y, x, cov| {
            if y < sc.y0 || y >= sc.y1 {
                return;
            }
            let x0 = x.max(sc.x0);
            let x1 = (x + cov.len() as i32).min(sc.x1);
            if x0 >= x1 {
                return;
            }
            let c = &cov[(x0 - x) as usize..(x1 - x) as usize];
            let m = clip.mask.as_ref().map(|m| &m.row(y, x0)[..c.len()]);
            span_solid(layer, y, x0, c, m, rgb, a8, blend, &cx);
        });
    }

    /// Renders the rasterizer's coverage into a new clip mask.
    fn render_clip_mask(&mut self, rule: FillRule, bbox: IRect) {
        let prev = self.clip().clone();
        let sc = prev.scissor.intersect(&bbox);
        if sc.is_empty() {
            // Drain the rasterizer.
            self.rast.render(rule, &mut |_, _, _| {});
            self.push_clip(Clip { scissor: IRect::EMPTY, mask: None });
            return;
        }
        let mut m = Pixmap::new(sc, 1, true);
        self.rast.render(rule, &mut |y, x, cov| {
            if y < sc.y0 || y >= sc.y1 {
                return;
            }
            let x0 = x.max(sc.x0);
            let x1 = (x + cov.len() as i32).min(sc.x1);
            if x0 >= x1 {
                return;
            }
            let row = m.row_mut(y, x0);
            let c = &cov[(x0 - x) as usize..(x1 - x) as usize];
            match &prev.mask {
                Some(pm) => {
                    let pr = pm.row(y, x0);
                    for i in 0..c.len() {
                        row[i] = mul255(c[i] as u32, pr[i] as u32) as u8;
                    }
                }
                None => row[..c.len()].copy_from_slice(c),
            }
        });
        self.push_clip(Clip { scissor: sc, mask: Some(Arc::new(m)) });
    }

    /// Anti-aliased axis-aligned rectangle fill (device space).
    fn fill_rect(&mut self, r: Rect, rgb: [u8; 3], alpha: f32, blend: BlendMode) {
        let sc = self.scissor();
        let ir = r.round_out().intersect(&sc);
        if ir.is_empty() {
            return;
        }
        let a8 = (alpha.clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
        let w = ir.width() as usize;
        self.cov.resize(w, 0);
        for i in 0..w {
            let px = (ir.x0 + i as i32) as f32;
            let c = (r.x1.min(px + 1.0) - r.x0.max(px)).clamp(0.0, 1.0);
            self.cov[i] = (c * 255.0 + 0.5) as u8;
        }
        let clip = self.clips.last().unwrap().clone();
        let cx = Cx { conv: self.sim.as_deref(), ink: self.cur_ink };
        let layer = self.layers.last_mut().unwrap();
        // Opaque fast path: interior columns are written directly.
        let fast = a8 == 255 && blend == BlendMode::Normal && clip.mask.is_none() && layer.shape.is_none() && layer.galpha.is_none() && layer.ink.is_none();
        let (ix0, ix1) = {
            let mut a = 0;
            while a < w && self.cov[a] != 255 {
                a += 1;
            }
            let mut b = w;
            while b > a && self.cov[b - 1] != 255 {
                b -= 1;
            }
            (a, b)
        };
        let mut row = vec![0u8; w];
        for y in ir.y0..ir.y1 {
            if fast {
                let py = y as f32;
                let vc = (r.y1.min(py + 1.0) - r.y0.max(py)).clamp(0.0, 1.0);
                if vc >= 0.999 && ix1 > ix0 {
                    let pix = &mut layer.pix;
                    let n = pix.n;
                    let dst = pix.row_mut(y, ir.x0 + ix0 as i32);
                    fill_opaque(dst, n, ix1 - ix0, rgb);
                    if ix0 > 0 {
                        paint_solid_span(pix, y, ir.x0, &self.cov[..ix0], None, rgb, a8, blend);
                    }
                    if ix1 < w {
                        paint_solid_span(pix, y, ir.x0 + ix1 as i32, &self.cov[ix1..], None, rgb, a8, blend);
                    }
                    continue;
                }
            }
            let py = y as f32;
            let vc = (r.y1.min(py + 1.0) - r.y0.max(py)).clamp(0.0, 1.0);
            let v8 = (vc * 255.0 + 0.5) as u32;
            let c: &[u8] = if v8 >= 255 {
                &self.cov
            } else {
                for i in 0..w {
                    row[i] = mul255(self.cov[i] as u32, v8) as u8;
                }
                &row
            };
            let m = clip.mask.as_ref().map(|m| &m.row(y, ir.x0)[..w]);
            span_solid(layer, y, ir.x0, c, m, rgb, a8, blend, &cx);
        }
    }

    fn glyph_key(font_id: usize, gid: u32, trm: &Matrix) -> (GlyphKey, i32, i32) {
        let ix = trm.e.floor();
        let iy = trm.f.floor();
        let fx = ((trm.e - ix) * 4.0) as u8 & 3;
        let fy = ((trm.f - iy) * 4.0) as u8 & 3;
        let key = GlyphKey {
            font: font_id,
            gid,
            m: [(trm.a * 256.0) as i32, (trm.b * 256.0) as i32, (trm.c * 256.0) as i32, (trm.d * 256.0) as i32],
            sub: (fx, fy),
        };
        (key, ix as i32, iy as i32)
    }

    fn rasterize_glyph(&mut self, path: &Path, key: &GlyphKey) -> Option<Arc<GlyphBitmap>> {
        let m = Matrix::new(
            key.m[0] as f32 / 256.0,
            key.m[1] as f32 / 256.0,
            key.m[2] as f32 / 256.0,
            key.m[3] as f32 / 256.0,
            key.sub.0 as f32 / 4.0,
            key.sub.1 as f32 / 4.0,
        );
        let bb = path.transformed_bounds(&m).round_out();
        if bb.is_empty() {
            return None;
        }
        let bb = IRect::new(bb.x0 - 1, bb.y0 - 1, bb.x1 + 1, bb.y1 + 1);
        self.rast.reset(bb);
        self.rast.add_path(path, &m, TOL);
        let w = bb.width();
        let h = bb.height();
        let mut data = vec![0u8; (w * h) as usize];
        self.rast.render(FillRule::NonZero, &mut |y, x, cov| {
            let off = ((y - bb.y0) * w + (x - bb.x0)) as usize;
            data[off..off + cov.len()].copy_from_slice(cov);
        });
        Some(Arc::new(GlyphBitmap { x: bb.x0, y: bb.y0, w, h, data }))
    }

    fn blit_glyph(&mut self, g: &GlyphBitmap, ox: i32, oy: i32, rgb: [u8; 3], a8: u8, blend: BlendMode) {
        let sc = self.scissor();
        let gx0 = ox + g.x;
        let gy0 = oy + g.y;
        let r = IRect::new(gx0, gy0, gx0 + g.w, gy0 + g.h).intersect(&sc);
        if r.is_empty() {
            return;
        }
        let clip = self.clips.last().unwrap();
        let cx = Cx { conv: self.sim.as_deref(), ink: self.cur_ink };
        let layer = self.layers.last_mut().unwrap();
        let w = r.width() as usize;
        for y in r.y0..r.y1 {
            let off = ((y - gy0) * g.w + (r.x0 - gx0)) as usize;
            let c = &g.data[off..off + w];
            let m = clip.mask.as_ref().map(|m| &m.row(y, r.x0)[..w]);
            span_solid(layer, y, r.x0, c, m, rgb, a8, blend, &cx);
        }
    }

    /// Samples `img` through `ctm` into rows; `f(y, x0, rgba_row)`.
    fn sample_image(&mut self, img: &Image, ctm: &Matrix, area: IRect, f: &mut dyn FnMut(&mut Self, i32, i32, &[u8])) {
        let Some(inv) = ctm.invert() else { return };
        let (w, h) = (img.w as usize, img.h as usize);
        if w == 0 || h == 0 {
            return;
        }
        // Downscale prefilter for strong minification.
        let dev_w = (ctm.a * ctm.a + ctm.b * ctm.b).sqrt();
        let dev_h = (ctm.c * ctm.c + ctm.d * ctm.d).sqrt();
        let fx = (w as f32 / dev_w.max(1e-3)).floor().max(1.0) as usize;
        let fy = (h as f32 / dev_h.max(1e-3)).floor().max(1.0) as usize;
        let scaled;
        let (src, sw, sh, n): (&[u8], usize, usize, usize) = if fx >= 2 || fy >= 2 {
            scaled = box_shrink(&img.data, w, h, img.n as usize, fx.max(1), fy.max(1));
            (&scaled.0, scaled.1, scaled.2, img.n as usize)
        } else {
            (&img.data, w, h, img.n as usize)
        };
        let upscale = dev_w / w as f32 > 4.0 || dev_h / h as f32 > 4.0;
        let nearest = upscale && !img.interpolate;
        let aw = area.width() as usize;
        let mut row = std::mem::take(&mut self.rowbuf);
        row.resize(aw * 4, 0);
        let (du_x, dv_x) = (inv.a, inv.b);
        for y in area.y0..area.y1 {
            let (mut u, mut v) = inv.transform_xy(area.x0 as f32 + 0.5, y as f32 + 0.5);
            let mut any = false;
            for i in 0..aw {
                let o = &mut row[i * 4..i * 4 + 4];
                if u >= 0.0 && u < 1.0 && v > 0.0 && v <= 1.0 {
                    let sx = u * sw as f32 - 0.5;
                    let sy = (1.0 - v) * sh as f32 - 0.5;
                    if nearest {
                        let xi = ((sx + 0.5) as usize).min(sw - 1);
                        let yi = ((sy + 0.5) as usize).min(sh - 1);
                        fetch(src, sw, n, xi, yi, o);
                    } else {
                        bilinear(src, sw, sh, n, sx, sy, o);
                    }
                    any = true;
                } else {
                    o.copy_from_slice(&[0, 0, 0, 0]);
                }
                u += du_x;
                v += dv_x;
            }
            if any {
                f(self, y, area.x0, &row[..aw * 4]);
            }
        }
        self.rowbuf = row;
    }

    fn shade_rows(&mut self, sh: &Shading, ctm: &Matrix, area: IRect, f: &mut dyn FnMut(&mut Self, i32, i32, &[u8])) {
        let Some(inv) = ctm.invert() else { return };
        let aw = area.width() as usize;
        let mut row = vec![0u8; aw * 4];
        match &sh.kind {
            ShadeKind::Axial { coords, extend } => {
                let (x0, y0, x1, y1) = (coords[0], coords[1], coords[2], coords[3]);
                let dx = x1 - x0;
                let dy = y1 - y0;
                let dd = dx * dx + dy * dy;
                if dd <= 0.0 || sh.lut.is_empty() {
                    return;
                }
                for y in area.y0..area.y1 {
                    let mut any = false;
                    for i in 0..aw {
                        let (px, py) = inv.transform_xy(area.x0 as f32 + i as f32 + 0.5, y as f32 + 0.5);
                        let mut t = ((px - x0) * dx + (py - y0) * dy) / dd;
                        let o = &mut row[i * 4..i * 4 + 4];
                        if t < 0.0 {
                            if !extend.0 {
                                o.copy_from_slice(&[0; 4]);
                                continue;
                            }
                            t = 0.0;
                        } else if t > 1.0 {
                            if !extend.1 {
                                o.copy_from_slice(&[0; 4]);
                                continue;
                            }
                            t = 1.0;
                        }
                        let c = sh.lut[(t * 255.0 + 0.5) as usize];
                        o.copy_from_slice(&[c[0], c[1], c[2], 255]);
                        any = true;
                    }
                    if any {
                        f(self, y, area.x0, &row);
                    }
                }
            }
            ShadeKind::Radial { coords, extend } => {
                if sh.lut.is_empty() {
                    return;
                }
                let (cx0, cy0, r0, cx1, cy1, r1) = (coords[0], coords[1], coords[2], coords[3], coords[4], coords[5]);
                let cdx = cx1 - cx0;
                let cdy = cy1 - cy0;
                let dr = r1 - r0;
                let a = cdx * cdx + cdy * cdy - dr * dr;
                for y in area.y0..area.y1 {
                    let mut any = false;
                    for i in 0..aw {
                        let (px, py) = inv.transform_xy(area.x0 as f32 + i as f32 + 0.5, y as f32 + 0.5);
                        let pdx = px - cx0;
                        let pdy = py - cy0;
                        let b = pdx * cdx + pdy * cdy + r0 * dr;
                        let c = pdx * pdx + pdy * pdy - r0 * r0;
                        let o = &mut row[i * 4..i * 4 + 4];
                        let mut cands = [f32::NAN; 2];
                        if a.abs() < 1e-6 {
                            if b.abs() > 1e-9 {
                                cands[0] = c / (2.0 * b);
                            }
                        } else {
                            let disc = b * b - a * c;
                            if disc >= 0.0 {
                                let sq = disc.sqrt();
                                let s1 = (b + sq) / a;
                                let s2 = (b - sq) / a;
                                cands = [s1.max(s2), s1.min(s2)];
                            }
                        }
                        let mut found = None;
                        for s in cands {
                            if s.is_nan() || r0 + s * dr < 0.0 {
                                continue;
                            }
                            if (s > 1.0 && !extend.1) || (s < 0.0 && !extend.0) {
                                continue;
                            }
                            found = Some(s.clamp(0.0, 1.0));
                            break;
                        }
                        match found {
                            Some(t) => {
                                let col = sh.lut[(t * 255.0 + 0.5) as usize];
                                o.copy_from_slice(&[col[0], col[1], col[2], 255]);
                                any = true;
                            }
                            None => o.copy_from_slice(&[0; 4]),
                        }
                    }
                    if any {
                        f(self, y, area.x0, &row);
                    }
                }
            }
            ShadeKind::Function { domain, matrix } => {
                let Some(minv) = matrix.invert() else { return };
                let full = inv.concat(&minv);
                for y in area.y0..area.y1 {
                    let mut any = false;
                    for i in 0..aw {
                        let (u, v) = full.transform_xy(area.x0 as f32 + i as f32 + 0.5, y as f32 + 0.5);
                        let o = &mut row[i * 4..i * 4 + 4];
                        if u >= domain[0].min(domain[1]) && u <= domain[0].max(domain[1]) && v >= domain[2].min(domain[3]) && v <= domain[2].max(domain[3]) {
                            let c = sh.eval_xy(u, v);
                            o.copy_from_slice(&[c[0], c[1], c[2], 255]);
                            any = true;
                        } else {
                            o.copy_from_slice(&[0; 4]);
                        }
                    }
                    if any {
                        f(self, y, area.x0, &row);
                    }
                }
            }
            ShadeKind::Mesh { tris } => {
                // Rasterize triangles into an RGBA buffer covering `area`.
                let ah = area.height() as usize;
                let mut buf = vec![0u8; aw * ah * 4];
                let lut = sh.uses_function_lut();
                for t in tris {
                    let p: Vec<(f32, f32)> = t.iter().map(|v| ctm.transform_xy(v.x, v.y)).collect();
                    let cols: Vec<[f32; 4]> = if lut {
                        t.iter().map(|v| [v.c[0], 0.0, 0.0, 0.0]).collect()
                    } else {
                        t.iter().map(|v| {
                            let c = sh.eval_vertex(&v.c);
                            [c[0] as f32, c[1] as f32, c[2] as f32, 0.0]
                        }).collect()
                    };
                    let miny = p.iter().map(|q| q.1).fold(f32::MAX, f32::min).floor().max(area.y0 as f32) as i32;
                    let maxy = p.iter().map(|q| q.1).fold(f32::MIN, f32::max).ceil().min(area.y1 as f32) as i32;
                    let minx = p.iter().map(|q| q.0).fold(f32::MAX, f32::min).floor().max(area.x0 as f32) as i32;
                    let maxx = p.iter().map(|q| q.0).fold(f32::MIN, f32::max).ceil().min(area.x1 as f32) as i32;
                    let det = (p[1].0 - p[0].0) * (p[2].1 - p[0].1) - (p[2].0 - p[0].0) * (p[1].1 - p[0].1);
                    if det.abs() < 1e-9 {
                        continue;
                    }
                    for y in miny..maxy {
                        for x in minx..maxx {
                            let (px, py) = (x as f32 + 0.5, y as f32 + 0.5);
                            let l1 = ((p[1].0 - px) * (p[2].1 - py) - (p[2].0 - px) * (p[1].1 - py)) / det;
                            let l2 = ((p[2].0 - px) * (p[0].1 - py) - (p[0].0 - px) * (p[2].1 - py)) / det;
                            let l3 = 1.0 - l1 - l2;
                            const E: f32 = -1e-4;
                            if l1 < E || l2 < E || l3 < E {
                                continue;
                            }
                            let o = (((y - area.y0) as usize) * aw + (x - area.x0) as usize) * 4;
                            if lut {
                                let tv = l1 * cols[0][0] + l2 * cols[1][0] + l3 * cols[2][0];
                                let c = sh.eval_vertex(&[tv, 0.0, 0.0, 0.0]);
                                buf[o..o + 4].copy_from_slice(&[c[0], c[1], c[2], 255]);
                            } else {
                                for k in 0..3 {
                                    buf[o + k] = (l1 * cols[0][k] + l2 * cols[1][k] + l3 * cols[2][k]).clamp(0.0, 255.0) as u8;
                                }
                                buf[o + 3] = 255;
                            }
                        }
                    }
                }
                for yy in 0..ah {
                    let r = &buf[yy * aw * 4..(yy + 1) * aw * 4];
                    if r.chunks_exact(4).any(|p| p[3] != 0) {
                        f(self, area.y0 + yy as i32, area.x0, r);
                    }
                }
            }
        }
    }

    fn paint_rows_rgba(&mut self, y: i32, x: i32, src: &[u8], alpha: f32, blend: BlendMode) {
        let sc = self.scissor();
        if y < sc.y0 || y >= sc.y1 {
            return;
        }
        let x0 = x.max(sc.x0);
        let x1 = (x + (src.len() / 4) as i32).min(sc.x1);
        if x0 >= x1 {
            return;
        }
        let s = &src[((x0 - x) * 4) as usize..((x1 - x) * 4) as usize];
        let a8 = (alpha.clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
        let clip = self.clips.last().unwrap().clone();
        let layer = self.layers.last_mut().unwrap();
        let m = clip.mask.as_ref().map(|m| &m.row(y, x0)[..(x1 - x0) as usize]);
        span_rgba(layer, y, x0, s, m, a8, blend);
    }

    fn text_path_bbox(run: &TextRun) -> Rect {
        let mut r = Rect::EMPTY;
        for g in &run.glyphs {
            if let Some(p) = run.font.outline(g.gid) {
                r = r.union(&p.transformed_bounds(&g.trm));
            }
        }
        r
    }
}

#[inline]
fn fetch(src: &[u8], sw: usize, n: usize, x: usize, y: usize, o: &mut [u8]) {
    let i = (y * sw + x) * n;
    match n {
        3 => {
            o[0] = src[i];
            o[1] = src[i + 1];
            o[2] = src[i + 2];
            o[3] = 255;
        }
        4 => o.copy_from_slice(&src[i..i + 4]),
        _ => {
            let a = src[i];
            o.copy_from_slice(&[a, a, a, a]);
        }
    }
}

#[inline]
fn bilinear(src: &[u8], sw: usize, sh: usize, n: usize, sx: f32, sy: f32, o: &mut [u8]) {
    let sx = sx.clamp(0.0, (sw - 1) as f32);
    let sy = sy.clamp(0.0, (sh - 1) as f32);
    let x0 = sx as usize;
    let y0 = sy as usize;
    let x1 = (x0 + 1).min(sw - 1);
    let y1 = (y0 + 1).min(sh - 1);
    let fx = ((sx - x0 as f32) * 256.0) as u32;
    let fy = ((sy - y0 as f32) * 256.0) as u32;
    let mut a = [0u8; 4];
    let mut b = [0u8; 4];
    let mut c = [0u8; 4];
    let mut d = [0u8; 4];
    fetch(src, sw, n, x0, y0, &mut a);
    fetch(src, sw, n, x1, y0, &mut b);
    fetch(src, sw, n, x0, y1, &mut c);
    fetch(src, sw, n, x1, y1, &mut d);
    for k in 0..4 {
        let top = a[k] as u32 * (256 - fx) + b[k] as u32 * fx;
        let bot = c[k] as u32 * (256 - fx) + d[k] as u32 * fx;
        o[k] = ((top * (256 - fy) + bot * fy + 32768) >> 16) as u8;
    }
}

fn box_shrink(src: &[u8], w: usize, h: usize, n: usize, fx: usize, fy: usize) -> (Vec<u8>, usize, usize) {
    let ow = w.div_ceil(fx);
    let oh = h.div_ceil(fy);
    let mut out = vec![0u8; ow * oh * n];
    let mut acc = vec![0u32; ow * n];
    let mut cnt = vec![0u32; ow];
    for oy in 0..oh {
        acc.iter_mut().for_each(|v| *v = 0);
        cnt.iter_mut().for_each(|v| *v = 0);
        for y in oy * fy..((oy + 1) * fy).min(h) {
            let row = &src[y * w * n..(y + 1) * w * n];
            for x in 0..w {
                let ox = x / fx;
                for k in 0..n {
                    acc[ox * n + k] += row[x * n + k] as u32;
                }
                cnt[ox] += 1;
            }
        }
        for ox in 0..ow {
            let c = cnt[ox].max(1);
            for k in 0..n {
                out[(oy * ow + ox) * n + k] = ((acc[ox * n + k] + c / 2) / c) as u8;
            }
        }
    }
    (out, ow, oh)
}

impl Device for DrawDevice<'_> {
    fn fill_path(&mut self, path: &Path, even_odd: bool, ctm: &Matrix, ps: &PaintState) {
        if !matches!(ps.paint, Paint::Solid(_)) {
            return;
        }
        self.cur_ink = ps.ink;
        let ko = self.ko_begin(path.transformed_bounds(ctm));
        self.fill_path_inner(path, even_odd, ctm, ps);
        if ko {
            self.ko_end();
        }
    }

    fn stroke_path(&mut self, path: &Path, stroke: &StrokeState, ctm: &Matrix, ps: &PaintState) {
        if !matches!(ps.paint, Paint::Solid(_)) {
            return;
        }
        self.cur_ink = ps.ink;
        let b = path.transformed_bounds(ctm);
        let grow = (stroke.width * ctm.max_expansion()).max(1.0) * stroke.miter_limit.max(1.0).min(10.0) + 2.0;
        let ko = self.ko_begin(Rect::new(b.x0 - grow, b.y0 - grow, b.x1 + grow, b.y1 + grow));
        self.stroke_path_inner(path, stroke, ctm, ps);
        if ko {
            self.ko_end();
        }
    }

    fn clip_path(&mut self, path: &Path, even_odd: bool, ctm: &Matrix) {
        if let Some(r) = path.as_rect() {
            if ctm.is_rectilinear() {
                let dr = ctm.transform_rect(&r);
                let ir = IRect::new(dr.x0.round() as i32, dr.y0.round() as i32, dr.x1.round() as i32, dr.y1.round() as i32);
                let prev = self.clip().clone();
                let sc = prev.scissor.intersect(&ir);
                let mask = match &prev.mask {
                    Some(m) if !sc.is_empty() && sc != prev.scissor => {
                        // Crop the mask to the new scissor.
                        let mut nm = Pixmap::new(sc, 1, true);
                        for y in sc.y0..sc.y1 {
                            let src = &m.row(y, sc.x0)[..sc.width() as usize];
                            nm.row_mut(y, sc.x0)[..sc.width() as usize].copy_from_slice(src);
                        }
                        Some(Arc::new(nm))
                    }
                    Some(m) if sc == prev.scissor => Some(m.clone()),
                    _ => None,
                };
                self.push_clip(Clip { scissor: if sc.is_empty() { IRect::EMPTY } else { sc }, mask });
                return;
            }
        }
        let bb = path.transformed_bounds(ctm).round_out();
        let target = bb.intersect(&self.clip().scissor);
        self.rast.reset(target);
        self.rast.add_path(path, ctm, TOL);
        self.render_clip_mask(if even_odd { FillRule::EvenOdd } else { FillRule::NonZero }, target);
    }

    fn clip_stroke_path(&mut self, path: &Path, stroke: &StrokeState, ctm: &Matrix) {
        let b = path.transformed_bounds(ctm);
        let grow = (stroke.width * ctm.max_expansion()).max(1.0) * stroke.miter_limit.max(1.0).min(10.0) + 2.0;
        let bb = Rect::new(b.x0 - grow, b.y0 - grow, b.x1 + grow, b.y1 + grow).round_out().intersect(&self.clip().scissor);
        self.rast.reset(bb);
        let rast = &mut self.rast;
        stroke_path(path, stroke, ctm, TOL, &mut |poly| rast.add_polygon(poly));
        self.render_clip_mask(FillRule::NonZero, bb);
    }

    fn fill_text(&mut self, run: &TextRun, ps: &PaintState) {
        if !matches!(ps.paint, Paint::Solid(_)) {
            return;
        }
        self.cur_ink = ps.ink;
        let mut bb = Rect::EMPTY;
        for g in &run.glyphs {
            let em = g.trm.a.abs().max(g.trm.b.abs()).max(g.trm.c.abs()).max(g.trm.d.abs()) * 1.5 + 2.0;
            if g.trm.is_finite() {
                bb = bb.union(&Rect::new(g.trm.e - em, g.trm.f - em, g.trm.e + em, g.trm.f + em));
            }
        }
        let ko = self.ko_begin(bb);
        self.fill_text_inner(run, ps);
        if ko {
            self.ko_end();
        }
    }

    fn stroke_text(&mut self, run: &TextRun, stroke: &StrokeState, ctm: &Matrix, ps: &PaintState) {
        let ko = self.ko_begin(Self::text_path_bbox(run));
        self.stroke_text_inner(run, stroke, ctm, ps);
        if ko {
            self.ko_end();
        }
    }

    fn clip_text(&mut self, runs: &[TextRun]) {
        let mut bb = Rect::EMPTY;
        for r in runs {
            bb = bb.union(&Self::text_path_bbox(r));
        }
        let target = bb.round_out().intersect(&self.clip().scissor);
        self.rast.reset(target);
        for r in runs {
            for g in &r.glyphs {
                if let Some(p) = r.font.outline(g.gid) {
                    self.rast.add_path(&p, &g.trm, TOL);
                }
            }
        }
        self.render_clip_mask(FillRule::NonZero, target);
    }

    fn fill_image(&mut self, img: &Image, ctm: &Matrix, alpha: f32, blend: BlendMode) {
        let area = ctm.transform_rect(&Rect::new(0.0, 0.0, 1.0, 1.0)).round_out().intersect(&self.scissor());
        if area.is_empty() {
            return;
        }
        self.cur_ink = None;
        let ko = self.ko_begin(area.to_rect());
        self.sample_image(img, ctm, area, &mut |dev, y, x, row| dev.paint_rows_rgba(y, x, row, alpha, blend));
        if ko {
            self.ko_end();
        }
    }

    fn fill_image_mask(&mut self, img: &Image, ctm: &Matrix, ps: &PaintState) {
        let Paint::Solid(rgb) = ps.paint else { return };
        let area = ctm.transform_rect(&Rect::new(0.0, 0.0, 1.0, 1.0)).round_out().intersect(&self.scissor());
        if area.is_empty() {
            return;
        }
        self.cur_ink = ps.ink;
        let ko = self.ko_begin(area.to_rect());
        let a8 = (ps.alpha.clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
        let blend = ps.blend;
        let mut cov = Vec::new();
        self.sample_image(img, ctm, area, &mut |dev, y, x, row| {
            cov.clear();
            cov.extend(row.chunks_exact(4).map(|p| p[3]));
            let sc = dev.scissor();
            if y < sc.y0 || y >= sc.y1 {
                return;
            }
            let x0 = x.max(sc.x0);
            let x1 = (x + cov.len() as i32).min(sc.x1);
            if x0 >= x1 {
                return;
            }
            let c = &cov[(x0 - x) as usize..(x1 - x) as usize];
            let clip = dev.clips.last().unwrap().clone();
            let cx = Cx { conv: dev.sim.as_deref(), ink: dev.cur_ink };
            let layer = dev.layers.last_mut().unwrap();
            let m = clip.mask.as_ref().map(|m| &m.row(y, x0)[..c.len()]);
            span_solid(layer, y, x0, c, m, rgb, a8, blend, &cx);
        });
        if ko {
            self.ko_end();
        }
    }

    fn clip_image_mask(&mut self, img: &Image, ctm: &Matrix) {
        let prev = self.clip().clone();
        let area = ctm.transform_rect(&Rect::new(0.0, 0.0, 1.0, 1.0)).round_out().intersect(&prev.scissor);
        if area.is_empty() {
            self.push_clip(Clip { scissor: IRect::EMPTY, mask: None });
            return;
        }
        let mut m = Pixmap::new(area, 1, true);
        let mut rows: Vec<(i32, i32, Vec<u8>)> = Vec::new();
        self.sample_image(img, ctm, area, &mut |_, y, x, row| rows.push((y, x, row.chunks_exact(4).map(|p| p[3]).collect())));
        for (y, x, r) in rows {
            let dst = m.row_mut(y, x);
            for i in 0..r.len() {
                let pv = prev.mask.as_ref().map(|pm| pm.row(y, x)[i] as u32).unwrap_or(255);
                dst[i] = mul255(r[i] as u32, pv) as u8;
            }
        }
        self.push_clip(Clip { scissor: area, mask: Some(Arc::new(m)) });
    }

    fn fill_shade(&mut self, shade: &Shading, ctm: &Matrix, alpha: f32, blend: BlendMode) {
        let mut area = self.scissor();
        if let Some(b) = shade.bounds() {
            area = area.intersect(&ctm.transform_rect(&b).round_out());
        }
        if area.is_empty() {
            return;
        }
        self.cur_ink = None;
        let ko = self.ko_begin(area.to_rect());
        self.shade_rows(shade, ctm, area, &mut |dev, y, x, row| dev.paint_rows_rgba(y, x, row, alpha, blend));
        if ko {
            self.ko_end();
        }
    }

    fn pop_clip(&mut self) {
        if self.clips.len() > 1 {
            self.clips.pop();
        }
    }

    fn begin_softmask(&mut self, area: Rect, luminosity: bool, backdrop: [f32; 3]) {
        let r = area.round_out().intersect(&self.clip().scissor);
        let mut pix = Pixmap::new(if r.is_empty() { IRect::new(0, 0, 0, 0) } else { r }, 4, true);
        if luminosity {
            let b = [(backdrop[0] * 255.0) as u8, (backdrop[1] * 255.0) as u8, (backdrop[2] * 255.0) as u8, 255];
            for px in pix.data.chunks_exact_mut(4) {
                px.copy_from_slice(&b);
            }
        }
        let clip_depth = self.clips.len();
        self.layers.push(Layer::new(pix, LayerKind::SoftMask { luminosity, backdrop, clip_depth }));
        // Mask content is not affected by the current clip.
        self.clips.push(Clip { scissor: r, mask: None });
    }

    fn end_softmask(&mut self, transfer: Option<&dyn Fn(f32) -> f32>) {
        let Some(layer) = self.layers.pop() else { return };
        let LayerKind::SoftMask { luminosity, backdrop, clip_depth } = layer.kind else {
            self.layers.push(layer);
            return;
        };
        self.clips.truncate(clip_depth.max(1));
        let lut: [u8; 256] = std::array::from_fn(|i| match transfer {
            Some(f) => (f(i as f32 / 255.0).clamp(0.0, 1.0) * 255.0 + 0.5) as u8,
            None => i as u8,
        });
        let prev = self.clip().clone();
        let sc = prev.scissor;
        let outside = if luminosity {
            let l = 0.3 * backdrop[0] + 0.59 * backdrop[1] + 0.11 * backdrop[2];
            lut[(l.clamp(0.0, 1.0) * 255.0 + 0.5) as usize]
        } else {
            lut[0]
        };
        let mut m = Pixmap::new(sc, 1, true);
        m.data.fill(outside);
        let lr = layer.pix.rect().intersect(&sc);
        for y in lr.y0..lr.y1 {
            let src = layer.pix.row(y, lr.x0);
            let dst = m.row_mut(y, lr.x0);
            for i in 0..lr.width() as usize {
                let p = &src[i * 4..i * 4 + 4];
                let v = if luminosity {
                    // Composited over the opaque backdrop already: straight luminosity.
                    ((p[0] as u32 * 77 + p[1] as u32 * 150 + p[2] as u32 * 29 + 128) >> 8) as u8
                } else {
                    p[3]
                };
                dst[i] = lut[v as usize];
            }
        }
        if let Some(pm) = &prev.mask {
            for y in sc.y0..sc.y1 {
                let pr = pm.row(y, sc.x0);
                let dr = m.row_mut(y, sc.x0);
                for i in 0..sc.width() as usize {
                    dr[i] = mul255(dr[i] as u32, pr[i] as u32) as u8;
                }
            }
        }
        self.push_clip(Clip { scissor: sc, mask: Some(Arc::new(m)) });
    }

    fn begin_group(&mut self, area: Rect, isolated: bool, knockout: bool, blend: BlendMode, alpha: f32) {
        let wrapped = self.ko_begin(area);
        let parent = self.layers.last().unwrap();
        let r = area.round_out().intersect(&self.scissor()).intersect(&parent.pix.rect());
        let r = if r.is_empty() { IRect::new(0, 0, 0, 0) } else { r };
        // A non-isolated group starts from its backdrop and records its own
        // alpha, so the backdrop can be taken out again at the end.
        let pix = if isolated { Pixmap::new(r, 4, true) } else { copy_rgba(&parent.pix, r) };
        let galpha = (!isolated).then(|| Pixmap::new(r, 1, true));
        let ink = parent.ink.as_ref().map(|pi| if isolated { Pixmap::new(r, 4, false) } else { copy_plane(pi, r) });
        let initial = knockout.then(|| ((!isolated).then(|| pix.clone()), ink.clone()));
        let mut l = Layer::new(pix, LayerKind::Group { blend, alpha, isolated, knockout, initial, wrapped });
        l.galpha = galpha;
        l.ink = ink;
        self.layers.push(l);
    }

    fn end_group(&mut self) {
        if self.layers.len() <= 1 {
            return;
        }
        let layer = self.layers.pop().unwrap();
        let LayerKind::Group { blend, alpha, isolated, wrapped, .. } = layer.kind else {
            self.layers.push(layer);
            return;
        };
        let a8 = (alpha.clamp(0.0, 1.0) * 255.0 + 0.5) as u32;
        let parent = self.layers.last_mut().unwrap();
        let mut g = layer.pix;
        let r = g.rect().intersect(&parent.pix.rect());
        if !isolated {
            // Take the backdrop out: g = result - backdrop * (1 - alpha_g).
            if let Some(ga) = &layer.galpha {
                let pn = parent.pix.n;
                for y in r.y0..r.y1 {
                    let w = r.width() as usize;
                    let b: Vec<u8> = parent.pix.row(y, r.x0)[..w * pn].to_vec();
                    let gar = &ga.row(y, r.x0)[..w];
                    let gr = g.row_mut(y, r.x0);
                    for i in 0..w {
                        let ag = gar[i] as u32;
                        let bp: [u32; 3] = match pn {
                            4 => [b[i * 4] as u32, b[i * 4 + 1] as u32, b[i * 4 + 2] as u32],
                            3 => [b[i * 3] as u32, b[i * 3 + 1] as u32, b[i * 3 + 2] as u32],
                            _ => [0, 0, 0],
                        };
                        for c in 0..3 {
                            let v = gr[i * 4 + c] as i32 - mul255(bp[c], 255 - ag) as i32;
                            gr[i * 4 + c] = v.clamp(0, ag as i32) as u8;
                        }
                        gr[i * 4 + 3] = ag as u8;
                    }
                }
            }
        }
        composite(&mut parent.pix, &g, a8 as u8, None, blend);
        // The parent's shape, alpha and inks.
        let w = r.width() as usize;
        for y in r.y0..r.y1 {
            let gr = &g.row(y, r.x0)[..w * 4];
            if let Some(sp) = parent.shape.as_mut() {
                let row = sp.row_mut(y, r.x0);
                for i in 0..w {
                    let s = gr[i * 4 + 3] as u32;
                    row[i] = (s + mul255(row[i] as u32, 255 - s)) as u8;
                }
            }
            if let Some(gp) = parent.galpha.as_mut() {
                let row = gp.row_mut(y, r.x0);
                for i in 0..w {
                    let a = mul255(gr[i * 4 + 3] as u32, a8);
                    row[i] = (a + mul255(row[i] as u32, 255 - a)) as u8;
                }
            }
            if let (Some(pi), Some(li)) = (parent.ink.as_mut(), layer.ink.as_ref()) {
                let row = pi.row_mut(y, r.x0);
                let lr = &li.row(y, r.x0)[..w * 4];
                for i in 0..w {
                    let k = if isolated { mul255(gr[i * 4 + 3] as u32, a8) } else { a8 };
                    for c in 0..4 {
                        let d = &mut row[i * 4 + c];
                        *d = ((lr[i * 4 + c] as u32 * k + *d as u32 * (255 - k) + 127) / 255) as u8;
                    }
                }
            }
        }
        if wrapped {
            self.ko_end();
        }
    }

    fn simulates_overprint(&self) -> bool {
        self.sim.is_some()
    }

    fn clip_bounds(&self) -> Rect {
        self.scissor().to_rect()
    }
}

impl DrawDevice<'_> {
    fn fill_path_inner(&mut self, path: &Path, even_odd: bool, ctm: &Matrix, ps: &PaintState) {
        let Paint::Solid(rgb) = ps.paint else { return };
        if let Some(r) = path.as_rect() {
            if ctm.is_rectilinear() {
                let dr = ctm.transform_rect(&r);
                // Thin rectangles still get at least a hairline of ink.
                let dr = if dr.width() < 1.0 || dr.height() < 1.0 {
                    let cx = (dr.x0 + dr.x1) / 2.0;
                    let cy = (dr.y0 + dr.y1) / 2.0;
                    let hw = dr.width().max(0.0) / 2.0;
                    let hh = dr.height().max(0.0) / 2.0;
                    Rect::new(cx - hw.max(0.35), cy - hh.max(0.35), cx + hw.max(0.35), cy + hh.max(0.35))
                } else {
                    dr
                };
                self.fill_rect(dr, rgb, ps.alpha, ps.blend);
                return;
            }
        }
        let bb = path.transformed_bounds(ctm).round_out().intersect(&self.scissor());
        if bb.is_empty() {
            return;
        }
        self.rast.reset(bb);
        self.rast.add_path(path, ctm, TOL);
        self.render_solid(if even_odd { FillRule::EvenOdd } else { FillRule::NonZero }, rgb, ps.alpha, ps.blend);
    }

    fn stroke_path_inner(&mut self, path: &Path, stroke: &StrokeState, ctm: &Matrix, ps: &PaintState) {
        let Paint::Solid(rgb) = ps.paint else { return };
        let b = path.transformed_bounds(ctm);
        let grow = (stroke.width * ctm.max_expansion()).max(1.0) * stroke.miter_limit.max(1.0).min(10.0) + 2.0;
        let bb = Rect::new(b.x0 - grow, b.y0 - grow, b.x1 + grow, b.y1 + grow).round_out().intersect(&self.scissor());
        if bb.is_empty() {
            return;
        }
        self.rast.reset(bb);
        let rast = &mut self.rast;
        stroke_path(path, stroke, ctm, TOL, &mut |poly| rast.add_polygon(poly));
        self.render_solid(FillRule::NonZero, rgb, ps.alpha, ps.blend);
    }

    fn fill_text_inner(&mut self, run: &TextRun, ps: &PaintState) {
        let Paint::Solid(rgb) = ps.paint else { return };
        let a8 = (ps.alpha.clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
        let sc = self.scissor().to_rect();
        let caches = self.caches;
        let mut local: crate::util::FxHashMap<GlyphKey, Option<Arc<GlyphBitmap>>> = Default::default();
        for g in &run.glyphs {
            if !g.trm.is_finite() {
                continue;
            }
            let em = g.trm.a.abs().max(g.trm.b.abs()).max(g.trm.c.abs()).max(g.trm.d.abs());
            if !(em > 0.0) {
                continue;
            }
            // Cull glyphs far outside the clip.
            let (ox, oy) = (g.trm.e, g.trm.f);
            if ox < sc.x0 - 2.0 * em || ox > sc.x1 + 2.0 * em || oy < sc.y0 - 2.0 * em || oy > sc.y1 + 2.0 * em {
                continue;
            }
            if em <= MAX_CACHED_GLYPH_PX {
                let (key, ix, iy) = Self::glyph_key(run.font.id, g.gid, &g.trm);
                let cached = match caches {
                    Some(c) => c.glyph_shard(&key).lock().unwrap().get(&key),
                    None => local.get(&key).cloned(),
                };
                let bm = match cached {
                    Some(v) => v,
                    None => {
                        let v = run.font.outline(g.gid).and_then(|p| self.rasterize_glyph(&p, &key));
                        match caches {
                            Some(c) => c.glyph_shard(&key).lock().unwrap().insert(key, v.clone()),
                            None => {
                                local.insert(key, v.clone());
                            }
                        }
                        v
                    }
                };
                if let Some(bm) = bm {
                    self.blit_glyph(&bm, ix, iy, rgb, a8, ps.blend);
                }
            } else {
                let Some(path) = run.font.outline(g.gid) else { continue };
                let bb = path.transformed_bounds(&g.trm).round_out().intersect(&self.scissor());
                if bb.is_empty() {
                    continue;
                }
                self.rast.reset(bb);
                self.rast.add_path(&path, &g.trm, TOL);
                self.render_solid(FillRule::NonZero, rgb, ps.alpha, ps.blend);
            }
        }
    }

    fn stroke_text_inner(&mut self, run: &TextRun, stroke: &StrokeState, ctm: &Matrix, ps: &PaintState) {
        let Some(inv) = ctm.invert() else { return };
        for g in &run.glyphs {
            let Some(path) = run.font.outline(g.gid) else { continue };
            let m = g.trm.concat(&inv);
            let user = path.transformed(&m);
            self.stroke_path(&user, stroke, ctm, ps);
        }
    }

}
