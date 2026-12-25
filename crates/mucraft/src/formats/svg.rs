//! SVG 1.1 static rendering: shapes, paths (with arcs), transforms,
//! presentation attributes and simple CSS, linear/radial gradients,
//! patterns, markers, `use`/`defs`/`symbol`, clip paths, masks, filter
//! effects (see `svg_filter`), group opacity, text and embedded (data URI)
//! images.

use super::xml::{self, Element, Node};
use super::{system_font, PagedDocument, TextFont};
use crate::error::{Error, Result};
use crate::geom::{Matrix, Point, Rect};
use crate::raster::path::{Path, Verb};
use crate::raster::pixmap::BlendMode;
use crate::raster::stroke::{LineCap, LineJoin, StrokeState};
use crate::geom::IRect;
use crate::raster::pixmap::Pixmap;
use crate::render::device::{Device, Paint as DPaint, PaintState};
use crate::render::draw::DrawDevice;
use crate::render::image::Image;
use crate::render::shading::{ShadeKind, Shading};
use std::collections::HashMap;
use std::sync::{Arc, LazyLock};

pub struct SvgDocument {
    root: Element,
    ids: HashMap<String, Element>,
    /// The style sheets around the drawing, and its own.
    css: [Arc<Css>; 2],
    width: f32,
    height: f32,
    view: Matrix,
    /// What `currentColor` is at first, and the files that images name.
    color: [u8; 3],
    files: HashMap<String, Vec<u8>>,
}

#[derive(Debug, Clone)]
pub(crate) struct Selector {
    parts: Vec<(Option<String>, Option<String>, Option<String>)>, // (tag, class, id) alternatives
}

/// Style sheets for any number of drawings, read when the first of them asks.
pub struct Css(LazyLock<Rules, Box<dyn FnOnce() -> Rules + Send>>);

impl Css {
    pub fn new(text: String) -> Arc<Css> {
        Arc::new(Css(LazyLock::new(Box::new(move || Rules::new(&text)))))
    }

    /// The declarations of each rule for an element, in their order.
    fn of(&self, e: &Element) -> impl DoubleEndedIterator<Item = &[(String, String)]> {
        let r = &*self.0;
        let mut found: Vec<u32> = Vec::new();
        if !r.list.is_empty() {
            let mut add = |kind: usize, name: &str| found.extend(r.by[kind].get(name).into_iter().flatten());
            add(0, e.tag());
            e.attr("class").into_iter().flat_map(|c| c.split_whitespace()).for_each(|c| add(1, c));
            e.attr("id").into_iter().for_each(|i| add(2, i));
            found.retain(|&n| css_matches(&r.list[n as usize].0, e));
            found.sort_unstable();
            found.dedup();
        }
        found.into_iter().map(|n| &r.list[n as usize].1[..])
    }
}

struct Rules {
    list: Vec<(Selector, Vec<(String, String)>)>,
    /// The rules that name a tag, a class or an id: each selector is under
    /// the rarest of what it has.
    by: [HashMap<String, Vec<u32>>; 3],
}

impl Rules {
    fn new(text: &str) -> Rules {
        let list = parse_css(text);
        let mut by: [HashMap<String, Vec<u32>>; 3] = Default::default();
        for (n, (sel, _)) in list.iter().enumerate() {
            for (tag, class, id) in &sel.parts {
                if let Some((kind, name)) = [(2, id), (1, class), (0, tag)].into_iter().find_map(|(k, v)| Some((k, v.as_ref()?))) {
                    by[kind].entry(name.clone()).or_default().push(n as u32);
                }
            }
        }
        Rules { list, by }
    }
}

// ---------------------------------------------------------------------------
// Parsing helpers

pub(crate) fn parse_len(s: &str, font_size: f32, percent_of: f32) -> Option<f32> {
    let s = s.trim();
    let (num, unit) = s.find(|c: char| c.is_ascii_alphabetic() || c == '%').map(|i| (&s[..i], &s[i..])).unwrap_or((s, ""));
    let v: f32 = num.trim().parse().ok()?;
    Some(match unit {
        "" | "px" => v,
        "pt" => v * 96.0 / 72.0,
        "pc" => v * 16.0,
        "mm" => v * 96.0 / 25.4,
        "cm" => v * 96.0 / 2.54,
        "in" => v * 96.0,
        "em" => v * font_size,
        "ex" => v * font_size * 0.5,
        "%" => v * percent_of / 100.0,
        _ => v,
    })
}

fn numbers(s: &str) -> Vec<f32> {
    let mut out = Vec::new();
    let b = s.as_bytes();
    let mut i = 0;
    while i < b.len() {
        let c = b[i];
        if c.is_ascii_digit() || c == b'-' || c == b'+' || c == b'.' {
            let st = i;
            i += 1;
            let mut seen_dot = c == b'.';
            let mut seen_e = false;
            while i < b.len() {
                let d = b[i];
                if d.is_ascii_digit() {
                    i += 1;
                } else if d == b'.' && !seen_dot && !seen_e {
                    seen_dot = true;
                    i += 1;
                } else if (d == b'e' || d == b'E') && !seen_e {
                    seen_e = true;
                    i += 1;
                    if i < b.len() && (b[i] == b'-' || b[i] == b'+') {
                        i += 1;
                    }
                } else {
                    break;
                }
            }
            if let Ok(v) = s[st..i].parse() {
                out.push(v);
            }
        } else {
            i += 1;
        }
    }
    out
}

fn parse_transform(s: &str) -> Matrix {
    let mut m = Matrix::IDENTITY;
    let mut rest = s;
    while let Some(open) = rest.find('(') {
        let name = rest[..open].trim().trim_start_matches(',').trim();
        let Some(close) = rest[open..].find(')') else { break };
        let args = numbers(&rest[open + 1..open + close]);
        let g = |i: usize, d: f32| args.get(i).copied().unwrap_or(d);
        let t = match name {
            "matrix" if args.len() >= 6 => Matrix::new(args[0], args[1], args[2], args[3], args[4], args[5]),
            "translate" => Matrix::translate(g(0, 0.0), g(1, 0.0)),
            "scale" => Matrix::scale(g(0, 1.0), g(1, g(0, 1.0))),
            "rotate" => {
                let r = Matrix::rotate(g(0, 0.0));
                if args.len() >= 3 {
                    Matrix::translate(-args[1], -args[2]).concat(&r).concat(&Matrix::translate(args[1], args[2]))
                } else {
                    r
                }
            }
            "skewX" => Matrix::new(1.0, 0.0, g(0, 0.0).to_radians().tan(), 1.0, 0.0, 0.0),
            "skewY" => Matrix::new(1.0, g(0, 0.0).to_radians().tan(), 0.0, 1.0, 0.0, 0.0),
            _ => Matrix::IDENTITY,
        };
        m = t.concat(&m);
        rest = &rest[open + close + 1..];
    }
    m
}

pub(crate) fn named_color(n: &str) -> Option<[u8; 3]> {
    Some(match n {
        "black" => [0, 0, 0],
        "white" => [255, 255, 255],
        "red" => [255, 0, 0],
        "green" => [0, 128, 0],
        "lime" => [0, 255, 0],
        "blue" => [0, 0, 255],
        "yellow" => [255, 255, 0],
        "cyan" | "aqua" => [0, 255, 255],
        "magenta" | "fuchsia" => [255, 0, 255],
        "gray" | "grey" => [128, 128, 128],
        "silver" => [192, 192, 192],
        "maroon" => [128, 0, 0],
        "olive" => [128, 128, 0],
        "navy" => [0, 0, 128],
        "purple" => [128, 0, 128],
        "teal" => [0, 128, 128],
        "orange" => [255, 165, 0],
        "pink" => [255, 192, 203],
        "brown" => [165, 42, 42],
        "gold" => [255, 215, 0],
        "darkgray" | "darkgrey" => [169, 169, 169],
        "lightgray" | "lightgrey" => [211, 211, 211],
        "darkblue" => [0, 0, 139],
        "darkgreen" => [0, 100, 0],
        "darkred" => [139, 0, 0],
        "lightblue" => [173, 216, 230],
        "lightgreen" => [144, 238, 144],
        "skyblue" => [135, 206, 235],
        "steelblue" => [70, 130, 180],
        "orangered" => [255, 69, 0],
        "violet" => [238, 130, 238],
        "indigo" => [75, 0, 130],
        "crimson" => [220, 20, 60],
        "coral" => [255, 127, 80],
        "salmon" => [250, 128, 114],
        "tomato" => [255, 99, 71],
        "khaki" => [240, 230, 140],
        "beige" => [245, 245, 220],
        "ivory" => [255, 255, 240],
        "tan" => [210, 180, 140],
        "chocolate" => [210, 105, 30],
        "forestgreen" => [34, 139, 34],
        "seagreen" => [46, 139, 87],
        "royalblue" => [65, 105, 225],
        "dodgerblue" => [30, 144, 255],
        "slategray" | "slategrey" => [112, 128, 144],
        "whitesmoke" => [245, 245, 245],
        "gainsboro" => [220, 220, 220],
        _ => return None,
    })
}

pub(crate) fn parse_color(s: &str, current: [u8; 3]) -> Option<[u8; 3]> {
    let s = s.trim();
    if let Some(h) = s.strip_prefix('#') {
        let h: Vec<u8> = h.bytes().filter_map(|c| (c as char).to_digit(16).map(|v| v as u8)).collect();
        return match h.len() {
            3 | 4 => Some([h[0] * 17, h[1] * 17, h[2] * 17]),
            6 | 8 => Some([h[0] * 16 + h[1], h[2] * 16 + h[3], h[4] * 16 + h[5]]),
            _ => None,
        };
    }
    if s.starts_with("rgb") {
        let inner = s.split('(').nth(1)?.trim_end_matches(')');
        let parts: Vec<&str> = inner.split(',').collect();
        let comp = |p: &str| -> u8 {
            let p = p.trim();
            match p.strip_suffix('%') {
                Some(v) => (v.trim().parse::<f32>().unwrap_or(0.0) * 2.55).clamp(0.0, 255.0) as u8,
                None => p.parse::<f32>().unwrap_or(0.0).clamp(0.0, 255.0) as u8,
            }
        };
        if parts.len() >= 3 {
            return Some([comp(parts[0]), comp(parts[1]), comp(parts[2])]);
        }
        return None;
    }
    if s == "currentColor" {
        return Some(current);
    }
    named_color(&s.to_ascii_lowercase())
}

