//! Presentations of Keynote 1 (2003): everything is in attributes.

use super::super::dom::{Dom, El};
use super::super::word::{Chars, Para};
use super::model::*;
use super::Files;
use std::collections::HashMap;

/// `g1` (a grey) or `0.6 1 0.1`.
fn color(s: &str) -> Option<Rgb> {
    let b = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
    if let Some(g) = s.strip_prefix('g') {
        return Some([b(g.trim().parse().ok()?); 3]);
    }
    let v = numbers(s);
    (v.len() >= 3).then(|| [b(v[0]), b(v[1]), b(v[2])])
}

/// All numbers in a string.
fn numbers(s: &str) -> Vec<f32> {
    s.split(|c: char| !(c.is_ascii_digit() || matches!(c, '.' | '-' | '+' | 'e'))).filter_map(|t| t.parse::<f32>().ok()).filter(|v| v.is_finite()).collect()
}

fn pair(e: El, name: &str) -> Option<(f32, f32)> {
    let v = numbers(e.attr(name)?);
    Some((*v.first()?, *v.get(1)?))
}

struct Deck1<'a> {
    files: &'a Files,
    theme: El<'a>,
}

impl<'a> Deck1<'a> {
    fn chars(&self, e: El, c: &mut Chars) {
        if let Some(n) = e.attr("font-name") {
            (c.font, c.bold, c.italic) = font_name(n);
        }
        if let Some(v) = e.num::<f32>("font-size").filter(|v| *v > 0.0) {
            c.size = v.min(2000.0);
        }
        if let Some(k) = e.attr("font-color").and_then(color) {
            c.color = Some(k);
        }
        if let Some(u) = e.attr("font-underline") {
            c.underline = if u == "none" { "" } else { "single" };
        }
        if let Some(v) = e.num::<f32>("font-superscript") {
            c.vert = v.clamp(-1.0, 1.0) as i8;
        }
    }

    fn para(&self, e: El, p: &mut Para) {
        match e.attr("paragraph-alignment") {
            Some("center") => p.align = "center",
            Some("right") => p.align = "right",
            Some("justified") => p.align = "both",
            Some(_) => p.align = "left",
            None => {}
        }
    }

    /// The paragraphs of a `content`.
    fn content(&self, e: El, base: &Chars, look: &Para) -> Vec<Par> {
        let (mut c, mut p) = (base.clone(), look.clone());
        self.chars(e, &mut c);
        self.para(e, &mut p);
        let mut out = vec![Par { look: p.clone(), end: c.clone(), ..Par::default() }];
        self.runs(e, &c, &p, &mut out, 0);
        out
    }

    fn runs(&self, e: El, c: &Chars, p: &Para, out: &mut Vec<Par>, depth: u32) {
        for n in e.nodes() {
            match n {
                super::super::dom::Child::Text(t) => {
                    for (i, line) in t.trim_matches(['\n', '\r']).split('\n').enumerate() {
                        if i > 0 {
                            out.push(Par { look: p.clone(), end: c.clone(), ..Par::default() });
                        }
                        if !line.trim().is_empty() || !line.is_empty() && !line.contains('\t') {
                            out.last_mut().unwrap().bits.push(Bit::Text(c.clone(), line.into()));
                        }
                    }
                }
                super::super::dom::Child::Element(k) if depth < 10 => {
                    let mut c = c.clone();
                    self.chars(k, &mut c);
                    self.runs(k, &c, p, out, depth + 1);
                }
                _ => {}
            }
        }
    }

    fn fill(&self, e: El) -> Option<Fill> {
        match e.attr("fill-type")? {
            "color" => Some(Fill::Color(Ink(color(e.attr("fill-color")?)?, 1.0))),
            "image" => {
                let d = self.files.get(e.attr("image-data")?)?;
                let size = super::super::super::image_doc::natural_size(&d).unwrap_or((100.0, 100.0));
                Some(Fill::Image(d, match e.attr("image-scale") { Some("tile") => "tile", Some("stretch") => "stretch", Some("scale-to-fit") => "fit", Some("natural-size") => "center", _ => "fill" }, size))
            }
            "gradient" => {
                let (a, b) = (color(e.attr("gradient-start-color").or_else(|| e.attr("start-color"))?)?, color(e.attr("gradient-end-color").or_else(|| e.attr("end-color"))?)?);
                let angle = e.num::<f32>("gradient-angle").or_else(|| e.num("angle")).unwrap_or(0.0);
                Some(Fill::Gradient(vec![(0.0, Ink(a, 1.0)), (1.0, Ink(b, 1.0))], -angle, false))
            }
            _ => None,
        }
    }

