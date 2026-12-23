//! Fonts: what programs define, and fonts of the computer for those that
//! they only name. Glyphs go into the PDF as subsets of their fonts.

use super::graphics::{Canvas, Pt, Seg, M};
use super::interp::{Ps, Res, Stop, RANGE, TYPE, UNDEFINED};
use super::object::*;
use super::pdf::{num, nums, Id, Pdf};
use crate::font::cmap::CMap;
use crate::font::outline::OutlineSink;
use crate::font::subset::{subset, FontFile};
use crate::render::font::FontProgram;
use crate::render::fontsub;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;

/// Where a font's glyphs come from.
enum Source {
    /// A program, from its text space to the font's character space, with
    /// what else finds glyphs by their names.
    Program { program: Arc<FontProgram>, unit: M, gids: Option<Dict> },
    /// Procedures, each glyph by itself.
    Drawn { dict: Dict, by_name: bool, small: f64 },
}

struct Simple {
    source: Source,
    matrix: M,
    encoding: Option<Arr>,
    metrics: Option<Dict>,
    /// What tells one set of glyphs from another.
    key: usize,
    name: String,
}

enum Kind {
    Simple(Simple),
    /// Other fonts chosen by the bytes of the text.
    Composite { map: i64, encoding: Vec<i64>, parts: Vec<Rc<Font>>, matrix: M, esc: u8, subs: Vec<u8>, cmap: Option<Rc<Chars>> },
    /// Glyphs by number.
    Cid { parts: Vec<Simple>, of: Rc<dyn Fn(u32) -> (usize, Option<u32>)>, matrix: M },
}

pub struct Font {
    kind: Kind,
}

/// From codes to the numbers of glyphs.
pub struct Chars {
    /// First, last, number, length in bytes and which of the fonts.
    ranges: Vec<(u32, u32, u32, usize, usize)>,
    codes: Vec<(u32, u32, usize)>,
    system: Option<Arc<CMap>>,
}

/// A font of the PDF: two bytes for each glyph, in the order of their use.
struct Out {
    id: Id,
    key: usize,
    name: String,
    program: Arc<FontProgram>,
    gids: Vec<Option<u32>>,
    by: HashMap<u32, u16>,
    unicode: Vec<String>,
}

/// One whose glyphs are drawn: one byte each.
struct Drawn {
    id: Id,
    key: usize,
    small: f64,
    /// The procedure's object, width and meaning of each code.
    glyphs: Vec<Option<(Id, f64, String)>>,
    by: HashMap<(u8, Name), u8>,
    /// What the glyphs use.
    used: Canvas,
}

#[derive(Default)]
pub struct Fonts {
    made: HashMap<usize, Rc<Font>>,
    /// Keeps what the places above belong to.
    held: Vec<Obj>,
    programs: HashMap<(usize, usize), Option<Arc<FontProgram>>>,
    out: Vec<Out>,
    drawn: Vec<Drawn>,
    standard: HashMap<Vec<u8>, Dict>,
    given: Vec<Arc<FontProgram>>,
}

/// A glyph ready to be shown.
#[derive(Clone)]
struct Glyph {
    /// The name of the font in the PDF, and the code there.
    font: (char, usize),
    code: u16,
    /// The width that the PDF gives it, in ems.
    wide: f64,
    /// From the PDF's text space to user space.
    m: M,
    /// How far it goes on, in user space.
    on: Pt,
    /// The character that the text had.
    char: u32,
    outline: Option<(Arc<FontProgram>, u32, M)>,
}

struct Pen<'a> {
    m: M,
    at: Pt,
    out: &'a mut Vec<Seg>,
}

impl OutlineSink for Pen<'_> {
    fn move_to(&mut self, x: f32, y: f32) {
        self.at = (x as f64, y as f64);
        self.out.push(Seg::Move(self.m.at(self.at)));
    }
    fn line_to(&mut self, x: f32, y: f32) {
        self.at = (x as f64, y as f64);
        self.out.push(Seg::Line(self.m.at(self.at)));
    }
    fn quad_to(&mut self, a: f32, b: f32, x: f32, y: f32) {
        let (p, c, e) = (self.at, (a as f64, b as f64), (x as f64, y as f64));
        let third = |p: Pt| (p.0 + (c.0 - p.0) * 2.0 / 3.0, p.1 + (c.1 - p.1) * 2.0 / 3.0);
        self.out.push(Seg::Curve(self.m.at(third(p)), self.m.at(third(e)), self.m.at(e)));
        self.at = e;
    }
    fn curve_to(&mut self, a: f32, b: f32, c: f32, d: f32, x: f32, y: f32) {
        self.at = (x as f64, y as f64);
        self.out.push(Seg::Curve(self.m.at((a as f64, b as f64)), self.m.at((c as f64, d as f64)), self.m.at(self.at)));
    }
    fn close(&mut self) {
        self.out.push(Seg::Close);
    }
}

fn scale(k: f64) -> M {
    M([k, 0.0, 0.0, k, 0.0, 0.0])
}

fn of_matrix(p: &FontProgram) -> M {
    let m = p.matrix();
    M([m.a as f64, m.b as f64, m.c as f64, m.d as f64, m.e as f64, m.f as f64])
}

/// Encrypts part of a font.
fn hide(d: &[u8], mut r: u16) -> Vec<u8> {
    d.iter().map(|p| {
        let c = p ^ (r >> 8) as u8;
        r = (c as u16).wrapping_add(r).wrapping_mul(52845).wrapping_add(22719);
        c
    }).collect()
}

/// A Type 1 font as its file would be. Procedures and glyphs are as they
/// came, encrypted.
fn type1(len_iv: i64, subrs: &[Vec<u8>], glyphs: &[(String, Vec<u8>)]) -> Vec<u8> {
    let mut p = format!("xxxxdup /Private 8 dict dup begin\n/RD {{string currentfile exch readstring pop}} executeonly def\n/ND {{def}} def\n/NP {{put}} def\n/lenIV {len_iv} def\n/Subrs {} array\n", subrs.len()).into_bytes();
    for (i, s) in subrs.iter().enumerate() {
        p.extend(format!("dup {i} {} RD ", s.len()).bytes());
        p.extend(s);
        p.extend(b" NP\n");
    }
    p.extend(format!("ND\n2 index /CharStrings {} dict dup begin\n", glyphs.len()).bytes());
    for (n, s) in glyphs {
        p.extend(format!("/{n} {} RD ", s.len()).bytes());
        p.extend(s);
        p.extend(b" ND\n");
    }
    p.extend(b"end\nend\nreadonly put\nnoaccess put\ndup /FontName get exch definefont pop\nmark currentfile closefile\n");
    let mut v = b"%!PS-AdobeFont-1.0: F\n11 dict begin\n/FontName /F def\n/PaintType 0 def\n/FontType 1 def\n/FontMatrix [0.001 0 0 0.001 0 0] readonly def\n/Encoding StandardEncoding def\ncurrentdict end\ncurrentfile eexec\n".to_vec();
    v.extend(hide(&p, 55665));
    v.extend(format!("\n{}cleartomark\n", format!("{}\n", "0".repeat(64)).repeat(8)).bytes());
    v
}

/// The tables of a TrueType font.
fn tables(d: &[u8]) -> Vec<([u8; 4], Vec<u8>)> {
    let n = d.get(4..6).map_or(0, |b| u16::from_be_bytes([b[0], b[1]])) as usize;
    (0..n).filter_map(|i| {
        let e = d.get(12 + 16 * i..28 + 16 * i)?;
        let at = u32::from_be_bytes(e[8..12].try_into().ok()?) as usize;
        let len = u32::from_be_bytes(e[12..16].try_into().ok()?) as usize;
        Some((e[..4].try_into().ok()?, d.get(at..at.saturating_add(len).min(d.len())).unwrap_or(&[]).to_vec()))
    }).collect()
}

fn sfnt(mut t: Vec<([u8; 4], Vec<u8>)>) -> Vec<u8> {
    t.sort_by_key(|t| t.0);
    let n = t.len() as u16;
    let log = 15 - n.max(1).leading_zeros() as u16;
    let mut v = vec![0, 1, 0, 0];
    for x in [n, 16 << log, log, n * 16 - (16 << log)] {
        v.extend(x.to_be_bytes());
    }
    let mut at = 12 + 16 * t.len();
    for (tag, d) in &t {
        v.extend(tag);
        v.extend([0; 4]);
        v.extend((at as u32).to_be_bytes());
        v.extend((d.len() as u32).to_be_bytes());
        at += d.len().next_multiple_of(4);
    }
    for (_, d) in &t {
        v.extend(d);
        v.resize(v.len().next_multiple_of(4), 0);
    }
    v
}

impl Ps {
    fn matrix(&self, d: &Dict) -> Option<M> {
        Ps::get(d, self.n.font_matrix).and_then(|m| m.nums()).and_then(|v| v.try_into().ok()).map(M)
    }

