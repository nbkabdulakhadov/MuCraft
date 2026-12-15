//! AutoCAD's exchange format (DXF), in text and binary, of every version.
//!
//! What is drawn lies in space; it is seen from where the drawing's active
//! view looks and set on a sheet of paper as large as fits.

use super::{Label, Sketch};
use crate::formats::office::draw::{Draw, Fill, Gradient, GradientKind, Pen};
use crate::formats::office::fonts::Fonts;
use crate::geom::Matrix;
use crate::raster::path::Path;
use crate::util::codepage;
use std::borrow::Cow;
use std::collections::HashMap;
use std::f64::consts::TAU;
use std::sync::Arc;

type Group<'a> = (i32, Cow<'a, str>);

const BINARY: &[u8] = b"AutoCAD Binary DXF\r\n\x1a\0";

pub fn is_dxf(d: &[u8]) -> bool {
    if d.starts_with(BINARY) {
        return true;
    }
    let d = d.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(d);
    let mut lines = d.split(|b| *b == b'\n').map(|l| l.trim_ascii());
    // Comments may come first.
    for _ in 0..2000 {
        match (lines.next(), lines.next()) {
            (Some(b"999"), Some(_)) => {}
            (Some(b"0"), Some(v)) => return v.starts_with(b"SECTION"),
            _ => return false,
        }
    }
    false
}

/// The groups of a file: a code and a value each.
fn groups(d: &[u8]) -> Vec<Group<'_>> {
    if let Some(b) = d.strip_prefix(BINARY) {
        return binary(b);
    }
    let mut utf = d.starts_with(&[0xEF, 0xBB, 0xBF]);
    let d = d.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(d);
    let mut page = 1252;
    // Newer programs write UTF-8 without saying so.
    let open = std::str::from_utf8(d).is_ok();
    let mut lines = d.split(|b| *b == b'\n');
    let mut v: Vec<Group> = Vec::with_capacity(d.len() / 12);
    let mut last: &[u8] = b"";
    let mut wrong = 0;
    while let Some(c) = lines.next() {
        let Some(code) = std::str::from_utf8(c).ok().and_then(|c| c.trim().parse::<i32>().ok()) else {
            // Out of step: one line too many somewhere.
            wrong += 1;
            if wrong > 1000 {
                break;
            }
            continue;
        };
        let Some(t) = lines.next() else { break };
        let t = t.strip_suffix(b"\r").unwrap_or(t);
        match (last, code) {
            (b"$ACADVER", 1) => utf |= t.trim_ascii() >= b"AC1021",
            (b"$DWGCODEPAGE", 3) => page = code_page(&String::from_utf8_lossy(t)),
            _ => {}
        }
        last = if code == 9 { t.trim_ascii() } else { b"" };
        let text = match std::str::from_utf8(t) {
            Ok(s) if utf || open || s.is_ascii() => Cow::Borrowed(s),
            _ => Cow::Owned(codepage::decode(page, t)),
        };
        v.push((code, text));
    }
    v
}

fn code_page(n: &str) -> u16 {
    let n = n.trim().to_ascii_lowercase();
    let number = n.rsplit(['_', '-']).next().and_then(|d| d.trim_start_matches("dos").trim_start_matches("ansi").parse().ok());
    match (n.as_str(), number) {
        ("big5", _) => 950,
        ("ksc5601", _) => 949,
        ("gb2312", _) => 936,
        ("johab", _) => 1361,
        (n, Some(v)) if n.contains("8859") => 28590 + v,
        (_, Some(v)) => v,
        _ => 1252,
    }
}

fn binary(d: &[u8]) -> Vec<Group<'_>> {
    let mut v = Vec::new();
    let mut at = 0;
    // Codes take one byte in the oldest versions, two since release 13.
    let wide = d.get(1) == Some(&0);
    let mut page = 1252;
    let mut utf = false;
    let mut last = String::new();
    while at < d.len() {
        let code = if wide {
            let Some(b) = d.get(at..at + 2) else { break };
            at += 2;
            i16::from_le_bytes([b[0], b[1]]) as i32
        } else if d[at] == 255 {
            let Some(b) = d.get(at + 1..at + 3) else { break };
            at += 3;
            i16::from_le_bytes([b[0], b[1]]) as i32
        } else {
            at += 1;
            d[at - 1] as i32
        };
        let take = |at: &mut usize, n: usize| {
            let b = d.get(*at..*at + n);
            *at += n;
            b
        };
        let text = match code {
            10..=59 | 110..=149 | 210..=239 | 460..=469 | 1010..=1059 => take(&mut at, 8).map(|b| f64::from_le_bytes(b.try_into().unwrap()).to_string()),
            60..=79 | 170..=179 | 270..=289 | 370..=389 | 400..=409 | 1060..=1070 => take(&mut at, 2).map(|b| i16::from_le_bytes([b[0], b[1]]).to_string()),
            90..=99 | 420..=429 | 440..=459 | 1071 => take(&mut at, 4).map(|b| i32::from_le_bytes(b.try_into().unwrap()).to_string()),
            160..=169 => take(&mut at, 8).map(|b| i64::from_le_bytes(b.try_into().unwrap()).to_string()),
            290..=299 => take(&mut at, 1).map(|b| b[0].to_string()),
            310..=319 | 1004 => take(&mut at, 1).and_then(|n| take(&mut at, n[0] as usize)).map(|_| String::new()),
            _ => {
                let n = d[at.min(d.len())..].iter().position(|b| *b == 0);
                n.map(|n| {
                    let t = &d[at..at + n];
                    at += n + 1;
                    if utf { String::from_utf8_lossy(t).into_owned() } else { codepage::decode(page, t) }
                })
            }
        };
        let Some(text) = text else { break };
        match (last.as_str(), code) {
            ("$ACADVER", 1) => utf = text.as_str() >= "AC1021",
            ("$DWGCODEPAGE", 3) => page = code_page(&text),
            _ => {}
        }
        last = if code == 9 { text.clone() } else { String::new() };
        v.push((code, Cow::Owned(text)));
    }
    v
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct P(f64, f64, f64);

impl P {
    fn add(self, o: P) -> P {
        P(self.0 + o.0, self.1 + o.1, self.2 + o.2)
    }
    fn sub(self, o: P) -> P {
        P(self.0 - o.0, self.1 - o.1, self.2 - o.2)
    }
    fn mul(self, k: f64) -> P {
        P(self.0 * k, self.1 * k, self.2 * k)
    }
    fn cross(self, o: P) -> P {
        P(self.1 * o.2 - self.2 * o.1, self.2 * o.0 - self.0 * o.2, self.0 * o.1 - self.1 * o.0)
    }
    fn len(self) -> f64 {
        (self.0 * self.0 + self.1 * self.1 + self.2 * self.2).sqrt()
    }
    fn unit(self) -> P {
        let l = self.len();
        if l > 1e-300 { self.mul(1.0 / l) } else { self }
    }
}

/// A place and three directions.
#[derive(Clone, Copy, Debug)]
struct Frame {
    x: P,
    y: P,
    z: P,
    o: P,
}

impl Frame {
    const WORLD: Frame = Frame { x: P(1.0, 0.0, 0.0), y: P(0.0, 1.0, 0.0), z: P(0.0, 0.0, 1.0), o: P(0.0, 0.0, 0.0) };

    fn dir(&self, p: P) -> P {
        self.x.mul(p.0).add(self.y.mul(p.1)).add(self.z.mul(p.2))
    }
    fn at(&self, p: P) -> P {
        self.dir(p).add(self.o)
    }
    /// What is in `inner`, whose places are in this one.
    fn with(&self, i: &Frame) -> Frame {
        Frame { x: self.dir(i.x), y: self.dir(i.y), z: self.dir(i.z), o: self.at(i.o) }
    }
    /// The axes that an object has whose plane faces `n`.
    fn facing(n: P) -> Frame {
        let z = n.unit();
        if z.len() < 0.5 || z == P(0.0, 0.0, 1.0) {
            return Frame::WORLD;
        }
        let x = if z.0.abs() < 1.0 / 64.0 && z.1.abs() < 1.0 / 64.0 { P(0.0, 1.0, 0.0).cross(z) } else { P(0.0, 0.0, 1.0).cross(z) }.unit();
        Frame { x, y: z.cross(x).unit(), z, o: P::default() }
    }
}

/// A path in space: moves and lines have one point, curves three.
#[derive(Clone, Debug, Default)]
struct Track(Vec<(u8, [P; 3])>);

impl Track {
    fn go(&mut self, p: P) {
        self.0.push((0, [p; 3]));
    }
    fn line(&mut self, p: P) {
        self.0.push((1, [p; 3]));
    }
    fn close(&mut self) {
        self.0.push((3, [P::default(); 3]));
    }
    fn points(p: &[P], close: bool) -> Track {
        let mut t = Track::default();
        for (i, p) in p.iter().enumerate() {
            if i == 0 { t.go(*p) } else { t.line(*p) }
        }
        if close {
            t.close();
        }
        t
    }
    /// An arc around `c` with these half axes, from one angle over another;
    /// the first point is moved to when `start`, or a line is drawn to it.
    fn arc(&mut self, c: P, a: P, b: P, from: f64, sweep: f64, start: bool) {
        let n = (sweep.abs() / 0.8).ceil().clamp(1.0, 64.0);
        let d = sweep / n;
        let k = 4.0 / 3.0 * (d / 4.0).tan();
        let at = |s: f64, t: f64| c.add(a.mul(s)).add(b.mul(t));
        if start {
            self.go(at(from.cos(), from.sin()));
        }
        for i in 0..n as usize {
            let (s0, c0) = (from + d * i as f64).sin_cos();
            let (s1, c1) = (from + d * (i + 1) as f64).sin_cos();
            self.0.push((2, [at(c0 - k * s0, s0 + k * c0), at(c1 + k * s1, s1 - k * c1), at(c1, s1)]));
        }
    }
    /// On to `q` along an arc: `bulge` is the tangent of a quarter of it.
    fn bulge(&mut self, p: P, q: P, bulge: f64) {
        let (dx, dy) = (q.0 - p.0, q.1 - p.1);
        if bulge.abs() < 1e-9 || dx.hypot(dy) < 1e-300 || !bulge.is_finite() {
            return self.line(q);
        }
        let k = (1.0 - bulge * bulge) / (4.0 * bulge);
        let c = P((p.0 + q.0) / 2.0 - dy * k, (p.1 + q.1) / 2.0 + dx * k, p.2);
        let r = (p.0 - c.0).hypot(p.1 - c.1);
        self.arc(c, P(r, 0.0, 0.0), P(0.0, r, 0.0), (p.1 - c.1).atan2(p.0 - c.0), 4.0 * bulge.atan(), false);
    }
    fn through(&self, f: &Frame) -> Track {
        Track(self.0.iter().map(|(v, p)| (*v, p.map(|p| f.at(p)))).collect())
    }
}

