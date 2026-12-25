//! Content stream interpreter (ISO 32000-1 §8–9, Annex A operators).

use super::colorspace::ColorSpace;
use super::draw::{DrawDevice, CELL_SAMPLES};
use super::device::{Device, GlyphPos, Ink, Paint, PaintState, TextRun};
use super::cache::{GlyphBitmap, GlyphKey};
use super::font::{GlyphProc, PdfFont};
use super::function::Function;
use super::image::Image;
use super::sample::fitted;
use super::shading::Shading;
use crate::geom::{IRect, Matrix, Rect};
use crate::pdf::document::Document;
use crate::pdf::lexer::{Lexer, Token};
use crate::pdf::object::{Dict, Name, ObjRef, Object, Stream};
use crate::pdf::parser::parse_dict_body;
use crate::raster::path::Path;
use crate::raster::pixmap::{BlendMode, Pixmap};
use crate::raster::stroke::{LineCap, LineJoin, StrokeState};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

#[derive(Clone)]
struct GState {
    ctm: Matrix,
    stroke: StrokeState,
    fill_cs: Arc<ColorSpace>,
    fill: Vec<f32>,
    fill_rgb: Option<[u8; 3]>,
    fill_pat: Option<Object>,
    stroke_cs: Arc<ColorSpace>,
    stroke_c: Vec<f32>,
    stroke_rgb: Option<[u8; 3]>,
    stroke_pat: Option<Object>,
    fill_alpha: f32,
    stroke_alpha: f32,
    blend: BlendMode,
    /// The innermost group is a knockout group.
    knockout: bool,
    font: Option<Arc<PdfFont>>,
    size: f32,
    tc: f32,
    tw: f32,
    th: f32,
    tl: f32,
    rise: f32,
    mode: u8,
    clip_depth: u32,
    /// The clip depth the soft mask was put at (0: no soft mask).
    smask_depth: u32,
    /// Overprint for strokes (/OP) and fills (/op), and /OPM.
    op_stroke: bool,
    op_fill: bool,
    opm: u8,
}

impl GState {
    fn new(ctm: Matrix) -> Self {
        let gray = Arc::new(ColorSpace::Gray);
        GState {
            ctm,
            stroke: StrokeState::default(),
            fill_cs: gray.clone(),
            fill: vec![0.0],
            fill_rgb: Some([0, 0, 0]),
            fill_pat: None,
            stroke_cs: gray,
            stroke_c: vec![0.0],
            stroke_rgb: Some([0, 0, 0]),
            stroke_pat: None,
            fill_alpha: 1.0,
            stroke_alpha: 1.0,
            blend: BlendMode::Normal,
            knockout: false,
            font: None,
            size: 0.0,
            tc: 0.0,
            tw: 0.0,
            th: 1.0,
            tl: 0.0,
            rise: 0.0,
            mode: 0,
            clip_depth: 0,
            smask_depth: 0,
            op_stroke: false,
            op_fill: false,
            opm: 0,
        }
    }
}

fn to8(v: f32) -> u8 {
    (v.clamp(0.0, 1.0) * 255.0 + 0.5) as u8
}

fn process_index(name: &str) -> Option<usize> {
    match name {
        "Cyan" => Some(0),
        "Magenta" => Some(1),
        "Yellow" => Some(2),
        "Black" => Some(3),
        _ => None,
    }
}

/// The inks an element in colour space `cs` paints (ISO 32000-1 §8.6.7):
/// with overprint, only its own colorants (for DeviceCMYK with OPM 1 only
/// the nonzero ones); spot colours print over the process inks.
fn ink_for(cs: &ColorSpace, c: &[f32], op: bool, opm: u8) -> Option<Ink> {
    let eq = |cs: &ColorSpace, c: &[f32]| {
        let e = cs.cmyk_equiv(c);
        [to8(e[0]), to8(e[1]), to8(e[2]), to8(e[3])]
    };
    match cs {
        ColorSpace::Cmyk | ColorSpace::Icc { n: 4, .. } => {
            let v = eq(cs, c);
            let mask = if op && opm == 1 { (0..4).filter(|&i| v[i] != 0).fold(0u8, |m, i| m | 1 << i) } else { 0xF };
            Some(Ink { replace: v, mask, mix: None })
        }
        ColorSpace::Gray => Some(Ink { replace: eq(cs, c), mask: if op { 0b1000 } else { 0xF }, mix: None }),
        ColorSpace::Separation { colorant, none, .. } => {
            if *none {
                return Some(Ink { replace: [0; 4], mask: 0, mix: None });
            }
            let t = to8(c.first().copied().unwrap_or(0.0));
            if &**colorant == "All" {
                return Some(Ink { replace: [t; 4], mask: 0xF, mix: None });
            }
            if let Some(i) = process_index(colorant) {
                let mut v = [0u8; 4];
                v[i] = t;
                return Some(Ink { replace: v, mask: if op { 1 << i } else { 0xF }, mix: None });
            }
            let e = eq(cs, c);
            Some(if op { Ink { replace: [0; 4], mask: 0, mix: Some(e) } } else { Ink { replace: e, mask: 0xF, mix: None } })
        }
        ColorSpace::DeviceN { colorants, .. } => {
            if !op {
                return Some(Ink { replace: eq(cs, c), mask: 0xF, mix: None });
            }
            let mut v = [0u8; 4];
            let mut mask = 0u8;
            let mut spots = c.to_vec();
            let mut any_spot = false;
            for (k, name) in colorants.iter().enumerate() {
                let t = c.get(k).copied().unwrap_or(0.0);
                match process_index(name) {
                    Some(i) => {
                        v[i] = to8(t);
                        mask |= 1 << i;
                        if let Some(x) = spots.get_mut(k) {
                            *x = 0.0;
                        }
                    }
                    None if name != "None" => any_spot = true,
                    None => {}
                }
            }
            let mix = any_spot.then(|| eq(cs, &spots));
            Some(Ink { replace: v, mask, mix })
        }
        _ => None,
    }
}

/// Which optional content groups are switched off.
#[derive(Default, Clone)]
pub struct OcConfig {
    pub off: HashSet<ObjRef>,
}

impl OcConfig {
    pub fn load(doc: &Document) -> OcConfig {
        let mut off = HashSet::new();
        let cat = doc.catalog();
        let ocp = doc.dict_get(&cat, b"OCProperties");
        let Some(ocp) = ocp.as_dict() else { return OcConfig { off } };
        let d = doc.dict_get(ocp, b"D");
        let Some(d) = d.as_dict() else { return OcConfig { off } };
        let refs = |o: Object| -> Vec<ObjRef> { o.as_array().map(|a| a.iter().filter_map(|x| x.as_ref()).collect()).unwrap_or_default() };
        if doc.dict_get(d, b"BaseState").is_name(b"OFF") {
            let on: HashSet<ObjRef> = refs(doc.dict_get(d, b"ON")).into_iter().collect();
            for r in refs(doc.dict_get(ocp, b"OCGs")) {
                if !on.contains(&r) {
                    off.insert(r);
                }
            }
        }
        for r in refs(doc.dict_get(d, b"OFF")) {
            off.insert(r);
        }
        OcConfig { off }
    }

    /// Visibility of an /OC entry (OCG or OCMD reference/dict).
    pub fn visible(&self, doc: &Document, oc: &Object) -> bool {
        if self.off.is_empty() {
            return true;
        }
        if let Some(r) = oc.as_ref() {
            if self.off.contains(&r) {
                return false;
            }
        }
        let o = doc.resolve(oc);
        let Some(d) = o.as_dict() else { return true };
        if d.is_type(b"OCMD") {
            let ocgs = d.get(b"OCGs").cloned().unwrap_or(Object::Null);
            let list: Vec<ObjRef> = match doc.resolve(&ocgs) {
                Object::Array(a) => a.iter().filter_map(|x| x.as_ref()).collect(),
                _ => ocgs.as_ref().into_iter().collect(),
            };
            if list.is_empty() {
                return true;
            }
            let states: Vec<bool> = list.iter().map(|r| !self.off.contains(r)).collect();
            return match doc.dict_get(d, b"P").as_name() {
                Some(b"AllOn") => states.iter().all(|&s| s),
                Some(b"AnyOff") => states.iter().any(|&s| !s),
                Some(b"AllOff") => states.iter().all(|&s| !s),
                _ => states.iter().any(|&s| s),
            };
        }
        true
    }
}

pub struct Interp<'a> {
    pub doc: &'a Document,
    dev: &'a mut dyn Device,
    gs: GState,
    stack: Vec<GState>,
    /// The states below this one belong to whoever runs the content stream.
    floor: usize,
    path: Path,
    clip_pending: Option<bool>,
    tm: Matrix,
    tlm: Matrix,
    clip_runs: Vec<TextRun>,
    depth: u32,
    hidden: u32,
    mc: Vec<bool>,
    /// How deep the marked content is that is an artifact.
    artifacts: Vec<u32>,
    base_ctm: Matrix,
    forced_color: bool,
    oc: Arc<OcConfig>,
    /// The forms, masks, patterns and glyphs that are being drawn: none of
    /// them is drawn within itself.
    forms: Vec<ObjRef>,
    /// Operators run in forms, patterns and glyphs; ten times as much for
    /// each in what is within another.
    steps: u32,
    in_text: bool,
    /// The device simulates overprint: paints carry their inks.
    sim: bool,
    /// Pictures of pattern cells, and the bytes they take.
    pictures: HashMap<CellKey, Arc<Pixmap>>,
    picture_bytes: usize,
}

/// What a picture of a pattern cell depends on: the pattern, the first four
/// numbers of its matrix, the part of a pixel it begins at and the colour it
/// is painted in.
type CellKey = (ObjRef, [u32; 4], usize, Option<[u8; 3]>);

const MAX_DEPTH: u32 = 32;
/// Forms that each draw the next many times come to more than anyone waits
/// for; pages of real files stay far below.
const MOST_STEPS: u32 = 20_000_000;

#[inline]
fn num(ops: &[Object], i: usize) -> f32 {
    ops.get(i).and_then(|o| o.as_f32()).unwrap_or(0.0)
}

