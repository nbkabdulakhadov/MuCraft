//! Frames, pictures and drawn shapes, as DrawingML.

use super::super::dom::El;
use super::super::extras::Control;
use super::super::word::{emu, escape, hex};
use super::inline::is_shape;
use super::{color, degrees, get2, inner, len, percent, prop, Chain, Odf, Scope};
use crate::formats::FieldKind;
use crate::geom::Matrix;
use crate::raster::path::{Path, Verb};
use std::collections::HashMap;
use std::fmt::Write;
use std::rc::Rc;

/// What draws shapes: it knows pictures by relationships, and text in the
/// markup of its kind of document.
pub trait Target<'a> {
    /// Whether shapes are those of WordprocessingML.
    fn word(&self) -> bool;
    /// Adds a picture; the same one has the same key.
    fn image(&mut self, key: &str, data: &mut dyn FnMut() -> Option<Vec<u8>>) -> Option<String>;
    fn chart(&mut self, xml: String) -> String;
    /// The elements with the text of a shape, with its body properties.
    fn text(&mut self, e: El<'a>, style: &Style<'a>) -> String;
    /// A table in a frame of this size.
    fn table(&mut self, _e: El<'a>, _place: [f32; 4]) -> String {
        String::new()
    }
    /// The text of a shape that is not from the document: a label in a size,
    /// aligned as DrawingML says, with the room before it.
    fn label(&mut self, text: &str, size: f32, align: &str, left: f32) -> String {
        let mut s = format!("<txBody><bodyPr wrap=\"none\" lIns=\"{}\" rIns=\"25400\" tIns=\"0\" bIns=\"0\" anchor=\"ctr\"/><p><pPr algn=\"{align}\"/><r><rPr sz=\"{}\"><solidFill><srgbClr val=\"000000\"/></solidFill><latin typeface=\"Liberation Sans\"/></rPr><t>", emu(left), (size * 100.0) as i64);
        escape(&mut s, text);
        s.push_str("</t></r></p></txBody>");
        s
    }
    /// A formula that fills a shape.
    fn formula(&mut self, math: &str) -> String {
        format!("<txBody><bodyPr wrap=\"none\" lIns=\"0\" rIns=\"0\" tIns=\"0\" bIns=\"0\"><stretch/></bodyPr><p><pPr algn=\"l\"/>{math}</p></txBody>")
    }
    /// The relationship of a link.
    fn link(&mut self, _to: &str) -> Option<String> {
        None
    }
}

/// The styles of a shape.
pub struct Style<'a> {
    pub scope: Scope,
    pub chain: Chain<'a>,
    /// Style of the paragraphs in it.
    pub text: Option<&'a str>,
    /// What it stands in for on a slide ("title", "outline", …).
    pub class: &'a str,
}

impl<'a> Style<'a> {
    pub fn of(o: &Odf<'a>, scope: Scope, e: El<'a>) -> Style<'a> {
        let (mut family, mut name) = ("graphic", "");
        // Shapes of presentations name a style of one of two kinds.
        if let Some(n) = e.attrs_named("style-name").find_map(|(p, v)| (p == "presentation").then_some(v)) {
            (family, name) = ("presentation", n);
        } else if let Some(n) = e.attrs_named("style-name").find_map(|(p, v)| (p != "text").then_some(v)) {
            name = n;
        }
        let mut chain = o.chain(scope, family, name);
        if chain.len() <= 1 && !name.is_empty() && o.style(scope, family, name).is_none() {
            // Old files name the family in another way.
            chain = o.chain(scope, "graphics", name);
        }
        Style { scope, chain, text: e.attr("text-style-name"), class: e.attr("class").unwrap_or("") }
    }

    pub fn get(&self, name: &str) -> Option<&'a str> {
        prop(&self.chain, "graphic-properties", name)
    }

}

/// Where a shape is: its box before it is turned, the turn (clockwise, in
/// degrees) and whether it is mirrored.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Place {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    pub turn: f32,
    pub flip: (bool, bool),
    /// How far points move to the right for each unit down, before turning.
    pub skew: f32,
}

impl Place {
    /// The box around the turned shape.
    pub fn bounds(&self) -> [f32; 4] {
        let (s, c) = self.turn.to_radians().sin_cos();
        let wide = self.w + (self.skew * self.h).abs();
        let (w, h) = ((wide * c).abs() + (self.h * s).abs(), (wide * s).abs() + (self.h * c).abs());
        let (cx, cy) = (self.x + self.w / 2.0, self.y + self.h / 2.0);
        [cx - w / 2.0, cy - h / 2.0, cx + w / 2.0, cy + h / 2.0]
    }

    fn write(&self, s: &mut String, group: bool) {
        let _ = write!(s, "<xfrm rot=\"{}\"", (self.turn * 60_000.0) as i64);
        if self.skew.abs() > 1e-3 {
            let _ = write!(s, " skew=\"{}\"", self.skew);
        }
        if self.flip.0 {
            s.push_str(" flipH=\"1\"");
        }
        if self.flip.1 {
            s.push_str(" flipV=\"1\"");
        }
        let b = [emu(self.x), emu(self.y), emu(self.w), emu(self.h)];
        let _ = write!(s, "><off x=\"{}\" y=\"{}\"/><ext cx=\"{}\" cy=\"{}\"/>", b[0], b[1], b[2], b[3]);
        if group {
            let _ = write!(s, "<chOff x=\"{}\" y=\"{}\"/><chExt cx=\"{}\" cy=\"{}\"/>", b[0], b[1], b[2], b[3]);
        }
        s.push_str("</xfrm>");
    }
}

fn size(e: El, n: &str) -> Option<f32> {
    e.attr(n).and_then(len).map(|v| v.clamp(-20_000.0, 20_000.0))
}

/// Where a shape says that it is.
pub fn place(e: El) -> Place {
    let mut p = Place::default();
    match e.name() {
        "line" | "connector" | "measure" => {
            let v = |n: &str| size(e, n).unwrap_or(0.0);
            let (a, b) = ((v("x1"), v("y1")), (v("x2"), v("y2")));
            p = Place { x: a.0.min(b.0), y: a.1.min(b.1), w: (a.0 - b.0).abs(), h: (a.1 - b.1).abs(), flip: (b.0 < a.0, b.1 < a.1), ..p };
        }
        "g" => {
            let mut all: Option<[f32; 4]> = None;
            for c in e.elements().filter(|c| is_shape(c.name())) {
                let b = place(c).bounds();
                all = Some(all.map_or(b, |a| [a[0].min(b[0]), a[1].min(b[1]), a[2].max(b[2]), a[3].max(b[3])]));
            }
            let b = all.unwrap_or_default();
            return Place { x: b[0], y: b[1], w: b[2] - b[0], h: b[3] - b[1], ..p };
        }
        _ => {
            let v = |n: &str| size(e, n);
            let r = v("r");
            p.w = v("width").or(r.map(|r| 2.0 * r)).or_else(|| e.elements().find_map(|c| size(c, "min-width"))).unwrap_or(0.0);
            p.h = v("height").or(r.map(|r| 2.0 * r)).or_else(|| e.elements().find_map(|c| size(c, "min-height"))).unwrap_or(0.0);
            p.x = v("x").or_else(|| Some(v("cx")? - p.w / 2.0)).unwrap_or(0.0);
            p.y = v("y").or_else(|| Some(v("cy")? - p.h / 2.0)).unwrap_or(0.0);
        }
    }
    if let Some(t) = e.attr("transform") {
        let m = transform(t);
        let o = m.transform_xy(p.x, p.y);
        let (a, b) = (m.transform_xy(p.x + p.w, p.y), m.transform_xy(p.x, p.y + p.h));
        let (u, v) = ((a.0 - o.0, a.1 - o.1), (b.0 - o.0, b.1 - o.1));
        // A box without a side keeps the direction of the other.
        let angle = m.b.atan2(m.a);
        let turn = angle.to_degrees();
        // What the sides down do after turning back: along and down.
        let (sin, cos) = angle.sin_cos();
        let side = (m.c * cos + m.d * sin, m.d * cos - m.c * sin);
        let k = (m.a.hypot(m.b), side.1.abs());
        let skew = if side.1.abs() > 1e-6 { side.0 / side.1 } else { 0.0 };
        let (w, h) = (p.w * k.0, p.h * k.1);
        let (cx, cy) = (o.0 + (u.0 + v.0) / 2.0, o.1 + (u.1 + v.1) / 2.0);
        p = Place { x: cx - w / 2.0, y: cy - h / 2.0, w, h, turn, flip: (p.flip.0, p.flip.1 ^ (m.a * m.d - m.b * m.c < 0.0)), skew };
    }
    p
}