fn parse_selector(s: &str) -> Selector {
    let parts = s
        .split(',')
        .map(|p| {
            let p = p.trim();
            let last = p.split_whitespace().last().unwrap_or("");
            let (rest, id) = match last.split_once('#') {
                Some((a, b)) => (a, Some(b.split('.').next().unwrap_or("").to_string())),
                None => (last, None),
            };
            let (tag, class) = match rest.split_once('.') {
                Some((t, c)) => (t, Some(c.to_string())),
                None => (rest, None),
            };
            (if tag.is_empty() || tag == "*" { None } else { Some(tag.to_string()) }, class, id)
        })
        .collect();
    Selector { parts }
}

pub(crate) fn parse_css(text: &str) -> Vec<(Selector, Vec<(String, String)>)> {
    let mut out = Vec::new();
    // Strip comments.
    let mut t = String::new();
    let mut rest = text;
    while let Some(i) = rest.find("/*") {
        t.push_str(&rest[..i]);
        rest = rest[i..].find("*/").map(|j| &rest[i + j + 2..]).unwrap_or("");
    }
    t.push_str(rest);
    for block in t.split('}') {
        let Some((sel, decls)) = block.split_once('{') else { continue };
        if sel.trim().starts_with('@') {
            continue;
        }
        out.push((parse_selector(sel), parse_decls(decls)));
    }
    out
}

pub(crate) fn parse_decls(s: &str) -> Vec<(String, String)> {
    s.split(';')
        .filter_map(|d| d.split_once(':').map(|(k, v)| (k.trim().to_ascii_lowercase(), v.trim().trim_end_matches("!important").trim().to_string())))
        .collect()
}


// ---------------------------------------------------------------------------
// Paths

fn arc_to(path: &mut Path, p0: Point, rx: f32, ry: f32, rot: f32, large: bool, sweep: bool, p: Point) {
    let (mut rx, mut ry) = (rx.abs(), ry.abs());
    if rx == 0.0 || ry == 0.0 || (p0.x == p.x && p0.y == p.y) {
        path.line_to(p.x, p.y);
        return;
    }
    let phi = rot.to_radians();
    let (sp, cp) = phi.sin_cos();
    let dx = (p0.x - p.x) / 2.0;
    let dy = (p0.y - p.y) / 2.0;
    let x1 = cp * dx + sp * dy;
    let y1 = -sp * dx + cp * dy;
    let lam = (x1 * x1) / (rx * rx) + (y1 * y1) / (ry * ry);
    if lam > 1.0 {
        rx *= lam.sqrt();
        ry *= lam.sqrt();
    }
    let num = (rx * rx * ry * ry - rx * rx * y1 * y1 - ry * ry * x1 * x1).max(0.0);
    let den = rx * rx * y1 * y1 + ry * ry * x1 * x1;
    let mut co = if den > 0.0 { (num / den).sqrt() } else { 0.0 };
    if large == sweep {
        co = -co;
    }
    let cx1 = co * rx * y1 / ry;
    let cy1 = -co * ry * x1 / rx;
    let cx = cp * cx1 - sp * cy1 + (p0.x + p.x) / 2.0;
    let cy = sp * cx1 + cp * cy1 + (p0.y + p.y) / 2.0;
    let ang = |ux: f32, uy: f32, vx: f32, vy: f32| -> f32 {
        let a = (ux * vy - uy * vx).atan2(ux * vx + uy * vy);
        a
    };
    let th1 = ang(1.0, 0.0, (x1 - cx1) / rx, (y1 - cy1) / ry);
    let mut dth = ang((x1 - cx1) / rx, (y1 - cy1) / ry, (-x1 - cx1) / rx, (-y1 - cy1) / ry);
    if !sweep && dth > 0.0 {
        dth -= std::f32::consts::TAU;
    } else if sweep && dth < 0.0 {
        dth += std::f32::consts::TAU;
    }
    let segs = (dth.abs() / std::f32::consts::FRAC_PI_2).ceil().max(1.0) as usize;
    let d = dth / segs as f32;
    let t = 4.0 / 3.0 * (d / 4.0).tan();
    let pt = |a: f32| -> (f32, f32) {
        let (s, c) = a.sin_cos();
        (cx + cp * rx * c - sp * ry * s, cy + sp * rx * c + cp * ry * s)
    };
    let dpt = |a: f32| -> (f32, f32) {
        let (s, c) = a.sin_cos();
        (-cp * rx * s - sp * ry * c, -sp * rx * s + cp * ry * c)
    };
    let mut a = th1;
    for i in 0..segs {
        let b = a + d;
        let (x0, y0) = pt(a);
        let (x3, y3) = if i + 1 == segs { (p.x, p.y) } else { pt(b) };
        let (d0x, d0y) = dpt(a);
        let (d1x, d1y) = dpt(b);
        path.curve_to(x0 + t * d0x, y0 + t * d0y, x3 - t * d1x, y3 - t * d1y, x3, y3);
        a = b;
    }
}

pub(crate) fn parse_path(d: &str) -> Path {
    let mut path = Path::new();
    let b = d.as_bytes();
    let mut i = 0;
    let mut cmd = b'M';
    let mut cur = Point::default();
    let mut start = Point::default();
    let mut last_ctrl: Option<Point> = None;
    let mut last_qctrl: Option<Point> = None;
    let num = |i: &mut usize| -> Option<f32> {
        while *i < b.len() && (b[*i].is_ascii_whitespace() || b[*i] == b',') {
            *i += 1;
        }
        let st = *i;
        if *i < b.len() && (b[*i] == b'-' || b[*i] == b'+') {
            *i += 1;
        }
        let mut dot = false;
        let mut digits = false;
        while *i < b.len() {
            let c = b[*i];
            if c.is_ascii_digit() {
                digits = true;
                *i += 1;
            } else if c == b'.' && !dot {
                dot = true;
                *i += 1;
            } else if (c == b'e' || c == b'E') && digits {
                *i += 1;
                if *i < b.len() && (b[*i] == b'-' || b[*i] == b'+') {
                    *i += 1;
                }
            } else {
                break;
            }
        }
        if !digits {
            *i = st;
            return None;
        }
        d[st..*i].parse().ok()
    };
    let flag = |i: &mut usize| -> Option<bool> {
        while *i < b.len() && (b[*i].is_ascii_whitespace() || b[*i] == b',') {
            *i += 1;
        }
        let c = *b.get(*i)?;
        if c == b'0' || c == b'1' {
            *i += 1;
            Some(c == b'1')
        } else {
            None
        }
    };
    let mut guard = 0;
    loop {
        guard += 1;
        if guard > 1_000_000 {
            break;
        }
        while i < b.len() && (b[i].is_ascii_whitespace() || b[i] == b',') {
            i += 1;
        }
        if i >= b.len() {
            break;
        }
        if b[i].is_ascii_alphabetic() {
            cmd = b[i];
            i += 1;
            if cmd == b'Z' || cmd == b'z' {
                path.close();
                cur = start;
                last_ctrl = None;
                last_qctrl = None;
                continue;
            }
        }
        let rel = cmd.is_ascii_lowercase();
        let (ox, oy) = if rel { (cur.x, cur.y) } else { (0.0, 0.0) };
        let save = i;
        let ok = (|| -> Option<()> {
            match cmd.to_ascii_uppercase() {
                b'M' => {
                    let (x, y) = (num(&mut i)? + ox, num(&mut i)? + oy);
                    path.move_to(x, y);
                    cur = Point::new(x, y);
                    start = cur;
                    cmd = if rel { b'l' } else { b'L' };
                    last_ctrl = None;
                    last_qctrl = None;
                }
                b'L' => {
                    let (x, y) = (num(&mut i)? + ox, num(&mut i)? + oy);
                    path.line_to(x, y);
                    cur = Point::new(x, y);
                    last_ctrl = None;
                    last_qctrl = None;
                }
                b'H' => {
                    let x = num(&mut i)? + ox;
                    path.line_to(x, cur.y);
                    cur.x = x;
                    last_ctrl = None;
                    last_qctrl = None;
                }
                b'V' => {
                    let y = num(&mut i)? + oy;
                    path.line_to(cur.x, y);
                    cur.y = y;
                    last_ctrl = None;
                    last_qctrl = None;
                }
                b'C' => {
                    let v: Vec<f32> = (0..6).map(|_| num(&mut i)).collect::<Option<_>>()?;
                    let (x1, y1, x2, y2, x, y) = (v[0] + ox, v[1] + oy, v[2] + ox, v[3] + oy, v[4] + ox, v[5] + oy);
                    path.curve_to(x1, y1, x2, y2, x, y);
                    last_ctrl = Some(Point::new(x2, y2));
                    last_qctrl = None;
                    cur = Point::new(x, y);
                }
                b'S' => {
                    let v: Vec<f32> = (0..4).map(|_| num(&mut i)).collect::<Option<_>>()?;
                    let c1 = match last_ctrl {
                        Some(c) => Point::new(2.0 * cur.x - c.x, 2.0 * cur.y - c.y),
                        None => cur,
                    };
                    let (x2, y2, x, y) = (v[0] + ox, v[1] + oy, v[2] + ox, v[3] + oy);
                    path.curve_to(c1.x, c1.y, x2, y2, x, y);
                    last_ctrl = Some(Point::new(x2, y2));
                    last_qctrl = None;
                    cur = Point::new(x, y);
                }
                b'Q' => {
                    let v: Vec<f32> = (0..4).map(|_| num(&mut i)).collect::<Option<_>>()?;
                    let (x1, y1, x, y) = (v[0] + ox, v[1] + oy, v[2] + ox, v[3] + oy);
                    path.quad_to(x1, y1, x, y);
                    last_qctrl = Some(Point::new(x1, y1));
                    last_ctrl = None;
                    cur = Point::new(x, y);
                }
                b'T' => {
                    let (x, y) = (num(&mut i)? + ox, num(&mut i)? + oy);
                    let c = match last_qctrl {
                        Some(c) => Point::new(2.0 * cur.x - c.x, 2.0 * cur.y - c.y),
                        None => cur,
                    };
                    path.quad_to(c.x, c.y, x, y);
                    last_qctrl = Some(c);
                    last_ctrl = None;
                    cur = Point::new(x, y);
                }
                b'A' => {
                    let rx = num(&mut i)?;
                    let ry = num(&mut i)?;
                    let rot = num(&mut i)?;
                    let large = flag(&mut i)?;
                    let sweep = flag(&mut i)?;
                    let (x, y) = (num(&mut i)? + ox, num(&mut i)? + oy);
                    arc_to(&mut path, cur, rx, ry, rot, large, sweep, Point::new(x, y));
                    cur = Point::new(x, y);
                    last_ctrl = None;
                    last_qctrl = None;
                }
                _ => return None,
            }
            Some(())
        })();
        if ok.is_none() {
            // Malformed data: stop (per spec, render up to the error).
            let _ = save;
            break;
        }
    }
    path
}

