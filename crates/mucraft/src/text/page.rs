//! Pages as text with its places and looks: blocks of lines of characters,
//! and the images between them; written as XML, JSON, HTML or XHTML.

use super::{arrange, Step, TextChar};
use crate::error::Result;
use crate::formats::AnyDocument;
use crate::geom::{Matrix, Rect};
use crate::output::svg::{encoded, kept};
use crate::raster::path::{Path, Verb};
use crate::raster::pixmap::BlendMode;
use crate::raster::stroke::StrokeState;
use crate::render::device::{Device, Paint, PaintState, TextRun};
use crate::render::fontsub::{Family, SubstKey};
use crate::render::image::Image;
use crate::render::shading::Shading;
use crate::util::FxHashMap;
use std::fmt::Write;
use std::sync::Arc;

/// How characters look.
#[derive(Debug, Clone, PartialEq)]
pub struct Look {
    pub font: String,
    /// In points, along the glyphs' height.
    pub size: f32,
    pub bold: bool,
    pub italic: bool,
    pub serif: bool,
    pub mono: bool,
    pub color: [u8; 3],
    pub alpha: f32,
}

impl Look {
    fn family(&self) -> &'static str {
        match (self.mono, self.serif) {
            (true, _) => "monospace",
            (_, true) => "serif",
            _ => "sans-serif",
        }
    }
}

#[derive(Debug, Clone)]
pub struct Letter {
    pub text: String,
    /// Where it starts on its base line.
    pub x: f32,
    pub y: f32,
    /// Its corners: upper left, upper right, lower left, lower right.
    pub quad: [(f32, f32); 4],
}

#[derive(Debug, Clone)]
pub struct Span {
    pub look: Look,
    pub letters: Vec<Letter>,
}

impl Span {
    pub fn text(&self) -> String {
        self.letters.iter().map(|l| l.text.as_str()).collect()
    }

    pub fn bbox(&self) -> Rect {
        Rect::around(self.letters.iter().flat_map(|l| l.quad))
    }
}

#[derive(Debug, Clone)]
pub struct Line {
    pub bbox: Rect,
    pub vertical: bool,
    /// The direction that it runs in.
    pub dir: (f32, f32),
    pub spans: Vec<Span>,
}

impl Line {
    pub fn text(&self) -> String {
        self.spans.iter().map(|s| s.text()).collect()
    }
}

#[derive(Debug, Clone)]
pub enum Block {
    Text { bbox: Rect, lines: Vec<Line> },
    /// An image as a `data:` URL, and how its unit square, y up, lies.
    Image { bbox: Rect, place: Matrix, href: String },
}

#[derive(Debug, Clone)]
pub struct TextPage {
    pub width: f32,
    pub height: f32,
    pub blocks: Vec<Block>,
}

/// The characters of a page of any document, without the names of their
/// fonts.
pub fn chars(doc: &AnyDocument, page: usize) -> Result<Vec<TextChar>> {
    let mut dev = Reader::default();
    doc.run_page(page, &mut dev)?;
    Ok(dev.chars)
}

/// Reads a page. Images are left out unless they are asked for.
pub fn read(doc: &AnyDocument, page: usize, images: bool) -> Result<TextPage> {
    let (width, height) = doc.page_size(page);
    let mut dev = Reader { images, ..Default::default() };
    doc.run_page(page, &mut dev)?;
    let mut blocks = Vec::new();
    let mut pictures = std::mem::take(&mut dev.pictures).into_iter().peekable();
    let (mut lines, mut line) = (Vec::new(), Vec::<(usize, bool)>::new());
    // Where characters of the block that is being read start.
    let mut first = 0;
    arrange(&dev.chars, &mut |s| match s {
        Step::Char(i) => line.push((i, false)),
        Step::Space => {
            if let Some(&(i, _)) = line.last() {
                line.push((i, true));
            }
        }
        Step::Line => lines.extend(dev.line(&std::mem::take(&mut line))),
        Step::Block => {
            // Images that came before it.
            while let Some(p) = pictures.next_if(|p| p.0 <= first) {
                blocks.push(p.1);
            }
            let lines = std::mem::take(&mut lines);
            first += lines.iter().flat_map(|l: &Line| &l.spans).map(|s| s.letters.len()).sum::<usize>();
            if !lines.is_empty() {
                blocks.push(Block::Text { bbox: lines.iter().fold(Rect::EMPTY, |a, l| a.union(&l.bbox)), lines });
            }
        }
    });
    blocks.extend(pictures.map(|p| p.1));
    Ok(TextPage { width, height, blocks })
}