fn parse_array(lex: &mut Lexer<'_>, depth: u32) -> Object {
    let mut v = Vec::new();
    loop {
        match lex.next_token() {
            Token::ArrayClose | Token::Eof => break,
            Token::Int(i) => v.push(Object::Int(i)),
            Token::Real(r) => v.push(Object::Real(r)),
            Token::String(s) => v.push(Object::String(Arc::from(s))),
            Token::Name(n) => v.push(Object::Name(Name::new(&n))),
            Token::ArrayOpen if depth < 16 => v.push(parse_array(lex, depth + 1)),
            Token::DictOpen => v.push(parse_dict_body(lex, 0).map(Object::from).unwrap_or(Object::Null)),
            Token::Keyword(b"true") => v.push(Object::Bool(true)),
            Token::Keyword(b"false") => v.push(Object::Bool(false)),
            Token::Keyword(b"null") => v.push(Object::Null),
            Token::Keyword(_) => {
                // Operator inside an array: malformed; stop.
                break;
            }
            _ => {}
        }
    }
    Object::Array(Arc::new(v))
}

impl<'a> Interp<'a> {
    pub fn new(doc: &'a Document, dev: &'a mut dyn Device, ctm: Matrix, oc: Arc<OcConfig>) -> Self {
        let sim = dev.simulates_overprint();
        Interp {
            doc,
            dev,
            gs: GState::new(ctm),
            stack: Vec::new(),
            floor: 0,
            path: Path::new(),
            clip_pending: None,
            tm: Matrix::IDENTITY,
            tlm: Matrix::IDENTITY,
            clip_runs: Vec::new(),
            depth: 0,
            hidden: 0,
            artifacts: Vec::new(),
            mc: Vec::new(),
            base_ctm: ctm,
            forced_color: false,
            oc,
            forms: Vec::new(),
            steps: 0,
            in_text: false,
            sim,
            pictures: HashMap::new(),
            picture_bytes: 0,
        }
    }

    /// Runs a content stream with resources `res`, restoring the graphics
    /// state afterwards. A `Q` without its `q` in the stream does nothing.
    pub fn run(&mut self, content: &[u8], res: Option<&Arc<Dict>>) {
        let level = self.stack.len();
        let floor = std::mem::replace(&mut self.floor, level);
        let saved = self.gs.clone();
        self.run_inner(content, res);
        while self.stack.len() > level {
            self.restore();
        }
        self.floor = floor;
        self.pop_clips_to(saved.clip_depth);
        self.gs = saved;
    }

    fn pop_clips_to(&mut self, depth: u32) {
        while self.gs.clip_depth > depth {
            self.dev.pop_clip();
            self.gs.clip_depth -= 1;
        }
    }

    fn save(&mut self) {
        if self.stack.len() < 1024 {
            self.stack.push(self.gs.clone());
        }
    }

    fn restore(&mut self) {
        if self.stack.len() <= self.floor {
            return;
        }
        if let Some(g) = self.stack.pop() {
            self.pop_clips_to(g.clip_depth);
            self.gs = g;
        }
    }

    fn run_inner(&mut self, content: &[u8], res: Option<&Arc<Dict>>) {
        let mut lex = Lexer::new(content);
        let mut ops: Vec<Object> = Vec::with_capacity(16);
        loop {
            let tok = lex.next_token();
            match tok {
                Token::Eof => break,
                Token::Int(i) => ops.push(Object::Int(i)),
                Token::Real(r) => ops.push(Object::Real(r)),
                Token::String(s) => ops.push(Object::String(Arc::from(s))),
                Token::Name(n) => ops.push(Object::Name(Name::new(&n))),
                Token::ArrayOpen => ops.push(parse_array(&mut lex, 0)),
                Token::DictOpen => ops.push(parse_dict_body(&mut lex, 0).map(Object::from).unwrap_or(Object::Null)),
                Token::Keyword(k) => {
                    match k {
                        b"true" => ops.push(Object::Bool(true)),
                        b"false" => ops.push(Object::Bool(false)),
                        b"null" => ops.push(Object::Null),
                        b"BI" => {
                            self.inline_image(&mut lex, res);
                            ops.clear();
                        }
                        _ => {
                            if self.depth > 0 {
                                self.steps += if self.depth > 1 { 10 } else { 1 };
                                if self.steps > MOST_STEPS {
                                    return;
                                }
                            }
                            self.op(k, &ops, res);
                            ops.clear();
                        }
                    }
                }
                _ => {}
            }
            if ops.len() > 128 {
                ops.clear();
            }
        }
    }

    // ------------------------------------------------------------------
    // Resources

    fn resource(&self, res: Option<&Arc<Dict>>, category: &[u8], name: &[u8]) -> Object {
        let Some(r) = res else { return Object::Null };
        let cat = self.doc.dict_get(r, category);
        match cat.as_dict() {
            Some(d) => match d.get(name) {
                Some(o) => o.clone(),
                None => Object::Null,
            },
            None => Object::Null,
        }
    }

    /// What stands in for a font that the file does not have.
    fn lost_font(&self, name: &[u8]) -> Option<Arc<PdfFont>> {
        self.doc.warn(format!("font {} is missing", String::from_utf8_lossy(name)));
        let none = ObjRef::new(0, u16::MAX);
        let fonts = &self.doc.inner.resources.fonts;
        if let Some(f) = fonts.lock().unwrap().get(&none) {
            return f.clone();
        }
        let mut d = Dict::new();
        for (k, v) in [(&b"Type"[..], &b"Font"[..]), (b"Subtype", b"Type1"), (b"BaseFont", b"Helvetica"), (b"Encoding", b"WinAnsiEncoding")] {
            d.set(k, Object::name(v));
        }
        let f = PdfFont::load(self.doc, &Object::from(d));
        fonts.lock().unwrap().insert(none, f.clone());
        f
    }

    fn load_font(&self, obj: &Object) -> Option<Arc<PdfFont>> {
        let caches = &self.doc.inner.resources;
        if let Some(r) = obj.as_ref() {
            if let Some(f) = caches.fonts.lock().unwrap().get(&r) {
                return f.clone();
            }
            let f = PdfFont::load(self.doc, obj);
            caches.fonts.lock().unwrap().insert(r, f.clone());
            return f;
        }
        let mut written = Vec::new();
        crate::pdf::writer::write_obj(&mut written, obj);
        if let Some(f) = caches.written_fonts.lock().unwrap().get(&written) {
            return f.clone();
        }
        let f = PdfFont::load(self.doc, obj);
        caches.written_fonts.lock().unwrap().insert(written, f.clone());
        f
    }

    // ------------------------------------------------------------------
    // Colours and paints

    fn set_color(&mut self, stroke: bool, ops: &[Object], res: Option<&Arc<Dict>>) {
        if self.forced_color {
            return;
        }
        let cs = if stroke { self.gs.stroke_cs.clone() } else { self.gs.fill_cs.clone() };
        // A pattern's name selects it without the Pattern space too.
        if cs.is_pattern() || ops.last().is_some_and(|o| o.as_name().is_some()) {
            // Last operand is the pattern name; preceding are components (uncoloured patterns).
            let pat_name = ops.last().and_then(|o| o.as_name()).map(|n| n.to_vec());
            let comps: Vec<f32> = ops.iter().filter_map(|o| o.as_f32()).collect();
            let pat = pat_name.map(|n| self.resource(res, b"Pattern", &n));
            let rgb = match &*cs {
                ColorSpace::Pattern(Some(under)) if !comps.is_empty() => Some(under.to_rgb8(&comps)),
                _ => None,
            };
            if stroke {
                self.gs.stroke_pat = pat;
                self.gs.stroke_rgb = rgb;
            } else {
                self.gs.fill_pat = pat;
                self.gs.fill_rgb = rgb;
            }
            return;
        }
        let comps: Vec<f32> = ops.iter().filter_map(|o| o.as_f32()).collect();
        let rgb = if cs.is_none_separation() { None } else { Some(cs.to_rgb8(&comps)) };
        if stroke {
            self.gs.stroke_c = comps;
            self.gs.stroke_rgb = rgb;
            self.gs.stroke_pat = None;
        } else {
            self.gs.fill = comps;
            self.gs.fill_rgb = rgb;
            self.gs.fill_pat = None;
        }
    }

    fn set_cs(&mut self, stroke: bool, cs: Arc<ColorSpace>) {
        if self.forced_color {
            return;
        }
        let init = cs.initial();
        let rgb = if cs.is_pattern() || cs.is_none_separation() { None } else { Some(cs.to_rgb8(&init)) };
        if stroke {
            self.gs.stroke_cs = cs;
            self.gs.stroke_c = init;
            self.gs.stroke_rgb = rgb;
            self.gs.stroke_pat = None;
        } else {
            self.gs.fill_cs = cs;
            self.gs.fill = init;
            self.gs.fill_rgb = rgb;
            self.gs.fill_pat = None;
        }
    }

    /// The inks of the current fill or stroke colour (overprint simulation).
    fn ink(&self, stroke: bool) -> Option<Ink> {
        if !self.sim {
            return None;
        }
        if stroke {
            ink_for(&self.gs.stroke_cs, &self.gs.stroke_c, self.gs.op_stroke, self.gs.opm)
        } else {
            ink_for(&self.gs.fill_cs, &self.gs.fill, self.gs.op_fill, self.gs.opm)
        }
    }

    fn set_device(&mut self, stroke: bool, n: usize, ops: &[Object], res: Option<&Arc<Dict>>) {
        if self.forced_color {
            return;
        }
        let cs = ColorSpace::device(self.doc, n, res.map(|r| &**r), 0);
        let comps: Vec<f32> = ops.iter().filter_map(|o| o.as_f32()).collect();
        let rgb = Some(cs.to_rgb8(&comps));
        if stroke {
            self.gs.stroke_cs = cs;
            self.gs.stroke_c = comps;
            self.gs.stroke_rgb = rgb;
            self.gs.stroke_pat = None;
        } else {
            self.gs.fill_cs = cs;
            self.gs.fill = comps;
            self.gs.fill_rgb = rgb;
            self.gs.fill_pat = None;
        }
    }

    fn solid(&self, stroke: bool) -> Option<PaintState> {
        let rgb = if stroke { self.gs.stroke_rgb } else { self.gs.fill_rgb }?;
        Some(PaintState {
            paint: Paint::Solid(rgb),
            alpha: if stroke { self.gs.stroke_alpha } else { self.gs.fill_alpha },
            blend: self.gs.blend,
            ink: self.ink(stroke),
        })
    }