/// Points of a curve by its degree, knots, points and weights.
fn nurbs(degree: usize, knots: &[f64], pts: &[P], weights: &[f64]) -> Vec<P> {
    let n = pts.len();
    let degree = degree.clamp(1, 20).min(n.saturating_sub(1)).max(1);
    if n < 2 || n > 100_000 {
        return pts.to_vec();
    }
    let mut k: Vec<f64> = knots.to_vec();
    if k.len() != n + degree + 1 {
        // Evenly, through the first and the last point.
        k = (0..n + degree + 1).map(|i| (i as f64 - degree as f64).clamp(0.0, (n - degree) as f64)).collect();
    }
    for i in 1..k.len() {
        k[i] = k[i].max(k[i - 1]);
    }
    let each = if degree == 1 { 1 } else { (4000 / n).clamp(4, 16) };
    let mut out = Vec::new();
    for s in degree..n {
        let (a, b) = (k[s], k[s + 1]);
        if b - a <= 0.0 {
            continue;
        }
        for i in 0..=each {
            if i == 0 && !out.is_empty() {
                continue;
            }
            let t = a + (b - a) * i as f64 / each as f64;
            let mut q: Vec<[f64; 4]> = (0..=degree).map(|j| s + j - degree).map(|j| { let w = weights.get(j).copied().filter(|w| *w > 0.0).unwrap_or(1.0); [pts[j].0 * w, pts[j].1 * w, pts[j].2 * w, w] }).collect();
            for r in 1..=degree {
                for j in (r..=degree).rev() {
                    let i = s + j - degree;
                    let d = k[i + degree + 1 - r] - k[i];
                    let f = if d > 0.0 { (t - k[i]) / d } else { 0.0 };
                    for c in 0..4 {
                        q[j][c] = q[j - 1][c] * (1.0 - f) + q[j][c] * f;
                    }
                }
            }
            let v = q[degree];
            out.push(P(v[0] / v[3], v[1] / v[3], v[2] / v[3]));
        }
    }
    out
}

/// A smooth curve through points.
fn smooth(p: &[P], closed: bool) -> Track {
    let mut t = Track::default();
    let n = p.len();
    if n < 3 {
        return Track::points(p, closed);
    }
    let at = |i: i64| if closed { p[i.rem_euclid(n as i64) as usize] } else { p[i.clamp(0, n as i64 - 1) as usize] };
    t.go(p[0]);
    for i in 0..(if closed { n } else { n - 1 }) as i64 {
        let (a, b, c, d) = (at(i - 1), at(i), at(i + 1), at(i + 2));
        t.0.push((2, [b.add(c.sub(a).mul(1.0 / 6.0)), c.sub(d.sub(b).mul(1.0 / 6.0)), c]));
    }
    t
}

/// The object between two groups of code 0.
#[derive(Clone, Copy)]
struct Entity<'a> {
    kind: &'a str,
    g: &'a [Group<'a>],
}

impl<'a> Entity<'a> {
    fn text(&self, code: i32) -> Option<&'a str> {
        self.g.iter().find(|g| g.0 == code).map(|g| &*g.1)
    }
    fn num(&self, code: i32) -> Option<f64> {
        value(self.text(code)?)
    }
    fn or(&self, code: i32, usual: f64) -> f64 {
        self.num(code).unwrap_or(usual)
    }
    fn int(&self, code: i32) -> i64 {
        self.or(code, 0.0) as i64
    }
    fn point(&self, code: i32) -> P {
        P(self.or(code, 0.0), self.or(code + 10, 0.0), self.or(code + 20, 0.0))
    }
    fn has(&self, code: i32) -> bool {
        self.g.iter().any(|g| g.0 == code)
    }
    fn plane(&self) -> Frame {
        if self.has(210) || self.has(220) || self.has(230) { Frame::facing(P(self.or(210, 0.0), self.or(220, 0.0), self.or(230, 1.0))) } else { Frame::WORLD }
    }
    fn nums(&self, code: i32) -> Vec<f64> {
        self.g.iter().filter(|g| g.0 == code).map(|g| value(&g.1).unwrap_or(0.0)).collect()
    }
    /// All the points with this code, with the z that follows them.
    fn points(&self, code: i32) -> Vec<P> {
        let mut v: Vec<P> = Vec::new();
        for (c, t) in self.g {
            let n = || value(t).unwrap_or(0.0);
            if *c == code {
                v.push(P(n(), 0.0, 0.0));
            } else if let Some(p) = v.last_mut() {
                if *c == code + 10 {
                    p.1 = n();
                } else if *c == code + 20 {
                    p.2 = n();
                }
            }
        }
        v
    }
}

fn value(t: &str) -> Option<f64> {
    let t = t.trim();
    t.parse::<f64>().ok().or_else(|| t.replace(',', ".").parse().ok()).filter(|v| v.is_finite() && v.abs() < 1e300)
}

