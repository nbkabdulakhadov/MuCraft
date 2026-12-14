//! EPUB (2/3) documents: container and OPF spine, XHTML chapters with a
//! CSS subset, and a reflow layout engine: the CSS box model (margins with
//! collapsing, padding, borders, backgrounds, widths), inline styles, word
//! wrapping, alignment, lists, tables (automatic column widths, colspan,
//! rowspan), floated images, and pagination.

use super::svg::{css_matches, parse_css, parse_decls, Selector};
use super::xml::{self, Element, Node};
use super::zip::{resolve_path, Zip};
use super::{image_doc::decode_image_file, system_font, PagedDocument, TextFont};
use crate::error::{Error, Result};
use crate::geom::Matrix;
use crate::raster::path::Path;
use crate::raster::pixmap::BlendMode;
use crate::render::device::{Device, Paint, PaintState};
use crate::render::fontsub::load_unicode_fallback;
use crate::render::image::Image;
use std::sync::Arc;

/// Layout parameters (points).
/// A5, like common reader defaults.
const PAGE_W: f32 = 420.0;
const PAGE_H: f32 = 595.0;
const MARGIN: f32 = 27.0;
const EM: f32 = 12.0;

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
struct FontKey {
    mono: bool,
    bold: bool,
    italic: bool,
}

#[derive(Clone, Debug)]
struct InlineStyle {
    font: FontKey,
    size: f32,
    color: [u8; 3],
    shift: f32,
    underline: bool,
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Align {
    Left,
    Center,
    Right,
    Justify,
}

#[derive(Clone, Copy, PartialEq, Debug, Default)]
enum Side {
    #[default]
    None,
    Left,
    Right,
}

#[derive(Clone, Copy, PartialEq, Debug, Default)]
enum VAlign {
    Top,
    #[default]
    Middle,
    Bottom,
}

/// A CSS length that may depend on the containing block's width.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Len {
    Abs(f32),
    Pct(f32),
}

impl Len {
    fn resolve(self, of: f32) -> f32 {
        match self {
            Len::Abs(v) => v,
            Len::Pct(p) => p / 100.0 * of,
        }
    }
}

/// Non-inherited box properties (CSS 2.1 §8).
#[derive(Clone, Debug, Default)]
struct BoxStyle {
    /// Top, right, bottom, left.
    margin: [f32; 4],
    margin_auto: [bool; 2],
    padding: [f32; 4],
    border: [f32; 4],
    border_color: [[u8; 3]; 4],
    border_dashed: bool,
    background: Option<[u8; 3]>,
    width: Option<Len>,
    max_width: Option<Len>,
    height: Option<f32>,
    page_break_before: bool,
    page_break_after: bool,
    float: Side,
    clear: bool,
    valign: VAlign,
}

impl BoxStyle {
    fn decorated(&self) -> bool {
        self.background.is_some() || self.border.iter().any(|&b| b > 0.0)
    }
}

#[derive(Clone, Debug)]
struct BlockStyle {
    align: Align,
    text_indent: f32,
    pre: bool,
    /// Line height as a multiple of the font size.
    line_height: f32,
    bx: BoxStyle,
}

enum Item {
    Text { x: f32, y: f32, size: f32, font: FontKey, color: [u8; 3], text: String },
    Image { x: f32, y: f32, w: f32, h: f32, img: Arc<Image> },
    Rect { x: f32, y: f32, w: f32, h: f32, color: [u8; 3] },
}

impl Item {
    fn shift(&mut self, dx: f32, dy: f32) {
        match self {
            Item::Text { x, y, .. } | Item::Image { x, y, .. } | Item::Rect { x, y, .. } => {
                *x += dx;
                *y += dy;
            }
        }
    }
    fn y(&self) -> f32 {
        match self {
            Item::Text { y, size, .. } => *y - size * 0.8,
            Item::Image { y, .. } | Item::Rect { y, .. } => *y,
        }
    }
}

#[derive(Default)]
struct Page {
    items: Vec<Item>,
    text: String,
}

struct Fonts {
    fonts: Vec<(FontKey, Option<Arc<TextFont>>)>,
    fallback: Option<Arc<TextFont>>,
}

impl Fonts {
    fn new() -> Fonts {
        Fonts { fonts: Vec::new(), fallback: load_unicode_fallback().map(|p| Arc::new(TextFont::new(p))) }
    }

    fn get(&mut self, k: FontKey) -> Option<Arc<TextFont>> {
        if let Some((_, f)) = self.fonts.iter().find(|(key, _)| *key == k) {
            return f.clone();
        }
        let f = system_font(if k.mono { "monospace" } else { "serif" }, k.bold, k.italic);
        self.fonts.push((k, f.clone()));
        f
    }

    /// Font and glyph for a character (falling back for missing glyphs).
    fn glyph(&mut self, k: FontKey, c: char) -> Option<(Arc<TextFont>, u32)> {
        let f = self.get(k)?;
        match f.lookup(c) {
            Some(g) => Some((f, g)),
            None => {
                if !c.is_whitespace() {
                    if let Some(fb) = &self.fallback {
                        if let Some(g2) = fb.lookup(c).filter(|&g| g != 0) {
                            return Some((fb.clone(), g2));
                        }
                    }
                }
                Some((f, 0))
            }
        }
    }

    fn width(&mut self, k: FontKey, size: f32, s: &str) -> f32 {
        s.chars().map(|c| self.glyph(k, c).map(|(f, g)| f.advance(g) * size).unwrap_or(size * 0.5)).sum()
    }
}

#[derive(Clone)]
struct Word {
    text: String,
    style: InlineStyle,
    width: f32,
    /// Space follows this word.
    space_after: bool,
    /// A list marker hanging left of the content box.
    marker: bool,
}

/// A floated image: the region text flows around.
struct FloatBox {
    side: Side,
    page: usize,
    x0: f32,
    x1: f32,
    bottom: f32,
}

/// A block box being laid out (its decorations are painted when it closes).
struct OpenBox {
    page: usize,
    item: usize,
    y: f32,
    x0: f32,
    x1: f32,
    saved: (f32, f32),
    bx: BoxStyle,
}

struct Layout<'a> {
    fonts: &'a mut Fonts,
    pages: Vec<Page>,
    y: f32,
    pending_margin: f32,
    /// Content edges of the current containing block.
    x0: f32,
    x1: f32,
    /// False when measuring (table cells): one endless page.
    paginate: bool,
    floats: Vec<FloatBox>,
}

const BOTTOM: f32 = PAGE_H - MARGIN;

