//! How elements look and where they are, as their scripts ask.

use super::bind::id_of;
use super::dom::{Id, Space, What, NONE};
use super::{arg, Page};
use crate::ecma::{Interp, ObjRc, Str, Value};
use crate::formats::web::css::{self, Tok};
use crate::formats::web::style::*;
use crate::formats::web::value::{Len, Size};
use crate::formats::web::{self, Places};
use crate::formats::xml::{self, Element};
use crate::geom::{Matrix, Rect};
use std::rc::Rc;

/// The size of a picture in a file, in pixels.
pub fn picture_size(d: &[u8]) -> Option<(f32, f32)> {
    let head = &d[..d.len().min(1024)];
    if head.windows(4).any(|w| w == b"<svg") {
        let e = xml::parse(&xml::decode_text(d))?;
        let e = if e.tag() == "svg" { e } else { e.find("svg")?.clone() };
        let n = |a: &str| e.attr(a).and_then(|v| v.trim().trim_end_matches("px").parse::<f32>().ok());
        let view: Vec<f32> = e.attr("viewBox").map(|v| v.split([' ', ',']).filter_map(|n| n.parse().ok()).collect()).unwrap_or_default();
        let ratio = if let [_, _, w, h] = view[..] { w / h.max(1e-3) } else { 2.0 };
        return Some(match (n("width"), n("height")) {
            (Some(w), Some(h)) => (w, h),
            (Some(w), None) => (w, w / ratio),
            (None, Some(h)) => (h * ratio, h),
            _ => if let [_, _, w, h] = view[..] { (w, h) } else { (300.0, 150.0) },
        });
    }
    crate::formats::image_doc::decode_image_file(d).map(|i| (i.w as f32, i.h as f32))
}

/// What `console` was told, as one line.
pub fn told(it: &mut Interp, a: &[Value]) -> String {
    let mut out = Vec::new();
    let mut a = a.iter();
    if let Some(Value::Str(s)) = a.clone().next().filter(|v| matches!(v, Value::Str(s) if s.contains('%'))) {
        a.next();
        let mut t = String::new();
        let mut c = s.chars().peekable();
        while let Some(x) = c.next() {
            match (x, c.peek()) {
                ('%', Some('s' | 'd' | 'i' | 'f' | 'o' | 'O')) => {
                    c.next();
                    t += &a.next().map(|v| show(it, v, 0)).unwrap_or_default();
                }
                ('%', Some('c')) => {
                    c.next();
                    a.next();
                }
                ('%', Some('%')) => {
                    c.next();
                    t.push('%');
                }
                _ => t.push(x),
            }
        }
        out.push(t);
    }
    out.extend(a.map(|v| show(it, v, 0)));
    out.join(" ")
}

fn show(it: &mut Interp, v: &Value, depth: u32) -> String {
    let Some(o) = v.as_obj().cloned() else {
        return match v {
            Value::Str(s) if depth > 0 => format!("{:?}", &**s),
            v => v.to_str(),
        };
    };
    enum Is {
        Error,
        List(Vec<Value>),
        Function,
        Node,
        Other,
    }
    let is = match &o.borrow().kind {
        crate::ecma::Kind::Error => Is::Error,
        crate::ecma::Kind::Array(l) => Is::List(l.iter().take(100).cloned().collect()),
        crate::ecma::Kind::Func(_) | crate::ecma::Kind::Native(_) => Is::Function,
        _ => id_of(v).map_or(Is::Other, |_| Is::Node),
    };
    match is {
        Is::Error => it.describe(v),
        Is::List(l) if depth < 3 => format!("[{}]", l.iter().map(|v| show(it, v, depth + 1)).collect::<Vec<_>>().join(", ")),
        Is::Function => "function".into(),
        Is::Node => it.to_text(v).map(|s| s.to_string()).unwrap_or_default(),
        _ if depth < 3 => {
            let Ok(keys) = it.listed(&o) else { return "[object]".into() };
            let mut l = Vec::new();
            for k in keys.into_iter().take(50) {
                let x = it.get(v, k).unwrap_or_default();
                l.push(format!("{}: {}", k.text(), show(it, &x, depth + 1)));
            }
            format!("{{{}}}", l.join(", "))
        }
        _ => "…".into(),
    }
}

