//! Fields of forms, and annotations.

use super::stamps::color;
use super::{opt, File, Json, Kind, Op, Res, Run, Task, DROP};
use super::Effect::{Rewrites, Updates};
use crate::formats::{AnyDocument, Flow};
use crate::geom::{Matrix, Rect};
use crate::pdf::acrobat::{format_pdf_date, pdf_text, synthesize};
use crate::pdf::edit::{number, packed, Edit};
use crate::pdf::label::{self, shown};
use crate::pdf::object::{Dict, ObjRef, Object};
use crate::pdf::page::Page;
use crate::pdf::pages::numbers;
use crate::pdf::{flatten, forms};
use crate::text::page::escaped;

const PAGE: super::Opt = opt("page", Kind::Integer, "the page (1)");
const X: super::Opt = opt("x", Kind::Number, "points from the left of the page");
const Y: super::Opt = opt("y", Kind::Number, "points from the bottom of the page");
const WIDTH: super::Opt = opt("width", Kind::Number, "points");
const HEIGHT: super::Opt = opt("height", Kind::Number, "points");
const SIZE: super::Opt = opt("fontSize", Kind::Number, "points (12)");
const ALIGN: super::Opt = opt("align", Kind::Text, "left, center or right");

pub const OPS: &[Op] = &[
    Op { name: "flatten-form", help: "draws the fields of a form into the pages", effect: Rewrites, opts: &[DROP], run: Run::Each(flatten_form) },
    Op {
        name: "add-field",
        help: "adds fields to a form",
        effect: Updates,
        opts: &[
            opt("fields", Kind::List, "several at once: a list of objects with the options below"),
            opt("name", Kind::Text, "the name of the field"),
            opt("type", Kind::Text, "text, checkbox, radio, combo, list or signature"),
            PAGE,
            X,
            Y,
            WIDTH,
            HEIGHT,
            opt("value", Kind::Text, "what is in it"),
            opt("options", Kind::List, "of combo and list what can be chosen; of radio [{\"value\": \"A\", \"x\": 10, \"y\": 20}, …]"),
            SIZE,
            ALIGN,
            opt("editable", Kind::Flag, "of combo: something else can be written, too"),
            opt("tooltip", Kind::Text, "what viewers say about it"),
            opt("multiline", Kind::Flag, "text on several lines"),
            opt("maxLength", Kind::Integer, "of text"),
            opt("required", Kind::Flag, "it has to be filled"),
            opt("readOnly", Kind::Flag, "it cannot be changed"),
            opt("border", Kind::Flag, "with a line around it (true)"),
        ],
        run: Run::Each(add_field),
    },
    Op {
        name: "annotate",
        help: "adds text, shapes, drawings and stamps",
        effect: Updates,
        opts: &[
            opt("annotations", Kind::List, "several at once: a list of objects with the options below"),
            opt("type", Kind::Text, "FreeText, Square, Circle, Line, PolyLine, Polygon, Ink, Highlight, Underline, StrikeOut, Text, Stamp or Link"),
            PAGE,
            X,
            Y,
            WIDTH,
            HEIGHT,
            opt("text", Kind::Text, "the text, or a note to a shape"),
            opt("points", Kind::List, "of lines and drawings: [x, y, x, y, …], of Ink also a list of such lists"),
            opt("image", Kind::File, "of a Stamp: an image"),
            opt("name", Kind::Text, "of a Stamp: Approved, Draft, Confidential and the like"),
            opt("url", Kind::Text, "of a Link"),
            opt("color", Kind::Text, "#rrggbb of lines, or of text"),
            opt("fill", Kind::Text, "#rrggbb of the inside"),
            opt("lineWidth", Kind::Number, "points (1)"),
            opt("opacity", Kind::Number, "from 0 to 1"),
            opt("font", Kind::Text, "of FreeText: Helvetica, or the name of an installed one"),
            SIZE,
            ALIGN,
            opt("author", Kind::Text, "who says so"),
            opt("flatten", Kind::Flag, "draw it into the page"),
        ],
        run: Run::Each(annotate),
    },
];

/// The options of one of several things.
struct One<'a> {
    /// What messages call it.
    path: String,
    v: &'a Json,
}

impl One<'_> {
    fn text(&self, name: &str) -> Option<&str> {
        self.v.get(name).and_then(|v| v.as_str()).filter(|s| !s.is_empty())
    }
    fn number(&self, name: &str) -> Option<f32> {
        self.v.get(name).and_then(|v| v.as_num()).map(|v| v as f32)
    }
    fn flag(&self, name: &str, usual: bool) -> bool {
        self.v.get(name).and_then(|v| v.as_bool()).unwrap_or(usual)
    }
    fn fail<T>(&self, e: impl std::fmt::Display) -> Res<T> {
        Err(format!("{}{e}", self.path))
    }
    fn color(&self, name: &str) -> Res<Option<[u8; 3]>> {
        self.text(name).map(color).transpose().or_else(|e| self.fail(e))
    }
}

