//! SVG 1.1 static rendering: shapes, paths (with arcs), transforms,
//! presentation attributes and simple CSS, linear/radial gradients,
//! `use`/`defs`/`symbol`, clip paths, group opacity, text and embedded
//! (data URI) images.

use super::xml::{self, Element, Node};
use super::{system_font, PagedDocument, TextFont};
use crate::error::{Error, Result};
use crate::geom::{Matrix, Point, Rect};
use crate::raster::path::Path;
use crate::raster::pixmap::BlendMode;
use crate::raster::stroke::{LineCap, LineJoin, StrokeState};
use crate::render::device::{Device, Paint as DPaint, PaintState};
use crate::render::shading::{ShadeKind, Shading};
use std::collections::HashMap;
use std::sync::Arc;

pub struct SvgDocument {
    root: Element,
    ids: HashMap<String, Element>,
    css: Vec<(Selector, Vec<(String, String)>)>,
    width: f32,
    height: f32,
    view: Matrix,
}

#[derive(Debug, Clone)]
pub(crate) struct Selector {
    parts: Vec<(Option<String>, Option<String>, Option<String>)>, // (tag, class, id) alternatives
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

fn named_color(n: &str) -> Option<[u8; 3]> {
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

fn base64_decode(s: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(s.len() * 3 / 4);
    let mut acc = 0u32;
    let mut n = 0;
    for c in s.bytes() {
        let v = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            _ => continue,
        } as u32;
        acc = (acc << 6) | v;
        n += 1;
        if n == 4 {
            out.extend_from_slice(&[(acc >> 16) as u8, (acc >> 8) as u8, acc as u8]);
            acc = 0;
            n = 0;
        }
    }
    if n == 3 {
        out.extend_from_slice(&[(acc >> 10) as u8, (acc >> 2) as u8]);
    } else if n == 2 {
        out.push((acc >> 4) as u8);
    }
    out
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
        }
    }
}

struct Ctx<'a> {
    dev: &'a mut dyn Device,
    fonts: HashMap<(String, bool, bool), Option<Arc<TextFont>>>,
    depth: u32,
    vp: (f32, f32),
}

