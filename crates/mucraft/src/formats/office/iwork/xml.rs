//! Documents of iWork '05 to '09: one XML file with styles that inherit by
//! name, texts, and drawings on slides, pages and sheets.

use super::super::dom::{Dom, El};
use super::super::word::{Chars, LineHeight, Para, Section, TabStop};
use super::model::*;
use super::Files;
use crate::formats::Comment;
use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

pub struct Doc<'a> {
    files: &'a Files,
    ids: HashMap<&'a str, El<'a>>,
    sheets: Vec<Sheet<'a>>,
    /// The style sheet of each style.
    home: HashMap<u32, usize>,
    made: RefCell<HashMap<(u32, u32), (Para, Chars)>>,
    /// Comments of Pages, by the names of the places in the text.
    comments: HashMap<&'a str, Arc<Comment>>,
}

#[derive(Default)]
struct Sheet<'a> {
    key: u32,
    styles: HashMap<(&'a str, &'a str), Vec<El<'a>>>,
    parent: Option<&'a str>,
}

/// What a style says of something.
enum Prop<'a> {
    /// Nothing.
    None,
    /// The usual.
    Usual,
    Set(El<'a>),
}

fn num(e: El) -> Option<f32> {
    e.num::<f32>("number").or_else(|| e.num("val")).filter(|v| v.is_finite())
}

pub fn color(e: El) -> Option<Ink> {
    let f = |n: &str| e.num::<f32>(n).unwrap_or(0.0).clamp(0.0, 1.0);
    let b = |v: f32| (v * 255.0).round() as u8;
    let a = e.num::<f32>("a").unwrap_or(1.0).clamp(0.0, 1.0);
    let kind = e.attr("type").unwrap_or("");
    Some(if kind.contains("white") || e.attr("w").is_some() {
        Ink([b(f("w")); 3], a)
    } else if kind.contains("cmyk") || e.attr("k").is_some() {
        let k = 1.0 - f("k");
        Ink([b((1.0 - f("c")) * k), b((1.0 - f("m")) * k), b((1.0 - f("y")) * k)], a)
    } else if e.attr("r").is_some() || kind.contains("rgb") {
        Ink([b(f("r")), b(f("g")), b(f("b"))], a)
    } else {
        return None;
    })
}

