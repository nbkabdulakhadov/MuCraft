//! The graphics state, and painting into the content of PDF pages.

use super::interp::{Frame, Ps, Res, Stop, RANGE, TYPE, UNDEFINED};
use super::object::*;
use super::pdf::{self, num, nums, Id};
use crate::geom::Matrix;
use crate::raster::path::Path;
use std::collections::BTreeMap;
use std::rc::Rc;

pub type Pt = (f64, f64);

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct M(pub [f64; 6]);

impl Default for M {
    fn default() -> M {
        M([1.0, 0.0, 0.0, 1.0, 0.0, 0.0])
    }
}

impl M {
    pub fn at(&self, p: Pt) -> Pt {
        let m = &self.0;
        (p.0 * m[0] + p.1 * m[2] + m[4], p.0 * m[1] + p.1 * m[3] + m[5])
    }
    /// A way instead of a place.
    pub fn way(&self, p: Pt) -> Pt {
        let m = &self.0;
        (p.0 * m[0] + p.1 * m[2], p.0 * m[1] + p.1 * m[3])
    }
    /// First this, then the other.
    pub fn then(&self, o: &M) -> M {
        let (a, b) = (&self.0, &o.0);
        M([
            a[0] * b[0] + a[1] * b[2],
            a[0] * b[1] + a[1] * b[3],
            a[2] * b[0] + a[3] * b[2],
            a[2] * b[1] + a[3] * b[3],
            a[4] * b[0] + a[5] * b[2] + b[4],
            a[4] * b[1] + a[5] * b[3] + b[5],
        ])
    }
    pub fn size(&self) -> f64 {
        self.0[0] * self.0[3] - self.0[1] * self.0[2]
    }
    pub fn back(&self) -> Option<M> {
        let (m, d) = (&self.0, self.size());
        if d.abs() < 1e-300 || !d.is_finite() {
            return None;
        }
        Some(M([m[3] / d, -m[1] / d, -m[2] / d, m[0] / d, (m[2] * m[5] - m[3] * m[4]) / d, (m[1] * m[4] - m[0] * m[5]) / d]))
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Seg {
    Move(Pt),
    Line(Pt),
    Curve(Pt, Pt, Pt),
    Close,
}

pub struct Clip {
    pub up: Option<Rc<Clip>>,
    pub path: Vec<Seg>,
    pub even_odd: bool,
    /// About how many bytes it and those above it take.
    size: usize,
}

impl Drop for Clip {
    /// One after the other: there can be too many for the stack.
    fn drop(&mut self) {
        let mut up = self.up.take();
        while let Some(mut c) = up.and_then(|c| Rc::try_unwrap(c).ok()) {
            up = c.up.take();
        }
    }
}

/// Colour spaces, as the PDF has them.
pub struct Space {
    /// How it is written there.
    pub pdf: String,
    pub n: usize,
    pub kind: Kind,
    /// The object that it came from.
    pub obj: Obj,
}

pub enum Kind {
    Gray,
    Rgb,
    Cmyk,
    Indexed(i64),
    /// Colours that start at their greatest value.
    Tints,
    Other(Vec<f64>),
    Pattern(Option<Rc<Space>>),
}

#[derive(Clone)]
pub struct Colour {
    pub space: Rc<Space>,
    pub v: Vec<f64>,
    pub pattern: Option<Dict>,
}

/// Bytes of the states kept by `gsave`, and of their clips, at most.
const MOST_KEPT: usize = 1 << 29;

#[derive(Clone)]
pub struct State {
    pub ctm: M,
    pub path: Vec<Seg>,
    pub at: Option<Pt>,
    pub from: Pt,
    pub clip: Option<Rc<Clip>>,
    pub colour: Colour,
    pub width: f64,
    pub cap: i64,
    pub join: i64,
    pub miter: f64,
    pub dash: (Vec<f64>, f64),
    pub flat: f64,
    pub adjust: bool,
    pub font: Option<Dict>,
    /// What is only kept to be given back.
    pub kept: BTreeMap<&'static str, Vec<Obj>>,
    /// Of a kept state: how many bytes it and those under it take.
    pub under: usize,
}

impl State {
    /// About how many bytes it takes.
    pub fn size(&self) -> usize {
        size_of::<State>() + self.path.len() * size_of::<Seg>() + self.dash.0.len() * 8
    }
}

impl Default for State {
    fn default() -> State {
        State {
            ctm: M::default(),
            path: Vec::new(),
            at: None,
            from: (0.0, 0.0),
            clip: None,
            colour: Colour { space: Rc::new(Space { pdf: "/DeviceGray".into(), n: 1, kind: Kind::Gray, obj: Obj::null() }), v: vec![0.0], pattern: None },
            width: 1.0,
            cap: 0,
            join: 0,
            miter: 10.0,
            dash: (Vec::new(), 0.0),
            flat: 1.0,
            adjust: false,
            font: None,
            kept: BTreeMap::new(),
            under: 0,
        }
    }
}

/// What the content has set so far.
#[derive(Clone, PartialEq)]
struct Set {
    fill: String,
    stroke: String,
    width: f64,
    cap: i64,
    join: i64,
    miter: f64,
    dash: (Vec<f64>, f64),
}

impl Default for Set {
    fn default() -> Set {
        Set { fill: "0 g".into(), stroke: "0 G".into(), width: 1.0, cap: 0, join: 0, miter: 10.0, dash: (Vec::new(), 0.0) }
    }
}

/// Content that is being written: a page, a pattern or a glyph.
pub struct Canvas {
    pub out: Vec<u8>,
    /// Resources by kind and name.
    pub used: BTreeMap<(&'static str, String), String>,
    set: Set,
    /// What was set outside of the clips.
    outer: Set,
    clips: Vec<Rc<Clip>>,
    pub digits: usize,
    /// Colours mean nothing here.
    pub mute: bool,
    pub painted: bool,
    /// The width of a glyph that is drawn, and its bounds.
    pub glyph: Option<(Pt, Option<[f64; 4]>)>,
}

impl Default for Canvas {
    fn default() -> Canvas {
        Canvas { out: Vec::new(), used: BTreeMap::new(), set: Set::default(), outer: Set::default(), clips: Vec::new(), digits: 3, mute: false, painted: false, glyph: None }
    }
}

impl Canvas {
    pub fn finish(&mut self) {
        if !self.clips.is_empty() {
            self.out.extend(b"Q\n");
            self.clips.clear();
        }
        self.set = Set::default();
    }

    pub fn resources(&self) -> String {
        let mut s = String::from("<<");
        let mut last = "";
        for ((kind, name), v) in &self.used {
            if *kind != last {
                if !last.is_empty() {
                    s.push_str(">>");
                }
                s.push_str(&format!("/{kind}<<"));
                last = kind;
            }
            s.push_str(&format!("/{name} {v}"));
        }
        if !last.is_empty() {
            s.push_str(">>");
        }
        s + ">>"
    }

    pub fn text(&mut self, t: &str) {
        self.out.extend(t.bytes());
    }

    fn point(&mut self, p: Pt) {
        num(&mut self.out, p.0, self.digits);
        self.out.push(b' ');
        num(&mut self.out, p.1, self.digits);
        self.out.push(b' ');
    }

    pub fn path(&mut self, p: &[Seg]) {
        if let Some((a, b)) = rectangle(p) {
            self.point(a);
            self.point((b.0 - a.0, b.1 - a.1));
            self.text("re\n");
            return;
        }
        for s in p {
            match s {
                Seg::Move(a) => {
                    self.point(*a);
                    self.text("m\n");
                }
                Seg::Line(a) => {
                    self.point(*a);
                    self.text("l\n");
                }
                Seg::Curve(a, b, c) => {
                    self.point(*a);
                    self.point(*b);
                    self.point(*c);
                    self.text("c\n");
                }
                Seg::Close => self.text("h\n"),
            }
        }
    }
}

/// The corners of an upright rectangle, where a path is only that.
fn rectangle(p: &[Seg]) -> Option<(Pt, Pt)> {
    let (Seg::Move(a), Seg::Line(b), Seg::Line(c), Seg::Line(d)) = (p.first()?, p.get(1)?, p.get(2)?, p.get(3)?) else { return None };
    let rest = match &p[4..] {
        [Seg::Close] => true,
        [Seg::Line(e), Seg::Close] => e == a,
        _ => false,
    };
    let near = |a: f64, b: f64| (a - b).abs() < 1e-6;
    // Only those that start along the x axis come out the same.
    (rest && near(a.1, b.1) && near(b.0, c.0) && near(c.1, d.1) && near(d.0, a.0)).then_some((*a, *c))
}

pub fn bounds(p: &[Seg]) -> Option<(Pt, Pt)> {
    let mut r: Option<(Pt, Pt)> = None;
    let mut add = |q: &Pt| {
        r = Some(match r {
            None => (*q, *q),
            Some((a, b)) => ((a.0.min(q.0), a.1.min(q.1)), (b.0.max(q.0), b.1.max(q.1))),
        })
    };
    for s in p {
        match s {
            Seg::Move(a) | Seg::Line(a) => add(a),
            Seg::Curve(a, b, c) => [a, b, c].into_iter().for_each(&mut add),
            Seg::Close => {}
        }
    }
    r
}

pub fn to_path(p: &[Seg]) -> Path {
    let mut o = Path::new();
    for s in p {
        match s {
            Seg::Move(a) => o.move_to(a.0 as f32, a.1 as f32),
            Seg::Line(a) => o.line_to(a.0 as f32, a.1 as f32),
            Seg::Curve(a, b, c) => o.curve_to(a.0 as f32, a.1 as f32, b.0 as f32, b.1 as f32, c.0 as f32, c.1 as f32),
            Seg::Close => o.close(),
        }
    }
    o
}

impl Ps {
    pub fn now(&mut self) -> &mut Canvas {
        self.canvas.last_mut().unwrap()
    }

    /// Brings the content to the clip that holds now.
    fn settle(&mut self) {
        let mut list = Vec::new();
        let mut at = self.gs.clip.clone();
        while let Some(c) = at {
            at = c.up.clone();
            list.push(c);
        }
        list.reverse();
        let k = self.canvas.last_mut().unwrap();
        let from = k.out.len();
        k.painted = true;
        let same = k.clips.len() <= list.len() && k.clips.iter().zip(&list).all(|(a, b)| Rc::ptr_eq(a, b));
        if !same {
            k.out.extend(b"Q\n");
            k.clips.clear();
            k.set = k.outer.clone();
        }
        if k.clips.is_empty() && !list.is_empty() {
            k.out.extend(b"q\n");
            k.outer = k.set.clone();
        }
        for c in &list[k.clips.len()..] {
            if c.path.is_empty() {
                // Nothing is left of the page.
                k.text("0 0 0 0 re\n");
            } else {
                k.path(&c.path);
            }
            k.text(if c.even_odd { "W* n\n" } else { "W n\n" });
        }
        // What is painted takes room as well.
        self.bytes += 40 + self.gs.path.len() + list.len() * 16 + k.out.len() - from;
        k.clips = list;
    }

    /// The current colour as an operator of the content.
    pub fn colour_text(&mut self, stroke: bool) -> Res<String> {
        let c = self.gs.colour.clone();
        let op = |a: &str, b: &str| if stroke { b.to_string() } else { a.to_string() };
        Ok(match &c.space.kind {
            Kind::Gray => format!("{} {}", nums(&c.v), op("g", "G")),
            Kind::Rgb => format!("{} {}", nums(&c.v), op("rg", "RG")),
            Kind::Cmyk => format!("{} {}", nums(&c.v), op("k", "K")),
            Kind::Pattern(base) => {
                let Some(d) = &c.pattern else { return Ok(format!("0 {}", op("g", "G"))) };
                let (id, coloured) = self.pattern(d)?;
                let n = format!("P{id}");
                self.now().used.insert(("Pattern", n.clone()), format!("{id} 0 R"));
                match base {
                    Some(b) if !coloured => {
                        let s = format!("CP{}", b.pdf.bytes().fold(7u32, |h, c| h.wrapping_mul(31).wrapping_add(c as u32)));
                        let v = format!("[/Pattern {}]", b.pdf);
                        self.now().used.insert(("ColorSpace", s.clone()), v);
                        format!("/{s} {} {} /{n} {}", op("cs", "CS"), nums(&c.v), op("scn", "SCN"))
                    }
                    _ => format!("/Pattern {} /{n} {}", op("cs", "CS"), op("scn", "SCN")),
                }
            }
            _ => {
                let s = self.space_name(&c.space);
                format!("/{s} {} {} {}", op("cs", "CS"), nums(&c.v), op("scn", "SCN"))
            }
        })
    }

    /// The name of a colour space among the resources.
    fn space_name(&mut self, s: &Space) -> String {
        let n = match s.pdf.strip_suffix(" 0 R") {
            Some(id) => format!("CS{id}"),
            None => format!("CS{}", s.pdf.bytes().fold(7u32, |h, c| h.wrapping_mul(31).wrapping_add(c as u32))),
        };
        self.now().used.insert(("ColorSpace", n.clone()), s.pdf.clone());
        n
    }

    /// Gets clip and colour ready to paint with.
    pub fn ready(&mut self, stroke: bool) -> Res {
        let t = if self.now().mute { None } else { Some(self.colour_text(stroke)?) };
        self.settle();
        if let Some(t) = t {
            let k = self.now();
            let old = if stroke { &mut k.set.stroke } else { &mut k.set.fill };
            if *old != t {
                *old = t.clone();
                k.out.extend(t.bytes());
                k.out.push(b'\n');
            }
        }
        Ok(())
    }

    fn fill_path(&mut self, p: &[Seg], even_odd: bool) -> Res {
        if p.iter().all(|s| matches!(s, Seg::Move(_) | Seg::Close)) {
            return Ok(());
        }
        self.ready(false)?;
        // A path may be painted again and again while it grows.
        self.steps += p.len() as u64;
        let k = self.now();
        let before = k.out.len();
        k.path(p);
        k.text(if even_odd { "f*\n" } else { "f\n" });
        self.drawn += k.out.len() - before;
        Ok(())
    }

    fn stroke(&mut self, p: &[Seg]) -> Res {
        if p.is_empty() {
            return Ok(());
        }
        self.ready(true)?;
        self.steps += p.len() as u64;
        let m = self.gs.ctm;
        let a = &m.0;
        let s = m.size().abs().sqrt();
        // The same in all directions, or the pen is an ellipse.
        let even = (a[0].hypot(a[1]) - a[2].hypot(a[3])).abs() < 1e-4 * s.max(1e-9) && (a[0] * a[2] + a[1] * a[3]).abs() < 1e-4 * s * s;
        let back = if even { None } else { m.back() };
        let k = if back.is_some() { 1.0 } else if s > 0.0 { s } else { 1.0 };
        let g = &self.gs;
        let want = Set { width: g.width * k, cap: g.cap, join: g.join, miter: g.miter, dash: (g.dash.0.iter().map(|d| d * k).collect(), g.dash.1 * k), ..Set::default() };
        let c = self.canvas.last_mut().unwrap();
        let before = c.out.len();
        let mut now = c.set.clone();
        if back.is_some() {
            c.text("q\n");
            c.text(&format!("{} cm\n", nums(a)));
        }
        let digits = c.digits.max(4);
        if now.width != want.width {
            num(&mut c.out, want.width, digits);
            c.text(" w\n");
        }
        if now.cap != want.cap {
            c.text(&format!("{} J\n", want.cap));
        }
        if now.join != want.join {
            c.text(&format!("{} j\n", want.join));
        }
        if now.miter != want.miter {
            c.text(&format!("{} M\n", nums(&[want.miter])));
        }
        if now.dash != want.dash {
            c.text(&format!("[{}] {} d\n", nums(&want.dash.0), nums(&[want.dash.1])));
        }
        if let Some(b) = back {
            let q: Vec<Seg> = p.iter().map(|s| match s {
                Seg::Move(p) => Seg::Move(b.at(*p)),
                Seg::Line(p) => Seg::Line(b.at(*p)),
                Seg::Curve(p, q, r) => Seg::Curve(b.at(*p), b.at(*q), b.at(*r)),
                Seg::Close => Seg::Close,
            }).collect();
            let d = std::mem::replace(&mut c.digits, 6);
            c.path(&q);
            c.digits = d;
            c.text("S\nQ\n");
        } else {
            (now.width, now.cap, now.join, now.miter, now.dash) = (want.width, want.cap, want.join, want.miter, want.dash);
            c.set = now;
            c.path(p);
            c.text("S\n");
        }
        self.drawn += c.out.len() - before;
        Ok(())
    }

    fn clip(&mut self, path: Vec<Seg>, even_odd: bool) -> Res {
        let size = self.gs.clip.as_ref().map_or(0, |c| c.size) + size_of::<Clip>() + path.len() * size_of::<Seg>();
        if size > MOST_KEPT {
            return Err(Stop::Error("limitcheck"));
        }
        self.gs.clip = Some(Rc::new(Clip { up: self.gs.clip.take(), path, even_odd, size }));
        Ok(())
    }

    fn keep_state(&mut self) -> Res {
        let last = self.states.last();
        let clip = self.gs.clip.as_ref().filter(|c| !last.and_then(|s| s.clip.as_ref()).is_some_and(|l| Rc::ptr_eq(l, c)));
        let under = last.map_or(0, |s| s.under) + self.gs.size() + clip.map_or(0, |c| c.size);
        if under > MOST_KEPT {
            return Err(Stop::Error("limitcheck"));
        }
        self.states.push(State { under, ..self.gs.clone() });
        Ok(())
    }

    fn new_path(&mut self) {
        self.gs.path.clear();
        self.gs.at = None;
    }

    pub fn move_to(&mut self, p: Pt) {
        // Of several moves in a row only the last one counts.
        if let Some(Seg::Move(q)) = self.gs.path.last_mut() {
            *q = p;
        } else {
            self.gs.path.push(Seg::Move(p));
        }
        (self.gs.at, self.gs.from) = (Some(p), p);
    }

    /// A path can go on after it was closed.
    fn reopen(&mut self) {
        self.bytes += 56;
        if let (Some(Seg::Close), Some(p)) = (self.gs.path.last(), self.gs.at) {
            self.gs.path.push(Seg::Move(p));
        }
    }

    pub fn line_to(&mut self, p: Pt) -> Res {
        if self.gs.at.is_none() {
            return Err(Stop::Error("nocurrentpoint"));
        }
        self.reopen();
        self.gs.path.push(Seg::Line(p));
        self.gs.at = Some(p);
        Ok(())
    }

    pub fn curve_to(&mut self, a: Pt, b: Pt, c: Pt) -> Res {
        if self.gs.at.is_none() {
            return Err(Stop::Error("nocurrentpoint"));
        }
        self.reopen();
        self.gs.path.push(Seg::Curve(a, b, c));
        self.gs.at = Some(c);
        Ok(())
    }

    fn close(&mut self) {
        if !self.gs.path.is_empty() && self.gs.path.last() != Some(&Seg::Close) {
            self.gs.path.push(Seg::Close);
            self.gs.at = Some(self.gs.from);
        }
    }

    fn here(&self) -> Res<Pt> {
        let p = self.gs.at.ok_or(Stop::Error("nocurrentpoint"))?;
        self.gs.ctm.back().map(|b| b.at(p)).ok_or(Stop::Error("undefinedresult"))
    }

    /// An arc in user space; against the clock when `left`.
    fn arc(&mut self, c: Pt, r: f64, from: f64, to: f64, left: bool) -> Res {
        let (mut a, mut b) = (from, to);
        if left {
            while b < a {
                b += 360.0 * ((a - b) / 360.0).ceil().max(1.0);
            }
        } else {
            while b > a {
                b -= 360.0 * ((b - a) / 360.0).ceil().max(1.0);
            }
        }
        if !(b - a).is_finite() || (b - a).abs() > 1e6 {
            return Err(Stop::Error("limitcheck"));
        }
        (a, b) = (a.to_radians(), b.to_radians());
        let m = self.gs.ctm;
        let on = |t: f64| (c.0 + r * t.cos(), c.1 + r * t.sin());
        let p = m.at(on(a));
        if self.gs.at.is_some() { self.line_to(p)? } else { self.move_to(p) }
        let n = ((b - a).abs() / (std::f64::consts::FRAC_PI_2 + 1e-9)).ceil() as usize;
        let d = (b - a) / n.max(1) as f64;
        let k = 4.0 / 3.0 * (d / 4.0).tan() * r;
        for i in 0..n {
            let (s, e) = (a + d * i as f64, a + d * (i + 1) as f64);
            let (p, q) = (on(s), on(e));
            let u = (p.0 - k * s.sin(), p.1 + k * s.cos());
            let v = (q.0 + k * e.sin(), q.1 - k * e.cos());
            self.curve_to(m.at(u), m.at(v), m.at(q))?;
        }
        Ok(())
    }

    /// The places where an arc between two lines touches them.
    fn arc_to(&mut self) -> Res<(Pt, Pt)> {
        let [x1, y1, x2, y2, r] = self.pop_nums()?;
        let p = self.here()?;
        let m = self.gs.ctm;
        let (u, v) = ((p.0 - x1, p.1 - y1), (x2 - x1, y2 - y1));
        let (lu, lv) = (u.0.hypot(u.1), v.0.hypot(v.1));
        let cross = u.0 * v.1 - u.1 * v.0;
        if lu < 1e-12 || lv < 1e-12 || cross.abs() < 1e-12 * lu * lv || r == 0.0 {
            self.line_to(m.at((x1, y1)))?;
            return Ok(((x1, y1), (x1, y1)));
        }
        let half = ((u.0 * v.0 + u.1 * v.1) / (lu * lv)).clamp(-1.0, 1.0).acos() / 2.0;
        let t = r.abs() / half.tan();
        let (a, b) = ((x1 + u.0 / lu * t, y1 + u.1 / lu * t), (x1 + v.0 / lv * t, y1 + v.1 / lv * t));
        // The centre lies on the line that halves the angle.
        let h = r.abs() / half.sin();
        let w = (u.0 / lu + v.0 / lv, u.1 / lu + v.1 / lv);
        let l = w.0.hypot(w.1);
        let c = (x1 + w.0 / l * h, y1 + w.1 / l * h);
        let angle = |p: Pt| (p.1 - c.1).atan2(p.0 - c.0).to_degrees();
        self.arc(c, r.abs(), angle(a), angle(b), cross < 0.0)?;
        Ok((a, b))
    }

    fn rects(&mut self) -> Res<Vec<[f64; 4]>> {
        let o = self.st.last().cloned().ok_or(Stop::Error("stackunderflow"))?;
        match &o.v {
            Val::Arr(_) => {
                self.pop()?;
                let v = o.nums().ok_or(TYPE)?;
                Ok(v.chunks_exact(4).map(|c| [c[0], c[1], c[2], c[3]]).collect())
            }
            Val::Str(t) => {
                self.pop()?;
                let v = encoded(&t.to_vec())?;
                Ok(v.chunks_exact(4).map(|c| [c[0], c[1], c[2], c[3]]).collect())
            }
            _ => Ok(vec![self.pop_nums()?]),
        }
    }

    fn rect_path(&self, r: &[[f64; 4]]) -> Vec<Seg> {
        let m = self.gs.ctm;
        r.iter().flat_map(|[x, y, w, h]| [Seg::Move(m.at((*x, *y))), Seg::Line(m.at((x + w, *y))), Seg::Line(m.at((x + w, y + h))), Seg::Line(m.at((*x, y + h))), Seg::Close]).collect()
    }

    // --- colour ---

    pub fn device(&self, n: usize) -> Rc<Space> {
        let (pdf, kind) = match n {
            1 => ("/DeviceGray", Kind::Gray),
            3 => ("/DeviceRGB", Kind::Rgb),
            _ => ("/DeviceCMYK", Kind::Cmyk),
        };
        Rc::new(Space { pdf: pdf.into(), n, kind, obj: Obj::null() })
    }

    pub fn paint_with(&mut self, n: usize, v: &[f64]) {
        let space = self.device(n);
        self.gs.colour = Colour { space, v: v.iter().map(|v| v.clamp(0.0, 1.0)).collect(), pattern: None };
    }

    /// A colour space from what describes it.
    pub fn space(&mut self, o: &Obj, depth: u8) -> Res<Rc<Space>> {
        if depth > 8 {
            return Err(RANGE);
        }
        let (name, args) = match &o.v {
            Val::Name(n) => (*n, Vec::new()),
            Val::Arr(a) => {
                let v = a.to_vec();
                let Some(Obj { v: Val::Name(n), .. }) = v.first() else { return Err(TYPE) };
                (*n, v)
            }
            _ => return Err(TYPE),
        };
        let text = self.names.text(name);
        let made = |pdf: String, n: usize, kind: Kind| Ok(Rc::new(Space { pdf, n, kind, obj: o.clone() }));
        match &text[..] {
            b"DeviceGray" | b"G" => made("/DeviceGray".into(), 1, Kind::Gray),
            b"DeviceRGB" => made("/DeviceRGB".into(), 3, Kind::Rgb),
            b"DeviceCMYK" => made("/DeviceCMYK".into(), 4, Kind::Cmyk),
            b"CIEBasedA" => made("/DeviceGray".into(), 1, Kind::Gray),
            b"CIEBasedABC" | b"CIEBasedDEF" => {
                // Those whose first value goes to a hundred are L*a*b*.
                let d = args.get(1).and_then(|d| d.dict()).cloned().ok_or(TYPE)?;
                let range = self.value(&d, "RangeABC").or(self.value(&d, "RangeDEF")).and_then(|r| r.nums()).unwrap_or_default();
                if range.len() == 6 && range[1] > 50.0 {
                    let white = self.value(&d, "WhitePoint").and_then(|r| r.nums()).filter(|w| w.len() == 3).unwrap_or(vec![0.9505, 1.0, 1.089]);
                    return made(format!("[/Lab<</WhitePoint[{}]/Range[{}]>>]", nums(&white), nums(&range[2..])), 3, Kind::Other(range));
                }
                made("/DeviceRGB".into(), 3, Kind::Rgb)
            }
            b"CIEBasedDEFG" => made("/DeviceCMYK".into(), 4, Kind::Cmyk),
            b"ICCBased" => {
                let d = args.get(1).and_then(|d| d.dict()).cloned().ok_or(TYPE)?;
                let n = self.value(&d, "N").and_then(|n| n.whole()).unwrap_or(3);
                Ok(self.device(n as usize))
            }
            b"Pattern" => {
                let base = match args.get(1) {
                    Some(b) => Some(self.space(b, depth + 1)?),
                    None => None,
                };
                let n = base.as_ref().map_or(0, |b| b.n);
                made("/Pattern".into(), n, Kind::Pattern(base))
            }
            b"Indexed" => {
                let base = self.space(args.get(1).ok_or(RANGE)?, depth + 1)?;
                let most = args.get(2).and_then(|m| m.whole()).ok_or(TYPE)?.clamp(0, 4095);
                let table = match args.get(3).map(|t| &t.v) {
                    Some(Val::Str(s)) => s.to_vec(),
                    Some(Val::Arr(p)) => {
                        // A procedure that gives the colour for a number.
                        let mut t = Vec::new();
                        for i in 0..=most {
                            self.push(Obj::int(i))?;
                            self.call_proc(p)?;
                            let at = self.st.len().checked_sub(base.n).ok_or(Stop::Error("stackunderflow"))?;
                            t.extend(self.st.split_off(at).iter().map(|v| (v.num().unwrap_or(0.0).clamp(0.0, 1.0) * 255.0).round() as u8));
                        }
                        t
                    }
                    _ => return Err(TYPE),
                };
                let hex: String = table.iter().map(|b| format!("{b:02X}")).collect();
                let id = self.pdf.add(format!("[/Indexed {} {} <{hex}>]", base.pdf, most.min(255)));
                made(format!("{id} 0 R"), 1, Kind::Indexed(most))
            }
            b"Separation" | b"DeviceN" => {
                let one = &text[..] == b"Separation";
                let names: Vec<Name> = match args.get(1).map(|n| &n.v) {
                    Some(Val::Name(n)) => vec![*n],
                    Some(Val::Str(t)) => vec![self.names.get(&t.to_vec())],
                    Some(Val::Arr(a)) => a.to_vec().iter().filter_map(|n| match &n.v { Val::Name(n) => Some(*n), Val::Str(t) => Some(self.names.get(&t.to_vec())), _ => None }).collect(),
                    _ => return Err(TYPE),
                };
                let n = names.len();
                let base = self.space(args.get(2).ok_or(RANGE)?, depth + 1)?;
                let Some(Val::Arr(p)) = args.get(3).map(|p| &p.v) else { return Err(TYPE) };
                if n == 0 || n > 32 {
                    return Err(RANGE);
                }
                let f = self.sampled(p, n, base.n)?;
                let list: Vec<String> = names.iter().map(|n| pdf::name(&self.names.text(*n))).collect();
                let id = if one { self.pdf.add(format!("[/Separation {} {} {f} 0 R]", list[0], base.pdf)) } else { self.pdf.add(format!("[/DeviceN[{}] {} {f} 0 R]", list.concat(), base.pdf)) };
                made(format!("{id} 0 R"), n, Kind::Tints)
            }
            _ => {
                // A space that was given a name.
                let kind = self.name("ColorSpace");
                let d = self.category(kind);
                let found = Ps::get(&d, name);
                match found {
                    Some(v) if !v.same(o) => self.space(&v, depth + 1),
                    _ => Err(UNDEFINED),
                }
            }
        }
    }

    /// A function of the PDF with what a procedure gives, at many places.
    fn sampled(&mut self, p: &Arr, n: usize, out: usize) -> Res<Id> {
        let size: usize = match n {
            1 => 256,
            2 => 17,
            3 => 9,
            4 => 6,
            5 | 6 => 3,
            _ => 2,
        };
        let total = size.checked_pow(n as u32).filter(|t| *t <= 300_000).ok_or(Stop::Error("limitcheck"))?;
        let mut data = Vec::with_capacity(total * out);
        for i in 0..total {
            let mut k = i;
            for _ in 0..n {
                self.push(Obj::real((k % size) as f64 / (size - 1) as f64))?;
                k /= size;
            }
            self.call_proc(p)?;
            let at = self.st.len().checked_sub(out).ok_or(Stop::Error("stackunderflow"))?;
            data.extend(self.st.split_off(at).iter().map(|v| (v.num().unwrap_or(0.0).clamp(0.0, 1.0) * 255.0).round() as u8));
        }
        let d = format!("/FunctionType 0/Domain[{}]/Range[{}]/Size[{}]/BitsPerSample 8", "0 1 ".repeat(n), "0 1 ".repeat(out), format!("{size} ").repeat(n));
        Ok(self.pdf.stream(&d, &data, true))
    }

    pub fn set_space(&mut self, s: Rc<Space>) {
        let v = match &s.kind {
            Kind::Cmyk => vec![0.0, 0.0, 0.0, 1.0],
            Kind::Tints => vec![1.0; s.n],
            _ => vec![0.0; s.n],
        };
        self.gs.colour = Colour { space: s, v, pattern: None };
    }

    // --- patterns ---

    /// The PDF's pattern for one that was made; whether it has colours.
    fn pattern(&mut self, d: &Dict) -> Res<(Id, bool)> {
        let made = self.n.made;
        let v = Ps::get(d, made).and_then(|v| v.nums()).ok_or(TYPE)?;
        Ok((v[0] as Id, v[1] != 0.0))
    }

    fn make_pattern(&mut self) -> Res {
        let m = M(self.pop()?.nums().and_then(|v| v.try_into().ok()).ok_or(TYPE)?);
        let d = self.pop_dict()?;
        let new = self.dict();
        *new.v.borrow_mut() = d.v.borrow().clone();
        let m = m.then(&self.gs.ctm);
        let n = self.n;
        let matrix = format!("/Matrix[{}]", nums(&m.0));
        let (id, coloured) = if Ps::get(&d, n.pattern_type).and_then(|t| t.whole()) == Some(2) {
            let sh = Ps::get(&d, n.shading).and_then(|s| s.dict().cloned()).ok_or(TYPE)?;
            let s = self.shading(&sh)?;
            (self.pdf.add(format!("<</PatternType 2/Shading {s} 0 R{matrix}>>")), true)
        } else {
            let coloured = Ps::get(&d, n.paint_type).and_then(|t| t.whole()) != Some(2);
            let get = |k: Name| Ps::get(&d, k).and_then(|v| v.num());
            let (x, y) = (get(n.xstep).ok_or(UNDEFINED)?, get(n.ystep).ok_or(UNDEFINED)?);
            let b = Ps::get(&d, n.bbox).and_then(|b| b.nums()).filter(|b| b.len() == 4).ok_or(TYPE)?;
            let p = Ps::get(&d, n.paint_proc).ok_or(UNDEFINED)?;
            let k = self.drawn(!coloured, M::default(), |s| {
                s.push(Obj::lit(Val::Dict(new.clone())))?;
                s.call(&p)
            })?;
            let t = format!("/Type/Pattern/PatternType 1/PaintType {}/TilingType {}/BBox[{}]/XStep {}/YStep {}{matrix}/Resources {}", if coloured { 1 } else { 2 }, get(n.tiling).unwrap_or(1.0) as i64, nums(&b), nums(&[if x == 0.0 { 1.0 } else { x }]), nums(&[if y == 0.0 { 1.0 } else { y }]), k.resources());
            (self.pdf.stream(&t, &k.out, true), coloured)
        };
        let v = self.nums(&[id as f64, coloured as i32 as f64]);
        self.put(&new, Key::Name(n.made), v);
        self.push(Obj::lit(Val::Dict(new)))
    }

    /// What something draws on a canvas of its own.
    pub fn drawn(&mut self, mute: bool, ctm: M, f: impl FnOnce(&mut Ps) -> Res) -> Res<Canvas> {
        if self.canvas.len() > 12 {
            return Err(Stop::Error("limitcheck"));
        }
        let keep = self.gs.clone();
        let states = self.states.len();
        self.gs.clip = None;
        self.gs.ctm = ctm;
        self.new_path();
        if !mute {
            self.paint_with(1, &[0.0]);
        }
        (self.gs.width, self.gs.cap, self.gs.join, self.gs.miter, self.gs.dash) = (1.0, 0, 0, 10.0, (Vec::new(), 0.0));
        self.canvas.push(Canvas { digits: 6, mute, ..Canvas::default() });
        let r = f(self);
        let mut k = self.canvas.pop().unwrap();
        k.finish();
        self.states.truncate(states);
        self.gs = keep;
        r.map(|_| k)
    }

    /// A function as the PDF has it.
    fn function(&mut self, o: &Obj, depth: u8) -> Res<String> {
        if depth > 10 {
            return Err(RANGE);
        }
        if let Val::Arr(a) = &o.v {
            let v = a.to_vec();
            let l: Res<Vec<String>> = v.iter().map(|f| self.function(f, depth + 1)).collect();
            return Ok(format!("[{}]", l?.join(" ")));
        }
        let d = o.dict().cloned().ok_or(TYPE)?;
        let mut s = String::new();
        for k in ["Domain", "Range", "C0", "C1", "Bounds", "Encode", "Decode", "Size"] {
            if let Some(v) = self.value(&d, k).and_then(|v| v.nums()) {
                s.push_str(&format!("/{k}[{}]", nums(&v)));
            }
        }
        for k in ["N", "BitsPerSample", "Order"] {
            if let Some(v) = self.value(&d, k).and_then(|v| v.num()) {
                s.push_str(&format!("/{k} {}", nums(&[v])));
            }
        }
        let kind = self.value(&d, "FunctionType").and_then(|v| v.whole()).ok_or(UNDEFINED)?;
        let id = match kind {
            0 => {
                let src = self.value(&d, "DataSource").ok_or(UNDEFINED)?;
                let data = self.all(&src)?;
                self.pdf.stream(&format!("/FunctionType 0{s}"), &data, true)
            }
            2 => self.pdf.add(format!("<</FunctionType 2{s}>>")),
            3 => {
                let f = self.value(&d, "Functions").ok_or(UNDEFINED)?;
                let f = self.function(&f, depth + 1)?;
                self.pdf.add(format!("<</FunctionType 3{s}/Functions {f}>>"))
            }
            _ => return Err(RANGE),
        };
        Ok(format!("{id} 0 R"))
    }

    /// All that a source of data gives.
    pub fn all(&mut self, o: &Obj) -> Res<Vec<u8>> {
        match &o.v {
            Val::Str(t) => Ok(t.to_vec()),
            Val::File(f) => {
                self.fill(f)?;
                let d = f.data.borrow().clone();
                let at = f.at.replace(d.len()).min(d.len());
                Ok(d[at..].to_vec())
            }
            Val::Arr(p) => {
                let mut v = Vec::new();
                loop {
                    self.call_proc(p)?;
                    let t = self.pop_str()?.to_vec();
                    if t.is_empty() || v.len() > 1 << 29 {
                        return Ok(v);
                    }
                    v.extend(t);
                }
            }
            _ => Err(TYPE),
        }
    }

    fn shading(&mut self, d: &Dict) -> Res<Id> {
        let kind = self.value(d, "ShadingType").and_then(|v| v.whole()).ok_or(UNDEFINED)?;
        let cs = self.value(d, "ColorSpace").ok_or(UNDEFINED)?;
        let cs = self.space(&cs, 0)?;
        let mut s = format!("/ShadingType {kind}/ColorSpace {}", cs.pdf);
        for k in ["Background", "BBox", "Domain", "Coords", "Matrix", "Decode"] {
            if let Some(v) = self.value(d, k).and_then(|v| v.nums()) {
                s.push_str(&format!("/{k}[{}]", nums(&v)));
            }
        }
        for k in ["BitsPerCoordinate", "BitsPerComponent", "BitsPerFlag", "VerticesPerRow"] {
            if let Some(v) = self.value(d, k).and_then(|v| v.num()) {
                s.push_str(&format!("/{k} {}", nums(&[v])));
            }
        }
        if let Some(Val::Arr(a)) = self.value(d, "Extend").map(|v| v.v) {
            let v: Vec<String> = a.to_vec().iter().map(|b| matches!(b.v, Val::Bool(true)).to_string()).collect();
            s.push_str(&format!("/Extend[{}]", v.join(" ")));
        }
        if let Some(f) = self.value(d, "Function") {
            let f = self.function(&f, 0)?;
            s.push_str(&format!("/Function {f}"));
        }
        if !(4..=7).contains(&kind) {
            return Ok(self.pdf.add(format!("<<{s}>>")));
        }
        let src = self.value(d, "DataSource").ok_or(UNDEFINED)?;
        if let (Val::Arr(a), false) = (&src.v, src.x) {
            // Numbers instead of packed data: flags, coordinates, colours.
            let v: Vec<f64> = a.to_vec().iter().filter_map(|v| v.num()).collect();
            let n = if s.contains("/Function") { 1 } else { cs.n };
            let (lo, hi) = v.iter().fold((0.0f64, 1.0f64), |(a, b), v| (a.min(*v), b.max(*v)));
            let mut flags = Vec::new();
            let mut i = 0;
            while i < v.len() {
                let flag = if kind == 5 { 0 } else { let f = v[i] as u8; i += 1; f };
                let (points, colours) = match (kind, flag) {
                    (4 | 5, _) => (1, 1),
                    (6, 0) => (12, 4),
                    (6, _) => (8, 2),
                    (_, 0) => (16, 4),
                    _ => (12, 2),
                };
                let need = points * 2 + colours * n;
                if i + need > v.len() {
                    break;
                }
                flags.push((flag, need, points * 2));
                i += need;
            }
            let mut i = 0;
            let mut out = Vec::new();
            for (flag, need, coords) in flags {
                if kind != 5 {
                    out.push(flag);
                    i += 1;
                }
                for (k, x) in v[i..i + need].iter().enumerate() {
                    let (a, b) = if k < coords { (lo, hi) } else { (0.0, 1.0) };
                    let t = ((x - a) / (b - a)).clamp(0.0, 1.0);
                    if k < coords { out.extend(((t * 4_294_967_295.0) as u32).to_be_bytes()) } else { out.extend(((t * 65_535.0).round() as u16).to_be_bytes()) }
                }
                i += need;
            }
            let decode = format!("/Decode[{} {} {}]/BitsPerCoordinate 32/BitsPerComponent 16/BitsPerFlag 8", nums(&[lo, hi]), nums(&[lo, hi]), "0 1 ".repeat(n));
            let s = s.split("/Decode[").next().unwrap_or("").to_string();
            return Ok(self.pdf.stream(&format!("{s}{decode}"), &out, true));
        }
        let data = self.all(&src)?;
        Ok(self.pdf.stream(&s, &data, true))
    }

    // --- pictures ---

    /// So many bytes of a source, which may give fewer.
    fn take(&mut self, o: &Obj, n: usize) -> Res<Vec<u8>> {
        match &o.v {
            Val::Str(t) => {
                // Over and over again.
                let t = t.to_vec();
                Ok(if t.is_empty() { Vec::new() } else { t.iter().copied().cycle().take(n).collect() })
            }
            Val::File(f) => {
                self.fill(f)?;
                let d = f.data.borrow().clone();
                let at = f.at.get().min(d.len());
                let e = (at + n).min(d.len());
                f.at.set(e);
                Ok(d[at..e].to_vec())
            }
            Val::Arr(p) if o.x => {
                let mut v = Vec::new();
                while v.len() < n {
                    self.call_proc(p)?;
                    let t = self.pop_str()?.to_vec();
                    if t.is_empty() {
                        break;
                    }
                    v.extend(t);
                }
                v.truncate(n);
                Ok(v)
            }
            _ => Err(TYPE),
        }
    }

    /// Paints a picture: size, bits, matrix, how values are to be taken,
    /// colour space (none for a stencil) and sources.
    #[allow(clippy::too_many_arguments)]
    fn picture(&mut self, w: usize, h: usize, bits: usize, m: M, decode: Vec<f64>, space: Option<Rc<Space>>, sources: Vec<Obj>, more: &str) -> Res {
        if w == 0 || h == 0 || w.saturating_mul(h) > 1 << 30 {
            return Ok(());
        }
        let n = space.as_ref().map_or(1, |s| s.n.max(1));
        let each = sources.len();
        let mut dict = format!("/Type/XObject/Subtype/Image/Width {w}/Height {h}{more}");
        let mut raw = None;
        let mut bits = bits;
        let mut data;
        if each > 1 {
            // A plane for each colour.
            let step = (w * bits).div_ceil(8);
            let mut planes = vec![Vec::with_capacity(step * h); each];
            // Row by row, since they may come out of one file in turn.
            for _ in 0..h {
                for (p, s) in planes.iter_mut().zip(&sources) {
                    let r = self.take(s, step)?;
                    p.extend(r);
                }
            }
            data = Vec::with_capacity(w * h * each);
            let most = ((1u32 << bits.min(8)) - 1) as f32;
            for y in 0..h {
                for x in 0..w {
                    for p in &planes {
                        let at = x * bits;
                        let b = p.get(y * step + at / 8).copied().unwrap_or(0);
                        data.push(match bits {
                            8 => b,
                            16 | 12 => p.get(y * step + at / 8).copied().unwrap_or(0),
                            _ => ((b >> (8 - bits - at % 8) & ((1u16 << bits) - 1) as u8) as f32 / most * 255.0) as u8,
                        });
                    }
                }
            }
            bits = 8;
        } else {
            let need = (w * bits * n).div_ceil(8) * h;
            let src = sources.into_iter().next().ok_or(Stop::Error("stackunderflow"))?;
            if let Val::File(f) = &src.v {
                // A photograph can stay as it is.
                self.fill(f)?;
                if f.at.get() == 0 && bits == 8 && f.data.borrow().len() >= need.min(1) {
                    raw = f.raw.borrow_mut().take().filter(|r| crate::codec::jpeg::read_info(r).is_ok_and(|i| i.width as usize == w && i.height as usize == h && i.components as usize == n));
                }
            }
            data = self.take(&src, need)?;
            data.resize(need, if space.is_some() { 0 } else { (decode.first() == Some(&0.0)) as u8 * 255 });
        }
        match &space {
            Some(s) => dict.push_str(&format!("/ColorSpace {}/BitsPerComponent {bits}", s.pdf)),
            None => dict.push_str("/ImageMask true/BitsPerComponent 1"),
        }
        // Say how values count only where it is not the usual way.
        let usual: Vec<f64> = match space.as_ref().map(|s| &s.kind) {
            Some(Kind::Indexed(_)) => vec![0.0, ((1u32 << bits) - 1) as f64],
            Some(Kind::Other(r)) => r.clone(),
            _ => [0.0, 1.0].repeat(n),
        };
        if decode.len() == usual.len() && decode != usual {
            dict.push_str(&format!("/Decode[{}]", nums(&decode)));
        }
        let id = match raw {
            Some(r) => self.pdf.stream(&format!("{dict}/Filter/DCTDecode"), &r, false),
            None => self.pdf.stream(&dict, &data, true),
        };
        // From the unit square with y up to the picture's rows from the top.
        let unit = M([w as f64, 0.0, 0.0, -(h as f64), 0.0, h as f64]);
        let Some(b) = m.back() else { return Err(Stop::Error("undefinedresult")) };
        let at = unit.then(&b).then(&self.gs.ctm);
        if space.is_none() {
            self.ready(false)?;
        } else {
            self.settle();
        }
        let k = self.now();
        k.used.insert(("XObject", format!("X{id}")), format!("{id} 0 R"));
        k.text(&format!("q {} cm /X{id} Do Q\n", nums(&at.0)));
        Ok(())
    }

    /// A picture that a dictionary describes.
    fn picture_by(&mut self, d: &Dict, stencil: bool) -> Res {
        let n = self.n;
        let kind = Ps::get(d, n.image_type).and_then(|t| t.whole()).unwrap_or(1);
        let get = |d: &Dict, k: Name| Ps::get(d, k);
        if kind == 3 {
            let data = get(d, n.data_dict).and_then(|d| d.dict().cloned()).ok_or(UNDEFINED)?;
            let mask = get(d, n.mask_dict).and_then(|d| d.dict().cloned()).ok_or(UNDEFINED)?;
            return self.masked(&data, &mask, get(d, n.interleave).and_then(|t| t.whole()).unwrap_or(3));
        }
        let (w, h, bits, m, decode, sources) = self.read_picture(d)?;
        let space = if stencil { None } else { Some(self.gs.colour.space.clone()) };
        let mut more = String::new();
        if matches!(get(d, n.interpolate).map(|v| v.v), Some(Val::Bool(true))) {
            more.push_str("/Interpolate true");
        }
        if kind == 4 {
            let c = get(d, n.mask_color).and_then(|c| c.nums()).ok_or(TYPE)?;
            let parts = space.as_ref().map_or(1, |s| s.n);
            let c = if c.len() == parts { c.iter().flat_map(|v| [*v, *v]).collect() } else { c };
            more.push_str(&format!("/Mask[{}]", nums(&c)));
        }
        self.picture(w, h, bits, m, decode, space, sources, &more)
    }

    #[allow(clippy::type_complexity)]
    fn read_picture(&mut self, d: &Dict) -> Res<(usize, usize, usize, M, Vec<f64>, Vec<Obj>)> {
        let n = self.n;
        let int = |k: Name| Ps::get(d, k).and_then(|v| v.whole()).and_then(|v| usize::try_from(v).ok());
        let m = M(Ps::get(d, n.matrix).and_then(|m| m.nums()).and_then(|v| v.try_into().ok()).ok_or(UNDEFINED)?);
        let decode = Ps::get(d, n.decode).and_then(|v| v.nums()).unwrap_or_default();
        let many = matches!(Ps::get(d, n.multiple).map(|v| v.v), Some(Val::Bool(true)));
        let sources = match Ps::get(d, n.source) {
            Some(Obj { v: Val::Arr(a), .. }) if many => a.to_vec(),
            Some(o) => vec![o],
            None => Vec::new(),
        };
        let bits = int(n.bits).unwrap_or(1);
        if !matches!(bits, 1 | 2 | 4 | 8 | 12 | 16) {
            return Err(RANGE);
        }
        Ok((int(n.width).ok_or(UNDEFINED)?, int(n.height).ok_or(UNDEFINED)?, bits, m, decode, sources))
    }

    /// A picture with a stencil that says where it is seen.
    fn masked(&mut self, data: &Dict, mask: &Dict, how: i64) -> Res {
        let (w, h, bits, m, decode, sources) = self.read_picture(data)?;
        let (mw, mh, mbits, _, mdecode, msources) = self.read_picture(mask)?;
        let space = self.gs.colour.space.clone();
        let n = space.n.max(1);
        if w * h > 1 << 28 || mw * mh > 1 << 28 {
            return Err(Stop::Error("limitcheck"));
        }
        let src = sources.into_iter().next().ok_or(UNDEFINED)?;
        let (mut px, mut seen) = (Vec::new(), Vec::new());
        match how {
            1 => {
                // The stencil's value comes before each pixel's.
                let step = (w * bits * (n + 1)).div_ceil(8);
                let all = self.take(&src, step * h)?;
                let get = |row: usize, i: usize| -> u32 { (0..bits).fold(0, |v, b| { let at = i * bits + b; v << 1 | (all.get(row * step + at / 8).copied().unwrap_or(0) >> (7 - at % 8) & 1) as u32 }) };
                let mut put = Packer::default();
                let mut bit = Packer::default();
                for y in 0..h {
                    for x in 0..w {
                        bit.put((get(y, x * (n + 1)) != 0) as u32, 1);
                        (1..=n).for_each(|c| put.put(get(y, x * (n + 1) + c), bits));
                    }
                    put.even();
                    bit.even();
                }
                (px, seen) = (put.out, bit.out);
            }
            2 => {
                // Rows in turn: as many of the stencil as fit one of the data.
                let (step, mstep) = ((w * bits * n).div_ceil(8), (mw * mbits).div_ceil(8));
                let (a, b) = if mh >= h { (1, mh / h.max(1)) } else { (h / mh.max(1), 1) };
                let mut y = 0;
                while y < h {
                    seen.extend(self.take(&src, mstep * b)?);
                    px.extend(self.take(&src, step * a)?);
                    y += a;
                }
            }
            _ => {
                let s = msources.into_iter().next().ok_or(UNDEFINED)?;
                seen = self.take(&s, (mw * mbits).div_ceil(8) * mh)?;
                px = self.take(&src, (w * bits * n).div_ceil(8) * h)?;
            }
        }
        let (mw, mh) = if how == 1 { (w, h) } else { (mw, mh) };
        seen.resize(mw.div_ceil(8) * mh, 0);
        // Ones hide and zeros show, unless it is said otherwise.
        let turned = mdecode.first() == Some(&1.0);
        let mask = self.pdf.stream(&format!("/Type/XObject/Subtype/Image/Width {mw}/Height {mh}/ImageMask true/BitsPerComponent 1{}", if turned { "/Decode[1 0]" } else { "" }), &seen, true);
        let t = self.string(&px);
        self.picture(w, h, bits, m, decode, Some(space), vec![t], &format!("/Mask {mask} 0 R"))
    }

    /// The outline of a line along the current path.
    fn outline(&self) -> Vec<Seg> {
        let g = &self.gs;
        let Some(b) = g.ctm.back() else { return Vec::new() };
        let p: Vec<Seg> = g.path.iter().map(|s| match s {
            Seg::Move(p) => Seg::Move(b.at(*p)),
            Seg::Line(p) => Seg::Line(b.at(*p)),
            Seg::Curve(p, q, r) => Seg::Curve(b.at(*p), b.at(*q), b.at(*r)),
            Seg::Close => Seg::Close,
        }).collect();
        use crate::raster::stroke::{LineCap, LineJoin, StrokeState};
        let st = StrokeState {
            width: g.width as f32,
            cap: match g.cap {
                1 => LineCap::Round,
                2 => LineCap::Square,
                _ => LineCap::Butt,
            },
            join: match g.join {
                1 => LineJoin::Round,
                2 => LineJoin::Bevel,
                _ => LineJoin::Miter,
            },
            miter_limit: g.miter as f32,
            dash: g.dash.0.iter().map(|d| *d as f32).collect(),
            dash_phase: g.dash.1 as f32,
            ..StrokeState::default()
        };
        let m = Matrix::new(g.ctm.0[0] as f32, g.ctm.0[1] as f32, g.ctm.0[2] as f32, g.ctm.0[3] as f32, g.ctm.0[4] as f32, g.ctm.0[5] as f32);
        let mut out = Vec::new();
        crate::raster::stroke::stroke_path(&to_path(&p), &st, &m, 0.05, &mut |q| {
            for (i, p) in q.iter().enumerate() {
                let p = (p.0 as f64, p.1 as f64);
                out.push(if i == 0 { Seg::Move(p) } else { Seg::Line(p) });
            }
            out.push(Seg::Close);
        });
        out
    }
}

#[derive(Default)]
struct Packer {
    out: Vec<u8>,
    hold: u8,
    n: usize,
}

impl Packer {
    fn put(&mut self, v: u32, bits: usize) {
        for b in (0..bits).rev() {
            self.hold = self.hold << 1 | (v >> b & 1) as u8;
            self.n += 1;
            if self.n == 8 {
                self.out.push(self.hold);
                (self.hold, self.n) = (0, 0);
            }
        }
    }
    fn even(&mut self) {
        while self.n != 0 {
            self.put(0, 1);
        }
    }
}

/// Numbers packed into a text, as user paths and rectangles may have them.
fn encoded(d: &[u8]) -> Res<Vec<f64>> {
    if d.first() != Some(&149) || d.len() < 4 {
        return Err(TYPE);
    }
    let r = d[1];
    let (little, r) = (r >= 128, r & 127);
    let n = if little { u16::from_le_bytes([d[2], d[3]]) } else { u16::from_be_bytes([d[2], d[3]]) } as usize;
    let size = if (32..48).contains(&r) { 2 } else { 4 };
    Ok(d[4..].chunks_exact(size).take(n).map(|c| {
        let mut b = [0u8; 4];
        b[..size].copy_from_slice(c);
        if little {
            b[..size].reverse();
        }
        match r {
            0..=31 => i32::from_be_bytes(b) as f64 / 2f64.powi(r as i32),
            32..=47 => i16::from_be_bytes([b[0], b[1]]) as f64 / 2f64.powi(r as i32 - 32),
            _ => f32::from_be_bytes(b) as f64,
        }
    }).collect())
}

fn matrix_on(s: &mut Ps) -> Res<Option<Arr>> {
    if let Some(Val::Arr(a)) = s.st.last().map(|o| &o.v) {
        if a.len == 6 {
            let a = a.clone();
            s.pop()?;
            return Ok(Some(a));
        }
        return Err(RANGE);
    }
    Ok(None)
}

fn matrix_of(a: &Arr) -> Res<M> {
    Ok(M(Obj::lit(Val::Arr(a.clone())).nums().and_then(|v| v.try_into().ok()).ok_or(TYPE)?))
}

fn put_matrix(s: &mut Ps, a: &Arr, m: &M) -> Res {
    if a.len != 6 {
        return Err(RANGE);
    }
    s.store(a, 0, m.0.iter().map(|v| Obj::real(*v)).collect());
    s.push(Obj::lit(Val::Arr(a.clone())))
}

/// Changes the current matrix, or one that is given.
fn change(s: &mut Ps, n: usize, f: fn(&[f64]) -> M) -> Res {
    let a = matrix_on(s)?;
    let mut v = vec![0.0; n];
    for x in v.iter_mut().rev() {
        *x = s.pop_num()?;
    }
    let m = f(&v);
    if !m.0.iter().all(|v| v.is_finite()) {
        return Err(Stop::Error("undefinedresult"));
    }
    match a {
        Some(a) => put_matrix(s, &a, &m),
        None => {
            s.gs.ctm = m.then(&s.gs.ctm);
            Ok(())
        }
    }
}

fn moved(s: &mut Ps, way: bool, back: bool) -> Res {
    let a = matrix_on(s)?;
    let m = match a {
        Some(a) => matrix_of(&a)?,
        None => s.gs.ctm,
    };
    let [x, y] = s.pop_nums()?;
    let m = if back { m.back().ok_or(Stop::Error("undefinedresult"))? } else { m };
    let p = if way { m.way((x, y)) } else { m.at((x, y)) };
    s.push(Obj::real(p.0))?;
    s.push(Obj::real(p.1))
}

/// Does something with the current state kept around it.
fn aside(s: &mut Ps, f: impl FnOnce(&mut Ps) -> Res) -> Res {
    let g = s.gs.clone();
    let r = f(s);
    s.gs = g;
    r
}

/// Takes values that are given back when they are asked for.
fn keep(s: &mut Ps, k: &'static str, n: usize) -> Res {
    let from = s.st.len().checked_sub(n).ok_or(Stop::Error("stackunderflow"))?;
    let v = s.st.split_off(from);
    s.gs.kept.insert(k, v);
    Ok(())
}

fn give(s: &mut Ps, k: &'static str, usual: fn(&mut Ps) -> Vec<Obj>) -> Res {
    let v = match s.gs.kept.get(k) {
        Some(v) => v.clone(),
        None => usual(s),
    };
    v.into_iter().try_for_each(|o| s.push(o))
}

fn nothing(s: &mut Ps) -> Vec<Obj> {
    vec![Obj { v: Val::Arr(View::new(Vec::new(), s.level)), x: true }]
}

/// Adds a user path to the current one.
fn user_path(s: &mut Ps, o: &Obj) -> Res {
    let a = o.arr().ok_or(TYPE)?.to_vec();
    // Numbers packed in a text, with the operators in another.
    if let (Some(t), Some(ops)) = (a.first().and_then(|v| if v.x { None } else { v.str().map(|t| encoded(&t.to_vec())).or(v.nums().map(Ok)) }), a.get(1).and_then(|v| v.str())) {
        let v = t?;
        let (mut i, mut times) = (0, 1);
        for c in ops.to_vec() {
            if c > 32 {
                times = c as usize - 32;
                continue;
            }
            for _ in 0..std::mem::replace(&mut times, 1) {
                let (n, op) = match c {
                    0 => (4, "setbbox"),
                    1 => (2, "moveto"),
                    2 => (2, "rmoveto"),
                    3 => (2, "lineto"),
                    4 => (2, "rlineto"),
                    5 => (6, "curveto"),
                    6 => (6, "rcurveto"),
                    7 => (5, "arc"),
                    8 => (5, "arcn"),
                    9 => (5, "arct"),
                    10 => (0, "closepath"),
                    11 => (0, "ucache"),
                    _ => return Err(TYPE),
                };
                for x in v.get(i..i + n).ok_or(TYPE)? {
                    s.push(Obj::real(*x))?;
                }
                i += n;
                let k = s.name(op);
                let f = Ps::get(&s.system, k).ok_or(UNDEFINED)?;
                s.call(&f)?;
            }
        }
        return Ok(());
    }
    s.call(&Obj { v: o.v.clone(), x: true })
}

pub fn operators() -> Vec<(&'static str, super::interp::Action)> {
    vec![
        // States.
        ("gsave", |s| s.keep_state()),
        ("grestore", |s| {
            if let Some(g) = s.states.pop() {
                s.gs = g;
            }
            Ok(())
        }),
        ("grestoreall", |s| {
            if let Some(g) = s.states.drain(..).next() {
                s.gs = g;
            }
            Ok(())
        }),
        ("gstate", |s| {
            s.bytes += s.gs.size();
            let g = Rc::new(std::cell::RefCell::new(s.gs.clone()));
            s.push(Obj::lit(Val::State(g)))
        }),
        ("currentgstate", |s| {
            let Val::State(g) = s.pop()?.v else { return Err(TYPE) };
            *g.borrow_mut() = s.gs.clone();
            s.push(Obj::lit(Val::State(g)))
        }),
        ("setgstate", |s| {
            let Val::State(g) = s.pop()?.v else { return Err(TYPE) };
            s.gs = g.borrow().clone();
            Ok(())
        }),
        ("initgraphics", |s| {
            let (kept, font) = (std::mem::take(&mut s.gs.kept), s.gs.font.take());
            s.gs = State { kept, font, ctm: s.page.ctm(), ..State::default() };
            Ok(())
        }),
        ("setlinewidth", |s| {
            s.gs.width = s.pop_num()?.abs();
            Ok(())
        }),
        ("currentlinewidth", |s| s.push(Obj::real(s.gs.width))),
        ("setlinecap", |s| {
            s.gs.cap = s.pop_int()?.clamp(0, 2);
            Ok(())
        }),
        ("currentlinecap", |s| s.push(Obj::int(s.gs.cap))),
        ("setlinejoin", |s| {
            s.gs.join = s.pop_int()?.clamp(0, 2);
            Ok(())
        }),
        ("currentlinejoin", |s| s.push(Obj::int(s.gs.join))),
        ("setmiterlimit", |s| {
            s.gs.miter = s.pop_num()?.max(1.0);
            Ok(())
        }),
        ("currentmiterlimit", |s| s.push(Obj::real(s.gs.miter))),
        ("setdash", |s| {
            let phase = s.pop_num()?;
            let v = s.pop()?.nums().ok_or(TYPE)?;
            if v.iter().any(|d| *d < 0.0) {
                return Err(RANGE);
            }
            s.gs.dash = if v.iter().sum::<f64>() > 0.0 { (v, phase) } else { (Vec::new(), 0.0) };
            Ok(())
        }),
        ("currentdash", |s| {
            let (v, p) = s.gs.dash.clone();
            let a = s.nums(&v);
            s.push(a)?;
            s.push(Obj::real(p))
        }),
        ("setflat", |s| {
            s.gs.flat = s.pop_num()?;
            Ok(())
        }),
        ("currentflat", |s| s.push(Obj::real(s.gs.flat))),
        ("setstrokeadjust", |s| {
            s.gs.adjust = s.pop_bool()?;
            Ok(())
        }),
        ("currentstrokeadjust", |s| s.push(Obj::bool(s.gs.adjust))),
        ("setsmoothness", |s| s.pop().map(drop)),
        ("currentsmoothness", |s| s.push(Obj::real(0.02))),
        ("setoverprint", |s| keep(s, "overprint", 1)),
        ("currentoverprint", |s| give(s, "overprint", |_| vec![Obj::bool(false)])),
        // Matrices.
        ("matrix", |s| {
            let a = s.nums(&M::default().0);
            s.push(a)
        }),
        ("identmatrix", |s| {
            let a = s.pop_arr()?;
            put_matrix(s, &a, &M::default())
        }),
        ("defaultmatrix", |s| {
            let a = s.pop_arr()?;
            let m = s.page.ctm();
            put_matrix(s, &a, &m)
        }),
        ("currentmatrix", |s| {
            let a = s.pop_arr()?;
            let m = s.gs.ctm;
            put_matrix(s, &a, &m)
        }),
        ("setmatrix", |s| {
            let a = s.pop_arr()?;
            s.gs.ctm = matrix_of(&a)?;
            Ok(())
        }),
        ("initmatrix", |s| {
            s.gs.ctm = s.page.ctm();
            Ok(())
        }),
        ("translate", |s| change(s, 2, |v| M([1.0, 0.0, 0.0, 1.0, v[0], v[1]]))),
        ("scale", |s| change(s, 2, |v| M([v[0], 0.0, 0.0, v[1], 0.0, 0.0]))),
        ("rotate", |s| change(s, 1, |v| {
            let r = v[0].rem_euclid(360.0);
            let (a, b) = match r {
                0.0 => (0.0, 1.0),
                90.0 => (1.0, 0.0),
                180.0 => (0.0, -1.0),
                270.0 => (-1.0, 0.0),
                r => r.to_radians().sin_cos(),
            };
            M([b, a, -a, b, 0.0, 0.0])
        })),
        ("concat", |s| {
            let a = s.pop_arr()?;
            s.gs.ctm = matrix_of(&a)?.then(&s.gs.ctm);
            Ok(())
        }),
        ("concatmatrix", |s| {
            let (c, b, a) = (s.pop_arr()?, s.pop_arr()?, s.pop_arr()?);
            let m = matrix_of(&a)?.then(&matrix_of(&b)?);
            put_matrix(s, &c, &m)
        }),
        ("invertmatrix", |s| {
            let (b, a) = (s.pop_arr()?, s.pop_arr()?);
            let m = matrix_of(&a)?.back().ok_or(Stop::Error("undefinedresult"))?;
            put_matrix(s, &b, &m)
        }),
        ("transform", |s| moved(s, false, false)),
        ("dtransform", |s| moved(s, true, false)),
        ("itransform", |s| moved(s, false, true)),
        ("idtransform", |s| moved(s, true, true)),
        // Paths.
        ("newpath", |s| {
            s.new_path();
            Ok(())
        }),
        ("currentpoint", |s| {
            let p = s.here()?;
            s.push(Obj::real(p.0))?;
            s.push(Obj::real(p.1))
        }),
        ("moveto", |s| {
            let [x, y] = s.pop_nums()?;
            let p = s.gs.ctm.at((x, y));
            s.move_to(p);
            Ok(())
        }),
        ("rmoveto", |s| {
            let [x, y] = s.pop_nums()?;
            let (p, d) = (s.gs.at.ok_or(Stop::Error("nocurrentpoint"))?, s.gs.ctm.way((x, y)));
            s.move_to((p.0 + d.0, p.1 + d.1));
            Ok(())
        }),
        ("lineto", |s| {
            let [x, y] = s.pop_nums()?;
            let p = s.gs.ctm.at((x, y));
            s.line_to(p)
        }),
        ("rlineto", |s| {
            let [x, y] = s.pop_nums()?;
            let (p, d) = (s.gs.at.ok_or(Stop::Error("nocurrentpoint"))?, s.gs.ctm.way((x, y)));
            s.line_to((p.0 + d.0, p.1 + d.1))
        }),
        ("curveto", |s| {
            let v: [f64; 6] = s.pop_nums()?;
            let m = s.gs.ctm;
            s.curve_to(m.at((v[0], v[1])), m.at((v[2], v[3])), m.at((v[4], v[5])))
        }),
        ("rcurveto", |s| {
            let v: [f64; 6] = s.pop_nums()?;
            let p = s.gs.at.ok_or(Stop::Error("nocurrentpoint"))?;
            let m = s.gs.ctm;
            let q = |x: f64, y: f64| { let d = m.way((x, y)); (p.0 + d.0, p.1 + d.1) };
            s.curve_to(q(v[0], v[1]), q(v[2], v[3]), q(v[4], v[5]))
        }),
        ("arc", |s| {
            let [x, y, r, a, b] = s.pop_nums()?;
            s.arc((x, y), r, a, b, true)
        }),
        ("arcn", |s| {
            let [x, y, r, a, b] = s.pop_nums()?;
            s.arc((x, y), r, a, b, false)
        }),
        ("arct", |s| s.arc_to().map(drop)),
        ("arcto", |s| {
            let (a, b) = s.arc_to()?;
            [a.0, a.1, b.0, b.1].into_iter().try_for_each(|v| s.push(Obj::real(v)))
        }),
        ("closepath", |s| {
            s.close();
            Ok(())
        }),
        ("flattenpath", |s| {
            let mut out = Vec::new();
            let mut at = (0.0, 0.0);
            for q in &s.gs.path {
                if let Seg::Curve(a, b, c) = q {
                    let n = (((a.0 - at.0).hypot(a.1 - at.1) + (b.0 - a.0).hypot(b.1 - a.1) + (c.0 - b.0).hypot(c.1 - b.1)).sqrt() * 2.0).ceil().clamp(4.0, 64.0) as usize;
                    for i in 1..=n {
                        let t = i as f64 / n as f64;
                        let r = 1.0 - t;
                        let f = |p: f64, a: f64, b: f64, c: f64| r * r * r * p + 3.0 * r * r * t * a + 3.0 * r * t * t * b + t * t * t * c;
                        out.push(Seg::Line((f(at.0, a.0, b.0, c.0), f(at.1, a.1, b.1, c.1))));
                    }
                    at = *c;
                } else {
                    if let Seg::Move(p) | Seg::Line(p) = q {
                        at = *p;
                    }
                    out.push(*q);
                }
            }
            s.gs.path = out;
            Ok(())
        }),
        ("reversepath", |s| {
            let mut out: Vec<Seg> = Vec::new();
            for part in parts(&s.gs.path) {
                let mut pts = Vec::new();
                let (mut closed, mut curves) = (false, Vec::new());
                for q in part {
                    match q {
                        Seg::Move(p) | Seg::Line(p) => {
                            pts.push(*p);
                            curves.push(None);
                        }
                        Seg::Curve(a, b, c) => {
                            pts.push(*c);
                            curves.push(Some((*a, *b)));
                        }
                        Seg::Close => closed = true,
                    }
                }
                for i in (0..pts.len()).rev() {
                    match curves.get(i + 1).copied().flatten() {
                        _ if i + 1 == pts.len() => out.push(Seg::Move(pts[i])),
                        Some((a, b)) => out.push(Seg::Curve(b, a, pts[i])),
                        None => out.push(Seg::Line(pts[i])),
                    }
                }
                if closed {
                    out.push(Seg::Close);
                }
            }
            s.gs.path = out;
            Ok(())
        }),
        ("strokepath", |s| {
            s.gs.path = s.outline();
            s.gs.at = bounds(&s.gs.path).map(|b| b.0);
            Ok(())
        }),
        ("pathbbox", |s| {
            if s.gs.path.is_empty() {
                return Err(Stop::Error("nocurrentpoint"));
            }
            let b = s.gs.ctm.back().ok_or(Stop::Error("undefinedresult"))?;
            let (lo, hi) = bounds(&s.gs.path).ok_or(Stop::Error("nocurrentpoint"))?;
            let q = [lo, (hi.0, lo.1), hi, (lo.0, hi.1)].map(|p| b.at(p));
            let f = |g: fn(f64, f64) -> f64, k: fn(&Pt) -> f64| q.iter().map(k).reduce(g).unwrap();
            for v in [f(f64::min, |p| p.0), f(f64::min, |p| p.1), f(f64::max, |p| p.0), f(f64::max, |p| p.1)] {
                s.push(Obj::real(v))?;
            }
            Ok(())
        }),
        ("setbbox", |s| s.pop_nums::<4>().map(drop)),
        ("ucache", |_| Ok(())),
        ("ucachestatus", |s| {
            s.push(Obj::lit(Val::Mark))?;
            (0..5).try_for_each(|_| s.push(Obj::int(0)))
        }),
        ("setucacheparams", |s| {
            let i = s.st.iter().rposition(|o| matches!(o.v, Val::Mark)).ok_or(Stop::Error("unmatchedmark"))?;
            s.st.truncate(i);
            Ok(())
        }),
        ("pathforall", |s| {
            let d = s.pop_proc()?;
            let c = s.pop_proc()?;
            let b = s.pop_proc()?;
            let a = s.pop_proc()?;
            let m = s.gs.ctm.back().ok_or(Stop::Error("undefinedresult"))?;
            s.exec.push(Frame::ForPath(s.gs.path.clone(), 0, [a, b, c, d], m));
            Ok(())
        }),
        ("clippath", |s| {
            s.gs.path = match &s.gs.clip {
                None => {
                    let [a, b, c, d] = s.page.area();
                    vec![Seg::Move((a, b)), Seg::Line((c, b)), Seg::Line((c, d)), Seg::Line((a, d)), Seg::Close]
                }
                Some(c) if c.up.is_none() => c.path.clone(),
                Some(c) => {
                    // What the bounds of all have in common.
                    let [mut a, mut b, mut x, mut y] = s.page.area();
                    let mut at = Some(c.clone());
                    while let Some(c) = at {
                        if let Some((lo, hi)) = bounds(&c.path) {
                            (a, b, x, y) = (a.max(lo.0), b.max(lo.1), x.min(hi.0), y.min(hi.1));
                        }
                        at = c.up.clone();
                    }
                    let (x, y) = (x.max(a), y.max(b));
                    vec![Seg::Move((a, b)), Seg::Line((x, b)), Seg::Line((x, y)), Seg::Line((a, y)), Seg::Close]
                }
            };
            s.gs.at = bounds(&s.gs.path).map(|b| b.0);
            s.gs.from = s.gs.at.unwrap_or_default();
            Ok(())
        }),
        ("initclip", |s| {
            s.gs.clip = None;
            Ok(())
        }),
        ("clip", |s| {
            let p = s.gs.path.clone();
            s.clip(p, false)
        }),
        ("eoclip", |s| {
            let p = s.gs.path.clone();
            s.clip(p, true)
        }),
        ("rectclip", |s| {
            let r = s.rects()?;
            let p = s.rect_path(&r);
            s.clip(p, false)?;
            s.new_path();
            Ok(())
        }),
        ("clipsave", |s| s.keep_state()),
        ("cliprestore", |s| {
            if let Some(g) = s.states.pop() {
                s.gs.clip = g.clip;
            }
            Ok(())
        }),
        // Painting.
        ("fill", |s| {
            let p = std::mem::take(&mut s.gs.path);
            s.gs.at = None;
            s.fill_path(&p, false)
        }),
        ("eofill", |s| {
            let p = std::mem::take(&mut s.gs.path);
            s.gs.at = None;
            s.fill_path(&p, true)
        }),
        ("stroke", |s| {
            let p = std::mem::take(&mut s.gs.path);
            s.gs.at = None;
            s.stroke(&p)
        }),
        ("rectfill", |s| {
            let r = s.rects()?;
            for r in r {
                let p = s.rect_path(&[r]);
                s.fill_path(&p, false)?;
            }
            Ok(())
        }),
        ("rectstroke", |s| {
            let mut m = None;
            if let Some(Val::Arr(a)) = s.st.last().map(|o| &o.v) {
                // A matrix for the pen, after the numbers.
                if a.len == 6 && s.st.len() > 1 && !matches!(s.st[s.st.len() - 2].v, Val::Name(_)) {
                    let a = a.clone();
                    if s.st[s.st.len() - 2].num().is_some() || s.st[s.st.len() - 2].arr().is_some() {
                        m = matrix_of(&a).ok();
                        if m.is_some() {
                            s.pop()?;
                        }
                    }
                }
            }
            let r = s.rects()?;
            let p = s.rect_path(&r);
            aside(s, |s| {
                if let Some(m) = m {
                    s.gs.ctm = m.then(&s.gs.ctm);
                }
                s.stroke(&p)
            })
        }),
        ("erasepage", |s| {
            if s.canvas.len() == 1 {
                let k = s.now();
                *k = Canvas::default();
            }
            Ok(())
        }),
        ("ufill", |s| {
            let o = s.pop()?;
            aside(s, |s| {
                s.new_path();
                user_path(s, &o)?;
                let p = s.gs.path.clone();
                s.fill_path(&p, false)
            })
        }),
        ("ueofill", |s| {
            let o = s.pop()?;
            aside(s, |s| {
                s.new_path();
                user_path(s, &o)?;
                let p = s.gs.path.clone();
                s.fill_path(&p, true)
            })
        }),
        ("ustroke", |s| {
            let mut o = s.pop()?;
            let mut m = None;
            if let Some(v) = o.nums().filter(|v| v.len() == 6) {
                m = Some(M(v.try_into().unwrap()));
                o = s.pop()?;
            }
            aside(s, |s| {
                s.new_path();
                user_path(s, &o)?;
                let p = s.gs.path.clone();
                if let Some(m) = m {
                    s.gs.ctm = m.then(&s.gs.ctm);
                }
                s.stroke(&p)
            })
        }),
        ("uappend", |s| {
            let o = s.pop()?;
            user_path(s, &o)
        }),
        ("ustrokepath", |s| {
            let o = s.pop()?;
            s.new_path();
            user_path(s, &o)?;
            s.gs.path = s.outline();
            Ok(())
        }),
        ("upath", |s| {
            s.pop_bool()?;
            let m = s.gs.ctm.back().ok_or(Stop::Error("undefinedresult"))?;
            let b = bounds(&s.gs.path).map_or([0.0; 4], |(a, b)| [m.at(a).0, m.at(a).1, m.at(b).0, m.at(b).1]);
            let mut v: Vec<Obj> = b.iter().map(|v| Obj::real(*v)).collect();
            let op = |s: &mut Ps, n: &str| { let n = s.name(n); Obj { v: Val::Name(n), x: true } };
            v.push(op(s, "setbbox"));
            for q in s.gs.path.clone() {
                let (pts, n) = match q {
                    Seg::Move(a) => (vec![a], "moveto"),
                    Seg::Line(a) => (vec![a], "lineto"),
                    Seg::Curve(a, b, c) => (vec![a, b, c], "curveto"),
                    Seg::Close => (Vec::new(), "closepath"),
                };
                v.extend(pts.into_iter().map(|p| m.at(p)).flat_map(|p| [Obj::real(p.0), Obj::real(p.1)]));
                v.push(op(s, n));
            }
            s.push(Obj { v: Val::Arr(View::new(v, s.level)), x: true })
        }),
        ("infill", hit),
        ("ineofill", hit),
        ("instroke", hit),
        ("inufill", hit),
        ("inueofill", hit),
        ("inustroke", hit),
        ("shfill", |s| {
            let d = s.pop_dict()?;
            let id = s.shading(&d)?;
            s.settle();
            let m = nums(&s.gs.ctm.0);
            let k = s.now();
            k.used.insert(("Shading", format!("S{id}")), format!("{id} 0 R"));
            k.text(&format!("q {m} cm /S{id} sh Q\n"));
            Ok(())
        }),
        // Colours.
        ("setgray", |s| {
            let v: [f64; 1] = s.pop_nums()?;
            s.paint_with(1, &v);
            Ok(())
        }),
        ("setrgbcolor", |s| {
            let v: [f64; 3] = s.pop_nums()?;
            s.paint_with(3, &v);
            Ok(())
        }),
        ("setcmykcolor", |s| {
            let v: [f64; 4] = s.pop_nums()?;
            s.paint_with(4, &v);
            Ok(())
        }),
        ("sethsbcolor", |s| {
            let [h, b, v]: [f64; 3] = s.pop_nums()?;
            let part = |k: f64| {
                let k = (k + h * 6.0).rem_euclid(6.0);
                v - v * b * k.min(4.0 - k).clamp(0.0, 1.0)
            };
            s.paint_with(3, &[part(5.0), part(3.0), part(1.0)]);
            Ok(())
        }),
        ("currentgray", |s| {
            let c = s.rgb();
            s.push(Obj::real(if matches!(s.gs.colour.space.kind, Kind::Gray) { s.gs.colour.v[0] } else { 0.3 * c[0] + 0.59 * c[1] + 0.11 * c[2] }))
        }),
        ("currentrgbcolor", |s| s.rgb().into_iter().try_for_each(|v| s.push(Obj::real(v)))),
        ("currenthsbcolor", |s| {
            let c = s.rgb();
            let (hi, lo) = (c[0].max(c[1]).max(c[2]), c[0].min(c[1]).min(c[2]));
            let d = hi - lo;
            let h = if d == 0.0 { 0.0 } else if hi == c[0] { (c[1] - c[2]) / d } else if hi == c[1] { 2.0 + (c[2] - c[0]) / d } else { 4.0 + (c[0] - c[1]) / d };
            for v in [(h / 6.0).rem_euclid(1.0), if hi > 0.0 { d / hi } else { 0.0 }, hi] {
                s.push(Obj::real(v))?;
            }
            Ok(())
        }),
        ("currentcmykcolor", |s| {
            let v = match s.gs.colour.space.kind {
                Kind::Cmyk => s.gs.colour.v.clone(),
                Kind::Gray => vec![0.0, 0.0, 0.0, 1.0 - s.gs.colour.v[0]],
                _ => {
                    let c = s.rgb();
                    let k = 1.0 - c[0].max(c[1]).max(c[2]);
                    vec![1.0 - c[0] - k, 1.0 - c[1] - k, 1.0 - c[2] - k, k]
                }
            };
            v.into_iter().try_for_each(|v| s.push(Obj::real(v)))
        }),
        ("setcolorspace", |s| {
            let o = s.pop()?;
            let c = s.space(&o, 0)?;
            s.set_space(c);
            Ok(())
        }),
        ("currentcolorspace", |s| {
            let c = s.gs.colour.space.clone();
            match &c.obj.v {
                Val::Arr(_) => s.push(c.obj.clone()),
                Val::Name(_) => {
                    let a = s.array(vec![c.obj.clone()]);
                    s.push(a)
                }
                _ => {
                    let n = s.name(&c.pdf[1..]);
                    let a = s.array(vec![Obj::name(n)]);
                    s.push(a)
                }
            }
        }),
        ("setcolor", |s| {
            let c = s.gs.colour.space.clone();
            let mut pattern = None;
            if let Kind::Pattern(_) = c.kind {
                let o = s.pop()?;
                match &o.v {
                    Val::Dict(d) => pattern = Some(d.clone()),
                    Val::Null => {}
                    _ => return Err(TYPE),
                }
            }
            // A pattern with colours of its own needs none.
            let n = if pattern.as_ref().is_some_and(|d| Ps::get(d, s.n.made).and_then(|v| v.nums()).is_some_and(|v| v[1] != 0.0)) { 0 } else { c.n };
            let mut v = vec![0.0; n];
            for x in v.iter_mut().rev() {
                *x = s.pop_num()?;
            }
            match &c.kind {
                Kind::Indexed(most) => v[0] = v[0].floor().clamp(0.0, *most as f64),
                Kind::Other(r) => v.iter_mut().enumerate().for_each(|(i, v)| *v = v.clamp(r[2 * i], r[2 * i + 1])),
                _ => v.iter_mut().for_each(|v| *v = v.clamp(0.0, 1.0)),
            }
            s.gs.colour = Colour { space: c, v, pattern };
            Ok(())
        }),
        ("currentcolor", |s| {
            let c = s.gs.colour.clone();
            for v in &c.v {
                s.push(Obj::real(*v))?;
            }
            match c.pattern {
                Some(d) => s.push(Obj::lit(Val::Dict(d))),
                None => Ok(()),
            }
        }),
        ("makepattern", |s| s.make_pattern()),
        ("setpattern", |s| {
            let o = s.pop()?;
            let d = o.dict().cloned().ok_or(TYPE)?;
            let coloured = Ps::get(&d, s.n.made).and_then(|v| v.nums()).ok_or(TYPE)?[1] != 0.0;
            let now = s.gs.colour.clone();
            let base = match &now.space.kind {
                Kind::Pattern(b) => b.clone(),
                _ => Some(now.space.clone()),
            };
            let n = if coloured { 0 } else { base.as_ref().map_or(0, |b| b.n) };
            let mut v = vec![0.0; n];
            let given = s.st.len() >= n && s.st[s.st.len() - n..].iter().all(|o| o.num().is_some());
            if given || matches!(now.space.kind, Kind::Pattern(_)) {
                for x in v.iter_mut().rev() {
                    *x = s.pop_num()?;
                }
            } else {
                v = now.v[..n.min(now.v.len())].to_vec();
            }
            let space = Rc::new(Space { pdf: "/Pattern".into(), n, kind: Kind::Pattern(base), obj: Obj::null() });
            s.gs.colour = Colour { space, v, pattern: Some(d) };
            Ok(())
        }),
        ("execform", |s| {
            let d = s.pop_dict()?;
            let m = s.n;
            let matrix = { let k = s.name("Matrix"); Ps::get(&d, k) }.and_then(|m| m.nums()).and_then(|v| v.try_into().ok()).map(M).ok_or(UNDEFINED)?;
            let p = Ps::get(&d, m.paint_proc).ok_or(UNDEFINED)?;
            aside(s, |s| {
                s.gs.ctm = matrix.then(&s.gs.ctm);
                if let Some(b) = Ps::get(&d, m.bbox).and_then(|b| b.nums()).filter(|b| b.len() == 4) {
                    let r = s.rect_path(&[[b[0], b[1], b[2] - b[0], b[3] - b[1]]]);
                    s.clip(r, false)?;
                }
                s.new_path();
                let states = s.states.len();
                s.push(Obj::lit(Val::Dict(d.clone())))?;
                let r = s.call(&p);
                s.states.truncate(states);
                r
            })
        }),
        // Pictures.
        ("image", |s| {
            if let Some(Val::Dict(d)) = s.st.last().map(|o| &o.v) {
                let d = d.clone();
                s.pop()?;
                return s.picture_by(&d, false);
            }
            let src = s.pop()?;
            let m = M(s.pop()?.nums().and_then(|v| v.try_into().ok()).ok_or(TYPE)?);
            let [w, h, b] = s.pop_nums()?;
            let g = s.device(1);
            s.picture(w.max(0.0) as usize, h.max(0.0) as usize, (b as usize).clamp(1, 16), m, Vec::new(), Some(g), vec![src], "")
        }),
        ("colorimage", |s| {
            let n = s.pop_int()?;
            let many = s.pop_bool()?;
            let mut src = Vec::new();
            for _ in 0..if many { n.clamp(1, 4) } else { 1 } {
                src.insert(0, s.pop()?);
            }
            let m = M(s.pop()?.nums().and_then(|v| v.try_into().ok()).ok_or(TYPE)?);
            let [w, h, b] = s.pop_nums()?;
            if !matches!(n, 1 | 3 | 4) {
                return Err(RANGE);
            }
            let g = s.device(n as usize);
            s.picture(w.max(0.0) as usize, h.max(0.0) as usize, (b as usize).clamp(1, 16), m, Vec::new(), Some(g), src, "")
        }),
        ("imagemask", |s| {
            if let Some(Val::Dict(d)) = s.st.last().map(|o| &o.v) {
                let d = d.clone();
                s.pop()?;
                return s.picture_by(&d, true);
            }
            let src = s.pop()?;
            let m = M(s.pop()?.nums().and_then(|v| v.try_into().ok()).ok_or(TYPE)?);
            let ones = s.pop_bool()?;
            let [w, h] = s.pop_nums()?;
            s.picture(w.max(0.0) as usize, h.max(0.0) as usize, 1, m, if ones { vec![1.0, 0.0] } else { vec![0.0, 1.0] }, None, vec![src], "")
        }),
        // What printers had; kept to be given back.
        ("settransfer", |s| keep(s, "transfer", 1)),
        ("currenttransfer", |s| give(s, "transfer", nothing)),
        ("setcolortransfer", |s| keep(s, "colours", 4)),
        ("currentcolortransfer", |s| give(s, "colours", |s| [nothing(s), nothing(s), nothing(s), nothing(s)].concat())),
        ("setscreen", |s| keep(s, "screen", 3)),
        ("currentscreen", |s| give(s, "screen", |s| [vec![Obj::real(60.0), Obj::real(45.0)], nothing(s)].concat())),
        ("setcolorscreen", |s| keep(s, "screens", 12)),
        ("currentcolorscreen", |s| give(s, "screens", |s| (0..4).flat_map(|_| [vec![Obj::real(60.0), Obj::real(45.0)], nothing(s)].concat()).collect())),
        ("sethalftone", |s| keep(s, "halftone", 1)),
        ("currenthalftone", |s| give(s, "halftone", |s| {
            let d = s.dict();
            s.put_name(&d, "HalftoneType", Obj::int(1));
            s.put_name(&d, "Frequency", Obj::real(60.0));
            s.put_name(&d, "Angle", Obj::real(45.0));
            let p = nothing(s).remove(0);
            s.put_name(&d, "SpotFunction", p);
            vec![Obj::lit(Val::Dict(d))]
        })),
        ("sethalftonephase", |s| keep(s, "phase", 2)),
        ("currenthalftonephase", |s| give(s, "phase", |_| vec![Obj::int(0), Obj::int(0)])),
        ("setblackgeneration", |s| keep(s, "black", 1)),
        ("currentblackgeneration", |s| give(s, "black", nothing)),
        ("setundercolorremoval", |s| keep(s, "under", 1)),
        ("currentundercolorremoval", |s| give(s, "under", nothing)),
        ("setcolorrendering", |s| keep(s, "rendering", 1)),
        ("currentcolorrendering", |s| give(s, "rendering", |s| vec![Obj::lit(Val::Dict(s.dict()))])),
        ("findcolorrendering", |s| {
            let o = s.pop()?;
            s.push(o)?;
            s.push(Obj::bool(false))
        }),
        // Pages.
        ("showpage", |s| super::show_page(s, true)),
        ("copypage", |s| super::show_page(s, false)),
        ("setpagedevice", |s| {
            let d = s.pop_dict()?;
            let k = s.n.page_size;
            if let Some(v) = Ps::get(&d, k).and_then(|v| v.nums()).filter(|v| v.len() == 2 && v.iter().all(|v| *v > 0.0)) {
                s.page.set(v[0], v[1]);
            }
            for k in ["EndPage", "BeginPage", "Install"] {
                if let Some(v) = s.value(&d, k).filter(|v| v.is_proc()) {
                    if k == "Install" {
                        let _ = s.call(&v);
                    }
                    let all = s.page.device.clone().unwrap_or_else(|| s.dict());
                    s.put_name(&all, k, v);
                    s.page.device = Some(all);
                }
            }
            let (font, kept) = (s.gs.font.take(), std::mem::take(&mut s.gs.kept));
            s.gs = State { ctm: s.page.ctm(), font, kept, ..State::default() };
            Ok(())
        }),
        ("currentpagedevice", |s| {
            let d = s.dict();
            let (w, h) = s.page.size();
            let v = s.nums(&[w, h]);
            s.put_name(&d, "PageSize", v);
            let v = s.nums(&[72.0, 72.0]);
            s.put_name(&d, "HWResolution", v);
            let v = s.nums(&[0.0, 0.0]);
            s.put_name(&d, "Margins", v);
            for k in ["Duplex", "Tumble", "ManualFeed", "Collate"] {
                s.put_name(&d, k, Obj::bool(false));
            }
            s.put_name(&d, "NumCopies", Obj::null());
            s.put_name(&d, "Separations", Obj::bool(false));
            let n = s.name("DeviceCMYK");
            s.put_name(&d, "ProcessColorModel", Obj::name(n));
            let p = nothing(s).remove(0);
            s.put_name(&d, "Install", p.clone());
            s.put_name(&d, "BeginPage", p);
            s.push(Obj::lit(Val::Dict(d)))
        }),
        ("nulldevice", |_| Ok(())),
        ("setmargins", |s| s.pop_nums::<2>().map(drop)),
    ]
}

fn hit(s: &mut Ps) -> Res {
    s.pop()?;
    if s.st.last().is_some_and(|o| o.num().is_some()) {
        s.pop()?;
    }
    s.push(Obj::bool(false))
}

/// The parts of a path, each from its move on.
fn parts(p: &[Seg]) -> Vec<&[Seg]> {
    let mut v = Vec::new();
    let mut from = 0;
    for i in 1..=p.len() {
        if i == p.len() || matches!(p[i], Seg::Move(_)) {
            v.push(&p[from..i]);
            from = i;
        }
    }
    v
}

impl Ps {
    /// The current colour as red, green and blue.
    fn rgb(&self) -> [f64; 3] {
        let c = &self.gs.colour;
        match (&c.space.kind, &c.v[..]) {
            (Kind::Gray, [g]) => [*g; 3],
            (Kind::Rgb, [r, g, b]) => [*r, *g, *b],
            (Kind::Cmyk, [c, m, y, k]) => [c, m, y].map(|v| (1.0 - v - k).max(0.0)),
            (Kind::Tints, [t, ..]) => [1.0 - t; 3],
            _ => [0.0; 3],
        }
    }
}
