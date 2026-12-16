//! DrawingML (ECMA-376 part 1, chapter 20): themes, colours, fills, lines
//! and shape geometry, shared by the three kinds of document.

use super::dom::{Dom, El};
use super::draw::{Arrow, Draw, Fill, Gradient, GradientKind, Hatch, Pen};
use super::package::Rels;
use super::preset::{self, geo, FillMode};
use crate::geom::Matrix;
use crate::raster::path::Path;
use crate::raster::stroke::LineCap;
use std::collections::HashMap;
use std::sync::Arc;

/// English metric units in points.
pub const EMU: f32 = 1.0 / 12700.0;

pub fn emu(e: El, name: &str) -> f32 {
    e.num::<f64>(name).unwrap_or(0.0) as f32 * EMU
}

pub type Rgba = ([u8; 3], f32);

/// A document's theme.
#[derive(Default)]
pub struct Theme {
    dom: Option<Dom>,
    colors: HashMap<String, [u8; 3]>,
}

impl Theme {
    pub fn parse(data: Option<Vec<u8>>) -> Theme {
        let mut t = Theme { dom: data.map(Dom::parse), colors: HashMap::new() };
        for (n, c) in [
            ("dk1", 0x000000),
            ("lt1", 0xFFFFFF),
            ("dk2", 0x44546A),
            ("lt2", 0xE7E6E6),
            ("accent1", 0x4472C4),
            ("accent2", 0xED7D31),
            ("accent3", 0xA5A5A5),
            ("accent4", 0xFFC000),
            ("accent5", 0x5B9BD5),
            ("accent6", 0x70AD47),
            ("hlink", 0x0563C1),
            ("folHlink", 0x954F72u32),
        ] {
            t.colors.insert(n.into(), rgb(c));
        }
        let found: Vec<(String, [u8; 3])> = match t.elements("clrScheme") {
            Some(s) => s.elements().filter_map(|e| Some((e.name().to_string(), color_in(e, &Colors::plain(&t))?.0))).collect(),
            None => Vec::new(),
        };
        t.colors.extend(found);
        t
    }

    /// The part itself, when the document has one.
    pub fn root(&self) -> Option<El<'_>> {
        Some(self.dom.as_ref()?.root())
    }

    fn elements(&self, name: &str) -> Option<El<'_>> {
        self.root()?.at(&["themeElements", name])
    }

    pub fn color(&self, name: &str) -> Option<[u8; 3]> {
        self.colors.get(name).copied()
    }

    /// A theme font: `major` or `minor`, for `latin`, `ea` or `cs` text.
    pub fn font(&self, major: bool, script: &str) -> Option<&str> {
        let f = self.elements("fontScheme")?.child(if major { "majorFont" } else { "minorFont" })?;
        f.child(script)?.attr("typeface").filter(|t| !t.is_empty())
    }

    /// A background of the format scheme, by its number (from 1001).
    pub fn background(&self, idx: usize, c: &Colors, rels: &Rels) -> Option<Fill> {
        let e = if idx > 1000 { self.format("bgFillStyleLst", idx - 1000) } else { self.format("fillStyleLst", idx) };
        match e {
            Some(e) => fill(e, c, rels)?,
            None => c.placeholder.map(|(rgb, a)| Fill::Solid(rgb, a)),
        }
    }

    /// Entry `idx` of one of the format scheme's lists (from 1).
    fn format(&self, list: &str, idx: usize) -> Option<El<'_>> {
        self.elements("fmtScheme")?.child(list)?.elements().nth(idx.checked_sub(1)?)
    }
}

pub fn rgb(v: u32) -> [u8; 3] {
    [(v >> 16) as u8, (v >> 8) as u8, v as u8]
}

pub fn hex(s: &str) -> Option<[u8; 3]> {
    let s = s.trim_start_matches('#');
    let s = if s.len() == 8 { s.get(2..)? } else { s };
    (s.len() == 6).then(|| u32::from_str_radix(s, 16).ok().map(rgb)).flatten()
}

/// What scheme colours mean in some place: the theme, the mapping of its
/// names (`tx1` to `dk1`, …) and the colour a style's placeholder stands for.
#[derive(Clone, Copy)]
pub struct Colors<'a> {
    pub theme: &'a Theme,
    pub map: Option<&'a HashMap<String, String>>,
    pub placeholder: Option<Rgba>,
}