    /// The font that a dictionary describes.
    fn font(&mut self, d: &Dict, depth: u8) -> Res<Rc<Font>> {
        if depth > 6 {
            return Err(Stop::Error("invalidfont"));
        }
        let place = Rc::as_ptr(d) as *const u8 as usize;
        if let Some(f) = self.fonts.made.get(&place) {
            // Fonts may grow while they are used.
            if self.same_size(d, f) {
                return Ok(f.clone());
            }
        }
        let n = self.n;
        let kind = Ps::get(d, n.font_type).and_then(|t| t.whole());
        let matrix = self.matrix(d).unwrap_or(scale(0.001));
        let made = match kind {
            Some(0) => {
                let parts = Ps::get(d, n.fdep).and_then(|v| v.arr().cloned()).ok_or(Stop::Error("invalidfont"))?;
                let mut fonts = Vec::new();
                for p in parts.to_vec() {
                    let p = p.dict().cloned().ok_or(Stop::Error("invalidfont"))?;
                    fonts.push(self.font(&p, depth + 1)?);
                }
                let map = Ps::get(d, n.fmap_type).and_then(|t| t.whole()).unwrap_or(2);
                let encoding = Ps::get(d, n.encoding).and_then(|e| e.nums()).unwrap_or_default().into_iter().map(|v| v as i64).collect();
                let cmap = match Ps::get(d, n.cmap).and_then(|c| c.dict().cloned()) {
                    Some(c) => Some(self.chars(&c)),
                    None => None,
                };
                Kind::Composite {
                    map,
                    encoding,
                    parts: fonts,
                    matrix,
                    esc: Ps::get(d, n.esc).and_then(|e| e.whole()).unwrap_or(255) as u8,
                    subs: Ps::get(d, n.subs).and_then(|s| s.str().map(|s| s.to_vec())).unwrap_or_default(),
                    cmap,
                }
            }
            Some(9 | 10 | 11) | None if Ps::get(d, n.cid_type).is_some() => self.cid_font(d, matrix)?,
            _ => {
                let source = self.source(d)?;
                let text = Ps::get(d, n.font_name).and_then(|v| if let Val::Name(v) = v.v { Some(self.names.text(v)) } else { None });
                let name = text.map_or(String::new(), |t| String::from_utf8_lossy(&t).into_owned());
                let key = match &source {
                    Source::Program { program, .. } => Arc::as_ptr(program) as *const u8 as usize,
                    Source::Drawn { dict, .. } => self.drawn_key(dict),
                };
                Kind::Simple(Simple { source, matrix, encoding: Ps::get(d, n.encoding).and_then(|e| e.arr().cloned()), metrics: Ps::get(d, n.metrics).and_then(|m| m.dict().cloned()), key, name })
            }
        };
        let f = Rc::new(Font { kind: made });
        if self.fonts.made.len() > 4000 {
            self.fonts.made.clear();
        }
        self.fonts.made.insert(place, f.clone());
        self.fonts.held.push(Obj::lit(Val::Dict(d.clone())));
        Ok(f)
    }

    /// Copies of a font that are only scaled share their glyphs.
    fn drawn_key(&mut self, d: &Dict) -> usize {
        let n = self.n;
        let mix = |a: usize, b: Option<usize>| a.wrapping_mul(31).wrapping_add(b.unwrap_or(0));
        let mut place = 0;
        for k in [n.build_glyph, n.build_char] {
            place = mix(place, Ps::get(d, k).map(|o| o.place()));
        }
        for k in ["CharProcs", "CharDefs", "BitMaps", "GlyphDictionary", "Glyphs", "CharData", "CharStrings"] {
            place = mix(place, self.value(d, k).map(|o| o.place()));
        }
        // Without any of these only the font itself tells.
        place = mix(place, Ps::get(d, n.encoding).map(|o| o.place()));
        mix(place, Ps::get(d, n.fid).and_then(|o| o.whole()).map(|n| n as usize))
    }

    fn same_size(&self, d: &Dict, f: &Font) -> bool {
        let n = self.n;
        let size = |k: Name| Ps::get(d, k).and_then(|c| c.dict().map(|c| (Rc::as_ptr(c) as *const u8 as usize, c.v.borrow().len())));
        match &f.kind {
            Kind::Simple(Simple { source: Source::Program { .. }, .. }) | Kind::Cid { .. } => {
                let k = size(n.char_strings).or(size(n.glyph_dir));
                let dir = size(n.glyph_dir);
                k.is_none_or(|k| self.fonts.programs.contains_key(&k)) && dir.is_none_or(|k| self.fonts.programs.contains_key(&k))
            }
            _ => true,
        }
    }

    fn source(&mut self, d: &Dict) -> Res<Source> {
        let n = self.n;
        let chars = Ps::get(d, n.char_strings).and_then(|c| c.dict().cloned());
        // A font of the computer, by its number.
        if let Some(i) = Ps::get(d, n.cff).and_then(|v| v.whole()) {
            let program = self.fonts.given.get(i as usize).cloned().ok_or(Stop::Error("invalidfont"))?;
            let unit = match &*program {
                // Those have the matrix that all of these have.
                FontProgram::Sfnt(_) | FontProgram::OpenTypeCff(..) => scale(1000.0),
                p => of_matrix(p).back().unwrap_or(scale(1000.0)),
            };
            if let Some(c) = &chars {
                self.fonts.programs.insert((Rc::as_ptr(c) as *const u8 as usize, c.v.borrow().len()), None);
            }
            return Ok(Source::Program { program, unit, gids: None });
        }
        if let Some(s) = Ps::get(d, n.sfnts) {
            let program = self.truetype(d, &s)?;
            if let Some(c) = &chars {
                self.fonts.programs.insert((Rc::as_ptr(c) as *const u8 as usize, c.v.borrow().len()), None);
            }
            return Ok(Source::Program { program, unit: M::default(), gids: chars });
        }
        let private = Ps::get(d, n.private).and_then(|c| c.dict().cloned());
        if let (Some(c), Some(p), true) = (&chars, &private, Ps::get(d, n.font_type).and_then(|t| t.whole()) != Some(3)) {
            let key = (Rc::as_ptr(c) as *const u8 as usize, c.v.borrow().len());
            if let Some(Some(p)) = self.fonts.programs.get(&key) {
                return Ok(Source::Program { program: p.clone(), unit: scale(1000.0), gids: None });
            }
            let len_iv = Ps::get(p, n.len_iv).and_then(|v| v.whole()).unwrap_or(4);
            let subrs: Vec<Vec<u8>> = Ps::get(p, n.subrs).and_then(|a| a.arr().cloned()).map(|a| a.to_vec().iter().map(|s| s.str().map(|s| s.to_vec()).unwrap_or_default()).collect()).unwrap_or_default();
            let list: Vec<(Key, Obj)> = c.v.borrow().iter().cloned().collect();
            let glyphs: Vec<(String, Vec<u8>)> = list.iter().filter_map(|(k, v)| if let (Key::Name(k), Val::Str(s)) = (k, &v.v) { Some((escaped(&self.names.text(*k)), s.to_vec())) } else { None }).collect();
            let program = Arc::new(FontProgram::from_file_bytes(type1(len_iv, &subrs, &glyphs)).ok_or(Stop::Error("invalidfont"))?);
            self.fonts.programs.insert(key, Some(program.clone()));
            self.fonts.held.push(Obj::lit(Val::Dict(c.clone())));
            return Ok(Source::Program { program, unit: scale(1000.0), gids: None });
        }
        let by_name = Ps::get(d, n.build_glyph).is_some();
        if by_name || Ps::get(d, n.build_char).is_some() {
            let b = { let k = self.name("FontBBox"); Ps::get(d, k) }.and_then(|b| b.nums()).unwrap_or_default();
            let high = b.iter().fold(0.0f64, |a, b| a.max(b.abs()));
            return Ok(Source::Drawn { dict: d.clone(), by_name, small: if high > 0.0 && high < 20.0 { 1.0 } else { 0.001 } });
        }
        Err(Stop::Error("invalidfont"))
    }