/// Splits groups into objects.
fn objects<'a>(g: &'a [Group<'a>]) -> Vec<Entity<'a>> {
    let mut v = Vec::new();
    let mut at = g.iter().position(|g| g.0 == 0);
    while let Some(i) = at {
        let end = g[i + 1..].iter().position(|g| g.0 == 0).map(|n| i + 1 + n);
        v.push(Entity { kind: g[i].1.trim(), g: &g[i + 1..end.unwrap_or(g.len())] });
        at = end;
    }
    v
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Ink {
    /// What is dark on paper and light on a screen.
    Plain,
    Rgb([u8; 3]),
}

impl Ink {
    fn rgb(self) -> [u8; 3] {
        match self {
            Ink::Plain => [0; 3],
            Ink::Rgb(c) => c,
        }
    }
    /// For lines and text, which white paper would hide.
    fn seen(self) -> [u8; 3] {
        match self.rgb() {
            [255, 255, 255] => [0; 3],
            c => c,
        }
    }
}

/// AutoCAD's numbered colours.
fn indexed(i: i64) -> Ink {
    Ink::Rgb(match i {
        1 => [255, 0, 0],
        2 => [255, 255, 0],
        3 => [0, 255, 0],
        4 => [0, 255, 255],
        5 => [0, 0, 255],
        6 => [255, 0, 255],
        8 => [128; 3],
        9 => [192; 3],
        10..=249 => {
            let hue = (i / 10 - 1) as f64 * 15.0 / 60.0;
            let v = [1.0, 0.8, 0.6, 0.5, 0.3][(i % 10 / 2) as usize] * 255.0;
            let low = if i % 2 == 1 { 0.5 } else { 0.0 };
            let part = |shift: f64| {
                let h = (hue + shift).rem_euclid(6.0);
                let k = if h < 1.0 { h } else if h < 3.0 { 1.0 } else if h < 4.0 { 4.0 - h } else { 0.0 };
                (v * (low + (1.0 - low) * k)) as u8
            };
            [part(2.0), part(0.0), part(4.0)]
        }
        250..=255 => [[51, 91, 132, 173, 214, 255][(i - 250) as usize]; 3],
        _ => return Ink::Plain,
    })
}

struct Layer {
    ink: Ink,
    dash: String,
    weight: f64,
    hidden: bool,
}

/// What objects of a block take over from where it is put.
#[derive(Clone)]
struct Context {
    frame: Frame,
    ink: Ink,
    weight: f64,
    dash: Vec<f64>,
    layer: String,
    depth: u8,
}

enum Shape {
    Line(Track, f32, Vec<f64>),
    Fill(Track),
    Shade(Track, Arc<Gradient>),
    /// Lines that are seen inside of a shape only.
    Hatch(Track, Vec<(P, P)>, Vec<f64>),
    Dot(P),
    /// Place, direction and up for one em, the text and its look.
    Text(P, P, P, String, Box<Label>),
    /// Another view of everything, clipped.
    View(Track, Vec<Item>),
}

struct Item {
    shape: Shape,
    ink: Ink,
}

struct Block<'a> {
    base: P,
    list: Vec<Entity<'a>>,
}

struct Drawing<'a, 'f> {
    layers: HashMap<String, Layer>,
    dashes: HashMap<String, Vec<f64>>,
    /// Font, bold, italic, width and slant of text styles.
    styles: HashMap<String, (String, bool, bool, f64, f64)>,
    blocks: HashMap<String, Block<'a>>,
    vars: HashMap<String, f64>,
    fonts: &'f Fonts,
    count: usize,
}

const MOST: usize = 300_000;

fn name(t: &str) -> String {
    t.trim().to_uppercase()
}

/// The font for the file that a text style names.
fn font_of(file: &str, family: Option<&str>) -> (String, bool, bool) {
    if let Some(f) = family.filter(|f| !f.trim().is_empty()) {
        return (f.trim().to_string(), false, false);
    }
    let f = file.rsplit(['/', '\\']).next().unwrap_or("").to_ascii_lowercase();
    let (stem, kind) = f.rsplit_once('.').unwrap_or((&f, "shx"));
    if kind != "ttf" && kind != "ttc" && kind != "otf" {
        let serif = stem.contains("romanc") || stem.contains("romant") || stem.contains("italic") || stem.contains("times");
        return (if serif { "Times New Roman" } else { "Arial" }.into(), false, stem.contains("italic"));
    }
    let known = [("arialbi", "Arial", true, true), ("arialbd", "Arial", true, false), ("ariali", "Arial", false, true), ("arialn", "Arial Narrow", false, false), ("arial", "Arial", false, false), ("timesbi", "Times New Roman", true, true), ("timesbd", "Times New Roman", true, false), ("timesi", "Times New Roman", false, true), ("times", "Times New Roman", false, false), ("courbd", "Courier New", true, false), ("cour", "Courier New", false, false), ("calibri", "Calibri", false, false), ("verdana", "Verdana", false, false), ("tahoma", "Tahoma", false, false), ("symbol", "Symbol", false, false), ("isocp", "Arial Narrow", false, false)];
    known.iter().find(|k| stem.starts_with(k.0)).map_or((stem.to_string(), false, false), |k| (k.1.to_string(), k.2, k.3))
}

impl<'a> Drawing<'a, '_> {
    fn var(&self, n: &str, usual: f64) -> f64 {
        self.vars.get(n).copied().unwrap_or(usual)
    }

    fn tables(&mut self, list: &[Entity<'a>]) {
        for e in list {
            let Some(n) = e.text(2) else { continue };
            match e.kind {
                "LAYER" => {
                    let c = e.or(62, 7.0) as i64;
                    let ink = e.num(420).map_or_else(|| indexed(c.abs()), |v| Ink::Rgb(rgb(v)));
                    let hidden = c < 0 || e.int(70) & 1 != 0 || e.num(290) == Some(0.0) || name(n) == "DEFPOINTS";
                    self.layers.insert(name(n), Layer { ink, dash: name(e.text(6).unwrap_or("")), weight: e.or(370, -3.0), hidden });
                }
                "LTYPE" => drop(self.dashes.insert(name(n), e.nums(49))),
                "STYLE" => {
                    let face = e.text(1000).filter(|f| !f.contains('\\'));
                    let (f, b, i) = font_of(e.text(3).unwrap_or(""), face);
                    let flags = e.int(1071);
                    self.styles.insert(name(n), (f, b || flags >> 25 & 1 == 1, i || flags >> 24 & 1 == 1, e.or(41, 1.0).clamp(0.01, 100.0), e.or(50, 0.0)));
                }
                _ => {}
            }
        }
    }

    /// Draws objects; `out` gets what is seen.
    fn draw(&mut self, list: &[Entity<'a>], c: &Context, out: &mut Vec<Item>) {
        let mut i = 0;
        while i < list.len() {
            let e = &list[i];
            i += 1;
            // What belongs to the object comes after it, up to an end.
            let mut parts = &list[i..i];
            if matches!(e.kind, "POLYLINE") || e.kind == "INSERT" && e.int(66) == 1 {
                let n = list[i..].iter().position(|p| !matches!(p.kind, "VERTEX" | "ATTRIB")).unwrap_or(list.len() - i);
                parts = &list[i..i + n];
                i += n;
            }
            if self.count >= MOST {
                return;
            }
            self.count += 1;
            let own = name(e.text(8).unwrap_or("0"));
            let layer = if own == "0" && c.depth > 0 { c.layer.clone() } else { own };
            let l = self.layers.get(&layer);
            if e.int(60) == 1 || l.is_some_and(|l| l.hidden) {
                continue;
            }
            // Colour, dashes and width of its own, of the block's or layer's.
            let ink = match (e.num(420), e.num(62).map(|v| v as i64)) {
                (Some(v), _) => Ink::Rgb(rgb(v)),
                (_, Some(0)) => c.ink,
                (_, Some(v @ 1..=255)) => indexed(v),
                _ => l.map_or(Ink::Plain, |l| l.ink),
            };
            let kind = name(e.text(6).unwrap_or("BYLAYER"));
            let scale = self.var("$LTSCALE", 1.0) * e.or(48, 1.0);
            let dash = match kind.as_str() {
                "BYBLOCK" => c.dash.clone(),
                _ => {
                    let n = if kind == "BYLAYER" { l.map_or("", |l| l.dash.as_str()) } else { kind.as_str() };
                    self.dashes.get(n).map(|d| d.iter().map(|v| v * scale).collect()).unwrap_or_default()
                }
            };
            let weight = match e.or(370, -1.0) {
                v if v == -1.0 => l.map_or(-3.0, |l| l.weight),
                v if v == -2.0 => c.weight,
                v => v,
            };
            let mut s = Scene { d: self, c: Context { frame: c.frame, ink, weight, dash, layer, depth: c.depth }, out: &mut *out };
            s.entity(e, parts);
        }
    }
}

fn rgb(v: f64) -> [u8; 3] {
    let v = v as i64 as u32;
    [(v >> 16) as u8, (v >> 8) as u8, v as u8]
}

/// One object on its way to the paper.
struct Scene<'s, 'a, 'f> {
    d: &'s mut Drawing<'a, 'f>,
    c: Context,
    out: &'s mut Vec<Item>,
}

impl<'a> Scene<'_, 'a, '_> {
    fn push(&mut self, shape: Shape) {
        self.out.push(Item { shape, ink: self.c.ink });
    }

    /// Draws along a path given in a plane.
    fn line(&mut self, t: &Track, plane: &Frame) {
        let t = t.through(&self.c.frame.with(plane));
        let w = if self.c.weight >= 0.0 { (self.c.weight / 100.0 * 72.0 / 25.4).clamp(0.1, 6.0) } else { 0.3 };
        let k = self.c.frame.x.len().max(1e-300);
        let dash = self.c.dash.iter().map(|d| d * k).collect();
        self.push(Shape::Line(t, w as f32, dash));
    }

    fn fill(&mut self, t: &Track, plane: &Frame) {
        let t = t.through(&self.c.frame.with(plane));
        self.push(Shape::Fill(t));
    }

    fn entity(&mut self, e: &Entity<'a>, parts: &[Entity<'a>]) {
        let world = Frame::WORLD;
        match e.kind {
            "LINE" => {
                let (a, b) = (e.point(10), e.point(11));
                if e.or(39, 0.0) != 0.0 {
                    // With a height it is a wall.
                    let up = e.plane().z.mul(e.or(39, 0.0));
                    self.line(&Track::points(&[a, b, b.add(up), a.add(up)], true), &world);
                } else {
                    self.line(&Track::points(&[a, b], false), &world);
                }
            }
            "POINT" => {
                let p = self.c.frame.at(e.point(10));
                let mode = self.d.var("$PDMODE", 0.0) as i64;
                if mode == 1 {
                    return;
                }
                if mode & 7 == 0 && mode < 32 || self.d.var("$PDSIZE", 0.0) <= 0.0 {
                    return self.push(Shape::Dot(p));
                }
                let r = self.d.var("$PDSIZE", 0.0) / 2.0;
                let mut t = Track::default();
                let c = e.point(10);
                for (x, y) in match mode & 7 { 2 => vec![(1.0, 0.0), (0.0, 1.0)], 3 => vec![(1.0, 1.0), (1.0, -1.0)], 4 => vec![(0.0, 0.5)], _ => Vec::new() } {
                    t.go(c.sub(P(x * r, y * r, 0.0)));
                    t.line(c.add(P(x * r, y * r, 0.0)));
                }
                if mode & 32 != 0 {
                    t.arc(c, P(r * 0.6, 0.0, 0.0), P(0.0, r * 0.6, 0.0), 0.0, TAU, true);
                }
                if mode & 64 != 0 {
                    let q = r * 0.6;
                    t.0.extend(Track::points(&[c.add(P(-q, -q, 0.0)), c.add(P(q, -q, 0.0)), c.add(P(q, q, 0.0)), c.add(P(-q, q, 0.0))], true).0);
                }
                self.line(&t, &world);
            }
            "CIRCLE" | "ARC" => {
                let r = e.or(40, 0.0);
                let (from, sweep) = if e.kind == "ARC" { span(e.or(50, 0.0).to_radians(), e.or(51, 360.0).to_radians()) } else { (0.0, TAU) };
                let mut t = Track::default();
                t.arc(e.point(10), P(r, 0.0, 0.0), P(0.0, r, 0.0), from, sweep, true);
                if e.kind == "CIRCLE" {
                    t.close();
                }
                self.line(&t, &e.plane());
            }
            "ELLIPSE" => {
                let a = e.point(11);
                let n = if e.has(230) { P(e.or(210, 0.0), e.or(220, 0.0), e.or(230, 1.0)) } else { P(0.0, 0.0, 1.0) };
                let b = n.unit().cross(a).mul(e.or(40, 1.0));
                let (from, sweep) = span(e.or(41, 0.0), e.or(42, TAU));
                let mut t = Track::default();
                t.arc(e.point(10), a, b, from, sweep, true);
                if sweep >= TAU - 1e-9 {
                    t.close();
                }
                self.line(&t, &world);
            }
            "LWPOLYLINE" => {
                let z = e.or(38, 0.0);
                // Points with their widths and bulges.
                let all = e.or(43, 0.0);
                let mut v: Vec<(P, f64, f64, f64)> = Vec::new();
                for (c, t) in e.g {
                    let n = || value(t).unwrap_or(0.0);
                    match (c, v.last_mut()) {
                        (10, _) => v.push((P(n(), 0.0, z), all, all, 0.0)),
                        (20, Some(p)) => p.0 .1 = n(),
                        (40, Some(p)) => p.1 = n(),
                        (41, Some(p)) => p.2 = n(),
                        (42, Some(p)) => p.3 = n(),
                        _ => {}
                    }
                }
                self.polyline(&v, e.int(70) & 1 == 1, &e.plane());
            }
            "POLYLINE" => self.old_polyline(e, parts),
            "SPLINE" => {
                let (pts, fit) = (e.points(10), e.points(11));
                let t = if pts.len() > 1 { Track::points(&nurbs(e.or(71, 3.0) as usize, &e.nums(40), &pts, &e.nums(41)), e.int(70) & 1 == 1) } else { smooth(&fit, e.int(70) & 1 == 1) };
                self.line(&t, &world);
            }
            "SOLID" | "TRACE" => {
                let p: Vec<P> = (10..14).filter(|c| e.has(*c)).map(|c| e.point(c)).collect();
                // The last two are the other way round.
                let p = if p.len() == 4 { vec![p[0], p[1], p[3], p[2]] } else { p };
                self.fill(&Track::points(&p, true), &e.plane());
            }
            "3DFACE" => {
                let p: Vec<P> = (10..14).filter(|c| e.has(*c)).map(|c| e.point(c)).collect();
                let hidden = e.int(70);
                let mut t = Track::default();
                for i in 0..p.len() {
                    let q = p[(i + 1) % p.len()];
                    if hidden >> i & 1 == 0 && p[i] != q {
                        t.go(p[i]);
                        t.line(q);
                    }
                }
                self.line(&t, &world);
            }
            "TEXT" => self.text(e, &decoded(e.text(1).unwrap_or(""))),
            "ATTRIB" if e.int(70) & 1 == 0 => self.text(e, &decoded(e.text(1).unwrap_or(""))),
            "ATTDEF" if self.c.depth == 0 => self.text(e, &decoded(e.text(2).unwrap_or(""))),
            "ATTDEF" if e.int(70) & 3 == 2 => self.text(e, &decoded(e.text(1).unwrap_or(""))),
            "MTEXT" => self.mtext(e),
            "INSERT" => self.insert(e, parts),
            "DIMENSION" | "ARC_DIMENSION" | "LARGE_RADIAL_DIMENSION" => {
                let n = name(e.text(2).unwrap_or(""));
                if self.d.blocks.get(&n).is_some_and(|b| !b.list.is_empty()) {
                    self.block(&n, &Frame::WORLD);
                } else {
                    self.dimension(e);
                }
            }
            "ACAD_TABLE" => {
                let n = name(e.text(2).unwrap_or(""));
                self.block(&n, &Frame { o: e.point(10), ..Frame::WORLD });
            }
            "LEADER" => {
                let p = e.points(10);
                let t = if e.int(72) == 1 { smooth(&p, false) } else { Track::points(&p, false) };
                self.line(&t, &world);
                if e.or(71, 1.0) == 1.0 && p.len() > 1 {
                    self.arrow(p[0], p[1]);
                }
            }
            "MULTILEADER" | "MLEADER" => {
                // Lines of points between braces; then its text.
                let p = e.points(10);
                if p.len() > 1 {
                    self.line(&Track::points(&p[1..], false), &world);
                }
                if let Some(t) = e.text(304) {
                    let at = if e.has(12) { e.point(12) } else { p.first().copied().unwrap_or_default() };
                    self.paragraphs(t, at, P(1.0, 0.0, 0.0), &Frame::WORLD, e.or(41, 2.5).max(1e-6), 0.0, 1, 1.0, "STANDARD");
                }
            }
            "MLINE" => self.mline(e),
            "RAY" | "XLINE" => {
                // Without end; as far as the rest of the drawing goes.
                let (p, d) = (e.point(10), e.point(11));
                let far = (self.d.var("$EXTMAX.X", 100.0) - self.d.var("$EXTMIN.X", 0.0)).abs().clamp(1.0, 1e7);
                let from = if e.kind == "RAY" { p } else { p.sub(d.mul(far)) };
                self.line(&Track::points(&[from, p.add(d.mul(far))], false), &world);
            }
            "HATCH" | "MPOLYGON" => self.hatch(e),
            "WIPEOUT" => {
                let (o, u, v) = (e.point(10), e.point(11), e.point(12));
                let p: Vec<P> = e.points(14).iter().map(|q| o.add(u.mul(q.0 + 0.5)).add(v.mul(0.5 - q.1))).collect();
                self.c.ink = Ink::Rgb([255; 3]);
                self.fill(&Track::points(&p, true), &world);
            }
            "IMAGE" => {
                // The picture is in a file of its own; its frame is shown.
                let (o, u, v) = (e.point(10), e.point(11).mul(e.or(13, 1.0)), e.point(12).mul(e.or(23, 1.0)));
                self.line(&Track::points(&[o, o.add(u), o.add(u).add(v), o.add(v)], true), &world);
            }
            "TOLERANCE" => {
                let t = e.text(1).unwrap_or("").replace("%%v", " | ");
                let dir = if e.has(11) { e.point(11) } else { P(1.0, 0.0, 0.0) };
                let h = self.d.var("$DIMTXT", 2.5) * self.d.var("$DIMSCALE", 1.0).max(1e-9);
                self.paragraphs(&t, e.point(10), dir, &Frame::WORLD, h, 0.0, 4, 1.0, "STANDARD");
            }
            _ => {}
        }
    }

    fn polyline(&mut self, v: &[(P, f64, f64, f64)], closed: bool, plane: &Frame) {
        let n = v.len();
        if n == 0 {
            return;
        }
        let pairs = if closed && n > 1 { n } else { n - 1 };
        if v.iter().any(|p| p.1 > 0.0 || p.2 > 0.0) {
            // Each part as broad as it says at its two ends.
            for i in 0..pairs {
                let (a, b) = (&v[i], &v[(i + 1) % n]);
                let mut t = Track::default();
                t.go(a.0);
                t.bulge(a.0, b.0, a.3);
                let mut pts = vec![a.0];
                for (kind, q) in t.0.iter().skip(1) {
                    if *kind == 1 {
                        pts.push(q[0]);
                    } else {
                        let p = *pts.last().unwrap();
                        pts.extend((1..=8).map(|k| k as f64 / 8.0).map(|s| {
                            let r = 1.0 - s;
                            p.mul(r * r * r).add(q[0].mul(3.0 * r * r * s)).add(q[1].mul(3.0 * r * s * s)).add(q[2].mul(s * s * s))
                        }));
                    }
                }
                let m = pts.len();
                let (mut left, mut right) = (Vec::new(), Vec::new());
                for (k, p) in pts.iter().enumerate() {
                    let d = pts[(k + 1).min(m - 1)].sub(pts[k.saturating_sub(1)]).unit();
                    let w = (a.1 + (a.2 - a.1) * k as f64 / (m - 1).max(1) as f64) / 2.0;
                    left.push(P(p.0 - d.1 * w, p.1 + d.0 * w, p.2));
                    right.push(P(p.0 + d.1 * w, p.1 - d.0 * w, p.2));
                }
                right.reverse();
                left.extend(right);
                if a.1 > 0.0 || a.2 > 0.0 {
                    self.fill(&Track::points(&left, true), plane);
                } else {
                    self.line(&Track::points(&pts, false), plane);
                }
            }
            return;
        }
        let mut t = Track::default();
        t.go(v[0].0);
        for i in 0..pairs {
            t.bulge(v[i].0, v[(i + 1) % n].0, v[i].3);
        }
        if closed {
            t.close();
        }
        self.line(&t, plane);
    }

    fn old_polyline(&mut self, e: &Entity, parts: &[Entity]) {
        let flags = e.int(70);
        let vertex: Vec<&Entity> = parts.iter().filter(|p| p.kind == "VERTEX").collect();
        if flags & 64 != 0 {
            // Faces that name their corners; below zero the edge is hidden.
            let pts: Vec<P> = vertex.iter().filter(|v| v.int(70) & 64 != 0).map(|v| v.point(10)).collect();
            let mut t = Track::default();
            for f in vertex.iter().filter(|v| v.int(70) & 192 == 128) {
                let n: Vec<i64> = (71..75).map(|c| f.int(c)).filter(|n| *n != 0).collect();
                for (i, a) in n.iter().enumerate() {
                    let b = n[(i + 1) % n.len()];
                    if let (true, Some(p), Some(q)) = (*a > 0, pts.get(a.unsigned_abs() as usize - 1), pts.get(b.unsigned_abs() as usize - 1)) {
                        t.go(*p);
                        t.line(*q);
                    }
                }
            }
            return self.line(&t, &Frame::WORLD);
        }
        if flags & 16 != 0 {
            let smoothed = vertex.iter().any(|v| v.int(70) & 8 != 0);
            let pts: Vec<P> = vertex.iter().filter(|v| !smoothed || v.int(70) & 8 != 0).map(|v| v.point(10)).collect();
            let (m, n) = if smoothed { (e.int(73), e.int(74)) } else { (e.int(71), e.int(72)) };
            let (m, n) = (m.clamp(0, 10_000) as usize, n.clamp(0, 10_000) as usize);
            if m * n > pts.len() || m * n == 0 {
                return;
            }
            let mut t = Track::default();
            for i in 0..m {
                t.0.extend(Track::points(&pts[i * n..(i + 1) * n], flags & 32 != 0).0);
            }
            for j in 0..n {
                let column: Vec<P> = (0..m).map(|i| pts[i * n + j]).collect();
                t.0.extend(Track::points(&column, flags & 1 != 0).0);
            }
            return self.line(&t, &Frame::WORLD);
        }
        // The frame of a curve is not shown, only the curve.
        let v: Vec<&&Entity> = vertex.iter().filter(|v| v.int(70) & 16 == 0).collect();
        if flags & 8 != 0 {
            let pts: Vec<P> = v.iter().map(|v| v.point(10)).collect();
            return self.line(&Track::points(&pts, flags & 1 != 0), &Frame::WORLD);
        }
        let (z, a, b) = (e.or(30, 0.0), e.or(40, 0.0), e.or(41, 0.0));
        let v: Vec<(P, f64, f64, f64)> = v.iter().map(|v| (P(v.or(10, 0.0), v.or(20, 0.0), z), v.or(40, a), v.or(41, b), v.or(42, 0.0))).collect();
        self.polyline(&v, flags & 1 != 0, &e.plane());
    }

    /// Draws a block's objects, placed by `f`.
    fn block(&mut self, n: &str, f: &Frame) {
        if self.c.depth > 24 {
            return;
        }
        let Some(b) = self.d.blocks.get(n) else { return };
        let list = b.list.clone();
        let frame = self.c.frame.with(f).with(&Frame { o: b.base.mul(-1.0), ..Frame::WORLD });
        let c = Context { frame, depth: self.c.depth + 1, ..self.c.clone() };
        self.d.draw(&list, &c, self.out);
    }

    fn insert(&mut self, e: &Entity<'a>, parts: &[Entity<'a>]) {
        let n = name(e.text(2).unwrap_or(""));
        let (sx, sy, sz) = (e.or(41, 1.0), e.or(42, 1.0), e.or(43, 1.0));
        let (s, c) = e.or(50, 0.0).to_radians().sin_cos();
        let plane = e.plane();
        let (columns, rows) = (e.or(70, 1.0).clamp(1.0, 2000.0) as usize, e.or(71, 1.0).clamp(1.0, 2000.0) as usize);
        let (dx, dy) = (e.or(44, 0.0), e.or(45, 0.0));
        let empty = self.d.blocks.get(&n).is_none_or(|b| b.list.is_empty());
        'all: for r in 0..rows {
            for k in 0..columns {
                if empty || self.d.count >= MOST {
                    break 'all;
                }
                let (x, y) = (k as f64 * dx, r as f64 * dy);
                let o = e.point(10).add(P(x * c - y * s, x * s + y * c, 0.0));
                self.block(&n, &plane.with(&Frame { x: P(c * sx, s * sx, 0.0), y: P(-s * sy, c * sy, 0.0), z: P(0.0, 0.0, sz), o }));
            }
        }
        if !parts.is_empty() {
            // Values of attributes are where they say themselves.
            let c = Context { depth: self.c.depth + 1, ..self.c.clone() };
            self.d.draw(parts, &c, self.out);
        }
    }

    fn arrow(&mut self, tip: P, from: P) {
        let l = self.d.var("$DIMASZ", 2.5) * self.d.var("$DIMSCALE", 1.0).max(1e-9);
        let d = from.sub(tip).unit();
        let n = P(-d.1, d.0, 0.0).mul(l / 6.0);
        let b = tip.add(d.mul(l));
        self.fill(&Track::points(&[tip, b.add(n), b.sub(n)], true), &Frame::WORLD);
    }

    /// A dimension whose block is missing: its lines, arrows and measure.
    fn dimension(&mut self, e: &Entity) {
        let w = Frame::WORLD;
        let (a, b, at, middle) = (e.point(13), e.point(14), e.point(10), e.point(11));
        let mut measure = e.num(42);
        let kind = e.int(70) & 15;
        match kind {
            0 | 1 => {
                let d = if kind == 0 { let (s, c) = e.or(50, 0.0).to_radians().sin_cos(); P(c, s, 0.0) } else { b.sub(a).unit() };
                let n = P(-d.1, d.0, 0.0);
                let off = |p: P| p.add(n.mul((at.0 - p.0) * n.0 + (at.1 - p.1) * n.1));
                let (p, q) = (off(a), off(b));
                measure = measure.or(Some(q.sub(p).len()));
                let mut t = Track::points(&[a, p], false);
                t.0.extend(Track::points(&[b, q], false).0);
                t.0.extend(Track::points(&[p, q], false).0);
                self.line(&t, &w);
                self.arrow(p, q);
                self.arrow(q, p);
            }
            3 | 4 => {
                let p = e.point(15);
                measure = measure.or(Some(p.sub(at).len()));
                self.line(&Track::points(&[at, p, middle], false), &w);
                self.arrow(p, at);
            }
            _ => {
                let mut t = Track::points(&[a, at], false);
                t.0.extend(Track::points(&[b, at], false).0);
                self.line(&t, &w);
            }
        }
        let own = decoded(e.text(1).unwrap_or(""));
        let value = measure.map(|m| crate::formats::office::numfmt::general((m * 100.0).round() / 100.0)).unwrap_or_default();
        let value = match kind { 3 => format!("\u{D8}{value}"), 4 => format!("R{value}"), _ => value };
        let t = if own.trim().is_empty() { value } else { own.replace("<>", &value) };
        let h = self.d.var("$DIMTXT", 2.5) * self.d.var("$DIMSCALE", 1.0).max(1e-9);
        self.paragraphs(&t, middle, P(1.0, 0.0, 0.0), &w, h, 0.0, 5, 1.0, "STANDARD");
    }

    fn mline(&mut self, e: &Entity) {
        // At each point: the direction of the join, and how far along it
        // each line lies.
        let mut v: Vec<(P, P, P, Vec<f64>)> = Vec::new();
        let mut first = false;
        for (c, t) in e.g {
            let n = || value(t).unwrap_or(0.0);
            if *c == 11 {
                v.push((P(n(), 0.0, 0.0), P::default(), P::default(), Vec::new()));
                continue;
            }
            let Some(l) = v.last_mut() else { continue };
            match c {
                21 => l.0 .1 = n(),
                31 => l.0 .2 = n(),
                12 => l.1 .0 = n(),
                22 => l.1 .1 = n(),
                13 => l.2 .0 = n(),
                23 => l.2 .1 = n(),
                74 => first = true,
                41 if first => {
                    l.3.push(n());
                    first = false;
                }
                _ => {}
            }
        }
        let lines = v.iter().map(|l| l.3.len()).min().unwrap_or(0);
        for i in 0..lines {
            let p: Vec<P> = v.iter().map(|l| l.0.add(l.2.mul(l.3[i]))).collect();
            self.line(&Track::points(&p, e.int(71) & 2 != 0), &Frame::WORLD);
        }
    }

    fn hatch(&mut self, e: &Entity) {
        let mut g = e.g.iter().map(|g| (g.0, value(&g.1).unwrap_or(0.0))).peekable();
        // The plane's height, then the paths.
        let mut z = 0.0;
        while let Some((c, v)) = g.next_if(|g| g.0 != 91) {
            if c == 30 {
                z = v;
            }
        }
        let paths = g.next().map_or(0, |v| v.1 as usize);
        let mut t = Track::default();
        for _ in 0..paths.min(100_000) {
            while g.next_if(|g| g.0 != 92).is_some() {}
            let Some((_, kind)) = g.next() else { break };
            if kind as i64 & 2 != 0 {
                let mut v: Vec<(P, f64)> = Vec::new();
                while let Some((c, n)) = g.next_if(|g| !matches!(g.0, 97 | 92 | 75)) {
                    match (c, v.last_mut()) {
                        (10, _) => v.push((P(n, 0.0, z), 0.0)),
                        (20, Some(p)) => p.0 .1 = n,
                        (42, Some(p)) => p.1 = n,
                        _ => {}
                    }
                }
                if let Some(p) = v.first() {
                    t.go(p.0);
                }
                for i in 0..v.len() {
                    t.bulge(v[i].0, v[(i + 1) % v.len()].0, v[i].1);
                }
                t.close();
                continue;
            }
            // Edges; each kind has its own numbers.
            let mut edges: Vec<(i64, Vec<(i32, f64)>)> = Vec::new();
            while let Some((c, n)) = g.next_if(|g| !matches!(g.0, 97 | 92 | 75)) {
                match (c, edges.last_mut()) {
                    // A spline has a flag with the same code as an arc.
                    (72, _) => edges.push((n as i64, Vec::new())),
                    (93, _) => {}
                    (_, Some(l)) => l.1.push((c, n)),
                    _ => {}
                }
            }
            let mut start = true;
            for (kind, l) in edges {
                let n = |c: i32| l.iter().find(|x| x.0 == c).map_or(0.0, |x| x.1);
                let all = |c: i32| l.iter().filter(move |x| x.0 == c).map(|x| x.1);
                let pts = |c: i32| -> Vec<P> { all(c).zip(all(c + 10)).map(|(x, y)| P(x, y, z)).collect() };
                let mut edge = Track::default();
                match kind {
                    1 => edge = Track::points(&[P(n(10), n(20), z), P(n(11), n(21), z)], false),
                    2 | 3 => {
                        let c = P(n(10), n(20), z);
                        let (a, b) = if kind == 2 { (P(n(40), 0.0, 0.0), P(0.0, n(40), 0.0)) } else { let a = P(n(11), n(21), 0.0); (a, P(-a.1, a.0, 0.0).mul(n(40))) };
                        let (from, sweep) = span(n(50).to_radians(), n(51).to_radians());
                        // Clockwise ones count their angles that way too.
                        if n(73) == 0.0 { edge.arc(c, a, b, -from, -sweep, true) } else { edge.arc(c, a, b, from, sweep, true) }
                    }
                    4 => {
                        let w: Vec<f64> = all(42).collect();
                        edge = Track::points(&nurbs(n(94) as usize, &all(40).collect::<Vec<_>>(), &pts(10), &w), false);
                    }
                    _ => {}
                }
                for (i, (k, p)) in edge.0.into_iter().enumerate() {
                    t.0.push(if i == 0 && !start { (1, p) } else { (k, p) });
                    start = false;
                }
            }
            if !start {
                t.close();
            }
        }
        let plane = e.plane();
        if t.0.is_empty() {
            return;
        }
        if e.num(450) == Some(1.0) {
            let stops: Vec<(f64, [u8; 3])> = e.nums(463).into_iter().zip(e.g.iter().filter(|g| matches!(g.0, 421)).map(|g| rgb(value(&g.1).unwrap_or(0.0)))).collect();
            if stops.len() > 1 {
                let kind = if e.text(470).is_some_and(|n| n.contains("SPHER") || n.contains("CURVED")) { GradientKind::Radial(0.5, 0.5) } else { GradientKind::Linear(-e.or(460, 0.0).to_degrees() as f32) };
                let g = Gradient { stops: stops.iter().map(|s| (s.0 as f32, s.1, 1.0)).collect(), kind };
                return self.push(Shape::Shade(t.through(&self.c.frame.with(&plane)), Arc::new(g)));
            }
        }
        if e.int(70) == 1 || e.text(2).is_some_and(|n| name(n) == "SOLID") {
            return self.fill(&t, &plane);
        }
        // Families of lines: angle, a point, the way to the next line, dashes.
        let mut sets: Vec<(f64, P, P, Vec<f64>)> = Vec::new();
        for (c, n) in g {
            match (c, sets.last_mut()) {
                (53, _) => sets.push((n, P::default(), P::default(), Vec::new())),
                (43, Some(s)) => s.1 .0 = n,
                (44, Some(s)) => s.1 .1 = n,
                (45, Some(s)) => s.2 .0 = n,
                (46, Some(s)) => s.2 .1 = n,
                (49, Some(s)) => s.3.push(n),
                _ => {}
            }
        }
        let (mut lo, mut hi) = (P(f64::MAX, f64::MAX, 0.0), P(f64::MIN, f64::MIN, 0.0));
        for p in t.0.iter().filter(|v| v.0 != 3).flat_map(|v| v.1) {
            lo = P(lo.0.min(p.0), lo.1.min(p.1), 0.0);
            hi = P(hi.0.max(p.0), hi.1.max(p.1), 0.0);
        }
        let f = self.c.frame.with(&plane);
        let shape = t.through(&f);
        let k = self.c.frame.x.len().max(1e-300);
        for (angle, base, step, dash) in sets {
            let (s, c) = angle.to_radians().sin_cos();
            // Along the lines and across them.
            let (along, across) = (P(c, s, 0.0), P(-s, c, 0.0));
            let gap = step.0 * across.0 + step.1 * across.1;
            let slip = step.0 * along.0 + step.1 * along.1;
            if gap.abs() < 1e-12 {
                continue;
            }
            let corners = [lo, hi, P(lo.0, hi.1, 0.0), P(hi.0, lo.1, 0.0)].map(|p| p.sub(base));
            let dist = |d: P| corners.map(|p| p.0 * d.0 + p.1 * d.1);
            let (u, v) = (dist(along), dist(across));
            let (u0, u1) = (u.iter().copied().fold(f64::MAX, f64::min), u.iter().copied().fold(f64::MIN, f64::max));
            let (a, b) = (v.iter().map(|v| v / gap).fold(f64::MAX, f64::min).floor(), v.iter().map(|v| v / gap).fold(f64::MIN, f64::max).ceil());
            if !(b - a <= 20_000.0 && a.abs() < 1e12) {
                continue;
            }
            let whole: f64 = dash.iter().map(|d| d.abs()).sum();
            let mut lines = Vec::new();
            for i in (0..=(b - a) as usize).map(|n| a + n as f64) {
                let o = base.add(across.mul(i * gap)).add(along.mul(i * slip));
                // Where dashes begin goes along with the line.
                let shift = i * slip;
                let from = if whole > 0.0 { ((u0 - shift) / whole).floor() * whole } else { u0 - shift };
                lines.push((f.at(P(0.0, 0.0, z).add(o.add(along.mul(from)))), f.at(P(0.0, 0.0, z).add(o.add(along.mul(u1 - shift))))));
            }
            self.push(Shape::Hatch(shape.clone(), lines, dash.iter().map(|d| d * k).collect()));
        }
        self.d.count += paths;
    }

    /// The look of a style, for letters whose capitals are one unit high.
    fn label(&self, style: &str) -> (Label, f64, f64) {
        let (f, b, i, w, slant) = self.d.styles.get(&name(style)).cloned().unwrap_or(("Arial".into(), false, false, 1.0, 0.0));
        let mut l = Label::new(&f, 10.0);
        (l.bold, l.italic, l.color) = (b, i, self.c.ink.seen());
        (l, w, slant)
    }

    fn text(&mut self, e: &Entity, t: &str) {
        let h = e.or(40, 0.0);
        if t.trim().is_empty() || h <= 0.0 {
            return;
        }
        let (mut l, w, slant) = self.label(e.text(7).unwrap_or("STANDARD"));
        let (t, under) = marks(t);
        l.underline = under;
        let flags = e.int(71);
        let (across, down) = (e.int(72), if e.kind == "TEXT" { e.int(73) } else { e.int(74) });
        let plane = e.plane();
        let width = e.or(41, w).clamp(0.01, 100.0);
        let slant = e.or(51, slant).to_radians();
        let mut angle = e.or(50, 0.0).to_radians();
        let (a, b) = (e.point(10), e.point(11));
        let mut at = if (across != 0 || down != 0) && e.has(11) { b } else { a };
        let mut stretch = width;
        let mut size = h;
        l.across = match across {
            1 | 4 => 0.5,
            2 => 1.0,
            _ => 0.0,
        };
        if matches!(across, 3 | 5) && e.has(11) {
            // Between two points: as high as it is wide, or only as wide.
            at = a;
            let d = b.sub(a);
            let natural = self.width(&t, &l) * EM * h * width;
            if natural > 0.0 && d.len() > 0.0 {
                let k = d.len() / natural;
                angle = d.1.atan2(d.0);
                if across == 3 { size = h * k } else { stretch = width * k }
            }
        }
        let rise = match (across, down) {
            (4, _) | (_, 2) => -0.5,
            (_, 3) => -1.0,
            (_, 1) => 0.25,
            _ => 0.0,
        };
        let (s, c) = angle.sin_cos();
        let (mx, my) = (if flags & 2 != 0 { -1.0 } else { 1.0 }, if flags & 4 != 0 { -1.0 } else { 1.0 });
        let dir = P(c, s, 0.0).mul(size * stretch * EM * mx);
        let up = P(-s, c, 0.0).mul(my).add(P(c, s, 0.0).mul(slant.tan() * mx)).mul(size * EM);
        let at = at.add(up.mul(rise / EM));
        let f = self.c.frame.with(&plane);
        self.push(Shape::Text(f.at(at), f.dir(dir), f.dir(up), t, Box::new(l)));
    }

    /// Width of a text for letters of one em.
    fn width(&self, t: &str, l: &Label) -> f64 {
        let face = self.d.fonts.face(&l.family, l.bold, l.italic);
        t.chars().map(|c| self.d.fonts.glyph(&face, c, true).map_or(0.5, |g| g.2) as f64).sum()
    }

    fn mtext(&mut self, e: &Entity) {
        let mut t = String::new();
        for (c, v) in e.g {
            if *c == 3 || *c == 1 {
                t.push_str(v);
            }
        }
        let dir = if e.has(11) { e.point(11) } else { let (s, c) = e.or(50, 0.0).to_radians().sin_cos(); P(c, s, 0.0) };
        // Directions are in the world, the angle in the object's plane.
        let plane = e.plane();
        let (plane, at) = (Frame { o: P::default(), ..plane }, e.point(10));
        self.paragraphs(&t, at, dir, &plane, e.or(40, 1.0), e.or(41, 0.0), e.or(71, 1.0) as i64, e.or(44, 1.0), e.text(7).unwrap_or("STANDARD"));
    }

    /// Text with formats in it, in lines no wider than `room`; `anchor`
    /// counts from the top left to the bottom right, one to nine.
    #[allow(clippy::too_many_arguments)]
    fn paragraphs(&mut self, t: &str, at: P, dir: P, plane: &Frame, h: f64, room: f64, anchor: i64, spacing: f64, style: &str) {
        let (l, w, slant) = self.label(style);
        if h <= 0.0 {
            return;
        }
        let first = Look { l, h, w, slant, rise: 0.0 };
        let mut lines: Vec<(Vec<(String, Look, f64)>, f64)> = vec![(Vec::new(), 0.0)];
        for (i, par) in pieces(t, first).into_iter().enumerate() {
            if i > 0 {
                lines.push((Vec::new(), 0.0));
            }
            for (text, look) in par {
                // Words, with the spaces after them.
                for word in text.split_inclusive(' ') {
                    let k = look.h * look.w * EM;
                    let wide = self.width(word, &look.l) * k;
                    let solid = self.width(word.trim_end(), &look.l) * k;
                    let l = lines.last_mut().unwrap();
                    if room > 0.0 && !l.0.is_empty() && l.1 + solid > room * 1.001 {
                        lines.push((Vec::new(), 0.0));
                    }
                    let l = lines.last_mut().unwrap();
                    match l.0.last_mut() {
                        Some(p) if p.1 == look => {
                            p.0.push_str(word);
                            p.2 += wide;
                        }
                        _ => l.0.push((word.to_string(), look.clone(), wide)),
                    }
                    l.1 += wide;
                }
            }
        }
        let d = dir.unit();
        let up = P(-d.1, d.0, 0.0);
        let step = h * 5.0 / 3.0 * spacing.clamp(0.1, 10.0);
        let tall = h + step * (lines.len() - 1) as f64;
        let anchor = (anchor - 1).clamp(0, 8);
        let top = [0.0, tall / 2.0, tall][(anchor / 3) as usize];
        let f = self.c.frame.with(plane);
        for (i, (line, wide)) in lines.into_iter().enumerate() {
            let trail = line.last().map_or(0.0, |p| self.width(&p.0, &p.1.l) - self.width(p.0.trim_end(), &p.1.l)) * h * EM;
            let mut x = -(wide - trail) * [0.0, 0.5, 1.0][(anchor % 3) as usize];
            let y = top - h - step * i as f64;
            for (text, look, wide) in line {
                let o = at.add(d.mul(x)).add(up.mul(y + look.rise));
                let dx = d.mul(look.h * look.w * EM);
                let dy = up.add(d.mul(look.slant.to_radians().tan())).mul(look.h * EM);
                self.push(Shape::Text(f.at(o), f.dir(dx), f.dir(dy), text, Box::new(look.l)));
                x += wide;
            }
        }
    }
}