/// The things that an option lists, or the one that the others describe.
fn each<'a>(t: &'a Task, list: &str, op: &Op) -> Res<Vec<One<'a>>> {
    match t.options.get(list).and_then(|v| v.as_arr()) {
        None => Ok(vec![One { path: String::new(), v: t.options }]),
        Some([]) => Err(format!("\"{list}\" is empty")),
        Some(all) => all
            .iter()
            .enumerate()
            .map(|(i, v)| {
                let Json::Obj(given) = v else { return Err(format!("{list}[{i}] must be an object")) };
                match given.iter().find(|(k, _)| op.option(k).is_none() || k == list) {
                    Some((k, _)) => Err(format!("{list}[{i}]: unknown option \"{k}\"")),
                    None => Ok(One { path: format!("{list}[{i}]: "), v }),
                }
            })
            .collect(),
    }
}

/// A page, and how what lies on it as it is seen gets into its own space.
fn place(t: &Task, o: &One) -> Res<(usize, Page, Matrix)> {
    let n = o.number("page").unwrap_or(1.0);
    if n < 1.0 || n as usize > t.doc.page_count() {
        return o.fail(format!("there is no page {n}"));
    }
    let page = t.doc.page(n as usize - 1).map_err(|e| e.to_string())?;
    let back = shown(&page).invert().ok_or("an empty page")?;
    Ok((n as usize - 1, page, back))
}

/// The rectangle of the thing on the page as it is seen.
fn area(o: &One, usual: Option<(f32, f32)>) -> Res<Rect> {
    let get = |n: &str| o.number(n);
    let (w, h) = (get("width").or(usual.map(|u| u.0)), get("height").or(usual.map(|u| u.1)));
    match (get("x"), get("y"), w, h) {
        (Some(x), Some(y), Some(w), Some(h)) if w > 0.0 && h > 0.0 => Ok(Rect::new(x, y, x + w, y + h)),
        _ => o.fail("\"x\", \"y\", \"width\" and \"height\" are needed"),
    }
}

/// How something upright is turned on the page to be seen so.
fn turned(back: &Matrix) -> Matrix {
    let k = back.a.hypot(back.b).max(1e-6);
    Matrix::new((back.a / k).round(), (back.b / k).round(), (back.c / k).round(), (back.d / k).round(), 0.0, 0.0)
}

fn rect(r: &Rect) -> Object {
    numbers(&[r.x0, r.y0, r.x1, r.y1].map(|v| (v * 1000.0).round() / 1000.0))
}

/// Adds an annotation to a page.
fn put(e: &mut Edit, page: usize, d: Dict) -> Res<ObjRef> {
    let (id, mut p) = e.page(page).ok_or("the page cannot be changed")?;
    let mut d = d;
    d.set(b"P", Object::Ref(id));
    let r = e.add(Object::from(d));
    let mut all = e.resolve(p.get(b"Annots").unwrap_or(&Object::Null)).as_array().map(|a| a.to_vec()).unwrap_or_default();
    all.push(Object::Ref(r));
    p.set(b"Annots", Object::from(all));
    e.set(id, Object::from(p));
    Ok(r)
}

fn flatten_form(t: &Task) -> Res<Vec<File>> {
    let mut e = Edit::new(&t.doc);
    let all = forms::fields(&t.doc);
    flatten::fields(&mut e, &all);
    // A form without fields is none.
    let mut c = e.catalog();
    c.remove(b"AcroForm");
    let root = e.root();
    e.set(root, Object::from(c));
    t.rewritten(e)
}

// ---------------------------------------------------------------------------
// Fields

fn standard_font(name: &[u8]) -> Dict {
    let mut f = Dict::new();
    f.set(b"Type", Object::name(b"Font"));
    f.set(b"Subtype", Object::name(b"Type1"));
    f.set(b"BaseFont", Object::name(name));
    if name != b"ZapfDingbats" {
        f.set(b"Encoding", Object::name(b"WinAnsiEncoding"));
    }
    f
}

/// A form of some size with content of its own.
fn drawing(w: f32, h: f32, content: String, upright: &Matrix, font: Option<Dict>) -> Object {
    let mut d = Dict::new();
    d.set(b"Type", Object::name(b"XObject"));
    d.set(b"Subtype", Object::name(b"Form"));
    d.set(b"BBox", numbers(&[0.0, 0.0, w, h]));
    if (upright.a, upright.b) != (1.0, 0.0) {
        d.set(b"Matrix", numbers(&[upright.a, upright.b, upright.c, upright.d, 0.0, 0.0]));
    }
    let mut res = Dict::new();
    if let Some(f) = font {
        let mut all = Dict::new();
        all.set(b"F", Object::from(f));
        res.set(b"Font", Object::from(all));
    }
    d.set(b"Resources", Object::from(res));
    packed(d, content.into_bytes())
}