/// The matrix of `draw:transform`: each step works on what the ones before
/// it made.
fn transform(t: &str) -> Matrix {
    let mut m = Matrix::scale(1.0, 1.0);
    for step in t.split(')') {
        let Some((name, args)) = step.split_once('(') else { continue };
        let args: Vec<&str> = args.split([' ', ',']).filter(|a| !a.is_empty()).collect();
        let num = |i: usize| args.get(i).and_then(|a| a.parse::<f32>().ok()).filter(|v| v.is_finite()).unwrap_or(0.0);
        let angle = || args.first().and_then(|a| degrees(a, 180.0 / std::f32::consts::PI)).unwrap_or(0.0).to_radians();
        let dist = |i: usize| args.get(i).and_then(|a| len(a)).unwrap_or(0.0);
        let step = match name.trim() {
            // Against the clock.
            "rotate" => {
                let (s, c) = angle().sin_cos();
                Matrix::new(c, -s, s, c, 0.0, 0.0)
            }
            "translate" => Matrix::translate(dist(0), dist(1)),
            "scale" => Matrix::scale(num(0), if args.len() > 1 { num(1) } else { num(0) }),
            // Against the clock, as the turns are.
            "skewX" => Matrix::new(1.0, 0.0, -angle().tan(), 1.0, 0.0, 0.0),
            "skewY" => Matrix::new(1.0, -angle().tan(), 0.0, 1.0, 0.0, 0.0),
            "matrix" => Matrix::new(num(0), num(1), num(2), num(3), dist(4), dist(5)),
            _ => continue,
        };
        m = m.concat(&step);
    }
    m
}

/// Draws a shape, with its place measured from `origin`.
pub fn draw<'a>(o: &Odf<'a>, scope: Scope, e: El<'a>, origin: (f32, f32), t: &mut dyn Target<'a>, depth: u8, out: &mut String) {
    let mut p = place(e);
    (p.x, p.y) = (p.x - origin.0, p.y - origin.1);
    draw_at(o, scope, e, p, t, depth, out)
}

pub fn draw_at<'a>(o: &Odf<'a>, scope: Scope, e: El<'a>, p: Place, t: &mut dyn Target<'a>, depth: u8, out: &mut String) {
    if depth > 30 || e.attr("display").is_some_and(|d| matches!(d, "none" | "screen")) {
        return;
    }
    let link = |t: &mut dyn Target<'a>, x: El<'a>| x.attr_text("href").filter(|h| !h.is_empty()).and_then(|h| t.link(&h));
    match e.name() {
        "g" => {
            let q = place(e);
            let origin = (q.x - p.x, q.y - p.y);
            let (tag, inner_tag) = if t.word() { ("wgp", "grpSp") } else { ("grpSp", "grpSp") };
            let tag = if depth > 0 { inner_tag } else { tag };
            let _ = write!(out, "<{tag}><grpSpPr>");
            p.write(out, true);
            out.push_str("</grpSpPr>");
            for c in e.elements().filter(|c| is_shape(c.name())) {
                draw(o, scope, c, origin, t, depth + 1, out);
            }
            let _ = write!(out, "</{tag}>");
        }
        // Links around shapes.
        "a" => {
            for c in e.elements().filter(|c| is_shape(c.name())) {
                draw_at(o, scope, c, p, t, depth + 1, out);
            }
        }
        "frame" => frame(o, scope, e, p, t, depth, out),
        "control" => {
            if let Some(c) = o.control(e) {
                control(c, p, t, depth, o.asked.fields, out);
            }
        }
        "scene" => {}
        "text-box" => {
            let style = Style::of(o, scope, e);
            text_box(o, e, &style, p, t, out);
        }
        // Old documents have them without a frame.
        "image" | "object" | "object-ole" => {
            let style = Style::of(o, scope, e);
            let chart = if e.name() == "object" { chart_of(o, e, p) } else { None };
            if let Some(x) = chart {
                let id = t.chart(x);
                out.push_str("<graphicFrame>");
                p.write(out, false);
                let _ = write!(out, "<graphic><graphicData><chart r:id=\"{id}\"/></graphicData></graphic></graphicFrame>");
            } else if let Some(x) = picture(o, e, &style, p, t) {
                out.push_str(&x);
            }
        }
        _ => {
            let style = Style::of(o, scope, e);
            let tag = if t.word() { "wsp" } else { "sp" };
            let _ = write!(out, "<{tag}>");
            if !t.word() {
                if let Some(l) = e.elements().find(|c| c.name() == "event-listeners").and_then(|l| l.elements().next()).and_then(|l| link(t, l)) {
                    let _ = write!(out, "<nvSpPr><cNvPr><hlinkClick r:id=\"{l}\"/></cNvPr></nvSpPr>");
                }
            }
            out.push_str("<spPr>");
            let mut p = p;
            let mut g = String::new();
            let closed = geometry(e, &mut p, &mut g);
            p.write(out, false);
            out.push_str(&g);
            paint(o, &style.chain, "graphic-properties", closed, true, t, out);
            out.push_str("</spPr>");
            let text = t.text(e, &style);
            out.push_str(&text);
            let _ = write!(out, "</{tag}>");
        }
    }
}

/// A box of text, with or without a frame around it.
fn text_box<'a>(o: &Odf<'a>, c: El<'a>, style: &Style<'a>, p: Place, t: &mut dyn Target<'a>, out: &mut String) {
    let tag = if t.word() { "wsp" } else { "sp" };
    let _ = write!(out, "<{tag}>");
    if style.class == "title" && !t.word() {
        out.push_str("<nvSpPr><cNvPr/><nvPr><ph type=\"title\"/></nvPr></nvSpPr>");
    }
    out.push_str("<spPr>");
    p.write(out, false);
    match c.attr("corner-radius").and_then(len).filter(|r| *r > 0.0) {
        Some(r) => drop(write!(out, "<prstGeom prst=\"roundRect\"><avLst><gd name=\"adj\" fmla=\"val {}\"/></avLst></prstGeom>", (r / p.w.min(p.h).max(0.1) * 100_000.0) as i64)),
        None => out.push_str("<prstGeom prst=\"rect\"/>"),
    }
    paint(o, &style.chain, "graphic-properties", true, false, t, out);
    out.push_str("</spPr>");
    let text = t.text(c, &style);
    out.push_str(&text);
    let _ = write!(out, "</{tag}>");
}

/// The field that a control is, when it can be filled.
fn field(c: El, value: Option<String>, on: bool) -> Option<Control> {
    if c.attr("disabled") == Some("true") || c.attr("readonly") == Some("true") {
        return None;
    }
    let get = |n: &str| c.attr_text(n).map(|t| t.into_owned()).unwrap_or_default();
    let mut f = Control { name: get("name"), hint: get("title"), value: value.unwrap_or_default(), most: c.num("max-length").filter(|n| *n > 0), ..Default::default() };
    let items = || c.elements().filter(|i| matches!(i.name(), "option" | "item"));
    let label = |i: El| i.attr_text("label").map(|l| l.into_owned());
    match c.name() {
        "button" | "radio" | "fixed-text" | "frame" | "group-box" | "hidden" | "grid" | "image" | "image-frame" | "properties" | "generic-control" | "value-range" => return None,
        "checkbox" => {
            f.kind = FieldKind::Check;
            f.value = if on { "Yes".into() } else { String::new() };
        }
        "listbox" => {
            f.kind = FieldKind::Choice { edit: false };
            f.value = items().find(|i| i.attr("current-selected").or(i.attr("selected")) == Some("true")).and_then(label).unwrap_or_default();
            f.options = items().filter_map(label).collect();
        }
        "combobox" => {
            f.kind = FieldKind::Choice { edit: true };
            f.options = items().filter_map(label).collect();
        }
        "textarea" => {
            f.kind = FieldKind::Text { lines: true };
            if f.value.is_empty() {
                f.value = super::super::extras::words(c);
            }
        }
        _ => {}
    }
    Some(f)
}

