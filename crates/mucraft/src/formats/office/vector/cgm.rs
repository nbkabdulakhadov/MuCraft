//! Computer graphics metafiles (ISO 8632) in the binary and the clear text
//! encoding. Each picture is a page.

use super::{arc, polygon, Label, Reader, Sketch};
use crate::formats::office::draw::{Fill, Hatch, Pen};
use crate::formats::office::fonts::Fonts;
use crate::geom::Matrix;
use crate::raster::path::Path;
use crate::render::image::Image;
use crate::util::codepage;
use std::collections::HashMap;
use std::sync::Arc;

/// How numbers are written: bits for whole ones, and for real ones whether
/// they float, with their bits.
#[derive(Clone, Copy)]
struct Widths {
    int: u32,
    real: (bool, u32),
    index: u32,
    colour: u32,
    colour_index: u32,
    /// Coordinates: real or whole.
    vdc_real: bool,
    vdc_int: u32,
    vdc: (bool, u32),
}

const USUAL: Widths = Widths { int: 16, real: (false, 32), index: 16, colour: 8, colour_index: 8, vdc_real: false, vdc_int: 16, vdc: (false, 32) };

#[derive(Clone, Debug)]
enum Word {
    Number(f64),
    Name(String),
    Text(String),
}

/// What stands after a command, in one of the two encodings.
enum Args<'a> {
    Binary(Reader<'a>, Widths),
    Clear(std::vec::IntoIter<Word>),
}

impl Args<'_> {
    fn left(&self) -> bool {
        match self {
            Args::Binary(r, _) => r.left() > 0,
            Args::Clear(w) => w.len() > 0,
        }
    }

    fn whole(&mut self, bits: impl Fn(&Widths) -> u32, signed: bool) -> f64 {
        match self {
            Args::Binary(r, w) => {
                let n = bits(w).clamp(8, 32) / 8;
                let v = (0..n).fold(0u64, |v, _| v << 8 | r.u8() as u64);
                if signed && v >> (n * 8 - 1) & 1 == 1 { v as f64 - (1u64 << (n * 8)) as f64 } else { v as f64 }
            }
            Args::Clear(w) => match w.next() {
                Some(Word::Number(v)) => v,
                _ => 0.0,
            },
        }
    }

    fn int(&mut self) -> i64 {
        self.whole(|w| w.int, true) as i64
    }

    fn index(&mut self) -> i64 {
        self.whole(|w| w.index, true) as i64
    }

    fn float(&mut self, kind: impl Fn(&Widths) -> (bool, u32)) -> f64 {
        if let Args::Binary(r, w) = self {
            return match kind(w) {
                (true, 64) => r.f64(),
                (true, _) => r.f32() as f64,
                // Whole part with a sign, then the fraction.
                (false, 64) => r.i32() as f64 + r.u32() as f64 / 4_294_967_296.0,
                _ => r.i16() as f64 + r.u16() as f64 / 65_536.0,
            };
        }
        self.whole(|_| 16, true)
    }

    fn real(&mut self) -> f64 {
        self.float(|w| w.real)
    }

    fn vdc(&mut self) -> f64 {
        match self {
            Args::Binary(_, w) if !w.vdc_real => self.whole(|w| w.vdc_int, true),
            _ => self.float(|w| w.vdc),
        }
    }

    fn point(&mut self) -> (f64, f64) {
        (self.vdc(), self.vdc())
    }

    fn points(&mut self) -> Vec<(f64, f64)> {
        let mut v = Vec::new();
        while self.left() && v.len() < 1_000_000 {
            v.push(self.point());
        }
        v
    }

    /// One of several names, by its place among them.
    fn choice(&mut self, names: &[&str]) -> usize {
        match self {
            Args::Binary(r, _) => r.u16() as usize,
            Args::Clear(w) => match w.next() {
                Some(Word::Name(n)) => names.iter().position(|m| *m == n).unwrap_or(0),
                Some(Word::Number(v)) => v as usize,
                _ => 0,
            },
        }
    }

    fn text(&mut self) -> Vec<u8> {
        match self {
            Args::Binary(r, _) => {
                let n = r.u8() as usize;
                if n < 255 {
                    return r.take(n).to_vec();
                }
                // Long ones come in parts.
                let mut v = Vec::new();
                loop {
                    let n = r.u16();
                    v.extend_from_slice(r.take(n as usize & 0x7FFF));
                    if n & 0x8000 == 0 || r.left() == 0 {
                        return v;
                    }
                }
            }
            Args::Clear(w) => match w.next() {
                Some(Word::Text(t) | Word::Name(t)) => t.chars().map(|c| if (c as u32) < 256 { c as u8 } else { b'?' }).collect(),
                _ => Vec::new(),
            },
        }
    }
}

/// Reads the words of a command in clear text; `None` at the end.
fn clear<'a>(d: &'a [u8], at: &mut usize) -> Option<(String, Vec<Word>)> {
    let mut name = None;
    let mut words = Vec::new();
    while let Some(&c) = d.get(*at) {
        *at += 1;
        match c {
            b';' | b'/' => {
                if let Some(n) = name {
                    return Some((n, words));
                }
            }
            b'%' => {
                // A remark up to the next of the same sign.
                *at += d[*at..].iter().position(|c| *c == b'%').map_or(d.len() - *at, |n| n + 1);
            }
            b'\'' | b'"' => {
                let mut t = Vec::new();
                while let Some(&k) = d.get(*at) {
                    *at += 1;
                    if k == c {
                        // Twice for one that belongs to the text.
                        if d.get(*at) != Some(&c) {
                            break;
                        }
                        *at += 1;
                    }
                    t.push(k as char);
                }
                words.push(Word::Text(t.into_iter().collect()));
            }
            c if c.is_ascii_whitespace() || matches!(c, b',' | b'(' | b')') => {}
            _ => {
                let from = *at - 1;
                while d.get(*at).is_some_and(|c| !c.is_ascii_whitespace() && !b",();/'\"%".contains(c)) {
                    *at += 1;
                }
                let t: String = String::from_utf8_lossy(&d[from..*at]).chars().filter(|c| *c != '_' && *c != '$').collect::<String>().to_ascii_uppercase();
                if name.is_none() {
                    name = Some(t);
                } else if let Ok(v) = t.parse::<f64>() {
                    words.push(Word::Number(if v.is_finite() { v } else { 0.0 }));
                } else if let Some((b, v)) = t.split_once('#').and_then(|(b, v)| Some((b.parse::<u32>().ok().filter(|b| (2..=36).contains(b))?, v))) {
                    words.push(Word::Number(i64::from_str_radix(v, b).unwrap_or(0) as f64));
                } else {
                    words.push(Word::Name(t));
                }
            }
        }
    }
    name.map(|n| (n, words))
}

