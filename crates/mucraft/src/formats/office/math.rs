//! Equations (Office Math, ECMA-376 part 1, chapter 22), set as text with
//! fractions, scripts, roots and the like.

use super::dom::El;
use super::draw::{draw_line, Draw, Pen};
use super::fonts::Fonts;
use super::text::{CharStyle, LineStyle, Piece, Shaped};
use crate::geom::{Matrix, Rect};
use crate::raster::path::Path;
use std::sync::Arc;

pub enum Node {
    Row(Vec<Node>),
    /// Text, and whether letters are variables (italic).
    Text(String, bool),
    Frac(Box<Node>, Box<Node>, Bar),
    /// Base with its sub- and superscript.
    Script(Box<Node>, Option<Box<Node>>, Option<Box<Node>>),
    Root(Option<Box<Node>>, Box<Node>),
    /// Operator, below, above, what it applies to, and limits beside it.
    Big(char, Option<Box<Node>>, Option<Box<Node>>, Box<Node>, bool),
    Fence(String, String, String, Vec<Node>),
    /// Something centred below (or above) a base.
    Limit(Box<Node>, Box<Node>, bool),
    Accent(char, Box<Node>),
    Line(Box<Node>, bool),
    Grid(Vec<Vec<Node>>, bool),
}

#[derive(Clone, Copy, PartialEq)]
pub enum Bar {
    Full,
    None,
    Slash,
}

/// The nodes in a math element.
pub fn read(e: El) -> Node {
    let mut v = Vec::new();
    for k in e.content() {
        let arg = |n: &str| Box::new(k.child(n).map_or(Node::Row(Vec::new()), read));
        let given = |n: &str| k.child(n).map(|e| Box::new(read(e)));
        let pr = |p: &str, n: &str| k.child(p).and_then(|p| p.child(n)).and_then(|c| c.attr("val"));
        let chr = |p: &str, n: &str, d: &str| pr(p, n).unwrap_or(d).to_string();
        v.push(match k.name() {
            "r" => {
                let mut t = String::new();
                for x in k.elements().filter(|x| x.name() == "t") {
                    x.push_text(&mut t);
                }
                let plain = k.elements().filter(|x| x.name() == "rPr").any(|p| p.child("nor").is_some() || p.val("sty") == Some("p"));
                Node::Text(t, !plain)
            }
            "oMath" | "e" | "num" | "den" | "sub" | "sup" | "lim" | "fName" | "deg" | "box" | "borderBox" | "phant" => read(k),
            "f" => Node::Frac(
                arg("num"),
                arg("den"),
                match pr("fPr", "type") {
                    Some("noBar") => Bar::None,
                    Some("lin" | "skw") => Bar::Slash,
                    _ => Bar::Full,
                },
            ),
            "sSup" => Node::Script(arg("e"), None, given("sup")),
            "sSub" => Node::Script(arg("e"), given("sub"), None),
            "sSubSup" => Node::Script(arg("e"), given("sub"), given("sup")),
            "sPre" => Node::Row(vec![Node::Script(Box::new(Node::Row(Vec::new())), given("sub"), given("sup")), *arg("e")]),
            "rad" => {
                let hide = k.child("radPr").and_then(|p| p.child("degHide")).is_some_and(|d| d.attr("val").is_none_or(super::dom::is_on));
                Node::Root(given("deg").filter(|_| !hide), arg("e"))
            }
            "nary" => {
                let c = pr("naryPr", "chr").and_then(|c| c.chars().next()).unwrap_or('∫');
                let beside = match pr("naryPr", "limLoc") {
                    Some("undOvr") => false,
                    Some(_) => true,
                    None => matches!(c, '∫'..='∳'),
                };
                let shown = |n: &str, hide: &str| {
                    let off = k.child("naryPr").and_then(|p| p.child(hide)).is_some_and(|d| d.attr("val").is_none_or(super::dom::is_on));
                    given(n).filter(|_| !off)
                };
                Node::Big(c, shown("sub", "subHide"), shown("sup", "supHide"), arg("e"), beside)
            }
            "d" => Node::Fence(chr("dPr", "begChr", "("), chr("dPr", "sepChr", "|"), chr("dPr", "endChr", ")"), k.elements().filter(|x| x.name() == "e").map(read).collect()),
            "func" => Node::Row(vec![*arg("fName"), Node::Text("\u{2009}".into(), false), *arg("e")]),
            "limLow" => Node::Limit(arg("e"), arg("lim"), false),
            "limUpp" => Node::Limit(arg("e"), arg("lim"), true),
            "acc" => Node::Accent(pr("accPr", "chr").and_then(|c| c.chars().next()).unwrap_or('\u{302}'), arg("e")),
            "bar" => Node::Line(arg("e"), pr("barPr", "pos") == Some("top")),
            "groupChr" => Node::Limit(arg("e"), Box::new(Node::Text(chr("groupChrPr", "chr", "⏟"), false)), pr("groupChrPr", "pos") == Some("top")),
            "m" => Node::Grid(k.elements().filter(|r| r.name() == "mr").map(|r| r.elements().filter(|x| x.name() == "e").map(read).collect()).collect(), false),
            "eqArr" => Node::Grid(k.elements().filter(|x| x.name() == "e").map(|x| vec![read(x)]).collect(), true),
            _ => continue,
        });
    }
    if v.len() == 1 { v.pop().unwrap() } else { Node::Row(v) }
}