/// A control of a form as it is printed: what it is, with its text or state.
/// When fields are asked for, those that can be filled are written as such.
fn control<'a>(c: El<'a>, p: Place, t: &mut dyn Target<'a>, depth: u8, fields: bool, out: &mut String) {
    let text = |n: &str| c.attr_text(n).map(|t| t.into_owned()).filter(|t| !t.is_empty());
    let value = || text("current-value").or_else(|| text("value"));
    let word = t.word();
    let mut parts = String::new();
    let mark = (p.h * 0.8).clamp(3.0, 9.0);
    let beside = Place { x: p.x, y: p.y + (p.h - mark) / 2.0, w: mark, h: mark, ..Place::default() };
    let on = matches!(text("current-state").or_else(|| text("state")).as_deref(), Some("checked")) || matches!(text("current-selected").or_else(|| text("selected")).as_deref(), Some("true"));
    let made = if fields { field(c, value(), on) } else { None };
    let mut own = String::new();
    if let Some(f) = &made {
        let tag = if word { "wsp" } else { "sp" };
        let _ = write!(own, "<{tag}><spPr>");
        if f.kind == FieldKind::Check { beside } else { p }.write(&mut own, false);
        let _ = write!(own, "</spPr>{}</{tag}>", f.write());
    }
    // A box or a circle at a place, filled and outlined, with text in it.
    let mut add = |q: Place, kind: &str, fill: Option<[u8; 3]>, line: Option<[u8; 3]>, text: String| {
        let tag = if word { "wsp" } else { "sp" };
        let _ = write!(parts, "<{tag}><spPr>");
        q.write(&mut parts, false);
        let _ = write!(parts, "<prstGeom prst=\"{kind}\"/>");
        match fill {
            Some(f) => drop(write!(parts, "<solidFill><srgbClr val=\"{}\"/></solidFill>", hex(f))),
            None => parts.push_str("<noFill/>"),
        }
        match line {
            Some(l) => drop(write!(parts, "<ln w=\"6350\"><solidFill><srgbClr val=\"{}\"/></solidFill></ln>", hex(l))),
            None => parts.push_str("<ln><noFill/></ln>"),
        }
        let _ = write!(parts, "</spPr>{text}</{tag}>");
    };
    let (gray, dark, white) = ([0xD9; 3], [0x80; 3], [255; 3]);
    let size = 10.0;
    // What does not fit is not seen.
    let cut = |s: Option<String>, room: f32| s.unwrap_or_default().chars().take((room / (size * 0.48)).max(0.0) as usize).collect::<String>();
    match c.name() {
        "checkbox" if made.is_some() => {
            let l = t.label(&cut(text("label"), p.w - mark - 3.0), size, "l", mark + 3.0);
            add(p, "rect", None, None, l);
        }
        _ if made.is_some() => {
            add(p, "rect", Some(white), Some(dark), String::new());
        }
        "button" => {
            let l = t.label(&cut(text("label"), p.w), size, "ctr", 2.0);
            add(p, "rect", Some(gray), Some(dark), l);
        }
        "checkbox" | "radio" => {
            let l = t.label(&cut(text("label"), p.w - mark - 3.0), size, "l", mark + 3.0);
            add(p, "rect", None, None, l);
            let kind = if c.name() == "radio" { "ellipse" } else { "rect" };
            add(beside, kind, Some(white), Some(dark), String::new());
            if on {
                let k = mark * 0.25;
                add(Place { x: beside.x + k, y: beside.y + k, w: mark - 2.0 * k, h: mark - 2.0 * k, ..beside }, kind, Some([0; 3]), None, String::new());
            }
        }
        "fixed-text" => {
            let l = t.label(&text("label").unwrap_or_default(), size, "l", 0.0);
            add(p, "rect", None, None, l);
        }
        "frame" | "group-box" => {
            let l = t.label(&text("label").unwrap_or_default(), size, "l", 2.0);
            add(Place { y: p.y + 5.0, h: (p.h - 5.0).max(1.0), ..p }, "rect", None, Some(dark), String::new());
            add(Place { x: p.x + 6.0, h: 11.0, w: p.w * 0.6, ..p }, "rect", None, None, l);
        }
        "hidden" | "grid" | "image" | "image-frame" | "properties" => {}
        "listbox" => {
            let items: Vec<El> = c.elements().filter(|i| matches!(i.name(), "option" | "item")).collect();
            let chosen = |i: &El| i.attr("current-selected").or(i.attr("selected")) == Some("true");
            let first = items.iter().find(|i| chosen(i)).and_then(|i| i.attr_text("label")).map(|l| l.into_owned());
            let drops = c.attr("dropdown") == Some("true");
            let l = t.label(&cut(first, p.w - p.h), size, "l", 2.0);
            add(p, "rect", Some(white), Some(dark), if drops { l } else { String::new() });
            if !drops {
                for (k, i) in items.iter().enumerate().take((p.h / 12.0) as usize) {
                    let l = t.label(&i.attr_text("label").unwrap_or_default(), size, "l", 2.0);
                    add(Place { y: p.y + 12.0 * k as f32, h: 12.0, ..p }, "rect", chosen(i).then_some([0xB0, 0xC8, 0xE8]), None, l);
                }
            } else {
                let w = p.h.min(p.w * 0.5);
                add(Place { x: p.x + p.w - w, w, ..p }, "rect", Some(gray), Some(dark), String::new());
                add(Place { x: p.x + p.w - w * 0.7, y: p.y + p.h * 0.38, w: w * 0.4, h: p.h * 0.24, flip: (false, true), ..p }, "triangle", Some([0; 3]), None, String::new());
            }
        }
        _ => {
            // Fields of all kinds, and boxes with a list to choose from.
            let l = t.label(&cut(value(), p.w), size, "l", 2.0);
            add(p, "rect", Some(white), Some(dark), l);
            if c.name() == "combobox" {
                let w = p.h.min(p.w * 0.5);
                add(Place { x: p.x + p.w - w, w, ..p }, "rect", Some(gray), Some(dark), String::new());
                add(Place { x: p.x + p.w - w * 0.7, y: p.y + p.h * 0.38, w: w * 0.4, h: p.h * 0.24, flip: (false, true), ..p }, "triangle", Some([0; 3]), None, String::new());
            }
        }
    }
    parts.push_str(&own);
    if parts.is_empty() {
        return;
    }
    let tag = if word && depth == 0 { "wgp" } else { "grpSp" };
    let _ = write!(out, "<{tag}><grpSpPr>");
    p.write(out, true);
    let _ = write!(out, "</grpSpPr>{parts}</{tag}>");
}

/// What a frame shows: the first of its contents that is understood.
fn frame<'a>(o: &Odf<'a>, scope: Scope, e: El<'a>, p: Place, t: &mut dyn Target<'a>, depth: u8, out: &mut String) {
    let style = Style::of(o, scope, e);
    for c in e.elements() {
        match c.name() {
            "text-box" => {
                text_box(o, c, &style, p, t, out);
                return;
            }
            "table" => {
                let x = t.table(c, [p.x, p.y, p.w, p.h]);
                if !x.is_empty() {
                    out.push_str(&x);
                    return;
                }
            }
            "object" => {
                if let Some(m) = super::math::of_object(o, c, &Default::default()) {
                    // Set in its usual size and made as large as its frame.
                    let tag = if t.word() { "wsp" } else { "sp" };
                    let _ = write!(out, "<{tag}><spPr>");
                    p.write(out, false);
                    out.push_str("<prstGeom prst=\"rect\"/><noFill/><ln><noFill/></ln></spPr>");
                    let text = t.formula(&m);
                    let _ = write!(out, "{text}</{tag}>");
                    return;
                }
                if let Some(x) = chart_of(o, c, p) {
                    let id = t.chart(x);
                    let _ = write!(out, "<graphicFrame>");
                    p.write(out, false);
                    let _ = write!(out, "<graphic><graphicData><chart r:id=\"{id}\"/></graphicData></graphic></graphicFrame>");
                    return;
                }
            }
            "image" => {
                if let Some(x) = picture(o, c, &style, p, t) {
                    out.push_str(&x);
                    // It may have text over it.
                    if !t.word() && c.elements().any(|p| matches!(p.name(), "p" | "list") && !p.text().trim().is_empty()) {
                        out.push_str("<sp><spPr>");
                        p.write(out, false);
                        out.push_str("<prstGeom prst=\"rect\"/><noFill/><ln><noFill/></ln></spPr>");
                        let text = t.text(c, &style);
                        out.push_str(&text);
                        out.push_str("</sp>");
                    }
                    return;
                }
            }
            "g" => return draw_at(o, scope, c, p, t, depth + 1, out),
            _ => {}
        }
    }
}

/// The chart in an object.
fn chart_of(o: &Odf, e: El, p: Place) -> Option<String> {
    if let Some(d) = e.child("document") {
        return super::chart::read(o, d, None, (p.w, p.h));
    }
    let href = e.attr("href")?.trim_end_matches('/');
    let part = |n: &str| o.files.get(&format!("{href}/{n}")).map(super::super::dom::Dom::parse);
    let (content, styles) = (part("content.xml")?, part("styles.xml"));
    super::chart::read(o, content.root(), styles.as_ref(), (p.w, p.h))
}

/// The bytes of a picture: a file of the document, or what stands here.
pub fn picture_data(o: &Odf, e: El) -> Option<Vec<u8>> {
    if let Some(b) = e.child("binary-data") {
        return Some(crate::util::base64_decode(&b.text())).filter(|d| !d.is_empty());
    }
    let href = e.attr_text("href")?;
    if let Some((_, b)) = href.strip_prefix("data:").and_then(|d| d.split_once("base64,")) {
        return Some(crate::util::base64_decode(b));
    }
    o.files.get(&href)
}