/// The declarations of a `style` attribute as they are written: name,
/// value, whether it is important.
fn written(s: &str) -> Vec<(String, String, bool)> {
    css::parts(s, ';').into_iter().filter_map(|d| {
        let (n, v) = d.split_once(':')?;
        let n = n.trim();
        let n = if n.starts_with("--") { n.to_string() } else { n.to_ascii_lowercase() };
        let v = v.trim();
        let (v, important) = match v.rsplit_once('!') {
            Some((a, b)) if b.trim().eq_ignore_ascii_case("important") => (a.trim_end(), true),
            _ => (v, false),
        };
        (!n.is_empty() && !v.is_empty()).then(|| (n, v.to_string(), important))
    }).collect()
}

fn joined(l: &[(String, String, bool)]) -> String {
    l.iter().map(|(n, v, i)| format!("{n}: {v}{};", if *i { " !important" } else { "" })).collect::<Vec<_>>().join(" ")
}

fn px(v: f32) -> String {
    let v = (v as f64 * 1e4).round() / 1e4;
    format!("{v}px")
}

fn color(c: [u8; 4]) -> String {
    match c[3] {
        255 => format!("rgb({}, {}, {})", c[0], c[1], c[2]),
        a => {
            let a = (a as f64 / 255.0 * 1000.0).round() / 1000.0;
            format!("rgba({}, {}, {}, {a})", c[0], c[1], c[2])
        }
    }
}

fn len(l: &Len, base: f32) -> String {
    match l {
        Len::Pct(p) => format!("{}%", (*p as f64 * 1e6).round() / 1e4),
        l => px(l.of(base)),
    }
}

fn size(s: &Size, none: &str) -> String {
    match s {
        Size::Auto => none.into(),
        Size::Len(l) => len(l, 0.0),
        Size::Min => "min-content".into(),
        Size::Max => "max-content".into(),
        Size::Fit(_) => "fit-content".into(),
    }
}

/// Tokens as text.
fn write(t: &[Tok]) -> String {
    let mut out = String::new();
    for (i, t) in t.iter().enumerate() {
        let s = match t {
            Tok::Ident(s) => s.to_string(),
            Tok::Hash(s) => format!("#{s}"),
            Tok::Str(s) => format!("\"{s}\""),
            Tok::Url(s) => format!("url(\"{s}\")"),
            Tok::Num(v) => format!("{v}"),
            Tok::Pct(v) => format!("{}%", if v.abs() <= 1.0 { v * 100.0 } else { *v }),
            Tok::Dim(v, u) => format!("{v}{}", match u {
                css::Unit::Deg => "deg".to_string(),
                css::Unit::Other => String::new(),
                u => format!("{u:?}").to_lowercase(),
            }),
            Tok::Func(n, a) => format!("{n}({})", write(a)),
            Tok::Comma => ",".into(),
            Tok::Slash => "/".into(),
            Tok::Delim(c) => c.to_string(),
        };
        if i > 0 && !matches!(t, Tok::Comma) {
            out.push(' ');
        }
        out += &s;
    }
    out
}

fn put(p: Put, usual: &str) -> String {
    match p {
        Put::Auto => usual,
        Put::Normal => "normal",
        Put::Stretch => "stretch",
        Put::Start => "flex-start",
        Put::End => "flex-end",
        Put::Center => "center",
        Put::Baseline => "baseline",
        Put::LastBaseline => "last baseline",
        Put::Between => "space-between",
        Put::Around => "space-around",
        Put::Evenly => "space-evenly",
        Put::Left => "left",
        Put::Right => "right",
    }
    .into()
}

fn display(d: Display) -> &'static str {
    match d {
        Display::None => "none",
        Display::Contents => "contents",
        Display::Block => "block",
        Display::FlowRoot => "flow-root",
        Display::ListItem => "list-item",
        Display::Inline => "inline",
        Display::InlineBlock => "inline-block",
        Display::Flex => "flex",
        Display::InlineFlex => "inline-flex",
        Display::Grid => "grid",
        Display::InlineGrid => "inline-grid",
        Display::Table => "table",
        Display::InlineTable => "inline-table",
        Display::Row => "table-row",
        Display::RowGroup => "table-row-group",
        Display::HeadGroup => "table-header-group",
        Display::FootGroup => "table-footer-group",
        Display::Cell => "table-cell",
        Display::Column => "table-column",
        Display::ColumnGroup => "table-column-group",
        Display::Caption => "table-caption",
        Display::Ruby => "ruby",
        Display::RubyText => "ruby-text",
    }
}