/// Names of commands by class and number.
const NAMES: &[(&str, u16)] = &[
    ("BEGMF", 1), ("ENDMF", 2), ("BEGPIC", 3), ("BEGPICBODY", 4), ("ENDPIC", 5), ("BEGFIGURE", 8), ("ENDFIGURE", 9),
    ("VDCTYPE", 0x103), ("COLRVALUEEXT", 0x10A), ("FONTLIST", 0x10D),
    ("SCALEMODE", 0x201), ("COLRMODE", 0x202), ("LINEWIDTHMODE", 0x203), ("MARKERSIZEMODE", 0x204), ("EDGEWIDTHMODE", 0x205), ("VDCEXT", 0x206), ("BACKCOLR", 0x207),
    ("CLIPRECT", 0x305), ("CLIP", 0x306),
    ("LINE", 0x401), ("DISJTLINE", 0x402), ("MARKER", 0x403), ("TEXT", 0x404), ("RESTRTEXT", 0x405), ("APNDTEXT", 0x406), ("POLYGON", 0x407), ("POLYGONSET", 0x408), ("CELLARRAY", 0x409), ("GDP", 0x40A), ("RECT", 0x40B), ("CIRCLE", 0x40C), ("ARC3PT", 0x40D), ("ARC3PTCLOSE", 0x40E), ("ARCCTR", 0x40F), ("ARCCTRCLOSE", 0x410), ("ELLIPSE", 0x411), ("ELLIPARC", 0x412), ("ELLIPARCCLOSE", 0x413), ("ARCCTRREV", 0x414), ("CONNEDGE", 0x415), ("NUBS", 0x418), ("NURBS", 0x419), ("POLYBEZIER", 0x41A),
    ("INCRLINE", 0x4F1), ("INCRDISJTLINE", 0x4F2), ("INCRMARKER", 0x4F3), ("INCRPOLYGON", 0x4F7), ("INCRPOLYGONSET", 0x4F8),
    ("LINETYPE", 0x502), ("LINEWIDTH", 0x503), ("LINECOLR", 0x504), ("MARKERTYPE", 0x506), ("MARKERSIZE", 0x507), ("MARKERCOLR", 0x508), ("TEXTFONTINDEX", 0x50A), ("CHAREXPAN", 0x50C), ("CHARSPACE", 0x50D), ("TEXTCOLR", 0x50E), ("CHARHEIGHT", 0x50F), ("CHARORI", 0x510), ("TEXTPATH", 0x511), ("TEXTALIGN", 0x512), ("INTSTYLE", 0x516), ("FILLCOLR", 0x517), ("HATCHINDEX", 0x518), ("PATINDEX", 0x519), ("EDGETYPE", 0x51B), ("EDGEWIDTH", 0x51C), ("EDGECOLR", 0x51D), ("EDGEVIS", 0x51E), ("PATTABLE", 0x520), ("COLRTABLE", 0x522), ("LINECAP", 0x525), ("LINEJOIN", 0x526),
];

/// What the descriptors and attributes have set; pictures begin with what
/// the file says for all of them.
#[derive(Clone)]
struct State {
    w: Widths,
    extent: [f64; 4],
    /// Millimetres for a unit.
    metric: Option<f64>,
    direct: bool,
    /// How widths of lines, sizes of markers and widths of edges count.
    modes: [usize; 3],
    back: [u8; 3],
    table: Vec<[u8; 3]>,
    /// Least and greatest values of direct colours.
    range: Option<[(f64, f64); 3]>,
    fonts: Vec<String>,
    patterns: HashMap<i64, [u8; 3]>,
    line: Stroke,
    edge: Stroke,
    edges: bool,
    marker: (i64, f64, [u8; 3]),
    fill: (usize, [u8; 3], i64, i64),
    font: usize,
    stretch: f64,
    space: f64,
    ink: [u8; 3],
    height: f64,
    up: (f64, f64),
    base: (f64, f64),
    path: usize,
    align: (usize, usize, f64, f64),
    clip: Option<[f64; 4]>,
    clipping: bool,
}

#[derive(Clone)]
struct Stroke {
    kind: i64,
    width: f64,
    color: [u8; 3],
    cap: i64,
    join: i64,
}

impl Default for State {
    fn default() -> State {
        let line = Stroke { kind: 1, width: f64::NAN, color: [0; 3], cap: 1, join: 1 };
        State {
            w: USUAL,
            extent: [0.0, 0.0, 32767.0, 32767.0],
            metric: None,
            direct: false,
            modes: [1; 3],
            back: [255; 3],
            table: vec![[255, 255, 255], [0, 0, 0], [255, 0, 0], [0, 255, 0], [0, 0, 255], [255, 255, 0], [255, 0, 255], [0, 255, 255]],
            range: None,
            fonts: Vec::new(),
            patterns: HashMap::new(),
            edge: line.clone(),
            line,
            edges: false,
            marker: (3, f64::NAN, [0; 3]),
            fill: (0, [0; 3], 1, 1),
            font: 0,
            stretch: 1.0,
            space: 0.0,
            ink: [0; 3],
            height: f64::NAN,
            up: (0.0, 1.0),
            base: (1.0, 0.0),
            path: 0,
            align: (0, 0, 0.0, 0.0),
            clip: None,
            clipping: true,
        }
    }
}

impl State {
    fn index(&self, i: usize) -> [u8; 3] {
        self.table.get(i).copied().unwrap_or([0; 3])
    }

    fn direct(&self, a: &mut Args) -> [u8; 3] {
        let most = (2f64.powi(self.w.colour.min(32) as i32) - 1.0).max(1.0);
        std::array::from_fn(|i| {
            let v = a.whole(|w| w.colour, false);
            let (lo, hi) = self.range.map_or((0.0, if matches!(a, Args::Clear(_)) { 255.0 } else { most }), |r| r[i]);
            ((v - lo) / (hi - lo).abs().max(1e-9) * 255.0).clamp(0.0, 255.0) as u8
        })
    }

