//! All colours of a document in one colour space: those of content, images,
//! patterns, shadings, Type 3 glyphs and annotations.

use super::document::Document;
use super::edit::{number, packed, Edit};
use super::lexer::{Lexer, Token};
use super::object::{Bytes, Dict, Name, ObjRef, Object, Stream};
use super::redact::{emit, inline_data, parse_obj, resource};
use crate::codec::jpeg::encode::{encode, EncodeOptions};
use crate::codec::par_bands;
use crate::render::colorspace::{doc_cmyk_conv, ColorSpace};
use crate::render::function::Function;
use crate::render::image::Image;
use crate::render::shading::{ShadeKind, Shading};
use std::collections::HashSet;
use std::sync::{Arc, OnceLock};

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Target {
    Gray,
    Rgb,
    Cmyk,
}

impl Target {
    fn name(self) -> &'static [u8] {
        match self {
            Target::Gray => b"DeviceGray",
            Target::Rgb => b"DeviceRGB",
            Target::Cmyk => b"DeviceCMYK",
        }
    }

    pub fn n(self) -> usize {
        match self {
            Target::Gray => 1,
            Target::Rgb => 3,
            Target::Cmyk => 4,
        }
    }

    /// That of the profile which the document is meant to be printed with.
    pub fn of_intent(doc: &Document) -> Option<Target> {
        let list = doc.dict_get(&doc.catalog(), b"OutputIntents");
        let first = list.as_array()?.iter().find_map(|o| doc.resolve(o).as_dict().and_then(|d| doc.dict_get(d, b"DestOutputProfile").as_stream().cloned()))?;
        match doc.dict_get_int(&first.dict, b"N")? {
            1 => Some(Target::Gray),
            3 => Some(Target::Rgb),
            4 => Some(Target::Cmyk),
            _ => None,
        }
    }
}

/// Points of the table from RGB to inks, each way.
const GRID: usize = 17;

struct Change<'a, 'b> {
    e: &'b mut Edit<'a>,
    doc: &'a Document,
    to: Target,
    inks: OnceLock<Vec<[f32; 4]>>,
    /// Objects that are done.
    done: HashSet<ObjRef>,
    /// Colour spaces that content still names.
    named: HashSet<Vec<u8>>,
}

/// The colour that content paints with.
#[derive(Clone)]
struct Now {
    fill: Arc<ColorSpace>,
    stroke: Arc<ColorSpace>,
}

/// The name of the space for patterns that get their colour from outside.
const PATTERN: &[u8] = b"MuPattern";

/// Turns all colours of a document into those of one space.
pub fn convert(e: &mut Edit, to: Target) {
    let doc = e.doc;
    let mut c = Change { doc, to, inks: OnceLock::new(), done: HashSet::new(), named: HashSet::new(), e };
    for i in 0..doc.page_count() {
        c.page(i);
    }
    let mut catalog = c.e.catalog();
    let (at, mut form) = c.e.sub(&catalog, b"AcroForm");
    if !form.is_empty() {
        c.default_look(&mut form);
        if let Some(r) = form.get(b"DR").cloned() {
            form.set(b"DR", c.resources(&r));
        }
        c.e.put(&mut catalog, b"AcroForm", at, form);
    }
    if Target::of_intent(doc).is_some_and(|t| t != to) {
        catalog.remove(b"OutputIntents");
    }
    let root = c.e.root();
    c.e.set(root, Object::from(catalog));
    // The spaces that nothing names any more.
    let named = std::mem::take(&mut c.named);
    let all: Vec<ObjRef> = c.e.changes.keys().copied().collect();
    for r in all {
        let o = c.e.get(r);
        let new = without_spaces(c.e, &o, &named);
        c.e.set(r, new);
    }
}

/// An object whose resources have the colour spaces of these names only.
fn without_spaces(e: &Edit, o: &Object, named: &HashSet<Vec<u8>>) -> Object {
    let clean = |res: &Dict| -> Dict {
        let mut res = res.clone();
        let list = e.resolve(res.get(b"ColorSpace").unwrap_or(&Object::Null));
        if let Some(d) = list.as_dict() {
            let left: Vec<(Name, Object)> = d.iter().filter(|(k, _)| named.contains(k.as_bytes())).map(|(k, v)| (k.clone(), v.clone())).collect();
            res.remove(b"ColorSpace");
            if !left.is_empty() {
                let mut d = Dict::new();
                left.into_iter().for_each(|(k, v)| d.insert(k, v));
                res.set(b"ColorSpace", Object::from(d));
            }
        }
        res
    };
    let looks_like = |d: &Dict| d.contains(b"ColorSpace") && !d.contains(b"Subtype") && !d.contains(b"ShadingType") && !d.contains(b"PatternType");
    let fix = |d: &Dict| -> Dict {
        let mut d = if looks_like(d) { clean(d) } else { d.clone() };
        if let Some(Object::Dict(r)) = d.get(b"Resources").cloned() {
            d.set(b"Resources", Object::from(clean(&r)));
        }
        d
    };
    match o {
        Object::Dict(d) => Object::from(fix(d)),
        Object::Stream(s) => Object::Stream(Arc::new(Stream { dict: fix(&s.dict), raw: s.raw.clone(), id: s.id })),
        o => o.clone(),
    }
}