fn picture<'a>(o: &Odf<'a>, e: El<'a>, style: &Style<'a>, p: Place, t: &mut dyn Target<'a>) -> Option<String> {
    let key = match e.attr("href") {
        Some(h) if !h.starts_with("data:") => h.to_string(),
        _ => format!("{}-{}", style.scope, e.key()),
    };
    let mut data = None;
    let crop = style.get("clip").filter(|c| *c != "auto" && !c.contains("0cm, 0cm, 0cm, 0cm"));
    if crop.is_some() {
        data = picture_data(o, e);
    }
    // What is cut off, measured on the picture in its own size.
    let cut = crop.and_then(|c| {
        let v: Vec<f32> = c.trim_start_matches("rect(").trim_end_matches(')').split([',', ' ']).filter(|v| !v.is_empty()).map(|v| len(v).unwrap_or(0.0)).collect();
        let (w, h) = crate::formats::image_doc::natural_size(data.as_deref()?)?;
        let [top, right, bottom, left] = v.try_into().ok()?;
        let c = [left / w, top / h, right / w, bottom / h];
        (c[0] + c[2] < 0.99 && c[1] + c[3] < 0.99).then_some(c)
    });
    let id = t.image(&key, &mut || data.take().or_else(|| picture_data(o, e)).filter(|d| super::super::draw::readable(d)))?;
    let mut s = format!("<pic><blipFill><blip r:embed=\"{id}\">");
    let clear = style.get("image-opacity").and_then(percent).or_else(|| style.get("transparency").and_then(percent).map(|v| 1.0 - v)).unwrap_or(1.0);
    let clear = if style.get("color-mode") == Some("watermark") { clear * 0.35 } else { clear };
    if clear < 1.0 {
        let _ = write!(s, "<alphaModFix amt=\"{}\"/>", (clear.max(0.0) * 100_000.0) as i64);
    }
    s.push_str("</blip>");
    if let Some(c) = cut {
        let c = c.map(|c| (c * 100_000.0) as i64);
        let _ = write!(s, "<srcRect l=\"{}\" t=\"{}\" r=\"{}\" b=\"{}\"/>", c[0], c[1], c[2], c[3]);
    }
    s.push_str("<stretch/></blipFill><spPr>");
    let mut p = p;
    if style.get("mirror").is_some_and(|m| m.contains("horizontal")) {
        p.flip.0 = !p.flip.0;
    }
    if style.get("mirror").is_some_and(|m| m.contains("vertical")) {
        p.flip.1 = !p.flip.1;
    }
    p.write(&mut s, false);
    s.push_str("<prstGeom prst=\"rect\"/>");
    paint(o, &style.chain, "graphic-properties", false, false, t, &mut s);
    s.push_str("</spPr></pic>");
    Some(s)
}

/// Writes the outline of a shape; returns whether it has an inside.
fn geometry(e: El, p: &mut Place, s: &mut String) -> bool {
    match e.name() {
        "rect" | "caption" => {
            let r = size(e, "corner-radius").or(size(e, "rx")).unwrap_or(0.0);
            if e.name() == "caption" {
                // The box with a line to what it is about.
                let (x, y) = (size(e, "caption-point-x").unwrap_or(0.0), size(e, "caption-point-y").unwrap_or(0.0));
                let mut path = Path::new();
                path.rect(0.0, 0.0, p.w, p.h);
                custom(s, &[(&path, "norm", true)], p.w, p.h, None);
                let (cx, cy) = (x.clamp(0.0, p.w), y.clamp(0.0, p.h));
                let mut line = Path::new();
                line.move_to(cx, cy);
                line.line_to(x, y);
                let at = s.rfind("</pathLst>").unwrap_or(s.len());
                let mut more = String::new();
                path_xml(&mut more, &line, p.w, p.h, "none", true);
                s.insert_str(at, &more);
            } else if r > 0.0 {
                let _ = write!(s, "<prstGeom prst=\"roundRect\"><avLst><gd name=\"adj\" fmla=\"val {}\"/></avLst></prstGeom>", (r / p.w.min(p.h).max(0.1) * 100_000.0).min(50_000.0) as i64);
            } else {
                s.push_str("<prstGeom prst=\"rect\"/>");
            }
            true
        }
        "circle" | "ellipse" => {
            let kind = e.attr("kind").unwrap_or("full");
            if kind == "full" {
                s.push_str("<prstGeom prst=\"ellipse\"/>");
                return true;
            }
            let angle = |n: &str| e.attr(n).and_then(|v| degrees(v, 1.0)).unwrap_or(0.0);
            let (a, b) = (angle("start-angle"), angle("end-angle"));
            let sweep = (b - a).rem_euclid(360.0);
            let sweep = if sweep == 0.0 { 360.0 } else { sweep };
            let mut path = Path::new();
            let c = [p.w / 2.0, p.h / 2.0, p.w / 2.0, p.h / 2.0];
            // From the end to the start, as their arrows are.
            super::super::vector::arc(&mut path, c, -(a + sweep).to_radians(), sweep.to_radians(), match kind {
                "section" => 2,
                "cut" => 1,
                _ => 0,
            });
            custom(s, &[(&path, if kind != "arc" { "norm" } else { "none" }, true)], p.w, p.h, None);
            kind != "arc"
        }
        "line" | "measure" => {
            s.push_str("<prstGeom prst=\"line\"/>");
            false
        }
        "connector" => {
            match e.attr("d").map(crate::formats::svg::parse_path).filter(|d| !d.is_empty()) {
                Some(d) => {
                    // The path is in hundredths of a millimetre, or in the
                    // units of its box.
                    let b = d.bounds();
                    let k = 72.0 / 2540.0;
                    let m = match view_box(e) {
                        Some(v) if v[2] > 0.0 && v[3] > 0.0 && size(e, "width").is_some() => Matrix::translate(-v[0], -v[1]).concat(&Matrix::scale(p.w / v[2], p.h / v[3])),
                        _ => {
                            *p = Place { x: p.x + if p.flip.0 { p.w } else { 0.0 }, y: p.y + if p.flip.1 { p.h } else { 0.0 }, ..*p };
                            let first = d.pts[0];
                            let (dx, dy) = ((b.x0 - first.x) * k, (b.y0 - first.y) * k);
                            *p = Place { x: p.x + dx, y: p.y + dy, w: b.width() * k, h: b.height() * k, turn: 0.0, flip: (false, false), skew: 0.0 };
                            Matrix::translate(-b.x0, -b.y0).concat(&Matrix::scale(k, k))
                        }
                    };
                    let d = d.transformed(&m);
                    custom(s, &[(&d, "none", true)], p.w, p.h, None);
                }
                None => s.push_str("<prstGeom prst=\"line\"/>"),
            }
            false
        }
        "polyline" | "polygon" | "regular-polygon" | "path" => {
            let mut d = Path::new();
            if e.name() == "path" {
                d = e.attr("d").map(crate::formats::svg::parse_path).unwrap_or_default();
            } else if e.name() == "regular-polygon" {
                let n = e.num::<usize>("corners").unwrap_or(5).clamp(3, 360);
                let sharp = if e.attr("concave") == Some("true") { e.attr("sharpness").and_then(percent).unwrap_or(0.5) } else { 0.0 };
                let steps = if sharp > 0.0 { 2 * n } else { n };
                for i in 0..steps {
                    let a = (i as f32 / steps as f32 * 360.0 - 90.0).to_radians();
                    let r = if sharp > 0.0 && i % 2 == 1 { 1.0 - sharp } else { 1.0 };
                    let q = (p.w / 2.0 * (1.0 + r * a.cos()), p.h / 2.0 * (1.0 + r * a.sin()));
                    if i == 0 { d.move_to(q.0, q.1) } else { d.line_to(q.0, q.1) }
                }
                d.close();
                custom(s, &[(&d, "norm", true)], p.w, p.h, None);
                return true;
            } else {
                let v: Vec<f32> = e.attr("points").unwrap_or("").split([' ', ',', '\n', '\t']).filter(|v| !v.is_empty()).filter_map(|v| v.parse().ok()).collect();
                for (i, q) in v.chunks_exact(2).enumerate() {
                    if i == 0 { d.move_to(q[0], q[1]) } else { d.line_to(q[0], q[1]) }
                }
                if e.name() == "polygon" && !d.is_empty() {
                    d.close();
                }
            }
            let closed = e.name() == "polygon" || d.verbs.contains(&Verb::Close);
            let v = view_box(e).unwrap_or_else(|| {
                let b = d.bounds();
                [b.x0, b.y0, b.width(), b.height()]
            });
            let k = |a: f32, b: f32| if b > 0.0 { a / b } else { 1.0 };
            let d = d.transformed(&Matrix::translate(-v[0], -v[1]).concat(&Matrix::scale(k(p.w, v[2]), k(p.h, v[3]))));
            custom(s, &[(&d, if closed { "norm" } else { "none" }, true)], p.w, p.h, None);
            closed
        }
        "custom-shape" => {
            let g = e.child("enhanced-geometry");
            if let Some(g) = g {
                if g.attr("mirror-horizontal") == Some("true") {
                    p.flip.0 = !p.flip.0;
                }
                if g.attr("mirror-vertical") == Some("true") {
                    p.flip.1 = !p.flip.1;
                }
                // They are turned first and mirrored then.
                if (g.attr("mirror-horizontal") == Some("true")) != (g.attr("mirror-vertical") == Some("true")) {
                    (p.turn, p.skew) = (-p.turn, -p.skew);
                }
            }
            let made = g.and_then(|g| enhanced(g, p.w, p.h));
            match made {
                Some((paths, text)) => {
                    let list: Vec<(&Path, &str, bool)> = paths.iter().map(|p| (&p.0, p.1, p.2)).collect();
                    custom(s, &list, p.w, p.h, text);
                }
                None => s.push_str("<prstGeom prst=\"rect\"/>"),
            }
            true
        }
        _ => {
            s.push_str("<prstGeom prst=\"rect\"/>");
            true
        }
    }
}

fn view_box(e: El) -> Option<[f32; 4]> {
    let v: Vec<f32> = e.attr("viewBox")?.split([' ', ',']).filter(|v| !v.is_empty()).filter_map(|v| v.parse().ok()).collect();
    v.try_into().ok()
}