const RADIO: i64 = 1 << 15;
const COMBO: i64 = 1 << 17;

fn add_field(t: &Task) -> Res<Vec<File>> {
    let op = super::find("add-field").ok_or("")?;
    let mut e = Edit::new(&t.doc);
    let mut names: Vec<String> = forms::fields(&t.doc).into_iter().map(|f| f.name).collect();
    let mut catalog = e.catalog();
    let (form_at, mut form) = e.sub(&catalog, b"AcroForm");
    // Fonts that the fields name.
    let (dr_at, mut dr) = e.sub(&form, b"DR");
    let (fonts_at, mut fonts) = e.sub(&dr, b"Font");
    for (k, f) in [(&b"Helv"[..], &b"Helvetica"[..]), (b"ZaDb", b"ZapfDingbats")] {
        if !fonts.contains(k) {
            let r = e.add(Object::from(standard_font(f)));
            fonts.set(k, Object::Ref(r));
        }
    }
    e.put(&mut dr, b"Font", fonts_at, fonts);
    e.put(&mut form, b"DR", dr_at, dr);
    if !form.contains(b"DA") {
        form.set(b"DA", Object::string(b"/Helv 0 Tf 0 g"));
    }
    let mut list = e.resolve(form.get(b"Fields").unwrap_or(&Object::Null)).as_array().map(|a| a.to_vec()).unwrap_or_default();
    for o in each(t, "fields", op)? {
        let Some(name) = o.text("name").map(|n| n.to_string()) else { return o.fail("\"name\" is required") };
        if name.contains('.') || names.contains(&name) {
            return o.fail(format!("\"{name}\" cannot be the name of a new field"));
        }
        let kind = o.text("type").unwrap_or("text").to_string();
        let (page, _, back) = place(t, &o)?;
        let size = o.number("fontSize").unwrap_or(12.0);
        let up = turned(&back);
        let border = o.flag("border", true);
        let mut d = Dict::new();
        d.set(b"Type", Object::name(b"Annot"));
        d.set(b"Subtype", Object::name(b"Widget"));
        d.set(b"T", pdf_text(&name));
        d.set(b"F", Object::Int(4));
        let hint = o.text("tooltip").map(pdf_text);
        if let Some(h) = &hint {
            d.set(b"TU", h.clone());
        }
        let mut mk = Dict::new();
        if border {
            mk.set(b"BC", numbers(&[0.5]));
        }
        let mut flags = o.flag("readOnly", false) as i64 | (o.flag("required", false) as i64) << 1;
        let value = o.text("value").unwrap_or("").to_string();
        let frame = |w: f32, h: f32| if border { format!("0.5 G 0.5 0.5 {} {} re S ", number(w - 1.0), number(h - 1.0)) } else { String::new() };
        match kind.as_str() {
            "text" | "combo" | "list" => {
                let r = area(&o, Some((200.0, if o.flag("multiline", false) { 60.0 } else { 20.0 })))?;
                d.set(b"FT", Object::name(if kind == "text" { b"Tx" } else { b"Ch" }));
                d.set(b"DA", Object::string(format!("/Helv {} Tf 0 g", number(size)).as_bytes()));
                d.set(b"Q", Object::Int(match o.text("align").unwrap_or("left") {
                    "left" => 0,
                    "center" => 1,
                    "right" => 2,
                    a => return o.fail(format!("\"align\" must be left, center or right, got \"{a}\"")),
                }));
                if kind == "text" {
                    flags |= (o.flag("multiline", false) as i64) << 12;
                    if let Some(m) = o.number("maxLength") {
                        d.set(b"MaxLen", Object::Int(m as i64));
                    }
                } else {
                    let options: Vec<Object> = o.v.get("options").and_then(|v| v.as_arr()).into_iter().flatten().filter_map(|v| v.as_str()).map(pdf_text).collect();
                    if options.is_empty() {
                        return o.fail("\"options\" are needed");
                    }
                    d.set(b"Opt", Object::from(options));
                    flags |= if kind == "combo" { COMBO | (o.flag("editable", false) as i64) << 18 } else { 0 };
                }
                if !value.is_empty() {
                    d.set(b"V", pdf_text(&value));
                    d.set(b"DV", pdf_text(&value));
                }
                if !mk.is_empty() {
                    d.set(b"MK", Object::from(mk));
                }
                d.set(b"Ff", Object::Int(flags));
                d.set(b"Rect", rect(&Rect::new(0.0, 0.0, r.width(), r.height())));
                let look = forms::text_appearance(&t.doc, &d, &d, &form, &value).ok_or("the field cannot be drawn")?;
                let look = if (up.a, up.b) == (1.0, 0.0) { look } else { label::framed(look, &Matrix::IDENTITY, r.width(), r.height(), &up) };
                let look = e.add_nested(look);
                let mut ap = Dict::new();
                ap.set(b"N", Object::Ref(look));
                d.set(b"AP", Object::from(ap));
                d.set(b"Rect", rect(&back.transform_rect(&r)));
                list.push(Object::Ref(put(&mut e, page, d)?));
            }
            "checkbox" | "radio" => {
                // The on state of each widget, and where it is.
                let mut spots: Vec<(String, Rect)> = Vec::new();
                if kind == "checkbox" {
                    spots.push((if value.is_empty() || value == "Off" { "Yes".into() } else { value.clone() }, area(&o, Some((14.0, 14.0)))?));
                } else {
                    for v in o.v.get("options").and_then(|v| v.as_arr()).into_iter().flatten() {
                        let p = One { path: o.path.clone(), v };
                        let Some(state) = p.text("value") else { return o.fail("each of \"options\" of radio needs a \"value\"") };
                        let side = (o.number("width").unwrap_or(14.0), o.number("height").unwrap_or(14.0));
                        spots.push((state.to_string(), area(&p, Some(side))?));
                    }
                    if spots.is_empty() {
                        return o.fail("\"options\" are needed");
                    }
                }
                let on = if value.is_empty() { "Off".to_string() } else { value.clone() };
                let state = |s: &str| Object::name(s.as_bytes());
                let mut parent = Dict::new();
                parent.set(b"FT", Object::name(b"Btn"));
                parent.set(b"T", pdf_text(&name));
                if let Some(h) = &hint {
                    parent.set(b"TU", h.clone());
                }
                parent.set(b"V", state(&on));
                parent.set(b"DV", state(&on));
                if kind == "radio" {
                    flags |= RADIO | 1 << 14;
                }
                parent.set(b"Ff", Object::Int(flags));
                let above = (kind == "radio").then(|| e.alloc());
                let mut kids = Vec::new();
                for (s, r) in spots {
                    let (w, h) = (r.width(), r.height());
                    let k = w.min(h);
                    // A check mark or a disk of the font for such signs.
                    let (sign, sw) = if kind == "radio" { ("l", 0.791) } else { ("4", 0.846) };
                    let f = k * 0.8;
                    let mark = format!("BT 0 g /F {} Tf {} {} Td ({sign}) Tj ET", number(f), number((w - f * sw) / 2.0), number((h - f * 0.7) / 2.0));
                    let around = if kind == "radio" && border { circle(w / 2.0, h / 2.0, k / 2.0 - 0.5) } else { frame(w, h) };
                    let mut states = Dict::new();
                    for (n, c) in [(s.as_str(), format!("{around}{mark}")), ("Off", around.clone())] {
                        let look = e.add_nested(drawing(w, h, c, &up, Some(standard_font(b"ZapfDingbats"))));
                        states.set(n.as_bytes(), Object::Ref(look));
                    }
                    let mut ap = Dict::new();
                    ap.set(b"N", Object::from(states));
                    let mut wd = if above.is_some() { Dict::new() } else { parent.clone() };
                    wd.set(b"Type", Object::name(b"Annot"));
                    wd.set(b"Subtype", Object::name(b"Widget"));
                    wd.set(b"F", Object::Int(4));
                    wd.set(b"Rect", rect(&back.transform_rect(&r)));
                    wd.set(b"AP", Object::from(ap));
                    wd.set(b"AS", state(if s == on { &s } else { "Off" }));
                    let mut mk = mk.clone();
                    mk.set(b"CA", Object::string(sign.as_bytes()));
                    wd.set(b"MK", Object::from(mk));
                    wd.set(b"DA", Object::string(b"/ZaDb 0 Tf 0 g"));
                    if let Some(p) = above {
                        wd.set(b"Parent", Object::Ref(p));
                    }
                    kids.push(Object::Ref(put(&mut e, page, wd)?));
                }
                match above {
                    Some(p) => {
                        parent.set(b"Kids", Object::from(kids));
                        e.set(p, Object::from(parent));
                        list.push(Object::Ref(p));
                    }
                    None => list.extend(kids),
                }
            }
            "signature" => {
                let r = area(&o, Some((180.0, 50.0)))?;
                d.set(b"FT", Object::name(b"Sig"));
                d.set(b"Ff", Object::Int(flags));
                if !mk.is_empty() {
                    d.set(b"MK", Object::from(mk));
                }
                let look = e.add_nested(drawing(r.width(), r.height(), frame(r.width(), r.height()), &up, None));
                let mut ap = Dict::new();
                ap.set(b"N", Object::Ref(look));
                d.set(b"AP", Object::from(ap));
                d.set(b"Rect", rect(&back.transform_rect(&r)));
                list.push(Object::Ref(put(&mut e, page, d)?));
            }
            k => return o.fail(format!("\"type\" must be text, checkbox, radio, combo, list or signature, got \"{k}\"")),
        }
        names.push(name);
    }
    form.set(b"Fields", Object::from(list));
    e.put(&mut catalog, b"AcroForm", form_at, form);
    let root = e.root();
    e.set(root, Object::from(catalog));
    t.updated(e)
}