    // ------------------------------------------------------------------
    // Painting

    fn paint_path(&mut self, fill: Option<bool>, stroke: bool, res: Option<&Arc<Dict>>) {
        let path = std::mem::take(&mut self.path);
        // The clip is this path's, not that of a path in a pattern cell.
        let clip = self.clip_pending.take();
        if self.hidden == 0 && !path.is_empty() {
            let ctm = self.gs.ctm;
            // With transparency both are one object: a knockout group
            // (ISO 32000-2, 11.7.4.4).
            let both = fill.is_some() && stroke && self.atomic();
            if both {
                let b = path.transformed_bounds(&ctm);
                let grow = crate::raster::stroke::reach(&path, &self.gs.stroke, &ctm);
                let area = Rect::new(b.x0 - grow, b.y0 - grow, b.x1 + grow, b.y1 + grow).intersect(&self.dev.clip_bounds());
                self.dev.begin_group(area, false, true, BlendMode::Normal, 1.0);
            }
            if let Some(eo) = fill {
                if self.gs.fill_pat.is_some() && !self.forced_color {
                    let pat = self.gs.fill_pat.clone().unwrap();
                    self.dev.clip_path(&path, eo, &ctm);
                    self.paint_pattern(&pat, false, path.transformed_bounds(&ctm), res);
                    self.dev.pop_clip();
                } else if let Some(ps) = self.solid(false) {
                    self.dev.fill_path(&path, eo, &ctm, &ps);
                }
            }
            if stroke {
                if self.gs.stroke_pat.is_some() && !self.forced_color {
                    let pat = self.gs.stroke_pat.clone().unwrap();
                    let st = self.gs.stroke.clone();
                    self.dev.clip_stroke_path(&path, &st, &ctm);
                    let b = path.transformed_bounds(&ctm);
                    let grow = st.width * ctm.max_expansion();
                    self.paint_pattern(&pat, true, Rect::new(b.x0 - grow, b.y0 - grow, b.x1 + grow, b.y1 + grow), res);
                    self.dev.pop_clip();
                } else if let Some(ps) = self.solid(true) {
                    let st = self.gs.stroke.clone();
                    self.dev.stroke_path(&path, &st, &ctm, &ps);
                }
            }
            if both {
                self.dev.end_group();
            }
        }
        if let Some(eo) = clip {
            self.dev.clip_path(&path, eo, &self.gs.ctm);
            self.gs.clip_depth += 1;
        }
    }

    /// Whether filling and stroking must be put together before they are
    /// painted: what is below would show twice.
    fn atomic(&self) -> bool {
        (self.gs.fill_alpha < 1.0 || self.gs.stroke_alpha < 1.0 || self.gs.blend != BlendMode::Normal) && self.dev.wants_graphics()
    }

    /// Paints a pattern over `area` (device space) through the current clip.
    fn paint_pattern(&mut self, pat: &Object, stroke: bool, area: Rect, _res: Option<&Arc<Dict>>) {
        let po = self.doc.resolve(pat);
        let Some(pd) = po.as_dict() else { return };
        let pm = self.doc.dict_get(pd, b"Matrix").to_f32_array::<6>().map(Matrix::from_array).unwrap_or_default();
        let pctm = pm.concat(&self.base_ctm);
        match self.doc.dict_get_int(pd, b"PatternType").unwrap_or(1) {
            2 => {
                let sh = pd.get(b"Shading").cloned().unwrap_or(Object::Null);
                if let Some(sh) = Shading::load(self.doc, &sh, None) {
                    let alpha = if stroke { self.gs.stroke_alpha } else { self.gs.fill_alpha };
                    self.dev.fill_shade(&sh, &pctm, alpha, self.gs.blend);
                }
            }
            _ => {
                let Some(s) = po.as_stream().cloned() else { return };
                self.tiling(&s, pat.as_ref(), pctm, stroke, area);
            }
        }
    }

    fn tiling(&mut self, s: &Arc<Stream>, id: Option<ObjRef>, pctm: Matrix, stroke: bool, area: Rect) {
        // What patterns are made of is no text of the page.
        if self.depth >= MAX_DEPTH || !self.dev.wants_graphics() || id.is_some_and(|r| self.forms.contains(&r)) {
            return;
        }
        let d = &s.dict;
        let Some(bbox) = d.get(b"BBox").and_then(|b| self.doc.rect(b)) else { return };
        let xs = self.doc.dict_get_f32(d, b"XStep").unwrap_or(bbox.width());
        let ys = self.doc.dict_get_f32(d, b"YStep").unwrap_or(bbox.height());
        if xs.abs() < 1e-6 || ys.abs() < 1e-6 || !xs.is_finite() || !ys.is_finite() {
            return;
        }
        let paint_type = self.doc.dict_get_int(d, b"PaintType").unwrap_or(1);
        let res = self.doc.dict_get(d, b"Resources").as_dict_arc();
        let Ok(content) = self.doc.decode_stream(s) else { return };
        let area = area.intersect(&self.dev.clip_bounds());
        if area.is_empty() || pctm.invert().is_none() {
            return;
        }
        let (xs, ys) = (xs.abs(), ys.abs());
        let color = if stroke { self.gs.stroke_rgb } else { self.gs.fill_rgb };
        let uncolored = paint_type == 2;
        self.forms.extend(id);
        self.cells(id, &bbox, (xs, ys), pctm, area, uncolored.then_some(color.unwrap_or([0, 0, 0])), stroke, &content, res.as_ref());
        if id.is_some() {
            self.forms.pop();
        }
    }

    /// Paints the cells of a pattern over `area`.
    #[allow(clippy::too_many_arguments)]
    fn cells(&mut self, id: Option<ObjRef>, bbox: &Rect, (xs, ys): (f32, f32), pctm: Matrix, area: Rect, color: Option<[u8; 3]>, stroke: bool, content: &[u8], res: Option<&Arc<Dict>>) {
        let Some(inv) = pctm.invert() else { return };
        // Pictures of cells have no inks of their own.
        let pictures = self.dev.paints_cells() && !(self.sim && (self.gs.op_fill || self.gs.op_stroke || res.is_some_and(|r| resources_overprint(self.doc, r, &mut HashSet::new(), 0))));
        if pictures && self.small_cells(bbox, xs, ys, &pctm, area, color, stroke, content, res) {
            return;
        }
        let r = inv.transform_rect(&area);
        let i0 = ((r.x0 - bbox.x1) / xs).floor() as i64;
        let i1 = ((r.x1 - bbox.x0) / xs).ceil() as i64;
        let j0 = ((r.y0 - bbox.y1) / ys).floor() as i64;
        let j1 = ((r.y1 - bbox.y0) / ys).ceil() as i64;
        let count = (i1 - i0 + 1).max(0) * (j1 - j0 + 1).max(0);
        if count <= 0 || count > 40_000 {
            return;
        }
        // The cells are one group, painted with the opacity and the blend mode
        // of the object the pattern paints.
        let alpha = if stroke { self.gs.stroke_alpha } else { self.gs.fill_alpha };
        let group = (alpha < 1.0 || self.gs.blend != BlendMode::Normal || self.gs.knockout) && self.dev.wants_graphics();
        self.save();
        if group {
            self.dev.begin_group(area, true, false, self.gs.blend, alpha);
            self.gs.knockout = false;
            self.gs.fill_alpha = 1.0;
            self.gs.stroke_alpha = 1.0;
            self.gs.blend = BlendMode::Normal;
        }
        self.depth += 1;
        let saved_base = self.base_ctm;
        let mut places: Vec<Matrix> = (j0..=j1).flat_map(|j| (i0..=i1).map(move |i| Matrix::translate(i as f32 * xs, j as f32 * ys).concat(&pctm))).collect();
        if pictures && self.same_cells(id, bbox, &places, area, color, content, res) {
            places.clear();
        }
        for m in places {
            self.save();
            self.gs.ctm = m;
            self.base_ctm = m;
            self.gs.fill_alpha = if stroke { self.gs.stroke_alpha } else { self.gs.fill_alpha };
            self.gs.fill_pat = None;
            self.gs.stroke_pat = None;
            let prev_forced = self.forced_color;
            self.cell_color(color);
            let mut clip = Path::new();
            clip.rect(bbox.x0, bbox.y0, bbox.width(), bbox.height());
            self.dev.clip_path(&clip, false, &m);
            self.gs.clip_depth += 1;
            self.run(content, res);
            self.forced_color = prev_forced;
            self.restore();
        }
        self.base_ctm = saved_base;
        self.depth -= 1;
        if group {
            self.dev.end_group();
        }
        self.restore();
    }

    /// The colour a pattern cell starts with: the one it is painted in, or
    /// black when it has colours of its own.
    fn cell_color(&mut self, color: Option<[u8; 3]>) {
        if color.is_some() {
            self.gs.fill_rgb = color;
            self.gs.stroke_rgb = color;
            self.forced_color = true;
        } else {
            self.set_cs(false, Arc::new(ColorSpace::Gray));
            self.set_cs(true, Arc::new(ColorSpace::Gray));
        }
    }