impl<'a> Layout<'a> {
    fn new(fonts: &'a mut Fonts, x0: f32, x1: f32, paginate: bool) -> Layout<'a> {
        Layout { fonts, pages: vec![Page::default()], y: if paginate { MARGIN } else { 0.0 }, pending_margin: 0.0, x0, x1, paginate, floats: Vec::new() }
    }

    fn page(&mut self) -> &mut Page {
        if self.pages.is_empty() {
            self.pages.push(Page::default());
        }
        self.pages.last_mut().unwrap()
    }

    fn new_page(&mut self) {
        if !self.paginate {
            return;
        }
        self.pages.push(Page::default());
        self.y = MARGIN;
        self.pending_margin = 0.0;
        self.floats.clear();
    }

    fn ensure_space(&mut self, h: f32) {
        if self.paginate && self.y + h > BOTTOM && self.y > MARGIN + 0.5 {
            self.new_page();
        }
    }

    fn flush_margin(&mut self) {
        self.y += self.pending_margin;
        self.pending_margin = 0.0;
    }

    /// Horizontal content edges at `y..y+h`, narrowed by floats.
    fn line_edges(&self, y: f32, h: f32) -> (f32, f32) {
        let page = self.pages.len().saturating_sub(1);
        let (mut a, mut b) = (self.x0, self.x1);
        for f in &self.floats {
            if f.page != page || f.bottom <= y || f.x1 <= self.x0 || f.x0 >= self.x1 {
                continue;
            }
            let _ = h;
            match f.side {
                Side::Left => a = a.max(f.x1),
                Side::Right => b = b.min(f.x0),
                Side::None => {}
            }
        }
        (a, b)
    }

    fn clear_floats(&mut self) {
        let page = self.pages.len().saturating_sub(1);
        let bottom = self.floats.iter().filter(|f| f.page == page).map(|f| f.bottom).fold(self.y, f32::max);
        if bottom > self.y {
            self.y = bottom;
            self.pending_margin = 0.0;
        }
        self.floats.clear();
    }

    fn open_box(&mut self, bx: &BoxStyle) -> OpenBox {
        if bx.clear {
            self.clear_floats();
        }
        if bx.page_break_before && self.y > MARGIN + 1.0 {
            self.new_page();
        }
        let (ox0, ox1) = (self.x0, self.x1);
        let cw = ox1 - ox0;
        let [_, mr, _, ml] = bx.margin;
        let hpad = bx.padding[1] + bx.padding[3] + bx.border[1] + bx.border[3];
        let mut content_w = bx.width.map(|w| w.resolve(cw));
        if let Some(m) = bx.max_width.map(|m| m.resolve(cw)) {
            let natural = content_w.unwrap_or(cw - ml - mr - hpad);
            if natural > m {
                content_w = Some(m);
            }
        }
        let (bx0, bx1) = match content_w {
            Some(w) => {
                let outer = (w + hpad).min(cw);
                let left = match bx.margin_auto {
                    [true, true] => ox0 + (cw - outer) / 2.0,
                    [true, false] => ox1 - mr - outer,
                    _ => ox0 + ml,
                };
                (left, left + outer)
            }
            None => (ox0 + ml, (ox1 - mr).max(ox0 + ml + hpad + EM)),
        };
        self.pending_margin = self.pending_margin.max(bx.margin[0]);
        if bx.border[0] + bx.padding[0] > 0.0 || bx.decorated() {
            self.flush_margin();
            self.ensure_space(bx.border[0] + bx.padding[0] + EM * 1.25);
        }
        let ob = OpenBox { page: self.pages.len().saturating_sub(1), item: self.page().items.len(), y: self.y, x0: bx0, x1: bx1, saved: (ox0, ox1), bx: bx.clone() };
        self.y += bx.border[0] + bx.padding[0];
        self.x0 = bx0 + bx.border[3] + bx.padding[3];
        self.x1 = (bx1 - bx.border[1] - bx.padding[1]).max(self.x0 + 1.0);
        ob
    }

    fn close_box(&mut self, ob: OpenBox) {
        let bx = &ob.bx;
        if bx.padding[2] + bx.border[2] > 0.0 || bx.decorated() {
            self.flush_margin();
        }
        if let Some(h) = bx.height {
            let min_bottom = ob.y + bx.border[0] + bx.padding[0] + h;
            if self.pages.len() - 1 == ob.page && self.y < min_bottom {
                self.y = min_bottom;
            }
        }
        self.y += bx.padding[2] + bx.border[2];
        let last = self.pages.len().saturating_sub(1);
        if bx.decorated() {
            for p in ob.page..=last {
                let top = if p == ob.page { ob.y } else if self.paginate { MARGIN } else { 0.0 };
                let bottom = if p == last { self.y } else { BOTTOM };
                if bottom <= top {
                    continue;
                }
                let (x, w, h) = (ob.x0, ob.x1 - ob.x0, bottom - top);
                let mut deco = Vec::new();
                if let Some(c) = bx.background {
                    deco.push(Item::Rect { x, y: top, w, h, color: c });
                }
                let page = &mut self.pages[p];
                let at = if p == ob.page { ob.item.min(page.items.len()) } else { 0 };
                for (k, it) in deco.into_iter().enumerate() {
                    page.items.insert(at + k, it);
                }
                let mut edges = Vec::new();
                if p == ob.page && bx.border[0] > 0.0 {
                    edges.push((x, top, w, bx.border[0], bx.border_color[0]));
                }
                if p == last && bx.border[2] > 0.0 {
                    edges.push((x, bottom - bx.border[2], w, bx.border[2], bx.border_color[2]));
                }
                if bx.border[3] > 0.0 {
                    edges.push((x, top, bx.border[3], h, bx.border_color[3]));
                }
                if bx.border[1] > 0.0 {
                    edges.push((x + w - bx.border[1], top, bx.border[1], h, bx.border_color[1]));
                }
                for (ex, ey, ew, eh, c) in edges {
                    push_edge(&mut page.items, ex, ey, ew, eh, c, bx.border_dashed);
                }
            }
        }
        self.x0 = ob.saved.0;
        self.x1 = ob.saved.1;
        self.pending_margin = if bx.padding[2] + bx.border[2] > 0.0 || bx.decorated() { bx.margin[2] } else { self.pending_margin.max(bx.margin[2]) };
        if bx.page_break_after {
            self.new_page();
        }
    }

    /// Lays out a paragraph of words.
    fn paragraph(&mut self, words: &[Word], bs: &BlockStyle) {
        if words.iter().all(|w| w.text.trim().is_empty() && w.text != "\n") {
            return;
        }
        self.flush_margin();
        let mut i = 0;
        let mut first = true;
        while i < words.len() {
            let est = words[i..].iter().take(8).map(|w| w.style.size).fold(EM, f32::max) * bs.line_height;
            self.ensure_space(est);
            let (ex0, ex1) = self.line_edges(self.y, est);
            let indent = if first { bs.text_indent } else { 0.0 };
            let avail = (ex1 - ex0 - indent).max(EM);
            // Collect a line.
            let mut j = i;
            let mut w = 0f32;
            let mut forced = false;
            while j < words.len() {
                let wd = &words[j];
                if wd.text == "\n" {
                    forced = true;
                    j += 1;
                    break;
                }
                if wd.marker {
                    j += 1;
                    continue;
                }
                let space = if j > i && words[j - 1].space_after && !words[j - 1].marker { self.fonts.width(words[j - 1].style.font, words[j - 1].style.size, " ") } else { 0.0 };
                if j > i && w + space + wd.width > avail && words[i..j].iter().any(|x| !x.marker) {
                    break;
                }
                w += space + wd.width;
                j += 1;
            }
            if j == i {
                j = i + 1; // a single over-long word
            }
            let line: Vec<&Word> = words[i..j].iter().filter(|w| w.text != "\n").collect();
            let lh = line.iter().map(|w| w.style.size).fold(EM, f32::max) * bs.line_height;
            let baseline = self.y + lh * 0.8;
            let body: Vec<&&Word> = line.iter().filter(|w| !w.marker).collect();
            let gaps = body.iter().take(body.len().saturating_sub(1)).filter(|w| w.space_after).count();
            let last_line = j >= words.len() || forced;
            let (mut x, extra) = match bs.align {
                Align::Center => (ex0 + indent + (avail - w) / 2.0, 0.0),
                Align::Right => (ex0 + indent + avail - w, 0.0),
                Align::Justify if !last_line && gaps > 0 => (ex0 + indent, ((avail - w) / gaps as f32).min(EM * 2.0)),
                _ => (ex0 + indent, 0.0),
            };
            let mut line_text = String::new();
            for wd in line.iter().filter(|w| w.marker) {
                let space = self.fonts.width(wd.style.font, wd.style.size, " ");
                self.page_items_text(ex0 - wd.width - space, baseline - wd.style.shift, wd);
                line_text.push_str(&wd.text);
                line_text.push(' ');
            }
            for (k, wd) in body.iter().enumerate() {
                self.page_items_text(x, baseline - wd.style.shift, wd);
                if wd.style.underline {
                    let item = Item::Rect { x, y: baseline + wd.style.size * 0.1, w: wd.width, h: (wd.style.size * 0.06).max(0.5), color: wd.style.color };
                    self.page().items.push(item);
                }
                line_text.push_str(&wd.text);
                x += wd.width;
                if k + 1 < body.len() && wd.space_after {
                    x += self.fonts.width(wd.style.font, wd.style.size, " ") + extra;
                    line_text.push(' ');
                }
            }
            let p = self.page();
            p.text.push_str(&line_text);
            p.text.push('\n');
            self.y += lh;
            i = j;
            first = false;
        }
    }

    fn page_items_text(&mut self, x: f32, y: f32, w: &Word) {
        let item = Item::Text { x, y, size: w.style.size, font: w.style.font, color: w.style.color, text: w.text.clone() };
        self.page().items.push(item);
    }

    fn image(&mut self, img: Arc<Image>, bs: &BlockStyle, size: (Option<f32>, Option<f32>)) {
        let bx = &bs.bx;
        let maxw = self.x1 - self.x0 - bx.margin[1] - bx.margin[3];
        let maxh = PAGE_H - 2.0 * MARGIN;
        // Images at 96 dpi unless sized, shrunk to fit.
        let (iw, ih) = (img.w.max(1) as f32 * 0.75, img.h.max(1) as f32 * 0.75);
        let (mut w, mut h) = match size {
            (Some(w), Some(h)) => (w, h),
            (Some(w), None) => (w, w * ih / iw),
            (None, Some(h)) => (h * iw / ih, h),
            (None, None) => (iw, ih),
        };
        let s = (maxw / w).min(maxh / h).min(1.0);
        w *= s;
        h *= s;
        if bx.float != Side::None {
            // Floats sit at the current line; text flows beside them.
            self.flush_margin();
            if self.paginate && self.y + h > BOTTOM && self.y > MARGIN + 0.5 {
                self.new_page();
            }
            let page = self.pages.len() - 1;
            let gap = EM * 0.5;
            let (ex0, ex1) = self.line_edges(self.y, h);
            let x = if bx.float == Side::Left { ex0 + bx.margin[3] } else { ex1 - bx.margin[1] - w };
            let y = self.y + bx.margin[0];
            self.page().items.push(Item::Image { x, y, w, h, img });
            let (fx0, fx1) = if bx.float == Side::Left { (ex0, x + w + gap.max(bx.margin[1])) } else { (x - gap.max(bx.margin[3]), ex1) };
            self.floats.push(FloatBox { side: bx.float, page, x0: fx0, x1: fx1, bottom: y + h + bx.margin[2] });
            return;
        }
        self.pending_margin = self.pending_margin.max(bx.margin[0]);
        self.flush_margin();
        self.ensure_space(h);
        let x = match bs.align {
            Align::Center => self.x0 + (self.x1 - self.x0 - w) / 2.0,
            Align::Right => self.x1 - w - bx.margin[1],
            _ => self.x0 + bx.margin[3],
        };
        let y = self.y;
        self.page().items.push(Item::Image { x, y, w, h, img });
        self.y += h;
        self.pending_margin = bx.margin[2];
    }

    fn rule(&mut self) {
        self.pending_margin = self.pending_margin.max(EM * 0.5);
        self.flush_margin();
        self.ensure_space(EM);
        let y = self.y + EM * 0.25;
        let (x, w) = (self.x0, self.x1 - self.x0);
        self.page().items.push(Item::Rect { x, y, w, h: 0.75, color: [128, 128, 128] });
        self.y += EM * 0.5;
        self.pending_margin = EM * 0.5;
    }
}

fn push_edge(items: &mut Vec<Item>, x: f32, y: f32, w: f32, h: f32, c: [u8; 3], dashed: bool) {
    if !dashed {
        items.push(Item::Rect { x, y, w, h, color: c });
        return;
    }
    let horizontal = w >= h;
    let (len, th) = if horizontal { (w, h) } else { (h, w) };
    let dash = (th * 3.0).max(2.0);
    let mut t = 0.0;
    while t < len {
        let d = dash.min(len - t);
        if horizontal {
            items.push(Item::Rect { x: x + t, y, w: d, h, color: c });
        } else {
            items.push(Item::Rect { x, y: y + t, w, h: d, color: c });
        }
        t += dash * 2.0;
    }
}

struct Chapter<'a> {
    zip: &'a Zip,
    path: String,
    css: Vec<(Selector, Vec<(String, String)>)>,
}