    fn colour(&self, a: &mut Args) -> [u8; 3] {
        if self.direct { self.direct(a) } else { self.index(a.whole(|w| w.colour_index, false) as usize) }
    }

    /// Where things are on the page, and points for a unit.
    fn place(&self) -> (Matrix, f64, (f32, f32)) {
        let [x0, y0, x1, y1] = self.extent;
        let (w, h) = ((x1 - x0).abs().max(1e-9), (y1 - y0).abs().max(1e-9));
        let k = match self.metric {
            Some(m) if m > 0.0 && (w.max(h) * m * 72.0 / 25.4) > 20.0 && (w.max(h) * m * 72.0 / 25.4) < 14_400.0 => m * 72.0 / 25.4,
            _ => 785.0 / w.max(h),
        };
        let (sx, sy) = ((x1 - x0).signum() * k, (y1 - y0).signum() * k);
        (Matrix::new(sx as f32, 0.0, 0.0, -sy as f32, (-x0 * sx) as f32, (y1 * sy) as f32), k, ((w * k) as f32, (h * k) as f32))
    }

    /// A width or a size in points: in units, as a share of the usual one or
    /// of the picture, or in millimetres.
    fn size(&self, v: f64, mode: usize, usual: f64) -> f64 {
        let (_, k, (w, h)) = self.place();
        match (v.is_nan(), self.modes[mode]) {
            (true, _) => usual,
            (_, 0) => v * k,
            (_, 2) => v * w.max(h) as f64,
            (_, 3) => v * 72.0 / 25.4,
            _ => v * usual,
        }
    }

    fn pen(&self, s: &Stroke, mode: usize) -> Pen {
        let mut p = Pen::new(s.color, self.size(s.width, mode, 0.75).clamp(0.1, 500.0) as f32);
        p.dash = match s.kind {
            2 => vec![6.0, 3.0],
            3 => vec![1.0, 2.5],
            4 => vec![6.0, 2.5, 1.0, 2.5],
            5 => vec![6.0, 2.5, 1.0, 2.5, 1.0, 2.5],
            _ => Vec::new(),
        };
        p.round = s.join == 3;
        p.cap = match s.cap {
            3 => crate::raster::stroke::LineCap::Round,
            4 => crate::raster::stroke::LineCap::Square,
            _ => p.cap,
        };
        p
    }

    fn paint(&self) -> Option<Fill> {
        let (style, color, hatch, pattern) = self.fill;
        match style {
            1 | 5 | 6 => Some(Fill::Solid(color, 1.0)),
            2 => Some(Fill::Solid(self.patterns.get(&pattern).copied().unwrap_or(color), 1.0)),
            3 => {
                let a: &[f32] = match hatch {
                    1 => &[0.0],
                    2 => &[90.0],
                    3 => &[45.0],
                    4 => &[135.0],
                    5 => &[0.0, 90.0],
                    _ => &[45.0, 135.0],
                };
                Some(Fill::Hatch(Arc::new(Hatch { color, alpha: 1.0, back: None, lines: a.iter().map(|a| (*a, 4.0, 0.5)).collect() })))
            }
            _ => None,
        }
    }
}

struct Page<'f> {
    k: Sketch<'f>,
    m: Matrix,
    size: (f32, f32),
    /// The path of a figure that is being put together.
    figure: Option<Path>,
    clipped: bool,
    /// Text that goes on, with where it began.
    open: Option<((f64, f64), String)>,
}

pub fn is_cgm(d: &[u8], ext: &str) -> bool {
    if clear_text(d) {
        return true;
    }
    // "Begin metafile" first, and its version or description after it.
    let head = u16::from_be_bytes([d.first().copied().unwrap_or(0), d.get(1).copied().unwrap_or(0)]);
    if head >> 5 != 1 || d.len() < 8 {
        return false;
    }
    let Some((c, _, _)) = command(d, &mut next(d)) else { return false };
    ext.eq_ignore_ascii_case("cgm") && c >> 8 <= 2 || c == 0x101
}

fn clear_text(d: &[u8]) -> bool {
    let t = d.trim_ascii_start();
    t.len() > 5 && t[..5].eq_ignore_ascii_case(b"BEGMF")
}

/// Where the second command begins.
fn next(d: &[u8]) -> usize {
    let mut at = 0;
    let _ = command(d, &mut at);
    at
}

/// A command in binary: class and number, its data, whether that was put
/// together from parts.
fn command(d: &[u8], at: &mut usize) -> Option<(u16, std::ops::Range<usize>, Option<Vec<u8>>)> {
    let head = u16::from_be_bytes([*d.get(*at)?, *d.get(*at + 1)?]);
    *at += 2;
    let what = (head >> 12) << 8 | head >> 5 & 0x7F;
    let n = head as usize & 31;
    let mut take = |n: usize| {
        let from = (*at).min(d.len());
        let r = from..from.saturating_add(n).min(d.len());
        *at = from.saturating_add(n).saturating_add(n & 1);
        r
    };
    if n < 31 {
        return Some((what, take(n), None));
    }
    let mut whole: Option<Vec<u8>> = None;
    loop {
        let h = take(2);
        if h.len() < 2 {
            return None;
        }
        let n = u16::from_be_bytes([d[h.start], d[h.start + 1]]);
        let r = take(n as usize & 0x7FFF);
        let more = n & 0x8000 != 0;
        match &mut whole {
            None if !more => return Some((what, r, None)),
            None => whole = Some(d[r].to_vec()),
            Some(v) => v.extend_from_slice(&d[r]),
        }
        if !more {
            return Some((what, 0..0, whole));
        }
    }
}

pub fn read(d: &[u8], ext: &str, fonts: &Fonts) -> Option<super::Pages> {
    if !is_cgm(d, ext) {
        return None;
    }
    let mut r = Run { base: State::default(), s: State::default(), started: false, page: None, pages: Vec::new(), fonts };
    let mut at = 0;
    if clear_text(d) {
        while let Some((name, words)) = clear(d, &mut at) {
            let Some(mut what) = NAMES.iter().find(|n| n.0 == name).map(|n| n.1) else { continue };
            let mut words = words;
            if what & 0xF0 == 0xF0 {
                // Each point is told by its distance from the last one.
                what &= 0xFF0F;
                let (mut x, mut y, mut i) = (0.0, 0.0, 0);
                for w in &mut words {
                    if let Word::Number(v) = w {
                        let s = if i % 2 == 0 { &mut x } else { &mut y };
                        *s += *v;
                        *v = *s;
                        i += 1;
                    }
                }
            }
            if !r.run(what, &mut Args::Clear(words.into_iter())) {
                break;
            }
        }
    } else {
        while let Some((what, range, whole)) = command(d, &mut at) {
            let data = whole.as_deref().unwrap_or(&d[range]);
            if !r.run(what, &mut Args::Binary(Reader::new(data, true), r.s.w)) {
                break;
            }
        }
    }
    r.end();
    (!r.pages.is_empty()).then_some(r.pages)
}