    /// Paints a pattern of cells of a few pixels, each touching the next, from
    /// one picture of a cell: drawn one by one, their edges, that cover parts
    /// of pixels, would let what is below show through. Returns whether it is
    /// such a pattern.
    #[allow(clippy::too_many_arguments)]
    fn small_cells(&mut self, bbox: &Rect, xs: f32, ys: f32, pctm: &Matrix, area: Rect, color: Option<[u8; 3]>, stroke: bool, content: &[u8], res: Option<&Arc<Dict>>) -> bool {
        const SMALL: f32 = 8.0;
        let touch = |size: f32, step: f32| (size - step).abs() <= step * 1e-3;
        let (w, h) = (xs * pctm.a.hypot(pctm.b), ys * pctm.c.hypot(pctm.d));
        let level = pctm.b.abs().max(pctm.c.abs()) < 1e-6 || pctm.a.abs().max(pctm.d.abs()) < 1e-6;
        if !level || !touch(bbox.width(), xs) || !touch(bbox.height(), ys) || !(w <= SMALL && h <= SMALL) {
            return false;
        }
        let (pw, ph) = ((w * CELL_SAMPLES).ceil().max(8.0), (h * CELL_SAMPLES).ceil().max(8.0));
        let to_cell = Matrix::translate(-bbox.x0, -bbox.y0).concat(&Matrix::scale(pw / xs, ph / ys));
        let Some(from_cell) = to_cell.invert() else { return false };
        let mut dev = DrawDevice::new(Pixmap::new(IRect::new(0, 0, pw as i32, ph as i32), 4, true), Some(&self.doc.inner.resources));
        let mut cell = Interp::new(self.doc, &mut dev, to_cell, self.oc.clone());
        cell.depth = self.depth + 1;
        cell.forms.clone_from(&self.forms);
        cell.steps = self.steps;
        cell.cell_color(color);
        cell.run(content, res);
        self.steps = cell.steps;
        let pix = dev.finish();
        let alpha = if stroke { self.gs.stroke_alpha } else { self.gs.fill_alpha };
        self.dev.fill_cells(&pix, &from_cell.concat(pctm), area, alpha, self.gs.blend);
        true
    }

    // ------------------------------------------------------------------
    // Operators

    fn op(&mut self, k: &[u8], ops: &[Object], res: Option<&Arc<Dict>>) {
        match k {
            // Graphics state
            b"q" => self.save(),
            b"Q" => self.restore(),
            b"cm" => {
                if ops.len() >= 6 {
                    let m = Matrix::new(num(ops, 0), num(ops, 1), num(ops, 2), num(ops, 3), num(ops, 4), num(ops, 5));
                    if m.is_finite() {
                        self.gs.ctm = m.concat(&self.gs.ctm);
                    }
                }
            }
            b"w" => self.gs.stroke.width = num(ops, 0),
            b"J" => {
                self.gs.stroke.cap = match num(ops, 0) as i32 {
                    1 => LineCap::Round,
                    2 => LineCap::Square,
                    _ => LineCap::Butt,
                }
            }
            b"j" => {
                self.gs.stroke.join = match num(ops, 0) as i32 {
                    1 => LineJoin::Round,
                    2 => LineJoin::Bevel,
                    _ => LineJoin::Miter,
                }
            }
            b"M" => self.gs.stroke.miter_limit = num(ops, 0),
            b"d" => {
                if let Some(a) = ops.first().and_then(|o| o.as_array()) {
                    self.gs.stroke.dash = a.iter().filter_map(|x| x.as_f32()).collect();
                    self.gs.stroke.dash_phase = num(ops, 1);
                }
            }
            b"ri" | b"i" => {}
            b"gs" => {
                if let Some(n) = ops.first().and_then(|o| o.as_name()) {
                    let n = n.to_vec();
                    let o = self.resource(res, b"ExtGState", &n);
                    self.ext_gstate(&o, res);
                }
            }
            // Path construction
            b"m" => self.path.move_to(num(ops, 0), num(ops, 1)),
            b"l" => self.path.line_to(num(ops, 0), num(ops, 1)),
            b"c" => self.path.curve_to(num(ops, 0), num(ops, 1), num(ops, 2), num(ops, 3), num(ops, 4), num(ops, 5)),
            b"v" => {
                let p = self.path.current_point().unwrap_or_default();
                self.path.curve_to(p.x, p.y, num(ops, 0), num(ops, 1), num(ops, 2), num(ops, 3));
            }
            b"y" => self.path.curve_to(num(ops, 0), num(ops, 1), num(ops, 2), num(ops, 3), num(ops, 2), num(ops, 3)),
            b"h" => self.path.close(),
            b"re" => self.path.rect(num(ops, 0), num(ops, 1), num(ops, 2), num(ops, 3)),
            // Painting
            b"S" => self.paint_path(None, true, res),
            b"s" => {
                self.path.close();
                self.paint_path(None, true, res)
            }
            b"f" | b"F" => self.paint_path(Some(false), false, res),
            b"f*" => self.paint_path(Some(true), false, res),
            b"B" => self.paint_path(Some(false), true, res),
            b"B*" => self.paint_path(Some(true), true, res),
            b"b" => {
                self.path.close();
                self.paint_path(Some(false), true, res)
            }
            b"b*" => {
                self.path.close();
                self.paint_path(Some(true), true, res)
            }
            b"n" => self.paint_path(None, false, res),
            b"W" => self.clip_pending = Some(false),
            b"W*" => self.clip_pending = Some(true),
            // Colour
            b"CS" | b"cs" => {
                let stroke = k == b"CS";
                if let Some(o) = ops.first() {
                    if let Some(cs) = ColorSpace::load(self.doc, o, res.map(|r| &**r)) {
                        self.set_cs(stroke, cs);
                    }
                }
            }
            b"SC" | b"SCN" => self.set_color(true, ops, res),
            b"sc" | b"scn" => self.set_color(false, ops, res),
            b"G" => self.set_device(true, 1, ops, res),
            b"g" => self.set_device(false, 1, ops, res),
            b"RG" => self.set_device(true, 3, ops, res),
            b"rg" => self.set_device(false, 3, ops, res),
            b"K" => self.set_device(true, 4, ops, res),
            b"k" => self.set_device(false, 4, ops, res),
            // Text
            b"BT" => {
                self.tm = Matrix::IDENTITY;
                self.tlm = Matrix::IDENTITY;
                self.in_text = true;
            }
            b"ET" => {
                self.in_text = false;
                if !self.clip_runs.is_empty() {
                    let runs = std::mem::take(&mut self.clip_runs);
                    self.dev.clip_text(&runs);
                    self.gs.clip_depth += 1;
                }
            }
            b"Tc" => self.gs.tc = num(ops, 0),
            b"Tw" => self.gs.tw = num(ops, 0),
            b"Tz" => self.gs.th = num(ops, 0) / 100.0,
            b"TL" => self.gs.tl = num(ops, 0),
            b"Ts" => self.gs.rise = num(ops, 0),
            b"Tr" => self.gs.mode = num(ops, 0).clamp(0.0, 7.0) as u8,
            b"Tf" => {
                if let Some(n) = ops.first().and_then(|o| o.as_name()) {
                    let n = n.to_vec();
                    let fo = self.resource(res, b"Font", &n);
                    self.gs.font = self.load_font(&fo).or_else(|| self.lost_font(&n));
                }
                self.gs.size = num(ops, 1);
            }
            b"Td" => {
                self.tlm = Matrix::translate(num(ops, 0), num(ops, 1)).concat(&self.tlm);
                self.tm = self.tlm;
            }
            b"TD" => {
                self.gs.tl = -num(ops, 1);
                self.tlm = Matrix::translate(num(ops, 0), num(ops, 1)).concat(&self.tlm);
                self.tm = self.tlm;
            }
            b"Tm" => {
                if ops.len() >= 6 {
                    self.tlm = Matrix::new(num(ops, 0), num(ops, 1), num(ops, 2), num(ops, 3), num(ops, 4), num(ops, 5));
                    self.tm = self.tlm;
                }
            }
            b"T*" => {
                self.tlm = Matrix::translate(0.0, -self.gs.tl).concat(&self.tlm);
                self.tm = self.tlm;
            }
            b"Tj" => {
                if let Some(s) = ops.first().and_then(|o| o.as_string()) {
                    let s = s.to_vec();
                    self.show(&s, res);
                }
            }
            b"'" => {
                self.tlm = Matrix::translate(0.0, -self.gs.tl).concat(&self.tlm);
                self.tm = self.tlm;
                if let Some(s) = ops.first().and_then(|o| o.as_string()) {
                    let s = s.to_vec();
                    self.show(&s, res);
                }
            }
            b"\"" => {
                self.gs.tw = num(ops, 0);
                self.gs.tc = num(ops, 1);
                self.tlm = Matrix::translate(0.0, -self.gs.tl).concat(&self.tlm);
                self.tm = self.tlm;
                if let Some(s) = ops.get(2).and_then(|o| o.as_string()) {
                    let s = s.to_vec();
                    self.show(&s, res);
                }
            }
            b"TJ" => {
                if let Some(a) = ops.first().and_then(|o| o.as_array()) {
                    for item in a.iter() {
                        match item {
                            Object::String(s) => {
                                let s = s.to_vec();
                                self.show(&s, res);
                            }
                            o => {
                                if let Some(v) = o.as_f32() {
                                    let wmode = self.gs.font.as_ref().map(|f| f.wmode).unwrap_or(0);
                                    let adj = -v / 1000.0 * self.gs.size;
                                    self.tm = if wmode == 1 {
                                        Matrix::translate(0.0, adj).concat(&self.tm)
                                    } else {
                                        Matrix::translate(adj * self.gs.th, 0.0).concat(&self.tm)
                                    };
                                }
                            }
                        }
                    }
                }
            }
            b"d0" => {}
            b"d1" => self.forced_color = true,
            // XObjects, shadings
            b"Do" => {
                if let Some(n) = ops.first().and_then(|o| o.as_name()) {
                    let n = n.to_vec();
                    let o = self.resource(res, b"XObject", &n);
                    self.do_xobject(&o, res);
                }
            }
            b"sh" => {
                if self.hidden > 0 || !self.dev.wants_graphics() {
                    return;
                }
                if let Some(n) = ops.first().and_then(|o| o.as_name()) {
                    let n = n.to_vec();
                    let o = self.resource(res, b"Shading", &n);
                    if let Some(mut sh) = Shading::load(self.doc, &o, res.map(|r| &**r)) {
                        // Only a pattern has a background (ISO 32000-1, 8.7.4.3).
                        Arc::make_mut(&mut sh).background = None;
                        let ctm = self.gs.ctm;
                        if let Some(bb) = sh.bbox {
                            let mut p = Path::new();
                            p.rect(bb.x0, bb.y0, bb.width(), bb.height());
                            self.dev.clip_path(&p, false, &ctm);
                            self.dev.fill_shade(&sh, &ctm, self.gs.fill_alpha, self.gs.blend);
                            self.dev.pop_clip();
                        } else {
                            self.dev.fill_shade(&sh, &ctm, self.gs.fill_alpha, self.gs.blend);
                        }
                    }
                }
            }
            // Marked content
            b"BMC" => {
                self.mark(ops);
                self.mc.push(false)
            }
            b"BDC" => {
                self.mark(ops);
                let mut hide = false;
                if ops.first().map(|o| o.is_name(b"OC")).unwrap_or(false) {
                    let props = match ops.get(1) {
                        Some(Object::Name(n)) => self.resource(res, b"Properties", n.as_bytes()),
                        Some(o) => o.clone(),
                        None => Object::Null,
                    };
                    if !props.is_null() && !self.oc.visible(self.doc, &props) {
                        hide = true;
                    }
                }
                if hide {
                    self.hidden += 1;
                }
                self.mc.push(hide);
            }
            b"EMC" => {
                if self.artifacts.last() == Some(&(self.mc.len() as u32)) {
                    self.artifacts.pop();
                    self.dev.marked(false);
                }
                if let Some(true) = self.mc.pop() {
                    self.hidden = self.hidden.saturating_sub(1);
                }
            }
            b"MP" | b"DP" | b"BX" | b"EX" => {}
            _ => {}
        }
    }