fn block_tag(t: &str) -> bool {
    matches!(
        t,
        "p" | "div" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6" | "li" | "ul" | "ol" | "blockquote" | "pre" | "section" | "article"
            | "header" | "footer" | "body" | "table" | "tr" | "dl" | "dt" | "dd" | "figure" | "figcaption" | "center" | "aside"
            | "nav" | "address" | "hr" | "main" | "caption" | "td" | "th"
    )
}

/// A CSS length in points: px are 0.75 pt (96 dpi), em relative to `em`.
fn css_len(v: &str, em: f32) -> Option<Len> {
    let v = v.trim();
    if v == "0" {
        return Some(Len::Abs(0.0));
    }
    let idx = v.find(|c: char| c.is_ascii_alphabetic() || c == '%').unwrap_or(v.len());
    let (num, unit) = v.split_at(idx);
    let n: f32 = num.trim().parse().ok()?;
    if !n.is_finite() {
        return None;
    }
    Some(match unit {
        "%" => Len::Pct(n),
        "pt" => Len::Abs(n),
        "px" | "" => Len::Abs(n * 0.75),
        "em" => Len::Abs(n * em),
        "rem" => Len::Abs(n * EM),
        "ex" => Len::Abs(n * em * 0.5),
        "in" => Len::Abs(n * 72.0),
        "cm" => Len::Abs(n * 72.0 / 2.54),
        "mm" => Len::Abs(n * 72.0 / 25.4),
        "pc" => Len::Abs(n * 12.0),
        _ => return None,
    })
}

fn css_abs(v: &str, em: f32, of: f32) -> Option<f32> {
    css_len(v, em).map(|l| l.resolve(of))
}

/// Expands 1-4 values to top, right, bottom, left.
fn four<T: Clone>(v: &[T]) -> Option<[T; 4]> {
    Some(match v.len() {
        1 => [v[0].clone(), v[0].clone(), v[0].clone(), v[0].clone()],
        2 => [v[0].clone(), v[1].clone(), v[0].clone(), v[1].clone()],
        3 => [v[0].clone(), v[1].clone(), v[2].clone(), v[1].clone()],
        4 => [v[0].clone(), v[1].clone(), v[2].clone(), v[3].clone()],
        _ => return None,
    })
}

/// Parses a border shorthand value: (width, colour, style).
fn border_parts(v: &str, em: f32, current: [u8; 3]) -> (Option<f32>, Option<[u8; 3]>, Option<String>) {
    let (mut w, mut c, mut st) = (None, None, None);
    for t in v.split_whitespace() {
        match t {
            "none" | "hidden" | "solid" | "dashed" | "dotted" | "double" | "groove" | "ridge" | "inset" | "outset" => st = Some(t.to_string()),
            "thin" => w = Some(0.75),
            "medium" => w = Some(2.25),
            "thick" => w = Some(3.75),
            _ => {
                if let Some(l) = css_abs(t, em, 0.0) {
                    w = Some(l);
                } else if let Some(col) = super::svg::parse_color(t, current) {
                    c = Some(col);
                }
            }
        }
    }
    (w, c, st)
}

impl<'a> Chapter<'a> {
    fn decls(&self, e: &Element) -> Vec<(String, String)> {
        let mut d = Vec::new();
        for (sel, decls) in &self.css {
            if css_matches(sel, e) {
                d.extend(decls.iter().cloned());
            }
        }
        if let Some(st) = e.attr("style") {
            d.extend(parse_decls(st));
        }
        d
    }