struct Run<'f> {
    /// What the file sets before its first picture.
    base: State,
    s: State,
    /// Whether the first picture has begun.
    started: bool,
    page: Option<Page<'f>>,
    pages: super::Pages,
    fonts: &'f Fonts,
}

fn float(form: i64, a: i64, b: i64) -> (bool, u32) {
    (form == 0, if a + b > 32 { 64 } else { 32 })
}

impl Run<'_> {
    fn end(&mut self) {
        self.flush();
        if let Some(mut p) = self.page.take() {
            if p.clipped {
                p.k.unclip();
            }
            self.pages.push((p.size.0, p.size.1, p.k.finish()));
        }
    }

    /// Does one command; whether to go on.
    fn run(&mut self, what: u16, a: &mut Args) -> bool {
        let (class, id) = (what >> 8, what & 0xFF);
        if what != 0x406 && class != 5 && class != 6 {
            self.flush();
        }
        match (class, id) {
            (0, 2) => return false,
            (0, 3) => {
                self.end();
                self.s = self.base.clone();
                self.started = true;
            }
            (0, 4) => self.begin(),
            (0, 5) => {
                self.end();
                if self.pages.len() >= 5000 {
                    return false;
                }
            }
            (0, 8) => {
                if let Some(p) = &mut self.page {
                    p.figure = Some(Path::new());
                }
            }
            (0, 9) => {
                let path = self.page.as_mut().and_then(|p| p.figure.take());
                if let Some(p) = path {
                    self.area(p, true);
                }
            }
            (1, 12) => {
                // Commands inside of this one set what pictures begin with.
                if let Args::Binary(r, _) = a {
                    let d = r.d[r.p.min(r.d.len())..].to_vec();
                    let mut at = 0;
                    while let Some((what, range, whole)) = command(&d, &mut at) {
                        if what == 0x10C {
                            break;
                        }
                        let data = whole.as_deref().unwrap_or(&d[range]);
                        self.run(what, &mut Args::Binary(Reader::new(data, true), self.s.w));
                    }
                }
            }
            (1..=3, _) => self.describe(class, id, a),
            (4, _) if self.page.is_some() => self.primitive(id, a),
            (5, _) => self.attribute(id, a),
            _ => {}
        }
        if !self.started && matches!(class, 1 | 2 | 3 | 5) {
            self.base = self.s.clone();
        }
        true
    }

    fn describe(&mut self, class: u16, id: u16, a: &mut Args) {
        let s = &mut self.s;
        match (class, id) {
            (1, 3) => s.w.vdc_real = a.choice(&["INTEGER", "REAL"]) == 1,
            (1, 4) => s.w.int = a.int() as u32,
            (1, 5) => s.w.real = float(a.choice(&[]) as i64, a.int(), a.int()),
            (1, 6) => s.w.index = a.int() as u32,
            (1, 7) => s.w.colour = a.int() as u32,
            (1, 8) => s.w.colour_index = a.int() as u32,
            (1, 10) => {
                let v: [f64; 6] = std::array::from_fn(|_| a.whole(|w| w.colour, false));
                s.range = Some([(v[0], v[3]), (v[1], v[4]), (v[2], v[5])]);
            }
            (1, 13) => {
                s.fonts.clear();
                while a.left() && s.fonts.len() < 10_000 {
                    s.fonts.push(codepage::decode(1252, &a.text()));
                }
            }
            (2, 1) => {
                let metric = a.choice(&["ABSTRACT", "METRIC"]) == 1;
                // This number always floats.
                let k = match a {
                    Args::Binary(r, w) if !(w.real.0) => r.f32() as f64,
                    a => a.real(),
                };
                s.metric = metric.then_some(k).filter(|k| k.is_finite() && *k > 0.0);
            }
            (2, 2) => s.direct = a.choice(&["INDEXED", "DIRECT"]) == 1,
            (2, 3..=5) => s.modes[id as usize - 3] = a.choice(&["ABS", "SCALED", "FRACTIONAL", "MM"]),
            (2, 6) => {
                let (p, q) = (a.point(), a.point());
                if p.0 != q.0 && p.1 != q.1 && [p.0, p.1, q.0, q.1].iter().all(|v| v.is_finite()) {
                    s.extent = [p.0, p.1, q.0, q.1];
                }
            }
            (2, 7) => s.back = s.direct(a),
            (3, 1) => s.w.vdc_int = a.int() as u32,
            (3, 2) => s.w.vdc = float(a.choice(&[]) as i64, a.int(), a.int()),
            (3, 5) => {
                let (p, q) = (a.point(), a.point());
                s.clip = Some([p.0, p.1, q.0, q.1]);
                self.clip();
            }
            (3, 6) => {
                s.clipping = a.choice(&["OFF", "ON"]) == 1;
                self.clip();
            }
            _ => {}
        }
    }

    fn begin(&mut self) {
        let (m, _, size) = self.s.place();
        let mut k = Sketch::new(self.fonts);
        if self.s.back != [255; 3] {
            let mut p = Path::new();
            p.rect(0.0, 0.0, size.0, size.1);
            k.fill(p, self.s.back);
        }
        self.page = Some(Page { k, m, size, figure: None, clipped: false, open: None });
        self.clip();
    }

    fn clip(&mut self) {
        let Some(p) = &mut self.page else { return };
        if p.clipped {
            p.k.unclip();
            p.clipped = false;
        }
        if let (true, Some(c)) = (self.s.clipping, self.s.clip) {
            let c = c.map(|v| v as f32);
            p.k.clip(polygon(&[(c[0], c[1]), (c[2], c[1]), (c[2], c[3]), (c[0], c[3])], true).transformed(&p.m), false);
            p.clipped = true;
        }
    }

    fn line(&mut self, path: Path) {
        let pen = self.s.pen(&self.s.line, 0);
        let Some(p) = &mut self.page else { return };
        let path = path.transformed(&p.m);
        if let Some(f) = &mut p.figure {
            // Goes on from the end of what there is.
            let mut first = !f.is_empty();
            let mut at = 0;
            for v in &path.verbs {
                use crate::raster::path::Verb;
                let q = |i: usize| path.pts[at + i];
                match v {
                    Verb::Move if first => f.line_to(q(0).x, q(0).y),
                    Verb::Move => f.move_to(q(0).x, q(0).y),
                    Verb::Line => f.line_to(q(0).x, q(0).y),
                    Verb::Quad => f.quad_to(q(0).x, q(0).y, q(1).x, q(1).y),
                    Verb::Cubic => f.curve_to(q(0).x, q(0).y, q(1).x, q(1).y, q(2).x, q(2).y),
                    Verb::Close => f.close(),
                }
                first = false;
                at += match v { Verb::Move | Verb::Line => 1, Verb::Quad => 2, Verb::Cubic => 3, Verb::Close => 0 };
            }
            return;
        }
        p.k.path(path, false, None, Some(pen));
    }

    /// A shape with its inside; `done` when its path is in points already.
    fn area(&mut self, path: Path, done: bool) {
        let fill = self.s.paint();
        // Hollow ones show their border in the colour of the fill.
        let pen = if self.s.edges {
            Some(self.s.pen(&self.s.edge, 2))
        } else if self.s.fill.0 == 0 {
            Some(Pen::new(self.s.fill.1, 0.75))
        } else {
            None
        };
        let Some(p) = &mut self.page else { return };
        let path = if done { path } else { path.transformed(&p.m) };
        if let Some(f) = &mut p.figure {
            f.append(&path);
            return;
        }
        p.k.path(path, true, fill, pen);
    }

    /// Writes text that was waiting for more.
    fn flush(&mut self) {
        let Some((at, t)) = self.page.as_mut().and_then(|p| p.open.take()) else { return };
        self.write(at, &t, None);
    }

    fn write(&mut self, at: (f64, f64), t: &str, room: Option<f64>) {
        let s = &self.s;
        let h = if s.height.is_nan() { (s.extent[3] - s.extent[1]).abs() / 100.0 } else { s.height.abs() };
        let Some(p) = &mut self.page else { return };
        if h <= 0.0 || t.is_empty() {
            return;
        }
        let name = s.fonts.get(s.font.max(1) - 1).map_or("", |f| f.as_str());
        let (family, bold, italic) = face(name);
        let mut l = Label::new(&family, 10.0);
        (l.bold, l.italic, l.color) = (bold, italic, s.ink);
        l.across = match s.align.0 {
            2 => 0.5,
            3 => 1.0,
            4 => s.align.2 as f32,
            _ => 0.0,
        };
        // In heights of a capital above the baseline.
        let rise = match s.align.1 {
            1 => 1.3,
            2 => 1.0,
            3 => 0.5,
            5 => -0.3,
            6 => s.align.3,
            _ => 0.0,
        };
        let unit = |v: (f64, f64)| {
            let d = v.0.hypot(v.1);
            if d > 0.0 { (v.0 / d, v.1 / d) } else { (0.0, 0.0) }
        };
        let (up, base) = (unit(s.up), unit(s.base));
        // The base may be longer than the up direction.
        let k = s.base.0.hypot(s.base.1) / s.up.0.hypot(s.up.1).max(1e-12);
        let em = h * 1.39 / 10.0;
        let mut wide = em * s.stretch.clamp(0.01, 100.0) * if k > 0.0 && k.is_finite() { k } else { 1.0 };
        let dx: Vec<f32> = if s.space != 0.0 {
            let f = p.k.fonts.face(&l.family, bold, italic);
            t.chars().map(|c| p.k.fonts.glyph(&f, c, true).map_or(0.5, |g| g.2) * 10.0 + (s.space * h / wide) as f32).collect()
        } else {
            Vec::new()
        };
        if let Some(room) = room.filter(|r| *r > 0.0) {
            let f = p.k.fonts.face(&l.family, bold, italic);
            let own: f32 = t.chars().map(|c| p.k.fonts.glyph(&f, c, true).map_or(0.5, |g| g.2) * 10.0).sum();
            let have = own as f64 * wide;
            if have > room {
                wide *= room / have;
            }
        }
        let o = (at.0 - up.0 * rise * h, at.1 - up.1 * rise * h);
        let m = Matrix::new((base.0 * wide) as f32, (base.1 * wide) as f32, (-up.0 * em) as f32, (-up.1 * em) as f32, o.0 as f32, o.1 as f32);
        if s.path == 0 || s.path == 1 {
            p.k.text(t, 0.0, 0.0, &l, &dx, &m.concat(&p.m));
            return;
        }
        // Letters one over the other.
        l.across = 0.5;
        let step = h * 1.4 * if s.path == 2 { 1.0 } else { -1.0 };
        for (i, c) in t.chars().enumerate() {
            let m = Matrix { e: (o.0 + up.0 * step * i as f64) as f32, f: (o.1 + up.1 * step * i as f64) as f32, ..m };
            p.k.text(c.encode_utf8(&mut [0; 4]), 0.0, 0.0, &l, &[], &m.concat(&p.m));
        }
    }

    fn primitive(&mut self, id: u16, a: &mut Args) {
        let lines = |p: &[(f64, f64)]| p.iter().map(|p| (p.0 as f32, p.1 as f32)).collect::<Vec<_>>();
        match id {
            1 => self.line(polygon(&lines(&a.points()), false)),
            2 => {
                let mut p = Path::new();
                for q in a.points().chunks_exact(2) {
                    p.move_to(q[0].0 as f32, q[0].1 as f32);
                    p.line_to(q[1].0 as f32, q[1].1 as f32);
                }
                self.line(p);
            }
            3 => {
                let (kind, size, color) = self.s.marker;
                let r = (self.s.size(size, 1, 5.0) / 2.0).clamp(0.2, 200.0) as f32;
                for q in a.points() {
                    let Some(page) = &mut self.page else { return };
                    let c = page.m.transform_xy(q.0 as f32, q.1 as f32);
                    let mut p = Path::new();
                    if kind == 1 || kind == 4 {
                        arc(&mut p, [c.0, c.1, if kind == 1 { r * 0.3 } else { r }, if kind == 1 { r * 0.3 } else { r }], 0.0, std::f32::consts::TAU, 1);
                        if kind == 1 { page.k.fill(p, color) } else { page.k.path(p, false, None, Some(Pen::new(color, 0.5))) }
                        continue;
                    }
                    let d = r * 0.7;
                    let ways: &[(f32, f32)] = match kind {
                        2 => &[(r, 0.0), (0.0, r)],
                        5 => &[(d, d), (d, -d)],
                        _ => &[(r, 0.0), (0.0, r), (d, d), (d, -d)],
                    };
                    for (x, y) in ways {
                        p.move_to(c.0 - x, c.1 - y);
                        p.line_to(c.0 + x, c.1 + y);
                    }
                    page.k.path(p, false, None, Some(Pen::new(color, 0.5)));
                }
            }
            4 | 5 => {
                let room = if id == 5 { Some((a.vdc(), a.vdc())) } else { None };
                let at = a.point();
                let last = a.choice(&["NOTFINAL", "FINAL"]) == 1;
                let t = codepage::decode(1252, &a.text());
                if last {
                    self.write(at, &t, room.map(|r| r.0));
                } else if let Some(p) = &mut self.page {
                    p.open = Some((at, t));
                }
            }
            6 => {
                let last = a.choice(&["NOTFINAL", "FINAL"]) == 1;
                let t = codepage::decode(1252, &a.text());
                if let Some((_, o)) = self.page.as_mut().and_then(|p| p.open.as_mut()) {
                    o.push_str(&t);
                }
                if last {
                    self.flush();
                }
            }
            7 => {
                let p = lines(&a.points());
                self.area(polygon(&p, true), false);
            }
            8 => {
                // After each point: whether an edge is seen, and where a part ends.
                let mut p = Path::new();
                let mut start = true;
                while a.left() && p.pts.len() < 1_000_000 {
                    let q = a.point();
                    let f = a.choice(&["INVIS", "VIS", "CLOSEINVIS", "CLOSEVIS"]);
                    if start { p.move_to(q.0 as f32, q.1 as f32) } else { p.line_to(q.0 as f32, q.1 as f32) }
                    start = f >= 2;
                    if start {
                        p.close();
                    }
                }
                self.area(p, false);
            }
            9 => self.cells(a),
            11 => {
                let (p, q) = (a.point(), a.point());
                self.area(polygon(&lines(&[p, (q.0, p.1), q, (p.0, q.1)]), true), false);
            }
            12 => {
                let (c, r) = (a.point(), a.vdc());
                let mut p = Path::new();
                arc(&mut p, [c.0 as f32, c.1 as f32, r as f32, r as f32], 0.0, std::f32::consts::TAU, 1);
                self.area(p, false);
            }
            13 | 14 => {
                let (p, q, r) = (a.point(), a.point(), a.point());
                let close = if id == 14 { 1 + (a.choice(&["PIE", "CHORD"]) == 0) as u8 } else { 0 };
                let d = 2.0 * (p.0 * (q.1 - r.1) + q.0 * (r.1 - p.1) + r.0 * (p.1 - q.1));
                if d.abs() < 1e-12 {
                    return self.line(polygon(&lines(&[p, q, r]), false));
                }
                let s = |p: (f64, f64)| p.0 * p.0 + p.1 * p.1;
                let c = ((s(p) * (q.1 - r.1) + s(q) * (r.1 - p.1) + s(r) * (p.1 - q.1)) / d, (s(p) * (r.0 - q.0) + s(q) * (p.0 - r.0) + s(r) * (q.0 - p.0)) / d);
                let angle = |p: (f64, f64)| (p.1 - c.1).atan2(p.0 - c.0);
                let tau = std::f64::consts::TAU;
                let mut sweep = (angle(r) - angle(p)).rem_euclid(tau);
                if (angle(q) - angle(p)).rem_euclid(tau) > sweep {
                    sweep -= tau;
                }
                let rad = (p.0 - c.0).hypot(p.1 - c.1) as f32;
                let mut o = Path::new();
                arc(&mut o, [c.0 as f32, c.1 as f32, rad, rad], angle(p) as f32, sweep as f32, close);
                if close > 0 { self.area(o, false) } else { self.line(o) }
            }
            15 | 16 | 20 => {
                let (c, u, v, r) = (a.point(), a.point(), a.point(), a.vdc() as f32);
                let close = if id == 16 { 1 + (a.choice(&["PIE", "CHORD"]) == 0) as u8 } else { 0 };
                let (u, v) = (u.1.atan2(u.0), v.1.atan2(v.0));
                let tau = std::f64::consts::TAU;
                let mut sweep = if id == 20 { -(u - v).rem_euclid(tau) } else { (v - u).rem_euclid(tau) };
                if sweep.abs() < 1e-9 {
                    sweep = tau;
                }
                let mut o = Path::new();
                arc(&mut o, [c.0 as f32, c.1 as f32, r, r], u as f32, sweep as f32, close);
                if close > 0 { self.area(o, false) } else { self.line(o) }
            }
            17..=19 => {
                // The centre and the ends of two radii that belong together.
                let (c, p, q) = (a.point(), a.point(), a.point());
                let (x, y) = ((p.0 - c.0, p.1 - c.1), (q.0 - c.0, q.1 - c.1));
                let d = x.0 * y.1 - x.1 * y.0;
                let tau = std::f64::consts::TAU;
                let (mut from, mut sweep, mut close) = (0.0, tau, 1);
                if id > 17 {
                    // Directions in the ellipse as if it was a circle.
                    let mut angle = || {
                        let v = a.point();
                        if d.abs() < 1e-12 { 0.0 } else { ((x.0 * v.1 - x.1 * v.0) / d).atan2((v.0 * y.1 - v.1 * y.0) / d) }
                    };
                    let (u, v) = (angle(), angle());
                    from = u;
                    sweep = if d > 0.0 { (v - u).rem_euclid(tau) } else { -(u - v).rem_euclid(tau) };
                    // Seen in the ellipse, the way round is the same.
                    if d < 0.0 {
                        sweep = (v - u).rem_euclid(tau);
                    }
                    if sweep.abs() < 1e-9 {
                        sweep = tau;
                    }
                    close = if id == 19 { 1 + (a.choice(&["PIE", "CHORD"]) == 0) as u8 } else { 0 };
                }
                let mut o = Path::new();
                arc(&mut o, [0.0, 0.0, 1.0, 1.0], from as f32, sweep as f32, close);
                let o = o.transformed(&Matrix::new(x.0 as f32, x.1 as f32, y.0 as f32, y.1 as f32, c.0 as f32, c.1 as f32));
                if close > 0 { self.area(o, false) } else { self.line(o) }
            }
            24 | 25 => {
                let (order, n) = (a.int().clamp(2, 20) as usize, a.int().clamp(0, 100_000) as usize);
                let pts: Vec<(f64, f64)> = (0..n).map(|_| a.point()).collect();
                let knots: Vec<f64> = (0..n + order).map(|_| a.real()).collect();
                let (from, to) = (a.real(), a.real());
                let w: Vec<f64> = if id == 25 { (0..n).map(|_| a.real()).collect() } else { vec![1.0; n] };
                self.line(polygon(&lines(&spline(order - 1, &pts, &knots, &w, from, to)), false));
            }
            26 => {
                let joined = a.index() == 2;
                let p = a.points();
                let mut o = Path::new();
                let q = |i: usize| (p[i].0 as f32, p[i].1 as f32);
                let mut i = 0;
                while i + 3 < p.len() {
                    if i == 0 || !joined {
                        o.move_to(q(i).0, q(i).1);
                    }
                    o.curve_to(q(i + 1).0, q(i + 1).1, q(i + 2).0, q(i + 2).1, q(i + 3).0, q(i + 3).1);
                    i += if joined { 3 } else { 4 };
                }
                self.line(o);
            }
            _ => {}
        }
    }

    /// Cells of colour between three corners.
    fn cells(&mut self, a: &mut Args) {
        let (p, q, r) = (a.point(), a.point(), a.point());
        let (nx, ny) = (a.int().max(0) as usize, a.int().max(0) as usize);
        let bits = a.int();
        if nx == 0 || ny == 0 || nx.saturating_mul(ny) > 100_000_000 {
            return;
        }
        let s = &self.s;
        let mut px = vec![0u8; nx * ny * 3];
        if let Args::Binary(b, w) = a {
            let packed = b.u16() == 1;
            let bits = if bits == 0 { if s.direct { w.colour } else { w.colour_index } } else { bits as u32 }.clamp(1, 32);
            // Rows begin at even places.
            let from = b.p;
            let d = b.d;
            let mut at = from * 8;
            let get = |at: &mut usize, n: u32| {
                let mut v = 0u64;
                for _ in 0..n {
                    v = v << 1 | (d.get(*at >> 3).copied().unwrap_or(0) >> (7 - (*at & 7)) & 1) as u64;
                    *at += 1;
                }
                v
            };
            let most = ((1u64 << bits) - 1) as f64;
            let color = |at: &mut usize| -> [u8; 3] {
                if s.direct {
                    std::array::from_fn(|_| (get(at, bits) as f64 / most * 255.0) as u8)
                } else {
                    s.index(get(at, bits) as usize)
                }
            };
            for row in px.chunks_exact_mut(nx * 3) {
                at = (at - from * 8).next_multiple_of(16) + from * 8;
                if at >> 3 > d.len() {
                    break;
                }
                if packed {
                    for c in row.chunks_exact_mut(3) {
                        c.copy_from_slice(&color(&mut at));
                    }
                    continue;
                }
                let mut x = 0;
                while x < nx && at >> 3 < d.len() {
                    // A count, then the colour that repeats.
                    let n = (0..w.int).fold(0usize, |v, _| {
                        let b = d.get(at >> 3).copied().unwrap_or(0) >> (7 - (at & 7)) & 1;
                        at += 1;
                        v << 1 | b as usize
                    });
                    let c = color(&mut at);
                    for o in row[x * 3..].chunks_exact_mut(3).take(n) {
                        o.copy_from_slice(&c);
                    }
                    x += n.max(1);
                }
            }
        } else {
            for c in px.chunks_exact_mut(3) {
                if !a.left() {
                    break;
                }
                c.copy_from_slice(&s.colour(a));
            }
        }
        let Some(page) = &mut self.page else { return };
        let image = Image { w: nx as u32, h: ny as u32, n: 3, gray: false, data: Arc::new(px), interpolate: false, file: None, extra: None };
        // Rows go from the first corner to the third, and on to the second.
        let m = Matrix::new((r.0 - p.0) as f32, (r.1 - p.1) as f32, (q.0 - r.0) as f32, (q.1 - r.1) as f32, p.0 as f32, p.1 as f32);
        page.k.image(image, m.concat(&page.m));
    }

    fn attribute(&mut self, id: u16, a: &mut Args) {
        let s = &mut self.s;
        // Widths are in units or a number, as their mode says.
        let size = |s: &State, a: &mut Args, mode: usize| if s.modes[mode] == 0 { a.vdc() } else { a.real() };
        match id {
            2 => s.line.kind = a.index(),
            3 => s.line.width = size(s, a, 0),
            4 => s.line.color = s.colour(a),
            6 => s.marker.0 = a.index(),
            7 => s.marker.1 = size(s, a, 1),
            8 => s.marker.2 = s.colour(a),
            10 => s.font = a.index().max(0) as usize,
            12 => s.stretch = a.real(),
            13 => s.space = a.real(),
            14 => s.ink = s.colour(a),
            15 => s.height = a.vdc(),
            16 => {
                s.up = a.point();
                s.base = a.point();
            }
            17 => s.path = a.choice(&["RIGHT", "LEFT", "UP", "DOWN"]),
            18 => {
                let h = a.choice(&["NORMHORIZ", "LEFT", "CTR", "RIGHT", "CONTHORIZ"]);
                let v = a.choice(&["NORMVERT", "TOP", "CAP", "HALF", "BASE", "BOTTOM", "CONTVERT"]);
                s.align = (h, v, a.real(), a.real());
            }
            22 => s.fill.0 = a.choice(&["HOLLOW", "SOLID", "PAT", "HATCH", "EMPTY", "GEOPAT", "INTERP"]),
            23 => s.fill.1 = s.colour(a),
            24 => s.fill.2 = a.index(),
            25 => s.fill.3 = a.index(),
            27 => s.edge.kind = a.index(),
            28 => s.edge.width = size(s, a, 2),
            29 => s.edge.color = s.colour(a),
            30 => s.edges = a.choice(&["OFF", "ON"]) == 1,
            32 => {
                // Patterns count as the mean of their colours.
                let (i, n) = (a.index(), a.int().saturating_mul(a.int()).clamp(0, 65_536));
                let _bits = a.int();
                let mut sum = [0u32; 3];
                let mut k = 0;
                while k < n && a.left() {
                    for (s, c) in sum.iter_mut().zip(s.colour(a)) {
                        *s += c as u32;
                    }
                    k += 1;
                }
                if k > 0 {
                    s.patterns.insert(i, sum.map(|v| (v / k as u32) as u8));
                }
            }
            34 => {
                let mut i = a.whole(|w| w.colour_index, false) as usize;
                while a.left() && i < 65_536 {
                    let c = s.direct(a);
                    if i >= s.table.len() {
                        s.table.resize(i + 1, [0; 3]);
                    }
                    s.table[i] = c;
                    i += 1;
                }
            }
            37 => s.line.cap = a.index(),
            38 => s.line.join = a.index(),
            44 => s.edge.cap = a.index(),
            45 => s.edge.join = a.index(),
            _ => {}
        }
    }
}