/// The value of a property of a style, as `getComputedStyle` has it.
fn computed(s: &Style, at: Option<&web::Spot>, n: &str) -> Option<String> {
    let (o, t) = (&s.own, &s.text);
    let side = |n: &str| ["top", "right", "bottom", "left"].iter().position(|x| n == *x);
    let four = |f: &dyn Fn(usize) -> String| {
        let v: Vec<String> = (0..4).map(f).collect();
        if v.iter().all(|x| *x == v[0]) { v[0].clone() } else if v[0] == v[2] && v[1] == v[3] { format!("{} {}", v[0], v[1]) } else { v.join(" ") }
    };
    let pen = |p: Pen| format!("{p:?}").to_lowercase();
    let word = |v: &dyn std::fmt::Debug| format!("{v:?}").to_lowercase();
    let border = |i: usize| px(if matches!(o.pens[i], Pen::None | Pen::Hidden) { 0.0 } else { o.border[i] });
    // What of the box is not its content.
    let around = |i: usize| at.map_or(0.0, |a| a.frame[i]);
    let fixed = |v: f32| Some(px(v.max(0.0)));
    if let Some(v) = n.strip_prefix("--") {
        return t.vars.iter().find(|x| x.0.trim_start_matches("--") == v).map(|x| write(x.1));
    }
    Some(match n {
        "display" => display(o.display).into(),
        "position" => word(&o.position),
        "float" | "css-float" => word(&o.float),
        "clear" => match o.clear {
            (true, true) => "both",
            (true, _) => "left",
            (_, true) => "right",
            _ => "none",
        }
        .into(),
        "color" | "-webkit-text-fill-color" => color(t.color),
        "background-color" => color(o.back),
        "background-image" if o.layers.is_empty() => "none".into(),
        "opacity" => format!("{}", (o.opacity as f64 * 1e6).round() / 1e6),
        "visibility" => if t.visible { "visible" } else { "hidden" }.into(),
        "width" | "inline-size" => match at.filter(|_| o.display != Display::Inline) {
            Some(a) => return fixed(a.flat.width() - if o.border_box { 0.0 } else { around(1) + around(3) }),
            None => size(&o.width, "auto"),
        },
        "height" | "block-size" => match at.filter(|_| o.display != Display::Inline) {
            Some(a) => return fixed(a.flat.height() - if o.border_box { 0.0 } else { around(0) + around(2) }),
            None => size(&o.height, "auto"),
        },
        "min-width" => size(&o.min_width, "0px"),
        "min-height" => size(&o.min_height, "0px"),
        "max-width" => size(&o.max_width, "none"),
        "max-height" => size(&o.max_height, "none"),
        "box-sizing" => if o.border_box { "border-box" } else { "content-box" }.into(),
        "overflow" | "overflow-x" | "overflow-y" => if o.scrolls { "auto" } else if o.hidden { "hidden" } else { "visible" }.into(),
        "z-index" => o.z.map_or("auto".into(), |z| z.to_string()),
        "font-size" => px(t.font.size),
        "font-family" => t.font.families.iter().map(|f| if f.contains(' ') { format!("\"{f}\"") } else { f.to_string() }).collect::<Vec<_>>().join(", "),
        "font-weight" => t.font.weight.to_string(),
        "font-style" => if t.font.italic { "italic" } else { "normal" }.into(),
        "font-variant" => if t.small_caps { "small-caps" } else { "normal" }.into(),
        "font-stretch" => format!("{}%", t.font.stretch * 100.0),
        "font" => format!("{}{} {}{} {}", if t.font.italic { "italic " } else { "" }, t.font.weight, px(t.font.size), computed(s, at, "line-height").filter(|l| l != "normal").map_or(String::new(), |l| format!(" / {l}")), computed(s, at, "font-family")?),
        "line-height" => match t.line_height {
            LineHeight::Normal => "normal".into(),
            LineHeight::Times(k) => px(k * t.font.size),
            LineHeight::Px(v) => px(v),
        },
        "letter-spacing" => if t.letter == 0.0 { "normal".into() } else { px(t.letter) },
        "word-spacing" => px(t.word),
        "text-align" => word(&t.align),
        "text-indent" => len(&t.indent, 0.0),
        "text-transform" => match t.case {
            Case::None => "none",
            Case::Upper => "uppercase",
            Case::Lower => "lowercase",
            Case::Title => "capitalize",
        }
        .into(),
        "text-decoration" | "text-decoration-line" => o.decoration.as_ref().map_or("none".into(), |r| [(r.under, "underline"), (r.over, "overline"), (r.through, "line-through")].iter().filter(|x| x.0).map(|x| x.1).collect::<Vec<_>>().join(" ")),
        "white-space" => match (t.collapse, t.wrap, t.newlines) {
            (true, true, false) => "normal",
            (true, false, _) => "nowrap",
            (true, true, true) => "pre-line",
            (false, true, _) => "pre-wrap",
            (false, false, _) => "pre",
        }
        .into(),
        "direction" => if t.rtl { "rtl" } else { "ltr" }.into(),
        "writing-mode" => if t.vertical { "vertical-rl" } else { "horizontal-tb" }.into(),
        "list-style-type" => t.marker.to_string(),
        "vertical-align" => match &o.valign {
            VAlign::Raise(l) => len(l, 0.0),
            VAlign::TextTop => "text-top".into(),
            VAlign::TextBottom => "text-bottom".into(),
            v => word(v),
        },
        "border-collapse" => if t.collapse_borders { "collapse" } else { "separate" }.into(),
        "border-spacing" => px(t.spacing.0),
        "margin" => four(&|i| size(&o.margin[i], "0px")),
        "padding" => four(&|i| len(&o.padding[i], 0.0)),
        "border-width" => four(&border),
        "border-style" => four(&|i| pen(o.pens[i])),
        "border-color" => four(&|i| color(s.border_color(i))),
        "border-radius" => four(&|i| len(&o.radius[i].0, 0.0)),
        "border" => format!("{} {} {}", border(0), pen(o.pens[0]), color(s.border_color(0))),
        "outline-width" => px(o.outline.0),
        "outline-style" => pen(o.outline.1),
        "box-shadow" if o.shadows.is_empty() => "none".into(),
        "text-shadow" if t.shadows.is_empty() => "none".into(),
        "transform" => {
            if o.steps.is_empty() {
                "none".into()
            } else {
                let (w, h) = at.map_or((0.0, 0.0), |a| (a.flat.width(), a.flat.height()));
                let mut bare = Style { text: t.clone(), own: o.clone() };
                bare.own.origin = (Len::Px(0.0), Len::Px(0.0));
                bare.own.own_steps = [None, None, None];
                let m = web::paint::transform(&bare, 0.0, 0.0, w, h);
                let r = |v: f32| (v as f64 * 1e6).round() / 1e6;
                format!("matrix({}, {}, {}, {}, {}, {})", r(m.a), r(m.b), r(m.c), r(m.d), r(m.e), r(m.f))
            }
        }
        "transform-origin" => {
            let (w, h) = at.map_or((0.0, 0.0), |a| (a.flat.width(), a.flat.height()));
            format!("{} {}", px(o.origin.0.of(w)), px(o.origin.1.of(h)))
        }
        "flex-direction" => match (o.column, o.reverse) {
            (false, false) => "row",
            (false, true) => "row-reverse",
            (true, false) => "column",
            _ => "column-reverse",
        }
        .into(),
        "flex-wrap" => if o.wrap_reverse { "wrap-reverse" } else if o.wrap { "wrap" } else { "nowrap" }.into(),
        "flex-grow" => o.grow.to_string(),
        "flex-shrink" => o.shrink.to_string(),
        "flex-basis" => o.basis.as_ref().map_or("auto".into(), |b| size(b, "auto")),
        "order" => o.order.to_string(),
        "justify-content" => put(o.justify_content, "normal"),
        "align-content" => put(o.align_content, "normal"),
        "align-items" => put(o.align_items, "normal"),
        "align-self" => put(o.align_self, "auto"),
        "justify-items" => put(o.justify_items, "normal"),
        "justify-self" => put(o.justify_self, "auto"),
        "row-gap" => len(&o.gap.0, 0.0),
        "column-gap" => len(&o.gap.1, 0.0),
        "gap" => format!("{} {}", len(&o.gap.0, 0.0), len(&o.gap.1, 0.0)),
        "object-fit" => match o.fit {
            ObjectFit::ScaleDown => "scale-down".into(),
            f => word(&f),
        },
        "content" => "normal".into(),
        "cursor" | "resize" | "appearance" => "auto".into(),
        "pointer-events" => "auto".into(),
        "filter" | "clip-path" | "mask" | "animation-name" | "will-change" => "none".into(),
        "animation-duration" | "animation-delay" | "transition-duration" | "transition-delay" => "0s".into(),
        "transition-property" => "all".into(),
        n => {
            if let Some(i) = side(n) {
                return Some(size(&o.inset[i], "auto"));
            }
            if let Some(i) = n.strip_prefix("margin-").and_then(side) {
                return Some(size(&o.margin[i], "0px"));
            }
            if let Some(i) = n.strip_prefix("padding-").and_then(side) {
                return Some(len(&o.padding[i], 0.0));
            }
            if let Some((a, b)) = n.strip_prefix("border-").and_then(|r| r.split_once('-')) {
                if let Some(i) = side(a) {
                    return match b {
                        "width" => Some(border(i)),
                        "style" => Some(pen(o.pens[i])),
                        "color" => Some(color(s.border_color(i))),
                        _ => None,
                    };
                }
                let corner = match n {
                    "border-top-left-radius" => 0,
                    "border-top-right-radius" => 1,
                    "border-bottom-right-radius" => 2,
                    "border-bottom-left-radius" => 3,
                    _ => return None,
                };
                return Some(len(&o.radius[corner].0, 0.0));
            }
            // Those of drawings.
            return o.svg.iter().rev().find(|x| *x.0 == *n).map(|x| match x.1.iter().find_map(|t| web::color::parse(t, s.text.color)) {
                Some(c) => color(c),
                None => write(&x.1),
            });
        }
    })
}