fn ellipse_path(cx: f32, cy: f32, rx: f32, ry: f32) -> Path {
    let k = 0.552_284_8;
    let mut p = Path::new();
    p.move_to(cx + rx, cy);
    p.curve_to(cx + rx, cy + ry * k, cx + rx * k, cy + ry, cx, cy + ry);
    p.curve_to(cx - rx * k, cy + ry, cx - rx, cy + ry * k, cx - rx, cy);
    p.curve_to(cx - rx, cy - ry * k, cx - rx * k, cy - ry, cx, cy - ry);
    p.curve_to(cx + rx * k, cy - ry, cx + rx, cy - ry * k, cx + rx, cy);
    p.close();
    p
}

// ---------------------------------------------------------------------------
// Styles

#[derive(Clone, Debug)]
enum Fill {
    None,
    Color([u8; 3]),
    Url(String),
}

#[derive(Clone)]
struct Style {
    fill: Fill,
    stroke_fill: Fill,
    color: [u8; 3],
    fill_opacity: f32,
    stroke_opacity: f32,
    stroke: StrokeState,
    even_odd: bool,
    font_size: f32,
    font_family: String,
    bold: bool,
    italic: bool,
    anchor: u8,
    visible: bool,
    /// Images are enlarged smoothly.
    smooth: bool,
    markers: [Option<String>; 3],
}

impl Default for Style {
    fn default() -> Self {
        Style {
            fill: Fill::Color([0, 0, 0]),
            stroke_fill: Fill::None,
            color: [0, 0, 0],
            fill_opacity: 1.0,
            stroke_opacity: 1.0,
            stroke: StrokeState::default(),
            even_odd: false,
            font_size: 16.0,
            font_family: "sans-serif".into(),
            bold: false,
            italic: false,
            anchor: 0,
            visible: true,
            smooth: true,
            markers: [None, None, None],
        }
    }
}

/// Elements drawn by way of others (`use`, patterns, filters...) at most; a
/// few lines can ask for billions.
const MOST_STEPS: u32 = 1_000_000;

struct Ctx<'a, 'd> {
    dev: &'a mut dyn Device,
    fonts: HashMap<(String, bool, bool), Option<Arc<TextFont>>>,
    depth: u32,
    vp: (f32, f32),
    /// Render the next element without its filter (it is being filtered).
    skip_filter: bool,
    /// Containers being rendered (for BackgroundImage): element, its style
    /// and matrix, and the index of the child being rendered.
    anc: Vec<Frame<'d>>,
    /// What is being drawn by way of another element, and how much was.
    within: Vec<*const Element>,
    steps: u32,
}

impl Ctx<'_, '_> {
    /// Begins drawing `e` by way of another element; not within itself.
    fn enter(&mut self, e: &Element) -> bool {
        let ok = !self.within.iter().any(|w| std::ptr::eq(*w, e)) && !self.anc.iter().any(|f| std::ptr::eq(f.e, e));
        if ok {
            self.within.push(e);
        }
        ok
    }

    /// One more element; false when it is too much.
    fn step(&mut self) -> bool {
        self.steps += !self.within.is_empty() as u32;
        self.depth <= 64 && self.steps < MOST_STEPS
    }
}

#[derive(Clone)]
struct Frame<'d> {
    e: &'d Element,
    s: Style,
    m: Matrix,
    child: usize,
}

/// A run of text laid out but not yet anchored.
struct Run {
    text: String,
    style: Style,
    opacity: f32,
    x: f32,
    y: f32,
    w: f32,
    font: Arc<TextFont>,
}

/// The id in a `url(#id)` reference.
/// A blend mode by its name in CSS, which is that of PDF in other letters.
fn blend_mode(v: &str) -> BlendMode {
    let name: String = v.trim().split('-').flat_map(|w| w.chars().enumerate().map(|(i, c)| if i == 0 { c.to_ascii_uppercase() } else { c })).collect();
    BlendMode::from_name(name.as_bytes())
}

fn url_id(v: &str) -> Option<String> {
    let v = v.trim();
    let inner = v.strip_prefix("url(")?.trim_end_matches(')').trim().trim_matches(|c| c == '\'' || c == '"');
    Some(inner.trim_start_matches('#').to_string())
}

/// The transform mapping a viewBox onto a `w` x `h` viewport.
fn viewbox_transform(vb: &[f32], par: &str, w: f32, h: f32) -> Matrix {
    if vb.len() != 4 || vb[2] <= 0.0 || vb[3] <= 0.0 {
        return Matrix::IDENTITY;
    }
    let (sx, sy) = (w / vb[2], h / vb[3]);
    let par = par.trim();
    if par.starts_with("none") {
        return Matrix::translate(-vb[0], -vb[1]).concat(&Matrix::scale(sx, sy));
    }
    let s = if par.contains("slice") { sx.max(sy) } else { sx.min(sy) };
    let ax = if par.contains("xMin") { 0.0 } else if par.contains("xMax") { 1.0 } else { 0.5 };
    let ay = if par.contains("YMin") { 0.0 } else if par.contains("YMax") { 1.0 } else { 0.5 };
    let tx = (w - vb[2] * s) * ax;
    let ty = (h - vb[3] * s) * ay;
    Matrix::translate(-vb[0], -vb[1]).concat(&Matrix::scale(s, s)).concat(&Matrix::translate(tx, ty))
}

/// A region attribute: a fraction/percentage of `of` from `origin` in
/// bounding-box units, else a user-space length.
fn region_val(v: Option<&str>, bbox_units: bool, default: f32, of: f32, origin: f32, vp: f32) -> f32 {
    let Some(v) = v.map(|v| v.trim()) else { return if bbox_units { origin + default * of } else { default * vp } };
    if let Some(p) = v.strip_suffix('%') {
        let f = p.trim().parse::<f32>().unwrap_or(default * 100.0) / 100.0;
        return if bbox_units { origin + f * of } else { f * vp };
    }
    if bbox_units {
        origin + v.parse::<f32>().unwrap_or(default) * of
    } else {
        parse_len(v, 16.0, vp).unwrap_or(default * vp)
    }
}

impl SvgDocument {
    pub fn parse(data: &[u8]) -> Result<Box<dyn PagedDocument>> {
        let text = xml::decode_text(data);
        let root = xml::parse(&text).ok_or_else(|| Error::Syntax("bad SVG XML".into()))?;
        Self::of(root, &Css::new(String::new()), [0; 3], &|_| None)
    }

    /// A drawing within another document, whose style sheets are for it,
    /// too, and whose files `load` reads.
    pub fn of(root: Element, sheets: &Arc<Css>, color: [u8; 3], load: &dyn Fn(&str) -> Option<Vec<u8>>) -> Result<Box<dyn PagedDocument>> {
        if root.tag() != "svg" {
            return Err(Error::Syntax("not an SVG document".into()));
        }
        let mut files = HashMap::new();
        fn images(e: &Element, files: &mut HashMap<String, Vec<u8>>, load: &dyn Fn(&str) -> Option<Vec<u8>>) {
            if let Some(h) = e.attr("href").filter(|h| e.tag() == "image" && !h.starts_with("data:")) {
                if let Some(d) = load(h) {
                    files.insert(h.to_string(), d);
                }
            }
            e.elements().for_each(|c| images(c, files, load));
        }
        images(&root, &mut files, load);
        let mut ids = HashMap::new();
        let mut css = String::new();
        fn index(e: &Element, ids: &mut HashMap<String, Element>, css: &mut String) {
            if let Some(id) = e.attr("id") {
                ids.insert(id.to_string(), e.clone());
            }
            if e.tag() == "style" {
                css.push_str(&e.text());
                css.push_str("}\n");
            }
            for c in e.elements() {
                index(c, ids, css);
            }
        }
        index(&root, &mut ids, &mut css);
        let vb = root.attr("viewBox").map(numbers).filter(|v| v.len() == 4 && v[2] > 0.0 && v[3] > 0.0);
        let w = root.attr("width").and_then(|v| parse_len(v, 16.0, vb.as_ref().map(|b| b[2]).unwrap_or(300.0)));
        let h = root.attr("height").and_then(|v| parse_len(v, 16.0, vb.as_ref().map(|b| b[3]).unwrap_or(150.0)));
        let (w, h) = match (w, h, &vb) {
            (Some(w), Some(h), _) => (w, h),
            (Some(w), None, Some(b)) => (w, w * b[3] / b[2]),
            (None, Some(h), Some(b)) => (h * b[2] / b[3], h),
            (None, None, Some(b)) => (b[2], b[3]),
            _ => (w.unwrap_or(300.0), h.unwrap_or(150.0)),
        };
        // viewBox -> viewport (xMidYMid meet unless preserveAspectRatio="none").
        let mut view = Matrix::IDENTITY;
        if let Some(b) = vb {
            let par = root.attr("preserveAspectRatio").unwrap_or("xMidYMid meet");
            if par.starts_with("none") {
                view = Matrix::translate(-b[0], -b[1]).concat(&Matrix::scale(w / b[2], h / b[3]));
            } else {
                let s = if par.contains("slice") { (w / b[2]).max(h / b[3]) } else { (w / b[2]).min(h / b[3]) };
                let tx = (w - b[2] * s) / 2.0;
                let ty = (h - b[3] * s) / 2.0;
                view = Matrix::translate(-b[0], -b[1]).concat(&Matrix::scale(s, s)).concat(&Matrix::translate(tx, ty));
            }
        }
        // One SVG user unit (px) is drawn as one point, like other renderers' 72 dpi convention.
        let css = [sheets.clone(), Css::new(css)];
        Ok(Box::new(SvgDocument { root, ids, css, width: w, height: h, view, color, files }))
    }
}

/// Whether a simple selector (tag, .class, #id, tag.class; comma lists) matches.
pub(crate) fn css_matches(sel: &Selector, e: &Element) -> bool {
    {
        let classes: Vec<&str> = e.attr("class").map(|c| c.split_whitespace().collect()).unwrap_or_default();
        sel.parts.iter().any(|(tag, class, id)| {
            tag.as_deref().map(|t| t == e.tag()).unwrap_or(true)
                && class.as_deref().map(|c| classes.contains(&c)).unwrap_or(true)
                && id.as_deref().map(|i| e.attr("id") == Some(i)).unwrap_or(true)
                && (tag.is_some() || class.is_some() || id.is_some())
        })
    }
}