/// Points of a curve by its degree, points, knots and weights.
fn spline(degree: usize, p: &[(f64, f64)], k: &[f64], w: &[f64], from: f64, to: f64) -> Vec<(f64, f64)> {
    let n = p.len();
    if n <= degree || k.len() < n + degree + 1 || k.windows(2).any(|w| w[1] < w[0]) {
        return p.to_vec();
    }
    let (a, b) = (from.max(k[degree]), to.min(k[n]));
    let (a, b) = if b > a { (a, b) } else { (k[degree], k[n]) };
    let steps = (n * 10).clamp(20, 5000);
    (0..=steps).map(|i| {
        let t = a + (b - a) * i as f64 / steps as f64;
        let s = (degree..n).rev().find(|s| k[*s] <= t).unwrap_or(degree);
        let mut q: Vec<[f64; 3]> = (0..=degree).map(|j| s + j - degree).map(|j| { let w = if w[j] > 0.0 { w[j] } else { 1.0 }; [p[j].0 * w, p[j].1 * w, w] }).collect();
        for r in 1..=degree {
            for j in (r..=degree).rev() {
                let i = s + j - degree;
                let d = k[i + degree + 1 - r] - k[i];
                let f = if d > 0.0 { (t - k[i]) / d } else { 0.0 };
                for c in 0..3 {
                    q[j][c] = q[j - 1][c] * (1.0 - f) + q[j][c] * f;
                }
            }
        }
        (q[degree][0] / q[degree][2], q[degree][1] / q[degree][2])
    }).collect()
}

