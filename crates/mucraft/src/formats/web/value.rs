//! Values of properties: lengths with `calc()`, sizes, tracks of grids,
//! gradients, shadows and the like.

use super::color::{self, Color};
use super::css::{split, Tok, Unit};
use std::rc::Rc;

/// What relative units are measured by, in pixels.
#[derive(Clone, Copy, Debug)]
pub struct Units {
    pub em: f32,
    pub rem: f32,
    pub ex: f32,
    pub ch: f32,
    pub lh: f32,
    pub vw: f32,
    pub vh: f32,
    pub color: Color,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Calc {
    Num(f32),
    Px(f32),
    Pct(f32),
    Add(Vec<Calc>),
    Mul(Box<Calc>, Box<Calc>),
    Div(Box<Calc>, Box<Calc>),
    Min(Vec<Calc>),
    Max(Vec<Calc>),
    Neg(Box<Calc>),
    /// A rounding to multiples: 0 nearest, 1 up, 2 down, 3 to zero.
    Round(u8, Box<Calc>, Box<Calc>),
}

impl Calc {
    pub fn of(&self, base: f32) -> f32 {
        match self {
            Calc::Num(v) | Calc::Px(v) => *v,
            Calc::Pct(v) => v * base,
            Calc::Add(l) => l.iter().map(|c| c.of(base)).sum(),
            Calc::Mul(a, b) => a.of(base) * b.of(base),
            Calc::Div(a, b) => {
                let d = b.of(base);
                if d == 0.0 { 0.0 } else { a.of(base) / d }
            }
            Calc::Min(l) => l.iter().map(|c| c.of(base)).fold(f32::INFINITY, f32::min),
            Calc::Max(l) => l.iter().map(|c| c.of(base)).fold(f32::NEG_INFINITY, f32::max),
            Calc::Neg(c) => -c.of(base),
            Calc::Round(how, a, b) => {
                let (a, b) = (a.of(base), b.of(base).abs());
                if b == 0.0 {
                    return a;
                }
                let q = a / b;
                b * match how {
                    0 => q.round(),
                    1 => q.ceil(),
                    2 => q.floor(),
                    _ => q.trunc(),
                }
            }
        }
    }

    fn any(&self, f: &dyn Fn(&Calc) -> bool) -> bool {
        f(self)
            || match self {
                Calc::Add(l) | Calc::Min(l) | Calc::Max(l) => l.iter().any(|c| c.any(f)),
                Calc::Mul(a, b) | Calc::Div(a, b) | Calc::Round(_, a, b) => a.any(f) || b.any(f),
                Calc::Neg(a) => a.any(f),
                _ => false,
            }
    }

    fn parse(t: &[Tok], u: &Units) -> Option<Calc> {
        let mut p = 0;
        let v = Self::sum(t, &mut p, u)?;
        (p == t.len()).then_some(v)
    }

    fn sum(t: &[Tok], p: &mut usize, u: &Units) -> Option<Calc> {
        let mut v = vec![Self::product(t, p, u)?];
        while let Some(op) = t.get(*p) {
            match op {
                Tok::Delim('+') => {
                    *p += 1;
                    v.push(Self::product(t, p, u)?);
                }
                Tok::Delim('-') => {
                    *p += 1;
                    v.push(Calc::Neg(Box::new(Self::product(t, p, u)?)));
                }
                _ => break,
            }
        }
        Some(if v.len() == 1 { v.pop().unwrap() } else { Calc::Add(v) })
    }

    fn product(t: &[Tok], p: &mut usize, u: &Units) -> Option<Calc> {
        let mut v = Self::one(t.get(*p)?, u)?;
        *p += 1;
        while let Some(op) = t.get(*p) {
            let times = match op {
                Tok::Delim('*') => true,
                Tok::Slash => false,
                _ => break,
            };
            let b = Self::one(t.get(*p + 1)?, u)?;
            *p += 2;
            v = if times { Calc::Mul(Box::new(v), Box::new(b)) } else { Calc::Div(Box::new(v), Box::new(b)) };
        }
        Some(v)
    }

