//! The fonts of a page: those that it brings, those of the system, and how
//! high their lines are.

use super::css::{Decl, Tok};
use super::style::{is_generic, Font};
use crate::formats::office::fonts::{Face, Fonts as System};
use crate::render::font::FontProgram;
use std::cell::{OnceCell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::{Arc, Mutex};

/// A face that the page brings.
struct Own {
    family: Rc<str>,
    weight: (u16, u16),
    italic: bool,
    ranges: Rc<[(u32, u32)]>,
    src: Rc<Vec<Tok>>,
}

/// A face of a font. One that the page brings is read when a character that
/// it is for is shown.
struct Slot {
    face: OnceCell<Option<Arc<Face>>>,
    /// Where it comes from, and whether it is to be bold and slanted, and is.
    own: Option<(Rc<Vec<Tok>>, (bool, bool), (bool, bool))>,
    ranges: Rc<[(u32, u32)]>,
}

impl Slot {
    fn has(&self, c: char) -> bool {
        self.ranges.is_empty() || self.ranges.iter().any(|r| (r.0..=r.1).contains(&(c as u32)))
    }
}

/// The faces that show a font, best first, and the measures of the first.
pub struct Set {
    faces: Vec<Slot>,
    first: Arc<Face>,
    /// In pixels: over and under the baseline, and the height of a line.
    pub ascent: f32,
    pub descent: f32,
    pub line: f32,
    pub x_height: f32,
    pub under: (f32, f32),
    pub strike: f32,
}

/// What the chapters of a book have together: the faces of the system, and
/// those of its own by the file that they are in.
#[derive(Default)]
pub struct Shared {
    system: System,
    loaded: Mutex<HashMap<String, Option<Arc<Face>>>>,
}

/// Reads a file that the page names.
pub type Read<'a> = Box<dyn Fn(&str) -> Option<Vec<u8>> + 'a>;

pub struct Fonts<'a> {
    /// Characters that fonts lack are shown in one with serifs.
    pub serif: bool,
    shared: Arc<Shared>,
    base: String,
    read: Read<'a>,
    own: Vec<Own>,
    /// By their styles, which are shared; and by what they say.
    sets: RefCell<HashMap<*const Font, (Rc<Font>, Rc<Set>)>>,
    by_font: RefCell<HashMap<String, Rc<Set>>>,
}

/// What `unicode-range` says.
fn ranges(text: &str) -> Vec<(u32, u32)> {
    let hex = |s: &str| u32::from_str_radix(s.trim(), 16).ok().filter(|v| *v < 0x110_0000);
    text.split(',')
        .filter_map(|r| {
            let r = r.trim().strip_prefix(['u', 'U'])?.strip_prefix('+')?;
            if r.contains('?') {
                return Some((hex(&r.replace('?', "0"))?, hex(&r.replace('?', "F"))?));
            }
            let (a, b) = r.split_once('-').unwrap_or((r, r));
            Some((hex(a)?, hex(b)?))
        })
        .collect()
}