impl SvgDocument {
    /// Computes the style of `e` given its parent's.
    fn style(&self, e: &Element, parent: &Style) -> (Style, f32) {
        let mut s = parent.clone();
        let mut opacity = 1.0;
        let mut decls: Vec<(String, String)> = e.attrs.iter().map(|(k, v)| (k.clone(), v.clone())).collect();
        for d in self.css.iter().flat_map(|c| c.of(e)) {
            decls.extend(d.iter().cloned());
        }
        if let Some(st) = e.attr("style") {
            decls.extend(parse_decls(st));
        }
        for (k, v) in &decls {
            let v = v.trim();
            match k.as_str() {
                "color" => {
                    if let Some(c) = parse_color(v, s.color) {
                        s.color = c;
                    }
                }
                "fill" | "stroke" => {
                    let f = if v == "none" {
                        Fill::None
                    } else if let Some(u) = v.strip_prefix("url(") {
                        Fill::Url(u.trim_end_matches(')').trim().trim_matches(|c| c == '\'' || c == '"').trim_start_matches('#').to_string())
                    } else if let Some(c) = parse_color(v, s.color) {
                        Fill::Color(c)
                    } else {
                        continue;
                    };
                    if k == "fill" {
                        s.fill = f;
                    } else {
                        s.stroke_fill = f;
                    }
                }
                "fill-opacity" => s.fill_opacity = v.parse().unwrap_or(1.0),
                "stroke-opacity" => s.stroke_opacity = v.parse().unwrap_or(1.0),
                "opacity" => opacity = v.parse().unwrap_or(1.0),
                "stroke-width" => s.stroke.width = parse_len(v, s.font_size, 100.0).unwrap_or(1.0),
                "stroke-linecap" => {
                    s.stroke.cap = match v {
                        "round" => LineCap::Round,
                        "square" => LineCap::Square,
                        _ => LineCap::Butt,
                    }
                }
                "stroke-linejoin" => {
                    s.stroke.join = match v {
                        "round" => LineJoin::Round,
                        "bevel" => LineJoin::Bevel,
                        _ => LineJoin::Miter,
                    }
                }
                "stroke-miterlimit" => s.stroke.miter_limit = v.parse().unwrap_or(4.0),
                "stroke-dasharray" => s.stroke.dash = if v == "none" { vec![] } else { numbers(v) },
                "stroke-dashoffset" => s.stroke.dash_phase = v.parse().unwrap_or(0.0),
                "fill-rule" => s.even_odd = v == "evenodd",
                "font-size" => {
                    if let Some(f) = parse_len(v, parent.font_size, parent.font_size) {
                        s.font_size = f;
                    }
                }
                "font-family" => s.font_family = v.to_string(),
                "font-weight" => s.bold = v == "bold" || v == "bolder" || v.parse::<u32>().map(|w| w >= 600).unwrap_or(false),
                "font-style" => s.italic = v == "italic" || v == "oblique",
                "text-anchor" => {
                    s.anchor = match v {
                        "middle" => 1,
                        "end" => 2,
                        _ => 0,
                    }
                }
                "marker" => {
                    let id = url_id(v);
                    s.markers = [id.clone(), id.clone(), id];
                }
                "marker-start" => s.markers[0] = url_id(v),
                "marker-mid" => s.markers[1] = url_id(v),
                "marker-end" => s.markers[2] = url_id(v),
                "display" if v == "none" => s.visible = false,
                "visibility" => s.visible = v != "hidden" && v != "collapse",
                "image-rendering" => s.smooth = !matches!(v, "pixelated" | "crisp-edges" | "optimizeSpeed"),
                _ => {}
            }
        }
        (s, opacity)
    }

    fn len(&self, e: &Element, a: &str, s: &Style, of: f32) -> f32 {
        e.attr(a).and_then(|v| parse_len(v, s.font_size, of)).unwrap_or(0.0)
    }

    fn shape(&self, e: &Element, s: &Style, vp: (f32, f32)) -> Option<Path> {
        let l = |a: &str, of: f32| self.len(e, a, s, of);
        let diag = ((vp.0 * vp.0 + vp.1 * vp.1) / 2.0).sqrt();
        Some(match e.tag() {
            "path" => parse_path(e.attr("d")?),
            "rect" => {
                let (x, y, w, h) = (l("x", vp.0), l("y", vp.1), l("width", vp.0), l("height", vp.1));
                if w <= 0.0 || h <= 0.0 {
                    return None;
                }
                let mut rx = e.attr("rx").and_then(|v| parse_len(v, s.font_size, vp.0));
                let mut ry = e.attr("ry").and_then(|v| parse_len(v, s.font_size, vp.1));
                if rx.is_none() {
                    rx = ry;
                }
                if ry.is_none() {
                    ry = rx;
                }
                let rx = rx.unwrap_or(0.0).min(w / 2.0);
                let ry = ry.unwrap_or(0.0).min(h / 2.0);
                let mut p = Path::new();
                if rx <= 0.0 || ry <= 0.0 {
                    p.rect(x, y, w, h);
                } else {
                    let k = 0.552_284_8;
                    p.move_to(x + rx, y);
                    p.line_to(x + w - rx, y);
                    p.curve_to(x + w - rx + rx * k, y, x + w, y + ry - ry * k, x + w, y + ry);
                    p.line_to(x + w, y + h - ry);
                    p.curve_to(x + w, y + h - ry + ry * k, x + w - rx + rx * k, y + h, x + w - rx, y + h);
                    p.line_to(x + rx, y + h);
                    p.curve_to(x + rx - rx * k, y + h, x, y + h - ry + ry * k, x, y + h - ry);
                    p.line_to(x, y + ry);
                    p.curve_to(x, y + ry - ry * k, x + rx - rx * k, y, x + rx, y);
                    p.close();
                }
                p
            }
            "circle" => {
                let r = l("r", diag);
                if r <= 0.0 {
                    return None;
                }
                ellipse_path(l("cx", vp.0), l("cy", vp.1), r, r)
            }
            "ellipse" => {
                let (rx, ry) = (l("rx", vp.0), l("ry", vp.1));
                if rx <= 0.0 || ry <= 0.0 {
                    return None;
                }
                ellipse_path(l("cx", vp.0), l("cy", vp.1), rx, ry)
            }
            "line" => {
                let mut p = Path::new();
                p.move_to(l("x1", vp.0), l("y1", vp.1));
                p.line_to(l("x2", vp.0), l("y2", vp.1));
                p
            }
            "polyline" | "polygon" => {
                let n = numbers(e.attr("points")?);
                let mut p = Path::new();
                for (i, c) in n.chunks_exact(2).enumerate() {
                    if i == 0 {
                        p.move_to(c[0], c[1]);
                    } else {
                        p.line_to(c[0], c[1]);
                    }
                }
                if e.tag() == "polygon" {
                    p.close();
                }
                p
            }
            _ => return None,
        })
    }

    /// Builds a gradient shading for `id` over a shape with bounds `bb`;
    /// returns the shading and the matrix from gradient space to user space.
    fn gradient(&self, id: &str, bb: Rect, opacity: f32) -> Option<(Shading, Matrix)> {
        let g = self.ids.get(id)?;
        // Stops may come from an href'd gradient.
        let mut stops_src = g;
        let mut guard = 0;
        while stops_src.elements().all(|c| c.tag() != "stop") {
            let href = stops_src.attr("href")?.trim_start_matches('#');
            stops_src = self.ids.get(href)?;
            guard += 1;
            if guard > 8 {
                return None;
            }
        }
        let mut stops: Vec<(f32, [u8; 3])> = Vec::new();
        for st in stops_src.elements().filter(|c| c.tag() == "stop") {
            let (sty, _) = self.style(st, &Style::default());
            let mut decls: Vec<(String, String)> = st.attrs.clone();
            if let Some(x) = st.attr("style") {
                decls.extend(parse_decls(x));
            }
            let col = decls.iter().rev().find(|(k, _)| k == "stop-color").and_then(|(_, v)| parse_color(v, sty.color)).unwrap_or([0, 0, 0]);
            let off = st.attr("offset").map(|o| match o.trim().strip_suffix('%') {
                Some(p) => p.parse::<f32>().unwrap_or(0.0) / 100.0,
                None => o.trim().parse::<f32>().unwrap_or(0.0),
            });
            let off = off.unwrap_or(0.0).clamp(stops.last().map(|s| s.0).unwrap_or(0.0), 1.0);
            stops.push((off, col));
        }
        let _ = opacity;
        if stops.is_empty() {
            return None;
        }
        let lut: Vec<[u8; 3]> = (0..256)
            .map(|i| {
                let t = i as f32 / 255.0;
                match stops.iter().position(|s| s.0 >= t) {
                    Some(0) => stops[0].1,
                    None => stops.last().unwrap().1,
                    Some(j) => {
                        let (a, b) = (stops[j - 1], stops[j]);
                        let f = if b.0 > a.0 { (t - a.0) / (b.0 - a.0) } else { 0.0 };
                        [0, 1, 2].map(|k| (a.1[k] as f32 + (b.1[k] as f32 - a.1[k] as f32) * f) as u8)
                    }
                }
            })
            .collect();
        let user_units = g.attr("gradientUnits") == Some("userSpaceOnUse");
        let pct = |a: &str, d: f32| -> f32 {
            match g.attr(a) {
                Some(v) => match v.trim().strip_suffix('%') {
                    Some(p) => p.parse::<f32>().unwrap_or(d * 100.0) / 100.0,
                    None => v.trim().parse().unwrap_or(d),
                },
                None => d,
            }
        };
        let units = if user_units { Matrix::IDENTITY } else { Matrix::new(bb.width(), 0.0, 0.0, bb.height(), bb.x0, bb.y0) };
        let gt = g.attr("gradientTransform").map(parse_transform).unwrap_or_default();
        let m = gt.concat(&units);
        let spread = g.attr("spreadMethod") != Some("none");
        let kind = if g.tag() == "linearGradient" {
            ShadeKind::Axial { coords: [pct("x1", 0.0), pct("y1", 0.0), pct("x2", 1.0), pct("y2", 0.0)], extend: (spread, spread) }
        } else {
            let (cx, cy, r) = (pct("cx", 0.5), pct("cy", 0.5), pct("r", 0.5));
            ShadeKind::Radial { coords: [pct("fx", cx), pct("fy", cy), 0.0, cx, cy, r], extend: (spread, spread) }
        };
        Some((Shading::from_lut(kind, lut), m))
    }