/// `custGeom` with paths given in points, and the box for text.
fn custom(s: &mut String, paths: &[(&Path, &str, bool)], w: f32, h: f32, text: Option<[f32; 4]>) {
    s.push_str("<custGeom>");
    if let Some(t) = text {
        let t = t.map(emu);
        let _ = write!(s, "<rect l=\"{}\" t=\"{}\" r=\"{}\" b=\"{}\"/>", t[0], t[1], t[2], t[3]);
    }
    s.push_str("<pathLst>");
    for (p, filled, stroked) in paths {
        path_xml(s, p, w, h, *filled, *stroked);
    }
    s.push_str("</pathLst></custGeom>");
}

fn path_xml(s: &mut String, p: &Path, w: f32, h: f32, filled: &str, stroked: bool) {
    let side = |v: f32| ((v * 100.0) as i64).max(1);
    // Sides without length keep their units.
    let k = |v: f32| if v > 0.01 { 100.0 } else { 1.0 };
    let (kx, ky) = (k(w), k(h));
    let _ = write!(s, "<path evenodd=\"1\" w=\"{}\" h=\"{}\" fill=\"{filled}\"{}>", side(w), side(h), if stroked { "" } else { " stroke=\"0\"" });
    let mut at = 0;
    for v in &p.verbs {
        let (tag, n) = match v {
            Verb::Move => ("moveTo", 1),
            Verb::Line => ("lnTo", 1),
            Verb::Quad => ("quadBezTo", 2),
            Verb::Cubic => ("cubicBezTo", 3),
            Verb::Close => {
                s.push_str("<close/>");
                continue;
            }
        };
        let _ = write!(s, "<{tag}>");
        for q in &p.pts[at..at + n] {
            let _ = write!(s, "<pt x=\"{}\" y=\"{}\"/>", (q.x * kx).round() as i64, (q.y * ky).round() as i64);
        }
        at += n;
        let _ = write!(s, "</{tag}>");
    }
    s.push_str("</path>");
}

/// The fill and the line of a shape. Those that say nothing are filled and
/// lined when they are `plain` shapes.
pub fn paint<'a>(o: &Odf<'a>, chain: &[El<'a>], group: &str, closed: bool, plain: bool, t: &mut dyn Target<'a>, s: &mut String) {
    if closed {
        fill(o, chain, group, plain, t, s);
    }
    line(o, chain, group, plain, s);
    let get = |n: &str| prop(chain, group, n);
    if get("shadow") == Some("visible") {
        let side = |n: &str| get(n).and_then(len).unwrap_or(0.0);
        let (x, y) = (side("shadow-offset-x"), side("shadow-offset-y"));
        let _ = write!(s, "<effectLst><outerShdw rotWithShape=\"0\" blurRad=\"{}\" dist=\"{}\" dir=\"{}\">", emu(side("shadow-blur")), emu(x.hypot(y)), (y.atan2(x).to_degrees().rem_euclid(360.0) * 60_000.0) as i64);
        let seen = get("shadow-opacity").or(get("shadow-transparency")).and_then(share).unwrap_or(1.0);
        let _ = write!(s, "<srgbClr val=\"{}\"><alpha val=\"{}\"/></srgbClr></outerShdw></effectLst>", hex(get("shadow-color").and_then(color).unwrap_or([128; 3])), (seen * 100_000.0) as i64);
    }
}

/// The line around a shape.
fn line<'a>(o: &Odf<'a>, chain: &[El<'a>], group: &str, plain: bool, s: &mut String) {
    let get = |n: &str| prop(chain, group, n);
    let stroke = get("stroke").unwrap_or(if plain { "solid" } else { "none" });
    if stroke == "none" {
        // Frames of texts have borders instead.
        let b = if plain { None } else { ["border", "border-top", "border-left"].into_iter().find_map(|n| get(n).and_then(super::border)) };
        match b {
            Some(b) => drop(write!(s, "<ln w=\"{}\"><solidFill><srgbClr val=\"{}\"/></solidFill></ln>", emu(b.width), hex(b.color))),
            None => s.push_str("<ln><noFill/></ln>"),
        }
        return;
    }
    let width = get("stroke-width").and_then(len).unwrap_or(0.0).max(0.0);
    let shown = width.max(0.25);
    let _ = write!(s, "<ln w=\"{}\"", emu(shown));
    match get("stroke-linecap") {
        Some("round") => s.push_str(" cap=\"rnd\""),
        Some("square") => s.push_str(" cap=\"sq\""),
        _ => {}
    }
    let _ = write!(s, "><solidFill><srgbClr val=\"{}\">", hex(get("stroke-color").and_then(color).unwrap_or([0; 3])));
    if let Some(a) = get("stroke-opacity").and_then(share).filter(|a| *a < 1.0) {
        let _ = write!(s, "<alpha val=\"{}\"/>", (a * 100_000.0) as i64);
    }
    s.push_str("</srgbClr></solidFill>");
    if stroke == "dash" {
        match get("stroke-dash").and_then(|d| o.named("stroke-dash", d)) {
            Some(d) => {
                let dist = |n: &str, usual: f32| match d.attr(n) {
                    Some(v) => percent(v).or_else(|| Some(len(v)? / shown)).unwrap_or(usual).max(0.0),
                    None => usual,
                };
                let round = d.attr("style") == Some("round");
                let gap = dist("distance", 1.0).max(0.1);
                s.push_str("<custDash>");
                for (n, l) in [("dots1", "dots1-length"), ("dots2", "dots2-length")] {
                    for _ in 0..d.num::<u32>(n).unwrap_or(0).min(16) {
                        let l = dist(l, if round { 0.01 } else { 1.0 }).max(0.01);
                        let _ = write!(s, "<ds d=\"{}\" sp=\"{}\"/>", (l * 100_000.0) as i64, (gap * 100_000.0) as i64);
                    }
                }
                s.push_str("</custDash>");
            }
            None => s.push_str("<prstDash val=\"dash\"/>"),
        }
    }
    s.push_str(match get("stroke-linejoin") {
        Some("miter") => "<miter/>",
        _ => "<round/>",
    });
    for (tag, n, w) in [("headEnd", "marker-start", "marker-start-width"), ("tailEnd", "marker-end", "marker-end-width")] {
        let Some(m) = get(n).filter(|m| !m.is_empty()) else { continue };
        let l = m.to_lowercase();
        let kind = if l.contains("circle") || l.contains("oval") {
            "oval"
        } else if l.contains("square") || l.contains("diamond") {
            "diamond"
        } else if l.contains("concave") || l.contains("stealth") {
            "stealth"
        } else if l.contains("line") || l.contains("open") {
            "arrow"
        } else if l.contains("dimension") {
            continue;
        } else {
            "triangle"
        };
        if let Some((m, d)) = o.named("marker", m).and_then(|m| Some((m, m.attr("d")?))) {
            // Its own outline, as wide as the style says.
            let wide = get(w).and_then(len).unwrap_or(0.0).max(shown);
            let _ = write!(s, "<{tag} type=\"path\" points=\"{wide}\" centered=\"{}\" d=\"", (get(&format!("{n}-center")) == Some("true")) as u8);
            escape(s, d);
            s.push_str("\"/>");
            let _ = m;
            continue;
        }
        let k = get(w).and_then(len).unwrap_or(0.0) / shown.max(0.75);
        let size = if k < 2.6 { "sm" } else if k < 4.2 { "med" } else { "lg" };
        let _ = write!(s, "<{tag} type=\"{kind}\" w=\"{size}\" len=\"{size}\"/>");
    }
    s.push_str("</ln>");
}

fn share(v: &str) -> Option<f32> {
    percent(v).or_else(|| v.trim().parse().ok()).filter(|v: &f32| v.is_finite()).map(|v| v.clamp(0.0, 1.0))
}

