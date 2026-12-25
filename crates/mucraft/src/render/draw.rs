//! The rasterizing device: paints into pixmaps with anti-aliasing, clip
//! masks, soft masks, transparency groups, a glyph cache and image sampling.

use super::cache::{DocCaches, GlyphBitmap, GlyphKey};
use super::device::{CmykConv, Device, Ink, Paint, PaintState, TextRun};
use super::image::Image;
use super::sample::{grid_fit, Sampler, Scratch};
use super::shading::{ShadeKind, Shading};
use crate::codec::par_bands;
use crate::geom::{IRect, Matrix, Rect};
use crate::raster::path::Path;
use crate::raster::pixmap::{composite, fill_opaque, gray_as_rgb, mul255, paint_bitmap, paint_rgba_span, paint_solid_span, with_opaque, BlendMode, Pixmap};
use crate::raster::rasterizer::{Cover, FillRule, Rasterizer};
use crate::raster::stroke::{stroke_path, StrokeState};
use crate::util::wide;
use std::collections::HashMap;
use std::sync::Arc;

const TOL: f32 = 0.25;
const MAX_CACHED_GLYPH_PX: f32 = 256.0;

#[derive(Clone)]
struct Clip {
    scissor: IRect,
    /// Alpha mask covering exactly `scissor`.
    mask: Option<Arc<Pixmap>>,
}

impl Clip {
    fn is(&self, other: &Clip) -> bool {
        self.scissor == other.scissor && self.mask.as_ref().map(Arc::as_ptr) == other.mask.as_ref().map(Arc::as_ptr)
    }
}