    fn paint<'d>(&'d self, ctx: &mut Ctx<'_, 'd>, path: &Path, s: &Style, ctm: &Matrix, opacity: f32) {
        let bb = path.bounds();
        match &s.fill {
            Fill::Color(c) => ctx.dev.fill_path(path, s.even_odd, ctm, &PaintState { paint: DPaint::Solid(*c), alpha: s.fill_opacity * opacity, blend: BlendMode::Normal, ink: None }),
            Fill::Url(id) => {
                if let Some(pe) = self.ids.get(id).filter(|p| p.tag() == "pattern") {
                    ctx.dev.clip_path(path, s.even_odd, ctm);
                    self.pattern(ctx, pe, bb, ctm, s.fill_opacity * opacity);
                    ctx.dev.pop_clip();
                } else if let Some((sh, gm)) = self.gradient(id, bb, opacity) {
                    ctx.dev.clip_path(path, s.even_odd, ctm);
                    ctx.dev.fill_shade(&sh, &gm.concat(ctm), s.fill_opacity * opacity, BlendMode::Normal);
                    ctx.dev.pop_clip();
                }
            }
            Fill::None => {}
        }
        if s.stroke.width > 0.0 {
            let st = s.stroke.clone();
            match &s.stroke_paint() {
                Fill::Color(c) => ctx.dev.stroke_path(path, &st, ctm, &PaintState { paint: DPaint::Solid(*c), alpha: s.stroke_opacity * opacity, blend: BlendMode::Normal, ink: None }),
                Fill::Url(id) => {
                    if let Some(pe) = self.ids.get(id).filter(|p| p.tag() == "pattern") {
                        ctx.dev.clip_stroke_path(path, &st, ctm);
                        self.pattern(ctx, pe, bb, ctm, s.stroke_opacity * opacity);
                        ctx.dev.pop_clip();
                    } else if let Some((sh, gm)) = self.gradient(id, bb, opacity) {
                        ctx.dev.clip_stroke_path(path, &st, ctm);
                        ctx.dev.fill_shade(&sh, &gm.concat(ctm), s.stroke_opacity * opacity, BlendMode::Normal);
                        ctx.dev.pop_clip();
                    }
                }
                Fill::None => {}
            }
        }
    }

    fn font(&self, ctx: &mut Ctx<'_, '_>, s: &Style) -> Option<Arc<TextFont>> {
        let key = (s.font_family.clone(), s.bold, s.italic);
        if let Some(f) = ctx.fonts.get(&key) {
            return f.clone();
        }
        let f = system_font(&s.font_family, s.bold, s.italic);
        ctx.fonts.insert(key, f.clone());
        f
    }

    /// Lays out the text of `e` (and its tspans) into chunks: a new chunk
    /// starts at every absolute x/y position. Whitespace is collapsed.
    #[allow(clippy::too_many_arguments)]
    fn text_layout(&self, ctx: &mut Ctx<'_, '_>, e: &Element, s: &Style, opacity: f32, pos: &mut (f32, f32), chunks: &mut Vec<Vec<Run>>, space: &mut bool) {
        let vp = ctx.vp;
        let xs = e.attr("x").map(numbers).unwrap_or_default();
        let ys = e.attr("y").map(numbers).unwrap_or_default();
        let dxs: Vec<f32> = e.attr("dx").map(|v| v.split(|c: char| c.is_whitespace() || c == ',').filter(|t| !t.is_empty()).filter_map(|t| parse_len(t, s.font_size, vp.0)).collect()).unwrap_or_default();
        let dys: Vec<f32> = e.attr("dy").map(|v| v.split(|c: char| c.is_whitespace() || c == ',').filter(|t| !t.is_empty()).filter_map(|t| parse_len(t, s.font_size, vp.1)).collect()).unwrap_or_default();
        let Some(font) = self.font(ctx, s) else { return };
        // Per-character positions apply to this element's first characters.
        let mut ci = 0usize;
        for c in &e.children {
            match c {
                Node::Text(t) => {
                    let mut cur = String::new();
                    let flush = |cur: &mut String, pos: &mut (f32, f32), chunks: &mut Vec<Vec<Run>>| {
                        if cur.is_empty() {
                            return;
                        }
                        let w = font.measure(cur, s.font_size);
                        if chunks.is_empty() {
                            chunks.push(Vec::new());
                        }
                        chunks.last_mut().unwrap().push(Run { text: std::mem::take(cur), style: s.clone(), opacity, x: pos.0, y: pos.1, w, font: font.clone() });
                        pos.0 += w;
                    };
                    for ch in t.chars() {
                        let ch = if ch.is_whitespace() { ' ' } else { ch };
                        if ch == ' ' {
                            if *space {
                                continue;
                            }
                            *space = true;
                        } else {
                            *space = false;
                        }
                        let (ax, ay) = (xs.get(ci).copied(), ys.get(ci).copied());
                        let (dx, dy) = (dxs.get(ci).copied(), dys.get(ci).copied());
                        if ax.is_some() || ay.is_some() || dx.is_some() || dy.is_some() {
                            flush(&mut cur, pos, chunks);
                            if let Some(x) = ax {
                                pos.0 = x;
                            }
                            if let Some(y) = ay {
                                pos.1 = y;
                            }
                            pos.0 += dx.unwrap_or(0.0);
                            pos.1 += dy.unwrap_or(0.0);
                            if ax.is_some() || ay.is_some() {
                                chunks.push(Vec::new());
                            }
                        }
                        cur.push(ch);
                        ci += 1;
                    }
                    flush(&mut cur, pos, chunks);
                }
                Node::Element(ch) if ch.tag() == "tspan" || ch.tag() == "a" => {
                    let (cs, op) = self.style(ch, s);
                    if cs.visible {
                        self.text_layout(ctx, ch, &cs, opacity * op, pos, chunks, space);
                    }
                }
                _ => {}
            }
        }
    }

    fn text(&self, ctx: &mut Ctx<'_, '_>, e: &Element, s: &Style, ctm: &Matrix, opacity: f32, out_text: &mut String) {
        let mut chunks: Vec<Vec<Run>> = vec![Vec::new()];
        let mut pos = (0.0, 0.0);
        let mut space = true; // drop leading whitespace
        self.text_layout(ctx, e, s, opacity, &mut pos, &mut chunks, &mut space);
        // Trailing whitespace of the whole text is not drawn.
        if let Some(last) = chunks.iter_mut().rev().find(|c| !c.is_empty()).and_then(|c| c.last_mut()) {
            let trimmed = last.text.trim_end().to_string();
            if trimmed.len() != last.text.len() {
                last.w = last.font.measure(&trimmed, last.style.font_size);
                last.text = trimmed;
            }
        }
        for chunk in chunks.iter().filter(|c| !c.is_empty()) {
            let x0 = chunk.first().unwrap().x;
            let x1 = chunk.iter().map(|r| r.x + r.w).fold(x0, f32::max);
            let shift = match chunk[0].style.anchor {
                1 => -(x1 - x0) / 2.0,
                2 => -(x1 - x0),
                _ => 0.0,
            };
            for r in chunk {
                if let Fill::Color(col) = r.style.fill {
                    let ps = PaintState { paint: DPaint::Solid(col), alpha: r.style.fill_opacity * r.opacity, blend: BlendMode::Normal, ink: None };
                    r.font.draw(ctx.dev, &r.text, r.x + shift, r.y, r.style.font_size, ctm, &ps);
                }
                out_text.push_str(&r.text);
            }
            out_text.push(' ');
        }
    }

    fn element<'d>(&'d self, ctx: &mut Ctx<'_, 'd>, e: &'d Element, parent: &Style, ctm: &Matrix, out_text: &mut String) {
        if !ctx.step() {
            return;
        }
        let tag = e.tag();
        if matches!(tag, "defs" | "style" | "linearGradient" | "radialGradient" | "clipPath" | "mask" | "symbol" | "title" | "desc" | "metadata" | "pattern" | "marker" | "filter") {
            return;
        }
        let (s, opacity) = self.style(e, parent);
        if !s.visible {
            return;
        }
        if std::mem::take(&mut ctx.skip_filter) {
            // Being rendered into a filter's source image.
        } else if let Some(fe) = self.prop(e, "filter").and_then(|v| url_id(&v)).and_then(|id| self.ids.get(&id)).filter(|f| f.tag() == "filter") {
            self.filtered(ctx, e, parent, ctm, fe);
            return;
        }
        let mut m = e.attr("transform").map(parse_transform).unwrap_or_default().concat(ctm);
        // Clip path, and those that clip it.
        let mut clips = 0;
        let mut next = self.prop(e, "clip-path").and_then(|v| url_id(&v));
        while let Some(cpe) = next.and_then(|id| self.ids.get(&id)).filter(|c| c.tag() == "clipPath" && clips < 64) {
            let mut clip = Path::new();
            let mut even_odd = true;
            for ch in cpe.elements() {
                let (cs, _) = self.style(ch, &s);
                if let Some(p) = self.shape(ch, &cs, ctx.vp) {
                    let t = ch.attr("transform").map(parse_transform).unwrap_or_default();
                    clip.append(&p.transformed(&t));
                    even_odd &= self.prop(ch, "clip-rule").as_deref() == Some("evenodd");
                }
            }
            let cm = cpe.attr("transform").map(parse_transform).unwrap_or_default().concat(&m);
            ctx.dev.clip_path(&clip, even_odd, &cm);
            clips += 1;
            next = self.prop(cpe, "clip-path").and_then(|v| url_id(&v));
        }
        // Mask: its luminance (or alpha) becomes a soft clip.
        let mut masked = false;
        if let Some(me) = self.prop(e, "mask").and_then(|v| url_id(&v)).and_then(|id| self.ids.get(&id)).filter(|x| x.tag() == "mask") {
            let bb = self.bbox(ctx, e, &s).unwrap_or(Rect::EMPTY);
            let units_bbox = me.attr("maskUnits") != Some("userSpaceOnUse");
            let x = region_val(me.attr("x"), units_bbox, -0.1, bb.width(), bb.x0, ctx.vp.0);
            let y = region_val(me.attr("y"), units_bbox, -0.1, bb.height(), bb.y0, ctx.vp.1);
            let w = region_val(me.attr("width"), units_bbox, 1.2, bb.width(), 0.0, ctx.vp.0);
            let h = region_val(me.attr("height"), units_bbox, 1.2, bb.height(), 0.0, ctx.vp.1);
            let area = m.transform_rect(&Rect::new(x, y, x + w, y + h)).intersect(&ctx.dev.clip_bounds());
            let luminosity = self.prop(me, "mask-type").as_deref() != Some("alpha");
            ctx.dev.begin_softmask(area, luminosity, [0.0, 0.0, 0.0]);
            let mut r = Path::new();
            r.rect(x, y, w, h);
            ctx.dev.clip_path(&r, false, &m);
            let cm = if me.attr("maskContentUnits") == Some("objectBoundingBox") { Matrix::new(bb.width(), 0.0, 0.0, bb.height(), bb.x0, bb.y0).concat(&m) } else { m };
            let (ms, _) = self.style(me, &Style::default());
            let mut sink = String::new();
            ctx.depth += 1;
            if ctx.enter(me) {
                for c in me.elements() {
                    self.element(ctx, c, &ms, &cm, &mut sink);
                }
                ctx.within.pop();
            }
            ctx.depth -= 1;
            ctx.dev.pop_clip();
            ctx.dev.end_softmask(None);
            masked = true;
        }
        let blend = self.prop(e, "mix-blend-mode").map_or(BlendMode::Normal, |v| blend_mode(&v));
        let group = blend != BlendMode::Normal || opacity < 0.999 && matches!(tag, "g" | "svg" | "use") && !e.children.is_empty();
        if group {
            ctx.dev.begin_group(ctx.dev.clip_bounds(), true, false, blend, opacity);
        }
        let child_opacity = if group { 1.0 } else { opacity };
        ctx.depth += 1;
        match tag {
            "g" | "svg" | "a" | "switch" => {
                if tag == "svg" && ctx.depth > 1 {
                    // Nested svg: position and viewport.
                    let (x, y) = (self.len(e, "x", &s, ctx.vp.0), self.len(e, "y", &s, ctx.vp.1));
                    m = Matrix::translate(x, y).concat(&m);
                }
                ctx.anc.push(Frame { e, s: s.clone(), m, child: 0 });
                for (i, c) in e.elements().enumerate() {
                    if let Some(f) = ctx.anc.last_mut() {
                        f.child = i;
                    }
                    self.element(ctx, c, &s, &m, out_text);
                }
                ctx.anc.pop();
            }
            "use" => {
                let href = e.attr("href").unwrap_or("").trim_start_matches('#');
                if let Some(target) = self.ids.get(href).filter(|t| ctx.enter(t)) {
                    let (x, y) = (self.len(e, "x", &s, ctx.vp.0), self.len(e, "y", &s, ctx.vp.1));
                    let um = Matrix::translate(x, y).concat(&m);
                    if target.tag() == "symbol" {
                        for c in target.elements() {
                            self.element(ctx, c, &s, &um, out_text);
                        }
                    } else {
                        self.element(ctx, target, &s, &um, out_text);
                    }
                    ctx.within.pop();
                }
            }
            "text" => {
                self.text(ctx, e, &s, &m, child_opacity, out_text);
                out_text.push('\n');
            }
            "image" => {
                let href = e.attr("href").unwrap_or("");
                let bytes = self.files.get(href).cloned().or_else(|| super::web::data_uri(href));
                if let Some(mut img) = bytes.and_then(|b| super::image_doc::decode_image_file(&b)) {
                    img.interpolate &= s.smooth;
                    let (x, y) = (self.len(e, "x", &s, ctx.vp.0), self.len(e, "y", &s, ctx.vp.1));
                    let (iw, ih) = (img.w.max(1) as f32, img.h.max(1) as f32);
                    let size = |n: &str, full: f32| e.attr(n).and_then(|v| parse_len(v, s.font_size, full));
                    let (w, h) = match (size("width", ctx.vp.0), size("height", ctx.vp.1)) {
                        (Some(w), Some(h)) => (w, h),
                        (Some(w), None) => (w, w * ih / iw),
                        (None, Some(h)) => (h * iw / ih, h),
                        _ => (iw, ih),
                    };
                    // It keeps its shape within the area.
                    let par = e.attr("preserveAspectRatio").unwrap_or("xMidYMid");
                    let fit = viewbox_transform(&[0.0, 0.0, iw, ih], par, w, h);
                    let im = Matrix::new(iw, 0.0, 0.0, -ih, 0.0, ih).concat(&fit).concat(&Matrix::translate(x, y)).concat(&m);
                    let cut = par.contains("slice");
                    if cut {
                        let mut p = Path::new();
                        p.rect(x, y, w, h);
                        ctx.dev.clip_path(&p, false, &m);
                    }
                    ctx.dev.fill_image(&img, &im, child_opacity, BlendMode::Normal);
                    if cut {
                        ctx.dev.pop_clip();
                    }
                }
            }
            _ => {
                if let Some(p) = self.shape(e, &s, ctx.vp) {
                    self.paint(ctx, &p, &s, &m, child_opacity);
                    if matches!(tag, "path" | "line" | "polyline" | "polygon") && s.markers.iter().any(|m| m.is_some()) {
                        self.markers(ctx, &p, &s, &m);
                    }
                }
            }
        }
        ctx.depth -= 1;
        if group {
            ctx.dev.end_group();
        }
        if masked {
            ctx.dev.pop_clip();
        }
        for _ in 0..clips {
            ctx.dev.pop_clip();
        }
    }
}