/// Collects characters with their looks, and images with how many
/// characters came before each.
#[derive(Default)]
pub(super) struct Reader {
    pub(super) chars: Vec<TextChar>,
    /// For each character its look, its way up, and whether it runs down.
    pub(super) more: Vec<(u32, (f32, f32), bool)>,
    pub(super) looks: Vec<Look>,
    /// The kinds of the fonts, by their numbers.
    fonts: FxHashMap<usize, SubstKey>,
    images: bool,
    pictures: Vec<(usize, Block)>,
    filled: super::Filled,
    /// Thin areas and straight lines, when they are asked for.
    pub(super) rules: Option<Vec<Rect>>,
    /// Small areas, about as wide as high, such as the marks of lists.
    pub(super) dots: Vec<Rect>,
    /// Text that does not show is left out, and what is marked as belonging
    /// to the page only; how much of that is open.
    hidden: (bool, bool),
    artifacts: u32,
}

impl Reader {
    /// One that notes straight lines, too.
    pub(super) fn with_rules(invisible: bool, artifacts: bool) -> Reader {
        Reader { rules: Some(Vec::new()), hidden: (!invisible, !artifacts), ..Default::default() }
    }

    fn record(&mut self, run: &TextRun, color: [u8; 3], alpha: f32) {
        if self.hidden.1 && self.artifacts > 0 {
            return;
        }
        let f = &run.font;
        let kind = *self.fonts.entry(f.id).or_insert_with(|| f.kind());
        for g in &run.glyphs {
            let Some(text) = f.unicode(g.code, g.len as usize) else { continue };
            let (x, y) = g.trm.transform_xy(0.0, 0.0);
            let vertical = run.wmode == 1;
            // Documents other than PDF only say where glyphs are.
            let adv = if g.adv == 0.0 { f.natural(g.gid) } else { g.adv };
            let (x1, y1) = if vertical { g.trm.transform_xy(0.0, -adv) } else { g.trm.transform_xy(adv, 0.0) };
            let size = g.trm.c.hypot(g.trm.d);
            let look = Look { font: f.name.clone(), size, bold: kind.bold, italic: kind.italic, serif: kind.family == Family::Serif, mono: kind.family == Family::Mono, color, alpha };
            let n = match self.looks.iter().rposition(|l| *l == look) {
                Some(n) => n,
                None => {
                    self.looks.push(look);
                    self.looks.len() - 1
                }
            };
            self.more.push((n as u32, (g.trm.c, g.trm.d), vertical));
            self.chars.push(TextChar { text, x, y, x1, y1, size, font: Arc::default() });
        }
    }

    /// A line of characters (and spaces after some), or nothing if it is
    /// blank.
    fn line(&self, of: &[(usize, bool)]) -> Option<Line> {
        let end = of.iter().rposition(|(i, _)| !self.chars[*i].text.trim().is_empty())? + 1;
        let mut l = Line { bbox: Rect::EMPTY, vertical: self.more[of[0].0].2, dir: (1.0, 0.0), spans: Vec::new() };
        let mut now = u32::MAX;
        for &(i, space) in &of[..end] {
            let (c, (look, up, _)) = (&self.chars[i], self.more[i]);
            if look != now {
                now = look;
                l.spans.push(Span { look: self.looks[look as usize].clone(), letters: Vec::new() });
            }
            let at = |(x, y): (f32, f32), k: f32| (x + up.0 * k, y + up.1 * k);
            let (a, b) = if space { ((c.x1, c.y1), (c.x1, c.y1)) } else { ((c.x, c.y), (c.x1, c.y1)) };
            let quad = [at(a, 0.8), at(b, 0.8), at(a, -0.2), at(b, -0.2)];
            let text = if space { " ".to_string() } else { c.text.to_string() };
            l.spans.last_mut()?.letters.push(Letter { text, x: a.0, y: a.1, quad });
        }
        l.bbox = Rect::around(l.spans.iter().flat_map(|s| &s.letters).flat_map(|l| l.quad));
        let (a, b) = (&self.chars[of[0].0], &self.chars[of[end - 1].0]);
        let (dx, dy) = (b.x1 - a.x, b.y1 - a.y);
        let len = dx.hypot(dy);
        if len > 1e-3 {
            // Directions that are straight but for rounding are straight.
            let even = |v: f32| if v.abs() < 1e-3 { 0.0 } else { (v * 1e4).round() / 1e4 };
            l.dir = (even(dx / len), even(dy / len));
        }
        Some(l)
    }