/// Ems for the height of a capital letter.
const EM: f64 = 1.39;

/// An arc against the clock: where it begins and how far it goes.
fn span(a: f64, b: f64) -> (f64, f64) {
    let s = (b - a).rem_euclid(TAU);
    (a.rem_euclid(TAU), if s < 1e-9 { TAU } else { s })
}

#[derive(Clone, Debug, PartialEq)]
struct Look {
    l: Label,
    h: f64,
    w: f64,
    slant: f64,
    rise: f64,
}

/// `\U+XXXX` as the character that it is.
fn decoded(t: &str) -> String {
    if !t.contains("\\U+") && !t.contains("\\u+") {
        return t.to_string();
    }
    let mut s = String::new();
    let mut rest = t;
    while let Some(i) = rest.find("\\U+").or_else(|| rest.find("\\u+")) {
        s.push_str(&rest[..i]);
        match rest.get(i + 3..i + 7).and_then(|h| u32::from_str_radix(h, 16).ok()).and_then(char::from_u32) {
            Some(c) => {
                s.push(c);
                rest = &rest[i + 7..];
            }
            None => {
                s.push_str(&rest[i..i + 3]);
                rest = &rest[i + 3..];
            }
        }
    }
    s + rest
}

/// Resolves `%%` codes; whether the text is underlined.
fn marks(t: &str) -> (String, bool) {
    let mut s = String::new();
    let mut under = false;
    let mut rest = t;
    while let Some(i) = rest.find("%%") {
        s.push_str(&rest[..i]);
        rest = &rest[i + 2..];
        let Some(c) = rest.chars().next() else {
            s.push_str("%%");
            break;
        };
        let n = c.len_utf8();
        match c.to_ascii_lowercase() {
            'c' => s.push('\u{D8}'),
            'd' => s.push('\u{B0}'),
            'p' => s.push('\u{B1}'),
            'u' => under = true,
            'o' | 'k' => {}
            '%' => s.push('%'),
            '0'..='9' => {
                let k = rest.bytes().take(3).take_while(|b| b.is_ascii_digit()).count();
                s.extend(rest[..k].parse::<u32>().ok().and_then(char::from_u32));
                rest = &rest[k..];
                continue;
            }
            _ => {
                s.push_str("%%");
                continue;
            }
        }
        rest = &rest[n..];
    }
    (s + rest, under)
}