impl SvgDocument {
    /// A property from CSS, `style` or the attribute (non-inherited ones).
    fn prop(&self, e: &Element, name: &str) -> Option<String> {
        if let Some(st) = e.attr("style") {
            if let Some((_, v)) = parse_decls(st).into_iter().rev().find(|(k, _)| k == name) {
                return Some(v);
            }
        }
        for d in self.css.iter().rev().flat_map(|c| c.of(e).rev()) {
            if let Some((_, v)) = d.iter().rev().find(|(k, _)| k == name) {
                return Some(v.clone());
            }
        }
        e.attr(name).map(|v| v.to_string())
    }

    /// Bounding box of an element's geometry in its own user space (after
    /// its `transform`), without stroke.
    fn bbox(&self, ctx: &mut Ctx<'_, '_>, e: &Element, s: &Style) -> Option<Rect> {
        if !ctx.step() {
            return None;
        }
        let local = match e.tag() {
            "g" | "svg" | "a" | "switch" => {
                let mut r: Option<Rect> = None;
                ctx.depth += 1;
                for c in e.elements() {
                    let (cs, _) = self.style(c, s);
                    if !cs.visible {
                        continue;
                    }
                    if let Some(b) = self.bbox(ctx, c, &cs) {
                        let t = c.attr("transform").map(parse_transform).unwrap_or_default();
                        let b = t.transform_rect(&b);
                        r = Some(r.map(|x| x.union(&b)).unwrap_or(b));
                    }
                }
                ctx.depth -= 1;
                r
            }
            "use" => {
                let href = e.attr("href").unwrap_or("").trim_start_matches('#');
                let t = self.ids.get(href).filter(|t| ctx.enter(t))?;
                ctx.depth += 1;
                let b = self.bbox(ctx, t, s);
                ctx.depth -= 1;
                ctx.within.pop();
                let (x, y) = (self.len(e, "x", s, ctx.vp.0), self.len(e, "y", s, ctx.vp.1));
                b.map(|b| Matrix::translate(x, y).transform_rect(&b))
            }
            "text" => {
                let font = self.font(ctx, s)?;
                let x = e.attr("x").and_then(|v| numbers(v).first().copied()).unwrap_or(0.0);
                let y = e.attr("y").and_then(|v| numbers(v).first().copied()).unwrap_or(0.0);
                let t = e.text();
                let w = font.measure(t.split_whitespace().collect::<Vec<_>>().join(" ").as_str(), s.font_size);
                let x0 = match s.anchor {
                    1 => x - w / 2.0,
                    2 => x - w,
                    _ => x,
                };
                Some(Rect::new(x0, y - s.font_size * 0.8, x0 + w, y + s.font_size * 0.2))
            }
            "image" => {
                let (x, y) = (self.len(e, "x", s, ctx.vp.0), self.len(e, "y", s, ctx.vp.1));
                let (w, h) = (self.len(e, "width", s, ctx.vp.0), self.len(e, "height", s, ctx.vp.1));
                Some(Rect::new(x, y, x + w, y + h))
            }
            _ => self.shape(e, s, ctx.vp).map(|p| p.bounds()),
        }?;
        if local.is_empty() && local.width() == 0.0 && local.height() == 0.0 {
            return None;
        }
        Some(local)
    }

    /// An attribute of a pattern, following `href` inheritance.
    fn pattern_attr<'e>(&'e self, pe: &'e Element, name: &str) -> Option<&'e str> {
        let mut cur = pe;
        for _ in 0..8 {
            if let Some(v) = cur.attr(name) {
                return Some(v);
            }
            cur = self.ids.get(cur.attr("href")?.trim_start_matches('#'))?;
        }
        None
    }