    /// Notes the straight lines of a path: its parts that are thin, or its
    /// edges when it is drawn as a line.
    fn rule(&mut self, p: &Path, m: &Matrix, edges: bool) {
        let Some(rules) = self.rules.as_mut().filter(|r| r.len() < 100_000) else { return };
        if p.pts.len() > 3 && p.pts.len() < 40 {
            let r = p.transformed_bounds(m);
            let (w, h) = (r.width(), r.height());
            if w > 1.2 && w < 12.0 && h > 1.2 && h < 12.0 && w < h * 1.5 && h < w * 1.5 {
                self.dots.push(r);
            }
        }
        let mut at = 0;
        let mut part: Vec<(f32, f32)> = Vec::new();
        let mut close = |part: &mut Vec<(f32, f32)>, closed: bool| {
            if closed && part.len() > 2 {
                part.push(part[0]);
            }
            if edges {
                rules.extend(part.windows(2).map(|w| Rect::from_corners(w[0].0, w[0].1, w[1].0, w[1].1)).filter(|r| r.width() < 0.5 || r.height() < 0.5));
            } else if part.len() > 3 && part.len() < 7 {
                let r = part.iter().fold(Rect::EMPTY, |mut r, p| {
                    r.include_point(p.0, p.1);
                    r
                });
                if r.width() <= 3.0 || r.height() <= 3.0 {
                    rules.push(r);
                }
            }
            part.clear();
        };
        for v in &p.verbs {
            let n = match v {
                Verb::Move | Verb::Line => 1,
                Verb::Quad => 2,
                Verb::Cubic => 3,
                Verb::Close => 0,
            };
            if *v == Verb::Move {
                close(&mut part, false);
            }
            match (v, p.pts.get(at + n.max(1) - 1)) {
                (Verb::Close, _) => close(&mut part, true),
                (Verb::Move | Verb::Line, Some(q)) => part.push(m.transform_xy(q.x, q.y)),
                // Nothing that is bent.
                _ => part.clear(),
            }
            at += n;
        }
        close(&mut part, false);
    }

    fn picture(&mut self, m: &Matrix, href: impl FnOnce() -> Option<String>) -> bool {
        if !self.images || !m.is_finite() {
            return false;
        }
        let Some(href) = href() else { return false };
        self.pictures.push((self.chars.len(), Block::Image { bbox: m.transform_rect(&Rect::new(0.0, 0.0, 1.0, 1.0)), place: *m, href }));
        true
    }
}

fn solid(p: &Paint) -> [u8; 3] {
    match p {
        Paint::Solid(c) => *c,
        _ => [0; 3],
    }
}