/// Paragraphs of formatted text as pieces with their looks.
fn pieces(t: &str, first: Look) -> Vec<Vec<(String, Look)>> {
    let t = marks(&decoded(t)).0;
    let mut out = vec![Vec::new()];
    let mut look = first;
    let mut saved = Vec::new();
    let mut now = String::new();
    let mut c = t.chars().peekable();
    fn flush(now: &mut String, look: &Look, out: &mut [Vec<(String, Look)>]) {
        if !now.is_empty() {
            out.last_mut().unwrap().push((std::mem::take(now), look.clone()));
        }
    }
    while let Some(ch) = c.next() {
        match ch {
            '{' => saved.push(look.clone()),
            '}' => {
                if let Some(l) = saved.pop() {
                    flush(&mut now, &look, &mut out);
                    look = l;
                }
            }
            '^' => match c.next() {
                Some('J') => {
                    flush(&mut now, &look, &mut out);
                    out.push(Vec::new());
                }
                Some('I') => now.push_str("    "),
                Some('M') | None => {}
                Some(' ') => now.push('^'),
                Some(o) => now.extend(['^', o]),
            },
            '\\' => {
                let Some(k) = c.next() else { break };
                // Most codes go on to a semicolon.
                let rest = |c: &mut std::iter::Peekable<std::str::Chars>| -> String { c.by_ref().take_while(|c| *c != ';').collect() };
                match k {
                    'P' | 'N' | 'X' => {
                        flush(&mut now, &look, &mut out);
                        out.push(Vec::new());
                    }
                    '~' => now.push('\u{A0}'),
                    '\\' | '{' | '}' => now.push(k),
                    'L' | 'l' | 'O' | 'o' | 'K' | 'k' => {
                        flush(&mut now, &look, &mut out);
                        match k {
                            'L' | 'l' => look.l.underline = k == 'L',
                            'K' | 'k' => look.l.strike = k == 'K',
                            _ => {}
                        }
                    }
                    'S' => {
                        // One over the other.
                        let s = rest(&mut c);
                        flush(&mut now, &look, &mut out);
                        let (a, b) = s.split_once(['/', '#', '^']).unwrap_or((&s, ""));
                        let small = Look { h: look.h * 0.7, ..look.clone() };
                        let line = out.last_mut().unwrap();
                        if !a.trim().is_empty() {
                            line.push((a.trim().to_string(), Look { rise: look.h * 0.5, ..small.clone() }));
                        }
                        if !b.trim().is_empty() {
                            if s.contains(['/', '#']) {
                                line.push(("/".into(), look.clone()));
                            }
                            line.push((b.trim().to_string(), Look { rise: if s.contains('^') { -look.h * 0.3 } else { 0.0 }, ..small }));
                        }
                    }
                    'f' | 'F' | 'H' | 'C' | 'c' | 'W' | 'Q' | 'T' | 'A' | 'p' => {
                        let s = rest(&mut c);
                        flush(&mut now, &look, &mut out);
                        let n = |s: &str| value(s.trim_end_matches(['x', 'X']));
                        match k {
                            'f' | 'F' => {
                                let mut p = s.split('|');
                                let f = p.next().unwrap_or("");
                                let (f, b, i) = if f.to_ascii_lowercase().ends_with(".shx") || f.to_ascii_lowercase().ends_with(".ttf") { font_of(f, None) } else { (f.to_string(), false, false) };
                                (look.l.family, look.l.bold, look.l.italic) = (f, b, i);
                                for o in p {
                                    match o {
                                        "b1" => look.l.bold = true,
                                        "i1" => look.l.italic = true,
                                        _ => {}
                                    }
                                }
                            }
                            'H' => {
                                if let Some(v) = n(&s).filter(|v| *v > 0.0) {
                                    look.h = if s.ends_with(['x', 'X']) { look.h * v } else { v };
                                }
                            }
                            'C' => {
                                if let Some(v) = n(&s).filter(|v| (1.0..256.0).contains(v)) {
                                    look.l.color = indexed(v as i64).seen();
                                }
                            }
                            'c' => {
                                if let Some(v) = n(&s) {
                                    let [b, g, r] = rgb(v);
                                    look.l.color = [r, g, b];
                                }
                            }
                            'W' => look.w = n(&s).unwrap_or(1.0).clamp(0.01, 100.0),
                            'Q' => look.slant = n(&s).unwrap_or(0.0).clamp(-85.0, 85.0),
                            _ => {}
                        }
                    }
                    o => now.push(o),
                }
            }
            ch if ch < ' ' => {}
            ch => now.push(ch),
        }
    }
    flush(&mut now, &look, &mut out);
    out
}