    /// Notes marked content that is an artifact.
    fn mark(&mut self, ops: &[Object]) {
        if ops.first().is_some_and(|o| o.is_name(b"Artifact")) {
            self.artifacts.push(self.mc.len() as u32 + 1);
            self.dev.marked(true);
        }
    }

    fn ext_gstate(&mut self, o: &Object, res: Option<&Arc<Dict>>) {
        let o = self.doc.resolve(o);
        let Some(d) = o.as_dict() else { return };
        for (k, v) in d.iter() {
            let v = self.doc.resolve(v);
            match k.as_bytes() {
                b"LW" => self.gs.stroke.width = v.as_f32().unwrap_or(self.gs.stroke.width),
                b"LC" => self.op(b"J", &[v], res),
                b"LJ" => self.op(b"j", &[v], res),
                b"ML" => self.gs.stroke.miter_limit = v.as_f32().unwrap_or(10.0),
                b"D" => {
                    if let Some(a) = v.as_array() {
                        let dash = a.first().map(|x| self.doc.resolve(x)).unwrap_or(Object::Null);
                        let phase = a.get(1).map(|x| self.doc.resolve(x)).unwrap_or(Object::Int(0));
                        self.op(b"d", &[dash, phase], res);
                    }
                }
                b"CA" => self.gs.stroke_alpha = v.as_f32().unwrap_or(1.0).clamp(0.0, 1.0),
                b"ca" => self.gs.fill_alpha = v.as_f32().unwrap_or(1.0).clamp(0.0, 1.0),
                b"OP" => {
                    let on = v.as_bool().unwrap_or(false);
                    self.gs.op_stroke = on;
                    // /op defaults to /OP.
                    if !d.contains(b"op") {
                        self.gs.op_fill = on;
                    }
                }
                b"op" => self.gs.op_fill = v.as_bool().unwrap_or(false),
                b"OPM" => self.gs.opm = v.as_int().unwrap_or(0).clamp(0, 1) as u8,
                b"BM" => {
                    let n = match &v {
                        Object::Array(a) => a.first().and_then(|x| x.as_name()).map(|n| n.to_vec()),
                        o => o.as_name().map(|n| n.to_vec()),
                    };
                    self.gs.blend = n.map(|n| BlendMode::from_name(&n)).unwrap_or_default();
                }
                b"Font" => {
                    if let Some(a) = v.as_array() {
                        if let Some(f) = a.first() {
                            self.gs.font = self.load_font(f);
                        }
                        self.gs.size = a.get(1).and_then(|x| x.as_f32()).unwrap_or(self.gs.size);
                    }
                }
                b"SMask" => {
                    self.drop_soft_mask();
                    if let Some(sd) = v.as_dict() {
                        let sd = sd.clone();
                        self.soft_mask(&sd);
                    }
                }
                _ => {}
            }
        }
    }

    /// Takes the current soft mask away, for another one or none. One set
    /// outside the innermost `q`, or clipped since, stays.
    fn drop_soft_mask(&mut self) {
        let m = self.gs.smask_depth;
        let outer = self.stack.last().map_or(0, |g| g.clip_depth);
        if m > outer && m == self.gs.clip_depth {
            self.pop_clips_to(m - 1);
            self.gs.smask_depth = 0;
        }
    }

    fn soft_mask(&mut self, sd: &Dict) {
        if self.depth >= MAX_DEPTH || !self.dev.wants_graphics() {
            return;
        }
        let id = sd.get(b"G").and_then(|g| g.as_ref());
        if id.is_some_and(|r| self.forms.contains(&r)) {
            // A mask made of what it is used in lets nothing through.
            self.dev.begin_softmask(Rect::EMPTY, true, [0.0; 3]);
            self.dev.end_softmask(None);
            self.gs.clip_depth += 1;
            self.gs.smask_depth = self.gs.clip_depth;
            return;
        }
        let g = self.doc.dict_get(sd, b"G");
        let Some(gs_stream) = g.as_stream().cloned() else { return };
        let luminosity = !self.doc.dict_get(sd, b"S").is_name(b"Alpha");
        let gd = &gs_stream.dict;
        let fm = self.doc.dict_get(gd, b"Matrix").to_f32_array::<6>().map(Matrix::from_array).unwrap_or_default();
        let ctm = fm.concat(&self.gs.ctm);
        let bbox = gd.get(b"BBox").and_then(|b| self.doc.rect(b)).unwrap_or(Rect::INFINITE);
        let area = ctm.transform_rect(&bbox).intersect(&self.dev.clip_bounds());
        // Backdrop colour in the group's colour space.
        let mut backdrop = [0f32; 3];
        if luminosity {
            if let Some(bc) = self.doc.dict_get(sd, b"BC").as_array() {
                let comps: Vec<f32> = bc.iter().filter_map(|x| self.doc.resolve(x).as_f32()).collect();
                let cs = self
                    .doc
                    .dict_get(gd, b"Group")
                    .as_dict()
                    .and_then(|grp| ColorSpace::load(self.doc, &self.doc.dict_get(grp, b"CS"), None))
                    .unwrap_or_else(|| Arc::new(match comps.len() {
                        1 => ColorSpace::Gray,
                        4 => ColorSpace::Cmyk,
                        _ => ColorSpace::Rgb,
                    }));
                backdrop = cs.to_rgb(&comps);
            }
        }
        let tr = sd.get(b"TR").and_then(|t| {
            if self.doc.resolve(t).is_name(b"Identity") {
                None
            } else {
                Function::load(self.doc, t)
            }
        });
        self.dev.begin_softmask(area, luminosity, backdrop);
        let content = self.doc.decode_stream(&gs_stream).unwrap_or_default();
        let res = self.doc.dict_get(gd, b"Resources").as_dict_arc();
        self.save();
        let mut fresh = GState::new(ctm);
        fresh.clip_depth = self.gs.clip_depth;
        self.gs = fresh;
        let mut clip = Path::new();
        if !bbox.is_infinite() {
            clip.rect(bbox.x0, bbox.y0, bbox.width(), bbox.height());
            self.dev.clip_path(&clip, false, &ctm);
            self.gs.clip_depth += 1;
        }
        let saved_base = self.base_ctm;
        self.base_ctm = ctm;
        self.depth += 1;
        self.forms.extend(id);
        self.run(&content, res.as_ref());
        if id.is_some() {
            self.forms.pop();
        }
        self.depth -= 1;
        self.base_ctm = saved_base;
        self.restore();
        match tr {
            Some(f) => {
                let func = move |x: f32| {
                    let mut o = [0f32; 1];
                    f.eval(&[x], &mut o);
                    o[0]
                };
                self.dev.end_softmask(Some(&func));
            }
            None => self.dev.end_softmask(None),
        }
        self.gs.clip_depth += 1;
        self.gs.smask_depth = self.gs.clip_depth;
    }

    // ------------------------------------------------------------------
    // XObjects

    fn do_xobject(&mut self, o: &Object, res: Option<&Arc<Dict>>) {
        let id = o.as_ref();
        let obj = self.doc.resolve(o);
        let Some(s) = obj.as_stream().cloned() else { return };
        let d = &s.dict;
        if let Some(oc) = d.get(b"OC") {
            if !self.oc.visible(self.doc, oc) {
                return;
            }
        }
        match self.doc.dict_get(d, b"Subtype").as_name() {
            Some(b"Image") => {
                if self.hidden > 0 || !self.dev.wants_graphics() {
                    return;
                }
                self.do_image(&s, id, res);
            }
            Some(b"Form") | None => self.do_form(&s, id, res),
            _ => {}
        }
    }

    fn do_image(&mut self, s: &Arc<Stream>, id: Option<ObjRef>, res: Option<&Arc<Dict>>) {
        let ctm = self.gs.ctm;
        if id.is_some_and(|r| !self.dev.image_object(r, &ctm)) {
            return;
        }
        let want = ((ctm.a * ctm.a + ctm.b * ctm.b).sqrt(), (ctm.c * ctm.c + ctm.d * ctm.d).sqrt());
        let samples = self.dev.takes_samples();
        // `scale` is what the decoded image depends on besides the object.
        let (want_arg, scale) = if samples {
            // How often its pixels go into those of the device, and the
            // size it has when that is all that is known. Where they go
            // into them without a rest, that many are one.
            let (w, h) = Image::full_size(self.doc, &s.dict);
            let room = fitted(&ctm).unwrap_or(want);
            let f = |n: f32, want: f32| (n / want.max(1e-3) * 1.01).floor().clamp(1.0, 255.0);
            let (fx, fy) = (f(w, room.0), f(h, room.1));
            let exact = fitted(&ctm).is_some() && (w / fx - room.0).abs() < 0.1 && (h / fy - room.1).abs() < 0.1;
            ((w / fx * 0.999, h / fy * 0.999), 1 << 31 | (exact as u32) << 16 | (fx as u32) << 8 | fy as u32)
        } else {
            let iw = self.doc.dict_get_int(&s.dict, b"Width").unwrap_or(0) as f32;
            let ih = self.doc.dict_get_int(&s.dict, b"Height").unwrap_or(0) as f32;
            let reduced = want.0 * 10.0 <= iw && want.1 * 10.0 <= ih;
            let bilevel = self.doc.dict_get(&s.dict, b"ImageMask").as_bool() == Some(true) || self.doc.dict_get_int(&s.dict, b"BitsPerComponent") == Some(1);
            let large = super::image::large_shrink(iw as usize, ih as usize, want);
            let scale = if bilevel {
                let (fx, fy) = super::image::bilevel_shrink(iw as usize, ih as usize, want);
                (fx << 16 | fy << 1) as u32
            } else {
                (large.0 << 16 | large.1 << 1) as u32 | reduced as u32
            };
            (if reduced || bilevel || large != (1, 1) { want } else { (0.0, 0.0) }, scale)
        };
        let load = || {
            let res = res.map(|r| &**r);
            if samples { Image::load_samples(self.doc, s, res, want_arg, scale >> 16 & 1 == 1) } else { Image::load(self.doc, s, res, want_arg) }.map(Arc::new)
        };
        let caches = &self.doc.inner.resources;
        let img = match id {
            Some(r) => {
                let key = (r, scale);
                let hit = caches.images.lock().unwrap().get(&key).cloned();
                match hit {
                    Some(i) => i,
                    None if caches.images_seen.lock().unwrap().insert(key) => load(),
                    None => {
                        let i = load();
                        let sz = i.as_ref().map_or(0, |i| i.bytes());
                        let mut total = caches.image_bytes.lock().unwrap();
                        let mut map = caches.images.lock().unwrap();
                        if *total + sz > super::cache::IMAGE_CACHE_LIMIT {
                            map.clear();
                            *total = 0;
                        }
                        *total += sz;
                        map.insert(key, i.clone());
                        i
                    }
                }
            }
            None => load(),
        };
        let Some(img) = img else { return };
        self.paint_image(&img);
    }