    /// A TrueType font out of its pieces.
    fn truetype(&mut self, d: &Dict, s: &Obj) -> Res<Arc<FontProgram>> {
        let n = self.n;
        let dir = Ps::get(d, n.glyph_dir);
        let key = match &dir {
            Some(Obj { v: Val::Dict(g), .. }) => (Rc::as_ptr(g) as *const u8 as usize, g.v.borrow().len()),
            Some(Obj { v: Val::Arr(g), .. }) => (Rc::as_ptr(&g.data) as *const u8 as usize, g.to_vec().iter().filter(|o| o.str().is_some()).count()),
            _ => (s.place(), 0),
        };
        if let Some(Some(p)) = self.fonts.programs.get(&key) {
            return Ok(p.clone());
        }
        let list = s.arr().ok_or(TYPE)?.to_vec();
        let mut data = Vec::new();
        for p in &list {
            let mut p = p.str().ok_or(TYPE)?.to_vec();
            // Pieces are of even length; some have one byte more.
            if p.len() % 2 == 1 {
                p.pop();
            }
            data.extend(p);
        }
        if let Some(g) = &dir {
            let mut glyphs: Vec<(usize, Vec<u8>)> = match &g.v {
                Val::Dict(g) => g.v.borrow().iter().filter_map(|(k, v)| if let (Key::Int(k), Some(s)) = (k, v.str()) { Some((*k as usize, s.to_vec())) } else { None }).collect(),
                Val::Arr(g) => g.to_vec().iter().enumerate().filter_map(|(i, v)| Some((i, v.str()?.to_vec()))).collect(),
                _ => Vec::new(),
            };
            glyphs.sort();
            // Widths may come before each glyph.
            let k = self.name("MetricsCount");
            let before = Ps::get(d, k).and_then(|m| m.whole()).unwrap_or(0).clamp(0, 4) as usize * 2;
            let mut t = tables(&data);
            let count = t.iter().find(|t| &t.0 == b"maxp").and_then(|t| t.1.get(4..6)).map_or(0, |b| u16::from_be_bytes([b[0], b[1]]) as usize).max(glyphs.last().map_or(0, |g| g.0 + 1)).min(65535);
            let (mut glyf, mut loca, mut hmtx) = (Vec::new(), Vec::with_capacity(4 * count + 4), vec![0u8; 4 * count]);
            let mut i = 0;
            for g in 0..count {
                loca.extend((glyf.len() as u32).to_be_bytes());
                if glyphs.get(i).is_some_and(|x| x.0 == g) {
                    let b = &glyphs[i].1;
                    if before >= 4 && b.len() >= before {
                        hmtx[4 * g..4 * g + 4].copy_from_slice(&b[before - 4..before]);
                    }
                    glyf.extend_from_slice(b.get(before..).unwrap_or(&[]));
                    glyf.resize(glyf.len().next_multiple_of(4), 0);
                    i += 1;
                }
            }
            loca.extend((glyf.len() as u32).to_be_bytes());
            let own = t.iter().any(|t| &t.0 == b"hmtx" && !t.1.is_empty());
            t.retain(|t| !matches!(&t.0, b"glyf" | b"loca" | b"gdir") && (own || &t.0 != b"hmtx"));
            t.push((*b"glyf", glyf));
            t.push((*b"loca", loca));
            if !own {
                t.push((*b"hmtx", hmtx));
            }
            for (tag, d) in &mut t {
                match &*tag {
                    b"head" if d.len() >= 52 => d[50..52].copy_from_slice(&[0, 1]),
                    b"hhea" if d.len() >= 36 && !own => d[34..36].copy_from_slice(&(count as u16).to_be_bytes()),
                    b"maxp" if d.len() >= 6 => d[4..6].copy_from_slice(&(count as u16).to_be_bytes()),
                    _ => {}
                }
            }
            data = sfnt(t);
        }
        let p = Arc::new(FontProgram::from_file_bytes(data).ok_or(Stop::Error("invalidfont"))?);
        self.fonts.programs.insert(key, Some(p.clone()));
        self.fonts.held.push(dir.unwrap_or(s.clone()));
        Ok(p)
    }

    fn cid_font(&mut self, d: &Dict, matrix: M) -> Res<Kind> {
        let n = self.n;
        let name = Ps::get(d, n.cid_name).or(Ps::get(d, n.font_name)).and_then(|v| if let Val::Name(v) = v.v { Some(self.names.text(v)) } else { None }).map_or(String::new(), |t| String::from_utf8_lossy(&t).into_owned());
        let simple = |program: Arc<FontProgram>, unit: M, matrix: M| Simple { key: Arc::as_ptr(&program) as *const u8 as usize, source: Source::Program { program, unit, gids: None }, matrix, encoding: None, metrics: None, name: name.clone() };
        if let Some(i) = Ps::get(d, n.cff).and_then(|v| v.whole()) {
            let program = self.fonts.given.get(i as usize).cloned().ok_or(Stop::Error("invalidfont"))?;
            let unit = of_matrix(&program).back().unwrap_or(scale(1000.0));
            let p = program.clone();
            let of = move |cid: u32| (0, match &*p {
                FontProgram::Cff(c) if c.is_cid() => c.gid_for_cid(cid as u16).map(|g| g as u32),
                _ => Some(cid),
            });
            return Ok(Kind::Cid { parts: vec![simple(program, unit, M::default())], of: Rc::new(of), matrix });
        }
        if let Some(s) = Ps::get(d, n.sfnts) {
            let program = self.truetype(d, &s)?;
            let map = Ps::get(d, n.cid_map);
            let k = self.name("GDBytes");
            let wide = Ps::get(d, k).and_then(|g| g.whole()).unwrap_or(2).clamp(1, 4) as usize;
            let of: Rc<dyn Fn(u32) -> (usize, Option<u32>)> = match map.map(|m| m.v) {
                Some(Val::Int(by)) => Rc::new(move |cid| (0, u32::try_from(cid as i64 + by).ok())),
                Some(Val::Str(t)) => {
                    let t = t.to_vec();
                    Rc::new(move |cid| (0, t.get(cid as usize * wide..(cid as usize + 1) * wide).map(|b| b.iter().fold(0, |v, b| v << 8 | *b as u32))))
                }
                Some(Val::Arr(a)) => {
                    let t: Vec<u8> = a.to_vec().iter().flat_map(|s| s.str().map(|s| s.to_vec()).unwrap_or_default()).collect();
                    Rc::new(move |cid| (0, t.get(cid as usize * wide..(cid as usize + 1) * wide).map(|b| b.iter().fold(0, |v, b| v << 8 | *b as u32))))
                }
                Some(Val::Dict(m)) => {
                    let m: HashMap<i64, u32> = m.v.borrow().iter().filter_map(|(k, v)| if let Key::Int(k) = k { Some((*k, v.whole()? as u32)) } else { None }).collect();
                    Rc::new(move |cid| (0, m.get(&(cid as i64)).copied()))
                }
                _ => Rc::new(|cid| (0, Some(cid))),
            };
            return Ok(Kind::Cid { parts: vec![simple(program, M::default(), M::default())], of, matrix });
        }
        // Glyphs in one piece of data, with tables of where they are.
        let get = |s: &mut Ps, d: &Dict, k: &str| s.value(d, k).and_then(|v| v.whole()).unwrap_or(0).max(0) as usize;
        let data = match self.value(d, "GlyphData").map(|g| g.v) {
            Some(Val::Str(s)) => s.to_vec(),
            Some(Val::Arr(a)) => a.to_vec().iter().flat_map(|s| s.str().map(|s| s.to_vec()).unwrap_or_default()).collect(),
            _ => return Err(Stop::Error("invalidfont")),
        };
        let (at, fd, gd, count) = (get(self, d, "CIDMapOffset"), get(self, d, "FDBytes"), get(self, d, "GDBytes"), get(self, d, "CIDCount").min(65535));
        let list = self.value(d, "FDArray").and_then(|a| a.arr().cloned()).ok_or(Stop::Error("invalidfont"))?.to_vec();
        let read = |p: usize, n: usize| data.get(p..p + n).map_or(0, |b| b.iter().fold(0usize, |v, b| v << 8 | *b as usize));
        let mut glyphs: Vec<Vec<(String, Vec<u8>)>> = vec![Vec::new(); list.len()];
        let mut where_: HashMap<u32, usize> = HashMap::new();
        for cid in 0..count {
            let p = at + cid * (fd + gd);
            let (f, from, to) = (read(p, fd), read(p + fd, gd), read(p + fd + gd + fd, gd));
            if to > from && f < list.len() {
                if let Some(g) = data.get(from..to) {
                    glyphs[f].push((format!("c{cid}"), g.to_vec()));
                    where_.insert(cid as u32, f);
                }
            }
        }
        let mut parts = Vec::new();
        for (f, g) in list.iter().zip(glyphs) {
            let f = f.dict().cloned().ok_or(TYPE)?;
            let p = Ps::get(&f, n.private).and_then(|p| p.dict().cloned()).ok_or(Stop::Error("invalidfont"))?;
            let (at, num, size) = (get(self, &p, "SubrMapOffset"), get(self, &p, "SubrCount").min(65535), get(self, &p, "SDBytes"));
            let subrs: Vec<Vec<u8>> = (0..num).map(|i| data.get(read(at + i * size, size)..read(at + (i + 1) * size, size)).unwrap_or(&[]).to_vec()).collect();
            let len_iv = Ps::get(&p, n.len_iv).and_then(|v| v.whole()).unwrap_or(4);
            let m = self.matrix(&f).unwrap_or(scale(0.001));
            let program = Arc::new(FontProgram::from_file_bytes(type1(len_iv, &subrs, &g)).ok_or(Stop::Error("invalidfont"))?);
            parts.push(simple(program, scale(1000.0), m));
        }
        let programs: Vec<Arc<FontProgram>> = parts.iter().filter_map(|p| if let Source::Program { program, .. } = &p.source { Some(program.clone()) } else { None }).collect();
        let of = move |cid: u32| {
            let f = where_.get(&cid).copied().unwrap_or(0);
            (f, programs.get(f).and_then(|p| p.gid_for_name(&format!("c{cid}"))))
        };
        Ok(Kind::Cid { parts, of: Rc::new(of), matrix })
    }

    fn chars(&mut self, d: &Dict) -> Rc<Chars> {
        let mut c = Chars { ranges: Vec::new(), codes: Vec::new(), system: None };
        if let Some(v) = self.value(d, ".ranges").and_then(|v| v.nums()) {
            c.ranges = v.chunks_exact(5).map(|v| (v[0] as u32, v[1] as u32, v[2] as u32, v[3] as usize, v[4] as usize)).collect();
        }
        if let Some(v) = self.value(d, ".codes").and_then(|v| v.nums()) {
            c.codes = v.chunks_exact(3).map(|v| (v[0] as u32, v[1] as u32, v[2] as usize)).collect();
        }
        if let Some(Val::Name(n)) = self.value(d, ".system").map(|v| v.v) {
            let t = self.names.text(n);
            let t = String::from_utf8_lossy(&t).into_owned();
            c.system = match t.as_str() {
                "Identity-H" => Some(Arc::new(CMap::identity(true, false))),
                "Identity-V" => Some(Arc::new(CMap::identity(true, true))),
                t => crate::font::cmap::load_system_cmap(t),
            };
        }
        Rc::new(c)
    }