fn circle(x: f32, y: f32, r: f32) -> String {
    let k = r * 0.5523;
    let p = |a: f32, b: f32| format!("{} {}", number(x + a), number(y + b));
    format!(
        "0.5 G {} m {} {} {} c {} {} {} c {} {} {} c {} {} {} c S ",
        p(r, 0.0), p(r, k), p(k, r), p(0.0, r), p(-k, r), p(-r, k), p(-r, 0.0), p(-r, -k), p(-k, -r), p(0.0, -r), p(k, -r), p(r, -k), p(r, 0.0)
    )
}

// ---------------------------------------------------------------------------
// Annotations

/// Lists of points: one of numbers, of pairs, or of either.
fn strokes(v: &Json) -> Option<Vec<Vec<f32>>> {
    let list = v.as_arr()?;
    let flat = |a: &[Json]| -> Option<Vec<f32>> { a.iter().map(|n| n.as_num().map(|n| n as f32)).collect() };
    if let Some(one) = flat(list) {
        return Some(vec![one]);
    }
    let parts: Vec<&[Json]> = list.iter().map(|p| p.as_arr()).collect::<Option<_>>()?;
    if parts.iter().all(|p| p.len() == 2 && p[0].as_num().is_some()) {
        return Some(vec![parts.iter().filter_map(|p| flat(p)).flatten().collect()]);
    }
    list.iter().map(|p| strokes(p).map(|s| s.concat())).collect()
}