impl Device for Reader {
    fn fill_path(&mut self, p: &Path, _: bool, m: &Matrix, _: &PaintState) {
        self.rule(p, m, false)
    }
    fn stroke_path(&mut self, p: &Path, _: &StrokeState, m: &Matrix, _: &PaintState) {
        self.rule(p, m, true)
    }
    fn clip_path(&mut self, _: &Path, _: bool, _: &Matrix) {}
    fn clip_stroke_path(&mut self, _: &Path, _: &StrokeState, _: &Matrix) {}
    fn fill_text(&mut self, run: &TextRun, ps: &PaintState) {
        self.record(run, solid(&ps.paint), ps.alpha);
        self.filled.note(run);
    }
    fn fill_text_bold(&mut self, run: &TextRun, _: f32, ps: &PaintState) {
        let from = self.more.len();
        self.record(run, solid(&ps.paint), ps.alpha);
        for m in &mut self.more[from..] {
            let mut look = self.looks[m.0 as usize].clone();
            look.bold = true;
            m.0 = self.looks.iter().position(|l| *l == look).unwrap_or_else(|| {
                self.looks.push(look);
                self.looks.len() - 1
            }) as u32;
        }
    }
    fn stroke_text(&mut self, run: &TextRun, _: &StrokeState, _: &Matrix, ps: &PaintState) {
        if !self.filled.is(run) {
            self.record(run, solid(&ps.paint), ps.alpha)
        }
    }
    fn clip_text(&mut self, _: &[TextRun]) {}
    fn ignore_text(&mut self, run: &TextRun) {
        // The glyphs of Type 3 fonts are drawn on their own.
        if !self.hidden.0 || run.font.is_type3() {
            self.record(run, [0; 3], 0.0)
        }
    }
    fn marked(&mut self, artifact: bool) {
        self.artifacts = if artifact { self.artifacts + 1 } else { self.artifacts.saturating_sub(1) };
    }
    fn fill_image(&mut self, img: &Image, ctm: &Matrix, _: f32, _: BlendMode) {
        self.picture(ctm, || (img.w > 0 && img.h > 0).then(|| encoded(img, [0; 3])));
    }
    fn fill_image_file(&mut self, data: &[u8], ctm: &Matrix, _: f32) -> bool {
        self.picture(ctm, || kept(data))
    }
    fn keeps_image_files(&self) -> bool {
        self.images
    }
    fn fill_image_mask(&mut self, img: &Image, ctm: &Matrix, ps: &PaintState) {
        self.picture(ctm, || (img.w > 0 && img.h > 0).then(|| encoded(img, solid(&ps.paint))));
    }
    fn clip_image_mask(&mut self, _: &Image, _: &Matrix) {}
    fn fill_shade(&mut self, _: &Shading, _: &Matrix, _: f32, _: BlendMode) {}
    fn pop_clip(&mut self) {}
    fn wants_graphics(&self) -> bool {
        self.images
    }
}

// ---------------------------------------------------------------------------
// Writers

/// Text for XML and HTML, also in attributes.
pub fn escaped(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\t' | '\n' | '\r' => out.push(c),
            c if (c as u32) < 32 || c == '\u{FFFE}' || c == '\u{FFFF}' => out.push('\u{FFFD}'),
            c => out.push(c),
        }
    }
    out
}

fn quoted(s: &str) -> String {
    let mut out = String::from("\"");
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            c if (c as u32) < 32 => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out + "\""
}

/// A number with two decimals at most.
fn num(v: f32) -> String {
    let v = if v.is_finite() { (v as f64 * 100.0).round() / 100.0 } else { 0.0 };
    format!("{}", if v == 0.0 { 0.0 } else { v })
}

fn corners(r: &Rect) -> String {
    format!("{} {} {} {}", num(r.x0), num(r.y0), num(r.x1), num(r.y1))
}

fn hex(c: [u8; 3]) -> String {
    format!("#{:02x}{:02x}{:02x}", c[0], c[1], c[2])
}

/// The ways to write structured text.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Form {
    /// Every character with its place (the elements of MuPDF's stext).
    Xml,
    /// Lines with their places and fonts.
    Json,
    /// JSON, too: words with their places.
    Words,
    /// Pages that look like those of the document.
    Html,
    /// Paragraphs, without their places.
    Xhtml,
}

impl Form {
    /// Whether images are part of it.
    pub fn images(self) -> bool {
        matches!(self, Form::Html | Form::Xhtml)
    }

    /// What is before the first page.
    pub fn head(self, name: &str) -> String {
        match self {
            Form::Xml => format!("<?xml version=\"1.0\"?>\n<document filename=\"{}\">\n", escaped(name)),
            Form::Json | Form::Words => format!("{{\"file\":{},\"pages\":[", quoted(name)),
            Form::Html => format!("<!DOCTYPE html>\n<html>\n<head>\n<meta charset=\"utf-8\">\n<title>{}</title>\n<style>\nbody{{background:#808890;margin:0}}\ndiv{{position:relative;overflow:hidden;background:white;margin:1em auto;box-shadow:0 1px 6px #0006}}\np{{position:absolute;white-space:pre;margin:0;transform-origin:0 0}}\nimg{{position:absolute;width:1px;height:1px;left:0;top:0;transform-origin:0 0}}\n</style>\n</head>\n<body>\n", escaped(name)),
            Form::Xhtml => format!("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<!DOCTYPE html>\n<html xmlns=\"http://www.w3.org/1999/xhtml\">\n<head>\n<title>{}</title>\n<style>p{{white-space:pre-wrap}}</style>\n</head>\n<body>\n", escaped(name)),
        }
    }