impl<'a> Colors<'a> {
    pub fn plain(theme: &'a Theme) -> Colors<'a> {
        Colors { theme, map: None, placeholder: None }
    }

    pub fn scheme(&self, name: &str) -> Option<[u8; 3]> {
        let mapped = self.map.and_then(|m| m.get(name)).map(|s| s.as_str());
        let name = mapped.unwrap_or(match name {
            "tx1" | "text1" | "dark1" => "dk1",
            "bg1" | "background1" | "light1" => "lt1",
            "tx2" | "text2" | "dark2" => "dk2",
            "bg2" | "background2" | "light2" => "lt2",
            "hyperlink" => "hlink",
            "followedHyperlink" => "folHlink",
            n => n,
        });
        self.theme.color(name)
    }
}

/// The colour given by the first colour element in `e`.
pub fn color_in(e: El, c: &Colors) -> Option<Rgba> {
    e.elements().find_map(|k| color(k, c))
}

/// The colour of a colour element, transformed as its children say.
pub fn color(e: El, c: &Colors) -> Option<Rgba> {
    let pct = |n: &str| e.num::<f32>(n).map(|v| v / 100_000.0).unwrap_or(0.0);
    let (base, mut alpha) = match e.name() {
        "srgbClr" => (hex(e.attr("val")?)?, 1.0),
        "sysClr" => (
            e.attr("lastClr").and_then(hex).unwrap_or(match e.attr("val") {
                Some("window" | "btnHighlight" | "menu") => [255; 3],
                Some("btnFace" | "3dLight") => [240; 3],
                _ => [0; 3],
            }),
            1.0,
        ),
        "schemeClr" => match e.attr("val")? {
            "phClr" => c.placeholder?,
            n => (c.scheme(n)?, 1.0),
        },
        "prstClr" => (named(e.attr("val")?)?, 1.0),
        "scrgbClr" => ([pct("r"), pct("g"), pct("b")].map(|v| (to_gamma(v) * 255.0 + 0.5) as u8), 1.0),
        "hslClr" => (from_hsl([e.num::<f32>("hue").unwrap_or(0.0) / 21_600_000.0, pct("sat"), pct("lum")]), 1.0),
        _ => return None,
    };
    let mut v = base.map(|x| x as f32 / 255.0);
    for t in e.elements() {
        let a = t.num::<f32>("val").unwrap_or(0.0) / 100_000.0;
        let mut hsl = |f: &dyn Fn(&mut [f32; 3])| {
            let mut h = to_hsl(v);
            f(&mut h);
            v = from_hsl_f([h[0].rem_euclid(1.0), h[1].clamp(0.0, 1.0), h[2].clamp(0.0, 1.0)]);
        };
        match t.name() {
            "alpha" => alpha = a,
            "alphaMod" => alpha *= a,
            "alphaOff" => alpha += a,
            "lumMod" => hsl(&|h| h[2] *= a),
            "lumOff" => hsl(&|h| h[2] += a),
            "lum" => hsl(&|h| h[2] = a),
            "satMod" => hsl(&|h| h[1] *= a),
            "satOff" => hsl(&|h| h[1] += a),
            "sat" => hsl(&|h| h[1] = a),
            "hueMod" => hsl(&|h| h[0] *= a),
            "hueOff" => hsl(&|h| h[0] += t.num::<f32>("val").unwrap_or(0.0) / 21_600_000.0),
            "hue" => hsl(&|h| h[0] = t.num::<f32>("val").unwrap_or(0.0) / 21_600_000.0),
            "comp" => hsl(&|h| h[0] += 0.5),
            "inv" => v = v.map(|x| 1.0 - x),
            "gray" => v = [0.299 * v[0] + 0.587 * v[1] + 0.114 * v[2]; 3],
            // These two work on light, not on colour values.
            "shade" => v = v.map(|x| to_gamma(to_linear(x) * a)),
            "tint" => v = v.map(|x| to_gamma(to_linear(x) * a + 1.0 - a)),
            _ => {}
        }
    }
    Some((v.map(|x| (x.clamp(0.0, 1.0) * 255.0 + 0.5) as u8), alpha.clamp(0.0, 1.0)))
}

/// A colour mixed with white, keeping this share of its light.
pub fn tinted(c: [u8; 3], k: f32) -> [u8; 3] {
    c.map(|v| (to_gamma(to_linear(v as f32 / 255.0) * k + 1.0 - k) * 255.0 + 0.5) as u8)
}

/// A colour with its lightness raised (or, below 0, lowered) by a share of
/// what is left, as spreadsheets tint theirs.
pub fn lighter(c: [u8; 3], t: f32) -> [u8; 3] {
    let mut h = to_hsl(c.map(|v| v as f32 / 255.0));
    h[2] = if t < 0.0 { h[2] * (1.0 + t) } else { h[2] * (1.0 - t) + t };
    from_hsl(h)
}

fn to_linear(v: f32) -> f32 {
    if v <= 0.04045 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
}

fn to_gamma(v: f32) -> f32 {
    if v <= 0.003_130_8 { v.max(0.0) * 12.92 } else { 1.055 * v.min(1.0).powf(1.0 / 2.4) - 0.055 }
}

fn to_hsl(c: [f32; 3]) -> [f32; 3] {
    let (max, min) = (c[0].max(c[1]).max(c[2]), c[0].min(c[1]).min(c[2]));
    let (l, d) = ((max + min) / 2.0, max - min);
    if d < 1e-6 {
        return [0.0, 0.0, l];
    }
    let s = d / (1.0 - (2.0 * l - 1.0).abs()).max(1e-6);
    let h = if max == c[0] {
        ((c[1] - c[2]) / d).rem_euclid(6.0)
    } else if max == c[1] {
        (c[2] - c[0]) / d + 2.0
    } else {
        (c[0] - c[1]) / d + 4.0
    };
    [h / 6.0, s, l]
}

fn from_hsl_f([h, s, l]: [f32; 3]) -> [f32; 3] {
    let c = (1.0 - (2.0 * l - 1.0).abs()) * s;
    let x = c * (1.0 - ((h * 6.0).rem_euclid(2.0) - 1.0).abs());
    let m = l - c / 2.0;
    let (r, g, b) = match (h * 6.0) as i32 {
        0 => (c, x, 0.0),
        1 => (x, c, 0.0),
        2 => (0.0, c, x),
        3 => (0.0, x, c),
        4 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };
    [r + m, g + m, b + m]
}

fn from_hsl(h: [f32; 3]) -> [u8; 3] {
    from_hsl_f(h).map(|v| (v.clamp(0.0, 1.0) * 255.0 + 0.5) as u8)
}

/// A named colour: CSS's names, also in DrawingML's short forms.
pub fn named(n: &str) -> Option<[u8; 3]> {
    let l = n.to_ascii_lowercase();
    let long = if let Some(r) = l.strip_prefix("dk") {
        format!("dark{r}")
    } else if let Some(r) = l.strip_prefix("lt") {
        format!("light{r}")
    } else if let Some(r) = l.strip_prefix("med").filter(|r| !r.starts_with("ium")) {
        format!("medium{r}")
    } else {
        l
    };
    crate::formats::svg::named_color(&long)
}

/// The fill given in `e` (shape properties, a style list's entry, …).
/// `None` when it gives none, `Some(None)` for "no fill".
pub fn fill_in(e: El, c: &Colors, rels: &Rels) -> Option<Option<Fill>> {
    e.elements().find_map(|f| fill(f, c, rels))
}

pub fn fill(f: El, c: &Colors, rels: &Rels) -> Option<Option<Fill>> {
    Some(match f.name() {
        "noFill" => None,
        "solidFill" => {
            let (c, a) = color_in(f, c)?;
            Some(Fill::Solid(c, a))
        }
        "gradFill" => {
            let mut stops: Vec<(f32, [u8; 3], f32)> =
                f.child("gsLst")?.elements().filter_map(|g| color_in(g, c).map(|(rgb, a)| (g.num::<f32>("pos").unwrap_or(0.0) / 100_000.0, rgb, a))).collect();
            stops.sort_by(|a, b| a.0.total_cmp(&b.0));
            if stops.len() < 2 {
                return Some(stops.first().map(|s| Fill::Solid(s.1, s.2)));
            }
            let kind = match (f.child("path"), f.child("lin")) {
                (Some(p), _) => {
                    let r = p.child("fillToRect");
                    let side = |n: &str| r.and_then(|r| r.num::<f32>(n)).unwrap_or(0.0) / 100_000.0;
                    GradientKind::Radial((side("l") + 1.0 - side("r")) / 2.0, (side("t") + 1.0 - side("b")) / 2.0)
                }
                (_, l) => GradientKind::Linear(l.and_then(|l| l.num::<f32>("ang")).unwrap_or(0.0) / 60_000.0),
            };
            Some(Fill::Gradient(Arc::new(Gradient { stops, kind })))
        }
        "blipFill" => {
            let (part, crop, alpha) = blip(f, rels)?;
            let tile = f.child("tile").map(|t| {
                let s = |n: &str| t.num::<f32>(n).map_or(1.0, |v| v / 100_000.0);
                (s("sx"), s("sy"))
            });
            Some(Fill::Picture { part, crop, alpha, tile })
        }
        "hatch" => {
            let (color, alpha) = color_in(f, c)?;
            let back = f.child("back").and_then(|b| color_in(b, c));
            let lines = f.elements().filter(|l| l.name() == "line").filter_map(|l| Some((l.num("angle")?, l.num("step")?, l.num("w").unwrap_or(0.25)))).collect();
            Some(Fill::Hatch(Arc::new(Hatch { color, alpha, back, lines })))
        }
        "pattFill" => {
            // Patterns as the mean of their two colours.
            let fg = f.child("fgClr").and_then(|e| color_in(e, c)).unwrap_or(([0; 3], 1.0));
            let bg = f.child("bgClr").and_then(|e| color_in(e, c)).unwrap_or(([255; 3], 1.0));
            let p = f.attr("prst").unwrap_or("");
            let k = p.strip_prefix("pct").and_then(|n| n.parse::<f32>().ok()).map_or(if p.starts_with("dk") { 0.5 } else if p.starts_with("lt") { 0.2 } else { 0.3 }, |v| v / 100.0);
            Some(Fill::Solid(std::array::from_fn(|i| (bg.0[i] as f32 + (fg.0[i] as f32 - bg.0[i] as f32) * k) as u8), fg.1.max(bg.1)))
        }
        _ => return None,
    })
}

/// The picture of a `blipFill`: its part, crop and opacity.
pub fn blip(f: El, rels: &Rels) -> Option<(Arc<str>, [f32; 4], f32)> {
    let b = f.child("blip")?;
    // A vector version is kept beside the bitmap.
    let svg = b.find("svgBlip").and_then(|s| rels.part(s.rel("embed")));
    let part = rels.part(b.rel("embed").or_else(|| b.rel("link"))).or(svg)?.clone();
    let alpha = b.child("alphaModFix").and_then(|a| a.num::<f32>("amt")).map_or(1.0, |v| v / 100_000.0);
    let crop = f.child("srcRect").map_or([0.0; 4], |r| ["l", "t", "r", "b"].map(|n| r.num::<f32>(n).unwrap_or(0.0) / 100_000.0));
    Some((part, crop, alpha))
}

/// A line (`a:ln`), on top of what it inherits. `Some(None)` for none.
pub fn line(ln: El, c: &Colors, base: Option<&Pen>) -> Option<Option<Pen>> {
    let mut p = base.cloned();
    for f in ln.elements() {
        match f.name() {
            "noFill" => return Some(None),
            "solidFill" | "pattFill" | "gradFill" => {
                let found = match f.name() {
                    "gradFill" => f.child("gsLst").and_then(|l| l.elements().find_map(|g| color_in(g, c))),
                    "pattFill" => f.child("fgClr").and_then(|l| color_in(l, c)),
                    _ => color_in(f, c),
                };
                if let Some((rgb, a)) = found {
                    let p = p.get_or_insert_with(|| Pen::new(rgb, 0.75));
                    (p.color, p.alpha) = (rgb, a);
                }
            }
            _ => {}
        }
    }
    let mut p = p?;
    if let Some(w) = ln.num::<f32>("w") {
        p.width = w * EMU;
    }
    match ln.attr("cap") {
        Some("rnd") => p.cap = LineCap::Round,
        Some("sq") => p.cap = LineCap::Square,
        _ => {}
    }
    if let Some(d) = ln.val("prstDash") {
        p.dash = dash(d);
    } else if let Some(d) = ln.child("custDash") {
        p.dash = d.elements().flat_map(|s| ["d", "sp"].map(|n| s.num::<f32>(n).unwrap_or(0.0) / 100_000.0)).collect();
    }
    if ln.child("round").is_some() {
        p.round = true;
    } else if ln.child("miter").is_some() {
        p.round = false;
    }
    for (i, n) in ["headEnd", "tailEnd"].into_iter().enumerate() {
        if let Some(e) = ln.child(n) {
            let size = |n: &str| match e.attr(n) {
                Some("sm") => 2.0,
                Some("lg") => 5.0,
                _ => 3.0,
            };
            p.arrows[i] = match e.attr("type") {
                Some("triangle") => Some(Arrow::Triangle),
                Some("stealth") => Some(Arrow::Stealth),
                Some("diamond") => Some(Arrow::Diamond),
                Some("oval") => Some(Arrow::Oval),
                Some("arrow") => Some(Arrow::Open),
                Some("lines") => e.attr("d").map(crate::formats::svg::parse_path).filter(|d| !d.is_empty()).map(|d| Arrow::Lines(Arc::new(d), e.attr("fill").and_then(hex))),
                Some("path") => e.attr("d").map(crate::formats::svg::parse_path).filter(|d| !d.is_empty()).map(|d| {
                    // Drawn with its tip up; the tip leads to the right here.
                    let b = d.bounds();
                    let (k, cx) = (1.0 / b.width().max(1e-3), (b.x0 + b.x1) / 2.0);
                    let tip = if e.flag("centered") == Some(true) { (b.y0 + b.y1) / 2.0 } else { b.y0 };
                    Arrow::Shape(Arc::new(d.transformed(&Matrix::translate(-cx, -tip).concat(&Matrix::new(0.0, k, -k, 0.0, 0.0, 0.0)))))
                }),
                _ => None,
            }
            .map(|k| match e.num::<f32>("points") {
                Some(p) => (k, -p.max(0.01), -p.max(0.01)),
                None => (k, size("w"), size("len")),
            });
        }
    }
    Some(Some(p))
}

fn dash(name: &str) -> Vec<f32> {
    match name {
        "dot" => vec![1.0, 3.0],
        "sysDot" => vec![1.0, 1.0],
        "dash" => vec![4.0, 3.0],
        "sysDash" => vec![3.0, 1.0],
        "lgDash" => vec![8.0, 3.0],
        "dashDot" => vec![4.0, 3.0, 1.0, 3.0],
        "lgDashDot" => vec![8.0, 3.0, 1.0, 3.0],
        "lgDashDotDot" => vec![8.0, 3.0, 1.0, 3.0, 1.0, 3.0],
        "sysDashDot" => vec![3.0, 1.0, 1.0, 1.0],
        "sysDashDotDot" => vec![3.0, 1.0, 1.0, 1.0, 1.0, 1.0],
        _ => Vec::new(),
    }
}

/// Place, size and orientation (`a:xfrm`), in points.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Xfrm {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    /// Degrees clockwise.
    pub rot: f32,
    pub flip: (bool, bool),
    /// How far points move to the right for each unit down, before turning.
    pub skew: f32,
    /// For groups: the rectangle its children are placed in.
    pub inner: Option<(f32, f32, f32, f32)>,
}