fn annotate(t: &Task) -> Res<Vec<File>> {
    let op = super::find("annotate").ok_or("")?;
    let mut e = Edit::new(&t.doc);
    let now = pdf_text(&format_pdf_date(crate::js::date::now_ms()));
    let unit = |c: [u8; 3]| numbers(&c.map(|v| (v as f32 / 255.0 * 1000.0).round() / 1000.0));
    for (i, o) in each(t, "annotations", op)?.into_iter().enumerate() {
        let Some(kind) = o.text("type").map(|k| k.to_string()) else { return o.fail("\"type\" is required") };
        let (page, _, back) = place(t, &o)?;
        let up = turned(&back);
        let mut d = Dict::new();
        d.set(b"Type", Object::name(b"Annot"));
        d.set(b"Subtype", Object::name(kind.as_bytes()));
        d.set(b"F", Object::Int(4));
        d.set(b"M", now.clone());
        d.set(b"NM", pdf_text(&format!("mucraft-{:x}-{i}", crate::js::date::now_ms() as u64)));
        if let Some(s) = o.text("text") {
            d.set(b"Contents", pdf_text(s));
        }
        if let Some(a) = o.text("author") {
            d.set(b"T", pdf_text(a));
        }
        let (stroke, fill) = (o.color("color")?, o.color("fill")?);
        let width = o.number("lineWidth").unwrap_or(1.0).max(0.0);
        let mut bs = Dict::new();
        bs.set(b"W", Object::Real(width as f64));
        bs.set(b"S", Object::name(b"S"));
        let opacity = o.number("opacity").filter(|v| *v > 0.0).unwrap_or(1.0);
        if !(0.0..=1.0).contains(&opacity) {
            return o.fail("\"opacity\" must be from 0 to 1");
        }
        if opacity < 1.0 {
            d.set(b"CA", Object::Real(opacity as f64));
        }
        let mut look = None;
        match kind.as_str() {
            "Square" | "Circle" => {
                d.set(b"Rect", rect(&back.transform_rect(&area(&o, None)?)));
                d.set(b"C", unit(stroke.unwrap_or([255, 0, 0])));
                if let Some(f) = fill {
                    d.set(b"IC", unit(f));
                }
                d.set(b"BS", Object::from(bs));
            }
            "Line" | "PolyLine" | "Polygon" | "Ink" => {
                let Some(all) = o.v.get("points").and_then(strokes).filter(|s| s.iter().all(|s| s.len() >= 4 && s.len() % 2 == 0)) else { return o.fail("\"points\" are needed: [x, y, x, y, …]") };
                let all: Vec<Object> = all.iter().map(|s| numbers(&s.chunks_exact(2).flat_map(|p| { let (x, y) = back.transform_xy(p[0], p[1]); [x, y] }).map(|v| (v * 1000.0).round() / 1000.0).collect::<Vec<_>>())).collect();
                match kind.as_str() {
                    "Ink" => d.set(b"InkList", Object::from(all)),
                    "Line" => d.set(b"L", Object::from(all[0].as_array().unwrap_or(&[])[..4].to_vec())),
                    _ => d.set(b"Vertices", all[0].clone()),
                }
                d.set(b"Rect", numbers(&[0.0; 4]));
                d.set(b"C", unit(stroke.unwrap_or([255, 0, 0])));
                if let Some(f) = fill {
                    d.set(b"IC", unit(f));
                }
                d.set(b"BS", Object::from(bs));
            }
            "Highlight" | "Underline" | "StrikeOut" | "Squiggly" => {
                let r = area(&o, None)?;
                let q: Vec<f32> = [(r.x0, r.y1), (r.x1, r.y1), (r.x0, r.y0), (r.x1, r.y0)].iter().flat_map(|p| { let (x, y) = back.transform_xy(p.0, p.1); [x, y] }).collect();
                d.set(b"QuadPoints", numbers(&q));
                d.set(b"Rect", rect(&back.transform_rect(&r)));
                d.set(b"C", unit(stroke.unwrap_or(if kind == "Highlight" { [255, 255, 0] } else { [255, 0, 0] })));
            }
            "Text" => {
                d.set(b"Rect", rect(&back.transform_rect(&area(&o, Some((20.0, 20.0)))?)));
                d.set(b"C", unit(stroke.unwrap_or([255, 255, 0])));
                d.set(b"Name", Object::name(b"Note"));
            }
            "Link" => {
                let Some(url) = o.text("url") else { return o.fail("\"url\" is needed") };
                let mut a = Dict::new();
                a.set(b"S", Object::name(b"URI"));
                a.set(b"URI", Object::string(url.as_bytes()));
                d.set(b"A", Object::from(a));
                d.set(b"Border", numbers(&[0.0; 3]));
                d.set(b"Rect", rect(&back.transform_rect(&area(&o, None)?)));
            }
            "FreeText" => {
                let r = area(&o, None)?;
                let Some(text) = o.text("text") else { return o.fail("\"text\" is needed") };
                let size = o.number("fontSize").unwrap_or(12.0);
                let c = stroke.unwrap_or([0; 3]);
                let q = match o.text("align").unwrap_or("left") {
                    "left" => 0,
                    "center" => 1,
                    "right" => 2,
                    a => return o.fail(format!("\"align\" must be left, center or right, got \"{a}\"")),
                };
                d.set(b"DA", Object::string(format!("/Helv {} Tf {} rg", number(size), c.map(|v| number((v as f32 / 255.0 * 1000.0).round() / 1000.0)).join(" ")).as_bytes()));
                d.set(b"Q", Object::Int(q));
                if let Some(f) = fill {
                    d.set(b"C", unit(f));
                }
                let line = o.number("lineWidth").unwrap_or(0.0).max(0.0);
                bs.set(b"W", Object::Real(line as f64));
                d.set(b"BS", Object::from(bs));
                d.set(b"Rect", rect(&back.transform_rect(&r)));
                look = Some(framed_text(text, &r, size, o.text("font").unwrap_or("Helvetica"), ["left", "center", "right"][q as usize], c, fill, line, &up)?);
            }
            "Stamp" => {
                let r = area(&o, None)?;
                d.set(b"Rect", rect(&back.transform_rect(&r)));
                if o.text("image").is_some() {
                    let f = super::asset(t.files, "image", o.text("image").unwrap_or(""))?;
                    let doc = label::document(f.data.clone(), &f.name)?;
                    let p = doc.page(0).map_err(|e| e.to_string())?;
                    let (w, h) = p.size();
                    let k = (r.width() / w.max(0.01)).min(r.height() / h.max(0.01));
                    let to = shown(&p).concat(&Matrix::new(k, 0.0, 0.0, k, (r.width() - k * w) / 2.0, (r.height() - k * h) / 2.0));
                    look = Some(label::framed(label::nested(&p), &to, r.width(), r.height(), &up));
                } else {
                    d.set(b"Name", Object::name(o.text("name").unwrap_or("Draft").as_bytes()));
                    d.set(b"C", unit(stroke.unwrap_or([204, 26, 26])));
                }
            }
            k => return o.fail(format!("there is no annotation \"{k}\"")),
        }
        if look.is_none() && kind != "Link" {
            look = synthesize(&mut d);
        }
        let flat = o.flag("flatten", false);
        if let Some(look) = look {
            let form = e.add_nested(look);
            if flat {
                burn(&mut e, page, &d, form, if matches!(kind.as_str(), "FreeText" | "Stamp") { opacity } else { 1.0 });
                continue;
            }
            let mut ap = Dict::new();
            ap.set(b"N", Object::Ref(form));
            d.set(b"AP", Object::from(ap));
        }
        put(&mut e, page, d)?;
    }
    t.updated(e)
}