    /// The glyphs that a text stands for.
    fn glyphs(&mut self, f: &Rc<Font>, t: &[u8], out: &mut Vec<Glyph>) -> Res {
        match &f.kind {
            Kind::Simple(s) => {
                for c in t {
                    let name = s.encoding.as_ref().and_then(|e| e.get(*c as usize)).and_then(|n| if let Val::Name(n) = n.v { Some(n) } else { None }).unwrap_or(self.n.notdef);
                    let g = self.glyph(s, name, Some(*c), &M::default())?;
                    out.push(Glyph { char: *c as u32, ..g });
                }
            }
            Kind::Composite { map, encoding, parts, matrix, esc, subs, cmap } => {
                let mut i = 0;
                let mut now = 0usize;
                while i < t.len() {
                    // Which font, and what is left for it.
                    let byte = |i: usize| t.get(i).copied().unwrap_or(0);
                    let (which, rest, n): (usize, Vec<u8>, usize) = match map {
                        2 => (byte(i) as usize, vec![byte(i + 1)], 2),
                        3 => {
                            if byte(i) == *esc {
                                now = byte(i + 1) as usize;
                                i += 2;
                                continue;
                            }
                            (now, vec![byte(i)], 1)
                        }
                        4 => ((byte(i) >> 7) as usize, vec![byte(i) & 127], 1),
                        5 => {
                            let v = (byte(i) as usize) << 8 | byte(i + 1) as usize;
                            (v >> 7, vec![(v & 127) as u8], 2)
                        }
                        6 => {
                            // Sizes of the ranges one after another.
                            let w = subs.first().copied().unwrap_or(0) as usize + 1;
                            let v = t.get(i..i + w).map_or(0, |b| b.iter().fold(0usize, |v, b| v << 8 | *b as usize));
                            let (mut k, mut from) = (0, 0);
                            for s in subs.get(1..).unwrap_or(&[]).chunks(w) {
                                let size = s.iter().fold(0usize, |v, b| v << 8 | *b as usize);
                                if v < from + size {
                                    break;
                                }
                                from += size;
                                k += 1;
                            }
                            (k, vec![(v - from.min(v)) as u8], w)
                        }
                        9 if cmap.is_some() => {
                            let c = cmap.as_ref().unwrap();
                            let (code, n, cid, font) = c.next(&t[i..]);
                            let p = parts.get(font).or(parts.first()).ok_or(RANGE)?.clone();
                            self.cid(&p, cid, code, matrix, out)?;
                            i += n;
                            continue;
                        }
                        _ => (0, t[i..].to_vec(), t.len() - i),
                    };
                    i += n;
                    let k = encoding.get(which).copied().unwrap_or(which as i64);
                    let Some(p) = usize::try_from(k).ok().and_then(|k| parts.get(k)).cloned() else { continue };
                    let from = out.len();
                    self.glyphs(&p, &rest, out)?;
                    for g in &mut out[from..] {
                        g.m = g.m.then(matrix);
                        g.on = matrix.way(g.on);
                        g.outline = g.outline.take().map(|(p, i, m)| (p, i, m.then(matrix)));
                    }
                }
            }
            Kind::Cid { .. } => {
                for c in t.chunks(2) {
                    let cid = c.iter().fold(0, |v, b| v << 8 | *b as u32);
                    self.cid(f, cid, cid, &M::default(), out)?;
                }
            }
        }
        Ok(())
    }

    fn cid(&mut self, f: &Rc<Font>, cid: u32, code: u32, then: &M, out: &mut Vec<Glyph>) -> Res {
        match &f.kind {
            Kind::Cid { parts, of, matrix } => {
                let (k, gid) = of(cid);
                let Some(s) = parts.get(k) else { return Ok(()) };
                let Source::Program { program, unit, .. } = &s.source else { return Ok(()) };
                let m = s.matrix.then(matrix).then(then);
                out.push(Glyph { char: code, ..self.placed(s.key, &s.name, program, unit, gid.unwrap_or(0), &m, String::new()) });
                Ok(())
            }
            // A simple font by its codes.
            Kind::Simple(s) => {
                let name = s.encoding.as_ref().and_then(|e| e.get(cid as usize)).and_then(|n| if let Val::Name(n) = n.v { Some(n) } else { None }).unwrap_or(self.n.notdef);
                let g = self.glyph(s, name, Some(cid as u8), then)?;
                out.push(Glyph { char: code, ..g });
                Ok(())
            }
            Kind::Composite { .. } => self.glyphs(f, &[(cid >> 8) as u8, cid as u8], out),
        }
    }

    /// A glyph of a font by its name; `code` is what stood in the text.
    fn glyph(&mut self, s: &Simple, name: Name, code: Option<u8>, then: &M) -> Res<Glyph> {
        let m = s.matrix.then(then);
        let mut g = match &s.source {
            Source::Program { program, unit, gids } => {
                let text = self.names.text(name);
                let t = escaped(&text);
                let gid = match gids {
                    Some(d) => Ps::get(d, name).or_else(|| Ps::get(d, self.n.notdef)).and_then(|g| g.whole()).map(|g| g.max(0) as u32),
                    None => find(program, &t),
                };
                let unicode = meaning(&t, code);
                self.placed(s.key, &s.name, program, unit, gid.unwrap_or(0), &m, unicode)
            }
            Source::Drawn { dict, by_name, small } => {
                let key = if *by_name { (0, name) } else { (code.unwrap_or(0), name) };
                let i = self.drawn_font(s.key, *small);
                let f = &self.fonts.drawn[i];
                let (c, wide) = match f.by.get(&key) {
                    Some(c) => (*c, f.glyphs[*c as usize].as_ref().map_or(0.0, |g| g.1)),
                    None => self.draw_glyph(i, dict, *by_name, name, code.unwrap_or(0), key)?,
                };
                // The font may have had to be a new one.
                let i = self.fonts.drawn.iter().rposition(|f| f.key == s.key && f.by.contains_key(&key)).unwrap_or(i);
                let t = scale(1.0 / small).then(&m);
                Glyph { font: ('D', self.fonts.drawn[i].id), code: c as u16, wide: wide * small, m: t, on: m.way((wide, 0.0)), char: 0, outline: None }
            }
        };
        if let Some(d) = &s.metrics {
            // Widths of its own.
            if let Some(v) = Ps::get(d, name) {
                let w = match &v.v {
                    Val::Arr(_) => v.nums().map(|n| match n.len() { 4 => (n[2], n[3]), 2 => (n[1], 0.0), _ => (0.0, 0.0) }),
                    _ => v.num().map(|w| (w, 0.0)),
                };
                if let Some(w) = w {
                    g.on = m.way(w);
                }
            }
        }
        Ok(g)
    }

    #[allow(clippy::too_many_arguments)]
    fn placed(&mut self, key: usize, name: &str, program: &Arc<FontProgram>, unit: &M, gid: u32, m: &M, unicode: String) -> Glyph {
        let i = match self.fonts.out.iter().position(|f| f.key == key && f.gids.len() < 60_000) {
            Some(i) => i,
            None => {
                let id = self.pdf.alloc();
                // The first glyph is the one for what is missing.
                self.fonts.out.push(Out { id, key, name: name.to_string(), program: program.clone(), gids: vec![Some(0)], by: HashMap::from([(0, 0)]), unicode: vec![String::new()] });
                self.fonts.out.len() - 1
            }
        };
        let f = &mut self.fonts.out[i];
        let code = match f.by.get(&gid) {
            Some(c) => *c,
            None => {
                let c = f.gids.len() as u16;
                f.gids.push(Some(gid));
                f.unicode.push(String::new());
                f.by.insert(gid, c);
                c
            }
        };
        if f.unicode[code as usize].is_empty() {
            f.unicode[code as usize] = unicode;
        }
        let p = of_matrix(program);
        let wide = p.way((program.advance(gid).unwrap_or(0.0) as f64, 0.0)).0;
        let t = unit.then(m);
        Glyph { font: ('F', f.id), code, wide, on: t.way((wide, 0.0)), m: t, char: 0, outline: Some((program.clone(), gid, p.then(&t))) }
    }

    fn drawn_font(&mut self, key: usize, small: f64) -> usize {
        match self.fonts.drawn.iter().rposition(|f| f.key == key) {
            Some(i) => i,
            None => {
                let id = self.pdf.alloc();
                self.fonts.drawn.push(Drawn { id, key, small, glyphs: vec![None; 256], by: HashMap::new(), used: Canvas::default() });
                self.fonts.drawn.len() - 1
            }
        }
    }