    /// Computed style of `e` given its parent's; `table_border` is the
    /// enclosing table's border/cellpadding attributes for cells.
    fn styles(&self, e: &Element, inl: &InlineStyle, blk: &BlockStyle, cell_defaults: Option<(f32, f32)>) -> (InlineStyle, BlockStyle, bool) {
        let mut s = inl.clone();
        let mut b = blk.clone();
        b.bx = BoxStyle::default();
        let tag = e.tag();
        let em = inl.size;
        match tag {
            "b" | "strong" => s.font.bold = true,
            "i" | "em" | "cite" | "var" | "dfn" => s.font.italic = true,
            "code" | "tt" | "kbd" | "samp" => s.font.mono = true,
            "u" | "ins" => s.underline = true,
            "sup" => {
                s.size *= 0.7;
                s.shift += inl.size * 0.35;
            }
            "sub" => {
                s.size *= 0.7;
                s.shift -= inl.size * 0.15;
            }
            "small" => s.size *= 0.85,
            "big" => s.size *= 1.2,
            "a" => s.color = [0, 0, 160],
            "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => {
                let f = match tag {
                    "h1" => 2.0,
                    "h2" => 1.5,
                    "h3" => 1.17,
                    "h4" => 1.0,
                    "h5" => 0.83,
                    _ => 0.67,
                };
                s.size = EM * f;
                s.font.bold = true;
                b.bx.margin[0] = s.size * 0.8;
                b.bx.margin[2] = s.size * 0.5;
                b.text_indent = 0.0;
            }
            "p" | "dl" => {
                b.bx.margin[0] = EM * 0.5;
                b.bx.margin[2] = EM * 0.5;
            }
            "blockquote" | "figure" => {
                b.bx.margin = [EM * 0.5, EM * 2.0, EM * 0.5, EM * 2.0];
            }
            "ul" | "ol" => {
                b.bx.margin[0] = EM * 0.5;
                b.bx.margin[2] = EM * 0.5;
                b.bx.padding[3] = EM * 2.0;
            }
            "dd" => b.bx.margin[3] = EM * 2.0,
            "pre" => {
                s.font.mono = true;
                b.pre = true;
                b.bx.margin[0] = EM * 0.5;
                b.bx.margin[2] = EM * 0.5;
            }
            "center" => b.align = Align::Center,
            "table" => {
                b.bx.margin[0] = EM * 0.5;
                b.bx.margin[2] = EM * 0.5;
                b.text_indent = 0.0;
                if let Some(w) = e.attr("width").and_then(|w| css_len(w, em)) {
                    b.bx.width = Some(w);
                }
                if let Some(c) = e.attr("bgcolor").and_then(|c| super::svg::parse_color(c, s.color)) {
                    b.bx.background = Some(c);
                }
                let border: f32 = e.attr("border").and_then(|v| v.trim().parse().ok()).unwrap_or(0.0);
                if border > 0.0 {
                    b.bx.border = [border * 0.75; 4];
                    b.bx.border_color = [[128, 128, 128]; 4];
                }
                if e.attr("align") == Some("center") {
                    b.bx.margin_auto = [true, true];
                }
            }
            "td" | "th" => {
                b.text_indent = 0.0;
                if tag == "th" {
                    s.font.bold = true;
                    b.align = Align::Center;
                }
                if let Some((border, pad)) = cell_defaults {
                    b.bx.padding = [pad; 4];
                    if border > 0.0 {
                        b.bx.border = [0.75; 4];
                        b.bx.border_color = [[128, 128, 128]; 4];
                    }
                }
                if let Some(w) = e.attr("width").and_then(|w| css_len(w, em)) {
                    b.bx.width = Some(w);
                }
                if let Some(c) = e.attr("bgcolor").and_then(|c| super::svg::parse_color(c, s.color)) {
                    b.bx.background = Some(c);
                }
                b.bx.valign = match e.attr("valign") {
                    Some("top") => VAlign::Top,
                    Some("bottom") => VAlign::Bottom,
                    _ => VAlign::Middle,
                };
            }
            "img" => {
                if let Some(a) = e.attr("align") {
                    b.bx.float = match a {
                        "left" => Side::Left,
                        "right" => Side::Right,
                        _ => Side::None,
                    };
                }
            }
            _ => {}
        }
        if let Some(a) = e.attr("align").filter(|_| !matches!(tag, "table" | "img")) {
            b.align = match a {
                "center" => Align::Center,
                "right" => Align::Right,
                "justify" => Align::Justify,
                _ => Align::Left,
            };
        }
        let mut hidden = false;
        for (k, v) in self.decls(e) {
            let v = v.trim().to_ascii_lowercase();
            let em = s.size;
            let vals: Vec<&str> = v.split_whitespace().collect();
            match k.as_str() {
                "font-weight" => s.font.bold = v == "bold" || v == "bolder" || v.parse::<u32>().map(|w| w >= 600).unwrap_or(false),
                "font-style" => s.font.italic = v == "italic" || v == "oblique",
                "font-family" => s.font.mono = v.contains("mono") || v.contains("courier"),
                "font-size" => {
                    let named = match v.as_str() {
                        "xx-small" => Some(0.6),
                        "x-small" => Some(0.75),
                        "small" | "smaller" => Some(0.89),
                        "medium" => Some(1.0),
                        "large" | "larger" => Some(1.2),
                        "x-large" => Some(1.5),
                        "xx-large" => Some(2.0),
                        _ => None,
                    };
                    s.size = match named {
                        Some(f) => EM * f,
                        None => css_len(&v, inl.size).map(|l| l.resolve(inl.size)).unwrap_or(s.size),
                    }
                    .clamp(4.0, 72.0);
                }
                "color" => {
                    if let Some(c) = super::svg::parse_color(&v, s.color) {
                        s.color = c;
                    }
                }
                "text-decoration" | "text-decoration-line" => s.underline = v.contains("underline"),
                "text-align" => {
                    b.align = match v.as_str() {
                        "center" => Align::Center,
                        "right" | "end" => Align::Right,
                        "justify" => Align::Justify,
                        _ => Align::Left,
                    }
                }
                "text-indent" => b.text_indent = css_abs(&v, em, PAGE_W).unwrap_or(0.0),
                "line-height" => {
                    b.line_height = match v.parse::<f32>() {
                        Ok(f) => f,
                        Err(_) => css_len(&v, em).map(|l| l.resolve(em * 100.0) / em).unwrap_or(1.25),
                    }
                    .clamp(0.8, 4.0)
                }
                "margin" => {
                    let parsed: Vec<Option<f32>> = vals.iter().map(|t| if *t == "auto" { None } else { css_abs(t, em, PAGE_W) }).collect();
                    if let Some(m) = four(&parsed) {
                        for i in 0..4 {
                            b.bx.margin[i] = m[i].unwrap_or(0.0);
                        }
                        b.bx.margin_auto = [m[3].is_none(), m[1].is_none()];
                    }
                }
                "margin-top" => b.bx.margin[0] = css_abs(&v, em, PAGE_W).unwrap_or(0.0),
                "margin-right" | "margin-left" => {
                    let i = if k == "margin-right" { 1 } else { 3 };
                    if v == "auto" {
                        b.bx.margin_auto[if i == 3 { 0 } else { 1 }] = true;
                    } else {
                        b.bx.margin[i] = css_abs(&v, em, PAGE_W).unwrap_or(0.0);
                    }
                }
                "margin-bottom" => b.bx.margin[2] = css_abs(&v, em, PAGE_W).unwrap_or(0.0),
                "padding" => {
                    let parsed: Vec<f32> = vals.iter().filter_map(|t| css_abs(t, em, PAGE_W)).collect();
                    if let Some(p) = four(&parsed) {
                        b.bx.padding = p.map(|x| x.max(0.0));
                    }
                }
                "padding-top" | "padding-right" | "padding-bottom" | "padding-left" => {
                    let i = ["padding-top", "padding-right", "padding-bottom", "padding-left"].iter().position(|n| *n == k).unwrap();
                    b.bx.padding[i] = css_abs(&v, em, PAGE_W).unwrap_or(0.0).max(0.0);
                }
                "border" | "border-top" | "border-right" | "border-bottom" | "border-left" => {
                    let (w, c, st) = border_parts(&v, em, s.color);
                    let sides: Vec<usize> = match k.as_str() {
                        "border-top" => vec![0],
                        "border-right" => vec![1],
                        "border-bottom" => vec![2],
                        "border-left" => vec![3],
                        _ => vec![0, 1, 2, 3],
                    };
                    let none = matches!(st.as_deref(), Some("none") | Some("hidden"));
                    for i in sides {
                        b.bx.border[i] = if none { 0.0 } else { w.unwrap_or(if st.is_some() { 2.25 } else { b.bx.border[i] }) };
                        b.bx.border_color[i] = c.unwrap_or(s.color);
                    }
                    if matches!(st.as_deref(), Some("dashed") | Some("dotted")) {
                        b.bx.border_dashed = true;
                    }
                }
                "border-width" => {
                    let parsed: Vec<f32> = vals.iter().filter_map(|t| border_parts(t, em, s.color).0).collect();
                    if let Some(p) = four(&parsed) {
                        b.bx.border = p;
                    }
                }
                "border-color" => {
                    let parsed: Vec<[u8; 3]> = vals.iter().filter_map(|t| super::svg::parse_color(t, s.color)).collect();
                    if let Some(p) = four(&parsed) {
                        b.bx.border_color = p;
                    }
                }
                "border-style" => {
                    if vals.iter().all(|t| *t == "none" || *t == "hidden") {
                        b.bx.border = [0.0; 4];
                    } else if b.bx.border.iter().all(|&x| x == 0.0) {
                        b.bx.border = [2.25; 4];
                        b.bx.border_color = [s.color; 4];
                    }
                    b.bx.border_dashed = vals.iter().any(|t| *t == "dashed" || *t == "dotted");
                }
                "background" | "background-color" => {
                    if v.contains("none") || v.contains("transparent") {
                        b.bx.background = None;
                    } else if let Some(c) = vals.iter().find_map(|t| super::svg::parse_color(t, s.color)) {
                        b.bx.background = Some(c);
                    }
                }
                "width" => b.bx.width = css_len(&v, em),
                "max-width" => b.bx.max_width = css_len(&v, em),
                "height" | "min-height" => b.bx.height = css_abs(&v, em, PAGE_H),
                "float" => {
                    b.bx.float = match v.as_str() {
                        "left" => Side::Left,
                        "right" => Side::Right,
                        _ => Side::None,
                    }
                }
                "clear" => b.bx.clear = v != "none",
                "vertical-align" if matches!(tag, "td" | "th") => {
                    b.bx.valign = match v.as_str() {
                        "top" => VAlign::Top,
                        "bottom" => VAlign::Bottom,
                        _ => VAlign::Middle,
                    }
                }
                "display" if v == "none" => hidden = true,
                "page-break-before" | "break-before" => b.bx.page_break_before = v == "always" || v == "page",
                "page-break-after" | "break-after" => b.bx.page_break_after = v == "always" || v == "page",
                _ => {}
            }
        }
        (s, b, hidden)
    }

    /// Lays out the children of `e`: inline content collects into `words`
    /// (flushed as a paragraph before each nested block).
    #[allow(clippy::too_many_arguments)]
    fn flow(&self, lay: &mut Layout<'_>, e: &Element, inl: &InlineStyle, blk: &BlockStyle, words: &mut Vec<Word>, list_counter: &mut Vec<u32>, depth: u32) {
        if depth > 64 {
            return;
        }
        for c in &e.children {
            match c {
                Node::Text(t) => self.text(lay, t, inl, blk, words),
                Node::Element(ch) => {
                    let tag = ch.tag();
                    if matches!(tag, "script" | "style" | "head" | "title" | "svg" | "math") {
                        continue;
                    }
                    let (s, b, hidden) = self.styles(ch, inl, blk, None);
                    if hidden {
                        continue;
                    }
                    match tag {
                        "br" => words.push(Word { text: "\n".into(), style: s, width: 0.0, space_after: false, marker: false }),
                        "img" | "image" => {
                            let src = ch.attr("src").or_else(|| ch.attr("href")).unwrap_or("");
                            let p = resolve_path(&self.path, src);
                            if let Some(img) = self.zip.read_name(&p).and_then(|d| decode_image_file(&d)) {
                                let cw = lay.x1 - lay.x0;
                                let dim = |attr: &str, css: Option<Len>| css.map(|l| l.resolve(cw)).or_else(|| ch.attr(attr).and_then(|v| css_abs(v, s.size, cw)));
                                let size = (dim("width", b.bx.width), dim("height", b.bx.height.map(Len::Abs)));
                                if b.bx.float == Side::None {
                                    lay.paragraph(&std::mem::take(words), blk);
                                }
                                lay.image(Arc::new(img), &b, size);
                            }
                        }
                        "hr" => {
                            lay.paragraph(&std::mem::take(words), blk);
                            lay.rule();
                        }
                        "table" => {
                            lay.paragraph(&std::mem::take(words), blk);
                            self.table(lay, ch, &s, &b, depth + 1);
                        }
                        t if block_tag(t) => {
                            lay.paragraph(&std::mem::take(words), blk);
                            if t == "ol" || t == "ul" {
                                let start = ch.attr("start").and_then(|v| v.parse().ok()).unwrap_or(1);
                                list_counter.push(if t == "ol" { start } else { 0 });
                            }
                            let ob = lay.open_box(&b.bx);
                            let mut inner = Vec::new();
                            if t == "li" {
                                let marker = match list_counter.last_mut() {
                                    Some(n) if *n > 0 => {
                                        let m = format!("{}.", n);
                                        *n += 1;
                                        m
                                    }
                                    _ => "•".to_string(),
                                };
                                let w = lay.fonts.width(s.font, s.size, &marker);
                                inner.push(Word { text: marker, style: s.clone(), width: w, space_after: true, marker: true });
                            }
                            self.flow(lay, ch, &s, &b, &mut inner, list_counter, depth + 1);
                            lay.paragraph(&inner, &b);
                            lay.close_box(ob);
                            if t == "ol" || t == "ul" {
                                list_counter.pop();
                            }
                        }
                        _ => self.flow(lay, ch, &s, blk, words, list_counter, depth + 1),
                    }
                }
            }
        }
    }

    fn text(&self, lay: &mut Layout<'_>, t: &str, s: &InlineStyle, blk: &BlockStyle, words: &mut Vec<Word>) {
        if blk.pre {
            for (i, line) in t.split('\n').enumerate() {
                if i > 0 {
                    words.push(Word { text: "\n".into(), style: s.clone(), width: 0.0, space_after: false, marker: false });
                }
                if !line.is_empty() {
                    let w = lay.fonts.width(s.font, s.size, line);
                    words.push(Word { text: line.to_string(), style: s.clone(), width: w, space_after: false, marker: false });
                }
            }
            return;
        }
        let leading_space = t.starts_with(char::is_whitespace);
        if leading_space {
            if let Some(last) = words.last_mut() {
                last.space_after = true;
            }
        }
        let parts: Vec<&str> = t.split_whitespace().collect();
        let trailing = t.ends_with(char::is_whitespace);
        for (i, p) in parts.iter().enumerate() {
            let w = lay.fonts.width(s.font, s.size, p);
            words.push(Word { text: p.to_string(), style: s.clone(), width: w, space_after: i + 1 < parts.len() || trailing, marker: false });
        }
    }

    /// (minimum, preferred) content widths of an element: its longest word
    /// or image, and its widest unbroken line.
    fn measure(&self, fonts: &mut Fonts, e: &Element, inl: &InlineStyle, blk: &BlockStyle, depth: u32) -> (f32, f32) {
        let mut min = 0f32;
        let mut line = 0f32;
        let mut max = 0f32;
        self.measure_into(fonts, e, inl, blk, depth, &mut min, &mut line, &mut max);
        (min, max.max(line))
    }

    #[allow(clippy::too_many_arguments)]
    fn measure_into(&self, fonts: &mut Fonts, e: &Element, inl: &InlineStyle, blk: &BlockStyle, depth: u32, min: &mut f32, line: &mut f32, max: &mut f32) {
        if depth > 32 {
            return;
        }
        for c in &e.children {
            match c {
                Node::Text(t) => {
                    let space = fonts.width(inl.font, inl.size, " ");
                    if blk.pre {
                        for (i, l) in t.split('\n').enumerate() {
                            if i > 0 {
                                *max = max.max(*line);
                                *line = 0.0;
                            }
                            let w = fonts.width(inl.font, inl.size, l);
                            *min = min.max(w);
                            *line += w;
                        }
                        continue;
                    }
                    for (i, wd) in t.split_whitespace().enumerate() {
                        let w = fonts.width(inl.font, inl.size, wd);
                        *min = min.max(w);
                        *line += w + if i > 0 || t.starts_with(char::is_whitespace) { space } else { 0.0 };
                    }
                }
                Node::Element(ch) => {
                    let tag = ch.tag();
                    if matches!(tag, "script" | "style" | "head" | "title" | "svg" | "math") {
                        continue;
                    }
                    let (s, b, hidden) = self.styles(ch, inl, blk, None);
                    if hidden {
                        continue;
                    }
                    let extra = b.bx.margin[1] + b.bx.margin[3] + b.bx.padding[1] + b.bx.padding[3] + b.bx.border[1] + b.bx.border[3];
                    match tag {
                        "br" => {
                            *max = max.max(*line);
                            *line = 0.0;
                        }
                        "img" | "image" => {
                            let src = ch.attr("src").or_else(|| ch.attr("href")).unwrap_or("");
                            let w = ch
                                .attr("width")
                                .and_then(|v| css_abs(v, s.size, 0.0))
                                .or_else(|| self.zip.read_name(&resolve_path(&self.path, src)).and_then(|d| decode_image_file(&d)).map(|i| i.w as f32 * 0.75))
                                .unwrap_or(0.0)
                                .min(PAGE_W - 2.0 * MARGIN);
                            *min = min.max(w);
                            *line += w;
                        }
                        t if block_tag(t) => {
                            *max = max.max(*line);
                            *line = 0.0;
                            let (cmin, cmax) = self.measure(fonts, ch, &s, &b, depth + 1);
                            let fixed = b.bx.width.and_then(|l| if let Len::Abs(v) = l { Some(v) } else { None });
                            *min = min.max(fixed.unwrap_or(cmin) + extra);
                            *max = max.max(fixed.unwrap_or(cmax) + extra);
                        }
                        _ => self.measure_into(fonts, ch, &s, blk, depth + 1, min, line, max),
                    }
                }
            }
        }
    }

    /// Table layout: a grid of cells (colspan/rowspan) with automatic column
    /// widths from the cells' minimum and preferred widths (CSS 2.1 §17.5.2.2),
    /// rows paginated whole where they fit.
    fn table(&self, lay: &mut Layout<'_>, t: &Element, inl: &InlineStyle, blk: &BlockStyle, depth: u32) {
        let border_attr: f32 = t.attr("border").and_then(|v| v.trim().parse().ok()).unwrap_or(0.0);
        let decls = self.decls(t);
        let collapse = decls.iter().any(|(k, v)| k == "border-collapse" && v.trim() == "collapse");
        let mut spacing = t.attr("cellspacing").and_then(|v| v.trim().parse::<f32>().ok()).map(|v| v * 0.75).unwrap_or(1.5);
        if let Some((_, v)) = decls.iter().find(|(k, _)| k == "border-spacing") {
            spacing = css_abs(v.split_whitespace().next().unwrap_or("0"), inl.size, 0.0).unwrap_or(spacing);
        }
        if collapse {
            spacing = 0.0;
        }
        let pad = t.attr("cellpadding").and_then(|v| v.trim().parse::<f32>().ok()).map(|v| v * 0.75).unwrap_or(0.75);
        // Rows (also inside thead/tbody/tfoot) and the caption.
        let mut rows: Vec<&Element> = Vec::new();
        let mut caption = None;
        let mut footer: Vec<&Element> = Vec::new();
        for c in t.elements() {
            match c.tag() {
                "tr" => rows.push(c),
                "thead" | "tbody" => rows.extend(c.elements().filter(|r| r.tag() == "tr")),
                "tfoot" => footer.extend(c.elements().filter(|r| r.tag() == "tr")),
                "caption" => caption = Some(c),
                _ => {}
            }
        }
        rows.extend(footer);
        struct Cell<'e> {
            el: &'e Element,
            row: usize,
            col: usize,
            colspan: usize,
            rowspan: usize,
            inl: InlineStyle,
            blk: BlockStyle,
            bg: Option<[u8; 3]>,
        }
        let mut cells: Vec<Cell> = Vec::new();
        let mut occupied: Vec<Vec<bool>> = vec![Vec::new(); rows.len()];
        for (r, tr) in rows.iter().enumerate() {
            let (rs, rb, rhidden) = self.styles(tr, inl, blk, None);
            if rhidden {
                continue;
            }
            let mut col = 0;
            for td in tr.elements().filter(|c| matches!(c.tag(), "td" | "th")) {
                while occupied[r].get(col).copied().unwrap_or(false) {
                    col += 1;
                }
                let colspan = td.attr("colspan").and_then(|v| v.trim().parse::<usize>().ok()).unwrap_or(1).clamp(1, 64);
                let rowspan = td.attr("rowspan").and_then(|v| v.trim().parse::<usize>().ok()).unwrap_or(1).clamp(1, rows.len() - r);
                for rr in r..r + rowspan {
                    let o = &mut occupied[rr];
                    if o.len() < col + colspan {
                        o.resize(col + colspan, false);
                    }
                    for cc in col..col + colspan {
                        o[cc] = true;
                    }
                }
                let border = if collapse { border_attr.min(1.0) } else { border_attr };
                let (cs, cb, hidden) = self.styles(td, &rs, &rb, Some((border, pad)));
                if !hidden {
                    cells.push(Cell { el: td, row: r, col, colspan, rowspan, inl: cs, blk: cb, bg: rb.bx.background });
                }
                col += colspan;
            }
        }
        let ncols = occupied.iter().map(|o| o.len()).max().unwrap_or(0);
        if ncols == 0 {
            return;
        }
        // Column widths.
        let hextra = |c: &Cell| c.blk.bx.padding[1] + c.blk.bx.padding[3] + c.blk.bx.border[1] + c.blk.bx.border[3];
        let mut cmin = vec![0f32; ncols];
        let mut cmax = vec![0f32; ncols];
        let mut fixed: Vec<Option<Len>> = vec![None; ncols];
        let mut spans: Vec<(usize, usize, f32, f32)> = Vec::new();
        for c in &cells {
            let (mut mn, mut mx) = self.measure(lay.fonts, c.el, &c.inl, &c.blk, depth);
            mn += hextra(c);
            mx = mx.max(mn - hextra(c)) + hextra(c);
            if c.colspan == 1 {
                cmin[c.col] = cmin[c.col].max(mn);
                cmax[c.col] = cmax[c.col].max(mx);
                if let Some(w) = c.blk.bx.width {
                    fixed[c.col] = Some(w);
                }
            } else {
                spans.push((c.col, c.colspan, mn, mx));
            }
        }
        for (col, n, mn, mx) in spans {
            let gaps = spacing * (n - 1) as f32;
            let (smin, smax): (f32, f32) = (cmin[col..col + n].iter().sum::<f32>() + gaps, cmax[col..col + n].iter().sum::<f32>() + gaps);
            if mn > smin {
                let add = (mn - smin) / n as f32;
                cmin[col..col + n].iter_mut().for_each(|v| *v += add);
            }
            if mx > smax {
                let add = (mx - smax) / n as f32;
                cmax[col..col + n].iter_mut().for_each(|v| *v += add);
            }
        }
        if let Some(cap) = caption {
            let (cs, mut cb, _) = self.styles(cap, inl, blk, None);
            cb.align = Align::Center;
            let mut w = Vec::new();
            let mut counters = Vec::new();
            lay.pending_margin = lay.pending_margin.max(blk.bx.margin[0]);
            self.flow(lay, cap, &cs, &cb, &mut w, &mut counters, depth + 1);
            lay.paragraph(&w, &cb);
        }
        let tb = &blk.bx;
        let container = lay.x1 - lay.x0;
        let frame = tb.margin[1] + tb.margin[3] + tb.padding[1] + tb.padding[3] + tb.border[1] + tb.border[3];
        let gaps = spacing * (ncols + 1) as f32;
        let avail = (container - frame - gaps).max(EM);
        for i in 0..ncols {
            if let Some(f) = fixed[i] {
                let w = f.resolve(avail).max(cmin[i]);
                cmin[i] = w;
                cmax[i] = w;
            }
            cmax[i] = cmax[i].max(cmin[i]);
        }
        let (smin, smax): (f32, f32) = (cmin.iter().sum(), cmax.iter().sum());
        let target = tb.width.map(|w| w.resolve(container) - gaps);
        let widths: Vec<f32> = if smin >= avail {
            cmin.iter().map(|w| w * avail / smin.max(0.001)).collect()
        } else if let Some(tw) = target.map(|t| t.clamp(smin, avail)) {
            if smax <= tw {
                // Grow columns in proportion to their preferred widths.
                cmax.iter().map(|w| w + (tw - smax) * if smax > 0.0 { w / smax } else { 1.0 / ncols as f32 }).collect()
            } else {
                cmin.iter().zip(&cmax).map(|(a, b)| a + (b - a) * (tw - smin) / (smax - smin).max(0.001)).collect()
            }
        } else if smax <= avail {
            cmax.clone()
        } else {
            cmin.iter().zip(&cmax).map(|(a, b)| a + (b - a) * (avail - smin) / (smax - smin).max(0.001)).collect()
        };
        let table_w: f32 = widths.iter().sum::<f32>() + gaps;
        let ob = lay.open_box(&BoxStyle { width: Some(Len::Abs(table_w)), max_width: None, ..tb.clone() });
        let mut colx = vec![lay.x0 + spacing; ncols + 1];
        for i in 0..ncols {
            colx[i + 1] = colx[i] + widths[i] + spacing;
        }
        lay.flush_margin();
        // Lay out each cell on its own endless page.
        struct Done {
            items: Vec<Item>,
            text: String,
            h: f32,
        }
        let mut done: Vec<Done> = Vec::new();
        for c in &cells {
            let x0 = colx[c.col];
            let x1 = colx[c.col + c.colspan] - spacing;
            let bx = &c.blk.bx;
            let mut sub = Layout::new(lay.fonts, x0 + bx.border[3] + bx.padding[3], (x1 - bx.border[1] - bx.padding[1]).max(x0 + 1.0), false);
            let mut words = Vec::new();
            let mut counters = Vec::new();
            let mut cblk = c.blk.clone();
            cblk.bx = BoxStyle::default();
            self.flow(&mut sub, c.el, &c.inl, &cblk, &mut words, &mut counters, depth + 1);
            sub.paragraph(&words, &cblk);
            let h = sub.y + bx.padding[0] + bx.padding[2] + bx.border[0] + bx.border[2];
            let page = sub.pages.pop().unwrap_or_default();
            done.push(Done { items: page.items, text: page.text, h: h.max(bx.height.unwrap_or(0.0)) });
        }
        // Row heights (rowspan cells stretch their last row).
        let mut row_h = vec![0f32; rows.len()];
        for (c, d) in cells.iter().zip(&done) {
            if c.rowspan == 1 {
                row_h[c.row] = row_h[c.row].max(d.h);
            }
        }
        for (c, d) in cells.iter().zip(&done) {
            if c.rowspan > 1 {
                let span: f32 = row_h[c.row..c.row + c.rowspan].iter().sum::<f32>() + spacing * (c.rowspan - 1) as f32;
                if d.h > span {
                    row_h[c.row + c.rowspan - 1] += d.h - span;
                }
            }
        }
        // Place rows.
        lay.y += spacing;
        let page_h = BOTTOM - MARGIN;
        let mut row_pos: Vec<(usize, f32)> = vec![(0, 0.0); rows.len()];
        let mut row_text: Vec<Vec<String>> = vec![Vec::new(); rows.len()];
        for r in 0..rows.len() {
            if lay.paginate && lay.y + row_h[r] > BOTTOM && lay.y > MARGIN + 0.5 && row_h[r] <= page_h {
                lay.new_page();
            }
            row_pos[r] = (lay.pages.len() - 1, lay.y);
            lay.y += row_h[r] + spacing;
        }
        // Rows taller than a page continue on the following pages.
        let end_page = lay.pages.len() - 1;
        let place = |lay: &mut Layout<'_>, page: usize, y_top: f32, rel: f32| -> (usize, f32) {
            if !lay.paginate {
                return (page, y_top + rel);
            }
            let global = (y_top - MARGIN) + rel;
            let extra_pages = (global / page_h).floor().max(0.0) as usize;
            (page + extra_pages, MARGIN + global - extra_pages as f32 * page_h)
        };
        let mut max_page = end_page;
        let nrows = rows.len();
        for (c, d) in cells.into_iter().zip(done) {
            let (page, y) = row_pos[c.row];
            let h: f32 = row_h[c.row..c.row + c.rowspan].iter().sum::<f32>() + spacing * (c.rowspan - 1) as f32;
            let bx = &c.blk.bx;
            let x0 = colx[c.col];
            let x1 = colx[c.col + c.colspan] - spacing;
            let free = h - d.h;
            let dy = bx.border[0] + bx.padding[0] + match bx.valign {
                VAlign::Top => 0.0,
                VAlign::Middle => free / 2.0,
                VAlign::Bottom => free,
            };
            let mut deco = Vec::new();
            if let Some(bg) = bx.background.or(c.bg) {
                deco.push((0.0, Item::Rect { x: x0, y: 0.0, w: x1 - x0, h, color: bg }));
            }
            // Collapsed borders: neighbours share an edge, drawn once.
            let last_col = c.col + c.colspan >= ncols;
            let last_row = c.row + c.rowspan >= nrows;
            let rb = if collapse && !last_col { 0.0 } else { bx.border[1] };
            let bb = if collapse && !last_row { 0.0 } else { bx.border[2] };
            let edges = [
                (bx.border[0], x0, 0.0, x1 - x0, bx.border[0], bx.border_color[0]),
                (bb, x0, h - bb, x1 - x0, bb, bx.border_color[2]),
                (bx.border[3], x0, 0.0, bx.border[3], h, bx.border_color[3]),
                (rb, x1 - rb, 0.0, rb, h, bx.border_color[1]),
            ];
            let mut edge_items = Vec::new();
            for (bw, ex, ey, ew, eh, col) in edges {
                if bw > 0.0 {
                    push_edge(&mut edge_items, ex, ey, ew, eh, col, bx.border_dashed);
                }
            }
            for it in edge_items {
                deco.push((0.0, it));
            }
            for (_, mut it) in deco {
                let rel = it.y();
                let (p, ny) = place(lay, page, y, rel);
                it.shift(0.0, ny - rel);
                while lay.pages.len() <= p {
                    lay.pages.push(Page::default());
                }
                // Backgrounds and borders go below the cell's text.
                let at = lay.pages[p].items.len();
                lay.pages[p].items.insert(at, it);
                max_page = max_page.max(p);
            }
            for mut it in d.items {
                let rel = it.y() + dy;
                let (p, ny) = place(lay, page, y, rel);
                it.shift(0.0, ny - it.y());
                while lay.pages.len() <= p {
                    lay.pages.push(Page::default());
                }
                lay.pages[p].items.push(it);
                max_page = max_page.max(p);
            }
            row_text[c.row].push(d.text.split_whitespace().collect::<Vec<_>>().join(" "));
        }
        // Text extraction: one line per row, cells separated by tabs.
        for (r, cols) in row_text.iter().enumerate() {
            let p = row_pos[r].0;
            if p < lay.pages.len() {
                lay.pages[p].text.push_str(&cols.join("\t"));
                lay.pages[p].text.push('\n');
            }
        }
        if max_page > end_page && lay.paginate {
            // Continue after the overflowing row.
            let last_y = lay.pages[max_page].items.iter().map(|i| i.y()).fold(MARGIN, f32::max);
            lay.y = last_y + EM;
        }
        lay.close_box(ob);
    }
}