    fn paint_image(&mut self, img: &Image) {
        let ctm = self.gs.ctm;
        if img.is_stencil() {
            if self.gs.fill_pat.is_some() && !self.forced_color {
                let pat = self.gs.fill_pat.clone().unwrap();
                self.dev.clip_image_mask(img, &ctm);
                let b = ctm.transform_rect(&Rect::new(0.0, 0.0, 1.0, 1.0));
                self.paint_pattern(&pat, false, b, None);
                self.dev.pop_clip();
            } else if let Some(ps) = self.solid(false) {
                self.dev.fill_image_mask(img, &ctm, &ps);
            }
        } else {
            self.dev.fill_image(img, &ctm, self.gs.fill_alpha, self.gs.blend);
        }
    }

    fn do_form(&mut self, s: &Arc<Stream>, id: Option<ObjRef>, res: Option<&Arc<Dict>>) {
        if self.depth >= MAX_DEPTH {
            return;
        }
        if let Some(r) = id {
            if self.forms.contains(&r) {
                return;
            }
        }
        let d = &s.dict;
        let fm = self.doc.dict_get(d, b"Matrix").to_f32_array::<6>().map(Matrix::from_array).unwrap_or_default();
        let bbox = d.get(b"BBox").and_then(|b| self.doc.rect(b));
        let form_res = self.doc.dict_get(d, b"Resources").as_dict_arc();
        let res = form_res.as_ref().or(res).cloned();
        let Ok(content) = self.doc.decode_stream(s) else { return };
        if let Some(r) = id {
            self.forms.push(r);
        }
        self.save();
        self.gs.ctm = fm.concat(&self.gs.ctm);
        let ctm = self.gs.ctm;
        if let Some(bb) = bbox {
            let mut p = Path::new();
            p.rect(bb.x0, bb.y0, bb.width(), bb.height());
            self.dev.clip_path(&p, false, &ctm);
            self.gs.clip_depth += 1;
        }
        // Transparency group?
        let group = self.doc.dict_get(d, b"Group");
        let is_group = group.as_dict().map(|g| self.doc.dict_get(g, b"S").is_name(b"Transparency")).unwrap_or(false);
        // A group changes the result when it has opacity or a blend mode, is
        // a knockout group or one element of such a group, or isolates blend
        // modes used inside it.
        let (g_isolated, g_knockout) = group.as_dict().map(|g| (self.doc.dict_get(g, b"I").as_bool().unwrap_or(false), self.doc.dict_get(g, b"K").as_bool().unwrap_or(false))).unwrap_or((false, false));
        let need_group = is_group
            && (self.gs.fill_alpha < 1.0 || self.gs.blend != BlendMode::Normal || g_knockout || self.gs.knockout || (g_isolated && res.as_ref().is_some_and(|r| uses_blend_modes(self.doc, r))))
            && self.dev.wants_graphics();
        if need_group {
            let g = group.as_dict().unwrap();
            let isolated = self.doc.dict_get(g, b"I").as_bool().unwrap_or(false);
            let knockout = self.doc.dict_get(g, b"K").as_bool().unwrap_or(false);
            let area = bbox.map(|b| ctm.transform_rect(&b)).unwrap_or(Rect::INFINITE).intersect(&self.dev.clip_bounds());
            self.dev.begin_group(area, isolated, knockout, self.gs.blend, self.gs.fill_alpha);
            self.gs.knockout = knockout;
            self.gs.fill_alpha = 1.0;
            self.gs.stroke_alpha = 1.0;
            self.gs.blend = BlendMode::Normal;
        }
        let saved_base = self.base_ctm;
        self.base_ctm = ctm;
        self.depth += 1;
        let saved_mc = std::mem::take(&mut self.mc);
        let outer = std::mem::take(&mut self.artifacts);
        let saved_text = (self.tm, self.tlm);
        self.run(&content, res.as_ref());
        self.tm = saved_text.0;
        self.tlm = saved_text.1;
        let inner_mc = std::mem::replace(&mut self.mc, saved_mc);
        for _ in std::mem::replace(&mut self.artifacts, outer) {
            self.dev.marked(false);
        }
        // Unbalanced BDC inside the form: undo its hiding.
        for h in inner_mc {
            if h {
                self.hidden = self.hidden.saturating_sub(1);
            }
        }
        self.depth -= 1;
        self.base_ctm = saved_base;
        if need_group {
            self.dev.end_group();
        }
        self.restore();
        if id.is_some() {
            self.forms.pop();
        }
    }

    /// Renders a form XObject given directly (annotations).
    pub fn run_form(&mut self, s: &Arc<Stream>, id: Option<ObjRef>, res: Option<&Arc<Dict>>) {
        self.do_form(s, id, res);
    }

    // ------------------------------------------------------------------
    // Inline images

    fn inline_image(&mut self, lex: &mut Lexer<'_>, res: Option<&Arc<Dict>>) {
        let Some((d, raw)) = read_inline(self.doc, lex, res.map(|r| &**r)) else { return };
        if self.hidden > 0 || !self.dev.wants_graphics() {
            return;
        }
        if let Some(img) = Image::load_inline(self.doc, &d, raw, res.map(|r| &**r)) {
            self.paint_image(&img);
        }
    }

    // ------------------------------------------------------------------
    // Text

    fn show(&mut self, s: &[u8], res: Option<&Arc<Dict>>) {
        let Some(font) = self.gs.font.clone() else { return };
        if s.is_empty() {
            return;
        }
        if font.is_type3() {
            self.show_type3(&font, s, res);
            return;
        }
        let size = self.gs.size;
        let th = self.gs.th;
        let wmode = font.wmode;
        let mut glyphs = Vec::with_capacity(s.len());
        let mut i = 0;
        while i < s.len() {
            let (code, n) = font.next_code(&s[i..]);
            i += n;
            let gid = font.gid(code, n);
            let w = font.advance(code, n);
            let trm = Matrix::new(size * th, 0.0, 0.0, size, 0.0, self.gs.rise).concat(&self.tm).concat(&self.gs.ctm);
            let (mut gm, mut wide) = (trm, 1.0);
            if wmode == 1 {
                let (vx, vy) = font.vertical_origin(code, n);
                gm = Matrix::translate(-vx, -vy).concat(&trm);
            } else {
                let hs = font.hscale(code, gid, w);
                if hs != 1.0 {
                    gm = Matrix::scale(hs, 1.0).concat(&trm);
                    wide = hs;
                }
            }
            // In the glyph's own space, which may be stretched.
            glyphs.push(GlyphPos { code, gid, len: n as u8, trm: gm, adv: if wide > 0.0 { w / wide } else { w } });
            let ws = if font.is_word_space(code, n) { self.gs.tw } else { 0.0 };
            if wmode == 1 {
                let ty = w * size + self.gs.tc + ws;
                self.tm = Matrix::translate(0.0, ty).concat(&self.tm);
            } else {
                let tx = (w * size + self.gs.tc + ws) * th;
                self.tm = Matrix::translate(tx, 0.0).concat(&self.tm);
            }
        }
        let run = TextRun { font, glyphs, wmode };
        self.emit_text(run, res);
    }

    fn emit_text(&mut self, run: TextRun, res: Option<&Arc<Dict>>) {
        if self.hidden > 0 {
            return;
        }
        let mode = self.gs.mode;
        let fill = matches!(mode, 0 | 2 | 4 | 6);
        let stroke = matches!(mode, 1 | 2 | 5 | 6);
        let clip = mode >= 4;
        if mode == 3 {
            self.dev.ignore_text(&run);
        }
        let both = fill && stroke && self.atomic();
        if both {
            let b = text_bounds(&run);
            let grow = (self.gs.stroke.width * self.gs.ctm.max_expansion()).max(1.0) * 2.0 + b.height().abs().max(b.width().abs().min(40.0));
            let area = Rect::new(b.x0 - grow, b.y0 - grow, b.x1 + grow, b.y1 + grow).intersect(&self.dev.clip_bounds());
            self.dev.begin_group(area, false, true, BlendMode::Normal, 1.0);
        }
        if fill {
            if self.gs.fill_pat.is_some() && !self.forced_color {
                let pat = self.gs.fill_pat.clone().unwrap();
                self.dev.clip_text(std::slice::from_ref(&run));
                let b = text_bounds(&run);
                self.paint_pattern(&pat, false, b, res);
                self.dev.pop_clip();
            } else if let Some(ps) = self.solid(false) {
                self.dev.fill_text(&run, &ps);
            }
        }
        if stroke {
            if self.gs.stroke_pat.is_some() && !self.forced_color {
                self.stroke_text_pattern(&run, res);
            } else if let Some(ps) = self.solid(true) {
                let st = self.gs.stroke.clone();
                let ctm = self.gs.ctm;
                self.dev.stroke_text(&run, &st, &ctm, &ps);
            }
        }
        if both {
            self.dev.end_group();
        }
        if clip {
            self.clip_runs.push(run);
        }
    }