    /// Runs the procedure for a glyph and keeps what it draws.
    fn draw_glyph(&mut self, i: usize, dict: &Dict, by_name: bool, name: Name, code: u8, key: (u8, Name)) -> Res<(u8, f64)> {
        let n = self.n;
        let (k, o) = if by_name { (n.build_glyph, Obj::name(name)) } else { (n.build_char, Obj::int(code as i64)) };
        let p = Ps::get(dict, k).ok_or(UNDEFINED)?;
        let depth = self.st.len();
        let d = dict.clone();
        let canvas = self.drawn(false, M::default(), |s| {
            s.push(Obj::lit(Val::Dict(d)))?;
            s.push(o)?;
            // What it leaves unfinished stays in the glyph.
            let dicts = s.dicts.len();
            let r = s.call(&p);
            s.dicts.truncate(dicts);
            r
        });
        self.st.truncate(depth);
        let canvas = match canvas {
            Ok(c) => c,
            Err(Stop::Quit) => return Err(Stop::Quit),
            Err(_) => Default::default(),
        };
        let (w, b) = canvas.glyph.unwrap_or(((0.0, 0.0), None));
        let mut out = match b {
            Some(b) => format!("{} 0 {} d1\n", nums(&[w.0]), nums(&b)),
            None => format!("{} 0 d0\n", nums(&[w.0])),
        }.into_bytes();
        out.extend(&canvas.out);
        let id = self.pdf.alloc();
        self.pdf.set_stream(id, "", &out, true);
        let text = escaped(&self.names.text(name));
        let unicode = meaning(&text, Some(code));
        let free = |f: &Drawn, c: u8| f.glyphs[c as usize].is_none();
        let mut i = i;
        let c = if free(&self.fonts.drawn[i], code) { Some(code) } else { (1..=255).find(|c| free(&self.fonts.drawn[i], *c)) };
        let c = match c {
            Some(c) => c,
            None => {
                let (key, small) = (self.fonts.drawn[i].key, self.fonts.drawn[i].small);
                let id = self.pdf.alloc();
                self.fonts.drawn.push(Drawn { id, key, small, glyphs: vec![None; 256], by: HashMap::new(), used: Canvas::default() });
                i = self.fonts.drawn.len() - 1;
                code
            }
        };
        let f = &mut self.fonts.drawn[i];
        f.glyphs[c as usize] = Some((id, w.0, unicode));
        f.by.insert(key, c);
        f.used.used.extend(canvas.used);
        Ok((c, w.0))
    }

    /// Shows text; `more` is added to each width, `space` to that of one
    /// character, `own` are widths of their own.
    fn show(&mut self, t: &[u8], more: Pt, space: Option<(u32, Pt)>, own: Option<Vec<Pt>>) -> Res {
        let d = self.gs.font.clone().ok_or(Stop::Error("invalidfont"))?;
        let f = self.font(&d, 0)?;
        let mut g = Vec::new();
        self.glyphs(&f, t, &mut g)?;
        self.put_glyphs(g, more, space, own)
    }

    fn put_glyphs(&mut self, g: Vec<Glyph>, more: Pt, space: Option<(u32, Pt)>, own: Option<Vec<Pt>>) -> Res {
        let mut at = self.gs.at.ok_or(Stop::Error("nocurrentpoint"))?;
        let mut line: Vec<(Glyph, Pt)> = Vec::with_capacity(g.len());
        for (i, g) in g.iter().enumerate() {
            line.push((g.clone(), at));
            let mut on = match &own {
                Some(v) => v.get(i).copied().unwrap_or_default(),
                None => (g.on.0 + more.0, g.on.1 + more.1),
            };
            if let Some((_, s)) = space.filter(|s| s.0 == g.char) {
                on = (on.0 + s.0, on.1 + s.1);
            }
            let w = self.gs.ctm.way(on);
            at = (at.0 + w.0, at.1 + w.1);
        }
        self.write_text(&line)?;
        self.move_to(at);
        Ok(())
    }

    fn write_text(&mut self, line: &[(Glyph, Pt)]) -> Res {
        if line.is_empty() {
            return Ok(());
        }
        self.ready(false)?;
        // Drawn glyphs may have lines too.
        if line.iter().any(|g| g.0.font.0 == 'D') {
            self.ready(true)?;
        }
        let ctm = self.gs.ctm;
        let ctm = M([ctm.0[0], ctm.0[1], ctm.0[2], ctm.0[3], 0.0, 0.0]);
        let mut out = b"BT\n".to_vec();
        let mut i = 0;
        let mut font = (' ', 0, 0.0);
        while i < line.len() {
            let (g, from) = &line[i];
            // Text space as it lies on the page, without its size.
            let l = g.m.then(&ctm).0;
            let size = l[2].hypot(l[3]).max(1e-9);
            if !size.is_finite() || l[0] * l[3] - l[1] * l[2] == 0.0 {
                i += 1;
                continue;
            }
            let size = (size * 1e4).round().max(1.0) / 1e4;
            let m = M([l[0] / size, l[1] / size, l[2] / size, l[3] / size, from.0, from.1]);
            let Some(back) = M([l[0], l[1], l[2], l[3], 0.0, 0.0]).back() else {
                i += 1;
                continue;
            };
            let n = format!("{}{}", g.font.0, g.font.1);
            if font != (g.font.0, g.font.1, size) {
                out.extend(format!("/{n} {} Tf\n", nums(&[size])).bytes());
                font = (g.font.0, g.font.1, size);
                self.now().used.insert(("Font", n), format!("{} 0 R", g.font.1));
            }
            for (k, v) in m.0.iter().enumerate() {
                num(&mut out, *v, if k < 4 { 5 } else { 3 });
                out.push(b' ');
            }
            out.extend(b"Tm [");
            let two = g.font.0 == 'F';
            let mut x = 0.0;
            let mut open = false;
            let open_text = |out: &mut Vec<u8>, open: &mut bool| {
                if !*open {
                    out.push(if two { b'<' } else { b'(' });
                    *open = true;
                }
            };
            let close_text = |out: &mut Vec<u8>, open: &mut bool| {
                if *open {
                    out.push(if two { b'>' } else { b')' });
                    *open = false;
                }
            };
            while let Some((h, p)) = line.get(i) {
                let l2 = h.m.then(&ctm).0;
                if h.font != g.font || (0..4).any(|k| (l2[k] - l[k]).abs() > 1e-6 * size) {
                    break;
                }
                let q = back.way((p.0 - from.0, p.1 - from.1));
                if q.1.abs() > 2e-4 {
                    break;
                }
                let d = (x - q.0) * 1000.0;
                if d.abs() >= 0.5 {
                    close_text(&mut out, &mut open);
                    num(&mut out, d, 1);
                    x = q.0;
                }
                open_text(&mut out, &mut open);
                if two {
                    out.extend(format!("{:04X}", h.code).bytes());
                } else {
                    let c = h.code as u8;
                    match c {
                        b'(' | b')' | b'\\' => out.extend([b'\\', c]),
                        b'\r' => out.extend(b"\\r"),
                        b'\n' => out.extend(b"\\n"),
                        c => out.push(c),
                    }
                }
                x += h.wide;
                i += 1;
            }
            close_text(&mut out, &mut open);
            out.extend(b"] TJ\n");
        }
        out.extend(b"ET\n");
        self.now().out.extend(out);
        Ok(())
    }

    /// The size of a text.
    fn extent(&mut self, t: &[u8]) -> Res<Pt> {
        let d = self.gs.font.clone().ok_or(Stop::Error("invalidfont"))?;
        let f = self.font(&d, 0)?;
        let mut g = Vec::new();
        self.glyphs(&f, t, &mut g)?;
        Ok(g.iter().fold((0.0, 0.0), |a, g| (a.0 + g.on.0, a.1 + g.on.1)))
    }

    /// Adds the outlines of a text to the path.
    fn char_path(&mut self, g: Vec<Glyph>) -> Res {
        let mut at = self.gs.at.ok_or(Stop::Error("nocurrentpoint"))?;
        let ctm = self.gs.ctm;
        for g in g {
            if let Some((p, gid, m)) = &g.outline {
                let l = m.then(&M([ctm.0[0], ctm.0[1], ctm.0[2], ctm.0[3], at.0, at.1]));
                if let Some(Seg::Move(_)) = self.gs.path.last() {
                    self.gs.path.pop();
                }
                let mut pen = Pen { m: l, at: (0.0, 0.0), out: &mut self.gs.path };
                p.glyph_outline(*gid, &mut pen);
            }
            let w = ctm.way(g.on);
            at = (at.0 + w.0, at.1 + w.1);
        }
        self.move_to(at);
        Ok(())
    }