impl Xfrm {
    pub fn parse(e: El) -> Xfrm {
        let pair = |n: &str, a: &str, b: &str| e.child(n).map(|c| (emu(c, a), emu(c, b)));
        let (x, y) = pair("off", "x", "y").unwrap_or_default();
        let (w, h) = pair("ext", "cx", "cy").unwrap_or_default();
        let inner = pair("chOff", "x", "y").zip(pair("chExt", "cx", "cy")).map(|((x, y), (w, h))| (x, y, w, h));
        let flag = |n: &str| e.flag(n).unwrap_or(false);
        Xfrm { x, y, w, h, rot: e.num::<f32>("rot").unwrap_or(0.0) / 60_000.0, flip: (flag("flipH"), flag("flipV")), skew: e.num("skew").unwrap_or(0.0), inner }
    }

    /// Maps the shape's own box (`0..w`, `0..h`) to where it is.
    pub fn matrix(&self) -> Matrix {
        let (cx, cy) = (self.w / 2.0, self.h / 2.0);
        let m = Matrix::translate(-cx, -cy).concat(&Matrix::scale(if self.flip.0 { -1.0 } else { 1.0 }, if self.flip.1 { -1.0 } else { 1.0 }));
        let m = if self.skew != 0.0 { m.concat(&Matrix::new(1.0, 0.0, self.skew, 1.0, 0.0, 0.0)) } else { m };
        m.concat(&Matrix::rotate(self.rot)).concat(&Matrix::translate(self.x + cx, self.y + cy))
    }