    pub fn tail(self) -> &'static str {
        match self {
            Form::Xml => "</document>\n",
            Form::Json | Form::Words => "]}\n",
            Form::Html | Form::Xhtml => "</body>\n</html>\n",
        }
    }

    /// A page, `n` being its number from 1; `first` when no other is before.
    pub fn page(self, p: &TextPage, n: usize, first: bool) -> String {
        let mut out = String::new();
        let _ = match self {
            Form::Xml => xml(&mut out, p, n),
            Form::Json => json(&mut out, p, n, first),
            Form::Words => words(&mut out, p, n, first),
            Form::Html => html(&mut out, p, n),
            Form::Xhtml => xhtml(&mut out, p, n),
        };
        out
    }
}

fn xml(o: &mut String, p: &TextPage, n: usize) -> std::fmt::Result {
    writeln!(o, "<page id=\"page{n}\" width=\"{}\" height=\"{}\">", num(p.width), num(p.height))?;
    for b in &p.blocks {
        let Block::Text { bbox, lines } = b else { continue };
        writeln!(o, "<block bbox=\"{}\">", corners(bbox))?;
        for l in lines {
            writeln!(o, "<line bbox=\"{}\" wmode=\"{}\" dir=\"{} {}\" text=\"{}\">", corners(&l.bbox), l.vertical as u8, l.dir.0, l.dir.1, escaped(&l.text()))?;
            for s in &l.spans {
                let k = &s.look;
                write!(o, "<font name=\"{}\" size=\"{}\"", escaped(&k.font), num(k.size))?;
                for (on, name) in [(k.bold, "bold"), (k.italic, "italic"), (k.serif, "serif"), (k.mono, "mono")] {
                    if on {
                        write!(o, " {name}=\"1\"")?;
                    }
                }
                o.push_str(">\n");
                for c in &s.letters {
                    let q: Vec<String> = c.quad.iter().flat_map(|q| [num(q.0), num(q.1)]).collect();
                    write!(o, "<char quad=\"{}\" x=\"{}\" y=\"{}\" color=\"{}\"", q.join(" "), num(c.x), num(c.y), hex(k.color))?;
                    if k.alpha < 1.0 {
                        write!(o, " alpha=\"{}\"", num(k.alpha))?;
                    }
                    writeln!(o, " c=\"{}\"/>", escaped(&c.text))?;
                }
                o.push_str("</font>\n");
            }
            o.push_str("</line>\n");
        }
        o.push_str("</block>\n");
    }
    o.write_str("</page>\n")
}

fn json(o: &mut String, p: &TextPage, n: usize, first: bool) -> std::fmt::Result {
    let area = |r: &Rect| format!("{{\"x\":{},\"y\":{},\"w\":{},\"h\":{}}}", num(r.x0), num(r.y0), num(r.x1 - r.x0), num(r.y1 - r.y0));
    write!(o, "{}{{\"page\":{n},\"width\":{},\"height\":{},\"blocks\":[", if first { "" } else { "," }, num(p.width), num(p.height))?;
    let texts = p.blocks.iter().filter_map(|b| if let Block::Text { bbox, lines } = b { Some((bbox, lines)) } else { None });
    for (i, (bbox, lines)) in texts.enumerate() {
        write!(o, "{}{{\"type\":\"text\",\"bbox\":{},\"lines\":[", if i > 0 { "," } else { "" }, area(bbox))?;
        for (i, l) in lines.iter().enumerate() {
            write!(o, "{}{{\"wmode\":{},\"dir\":[{},{}],\"bbox\":{},\"text\":{},\"spans\":[", if i > 0 { "," } else { "" }, l.vertical as u8, l.dir.0, l.dir.1, area(&l.bbox), quoted(&l.text()))?;
            for (i, s) in l.spans.iter().enumerate() {
                let (k, at) = (&s.look, s.letters.first());
                write!(
                    o,
                    "{}{{\"font\":{{\"name\":{},\"family\":\"{}\",\"weight\":\"{}\",\"style\":\"{}\",\"size\":{}}},\"color\":\"{}\",\"x\":{},\"y\":{},\"bbox\":{},\"text\":{}}}",
                    if i > 0 { "," } else { "" },
                    quoted(&k.font),
                    k.family(),
                    if k.bold { "bold" } else { "normal" },
                    if k.italic { "italic" } else { "normal" },
                    num(k.size),
                    hex(k.color),
                    num(at.map_or(0.0, |a| a.x)),
                    num(at.map_or(0.0, |a| a.y)),
                    area(&s.bbox()),
                    quoted(&s.text())
                )?;
            }
            o.push_str("]}");
        }
        o.push_str("]}");
    }
    o.write_str("]}")
}