    /// A font of the computer for a name.
    fn standard_font(&mut self, name: &[u8]) -> Res<Dict> {
        if let Some(d) = self.fonts.standard.get(name) {
            return Ok(d.clone());
        }
        let t = String::from_utf8_lossy(name).into_owned();
        let key = fontsub::classify(&t, 0, None, 0.0);
        let program = fontsub::load(key).ok_or(Stop::Error("invalidfont"))?;
        let keep = std::mem::replace(&mut self.level, 0);
        let d = self.dict();
        let i = self.fonts.given.len();
        self.fonts.given.push(program.clone());
        let n = self.n;
        let font_name = self.names.get(name);
        let encoding = match key.family {
            fontsub::Family::Symbol => "SymbolEncoding",
            fontsub::Family::Dingbats => "ZapfDingbatsEncoding",
            _ => "StandardEncoding",
        };
        let table = crate::font::encodings::by_name(encoding.as_bytes()).unwrap();
        let enc: Vec<Obj> = table.iter().map(|t| Obj::name(self.names.get(t.unwrap_or(".notdef").as_bytes()))).collect();
        // The names of its glyphs, for those who look whether one is there.
        let chars = self.dict();
        let list: Vec<String> = match &*program {
            FontProgram::Sfnt(f) | FontProgram::OpenTypeCff(f, _) => (0..f.num_glyphs().min(3000)).map(|g| f.glyph_name(g).unwrap_or_default()).collect(),
            FontProgram::Cff(f) => (0..f.num_glyphs().min(3000)).map(|g| f.glyph_name(g).unwrap_or_default().to_string()).collect(),
            FontProgram::Type1(f) => f.font.glyph_names(),
        };
        for (k, t) in list.iter().enumerate().filter(|t| !t.1.is_empty()) {
            let t = self.names.get(t.as_bytes());
            chars.v.borrow_mut().put(Key::Name(t), Obj::int(k as i64));
        }
        let enc = if encoding == "StandardEncoding" { let k = self.name("StandardEncoding"); Ps::get(&self.system, k).unwrap() } else { self.array(enc) };
        let matrix = self.nums(&[0.001, 0.0, 0.0, 0.001, 0.0, 0.0]);
        let bbox = self.nums(&[-168.0, -218.0, 1000.0, 898.0]);
        let private = self.dict();
        {
            let mut m = d.v.borrow_mut();
            m.put(Key::Name(n.font_type), Obj::int(1));
            m.put(Key::Name(n.font_name), Obj::name(font_name));
            m.put(Key::Name(n.font_matrix), matrix);
            m.put(Key::Name(n.encoding), enc);
            m.put(Key::Name(n.char_strings), Obj::lit(Val::Dict(chars)));
            m.put(Key::Name(n.private), Obj::lit(Val::Dict(private)));
            m.put(Key::Name(n.paint_type), Obj::int(0));
            m.put(Key::Name(n.cff), Obj::int(i as i64));
            m.put(Key::Name(n.fid), Obj::int(-(i as i64) - 1));
        }
        let (k, info) = (self.name("FontBBox"), self.name("FontInfo"));
        let v = self.dict();
        d.v.borrow_mut().put(Key::Name(k), bbox);
        d.v.borrow_mut().put(Key::Name(info), Obj::lit(Val::Dict(v)));
        self.level = keep;
        self.fonts.standard.insert(name.to_vec(), d.clone());
        Ok(d)
    }

    /// Defines the fonts of a set in the compact format.
    fn font_set(&mut self, data: &[u8]) -> Res {
        let Some(program) = FontProgram::from_file_bytes(data.to_vec()) else { return Err(Stop::Error("invalidfont")) };
        let FontProgram::Cff(c) = &program else { return Err(Stop::Error("invalidfont")) };
        let n = self.n;
        let matrix = self.nums(&c.font_matrix().map(|v| v as f64));
        // The name of the first font, as the data has it.
        let name = cff_name(data).unwrap_or_default();
        let cid = c.is_cid();
        let k = self.names.get(name.as_bytes());
        let d = self.dict();
        let i = self.fonts.given.len();
        self.put(&d, Key::Name(n.font_matrix), matrix);
        self.put(&d, Key::Name(n.cff), Obj::int(i as i64));
        if cid {
            self.put(&d, Key::Name(n.cid_type), Obj::int(0));
            self.put(&d, Key::Name(n.cid_name), Obj::name(k));
            self.put(&d, Key::Name(n.font_type), Obj::int(9));
        } else {
            let enc: Vec<Obj> = c.encoding().iter().map(|g| g.and_then(|g| c.glyph_name(g)).unwrap_or(".notdef").to_string()).collect::<Vec<_>>().iter().map(|t| Obj::name(self.names.get(t.as_bytes()))).collect();
            let chars = self.dict();
            for g in 0..c.num_glyphs() {
                if let Some(t) = c.glyph_name(g) {
                    let t = self.names.get(t.as_bytes());
                    chars.v.borrow_mut().put(Key::Name(t), Obj::int(g as i64));
                }
            }
            let enc = self.array(enc);
            self.put(&d, Key::Name(n.font_type), Obj::int(2));
            self.put(&d, Key::Name(n.font_name), Obj::name(k));
            self.put(&d, Key::Name(n.encoding), enc);
            self.put(&d, Key::Name(n.char_strings), Obj::lit(Val::Dict(chars)));
        }
        self.fonts.given.push(Arc::new(program));
        let o = Obj::lit(Val::Dict(d));
        if cid {
            let kind = self.name("CIDFont");
            let all = self.category(kind);
            self.put(&all, Key::Name(k), o);
            return Ok(());
        }
        self.push(Obj::name(k))?;
        self.push(o)?;
        define_font(self)?;
        self.pop().map(drop)
    }
}

fn cff_name(d: &[u8]) -> Option<String> {
    let at = *d.get(2)? as usize;
    let n = u16::from_be_bytes([*d.get(at)?, *d.get(at + 1)?]) as usize;
    let size = *d.get(at + 2)? as usize;
    let get = |i: usize| d.get(at + 3 + i * size..at + 3 + (i + 1) * size).map(|b| b.iter().fold(0usize, |v, b| v << 8 | *b as usize));
    let base = at + 2 + (n + 1) * size;
    Some(String::from_utf8_lossy(d.get(base + get(0)?..base + get(1)?)?).into_owned())
}

impl Chars {
    /// The next code: what it is, its bytes, its glyph and the font for it.
    fn next(&self, t: &[u8]) -> (u32, usize, u32, usize) {
        let value = |n: usize| t.iter().take(n).fold(0u32, |v, b| v << 8 | *b as u32);
        // The shortest code that lies in one of the ranges for codes.
        for n in 1..=4.min(t.len()) {
            let v = value(n);
            let inside = self.codes.iter().any(|(lo, hi, k)| *k == n && (0..n).all(|i| { let s = 8 * i; let b = v >> s & 255; b >= lo >> s & 255 && b <= hi >> s & 255 }));
            if inside || (self.codes.is_empty() && self.system.is_none() && n == 2) {
                if let Some(r) = self.ranges.iter().rev().find(|r| r.3 == n && v >= r.0 && v <= r.1) {
                    return (v, n, r.2 + v - r.0, r.4);
                }
                if self.system.is_none() {
                    return (v, n, if self.ranges.is_empty() { v } else { 0 }, 0);
                }
            }
        }
        if let Some(m) = &self.system {
            let (c, n) = m.next_code(t);
            return (c, n.max(1), m.code_to_cid(c, n).unwrap_or(0), 0);
        }
        (value(1), 1, 0, 0)
    }
}

/// A glyph's name without what could end it.
fn escaped(n: &[u8]) -> String {
    n.iter().map(|c| if c.is_ascii_graphic() && !b"()<>[]{}/%".contains(c) { *c as char } else { '_' }).collect()
}

fn find(p: &FontProgram, name: &str) -> Option<u32> {
    p.gid_for_name(name).or_else(|| {
        // By the character that the name stands for.
        let c = crate::font::glyphlist::name_to_unicode(name)?;
        let c = c.chars().next()?;
        match p {
            FontProgram::Sfnt(s) | FontProgram::OpenTypeCff(s, _) => s.lookup_unicode(c as u32).map(|g| g as u32),
            _ => None,
        }
    })
}

/// What a glyph stands for.
fn meaning(name: &str, code: Option<u8>) -> String {
    if name == ".notdef" {
        return String::new();
    }
    if let Some(c) = crate::font::glyphlist::name_to_unicode(name) {
        return c;
    }
    // Names like "G41" or "c65" say nothing; the code often does.
    code.filter(|c| (32..127).contains(c)).map_or(String::new(), |c| (c as char).to_string())
}

pub fn define_font(s: &mut Ps) -> Res {
    let v = s.pop()?;
    let k = s.pop()?;
    let d = v.dict().cloned().ok_or(TYPE)?;
    let key = s.key(&k)?;
    let n = s.n.fid;
    if Ps::get(&d, n).is_none() {
        let id = s.fonts.held.len() as i64 + s.steps as i64;
        s.put(&d, Key::Name(n), Obj::int(id & 0x7FFF_FFFF));
    }
    let all = s.fonts_dict.clone();
    s.put(&all, key, v.clone());
    s.push(v)
}

pub fn find_font(s: &mut Ps) -> Res {
    let k = s.pop()?;
    let key = s.key(&k)?;
    let found = s.fonts_dict.v.borrow().get(key).cloned();
    if let Some(v) = found {
        return s.push(v);
    }
    let Key::Name(n) = key else { return Err(Stop::Error("invalidfont")) };
    // Fonts by number under the name of one, or with a map after it.
    let kind = s.name("CIDFont");
    let cid = s.category(kind);
    let name = s.names.text(n);
    if let Some(v) = Ps::get(&cid, n) {
        return s.push(v);
    }
    if let Some(i) = name.windows(2).position(|w| w == b"--") {
        let (a, b) = (s.names.get(&name[..i]), s.names.get(&name[i + 2..]));
        if let Some(f) = Ps::get(&cid, a) {
            let kind = s.name("CMap");
            if let Some(m) = super::resource(s, kind, &Obj::name(b))? {
                let list = s.array(vec![f]);
                s.push(Obj::name(n))?;
                s.push(m)?;
                s.push(list)?;
                return compose(s);
            }
        }
    }
    let d = s.standard_font(&name)?;
    let o = Obj::lit(Val::Dict(d));
    let all = s.fonts_dict.clone();
    s.put(&all, key, o.clone());
    s.push(o)
}