    /// The same for text in the shape, which is turned but not mirrored.
    pub fn text_matrix(&self) -> Matrix {
        let (cx, cy) = (self.w / 2.0, self.h / 2.0);
        let rot = self.rot + if self.flip.1 { 180.0 } else { 0.0 };
        Matrix::translate(-cx, -cy).concat(&Matrix::rotate(rot)).concat(&Matrix::translate(self.x + cx, self.y + cy))
    }

    /// The part of the box for text, for use with [`text_matrix`](Self::text_matrix):
    /// on the other side in a mirrored shape.
    pub fn text_area(&self, a: [f32; 4]) -> [f32; 4] {
        if self.flip.0 != self.flip.1 { [self.w - a[2], a[1], self.w - a[0], a[3]] } else { a }
    }

    /// For a group: maps its children's space to where it is.
    pub fn group_matrix(&self) -> Matrix {
        let (x, y, w, h) = self.inner.unwrap_or((self.x, self.y, self.w, self.h));
        let k = |a: f32, b: f32| if b.abs() > 1e-6 { a / b } else { 1.0 };
        Matrix::translate(-x, -y).concat(&Matrix::scale(k(self.w, w), k(self.h, h))).concat(&self.matrix())
    }
}

/// The outline of a shape.
#[derive(Clone)]
pub enum Geometry {
    Preset(String, Vec<f64>),
    /// Outlines, how each is filled (and whether what is inside twice is
    /// left out) and whether it is stroked; and the box for text.
    Custom(Vec<(Path, (FillMode, bool), bool)>, [f32; 4]),
}