impl<'a> Doc<'a> {
    pub fn new(dom: &'a Dom, files: &'a Files) -> Doc<'a> {
        let mut d = Doc { files, ids: HashMap::new(), sheets: Vec::new(), home: HashMap::new(), made: RefCell::default(), comments: HashMap::new() };
        d.index(dom.root(), None, 0);
        for a in dom.root().child("annotations").into_iter().filter(|_| files.comments).flat_map(|a| a.elements()) {
            if let (Some(at), Some(t)) = (a.attr("target"), a.find("text-body")) {
                let text = super::super::extras::words(t);
                d.comments.insert(at, Arc::new(Comment { text: text.trim_end().into(), ..Comment::default() }));
            }
        }
        d
    }

    fn index(&mut self, e: El<'a>, mut sheet: Option<usize>, depth: u32) {
        if depth > 200 {
            return;
        }
        if let Some(id) = e.attr("ID") {
            self.ids.entry(id).or_insert(e);
        }
        let name = e.name();
        if name == "stylesheet" {
            sheet = Some(self.sheets.len());
            self.sheets.push(Sheet { key: e.key(), parent: e.child("parent-ref").and_then(|p| p.attr("IDREF")), ..Sheet::default() });
        } else if let Some(s) = sheet.filter(|_| name.ends_with("style") || name.ends_with("-style")) {
            self.home.insert(e.key(), s);
            if let Some(i) = e.attr("ident") {
                self.sheets[s].styles.entry((name, i)).or_default().push(e);
            }
        }
        for k in e.elements() {
            self.index(k, sheet, depth + 1);
        }
    }

    /// What an element is, or what it refers to.
    pub fn real(&self, e: El<'a>) -> Option<El<'a>> {
        match e.attr("IDREF") {
            Some(r) => self.ids.get(r).copied(),
            None => Some(e),
        }
    }

    /// The child of a name, or what `name-ref` refers to.
    pub fn child(&self, e: El<'a>, name: &str) -> Option<El<'a>> {
        e.elements().find(|k| k.name() == name || k.name().strip_suffix("-ref") == Some(name)).and_then(|k| self.real(k))
    }

    fn up(&self, s: usize) -> Option<usize> {
        let p = *self.ids.get(self.sheets[s].parent?)?;
        self.sheets.iter().position(|q| q.key == p.key())
    }

    /// A style by its id or name, seen from a style sheet.
    pub fn style(&self, kind: &str, name: &str, sheet: Option<usize>) -> Option<El<'a>> {
        if let Some(e) = self.ids.get(name) {
            return Some(*e);
        }
        let mut at = sheet.or_else(|| self.sheets.len().checked_sub(1));
        for _ in 0..16 {
            let s = at?;
            if let Some(v) = self.sheets[s].styles.iter().find(|(k, _)| k.0 == kind && k.1 == name) {
                return v.1.first().copied();
            }
            at = self.up(s);
        }
        None
    }

    fn parent(&self, e: El<'a>) -> Option<El<'a>> {
        let name = e.attr("parent-ident")?;
        let mut at = self.home.get(&e.key()).copied();
        for _ in 0..16 {
            let s = at?;
            if let Some(p) = self.sheets[s].styles.get(&(e.name(), name)).and_then(|v| v.iter().find(|p| **p != e)) {
                return Some(*p);
            }
            at = self.up(s);
        }
        None
    }

    fn prop(&self, style: Option<El<'a>>, name: &str) -> Prop<'a> {
        let mut at = style;
        for _ in 0..24 {
            let Some(e) = at else { return Prop::None };
            if let Some(p) = e.child("property-map").and_then(|m| m.child(name)) {
                return match p.elements().next() {
                    Some(v) if v.name() != "null" => self.real(v).map_or(Prop::Usual, Prop::Set),
                    _ => Prop::Usual,
                };
            }
            at = self.parent(e);
        }
        Prop::None
    }

    pub fn get(&self, style: Option<El<'a>>, name: &str) -> Option<El<'a>> {
        match self.prop(style, name) {
            Prop::Set(e) => Some(e),
            _ => None,
        }
    }

    pub fn number(&self, style: Option<El<'a>>, name: &str) -> Option<f32> {
        num(self.get(style, name)?)
    }

    /// Sets what a style says of characters.
    fn chars(&self, s: Option<El<'a>>, c: &mut Chars, whole: bool) {
        if s.is_none() {
            return;
        }
        // In a paragraph's style everything has a value.
        let value = |n: &str| match self.prop(s, n) {
            Prop::Set(e) => num(e),
            Prop::Usual => Some(0.0),
            Prop::None => whole.then_some(0.0),
        };
        let size = match self.prop(s, "fontSize") {
            Prop::Set(e) => num(e).filter(|v| *v > 0.0),
            Prop::Usual => Some(12.0),
            Prop::None => whole.then_some(12.0),
        };
        if let Some(v) = size {
            c.size = v.min(2000.0);
        }
        let name = match self.prop(s, "fontName") {
            Prop::Set(e) => e.attr("string"),
            Prop::Usual => Some("Helvetica"),
            Prop::None => whole.then_some("Helvetica"),
        };
        if let Some(n) = name {
            (c.font, c.bold, c.italic) = font_name(n);
        }
        if let Some(v) = value("bold") {
            c.bold |= v != 0.0;
        }
        if let Some(v) = value("italic") {
            c.italic |= v != 0.0;
        }
        match self.prop(s, "fontColor") {
            Prop::Set(e) => {
                if let Some(k) = color(e) {
                    (c.color, c.alpha) = (Some(k.0), k.1);
                }
            }
            Prop::Usual => c.color = Some([0; 3]),
            Prop::None if whole => c.color = Some([0; 3]),
            Prop::None => {}
        }
        match self.prop(s, "textBackground") {
            Prop::Set(e) => c.back = color(e).filter(|k| k.1 > 0.05).map(|k| k.0),
            Prop::Usual => c.back = None,
            Prop::None => {}
        }
        if let Some(v) = value("underline") {
            c.underline = match v as i32 { 0 => "", 2 => "double", _ => "single" };
        }
        if let Some(v) = value("strikethru") {
            (c.strike, c.double_strike) = (v != 0.0 && v != 2.0, v == 2.0);
        }
        if let Some(v) = value("superscript") {
            c.vert = v.clamp(-1.0, 1.0) as i8;
        }
        if let Some(v) = value("baselineShift") {
            c.rise = v.clamp(-500.0, 500.0);
        }
        if let Some(v) = value("capitalization") {
            (c.caps, c.small_caps) = (v == 1.0, v == 2.0);
        }
        if let Some(v) = value("tracking") {
            c.spacing = (v * c.size).clamp(-100.0, 500.0);
        }
        if let Some(v) = value("hidden") {
            c.hidden = v != 0.0;
        }
    }

    /// The formatting of a paragraph's style.
    fn para(&self, s: El<'a>) -> (Para, Chars) {
        if let Some(p) = self.made.borrow().get(&(s.key(), 0)) {
            return p.clone();
        }
        let (mut p, mut c) = (Para::default(), Chars::default());
        self.chars(Some(s), &mut c, true);
        let n = |name: &str| self.number(Some(s), name).unwrap_or(0.0).clamp(-3000.0, 3000.0);
        p.align = align(n("alignment") as i32, "left");
        (p.left, p.right, p.before, p.after) = (n("leftIndent"), n("rightIndent").max(0.0), n("spaceBefore").max(0.0), n("spaceAfter").max(0.0));
        // Counted from the edge, not from the other lines.
        p.first = n("firstLineIndent") - p.left;
        if let Some(l) = self.get(Some(s), "lineSpacing") {
            let v = l.num::<f32>("amt").or_else(|| num(l)).unwrap_or(1.0).clamp(0.1, 1000.0);
            p.line = match l.attr("mode") {
                Some("minimum") => LineHeight::AtLeast(v),
                Some("exact" | "maximum") => LineHeight::Exactly(v),
                Some("between") => LineHeight::Exactly(v + c.size * 1.15),
                _ => LineHeight::Times(v.min(20.0)),
            };
        }
        (p.keep_next, p.keep_lines, p.page_break_before) = (n("keepWithNext") != 0.0, n("keepLinesTogether") != 0.0, n("pageBreakBefore") != 0.0);
        p.widow = n("widowControl") != 0.0;
        p.rtl = n("writingDirection") == 1.0;
        if let Some(t) = self.get(Some(s), "tabs") {
            for t in t.elements().filter(|t| t.name() == "tabstop") {
                let at = t.num::<f32>("pos").unwrap_or(0.0);
                if at > 0.0 {
                    p.tabs.push(TabStop {
                        at,
                        align: match t.attr("align") { Some("right") => "right", Some("center") => "center", Some("decimal") => "decimal", _ => "left" },
                        leader: match t.attr("leader").map(str::trim) { Some(".") => "dot", Some("-") => "hyphen", Some("_") => "underscore", _ => "" },
                    });
                }
            }
        }
        p.shade = self.get(Some(s), "paragraphFill").and_then(color).filter(|k| k.1 > 0.05).map(|k| k.0);
        if let Some(pen) = self.get(Some(s), "paragraphStroke").and_then(|e| self.pen(e)) {
            let line = super::super::word::Line { space: n("paragraphRuleOffset").clamp(0.0, 30.0), ..super::super::word::Line::single(pen.width, pen.ink.0) };
            let kind = n("paragraphBorderType") as i32;
            for (k, on) in [(0, kind & 1 != 0 || kind == 4), (2, kind & 2 != 0 || kind == 4), (1, kind == 4), (3, kind == 4)] {
                if on {
                    p.borders[k] = Some(line);
                }
            }
        }
        if let Some(i) = s.attr("ident") {
            p.style = i.into();
        }
        self.made.borrow_mut().insert((s.key(), 0), (p.clone(), c.clone()));
        (p, c)
    }

    /// An entry of a list that a style of lists has for each level.
    fn level(&self, list: Option<El<'a>>, name: &str, level: usize) -> Option<El<'a>> {
        self.get(list, name)?.elements().nth(level).and_then(|e| self.real(e))
    }

    // --- texts -----------------------------------------------------------

    /// A `text-storage`.
    pub fn story(&self, e: Option<El<'a>>, layout: Option<El<'a>>) -> Story {
        let Some(e) = e.and_then(|e| if e.child("text-body").is_some() { Some(e) } else { self.child(e, "text-storage") }) else { return Story::default() };
        let sheet = self.child(e, "stylesheet").and_then(|s| self.sheets.iter().position(|q| q.key == s.key()));
        let mut t = Texts { doc: self, sheet, out: Story::default(), counts: Vec::new(), layout, notes: Vec::new(), next_note: 0, new_page: false };
        if let Some(n) = self.child(e, "footnotes").and_then(|f| self.child(f, "text-storage")) {
            t.notes = t.notes_of(n);
        }
        if let Some(b) = e.child("text-body") {
            t.blocks(b, 0);
        }
        t.out
    }

    // --- drawings --------------------------------------------------------

    pub fn pen(&self, e: El<'a>) -> Option<Pen> {
        let w = e.num::<f32>("width").filter(|w| *w > 0.0)?;
        let p = e.child("pattern").and_then(|p| self.real(p));
        let kind = p.and_then(|p| p.attr("type")).unwrap_or("solid");
        if kind == "empty" {
            return None;
        }
        let ink = self.child(e, "color").and_then(color).unwrap_or(Ink([0; 3], 1.0));
        let mut dash = Vec::new();
        if kind == "pattern" {
            dash = p.and_then(|p| p.child("pattern")).into_iter().flat_map(|p| p.elements()).filter_map(|v| v.num::<f32>("val").or_else(|| num(v))).filter(|v| v.is_finite()).collect();
            if dash.len() < 2 || dash.iter().sum::<f32>() <= 0.0 {
                dash = vec![2.0, 2.0];
            }
        }
        Some(Pen { width: w, ink, dash, round: e.attr("cap") == Some("round"), ends: ["", ""] })
    }

    /// The bytes of a file that a `data` element tells of.
    fn data(&self, e: El<'a>) -> Option<Arc<Vec<u8>>> {
        let d = self.child(e, "data")?;
        self.files.get(d.attr("path")?)
    }

    /// The picture in an element, with its size.
    fn image(&self, e: El<'a>, depth: u32) -> Option<(Arc<Vec<u8>>, (f32, f32))> {
        if depth > 6 {
            return None;
        }
        if let Some(d) = self.data(e) {
            let s = self.child(e, "size");
            return Some((d, s.map_or((0.0, 0.0), |s| (s.num("w").unwrap_or(0.0), s.num("h").unwrap_or(0.0)))));
        }
        // The picture as it was comes last: filters were applied before.
        let order = ["content", "image-media", "filtered-image", "filtered", "leveled", "unfiltered", "image", "image-data", "textured-fill", "main-movie", "poster-image", "movie-media", "other-data"];
        order.iter().find_map(|n| self.image(self.child(e, n)?, depth + 1))
    }

    pub fn fill(&self, e: El<'a>) -> Option<Fill> {
        match e.name() {
            "color" => color(e).filter(|k| k.1 > 0.0).map(Fill::Color),
            "angle-gradient" | "transform-gradient" => {
                let stops = self.child(e, "stops")?;
                let mut v: Vec<(f32, Ink)> = stops.elements().filter_map(|s| self.real(s)).filter_map(|s| Some((s.num("fraction")?, self.child(s, "color").and_then(color)?))).collect();
                let a = e.num::<f32>("opacity").unwrap_or(1.0);
                v.iter_mut().for_each(|s| s.1 .1 *= a);
                v.sort_by(|a, b| a.0.total_cmp(&b.0));
                if v.is_empty() {
                    return None;
                }
                // Radians, counterclockwise from the right.
                Some(Fill::Gradient(v, -e.num::<f32>("angle").unwrap_or(0.0).to_degrees(), e.attr("type") == Some("radial")))
            }
            "textured-fill" | "image-fill" => {
                let (d, size) = self.image(e, 0)?;
                let how = match e.attr("technique") {
                    Some("tile") => "tile",
                    Some("stretch") => "stretch",
                    Some("natural") => "center",
                    Some("fit" | "scale to fit") => "fit",
                    _ => "fill",
                };
                Some(Fill::Image(d, how, size))
            }
            _ => None,
        }
    }

    fn shadow(&self, e: El<'a>) -> Option<Shadow> {
        if e.attr("is-null") == Some("true") || e.attr("disabled") == Some("true") {
            return None;
        }
        let mut ink = self.child(e, "color").and_then(color).unwrap_or(Ink([0; 3], 1.0));
        ink.1 *= e.num::<f32>("opacity").unwrap_or(1.0);
        let n = |a: &str| e.num::<f32>(a).unwrap_or(0.0);
        (ink.1 > 0.0).then_some(Shadow { ink, angle: n("angle"), offset: n("offset"), blur: n("radius") })
    }

    fn place(&self, e: El<'a>, i: &mut Item) -> (f32, f32) {
        let size = |s: Option<El<'a>>| s.map(|s| (s.num::<f32>("w").unwrap_or(0.0), s.num::<f32>("h").unwrap_or(0.0)));
        let natural = size(e.child("naturalSize"));
        let s = size(e.child("size")).or(natural).unwrap_or_default();
        let p = e.child("position").map_or((0.0, 0.0), |p| (p.num::<f32>("x").unwrap_or(0.0), p.num::<f32>("y").unwrap_or(0.0)));
        i.at = [p.0, p.1, s.0, s.1];
        i.turn = -e.num::<f32>("angle").unwrap_or(0.0);
        i.flip = (e.attr("horizontalFlip") == Some("true"), e.attr("verticalFlip") == Some("true"));
        natural.filter(|n| n.0 > 0.0 && n.1 > 0.0).unwrap_or(s)
    }

    /// Whether an element is something drawn, as [`item`](Self::item) reads.
    pub fn drawn(e: El) -> bool {
        matches!(e.name().strip_suffix("-ref").unwrap_or(e.name()), "shape" | "drawable-shape" | "media" | "image" | "line" | "connection-line" | "group" | "tabular-info" | "chart-info" | "chart" | "web-view" | "movie")
    }

    pub fn item(&self, e: El<'a>, depth: u32) -> Option<Item> {
        let e = self.real(e).filter(|_| depth < 20)?;
        let style = e.child("style").and_then(|s| s.elements().next()).and_then(|s| self.real(s));
        let mut i = Item::new([0.0; 4], Kind::Group(Vec::new()));
        let geo = self.child(e, "geometry");
        let natural = geo.map_or((0.0, 0.0), |g| self.place(g, &mut i));
        self.dress(style, &mut i);
        match e.name() {
            "shape" | "drawable-shape" => {
                let d = e.child("path").and_then(|p| self.outline(p, natural)).unwrap_or_default();
                // A rectangle has text in all of it; so has any other shape
                // here, as the text's layout has its own margins.
                let text = e.child("text").map(|t| self.text(t)).map(|t| within(t, &d, (i.at[2], i.at[3])));
                i.kind = Kind::Shape(if rectangle(&d, natural) { String::new() } else { d }, natural, text);
            }
            "line" | "connection-line" => {
                let end = |n: &str| e.child(n).map(|p| (p.num::<f32>("x").unwrap_or(0.0), p.num::<f32>("y").unwrap_or(0.0)));
                if let (Some(a), Some(b)) = (end("head"), end("tail")) {
                    let (x, y, w, h) = (a.0.min(b.0), a.1.min(b.1), (a.0 - b.0).abs(), (a.1 - b.1).abs());
                    i.at = [x, y, w, h];
                    i.kind = Kind::Shape(format!("M {} {} L {} {}", a.0 - x, a.1 - y, b.0 - x, b.1 - y), (w.max(0.01), h.max(0.01)), None);
                } else {
                    let d = e.child("path").and_then(|p| self.outline(p, natural)).unwrap_or_else(|| format!("M 0 0 L {} {}", natural.0, natural.1));
                    i.kind = Kind::Shape(d, natural, None);
                }
                i.fill = None;
            }
            "media" | "image" | "movie" | "web-view" => {
                let (d, _) = self.image(e, 0)?;
                let mut crop = [0.0; 4];
                // The part that shows.
                if let Some(c) = self.child(e, "crop-geometry") {
                    let mut m = i.clone();
                    self.place(c, &mut m);
                    let ([x, y, w, h], [a, b, cw, ch]) = (i.at, m.at);
                    if w > 0.0 && h > 0.0 && cw > 0.0 && ch > 0.0 {
                        crop = [(a - x) / w, (b - y) / h, (x + w - a - cw) / w, (y + h - b - ch) / h].map(|v| v.clamp(-0.9, 0.95));
                        i.at = m.at;
                    }
                }
                i.fill = None;
                i.kind = Kind::Picture(d, crop);
            }
            "group" => {
                let mut items: Vec<Item> = self.child(e, "drawables").or(Some(e)).into_iter().flat_map(|d| d.elements()).filter(|k| Self::drawn(*k)).filter_map(|k| self.item(k, depth + 1)).collect();
                if items.is_empty() {
                    return None;
                }
                if i.at[2] <= 0.0 || i.at[3] <= 0.0 {
                    let b = super::bounds(&items);
                    items.iter_mut().for_each(|k| (k.at[0], k.at[1]) = (k.at[0] - b[0], k.at[1] - b[1]));
                    i.at = b;
                }
                (i.fill, i.pen, i.shadow) = (None, None, None);
                i.kind = Kind::Group(items);
            }
            "tabular-info" => {
                let g = self.table(self.child(e, "tabular-model")?)?;
                (i.fill, i.pen, i.shadow) = (None, None, None);
                i.kind = Kind::Table(Box::new(g));
            }
            "chart-info" | "chart" => {
                i.kind = Kind::Chart(self.chart(e, style, &mut i.at)?.xml());
                (i.fill, i.pen, i.shadow, i.flip, i.turn) = (None, None, None, (false, false), 0.0);
            }
            _ => return None,
        }
        if let Some(h) = e.attr("href").or_else(|| e.child("hyperlink").and_then(|h| h.attr("url"))) {
            i.link = Some(h.into());
        }
        Some(i)
    }

    /// The look that a graphic style gives.
    fn dress(&self, style: Option<El<'a>>, i: &mut Item) {
        i.fill = self.get(style, "fill").and_then(|f| self.fill(f));
        i.pen = self.get(style, "stroke").and_then(|p| self.pen(p));
        i.shadow = self.get(style, "shadow").and_then(|s| self.shadow(s));
        i.alpha = self.number(style, "opacity").unwrap_or(1.0).clamp(0.0, 1.0);
        let end = |n: &str| match self.get(style, n).and_then(|e| e.attr("identifier")) {
            Some("filled arrow" | "filled arrowhead") => "triangle",
            Some("open arrow" | "simple arrow" | "line arrow") => "arrow",
            Some("filled circle" | "open circle") => "oval",
            Some("filled square" | "open square" | "filled diamond") => "diamond",
            Some("inverted arrow") => "stealth",
            _ => "",
        };
        if let Some(p) = &mut i.pen {
            // A path goes from the tail to the head.
            p.ends = [end("tailLineEnd"), end("headLineEnd")];
        }
    }

    /// The outline of a shape in its own measures.
    fn outline(&self, p: El<'a>, (w, h): (f32, f32)) -> Option<String> {
        let e = p.elements().next().and_then(|e| self.real(e))?;
        if let Some(b) = e.attr("path").or_else(|| e.child("bezier").and_then(|b| b.attr("path"))) {
            // A path may be made for another size.
            return Some(b.into());
        }
        let pair = |n: &str| e.child(n).map(|s| (s.num::<f32>("w").or_else(|| s.num("x")).unwrap_or(0.0), s.num::<f32>("h").or_else(|| s.num("y")).unwrap_or(0.0)));
        let size = pair("size").filter(|s| s.0 > 0.0 && s.1 > 0.0).unwrap_or((w, h));
        let point = pair("point").unwrap_or_default();
        let (sx, sy) = (w / size.0.max(0.01), h / size.1.max(0.01));
        Some(match (e.name(), e.attr("type").unwrap_or("")) {
            ("scalar-path", "roundedRectangle") | ("scalar-path", "0") => super::shapes::rounded(w, h, e.num::<f32>("scalar").unwrap_or(10.0)),
            ("scalar-path", _) => super::shapes::polygon(w, h, e.num::<f32>("scalar").unwrap_or(5.0) as usize),
            ("point-path", "star") | ("point-path", "100") => super::shapes::star(w, h, point.0 as usize, point.1),
            ("point-path", "plus") => super::shapes::plus(w, h, point.0 * sx, point.1 * sy),
            ("point-path", k) => super::shapes::arrow(w, h, point.0 * sx, point.1 * sy, k.contains("ouble"), k.contains("eft")),
            ("callout-path" | "callout2-path", _) => {
                let tail = pair("tailPosition").unwrap_or((w / 2.0, h * 1.3));
                super::shapes::callout(w, h, e.num::<f32>("cornerRadius").unwrap_or(5.0), (tail.0 * sx, tail.1 * sy), e.num::<f32>("tailSize").unwrap_or(10.0))
            }
            _ => return None,
        })
    }

    /// The text in a shape (`text` or a frame), as its layout style says.
    pub fn text(&self, t: El<'a>) -> Text {
        let sheet = self.child(t, "text-storage").and_then(|s| self.child(s, "stylesheet")).and_then(|s| self.sheets.iter().position(|q| q.key == s.key()));
        let layout = t.attr("layoutstyle").and_then(|n| self.style("layoutstyle", n, sheet));
        self.text_with(t, layout)
    }

    pub fn text_with(&self, t: El<'a>, layout: Option<El<'a>>) -> Text {
        let story = self.story(Some(t), layout);
        let mut pad = [0.0; 4];
        if let Some(p) = self.get(layout, "padding") {
            pad = ["top", "right", "bottom", "left"].map(|n| p.num::<f32>(n).or_else(|| num(p)).unwrap_or(0.0).clamp(0.0, 500.0));
        }
        let side = self.number(layout, "minimumHorizontalInset").unwrap_or(0.0);
        (pad[1], pad[3]) = (pad[1].max(side), pad[3].max(side));
        let columns = self.get(layout, "columns").map_or((1, 0.0), |c| {
            let v: Vec<El> = c.elements().filter(|c| c.name() == "column").collect();
            (v.len().clamp(1, 16) as u32, v.first().and_then(|c| c.num::<f32>("spacing")).unwrap_or(0.0))
        });
        Text { story, pad, valign: valign(self.number(layout, "verticalAlignment").unwrap_or(0.0) as i32), shrink: self.number(layout, "shrinkTextToFit").unwrap_or(0.0) != 0.0, columns }
    }

    // --- tables ----------------------------------------------------------

    fn table(&self, m: El<'a>) -> Option<Grid> {
        let grid = self.child(m, "grid")?;
        let mut g = Grid::default();
        let shown = |e: &El| e.attr("hidden") != Some("true");
        let list = |n: &str, k: &str, a: &str| -> Vec<(f32, bool)> {
            let v = grid.child(n).into_iter().flat_map(|c| c.elements()).filter(|c| c.name() == k).take(20_000);
            v.map(|c| (c.num::<f32>(a).unwrap_or(0.0).clamp(0.0, 5000.0), shown(&c) && c.num::<u32>("hidden-flags").unwrap_or(0) == 0)).collect()
        };
        let cols = list("columns", "grid-column", "width");
        let rows = list("rows", "grid-row", "height");
        if cols.is_empty() || rows.is_empty() || cols.len() > 4000 {
            return None;
        }
        let count = |n: &str| m.num::<usize>(n).unwrap_or(0);
        g.head = (count("num-header-rows").min(rows.len()), count("num-header-columns").min(cols.len()));
        let foot = rows.len() - count("num-footer-rows").min(rows.len());
        let style = self.child(m, "tabular-style").or_else(|| m.child("style").and_then(|s| s.elements().next()).and_then(|s| self.real(s)));
        if m.attr("name-is-visible") == Some("true") {
            let (mut p, mut c) = (Para { align: "center", ..Para::default() }, Chars { font: "Helvetica".into(), size: 11.0, ..Chars::default() });
            if let Some(s) = self.get(style, "SFTTableNameStylePropertyParagraphStyle") {
                (p, c) = self.para(s);
            }
            g.name = m.attr_text("name").map(|n| (n.to_string(), c, p.align));
        }
        // The styles of each area, for cells without their own.
        let area = |r: usize, c: usize| {
            if r < g.head.0 { "SFTDefaultHeaderRowCellStyleProperty" } else if r >= foot { "SFTDefaultFooterRowCellStyleProperty" } else if c < g.head.1 { "SFTDefaultHeaderColumnCellStyleProperty" } else { "SFTDefaultBodyCellStyleProperty" }
        };
        let banded = self.number(style, "SFTTableBandedRowsProperty").is_some_and(|v| v != 0.0);
        let band = self.get(style, "SFTTableBandedCellFillProperty").and_then(|f| self.fill(f));
        let back = self.get(style, "fill").and_then(|f| self.fill(f));
        let mut at = 0i64;
        let mut cells: BTreeMap<(usize, usize), (El<'a>, Option<El<'a>>)> = BTreeMap::new();
        for e in grid.child("datasource").into_iter().flat_map(|d| d.elements()) {
            // Cells are numbered 256 to a row; each tells how far it is from
            // the one before.
            at += e.num::<i64>("ct").unwrap_or(1);
            let (r, c) = ((at >> 8) as usize, (at & 255) as usize);
            if r < rows.len() && c < cols.len() {
                let s = e.attr("s").and_then(|s| self.style("cell-style", s, None));
                cells.insert((r, c), (e, s));
            }
        }
        // Only rows and columns that are shown.
        let place = |v: &[(f32, bool)]| -> Vec<Option<u32>> {
            let mut n = 0;
            v.iter().map(|x| x.1.then(|| { n += 1; n - 1 })).collect()
        };
        let (cx, rx) = (place(&cols), place(&rows));
        g.cols = cols.iter().filter(|c| c.1).map(|c| c.0.max(1.0)).collect();
        g.rows = rows.iter().filter(|c| c.1).map(|c| c.0).collect();
        let (down, across) = (self.lines(grid, "vertical-gridline-styles"), self.lines(grid, "horizontal-gridline-styles"));
        // Lines without a style of their own have the one of their area.
        let usual_line = |name: &str| self.stroke(self.get(style, &format!("SFTDefault{name}VectorStyleProperty")));
        let set = ["Border", "Body", "HeaderBorder", "HeaderBody", "HeaderSeparator", "FooterBorder", "FooterBody", "FooterSeparator"].map(usual_line);
        let (nr, nc, hr, hc) = (rows.len(), cols.len(), g.head.0, g.head.1);
        let line = |upright: bool, i: usize, k: usize| {
            let m = if upright { &down } else { &across };
            if let Some(l) = m.get(&(i, k)) {
                return *l;
            }
            let edge = i == 0 || i == if upright { nc } else { nr };
            let kind = match (upright, edge) {
                (true, _) if k < hr => if edge { 2 } else { 3 },
                (true, _) if k >= foot => if edge { 5 } else { 6 },
                (true, false) if i == hc => 4,
                (true, _) => !edge as usize,
                (false, true) => if i == 0 && hr > 0 { 2 } else if i > 0 && foot < nr { 5 } else { 0 },
                (false, _) if i == hr => 4,
                (false, _) if i == foot => 7,
                (false, _) if i < hr => 3,
                (false, _) if i > foot => 6,
                _ => 1,
            };
            set[kind]
        };
        let mut looks: HashMap<u32, Cell> = HashMap::new();
        let mut usual = HashMap::new();
        for r in 0..rows.len() {
            for c in 0..cols.len() {
                let (Some(x), Some(y)) = (cx[c], rx[r]) else { continue };
                let own = cells.get(&(r, c)).copied();
                let s = own.and_then(|o| o.1).or_else(|| {
                    let a = area(r, c);
                    *usual.entry(a).or_insert_with(|| self.get(style, a))
                });
                let key = s.map_or(0, |s| s.key() + 1);
                let mut cell = looks.entry(key).or_insert_with(|| self.cell_look(s)).clone();
                if cell.fill.is_none() {
                    cell.fill = if banded && r >= g.head.0 && r < foot && c >= g.head.1 && (r - g.head.0) % 2 == 1 { band.clone() } else { back.clone() };
                }
                let (mut rs, mut cs) = (1, 1);
                if let Some((e, _)) = own {
                    if e.name() == "s" {
                        cell.span = Some((0, 0));
                    } else {
                        (rs, cs) = (e.num::<usize>("row-span").unwrap_or(1).clamp(1, rows.len() - r), e.num::<usize>("col-span").unwrap_or(1).clamp(1, cols.len() - c));
                        if rs > 1 || cs > 1 {
                            let seen = |v: &[Option<u32>]| v.iter().flatten().count().max(1) as u32;
                            cell.span = Some((seen(&rx[r..r + rs]), seen(&cx[c..c + cs])));
                        }
                        self.cell_text(e, s, &mut cell);
                    }
                }
                cell.borders = [line(false, r, c), line(true, c + cs, r), line(false, r + rs, c), line(true, c, r)];
                g.cells.insert((y, x), cell);
            }
        }
        Some(g)
    }

    /// The lines of a grid by line and cell.
    fn lines(&self, grid: El<'a>, name: &str) -> HashMap<(usize, usize), Option<(f32, Ink, bool)>> {
        let mut out = HashMap::new();
        for run in grid.child(name).into_iter().flat_map(|g| g.elements()).filter(|r| r.name() == "style-run") {
            let i = run.num::<usize>("gridline-index").unwrap_or(0);
            for v in run.elements() {
                let pen = self.stroke(self.real(v));
                let (a, b) = (v.num::<usize>("start-index").unwrap_or(0), v.num::<usize>("stop-index").unwrap_or(0));
                for k in a..b.min(a + 20_000) {
                    out.insert((i, k), pen);
                }
            }
        }
        out
    }

    fn stroke(&self, vector: Option<El<'a>>) -> Option<(f32, Ink, bool)> {
        let p = self.pen(self.get(vector, "SFTStrokeProperty")?)?;
        Some((p.width, p.ink, !p.dash.is_empty()))
    }

    fn cell_look(&self, s: Option<El<'a>>) -> Cell {
        let mut c = Cell { pad: [4.0; 4], ..Cell::default() };
        c.fill = self.get(s, "fill").and_then(|f| self.fill(f));
        let layout = self.get(s, "SFTCellStylePropertyLayoutStyle");
        if let Some(p) = self.get(layout, "padding") {
            c.pad = ["top", "right", "bottom", "left"].map(|n| p.num::<f32>(n).unwrap_or(0.0).clamp(0.0, 200.0));
        }
        c.valign = valign(self.number(layout, "verticalAlignment").unwrap_or(0.0) as i32);
        let (look, chars) = self.get(s, "SFTCellStylePropertyParagraphStyle").map(|p| self.para(p)).unwrap_or_default();
        c.story.paras.push(Par { look, end: chars, ..Par::default() });
        c
    }

    fn cell_text(&self, e: El<'a>, s: Option<El<'a>>, cell: &mut Cell) {
        let (value, at) = self.cell_value(e, 0);
        if let Some(t) = at.child("so").or(Some(at)).and_then(|o| self.child(o, "text-storage")) {
            cell.story = self.story(Some(t), None);
            return;
        }
        let Some(v) = value else { return };
        let f = at.child("cf").or_else(|| at.child("cf-ref")).and_then(|f| self.real(f));
        let wanted = match v {
            Value::Date(_) => ("date-format", "SFTCellStylePropertyDateTimeFormat"),
            Value::Duration(_) => ("duration-format", "SFTCellStylePropertyDurationFormat"),
            _ => ("number-format", "SFTCellStylePropertyNumberFormat"),
        };
        let f = f.and_then(|f| self.child(f, wanted.0)).or_else(|| self.get(s, wanted.1));
        let code = match &v {
            Value::Date(_) => f.and_then(|f| f.attr_text("fmt")).unwrap_or_default().into_owned(),
            Value::Number(_) => f.map(number_code).unwrap_or_default(),
            _ => String::new(),
        };
        let p = &mut cell.story.paras[0];
        // As its kind asks for.
        let auto = s.and_then(|s| self.get(Some(s), "SFTCellStylePropertyParagraphStyle")).and_then(|p| self.number(Some(p), "alignment")).is_some_and(|a| a == 4.0);
        if auto {
            p.look.align = match v {
                Value::Number(_) | Value::Duration(_) | Value::Date(_) => "right",
                Value::Bool(_) | Value::Error => "center",
                Value::Text(_) => "left",
            };
        }
        let text = v.show(&code);
        let end = p.end.clone();
        let looks: Vec<(Para, Chars)> = vec![(p.look.clone(), end)];
        cell.story.paras = text.split(['\n', '\r']).map(|t| Par { look: looks[0].0.clone(), label: None, bits: if t.is_empty() { Vec::new() } else { vec![Bit::Text(looks[0].1.clone(), t.into())] }, end: looks[0].1.clone() }).collect();
    }

    /// The value of a cell, and the element that has it.
    fn cell_value(&self, e: El<'a>, depth: u32) -> (Option<Value>, El<'a>) {
        let n = |a: &str| e.num::<f64>(a).unwrap_or(0.0);
        let v = match e.name() {
            "n" | "rn" | "sl" | "st" => Value::Number(n("v")),
            "t" | "rt" => match e.child("ct") {
                Some(c) => match c.attr_text("s") {
                    Some(s) => Value::Text(s.into_owned()),
                    None => return (None, if c.child("so").is_some() || self.child(c, "text-storage").is_some() { c } else { e }),
                },
                None => e.attr_text("s").filter(|_| e.name() == "rt").map_or(Value::Text(String::new()), |s| Value::Text(s.into_owned())),
            },
            "d" | "rd" => Value::Date(n("cell-date")),
            "du" | "rdu" => Value::Duration(if e.attr("v").is_some() { n("v") } else { n("du") }),
            "cb" | "rb" => Value::Bool(matches!(e.attr("v"), Some("true" | "1"))),
            "re" => Value::Error,
            "f" if depth < 3 => {
                let Some(r) = e.child("r").and_then(|r| r.elements().next()) else { return (None, e) };
                return self.real(r).map_or((None, e), |r| self.cell_value(r, depth + 1));
            }
            "pm" if depth < 3 => {
                return self.child(e, "proxied-cell").map_or((None, e), |r| self.cell_value(r, depth + 1));
            }
            _ => return (None, e),
        };
        (Some(v), e)
    }

    // --- charts ----------------------------------------------------------

    /// A chart; `at` grows by its legend.
    fn chart(&self, e: El<'a>, style: Option<El<'a>>, at: &mut [f32; 4]) -> Option<Chart> {
        let m = e.find("formula-chart-model").or_else(|| e.child("chart-model-object")).unwrap_or(e);
        // Eight kinds, then the same in three dimensions, then later ones.
        let kind = e.num::<i32>("chart-type").unwrap_or(2);
        let mut c = Chart::default();
        (c.kind, c.dir, c.group) = match if (9..17).contains(&kind) { kind - 8 } else { kind } {
            1 => ("pieChart", "", ""),
            3 => ("barChart", "col", "stacked"),
            4 => ("barChart", "bar", "clustered"),
            5 => ("barChart", "bar", "stacked"),
            6 => ("lineChart", "", "standard"),
            7 => ("areaChart", "", "standard"),
            8 => ("areaChart", "", "stacked"),
            17 => ("scatterChart", "", ""),
            _ => ("barChart", "col", "clustered"),
        };
        let names = |n: &str| m.child(n).map(|l| self.strings(l)).unwrap_or_default();
        let (mut series, mut cats) = (names("chart-row_names"), names("chart-column_names"));
        let rows = |n: &str| -> Vec<Vec<Option<f64>>> {
            let Some(d) = m.child(n) else { return Vec::new() };
            let lists = |d: El<'a>| d.elements().filter_map(|r| self.real(r)).filter(|r| r.name().ends_with("array")).collect::<Vec<_>>();
            let mut v = lists(d);
            // They may be in one more list.
            if v.len() == 1 && !lists(v[0]).is_empty() {
                v = lists(v[0]);
            }
            v.into_iter().map(|r| r.elements().map(|v| self.real(v).and_then(|v| v.num::<f64>("number")).filter(|v| v.is_finite())).collect()).collect()
        };
        let mut table = rows("chart-data");
        if table.is_empty() {
            table = rows("cached-data");
        }
        if m.num::<i32>("chart-direction") == Some(1) && m.child("cached-data").is_none() {
            let n = table.iter().map(|r| r.len()).max().unwrap_or(0);
            table = (0..n).map(|k| table.iter().map(|r| r.get(k).copied().flatten()).collect()).collect();
            std::mem::swap(&mut series, &mut cats);
        }
        if table.is_empty() {
            return None;
        }
        let ink = |i: usize| {
            let s = self.get(style, &format!("Series_{}", i % 6));
            let name = match (c.kind, c.dir) {
                ("pieChart", _) => "SFC2DPieFillProperty",
                ("barChart", "bar") => "SFC2DBarFillProperty",
                ("areaChart", _) => "SFC2DAreaFillProperty",
                ("lineChart", _) => "SFC2DLineStrokeProperty",
                ("scatterChart", _) => "SFC2DScatterDataPointFillProperty",
                _ => "SFC2DColumnFillProperty",
            };
            let e = self.get(s, name)?;
            if e.name() == "stroke" {
                return self.pen(e).map(|p| p.ink);
            }
            match self.fill(e)? {
                Fill::Color(k) => Some(k),
                Fill::Gradient(v, ..) => v.first().map(|v| v.1),
                Fill::Image(..) => None,
            }
        };
        if c.kind == "pieChart" && table.len() > 1 {
            // Each series is a piece.
            c.points = (0..table.len()).map(ink).collect();
            let v = table.iter().map(|r| r.first().copied().flatten().map(f64::abs)).collect();
            (c.cats, c.series) = (series, vec![(String::new(), v, None)]);
        } else {
            c.cats = cats;
            c.series = table.into_iter().enumerate().map(|(i, v)| (series.get(i).cloned().unwrap_or_default(), v, ink(i))).collect();
        }
        c.size = self.get(style, "SFCLegendParagraphStyleProperty").map_or(10.0, |p| self.para(p).1.size);
        if self.number(style, "SFCShowChartTitleProperty").is_some_and(|v| v != 0.0) {
            c.title = m.child("chart-name").and_then(|n| n.attr_text("string")).unwrap_or_default().into_owned();
        }
        if let Some(g) = e.child("chart-legendInfo").and_then(|l| self.child(l, "geometry")) {
            let mut l = Item::new([0.0; 4], Kind::Group(Vec::new()));
            self.place(g, &mut l);
            let beside = l.at[0] >= at[0] + at[2] * 0.8;
            c.legend = Some(if beside { "r" } else if l.at[1] < at[1] + at[3] / 2.0 { "t" } else { "b" });
            // The box of both.
            let (x1, y1) = ((at[0] + at[2]).max(l.at[0] + l.at[2]), (at[1] + at[3]).max(l.at[1] + l.at[3]));
            (at[0], at[1]) = (at[0].min(l.at[0]), at[1].min(l.at[1]));
            (at[2], at[3]) = (x1 - at[0], y1 - at[1]);
        }
        Some(c)
    }

    fn strings(&self, e: El<'a>) -> Vec<String> {
        let mut out = Vec::new();
        for k in e.elements().filter_map(|k| self.real(k)) {
            match k.attr_text("string") {
                Some(s) => out.push(s.into_owned()),
                None => out.extend(self.strings(k)),
            }
        }
        out
    }
}

fn align(v: i32, auto: &'static str) -> &'static str {
    match v {
        1 => "right",
        2 => "center",
        3 => "both",
        0 => "left",
        _ => auto,
    }
}

fn valign(v: i32) -> &'static str {
    match v {
        1 => "ctr",
        2 => "b",
        _ => "t",
    }
}

/// Whether an outline is the rectangle of its size.
pub fn rectangle(d: &str, (w, h): (f32, f32)) -> bool {
    let n: Vec<f32> = d.split_ascii_whitespace().filter_map(|t| t.parse().ok()).collect();
    !d.contains(['C', 'Q']) && n.len() >= 8 && n.chunks_exact(2).take(4).zip([(0.0, 0.0), (w, 0.0), (w, h), (0.0, h)]).all(|(p, q)| (p[0] - q.0).abs() < 0.02 && (p[1] - q.1).abs() < 0.02) && n.len() <= 10
}

/// Text in a round shape stays within it.
pub fn within(mut t: Text, d: &str, (w, h): (f32, f32)) -> Text {
    let round = d.matches('C').count() >= 4 && !d.contains('L');
    if round {
        // The square in a circle.
        let (x, y) = (w * 0.1464, h * 0.1464);
        t.pad = [t.pad[0].max(y), t.pad[1].max(x), t.pad[2].max(y), t.pad[3].max(x)];
    }
    t
}

/// The format code of a `number-format`.
fn number_code(f: El) -> String {
    let places = f.num::<i32>("format-decimal-places").unwrap_or(0);
    let auto = places > 30 || places < 0;
    let kind = f.num::<i32>("format-type").unwrap_or(0);
    if f.attr("custom") == Some("true") {
        if let Some(s) = f.attr_text("format-string") {
            return s.replace('\'', "\"");
        }
    }
    super::number_code(&super::NumberFormat {
        kind: match kind { 1 => super::NumberKind::Currency, 2 => super::NumberKind::Percent, 3 => super::NumberKind::Scientific, 4 => super::NumberKind::Fraction, _ => super::NumberKind::Decimal },
        places: if auto { None } else { Some(places as usize) },
        currency: f.attr("format-currency-code").unwrap_or("USD").into(),
        negative: f.num("format-negative-style").unwrap_or(0),
        thousands: f.attr("format-show-thousands-separator") == Some("true"),
        accounting: f.attr("format-use-accounting-style") == Some("true"),
        fraction: f.num("format-fraction-accuracy").unwrap_or(-1),
        // Formats that nobody chose show what there is.
        plain: kind == 0 && places == 0 && f.attr("format-string").is_some_and(|s| s.contains(".###")),
    })
}

// --- paragraphs ----------------------------------------------------------------

struct Texts<'d, 'a> {
    doc: &'d Doc<'a>,
    sheet: Option<usize>,
    out: Story,
    /// The numbers of lists by level.
    counts: Vec<u32>,
    layout: Option<El<'a>>,
    notes: Vec<Story>,
    next_note: usize,
    /// A page began here when the text was last laid out.
    new_page: bool,
}

impl<'a> Texts<'_, 'a> {
    /// The notes of a text, which are one text of their own.
    fn notes_of(&self, e: El<'a>) -> Vec<Story> {
        let all = self.doc.story(Some(e), None);
        let mut v: Vec<Story> = Vec::new();
        for p in all.paras {
            let starts = p.bits.iter().any(|b| matches!(b, Bit::NoteMark(..)));
            if starts || v.is_empty() {
                v.push(Story::default());
            }
            if starts || !p.bits.is_empty() {
                v.last_mut().unwrap().paras.push(p);
            }
        }
        v
    }

    fn blocks(&mut self, e: El<'a>, depth: u32) {
        if depth > 40 {
            return;
        }
        for k in e.elements() {
            match k.name() {
                "page-start" => self.new_page = k.num::<u32>("page-index").unwrap_or(0) > 0,
                "p" => self.paragraph(k),
                "section" | "layout" | "text-body" => {
                    let keep = self.layout;
                    if k.name() == "layout" {
                        self.layout = k.attr("style").and_then(|s| self.doc.style("layoutstyle", s, self.sheet)).or(keep);
                    }
                    self.blocks(k, depth + 1);
                    self.layout = keep;
                }
                _ => {}
            }
        }
    }

    fn paragraph(&mut self, e: El<'a>) {
        let d = self.doc;
        let style = e.attr("style").and_then(|s| d.style("paragraphstyle", s, self.sheet)).or_else(|| d.get(self.layout, "layoutParagraphStyle")).or_else(|| d.style("paragraphstyle", "paragraph-style-default", self.sheet));
        let (look, chars) = style.map(|s| d.para(s)).unwrap_or_default();
        let mut p = Par { look, end: chars.clone(), ..Par::default() };
        if std::mem::take(&mut self.new_page) && !self.broken() {
            p.look.page_break_before = true;
        }
        // Lists.
        let level = e.num::<usize>("list-level").unwrap_or(0).min(8);
        let list = e.attr("list-style").and_then(|s| d.style("liststyle", s, self.sheet)).or_else(|| d.get(style, "listStyle"));
        if list.is_some() && (level > 0 || e.attr("list-level").is_some()) {
            let n = |name: &str| d.level(list, name, level).and_then(num).unwrap_or(0.0);
            let (label, text) = (n("listLabelIndents"), n("listTextIndents"));
            let kind = d.level(list, "listLabelTypes", level);
            let what = match kind.and_then(|k| k.attr("type")) {
                Some("text") => kind.and_then(|k| d.child(k, "text-label")).and_then(|l| {
                    let format = l.attr_text("format")?.into_owned();
                    let kind = l.attr("type").unwrap_or("bullet");
                    if kind == "bullet" {
                        return Some(format);
                    }
                    self.counts.resize(level + 1, 0);
                    let first = l.num::<u32>("first").unwrap_or(1);
                    self.counts[level] = e.num("restart-list").unwrap_or(if self.counts[level] == 0 { first } else { self.counts[level] + 1 });
                    Some(super::label(kind, &format, &self.counts))
                }),
                Some("image") => Some("•".into()),
                _ => None,
            };
            let left = p.look.left;
            p.look.left = left + label + text;
            p.look.first = if what.is_some() { -text } else { p.look.first };
            if let Some(text) = what.filter(|t| !t.trim().is_empty()) {
                let mut c = chars.clone();
                d.chars(d.get(list, &format!("labelCharacterStyle{}", level + 1)), &mut c, false);
                let size = d.level(list, "listLabelGeometries", level).and_then(|g| g.num::<f32>("scale")).unwrap_or(1.0).clamp(0.1, 5.0);
                p.label = Some(Label { text, size: size * c.size / chars.size.max(1.0), chars: Chars { size: chars.size, ..c } });
            }
        }
        if p.label.is_none() {
            self.counts.clear();
        }
        self.inline(e, &chars, &mut p, 0);
        self.out.paras.push(p);
    }

    /// Whether the text so far ends with a break to a new page.
    fn broken(&self) -> bool {
        self.out.paras.last().and_then(|p| p.bits.last()).is_some_and(|b| matches!(b, Bit::Break("page")))
    }

    fn inline(&mut self, e: El<'a>, chars: &Chars, p: &mut Par, depth: u32) {
        if depth > 40 {
            return;
        }
        let d = self.doc;
        let text = |p: &mut Par, t: &str| {
            if !t.is_empty() {
                match p.bits.last_mut() {
                    Some(Bit::Text(c, s)) if c == chars => s.push_str(t),
                    _ => p.bits.push(Bit::Text(chars.clone(), t.into())),
                }
            }
        };
        for n in e.nodes() {
            let k = match n {
                super::super::dom::Child::Text(t) => {
                    // Line ends in the file are none in the text.
                    if t.trim().is_empty() && t.contains('\n') {
                        continue;
                    }
                    text(p, &t.replace(['\n', '\r'], " "));
                    continue;
                }
                super::super::dom::Child::Element(k) => k,
            };
            match k.name() {
                "span" => {
                    let mut c = chars.clone();
                    d.chars(k.attr("style").and_then(|s| d.style("characterstyle", s, self.sheet)), &mut c, false);
                    self.inline(k, &c, p, depth + 1);
                }
                "link" => {
                    let to = k.attr_text("href").unwrap_or_default().into_owned();
                    let known = !to.is_empty();
                    if known {
                        p.bits.push(Bit::Link(to));
                    }
                    self.inline(k, chars, p, depth + 1);
                    if known {
                        p.bits.push(Bit::EndLink);
                    }
                }
                "page-start" => {
                    let starts = k.num::<u32>("page-index").unwrap_or(0) > 0 && !p.bits.is_empty();
                    if starts && !matches!(p.bits.last(), Some(Bit::Break("page"))) {
                        p.bits.push(Bit::Break("page"));
                    }
                }
                "tab" => text(p, "\t"),
                "lnbr" | "crbr" => text(p, "\u{2028}"),
                "pgbr" | "intratopicbr" => p.bits.push(Bit::Break("page")),
                "colbr" | "layoutbr" => p.bits.push(Bit::Break("column")),
                "page-number" => p.bits.push(Bit::Page(chars.clone(), super::number_kind(k.attr("format").unwrap_or("")))),
                "page-count" => p.bits.push(Bit::Pages(chars.clone())),
                "date-time" | "merge-field" => {
                    let shown = k.attr_text("val").or_else(|| k.attr_text("formatted-value")).map(|t| t.into_owned());
                    match shown {
                        Some(t) => text(p, &t),
                        None => self.inline(k, chars, p, depth + 1),
                    }
                }
                "annotation-field" => {
                    let c = k.attr("ID").and_then(|id| self.doc.comments.get(id));
                    p.bits.extend(c.map(|c| Bit::Comment(c.clone())));
                    self.inline(k, chars, p, depth + 1);
                }
                "footnote-mark" => p.bits.push(Bit::NoteMark(chars.clone(), false)),
                "footnote" => {
                    let s = self.notes.get(self.next_note).cloned().unwrap_or_default();
                    self.next_note += 1;
                    p.bits.push(Bit::Note(chars.clone(), s, false));
                }
                "attachment" | "attachment-ref" => {
                    if let Some(i) = d.real(k).and_then(|a| a.elements().find(|x| Doc::drawn(*x))).and_then(|x| d.item(x, 0)) {
                        p.bits.push(Bit::Item(Box::new(i)));
                    }
                }
                x if Doc::drawn(k) && x != "line" => {
                    if let Some(i) = d.item(k, 0) {
                        p.bits.push(Bit::Item(Box::new(i)));
                    }
                }
                // Text that only shows where to type.
                "ghost-text" | "ghost-text-ref" | "deleted" => {}
                "br" | "footnotebr" | "insertion-point" | "selection-start" | "selection-end" | "bookmark" | "container-hint" => {
                    if k.elements().next().is_some() {
                        self.inline(k, chars, p, depth + 1);
                    }
                }
                _ => self.inline(k, chars, p, depth + 1),
            }
        }
    }
}

// --- the three kinds -------------------------------------------------------------

/// Slides.
pub fn keynote(dom: &Dom, files: &Files) -> Option<Slides> {
    let d = Doc::new(dom, files);
    let root = dom.root();
    let size = root.child("size").or_else(|| root.find("size"))?;
    let size = (size.num::<f32>("w")?.clamp(10.0, 10_000.0), size.num::<f32>("h")?.clamp(10.0, 10_000.0));
    let mut out = Slides::new(size);
    for s in d.child(root, "slide-list")?.elements().filter(|s| s.name().starts_with("slide")).filter_map(|s| d.real(s)).take(5000) {
        let master = d.child(s, "master").or_else(|| s.child("master-ref").and_then(|m| d.real(m)));
        let own = |e: El<'_>| e.child("style-ref").or_else(|| e.child("style").and_then(|s| s.elements().next())).map(|s| s.attr("IDREF").unwrap_or("").to_string());
        let style = own(s).and_then(|n| d.ids.get(n.as_str()).copied());
        let above = master.and_then(own).and_then(|n| d.ids.get(n.as_str()).copied());
        let back = d.get(style, "fill").or_else(|| d.get(above, "fill")).and_then(|f| d.fill(f));
        let mut items = Vec::new();
        let layers = |e: El<'_>| -> Vec<String> { e.at(&["page", "layers"]).into_iter().flat_map(|l| l.elements()).map(|l| l.attr("ID").unwrap_or("").to_string()).collect() };
        let _ = layers;
        // What the master has is behind.
        if let Some(m) = master {
            d.layers(m, &mut items);
        }
        for (n, shown) in [("title-placeholder", "titlePlaceholderVisibility"), ("body-placeholder", "bodyPlaceholderVisibility"), ("object-placeholder", "objectPlaceholderVisibility"), ("slide-number-placeholder", "slideNumberPlaceholderVisibility")] {
            let on = |st: Option<El<'_>>| st.and_then(|st| d.ids.get(st.attr("ID")?).copied()).and_then(|st| d.number(Some(st), shown));
            if on(style).or_else(|| on(above)).unwrap_or(if n.starts_with("slide") { 0.0 } else { 1.0 }) == 0.0 {
                continue;
            }
            let Some(e) = d.child(s, n) else { continue };
            let from = master.and_then(|m| d.child(m, n));
            if let Some(i) = d.placeholder(e, from, out.deck.len() + 1) {
                items.push(i);
            }
        }
        d.layers(s, &mut items);
        out.slide(back.as_ref(), &items, s.attr("hidden") != Some("true") && s.attr("skipped") != Some("true"));
    }
    (out.deck.len() > 0).then_some(out)
}

impl<'a> Doc<'a> {
    /// What is drawn on a slide, from the back.
    fn layers(&self, e: El<'a>, out: &mut Vec<Item>) {
        for l in e.child("page").into_iter().filter_map(|p| self.child(p, "layers")).flat_map(|l| l.elements()).filter(|l| l.name() == "layer") {
            for k in self.child(l, "drawables").into_iter().flat_map(|d| d.elements()) {
                if Self::drawn(k) {
                    out.extend(self.item(k, 0));
                }
            }
        }
    }

    /// The title, the text, an object or the number of a slide.
    fn placeholder(&self, e: El<'a>, master: Option<El<'a>>, number: usize) -> Option<Item> {
        let mut i = Item::new([0.0; 4], Kind::Group(Vec::new()));
        let style = e.child("style").and_then(|s| s.elements().next()).and_then(|s| self.real(s));
        let up = master.and_then(|m| m.child("style")).and_then(|s| s.elements().next()).and_then(|s| self.real(s));
        // Its place is in its style.
        let geo = self.get(style, "geometry").or_else(|| self.get(up, "geometry")).or_else(|| self.child(e, "geometry"))?;
        self.place(geo, &mut i);
        self.dress(style, &mut i);
        let text = e.child("text").or_else(|| master.and_then(|m| m.child("text")));
        let layout = self.get(style, "layoutStyle").or_else(|| self.get(up, "layoutStyle"));
        let mut t = match text {
            Some(t) => {
                let own = self.text(t);
                match t.attr("layoutstyle") {
                    Some(_) => own,
                    None => self.text_with(t, layout),
                }
            }
            None if e.name().starts_with("slide-number") => {
                let mut t = self.text_with(e, layout);
                let look = self.get(layout, "layoutParagraphStyle").map(|p| self.para(p)).unwrap_or_default();
                t.story.paras = vec![Par { look: look.0, label: None, bits: vec![Bit::Text(look.1.clone(), number.to_string())], end: look.1 }];
                t
            }
            None => return None,
        };
        if t.story.is_empty() && i.fill.is_none() && i.pen.is_none() {
            return None;
        }
        t.shrink = true;
        i.kind = Kind::Shape(String::new(), (i.at[2], i.at[3]), Some(t));
        Some(i)
    }
}

/// A text document.
pub fn pages(dom: &Dom, files: &Files) -> Option<(Pages, Section)> {
    let d = Doc::new(dom, files);
    let root = dom.root();
    let mut out = Pages::new();
    let mut sec = Section::default();
    if let Some(p) = root.child("slprint-info") {
        let n = |e: El<'_>, a: &str, v: f32| e.num::<f32>(a).filter(|v| v.is_finite()).unwrap_or(v).clamp(0.0, 10_000.0);
        (sec.width, sec.height) = (n(p, "page-width", 595.0).max(36.0), n(p, "page-height", 842.0).max(36.0));
        if let Some(m) = p.child("page-margins") {
            sec.margin = [n(m, "top", 72.0), n(m, "right", 72.0), n(m, "bottom", 72.0), n(m, "left", 72.0)];
            (sec.header, sec.footer) = (n(m, "header", 36.0), n(m, "footer", 36.0));
        }
    }
    let body = d.child(root, "text-storage");
    let sheet = body.and_then(|b| d.child(b, "stylesheet")).and_then(|s| d.sheets.iter().position(|q| q.key == s.key()));
    // Headers and footers by their names.
    let mut heads: HashMap<(bool, &str), Story> = HashMap::new();
    for (list, kind, footer) in [("headers", "header", false), ("footers", "footer", true)] {
        for h in root.child(list).into_iter().flat_map(|l| l.elements()).filter(|h| h.name() == kind) {
            let s = d.story(Some(h), None);
            if !s.is_empty() {
                heads.insert((footer, h.attr("name").unwrap_or("")), s);
            }
        }
    }
    // Things on pages, by the page.
    let mut floats: BTreeMap<usize, Vec<(u32, Item, Where)>> = BTreeMap::new();
    for g in root.child("drawables").into_iter().flat_map(|g| g.elements()).filter(|g| g.name() == "page-group") {
        let page = g.num::<usize>("page").unwrap_or(1).clamp(1, 5000);
        for e in g.elements().filter(|e| Doc::drawn(*e)) {
            if let Some(i) = d.item(e, 0) {
                let z = e.num::<u32>("order").unwrap_or(0);
                let w = d.wrap(e);
                floats.entry(page).or_default().push((z, i, w));
            }
        }
    }
    let first = floats.keys().next().copied().unwrap_or(1);
    let pages = floats.keys().last().copied().unwrap_or(0);
    let story = d.story(body, None);
    let mut numbers = (None, "decimal");
    if let Some(s) = body.and_then(|b| b.find("section")).and_then(|s| s.attr("style")).and_then(|s| d.style("sectionstyle", s, sheet)) {
        // A master that names none has the usual ones.
        let of = |n: &str, a: &str, usual: String| d.get(Some(s), n).and_then(|m| m.attr(a).filter(|a| !a.is_empty()).map(str::to_string)).unwrap_or(usual);
        let mut ids = [[None; 3]; 2];
        for (footer, a) in [(false, "header"), (true, "footer")] {
            for (k, (master, which)) in [("firstPageMaster", "First"), ("evenPageMaster", "Even"), ("oddPageMaster", "Odd")].into_iter().enumerate() {
                let name = of(master, a, format!("SFWPDefault{which}{}Identifier", if footer { "Footer" } else { "Header" }));
                if let Some(t) = heads.get(&(footer, name.as_str())) {
                    ids[footer as usize][k] = Some(out.header(t, footer));
                }
            }
        }
        let on = |n: &str| d.number(Some(s), n).unwrap_or(0.0) != 0.0;
        sec.title = on("pageMasterFirstPageDifferent");
        out.word.even_odd = on("pageMasterLeftRightPagesDifferent");
        [sec.headers, sec.footers] = ids;
        numbers = (d.number(Some(s), "sectionPageNumberStart").map(|v| v as i32), match d.number(Some(s), "sectionPageNumberKind").unwrap_or(0.0) as i32 { 1 => "lowerRoman", 2 => "upperRoman", 3 => "lowerLetter", 4 => "upperLetter", _ => "decimal" });
    }
    if let Some(n) = numbers.0.filter(|n| *n > 1) {
        sec.first_number = Some(n);
    }
    sec.number_format = numbers.1;
    let empty = story.is_empty();
    let mut put = |out: &mut Pages, page: usize| {
        for (z, i, mut w) in floats.remove(&page).unwrap_or_default() {
            w.z = z + 1;
            out.float(&i, &w);
        }
    };
    if empty && pages > 0 {
        // Only things on pages.
        for p in first..=pages {
            put(&mut out, p);
            if p < pages {
                out.word.break_to("page");
            }
            out.word.para(&Para::default(), &Chars { size: 1.0, ..Chars::default() });
        }
    } else {
        let mut page = 1;
        put(&mut out, 1);
        for p in &story.paras {
            if page > 1 {
                put(&mut out, page);
            }
            page += p.look.page_break_before as usize + p.bits.iter().filter(|b| matches!(b, Bit::Break("page"))).count();
            out.story(&Story { paras: vec![p.clone()] });
        }
        for p in 2..=pages {
            put(&mut out, p);
        }
    }
    if let Some(m) = root.child("metadata") {
        let t = |n: &str| m.child(n).and_then(|t| t.find("string")).and_then(|s| s.attr_text("string")).map(|s| s.into_owned()).unwrap_or_default();
        (out.word.title, out.word.author) = (t("title"), t("authors"));
    }
    Some((out, sec))
}

impl<'a> Doc<'a> {
    /// How text goes around something.
    fn wrap(&self, e: El<'a>) -> Where {
        let style = e.child("style").and_then(|s| s.elements().next()).and_then(|s| self.real(s));
        let w = self.get(style, "externalTextWrap");
        let on = w.is_some_and(|w| w.attr("floating-wrap-enabled") != Some("false") && w.attr("floating-wrap-type") != Some("none"));
        Where { page: true, wrap: if on { "Square" } else { "None" }, margin: w.and_then(|w| w.num::<f32>("margin")).unwrap_or(0.0).clamp(0.0, 200.0), behind: false, z: 0 }
    }
}

pub fn numbers(dom: &Dom, files: &Files) -> Option<Vec<Canvas>> {
    let d = Doc::new(dom, files);
    let root = dom.root();
    let paper = super::paper(root.find("LSFormattingPaperIDProperty").and_then(|p| p.find("string")).and_then(|s| s.attr("string")).unwrap_or(""));
    let mut out = Vec::new();
    let list = root.find("workspace-array")?;
    for w in list.elements().filter(|w| w.name().starts_with("workspace")).filter_map(|w| d.real(w)).take(1000) {
        let style = w.elements().find(|e| e.name().starts_with("workspace-style")).and_then(|s| d.real(s));
        let n = |name: &str, v: f32| d.number(style, name).unwrap_or(v);
        let mut items = Vec::new();
        for p in w.elements().filter(|p| p.name().starts_with("page-info")).filter_map(|p| d.real(p)) {
            for l in d.child(p, "layers").into_iter().flat_map(|l| l.elements()).filter_map(|l| d.real(l)) {
                for k in d.child(l, "drawables").into_iter().flat_map(|k| k.elements()).filter(|k| Doc::drawn(*k)) {
                    items.extend(d.item(k, 0));
                }
            }
        }
        let wide = n("LSWorkspacePageOrientationProperty", 0.0) != 0.0;
        let story = |n: &str| w.child(n).map(|h| d.story(Some(h), None)).unwrap_or_default();
        out.push(Canvas {
            items,
            paper: if wide { (paper.0.max(paper.1), paper.0.min(paper.1)) } else { paper },
            margin: [n("LSWorkspaceTopMarginProperty", 72.0), n("LSWorkspaceRightMarginProperty", 54.0), n("LSWorkspaceBottomMarginProperty", 72.0), n("LSWorkspaceLeftMarginProperty", 54.0)],
            scale: n("LSWorkspaceContentScaleProperty", 1.0).clamp(0.05, 4.0),
            header: story("header-storage"),
            footer: story("footer-storage"),
            insets: (n("LSWorkspaceHeaderInsetProperty", 28.0), n("LSWorkspaceFooterInsetProperty", 28.0)),
        });
    }
    Some(out)
}