/// A font of several by a map.
fn compose(s: &mut Ps) -> Res {
    let list = s.pop()?;
    let m = s.pop()?;
    let name = s.pop()?;
    let cmap = match &m.v {
        Val::Dict(_) => m.clone(),
        _ => {
            let kind = s.name("CMap");
            super::resource(s, kind, &m)?.ok_or(Stop::Error("undefinedresource"))?
        }
    };
    let mut fonts = Vec::new();
    for f in list.arr().ok_or(TYPE)?.to_vec() {
        fonts.push(match &f.v {
            Val::Dict(_) => f,
            _ => {
                let kind = s.name("CIDFont");
                match super::resource(s, kind, &f)? {
                    Some(f) => f,
                    None => {
                        s.push(f)?;
                        find_font(s)?;
                        s.pop()?
                    }
                }
            }
        });
    }
    let n = s.n;
    let d = s.dict();
    s.put(&d, Key::Name(n.font_type), Obj::int(0));
    s.put(&d, Key::Name(n.fmap_type), Obj::int(9));
    let m = s.nums(&[1.0, 0.0, 0.0, 1.0, 0.0, 0.0]);
    s.put(&d, Key::Name(n.font_matrix), m);
    let e = s.nums(&(0..fonts.len()).map(|i| i as f64).collect::<Vec<_>>());
    s.put(&d, Key::Name(n.encoding), e);
    let f = s.array(fonts);
    s.put(&d, Key::Name(n.fdep), f);
    s.put(&d, Key::Name(n.cmap), cmap);
    s.put(&d, Key::Name(n.font_name), name.clone());
    s.push(name)?;
    s.push(Obj::lit(Val::Dict(d)))?;
    define_font(s)
}

fn scaled(s: &mut Ps, d: &Dict, m: &M) -> Dict {
    let new = s.dict();
    *new.v.borrow_mut() = d.v.borrow().clone();
    let own = s.matrix(d).unwrap_or(scale(0.001));
    let v = s.nums(&own.then(m).0);
    let k = s.n.font_matrix;
    new.v.borrow_mut().put(Key::Name(k), v);
    new
}

fn ways(s: &mut Ps, x: bool, y: bool) -> Res {
    let v = s.pop()?.nums().ok_or(TYPE)?;
    let t = s.pop_str()?.to_vec();
    let own = match (x, y) {
        (true, true) => v.chunks_exact(2).map(|c| (c[0], c[1])).collect(),
        (true, false) => v.iter().map(|v| (*v, 0.0)).collect(),
        _ => v.iter().map(|v| (0.0, *v)).collect(),
    };
    s.show(&t, (0.0, 0.0), None, Some(own))
}

/// A range of codes in a map that is being made.
fn ranges(s: &mut Ps, key: &str, n: usize, f: impl Fn(&[Obj]) -> Option<Vec<f64>>) -> Res {
    let at = s.st.iter().rposition(|o| matches!(o.v, Val::Mark)).ok_or(Stop::Error("unmatchedmark"))?;
    let v = s.st.split_off(at + 1);
    s.st.pop();
    let d = s.dicts.last().unwrap().clone();
    let mut all = s.value(&d, key).and_then(|v| v.nums()).unwrap_or_default();
    for c in v.chunks_exact(n) {
        all.extend(f(c).unwrap_or_default());
    }
    let a = s.nums(&all);
    s.put_name(&d, key, a);
    Ok(())
}

fn code(o: &Obj) -> Option<(f64, f64)> {
    let t = o.str()?.to_vec();
    Some((t.iter().fold(0u32, |v, b| v << 8 | *b as u32) as f64, t.len() as f64))
}

pub fn operators() -> Vec<(&'static str, super::interp::Action)> {
    vec![
        ("definefont", define_font),
        ("findfont", find_font),
        ("undefinefont", |s| {
            let k = s.pop()?;
            let k = s.key(&k)?;
            let d = s.fonts_dict.clone();
            s.put(&d, k, Obj::null());
            d.v.borrow_mut().remove(k);
            Ok(())
        }),
        ("composefont", compose),
        ("scalefont", |s| {
            let k = s.pop_num()?;
            let d = s.pop_dict()?;
            let n = scaled(s, &d, &scale(k));
            s.push(Obj::lit(Val::Dict(n)))
        }),
        ("makefont", |s| {
            let m = M(s.pop()?.nums().and_then(|v| v.try_into().ok()).ok_or(TYPE)?);
            let d = s.pop_dict()?;
            let n = scaled(s, &d, &m);
            s.push(Obj::lit(Val::Dict(n)))
        }),
        ("setfont", |s| {
            s.gs.font = Some(s.pop_dict()?);
            Ok(())
        }),
        ("currentfont", |s| {
            let d = s.gs.font.clone().ok_or(Stop::Error("invalidfont"))?;
            s.push(Obj::lit(Val::Dict(d)))
        }),
        ("rootfont", |s| {
            let d = s.gs.font.clone().ok_or(Stop::Error("invalidfont"))?;
            s.push(Obj::lit(Val::Dict(d)))
        }),
        ("selectfont", |s| {
            let o = s.pop()?;
            find_font(s)?;
            let d = s.pop_dict()?;
            let m = match o.nums() {
                Some(v) => M(v.try_into().map_err(|_| RANGE)?),
                None => scale(o.num().ok_or(TYPE)?),
            };
            s.gs.font = Some(scaled(s, &d, &m));
            Ok(())
        }),
        ("show", |s| {
            let t = s.pop_str()?.to_vec();
            s.show(&t, (0.0, 0.0), None, None)
        }),
        ("ashow", |s| {
            let t = s.pop_str()?.to_vec();
            let [x, y] = s.pop_nums()?;
            s.show(&t, (x, y), None, None)
        }),
        ("widthshow", |s| {
            let t = s.pop_str()?.to_vec();
            let c = s.pop_int()?;
            let [x, y] = s.pop_nums()?;
            s.show(&t, (0.0, 0.0), Some((c as u32, (x, y))), None)
        }),
        ("awidthshow", |s| {
            let t = s.pop_str()?.to_vec();
            let [a, b] = s.pop_nums()?;
            let c = s.pop_int()?;
            let [x, y] = s.pop_nums()?;
            s.show(&t, (a, b), Some((c as u32, (x, y))), None)
        }),
        ("kshow", |s| {
            let t = s.pop_str()?.to_vec();
            let p = s.pop_proc()?;
            for (i, c) in t.iter().enumerate() {
                s.show(&[*c], (0.0, 0.0), None, None)?;
                if let Some(d) = t.get(i + 1) {
                    s.push(Obj::int(*c as i64))?;
                    s.push(Obj::int(*d as i64))?;
                    s.call_proc(&p)?;
                }
            }
            Ok(())
        }),
        ("cshow", |s| {
            let t = s.pop_str()?.to_vec();
            let p = s.pop_proc()?;
            let d = s.gs.font.clone().ok_or(Stop::Error("invalidfont"))?;
            let f = s.font(&d, 0)?;
            let mut g = Vec::new();
            s.glyphs(&f, &t, &mut g)?;
            for g in g {
                s.push(Obj::int(g.char as i64))?;
                s.push(Obj::real(g.on.0))?;
                s.push(Obj::real(g.on.1))?;
                s.call_proc(&p)?;
            }
            Ok(())
        }),
        ("xshow", |s| ways(s, true, false)),
        ("yshow", |s| ways(s, false, true)),
        ("xyshow", |s| ways(s, true, true)),
        ("glyphshow", |s| {
            let o = s.pop()?;
            let d = s.gs.font.clone().ok_or(Stop::Error("invalidfont"))?;
            let f = s.font(&d, 0)?;
            let mut g = Vec::new();
            match (&f.kind, &o.v) {
                (Kind::Simple(x), Val::Name(n)) => g.push(s.glyph(x, *n, None, &M::default())?),
                (Kind::Simple(x), Val::Str(t)) => {
                    let n = s.names.get(&t.to_vec());
                    g.push(s.glyph(x, n, None, &M::default())?)
                }
                (_, Val::Int(c)) => s.cid(&f, *c as u32, *c as u32, &M::default(), &mut g)?,
                _ => return Err(TYPE),
            }
            s.put_glyphs(g, (0.0, 0.0), None, None)
        }),
        ("stringwidth", |s| {
            let t = s.pop_str()?.to_vec();
            let w = s.extent(&t)?;
            s.push(Obj::real(w.0))?;
            s.push(Obj::real(w.1))
        }),
        ("charpath", |s| {
            let _ = s.pop_bool()?;
            let t = s.pop_str()?.to_vec();
            let d = s.gs.font.clone().ok_or(Stop::Error("invalidfont"))?;
            let f = s.font(&d, 0)?;
            let mut g = Vec::new();
            s.glyphs(&f, &t, &mut g)?;
            s.char_path(g)
        }),
        ("setcachedevice", |s| {
            let v: [f64; 6] = s.pop_nums()?;
            let k = s.now();
            (k.glyph, k.mute) = (Some(((v[0], v[1]), Some([v[2], v[3], v[4], v[5]]))), true);
            Ok(())
        }),
        ("setcachedevice2", |s| {
            let v: [f64; 10] = s.pop_nums()?;
            let k = s.now();
            (k.glyph, k.mute) = (Some(((v[0], v[1]), Some([v[2], v[3], v[4], v[5]]))), true);
            Ok(())
        }),
        ("setcharwidth", |s| {
            let v: [f64; 2] = s.pop_nums()?;
            s.now().glyph = Some(((v[0], v[1]), None));
            Ok(())
        }),
        ("cachestatus", |s| (0..7).try_for_each(|_| s.push(Obj::int(100_000)))),
        ("setcachelimit", |s| s.pop().map(drop)),
        ("setcacheparams", |s| {
            let i = s.st.iter().rposition(|o| matches!(o.v, Val::Mark)).ok_or(Stop::Error("unmatchedmark"))?;
            s.st.truncate(i);
            Ok(())
        }),
        ("currentcacheparams", |s| {
            s.push(Obj::lit(Val::Mark))?;
            (0..3).try_for_each(|_| s.push(Obj::int(1000)))
        }),
        // Maps from codes to glyphs.
        ("begincmap", |_| Ok(())),
        ("endcmap", |_| Ok(())),
        ("usecmap", |s| {
            let o = s.pop()?;
            let kind = s.name("CMap");
            if let Some(m) = super::resource(s, kind, &o)?.and_then(|m| m.dict().cloned()) {
                let d = s.dicts.last().unwrap().clone();
                for k in [".ranges", ".codes", ".system"] {
                    if let Some(v) = s.value(&m, k) {
                        s.put_name(&d, k, v);
                    }
                }
            }
            Ok(())
        }),
        ("usefont", |s| {
            let n = s.pop()?;
            let d = s.dicts.last().unwrap().clone();
            s.put_name(&d, ".font", n);
            Ok(())
        }),
        ("begincodespacerange", begin_part),
        ("endcodespacerange", |s| ranges(s, ".codes", 2, |c| {
            let (a, b) = (code(&c[0])?, code(&c[1])?);
            Some(vec![a.0, b.0, a.1])
        })),
        ("begincidrange", begin_part),
        ("endcidrange", |s| {
            let font = font_now(s);
            ranges(s, ".ranges", 3, move |c| {
                let (a, b) = (code(&c[0])?, code(&c[1])?);
                Some(vec![a.0, b.0, c[2].num()?, a.1, font])
            })
        }),
        ("begincidchar", begin_part),
        ("endcidchar", |s| {
            let font = font_now(s);
            ranges(s, ".ranges", 2, move |c| {
                let a = code(&c[0])?;
                Some(vec![a.0, a.0, c[1].num()?, a.1, font])
            })
        }),
        ("beginbfrange", begin_part),
        ("endbfrange", |s| ranges(s, ".ranges", 3, |_| None)),
        ("beginbfchar", begin_part),
        ("endbfchar", |s| {
            let font = font_now(s);
            ranges(s, ".ranges", 2, move |c| {
                let a = code(&c[0])?;
                Some(vec![a.0, a.0, c[1].num()?, a.1, font])
            })
        }),
        ("beginnotdefrange", begin_part),
        ("endnotdefrange", |s| ranges(s, ".none", 3, |_| None)),
        ("beginnotdefchar", begin_part),
        ("endnotdefchar", |s| ranges(s, ".none", 2, |_| None)),
        // Data of fonts after the word itself.
        ("StartData", |s| {
            let n = s.pop()?;
            let what = s.pop()?;
            let f = s.current_file().ok_or(Stop::Error("ioerror"))?;
            let size = usize::try_from(n.whole().ok_or(TYPE)?).map_err(|_| RANGE)?;
            let d = f.data.borrow().clone();
            let at = f.at.get().min(d.len());
            let kind = what.str().map(|t| t.to_vec());
            let mut body = if kind.as_deref() == Some(b"(Hex)") || kind.as_deref() == Some(b"Hex") {
                let (v, n, _) = super::file::decode(&super::file::Filter::Hex, &d[at..]);
                f.at.set(at + n);
                v
            } else {
                let v = d[at..(at + size).min(d.len())].to_vec();
                f.at.set(at + v.len());
                v
            };
            body.truncate(size);
            // A font by number ends here; its dictionary is the current one.
            let k = s.name("CIDFontType");
            if s.dicts.last().is_some_and(|d| Ps::get(d, k).is_some()) {
                let c = s.dicts.pop().unwrap();
                let t = s.string(&body);
                s.put_name(&c, "GlyphData", t);
                if s.dicts.len() > 3 {
                    s.dicts.pop();
                }
                let n = s.n.cid_name;
                let name = Ps::get(&c, n).ok_or(UNDEFINED)?;
                let key = s.key(&name)?;
                let kind = s.name("CIDFont");
                let all = s.category(kind);
                s.put(&all, key, Obj::lit(Val::Dict(c)));
                return Ok(());
            }
            let r = s.font_set(&body);
            // The set was begun with its dictionary.
            if s.dicts.len() > 3 {
                s.dicts.pop();
            }
            r
        }),
    ]
}