    fn one(t: &Tok, u: &Units) -> Option<Calc> {
        Some(match t {
            Tok::Num(v) => Calc::Num(*v),
            Tok::Pct(v) => Calc::Pct(*v),
            Tok::Dim(v, Unit::Deg) => Calc::Num(*v),
            Tok::Dim(v, unit) => Calc::Px(v * scale(*unit, u)?),
            Tok::Ident(n) => Calc::Num(match &**n {
                "pi" => std::f32::consts::PI,
                "e" => std::f32::consts::E,
                "infinity" => 1e9,
                "-infinity" => -1e9,
                _ => return None,
            }),
            Tok::Func(n, a) => {
                let args = || split(a).map(|a| Calc::parse(a, u)).collect::<Option<Vec<_>>>();
                let number = |f: &dyn Fn(f32) -> f32| Some(Calc::Num(f(args()?.first()?.of(0.0))));
                match &**n {
                    "" | "calc" | "-webkit-calc" => Calc::parse(a, u)?,
                    "min" => Calc::Min(args()?),
                    "max" => Calc::Max(args()?),
                    "clamp" => {
                        let mut v = args()?;
                        if v.len() != 3 {
                            return None;
                        }
                        let top = v.pop()?;
                        let mid = v.pop()?;
                        Calc::Max(vec![v.pop()?, Calc::Min(vec![mid, top])])
                    }
                    "abs" => {
                        let v = args()?.pop()?;
                        Calc::Max(vec![v.clone(), Calc::Neg(Box::new(v))])
                    }
                    "round" => {
                        let first = split(a).next()?;
                        let how = match first {
                            [Tok::Ident(i)] => ["nearest", "up", "down", "to-zero"].iter().position(|n| *n == &**i),
                            _ => None,
                        };
                        let mut v = split(a).skip(how.is_some() as usize).map(|a| Calc::parse(a, u)).collect::<Option<Vec<_>>>()?;
                        let b = if v.len() > 1 { v.pop()? } else { Calc::Num(1.0) };
                        Calc::Round(how.unwrap_or(0) as u8, Box::new(v.pop()?), Box::new(b))
                    }
                    "sin" => number(&|v| v.to_radians().sin())?,
                    "cos" => number(&|v| v.to_radians().cos())?,
                    "tan" => number(&|v| v.to_radians().tan())?,
                    "sqrt" => number(&f32::sqrt)?,
                    "exp" => number(&f32::exp)?,
                    "sign" => number(&f32::signum)?,
                    "pow" => {
                        let v = args()?;
                        Calc::Num(v.first()?.of(0.0).powf(v.get(1)?.of(0.0)))
                    }
                    _ => return None,
                }
            }
            _ => return None,
        })
    }
}

fn scale(unit: Unit, u: &Units) -> Option<f32> {
    Some(match unit {
        Unit::Px => 1.0,
        Unit::Em => u.em,
        Unit::Rem => u.rem,
        Unit::Ex => u.ex,
        Unit::Ch => u.ch,
        Unit::Lh => u.lh,
        Unit::Vw => u.vw / 100.0,
        Unit::Vh => u.vh / 100.0,
        Unit::Vmin => u.vw.min(u.vh) / 100.0,
        Unit::Vmax => u.vw.max(u.vh) / 100.0,
        Unit::Fr | Unit::Deg | Unit::Other => return None,
    })
}

#[derive(Clone, Debug, PartialEq)]
pub enum Len {
    Px(f32),
    Pct(f32),
    Calc(Rc<Calc>),
}

impl Default for Len {
    fn default() -> Len {
        Len::Px(0.0)
    }
}

impl Len {
    pub fn of(&self, base: f32) -> f32 {
        match self {
            Len::Px(v) => *v,
            Len::Pct(v) => v * base,
            Len::Calc(c) => c.of(base),
        }
    }

    pub fn has_pct(&self) -> bool {
        match self {
            Len::Px(_) => false,
            Len::Pct(_) => true,
            Len::Calc(c) => c.any(&|c| matches!(c, Calc::Pct(_))),
        }
    }