/// Paper in points: A4 across or upright, and its margin.
const PAPER: (f64, f64) = (841.89, 595.28);
const MARGIN: f64 = 28.35;

struct Sheet {
    w: f64,
    h: f64,
    /// Points for one unit, and where the drawing's zero is.
    k: f64,
    x: f64,
    y: f64,
}

pub fn read(d: &[u8], fonts: &Fonts) -> Option<super::Pages> {
    if !is_dxf(d) {
        return None;
    }
    let g = groups(d);
    let all = objects(&g);
    let mut dr = Drawing { layers: HashMap::new(), dashes: HashMap::new(), styles: HashMap::new(), blocks: HashMap::new(), vars: HashMap::new(), fonts, count: 0 };
    let mut entities: Vec<Entity> = Vec::new();
    let mut view = None;
    let mut i = 0;
    while i < all.len() {
        if !all[i].kind.starts_with("SECTION") {
            i += 1;
            continue;
        }
        let what = name(all[i].text(2).unwrap_or(""));
        let end = all[i + 1..].iter().position(|e| e.kind == "ENDSEC").map_or(all.len(), |n| i + 1 + n);
        let list = &all[i + 1..end];
        match what.as_str() {
            "HEADER" => {
                let mut key = "";
                for (c, v) in all[i].g {
                    match c {
                        9 => key = v.trim(),
                        10 => drop(dr.vars.insert(format!("{key}.X"), value(v).unwrap_or(0.0))),
                        20 => drop(dr.vars.insert(format!("{key}.Y"), value(v).unwrap_or(0.0))),
                        _ => {
                            if let Some(n) = value(v) {
                                dr.vars.entry(key.to_string()).or_insert(n);
                            }
                        }
                    }
                }
            }
            "TABLES" => {
                dr.tables(list);
                view = list.iter().find(|e| e.kind == "VPORT" && e.text(2).is_some_and(|n| name(n) == "*ACTIVE")).copied();
            }
            "BLOCKS" => {
                let mut k = 0;
                while k < list.len() {
                    if list[k].kind != "BLOCK" {
                        k += 1;
                        continue;
                    }
                    let n = list[k + 1..].iter().position(|e| e.kind == "ENDBLK").map_or(list.len(), |n| k + 1 + n);
                    let b = Block { base: list[k].point(10), list: list[k + 1..n].to_vec() };
                    dr.blocks.insert(name(list[k].text(2).unwrap_or("")), b);
                    k = n + 1;
                }
            }
            "ENTITIES" => entities.extend(list),
            _ => {}
        }
        i = end;
    }
    // Objects with code 67 are on the paper, the others in the model.
    let mut kept = None;
    let (mut model, mut paper) = (Vec::new(), Vec::new());
    for e in entities {
        // What follows an object goes with it.
        let on = if matches!(e.kind, "VERTEX" | "ATTRIB" | "SEQEND") { kept.unwrap_or(false) } else { e.int(67) == 1 };
        kept = Some(on);
        if on { paper.push(e) } else { model.push(e) }
    }
    // Seen from where the active view looks, turned as it is.
    let mut eye = Frame::WORLD;
    if let Some(v) = view {
        let mut dir = v.point(16);
        if dir.len() < 1e-9 {
            dir = P(0.0, 0.0, 1.0);
        }
        let f = Frame::facing(dir);
        let (s, c) = v.or(51, 0.0).to_radians().sin_cos();
        // From the world into the view: the axes, turned over.
        let to = Frame { x: P(f.x.0, f.y.0, f.z.0), y: P(f.x.1, f.y.1, f.z.1), z: P(f.x.2, f.y.2, f.z.2), o: P::default() };
        eye = Frame { x: P(c, s, 0.0), y: P(-s, c, 0.0), z: P(0.0, 0.0, 1.0), o: P::default() }.with(&to);
    }
    let top = |frame: Frame| Context { frame, ink: Ink::Plain, weight: -3.0, dash: Vec::new(), layer: "0".into(), depth: 0 };
    let mut pages = Vec::new();
    let mut shown = Vec::new();
    dr.draw(&model, &top(eye), &mut shown);
    let edge = ["$EXTMIN.X", "$EXTMIN.Y", "$EXTMAX.X", "$EXTMAX.Y"].map(|n| dr.var(n, 0.0));
    let sound = edge[2] > edge[0] && edge[3] > edge[1] && edge.iter().all(|v| v.abs() < 1e12);
    if let Some(s) = sheet(&shown, Some(edge).filter(|_| sound)) {
        pages.push(page(&shown, &s, fonts));
    }
    // Sheets with something of their own, and views of the model.
    let mut others: Vec<String> = dr.blocks.keys().filter(|k| k.starts_with("*PAPER_SPACE") && k.len() > 12).cloned().collect();
    let mut sheets = vec![paper];
    others.sort();
    sheets.extend(others.iter().map(|n| dr.blocks[n].list.clone()));
    for list in sheets {
        if !list.iter().any(|e| !matches!(e.kind, "VIEWPORT" | "SEQEND")) {
            continue;
        }
        let mut items = Vec::new();
        for v in list.iter().filter(|e| e.kind == "VIEWPORT" && e.or(69, 2.0) != 1.0 && e.or(68, 1.0) > 0.0) {
            let (c, w, h, high) = (v.point(10), v.or(40, 0.0), v.or(41, 0.0), v.or(45, 0.0));
            if w <= 0.0 || h <= 0.0 || high <= 0.0 || items.len() > 64 {
                continue;
            }
            let k = h / high;
            let dir = if v.has(16) { v.point(16) } else { P(0.0, 0.0, 1.0) };
            let f = Frame::facing(dir);
            let (s, co) = v.or(51, 0.0).to_radians().sin_cos();
            let to = Frame { x: P(f.x.0, f.y.0, f.z.0), y: P(f.x.1, f.y.1, f.z.1), z: P(f.x.2, f.y.2, f.z.2), o: P::default() };
            let turn = Frame { x: P(co * k, s * k, 0.0), y: P(-s * k, co * k, 0.0), z: P(0.0, 0.0, k), o: P(c.0 - v.or(12, 0.0) * k, c.1 - v.or(22, 0.0) * k, 0.0) };
            let mut inside = Vec::new();
            let frame = turn.with(&to).with(&Frame { o: v.point(17).mul(-1.0), ..Frame::WORLD });
            dr.draw(&model, &top(frame), &mut inside);
            let edge = Track::points(&[P(c.0 - w / 2.0, c.1 - h / 2.0, 0.0), P(c.0 + w / 2.0, c.1 - h / 2.0, 0.0), P(c.0 + w / 2.0, c.1 + h / 2.0, 0.0), P(c.0 - w / 2.0, c.1 + h / 2.0, 0.0)], true);
            items.push(Item { shape: Shape::View(edge, inside), ink: Ink::Plain });
        }
        dr.draw(&list, &top(Frame::WORLD), &mut items);
        if let Some(s) = sheet(&items, None) {
            pages.push(page(&items, &s, fonts));
        }
    }
    if pages.is_empty() {
        pages.push((PAPER.0 as f32, PAPER.1 as f32, Vec::new()));
    }
    Some(pages)
}