impl Change<'_, '_> {
    // -----------------------------------------------------------------------
    // Colours

    /// Inks that look like a colour, black taking the place of all three as
    /// far as it can.
    fn inks(&self, c: [f32; 3]) -> [f32; 4] {
        if (c[0] - c[1]).abs() < 0.004 && (c[1] - c[2]).abs() < 0.004 {
            return [0.0, 0.0, 0.0, 1.0 - c[1]];
        }
        let t = self.inks.get_or_init(|| {
            let look = doc_cmyk_conv(self.doc);
            let look = |v: [f32; 4]| look(v.map(|v| (v.clamp(0.0, 1.0) * 255.0 + 0.5) as u8)).map(|v| v as f32 / 255.0);
            let nodes: Vec<[f32; 3]> = (0..GRID * GRID * GRID).map(|i| [i / GRID / GRID, i / GRID % GRID, i % GRID].map(|v| v as f32 / (GRID - 1) as f32)).collect();
            crate::codec::par_map(&nodes, |want| {
                let most = want.iter().fold(0f32, |a, b| a.max(*b));
                let k = (1.0 - most) * (1.0 - most);
                let mut v = [1.0 - want[0], 1.0 - want[1], 1.0 - want[2], k];
                // How far off it looks, the eye minding green the most and
                // hue more than brightness.
                let off = |v: [f32; 4]| {
                    let d: [f32; 3] = std::array::from_fn(|i| look(v)[i] - want[i]);
                    let light = 0.3 * d[0] + 0.59 * d[1] + 0.11 * d[2];
                    let hue: f32 = d.iter().map(|x| (x - light).powi(2)).sum();
                    light * light + 0.7 * hue
                };
                let mut least = off(v);
                let mut step = 0.25;
                while step > 0.004 {
                    let mut better = false;
                    for i in 0..4 {
                        for by in [-step, step] {
                            let mut t = v;
                            t[i] = (t[i] + by).clamp(0.0, 1.0);
                            let o = off(t);
                            if o < least {
                                (v, least, better) = (t, o, true);
                            }
                        }
                    }
                    if !better {
                        step /= 2.0;
                    }
                }
                v
            })
        });
        let at = c.map(|v| v.clamp(0.0, 1.0) * (GRID - 1) as f32);
        let low = at.map(|v| (v as usize).min(GRID - 2));
        let mut out = [0f32; 4];
        for i in 0..8 {
            let (mut w, mut k) = (1.0, 0);
            for a in 0..3 {
                let up = i >> a & 1;
                let f = at[a] - low[a] as f32;
                w *= if up == 1 { f } else { 1.0 - f };
                k = k * GRID + low[a] + up;
            }
            (0..4).for_each(|j| out[j] += t[k][j] * w);
        }
        out
    }

    /// A colour of any space in the new one.
    fn color(&self, cs: &ColorSpace, c: &[f32]) -> Vec<f32> {
        match (self.to, cs) {
            (Target::Cmyk, ColorSpace::Cmyk | ColorSpace::Icc { n: 4, .. }) => (0..4).map(|i| c.get(i).copied().unwrap_or(0.0).clamp(0.0, 1.0)).collect(),
            (Target::Cmyk, ColorSpace::Separation { alt, func: Some(f), .. } | ColorSpace::DeviceN { alt, func: Some(f), .. }) => {
                let mut out = [0f32; 32];
                let n = alt.n().min(32);
                f.eval(c, &mut out[..n.max(f.outputs()).min(32)]);
                self.color(alt, &out[..n])
            }
            _ => self.rgb(cs.to_rgb(c)),
        }
    }

    fn rgb(&self, c: [f32; 3]) -> Vec<f32> {
        match self.to {
            Target::Gray => vec![0.299 * c[0] + 0.587 * c[1] + 0.114 * c[2]],
            Target::Rgb => c.to_vec(),
            Target::Cmyk => self.inks(c).to_vec(),
        }
    }