impl Geometry {
    /// The geometry in shape properties, for a box of this size.
    pub fn parse(sp: El, w: f32, h: f32) -> Option<Geometry> {
        if let Some(p) = sp.child("prstGeom") {
            let adj = p.child("avLst").into_iter().flat_map(|l| l.elements()).filter_map(|g| g.attr("fmla")?.trim().strip_prefix("val")?.trim().parse().ok()).collect();
            return Some(Geometry::Preset(p.attr("prst").unwrap_or("rect").to_string(), adj));
        }
        sp.child("custGeom").map(|c| custom(c, w, h))
    }

    /// Drawings of the outline filled and stroked, in the shape's box; and
    /// the part of the box that text goes in (left, top, right, bottom).
    pub fn draws(&self, w: f32, h: f32, fill: Option<&Fill>, pen: Option<&Pen>) -> (Vec<Draw>, [f32; 4]) {
        let mut out = Vec::new();
        let mut add = |path: Path, even_odd: bool, fill: Option<Fill>, pen: Option<Pen>| {
            if fill.is_some() || pen.is_some() {
                out.push(Draw::Path { path: Arc::new(path), even_odd, fill, pen, m: Matrix::default() });
            }
        };
        match self {
            Geometry::Preset(name, adj) => {
                let g = preset::build(name, w as f64, h as f64, adj).or_else(|| preset::build("rect", w as f64, h as f64, &[]));
                let Some(g) = g else { return (out, [0.0, 0.0, w, h]) };
                for s in &g.paths {
                    let f = if s.fill == FillMode::None || preset::is_line_like(name) && name != "arc" { None } else { fill.map(|f| shaded(f, s.fill)) };
                    add(s.path.to_path(), s.even_odd, f, pen.filter(|_| s.stroke).cloned());
                }
                let geo::Rect { x0, y0, x1, y1 } = g.text_rect;
                (out, [x0 as f32, y0 as f32, x1 as f32, y1 as f32])
            }
            Geometry::Custom(paths, text) => {
                for (p, filled, stroked) in paths {
                    add(p.clone(), filled.1, fill.filter(|_| filled.0 != FillMode::None).map(|f| shaded(f, filled.0)), pen.filter(|_| *stroked).cloned());
                }
                (out, *text)
            }
        }
    }
}