pub struct EpubDocument {
    pages: Vec<Page>,
    fonts: std::sync::Mutex<Fonts>,
    pub title: String,
}

impl EpubDocument {
    pub fn open(zip: Zip) -> Result<Box<dyn PagedDocument>> {
        Ok(Box::new(Self::load(zip)?))
    }

    fn load(zip: Zip) -> Result<EpubDocument> {
        let container = zip.read_name("META-INF/container.xml").and_then(|d| xml::parse(&xml::decode_text(&d)));
        let opf_path = container
            .as_ref()
            .and_then(|c| c.find("rootfile"))
            .and_then(|r| r.attr("full-path"))
            .map(|s| s.to_string())
            .or_else(|| zip.entries.iter().find(|e| e.name.ends_with(".opf")).map(|e| e.name.clone()))
            .ok_or_else(|| Error::Syntax("EPUB without package document".into()))?;
        let opf = zip.read_name(&opf_path).and_then(|d| xml::parse(&xml::decode_text(&d))).ok_or_else(|| Error::Syntax("bad OPF".into()))?;
        let title = opf.find("title").map(|t| t.text()).unwrap_or_default();
        let mut manifest = std::collections::HashMap::new();
        if let Some(m) = opf.find("manifest") {
            for it in m.elements() {
                if let (Some(id), Some(href)) = (it.attr("id"), it.attr("href")) {
                    manifest.insert(id.to_string(), resolve_path(&opf_path, href));
                }
            }
        }
        let spine: Vec<String> = opf.find("spine").map(|s| s.elements().filter_map(|i| i.attr("idref")).filter_map(|id| manifest.get(id).cloned()).collect()).unwrap_or_default();
        if spine.is_empty() {
            return Err(Error::Syntax("EPUB has an empty spine".into()));
        }
        let mut fonts = Fonts::new();
        let mut lay = Layout::new(&mut fonts, MARGIN, PAGE_W - MARGIN, true);
        let mut first_chapter = true;
        for (ci, path) in spine.iter().enumerate() {
            let Some(data) = zip.read_name(path) else { continue };
            let Some(html) = xml::parse(&xml::decode_text(&data)) else { continue };
            // Stylesheets: linked and embedded.
            let mut css = Vec::new();
            if let Some(head) = html.find("head") {
                for l in head.elements() {
                    if l.tag() == "link" && l.attr("rel").map(|r| r.contains("stylesheet")).unwrap_or(false) {
                        if let Some(d) = l.attr("href").and_then(|h| zip.read_name(&resolve_path(path, h))) {
                            css.extend(parse_css(&String::from_utf8_lossy(&d)));
                        }
                    } else if l.tag() == "style" {
                        css.extend(parse_css(&l.text()));
                    }
                }
            }
            let _ = ci;
            if !first_chapter {
                lay.new_page();
            }
            first_chapter = false;
            let ch = Chapter { zip: &zip, path: path.clone(), css };
            let body = html.find("body").unwrap_or(&html);
            let inl = InlineStyle { font: FontKey { mono: false, bold: false, italic: false }, size: EM, color: [0, 0, 0], shift: 0.0, underline: false };
            let blk = BlockStyle { align: Align::Left, text_indent: 0.0, pre: false, line_height: 1.25, bx: BoxStyle::default() };
            let (inl, blk, _) = ch.styles(body, &inl, &blk, None);
            let ob = lay.open_box(&blk.bx);
            let mut words = Vec::new();
            let mut counters = Vec::new();
            ch.flow(&mut lay, body, &inl, &blk, &mut words, &mut counters, 0);
            lay.paragraph(&words, &blk);
            lay.close_box(ob);
        }
        let mut pages = std::mem::take(&mut lay.pages);
        if pages.is_empty() {
            pages.push(Page::default());
        }
        Ok(EpubDocument { pages, fonts: std::sync::Mutex::new(fonts), title })
    }
}