/// The fill of a shape, or of the background of a page.
pub fn fill<'a>(o: &Odf<'a>, chain: &[El<'a>], group: &str, plain: bool, t: &mut dyn Target<'a>, s: &mut String) {
    let get = |n: &str| prop(chain, group, n);
    let alpha = get("opacity").and_then(share).or_else(|| get("transparency").and_then(share).map(|v| 1.0 - v)).filter(|a| *a < 1.0);
    // Some get clearer from one side to the other.
    let veil = get("opacity-name").and_then(|n| o.named("opacity", n)).or_else(|| get("transparency-name").and_then(|n| o.named("transparency", n)));
    let one = |s: &mut String, c: [u8; 3]| {
        let _ = write!(s, "<srgbClr val=\"{}\">", hex(c));
        if let Some(a) = alpha {
            let _ = write!(s, "<alpha val=\"{}\"/>", (a * 100_000.0) as i64);
        }
        s.push_str("</srgbClr>");
    };
    let base = get("fill-color").and_then(color);
    match get("fill").unwrap_or(if plain { "solid" } else { "none" }) {
        "none" => {
            // Frames of texts have a background instead.
            match get("background-color").and_then(color).filter(|_| get("fill").is_none()) {
                Some(c) => {
                    s.push_str("<solidFill>");
                    one(s, c);
                    s.push_str("</solidFill>");
                }
                None => s.push_str("<noFill/>"),
            }
        }
        "gradient" => match get("fill-gradient-name").and_then(|g| o.named("gradient", g)) {
            Some(g) => {
                let steps = get("gradient-step-count").and_then(|n| n.parse::<usize>().ok()).unwrap_or(0);
                gradient(g, alpha, None, veil, steps, s)
            }
            None => s.push_str("<noFill/>"),
        },
        "bitmap" => {
            let image = get("fill-image-name").and_then(|n| o.named("fill-image", n));
            let key = image.map(|i| i.attr("href").map_or_else(|| format!("f{}", i.key()), |h| h.to_string()));
            let id = key.and_then(|k| t.image(&k, &mut || picture_data(o, image?)));
            match id {
                Some(id) => {
                    let _ = write!(s, "<blipFill><blip r:embed=\"{id}\">");
                    if let Some(a) = alpha {
                        let _ = write!(s, "<alphaModFix amt=\"{}\"/>", (a * 100_000.0) as i64);
                    }
                    s.push_str("</blip>");
                    s.push_str(if matches!(get("repeat"), Some("stretch" | "no-repeat")) { "<stretch/>" } else { "<tile sx=\"100000\" sy=\"100000\"/>" });
                    s.push_str("</blipFill>");
                }
                None => {
                    s.push_str("<solidFill>");
                    one(s, base.unwrap_or(o.blue()));
                    s.push_str("</solidFill>");
                }
            }
        }
        "hatch" => {
            let h = get("fill-hatch-name").and_then(|h| o.named("hatch", h));
            let fore = h.and_then(|h| h.attr("color")).and_then(color).unwrap_or([0; 3]);
            let solid = get("fill-hatch-solid") == Some("true");
            let n = |n: &str| h.and_then(|h| h.attr(n));
            let angle = n("rotation").and_then(|a| degrees(a, 0.1)).unwrap_or(0.0);
            let step = n("distance").and_then(len).unwrap_or(5.7).max(0.2);
            s.push_str("<hatch>");
            one(s, fore);
            if solid {
                s.push_str("<back>");
                one(s, base.unwrap_or(o.blue()));
                s.push_str("</back>");
            }
            let more: &[f32] = match n("style") {
                Some("double") => &[0.0, 90.0],
                Some("triple") => &[0.0, 90.0, 45.0],
                _ => &[0.0],
            };
            for a in more {
                let _ = write!(s, "<line angle=\"{}\" step=\"{step}\"/>", angle + a);
            }
            s.push_str("</hatch>");
        }
        _ => {
            let c = base.unwrap_or(o.blue());
            if let Some(v) = veil {
                return gradient(v, None, Some(c), None, 0, s);
            }
            s.push_str("<solidFill>");
            one(s, c);
            s.push_str("</solidFill>");
        }
    }
}

/// A gradient of colours, or of how much of the colour `over` is seen; in so
/// many steps, if any, and seen as much as the gradient `veil` lets it.
fn gradient(g: El, alpha: Option<f32>, over: Option<[u8; 3]>, veil: Option<El>, steps: usize, s: &mut String) {
    let (style, angle, mut list) = gradient_stops(g, over.is_some());
    if steps > 1 && steps < 256 {
        let n = steps as f32;
        let bands: Vec<[u8; 3]> = (0..steps).map(|i| at(&list, i as f32 / (n - 1.0))).collect();
        list = bands.iter().enumerate().flat_map(|(i, c)| [(i as f32 / n, *c), ((i as f32 + 0.999) / n, *c)]).collect();
    }
    // Seen through another one that runs the same way, or back.
    let veil = veil.map(|v| gradient_stops(v, true)).filter(|v| v.0 == style).map(|v| {
        let back = matches!(style, "linear") && ((v.1 - angle).rem_euclid(360.0) - 180.0).abs() < 1.0;
        let mut l = v.2;
        if back {
            l.iter_mut().for_each(|x| x.0 = 1.0 - x.0);
            l.reverse();
        }
        l
    });
    if let Some(v) = &veil {
        let mut places: Vec<f32> = list.iter().chain(v).map(|x| x.0).collect();
        places.sort_by(f32::total_cmp);
        places.dedup();
        list = places.into_iter().map(|p| (p, at(&list, p))).collect();
    }
    list.dedup();
    s.push_str("<gradFill><gsLst>");
    for (p, c) in list {
        let _ = write!(s, "<gs pos=\"{}\"><srgbClr val=\"{}\">", (p.clamp(0.0, 1.0) * 100_000.0) as i64, hex(over.unwrap_or(c)));
        let seen = veil.as_ref().map(|v| at(v, p)[0]).or(over.map(|_| c[0])).map(|v| v as f32 / 255.0);
        if let Some(a) = seen.or(alpha) {
            let _ = write!(s, "<alpha val=\"{}\"/>", (a * 100_000.0) as i64);
        }
        s.push_str("</srgbClr></gs>");
    }
    s.push_str("</gsLst>");
    if matches!(style, "linear" | "axial") {
        let _ = write!(s, "<lin ang=\"{}\"/>", ((90.0 - angle).rem_euclid(360.0) * 60_000.0) as i64);
    } else {
        let at = |n: &str| g.attr(n).and_then(share).unwrap_or(0.5);
        let (x, y) = ((at("cx") * 100_000.0) as i64, (at("cy") * 100_000.0) as i64);
        let _ = write!(s, "<path path=\"{}\"><fillToRect l=\"{x}\" t=\"{y}\" r=\"{}\" b=\"{}\"/></path>", if matches!(style, "radial" | "ellipsoid") { "circle" } else { "rect" }, 100_000 - x, 100_000 - y);
    }
    s.push_str("</gradFill>");
}

/// The colour of a gradient at a place.
fn at(stops: &[(f32, [u8; 3])], p: f32) -> [u8; 3] {
    let k = stops.iter().position(|s| s.0 >= p).unwrap_or(stops.len());
    match (k.checked_sub(1).and_then(|i| stops.get(i)), stops.get(k)) {
        (Some(a), Some(b)) if b.0 > a.0 => {
            let f = (p - a.0) / (b.0 - a.0);
            std::array::from_fn(|c| (a.1[c] as f32 + (b.1[c] as f32 - a.1[c] as f32) * f + 0.5) as u8)
        }
        (_, Some(s)) | (Some(s), None) => s.1,
        _ => [0; 3],
    }
}

/// The kind of a gradient, its angle and its colours from 0 to 1; or, of one
/// that is `seen` through, levels of gray.
fn gradient_stops<'a>(g: El<'a>, seen_through: bool) -> (&'a str, f32, Vec<(f32, [u8; 3])>) {
    let over = seen_through.then_some(());
    // As levels of gray while they are put in order.
    let seen = |v: &str| share(v).map(|v| [((if g.name() == "transparency" { 1.0 - v } else { v }) * 255.0) as u8; 3]);
    let tone = |n: &str, k: &str| {
        let c = g.attr(n).and_then(color).unwrap_or([0; 3]);
        let k = g.attr(k).and_then(share).unwrap_or(1.0);
        c.map(|v| (v as f32 * k) as u8)
    };
    // Colours in the order from the start to the end.
    let mut stops: Vec<(f32, [u8; 3])> = g.elements().filter(|e| e.name() == "gradient-stop").filter_map(|e| Some((e.num::<f32>("offset")?.clamp(0.0, 1.0), match over {
        Some(_) => seen(e.attr("stop-opacity")?)?,
        None => color(e.attr("color-value").or(e.attr("stop-color"))?)?,
    }))).collect();
    if stops.len() < 2 && over.is_some() {
        let at = |n: &str| g.attr(n).and_then(seen).unwrap_or([255; 3]);
        stops = vec![(0.0, at("start")), (1.0, at("end"))];
    } else if stops.len() < 2 {
        stops = vec![(0.0, tone("start-color", "start-intensity")), (1.0, tone("end-color", "end-intensity"))];
    }
    let border = g.attr("border").and_then(share).unwrap_or(0.0).min(0.99);
    let angle = g.attr("angle").and_then(|a| degrees(a, 0.1)).unwrap_or(0.0);
    let style = g.attr("style").unwrap_or("linear");
    let mut list: Vec<(f32, [u8; 3])> = match style {
        "linear" => std::iter::once((0.0, stops[0].1)).chain(stops.iter().map(|x| (border + x.0 * (1.0 - border), x.1))).collect(),
        // The end is in the middle, the start at both sides.
        "axial" => {
            let half: Vec<(f32, [u8; 3])> = stops.iter().map(|x| ((1.0 - border) * x.0 / 2.0, x.1)).collect();
            half.iter().rev().map(|x| (0.5 - x.0, x.1)).chain(half.iter().map(|x| (0.5 + x.0, x.1))).collect()
        }
        // From the middle out: the end comes first.
        _ => stops.iter().rev().map(|x| ((1.0 - x.0) * (1.0 - border), x.1)).chain(std::iter::once((1.0, stops[0].1))).collect(),
    };
    list.dedup();
    (style, angle, list)
}

/// The place, insets and direction of the text in a shape, as `bodyPr`
/// has them: top, right, bottom, left.
pub fn insets(style: &Style) -> [f32; 4] {
    let word = [3.6, 7.1, 3.6, 7.1];
    let mut out = [0.0; 4];
    for (i, n) in ["padding-top", "padding-right", "padding-bottom", "padding-left"].into_iter().enumerate() {
        out[i] = get2(&style.chain, "graphic-properties", n, "padding").and_then(len).unwrap_or(word[i]).clamp(0.0, 2000.0);
    }
    out
}