    /// Strokes the outlines of text with the stroking pattern.
    fn stroke_text_pattern(&mut self, run: &TextRun, res: Option<&Arc<Dict>>) {
        let ctm = self.gs.ctm;
        let (Some(pat), Some(inv)) = (self.gs.stroke_pat.clone(), ctm.invert()) else { return };
        let mut path = Path::new();
        for g in &run.glyphs {
            if let Some(p) = run.font.outline(g.gid) {
                let p = p.transformed(&g.trm.concat(&inv));
                path.verbs.extend_from_slice(&p.verbs);
                path.pts.extend_from_slice(&p.pts);
            }
        }
        if path.is_empty() || !self.dev.wants_graphics() {
            return;
        }
        let st = self.gs.stroke.clone();
        self.dev.clip_stroke_path(&path, &st, &ctm);
        let b = path.transformed_bounds(&ctm);
        let grow = crate::raster::stroke::reach(&path, &st, &ctm);
        self.paint_pattern(&pat, true, Rect::new(b.x0 - grow, b.y0 - grow, b.x1 + grow, b.y1 + grow), res);
        self.dev.pop_clip();
    }

    fn show_type3(&mut self, font: &Arc<PdfFont>, s: &[u8], res: Option<&Arc<Dict>>) {
        let Some(t3) = &font.type3 else { return };
        let size = self.gs.size;
        let th = self.gs.th;
        let mut glyphs = Vec::new();
        for &b in s {
            let code = b as u32;
            let w = font.advance(code, 1);
            let trm = Matrix::new(size * th, 0.0, 0.0, size, 0.0, self.gs.rise).concat(&self.tm).concat(&self.gs.ctm);
            glyphs.push(GlyphPos { code, gid: code, len: 1, trm, adv: w });
            let drawn = self.hidden == 0 && self.gs.mode != 3 && self.gs.mode != 7 && self.depth < MAX_DEPTH;
            let proc = if drawn { t3.glyph(self.doc, code) } else { None };
            if let Some(p) = proc.filter(|p| (p.shows_text || self.dev.wants_graphics()) && p.id.is_none_or(|r| !self.forms.contains(&r))) {
                let gres = t3.resources.clone().or_else(|| res.cloned());
                let m = t3.matrix.concat(&trm);
                if !self.type3_shape(font.id, code, &p, &m, gres.as_ref()) {
                    self.save();
                    self.gs.ctm = m;
                    let saved_base = self.base_ctm;
                    self.base_ctm = self.gs.ctm;
                    let prev_forced = self.forced_color;
                    let saved_text = (self.tm, self.tlm);
                    self.depth += 1;
                    self.forms.extend(p.id);
                    self.run(&p.content, gres.as_ref());
                    if p.id.is_some() {
                        self.forms.pop();
                    }
                    self.depth -= 1;
                    self.tm = saved_text.0;
                    self.tlm = saved_text.1;
                    self.forced_color = prev_forced;
                    self.base_ctm = saved_base;
                    self.restore();
                }
            }
            let ws = if code == 32 { self.gs.tw } else { 0.0 };
            let tx = (w * size + self.gs.tc + ws) * th;
            self.tm = Matrix::translate(tx, 0.0).concat(&self.tm);
        }
        let run = TextRun { font: font.clone(), glyphs, wmode: 0 };
        if self.hidden == 0 {
            self.dev.ignore_text(&run);
        }
    }
}

impl Interp<'_> {
    /// Paints a Type 3 glyph from the picture of its shape, which is made
    /// when it is first shown at this size and part of a pixel (in
    /// quarters). Returns whether it is such a glyph.
    fn type3_shape(&mut self, font: usize, code: u32, p: &GlyphProc, m: &Matrix, res: Option<&Arc<Dict>>) -> bool {
        const LARGEST: f32 = 256.0;
        let Some(shape) = p.shape.filter(|_| self.dev.paints_cells() && (self.gs.fill_pat.is_none() || self.forced_color)) else { return false };
        let Some(ps) = self.solid(false) else { return true };
        // How far the glyph is from its origin, in units of its own.
        let far = shape.x0.abs().max(shape.x1.abs()).max(shape.y0.abs()).max(shape.y1.abs());
        let own = Matrix::new(m.a * far, m.b * far, m.c * far, m.d * far, m.e, m.f);
        let size = own.a.hypot(own.b).max(own.c.hypot(own.d));
        if !(size > 0.0 && size <= LARGEST && m.e.abs() < 1e6 && m.f.abs() < 1e6) {
            return false;
        }
        let (e, f) = (m.e + 0.125, m.f + 0.125);
        let part = |v: f32| ((v - v.floor()) * 4.0) as u8 & 3;
        let key = GlyphKey { font, gid: code, m: [own.a, own.b, own.c, own.d].map(|v| (v * 256.0).round() as i32), sub: (part(e), part(f)) };
        let shard = self.doc.inner.resources.glyph_shard(&key);
        let known = shard.lock().unwrap().get(&key);
        let bitmap = known.unwrap_or_else(|| {
            let of = |i: usize| key.m[i] as f32 / 256.0 / far;
            let at = Matrix::new(of(0), of(1), of(2), of(3), key.sub.0 as f32 / 4.0, key.sub.1 as f32 / 4.0);
            let b = at.transform_rect(&shape);
            let mut draw = |room: f32| {
                let r = Rect::new(b.x0 - room, b.y0 - room, b.x1 + room, b.y1 + room).round_out();
                let mut dev = DrawDevice::new(Pixmap::new(r, 4, true), None);
                let mut glyph = Interp::new(self.doc, &mut dev, at, self.oc.clone());
                glyph.depth = self.depth + 1;
                glyph.steps = self.steps;
                glyph.cell_color(Some([0; 3]));
                glyph.run(&p.content, res);
                self.steps = glyph.steps;
                // Only what is painted, and what the painting reads past the end.
                let pix = dev.finish();
                let to = pix.painted();
                (r, pix, to)
            };
            // The box may be too small: there is more room when what is
            // painted comes to its edge.
            let (mut r, mut pix, mut to) = draw(2.0);
            if !to.is_empty() && (to.x0 == 0 || to.y0 == 0 || to.x1 == r.width() || to.y1 == r.height()) {
                (r, pix, to) = draw(size / 4.0 + 2.0);
            }
            let w = r.width() as usize;
            let bitmap = (!to.is_empty()).then(|| {
                let mut data: Vec<u8> = (to.y0..to.y1).flat_map(|y| pix.data[(y as usize * w + to.x0 as usize) * 4..][..to.width() as usize * 4].chunks_exact(4).map(|p| p[3])).collect();
                data.extend([0; 8]);
                Arc::new(GlyphBitmap { x: r.x0 + to.x0, y: r.y0 + to.y0, w: to.width(), h: to.height(), data })
            });
            shard.lock().unwrap().insert(key, bitmap.clone());
            bitmap
        });
        if let Some(b) = bitmap {
            self.dev.fill_shape(&b, e.floor() as i32, f.floor() as i32, &ps);
        }
        true
    }

    /// Paints the cells of a pattern from pictures of one, as many as there
    /// are parts of a pixel (in quarters) that cells begin at. Returns
    /// whether that is no more work than drawing them one by one.
    #[allow(clippy::too_many_arguments)]
    fn same_cells(&mut self, id: Option<ObjRef>, bbox: &Rect, places: &[Matrix], area: Rect, color: Option<[u8; 3]>, content: &[u8], res: Option<&Arc<Dict>>) -> bool {
        const MOST_BYTES: usize = 16 << 20;
        let Some(first) = places.first() else { return true };
        if res.is_some_and(|r| uses_blend_modes(self.doc, r)) {
            return false;
        }
        let level = (first.b == 0.0 && first.c == 0.0) || (first.a == 0.0 && first.d == 0.0);
        let part = |v: f32| ((v + 0.125 - (v + 0.125).floor()) * 4.0) as usize & 3;
        let all = area.round_out();
        // Only those that are in the area.
        let places: Vec<&Matrix> = places.iter().filter(|m| !m.transform_rect(bbox).round_out().intersect(&all).is_empty()).collect();
        let kind = |m: &Matrix| part(m.f) * 4 + part(m.e);
        let turn = [first.a, first.b, first.c, first.d];
        let key = |k: usize| id.map(|id| (id, turn.map(f32::to_bits), k, color));
        let mut pictures: [Option<Arc<Pixmap>>; 16] = std::array::from_fn(|k| self.pictures.get(&key(k)?).cloned());
        let mut wanted = [false; 16];
        places.iter().for_each(|m| wanted[kind(m)] = true);
        let new = (0..16).filter(|&k| wanted[k] && pictures[k].is_none()).count();
        let at = |k: usize| Matrix::new(first.a, first.b, first.c, first.d, (k % 4) as f32 / 4.0, (k / 4) as f32 / 4.0);
        // A pixel more on each side: cells end where their own place says.
        let room = |k: usize| {
            let b = at(k).transform_rect(bbox).round_out();
            IRect::new(b.x0 - 1, b.y0 - 1, b.x1 + 1, b.y1 + 1)
        };
        let size = room(0);
        let pixels = size.width() as i64 * size.height() as i64;
        if new > places.len() || pixels * new as i64 > (all.width() as i64 * all.height() as i64).clamp(1 << 10, 1 << 24) * 2 {
            return false;
        }
        for m in places {
            let k = kind(m);
            if pictures[k].is_none() {
                let mut dev = DrawDevice::new(Pixmap::new(room(k), 4, true), Some(&self.doc.inner.resources));
                let mut cell = Interp::new(self.doc, &mut dev, at(k), self.oc.clone());
                cell.depth = self.depth;
                cell.forms.clone_from(&self.forms);
                cell.steps = self.steps;
                cell.cell_color(color);
                if !level {
                    let mut clip = Path::new();
                    clip.rect(bbox.x0, bbox.y0, bbox.width(), bbox.height());
                    cell.dev.clip_path(&clip, false, &at(k));
                }
                cell.run(content, res);
                self.steps = cell.steps;
                let picture = Arc::new(dev.finish());
                if let Some(key) = key(k) {
                    self.picture_bytes += picture.data.len();
                    if self.picture_bytes > MOST_BYTES {
                        self.pictures.clear();
                        self.picture_bytes = picture.data.len();
                    }
                    self.pictures.insert(key, picture.clone());
                }
                pictures[k] = Some(picture);
            }
            let Some(picture) = &pictures[k] else { continue };
            let (x, y) = ((m.e + 0.125).floor() as i32, (m.f + 0.125).floor() as i32);
            let clip = if level {
                let b = m.transform_rect(bbox);
                IRect::new(b.x0.round() as i32, b.y0.round() as i32, b.x1.round() as i32, b.y1.round() as i32).intersect(&all)
            } else {
                all
            };
            self.dev.fill_cell(picture, x + picture.x, y + picture.y, clip);
        }
        true
    }
}