impl<'a> Fonts<'a> {
    /// `read` reads a file, whose name is seen from `base`.
    pub fn new(shared: Arc<Shared>, base: &str, read: impl Fn(&str) -> Option<Vec<u8>> + 'a) -> Fonts<'a> {
        Fonts { serif: false, shared, base: base.into(), read: Box::new(read), own: Vec::new(), sets: RefCell::default(), by_font: RefCell::default() }
    }

    /// Adds what an `@font-face` rule describes.
    pub fn add(&mut self, rule: &[Decl]) -> Option<()> {
        let get = |n: &str| rule.iter().rev().find(|d| &*d.name == n).map(|d| &d.value[..]);
        let family: Rc<str> = match get("font-family")? {
            [Tok::Str(s)] => s.to_lowercase().into(),
            t => t.iter().filter_map(|t| t.ident()).collect::<Vec<_>>().join(" ").into(),
        };
        let number = |t: &Tok| match t {
            Tok::Num(v) => Some(*v as u16),
            t if t.is("bold") => Some(700),
            t if t.is("normal") => Some(400),
            _ => None,
        };
        let w: Vec<u16> = get("font-weight").unwrap_or(&[]).iter().filter_map(number).collect();
        let weight = (w.first().copied().unwrap_or(400), w.last().copied().unwrap_or(400));
        let italic = get("font-style").is_some_and(|t| t.iter().any(|t| t.is("italic") || t.is("oblique")));
        let src = Rc::new(get("src")?.to_vec());
        let ranges: Rc<[(u32, u32)]> = match get("unicode-range") {
            Some([Tok::Str(s)]) => ranges(s).into(),
            _ => Rc::new([]),
        };
        self.own.push(Own { family, weight, italic, ranges, src });
        self.sets.borrow_mut().clear();
        self.by_font.borrow_mut().clear();
        Some(())
    }

    /// The first of the files and faces that an `@font-face` rule names
    /// which is there.
    fn open(&self, src: &[Tok], real: (bool, bool)) -> Option<Arc<Face>> {
        let key = format!("{} {real:?} {src:?}", self.base);
        if let Some(f) = self.shared.loaded.lock().unwrap().get(&key) {
            return f.clone();
        }
        let program = super::css::split(src).find_map(|src| {
            src.iter().find_map(|t| match t {
                Tok::Url(u) => {
                    let d = (self.read)(u)?;
                    FontProgram::from_file_bytes(crate::font::woff::unpack(&d).unwrap_or(d)).map(Arc::new)
                }
                Tok::Func(n, a) if &**n == "local" => {
                    let name: String = a.iter().map(|t| if let Tok::Str(s) | Tok::Ident(s) = t { s.to_string() } else { String::new() }).collect::<Vec<_>>().join(" ");
                    self.shared.system.exact(&name, real.0, real.1)?.font.program.clone()
                }
                _ => None,
            })
        });
        let f = program.map(|p| Arc::new(Face::of(p, real, real)));
        self.shared.loaded.lock().unwrap().insert(key, f.clone());
        f
    }

    fn get(&self, s: &Slot) -> Option<Arc<Face>> {
        let make = || {
            let (src, want, real) = s.own.as_ref()?;
            let face = self.open(src, *real)?;
            Some(if want == real { face } else { Arc::new(Face::of(face.font.program.clone()?, *want, *real)) })
        };
        s.face.get_or_init(make).clone()
    }

    /// The faces of a font.
    pub fn set(&self, f: &Rc<Font>) -> Rc<Set> {
        if let Some(s) = self.sets.borrow().get(&Rc::as_ptr(f)) {
            return s.1.clone();
        }
        let key = format!("{:?}", f);
        let known = self.by_font.borrow().get(&key).cloned();
        let s = known.unwrap_or_else(|| {
            let s = Rc::new(self.make(f));
            self.by_font.borrow_mut().insert(key, s.clone());
            s
        });
        self.sets.borrow_mut().insert(Rc::as_ptr(f), (f.clone(), s.clone()));
        s
    }

    fn make(&self, f: &Font) -> Set {
        let bold = f.weight >= 600;
        let mut faces: Vec<Slot> = Vec::new();
        let system = |f: Arc<Face>| Slot { face: OnceCell::from(Some(f)), own: None, ranges: Rc::new([]) };
        let mut generic = false;
        for n in f.families.iter() {
            let lower = n.to_lowercase();
            // The page's own faces: the nearest weight, in the right slant.
            let mut own: Vec<&Own> = self.own.iter().filter(|o| *o.family == *lower).collect();
            if !own.is_empty() {
                if own.iter().any(|o| o.italic == f.italic) {
                    own.retain(|o| o.italic == f.italic);
                }
                let far = |o: &Own| -> (u32, u16) {
                    let (a, b) = o.weight;
                    if (a..=b).contains(&f.weight) {
                        return (0, 0);
                    }
                    let (w, at) = (f.weight, if f.weight < a { a } else { b });
                    // Lighter ones first for light fonts, heavier for bold.
                    match w {
                        400..=500 if (w..=500).contains(&at) => (1, at - w),
                        400..=500 if at < w => (2, w - at),
                        400..=500 => (3, at - w),
                        ..400 if at < w => (1, w - at),
                        ..400 => (2, at - w),
                        _ if at > w => (1, at - w),
                        _ => (2, w - at),
                    }
                };
                let best = own.iter().map(|o| far(o)).min().unwrap();
                // The last of the rules for a character counts.
                for o in own.into_iter().rev().filter(|o| far(o) == best) {
                    let real = (o.weight.0 >= 600, o.italic);
                    let want = (real.0 || bold && o.weight.1 < 600, f.italic || o.italic);
                    faces.push(Slot { face: OnceCell::new(), own: Some((o.src.clone(), want, real)), ranges: o.ranges.clone() });
                }
                continue;
            }
            let name = match &lower[..] {
                g if is_generic(g) => {
                    generic = true;
                    match g {
                        "serif" | "ui-serif" | "math" => "Times New Roman",
                        "monospace" | "ui-monospace" => "DejaVu Sans Mono",
                        _ => "Arial",
                    }
                }
                _ => n,
            };
            // Weights that are families of their own.
            let more: &[&str] = match f.weight {
                ..250 => &["Thin", "Hairline", "ExtraLight", "Light"],
                250..350 => &["Light"],
                450..550 => &["Medium"],
                550..650 => &["Semibold", "SemiBold", "Semi Bold", "Demi"],
                750..850 => &["ExtraBold", "Extra Bold", "Heavy"],
                850.. => &["Black", "Heavy", "ExtraBold"],
                _ => &[],
            };
            let special = if is_generic(&lower) { None } else { more.iter().find_map(|w| self.shared.system.exact(&format!("{name} {w}"), false, f.italic)) };
            let face = special.or_else(|| self.shared.system.exact(name, bold, f.italic)).or_else(|| is_generic(&lower).then(|| self.shared.system.face(name, bold, f.italic)));
            if let Some(face) = face {
                faces.push(system(face));
            }
            if generic {
                break;
            }
        }
        if !generic {
            // What a browser shows when there is nothing better.
            faces.push(system(self.shared.system.face("Times New Roman", bold, f.italic)));
        }
        let first = faces.iter().filter(|s| s.has(' ')).find_map(|s| self.get(s)).unwrap_or_else(|| self.shared.system.face("Times New Roman", bold, f.italic));
        let m = measures(&first);
        let size = f.size;
        let round = |v: f32| if size > 0.0 { (v * size).round() } else { 0.0 };
        let (a, d) = (round(m.ascent), round(m.descent));
        Set { ascent: a, descent: d, line: a + d + round(m.gap), x_height: m.x_height * size, under: (m.under.0 * size, m.under.1 * size), strike: m.strike * size, faces, first }
    }

    /// The face that shows a character.
    pub fn face(&self, s: &Set, c: char) -> Arc<Face> {
        let shown = if matches!(c, '\u{A0}' | '\u{202F}') { ' ' } else if matches!(c, '\u{2011}' | '\u{2010}') { '-' } else { c };
        let has = |f: &Arc<Face>| f.glyph(c).is_some() || f.glyph(shown).is_some();
        if let Some(f) = s.faces.iter().filter(|s| s.has(c)).find_map(|s| self.get(s).filter(has)) {
            return f;
        }
        if crate::font::shape::is_ignored(c as u32) || c.is_whitespace() || c.is_control() {
            return s.first.clone();
        }
        self.shared.system.glyph(&s.first, c, self.serif).map_or_else(|| s.first.clone(), |f| f.0)
    }

    /// The room over and under the baseline that a face takes which is not
    /// the first of a font.
    pub fn other(&self, f: &Rc<Font>, face: &Arc<Face>, size: f32) -> Option<(f32, f32)> {
        let s = self.set(f);
        if Arc::ptr_eq(&s.first, face) {
            return None;
        }
        let m = measures(face);
        let (a, d, g) = ((m.ascent * size).round(), (m.descent * size).round(), (m.gap * size).round());
        let over = a + (g / 2.0).floor();
        Some((over, a + d + g - over))
    }

    /// The parts over and under the baseline of a square as high as the size.
    pub fn em(&self, f: &Rc<Font>) -> (f32, f32) {
        let face = self.set(f).first.clone();
        let m = measures(&face);
        let said = |o: usize| Some(i16::from_be_bytes(face.sfnt()?.table(b"OS/2")?.get(o..o + 2)?.try_into().ok()?) as f32);
        let (a, d) = said(68).zip(said(70)).filter(|v| v.0 > 0.0 && v.1 < 0.0).map_or((m.ascent, m.descent), |(a, d)| (a, -d));
        (f.size * a / (a + d).max(1e-3), f.size * d / (a + d).max(1e-3))
    }

    /// Widths of an x and a zero, as parts of the size.
    pub fn units(&self, f: &Font) -> (f32, f32) {
        let s = self.set(&Rc::new(f.clone()));
        let zero = s.first.glyph('0').map_or(0.5, |g| g.1);
        (if f.size > 0.0 { s.x_height / f.size } else { 0.5 }, zero)
    }
}

struct Measures {
    ascent: f32,
    descent: f32,
    gap: f32,
    x_height: f32,
    /// Where the line under text is, and how thick.
    under: (f32, f32),
    strike: f32,
}

/// The measures of a face as browsers take them.
fn measures(f: &Face) -> Measures {
    let mut m = Measures { ascent: f.ascent, descent: f.descent, gap: f.gap, x_height: 0.5, under: (0.1, 0.05), strike: 0.25 };
    let Some(s) = f.sfnt() else { return m };
    let em = s.units_per_em().max(1) as f32;
    let get = |t: &[u8], o: usize| t.get(o..o + 2).map(|b| i16::from_be_bytes([b[0], b[1]]) as f32 / em);
    if let Some(t) = s.table(b"hhea") {
        if let (Some(a), Some(d), Some(g)) = (get(t, 4), get(t, 6), get(t, 8)) {
            if a != 0.0 || d != 0.0 {
                (m.ascent, m.descent, m.gap) = (a, -d, g.max(0.0));
            }
        }
    }
    if let Some(t) = s.table(b"OS/2") {
        if t.get(63).is_some_and(|b| b & 0x80 != 0) {
            if let (Some(a), Some(d), Some(g)) = (get(t, 68), get(t, 70), get(t, 72)) {
                (m.ascent, m.descent, m.gap) = (a, -d, g.max(0.0));
            }
        }
        if let Some(x) = get(t, 86).filter(|x| *x > 0.0) {
            m.x_height = x;
        }
        if let Some(y) = get(t, 28).filter(|y| *y > 0.0) {
            m.strike = y;
        }
    }
    if let Some(t) = s.table(b"post") {
        if let (Some(y), Some(h)) = (get(t, 8), get(t, 10)) {
            if h > 0.0 {
                m.under = (-y, h);
            }
        }
    }
    m
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn faces_are_read_for_their_characters() {
        assert_eq!(ranges("U+26, u+0025-00FF, U+4??,U+1E00-1EFF, U+20A0-20CF, U+2C60"), [(0x26, 0x26), (0x25, 0xFF), (0x400, 0x4FF), (0x1E00, 0x1EFF), (0x20A0, 0x20CF), (0x2C60, 0x2C60)]);
        let sheet = |r: &str| super::super::css::declarations(&format!("font-family: F; src: url({}); unicode-range: {r}", r.trim_start_matches("U+")));
        let read = RefCell::new(Vec::new());
        let load = |u: &str| {
            read.borrow_mut().push(u.to_string());
            None
        };
        let mut fonts = Fonts::new(Arc::default(), "", load);
        for r in ["U+0000-00FF", "U+1E00-1EFF", "U+0400-04FF"] {
            fonts.add(&sheet(r)).unwrap();
        }
        let set = fonts.set(&Rc::new(Font { families: Rc::new(["f".into()]), size: 16.0, weight: 400, italic: false, stretch: 1.0 }));
        assert_eq!(*read.borrow(), ["0000-00FF"]);
        fonts.face(&set, 'a');
        fonts.face(&set, 'Ж');
        fonts.face(&set, 'Я');
        assert_eq!(*read.borrow(), ["0000-00FF", "0400-04FF"]);
    }
}