/// Something set: drawings with the baseline at 0, its width, and how far it
/// reaches above and below.
#[derive(Default)]
struct Set {
    draws: Vec<Draw>,
    w: f32,
    up: f32,
    down: f32,
}

impl Set {
    fn put(&mut self, o: Set, x: f32, y: f32) {
        self.up = self.up.max(o.up - y);
        self.down = self.down.max(o.down + y);
        self.w = self.w.max(x + o.w);
        self.draws.push(Draw::group(Matrix::translate(x, y), o.draws));
    }
}

type Styler<'s> = &'s dyn Fn(bool, f32) -> Arc<CharStyle>;

struct Setter<'s> {
    fonts: &'s Fonts,
    style: Styler<'s>,
    flat: bool,
}

/// The equation as an object in a line of text; `flat` ones have small
/// fractions, to keep in the line.
pub fn object(fonts: &Fonts, n: &Node, style: Styler, flat: bool) -> Piece {
    let s = Setter { fonts, style, flat }.set(n, 1.0);
    // Stands on its lowest point; the line adds its depth.
    let d = Draw::group(Matrix::translate(0.0, -s.down), s.draws);
    Piece::Object { w: s.w + 1.0, h: s.up, depth: s.down, draws: Arc::new(vec![d]) }
}

impl Setter<'_> {
    fn text(&self, t: &str, italic: bool, k: f32) -> Set {
        let mut out = Set::default();
        // Letters lean, digits and signs do not.
        let mut runs: Vec<(bool, String)> = Vec::new();
        for c in t.chars() {
            let it = italic && c.is_alphabetic() && !matches!(c, 'Α'..='Ω');
            let pad = matches!(c, '=' | '+' | '−' | '×' | '·' | '÷' | '<' | '>' | '≤' | '≥' | '≠' | '≈' | '→' | '⇒' | '⇔' | '∈' | '±' | '∪' | '∩') || c == '-' && italic;
            let c = if c == '-' && italic { '−' } else { c };
            match runs.last_mut() {
                Some(r) if r.0 == it && !pad => r.1.push(c),
                _ if pad => match runs.last_mut() {
                    Some(r) if !r.0 => r.1.extend(['\u{2005}', c, '\u{2005}']),
                    _ => runs.push((false, ['\u{2005}', c, '\u{2005}'].iter().collect())),
                },
                _ => runs.push((it, c.to_string())),
            }
        }
        for (it, s) in runs {
            let st = (self.style)(it, k);
            let sh = Shaped::new(self.fonts, &[Piece::Text(st.clone(), s)], &st, false);
            let w = sh.widths().1;
            let ls = LineStyle { nowrap: true, ..LineStyle::default() };
            for l in sh.lines(&ls, &mut |_, _| (0.0, 1e6, 0.0)) {
                let (b, x) = (l.base, out.w);
                draw_line(&mut out.draws, l, x, -b);
            }
            out.w += w;
            out.up = out.up.max(st.face.ascent * st.size * 0.85);
            out.down = out.down.max(st.face.descent * st.size * 0.8);
        }
        out
    }

    fn rule(&self, s: &mut Set, x: f32, y: f32, w: f32, t: f32) {
        let color = (self.style)(false, 1.0).color;
        s.draws.push(Draw::Rect { r: Rect::new(x, y - t / 2.0, x + w, y + t / 2.0), color, alpha: 1.0 });
    }

    /// A sign stretched to a height around the middle.
    fn tall(&self, c: &str, up: f32, down: f32, k: f32) -> Set {
        if c.is_empty() {
            return Set::default();
        }
        let s = self.text(c, false, k);
        let h = s.up + s.down;
        if up + down <= h * 1.15 {
            return s;
        }
        let f = (up + down) / h;
        let m = Matrix::new(1.0 + (f - 1.0).min(1.0) * 0.15, 0.0, 0.0, f, 0.0, down - s.down * f);
        Set { w: s.w * m.a, up, down, draws: vec![Draw::group(m, s.draws)] }
    }

    fn set(&self, n: &Node, k: f32) -> Set {
        let em = (self.style)(false, k).size;
        // Height of the minus sign above the baseline.
        let axis = em * 0.25;
        let t = (em * 0.045).max(0.4);
        let small = (k * 0.7).max(0.45);
        match n {
            Node::Text(s, it) => self.text(s, *it, k),
            Node::Row(v) => {
                let mut out = Set::default();
                for c in v {
                    let s = self.set(c, k);
                    let x = out.w;
                    out.put(s, x, 0.0);
                }
                out
            }
            Node::Frac(a, b, Bar::Slash) => {
                let mut out = self.set(a, k);
                for s in [self.text("/", false, k), self.set(b, k)] {
                    let x = out.w;
                    out.put(s, x, 0.0);
                }
                out
            }
            Node::Frac(a, b, bar) => {
                let kk = if k < 1.0 || self.flat { small } else { k * 0.9 };
                let (a, b) = (self.set(a, kk), self.set(b, kk));
                let w = a.w.max(b.w) + em * 0.2;
                let mut out = Set::default();
                let gap = em * 0.12;
                let (xa, xb) = ((w - a.w) / 2.0, (w - b.w) / 2.0);
                let (ya, yb) = (-axis - gap - a.down, -axis + gap + b.up);
                out.put(a, xa, ya);
                out.put(b, xb, yb);
                if *bar == Bar::Full {
                    self.rule(&mut out, em * 0.04, -axis, w - em * 0.08, t);
                }
                out.w = w;
                out
            }
            Node::Script(b, sub, sup) => {
                let mut out = self.set(b, k);
                let x = out.w + em * 0.03;
                let (up, down) = (out.up, out.down);
                if let Some(s) = sup {
                    let s = self.set(s, small);
                    let y = -(up - em * 0.35).max(em * 0.38).max(s.down + em * 0.2);
                    out.put(s, x, y);
                }
                if let Some(s) = sub {
                    let s = self.set(s, small);
                    let y = (down + em * 0.0).max(em * 0.18);
                    out.put(s, x, y);
                }
                out
            }
            Node::Root(deg, e) => {
                let e = self.set(e, k);
                let (up, down) = (e.up + em * 0.12, e.down);
                let mut x = 0.0;
                let mut out = Set::default();
                if let Some(d) = deg {
                    let d = self.set(d, k * 0.5);
                    x = (d.w - em * 0.2).max(0.0);
                    out.put(d, 0.0, -(up - down) * 0.5 - em * 0.15);
                }
                let sign = em * 0.55;
                let mut p = Path::new();
                p.move_to(x, -axis);
                p.line_to(x + sign * 0.25, -axis - em * 0.06);
                p.line_to(x + sign * 0.55, down);
                p.line_to(x + sign, -up);
                p.line_to(x + sign + e.w + em * 0.08, -up);
                let color = (self.style)(false, 1.0).color;
                out.draws.push(Draw::Path { path: Arc::new(p), even_odd: false, fill: None, pen: Some(Pen::new(color, t)), m: Matrix::IDENTITY });
                let w = e.w;
                out.put(e, x + sign + em * 0.04, 0.0);
                out.up = out.up.max(up + t);
                out.w = x + sign + w + em * 0.12;
                out
            }
            Node::Big(c, sub, sup, e, beside) => {
                let sign = self.text(&c.to_string(), false, k * 1.5);
                let drop = em * 0.16;
                let mut out = Set::default();
                let (sw, su, sd) = (sign.w, sign.up - drop, sign.down + drop);
                let limits = [sub.as_ref().map(|s| self.set(s, small)), sup.as_ref().map(|s| self.set(s, small))];
                let [lo, hi] = limits;
                if *beside {
                    out.put(sign, 0.0, drop);
                    if let Some(s) = hi {
                        out.put(s, sw, -su + em * 0.3);
                    }
                    if let Some(s) = lo {
                        out.put(s, sw * 0.8, sd);
                    }
                } else {
                    let w = [&lo, &hi].iter().filter_map(|s| s.as_ref().map(|s| s.w)).fold(sw, f32::max);
                    out.put(sign, (w - sw) / 2.0, drop);
                    if let Some(s) = hi {
                        let (x, y) = ((w - s.w) / 2.0, -su - s.down);
                        out.put(s, x, y);
                    }
                    if let Some(s) = lo {
                        let (x, y) = ((w - s.w) / 2.0, sd + s.up);
                        out.put(s, x, y);
                    }
                }
                let x = out.w + em * 0.15;
                out.put(self.set(e, k), x, 0.0);
                out
            }
            Node::Fence(a, sep, z, items) => {
                let sets: Vec<Set> = items.iter().map(|i| self.set(i, k)).collect();
                let up = sets.iter().map(|s| s.up).fold(0.0, f32::max);
                let down = sets.iter().map(|s| s.down).fold(0.0, f32::max);
                let mut out = Set::default();
                let add = |out: &mut Set, s: Set| {
                    let x = out.w;
                    out.put(s, x, 0.0);
                };
                add(&mut out, self.tall(a, up, down, k));
                for (i, s) in sets.into_iter().enumerate() {
                    if i > 0 {
                        add(&mut out, self.tall(sep, up, down, k));
                    }
                    add(&mut out, s);
                }
                add(&mut out, self.tall(z, up, down, k));
                out
            }
            Node::Limit(e, l, above) => {
                let (e, l) = (self.set(e, k), self.set(l, small));
                let w = e.w.max(l.w);
                let (xe, xl) = ((w - e.w) / 2.0, (w - l.w) / 2.0);
                let y = if *above { -e.up - l.down } else { e.down + l.up };
                let mut out = Set::default();
                out.put(e, xe, 0.0);
                out.put(l, xl, y);
                out
            }
            Node::Accent(c, e) => {
                let e = self.set(e, k);
                // Marks as characters that stand by themselves.
                let c = match c {
                    '\u{302}' => '^',
                    '\u{303}' => '~',
                    '\u{304}' | '\u{305}' => '¯',
                    '\u{307}' => '˙',
                    '\u{308}' => '¨',
                    '\u{20D7}' => '→',
                    '\u{306}' => '˘',
                    '\u{30C}' => 'ˇ',
                    c => *c,
                };
                let a = self.text(&c.to_string(), false, k * if c == '→' { 0.7 } else { 1.0 });
                let w = e.w;
                let (x, y) = ((w - a.w) / 2.0 + em * 0.04, -(e.up - em * 0.62).max(0.0) - if c == '→' { em * 0.4 } else { 0.0 });
                let mut out = Set::default();
                out.put(e, 0.0, 0.0);
                out.put(a, x, y);
                out.w = w.max(out.w.min(w + em * 0.1));
                out
            }
            Node::Line(e, top) => {
                let mut out = self.set(e, k);
                let y = if *top { -out.up - em * 0.06 } else { out.down + em * 0.04 };
                let w = out.w;
                self.rule(&mut out, 0.0, y, w, t);
                if *top { out.up += em * 0.12 } else { out.down += em * 0.1 }
                out
            }
            Node::Grid(rows, left) => {
                let sets: Vec<Vec<Set>> = rows.iter().map(|r| r.iter().map(|c| self.set(c, k)).collect()).collect();
                let n = sets.iter().map(|r| r.len()).max().unwrap_or(0);
                let gap = em * 0.8;
                let ws: Vec<f32> = (0..n).map(|i| sets.iter().filter_map(|r| r.get(i)).map(|s| s.w).fold(0.0, f32::max)).collect();
                let hs: Vec<(f32, f32)> = sets.iter().map(|r| (r.iter().map(|s| s.up).fold(em * 0.6, f32::max), r.iter().map(|s| s.down).fold(em * 0.15, f32::max))).collect();
                let lead = em * 0.2;
                let total: f32 = hs.iter().map(|h| h.0 + h.1 + lead).sum::<f32>() - lead;
                let mut y = -axis - total / 2.0;
                let mut out = Set::default();
                for (r, (up, down)) in sets.into_iter().zip(hs) {
                    y += up;
                    let mut x = 0.0;
                    for (i, s) in r.into_iter().enumerate() {
                        let dx = if *left { 0.0 } else { (ws[i] - s.w) / 2.0 };
                        out.put(s, x + dx, y);
                        x += ws[i] + gap;
                    }
                    y += down + lead;
                }
                out.w = ws.iter().sum::<f32>() + gap * n.saturating_sub(1) as f32;
                out
            }
        }
    }
}