impl Page {
    /// The page laid out as it is now.
    pub fn places(&self) -> Rc<Places> {
        let version = self.t.borrow().version;
        if let Some((v, p)) = &*self.placed.borrow() {
            if *v == version {
                return p.clone();
            }
        }
        let root = self.t.borrow().elements(0).next();
        let html = root.map(|r| self.layout_of(r, true)).unwrap_or_default();
        let load = self.loader();
        let flow = crate::formats::Flow { screen: self.flow.screen || !self.flow.paper_scripts, features: self.flow.features.clone(), css: self.flow.css.clone(), ..Default::default() };
        let p = Rc::new(web::places(&html, &self.path, &load, self.view, self.quirks, &flow, &self.shared));
        *self.placed.borrow_mut() = Some((version, p.clone()));
        p
    }

    /// The drawing that an element is in, its topmost `<svg>`.
    fn drawing_of(&self, i: Id) -> Id {
        let t = self.t.borrow();
        let mut top = NONE;
        let mut at = i;
        while at != NONE && t.of(at).what == What::Element && t.of(at).space == Space::Svg {
            if &*t.of(at).name == "svg" {
                top = at;
            }
            at = t.of(at).parent;
        }
        top
    }

    /// Where a part of a drawing is: in its own space, or with `whole` in
    /// that of the topmost `<svg>`.
    fn bounds(&self, i: Id, whole: bool) -> Option<Rect> {
        let top = self.drawing_of(i);
        if top == NONE {
            return None;
        }
        let t = self.t.borrow();
        let mut e = t.to_layout(i, false);
        let shapes = matches!(&*t.of(i).name, "svg");
        if !whole {
            e.attrs.retain(|a| a.0 != "transform");
        }
        let mut defs: Vec<xml::Node> = Vec::new();
        for k in t.below(top).filter(|k| matches!(&*t.of(*k).name, "defs" | "style" | "marker" | "symbol")) {
            if !t.holds(k, i) {
                defs.push(xml::Node::Element(t.to_layout(k, false)));
            }
        }
        if shapes {
            e.name = "g".into();
            e.attrs.retain(|a| !matches!(&a.0[..], "width" | "height" | "viewBox" | "x" | "y"));
        }
        let mut at = t.of(i).parent;
        let end = t.of(top).parent;
        while at != end && at != NONE {
            let n = t.of(at);
            let is_top = at == top;
            let keep = |a: &&(Str, Str)| whole && !is_top || !matches!(&*a.0, "transform" | "width" | "height" | "viewBox" | "x" | "y" | "clip-path" | "mask" | "filter");
            let attrs = n.attrs.iter().filter(keep).map(|(k, v)| (k.to_string(), v.to_string())).filter(|a| a.0 != "xmlns").collect();
            e = Element { name: if is_top || !whole { "g".into() } else { n.name.to_string() }, attrs, children: vec![xml::Node::Element(e)] };
            at = n.parent;
        }
        // The font of the page around, and room on all sides.
        const FAR: f32 = 20_000.0;
        let mut children = defs;
        children.push(xml::Node::Element(e));
        let mut root = Element { name: "svg".into(), attrs: vec![("viewBox".into(), format!("{} {} {} {}", -FAR, -FAR, FAR * 2.0, FAR * 2.0)), ("width".into(), (FAR * 2.0).to_string()), ("height".into(), (FAR * 2.0).to_string())], children };
        drop(t);
        if let Some(s) = self.places().styles.get(&top) {
            root.attrs.push(("font-size".into(), s.text.font.size.to_string()));
            root.attrs.push(("font-family".into(), computed(s, None, "font-family").unwrap_or_default()));
        }
        let d = crate::formats::svg::SvgDocument::of(root, &crate::formats::svg::Css::new(String::new()), [0, 0, 0], &|_| None).ok()?;
        let mut b = Bounds { r: None, clip: Vec::new() };
        let (w, _) = d.page_size(0);
        d.run_page(0, &mut b, &Matrix::scale(FAR * 2.0 / w.max(1.0), FAR * 2.0 / w.max(1.0)));
        Some(b.r.map_or(Rect::new(0.0, 0.0, 0.0, 0.0), |r| Rect::new(r.x0 - FAR, r.y0 - FAR, r.x1 - FAR, r.y1 - FAR)))
    }

