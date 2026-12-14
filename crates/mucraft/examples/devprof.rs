//! Times each device call category while rendering.
use mucraft::geom::{Matrix, Rect};
use mucraft::raster::path::Path;
use mucraft::raster::pixmap::{BlendMode, Pixmap};
use mucraft::raster::stroke::StrokeState;
use mucraft::render::device::*;
use mucraft::render::draw::DrawDevice;
use mucraft::render::image::Image;
use mucraft::render::shading::Shading;
use std::collections::BTreeMap;
use std::time::Instant;

static mut AREA: f64 = 0.0;
struct Prof<'a> { d: DrawDevice<'a>, t: BTreeMap<&'static str, (u32, f64)> }
macro_rules! timed { ($s:ident, $n:expr, $e:expr) => {{ let t = Instant::now(); let r = $e; let e = $s.t.entry($n).or_insert((0, 0.0)); e.0 += 1; e.1 += t.elapsed().as_secs_f64(); r }} }
impl Device for Prof<'_> {
    fn fill_path(&mut self, p: &Path, eo: bool, m: &Matrix, ps: &PaintState) { let r = p.transformed_bounds(m); let big = r.width() * r.height() > 100000.0; if p.as_rect().is_some() { unsafe { AREA += (r.width() * r.height()) as f64; } } timed!(self, if p.as_rect().is_some() { if big {"fill_rect_big"} else {"fill_rect"} } else {"fill_path"}, self.d.fill_path(p, eo, m, ps)) }
    fn stroke_path(&mut self, p: &Path, s: &StrokeState, m: &Matrix, ps: &PaintState) { timed!(self, "stroke", self.d.stroke_path(p, s, m, ps)) }
    fn clip_path(&mut self, p: &Path, eo: bool, m: &Matrix) { timed!(self, "clip_path", self.d.clip_path(p, eo, m)) }
    fn clip_stroke_path(&mut self, p: &Path, s: &StrokeState, m: &Matrix) { timed!(self, "clip_stroke", self.d.clip_stroke_path(p, s, m)) }
    fn fill_text(&mut self, r: &TextRun, ps: &PaintState) { timed!(self, "fill_text", self.d.fill_text(r, ps)) }
    fn stroke_text(&mut self, r: &TextRun, s: &StrokeState, m: &Matrix, ps: &PaintState) { timed!(self, "stroke_text", self.d.stroke_text(r, s, m, ps)) }
    fn clip_text(&mut self, r: &[TextRun]) { timed!(self, "clip_text", self.d.clip_text(r)) }
    fn fill_image(&mut self, i: &Image, m: &Matrix, a: f32, b: BlendMode) { timed!(self, "fill_image", self.d.fill_image(i, m, a, b)) }
    fn fill_image_mask(&mut self, i: &Image, m: &Matrix, ps: &PaintState) { timed!(self, "fill_image_mask", self.d.fill_image_mask(i, m, ps)) }
    fn clip_image_mask(&mut self, i: &Image, m: &Matrix) { timed!(self, "clip_image_mask", self.d.clip_image_mask(i, m)) }
    fn fill_shade(&mut self, s: &Shading, m: &Matrix, a: f32, b: BlendMode) { timed!(self, "fill_shade", self.d.fill_shade(s, m, a, b)) }
    fn pop_clip(&mut self) { timed!(self, "pop_clip", self.d.pop_clip()) }
    fn begin_softmask(&mut self, a: Rect, l: bool, b: [f32; 3]) { timed!(self, "softmask", self.d.begin_softmask(a, l, b)) }
    fn end_softmask(&mut self, t: Option<&dyn Fn(f32) -> f32>) { timed!(self, "softmask", self.d.end_softmask(t)) }
    fn begin_group(&mut self, a: Rect, i: bool, k: bool, b: BlendMode, al: f32) { timed!(self, "group", self.d.begin_group(a, i, k, b, al)) }
    fn end_group(&mut self) { timed!(self, "group", self.d.end_group()) }
    fn clip_bounds(&self) -> Rect { self.d.clip_bounds() }
}

fn main() {
    let a: Vec<String> = std::env::args().collect();
    let doc = mucraft::Document::open(&a[1]).unwrap();
    let dpi: f32 = a.get(2).map(|s| s.parse().unwrap()).unwrap_or(300.0);
    let mut tot: BTreeMap<&'static str, (u32, f64)> = BTreeMap::new();
    let t0 = Instant::now();
    for i in 0..doc.page_count() {
        let p = doc.page(i).unwrap();
        let (ctm, ir) = mucraft::render::page_transform(&p, dpi / 72.0, 0);
        let pix = Pixmap::filled(ir, 3, false, 255);
        let mut dev = Prof { d: DrawDevice::new(pix, Some(doc.caches())), t: BTreeMap::new() };
        mucraft::render::run_page(&p, &mut dev, ctm, true);
        for (k, v) in dev.t { let e = tot.entry(k).or_insert((0, 0.0)); e.0 += v.0; e.1 += v.1; }
    }
    println!("total {:.1} ms, rect area {:.1} Mpx", t0.elapsed().as_secs_f64() * 1000.0, unsafe { AREA } / 1e6);
    for (k, v) in tot { println!("{k:16} {:8} calls {:8.1} ms", v.0, v.1 * 1000.0); }
}