fn begin_part(s: &mut Ps) -> Res {
    s.pop()?;
    s.push(Obj::lit(Val::Mark))
}

fn font_now(s: &mut Ps) -> f64 {
    let d = s.dicts.last().unwrap().clone();
    s.value(&d, ".font").and_then(|v| v.num()).unwrap_or(0.0)
}

/// The text that says what codes stand for.
fn to_unicode(codes: impl Iterator<Item = (usize, String)>, two: bool) -> String {
    let mut s = String::from("/CIDInit/ProcSet findresource begin\n12 dict begin\nbegincmap\n/CIDSystemInfo<</Registry(Adobe)/Ordering(UCS)/Supplement 0>>def\n/CMapName/Adobe-Identity-UCS def\n/CMapType 2 def\n1 begincodespacerange\n");
    s.push_str(if two { "<0000><FFFF>\n" } else { "<00><FF>\n" });
    s.push_str("endcodespacerange\n");
    let list: Vec<(usize, String)> = codes.filter(|c| !c.1.is_empty()).collect();
    for part in list.chunks(100) {
        s.push_str(&format!("{} beginbfchar\n", part.len()));
        for (i, t) in part {
            let hex: String = t.encode_utf16().map(|u| format!("{u:04X}")).collect();
            s.push_str(&if two { format!("<{i:04X}><{hex}>\n") } else { format!("<{i:02X}><{hex}>\n") });
        }
        s.push_str("endbfchar\n");
    }
    s + "endcmap\nCMapName currentdict/CMap defineresource pop\nend\nend\n"
}

impl Fonts {
    /// Writes all fonts with the glyphs that were used.
    pub fn finish(self, pdf: &mut Pdf) {
        for (k, f) in self.out.into_iter().enumerate() {
            let base: String = f.name.chars().filter(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_')).collect();
            let base = if base.is_empty() { "Font".to_string() } else { base };
            // Six letters tell one subset from another.
            let tag: String = (0..6).map(|i| (b'A' + (k / 26usize.pow(i) % 26) as u8) as char).collect();
            let name = format!("{tag}+{base}");
            let (file, kind) = match subset(&f.program, &name, &f.gids) {
                FontFile::TrueType(d) => (format!("/FontFile2 {} 0 R", pdf.stream(&format!("/Length1 {}", d.len()), &d, true)), "CIDFontType2/CIDToGIDMap/Identity"),
                FontFile::Cff(d) => (format!("/FontFile3 {} 0 R", pdf.stream("/Subtype/CIDFontType0C", &d, true)), "CIDFontType0"),
            };
            let m = of_matrix(&f.program);
            let w: Vec<f64> = f.gids.iter().map(|g| g.map_or(0.0, |g| m.way((f.program.advance(g).unwrap_or(0.0) as f64, 0.0)).0 * 1000.0)).map(|w| (w * 100.0).round() / 100.0).collect();
            let about = pdf.add(format!("<</Type/FontDescriptor/FontName/{name}/Flags 4/FontBBox[0 -250 1000 1000]/ItalicAngle 0/Ascent 800/Descent -200/CapHeight 700/StemV 80{file}>>"));
            let child = pdf.add(format!("<</Type/Font/Subtype/{kind}/BaseFont/{name}/CIDSystemInfo<</Registry(Adobe)/Ordering(Identity)/Supplement 0>>/FontDescriptor {about} 0 R/DW 0/W[0[{}]]>>", nums(&w)));
            let u = pdf.stream("", to_unicode(f.unicode.into_iter().enumerate(), true).as_bytes(), true);
            pdf.set(f.id, format!("<</Type/Font/Subtype/Type0/BaseFont/{name}/Encoding/Identity-H/DescendantFonts[{child} 0 R]/ToUnicode {u} 0 R>>"));
        }
        for f in self.drawn {
            let first = f.glyphs.iter().position(|g| g.is_some()).unwrap_or(0);
            let last = f.glyphs.iter().rposition(|g| g.is_some()).unwrap_or(0);
            let (mut procs, mut names, mut w) = (String::new(), String::new(), Vec::new());
            for i in first..=last {
                let g = &f.glyphs[i];
                if let Some((id, _, _)) = g {
                    procs.push_str(&format!("/g{i} {id} 0 R"));
                    names.push_str(&format!("{i}/g{i} "));
                }
                w.push(g.as_ref().map_or(0.0, |g| g.1));
            }
            let u = pdf.stream("", to_unicode(f.glyphs.into_iter().enumerate().filter_map(|(i, g)| Some((i, g?.2))), false).as_bytes(), true);
            let s = nums(&[f.small]);
            pdf.set(f.id, format!("<</Type/Font/Subtype/Type3/FontBBox[0 0 0 0]/FontMatrix[{s} 0 0 {s} 0 0]/CharProcs<<{procs}>>/Encoding<</Type/Encoding/Differences[{names}]>>/FirstChar {first}/LastChar {last}/Widths[{}]/ToUnicode {u} 0 R/Resources {}>>", nums(&w), f.used.resources()));
        }
    }
}