    /// The boxes of an element as they are seen, from the window's corner.
    fn seen(&self, i: Id) -> Vec<Rect> {
        let top = self.drawing_of(i);
        let place = self.places();
        if top != NONE && top != i {
            let (Some(s), Some(b)) = (place.spots.get(&top), self.bounds(i, true)) else { return Vec::new() };
            let Some(o) = s.seen.first() else { return Vec::new() };
            // How the view box lies in the element.
            let t = self.t.borrow();
            let view: Vec<f32> = t.attr(top, "viewBox").map(|v| v.split([' ', ',']).filter_map(|n| n.parse().ok()).collect()).unwrap_or_default();
            let (k, dx, dy) = match view[..] {
                [x, y, w, h] if w > 0.0 && h > 0.0 => {
                    let k = (o.width() / w).min(o.height() / h);
                    (k, (o.width() - w * k) / 2.0 - x * k, (o.height() - h * k) / 2.0 - y * k)
                }
                _ => (1.0, 0.0, 0.0),
            };
            return vec![Rect::new(o.x0 + dx + b.x0 * k, o.y0 + dy + b.y0 * k, o.x0 + dx + b.x1 * k, o.y0 + dy + b.y1 * k)];
        }
        place.spots.get(&i).map(|s| s.seen.clone()).unwrap_or_default()
    }
}