    /// Tiles a pattern over the current clip (`bb`: the painted shape's
    /// bounds in user space, `ctm`: user space to device).
    fn pattern<'d>(&'d self, ctx: &mut Ctx<'_, 'd>, pe: &'d Element, bb: Rect, ctm: &Matrix, alpha: f32) {
        if ctx.depth > 16 || alpha <= 0.0 || ctx.within.iter().any(|w| std::ptr::eq(*w, pe)) {
            return;
        }
        let units_bbox = self.pattern_attr(pe, "patternUnits") != Some("userSpaceOnUse");
        let content_bbox = self.pattern_attr(pe, "patternContentUnits") == Some("objectBoundingBox");
        let x = region_val(self.pattern_attr(pe, "x"), units_bbox, 0.0, bb.width(), bb.x0, ctx.vp.0);
        let y = region_val(self.pattern_attr(pe, "y"), units_bbox, 0.0, bb.height(), bb.y0, ctx.vp.1);
        let w = region_val(self.pattern_attr(pe, "width"), units_bbox, 0.0, bb.width(), 0.0, ctx.vp.0);
        let h = region_val(self.pattern_attr(pe, "height"), units_bbox, 0.0, bb.height(), 0.0, ctx.vp.1);
        if w <= 0.0 || h <= 0.0 || !w.is_finite() || !h.is_finite() {
            return;
        }
        let pt = self.pattern_attr(pe, "patternTransform").map(parse_transform).unwrap_or_default();
        let pm = pt.concat(ctm);
        let content = match self.pattern_attr(pe, "viewBox").map(numbers) {
            Some(vb) if vb.len() == 4 => viewbox_transform(&vb, self.pattern_attr(pe, "preserveAspectRatio").unwrap_or("xMidYMid meet"), w, h),
            _ if content_bbox => Matrix::scale(bb.width(), bb.height()),
            _ => Matrix::IDENTITY,
        };
        // Tiles covering the clipped area, in pattern space.
        let Some(inv) = pm.invert() else { return };
        let area = ctx.dev.clip_bounds().intersect(&ctm.transform_rect(&bb));
        if area.is_empty() {
            return;
        }
        let r = inv.transform_rect(&area);
        let (i0, i1) = (((r.x0 - x) / w).floor() as i64, ((r.x1 - x) / w).ceil() as i64);
        let (j0, j1) = (((r.y0 - y) / h).floor() as i64, ((r.y1 - y) / h).ceil() as i64);
        if (i1 - i0 + 1).saturating_mul(j1 - j0 + 1) > 20_000 {
            return;
        }
        // Children come from the first pattern in the href chain that has any.
        let mut src = pe;
        for _ in 0..8 {
            if src.elements().next().is_some() {
                break;
            }
            match src.attr("href").and_then(|h| self.ids.get(h.trim_start_matches('#'))) {
                Some(n) => src = n,
                None => break,
            }
        }
        let (ps, _) = self.style(pe, &Style::default());
        let group = alpha < 0.999;
        if group {
            ctx.dev.begin_group(ctx.dev.clip_bounds(), true, false, BlendMode::Normal, alpha);
        }
        let mut sink = String::new();
        ctx.depth += 1;
        ctx.within.push(pe);
        for j in j0..=j1 {
            for i in i0..=i1 {
                let tm = Matrix::translate(x + i as f32 * w, y + j as f32 * h).concat(&pm);
                let mut tile = Path::new();
                tile.rect(0.0, 0.0, w, h);
                ctx.dev.clip_path(&tile, false, &tm);
                let cm = content.concat(&tm);
                for c in src.elements() {
                    self.element(ctx, c, &ps, &cm, &mut sink);
                }
                ctx.dev.pop_clip();
            }
        }
        ctx.within.pop();
        ctx.depth -= 1;
        if group {
            ctx.dev.end_group();
        }
    }

    /// Draws start/mid/end markers at a path's vertices.
    fn markers<'d>(&'d self, ctx: &mut Ctx<'_, 'd>, p: &Path, s: &Style, ctm: &Matrix) {
        // (point, incoming angle, outgoing angle) per vertex, degrees.
        let mut verts: Vec<(Point, Option<f32>, Option<f32>)> = Vec::new();
        let ang = |a: Point, b: Point| -> Option<f32> {
            let (dx, dy) = (b.x - a.x, b.y - a.y);
            (dx.abs() > 1e-6 || dy.abs() > 1e-6).then(|| dy.atan2(dx).to_degrees())
        };
        let mut pi = 0;
        let mut cur = Point::new(0.0, 0.0);
        let mut start = (Point::new(0.0, 0.0), 0usize);
        for v in &p.verbs {
            match v {
                Verb::Move => {
                    cur = p.pts[pi];
                    pi += 1;
                    start = (cur, verts.len());
                    verts.push((cur, None, None));
                }
                Verb::Line => {
                    let q = p.pts[pi];
                    pi += 1;
                    let a = ang(cur, q);
                    if let Some(last) = verts.last_mut() {
                        last.2 = last.2.or(a);
                    }
                    verts.push((q, a, None));
                    cur = q;
                }
                Verb::Quad => {
                    let (c, q) = (p.pts[pi], p.pts[pi + 1]);
                    pi += 2;
                    let out = ang(cur, c).or(ang(cur, q));
                    if let Some(last) = verts.last_mut() {
                        last.2 = last.2.or(out);
                    }
                    verts.push((q, ang(c, q).or(ang(cur, q)), None));
                    cur = q;
                }
                Verb::Cubic => {
                    let (c1, c2, q) = (p.pts[pi], p.pts[pi + 1], p.pts[pi + 2]);
                    pi += 3;
                    let out = ang(cur, c1).or(ang(cur, c2)).or(ang(cur, q));
                    if let Some(last) = verts.last_mut() {
                        last.2 = last.2.or(out);
                    }
                    verts.push((q, ang(c2, q).or(ang(c1, q)).or(ang(cur, q)), None));
                    cur = q;
                }
                Verb::Close => {
                    let a = ang(cur, start.0);
                    if a.is_some() {
                        if let Some(last) = verts.last_mut() {
                            last.2 = last.2.or(a);
                        }
                        verts.push((start.0, a, None));
                    }
                    // The start vertex of a closed subpath is entered by its closing
                    // segment; the end vertex continues into the first segment.
                    let first_out = verts.get(start.1).and_then(|v| v.2);
                    let closing_in = verts.last().and_then(|v| v.1);
                    if let Some(sv) = verts.get_mut(start.1) {
                        sv.1 = closing_in;
                    }
                    if let Some(last) = verts.last_mut() {
                        last.2 = last.2.or(first_out);
                    }
                    cur = start.0;
                }
            }
        }
        if verts.is_empty() {
            return;
        }
        let n = verts.len();
        for (i, (pt, a_in, a_out)) in verts.iter().enumerate() {
            let which = if i == 0 { 0 } else if i == n - 1 { 2 } else { 1 };
            let Some(id) = &s.markers[which] else { continue };
            let Some(me) = self.ids.get(id).filter(|m| m.tag() == "marker") else { continue };
            let auto = match (a_in, a_out) {
                (Some(a), Some(b)) => {
                    let d = ((b - a + 540.0) % 360.0) - 180.0;
                    a + d / 2.0
                }
                (Some(a), None) => *a,
                (None, Some(b)) => *b,
                (None, None) => 0.0,
            };
            let orient = me.attr("orient").unwrap_or("0");
            let angle = match orient {
                "auto" => auto,
                "auto-start-reverse" => auto + if which == 0 { 180.0 } else { 0.0 },
                o => o.trim_end_matches("deg").trim().parse().unwrap_or(0.0),
            };
            self.marker(ctx, me, *pt, angle, s.stroke.width, ctm);
        }
    }

    fn marker<'d>(&'d self, ctx: &mut Ctx<'_, 'd>, me: &'d Element, at: Point, angle: f32, stroke_width: f32, ctm: &Matrix) {
        if ctx.depth > 32 || ctx.within.iter().any(|w| std::ptr::eq(*w, me)) {
            return;
        }
        let (ms, _) = self.style(me, &Style::default());
        let mw = me.attr("markerWidth").and_then(|v| parse_len(v, 16.0, ctx.vp.0)).unwrap_or(3.0);
        let mh = me.attr("markerHeight").and_then(|v| parse_len(v, 16.0, ctx.vp.1)).unwrap_or(3.0);
        if mw <= 0.0 || mh <= 0.0 {
            return;
        }
        let scale = if me.attr("markerUnits") == Some("userSpaceOnUse") { 1.0 } else { stroke_width };
        let v = match me.attr("viewBox").map(numbers) {
            Some(vb) if vb.len() == 4 => viewbox_transform(&vb, me.attr("preserveAspectRatio").unwrap_or("xMidYMid meet"), mw, mh),
            _ => Matrix::IDENTITY,
        };
        let rx = me.attr("refX").and_then(|v| parse_len(v, 16.0, mw)).unwrap_or(0.0);
        let ry = me.attr("refY").and_then(|v| parse_len(v, 16.0, mh)).unwrap_or(0.0);
        let (vrx, vry) = v.transform_xy(rx, ry);
        let base = Matrix::scale(scale, scale).concat(&Matrix::rotate(angle)).concat(&Matrix::translate(at.x, at.y)).concat(ctm);
        let vp_m = Matrix::translate(-vrx, -vry).concat(&base);
        let clip = !matches!(self.prop(me, "overflow").as_deref(), Some("visible") | Some("auto"));
        if clip {
            let mut r = Path::new();
            r.rect(0.0, 0.0, mw, mh);
            ctx.dev.clip_path(&r, false, &vp_m);
        }
        let cm = v.concat(&vp_m);
        let mut sink = String::new();
        ctx.depth += 1;
        ctx.within.push(me);
        for c in me.elements() {
            self.element(ctx, c, &ms, &cm, &mut sink);
        }
        ctx.within.pop();
        ctx.depth -= 1;
        if clip {
            ctx.dev.pop_clip();
        }
    }

    /// A filter attribute, following `href` inheritance.
    fn filter_attr<'e>(&'e self, fe: &'e Element, name: &str) -> Option<&'e str> {
        let mut cur = fe;
        for _ in 0..8 {
            if let Some(v) = cur.attr(name) {
                return Some(v);
            }
            cur = self.ids.get(cur.attr("href")?.trim_start_matches('#'))?;
        }
        None
    }

    /// Renders `e` into an offscreen image, runs filter `fe` on it and draws
    /// the result.
    fn filtered<'d>(&'d self, ctx: &mut Ctx<'_, 'd>, e: &'d Element, parent: &Style, ctm: &Matrix, fe: &'d Element) {
        let (s, _) = self.style(e, parent);
        let m = e.attr("transform").map(parse_transform).unwrap_or_default().concat(ctm);
        let bb = self.bbox(ctx, e, &s).unwrap_or(Rect::EMPTY);
        let units_bbox = self.filter_attr(fe, "filterUnits") != Some("userSpaceOnUse");
        if units_bbox && (bb.width() <= 0.0 || bb.height() <= 0.0) {
            return;
        }
        let x = region_val(self.filter_attr(fe, "x"), units_bbox, -0.1, bb.width(), bb.x0, ctx.vp.0);
        let y = region_val(self.filter_attr(fe, "y"), units_bbox, -0.1, bb.height(), bb.y0, ctx.vp.1);
        let w = region_val(self.filter_attr(fe, "width"), units_bbox, 1.2, bb.width(), 0.0, ctx.vp.0);
        let h = region_val(self.filter_attr(fe, "height"), units_bbox, 1.2, bb.height(), 0.0, ctx.vp.1);
        let region = Rect::new(x, y, x + w, y + h);
        let px = ctx.dev.pixel_space();
        let dev_r = px.transform_rect(&m.transform_rect(&region).intersect(&ctx.dev.clip_bounds()));
        if dev_r.is_empty() || !dev_r.x0.is_finite() || !dev_r.x1.is_finite() {
            return;
        }
        // Primitives come from the first filter in the href chain that has any.
        let mut prims = fe;
        for _ in 0..8 {
            if prims.elements().next().is_some() {
                break;
            }
            match prims.attr("href").and_then(|h| self.ids.get(h.trim_start_matches('#'))) {
                Some(n) => prims = n,
                None => break,
            }
        }
        let ir = dev_r.round_out();
        let (dw, dh) = (ir.width().max(1) as f32, ir.height().max(1) as f32);
        // Limit the offscreen image to 16 megapixels.
        let sc = (16_000_000.0 / (dw * dh)).sqrt().min(1.0);
        let (pw, ph) = ((dw * sc).ceil().max(1.0) as i32, (dh * sc).ceil().max(1.0) as i32);
        let to_off = px.concat(&Matrix::translate(-ir.x0 as f32, -ir.y0 as f32).concat(&Matrix::scale(sc, sc)));
        let render = |this: &'d Self, ctx: &mut Ctx<'_, 'd>, f: &mut dyn FnMut(&'d Self, &mut Ctx<'_, 'd>)| -> super::svg_filter::Buf {
            let mut dd = DrawDevice::new(Pixmap::new(IRect::new(0, 0, pw, ph), 4, true), None);
            {
                let mut within = ctx.within.clone();
                within.push(e);
                // A picture of its own is as much work as many elements.
                let mut c2 = Ctx { dev: &mut dd, fonts: HashMap::new(), depth: ctx.depth + 1, vp: ctx.vp, skip_filter: false, anc: ctx.anc.clone(), within, steps: ctx.steps + 1000 };
                f(this, &mut c2);
                ctx.steps = c2.steps;
            }
            let pix = dd.finish();
            super::svg_filter::Buf::from_rgba8(pw as usize, ph as usize, &pix.data)
        };
        let src = render(self, ctx, &mut |this, c2| {
            c2.skip_filter = true;
            let mut sink = String::new();
            this.element(c2, e, parent, &ctm.concat(&to_off), &mut sink);
        });
        // BackgroundImage: what the nearest container with
        // enable-background="new" drew before this element.
        let uses_bg = prims.elements().any(|p| ["in", "in2"].iter().any(|a| matches!(p.attr(a), Some("BackgroundImage") | Some("BackgroundAlpha"))));
        let background = if uses_bg {
            let start = ctx.anc.iter().rposition(|f| self.prop(f.e, "enable-background").map(|v| v.trim_start().starts_with("new")).unwrap_or(false));
            start.map(|st| {
                let frames: Vec<Frame<'d>> = ctx.anc[st..].to_vec();
                render(self, ctx, &mut |this, c2| {
                    let mut sink = String::new();
                    for f in &frames {
                        for c in f.e.elements().take(f.child) {
                            this.element(c2, c, &f.s, &f.m.concat(&to_off), &mut sink);
                        }
                    }
                })
            })
        } else {
            None
        };
        let geom = super::svg_filter::FilterGeom { to_px: m.concat(&to_off), bbox: bb, region, primitive_bbox_units: self.filter_attr(fe, "primitiveUnits") == Some("objectBoundingBox") };
        let out = super::svg_filter::apply(fe, prims, src, background, &geom);
        let img = Image { w: pw as u32, h: ph as u32, n: 4, gray: false, data: Arc::new(out.to_rgba8()), interpolate: true, file: None, extra: None };
        let im = Matrix::new(dw, 0.0, 0.0, -dh, ir.x0 as f32, ir.y0 as f32 + dh).concat(&px.invert().unwrap_or_default());
        ctx.dev.fill_image(&img, &im, 1.0, BlendMode::Normal);
    }
}