/// The shadow that a shape throws, to be drawn before it.
pub fn shadow(sp: El, c: &Colors, geo: &Geometry, x: &Xfrm, fill: Option<&Fill>, pen: Option<&Pen>) -> Option<Draw> {
    let e = sp.at(&["effectLst", "outerShdw"])?;
    let (color, alpha) = color_in(e, c)?;
    if fill.is_none() && pen.is_none() || alpha <= 0.0 {
        return None;
    }
    let (dist, blur) = (emu(e, "dist"), emu(e, "blurRad").clamp(0.0, 200.0));
    let dir = (e.num::<f32>("dir").unwrap_or(0.0) / 60_000.0).to_radians();
    let dir = if e.flag("rotWithShape") == Some(false) { dir } else { dir + x.rot.to_radians() };
    let (dx, dy) = (dist * dir.cos(), dist * dir.sin());
    // A soft edge is made of outlines that get wider and add up.
    let steps = if blur > 0.5 { 8 } else { 1 };
    let mut items = Vec::new();
    for k in (0..steps).rev() {
        // What is missing to the opacity that there is to be here.
        let to = |k: i32| alpha.min(if steps > 1 { 0.995 } else { 1.0 }) * (steps - k) as f32 / steps as f32;
        let a = 1.0 - (1.0 - to(k)) / (1.0 - to(k + 1)).max(0.004);
        let more = blur * (2.0 * k as f32 / steps as f32 - 0.5);
        let own = pen.map_or(0.0, |p| p.width);
        let wide = (own + more.max(0.0)).max(0.0);
        let line = (wide > 0.0).then(|| Pen { alpha: a, round: true, arrows: [None, None], ..Pen { color, width: wide, ..pen.cloned().unwrap_or(Pen::new(color, wide)) } });
        // Where a line and a fill lie over each other they count once.
        let filled = fill.map(|_| Fill::Solid(color, a));
        let draws = geo.draws(x.w, x.h, filled.as_ref(), if fill.is_some() && a < 0.99 && more <= 0.0 { None } else { line.as_ref() }).0;
        items.extend(draws);
    }
    Some(Draw::group(x.matrix().concat(&Matrix::translate(dx, dy)), items))
}

/// The fill of a face that is lighter or darker than the shape.
fn shaded(f: &Fill, m: FillMode) -> Fill {
    let (k, to) = match m {
        FillMode::Lighten => (0.4, 255.0),
        FillMode::LightenLess => (0.2, 255.0),
        FillMode::Darken => (0.4, 0.0),
        FillMode::DarkenLess => (0.2, 0.0),
        _ => return f.clone(),
    };
    match f {
        Fill::Solid(c, a) => Fill::Solid(c.map(|v| (v as f32 + (to - v as f32) * k) as u8), *a),
        Fill::Gradient(g) => {
            let stops = g.stops.iter().map(|s| (s.0, s.1.map(|v| (v as f32 + (to - v as f32) * k) as u8), s.2)).collect();
            Fill::Gradient(Arc::new(Gradient { stops, kind: g.kind }))
        }
        f => f.clone(),
    }
}

/// Values of the guides of a custom geometry.
struct Guides<'a>(HashMap<&'a str, f64>);

impl<'a> Guides<'a> {
    fn new(w: f64, h: f64) -> Guides<'a> {
        let ss = w.min(h);
        let mut m: HashMap<&str, f64> = HashMap::new();
        for (k, v) in [("w", w), ("h", h), ("l", 0.0), ("t", 0.0), ("r", w), ("b", h), ("ss", ss), ("ls", w.max(h)), ("hc", w / 2.0), ("vc", h / 2.0)] {
            m.insert(k, v);
        }
        for (k, v) in [("cd2", 180.0), ("cd4", 90.0), ("cd8", 45.0), ("3cd4", 270.0), ("3cd8", 135.0), ("5cd8", 225.0), ("7cd8", 315.0)] {
            m.insert(k, v * 60_000.0);
        }
        for (a, b, c, n) in [
            ("wd2", "hd2", "ssd2", 2.0),
            ("wd3", "hd3", "ssd3", 3.0),
            ("wd4", "hd4", "ssd4", 4.0),
            ("wd5", "hd5", "ssd5", 5.0),
            ("wd6", "hd6", "ssd6", 6.0),
            ("wd8", "hd8", "ssd8", 8.0),
            ("wd10", "hd10", "ssd10", 10.0),
            ("wd16", "hd16", "ssd16", 16.0),
            ("wd32", "hd32", "ssd32", 32.0),
        ] {
            m.insert(a, w / n);
            m.insert(b, h / n);
            m.insert(c, ss / n);
        }
        Guides(m)
    }

    fn get(&self, n: &str) -> f64 {
        n.parse().ok().or_else(|| self.0.get(n).copied()).unwrap_or(0.0)
    }

    fn eval(&self, f: &str) -> f64 {
        let mut p = f.split_whitespace();
        let op = p.next().unwrap_or("val");
        let v: Vec<f64> = p.map(|x| self.get(x)).collect();
        let (x, y, z) = (v.first().copied().unwrap_or(0.0), v.get(1).copied().unwrap_or(0.0), v.get(2).copied().unwrap_or(0.0));
        let angle = |a: f64| (a / 60_000.0).to_radians();
        let r = match op {
            "val" => x,
            "*/" => x * y / z,
            "+-" => x + y - z,
            "+/" => (x + y) / z,
            "?:" => if x > 0.0 { y } else { z },
            "abs" => x.abs(),
            "sqrt" => x.max(0.0).sqrt(),
            "max" => x.max(y),
            "min" => x.min(y),
            "mod" => (x * x + y * y + z * z).sqrt(),
            "pin" => if y < x { x } else if y > z { z } else { y },
            "sin" => x * angle(y).sin(),
            "cos" => x * angle(y).cos(),
            "tan" => x * angle(y).tan(),
            "at2" => y.atan2(x).to_degrees() * 60_000.0,
            "sat2" => x * z.atan2(y).sin(),
            "cat2" => x * z.atan2(y).cos(),
            _ => 0.0,
        };
        if r.is_finite() { r } else { 0.0 }
    }
}