/// Finds how far what is drawn reaches.
struct Bounds {
    r: Option<Rect>,
    clip: Vec<()>,
}

impl Bounds {
    fn add(&mut self, r: Rect) {
        self.r = Some(self.r.map_or(r, |o| o.union(&r)));
    }
}

use crate::raster::path::Path;
use crate::raster::stroke::StrokeState;
use crate::raster::pixmap::BlendMode;
use crate::render::device::{Device, PaintState, TextRun};
use crate::render::image::Image;
use crate::render::shading::Shading;

impl Device for Bounds {
    fn fill_path(&mut self, path: &Path, _: bool, ctm: &Matrix, _: &PaintState) {
        self.add(path.transformed_bounds(ctm));
    }
    fn stroke_path(&mut self, path: &Path, _: &StrokeState, ctm: &Matrix, _: &PaintState) {
        self.add(path.transformed_bounds(ctm));
    }
    fn clip_path(&mut self, _: &Path, _: bool, _: &Matrix) {
        self.clip.push(());
    }
    fn clip_stroke_path(&mut self, _: &Path, _: &StrokeState, _: &Matrix) {}
    fn fill_text(&mut self, run: &TextRun, _: &PaintState) {
        for g in &run.glyphs {
            // From the line over the letters to that below them.
            self.add(g.trm.transform_rect(&Rect::new(0.0, -0.21, g.adv, 0.91)));
        }
    }
    fn stroke_text(&mut self, _: &TextRun, _: &StrokeState, _: &Matrix, _: &PaintState) {}
    fn clip_text(&mut self, _: &[TextRun]) {}
    fn fill_image(&mut self, _: &Image, ctm: &Matrix, _: f32, _: BlendMode) {
        self.add(ctm.transform_rect(&Rect::new(0.0, 0.0, 1.0, 1.0)));
    }
    fn fill_image_mask(&mut self, _: &Image, ctm: &Matrix, _: &PaintState) {
        self.add(ctm.transform_rect(&Rect::new(0.0, 0.0, 1.0, 1.0)));
    }
    fn clip_image_mask(&mut self, _: &Image, _: &Matrix) {}
    fn fill_shade(&mut self, _: &Shading, _: &Matrix, _: f32, _: BlendMode) {}
    fn pop_clip(&mut self) {
        self.clip.pop();
    }
}