    /// An attribute or a style of a thing, or of the theme's thing of its
    /// kind.
    fn dress(&self, e: El<'a>, i: &mut Item) {
        let usual = self.theme.child("prototype-drawables").and_then(|p| p.child(e.name()));
        let attr = |n: &str| e.attr(n).or_else(|| usual.and_then(|u| u.attr(n)));
        let style = |n: &str| e.child("styles").and_then(|s| s.child(n)).or_else(|| usual.and_then(|u| u.child("styles")).and_then(|s| s.child(n)));
        i.alpha = attr("opacity").and_then(|v| v.parse().ok()).unwrap_or(1.0f32).clamp(0.0, 1.0);
        i.fill = style("fill-style").and_then(|f| self.fill(f));
        let pattern = style("dash-style").and_then(|d| d.attr("pattern")).unwrap_or("solid");
        if pattern != "none" {
            let width = attr("stroke-width").and_then(|v| v.parse().ok()).unwrap_or(1.0);
            let dash = match pattern { "dashed" | "dash" => vec![3.0, 3.0], "dotted" | "round-dot" => vec![1.0, 2.0], _ => Vec::new() };
            let end = |n: &str| if style(n).is_some_and(|s| s.attr("is-filled") == Some("true") || s.attr("path").is_some()) { "triangle" } else { "" };
            i.pen = Some(Pen { width, ink: Ink(attr("stroke-color").and_then(color).unwrap_or([0; 3]), 1.0), dash, round: false, ends: [end("line-head-style"), end("line-tail-style")] });
        }
        if let Some(s) = style("shadow-style") {
            let n = |a: &str| s.num::<f32>(a).unwrap_or(0.0);
            if n("opacity") > 0.0 {
                i.shadow = Some(Shadow { ink: Ink(s.attr("color").and_then(color).unwrap_or([0; 3]), n("opacity")), angle: n("angle"), offset: n("offset").max(n("radius") / 2.0), blur: n("radius") });
            }
        }
    }

    fn drawable(&self, e: El<'a>, depth: u32, out: &mut Vec<Item>) {
        let m = e.attr("transformation").map(numbers).filter(|m| m.len() == 6).unwrap_or(vec![1.0, 0.0, 0.0, 1.0, 0.0, 0.0]);
        let (sx, sy) = (m[0].hypot(m[1]), m[2].hypot(m[3]));
        // Turned around its middle.
        let place = |w: f32, h: f32, i: &mut Item| {
            let (cx, cy) = (m[0] * w / 2.0 + m[2] * h / 2.0 + m[4], m[1] * w / 2.0 + m[3] * h / 2.0 + m[5]);
            i.at = [cx - w * sx / 2.0, cy - h * sy / 2.0, w * sx, h * sy];
            i.turn = m[1].atan2(m[0]).to_degrees();
            i.flip.1 = m[0] * m[3] - m[1] * m[2] < 0.0;
        };
        let mut i = Item::new([0.0; 4], Kind::Group(Vec::new()));
        self.dress(e, &mut i);
        match e.name() {
            "shape" => {
                let Some(d) = e.attr("path") else { return };
                let v = numbers(d);
                let (w, h) = v.chunks_exact(2).fold((0.01f32, 0.01f32), |a, p| (a.0.max(p[0]), a.1.max(p[1])));
                place(w, h, &mut i);
                let text = e.child("content").map(|c| self.text(c, &Chars::default(), "ctr"));
                i.kind = Kind::Shape(d.into(), (w, h), text);
            }
            "line" => {
                let (Some(a), Some(b)) = (pair(e, "head"), pair(e, "tail")) else { return };
                let (x, y, w, h) = (a.0.min(b.0), a.1.min(b.1), (a.0 - b.0).abs(), (a.1 - b.1).abs());
                i.at = [x, y, w, h];
                i.fill = None;
                i.kind = Kind::Shape(format!("M {} {} L {} {}", a.0 - x, a.1 - y, b.0 - x, b.1 - y), (w.max(0.01), h.max(0.01)), None);
            }
            "image" => {
                let Some(d) = e.attr("image-data").or_else(|| e.child("image-data").and_then(|d| d.attr("file"))).and_then(|f| self.files.get(f)) else { return };
                let (w, h) = pair(e, "natural-size").or_else(|| pair(e, "size")).or_else(|| super::super::super::image_doc::natural_size(&d)).unwrap_or((100.0, 100.0));
                place(w, h, &mut i);
                i.fill = None;
                i.kind = Kind::Picture(d, [0.0; 4]);
            }
            "textbox" => {
                let (w, h) = pair(e, "size").unwrap_or((200.0, 50.0));
                place(w, h, &mut i);
                if let Some(p) = pair(e, "location").filter(|_| e.attr("transformation").is_none()) {
                    (i.at[0], i.at[1]) = p;
                }
                let Some(c) = e.child("content") else { return };
                let mut base = Chars::default();
                if let Some(u) = self.theme.child("prototype-drawables").and_then(|p| p.child("textbox")).and_then(|t| t.child("content")) {
                    self.chars(u, &mut base);
                }
                i.kind = Kind::Shape(String::new(), (w, h), Some(self.text(c, &base, "t")));
            }
            "group" if depth < 10 => {
                let mut items = Vec::new();
                for k in e.child("drawables").unwrap_or(e).elements() {
                    self.drawable(k, depth + 1, &mut items);
                }
                for mut k in items {
                    k.at = [k.at[0] * sx + m[4], k.at[1] * sy + m[5], k.at[2] * sx, k.at[3] * sy];
                    out.push(k);
                }
                return;
            }
            "plugin" => {
                if let Some(t) = e.child("plugin-data").and_then(|d| d.child("table")) {
                    self.table(t, (m[4], m[5]), out);
                }
                return;
            }
            _ => return,
        }
        out.push(i);
    }