/// Each word as `[x0, y0, x1, y1, "word", block, line, word]`, the numbers of
/// the lines being those within the block, and of the words those within the
/// line, all from 0.
fn words(o: &mut String, p: &TextPage, n: usize, first: bool) -> std::fmt::Result {
    write!(o, "{}{{\"page\":{n},\"width\":{},\"height\":{},\"words\":[", if first { "" } else { "," }, num(p.width), num(p.height))?;
    let blocks = p.blocks.iter().filter_map(|b| if let Block::Text { lines, .. } = b { Some(lines) } else { None });
    let mut comma = "";
    for (block, lines) in blocks.enumerate() {
        for (line, l) in lines.iter().enumerate() {
            let letters: Vec<&Letter> = l.spans.iter().flat_map(|s| &s.letters).collect();
            let parts = letters.split(|c| c.text.chars().all(char::is_whitespace)).filter(|w| !w.is_empty());
            for (word, w) in parts.enumerate() {
                let r = Rect::around(w.iter().flat_map(|c| c.quad));
                let text: String = w.iter().map(|c| c.text.as_str()).collect();
                write!(o, "{comma}[{},{},{},{},{},{block},{line},{word}]", num(r.x0), num(r.y0), num(r.x1), num(r.y1), quoted(&text))?;
                comma = ",";
            }
        }
    }
    o.write_str("]}")
}

fn style(k: &Look) -> String {
    let name = k.font.split([',', '-']).next().unwrap_or("").replace(['"', '\'', '\\', ';'], "");
    let mut s = format!("font:{}{}{}pt '{}',{}", if k.italic { "italic " } else { "" }, if k.bold { "bold " } else { "" }, num(k.size), name, k.family());
    if k.color != [0; 3] {
        let _ = write!(s, ";color:{}", hex(k.color));
    }
    if k.alpha < 1.0 {
        let _ = write!(s, ";opacity:{}", num(k.alpha));
    }
    s
}

fn html(o: &mut String, p: &TextPage, n: usize) -> std::fmt::Result {
    writeln!(o, "<div id=\"page{n}\" style=\"width:{}pt;height:{}pt\">", num(p.width), num(p.height))?;
    for b in &p.blocks {
        match b {
            Block::Image { place, href, .. } => {
                // Pixels of CSS, of which there are 96 to the inch.
                let m = Matrix::new(1.0, 0.0, 0.0, -1.0, 0.0, 1.0).concat(place).concat(&Matrix::scale(96.0 / 72.0, 96.0 / 72.0));
                writeln!(o, "<img alt=\"\" style=\"transform:matrix({},{},{},{},{},{})\" src=\"{href}\">", num(m.a), num(m.b), num(m.c), num(m.d), num(m.e), num(m.f))?;
            }
            Block::Text { lines, .. } => {
                for l in lines {
                    let Some(at) = l.spans.first().and_then(|s| s.letters.first()) else { continue };
                    let size = l.spans.iter().map(|s| s.look.size).fold(0.0, f32::max);
                    write!(o, "<p style=\"left:{}pt;top:{}pt;line-height:{}pt", num(at.x), num(at.y - size * 0.8), num(size))?;
                    if l.vertical {
                        o.push_str(";writing-mode:vertical-rl");
                    } else if l.dir != (1.0, 0.0) {
                        // It turns around the start of its base line.
                        write!(o, ";transform-origin:0 {}pt;transform:rotate({}deg)", num(size * 0.8), num(l.dir.1.atan2(l.dir.0).to_degrees()))?;
                    }
                    o.push_str("\">");
                    for s in &l.spans {
                        write!(o, "<span style=\"{}\">{}</span>", style(&s.look), escaped(&s.text()))?;
                    }
                    o.push_str("</p>\n");
                }
            }
        }
    }
    o.write_str("</div>\n")
}