pub fn install(it: &mut Interp, page: &Rc<Page>, own: &ObjRc) {
    macro_rules! f {
        ($name:literal, |$it:ident, $p:ident, $a:ident| $body:expr) => {{
            let page = page.clone();
            it.method(own, $name, 0, move |$it, _, $a| {
                let $p = &page;
                $body
            });
        }};
    }
    let style_of = |p: &Rc<Page>, i: Id| p.t.borrow().attr(i, "style").cloned();
    f!("styleGet", |it, p, a| {
        let Some(s) = id_of(&arg(a, 0)).and_then(|i| style_of(p, i)) else { return Ok("".into()) };
        let n = it.to_text(&arg(a, 1))?;
        let l = written(&s);
        if arg(a, 2).truthy() {
            return Ok(if l.iter().any(|d| *d.0 == *n && d.2) { "important" } else { "" }.into());
        }
        if let Some(d) = l.iter().rev().find(|d| *d.0 == *n) {
            return Ok(d.1.as_str().into());
        }
        // Sides from the property for all four.
        let part = |all: &str| -> Option<String> {
            let v = &l.iter().rev().find(|d| d.0 == all)?.1;
            let v: Vec<&str> = v.split_whitespace().collect();
            let i = ["top", "right", "bottom", "left"].iter().position(|s| n.ends_with(s))?;
            let k = match v.len() {
                1 => 0,
                2 => i % 2,
                3 => [0, 1, 2, 1][i],
                _ => i,
            };
            v.get(k).map(|v| v.to_string())
        };
        let v = if n.starts_with("margin-") { part("margin") } else if n.starts_with("padding-") { part("padding") } else { None };
        // And all four from the sides.
        let v = v.or_else(|| {
            let all = matches!(&*n, "margin" | "padding").then(|| ["top", "right", "bottom", "left"].map(|s| l.iter().rev().find(|d| d.0 == format!("{n}-{s}")).map(|d| d.1.clone())))?;
            let all: Vec<String> = all.into_iter().collect::<Option<_>>()?;
            Some(if all.iter().all(|v| *v == all[0]) { all[0].clone() } else { all.join(" ") })
        });
        Ok(v.unwrap_or_default().into())
    });
    f!("styleSet", |it, p, a| {
        let Some(i) = id_of(&arg(a, 0)) else { return Ok(Value::Undef) };
        let n = it.to_text(&arg(a, 1))?;
        let v = if matches!(arg(a, 2), Value::Null) { "".into() } else { it.to_text(&arg(a, 2))? };
        let v = v.trim();
        let mut l = style_of(p, i).map(|s| written(&s)).unwrap_or_default();
        if !v.is_empty() && !good(&n, v) {
            return Ok(Value::Undef);
        }
        let important = arg(a, 3).to_str() == "important";
        match (l.iter().position(|d| *d.0 == *n), v.is_empty()) {
            (Some(k), true) => {
                l.remove(k);
            }
            (Some(k), false) if l[k].1 == v && l[k].2 == important => return Ok(Value::Undef),
            (Some(k), false) => (l[k].1, l[k].2) = (v.into(), important),
            (None, true) => return Ok(Value::Undef),
            (None, false) => l.push((n.to_string(), v.into(), important)),
        }
        // The sides go with the whole.
        l.retain(|d| !(matches!(&*n, "margin" | "padding" | "border" | "background" | "font" | "flex") && d.0.strip_prefix(&*n).is_some_and(|r| r.starts_with('-'))));
        p.set_attr(it, i, &"style".into(), Some(joined(&l).into())).map(|_| Value::Undef)
    });
    f!("styleNames", |it, p, a| {
        let l = id_of(&arg(a, 0)).and_then(|i| style_of(p, i)).map(|s| written(&s)).unwrap_or_default();
        Ok(it.array(l.into_iter().map(|d| d.0.into()).collect()))
    });
    f!("computed", |it, p, a| {
        let Some(i) = id_of(&arg(a, 0)) else { return Ok("".into()) };
        let n = it.to_text(&arg(a, 1))?;
        let place = p.places();
        Ok(match place.styles.get(&i) {
            Some(s) => computed(s, place.spots.get(&i), &n),
            // Elements within what is not shown, and parts of drawings.
            None => {
                let known = p.t.borrow().is_seen(i);
                let own = style_of(p, i).and_then(|s| written(&s).into_iter().rev().find(|d| *d.0 == *n).map(|d| d.1));
                let attr = || if p.drawing_of(i) != NONE { p.t.borrow().attr(i, &n).map(|v| v.to_string()) } else { None };
                let up = || {
                    let mut at = p.t.borrow().of(i).parent;
                    while at != NONE {
                        if let Some(s) = place.styles.get(&at).filter(|_| matches!(&*n, "color" | "direction" | "visibility" | "line-height") || n.starts_with("font") || n.starts_with("text-")) {
                            return computed(s, None, &n);
                        }
                        at = p.t.borrow().of(at).parent;
                    }
                    None
                };
                let usual = || match &*n {
                    _ if !known => None,
                    "display" => Some(if p.drawing_of(i) != NONE { "inline" } else { "block" }.to_string()),
                    n => computed(&Style::root(), None, n),
                };
                own.or_else(attr).or_else(up).or_else(usual)
            }
        }
        .unwrap_or_default()
        .into())
    });
    f!("rects", |it, p, a| {
        let l = id_of(&arg(a, 0)).map(|i| p.seen(i)).unwrap_or_default();
        let l = l.iter().map(|r| it.array(vec![(r.x0 as f64).into(), (r.y0 as f64).into(), (r.width() as f64).into(), (r.height() as f64).into()])).collect();
        Ok(it.array(l))
    });
    // Its place, its size, its border, how far its content reaches.
    f!("box", |it, p, a| {
        let Some(i) = id_of(&arg(a, 0)) else { return Ok(Value::Null) };
        let place = p.places();
        let Some(s) = place.spots.get(&i) else { return Ok(Value::Null) };
        let b = place.styles.get(&i).map_or([0.0; 4], |s| std::array::from_fn(|i| if matches!(s.own.pens[i], Pen::None | Pen::Hidden) { 0.0 } else { s.own.border[i] }));
        let v = [s.flat.x0, s.flat.y0, s.flat.width(), s.flat.height(), b[0], b[1], b[2], b[3], s.reach.0, s.reach.1];
        Ok(it.array(v.iter().map(|v| (*v as f64).into()).collect()))
    });
    f!("page", |_it, p, _a| Ok((p.places().height as f64).into()));
    f!("bounds", |it, p, a| {
        let r = id_of(&arg(a, 0)).and_then(|i| p.bounds(i, false)).unwrap_or(Rect::new(0.0, 0.0, 0.0, 0.0));
        Ok(it.array(vec![(r.x0 as f64).into(), (r.y0 as f64).into(), (r.width() as f64).into(), (r.height() as f64).into()]))
    });
    // Whether a declaration is understood.
    f!("supports", |it, _p, a| {
        let (n, v) = (it.to_text(&arg(a, 0))?, it.to_text(&arg(a, 1))?);
        Ok((good(&n, &v) && css::applies("all", &css::Media { width: 800.0, height: 600.0, print: false, features: Rc::default() }) && (knows(&n) || n.starts_with("--"))).into())
    });
    f!("media", |it, p, a| {
        let q = it.to_text(&arg(a, 0))?;
        let m = css::Media { width: p.view.0, height: p.view.1, print: p.flow.paper_scripts && !p.flow.screen, features: Rc::new(p.flow.features.clone()) };
        Ok(css::applies(&q, &m).into())
    });
}

/// Whether a value can be one of a property: what is no number or colour
/// where one has to be does not count.
fn good(n: &str, v: &str) -> bool {
    if v.contains("NaN") || v.contains("undefined") || v.contains("Infinity") {
        return n.starts_with("--");
    }
    let t = css::tokens(v);
    match n {
        "width" | "height" | "top" | "left" | "right" | "bottom" | "min-width" | "min-height" | "max-width" | "max-height" | "font-size" => !matches!(t[..], [Tok::Num(x)] if x != 0.0),
        "color" | "background-color" => t.len() == 1 && (web::color::parse(&t[0], [0; 4]).is_some() || matches!(t[0].ident(), Some("inherit" | "initial" | "unset" | "revert" | "currentcolor")) || matches!(&t[0], Tok::Func(..))),
        _ => true,
    }
}