    fn text(&self, c: El, base: &Chars, valign: &'static str) -> Text {
        Text { story: Story { paras: self.content(c, base, &Para::default()) }, pad: [4.0; 4], valign, shrink: false, columns: (1, 0.0) }
    }

    /// A table: cells between numbered points, and lines between those.
    fn table(&self, t: El<'a>, (x, y): (f32, f32), out: &mut Vec<Item>) {
        let Some(size) = pair(t, "size") else { return };
        let mut nodes: HashMap<&str, (f32, f32)> = HashMap::new();
        for e in t.elements() {
            for n in e.elements().filter(|n| n.name() == "node") {
                if let (Some(id), Some(p)) = (n.attr("ident"), pair(n, "pos")) {
                    // Counted from the bottom.
                    nodes.insert(id, (x + p.0, y + size.1 - p.1));
                }
            }
        }
        let at = |e: El, n: &str| e.attr(n).and_then(|i| nodes.get(i)).copied();
        for e in t.elements() {
            match e.name() {
                "element" => {
                    if let (Some(a), Some(b), Some(c)) = (at(e, "tl"), at(e, "br"), e.child("content")) {
                        let r = [a.0, a.1, b.0 - a.0, b.1 - a.1];
                        out.push(Item::new(r, Kind::Shape(String::new(), (r[2], r[3]), Some(self.text(c, &Chars::default(), "ctr")))));
                    }
                }
                "segment" => {
                    if let (Some(a), Some(b)) = (at(e, "start"), at(e, "end")) {
                        let r = [a.0.min(b.0), a.1.min(b.1), (a.0 - b.0).abs(), (a.1 - b.1).abs()];
                        let mut i = Item::new(r, Kind::Shape(format!("M 0 0 L {} {}", r[2], r[3]), (r[2].max(0.01), r[3].max(0.01)), None));
                        i.pen = Some(Pen { width: 1.0, ink: Ink(color("g1").unwrap_or_default(), 1.0), dash: Vec::new(), round: false, ends: ["", ""] });
                        out.push(i);
                    }
                }
                _ => {}
            }
        }
    }