impl Style {
    fn stroke_paint(&self) -> Fill {
        self.stroke_fill.clone()
    }
}

impl PagedDocument for SvgDocument {
    fn format(&self) -> &'static str {
        "SVG"
    }
    fn page_count(&self) -> usize {
        1
    }
    fn page_size(&self, _: usize) -> (f32, f32) {
        (self.width, self.height)
    }
    fn run_page(&self, _: usize, dev: &mut dyn Device, ctm: &Matrix) {
        let mut ctx = Ctx { dev, fonts: HashMap::new(), depth: 0, vp: (self.width, self.height), skip_filter: false, anc: Vec::new(), within: Vec::new(), steps: 0 };
        let m = self.view.concat(ctm);
        let mut text = String::new();
        self.element(&mut ctx, &self.root, &Style { color: self.color, ..Style::default() }, &m, &mut text);
    }
    fn page_text(&self, _: usize) -> String {
        let mut out = String::new();
        fn walk(e: &Element, out: &mut String) {
            if e.tag() == "text" {
                out.push_str(e.text().split_whitespace().collect::<Vec<_>>().join(" ").as_str());
                out.push('\n');
                return;
            }
            for c in e.elements() {
                walk(c, out);
            }
        }
        walk(&self.root, &mut out);
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn render(svg: &str) -> crate::raster::pixmap::Pixmap {
        let d = SvgDocument::parse(svg.as_bytes()).unwrap();
        let (w, h) = d.page_size(0);
        let mut dd = DrawDevice::new(Pixmap::filled(IRect::new(0, 0, w as i32, h as i32), 4, true, 255), None);
        d.run_page(0, &mut dd, &Matrix::IDENTITY);
        dd.finish()
    }

    fn px(p: &crate::raster::pixmap::Pixmap, x: i32, y: i32) -> [u8; 3] {
        let i = ((y * p.w + x) * 4) as usize;
        [p.data[i], p.data[i + 1], p.data[i + 2]]
    }

    /// The rules of a page are for each drawing in it, the last one counts.
    #[test]
    fn sheets_of_a_page() {
        let css = Css::new(".a { fill: red } @media print { } b, rect.a, #y { fill: lime } #x { fill: blue } rect { stroke: none } .a.b { fill: red }".into());
        let draw = |inner: &str| {
            let root = xml::parse(&format!("<svg width='10' height='10'>{inner}</svg>")).unwrap();
            let d = SvgDocument::of(root, &css, [0; 3], &|_| None).unwrap();
            let mut dd = DrawDevice::new(Pixmap::filled(IRect::new(0, 0, 10, 10), 4, true, 255), None);
            d.run_page(0, &mut dd, &Matrix::IDENTITY);
            px(&dd.finish(), 5, 5)
        };
        let rect = |a: &str| draw(&format!("<rect width='10' height='10' {a}/>"));
        assert_eq!([rect(""), rect("class='a'"), rect("class='c a' id='x'"), rect("id='y'"), rect("class='a' style='fill: white'")], [[0; 3], [0, 255, 0], [0, 0, 255], [0, 255, 0], [255; 3]]);
        assert_eq!(draw("<circle class='a' cx='5' cy='5' r='5'/>"), [255, 0, 0]);
        // Its own come after them.
        assert_eq!(draw("<style>rect { fill: blue }</style><style>.b { fill: red }</style><rect class='a' width='10' height='10'/>"), [0, 0, 255]);
    }

    #[test]
    fn patterns_markers_masks_filters() {
        // Pattern: 10x10 tiles, a red 5x5 square in each.
        let p = render(r##"<svg xmlns="http://www.w3.org/2000/svg" width="40" height="40"><defs><pattern id="p" width="10" height="10" patternUnits="userSpaceOnUse"><rect width="5" height="5" fill="#f00"/></pattern></defs><rect width="40" height="40" fill="url(#p)"/></svg>"##);
        assert_eq!(px(&p, 22, 32), [255, 0, 0]);
        assert_eq!(px(&p, 27, 37), [255, 255, 255]);
        // Marker: a blue square at the end of a line.
        let p = render(r##"<svg xmlns="http://www.w3.org/2000/svg" width="40" height="40"><defs><marker id="m" markerWidth="10" markerHeight="10" refX="5" refY="5" markerUnits="userSpaceOnUse"><rect width="10" height="10" fill="#00f"/></marker></defs><line x1="5" y1="5" x2="30" y2="30" stroke="#000" marker-end="url(#m)"/></svg>"##);
        assert_eq!(px(&p, 33, 27), [0, 0, 255]);
        // Mask: black hides, white shows.
        let p = render(r##"<svg xmlns="http://www.w3.org/2000/svg" width="40" height="40"><defs><mask id="k"><rect width="20" height="40" fill="#fff"/></mask></defs><rect width="40" height="40" fill="#0f0" mask="url(#k)"/></svg>"##);
        assert_eq!(px(&p, 10, 20), [0, 255, 0]);
        assert_eq!(px(&p, 30, 20), [255, 255, 255]);
        // Filter: an offset copy of the source.
        let p = render(r##"<svg xmlns="http://www.w3.org/2000/svg" width="40" height="40"><defs><filter id="f" x="0" y="0" width="2" height="2"><feOffset dx="10" dy="0"/></filter></defs><rect x="5" y="5" width="10" height="10" fill="#f0f" filter="url(#f)"/></svg>"##);
        assert_eq!(px(&p, 20, 10), [255, 0, 255]);
        assert_eq!(px(&p, 8, 10), [255, 255, 255]);
    }

    #[test]
    fn background_image_and_lighting() {
        // The filtered (invisible) rect shows the background shifted right.
        let p = render(r##"<svg xmlns="http://www.w3.org/2000/svg" width="40" height="20"><defs><filter id="f" filterUnits="userSpaceOnUse" x="0" y="0" width="40" height="20"><feOffset in="BackgroundImage" dx="20"/></filter></defs><g enable-background="new"><rect width="10" height="10" fill="#00f"/><rect x="0" y="0" width="1" height="1" fill-opacity="0" filter="url(#f)"/></g></svg>"##);
        assert_eq!(px(&p, 25, 5), [0, 0, 255]);
        // A flat surface lit from straight above: diffuse colour = light colour.
        let p = render(r##"<svg xmlns="http://www.w3.org/2000/svg" width="20" height="20"><defs><filter id="l" x="0" y="0" width="1" height="1" color-interpolation-filters="sRGB"><feDiffuseLighting lighting-color="#808080"><feDistantLight elevation="90"/></feDiffuseLighting></filter></defs><rect width="20" height="20" fill="#000" filter="url(#l)"/></svg>"##);
        assert_eq!(px(&p, 10, 10), [128, 128, 128]);
    }

    #[test]
    fn what_draws_itself_ends() {
        // Within itself, and ten times each of ten things ten times over.
        let uses = |id: &str| format!(r##"<use href="#{id}"/>"##).repeat(10);
        let svg = |body: &str| format!(r##"<svg xmlns="http://www.w3.org/2000/svg" width="40" height="20">{body}<rect width="10" height="10" fill="#00f"/></svg>"##);
        let p = render(&svg(&format!(r##"<g id="a" filter="url(#f)"><rect x="20" width="10" height="10" fill="#f00"/>{}</g><filter id="f"><feOffset/></filter>"##, uses("a"))));
        assert_eq!((px(&p, 5, 5), px(&p, 25, 5)), ([0, 0, 255], [255, 0, 0]));
        let laughs: String = (0..12).map(|i| format!(r#"<g id="l{}">{}</g>"#, i + 1, uses(&format!("l{i}")))).collect();
        render(&svg(&format!(r##"<defs><g id="l0"><rect width="1" height="1"/></g>{laughs}</defs><use href="#l12"/>"##)));
        render(&svg(&format!(r##"<pattern id="p" width="5" height="5">{0}{0}</pattern><mask id="m">{0}<rect mask="url(#m)" width="9" height="9"/></mask><rect mask="url(#m)" fill="url(#p)" width="9" height="9"/>"##, r##"<rect fill="url(#p)" width="9" height="9"/>"##)));
    }

    #[test]
    fn path_data() {
        let p = parse_path("M10-20l5.5.5h1v-1zM0 0a5 5 0 1 0 10 0");
        assert!(p.verbs.len() >= 7);
        let b = parse_path("M0,0 C10,10 20,10 30,0 S50,-10 60,0").bounds();
        assert!(b.x1 >= 60.0);
    }

    #[test]
    fn colors_and_transforms() {
        assert_eq!(parse_color("#f80", [0; 3]), Some([255, 136, 0]));
        assert_eq!(parse_color("rgb(10%, 20, 30)", [0; 3]), Some([25, 20, 30]));
        let m = parse_transform("translate(10,20) scale(2)");
        assert_eq!(m.transform_xy(1.0, 1.0), (12.0, 22.0));
    }
}