/// Paper for what is drawn: turned so that it fits best.
fn sheet(items: &[Item], known: Option<[f64; 4]>) -> Option<Sheet> {
    let (mut lo, mut hi) = ((f64::MAX, f64::MAX), (f64::MIN, f64::MIN));
    let mut add = |p: P| {
        if p.0.is_finite() && p.1.is_finite() && p.0.abs() < 1e15 && p.1.abs() < 1e15 {
            lo = (lo.0.min(p.0), lo.1.min(p.1));
            hi = (hi.0.max(p.0), hi.1.max(p.1));
        }
    };
    for i in items {
        match &i.shape {
            Shape::Line(t, ..) | Shape::Fill(t) | Shape::Shade(t, _) | Shape::Hatch(t, ..) | Shape::View(t, ..) => t.0.iter().filter(|v| v.0 != 3).flat_map(|v| v.1).for_each(&mut add),
            Shape::Dot(p) => add(*p),
            Shape::Text(p, d, u, t, l) => {
                let w = t.chars().count() as f64 * 0.5;
                let x = -(l.across as f64) * w;
                for (a, b) in [(x, 0.0), (x + w, 0.0), (x, 0.7), (x + w, 0.7)] {
                    add(p.add(d.mul(a)).add(u.mul(b)));
                }
            }
        }
    }
    if lo.0 > hi.0 {
        return None;
    }
    if let Some([x0, y0, x1, y1]) = known {
        // A few strays far away would make the rest too small to see.
        if (hi.0 - lo.0).max(hi.1 - lo.1) > 100.0 * (x1 - x0).max(y1 - y0) {
            (lo, hi) = ((x0, y0), (x1, y1));
        }
    }
    let (w, h) = (hi.0 - lo.0, hi.1 - lo.1);
    let (pw, ph) = if w >= h { PAPER } else { (PAPER.1, PAPER.0) };
    let k = ((pw - 2.0 * MARGIN) / w.max(1e-12)).min((ph - 2.0 * MARGIN) / h.max(1e-12));
    let k = if w.max(h) < 1e-9 { 1.0 } else { k };
    Some(Sheet { w: pw, h: ph, k, x: pw / 2.0 - (lo.0 + hi.0) / 2.0 * k, y: ph / 2.0 + (lo.1 + hi.1) / 2.0 * k })
}