    /// The title (level 0) or the text of a slide.
    fn bullets(&self, s: El<'a>, master: Option<El<'a>>, title: bool) -> Story {
        let mut story = Story::default();
        for b in s.child("bullets").into_iter().flat_map(|b| b.elements()) {
            let level = b.num::<u32>("level").unwrap_or(0);
            if (level == 0) != title {
                continue;
            }
            let Some(c) = b.child("content") else { continue };
            let usual = master.and_then(|m| m.child("prototype-bullets")).and_then(|p| p.elements().find(|p| p.num::<u32>("level") == Some(level)));
            let (mut base, mut look) = (Chars::default(), Para::default());
            if let Some(u) = usual.and_then(|u| u.child("content")) {
                self.chars(u, &mut base);
                self.para(u, &mut look);
            }
            look.before = usual.and_then(|u| u.num::<f32>("spacing")).unwrap_or(0.0).clamp(0.0, 500.0);
            let indents = master.and_then(|m| m.at(&["drawables", "body"])).and_then(|b| b.attr("bullet-indentation")).map(numbers).unwrap_or_default();
            let mut paras = self.content(c, &base, &look);
            let own = b.attr("marker-type").filter(|m| *m != "inherited").or_else(|| usual.and_then(|u| u.attr("marker-type"))).unwrap_or("none");
            let style = b.child("character-bullet-style").or_else(|| usual.and_then(|u| u.child("character-bullet-style")));
            for p in &mut paras {
                let left = indents.get(level as usize).copied().unwrap_or(0.0);
                let tab = c.attr("tab-stops").map(numbers).and_then(|t| t.first().copied()).unwrap_or(45.0);
                p.look.left = left;
                if own != "none" && !p.bits.is_empty() {
                    (p.look.left, p.look.first) = (left + tab, -tab);
                    let mark = style.and_then(|s| s.child("content").map(|c| c.text()).or_else(|| s.attr("character").map(str::to_string))).filter(|t| !t.trim().is_empty()).unwrap_or_else(|| "•".into());
                    p.label = Some(Label { text: mark, chars: p.end.clone(), size: style.and_then(|s| s.num::<f32>("size")).filter(|s| *s < 5.0).unwrap_or(1.0) });
                }
            }
            story.paras.extend(paras);
        }
        story
    }
}

pub fn read(dom: &Dom, files: &Files) -> Option<Slides> {
    let root = dom.root();
    let theme = root.child("theme")?;
    let size = pair(theme, "slide-size").unwrap_or((800.0, 600.0));
    let d = Deck1 { files, theme };
    let masters: HashMap<&str, El> = theme.child("master-slides").into_iter().flat_map(|m| m.elements()).filter_map(|m| Some((m.attr("id")?, m))).collect();
    let mut out = Slides::new((size.0.clamp(10.0, 10_000.0), size.1.clamp(10.0, 10_000.0)));
    for s in root.child("slide-list")?.elements().filter(|s| s.name() == "slide").take(5000) {
        let master = s.attr("master-slide-id").and_then(|m| masters.get(m)).copied();
        let back = s.child("background-fill-style").and_then(|f| d.fill(f)).or_else(|| master.and_then(|m| m.child("background-fill-style")).and_then(|f| d.fill(f)));
        let mut items = Vec::new();
        for (e, own) in master.map(|m| (m, false)).into_iter().chain([(s, true)]) {
            for k in e.child("drawables").into_iter().flat_map(|k| k.elements()) {
                match k.name() {
                    n @ ("title" | "body") if own => {
                        let up = master.and_then(|m| m.at(&["drawables", n]));
                        let get = |a: &str| k.attr(a).filter(|v| *v != "tracks-master").or_else(|| up.and_then(|u| u.attr(a)));
                        if get("visibility") == Some("hidden") {
                            continue;
                        }
                        let v = |a: &str| get(a).map(numbers).filter(|v| v.len() >= 2).map(|v| (v[0], v[1]));
                        let (Some(at), Some(size)) = (v("location"), v("size")) else { continue };
                        let story = d.bullets(s, master, n == "title");
                        if story.is_empty() {
                            continue;
                        }
                        let valign = match get("vertical-alignment") { Some("bottom") => "b", Some("middle") => "ctr", _ => "t" };
                        items.push(Item::new([at.0, at.1, size.0, size.1], Kind::Shape(String::new(), size, Some(Text { story, pad: [0.0; 4], valign, shrink: false, columns: (1, 0.0) }))));
                    }
                    "title" | "body" | "page-number" => {}
                    _ => d.drawable(k, 0, &mut items),
                }
            }
        }
        out.slide(back.as_ref(), &items, true);
    }
    (out.deck.len() > 0).then_some(out)
}