/// Family, weight and slant from a font's name.
fn face(n: &str) -> (String, bool, bool) {
    let l = n.to_ascii_lowercase();
    let has = |t: &str| l.contains(t);
    let family = if has("times") || has("roman") || has("serif") && !has("sans") || has("palatino") || has("century") {
        "Times New Roman"
    } else if has("courier") || has("mono") || has("typewriter") {
        "Courier New"
    } else if has("symbol") {
        "Symbol"
    } else {
        "Arial"
    };
    (family.into(), has("bold") || has("demi") || has("black"), has("italic") || has("oblique"))
}

#[cfg(test)]
mod tests {
    use crate::raster::pixmap::Pixmap;
    use crate::{AnyDocument, RenderOptions};

    fn at(p: &Pixmap, x: f32, y: f32) -> [u8; 3] {
        p.row((p.h as f32 * y) as i32, (p.w as f32 * x) as i32)[..3].try_into().unwrap()
    }

    #[test]
    fn clear_text() {
        let d = b"BEGMF 'a'; MFVERSION 1; FONTLIST 'Helvetica', 'Times-Bold'; BEGPIC 'one'; COLRMODE direct; VDCEXT (0,0) (100,50); BEGPICBODY;
            INTSTYLE solid; FILLCOLR 255 0 0; RECT (10,10) (40,40); % a remark % FILLCOLR 0 0 255; INCRPOLYGON (60,10) (30,0) (0,30) (-30,0);
            CHARHEIGHT 5; TEXTFONTINDEX 2; TEXT (5,2) final 'It''s text'; ENDPIC; BEGPIC 'two'; BEGPICBODY; ENDPIC; ENDMF;";
        let doc = AnyDocument::from_bytes(d.to_vec(), "cgm").unwrap();
        assert_eq!((doc.page_count(), doc.text(0).trim()), (2, "It's text"));
        let p = doc.render(0, &RenderOptions::default()).unwrap();
        assert_eq!((at(&p, 0.25, 0.5), at(&p, 0.75, 0.5), at(&p, 0.5, 0.5)), ([255, 0, 0], [0, 0, 255], [255; 3]));
    }