pub fn body_props(e: El, style: &Style, old: bool) -> String {
    let i = insets(style).map(emu);
    let anchor = match style.get("textarea-vertical-align").or(style.get("vertical-align")) {
        Some("middle") => "ctr",
        Some("bottom") => "b",
        Some(_) => "t",
        None => if style.class == "title" { "ctr" } else { "t" },
    };
    let across = style.get("textarea-horizontal-align");
    // The text of custom shapes may be turned on its own.
    let turn = e.child("enhanced-geometry").and_then(|g| g.attr("text-rotate-angle")).and_then(|v| v.parse::<f32>().ok()).unwrap_or(0.0);
    // Newer directions stand beside an older one.
    let mode = style.chain.iter().flat_map(|s| s.elements()).filter(|p| matches!(p.name(), "paragraph-properties" | "graphic-properties" | "properties")).find_map(|p| p.attrs_named("writing-mode").map(|m| m.1).max_by_key(|m| !matches!(*m, "lr-tb" | "page") as u8));
    let vert = match mode {
        Some("tb-rl" | "tb" | "tb-rl90" | "tb-lr") => " vert=\"vert\"",
        Some("bt-lr") => " vert=\"vert270\"",
        _ => "",
    };
    let loose = e.name() != "text-box" && (style.get("wrap-option") == Some("no-wrap") || e.name() == "custom-shape" && style.get("wrap-option").is_none() && style.get("auto-grow-width") == Some("true"));
    let stretch = matches!(style.get("fit-to-size"), Some("true" | "all")) && !old;
    let fit = match style.get("fit-to-size") {
        Some("shrink-to-fit") => "<normAutofit auto=\"1\"/>",
        _ if stretch => "<stretch/>",
        _ => "",
    };
    // Boxes that grow with their text have it in one line.
    let grows = e.name() == "text-box" && style.get("auto-grow-width") == Some("true");
    format!(
        "<bodyPr tIns=\"{}\" rIns=\"{}\" bIns=\"{}\" lIns=\"{}\" anchor=\"{anchor}\" anchorCtr=\"{}\"{}{vert}{}>{fit}</bodyPr>",
        i[0],
        i[1],
        i[2],
        i[3],
        (across == Some("center")) as u8,
        if turn != 0.0 { format!(" rot=\"{}\"", (-turn * 60_000.0) as i64) } else { String::new() },
        if loose || stretch || grows { " wrap=\"none\"" } else { "" },
    )
}

// --- outlines with formulas ------------------------------------------------

type Outlines = (Vec<(Path, &'static str, bool)>, Option<[f32; 4]>);

/// The formulas of a custom shape by name, with their results.
struct Guides<'a> {
    list: HashMap<&'a str, &'a str>,
    done: HashMap<&'a str, f64>,
    values: Vec<f64>,
    /// left, top, right, bottom, then the size in hundredths of a mm.
    space: [f64; 6],
    stretch: (f64, f64),
}

impl<'a> Guides<'a> {
    fn named(&mut self, n: &str, depth: u8) -> f64 {
        if let Some(v) = self.done.get(n) {
            return *v;
        }
        let Some((k, f)) = self.list.get_key_value(n).map(|(k, f)| (*k, *f)).filter(|_| depth < 80) else { return 0.0 };
        let v = self.eval(f, depth + 1);
        self.done.insert(k, v);
        v
    }

    /// A value in a path: a number, a name or a place.
    fn value(&mut self, t: &str, depth: u8) -> f64 {
        if let Some(n) = t.strip_prefix('?') {
            return self.named(n, depth);
        }
        if let Some(n) = t.strip_prefix('$') {
            return n.parse::<usize>().ok().and_then(|n| self.values.get(n)).copied().unwrap_or(0.0);
        }
        let s = self.space;
        match t {
            "left" => s[0],
            "top" => s[1],
            "right" => s[2],
            "bottom" => s[3],
            "width" => s[2] - s[0],
            "height" => s[3] - s[1],
            "logwidth" => s[4],
            "logheight" => s[5],
            "xstretch" => self.stretch.0,
            "ystretch" => self.stretch.1,
            "hasstroke" | "hasfill" => 1.0,
            "pi" => std::f64::consts::PI,
            _ => t.parse().ok().filter(|v: &f64| v.is_finite()).unwrap_or(0.0),
        }
    }

    fn eval(&mut self, f: &str, depth: u8) -> f64 {
        let mut p = Parser { s: f.as_bytes(), at: 0 };
        let v = p.sum(self, depth, 0);
        if v.is_finite() { v.clamp(-1e12, 1e12) } else { 0.0 }
    }
}

struct Parser<'a> {
    s: &'a [u8],
    at: usize,
}

impl Parser<'_> {
    fn peek(&mut self) -> u8 {
        while self.s.get(self.at).is_some_and(|c| c.is_ascii_whitespace()) {
            self.at += 1;
        }
        self.s.get(self.at).copied().unwrap_or(0)
    }

    fn sum(&mut self, g: &mut Guides, depth: u8, nest: u8) -> f64 {
        let mut v = self.product(g, depth, nest);
        loop {
            match self.peek() {
                b'+' => {
                    self.at += 1;
                    v += self.product(g, depth, nest);
                }
                b'-' => {
                    self.at += 1;
                    v -= self.product(g, depth, nest);
                }
                _ => return v,
            }
        }
    }

    fn product(&mut self, g: &mut Guides, depth: u8, nest: u8) -> f64 {
        let mut v = self.term(g, depth, nest);
        loop {
            match self.peek() {
                b'*' => {
                    self.at += 1;
                    v *= self.term(g, depth, nest);
                }
                b'/' => {
                    self.at += 1;
                    let d = self.term(g, depth, nest);
                    v = if d == 0.0 { 0.0 } else { v / d };
                }
                _ => return v,
            }
        }
    }

    fn term(&mut self, g: &mut Guides, depth: u8, nest: u8) -> f64 {
        if nest > 60 {
            self.at = self.s.len();
            return 0.0;
        }
        match self.peek() {
            b'-' => {
                self.at += 1;
                return -self.term(g, depth, nest + 1);
            }
            b'+' => {
                self.at += 1;
                return self.term(g, depth, nest + 1);
            }
            b'(' => {
                self.at += 1;
                let v = self.sum(g, depth, nest + 1);
                if self.peek() == b')' {
                    self.at += 1;
                }
                return v;
            }
            0 => return 0.0,
            _ => {}
        }
        let start = self.at;
        let number = self.s[start].is_ascii_digit() || self.s[start] == b'.';
        while let Some(&c) = self.s.get(self.at) {
            let part = if number {
                c.is_ascii_digit() || c == b'.' || matches!(c, b'e' | b'E') || (matches!(c, b'-' | b'+') && matches!(self.s[self.at - 1], b'e' | b'E'))
            } else {
                c.is_ascii_alphanumeric() || matches!(c, b'?' | b'$' | b'_' | b'.') || c == b'-' && self.s[start] == b'?' && self.s.get(self.at + 1).is_some_and(|c| c.is_ascii_alphabetic())
            };
            if !part {
                break;
            }
            self.at += 1;
        }
        if self.at == start {
            // Nothing that belongs in a formula.
            self.at += 1;
            return 0.0;
        }
        let word = std::str::from_utf8(&self.s[start..self.at]).unwrap_or("");
        if number || self.peek() != b'(' {
            return g.value(word, depth);
        }
        self.at += 1;
        let mut args = [0.0f64; 3];
        for a in args.iter_mut() {
            *a = self.sum(g, depth, nest + 1);
            if self.peek() != b',' {
                break;
            }
            self.at += 1;
        }
        if self.peek() == b')' {
            self.at += 1;
        }
        let [a, b, c] = args;
        match word {
            "abs" => a.abs(),
            "sqrt" => a.max(0.0).sqrt(),
            "sin" => a.sin(),
            "cos" => a.cos(),
            "tan" => a.tan(),
            "atan" => a.atan(),
            "atan2" => a.atan2(b),
            "min" => a.min(b),
            "max" => a.max(b),
            "if" => if a > 0.0 { b } else { c },
            _ => 0.0,
        }
    }
}