/// Draws what an annotation would show into the page.
fn burn(e: &mut Edit, page: usize, d: &Dict, form: ObjRef, opacity: f32) {
    let Some(r) = d.get(b"Rect").and_then(|r| e.doc.rect(r)) else { return };
    let Some(s) = e.get(form).as_stream().cloned() else { return };
    let bbox = s.dict.get(b"BBox").and_then(|b| e.doc.rect(b)).unwrap_or(r);
    let own = s.dict.get(b"Matrix").and_then(|m| m.to_f32_array::<6>()).map(Matrix::from_array).unwrap_or_default();
    let at = own.transform_rect(&bbox);
    let (sx, sy) = (r.width() / at.width().max(1e-6), r.height() / at.height().max(1e-6));
    let m = Matrix::new(sx, 0.0, 0.0, sy, r.x0 - at.x0 * sx, r.y0 - at.y0 * sy);
    let mut things = vec![(&b"XObject"[..], Object::Ref(form))];
    if opacity < 1.0 {
        let mut g = Dict::new();
        g.set(b"ca", Object::Real(opacity as f64));
        g.set(b"CA", Object::Real(opacity as f64));
        things.push((b"ExtGState", Object::Ref(e.add(Object::from(g)))));
    }
    e.draw(page, false, &things, |n| format!("q {}{} cm /{} Do Q\n", n.get(1).map_or(String::new(), |g| format!("/{g} gs ")), crate::pdf::edit::matrix(&m), n[0]));
}