fn text_bounds(run: &TextRun) -> Rect {
    let mut r = Rect::EMPTY;
    for g in &run.glyphs {
        let b = g.trm.transform_rect(&Rect::new(0.0, -0.3, g.adv.max(0.5), 1.0));
        r = r.union(&b);
    }
    r
}

/// Reads an inline image after its `BI`: its dictionary with the full names
/// of keys and values, and its data.
pub(crate) fn read_inline(doc: &Document, lex: &mut Lexer<'_>, res: Option<&Dict>) -> Option<(Dict, Vec<u8>)> {
    let mut d = Dict::new();
    loop {
        match lex.next_token() {
            Token::Keyword(b"ID") => break,
            Token::Eof => return None,
            Token::Name(k) => {
                let key = Name::new(&k);
                let v = match lex.next_token() {
                    Token::Int(i) => Object::Int(i),
                    Token::Real(r) => Object::Real(r),
                    Token::Name(n) => Object::Name(Name::new(&n)),
                    Token::String(s) => Object::String(Arc::from(s)),
                    Token::ArrayOpen => parse_array(lex, 0),
                    Token::DictOpen => parse_dict_body(lex, 0).map(Object::from).unwrap_or(Object::Null),
                    Token::Keyword(b"true") => Object::Bool(true),
                    Token::Keyword(b"false") => Object::Bool(false),
                    Token::Keyword(b"ID") => break,
                    _ => Object::Null,
                };
                d.insert(key, v);
            }
            _ => {}
        }
    }
    // Expand abbreviations.
    let expand = |n: &[u8]| -> Option<&'static [u8]> {
        Some(match n {
            b"G" => b"DeviceGray",
            b"RGB" => b"DeviceRGB",
            b"CMYK" => b"DeviceCMYK",
            b"I" => b"Indexed",
            b"AHx" => b"ASCIIHexDecode",
            b"A85" => b"ASCII85Decode",
            b"LZW" => b"LZWDecode",
            b"Fl" => b"FlateDecode",
            b"Br" => b"BrotliDecode",
            b"RL" => b"RunLengthDecode",
            b"CCF" => b"CCITTFaxDecode",
            b"DCT" => b"DCTDecode",
            _ => return None,
        })
    };
    let mut dd = Dict::new();
    // Where both names of a key are given the short one counts, so it
    // comes last.
    let short = |k: &Name| matches!(k.as_bytes(), b"BPC" | b"CS" | b"D" | b"DP" | b"F" | b"H" | b"IM" | b"I" | b"W" | b"L");
    for (k, v) in d.iter().filter(|e| !short(&e.0)).chain(d.iter().filter(|e| short(&e.0))) {
        let key: &[u8] = match k.as_bytes() {
            b"L" => b"Length",
            b"BPC" => b"BitsPerComponent",
            b"CS" => b"ColorSpace",
            b"D" => b"Decode",
            b"DP" => b"DecodeParms",
            b"F" => b"Filter",
            b"H" => b"Height",
            b"IM" => b"ImageMask",
            b"I" => b"Interpolate",
            b"W" => b"Width",
            other => other,
        };
        let v = match v {
            Object::Name(n) => expand(n.as_bytes()).map(Object::name).unwrap_or_else(|| v.clone()),
            Object::Array(a) => Object::Array(Arc::new(
                a.iter().map(|x| match x {
                    Object::Name(n) => expand(n.as_bytes()).map(Object::name).unwrap_or_else(|| x.clone()),
                    _ => x.clone(),
                }).collect(),
            )),
            _ => v.clone(),
        };
        dd.insert(Name::new(key), v);
    }
    // Resource-named colour space.
    if let Some(Object::Name(n)) = dd.get(b"ColorSpace").cloned() {
        if !matches!(n.as_bytes(), b"DeviceGray" | b"DeviceRGB" | b"DeviceCMYK" | b"Indexed" | b"Pattern") {
            let cs = res.map(|r| doc.dict_get(r, b"ColorSpace")).and_then(|c| c.as_dict().map(|c| doc.dict_get(c, n.as_bytes()))).unwrap_or(Object::Null);
            if !cs.is_null() {
                dd.set(b"ColorSpace", cs);
            }
        }
    }
    // Data.
    let data = lex.data;
    let start = (lex.pos + 1).min(data.len());
    let has_filter = dd.contains(b"Filter");
    let mut end = None;
    if !has_filter {
        let w = dd.get_int(b"Width").unwrap_or(0).max(0) as usize;
        let h = dd.get_int(b"Height").unwrap_or(0).max(0) as usize;
        let is_mask = dd.get_bool(b"ImageMask").unwrap_or(false);
        let bpc = if is_mask { 1 } else { dd.get_int(b"BitsPerComponent").unwrap_or(8).max(1) as usize };
        let ncomp = if is_mask {
            1
        } else {
            dd.get(b"ColorSpace").and_then(|c| ColorSpace::load(doc, c, res)).map(|c| c.n()).unwrap_or(1)
        };
        let len = h * (w * ncomp * bpc).div_ceil(8);
        if start + len <= data.len() {
            end = Some(start + len);
        }
    }
    let data_end = match end {
        Some(e) => e,
        None => find_ei(data, start).unwrap_or(data.len()),
    };
    let raw = data[start..data_end].to_vec();
    // Skip past EI.
    let mut p = data_end;
    if let Some(e) = find_ei(data, data_end.saturating_sub(1).max(start)) {
        p = e + 2;
    }
    lex.pos = p.min(data.len());
    Some((dd, raw))
}

/// Finds an "EI" end-of-inline-image marker delimited by whitespace.
fn find_ei(d: &[u8], from: usize) -> Option<usize> {
    use crate::pdf::lexer::is_whitespace;
    let mut i = from;
    while i + 1 < d.len() {
        if d[i] == b'E' && d[i + 1] == b'I' && (i == 0 || is_whitespace(d[i - 1])) && (i + 2 >= d.len() || is_whitespace(d[i + 2]) || crate::pdf::lexer::is_delimiter(d[i + 2])) {
            // Trim the whitespace before EI from the data.
            return Some(i);
        }
        i += 1;
    }
    None
}

/// Whether resources set a blend mode other than Normal.
fn uses_blend_modes(doc: &Document, res: &Dict) -> bool {
    let gs = doc.dict_get(res, b"ExtGState");
    let Some(gd) = gs.as_dict() else { return false };
    let found = gd.iter().any(|(_, v)| {
        let d = doc.resolve(v);
        let Some(d) = d.as_dict() else { return false };
        match doc.dict_get(d, b"BM") {
            Object::Name(n) => !matches!(n.as_bytes(), b"Normal" | b"Compatible"),
            Object::Array(a) => a.first().and_then(|x| x.as_name()).is_some_and(|n| !matches!(n, b"Normal" | b"Compatible")),
            _ => false,
        }
    });
    found
}

/// Whether resources, or those of what they name, turn overprinting on.
fn resources_overprint(doc: &Document, res: &Dict, seen: &mut HashSet<ObjRef>, depth: u32) -> bool {
    if depth > 8 {
        return false;
    }
    if let Some(gd) = doc.dict_get(res, b"ExtGState").as_dict() {
        for (_, v) in gd.iter() {
            let d = doc.resolve(v);
            if let Some(d) = d.as_dict() {
                if doc.dict_get(d, b"OP").as_bool() == Some(true) || doc.dict_get(d, b"op").as_bool() == Some(true) {
                    return true;
                }
            }
        }
    }
    for cat in [&b"XObject"[..], b"Pattern"] {
        if let Some(xd) = doc.dict_get(res, cat).as_dict() {
            for (_, v) in xd.iter() {
                if let Some(r) = v.as_ref() {
                    if !seen.insert(r) {
                        continue;
                    }
                }
                let o = doc.resolve(v);
                let dict = match &o {
                    Object::Stream(s) => Some(&s.dict),
                    Object::Dict(d) => Some(&**d),
                    _ => None,
                };
                if let Some(sub) = dict.and_then(|d| doc.dict_get(d, b"Resources").as_dict_arc()) {
                    if resources_overprint(doc, &sub, seen, depth + 1) {
                        return true;
                    }
                }
            }
        }
    }
    false
}

/// Whether a page (or a form XObject or annotation appearance it uses)
/// turns overprinting on.
pub fn page_uses_overprint(page: &crate::pdf::page::Page) -> bool {
    let doc = &page.doc;
    let mut seen: HashSet<ObjRef> = HashSet::new();
    let scan = resources_overprint;
    if let Some(res) = page.resources() {
        if scan(doc, &res, &mut seen, 0) {
            return true;
        }
    }
    for a in page.annotations() {
        let ap = doc.dict_get(&a, b"AP");
        let Some(apd) = ap.as_dict() else { continue };
        let n = doc.dict_get(apd, b"N");
        let streams: Vec<Object> = match &n {
            Object::Stream(_) => vec![n.clone()],
            Object::Dict(d) => d.iter().map(|(_, v)| doc.resolve(v)).collect(),
            _ => vec![],
        };
        for st in streams {
            if let Some(res) = st.as_stream().and_then(|s| doc.dict_get(&s.dict, b"Resources").as_dict_arc()) {
                if scan(doc, &res, &mut seen, 0) {
                    return true;
                }
            }
        }
    }
    false
}