/// The last clip that a path made: drawings clip many shapes that follow
/// each other to the same one.
struct LastClip {
    path: Path,
    even_odd: bool,
    ctm: Matrix,
    under: Clip,
    made: Clip,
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
/// pixel's colour changes by the difference in how the inks look. Where no
/// ink is yet, the element has its own colour `rgb`.
#[allow(clippy::too_many_arguments)]
fn overprint_span(layer: &mut Layer, y: i32, x: i32, cov: &[u8], mask: Option<&[u8]>, rgb: [u8; 3], a8: u8, ink: &Ink, conv: &CmykConv) {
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
        let d_old = conv(old);
        let d_new = if old == [0; 4] { std::array::from_fn(|c| (mul255(rgb[c] as u32, a) + mul255(d_old[c] as u32, 255 - a)).min(255) as u8) } else { conv(new) };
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
            overprint_span(layer, y, x, cov, mask, rgb, a8, ink, conv);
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
    let mut last = ([0; 3], rgb_to_ink([0; 3]));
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
            let rgb = if sa == 255 { [src[i * 4], src[i * 4 + 1], src[i * 4 + 2]] } else { [un(src[i * 4]), un(src[i * 4 + 1]), un(src[i * 4 + 2])] };
            if last.0 != rgb {
                last = (rgb, rgb_to_ink(rgb));
            }
            let ink = Ink { replace: last.1, mask: 0xF, mix: None };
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
        let w = rr.width() as usize;
        let s = &src.row(y, rr.x0)[..w * src.n];
        let d = &mut out.row_mut(y, rr.x0)[..w * 4];
        match (src.n, src.alpha) {
            (4, true) => d.copy_from_slice(s),
            (3, _) => with_opaque(s, d),
            (1, true) => d.chunks_exact_mut(4).zip(s).for_each(|(d, &a)| d[3] = a),
            _ => {}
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
    last_clip: Option<LastClip>,
    rast: Rasterizer,
    caches: Option<&'a DocCaches>,
    cov: Vec<u8>,
    rowbuf: Vec<u8>,
    /// Overprint simulation: CMYK inks to RGB.
    sim: Option<Arc<CmykConv>>,
    /// The inks of the element being painted.
    cur_ink: Option<Ink>,
}

/// The samples of a pixel in each direction where it is covered with cells.
pub const CELL_SAMPLES: f32 = 8.0;

impl<'a> DrawDevice<'a> {
    pub fn new(pix: Pixmap, caches: Option<&'a DocCaches>) -> Self {
        let r = pix.rect();
        DrawDevice {
            layers: vec![Layer::new(pix, LayerKind::Base)],
            clips: vec![Clip { scissor: r, mask: None }],
            last_clip: None,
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
    fn ko_begin(&mut self, area: Rect, alpha: f32, blend: BlendMode) -> bool {
        let top = self.layers.last().unwrap();
        let LayerKind::Group { knockout: true, initial, .. } = &top.kind else { return false };
        // What is opaque hides the elements below it as it is.
        if alpha >= 1.0 && blend == BlendMode::Normal && top.ink.is_none() {
            return false;
        }
        let r = area.round_out().intersect(&self.scissor());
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

    /// Merges a knockout element into its group by the element's shape f:
    /// group * (1 - f) + element - initial backdrop * (1 - f), since the
    /// element holds the initial backdrop where its shape does not cover.
    fn ko_end(&mut self) {
        if !matches!(self.layers.last().map(|l| &l.kind), Some(LayerKind::KoElement)) || self.layers.len() < 2 {
            return;
        }
        let e = self.layers.pop().unwrap();
        let g = self.layers.last_mut().unwrap();
        let r = e.pix.rect().intersect(&g.pix.rect());
        let Some(shape) = &e.shape else { return };
        let LayerKind::Group { initial, .. } = &g.kind else { return };
        let (ipix, iink) = initial.as_ref().map_or((None, None), |i| (i.0.as_ref(), i.1.as_ref()));
        let merge = |d: &mut u8, s: u8, init: u8, f: u32| {
            *d = (s as i32 + ((*d as i32 - init as i32) * (255 - f as i32) + 127).div_euclid(255)).clamp(0, 255) as u8;
        };
        for y in r.y0..r.y1 {
            let w = r.width() as usize;
            let sh = &shape.row(y, r.x0)[..w];
            let ep = &e.pix.row(y, r.x0)[..w * 4];
            let ip = ipix.map(|p| p.row(y, r.x0));
            let gp = g.pix.row_mut(y, r.x0);
            for i in 0..w {
                let k = sh[i] as u32;
                if k == 0 {
                    continue;
                }
                for c in i * 4..i * 4 + 4 {
                    merge(&mut gp[c], ep[c], ip.map_or(0, |p| p[c]), k);
                }
            }
            if let (Some(eg), Some(gg)) = (&e.galpha, g.galpha.as_mut()) {
                let er = &eg.row(y, r.x0)[..w];
                let grw = gg.row_mut(y, r.x0);
                for i in 0..w {
                    merge(&mut grw[i], er[i], 0, sh[i] as u32);
                }
            }
            if let (Some(ei), Some(gi)) = (&e.ink, g.ink.as_mut()) {
                let er = &ei.row(y, r.x0)[..w * 4];
                let ir = iink.map(|p| p.row(y, r.x0));
                let grw = gi.row_mut(y, r.x0);
                for i in (0..w).filter(|&i| sh[i] != 0) {
                    for c in i * 4..i * 4 + 4 {
                        merge(&mut grw[c], er[c], ir.map_or(0, |p| p[c]), sh[i] as u32);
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
        let direct = a8 == 255 && blend == BlendMode::Normal && clip.mask.is_none() && layer.pix.n >= 3 && layer.shape.is_none() && layer.galpha.is_none() && layer.ink.is_none();
        self.rast.render(rule, &mut |y, x, Cover { cov, full }| {
            if y < sc.y0 || y >= sc.y1 {
                return;
            }
            let x0 = x.max(sc.x0);
            let x1 = (x + cov.len() as i32).min(sc.x1);
            if x0 >= x1 {
                return;
            }
            if full && direct {
                let n = layer.pix.n;
                return fill_opaque(layer.pix.row_mut(y, x0), n, (x1 - x0) as usize, rgb);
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
        self.rast.render(rule, &mut |y, x, Cover { cov, full }| {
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
                Some(pm) if full => row[..c.len()].copy_from_slice(&pm.row(y, x0)[..c.len()]),
                Some(pm) => {
                    for ((o, c), p) in row.iter_mut().zip(c).zip(pm.row(y, x0)) {
                        *o = mul255(*c as u32, *p as u32) as u8;
                    }
                }
                None => row[..c.len()].copy_from_slice(c),
            }
        });
        // One that covers everything is the scissor alone.
        let mask = if m.data.iter().all(|&v| v == 255) { None } else { Some(Arc::new(m)) };
        self.push_clip(Clip { scissor: sc, mask });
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

    /// Where a glyph goes, in quarters of a pixel. Small glyphs of level or
    /// upright lines stand on whole ones, so that a line is even and sharp.
    fn glyph_key(font_id: usize, gid: u32, trm: &Matrix) -> (GlyphKey, i32, i32) {
        let small = trm.c.hypot(trm.d) < 48.0;
        let near = |v: f32, whole: bool| if small && whole { (v + 0.5).floor() } else { v + 0.125 };
        let (e, f) = (near(trm.e, trm.a == 0.0 && trm.d == 0.0), near(trm.f, trm.b == 0.0 && trm.c == 0.0));
        let (ix, iy) = (e.floor(), f.floor());
        let fx = ((e - ix) * 4.0) as u8 & 3;
        let fy = ((f - iy) * 4.0) as u8 & 3;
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
        // With what paint_bitmap() reads past the last row.
        let mut data = vec![0u8; (w * h) as usize + 8];
        self.rast.render(FillRule::NonZero, &mut |y, x, Cover { cov, .. }| {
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
        let plain = clip.mask.is_none() && layer.shape.is_none() && layer.galpha.is_none() && layer.ink.is_none();
        if plain && a8 == 255 && blend == BlendMode::Normal {
            let from = ((r.y0 - gy0) * g.w + (r.x0 - gx0)) as usize;
            if paint_bitmap(&mut layer.pix, r, &g.data[from..], g.w as usize, rgb) {
                return;
            }
        }
        for y in r.y0..r.y1 {
            let off = ((y - gy0) * g.w + (r.x0 - gx0)) as usize;
            let c = &g.data[off..off + w];
            let m = clip.mask.as_ref().map(|m| &m.row(y, r.x0)[..w]);
            span_solid(layer, y, r.x0, c, m, rgb, a8, blend, &cx);
        }
    }

    fn shade_rows(&mut self, sh: &Shading, ctm: &Matrix, area: IRect, f: &mut dyn FnMut(&mut Self, i32, i32, &[u8])) {
        let Some(inv) = ctm.invert() else { return };
        let aw = area.width() as usize;
        let mut row = vec![0u8; aw * 4];
        // What shows where the shading itself paints nothing.
        let back = sh.background.map_or([0; 4], |c| [c[0], c[1], c[2], 255]);
        // The colours along the way of a gradient, and then that.
        let lut: Vec<[u8; 4]> = sh.lut.iter().map(|c| [c[0], c[1], c[2], 255]).chain([back]).collect();
        // A pixel to the right, and the middle of the first of a row.
        let (ax, ay) = (inv.a, inv.b);
        let start = |y: i32| inv.transform_xy(area.x0 as f32 + 0.5, y as f32 + 0.5);
        let mut at = vec![NOWHERE; aw];
        match &sh.kind {
            ShadeKind::Axial { coords, extend } => {
                let (x0, y0, x1, y1) = (coords[0], coords[1], coords[2], coords[3]);
                let (dx, dy) = (x1 - x0, y1 - y0);
                let dd = dx * dx + dy * dy;
                if dd <= 0.0 || sh.lut.len() < 256 {
                    return;
                }
                let step = (ax * dx + ay * dy) / dd;
                let mut last = f32::NAN;
                for y in area.y0..area.y1 {
                    let (px, py) = start(y);
                    let t = ((px - x0) * dx + (py - y0) * dy) / dd;
                    // Along the page every row is like the one before.
                    if t != last {
                        axial_row(&mut at, t, step, *extend);
                        row.as_chunks_mut::<4>().0.iter_mut().zip(&at).for_each(|(o, &i)| *o = lut[i as usize]);
                        last = t;
                    }
                    if back[3] != 0 || at.iter().any(|&i| i != NOWHERE) {
                        f(self, y, area.x0, &row);
                    }
                }
            }
            ShadeKind::Radial { coords, extend } => {
                if sh.lut.len() < 256 {
                    return;
                }
                for y in area.y0..area.y1 {
                    radial_row(&mut at, start(y), (ax, ay), coords, *extend);
                    if back[3] != 0 || at.iter().any(|&i| i != NOWHERE) {
                        row.as_chunks_mut::<4>().0.iter_mut().zip(&at).for_each(|(o, &i)| *o = lut[i as usize]);
                        f(self, y, area.x0, &row);
                    }
                }
            }
            ShadeKind::Function { domain, matrix } => {
                let Some(minv) = matrix.invert() else { return };
                let full = inv.concat(&minv);
                let (u0, u1, v0, v1) = (domain[0].min(domain[1]), domain[0].max(domain[1]), domain[2].min(domain[3]), domain[2].max(domain[3]));
                // The colour at a place in the device, and whether there is one.
                let color = |x: f32, y: f32| -> Option<[f32; 3]> {
                    let (u, v) = full.transform_xy(x, y);
                    (u >= u0 && u <= u1 && v >= v0 && v <= v1).then(|| sh.eval_xy(u, v).map(|c| c * 255.0))
                };
                // Squares of SQUARE pixels: where the colours at the corners
                // tell those at five places inside, they tell all.
                const SQUARE: usize = 8;
                let bytes = |c: [f32; 3]| [(c[0] + 0.5) as u8, (c[1] + 0.5) as u8, (c[2] + 0.5) as u8, 255];
                let across = aw.div_ceil(SQUARE);
                let corners = |y: i32| -> Vec<Option<[f32; 3]>> { (0..=across).map(|i| color((area.x0 + (i * SQUARE) as i32) as f32, y as f32)).collect() };
                let mut top = corners(area.y0);
                let mut buf = vec![0u8; aw * 4 * SQUARE];
                for y in (area.y0..area.y1).step_by(SQUARE) {
                    let bottom = corners(y + SQUARE as i32);
                    let rows = SQUARE.min((area.y1 - y) as usize);
                    for i in 0..across {
                        let x = i * SQUARE;
                        let left = (area.x0 + x as i32) as f32;
                        let smooth = match (top[i], top[i + 1], bottom[i], bottom[i + 1]) {
                            (Some(a), Some(b), Some(c), Some(d)) => {
                                let mix = move |u: f32, v: f32| -> [f32; 3] { std::array::from_fn(|k| (a[k] * (1.0 - u) + b[k] * u) * (1.0 - v) + (c[k] * (1.0 - u) + d[k] * u) * v) };
                                let near = |u: f32, v: f32| {
                                    let m = mix(u, v);
                                    color(left + u * SQUARE as f32, y as f32 + v * SQUARE as f32).is_some_and(|c| (0..3).all(|k| (c[k] - m[k]).abs() <= 1.0))
                                };
                                [(0.5, 0.5), (0.2, 0.3), (0.8, 0.2), (0.3, 0.8), (0.7, 0.7)].into_iter().all(|(u, v)| near(u, v)).then_some(mix)
                            }
                            _ => None,
                        };
                        for r in 0..rows {
                            let out = &mut buf[(r * aw + x) * 4..(r * aw + (x + SQUARE).min(aw)) * 4];
                            for (k, o) in out.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                                let (u, v) = (k as f32 + 0.5, r as f32 + 0.5);
                                *o = match &smooth {
                                    Some(mix) => bytes(mix(u / SQUARE as f32, v / SQUARE as f32)),
                                    None => color(left + u, y as f32 + v).map_or(back, bytes),
                                };
                            }
                        }
                    }
                    for (r, row) in buf.chunks_exact(aw * 4).take(rows).enumerate() {
                        if row.as_chunks::<4>().0.iter().any(|p| p[3] != 0) {
                            f(self, y + r as i32, area.x0, row);
                        }
                    }
                    top = bottom;
                }
            }
            ShadeKind::Mesh { tris } => {
                // Rasterize triangles into an RGBA buffer covering `area`.
                let ah = area.height() as usize;
                let mut buf = back.repeat(aw * ah);
                let lut = sh.uses_function_lut();
                // Triangles that follow each other share corners.
                let mut before = [([f32::NAN; 4], [0u8; 3]); 3];
                for t in tris {
                    let p: [(f32, f32); 3] = t.map(|v| ctm.transform_xy(v.x, v.y));
                    let cols: [[f32; 4]; 3] = if lut {
                        t.map(|v| [v.c[0], 0.0, 0.0, 0.0])
                    } else {
                        let now: [([f32; 4], [u8; 3]); 3] = std::array::from_fn(|k| {
                            let c = t[k].c;
                            (c, before.iter().find(|b| b.0 == c).map_or_else(|| sh.eval_vertex(&c), |b| b.1))
                        });
                        before = now;
                        now.map(|(_, c)| [c[0] as f32, c[1] as f32, c[2] as f32, 0.0])
                    };
                    let miny = p.iter().map(|q| q.1).fold(f32::MAX, f32::min).floor().max(area.y0 as f32) as i32;
                    let maxy = p.iter().map(|q| q.1).fold(f32::MIN, f32::max).ceil().min(area.y1 as f32) as i32;
                    let minx = p.iter().map(|q| q.0).fold(f32::MAX, f32::min).floor().max(area.x0 as f32) as i32;
                    let maxx = p.iter().map(|q| q.0).fold(f32::MIN, f32::max).ceil().min(area.x1 as f32) as i32;
                    let det = (p[1].0 - p[0].0) * (p[2].1 - p[0].1) - (p[2].0 - p[0].0) * (p[1].1 - p[0].1);
                    if det.abs() < 1e-9 {
                        continue;
                    }
                    // The shares of the corners grow evenly to the right.
                    const E: f32 = -1e-4;
                    let steps = [(p[1].1 - p[2].1) / det, (p[2].1 - p[0].1) / det, (p[0].1 - p[1].1) / det];
                    for y in miny..maxy {
                        let (px, py) = (minx as f32 + 0.5, y as f32 + 0.5);
                        let l1 = ((p[1].0 - px) * (p[2].1 - py) - (p[2].0 - px) * (p[1].1 - py)) / det;
                        let l2 = ((p[2].0 - px) * (p[0].1 - py) - (p[0].0 - px) * (p[2].1 - py)) / det;
                        let l = [l1, l2, 1.0 - l1 - l2];
                        // Where all of them are there.
                        let (mut from, mut to) = (0.0f32, (maxx - minx) as f32);
                        for (l, s) in l.into_iter().zip(steps) {
                            if s > 0.0 {
                                from = from.max(((E - l) / s).ceil());
                            } else if s < 0.0 {
                                to = to.min(((E - l) / s).floor() + 1.0);
                            } else if l < E {
                                to = 0.0;
                            }
                        }
                        if !(from < to) {
                            continue;
                        }
                        let o = (((y - area.y0) as usize) * aw + (minx - area.x0) as usize + from as usize) * 4;
                        let out = buf[o..o + (to - from) as usize * 4].as_chunks_mut::<4>().0;
                        let first: [f32; 3] = std::array::from_fn(|k| l[k] + steps[k] * from);
                        let at = |k: usize| (0..3).map(|i| first[i] * cols[i][k]).sum::<f32>();
                        let by = |k: usize| (0..3).map(|i| steps[i] * cols[i][k]).sum::<f32>();
                        if lut {
                            // Places in the table, as `eval_vertex` has them.
                            let (d0, d1) = sh.domain;
                            let k = if d1 != d0 { 255.0 / (d1 - d0) } else { 0.0 };
                            let (from, step) = ((at(0) - d0) * k + 0.5, by(0) * k);
                            for (i, o) in out.iter_mut().enumerate() {
                                let c = sh.lut[((from + step * i as f32).clamp(0.0, 255.0) as usize).min(255)];
                                *o = [c[0], c[1], c[2], 255];
                            }
                        } else {
                            mesh_row(out, [at(0), at(1), at(2)], [by(0), by(1), by(2)]);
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

    /// Draws an opaque image straight into the page, on all cores, when
    /// nothing has to be blended; false when that is not the case.
    fn copy_image(&mut self, s: &Sampler, area: IRect, alpha: f32, blend: BlendMode) -> bool {
        let layer = self.layers.last_mut().unwrap();
        let plain = layer.shape.is_none() && layer.galpha.is_none() && layer.ink.is_none();
        let masked = self.clips.last().unwrap().mask.is_some();
        let dst = &mut layer.pix;
        if s.n == 4 || dst.n < 3 || alpha < 1.0 || blend != BlendMode::Normal || masked || !plain || area.intersect(&dst.rect()) != area {
            return false;
        }
        let (n, stride) = (dst.n, dst.stride());
        let left = (area.x0 - dst.x) as usize * n;
        let rows = (area.y0 - dst.y) as usize * stride..(area.y1 - dst.y) as usize * stride;
        let min = (1usize << 15).div_ceil(area.width() as usize);
        par_bands(&mut dst.data[rows], stride, min, |first, band| {
            let direct = s.n == n;
            let (mut tmp, mut px) = (Scratch::default(), vec![0u8; if direct { 0 } else { area.width() as usize * s.n }]);
            for (k, row) in band.chunks_exact_mut(stride).enumerate() {
                let cols = s.span(first + k);
                let out = &mut row[left + cols.start * n..left + cols.end * n];
                if direct {
                    s.row(first + k, cols, out, &mut tmp);
                    continue;
                }
                s.row(first + k, cols, &mut px, &mut tmp);
                match (s.n, n) {
                    (1, _) => gray_as_rgb(&px, out, n),
                    _ => with_opaque(&px[..out.len() / 4 * 3], out),
                }
            }
        });
        true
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

/// The place in a table of 256 colours, and after them, for no colour.
const NOWHERE: u32 = 256;

wide! {
    /// The places along an axial gradient of a row of pixels, the first at
    /// `t`, each `step` farther.
    fn axial_row(out: &mut [u32], t: f32, step: f32, extend: (bool, bool)) {
        let (before, after) = (if extend.0 { f32::NEG_INFINITY } else { 0.0 }, if extend.1 { f32::INFINITY } else { 1.0 });
        for (i, o) in out.iter_mut().enumerate() {
            let t = t + step * i as i32 as f32;
            let v = (t.clamp(0.0, 1.0) * 255.0 + 0.5) as i32 as u32;
            *o = if (t >= before) & (t <= after) { v } else { NOWHERE };
        }
    }
}

wide! {
    /// The places between the two circles of a radial gradient of a row of
    /// pixels, the first at `p`, each `step` farther: the larger of the two
    /// where the radius is not negative.
    fn radial_row(out: &mut [u32], p: (f32, f32), step: (f32, f32), coords: &[f32; 6], extend: (bool, bool)) {
        let [x0, y0, r0, x1, y1, r1] = *coords;
        let (dx, dy, dr) = (x1 - x0, y1 - y0, r1 - r0);
        let a = dx * dx + dy * dy - dr * dr;
        let line = a.abs() < 1e-6;
        let (before, after) = (if extend.0 { f32::NEG_INFINITY } else { 0.0 }, if extend.1 { f32::INFINITY } else { 1.0 });
        // No place is not a number, which no comparison is true for.
        let good = |s: f32| (r0 + s * dr >= 0.0) & (s >= before) & (s <= after);
        let index = |s: f32| (s.clamp(0.0, 1.0) * 255.0 + 0.5) as i32 as u32;
        for (i, o) in out.iter_mut().enumerate() {
            let i = i as i32 as f32;
            let (x, y) = (p.0 + step.0 * i - x0, p.1 + step.1 * i - y0);
            let b = x * dx + y * dy + r0 * dr;
            let c = x * x + y * y - r0 * r0;
            let root = (b * b - a * c).sqrt();
            let (s1, s2) = ((b + root) / a, (b - root) / a);
            let one = if b.abs() > 1e-9 { c / (2.0 * b) } else { f32::NAN };
            let far = if line { one } else if s1 > s2 { s1 } else { s2 };
            let near = if line { f32::NAN } else if s1 > s2 { s2 } else { s1 };
            *o = if good(far) { index(far) } else if good(near) { index(near) } else { NOWHERE };
        }
    }
}

wide! {
    /// Opaque pixels of colours that grow evenly.
    fn mesh_row(out: &mut [[u8; 4]], from: [f32; 3], step: [f32; 3]) {
        for (i, o) in out.iter_mut().enumerate() {
            let i = i as i32 as f32;
            let c = |k: usize| (from[k] + step[k] * i).clamp(0.0, 255.0) as i32 as u8;
            *o = [c(0), c(1), c(2), 255];
        }
    }
}

/// The alpha of `n`-byte pixels (opaque without one).
fn alphas<'b>(px: &'b [u8], n: usize, buf: &'b mut Vec<u8>) -> &'b [u8] {
    if n == 1 {
        return px;
    }
    buf.clear();
    if n == 4 {
        buf.extend(px.chunks_exact(4).map(|p| p[3]));
    } else {
        buf.resize(px.len() / n, 255);
    }
    buf
}

impl Device for DrawDevice<'_> {
    fn fill_path(&mut self, path: &Path, even_odd: bool, ctm: &Matrix, ps: &PaintState) {
        if !matches!(ps.paint, Paint::Solid(_)) {
            return;
        }
        self.cur_ink = ps.ink;
        let ko = self.ko_begin(path.transformed_bounds(ctm), ps.alpha, ps.blend);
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
        let grow = crate::raster::stroke::reach(path, stroke, ctm);
        let ko = self.ko_begin(Rect::new(b.x0 - grow, b.y0 - grow, b.x1 + grow, b.y1 + grow), ps.alpha, ps.blend);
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
        if let Some(l) = self.last_clip.as_ref().filter(|l| l.even_odd == even_odd && l.ctm == *ctm && l.under.is(self.clip()) && l.path == *path) {
            let made = l.made.clone();
            return self.push_clip(made);
        }
        let bb = path.transformed_bounds(ctm).round_out();
        let target = bb.intersect(&self.clip().scissor);
        self.rast.reset(target);
        self.rast.add_path(path, ctm, TOL);
        let under = self.clip().clone();
        self.render_clip_mask(if even_odd { FillRule::EvenOdd } else { FillRule::NonZero }, target);
        self.last_clip = Some(LastClip { path: path.clone(), even_odd, ctm: *ctm, under, made: self.clip().clone() });
    }

    fn clip_stroke_path(&mut self, path: &Path, stroke: &StrokeState, ctm: &Matrix) {
        let b = path.transformed_bounds(ctm);
        let grow = crate::raster::stroke::reach(path, stroke, ctm);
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
        let ko = self.ko_begin(bb, ps.alpha, ps.blend);
        self.fill_text_inner(run, ps);
        if ko {
            self.ko_end();
        }
    }

    fn stroke_text(&mut self, run: &TextRun, stroke: &StrokeState, ctm: &Matrix, ps: &PaintState) {
        let ko = self.ko_begin(Self::text_path_bbox(run), ps.alpha, ps.blend);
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
        let ctm = &grid_fit(img, ctm);
        let area = ctm.transform_rect(&Rect::new(0.0, 0.0, 1.0, 1.0)).round_out().intersect(&self.scissor());
        if area.is_empty() {
            return;
        }
        self.cur_ink = None;
        let ko = self.ko_begin(area.to_rect(), alpha, blend);
        if let Some(s) = Sampler::new(img, ctm, area) {
            if img.is_stencil() || !self.copy_image(&s, area, alpha, blend) {
                let mut rgba = std::mem::take(&mut self.rowbuf);
                s.rows(|j, cols, px| {
                    let src = match s.n {
                        4 => px,
                        n => {
                            rgba.clear();
                            match n {
                                3 => {
                                    rgba.resize(px.len() / 3 * 4, 0);
                                    with_opaque(px, &mut rgba);
                                }
                                _ if img.gray => {
                                    rgba.resize(px.len() * 4, 0);
                                    gray_as_rgb(px, &mut rgba, 4);
                                }
                                _ => rgba.extend(px.iter().flat_map(|&a| [a; 4])),
                            }
                            &rgba[..]
                        }
                    };
                    self.paint_rows_rgba(area.y0 + j as i32, area.x0 + cols.start as i32, src, alpha, blend);
                });
                self.rowbuf = rgba;
            }
        }
        if ko {
            self.ko_end();
        }
    }

    fn fill_image_mask(&mut self, img: &Image, ctm: &Matrix, ps: &PaintState) {
        let Paint::Solid(rgb) = ps.paint else { return };
        let ctm = &grid_fit(img, ctm);
        let area = ctm.transform_rect(&Rect::new(0.0, 0.0, 1.0, 1.0)).round_out().intersect(&self.scissor());
        if area.is_empty() {
            return;
        }
        self.cur_ink = ps.ink;
        let ko = self.ko_begin(area.to_rect(), ps.alpha, ps.blend);
        let a8 = (ps.alpha.clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
        let blend = ps.blend;
        if let Some(s) = Sampler::new(img, ctm, area) {
            let clip = self.clips.last().unwrap().clone();
            let cx = Cx { conv: self.sim.as_deref(), ink: self.cur_ink };
            let layer = self.layers.last_mut().unwrap();
            let mut cov = Vec::new();
            // `area` is inside the clip's rectangle already.
            s.rows(|j, cols, px| {
                let (y, x) = (area.y0 + j as i32, area.x0 + cols.start as i32);
                let c = alphas(px, s.n, &mut cov);
                let m = clip.mask.as_ref().map(|m| &m.row(y, x)[..c.len()]);
                span_solid(layer, y, x, c, m, rgb, a8, blend, &cx);
            });
        }
        if ko {
            self.ko_end();
        }
    }

    fn clip_image_mask(&mut self, img: &Image, ctm: &Matrix) {
        let prev = self.clip().clone();
        let ctm = &grid_fit(img, ctm);
        let area = ctm.transform_rect(&Rect::new(0.0, 0.0, 1.0, 1.0)).round_out().intersect(&prev.scissor);
        if area.is_empty() {
            self.push_clip(Clip { scissor: IRect::EMPTY, mask: None });
            return;
        }
        let mut m = Pixmap::new(area, 1, true);
        if let Some(s) = Sampler::new(img, ctm, area) {
            let mut cov = Vec::new();
            s.rows(|j, cols, px| {
                let (y, x) = (area.y0 + j as i32, area.x0 + cols.start as i32);
                let c = alphas(px, s.n, &mut cov);
                let dst = &mut m.row_mut(y, x)[..c.len()];
                match &prev.mask {
                    None => dst.copy_from_slice(c),
                    Some(pm) => {
                        for ((d, &a), &b) in dst.iter_mut().zip(c).zip(pm.row(y, x)) {
                            *d = mul255(a as u32, b as u32) as u8;
                        }
                    }
                }
            });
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
        let ko = self.ko_begin(area.to_rect(), alpha, blend);
        self.shade_rows(shade, ctm, area, &mut |dev, y, x, row| dev.paint_rows_rgba(y, x, row, alpha, blend));
        if ko {
            self.ko_end();
        }
    }

    fn fill_cells(&mut self, cell: &Pixmap, m: &Matrix, area: Rect, alpha: f32, blend: BlendMode) {
        let area = self.scissor().intersect(&area.round_out());
        let Some(inv) = m.invert() else { return };
        if area.is_empty() || cell.w <= 0 || cell.h <= 0 {
            return;
        }
        const N: usize = CELL_SAMPLES as usize;
        // Which column or line of the cell each sample is in.
        let at = |from: i32, count: i32, k: f32, o: f32, size: i32| -> Vec<usize> {
            let place = |i: usize| ((k * (from as f32 + (i as f32 + 0.5) / N as f32) + o).floor() as i32).rem_euclid(size) as usize;
            (0..count as usize * N).map(place).collect()
        };
        // Turned by a quarter, the lines of the cell go down the page.
        let turned = inv.b.abs() >= inv.a.abs();
        let (cols, rows) = if turned {
            (at(area.x0, area.width(), inv.b, inv.f, cell.h), at(area.y0, area.height(), inv.c, inv.e, cell.w))
        } else {
            (at(area.x0, area.width(), inv.a, inv.e, cell.w), at(area.y0, area.height(), inv.d, inv.f, cell.h))
        };
        let (cw, ch) = (cell.w as usize, cell.h as usize);
        // The four bytes of a pixel, 16 bits each: room for all N x N samples.
        let px = |x: usize, y: usize| cell.data[(y * cw + x) * 4..][..4].iter().rev().fold(0u64, |v, &b| v << 16 | b as u64);
        self.cur_ink = None;
        let ko = self.ko_begin(area.to_rect(), alpha, blend);
        // The rows made so far, by the lines they are of: most patterns
        // come back to them soon.
        let mut made: HashMap<&[usize], Vec<u8>> = HashMap::new();
        for (y, lines) in (area.y0..).zip(rows.chunks_exact(N)) {
            if made.len() > 256 {
                made.clear();
            }
            let row = made.entry(lines).or_insert_with(|| {
                let sums: Vec<u64> = (0..if turned { ch } else { cw }).map(|c| lines.iter().map(|&l| if turned { px(l, c) } else { px(c, l) }).sum()).collect();
                let mut row = Vec::with_capacity(area.width() as usize * 4);
                for cols in cols.as_chunks::<N>().0 {
                    let sum: u64 = cols.iter().map(|&c| sums[c]).sum();
                    let v = (sum + 0x0020_0020_0020_0020) >> 6;
                    row.extend([v as u8, (v >> 16) as u8, (v >> 32) as u8, (v >> 48) as u8]);
                }
                row
            });
            self.paint_rows_rgba(y, area.x0, row, alpha, blend);
        }
        if ko {
            self.ko_end();
        }
    }

    fn fill_cell(&mut self, cell: &Pixmap, x: i32, y: i32, clip: IRect) {
        let r = IRect::new(x, y, x + cell.w, y + cell.h).intersect(&clip).intersect(&self.scissor());
        self.cur_ink = None;
        for v in r.y0..r.y1 {
            let row = cell.row(cell.y + v - y, cell.x + r.x0 - x);
            self.paint_rows_rgba(v, r.x0, &row[..r.width() as usize * 4], 1.0, BlendMode::Normal);
        }
    }

    fn fill_shape(&mut self, shape: &GlyphBitmap, x: i32, y: i32, ps: &PaintState) {
        let Paint::Solid(rgb) = ps.paint else { return };
        self.cur_ink = ps.ink;
        let r = IRect::new(x + shape.x, y + shape.y, x + shape.x + shape.w, y + shape.y + shape.h);
        let ko = self.ko_begin(r.to_rect(), ps.alpha, ps.blend);
        self.blit_glyph(shape, x, y, rgb, (ps.alpha.clamp(0.0, 1.0) * 255.0 + 0.5) as u8, ps.blend);
        if ko {
            self.ko_end();
        }
    }

    fn paints_cells(&self) -> bool {
        true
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
            pix.data.as_chunks_mut::<4>().0.fill(b);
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
        let wrapped = self.ko_begin(area, if isolated { alpha } else { 0.0 }, blend);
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

    fn takes_samples(&self) -> bool {
        true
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
        let grow = crate::raster::stroke::reach(path, stroke, ctm);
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