    #[test]
    fn binary() {
        let mut d: Vec<u8> = Vec::new();
        let mut put = |class: u16, id: u16, data: &[u8]| {
            if data.len() < 31 {
                d.extend((class << 12 | id << 5 | data.len() as u16).to_be_bytes());
            } else {
                d.extend((class << 12 | id << 5 | 31).to_be_bytes());
                d.extend((data.len() as u16).to_be_bytes());
            }
            d.extend(data);
            d.resize(d.len().next_multiple_of(2), 0);
        };
        let ints = |v: &[i16]| v.iter().flat_map(|v| v.to_be_bytes()).collect::<Vec<u8>>();
        put(0, 1, b"\x01a");
        put(1, 1, &ints(&[1]));
        put(0, 3, b"\x01p");
        put(2, 6, &ints(&[0, 0, 100, 100]));
        put(0, 4, &[]);
        // Green for number five, then a disc of it.
        put(5, 34, &[5, 0, 255, 0]);
        put(5, 22, &ints(&[1]));
        put(5, 23, &[5]);
        put(4, 12, &ints(&[25, 25, 20]));
        // Two by two cells in the upper right quarter, one byte each.
        put(4, 9, &[&ints(&[50, 100, 100, 50, 100, 100, 2, 2, 8, 1])[..], &[5, 1, 1, 5]].concat());
        put(0, 5, &[]);
        put(0, 2, &[]);
        let doc = AnyDocument::from_bytes(d, "cgm").unwrap();
        let p = doc.render(0, &RenderOptions::default()).unwrap();
        assert_eq!((at(&p, 0.25, 0.75), at(&p, 0.75, 0.75)), ([0, 255, 0], [255; 3]));
        assert_eq!((at(&p, 0.6, 0.1), at(&p, 0.9, 0.1), at(&p, 0.9, 0.4)), ([0, 255, 0], [0; 3], [0, 255, 0]));
    }
}