fn custom(c: El, w: f32, h: f32) -> Geometry {
    // Guides count in EMU.
    let (fw, fh) = (w as f64 / EMU as f64, h as f64 / EMU as f64);
    let mut g = Guides::new(fw, fh);
    for l in ["avLst", "gdLst"] {
        for d in c.child(l).into_iter().flat_map(|l| l.elements()) {
            if let (Some(n), Some(f)) = (d.attr("name"), d.attr("fmla")) {
                let v = g.eval(f);
                g.0.insert(n, v);
            }
        }
    }
    let mut paths = Vec::new();
    for p in c.child("pathLst").into_iter().flat_map(|l| l.elements()) {
        let size = |n: &str, full: f64| p.num::<f64>(n).filter(|v| *v > 0.0).map_or(EMU as f64, |v| full * EMU as f64 / v);
        let (kx, ky) = (size("w", fw), size("h", fh));
        let mut b = geo::BezPath::new();
        let mut cur = geo::Point::ZERO;
        let pts = |e: El| -> Vec<geo::Point> { e.elements().filter(|e| e.name() == "pt").map(|e| geo::Point::new(g.get(e.attr("x").unwrap_or("0")) * kx, g.get(e.attr("y").unwrap_or("0")) * ky)).collect() };
        for s in p.elements() {
            let v = pts(s);
            match (s.name(), v.as_slice()) {
                ("moveTo", [a]) => b.move_to(*a),
                ("lnTo", [a]) => b.line_to(*a),
                ("quadBezTo", [a, b1]) => b.quad_to(*a, *b1),
                ("cubicBezTo", [a, b1, c]) => b.curve_to(*a, *b1, *c),
                ("close", _) => b.close_path(),
                ("arcTo", _) => {
                    let n = |k: &str| g.get(s.attr(k).unwrap_or("0"));
                    let (rx, ry) = (n("wR") * kx, n("hR") * ky);
                    let (st, sw) = (n("stAng") / 60_000.0, n("swAng") / 60_000.0);
                    // Angles are those of the rays, not the ellipse's parameter.
                    let par = |a: f64| {
                        let t = a.to_radians();
                        (rx * t.sin()).atan2(ry * t.cos()) + (a / 360.0 + 0.5).floor() * std::f64::consts::TAU
                    };
                    let (a0, a1) = (par(st), par(st + sw));
                    let centre = geo::Point::new(cur.x - rx * a0.cos(), cur.y - ry * a0.sin());
                    geo::Arc::new(centre, geo::Vec2::new(rx, ry), a0, a1 - a0, 0.0).to_cubic_beziers(0.1, |p1, p2, p| b.curve_to(p1, p2, p));
                    cur = geo::Point::new(centre.x + rx * a1.cos(), centre.y + ry * a1.sin());
                    continue;
                }
                _ => continue,
            }
            if let Some(p) = v.last() {
                cur = *p;
            }
        }
        let mode = match p.attr("fill") {
            Some("none") => FillMode::None,
            Some("lighten") => FillMode::Lighten,
            Some("lightenLess") => FillMode::LightenLess,
            Some("darken") => FillMode::Darken,
            Some("darkenLess") => FillMode::DarkenLess,
            _ => FillMode::Norm,
        };
        paths.push((b.to_path(), (mode, p.flag("evenodd") == Some(true)), p.flag("stroke").unwrap_or(true)));
    }
    let text = match c.child("rect") {
        Some(r) => ["l", "t", "r", "b"].map(|n| (g.get(r.attr(n).unwrap_or(n)) * EMU as f64) as f32),
        None => [0.0, 0.0, w, h],
    };
    Geometry::Custom(paths, text)
}

/// Fill, line and font colour that a shape's style refers to in the theme.
#[derive(Default)]
pub struct ShapeStyle {
    pub fill: Option<Fill>,
    pub pen: Option<Pen>,
    pub text: Option<Rgba>,
    pub major_font: Option<bool>,
}