/// The outlines of `draw:enhanced-geometry` in a box of this size.
fn enhanced(e: El, w: f32, h: f32) -> Option<Outlines> {
    let code = e.attr("enhanced-path").filter(|p| !p.trim().is_empty())?;
    let hundredths = |v: f32| (v * 2540.0 / 72.0) as f64;
    let (lw, lh) = (hundredths(w).max(1.0), hundredths(h).max(1.0));
    let mut b = view_box(e).map_or([0.0, 0.0, 21_600.0, 21_600.0], |v| v.map(|v| v as f64));
    // Without a size the shape is drawn in its own one.
    if b[2] <= 0.0 || b[3] <= 0.0 {
        b = [b[0], b[1], lw, lh];
    }
    let mut g = Guides {
        list: e.elements().filter(|q| q.name() == "equation").filter_map(|q| Some((q.attr("name")?, q.attr("formula")?))).collect(),
        done: HashMap::new(),
        values: e.attr("modifiers").unwrap_or("").split_whitespace().map(|v| v.parse().unwrap_or(0.0)).collect(),
        space: [b[0], b[1], b[0] + b[2], b[1] + b[3], lw, lh],
        stretch: (e.num("path-stretchpoint-x").unwrap_or(0.0), e.num("path-stretchpoint-y").unwrap_or(0.0)),
    };
    let (kx, ky) = (w as f64 / b[2], h as f64 / b[3]);
    let map = |x: f64, y: f64| (((x - b[0]) * kx) as f32, ((y - b[1]) * ky) as f32);
    let mut paths: Vec<(Path, &'static str, bool)> = Vec::new();
    let mut now = (Path::new(), "norm", true);
    // Numbers may touch the letters of commands.
    let mut tokens: Vec<String> = Vec::new();
    for w in code.split([' ', ',', '\n', '\t', '\r']).filter(|w| !w.is_empty()) {
        let c = w.chars().next().unwrap();
        if c.is_ascii_uppercase() && w.len() > 1 {
            tokens.push(c.to_string());
            tokens.push(w[1..].to_string());
        } else {
            tokens.push(w.to_string());
        }
    }
    let mut cur = (0.0f64, 0.0f64);
    let mut i = 0;
    while i < tokens.len() && i < 200_000 {
        let Some(op) = tokens[i].chars().next().filter(|c| c.is_ascii_uppercase()) else {
            i += 1;
            continue;
        };
        i += 1;
        let start = i;
        while i < tokens.len() && !tokens[i].starts_with(|c: char| c.is_ascii_uppercase()) {
            i += 1;
        }
        let a: Vec<f64> = tokens[start..i].iter().map(|t| g.value(t, 0)).collect();
        match op {
            'Z' => now.0.close(),
            'N' => paths.push(std::mem::replace(&mut now, (Path::new(), "norm", true))),
            'F' => now.1 = "none",
            'H' => now.1 = "darken",
            'I' => now.1 = "darkenLess",
            'J' => now.1 = "lighten",
            'K' => now.1 = "lightenLess",
            'S' => now.2 = false,
            'M' | 'L' => {
                for (k, p) in a.chunks_exact(2).enumerate() {
                    let q = map(p[0], p[1]);
                    if op == 'M' && k == 0 || now.0.is_empty() { now.0.move_to(q.0, q.1) } else { now.0.line_to(q.0, q.1) }
                    cur = (p[0], p[1]);
                }
            }
            'C' => {
                for p in a.chunks_exact(6) {
                    let (q, r, t) = (map(p[0], p[1]), map(p[2], p[3]), map(p[4], p[5]));
                    now.0.curve_to(q.0, q.1, r.0, r.1, t.0, t.1);
                    cur = (p[4], p[5]);
                }
            }
            'Q' => {
                for p in a.chunks_exact(4) {
                    let (q, r) = (map(p[0], p[1]), map(p[2], p[3]));
                    now.0.quad_to(q.0, q.1, r.0, r.1);
                    cur = (p[2], p[3]);
                }
            }
            // Arcs by centre, radii and angles.
            'T' | 'U' => {
                for p in a.chunks_exact(6) {
                    let (from, to) = (p[4].to_radians(), p[5].to_radians());
                    let mut sweep = to - from;
                    if (p[5] - p[4]).abs() >= 360.0 {
                        sweep = std::f64::consts::TAU;
                    } else if sweep < 0.0 {
                        sweep += std::f64::consts::TAU;
                    }
                    cur = arc(&mut now.0, (p[0], p[1]), (p[2], p[3]), from, sweep, op == 'T', &map);
                }
            }
            // By a box and the directions of the ends: A and B against the
            // clock, W and V with it.
            'A' | 'B' | 'W' | 'V' => {
                for p in a.chunks_exact(8) {
                    let c = ((p[0] + p[2]) / 2.0, (p[1] + p[3]) / 2.0);
                    let r = (((p[2] - p[0]) / 2.0).abs().max(1e-6), ((p[3] - p[1]) / 2.0).abs().max(1e-6));
                    let angle = |x: f64, y: f64| ((y - c.1) / r.1).atan2((x - c.0) / r.0);
                    let (from, to) = (angle(p[4], p[5]), angle(p[6], p[7]));
                    let tau = std::f64::consts::TAU;
                    let mut sweep = (to - from).rem_euclid(tau);
                    if matches!(op, 'A' | 'B') {
                        sweep -= tau;
                    } else if sweep < 1e-9 {
                        sweep = tau;
                    }
                    cur = arc(&mut now.0, c, r, from, sweep, matches!(op, 'A' | 'W'), &map);
                }
            }
            // As DrawingML has them: radii, where to start and how far.
            'G' => {
                for p in a.chunks_exact(4) {
                    let (from, sweep) = (p[2].to_radians(), p[3].to_radians());
                    // Angles of rays, not of the ellipse's parameter.
                    let real = |a: f64| {
                        let turns = (a / std::f64::consts::TAU + 0.5).floor() * std::f64::consts::TAU;
                        (p[0] * a.sin()).atan2(p[1] * a.cos()) + turns
                    };
                    let (a0, a1) = (real(from), real(from + sweep));
                    let c = (cur.0 - p[0] * a0.cos(), cur.1 - p[1] * a0.sin());
                    cur = arc(&mut now.0, c, (p[0], p[1]), a0, a1 - a0, true, &map);
                }
            }
            'X' | 'Y' => {
                let mut x = op == 'X';
                for p in a.chunks_exact(2) {
                    let k = 0.552_284_75;
                    let (q, r) = if x { ((cur.0 + k * (p[0] - cur.0), cur.1), (p[0], p[1] - k * (p[1] - cur.1))) } else { ((cur.0, cur.1 + k * (p[1] - cur.1)), (p[0] - k * (p[0] - cur.0), p[1])) };
                    let (q, r, t) = (map(q.0, q.1), map(r.0, r.1), map(p[0], p[1]));
                    now.0.curve_to(q.0, q.1, r.0, r.1, t.0, t.1);
                    cur = (p[0], p[1]);
                    x = !x;
                }
            }
            _ => {}
        }
    }
    paths.push(now);
    paths.retain(|p| !p.0.is_empty());
    let text = e.attr("text-areas").and_then(|t| {
        let v: Vec<f64> = t.split_whitespace().take(4).map(|t| g.value(t, 0)).collect();
        let [l, t, r, b] = v.try_into().ok()?;
        let (a, b) = (map(l, t), map(r, b));
        (b.0 > a.0 && b.1 > a.1).then_some([a.0, a.1, b.0, b.1])
    });
    (!paths.is_empty()).then_some((paths, text))
}

/// Draws part of an ellipse in the shape's units; returns its end.
fn arc(out: &mut Path, c: (f64, f64), r: (f64, f64), from: f64, sweep: f64, joined: bool, map: &dyn Fn(f64, f64) -> (f32, f32)) -> (f64, f64) {
    let on = |a: f64| (c.0 + r.0 * a.cos(), c.1 + r.1 * a.sin());
    let p = on(from);
    let q = map(p.0, p.1);
    if joined && !out.is_empty() { out.line_to(q.0, q.1) } else { out.move_to(q.0, q.1) }
    let sweep = sweep.clamp(-10.0, 10.0);
    let n = (sweep.abs() / std::f64::consts::FRAC_PI_2).ceil().max(1.0);
    let (d, k) = (sweep / n, 4.0 / 3.0 * (sweep / n / 4.0).tan());
    for i in 0..n as usize {
        let (a, b) = (from + d * i as f64, from + d * (i + 1) as f64);
        let (p, q) = (on(a), on(b));
        let (x, y, z) = (map(p.0 - k * r.0 * a.sin(), p.1 + k * r.1 * a.cos()), map(q.0 + k * r.0 * b.sin(), q.1 - k * r.1 * b.cos()), map(q.0, q.1));
        out.curve_to(x.0, x.1, y.0, y.1, z.0, z.1);
    }
    on(from + sweep)
}

/// A list style that stands in the style of a shape.
pub fn own_list<'a>(chain: &[El<'a>]) -> Option<El<'a>> {
    inner(chain, "graphic-properties", "list-style").or_else(|| inner(chain, "paragraph-properties", "list-style"))
}

/// The style of the paragraphs of an outline at a depth: "X-outline1" has
/// "X-outline2" and so on beside it.
pub fn outline_style<'a>(o: &Odf<'a>, scope: Scope, style: &Style<'a>, depth: usize) -> Chain<'a> {
    if depth > 1 && style.class == "outline" {
        let base = style.chain.iter().filter_map(|s| s.attr("name")).find_map(|n| n.strip_suffix('1'));
        if let Some(b) = base {
            let name = format!("{b}{}", depth.min(9));
            let found = style.chain.iter().find_map(|s| s.attr("name").filter(|n| *n == name));
            if let Some(n) = found.or_else(|| o.names_of("presentation").find(|n| *n == name)) {
                return o.chain(scope, "presentation", n);
            }
        }
    }
    Rc::clone(&style.chain)
}