    /// This far from the other end.
    fn from_end(self) -> Len {
        match self {
            Len::Px(v) if v == 0.0 => Len::Pct(1.0),
            Len::Pct(v) => Len::Pct(1.0 - v),
            v => {
                let c = match v {
                    Len::Px(v) => Calc::Px(v),
                    Len::Calc(c) => (*c).clone(),
                    Len::Pct(v) => Calc::Pct(v),
                };
                Len::Calc(Rc::new(Calc::Add(vec![Calc::Pct(1.0), Calc::Neg(Box::new(c))])))
            }
        }
    }
}

#[derive(Clone, Debug, PartialEq, Default)]
pub enum Size {
    /// Also "none", for greatest sizes.
    #[default]
    Auto,
    Len(Len),
    Min,
    Max,
    Fit(Option<Len>),
}

impl Units {
    pub fn len(&self, t: &Tok) -> Option<Len> {
        Some(match t {
            Tok::Num(v) if *v == 0.0 => Len::Px(0.0),
            Tok::Pct(v) => Len::Pct(*v),
            Tok::Dim(v, u) => Len::Px(v * scale(*u, self)?),
            Tok::Func(..) => {
                let c = Calc::one(t, self)?;
                let pct = c.any(&|c| matches!(c, Calc::Pct(_)));
                if pct {
                    Len::Calc(Rc::new(c))
                } else if c.any(&|c| matches!(c, Calc::Px(_))) || c.of(0.0) == 0.0 {
                    Len::Px(c.of(0.0))
                } else {
                    return None;
                }
            }
            _ => return None,
        })
    }

    pub fn px(&self, t: &Tok) -> Option<f32> {
        match self.len(t)? {
            Len::Px(v) => Some(v),
            _ => None,
        }
    }

    pub fn size(&self, t: &Tok) -> Option<Size> {
        Some(match t {
            Tok::Ident(n) => match &**n {
                "auto" | "none" => Size::Auto,
                "min-content" | "min-intrinsic" => Size::Min,
                "max-content" | "intrinsic" => Size::Max,
                "fit-content" => Size::Fit(None),
                "stretch" | "fill-available" | "-webkit-fill-available" | "-moz-available" | "available" => Size::Len(Len::Pct(1.0)),
                _ => return None,
            },
            Tok::Func(n, a) if &**n == "fit-content" => Size::Fit(Some(self.len(a.first()?)?)),
            t => Size::Len(self.len(t)?),
        })
    }

    pub fn number(&self, t: &Tok) -> Option<f32> {
        match t {
            Tok::Num(v) => Some(*v),
            Tok::Pct(v) => Some(*v),
            Tok::Func(..) => Some(Calc::one(t, self)?.of(1.0)),
            _ => None,
        }
    }

    pub fn angle(&self, t: &Tok) -> Option<f32> {
        match t {
            Tok::Dim(v, Unit::Deg) => Some(*v),
            Tok::Num(v) if *v == 0.0 => Some(0.0),
            Tok::Func(..) => Some(Calc::one(t, self)?.of(0.0)),
            _ => None,
        }
    }