fn xhtml(o: &mut String, p: &TextPage, n: usize) -> std::fmt::Result {
    writeln!(o, "<div id=\"page{n}\">")?;
    // The size that most of the text has.
    let mut sizes: Vec<(i32, usize)> = Vec::new();
    for s in p.blocks.iter().filter_map(|b| if let Block::Text { lines, .. } = b { Some(lines) } else { None }).flatten().flat_map(|l| &l.spans) {
        let k = (s.look.size * 2.0).round() as i32;
        match sizes.iter_mut().find(|x| x.0 == k) {
            Some(x) => x.1 += s.letters.len(),
            None => sizes.push((k, s.letters.len())),
        }
    }
    let body = sizes.iter().max_by_key(|s| s.1).map_or(12.0, |s| s.0 as f32 / 2.0);
    for b in &p.blocks {
        match b {
            Block::Image { bbox, href, .. } => {
                writeln!(o, "<p><img alt=\"\" width=\"{}\" height=\"{}\" src=\"{href}\"/></p>", (bbox.width() * 96.0 / 72.0).round(), (bbox.height() * 96.0 / 72.0).round())?;
            }
            Block::Text { lines, .. } => {
                let size = lines.iter().flat_map(|l| &l.spans).map(|s| s.look.size).fold(f32::INFINITY, f32::min);
                let tag = match size / body {
                    r if lines.len() > 3 || r < 1.15 => "p",
                    r if r >= 1.8 => "h1",
                    r if r >= 1.4 => "h2",
                    _ => "h3",
                };
                write!(o, "<{tag}>")?;
                for (i, l) in lines.iter().enumerate() {
                    if i > 0 {
                        o.push('\n');
                    }
                    for s in &l.spans {
                        let k = &s.look;
                        let tags: Vec<&str> = [(k.mono, "tt"), (k.bold && tag == "p", "b"), (k.italic, "i")].iter().filter(|t| t.0).map(|t| t.1).collect();
                        tags.iter().for_each(|t| {
                            let _ = write!(o, "<{t}>");
                        });
                        o.push_str(&escaped(&s.text()));
                        tags.iter().rev().for_each(|t| {
                            let _ = write!(o, "</{t}>");
                        });
                    }
                }
                writeln!(o, "</{tag}>")?;
            }
        }
    }
    o.write_str("</div>\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_page_in_all_forms() {
        let html = "<style>@page{size:300px 200px;margin:20px}body{margin:0;font:16px serif}</style><h1>A &amp; B</h1><p>plain <b>bold</b> <i style='color:#f00'>red</i></p>";
        let doc = AnyDocument::from_bytes(html.as_bytes().to_vec(), "html").unwrap();
        let p = read(&doc, 0, true).unwrap();
        let lines: Vec<String> = p.blocks.iter().filter_map(|b| if let Block::Text { lines, .. } = b { Some(lines) } else { None }).flatten().map(|l| l.text()).collect();
        assert_eq!(lines, ["A & B", "plain bold red"]);
        let Some(Block::Text { lines, .. }) = p.blocks.last() else { panic!() };
        let looks: Vec<(String, bool, bool, [u8; 3])> = lines.last().unwrap().spans.iter().map(|s| (s.text().trim().to_string(), s.look.bold, s.look.italic, s.look.color)).filter(|s| !s.0.is_empty()).collect();
        assert_eq!(looks, [("plain".to_string(), false, false, [0; 3]), ("bold".to_string(), true, false, [0; 3]), ("red".to_string(), false, true, [255, 0, 0])]);
        // Where things are, and not from the corner of the page on.
        let r = lines[0].bbox;
        assert!(r.x0 == 15.0 && r.y0 > 15.0 && r.x1 < 100.0 && r.y1 < 45.0, "{r:?}");
        let words = Form::Words.page(&p, 1, true);
        assert!(words.contains("\"plain\",0,1,0],[") && words.contains("\"red\",0,1,2]]}") && words.contains("\"&\",0,0,1]"), "{words}");
        for f in [Form::Xml, Form::Json, Form::Html, Form::Xhtml] {
            let t = f.head("x") + &f.page(&p, 1, true) + f.tail();
            assert!(t.contains("A &amp; B") || f == Form::Json && t.contains("\"A & B\""), "{f:?}");
        }
        assert!(Form::Xhtml.page(&p, 1, true).contains("plain <b>bold</b> <i>red</i>"), "{}", Form::Xhtml.page(&p, 1, true));
    }
}