impl ShapeStyle {
    pub fn parse(st: Option<El>, c: &Colors, rels: &Rels) -> ShapeStyle {
        let Some(st) = st else { return ShapeStyle::default() };
        let reference = |n: &str| {
            let r = st.child(n)?;
            Some((r.num::<usize>("idx").unwrap_or(0), Colors { placeholder: color_in(r, c), ..*c }))
        };
        let fill = reference("fillRef").and_then(|(i, c)| {
            let e = if i > 1000 { c.theme.format("bgFillStyleLst", i - 1000) } else { c.theme.format("fillStyleLst", i) };
            match e {
                Some(e) => fill(e, &c, rels)?,
                None if i > 0 => c.placeholder.map(|(rgb, a)| Fill::Solid(rgb, a)),
                None => None,
            }
        });
        let pen = reference("lnRef").and_then(|(i, c)| match c.theme.format("lnStyleLst", i) {
            Some(l) => line(l, &c, None)?,
            None if i > 0 => c.placeholder.map(|(rgb, _)| Pen::new(rgb, 0.5 * i as f32)),
            None => None,
        });
        let font = st.child("fontRef");
        ShapeStyle {
            fill,
            pen,
            text: font.and_then(|f| color_in(f, c)),
            major_font: font.and_then(|f| match f.attr("idx") {
                Some("major") => Some(true),
                Some("minor") => Some(false),
                _ => None,
            }),
        }
    }
}

/// Fill and line of a shape: its own over its style's.
pub fn paint(sp: El, style: &ShapeStyle, c: &Colors, rels: &Rels) -> (Option<Fill>, Option<Pen>) {
    let f = fill_in(sp, c, rels).unwrap_or_else(|| style.fill.clone());
    let p = match sp.child("ln") {
        Some(l) => line(l, c, style.pen.as_ref()).unwrap_or(None),
        None => style.pen.clone(),
    };
    (f, p)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn c(x: &str) -> Rgba {
        let d = Dom::parse(x.as_bytes().to_vec());
        color(d.root(), &Colors::plain(&Theme::parse(None))).unwrap()
    }

    #[test]
    fn colours() {
        assert_eq!(c("<a:srgbClr val='1F497D'/>"), ([0x1F, 0x49, 0x7D], 1.0));
        assert_eq!(c("<a:schemeClr val='accent1'><a:alpha val='50000'/></a:schemeClr>"), ([0x44, 0x72, 0xC4], 0.5));
        // As Office shows "Blue, Accent 1, Lighter 60%" and "Darker 25%".
        let near = |a: [u8; 3], b: [u8; 3]| a.iter().zip(b).all(|(x, y)| x.abs_diff(y) <= 2);
        assert!(near(c("<a:schemeClr val='accent1'><a:lumMod val='40000'/><a:lumOff val='60000'/></a:schemeClr>").0, [0xB4, 0xC6, 0xE7]));
        assert!(near(c("<a:schemeClr val='accent1'><a:lumMod val='75000'/></a:schemeClr>").0, [0x2F, 0x54, 0x96]));
        assert_eq!(c("<a:prstClr val='ltGray'/>").0, [0xD3; 3]);
        assert_eq!(c("<a:srgbClr val='000000'><a:tint val='0'/></a:srgbClr>").0, [255; 3]);
    }

    #[test]
    fn custom_geometry_with_guides() {
        let d = Dom::parse(
            b"<a:spPr><a:custGeom><a:gdLst><a:gd name='x' fmla='*/ w 1 2'/></a:gdLst><a:pathLst><a:path><a:moveTo><a:pt x='0' y='0'/></a:moveTo><a:lnTo><a:pt x='x' y='b'/></a:lnTo><a:arcTo wR='wd4' hR='hd4' stAng='0' swAng='cd4'/><a:close/></a:path></a:pathLst></a:custGeom></a:spPr>".to_vec(),
        );
        let Some(Geometry::Custom(p, _)) = Geometry::parse(d.root(), 100.0, 40.0) else { panic!() };
        let pts = &p[0].0.pts;
        assert!((pts[1].x - 50.0).abs() < 0.01 && (pts[1].y - 40.0).abs() < 0.01);
        let end = pts.last().unwrap();
        // A quarter of an ellipse: from its right end to its bottom.
        assert!((end.x - 25.0).abs() < 0.01 && (end.y - 50.0).abs() < 0.01, "{end:?}");
    }

    #[test]
    fn turned_and_grouped() {
        let x = Xfrm { x: 10.0, y: 20.0, w: 40.0, h: 20.0, rot: 90.0, ..Default::default() };
        let (a, b) = x.matrix().transform_xy(0.0, 0.0);
        assert!((a - 40.0).abs() < 0.01 && (b - 10.0).abs() < 0.01, "{a} {b}");
        let g = Xfrm { x: 100.0, y: 0.0, w: 50.0, h: 50.0, inner: Some((10.0, 10.0, 100.0, 100.0)), ..Default::default() };
        assert_eq!(g.group_matrix().transform_xy(110.0, 60.0), (150.0, 25.0));
    }
}