    pub fn color(&self, t: &Tok) -> Option<Color> {
        color::parse(t, self.color)
    }
}

// ---------------------------------------------------------------------------
// Pictures

#[derive(Clone, Debug, PartialEq)]
pub struct Stop {
    pub color: Color,
    /// Where it is, along the line or (as a part of the turn) around.
    pub at: Option<Len>,
    /// Not a colour, but where the one before is half the next.
    pub hint: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Shape {
    /// The direction, clockwise from up; or the corner (right, down).
    Linear(Option<f32>, (f32, f32)),
    /// A circle or an ellipse; its size: how far, or radii.
    Radial { circle: bool, size: Extent, at: (Len, Len) },
    Conic { from: f32, at: (Len, Len) },
}

#[derive(Clone, Debug, PartialEq)]
pub enum Extent {
    ClosestSide,
    FarthestSide,
    ClosestCorner,
    FarthestCorner,
    Radii(Len, Len),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Gradient {
    pub shape: Shape,
    pub stops: Vec<Stop>,
    pub repeat: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Image {
    Url(Rc<str>),
    Gradient(Rc<Gradient>),
}

#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub enum Tiling {
    #[default]
    Repeat,
    Once,
    Space,
    Round,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Area {
    Border,
    Padding,
    Content,
    Text,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Fit {
    Cover,
    Contain,
    /// Width and height; none where it follows from the other.
    Sides(Option<Len>, Option<Len>),
}

/// A picture behind a box.
#[derive(Clone, Debug, PartialEq)]
pub struct Layer {
    pub image: Option<Image>,
    pub at: (Len, Len),
    pub size: Fit,
    pub tiling: (Tiling, Tiling),
    pub origin: Area,
    pub clip: Area,
}

impl Default for Layer {
    fn default() -> Layer {
        Layer { image: None, at: (Len::Pct(0.0), Len::Pct(0.0)), size: Fit::Sides(None, None), tiling: Default::default(), origin: Area::Padding, clip: Area::Border }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Shadow {
    pub x: f32,
    pub y: f32,
    pub blur: f32,
    pub spread: f32,
    pub color: Color,
    pub inset: bool,
}

impl Units {
    pub fn image(&self, t: &Tok) -> Option<Image> {
        match t {
            Tok::Url(u) => Some(Image::Url(u.clone())),
            Tok::Func(n, a) => {
                let name = n.strip_prefix("-webkit-").unwrap_or(n);
                let old = name.len() < n.len();
                if name == "image-set" {
                    return split(a).next()?.iter().find_map(|t| match t {
                        Tok::Str(s) => Some(Image::Url(s.clone())),
                        t => self.image(t),
                    });
                }
                let (repeat, name) = name.strip_prefix("repeating-").map_or((false, name), |n| (true, n));
                let mut parts: Vec<&[Tok]> = split(a).collect();
                let head = *parts.first()?;
                let plain = head.iter().any(|t| self.color(t).is_some());
                let shape = match name {
                    "linear-gradient" => {
                        let (mut angle, mut corner) = (None, (0.0, 1.0));
                        if !plain {
                            let toward: Vec<&str> = head.iter().filter_map(|t| t.ident()).collect();
                            if let Some(a) = head.first().and_then(|t| self.angle(t)) {
                                angle = Some(if old { 90.0 - a } else { a });
                            } else {
                                let side = |n: &str| toward.contains(&n) as u8 as f32;
                                corner = (side("right") - side("left"), side("bottom") - side("top"));
                                if old && !toward.contains(&"to") {
                                    corner = (-corner.0, -corner.1);
                                }
                            }
                        }
                        // Sides are angles, too.
                        if angle.is_none() && (corner.0 == 0.0 || corner.1 == 0.0) {
                            angle = Some(match corner {
                                (_, y) if y < 0.0 => 0.0,
                                (x, _) if x > 0.0 => 90.0,
                                (x, _) if x < 0.0 => 270.0,
                                _ => 180.0,
                            });
                        }
                        Shape::Linear(angle, corner)
                    }
                    "radial-gradient" => {
                        let (mut circle, mut size, mut at) = (None, Extent::FarthestCorner, (Len::Pct(0.5), Len::Pct(0.5)));
                        if !plain {
                            let cut = head.iter().position(|t| t.is("at")).unwrap_or(head.len());
                            if cut < head.len() {
                                at = self.place(&head[cut + 1..])?;
                            }
                            let mut lens = Vec::new();
                            for t in &head[..cut] {
                                match t.ident() {
                                    Some("circle") => circle = Some(true),
                                    Some("ellipse") => circle = Some(false),
                                    Some("closest-side" | "contain") => size = Extent::ClosestSide,
                                    Some("farthest-side") => size = Extent::FarthestSide,
                                    Some("closest-corner") => size = Extent::ClosestCorner,
                                    Some(_) => {}
                                    None => lens.push(self.len(t)?),
                                }
                            }
                            if let Some(a) = lens.first() {
                                circle = circle.or(Some(lens.len() == 1));
                                size = Extent::Radii(a.clone(), lens.get(1).unwrap_or(a).clone());
                            }
                        }
                        Shape::Radial { circle: circle.unwrap_or(false), size, at }
                    }
                    "conic-gradient" => {
                        let (mut from, mut at) = (0.0, (Len::Pct(0.5), Len::Pct(0.5)));
                        if !plain {
                            for (i, t) in head.iter().enumerate() {
                                if t.is("from") {
                                    from = self.angle(head.get(i + 1)?)?;
                                } else if t.is("at") {
                                    at = self.place(&head[i + 1..])?;
                                    break;
                                }
                            }
                        }
                        Shape::Conic { from, at }
                    }
                    _ => return None,
                };
                if !plain {
                    parts.remove(0);
                }
                let conic = matches!(shape, Shape::Conic { .. });
                let mut stops = Vec::new();
                for p in parts {
                    let color = p.iter().find_map(|t| self.color(t));
                    let at: Vec<Len> = p
                        .iter()
                        .filter(|t| self.color(t).is_none())
                        .filter_map(|t| if let (true, Some(a)) = (conic, self.angle(t)) { Some(Len::Pct(a / 360.0)) } else { self.len(t) })
                        .collect();
                    match color {
                        Some(color) => {
                            stops.push(Stop { color, at: at.first().cloned(), hint: false });
                            if let Some(b) = at.get(1) {
                                stops.push(Stop { color, at: Some(b.clone()), hint: false });
                            }
                        }
                        None => stops.push(Stop { color: color::CLEAR, at: Some(at.first()?.clone()), hint: true }),
                    }
                }
                (!stops.is_empty()).then(|| Image::Gradient(Rc::new(Gradient { shape, stops, repeat })))
            }
            _ => None,
        }
    }

    /// A place in a box: `left`, `20% 1em`, `right 10px bottom 0`.
    pub fn place(&self, t: &[Tok]) -> Option<(Len, Len)> {
        let (mut x, mut y): (Option<Len>, Option<Len>) = (None, None);
        let mut i = 0;
        while i < t.len() {
            let offset = t.get(i + 1).filter(|t| !matches!(t, Tok::Ident(_))).and_then(|t| self.len(t)).filter(|_| t.len() > 2);
            match t[i].ident() {
                Some("center") => {
                    if x.is_none() && !t.get(i + 1).is_some_and(|t| t.is("left") || t.is("right")) {
                        x = Some(Len::Pct(0.5));
                    } else {
                        y = Some(Len::Pct(0.5));
                    }
                }
                Some(n @ ("left" | "right" | "top" | "bottom")) => {
                    let end = matches!(n, "right" | "bottom");
                    let used = offset.is_some() && (t.len() == 4 || t.len() == 3);
                    let v = if used { offset.unwrap() } else { Len::Pct(0.0) };
                    i += used as usize;
                    let v = if end { v.from_end() } else { v };
                    if matches!(n, "left" | "right") {
                        // "center left" and the like.
                        if x.is_some() && y.is_none() {
                            y = x.take();
                        }
                        x = Some(v);
                    } else {
                        y = Some(v);
                    }
                }
                Some(_) => return None,
                None => {
                    let v = self.len(&t[i])?;
                    if x.is_none() && (y.is_none() || t.len() < 2) { x = Some(v) } else { y = Some(v) }
                }
            }
            i += 1;
        }
        Some((x.unwrap_or(Len::Pct(0.5)), y.unwrap_or(Len::Pct(0.5))))
    }

    pub fn shadows(&self, t: &[Tok]) -> Vec<Shadow> {
        split(t)
            .filter_map(|s| {
                let l: Vec<f32> = s.iter().filter_map(|t| self.px(t)).collect();
                let at = |i: usize| l.get(i).copied().unwrap_or(0.0);
                (l.len() >= 2).then(|| Shadow {
                    x: at(0),
                    y: at(1),
                    blur: at(2).max(0.0),
                    spread: at(3),
                    color: s.iter().find_map(|t| self.color(t)).unwrap_or(self.color),
                    inset: s.iter().any(|t| t.is("inset")),
                })
            })
            .collect()
    }
}

// ---------------------------------------------------------------------------
// Transformations

#[derive(Clone, Debug, PartialEq)]
pub enum Step {
    Move(Len, Len),
    Scale(f32, f32),
    Turn(f32),
    Skew(f32, f32),
    Matrix([f32; 6]),
}

impl Units {
    pub fn steps(&self, t: &[Tok]) -> Vec<Step> {
        t.iter()
            .filter_map(|t| {
                let Tok::Func(n, a) = t else { return None };
                let a: Vec<&Tok> = a.iter().filter(|t| **t != Tok::Comma).collect();
                let len = |i: usize| a.get(i).and_then(|t| self.len(t));
                let num = |i: usize| a.get(i).and_then(|t| self.number(t));
                let angle = |i: usize| a.get(i).and_then(|t| self.angle(t));
                let zero = Len::Px(0.0);
                Some(match &**n {
                    "translate" | "translate3d" => Step::Move(len(0)?, len(1).unwrap_or(zero)),
                    "translatex" => Step::Move(len(0)?, zero),
                    "translatey" => Step::Move(zero, len(0)?),
                    "scale" | "scale3d" => Step::Scale(num(0)?, num(1).unwrap_or(num(0)?)),
                    "scalex" => Step::Scale(num(0)?, 1.0),
                    "scaley" => Step::Scale(1.0, num(0)?),
                    "rotate" | "rotatez" => Step::Turn(angle(0)?),
                    // Seen from the front, these make things narrower.
                    "rotatex" => Step::Scale(1.0, angle(0)?.to_radians().cos()),
                    "rotatey" => Step::Scale(angle(0)?.to_radians().cos(), 1.0),
                    "rotate3d" => match (num(0)?, num(1)?, angle(3)?) {
                        (x, y, a) if x == 0.0 && y == 0.0 => Step::Turn(a),
                        (x, _, a) if x != 0.0 => Step::Scale(1.0, a.to_radians().cos()),
                        (_, _, a) => Step::Scale(a.to_radians().cos(), 1.0),
                    },
                    "skew" => Step::Skew(angle(0)?, angle(1).unwrap_or(0.0)),
                    "skewx" => Step::Skew(angle(0)?, 0.0),
                    "skewy" => Step::Skew(0.0, angle(0)?),
                    "matrix" => Step::Matrix([num(0)?, num(1)?, num(2)?, num(3)?, num(4)?, num(5)?]),
                    "matrix3d" => Step::Matrix([num(0)?, num(1)?, num(4)?, num(5)?, num(12)?, num(13)?]),
                    _ => return None,
                })
            })
            .collect()
    }
}

// ---------------------------------------------------------------------------
// Grids

#[derive(Clone, Debug, PartialEq)]
pub enum Track {
    Auto,
    Len(Len),
    Fr(f32),
    Min,
    Max,
    Between(Box<Track>, Box<Track>),
    Fit(Len),
}

/// The rows or columns that a grid names.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct Tracks {
    pub list: Vec<Track>,
    /// The names of the lines, before each track and after the last.
    pub names: Vec<Vec<Rc<str>>>,
    /// As many as there is room for: where they are, how many of the list
    /// repeat, and whether empty ones go away.
    pub fill: Option<(usize, usize, bool)>,
    /// They are those of the grid around.
    pub sub: bool,
}

#[derive(Clone, Debug, PartialEq, Default)]
pub enum Place {
    #[default]
    Auto,
    Line(i32),
    Span(u32),
    Name(Rc<str>, i32),
    SpanTo(Rc<str>),
}

impl Units {
    pub fn track(&self, t: &Tok) -> Option<Track> {
        Some(match t {
            Tok::Dim(v, Unit::Fr) => Track::Fr(v.max(0.0)),
            Tok::Ident(n) => match &**n {
                "auto" => Track::Auto,
                "min-content" => Track::Min,
                "max-content" => Track::Max,
                _ => return None,
            },
            Tok::Func(n, a) if &**n == "minmax" => {
                let mut p = split(a);
                let (a, b) = (self.track(p.next()?.first()?)?, self.track(p.next()?.first()?)?);
                Track::Between(Box::new(a), Box::new(b))
            }
            Tok::Func(n, a) if &**n == "fit-content" => Track::Fit(self.len(a.first()?)?),
            t => Track::Len(self.len(t)?),
        })
    }

    pub fn tracks(&self, t: &[Tok]) -> Option<Tracks> {
        let mut v = Tracks { names: vec![Vec::new()], ..Tracks::default() };
        if t.first().is_some_and(|t| t.is("subgrid")) {
            v.sub = true;
            return Some(v);
        }
        if t.len() == 1 && t[0].is("none") {
            return Some(v);
        }
        self.add_tracks(t, &mut v)?;
        Some(v)
    }

    fn add_tracks(&self, t: &[Tok], v: &mut Tracks) -> Option<()> {
        for t in t {
            match t {
                Tok::Func(n, a) if &**n == "[" => {
                    let last = v.names.last_mut()?;
                    last.extend(a.iter().filter_map(|t| if let Tok::Ident(i) = t { Some(i.clone()) } else { None }));
                }
                Tok::Func(n, a) if &**n == "repeat" => {
                    let i = a.iter().position(|t| *t == Tok::Comma)?;
                    let rest = &a[i + 1..];
                    match a.first()? {
                        Tok::Ident(k) if matches!(&**k, "auto-fill" | "auto-fit") => {
                            let start = v.list.len();
                            self.add_tracks(rest, v)?;
                            v.fill = Some((start, v.list.len() - start, &**k == "auto-fit"));
                        }
                        n => {
                            for _ in 0..(self.number(n)? as usize).clamp(1, 1000) {
                                self.add_tracks(rest, v)?;
                            }
                        }
                    }
                }
                t => {
                    v.list.push(self.track(t)?);
                    v.names.push(Vec::new());
                }
            }
        }
        Some(())
    }
}

pub fn place(t: &[Tok]) -> Place {
    let (mut span, mut n, mut name) = (false, None, None);
    for t in t {
        match t {
            Tok::Ident(i) if &**i == "span" => span = true,
            Tok::Ident(i) if &**i == "auto" => return Place::Auto,
            Tok::Ident(i) => name = Some(i.clone()),
            Tok::Num(v) => n = Some(*v as i32),
            _ => {}
        }
    }
    match (span, n, name) {
        (true, _, Some(name)) => Place::SpanTo(name),
        (true, n, _) => Place::Span(n.unwrap_or(1).clamp(1, 1000) as u32),
        (_, n, Some(name)) => Place::Name(name, n.unwrap_or(1)),
        (_, Some(n), _) if n != 0 => Place::Line(n.clamp(-1000, 1000)),
        _ => Place::Auto,
    }
}

#[cfg(test)]
mod tests {
    use super::super::css::tokens;
    use super::*;

    const U: Units = Units { em: 20.0, rem: 16.0, ex: 10.0, ch: 10.0, lh: 24.0, vw: 700.0, vh: 1000.0, color: [0, 0, 0, 255] };

    #[test]
    fn lengths() {
        let l = |s: &str| U.len(&tokens(s)[0]).map(|l| l.of(200.0));
        assert_eq!(l("2em"), Some(40.0));
        assert_eq!(l("10vw"), Some(70.0));
        assert_eq!(l("calc(100% - (2 * 1rem + 4px) / 2)"), Some(182.0));
        assert_eq!(l("clamp(10px, 50%, 4em)"), Some(80.0));
        assert_eq!(l("min(5px, 10%, 1em)"), Some(5.0));
        assert_eq!(l("5"), None);
    }

    #[test]
    fn places_and_tracks() {
        let p = |s: &str| U.place(&tokens(s)).map(|(x, y)| (x.of(100.0), y.of(200.0))).unwrap();
        assert_eq!(p("center"), (50.0, 100.0));
        assert_eq!(p("top"), (50.0, 0.0));
        assert_eq!(p("top left"), (0.0, 0.0));
        assert_eq!(p("right 10px bottom 20px"), (90.0, 180.0));
        assert_eq!(p("25% 10px"), (25.0, 10.0));
        assert_eq!(p("bottom right"), (100.0, 200.0));
        let t = U.tracks(&tokens("[a] 1fr repeat(2, 10px [b]) minmax(min-content, 2fr)")).unwrap();
        assert_eq!(t.list.len(), 4);
        assert_eq!(&*t.names[0][0], "a");
        assert_eq!(t.names[2].len(), 1);
        assert_eq!(place(&tokens("span 2")), Place::Span(2));
    }

    #[test]
    fn gradients() {
        let g = |s: &str| if let Some(Image::Gradient(g)) = U.image(&tokens(s)[0]) { (*g).clone() } else { panic!() };
        assert_eq!(g("linear-gradient(to right, red, blue 50%)").shape, Shape::Linear(Some(90.0), (1.0, 0.0)));
        assert_eq!(g("linear-gradient(red, blue)").stops.len(), 2);
        assert_eq!(g("repeating-linear-gradient(45deg, red 0 10px, blue 10px 20px)").stops.len(), 4);
        assert!(matches!(g("radial-gradient(circle at top left, red, blue)").shape, Shape::Radial { circle: true, .. }));
    }
}