fn page(items: &[Item], s: &Sheet, fonts: &Fonts) -> (f32, f32, Vec<Draw>) {
    let mut k = Sketch::new(fonts);
    put(items, s, &mut k);
    (s.w as f32, s.h as f32, k.finish())
}

fn put(items: &[Item], s: &Sheet, k: &mut Sketch) {
    let at = |p: P| ((s.x + p.0 * s.k).clamp(-1e6, 1e6) as f32, (s.y - p.1 * s.k).clamp(-1e6, 1e6) as f32);
    let path = |t: &Track| {
        let mut p = Path::new();
        for (v, q) in &t.0 {
            match v {
                0 => {
                    let a = at(q[0]);
                    p.move_to(a.0, a.1);
                }
                1 => {
                    let a = at(q[0]);
                    p.line_to(a.0, a.1);
                }
                2 => {
                    let (a, b, c) = (at(q[0]), at(q[1]), at(q[2]));
                    p.curve_to(a.0, a.1, b.0, b.1, c.0, c.1);
                }
                _ => p.close(),
            }
        }
        p
    };
    // Dashes in widths of the line, as pens have them.
    let length = |p: &Path| p.pts.windows(2).map(|w| (w[1].x - w[0].x).hypot(w[1].y - w[0].y) as f64).sum::<f64>();
    let pen = |ink: Ink, w: f32, dash: &[f64], long: f64| {
        let mut p = Pen::new(ink.seen(), w);
        p.round = true;
        let whole: f64 = dash.iter().map(|d| d.abs()).sum::<f64>() * s.k;
        // Nobody counts a hundred thousand dashes.
        if dash.len() > 1 && whole > 1.0 && long / whole < 1e5 {
            let mut v: Vec<f32> = Vec::new();
            for d in dash {
                let l = ((d.abs() * s.k) as f32).max(if *d >= 0.0 { w } else { 0.2 }) / w;
                // Two in a row of the same kind are one.
                if (v.len() % 2 == 0) == (*d >= 0.0) {
                    v.push(l);
                } else if let Some(x) = v.last_mut() {
                    *x += l;
                } else {
                    v.extend([0.01, l]);
                }
            }
            if v.len() % 2 == 1 {
                v.push(0.01);
            }
            p.dash = v;
        }
        p
    };
    for i in items {
        if k.full() {
            return;
        }
        match &i.shape {
            Shape::Line(t, w, dash) => {
                let p = path(t);
                let pen = pen(i.ink, *w, dash, length(&p));
                k.path(p, false, None, Some(pen));
            }
            Shape::Fill(t) => k.path(path(t), true, Some(Fill::Solid(i.ink.rgb(), 1.0)), None),
            Shape::Shade(t, g) => k.path(path(t), true, Some(Fill::Gradient(g.clone())), None),
            Shape::Hatch(t, lines, dash) => {
                let mut p = Path::new();
                for (a, b) in lines {
                    let (a, b) = (at(*a), at(*b));
                    p.move_to(a.0, a.1);
                    p.line_to(b.0, b.1);
                }
                let pen = pen(i.ink, 0.25, dash, length(&p));
                k.clip(path(t), true);
                k.path(p, false, None, Some(pen));
                k.unclip();
            }
            Shape::Dot(p) => {
                let (x, y) = at(*p);
                let mut c = Path::new();
                super::arc(&mut c, [x, y, 0.6, 0.6], 0.0, std::f32::consts::TAU, 1);
                k.fill(c, i.ink.seen());
            }
            Shape::Text(p, d, u, t, l) => {
                let (x, y) = at(*p);
                let f = (s.k / l.size as f64) as f32;
                let m = Matrix::new(d.0 as f32 * f, -d.1 as f32 * f, -u.0 as f32 * f, u.1 as f32 * f, x, y);
                k.text(t, 0.0, 0.0, l, &[], &m);
            }
            Shape::View(edge, inside) => {
                k.clip(path(edge), false);
                put(inside, s, k);
                k.unclip();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::{AnyDocument, RenderOptions};

    /// A file of these objects: pairs of a code and a value, one a line.
    fn file(blocks: &str, entities: &str) -> Vec<u8> {
        let mut v = Vec::new();
        let all = format!("0 SECTION\n2 BLOCKS\n{blocks}0 ENDSEC\n0 SECTION\n2 ENTITIES\n{entities}0 ENDSEC\n0 EOF");
        for l in all.lines() {
            let (c, t) = l.split_once(' ').unwrap();
            v.extend(format!("{c:>3}\r\n{t}\r\n").bytes());
        }
        v
    }

    #[test]
    fn blocks_are_placed_and_coloured() {
        // A square that fills, twice as large and turned a quarter: it lies
        // to the left of and above the place.
        let d = file("0 BLOCK\n2 B\n10 0\n20 0\n0 SOLID\n8 0\n62 0\n10 0\n20 0\n11 10\n21 0\n12 0\n22 10\n13 10\n23 10\n0 ENDBLK\n", "0 INSERT\n2 b\n62 1\n10 20\n20 0\n41 2\n42 2\n50 90\n0 LINE\n10 0\n20 0\n11 40\n21 0\n0 TEXT\n10 22\n20 5\n40 3\n1 45%%d\n");
        let doc = AnyDocument::from_bytes(d, "dxf").unwrap();
        assert!(doc.text(0).contains("45\u{B0}"), "{}", doc.text(0));
        let p = doc.render(0, &RenderOptions::default()).unwrap();
        let at = |x: f32, y: f32| -> [u8; 3] { p.row((p.h as f32 * y) as i32, (p.w as f32 * x) as i32)[..3].try_into().unwrap() };
        assert_eq!((at(0.25, 0.5), at(0.95, 0.5)), ([255, 0, 0], [255; 3]));
    }

    #[test]
    fn formatted_text_is_taken_apart() {
        use super::{pieces, Look};
        let l = Look { l: super::Label::new("Arial", 10.0), h: 2.0, w: 1.0, slant: 0.0, rise: 0.0 };
        let p = pieces("{\\fTimes New Roman|b1|i0;Bold} and \\H2x;big\\Pnext \\U+00D83\\S1/2;", l);
        let got: Vec<Vec<(&str, f64)>> = p.iter().map(|p| p.iter().map(|r| (r.0.as_str(), r.1.h)).collect()).collect();
        assert_eq!(got[0], [("Bold", 2.0), (" and ", 2.0), ("big", 4.0)]);
        assert_eq!(got[1].iter().map(|r| r.0).collect::<Vec<_>>(), ["next \u{D8}3", "1", "/", "2"]);
        assert!(p[0][0].1.l.bold && !p[0][1].1.l.bold);
    }
}