/// Text that is broken into lines within a box, in any script.
#[allow(clippy::too_many_arguments)]
fn framed_text(text: &str, r: &Rect, size: f32, font: &str, align: &str, c: [u8; 3], fill: Option<[u8; 3]>, line: f32, up: &Matrix) -> Res<Object> {
    let (w, h) = (r.width(), r.height());
    let css = |c: [u8; 3]| format!("rgb({},{},{})", c[0], c[1], c[2]);
    let pad = 2.0 + line;
    let html = format!(
        "<!doctype html><meta charset=utf-8><style>* {{ margin: 0 }} div {{ position: absolute; left: 0; top: 0; box-sizing: border-box; width: {w}pt; height: {h}pt; padding: {pad}pt; overflow: hidden; \
         font: {size}pt/1.2 '{}', Helvetica, Arial, sans-serif; text-align: {align}; color: {}; white-space: pre-wrap; overflow-wrap: anywhere; {} border: {line}pt solid {} }}</style><div>{}</div>",
        font.replace(['\'', '\\', '<', '&', ';', '}'], ""),
        css(c),
        fill.map_or(String::new(), |f| format!("background: {};", css(f))),
        css(c),
        escaped(text)
    );
    let flow = Flow { size: Some((w.max(3.0), h.max(3.0))), margin: [Some(0.0); 4], ..Flow::default() };
    let doc = AnyDocument::from_shared_in(html.into_bytes().into(), "html", None, &flow).map_err(|e| e.to_string())?;
    let doc = label::made(&doc)?;
    let p = doc.page(0).map_err(|e| e.to_string())?;
    Ok(label::framed(label::nested(&p), &shown(&p), w, h, up))
}

#[cfg(test)]
mod tests {
    use super::super::tests::{one, sample};
    use super::super::{run, Stage};
    use super::*;
    use crate::pdf::document::Document;
    use crate::render::{render_page, RenderOptions};

    fn open(f: &File) -> Document {
        Document::from_shared(f.data.clone()).unwrap()
    }

    fn list(s: &str) -> Json {
        Json::parse(s).unwrap()
    }

    /// How many pixels look like this within a part of a page, in points
    /// from the upper left.
    fn count(d: &Document, r: [f32; 4], like: impl Fn(&[u8]) -> bool) -> usize {
        let p = render_page(&d.page(0).unwrap(), &RenderOptions { zoom: 2.0, ..Default::default() }).unwrap();
        let rgb = p.to_rgb();
        let r = r.map(|v| (v * 2.0) as usize);
        (r[1]..r[3]).flat_map(|y| (r[0]..r[2]).map(move |x| (x, y))).filter(|(x, y)| like(&rgb[(y * p.w as usize + x) * 3..][..3])).count()
    }

    fn dark(c: &[u8]) -> bool {
        c.iter().all(|v| *v < 120)
    }