    fn bytes(&self, v: &[f32]) -> Vec<u8> {
        v.iter().map(|v| (v.clamp(0.0, 1.0) * 255.0 + 0.5) as u8).collect()
    }

    fn operator(&self, stroke: bool) -> &'static [u8] {
        match (self.to, stroke) {
            (Target::Gray, false) => b"g",
            (Target::Gray, true) => b"G",
            (Target::Rgb, false) => b"rg",
            (Target::Rgb, true) => b"RG",
            (Target::Cmyk, false) => b"k",
            (Target::Cmyk, true) => b"K",
        }
    }

    fn put(&self, out: &mut Vec<u8>, v: &[f32], stroke: bool) {
        for v in v {
            out.extend(number((v * 1e4).round() / 1e4).bytes());
            out.push(b' ');
        }
        out.extend(self.operator(stroke));
        out.push(b'\n');
    }

    /// An array of 1, 3 or 4 numbers, as annotations have colours.
    fn array(&self, o: &Object) -> Option<Object> {
        let v: Vec<f32> = o.as_array()?.iter().filter_map(|x| self.doc.resolve(x).as_f32()).collect();
        let cs = match v.len() {
            1 => ColorSpace::Gray,
            3 => ColorSpace::Rgb,
            4 => ColorSpace::Cmyk,
            _ => return None,
        };
        Some(Object::from(self.color(&cs, &v).into_iter().map(|v| Object::Real((v as f64 * 1e4).round() / 1e4)).collect::<Vec<_>>()))
    }

    // -----------------------------------------------------------------------
    // Pages and what they use

    fn page(&mut self, i: usize) {
        let Ok(page) = self.doc.page(i) else { return };
        let Some((id, mut d)) = self.e.page(i) else { return };
        let node = self.doc.page_node(i).ok().and_then(|n| n.resources.clone());
        let res = page.resources().unwrap_or_default();
        let mut out = Vec::new();
        // Black at the start is black of this kind.
        if self.to != Target::Gray {
            let black = self.color(&ColorSpace::Gray, &[0.0]);
            self.put(&mut out, &black, false);
            self.put(&mut out, &black, true);
        }
        let mut add = Dict::new();
        out.extend(self.content(&page.contents(), &res, &mut add));
        let made = self.e.stream(Dict::new(), out);
        d.set(b"Contents", Object::Ref(made));
        let new = self.resources(&node.unwrap_or_else(|| Object::from(Dict::new())));
        d.set(b"Resources", self.with(new, add));
        self.group(&mut d);
        self.e.set(id, Object::from(d));
        for a in page.dict().get(b"Annots").map(|o| self.doc.resolve(o)).iter().filter_map(|o| o.as_array()).flatten() {
            self.note(a);
        }
    }

    /// Resources with more things in them.
    fn with(&mut self, res: Object, add: Dict) -> Object {
        if add.is_empty() {
            return res;
        }
        let mut d = self.e.resolve(&res).as_dict().cloned().unwrap_or_default();
        for (kind, things) in add.iter() {
            let mut sub = d.get(kind.as_bytes()).map(|o| self.e.resolve(o)).and_then(|o| o.as_dict().cloned()).unwrap_or_default();
            things.as_dict().into_iter().flat_map(|t| t.iter()).for_each(|(k, v)| sub.insert(k.clone(), v.clone()));
            d.insert(kind.clone(), Object::from(sub));
        }
        Object::from(d)
    }

    /// The space that a group mixes its colours in.
    fn group(&self, d: &mut Dict) {
        if let Some(g) = self.doc.dict_get(d, b"Group").as_dict().filter(|g| g.contains(b"CS")) {
            let mut g = g.clone();
            g.set(b"CS", Object::name(self.to.name()));
            d.set(b"Group", Object::from(g));
        }
    }

    fn note(&mut self, a: &Object) {
        let Some(id) = a.as_ref().filter(|r| self.done.insert(*r)) else { return };
        let mut d = self.e.dict(id);
        for k in [&b"C"[..], b"IC"] {
            if let Some(v) = self.array(&self.doc.dict_get(&d, k)) {
                d.set(k, v);
            }
        }
        if let Some(mk) = self.doc.dict_get(&d, b"MK").as_dict() {
            let mut mk = mk.clone();
            for k in [&b"BC"[..], b"BG"] {
                if let Some(v) = self.array(&self.doc.dict_get(&mk, k)) {
                    mk.set(k, v);
                }
            }
            d.set(b"MK", Object::from(mk));
        }
        self.default_look(&mut d);
        if let Some(ap) = self.doc.dict_get(&d, b"AP").as_dict() {
            for (_, o) in ap.iter() {
                match (o.as_ref(), self.doc.resolve(o)) {
                    (Some(r), Object::Stream(_)) => self.thing(r, &Dict::new()),
                    (_, Object::Dict(states)) => states.iter().filter_map(|(_, o)| o.as_ref()).for_each(|r| self.thing(r, &Dict::new())),
                    _ => {}
                }
            }
        }
        self.e.set(id, Object::from(d));
    }

    /// The font, size and colour of text in fields.
    fn default_look(&mut self, d: &mut Dict) {
        if let Some(da) = self.doc.dict_get(d, b"DA").as_string() {
            let new = self.content(da, &Dict::new(), &mut Dict::new());
            let new: Vec<u8> = new.iter().map(|b| if *b == b'\n' { b' ' } else { *b }).collect();
            d.set(b"DA", Object::string(new.trim_ascii()));
        }
    }

    /// A dictionary of resources with all in it done.
    fn resources(&mut self, o: &Object) -> Object {
        if let Some(r) = o.as_ref() {
            if self.done.insert(r) {
                let d = self.e.dict(r);
                let new = self.kinds(d);
                self.e.set(r, Object::from(new));
            }
            return o.clone();
        }
        Object::from(self.kinds(o.as_dict().cloned().unwrap_or_default()))
    }

    fn kinds(&mut self, mut res: Dict) -> Dict {
        for kind in [&b"XObject"[..], b"Pattern", b"Shading", b"Font"] {
            let Some(d) = self.doc.dict_get(&res, kind).as_dict().cloned() else { continue };
            let mut new = d.clone();
            for (k, o) in d.iter() {
                match o.as_ref() {
                    Some(r) => self.thing(r, &res),
                    None => {
                        let v = self.direct(o, &res);
                        new.insert(k.clone(), v);
                    }
                }
            }
            res.set(kind, Object::from(new));
        }
        res
    }

    /// An object that content uses: changed in its place.
    fn thing(&mut self, r: ObjRef, res: &Dict) {
        if self.done.insert(r) {
            let o = self.doc.get(r);
            let new = self.direct(&o, res);
            self.e.set(r, new);
        }
    }

    fn direct(&mut self, o: &Object, res: &Dict) -> Object {
        match o {
            Object::Stream(s) if self.doc.dict_get(&s.dict, b"Subtype").is_name(b"Image") => self.image(s, res).unwrap_or_else(|| o.clone()),
            Object::Stream(s) if s.dict.contains(b"ShadingType") => self.shading(o, res).unwrap_or_else(|| o.clone()),
            Object::Stream(s) => self.program(s, res, None).unwrap_or_else(|| o.clone()),
            Object::Dict(d) if d.contains(b"ShadingType") => self.shading(o, res).unwrap_or_else(|| o.clone()),
            Object::Dict(d) if d.get_int(b"PatternType") == Some(2) => {
                let mut d = (**d).clone();
                if let Some(s) = d.get(b"Shading").cloned() {
                    if let Some(new) = self.shading(&s, res) {
                        let r = self.e.add(new);
                        d.set(b"Shading", Object::Ref(r));
                    }
                }
                Object::from(d)
            }
            Object::Dict(d) if d.get_name(b"Subtype") == Some(b"Type3") => {
                let mut d = (**d).clone();
                let own = self.doc.dict_get(&d, b"Resources").as_dict().cloned().unwrap_or_else(|| res.clone());
                let mut add = Dict::new();
                for (_, p) in self.doc.dict_get(&d, b"CharProcs").as_dict().into_iter().flat_map(|c| c.iter()) {
                    let Some(r) = p.as_ref().filter(|r| self.done.insert(*r)) else { continue };
                    if let Object::Stream(s) = self.doc.get(r) {
                        if let Some(new) = self.program(&s, &own, Some(&mut add)) {
                            self.e.set(r, new);
                        }
                    }
                }
                if let Some(r) = d.get(b"Resources").cloned() {
                    let new = self.resources(&r);
                    d.set(b"Resources", self.with(new, add));
                }
                Object::from(d)
            }
            o => o.clone(),
        }
    }

    /// A stream of content: a form, a tile, or, with `add`, a glyph.
    fn program(&mut self, s: &Stream, res: &Dict, add: Option<&mut Dict>) -> Option<Object> {
        let data = self.doc.decode_stream(s).ok()?;
        let mut d = s.dict.clone();
        let own = self.doc.dict_get(&d, b"Resources").as_dict().cloned();
        let mut more = Dict::new();
        let new = self.content(&data, own.as_ref().unwrap_or(res), &mut more);
        match add {
            Some(add) => more.iter().for_each(|(k, v)| add.insert(k.clone(), v.clone())),
            None => {
                if let Some(r) = d.get(b"Resources").cloned() {
                    let new = self.resources(&r);
                    d.set(b"Resources", self.with(new, more));
                } else if !more.is_empty() {
                    d.set(b"Resources", self.with(Object::from(res.clone()), more));
                }
            }
        }
        self.group(&mut d);
        d.remove(b"Filter");
        d.remove(b"DecodeParms");
        Some(packed(d, new))
    }

    // -----------------------------------------------------------------------
    // Content

    fn content(&mut self, data: &[u8], res: &Dict, add: &mut Dict) -> Vec<u8> {
        let mut out = Vec::with_capacity(data.len());
        let mut lex = Lexer::new(data);
        let mut ops: Vec<Object> = Vec::new();
        let mut now = Now { fill: Arc::new(ColorSpace::Gray), stroke: Arc::new(ColorSpace::Gray) };
        let mut stack: Vec<Now> = Vec::new();
        loop {
            match lex.next_token() {
                Token::Eof => break,
                Token::Keyword(b"BI") => {
                    let start = lex.pos - 2;
                    let (mut d, raw) = inline_data(self.doc, &mut lex, Some(res));
                    d.set(b"Type", Object::name(b"XObject"));
                    d.set(b"Subtype", Object::name(b"Image"));
                    d.set(b"Length", Object::Int(raw.len() as i64));
                    if self.doc.dict_get(&d, b"ImageMask").as_bool() == Some(true) {
                        out.extend_from_slice(&data[start..lex.pos]);
                    } else {
                        // As an object: there is room for other colours.
                        let s = Stream { dict: d, raw: Bytes::from_vec(raw), id: None };
                        let o = self.image(&s, res).unwrap_or_else(|| Object::Stream(Arc::new(s)));
                        let r = self.e.add(o);
                        let name = format!("MuImage{}", r.num);
                        let mut all = add.get(b"XObject").and_then(|o| o.as_dict().cloned()).unwrap_or_default();
                        all.set(name.as_bytes(), Object::Ref(r));
                        add.set(b"XObject", Object::from(all));
                        out.extend(format!("/{name} Do").bytes());
                    }
                    out.push(b'\n');
                    ops.clear();
                }
                Token::Keyword(k) if !matches!(k, b"true" | b"false" | b"null") => {
                    match k {
                        b"q" => stack.push(now.clone()),
                        b"Q" => now = stack.pop().unwrap_or(now),
                        _ => {}
                    }
                    if !self.paint(k, &ops, res, &mut now, add, &mut out) {
                        emit(&mut out, &ops, k);
                    }
                    ops.clear();
                }
                t => ops.extend(parse_obj(&mut lex, t, 0)),
            }
            if ops.len() > 256 {
                ops.clear();
            }
        }
        // What is left is no content but has a meaning elsewhere.
        for o in &ops {
            super::writer::write_obj(&mut out, o);
            out.push(b' ');
        }
        out
    }

    /// An operator that sets colours, in the new space; false for others.
    fn paint(&mut self, k: &[u8], ops: &[Object], res: &Dict, now: &mut Now, add: &mut Dict, out: &mut Vec<u8>) -> bool {
        let stroke = matches!(k, b"G" | b"RG" | b"K" | b"CS" | b"SC" | b"SCN");
        let v: Vec<f32> = ops.iter().filter_map(|o| o.as_f32()).collect();
        let device = match k {
            b"g" | b"G" => Some(1),
            b"rg" | b"RG" => Some(3),
            b"k" | b"K" => Some(4),
            _ => None,
        };
        if let Some(n) = device {
            let cs = ColorSpace::device(self.doc, n, Some(res), 0);
            let c = self.color(&cs, &v);
            self.put(out, &c, stroke);
            *(if stroke { &mut now.stroke } else { &mut now.fill }) = cs;
            return true;
        }
        match k {
            b"cs" | b"CS" => {
                let Some(name) = ops.first() else { return true };
                let named = name.as_name().map(|n| resource(self.doc, Some(res), b"ColorSpace", n)).filter(|o| !o.is_null());
                let cs = ColorSpace::load(self.doc, named.as_ref().unwrap_or(name), Some(res)).unwrap_or(Arc::new(ColorSpace::Gray));
                match &*cs {
                    ColorSpace::Pattern(_) => emit(out, &[Object::name(b"Pattern")], k),
                    c if c.is_none_separation() => {
                        self.named.extend(name.as_name().map(|n| n.to_vec()));
                        emit(out, ops, k);
                    }
                    c => {
                        let c = self.color(c, &c.initial());
                        self.put(out, &c, stroke);
                    }
                }
                *(if stroke { &mut now.stroke } else { &mut now.fill }) = cs;
                true
            }
            b"sc" | b"scn" | b"SC" | b"SCN" => {
                let cs = if stroke { now.stroke.clone() } else { now.fill.clone() };
                match &*cs {
                    c if c.is_none_separation() => return false,
                    ColorSpace::Pattern(under) => {
                        let (Some(under), false, Some(pattern)) = (under, v.is_empty(), ops.last().filter(|o| o.as_name().is_some())) else { return false };
                        // The space of the colour that the pattern gets.
                        let space = Object::from(vec![Object::name(b"Pattern"), Object::name(self.to.name())]);
                        let mut all = add.get(b"ColorSpace").and_then(|o| o.as_dict().cloned()).unwrap_or_default();
                        all.set(PATTERN, space);
                        add.set(b"ColorSpace", Object::from(all));
                        self.named.insert(PATTERN.to_vec());
                        emit(out, &[Object::name(PATTERN)], if stroke { b"CS" } else { b"cs" });
                        let mut new: Vec<Object> = self.color(under, &v).into_iter().map(|v| Object::Real((v as f64 * 1e4).round() / 1e4)).collect();
                        new.push(pattern.clone());
                        emit(out, &new, k);
                    }
                    c => {
                        let c = self.color(c, &v);
                        self.put(out, &c, stroke);
                    }
                }
                true
            }
            _ => false,
        }
    }

    // -----------------------------------------------------------------------
    // Images and shadings

    fn image(&mut self, s: &Stream, res: &Dict) -> Option<Object> {
        let doc = self.doc;
        let d = &s.dict;
        if doc.dict_get(d, b"ImageMask").as_bool() == Some(true) {
            return None;
        }
        let space = doc.dict_get(d, b"ColorSpace");
        let cs = if space.is_null() { None } else { ColorSpace::load(doc, d.get(b"ColorSpace")?, Some(res)) };
        let bits = doc.dict_get_int(d, b"BitsPerComponent").unwrap_or(8);
        let again = |mut d: Dict, cs: Object| {
            d.set(b"ColorSpace", cs);
            Some(Object::Stream(Arc::new(Stream { dict: d, raw: s.raw.clone(), id: s.id })))
        };
        match cs.as_deref() {
            // As they are, but for the name of the space.
            Some(ColorSpace::Cmyk | ColorSpace::Icc { n: 4, .. }) if self.to == Target::Cmyk => return again(d.clone(), Object::name(b"DeviceCMYK")),
            Some(ColorSpace::Rgb) if self.to == Target::Rgb => return again(d.clone(), Object::name(b"DeviceRGB")),
            Some(ColorSpace::Gray) if self.to == Target::Gray => return again(d.clone(), Object::name(b"DeviceGray")),
            // One number to a pixel: only what it stands for changes.
            Some(c) if c.n() == 1 && bits <= 8 && !c.is_none_separation() => {
                let max = (1u32 << bits) - 1;
                let decode = doc.dict_get(d, b"Decode").as_array().map(|a| a.iter().filter_map(|x| doc.resolve(x).as_f32()).collect::<Vec<_>>()).filter(|v| v.len() >= 2).map_or_else(|| c.default_decode(bits as u32)[0], |v| (v[0], v[1]));
                let table: Vec<u8> = (0..=max).flat_map(|v| self.bytes(&self.color(c, &[decode.0 + v as f32 * (decode.1 - decode.0) / max as f32]))).collect();
                let mut d = d.clone();
                d.remove(b"Decode");
                return again(d, Object::from(vec![Object::name(b"Indexed"), Object::name(self.to.name()), Object::Int(max as i64), Object::string(&table)]));
            }
            _ => {}
        }
        let mut bare = d.clone();
        bare.remove(b"SMask");
        let img = Image::load(doc, &Stream { dict: bare, raw: s.raw.clone(), id: s.id }, Some(res), (0.0, 0.0))?;
        let (w, h, from) = (img.w as usize, img.h as usize, img.n as usize);
        let n = self.to.n();
        let mut px = vec![0u8; w * h * n];
        let this = &*self;
        par_bands(&mut px, w * n, 16, |first, band| {
            let mut last = ([0u8; 3], this.bytes(&this.rgb([0.0; 3])));
            for (o, p) in band.chunks_exact_mut(n).zip(img.data[first * w * from..].chunks_exact(from)) {
                let c = match from {
                    1 => [p[0]; 3],
                    3 => [p[0], p[1], p[2]],
                    // Multiplied by its opacity.
                    _ if p[3] == 0 => [255; 3],
                    _ => [0, 1, 2].map(|i| ((p[i] as u32 * 255 + p[3] as u32 / 2) / p[3] as u32).min(255) as u8),
                };
                if c != last.0 {
                    last = (c, this.bytes(&this.rgb(c.map(|v| v as f32 / 255.0))));
                }
                o.copy_from_slice(&last.1);
            }
        });
        let mut new = d.clone();
        for k in [&b"Decode"[..], b"DecodeParms", b"Filter", b"Mask"] {
            if k != b"Mask" || from == 4 {
                new.remove(k);
            }
        }
        if from == 4 && !d.contains(b"SMask") {
            // The colours that stood for holes are gone, and so is the opacity
            // that the image had in it.
            let soft = img.data.chunks_exact(4).any(|p| !matches!(p[3], 0 | 255));
            let bits: Vec<u8> = if soft { img.data.chunks_exact(4).map(|p| p[3]).collect() } else { img.data.chunks(w * 4).flat_map(|r| r.chunks(32).map(|c| c.chunks_exact(4).enumerate().fold(0u8, |v, (i, p)| v | ((p[3] < 128) as u8) << (7 - i)))).collect() };
            let mut m = Dict::new();
            for (k, v) in [(&b"Type"[..], Object::name(b"XObject")), (b"Subtype", Object::name(b"Image")), (b"Width", Object::Int(w as i64)), (b"Height", Object::Int(h as i64)), (b"BitsPerComponent", Object::Int(if soft { 8 } else { 1 }))] {
                m.set(k, v);
            }
            if soft {
                m.set(b"ColorSpace", Object::name(b"DeviceGray"));
            } else {
                m.set(b"ImageMask", Object::Bool(true));
            }
            let m = self.e.stream(m, bits);
            new.remove(b"SMaskInData");
            new.set(if soft { b"SMask" } else { b"Mask" }, Object::Ref(m));
        }
        new.set(b"Type", Object::name(b"XObject"));
        new.set(b"Subtype", Object::name(b"Image"));
        new.set(b"Width", Object::Int(w as i64));
        new.set(b"Height", Object::Int(h as i64));
        new.set(b"BitsPerComponent", Object::Int(8));
        new.set(b"ColorSpace", Object::name(self.to.name()));
        let was_jpeg = match doc.dict_get(d, b"Filter") {
            Object::Array(a) => a.last().is_some_and(|o| o.is_name(b"DCTDecode")),
            o => o.is_name(b"DCTDecode"),
        };
        if was_jpeg {
            if let Ok(j) = encode(w, h, n, &px, &EncodeOptions { quality: 92, progressive: false, full_chroma: None, dpi: 0 }) {
                new.set(b"Filter", Object::name(b"DCTDecode"));
                new.set(b"Length", Object::Int(j.len() as i64));
                return Some(Object::Stream(Arc::new(Stream { dict: new, raw: Bytes::from_vec(j), id: None })));
            }
        }
        let mut p = Dict::new();
        p.set(b"Predictor", Object::Int(15));
        p.set(b"Colors", Object::Int(n as i64));
        p.set(b"Columns", Object::Int(w as i64));
        new.set(b"Filter", Object::name(b"FlateDecode"));
        new.set(b"DecodeParms", Object::from(p));
        let z = crate::codec::png::flate_rows(w, h, n, &px, 6);
        new.set(b"Length", Object::Int(z.len() as i64));
        Some(Object::Stream(Arc::new(Stream { dict: new, raw: Bytes::from_vec(z), id: None })))
    }

    /// A function that tells the colours at `size` places along each input.
    fn table(&mut self, domain: &[f32], size: usize, at: &dyn Fn(&Self, &[f32]) -> Vec<f32>) -> Object {
        let m = domain.len() / 2;
        let step = |i: usize, k: usize| domain[2 * k] + (domain[2 * k + 1] - domain[2 * k]) * i as f32 / (size - 1) as f32;
        let mut data = Vec::new();
        for i in 0..size.pow(m as u32) {
            let x: Vec<f32> = (0..m).map(|k| step(i / size.pow(k as u32) % size, k)).collect();
            data.extend(at(self, &x).iter().flat_map(|v| ((v.clamp(0.0, 1.0) * 65535.0 + 0.5) as u16).to_be_bytes()));
        }
        let mut d = Dict::new();
        d.set(b"FunctionType", Object::Int(0));
        d.set(b"Domain", super::pages::numbers(domain));
        d.set(b"Range", Object::from((0..self.to.n()).flat_map(|_| [Object::Int(0), Object::Int(1)]).collect::<Vec<_>>()));
        d.set(b"Size", Object::from(vec![Object::Int(size as i64); m]));
        d.set(b"BitsPerSample", Object::Int(16));
        Object::Ref(self.e.stream(d, data))
    }

    fn shading(&mut self, o: &Object, res: &Dict) -> Option<Object> {
        let doc = self.doc;
        let obj = doc.resolve(o);
        let mut d = obj.as_dict().cloned().or_else(|| obj.as_stream().map(|s| s.dict.clone()))?;
        let cs = ColorSpace::load(doc, d.get(b"ColorSpace")?, Some(res))?;
        if cs.is_pattern() {
            return None;
        }
        if let Some(b) = doc.dict_get(&d, b"Background").as_array() {
            let v: Vec<f32> = b.iter().filter_map(|x| doc.resolve(x).as_f32()).collect();
            d.set(b"Background", super::pages::numbers(&self.color(&cs, &v)));
        }
        d.set(b"ColorSpace", Object::name(self.to.name()));
        let func = d.get(b"Function").and_then(|f| Function::load(doc, f));
        let kind = doc.dict_get_int(&d, b"ShadingType")?;
        if let Some(f) = func {
            let given: Vec<f32> = doc.dict_get(&d, b"Domain").as_array().map(|a| a.iter().filter_map(|x| doc.resolve(x).as_f32()).collect()).unwrap_or_default();
            let need = if kind == 1 { 4 } else { 2 };
            let domain = if kind > 3 {
                // Of a mesh: what its numbers can be.
                let v: Vec<f32> = doc.dict_get(&d, b"Decode").as_array().map(|a| a.iter().filter_map(|x| doc.resolve(x).as_f32()).collect()).unwrap_or_default();
                v.get(4..6).map_or(vec![0.0, 1.0], |v| v.to_vec())
            } else if given.len() >= need {
                given[..need].to_vec()
            } else {
                [0.0, 1.0].repeat(need / 2)
            };
            let n = cs.n().min(32);
            let f = self.table(&domain, if kind == 1 { 65 } else { 256 }, &|c, x| {
                let mut out = [0f32; 32];
                f.eval(x, &mut out[..n.max(f.outputs()).min(32)]);
                c.color(&cs, &out[..n])
            });
            d.set(b"Function", f);
            return Some(match &obj {
                Object::Stream(s) => Object::Stream(Arc::new(Stream { dict: d, raw: s.raw.clone(), id: s.id })),
                _ => Object::from(d),
            });
        }
        // Colours at the corners: as triangles that each have their own.
        let sh = Shading::load(doc, o, Some(res))?;
        let ShadeKind::Mesh { tris } = &sh.kind else { return None };
        let b = tris.iter().flatten().fold(None, |b: Option<[f32; 4]>, v| Some(b.map_or([v.x, v.x, v.y, v.y], |b| [b[0].min(v.x), b[1].max(v.x), b[2].min(v.y), b[3].max(v.y)])))?;
        let (dx, dy) = ((b[1] - b[0]).max(1e-6), (b[3] - b[2]).max(1e-6));
        let mut data = Vec::with_capacity(tris.len() * 3 * 9);
        for v in tris.iter().flatten() {
            data.push(0);
            for q in [(v.x - b[0]) / dx, (v.y - b[2]) / dy] {
                data.extend(((q.clamp(0.0, 1.0) * 65535.0 + 0.5) as u16).to_be_bytes());
            }
            data.extend(self.bytes(&self.color(&cs, &v.c[..cs.n().min(4)])));
        }
        for k in [&b"VerticesPerRow"[..], b"Filter", b"DecodeParms", b"Length"] {
            d.remove(k);
        }
        d.set(b"ShadingType", Object::Int(4));
        d.set(b"BitsPerCoordinate", Object::Int(16));
        d.set(b"BitsPerComponent", Object::Int(8));
        d.set(b"BitsPerFlag", Object::Int(8));
        let mut decode = vec![b[0], b[0] + dx, b[2], b[2] + dy];
        (0..self.to.n()).for_each(|_| decode.extend([0.0, 1.0]));
        d.set(b"Decode", super::pages::numbers(&decode));
        Some(packed(d, data))
    }
}