impl PagedDocument for EpubDocument {
    fn format(&self) -> &'static str {
        "EPUB"
    }
    fn page_count(&self) -> usize {
        self.pages.len()
    }
    fn page_size(&self, _: usize) -> (f32, f32) {
        (PAGE_W, PAGE_H)
    }
    fn run_page(&self, i: usize, dev: &mut dyn Device, ctm: &Matrix) {
        let Some(p) = self.pages.get(i) else { return };
        let mut fonts = self.fonts.lock().unwrap();
        for it in &p.items {
            match it {
                Item::Text { x, y, size, font, color, text } => {
                    let ps = PaintState { paint: Paint::Solid(*color), alpha: 1.0, blend: BlendMode::Normal, ink: None };
                    let mut pen = *x;
                    for c in text.chars() {
                        if let Some((f, g)) = fonts.glyph(*font, c) {
                            let path = f.outline(g);
                            if !path.is_empty() {
                                // Synthesize italics when the font lacks them? Fonts are true italics here.
                                let m = Matrix::new(*size, 0.0, 0.0, *size, pen, *y).concat(ctm);
                                dev.fill_path(&path, false, &m, &ps);
                            }
                            pen += f.advance(g) * size;
                        }
                    }
                }
                Item::Image { x, y, w, h, img } => {
                    let m = Matrix::new(*w, 0.0, 0.0, -*h, *x, *y + *h).concat(ctm);
                    dev.fill_image(img, &m, 1.0, BlendMode::Normal);
                }
                Item::Rect { x, y, w, h, color } => {
                    let mut path = Path::new();
                    path.rect(*x, *y, *w, *h);
                    dev.fill_path(&path, false, ctm, &PaintState { paint: Paint::Solid(*color), alpha: 1.0, blend: BlendMode::Normal, ink: None });
                }
            }
        }
    }
    fn page_text(&self, i: usize) -> String {
        self.pages.get(i).map(|p| p.text.clone()).unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A minimal stored (uncompressed) ZIP archive.
    fn zip(files: &[(&str, &str)]) -> Vec<u8> {
        let crc32 = |d: &[u8]| {
            let mut c = 0xFFFF_FFFFu32;
            for &b in d {
                c ^= b as u32;
                for _ in 0..8 {
                    c = if c & 1 != 0 { (c >> 1) ^ 0xEDB8_8320 } else { c >> 1 };
                }
            }
            !c
        };
        let mut out = Vec::new();
        let mut central = Vec::new();
        for (name, data) in files {
            let (n, d) = (name.as_bytes(), data.as_bytes());
            let off = out.len() as u32;
            let crc = crc32(d);
            let hdr = |sig: u32, central: bool| {
                let mut h = sig.to_le_bytes().to_vec();
                if central {
                    h.extend(20u16.to_le_bytes());
                }
                h.extend(20u16.to_le_bytes());
                h.extend([0u8; 6]); // flags, method (stored), time
                h.extend([0u8; 2]); // date
                h.extend(crc.to_le_bytes());
                h.extend((d.len() as u32).to_le_bytes());
                h.extend((d.len() as u32).to_le_bytes());
                h.extend((n.len() as u16).to_le_bytes());
                h.extend([0u8; 2]);
                if central {
                    h.extend([0u8; 10]); // comment length, disk, attributes
                    h.extend(off.to_le_bytes());
                }
                h.extend(n);
                h
            };
            out.extend(hdr(0x0403_4b50, false));
            out.extend(d);
            central.extend(hdr(0x0201_4b50, true));
        }
        let cd_off = out.len() as u32;
        out.extend(&central);
        out.extend(0x0605_4b50u32.to_le_bytes());
        out.extend([0u8; 4]);
        out.extend((files.len() as u16).to_le_bytes());
        out.extend((files.len() as u16).to_le_bytes());
        out.extend((central.len() as u32).to_le_bytes());
        out.extend(cd_off.to_le_bytes());
        out.extend([0u8; 2]);
        out
    }

    fn book(body: &str, css: &str) -> EpubDocument {
        let html = format!("<html><head><style>{css}</style></head><body>{body}</body></html>");
        let data = zip(&[
            ("mimetype", "application/epub+zip"),
            ("META-INF/container.xml", "<container><rootfiles><rootfile full-path=\"c.opf\"/></rootfiles></container>"),
            ("c.opf", "<package><manifest><item id=\"a\" href=\"a.xhtml\"/></manifest><spine><itemref idref=\"a\"/></spine></package>"),
            ("a.xhtml", &html),
        ]);
        EpubDocument::load(Zip::open(Arc::from(data)).unwrap()).unwrap()
    }

    #[test]
    fn table_grid_and_text() {
        let d = book(
            "<table border=\"1\"><tr><th>Name</th><th>Qty</th></tr><tr><td>Apples</td><td>3</td></tr>\
             <tr><td colspan=\"2\">Total: 3</td></tr></table><p>after</p>",
            "",
        );
        assert_eq!(d.page_text(0), "Name\tQty\nApples\t3\nTotal: 3\nafter\n");
    }

    #[test]
    fn box_model_bounds() {
        let d = book("<div class=\"b\">x</div>", ".b { margin: 0 auto; width: 100px; padding: 10px; border: 2px solid red; background: #eee; }");
        let p = &d.pages[0];
        // Background rect: content 75pt + padding 15pt + border 3pt, centred.
        let bg = p.items.iter().find_map(|i| match i {
            Item::Rect { x, w, color: [238, 238, 238], .. } => Some((*x, *w)),
            _ => None,
        });
        let (x, w) = bg.expect("background");
        assert!((w - 93.0).abs() < 0.01, "{w}");
        assert!((x - (PAGE_W - 93.0) / 2.0).abs() < 0.01, "{x}");
        // Four red border edges.
        assert_eq!(p.items.iter().filter(|i| matches!(i, Item::Rect { color: [255, 0, 0], .. })).count(), 4);
        // Text inside the padding.
        let tx = p.items.iter().find_map(|i| if let Item::Text { x, .. } = i { Some(*x) } else { None }).unwrap();
        assert!((tx - (x + 1.5 + 7.5)).abs() < 0.01, "{tx}");
    }
}