    #[test]
    fn fields_added_filled_and_drawn() {
        let fields = r#"[{"name":"who","x":10,"y":150,"width":80,"value":"Абдулла"},{"name":"ok","type":"checkbox","x":10,"y":120,"value":"Yes"},
            {"name":"size","type":"radio","value":"L","options":[{"value":"S","x":40,"y":120},{"value":"L","x":60,"y":120}]},
            {"name":"color","type":"combo","options":["Red","Green"],"value":"Green","x":10,"y":90,"width":60},{"name":"sign","type":"signature","x":10,"y":40,"width":60,"height":20}]"#;
        for turn in [0, 90] {
            let base = one(Stage::new("rotate").with("angle", turn), &sample(1, ""));
            let base = if turn == 90 { one(Stage::new("crop").with("margins", Json::Arr(vec![Json::Num(0.0)])), &base.data) } else { base };
            if turn == 90 {
                // Seen 200 wide and 100 high there is less room.
                let f = one(Stage::new("add-field").with("name", "who").with("x", 100).with("y", 60).with("value", "Turned"), &base.data);
                assert!(count(&open(&f), [100.0, 20.0, 200.0, 40.0], dark) > 40);
                continue;
            }
            let f = one(Stage::new("add-field").with("fields", list(fields)), &base.data);
            let d = open(&f);
            let all = forms::fields(&d);
            let of = |n: &str| all.iter().find(|f| f.name == n).unwrap();
            assert_eq!((of("who").value.as_str(), of("ok").value.as_str(), of("size").value.as_str(), of("color").value.as_str(), of("sign").kind.as_str()), ("Абдулла", "Yes", "L", "Green", "Sig"));
            assert_eq!((of("size").options.clone(), of("color").options.len(), of("size").widgets.len()), (vec!["S".to_string(), "L".into()], 2, 2));
            // Page 200 high: what is seen of each.
            let (who, ok, s, l) = ([12.0, 32.0, 88.0, 48.0], [12.0, 68.0, 22.0, 78.0], [43.0, 69.0, 51.0, 77.0], [63.0, 69.0, 71.0, 77.0]);
            assert!(count(&d, who, dark) > 60 && count(&d, ok, dark) > 40 && count(&d, s, dark) == 0 && count(&d, l, dark) > 40);
            // Filled again, and drawn into the page.
            let filled = forms::fill(&d, &[("who".into(), "Ҳасан".into()), ("size".into(), "S".into())], crate::pdf::writer::SaveMode::Incremental).unwrap();
            let flat = one(Stage::new("flatten-form"), &filled);
            let d = open(&flat);
            assert!(forms::fields(&d).is_empty() && !d.catalog().contains(b"AcroForm"));
            assert!(crate::text::extract_text(&d.page(0).unwrap()).contains("Ҳасан"));
            assert!(count(&d, who, dark) > 40 && count(&d, s, dark) > 40 && count(&d, l, dark) == 0);
        }
        for bad in [r#"[{"x":1}]"#, r#"[{"name":"field0","x":1,"y":1}]"#, r#"[{"name":"a","type":"combo","x":1,"y":1}]"#, r#"[{"name":"a","x":1,"y":1,"z":1}]"#] {
            assert!(run(&[Stage::new("add-field").with("fields", list(bad))], &[File::new("a.pdf", sample(1, ""))]).is_err(), "{bad}");
        }
    }

    #[test]
    fn annotations_and_what_they_look_like() {
        let all = r##"[{"type":"FreeText","x":10,"y":150,"width":80,"height":30,"text":"Салом дунё, a text that is long","fontSize":10,"color":"#0000ff","fill":"#ffff00"},
            {"type":"Square","x":10,"y":110,"width":30,"height":20,"color":"#ff0000","fill":"#00ff00","lineWidth":2},
            {"type":"Ink","points":[[50,110,60,130,70,110],[75,110,85,130]],"color":"#ff0000","lineWidth":3},
            {"type":"Stamp","image":"red.png","x":10,"y":60,"width":40,"height":20},{"type":"Highlight","x":55,"y":60,"width":30,"height":10},
            {"type":"Link","url":"https://example.com/","x":1,"y":1,"width":5,"height":5}]"##;
        let red = crate::codec::png::encode_png(4, 2, 3, &[255, 0, 0].repeat(8), 6);
        let files = |stage: Stage| run(&[stage], &[File::new("a.pdf", sample(1, "")), File::new("red.png", red.clone())]).unwrap().remove(0);
        for flat in [false, true] {
            let mut l = list(all);
            if let Json::Arr(a) = &mut l {
                a.iter_mut().for_each(|o| o.set("flatten", Json::Bool(flat)));
            }
            let d = open(&files(Stage::new("annotate").with("annotations", l).with("image", "red.png")));
            assert_eq!(d.page(0).unwrap().annotations().len(), if flat { 2 } else { 7 });
            assert!(count(&d, [10.0, 20.0, 90.0, 50.0], |c| c[2] > 180 && c[0] < 90 && c[1] < 90) > 60, "text");
            assert!(count(&d, [10.0, 20.0, 90.0, 50.0], |c| c == [255, 255, 0]) > 3000, "behind the text");
            assert!(count(&d, [14.0, 74.0, 36.0, 86.0], |c| c == [0, 255, 0]) > 900, "square");
            assert!(count(&d, [48.0, 68.0, 88.0, 92.0], |c| c == [255, 0, 0]) > 300, "ink");
            assert!(count(&d, [12.0, 122.0, 48.0, 138.0], |c| c == [255, 0, 0]) > 2000, "image");
            assert!(count(&d, [56.0, 131.0, 84.0, 139.0], |c| c == [255, 255, 0]) > 700, "marker");
        }
        assert!(run(&[Stage::new("annotate").with("type", "Blob")], &[File::new("a.pdf", sample(1, ""))]).unwrap_err().contains("Blob"));
    }
}