impl SvgDocument {
    pub fn parse(data: &[u8]) -> Result<Box<dyn PagedDocument>> {
        let text = xml::decode_text(data);
        let root = xml::parse(&text).ok_or_else(|| Error::Syntax("bad SVG XML".into()))?;
        if root.tag() != "svg" {
            return Err(Error::Syntax("not an SVG document".into()));
        }
        let mut ids = HashMap::new();
        let mut css = Vec::new();
        fn index(e: &Element, ids: &mut HashMap<String, Element>, css: &mut Vec<(Selector, Vec<(String, String)>)>) {
            if let Some(id) = e.attr("id") {
                ids.insert(id.to_string(), e.clone());
            }
            if e.tag() == "style" {
                css.extend(parse_css(&e.text()));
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
        Ok(Box::new(SvgDocument { root, ids, css, width: w, height: h, view }))
    }

    fn matches(&self, sel: &Selector, e: &Element) -> bool {
        css_matches(sel, e)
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
        for (sel, d) in &self.css {
            if self.matches(sel, e) {
                decls.extend(d.iter().cloned());
            }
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
                "display" if v == "none" => s.visible = false,
                "visibility" => s.visible = v != "hidden" && v != "collapse",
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

    fn paint(&self, ctx: &mut Ctx<'_>, path: &Path, s: &Style, ctm: &Matrix, opacity: f32) {
        let bb = path.bounds();
        match &s.fill {
            Fill::Color(c) => ctx.dev.fill_path(path, s.even_odd, ctm, &PaintState { paint: DPaint::Solid(*c), alpha: s.fill_opacity * opacity, blend: BlendMode::Normal }),
            Fill::Url(id) => {
                if let Some((sh, gm)) = self.gradient(id, bb, opacity) {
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
                Fill::Color(c) => ctx.dev.stroke_path(path, &st, ctm, &PaintState { paint: DPaint::Solid(*c), alpha: s.stroke_opacity * opacity, blend: BlendMode::Normal }),
                Fill::Url(id) => {
                    if let Some((sh, gm)) = self.gradient(id, bb, opacity) {
                        ctx.dev.clip_stroke_path(path, &st, ctm);
                        ctx.dev.fill_shade(&sh, &gm.concat(ctm), s.stroke_opacity * opacity, BlendMode::Normal);
                        ctx.dev.pop_clip();
                    }
                }
                Fill::None => {}
            }
        }
    }

    fn font(&self, ctx: &mut Ctx<'_>, s: &Style) -> Option<Arc<TextFont>> {
        let key = (s.font_family.clone(), s.bold, s.italic);
        if let Some(f) = ctx.fonts.get(&key) {
            return f.clone();
        }
        let f = system_font(&s.font_family, s.bold, s.italic);
        ctx.fonts.insert(key, f.clone());
        f
    }

    fn text(&self, ctx: &mut Ctx<'_>, e: &Element, s: &Style, ctm: &Matrix, opacity: f32, pos: &mut (f32, f32), out_text: &mut String) {
        let vp = ctx.vp;
        if let Some(x) = e.attr("x").and_then(|v| numbers(v).first().copied()) {
            pos.0 = x;
        }
        if let Some(y) = e.attr("y").and_then(|v| numbers(v).first().copied()) {
            pos.1 = y;
        }
        pos.0 += e.attr("dx").and_then(|v| parse_len(v, s.font_size, vp.0)).unwrap_or(0.0);
        pos.1 += e.attr("dy").and_then(|v| parse_len(v, s.font_size, vp.1)).unwrap_or(0.0);
        let Some(font) = self.font(ctx, s) else { return };
        for c in &e.children {
            match c {
                Node::Text(t) => {
                    let t: String = t.split_whitespace().collect::<Vec<_>>().join(" ");
                    let t = if t.is_empty() { continue } else { t };
                    let w = font.measure(&t, s.font_size);
                    let x0 = match s.anchor {
                        1 => pos.0 - w / 2.0,
                        2 => pos.0 - w,
                        _ => pos.0,
                    };
                    let col = match s.fill {
                        Fill::Color(c) => Some(c),
                        _ => None,
                    };
                    if let Some(col) = col {
                        let ps = PaintState { paint: DPaint::Solid(col), alpha: s.fill_opacity * opacity, blend: BlendMode::Normal };
                        font.draw(ctx.dev, &t, x0, pos.1, s.font_size, ctm, &ps);
                    }
                    out_text.push_str(&t);
                    out_text.push(' ');
                    pos.0 = x0 + w;
                }
                Node::Element(ch) if ch.tag() == "tspan" => {
                    let (cs, op) = self.style(ch, s);
                    if cs.visible {
                        self.text(ctx, ch, &cs, ctm, opacity * op, pos, out_text);
                    }
                }
                _ => {}
            }
        }
    }

    fn element(&self, ctx: &mut Ctx<'_>, e: &Element, parent: &Style, ctm: &Matrix, out_text: &mut String) {
        if ctx.depth > 64 {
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
        let mut m = e.attr("transform").map(parse_transform).unwrap_or_default().concat(ctm);
        // Clip path.
        let mut clipped = false;
        if let Some(cp) = e.attr("clip-path").or_else(|| e.attr("style").and_then(|st| parse_decls(st).into_iter().find(|(k, _)| k == "clip-path").map(|_| ""))) {
            let id = cp.trim_start_matches("url(").trim_end_matches(')').trim_start_matches('#');
            if let Some(cpe) = self.ids.get(id) {
                let mut clip = Path::new();
                for ch in cpe.elements() {
                    let (cs, _) = self.style(ch, &s);
                    if let Some(p) = self.shape(ch, &cs, ctx.vp) {
                        let t = ch.attr("transform").map(parse_transform).unwrap_or_default();
                        clip.append(&p.transformed(&t));
                    }
                }
                let cm = cpe.attr("transform").map(parse_transform).unwrap_or_default().concat(&m);
                ctx.dev.clip_path(&clip, false, &cm);
                clipped = true;
            }
        }
        let group = opacity < 0.999 && matches!(tag, "g" | "svg" | "use") && !e.children.is_empty();
        if group {
            ctx.dev.begin_group(ctx.dev.clip_bounds(), true, false, BlendMode::Normal, opacity);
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
                for c in e.elements() {
                    self.element(ctx, c, &s, &m, out_text);
                }
            }
            "use" => {
                let href = e.attr("href").unwrap_or("").trim_start_matches('#');
                if let Some(target) = self.ids.get(href) {
                    let (x, y) = (self.len(e, "x", &s, ctx.vp.0), self.len(e, "y", &s, ctx.vp.1));
                    let um = Matrix::translate(x, y).concat(&m);
                    if target.tag() == "symbol" {
                        for c in target.elements() {
                            self.element(ctx, c, &s, &um, out_text);
                        }
                    } else {
                        self.element(ctx, target, &s, &um, out_text);
                    }
                }
            }
            "text" => {
                let mut pos = (0.0, 0.0);
                self.text(ctx, e, &s, &m, child_opacity, &mut pos, out_text);
                out_text.push('\n');
            }
            "image" => {
                let href = e.attr("href").unwrap_or("");
                if let Some(data) = href.strip_prefix("data:") {
                    if let Some((_, b64)) = data.split_once("base64,") {
                        let bytes = base64_decode(b64);
                        if let Some(img) = super::image_doc::decode_image_file(&bytes) {
                            let (x, y) = (self.len(e, "x", &s, ctx.vp.0), self.len(e, "y", &s, ctx.vp.1));
                            let w = e.attr("width").and_then(|v| parse_len(v, s.font_size, ctx.vp.0)).unwrap_or(img.w as f32);
                            let h = e.attr("height").and_then(|v| parse_len(v, s.font_size, ctx.vp.1)).unwrap_or(img.h as f32);
                            let im = Matrix::new(w, 0.0, 0.0, -h, x, y + h).concat(&m);
                            ctx.dev.fill_image(&img, &im, child_opacity, BlendMode::Normal);
                        }
                    }
                }
            }
            _ => {
                if let Some(p) = self.shape(e, &s, ctx.vp) {
                    self.paint(ctx, &p, &s, &m, child_opacity);
                }
            }
        }
        ctx.depth -= 1;
        if group {
            ctx.dev.end_group();
        }
        if clipped {
            ctx.dev.pop_clip();
        }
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
        let mut ctx = Ctx { dev, fonts: HashMap::new(), depth: 0, vp: (self.width, self.height) };
        let m = self.view.concat(ctm);
        let mut text = String::new();
        self.element(&mut ctx, &self.root, &Style::default(), &m, &mut text);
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
