//! EPUB (2/3) documents: container and OPF spine, XHTML chapters with CSS
//! (selectors with combinators, attributes and structural pseudo-classes,
//! the cascade, `::before`/`::after` content), and a reflow layout engine:
//! the CSS box model (margins with collapsing, padding, borders,
//! backgrounds, widths), inline styles, word wrapping, alignment, lists,
//! tables (automatic column widths, colspan, rowspan), floats, inline
//! blocks, flexible boxes, grids, and pagination. HTML and FictionBook
//! documents are laid out by the same engine.

use super::css::Stylesheet;
use super::xml::{self, Element, Node};
use super::zip::{resolve_path, Zip};
use super::{image_doc::decode_image_file, system_font, Heading, Info, Link, PagedDocument, Target, TextFont};
use crate::error::{Error, Result};
use crate::geom::{Matrix, Rect};
use crate::raster::path::Path;
use crate::raster::pixmap::BlendMode;
use crate::render::device::{Device, Paint, PaintState, TextRun};
use crate::render::fontsub::load_unicode_fallback;
use crate::render::image::Image;
use std::sync::Arc;

/// The pages that a document is laid out on (points): their size and margins
/// (top, right, bottom, left).
#[derive(Clone, Copy, Debug, PartialEq)]
struct Paper {
    w: f32,
    h: f32,
    margin: [f32; 4],
}

/// A5, like common reader defaults.
const BOOK: Paper = Paper { w: 420.0, h: 595.0, margin: [27.0; 4] };
/// A4 with a centimetre around it, as browsers print.
const SHEET: Paper = Paper { w: 595.28, h: 841.89, margin: [28.35; 4] };
const EM: f32 = 12.0;

thread_local! {
    /// The paper of the document that this thread lays out.
    static PAPER: std::cell::Cell<Paper> = const { std::cell::Cell::new(BOOK) };
}

fn paper() -> Paper {
    PAPER.get()
}

fn page_w() -> f32 {
    paper().w
}

fn page_h() -> f32 {
    paper().h
}

/// Where pages start.
fn top() -> f32 {
    paper().margin[0]
}

/// Where they end.
fn bottom() -> f32 {
    paper().h - paper().margin[2]
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
struct FontKey {
    family: u16,
    bold: bool,
    italic: bool,
}

/// Families by their numbers: a list of names as style sheets have them.
const SERIF: u16 = 0;
const MONO: u16 = 1;

fn families() -> std::sync::MutexGuard<'static, Vec<String>> {
    static NAMES: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());
    let mut n = NAMES.lock().unwrap_or_else(|e| e.into_inner());
    if n.is_empty() {
        n.extend(["serif".to_string(), "monospace".to_string()]);
    }
    n
}

/// The number of a list of families.
fn family(list: &str) -> u16 {
    let mut n = families();
    match n.iter().position(|f| f == list) {
        Some(i) => i as u16,
        None if n.len() < 20_000 => {
            n.push(list.to_string());
            n.len() as u16 - 1
        }
        None => SERIF,
    }
}

#[derive(Clone, Debug)]
struct InlineStyle {
    font: FontKey,
    size: f32,
    color: [u8; 3],
    shift: f32,
    underline: bool,
    /// An address, or `#` and the name of a place.
    link: Option<Arc<str>>,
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

/// The CSS `display` of a box.
#[derive(Clone, Copy, PartialEq, Debug, Default)]
enum Display {
    #[default]
    Inline,
    Block,
    ListItem,
    InlineBlock,
    Flex,
    InlineFlex,
    Grid,
    InlineGrid,
    Table,
    None,
}

impl Display {
    fn is_block_level(self) -> bool {
        matches!(self, Display::Block | Display::ListItem | Display::Flex | Display::Grid | Display::Table)
    }
    fn is_atomic_inline(self) -> bool {
        matches!(self, Display::InlineBlock | Display::InlineFlex | Display::InlineGrid)
    }
    fn is_flex(self) -> bool {
        matches!(self, Display::Flex | Display::InlineFlex)
    }
    fn is_grid(self) -> bool {
        matches!(self, Display::Grid | Display::InlineGrid)
    }
}

/// Flexbox and grid alignment keywords.
#[derive(Clone, Copy, PartialEq, Debug, Default)]
enum Justify {
    #[default]
    Start,
    End,
    Center,
    Between,
    Around,
    Evenly,
}

#[derive(Clone, Copy, PartialEq, Debug, Default)]
enum AlignItems {
    #[default]
    Stretch,
    Start,
    End,
    Center,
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
    display: Display,
    min_width: Option<Len>,
    /// Flex container: direction (0 row, 1 row-reverse, 2 column,
    /// 3 column-reverse), wrapping, main-axis justification, cross-axis
    /// alignment; gaps (row, column) also for grids.
    flex_dir: u8,
    flex_wrap: bool,
    justify: Justify,
    align_items: AlignItems,
    gap: [f32; 2],
    /// Flex item: grow, shrink (None: 1), basis, order, align-self.
    grow: f32,
    shrink: Option<f32>,
    basis: Option<Len>,
    order: i32,
    align_self: Option<AlignItems>,
    /// Grid container template columns, and item placement (raw values).
    grid_cols: Option<String>,
    grid_column: Option<String>,
    grid_row: Option<String>,
    justify_items: AlignItems,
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
    /// list-style-type (inherited).
    list_style: Option<String>,
    bx: BoxStyle,
}

#[derive(Clone)]
enum Item {
    Text { x: f32, y: f32, size: f32, font: FontKey, color: [u8; 3], text: String },
    Image { x: f32, y: f32, w: f32, h: f32, img: Arc<Image> },
    Rect { x: f32, y: f32, w: f32, h: f32, color: [u8; 3] },
    Link { x: f32, y: f32, w: f32, h: f32, to: Arc<str> },
    /// A place that links lead to.
    Place { x: f32, y: f32, name: Arc<str> },
    Heading { x: f32, y: f32, level: u8, title: Arc<str> },
}

impl Item {
    fn shift(&mut self, dx: f32, dy: f32) {
        match self {
            Item::Text { x, y, .. } | Item::Image { x, y, .. } | Item::Rect { x, y, .. } | Item::Link { x, y, .. } | Item::Place { x, y, .. } | Item::Heading { x, y, .. } => {
                *x += dx;
                *y += dy;
            }
        }
    }
    fn y(&self) -> f32 {
        match self {
            Item::Text { y, size, .. } => *y - size * 0.8,
            Item::Image { y, .. } | Item::Rect { y, .. } | Item::Link { y, .. } | Item::Place { y, .. } | Item::Heading { y, .. } => *y,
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
    /// Fonts that came with the document: family, bold, italic.
    own: Vec<(String, bool, bool, Arc<TextFont>)>,
}

impl Fonts {
    fn new() -> Fonts {
        Fonts { own: Vec::new(), fonts: Vec::new(), fallback: load_unicode_fallback().map(|p| Arc::new(TextFont::new(p))) }
    }

    fn get(&mut self, k: FontKey) -> Option<Arc<TextFont>> {
        if let Some((_, f)) = self.fonts.iter().find(|(key, _)| *key == k) {
            return f.clone();
        }
        let f = self.find(k);
        self.fonts.push((k, f.clone()));
        f
    }

    /// The first family of a list that there is.
    fn find(&self, k: FontKey) -> Option<Arc<TextFont>> {
        let list = families().get(k.family as usize).cloned().unwrap_or_default();
        for name in list.split(',') {
            let name = name.trim().trim_matches(['"', '\'']).trim();
            let own = self.own.iter().filter(|o| o.0 == name).max_by_key(|o| (o.1 == k.bold) as u8 * 2 + (o.2 == k.italic) as u8);
            if let Some(o) = own {
                return Some(o.3.clone());
            }
            let generic = match name {
                "serif" | "ui-serif" | "times" => "serif",
                "monospace" | "ui-monospace" | "courier" => "monospace",
                "sans-serif" | "ui-sans-serif" | "system-ui" | "-apple-system" | "blinkmacsystemfont" | "cursive" | "fantasy" | "helvetica" => "sans-serif",
                "" | "inherit" | "initial" => continue,
                _ => {
                    if let Some(p) = super::office::program(name, k.bold, k.italic) {
                        return Some(Arc::new(TextFont::new(p)));
                    }
                    continue;
                }
            };
            return system_font(generic, k.bold, k.italic);
        }
        // None of them: one of the same kind.
        let like = if list.contains("mono") || list.contains("courier") || list.contains("consol") {
            "monospace"
        } else if ["arial", "helvet", "sans", "verdana", "tahoma", "calibri", "segoe", "roboto", "gothic"].iter().any(|n| list.contains(n)) {
            "sans-serif"
        } else {
            "serif"
        };
        system_font(like, k.bold, k.italic)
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
    /// An atomic inline box (inline-block): its laid-out content and its
    /// margins (top, right, bottom, left).
    boxed: Option<Arc<(Detached, [f32; 4])>>,
}

impl Word {
    fn text(text: String, style: InlineStyle, width: f32, space_after: bool) -> Word {
        Word { text, style, width, space_after, marker: false, boxed: None }
    }
}

/// A box laid out on its own (floats, inline blocks, flex and grid items,
/// table cells): items relative to its border box's top-left corner.
#[derive(Clone, Default)]
struct Detached {
    items: Vec<Item>,
    text: String,
    w: f32,
    h: f32,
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

impl<'a> Layout<'a> {
    fn new(fonts: &'a mut Fonts, x0: f32, x1: f32, paginate: bool) -> Layout<'a> {
        Layout { fonts, pages: vec![Page::default()], y: if paginate { top() } else { 0.0 }, pending_margin: 0.0, x0, x1, paginate, floats: Vec::new() }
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
        self.y = top();
        self.pending_margin = 0.0;
        self.floats.clear();
    }

    fn ensure_space(&mut self, h: f32) {
        if self.paginate && self.y + h > bottom() && self.y > top() + 0.5 {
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
        if bx.page_break_before && self.y > top() + 1.0 {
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
                let top = if p == ob.page { ob.y } else if self.paginate { top() } else { 0.0 };
                let bottom = if p == last { self.y } else { bottom() };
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
        if words.iter().all(|w| w.text.trim().is_empty() && w.text != "\n" && w.boxed.is_none()) {
            return;
        }
        self.flush_margin();
        let mut i = 0;
        let mut first = true;
        while i < words.len() {
            let est = (words[i..].iter().take(8).map(|w| w.style.size).fold(EM, f32::max) * bs.line_height)
                .max(words[i..].iter().take(8).filter_map(|w| w.boxed.as_ref().map(|b| b.0.h + b.1[0] + b.1[2])).fold(0.0, f32::max));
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
            let text_lh = line.iter().filter(|w| w.boxed.is_none()).map(|w| w.style.size).fold(EM, f32::max) * bs.line_height;
            // Inline blocks sit on the baseline, raising the line.
            let box_h = line.iter().filter_map(|w| w.boxed.as_ref().map(|b| b.0.h + b.1[0] + b.1[2])).fold(0.0, f32::max);
            let ascent = (text_lh * 0.8).max(box_h);
            let lh = ascent + text_lh * 0.2;
            let baseline = self.y + ascent;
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
                if let Some(b) = &wd.boxed {
                    let (d, m) = (&b.0, b.1);
                    let top = baseline - m[2] - d.h;
                    for it in &d.items {
                        let mut it = it.clone();
                        it.shift(x + m[3], top);
                        self.page().items.push(it);
                    }
                    line_text.push_str(d.text.trim_end());
                    x += wd.width;
                    if k + 1 < body.len() && wd.space_after {
                        x += self.fonts.width(wd.style.font, wd.style.size, " ") + extra;
                        line_text.push(' ');
                    }
                    continue;
                }
                self.page_items_text(x, baseline - wd.style.shift, wd);
                if wd.style.underline {
                    let item = Item::Rect { x, y: baseline + wd.style.size * 0.1, w: wd.width, h: (wd.style.size * 0.06).max(0.5), color: wd.style.color };
                    self.page().items.push(item);
                }
                line_text.push_str(&wd.text);
                let from = x;
                x += wd.width;
                if k + 1 < body.len() && wd.space_after {
                    x += self.fonts.width(wd.style.font, wd.style.size, " ") + extra;
                    line_text.push(' ');
                }
                if let Some(to) = &wd.style.link {
                    let (y, h) = (baseline - wd.style.shift - wd.style.size * 0.9, wd.style.size * 1.15);
                    match self.page().items.iter_mut().rev().find(|i| matches!(i, Item::Link { .. })) {
                        // Goes on from the word before.
                        Some(Item::Link { x: x0, y: y0, w, to: t, .. }) if t == to && *y0 == y && (*x0 + *w - from).abs() < EM * 2.5 => *w = from + wd.width - *x0,
                        _ => self.page().items.push(Item::Link { x: from, y, w: wd.width, h, to: to.clone() }),
                    }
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

    /// Adds a detached box's items with its top-left corner at (x, y).
    fn place(&mut self, d: &Detached, x: f32, y: f32) {
        for it in &d.items {
            let mut it = it.clone();
            it.shift(x, y);
            self.page().items.push(it);
        }
    }

    fn page_items_text(&mut self, x: f32, y: f32, w: &Word) {
        let item = Item::Text { x, y, size: w.style.size, font: w.style.font, color: w.style.color, text: w.text.clone() };
        self.page().items.push(item);
    }

    fn image(&mut self, img: Arc<Image>, bs: &BlockStyle, size: (Option<f32>, Option<f32>)) {
        let bx = &bs.bx;
        let maxw = self.x1 - self.x0 - bx.margin[1] - bx.margin[3];
        let maxh = bottom() - top();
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
            if self.paginate && self.y + h > bottom() && self.y > top() + 0.5 {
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
    /// Reads a resource by its resolved path.
    load: &'a dyn Fn(&str) -> Option<Vec<u8>>,
    path: String,
    css: Stylesheet,
}

/// The bytes of a `data:` URI.
fn data_uri(src: &str) -> Option<Vec<u8>> {
    let rest = src.trim().strip_prefix("data:")?;
    let (meta, data) = rest.split_once(',')?;
    if meta.ends_with(";base64") {
        Some(crate::util::base64_decode(data))
    } else {
        let b = data.as_bytes();
        let mut out = Vec::with_capacity(b.len());
        let mut i = 0;
        while i < b.len() {
            if b[i] == b'%' && i + 2 < b.len() {
                if let Ok(v) = u8::from_str_radix(&data[i + 1..i + 3], 16) {
                    out.push(v);
                    i += 3;
                    continue;
                }
            }
            out.push(b[i]);
            i += 1;
        }
        Some(out)
    }
}

/// The text of a `content` value: strings, `attr()`, quotes.
fn content_text(v: &str, e: &Element) -> String {
    let mut out = String::new();
    let c: Vec<char> = v.chars().collect();
    let mut i = 0;
    while i < c.len() {
        match c[i] {
            q @ ('"' | '\'') => {
                i += 1;
                while i < c.len() && c[i] != q {
                    if c[i] == '\\' && i + 1 < c.len() {
                        // Hex escapes (\A, \201C) or a literal character.
                        let hex: String = c[i + 1..].iter().take(6).take_while(|x| x.is_ascii_hexdigit()).collect();
                        if !hex.is_empty() {
                            if let Some(ch) = u32::from_str_radix(&hex, 16).ok().and_then(char::from_u32) {
                                out.push(ch);
                            }
                            i += 1 + hex.len();
                            if i < c.len() && c[i] == ' ' {
                                i += 1;
                            }
                            continue;
                        }
                        out.push(c[i + 1]);
                        i += 2;
                        continue;
                    }
                    out.push(c[i]);
                    i += 1;
                }
                i += 1;
            }
            _ => {
                let word: String = c[i..].iter().take_while(|x| !x.is_whitespace() && **x != '"' && **x != '\'').collect();
                let lw = word.to_ascii_lowercase();
                if let Some(a) = lw.strip_prefix("attr(") {
                    let name = a.trim_end_matches(')').trim();
                    out.push_str(e.attr(name).unwrap_or(""));
                } else if lw == "open-quote" {
                    out.push('\u{201C}');
                } else if lw == "close-quote" {
                    out.push('\u{201D}');
                }
                i += word.chars().count().max(1);
            }
        }
    }
    out
}

/// A flex or grid container's item.
enum CItem<'e> {
    El(&'e Element, InlineStyle, Box<BlockStyle>),
    Text(String),
}

impl AlignItems {
    /// justify-self of an item, else the container's justify-items.
    fn max_self(self, _item: &BlockStyle) -> AlignItems {
        self
    }
}

/// A list item number in a list-style-type.
fn list_number(n: u32, style: &str) -> String {
    let alpha = |n: u32, base: u8| {
        let mut n = n;
        let mut s = Vec::new();
        while n > 0 {
            n -= 1;
            s.push((base + (n % 26) as u8) as char);
            n /= 26;
        }
        s.iter().rev().collect::<String>()
    };
    let roman = |mut n: u32| {
        let mut s = String::new();
        for (v, r) in [(1000, "m"), (900, "cm"), (500, "d"), (400, "cd"), (100, "c"), (90, "xc"), (50, "l"), (40, "xl"), (10, "x"), (9, "ix"), (5, "v"), (4, "iv"), (1, "i")] {
            while n >= v {
                s.push_str(r);
                n -= v;
            }
        }
        s
    };
    match style {
        "lower-alpha" | "lower-latin" => alpha(n, b'a'),
        "upper-alpha" | "upper-latin" => alpha(n, b'A'),
        "lower-roman" => roman(n),
        "upper-roman" => roman(n).to_uppercase(),
        "decimal-leading-zero" => format!("{n:02}"),
        _ => n.to_string(),
    }
}

/// The default `display` of an element.
fn default_display(tag: &str) -> Display {
    match tag {
        "li" => Display::ListItem,
        "table" => Display::Table,
        t if block_tag(t) => Display::Block,
        _ => Display::Inline,
    }
}

/// A grid track size.
#[derive(Clone, Debug)]
enum Track {
    Fixed(f32),
    Fr(f32),
    Auto,
    /// minmax(min, max) and fit-content(limit) (as minmax(auto, limit)).
    MinMax(Box<Track>, Box<Track>),
}

impl Track {
    fn parse(t: &str, width: f32, em: f32) -> Track {
        let t = t.trim();
        if let Some(f) = t.strip_suffix("fr") {
            return Track::Fr(f.trim().parse::<f32>().unwrap_or(1.0).max(0.0));
        }
        if let Some(inner) = t.strip_prefix("minmax(").and_then(|x| x.strip_suffix(')')) {
            let (a, b) = inner.split_once(',').unwrap_or((inner, "auto"));
            return Track::MinMax(Box::new(Track::parse(a, width, em)), Box::new(Track::parse(b, width, em)));
        }
        if let Some(inner) = t.strip_prefix("fit-content(").and_then(|x| x.strip_suffix(')')) {
            return Track::MinMax(Box::new(Track::Auto), Box::new(Track::parse(inner, width, em)));
        }
        match t {
            "auto" | "min-content" | "max-content" => Track::Auto,
            _ => css_len(t, em).map(|l| Track::Fixed(l.resolve(width))).unwrap_or(Track::Auto),
        }
    }

    /// The smallest size the track may take (for repeat(auto-fill, …)).
    fn min_size(&self) -> f32 {
        match self {
            Track::Fixed(v) => *v,
            Track::MinMax(a, b) => a.min_size().max(if let Track::Fixed(v) = **b { v.min(a.min_size().max(1.0)) } else { 0.0 }),
            _ => 0.0,
        }
    }
}

/// Splits on whitespace outside parentheses.
fn split_top(v: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut depth = 0;
    for c in v.chars() {
        match c {
            '(' => depth += 1,
            ')' => depth -= 1,
            c if c.is_whitespace() && depth == 0 => {
                if !cur.is_empty() {
                    out.push(std::mem::take(&mut cur));
                }
                continue;
            }
            _ => {}
        }
        cur.push(c);
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

/// grid-template-columns as tracks (`repeat()`, auto-fill/auto-fit,
/// minmax(), fit-content(), named lines skipped).
fn parse_tracks(v: &str, width: f32, gap: f32, em: f32) -> Vec<Track> {
    let mut out = Vec::new();
    for tok in split_top(v) {
        if tok.starts_with('[') || tok == "none" || tok == "subgrid" || tok == "masonry" {
            continue;
        }
        if let Some(inner) = tok.strip_prefix("repeat(").and_then(|x| x.strip_suffix(')')) {
            let (n, list) = inner.split_once(',').unwrap_or(("1", inner));
            let tracks: Vec<Track> = split_top(list).iter().filter(|t| !t.starts_with('[')).map(|t| Track::parse(t, width, em)).collect();
            if tracks.is_empty() {
                continue;
            }
            let count = match n.trim() {
                "auto-fill" | "auto-fit" => {
                    let unit: f32 = tracks.iter().map(|t| t.min_size().max(1.0)).sum::<f32>() + gap * tracks.len() as f32;
                    (((width + gap) / unit).floor() as usize).max(1)
                }
                x => x.parse::<usize>().unwrap_or(1).clamp(1, 100),
            };
            for _ in 0..count {
                out.extend(tracks.iter().cloned());
            }
            continue;
        }
        out.push(Track::parse(&tok, width, em));
    }
    out.truncate(100);
    out
}

/// A grid-column / grid-row value: (0-based start line, span).
fn grid_span(v: Option<&str>, ntracks: usize) -> (Option<usize>, usize) {
    let Some(v) = v else { return (None, 1) };
    let (a, b) = match v.split_once('/') {
        Some((a, b)) => (a.trim(), Some(b.trim())),
        None => (v.trim(), None),
    };
    let line = |t: &str| -> Option<i64> { t.parse::<i64>().ok() };
    let span_of = |t: &str| t.strip_prefix("span").and_then(|n| n.trim().parse::<usize>().ok()).map(|n| n.clamp(1, 100));
    let start = line(a).map(|l| if l < 0 { (ntracks as i64 + 1 + l).max(1) } else { l.max(1) } as usize - 1);
    let mut span = span_of(a).unwrap_or(1);
    if let Some(b) = b {
        if let Some(n) = span_of(b) {
            span = n;
        } else if let (Some(st), Some(end)) = (start, line(b)) {
            let end = if end < 0 { ntracks as i64 + 1 + end } else { end } as usize;
            span = end.saturating_sub(st + 1).max(1);
        }
    }
    (start, span)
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
    fn decls(&self, e: &Element, anc: &[&Element]) -> Vec<(String, String)> {
        self.css.cascade(e, anc, None, e.attr("style"))
    }

    fn resource(&self, src: &str) -> Option<Vec<u8>> {
        data_uri(src).or_else(|| {
            let src = src.split('#').next().unwrap_or(src);
            (self.load)(&resolve_path(&self.path, src))
        })
    }

    /// The address a link leads to, or the name of the place in the book.
    fn target(&self, href: &str) -> Option<Arc<str>> {
        let href = href.trim();
        let scheme = href.split_once(':').is_some_and(|(s, _)| s.len() > 1 && s.bytes().all(|c| c.is_ascii_alphanumeric() || matches!(c, b'+' | b'-' | b'.')));
        if scheme {
            return (!href.to_ascii_lowercase().starts_with("javascript:")).then(|| href.into());
        }
        let (file, id) = href.split_once('#').unwrap_or((href, ""));
        let file = if file.is_empty() { self.path.clone() } else { resolve_path(&self.path, file) };
        (!href.is_empty()).then(|| format!("#{file}#{id}").into())
    }

    /// Notes where an element is that links may lead to, or a heading.
    fn note_place(&self, lay: &mut Layout<'_>, e: &Element) {
        let y = lay.y + lay.pending_margin;
        let x = lay.x0;
        if let Some(id) = e.attr("id").or_else(|| e.attr("name").filter(|_| e.tag() == "a")).filter(|i| !i.is_empty()) {
            lay.page().items.push(Item::Place { x, y, name: format!("{}#{id}", self.path).into() });
        }
        if let Some(level) = e.tag().strip_prefix('h').and_then(|l| l.parse::<u8>().ok()).filter(|l| (1..=6).contains(l)) {
            let title = e.text().split_whitespace().collect::<Vec<_>>().join(" ");
            if !title.is_empty() {
                lay.page().items.push(Item::Heading { x, y, level, title: title.into() });
            }
        }
    }

    fn image(&self, src: &str) -> Option<Image> {
        self.resource(src).and_then(|d| decode_image_file(&d))
    }

    /// Computed style of `e` given its parent's; `table_border` is the
    /// enclosing table's border/cellpadding attributes for cells.
    /// Computed style of `e` (ancestors `anc`, root first) given its
    /// parent's; `cell_defaults` are a table's border and cellpadding for
    /// its cells; `over` replaces the cascaded declarations (pseudo-elements).
    fn styles(&self, e: &Element, anc: &[&Element], inl: &InlineStyle, blk: &BlockStyle, cell_defaults: Option<(f32, f32)>, over: Option<&[(String, String)]>) -> (InlineStyle, BlockStyle, bool) {
        let mut s = inl.clone();
        let mut b = blk.clone();
        b.bx = BoxStyle { display: default_display(e.tag()), ..BoxStyle::default() };
        let tag = e.tag();
        let em = inl.size;
        match tag {
            "b" | "strong" => s.font.bold = true,
            "i" | "em" | "cite" | "var" | "dfn" => s.font.italic = true,
            "code" | "tt" | "kbd" | "samp" => s.font.family = MONO,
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
            "a" => {
                if let Some(h) = e.attr("href") {
                    s.link = self.target(h);
                }
                s.color = [0, 0, 160];
            }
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
                s.font.family = MONO;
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
        let decls = match over {
            Some(d) => d.to_vec(),
            None => self.decls(e, anc),
        };
        for (k, v) in decls {
            let v = v.trim().to_ascii_lowercase();
            let em = s.size;
            let vals: Vec<&str> = v.split_whitespace().collect();
            match k.as_str() {
                "font-weight" => s.font.bold = v == "bold" || v == "bolder" || v.parse::<u32>().map(|w| w >= 600).unwrap_or(false),
                "font-style" => s.font.italic = v == "italic" || v == "oblique",
                "font-family" if !matches!(v.as_str(), "inherit" | "initial" | "unset") => s.font.family = family(&v),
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
                "text-indent" => b.text_indent = css_abs(&v, em, page_w()).unwrap_or(0.0),
                "line-height" => {
                    b.line_height = match v.parse::<f32>() {
                        Ok(f) => f,
                        Err(_) => css_len(&v, em).map(|l| l.resolve(em * 100.0) / em).unwrap_or(1.25),
                    }
                    .clamp(0.8, 4.0)
                }
                "margin" => {
                    let parsed: Vec<Option<f32>> = vals.iter().map(|t| if *t == "auto" { None } else { css_abs(t, em, page_w()) }).collect();
                    if let Some(m) = four(&parsed) {
                        for i in 0..4 {
                            b.bx.margin[i] = m[i].unwrap_or(0.0);
                        }
                        b.bx.margin_auto = [m[3].is_none(), m[1].is_none()];
                    }
                }
                "margin-top" => b.bx.margin[0] = css_abs(&v, em, page_w()).unwrap_or(0.0),
                "margin-right" | "margin-left" => {
                    let i = if k == "margin-right" { 1 } else { 3 };
                    if v == "auto" {
                        b.bx.margin_auto[if i == 3 { 0 } else { 1 }] = true;
                    } else {
                        b.bx.margin[i] = css_abs(&v, em, page_w()).unwrap_or(0.0);
                    }
                }
                "margin-bottom" => b.bx.margin[2] = css_abs(&v, em, page_w()).unwrap_or(0.0),
                "padding" => {
                    let parsed: Vec<f32> = vals.iter().filter_map(|t| css_abs(t, em, page_w())).collect();
                    if let Some(p) = four(&parsed) {
                        b.bx.padding = p.map(|x| x.max(0.0));
                    }
                }
                "padding-top" | "padding-right" | "padding-bottom" | "padding-left" => {
                    let i = ["padding-top", "padding-right", "padding-bottom", "padding-left"].iter().position(|n| *n == k).unwrap();
                    b.bx.padding[i] = css_abs(&v, em, page_w()).unwrap_or(0.0).max(0.0);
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
                "height" | "min-height" => b.bx.height = css_abs(&v, em, page_h()),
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
                "display" => {
                    b.bx.display = match v.split_whitespace().last().unwrap_or("") {
                        "none" => {
                            hidden = true;
                            Display::None
                        }
                        "block" | "flow-root" | "table-row" | "table-cell" | "table-row-group" | "table-header-group" | "table-footer-group" | "table-caption" | "flow" => Display::Block,
                        "list-item" => Display::ListItem,
                        "inline-block" | "inline-table" => Display::InlineBlock,
                        "flex" => Display::Flex,
                        "inline-flex" => Display::InlineFlex,
                        "grid" => Display::Grid,
                        "inline-grid" => Display::InlineGrid,
                        "table" => if tag == "table" { Display::Table } else { Display::Block },
                        "inline" | "contents" | "ruby" => Display::Inline,
                        _ => b.bx.display,
                    }
                }
                "visibility" if v == "hidden" || v == "collapse" => s.color = [255, 255, 255],
                "list-style-type" | "list-style" => {
                    if let Some(t) = vals.iter().find(|t| matches!(**t, "none" | "disc" | "circle" | "square" | "decimal" | "lower-alpha" | "lower-latin" | "upper-alpha" | "upper-latin" | "lower-roman" | "upper-roman" | "decimal-leading-zero")) {
                        b.list_style = Some(t.to_string());
                    }
                }
                "min-width" => b.bx.min_width = css_len(&v, em),
                "flex-direction" => b.bx.flex_dir = match v.as_str() {
                    "row-reverse" => 1,
                    "column" => 2,
                    "column-reverse" => 3,
                    _ => 0,
                },
                "flex-wrap" => b.bx.flex_wrap = v.starts_with("wrap"),
                "flex-flow" => {
                    for t in &vals {
                        match *t {
                            "row" => b.bx.flex_dir = 0,
                            "row-reverse" => b.bx.flex_dir = 1,
                            "column" => b.bx.flex_dir = 2,
                            "column-reverse" => b.bx.flex_dir = 3,
                            "wrap" | "wrap-reverse" => b.bx.flex_wrap = true,
                            "nowrap" => b.bx.flex_wrap = false,
                            _ => {}
                        }
                    }
                }
                "justify-content" => b.bx.justify = match v.split_whitespace().last().unwrap_or("") {
                    "flex-end" | "end" | "right" => Justify::End,
                    "center" => Justify::Center,
                    "space-between" => Justify::Between,
                    "space-around" => Justify::Around,
                    "space-evenly" => Justify::Evenly,
                    _ => Justify::Start,
                },
                "align-items" | "align-self" | "justify-items" | "justify-self" => {
                    let a = match v.split_whitespace().last().unwrap_or("") {
                        "flex-start" | "start" | "self-start" | "baseline" | "first" | "left" => AlignItems::Start,
                        "flex-end" | "end" | "self-end" | "right" | "last" => AlignItems::End,
                        "center" => AlignItems::Center,
                        _ => AlignItems::Stretch,
                    };
                    match k.as_str() {
                        "align-items" => b.bx.align_items = a,
                        "justify-items" => b.bx.justify_items = a,
                        "align-self" if v != "auto" => b.bx.align_self = Some(a),
                        _ => {}
                    }
                }
                "flex" => {
                    match vals.as_slice() {
                        ["none"] => {
                            b.bx.grow = 0.0;
                            b.bx.shrink = Some(0.0);
                        }
                        ["auto"] => {
                            b.bx.grow = 1.0;
                            b.bx.shrink = Some(1.0);
                        }
                        ["initial"] => {
                            b.bx.grow = 0.0;
                            b.bx.shrink = Some(1.0);
                        }
                        list => {
                            let mut nums = Vec::new();
                            for t in list {
                                match t.parse::<f32>() {
                                    Ok(n) => nums.push(n),
                                    Err(_) => b.bx.basis = if *t == "auto" || *t == "content" { None } else { css_len(t, em) },
                                }
                            }
                            if let Some(&g) = nums.first() {
                                b.bx.grow = g.max(0.0);
                                // `flex: 1` means a zero basis.
                                if list.len() == 1 {
                                    b.bx.basis = Some(Len::Abs(0.0));
                                }
                            }
                            if let Some(&sh) = nums.get(1) {
                                b.bx.shrink = Some(sh.max(0.0));
                            }
                        }
                    }
                }
                "flex-grow" => b.bx.grow = v.parse::<f32>().unwrap_or(0.0).max(0.0),
                "flex-shrink" => b.bx.shrink = v.parse::<f32>().ok().map(|x| x.max(0.0)),
                "flex-basis" => b.bx.basis = if v == "auto" || v == "content" { None } else { css_len(&v, em) },
                "order" => b.bx.order = v.parse().unwrap_or(0),
                "gap" | "grid-gap" => {
                    let g: Vec<f32> = vals.iter().filter_map(|t| css_abs(t, em, page_w())).collect();
                    if let Some(&r) = g.first() {
                        b.bx.gap = [r, *g.get(1).unwrap_or(&r)];
                    }
                }
                "row-gap" | "grid-row-gap" => b.bx.gap[0] = css_abs(&v, em, page_w()).unwrap_or(0.0),
                "column-gap" | "grid-column-gap" => b.bx.gap[1] = css_abs(&v, em, page_w()).unwrap_or(0.0),
                "grid-template-columns" => b.bx.grid_cols = Some(v.clone()),
                "grid-template" => {
                    if let Some((_, cols)) = v.split_once('/') {
                        b.bx.grid_cols = Some(cols.trim().to_string());
                    }
                }
                "grid-column" => b.bx.grid_column = Some(v.clone()),
                "grid-column-start" => b.bx.grid_column = Some(v.clone()),
                "grid-row" | "grid-row-start" => b.bx.grid_row = Some(v.clone()),
                "grid-area" => {
                    // row-start / column-start / row-end / column-end
                    let p: Vec<&str> = v.split('/').map(|x| x.trim()).collect();
                    if p.len() >= 2 {
                        b.bx.grid_row = Some(match p.get(2) {
                            Some(e) => format!("{} / {}", p[0], e),
                            None => p[0].to_string(),
                        });
                        b.bx.grid_column = Some(match p.get(3) {
                            Some(e) => format!("{} / {}", p[1], e),
                            None => p[1].to_string(),
                        });
                    }
                }
                "page-break-before" | "break-before" => b.bx.page_break_before = v == "always" || v == "page",
                "page-break-after" | "break-after" => b.bx.page_break_after = v == "always" || v == "page",
                _ => {}
            }
        }
        (s, b, hidden)
    }

    /// Lays out the children of `e`: inline content collects into `words`
    /// (flushed as a paragraph before each nested block). `anc` holds the
    /// ancestors of `e`, root first.
    #[allow(clippy::too_many_arguments)]
    fn flow<'e>(&self, lay: &mut Layout<'_>, e: &'e Element, inl: &InlineStyle, blk: &BlockStyle, words: &mut Vec<Word>, list_counter: &mut Vec<u32>, anc: &mut Vec<&'e Element>, depth: u32) {
        if depth > 64 {
            return;
        }
        anc.push(e);
        for c in &e.children {
            match c {
                Node::Text(t) => self.text(lay, t, inl, blk, words),
                Node::Element(ch) => {
                    let tag = ch.tag();
                    if matches!(tag, "script" | "style" | "head" | "title" | "svg" | "math" | "template" | "noscript") {
                        continue;
                    }
                    let (s, b, hidden) = self.styles(ch, anc, inl, blk, None, None);
                    if hidden {
                        continue;
                    }
                    if !b.bx.display.is_block_level() {
                        self.note_place(lay, ch);
                    }
                    match tag {
                        "br" => words.push(Word::text("\n".into(), s, 0.0, false)),
                        "img" | "image" => {
                            let src = ch.attr("src").or_else(|| ch.attr("href")).unwrap_or("");
                            if let Some(img) = self.image(src) {
                                let cw = lay.x1 - lay.x0;
                                let dim = |attr: &str, css: Option<Len>| css.map(|l| l.resolve(cw)).or_else(|| ch.attr(attr).and_then(|v| css_abs(v, s.size, cw)));
                                let size = (dim("width", b.bx.width), dim("height", b.bx.height.map(Len::Abs)));
                                if b.bx.float == Side::None {
                                    lay.paragraph(&std::mem::take(words), blk);
                                }
                                lay.image(Arc::new(img), &b, size);
                            } else if let Some(alt) = ch.attr("alt") {
                                self.text(lay, alt, &s, blk, words);
                            }
                        }
                        "hr" => {
                            lay.paragraph(&std::mem::take(words), blk);
                            lay.rule();
                        }
                        "table" if b.bx.display == Display::Table && b.bx.float == Side::None => {
                            lay.paragraph(&std::mem::take(words), blk);
                            self.note_place(lay, ch);
                            self.table(lay, ch, &s, &b, anc, depth + 1);
                        }
                        _ => {
                            let d = b.bx.display;
                            if b.bx.float != Side::None {
                                self.float_box(lay, ch, &s, &b, anc, depth + 1);
                            } else if d.is_atomic_inline() {
                                let w = self.inline_block(lay, ch, &s, &b, anc, depth + 1);
                                words.push(w);
                            } else if d.is_block_level() {
                                lay.paragraph(&std::mem::take(words), blk);
                                self.block(lay, ch, &s, &b, list_counter, anc, depth + 1);
                            } else {
                                self.pseudo(lay, ch, anc, &s, blk, "before", words);
                                self.flow(lay, ch, &s, blk, words, list_counter, anc, depth + 1);
                                self.pseudo(lay, ch, anc, &s, blk, "after", words);
                            }
                        }
                    }
                }
            }
        }
        anc.pop();
    }

    /// A block-level box (also list items, flex and grid containers).
    #[allow(clippy::too_many_arguments)]
    fn block<'e>(&self, lay: &mut Layout<'_>, ch: &'e Element, s: &InlineStyle, b: &BlockStyle, list_counter: &mut Vec<u32>, anc: &mut Vec<&'e Element>, depth: u32) {
        let t = ch.tag();
        if t == "ol" || t == "ul" {
            let start = ch.attr("start").and_then(|v| v.parse().ok()).unwrap_or(1);
            list_counter.push(if t == "ol" { start } else { 0 });
        }
        let ob = lay.open_box(&b.bx);
        self.note_place(lay, ch);
        if b.bx.display.is_flex() {
            self.flex(lay, ch, s, b, anc, depth);
        } else if b.bx.display.is_grid() {
            self.grid(lay, ch, s, b, anc, depth);
        } else {
            let mut inner = Vec::new();
            if b.bx.display == Display::ListItem {
                let style = b.list_style.as_deref();
                let marker = match (list_counter.last_mut(), style) {
                    (_, Some("none")) => None,
                    (Some(n), st) if *n > 0 || matches!(st, Some(x) if x != "disc" && x != "circle" && x != "square") => {
                        let k = (*n).max(1);
                        *n = k + 1;
                        Some(format!("{}.", list_number(k, st.unwrap_or("decimal"))))
                    }
                    (_, Some("circle")) => Some("◦".to_string()),
                    (_, Some("square")) => Some("▪".to_string()),
                    _ => Some("•".to_string()),
                };
                if let Some(marker) = marker {
                    let w = lay.fonts.width(s.font, s.size, &marker);
                    inner.push(Word { text: marker, style: s.clone(), width: w, space_after: true, marker: true, boxed: None });
                }
            }
            self.pseudo(lay, ch, anc, s, b, "before", &mut inner);
            self.flow(lay, ch, s, b, &mut inner, list_counter, anc, depth);
            self.pseudo(lay, ch, anc, s, b, "after", &mut inner);
            lay.paragraph(&inner, b);
        }
        lay.close_box(ob);
        if t == "ol" || t == "ul" {
            list_counter.pop();
        }
    }

    /// Generated content of a `::before` / `::after` pseudo-element.
    #[allow(clippy::too_many_arguments)]
    fn pseudo(&self, lay: &mut Layout<'_>, e: &Element, anc: &[&Element], s: &InlineStyle, b: &BlockStyle, which: &str, words: &mut Vec<Word>) {
        if !self.css.rules.iter().any(|r| r.sel.pseudo_element.as_deref() == Some(which)) {
            return;
        }
        let decls = self.css.cascade(e, anc, Some(which), None);
        let Some(content) = decls.iter().rev().find(|(k, _)| k == "content").map(|(_, v)| v.clone()) else { return };
        let text = content_text(&content, e);
        if text.is_empty() {
            return;
        }
        let span = Element { name: "span".into(), attrs: Vec::new(), children: Vec::new() };
        let (ps, _, hidden) = self.styles(&span, anc, s, b, None, Some(&decls));
        if !hidden {
            self.text(lay, &text, &ps, b, words);
        }
    }

    /// The border-box width of a shrink-to-fit box (floats, inline blocks,
    /// flex items) in `avail`, or its specified width.
    #[allow(clippy::too_many_arguments)]
    fn box_width<'e>(&self, fonts: &mut Fonts, e: &'e Element, s: &InlineStyle, b: &BlockStyle, avail: f32, anc: &mut Vec<&'e Element>, depth: u32) -> f32 {
        let bx = &b.bx;
        let hframe = bx.padding[1] + bx.padding[3] + bx.border[1] + bx.border[3];
        let hmargin = bx.margin[1] + bx.margin[3];
        let mut w = match bx.width {
            Some(l) => l.resolve(avail) + hframe,
            None => {
                let (mn, mx) = self.measure_box(fonts, e, s, b, anc, depth);
                (avail - hmargin).min(mx + hframe).max(mn + hframe)
            }
        };
        if let Some(m) = bx.max_width {
            w = w.min(m.resolve(avail) + hframe);
        }
        if let Some(m) = bx.min_width {
            w = w.max(m.resolve(avail) + hframe);
        }
        w.max(hframe + 1.0)
    }

    /// Lays out `e`'s content in a border box `w` wide on its own endless
    /// page, with its background and borders; `stretch` is a minimum height.
    #[allow(clippy::too_many_arguments)]
    fn detached<'e>(&self, fonts: &mut Fonts, e: &'e Element, s: &InlineStyle, b: &BlockStyle, w: f32, stretch: Option<f32>, anc: &mut Vec<&'e Element>, depth: u32) -> Detached {
        let bx = b.bx.clone();
        let cx0 = bx.border[3] + bx.padding[3];
        let cx1 = (w - bx.border[1] - bx.padding[1]).max(cx0 + 1.0);
        let mut sub = Layout::new(fonts, cx0, cx1, false);
        sub.y = bx.border[0] + bx.padding[0];
        let mut inner = b.clone();
        inner.bx = BoxStyle {
            display: bx.display,
            flex_dir: bx.flex_dir,
            flex_wrap: bx.flex_wrap,
            justify: bx.justify,
            align_items: bx.align_items,
            gap: bx.gap,
            grid_cols: bx.grid_cols.clone(),
            justify_items: bx.justify_items,
            ..BoxStyle::default()
        };
        if bx.display.is_flex() {
            self.flex(&mut sub, e, s, &inner, anc, depth);
        } else if bx.display.is_grid() {
            self.grid(&mut sub, e, s, &inner, anc, depth);
        } else {
            let mut words = Vec::new();
            let mut counters = Vec::new();
            self.pseudo(&mut sub, e, anc, s, &inner, "before", &mut words);
            self.flow(&mut sub, e, s, &inner, &mut words, &mut counters, anc, depth);
            self.pseudo(&mut sub, e, anc, s, &inner, "after", &mut words);
            sub.paragraph(&words, &inner);
        }
        // The box holds its floats and its children's margins.
        let floats = sub.floats.iter().map(|f| f.bottom).fold(0.0, f32::max);
        let content = (sub.y + sub.pending_margin).max(floats);
        let mut h = content + bx.padding[2] + bx.border[2];
        if let Some(hh) = bx.height {
            h = h.max(hh + bx.padding[0] + bx.padding[2] + bx.border[0] + bx.border[2]);
        }
        if let Some(sh) = stretch {
            h = h.max(sh);
        }
        let page = sub.pages.pop().unwrap_or_default();
        let mut items = Vec::new();
        if let Some(c) = bx.background {
            items.push(Item::Rect { x: 0.0, y: 0.0, w, h, color: c });
        }
        items.extend(page.items);
        let edges = [
            (bx.border[0], 0.0, 0.0, w, bx.border[0], bx.border_color[0]),
            (bx.border[2], 0.0, h - bx.border[2], w, bx.border[2], bx.border_color[2]),
            (bx.border[3], 0.0, 0.0, bx.border[3], h, bx.border_color[3]),
            (bx.border[1], w - bx.border[1], 0.0, bx.border[1], h, bx.border_color[1]),
        ];
        for (bw, x, y, ew, eh, c) in edges {
            if bw > 0.0 {
                push_edge(&mut items, x, y, ew, eh, c, bx.border_dashed);
            }
        }
        Detached { items, text: page.text, w, h }
    }

    /// Lays out loose text (an anonymous flex or grid item).
    fn detached_text(&self, fonts: &mut Fonts, t: &str, s: &InlineStyle, b: &BlockStyle, w: f32) -> Detached {
        let mut sub = Layout::new(fonts, 0.0, w.max(1.0), false);
        let mut words = Vec::new();
        let blk = BlockStyle { bx: BoxStyle::default(), ..b.clone() };
        self.text(&mut sub, t, s, &blk, &mut words);
        sub.paragraph(&words, &blk);
        let h = sub.y;
        let page = sub.pages.pop().unwrap_or_default();
        Detached { items: page.items, text: page.text, w, h }
    }

    /// A floated box: placed at the side, text flowing beside it.
    fn float_box<'e>(&self, lay: &mut Layout<'_>, e: &'e Element, s: &InlineStyle, b: &BlockStyle, anc: &mut Vec<&'e Element>, depth: u32) {
        let bx = &b.bx;
        let (ex0, ex1) = lay.line_edges(lay.y, EM);
        let avail = (ex1 - ex0).max(EM);
        let w = self.box_width(lay.fonts, e, s, b, avail, anc, depth);
        let d = self.detached(lay.fonts, e, s, b, w, None, anc, depth);
        let outer_h = d.h + bx.margin[0] + bx.margin[2];
        lay.flush_margin();
        if lay.paginate && lay.y + outer_h > bottom() && lay.y > top() + 0.5 {
            lay.new_page();
        }
        let page = lay.pages.len() - 1;
        // Below earlier floats when it does not fit beside them.
        let mut y = lay.y;
        let (mut ex0, mut ex1) = lay.line_edges(y, outer_h);
        while ex1 - ex0 < w + bx.margin[1] + bx.margin[3] - 0.5 {
            let next = lay.floats.iter().filter(|f| f.page == page && f.bottom > y).map(|f| f.bottom).fold(f32::MAX, f32::min);
            if next == f32::MAX {
                break;
            }
            y = next;
            (ex0, ex1) = lay.line_edges(y, outer_h);
        }
        let x = if bx.float == Side::Left { ex0 + bx.margin[3] } else { ex1 - bx.margin[1] - w };
        lay.place(&d, x, y + bx.margin[0]);
        let p = lay.page();
        p.text.push_str(d.text.trim_end());
        p.text.push('\n');
        let (fx0, fx1) = if bx.float == Side::Left { (ex0, x + w + bx.margin[1]) } else { (x - bx.margin[3], ex1) };
        lay.floats.push(FloatBox { side: bx.float, page, x0: fx0, x1: fx1, bottom: y + outer_h });
    }

    /// An inline-block (or inline-flex / inline-grid) box as an atomic word.
    fn inline_block<'e>(&self, lay: &mut Layout<'_>, e: &'e Element, s: &InlineStyle, b: &BlockStyle, anc: &mut Vec<&'e Element>, depth: u32) -> Word {
        let avail = (lay.x1 - lay.x0).max(EM);
        let w = self.box_width(lay.fonts, e, s, b, avail, anc, depth);
        let d = self.detached(lay.fonts, e, s, b, w, None, anc, depth);
        let m = b.bx.margin;
        Word { text: String::new(), style: s.clone(), width: w + m[1] + m[3], space_after: false, marker: false, boxed: Some(Arc::new((d, m))) }
    }

    /// The children of a flex or grid container as items: elements with
    /// their styles, and loose text.
    fn container_items<'e>(&self, e: &'e Element, s: &InlineStyle, b: &BlockStyle, anc: &[&'e Element]) -> Vec<CItem<'e>> {
        let mut items = Vec::new();
        for c in &e.children {
            match c {
                Node::Text(t) if !t.trim().is_empty() => items.push(CItem::Text(t.trim().to_string())),
                Node::Element(ch) if !matches!(ch.tag(), "script" | "style" | "head" | "title" | "template" | "noscript") => {
                    let (cs, cb, hidden) = self.styles(ch, anc, s, b, None, None);
                    if !hidden {
                        items.push(CItem::El(ch, cs, Box::new(cb)));
                    }
                }
                _ => {}
            }
        }
        // `order`, stable.
        items.sort_by_key(|i| if let CItem::El(_, _, b) = i { b.bx.order } else { 0 });
        items
    }

    /// Lays out a container item at border-box width `w`.
    #[allow(clippy::too_many_arguments)]
    fn item_box<'e>(&self, fonts: &mut Fonts, it: &CItem<'e>, s: &InlineStyle, b: &BlockStyle, w: f32, stretch: Option<f32>, anc: &mut Vec<&'e Element>, depth: u32) -> Detached {
        match it {
            CItem::El(ch, cs, cb) => {
                if matches!(ch.tag(), "img" | "image") {
                    // A replaced element: the image at the item's width.
                    let src = ch.attr("src").or_else(|| ch.attr("href")).unwrap_or("");
                    if let Some(img) = self.image(src) {
                        let ar = img.h.max(1) as f32 / img.w.max(1) as f32;
                        let h = cb.bx.height.unwrap_or(w * ar).max(stretch.unwrap_or(0.0));
                        return Detached { items: vec![Item::Image { x: 0.0, y: 0.0, w, h, img: Arc::new(img) }], text: String::new(), w, h };
                    }
                    return Detached { w, ..Default::default() };
                }
                self.detached(fonts, ch, cs, cb, w, stretch, anc, depth)
            }
            CItem::Text(t) => self.detached_text(fonts, t, s, b, w),
        }
    }

    /// (minimum, preferred) border-box widths of a container item.
    fn item_widths<'e>(&self, fonts: &mut Fonts, it: &CItem<'e>, s: &InlineStyle, avail: f32, anc: &mut Vec<&'e Element>, depth: u32) -> (f32, f32) {
        match it {
            CItem::El(ch, cs, cb) => {
                let bx = &cb.bx;
                let hf = bx.padding[1] + bx.padding[3] + bx.border[1] + bx.border[3];
                if matches!(ch.tag(), "img" | "image") {
                    let src = ch.attr("src").or_else(|| ch.attr("href")).unwrap_or("");
                    let w = bx.width.map(|l| l.resolve(avail)).or_else(|| ch.attr("width").and_then(|v| css_abs(v, cs.size, avail))).or_else(|| self.image(src).map(|i| i.w as f32 * 0.75)).unwrap_or(0.0).min(avail);
                    return (w, w);
                }
                let (mn, mx) = self.measure_box(fonts, ch, cs, cb, anc, depth);
                match bx.width {
                    Some(l) => {
                        let w = l.resolve(avail) + hf;
                        (w, w)
                    }
                    None => (mn + hf, mx.max(mn) + hf),
                }
            }
            CItem::Text(t) => {
                let mn = t.split_whitespace().map(|w| fonts.width(s.font, s.size, w)).fold(0.0, f32::max);
                let mx = fonts.width(s.font, s.size, &t.split_whitespace().collect::<Vec<_>>().join(" "));
                (mn, mx)
            }
        }
    }

    /// Flex container layout (CSS Flexible Box Layout §9, simplified):
    /// rows with wrapping, grow and shrink, justification and cross-axis
    /// alignment with stretching; or columns.
    fn flex<'e>(&self, lay: &mut Layout<'_>, e: &'e Element, s: &InlineStyle, b: &BlockStyle, anc: &mut Vec<&'e Element>, depth: u32) {
        anc.push(e);
        let items = self.container_items(e, s, b, anc);
        let fx = &b.bx;
        let width = (lay.x1 - lay.x0).max(EM);
        let (row_gap, col_gap) = (fx.gap[0], fx.gap[1]);
        let reverse = fx.flex_dir % 2 == 1;
        let margins = |it: &CItem| if let CItem::El(_, _, cb) = it { cb.bx.margin } else { [0.0; 4] };
        let align_of = |it: &CItem| if let CItem::El(_, _, cb) = it { cb.bx.align_self.unwrap_or(fx.align_items) } else { fx.align_items };
        let has_h = |it: &CItem| matches!(it, CItem::El(_, _, cb) if cb.bx.height.is_some());
        lay.flush_margin();
        if fx.flex_dir < 2 {
            // Hypothetical main sizes (border boxes) and minimums.
            let mut base = Vec::new();
            let mut minw = Vec::new();
            for it in &items {
                let (mn, mx) = self.item_widths(lay.fonts, it, s, width, anc, depth + 1);
                let b0 = match it {
                    CItem::El(_, _, cb) => match cb.bx.basis {
                        Some(l) => l.resolve(width) + cb.bx.padding[1] + cb.bx.padding[3] + cb.bx.border[1] + cb.bx.border[3],
                        None => mx,
                    },
                    CItem::Text(_) => mx,
                };
                let m = match it {
                    CItem::El(_, _, cb) => match cb.bx.min_width {
                        Some(l) => l.resolve(width),
                        None if cb.bx.width.is_some() => mn.min(b0),
                        None => mn,
                    },
                    CItem::Text(_) => mn,
                };
                base.push(b0);
                minw.push(m.min(b0.max(m)));
            }
            let grow = |it: &CItem| if let CItem::El(_, _, cb) = it { cb.bx.grow } else { 0.0 };
            let shrink = |it: &CItem| if let CItem::El(_, _, cb) = it { cb.bx.shrink.unwrap_or(1.0) } else { 1.0 };
            // Lines.
            let mut lines: Vec<Vec<usize>> = Vec::new();
            let mut cur: Vec<usize> = Vec::new();
            let mut used = 0f32;
            for (i, it) in items.iter().enumerate() {
                let m = margins(it);
                let outer = base[i] + m[1] + m[3];
                if fx.flex_wrap && !cur.is_empty() && used + col_gap + outer > width {
                    lines.push(std::mem::take(&mut cur));
                    used = 0.0;
                }
                used += if cur.is_empty() { outer } else { col_gap + outer };
                cur.push(i);
            }
            if !cur.is_empty() {
                lines.push(cur);
            }
            for (li, line) in lines.iter().enumerate() {
                let n = line.len();
                let outer_sum: f32 = line.iter().map(|&i| base[i] + margins(&items[i])[1] + margins(&items[i])[3]).sum::<f32>() + col_gap * (n - 1) as f32;
                let free = width - outer_sum;
                let mut sizes: Vec<f32> = line.iter().map(|&i| base[i]).collect();
                if free > 0.0 {
                    let tg: f32 = line.iter().map(|&i| grow(&items[i])).sum();
                    if tg > 0.0 {
                        for (k, &i) in line.iter().enumerate() {
                            sizes[k] += free * grow(&items[i]) / tg;
                        }
                    }
                } else if free < 0.0 {
                    // Shrink in proportion to shrink × basis, down to the minimums.
                    let mut deficit = -free;
                    for _ in 0..6 {
                        let ts: f32 = line.iter().enumerate().filter(|(k, &i)| sizes[*k] > minw[i] + 0.01).map(|(k, &i)| shrink(&items[i]) * sizes[k]).sum();
                        if ts <= 0.0 || deficit <= 0.01 {
                            break;
                        }
                        let mut taken = 0.0;
                        for (k, &i) in line.iter().enumerate() {
                            if sizes[k] <= minw[i] + 0.01 {
                                continue;
                            }
                            let cut = (deficit * shrink(&items[i]) * sizes[k] / ts).min(sizes[k] - minw[i]);
                            sizes[k] -= cut;
                            taken += cut;
                        }
                        deficit -= taken;
                    }
                }
                let mut ds: Vec<Detached> = line.iter().zip(&sizes).map(|(&i, &w)| self.item_box(lay.fonts, &items[i], s, b, w, None, anc, depth + 1)).collect();
                let cross = ds.iter().zip(line).map(|(d, &i)| d.h + margins(&items[i])[0] + margins(&items[i])[2]).fold(0.0, f32::max);
                for (k, &i) in line.iter().enumerate() {
                    let m = margins(&items[i]);
                    let target = cross - m[0] - m[2];
                    if align_of(&items[i]) == AlignItems::Stretch && !has_h(&items[i]) && ds[k].h < target - 0.01 {
                        ds[k] = self.item_box(lay.fonts, &items[i], s, b, sizes[k], Some(target), anc, depth + 1);
                    }
                }
                let used: f32 = sizes.iter().zip(line).map(|(w, &i)| w + margins(&items[i])[1] + margins(&items[i])[3]).sum::<f32>() + col_gap * (n - 1) as f32;
                let rem = (width - used).max(0.0);
                let nf = n as f32;
                let (mut x, gap) = match fx.justify {
                    Justify::Start => (0.0, col_gap),
                    Justify::End => (rem, col_gap),
                    Justify::Center => (rem / 2.0, col_gap),
                    Justify::Between => (0.0, col_gap + if n > 1 { rem / (nf - 1.0) } else { 0.0 }),
                    Justify::Around => (rem / (2.0 * nf), col_gap + rem / nf),
                    Justify::Evenly => (rem / (nf + 1.0), col_gap + rem / (nf + 1.0)),
                };
                if li > 0 {
                    lay.y += row_gap;
                }
                if lay.paginate && lay.y + cross > bottom() && lay.y > top() + 0.5 {
                    lay.new_page();
                }
                let order: Vec<usize> = if reverse { (0..n).rev().collect() } else { (0..n).collect() };
                let mut texts = Vec::new();
                for k in order {
                    let i = line[k];
                    let m = margins(&items[i]);
                    let d = &ds[k];
                    let slack = cross - (d.h + m[0] + m[2]);
                    let dy = m[0]
                        + match align_of(&items[i]) {
                            AlignItems::End => slack,
                            AlignItems::Center => slack / 2.0,
                            _ => 0.0,
                        };
                    lay.place(d, lay.x0 + x + m[3], lay.y + dy);
                    x += sizes[k] + m[1] + m[3] + gap;
                    texts.push(d.text.split_whitespace().collect::<Vec<_>>().join(" "));
                }
                let p = lay.page();
                p.text.push_str(&texts.join("\t"));
                p.text.push('\n');
                lay.y += cross;
            }
        } else {
            let order: Vec<usize> = if reverse { (0..items.len()).rev().collect() } else { (0..items.len()).collect() };
            for (k, i) in order.into_iter().enumerate() {
                let it = &items[i];
                let m = margins(it);
                let avail = (width - m[1] - m[3]).max(1.0);
                let al = align_of(it);
                let explicit = matches!(it, CItem::El(_, _, cb) if cb.bx.width.is_some());
                let w = if al == AlignItems::Stretch && !explicit {
                    avail
                } else {
                    let (mn, mx) = self.item_widths(lay.fonts, it, s, avail, anc, depth + 1);
                    mx.min(avail).max(mn)
                };
                let d = self.item_box(lay.fonts, it, s, b, w, None, anc, depth + 1);
                let x = match al {
                    AlignItems::End => width - m[1] - w,
                    AlignItems::Center => m[3] + (avail - w) / 2.0,
                    _ => m[3],
                };
                if k > 0 {
                    lay.y += row_gap;
                }
                lay.y += m[0];
                if lay.paginate && lay.y + d.h > bottom() && lay.y > top() + 0.5 {
                    lay.new_page();
                }
                lay.place(&d, lay.x0 + x, lay.y);
                let p = lay.page();
                p.text.push_str(d.text.trim_end());
                p.text.push('\n');
                lay.y += d.h + m[2];
            }
        }
        lay.pending_margin = 0.0;
        anc.pop();
    }

    /// Grid container layout: column tracks from grid-template-columns
    /// (lengths, percentages, `fr`, `auto`, `minmax()`, `fit-content()`,
    /// `repeat()` with auto-fill), auto-placement with column and row
    /// spans, rows as tall as their items.
    fn grid<'e>(&self, lay: &mut Layout<'_>, e: &'e Element, s: &InlineStyle, b: &BlockStyle, anc: &mut Vec<&'e Element>, depth: u32) {
        anc.push(e);
        let items = self.container_items(e, s, b, anc);
        let gx = &b.bx;
        let width = (lay.x1 - lay.x0).max(EM);
        let (row_gap, col_gap) = (gx.gap[0], gx.gap[1]);
        let mut tracks = parse_tracks(gx.grid_cols.as_deref().unwrap_or("none"), width, col_gap, s.size);
        if tracks.is_empty() {
            tracks.push(Track::Fr(1.0));
        }
        let nc = tracks.len();
        // Placement.
        struct Placed {
            item: usize,
            row: usize,
            col: usize,
            cspan: usize,
            rspan: usize,
        }
        let mut occ: Vec<Vec<bool>> = Vec::new();
        let fits = |occ: &Vec<Vec<bool>>, r: usize, c: usize, cs: usize, rs: usize| -> bool {
            c + cs <= nc && (r..r + rs).all(|rr| (c..c + cs).all(|cc| !occ.get(rr).and_then(|row| row.get(cc)).copied().unwrap_or(false)))
        };
        let mut placed = Vec::new();
        let (mut cr, mut cc) = (0usize, 0usize);
        for (i, it) in items.iter().enumerate() {
            let (cstart, cspan, rstart, rspan) = match it {
                CItem::El(_, _, cb) => {
                    let (cs, cn) = grid_span(cb.bx.grid_column.as_deref(), nc);
                    let (rs, rn) = grid_span(cb.bx.grid_row.as_deref(), usize::MAX / 4);
                    (cs, cn.min(nc), rs, rn.min(100))
                }
                CItem::Text(_) => (None, 1, None, 1),
            };
            let (mut r, mut c) = match (rstart, cstart) {
                (Some(r), Some(c)) => (r, c.min(nc - cspan)),
                (Some(r), None) => (r, 0),
                (None, Some(c)) => (if c < cc { cr + 1 } else { cr }, c.min(nc - cspan)),
                (None, None) => (cr, cc),
            };
            let mut guard = 0;
            while !fits(&occ, r, c, cspan, rspan) && guard < 10_000 {
                guard += 1;
                if cstart.is_some() {
                    r += 1;
                } else {
                    c += 1;
                    if c + cspan > nc {
                        c = 0;
                        r += 1;
                    }
                }
            }
            while occ.len() < r + rspan {
                occ.push(vec![false; nc]);
            }
            for row in occ.iter_mut().skip(r).take(rspan) {
                for cell in row.iter_mut().skip(c).take(cspan) {
                    *cell = true;
                }
            }
            if rstart.is_none() && cstart.is_none() {
                cr = r;
                cc = c + cspan;
                if cc >= nc {
                    cc = 0;
                    cr += 1;
                }
            }
            placed.push(Placed { item: i, row: r, col: c, cspan, rspan });
        }
        // Column widths.
        let mut need_min = vec![0f32; nc];
        let mut need_max = vec![0f32; nc];
        for p in placed.iter().filter(|p| p.cspan == 1) {
            let m = if let CItem::El(_, _, cb) = &items[p.item] { cb.bx.margin } else { [0.0; 4] };
            let (mn, mx) = self.item_widths(lay.fonts, &items[p.item], s, width, anc, depth + 1);
            need_min[p.col] = need_min[p.col].max(mn + m[1] + m[3]);
            need_max[p.col] = need_max[p.col].max(mx + m[1] + m[3]);
        }
        let gaps = col_gap * (nc - 1) as f32;
        let mut widths = vec![0f32; nc];
        let mut frs = vec![0f32; nc];
        let mut autos = Vec::new();
        for (k, t) in tracks.iter().enumerate() {
            match t {
                Track::Fixed(v) => widths[k] = *v,
                Track::Fr(f) => frs[k] = *f,
                Track::Auto => {
                    widths[k] = need_max[k];
                    autos.push(k);
                }
                Track::MinMax(a, bmax) => {
                    let lo = match &**a {
                        Track::Fixed(v) => *v,
                        _ => need_min[k],
                    };
                    match &**bmax {
                        Track::Fr(f) => {
                            frs[k] = *f;
                            widths[k] = lo;
                        }
                        Track::Fixed(v) => widths[k] = need_max[k].clamp(lo, v.max(lo)),
                        _ => {
                            widths[k] = need_max[k].max(lo);
                            autos.push(k);
                        }
                    }
                }
            }
        }
        let fixed_sum: f32 = widths.iter().enumerate().filter(|(k, _)| frs[*k] == 0.0).map(|(_, w)| *w).sum();
        let mut free = width - gaps - fixed_sum;
        if free < 0.0 && !autos.is_empty() {
            // Shrink auto tracks toward their minimums.
            let room: f32 = autos.iter().map(|&k| widths[k] - need_min[k]).sum();
            if room > 0.0 {
                let cut = (-free).min(room);
                for &k in &autos {
                    widths[k] -= cut * (widths[k] - need_min[k]) / room;
                }
                free += cut;
            }
        }
        let total_fr: f32 = frs.iter().sum();
        if total_fr > 0.0 {
            let fr_min: f32 = frs.iter().enumerate().filter(|(_, f)| **f > 0.0).map(|(k, _)| widths[k]).sum();
            let space = (free + fr_min).max(0.0);
            for k in 0..nc {
                if frs[k] > 0.0 {
                    widths[k] = (space * frs[k] / total_fr).max(widths[k]);
                }
            }
        } else if free > 0.0 && !autos.is_empty() {
            for &k in &autos {
                widths[k] += free / autos.len() as f32;
            }
        }
        let mut colx = vec![0f32; nc + 1];
        for k in 0..nc {
            colx[k + 1] = colx[k] + widths[k] + col_gap;
        }
        // Lay out the items; row heights.
        let nrows = occ.len();
        let span_w = |p: &Placed| colx[p.col + p.cspan] - colx[p.col] - col_gap;
        let mut ds: Vec<Detached> = Vec::new();
        for p in &placed {
            let it = &items[p.item];
            let m = if let CItem::El(_, _, cb) = it { cb.bx.margin } else { [0.0; 4] };
            let cell = (span_w(p) - m[1] - m[3]).max(1.0);
            let js = if let CItem::El(_, _, cb) = it { gx.justify_items.max_self(cb) } else { gx.justify_items };
            let explicit = matches!(it, CItem::El(_, _, cb) if cb.bx.width.is_some());
            let w = if js == AlignItems::Stretch && !explicit {
                cell
            } else {
                let (mn, mx) = self.item_widths(lay.fonts, it, s, cell, anc, depth + 1);
                mx.min(cell).max(mn.min(cell))
            };
            ds.push(self.item_box(lay.fonts, it, s, b, w, None, anc, depth + 1));
        }
        let mut row_h = vec![0f32; nrows];
        for (p, d) in placed.iter().zip(&ds) {
            let m = if let CItem::El(_, _, cb) = &items[p.item] { cb.bx.margin } else { [0.0; 4] };
            if p.rspan == 1 {
                row_h[p.row] = row_h[p.row].max(d.h + m[0] + m[2]);
            }
        }
        for (p, d) in placed.iter().zip(&ds) {
            if p.rspan > 1 {
                let span: f32 = row_h[p.row..p.row + p.rspan].iter().sum::<f32>() + row_gap * (p.rspan - 1) as f32;
                if d.h > span {
                    row_h[p.row + p.rspan - 1] += d.h - span;
                }
            }
        }
        // Stretch items to their areas.
        for (k, p) in placed.iter().enumerate() {
            let it = &items[p.item];
            let m = if let CItem::El(_, _, cb) = it { cb.bx.margin } else { [0.0; 4] };
            let area: f32 = row_h[p.row..p.row + p.rspan].iter().sum::<f32>() + row_gap * (p.rspan - 1) as f32 - m[0] - m[2];
            let al = if let CItem::El(_, _, cb) = it { cb.bx.align_self.unwrap_or(gx.align_items) } else { gx.align_items };
            let has_h = matches!(it, CItem::El(_, _, cb) if cb.bx.height.is_some());
            if al == AlignItems::Stretch && !has_h && ds[k].h < area - 0.01 {
                let w = ds[k].w;
                ds[k] = self.item_box(lay.fonts, it, s, b, w, Some(area), anc, depth + 1);
            }
        }
        // Place row by row.
        lay.flush_margin();
        let mut row_pos = vec![(0usize, 0f32); nrows];
        for r in 0..nrows {
            if r > 0 {
                lay.y += row_gap;
            }
            if lay.paginate && lay.y + row_h[r] > bottom() && lay.y > top() + 0.5 {
                lay.new_page();
            }
            row_pos[r] = (lay.pages.len() - 1, lay.y);
            lay.y += row_h[r];
        }
        let mut row_text: Vec<Vec<String>> = vec![Vec::new(); nrows];
        for (p, d) in placed.iter().zip(&ds) {
            let it = &items[p.item];
            let m = if let CItem::El(_, _, cb) = it { cb.bx.margin } else { [0.0; 4] };
            let (page, y) = row_pos[p.row];
            let area_h: f32 = row_h[p.row..p.row + p.rspan].iter().sum::<f32>() + row_gap * (p.rspan - 1) as f32;
            let al = if let CItem::El(_, _, cb) = it { cb.bx.align_self.unwrap_or(gx.align_items) } else { gx.align_items };
            let js = if let CItem::El(_, _, cb) = it { gx.justify_items.max_self(cb) } else { gx.justify_items };
            let vslack = area_h - d.h - m[0] - m[2];
            let hslack = span_w(p) - d.w - m[1] - m[3];
            let dy = m[0]
                + match al {
                    AlignItems::End => vslack,
                    AlignItems::Center => vslack / 2.0,
                    _ => 0.0,
                };
            let dx = m[3]
                + match js {
                    AlignItems::End => hslack,
                    AlignItems::Center => hslack / 2.0,
                    _ => 0.0,
                };
            while lay.pages.len() <= page {
                lay.pages.push(Page::default());
            }
            let x0 = lay.x0;
            for it in &d.items {
                let mut it = it.clone();
                it.shift(x0 + colx[p.col] + dx, y + dy);
                lay.pages[page].items.push(it);
            }
            row_text[p.row].push(d.text.split_whitespace().collect::<Vec<_>>().join(" "));
        }
        for (r, cols) in row_text.iter().enumerate() {
            let pg = row_pos[r].0;
            if pg < lay.pages.len() {
                lay.pages[pg].text.push_str(&cols.join("\t"));
                lay.pages[pg].text.push('\n');
            }
        }
        lay.pending_margin = 0.0;
        anc.pop();
    }

    fn text(&self, lay: &mut Layout<'_>, t: &str, s: &InlineStyle, blk: &BlockStyle, words: &mut Vec<Word>) {
        if blk.pre {
            for (i, line) in t.split('\n').enumerate() {
                if i > 0 {
                    words.push(Word::text("\n".into(), s.clone(), 0.0, false));
                }
                if !line.is_empty() {
                    let w = lay.fonts.width(s.font, s.size, line);
                    words.push(Word::text(line.to_string(), s.clone(), w, false));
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
            words.push(Word::text(p.to_string(), s.clone(), w, i + 1 < parts.len() || trailing));
        }
    }

    /// (minimum, preferred) content widths of an element: its longest word
    /// or image, and its widest unbroken line.
    fn measure<'e>(&self, fonts: &mut Fonts, e: &'e Element, inl: &InlineStyle, blk: &BlockStyle, anc: &mut Vec<&'e Element>, depth: u32) -> (f32, f32) {
        let mut min = 0f32;
        let mut line = 0f32;
        let mut max = 0f32;
        self.measure_into(fonts, e, inl, blk, anc, depth, &mut min, &mut line, &mut max);
        (min, max.max(line))
    }

    /// Content widths of a box, for flex and grid containers too.
    fn measure_box<'e>(&self, fonts: &mut Fonts, e: &'e Element, s: &InlineStyle, b: &BlockStyle, anc: &mut Vec<&'e Element>, depth: u32) -> (f32, f32) {
        if depth > 32 {
            return (0.0, 0.0);
        }
        let d = b.bx.display;
        if (d.is_flex() && b.bx.flex_dir < 2) || d.is_grid() {
            anc.push(e);
            let items = self.container_items(e, s, b, anc);
            let mut mins = Vec::new();
            let mut maxs = Vec::new();
            for it in &items {
                let m = if let CItem::El(_, _, cb) = it { cb.bx.margin[1] + cb.bx.margin[3] } else { 0.0 };
                let (mn, mx) = self.item_widths(fonts, it, s, page_w(), anc, depth + 1);
                mins.push(mn + m);
                maxs.push(mx + m);
            }
            anc.pop();
            let n = items.len().max(1) as f32;
            let gap = b.bx.gap[1];
            return if d.is_grid() {
                let cols = parse_tracks(b.bx.grid_cols.as_deref().unwrap_or("none"), page_w(), gap, s.size).len().max(1) as f32;
                let cmax = maxs.iter().copied().fold(0.0, f32::max);
                (mins.iter().copied().fold(0.0, f32::max), cmax * cols.min(n) + gap * (cols.min(n) - 1.0))
            } else {
                let sum_max: f32 = maxs.iter().sum::<f32>() + gap * (n - 1.0);
                let min = if b.bx.flex_wrap { mins.iter().copied().fold(0.0, f32::max) } else { mins.iter().sum::<f32>() + gap * (n - 1.0) };
                (min, sum_max)
            };
        }
        self.measure(fonts, e, s, b, anc, depth)
    }

    #[allow(clippy::too_many_arguments)]
    fn measure_into<'e>(&self, fonts: &mut Fonts, e: &'e Element, inl: &InlineStyle, blk: &BlockStyle, anc: &mut Vec<&'e Element>, depth: u32, min: &mut f32, line: &mut f32, max: &mut f32) {
        if depth > 32 {
            return;
        }
        anc.push(e);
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
                    if matches!(tag, "script" | "style" | "head" | "title" | "svg" | "math" | "template" | "noscript") {
                        continue;
                    }
                    let (s, b, hidden) = self.styles(ch, anc, inl, blk, None, None);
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
                                .or_else(|| self.image(src).map(|i| i.w as f32 * 0.75))
                                .unwrap_or(0.0)
                                .min(page_w() - paper().margin[1] - paper().margin[3]);
                            *min = min.max(w);
                            *line += w;
                        }
                        _ => {
                            let d = b.bx.display;
                            let floated = b.bx.float != Side::None;
                            if d.is_block_level() || d.is_atomic_inline() || floated {
                                let (cmin, cmax) = self.measure_box(fonts, ch, &s, &b, anc, depth + 1);
                                let fixed = b.bx.width.and_then(|l| if let Len::Abs(v) = l { Some(v) } else { None });
                                if d.is_block_level() && !floated {
                                    *max = max.max(*line);
                                    *line = 0.0;
                                    *min = min.max(fixed.unwrap_or(cmin) + extra);
                                    *max = max.max(fixed.unwrap_or(cmax) + extra);
                                } else {
                                    *min = min.max(fixed.unwrap_or(cmin) + extra);
                                    *line += fixed.unwrap_or(cmax) + extra;
                                }
                            } else {
                                self.measure_into(fonts, ch, &s, blk, anc, depth + 1, min, line, max);
                            }
                        }
                    }
                }
            }
        }
        anc.pop();
    }

    /// Table layout: a grid of cells (colspan/rowspan) with automatic column
    /// widths from the cells' minimum and preferred widths (CSS 2.1 §17.5.2.2),
    /// rows paginated whole where they fit.
    fn table<'e>(&self, lay: &mut Layout<'_>, t: &'e Element, inl: &InlineStyle, blk: &BlockStyle, anc: &mut Vec<&'e Element>, depth: u32) {
        let border_attr: f32 = t.attr("border").and_then(|v| v.trim().parse().ok()).unwrap_or(0.0);
        let decls = self.decls(t, anc);
        let mut anc_t: Vec<&'e Element> = anc.clone();
        anc_t.push(t);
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
        let mut rows: Vec<(&'e Element, Option<&'e Element>)> = Vec::new();
        let mut caption = None;
        let mut footer: Vec<(&'e Element, Option<&'e Element>)> = Vec::new();
        for c in t.elements() {
            match c.tag() {
                "tr" => rows.push((c, None)),
                "thead" | "tbody" => rows.extend(c.elements().filter(|r| r.tag() == "tr").map(|r| (r, Some(c)))),
                "tfoot" => footer.extend(c.elements().filter(|r| r.tag() == "tr").map(|r| (r, Some(c)))),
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
            anc: Vec<&'e Element>,
        }
        let mut cells: Vec<Cell> = Vec::new();
        let mut occupied: Vec<Vec<bool>> = vec![Vec::new(); rows.len()];
        for (r, (tr, sec)) in rows.iter().enumerate() {
            let mut anc_r = anc_t.clone();
            if let Some(sec) = sec {
                anc_r.push(sec);
            }
            let (rs, rb, rhidden) = self.styles(tr, &anc_r, inl, blk, None, None);
            let mut anc_c = anc_r.clone();
            anc_c.push(tr);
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
                let (cs, cb, hidden) = self.styles(td, &anc_c, &rs, &rb, Some((border, pad)), None);
                if !hidden {
                    cells.push(Cell { el: td, row: r, col, colspan, rowspan, inl: cs, blk: cb, bg: rb.bx.background, anc: anc_c.clone() });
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
            let (mut mn, mut mx) = self.measure(lay.fonts, c.el, &c.inl, &c.blk, &mut c.anc.clone(), depth);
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
            let (cs, mut cb, _) = self.styles(cap, &anc_t, inl, blk, None, None);
            cb.align = Align::Center;
            let mut w = Vec::new();
            let mut counters = Vec::new();
            lay.pending_margin = lay.pending_margin.max(blk.bx.margin[0]);
            self.flow(lay, cap, &cs, &cb, &mut w, &mut counters, &mut anc_t.clone(), depth + 1);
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
            self.flow(&mut sub, c.el, &c.inl, &cblk, &mut words, &mut counters, &mut c.anc.clone(), depth + 1);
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
        let page_h = bottom() - top();
        let mut row_pos: Vec<(usize, f32)> = vec![(0, 0.0); rows.len()];
        let mut row_text: Vec<Vec<String>> = vec![Vec::new(); rows.len()];
        for r in 0..rows.len() {
            if lay.paginate && lay.y + row_h[r] > bottom() && lay.y > top() + 0.5 && row_h[r] <= page_h {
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
            let global = (y_top - top()) + rel;
            let extra_pages = (global / page_h).floor().max(0.0) as usize;
            (page + extra_pages, top() + global - extra_pages as f32 * page_h)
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
            let last_y = lay.pages[max_page].items.iter().map(|i| i.y()).fold(top(), f32::max);
            lay.y = last_y + EM;
        }
        lay.close_box(ob);
    }
}

/// A font that a style sheet brings, with the files it may be in.
struct Face {
    family: String,
    files: Vec<String>,
    bold: bool,
    italic: bool,
}

fn face(decls: &[(String, String)], base: &str) -> Option<Face> {
    let get = |n: &str| decls.iter().rev().find(|d| d.0 == n).map(|d| d.1.trim().to_string());
    let family = get("font-family")?.trim_matches(['"', '\'']).trim().to_lowercase();
    let files = get("src")?
        .split("url(")
        .skip(1)
        .filter_map(|u| u.split(')').next())
        .map(|u| u.trim().trim_matches(['"', '\'']).to_string())
        .map(|u| if u.starts_with("data:") { u } else { resolve_path(base, u.split(['?', '#']).next().unwrap_or("")) })
        .collect();
    let weight = get("font-weight").unwrap_or_default().to_lowercase();
    let style = get("font-style").unwrap_or_default().to_lowercase();
    Some(Face { family, files, bold: weight == "bold" || weight.parse::<u32>().is_ok_and(|w| w >= 600), italic: style.starts_with("italic") || style.starts_with("oblique") })
}

/// The style sheets of an HTML document (linked, with @import, and
/// embedded), as one text in document order.
fn collect_css(html: &Element, path: &str, read: &dyn Fn(&str) -> Option<Vec<u8>>, faces: &mut Vec<Face>) -> String {
    fn with_imports(text: String, base: &str, read: &dyn Fn(&str) -> Option<Vec<u8>>, faces: &mut Vec<Face>, depth: u32) -> String {
        if depth > 4 {
            return text;
        }
        let sheet = Stylesheet::parse(&text);
        faces.extend(sheet.faces.iter().filter_map(|f| face(f, base)));
        let mut out = String::new();
        for imp in &sheet.imports {
            let p = resolve_path(base, imp);
            if let Some(d) = read(&p) {
                out.push_str(&with_imports(String::from_utf8_lossy(&d).to_string(), &p, read, faces, depth + 1));
                out.push('\n');
            }
        }
        out.push_str(&text);
        out
    }
    let mut css = String::new();
    fn walk(e: &Element, path: &str, read: &dyn Fn(&str) -> Option<Vec<u8>>, css: &mut String, faces: &mut Vec<Face>, depth: u32) {
        if depth > 8 {
            return;
        }
        for c in e.elements() {
            match c.tag() {
                "link" if c.attr("rel").map(|r| r.to_ascii_lowercase().contains("stylesheet")).unwrap_or(false) && !c.attr("rel").unwrap_or("").contains("alternate") => {
                    if let Some(h) = c.attr("href") {
                        let p = resolve_path(path, h);
                        if let Some(d) = read(&p) {
                            css.push_str(&with_imports(String::from_utf8_lossy(&d).to_string(), &p, read, faces, 0));
                            css.push('\n');
                        }
                    }
                }
                "style" => {
                    if c.attr("media").is_none_or(super::css::media_applies) {
                        css.push_str(&with_imports(c.text(), path, read, faces, 0));
                        css.push('\n');
                    }
                }
                "head" | "html" => walk(c, path, read, css, faces, depth + 1),
                _ => {}
            }
        }
    }
    if html.tag() == "head" || html.tag() == "html" {
        walk(html, path, read, &mut css, faces, 0);
    }
    css
}

/// Lays out an HTML document (from `path`, its resources read by `read`)
/// with an extra user-agent style sheet.
fn layout_html(lay: &mut Layout<'_>, html: &Element, path: &str, read: &dyn Fn(&str) -> Option<Vec<u8>>, ua_css: &str) {
    let mut css = String::from(ua_css);
    css.push('\n');
    let mut faces = Vec::new();
    css.push_str(&collect_css(html, path, read, &mut faces));
    for f in faces {
        if lay.fonts.own.iter().any(|o| o.0 == f.family && o.1 == f.bold && o.2 == f.italic) {
            continue;
        }
        // The first of the files that is there and can be read.
        let found = f.files.iter().find_map(|p| {
            let d = match p.strip_prefix("data:").and_then(|d| d.split_once("base64,")) {
                Some((_, b)) => crate::util::base64_decode(b),
                None => read(p)?,
            };
            crate::render::font::FontProgram::from_file_bytes(crate::font::woff::unpack(&d).unwrap_or(d))
        });
        if let Some(p) = found {
            lay.fonts.own.push((f.family, f.bold, f.italic, Arc::new(TextFont::new(Arc::new(p)))));
        }
    }
    let ch = Chapter { load: read, path: path.to_string(), css: Stylesheet::parse(&css) };
    let (body, anc): (&Element, Vec<&Element>) = match html.find("body") {
        Some(b) if html.tag() == "html" => (b, vec![html]),
        Some(b) => (b, Vec::new()),
        None => (html, Vec::new()),
    };
    let inl = InlineStyle { font: FontKey { family: SERIF, bold: false, italic: false }, size: EM, color: [0, 0, 0], shift: 0.0, underline: false, link: None };
    let blk = BlockStyle { align: Align::Left, text_indent: 0.0, pre: false, line_height: 1.25, list_style: None, bx: BoxStyle::default() };
    let (inl, blk, _) = ch.styles(body, &anc, &inl, &blk, None, None);
    let ob = lay.open_box(&blk.bx);
    let (x, y) = (lay.x0, lay.y);
    lay.page().items.push(Item::Place { x, y, name: format!("{path}#").into() });
    let mut words = Vec::new();
    let mut counters = Vec::new();
    let mut anc = anc;
    ch.flow(lay, body, &inl, &blk, &mut words, &mut counters, &mut anc, 0);
    lay.paragraph(&words, &blk);
    lay.close_box(ob);
}

pub struct EpubDocument {
    paper: Paper,
    pages: Vec<Page>,
    fonts: std::sync::Mutex<Fonts>,
    pub title: String,
    author: String,
    kind: &'static str,
    /// Where the places are that links lead to: page and height.
    places: std::sync::OnceLock<std::collections::HashMap<Arc<str>, (usize, f32)>>,
}

/// Plain HTML (and XHTML) files, laid out like EPUB chapters.
pub struct HtmlDocument;

impl HtmlDocument {
    /// `dir` is the directory linked resources (images, style sheets) are
    /// read from.
    pub fn from_bytes(data: &[u8], dir: Option<std::path::PathBuf>) -> Result<EpubDocument> {
        let html = super::html::parse_document(data).ok_or_else(|| Error::Syntax("bad HTML".into()))?;
        let read = move |p: &str| -> Option<Vec<u8>> {
            let d = dir.as_ref()?;
            std::fs::read(d.join(p)).ok()
        };
        let title = html.find("title").map(|t| t.text().trim().to_string()).unwrap_or_default();
        // What is said for printing counts.
        super::css::PRINT.set(true);
        let css = collect_css(&html, "index.html", &read, &mut Vec::new());
        let doc = reflow("HTML", title, page_of(&Stylesheet::parse(&css).page), |lay| layout_html(lay, &html, "index.html", &read, ""));
        super::css::PRINT.set(false);
        Ok(doc)
    }
}

/// A book whose files were taken out of a container of another kind.
pub struct Book {
    pub kind: &'static str,
    pub title: String,
    pub author: String,
    /// The names of its chapters in order.
    pub spine: Vec<String>,
    pub files: std::collections::HashMap<String, Vec<u8>>,
    /// The style that everything starts from.
    pub css: &'static str,
}

impl Book {
    /// A book without chapters.
    pub fn new(kind: &'static str, css: &'static str) -> Book {
        Book { kind, title: String::new(), author: String::new(), spine: Vec::new(), files: Default::default(), css }
    }

    pub fn chapter(&mut self, name: &str, html: &str) {
        // This says that it is UTF-8, whatever the file says itself.
        self.files.insert(name.to_string(), ["\u{FEFF}", html].concat().into_bytes());
        self.spine.push(name.to_string());
    }
}

/// The paper that `@page` rules ask for.
fn page_of(decls: &[(String, String)]) -> Paper {
    let mut p = SHEET;
    for (k, v) in decls {
        let v = v.trim().to_ascii_lowercase();
        let len = |t: &str, of: f32| css_abs(t, EM, of).filter(|l| l.is_finite() && *l >= 0.0);
        match k.as_str() {
            "size" => {
                let mut sides = Vec::new();
                let mut turn = None;
                for t in v.split_whitespace() {
                    let named = match t {
                        "a3" => Some((841.89, 1190.55)),
                        "a4" => Some((595.28, 841.89)),
                        "a5" => Some((419.53, 595.28)),
                        "b4" => Some((708.66, 1000.63)),
                        "b5" => Some((498.9, 708.66)),
                        "letter" => Some((612.0, 792.0)),
                        "legal" => Some((612.0, 1008.0)),
                        "ledger" | "tabloid" => Some((792.0, 1224.0)),
                        _ => None,
                    };
                    match (named, t) {
                        (Some(s), _) => (p.w, p.h) = s,
                        (_, "landscape") => turn = Some(true),
                        (_, "portrait") => turn = Some(false),
                        _ => sides.extend(len(t, 0.0).filter(|l| *l > 10.0)),
                    }
                }
                if let Some(w) = sides.first() {
                    (p.w, p.h) = (*w, *sides.last().unwrap_or(w));
                }
                if turn.is_some_and(|wide| wide != (p.w > p.h)) {
                    (p.w, p.h) = (p.h, p.w);
                }
            }
            "margin" => {
                let list: Vec<f32> = v.split_whitespace().filter_map(|t| len(t, p.w)).collect();
                if let Some(m) = four(&list) {
                    p.margin = m;
                }
            }
            "margin-top" | "margin-right" | "margin-bottom" | "margin-left" => {
                let i = ["margin-top", "margin-right", "margin-bottom", "margin-left"].iter().position(|n| n == k).unwrap_or(0);
                p.margin[i] = len(&v, p.w).unwrap_or(p.margin[i]);
            }
            _ => {}
        }
    }
    (p.w, p.h) = (p.w.clamp(30.0, 14_400.0), p.h.clamp(30.0, 14_400.0));
    // Some room for the text remains.
    if p.margin[1] + p.margin[3] > p.w - 20.0 || p.margin[0] + p.margin[2] > p.h - 20.0 {
        p.margin = [0.0; 4];
    }
    p
}

/// FictionBook 2 documents.
pub struct Fb2Document;

/// The user-agent style of converted FictionBook documents.
const FB2_CSS: &str = "
body { margin: 0 }
.section1 { page-break-before: always }
.title { text-align: center; font-weight: bold; font-size: 1.3em; margin: 1em 0 0.8em 0 }
.title p { text-indent: 0; margin: 0.15em 0 }
p { text-indent: 1.5em; margin: 0 }
.subtitle { text-align: center; font-weight: bold; text-indent: 0; margin: 0.6em 0 }
.epigraph { margin: 0.8em 0 0.8em 30%; font-style: italic }
.epigraph p { text-indent: 0 }
.author { text-align: right; font-style: italic; text-indent: 0; margin: 0.3em 0 }
.poem { margin: 0.8em 2em }
.stanza { margin: 0.6em 0 }
.v { text-indent: 0 }
blockquote { margin: 0.8em 2em }
.empty { height: 1em }
.cover { text-align: center; page-break-after: always }
.notes { page-break-before: always; font-size: 0.9em }
td, th { padding: 2px }
";

impl Fb2Document {
    pub fn from_bytes(data: &[u8]) -> Result<EpubDocument> {
        let root = xml::parse(&super::html::decode(data)).ok_or_else(|| Error::Syntax("bad FictionBook XML".into()))?;
        let html = fb2_to_html(&root);
        let title = root.find("book-title").map(|t| t.text().trim().to_string()).unwrap_or_default();
        let read = |_: &str| -> Option<Vec<u8>> { None };
        Ok(reflow("FB2", title, BOOK, |lay| layout_html(lay, &html, "book.fb2", &read, FB2_CSS)))
    }
}

/// Converts a FictionBook tree to HTML; images become `data:` URIs.
fn fb2_to_html(root: &Element) -> Element {
    let mut bins = std::collections::HashMap::new();
    for b in root.elements().filter(|e| e.tag() == "binary") {
        if let Some(id) = b.attr("id") {
            let mime = b.attr("content-type").unwrap_or("image/jpeg");
            let data: String = b.text().chars().filter(|c| !c.is_whitespace()).collect();
            bins.insert(id.to_string(), format!("data:{mime};base64,{data}"));
        }
    }
    let el = |name: &str, class: Option<&str>, children: Vec<Node>| -> Element {
        Element { name: name.into(), attrs: class.map(|c| vec![("class".to_string(), c.to_string())]).unwrap_or_default(), children }
    };
    fn conv(e: &Element, depth: u32, bins: &std::collections::HashMap<String, String>, el: &dyn Fn(&str, Option<&str>, Vec<Node>) -> Element) -> Vec<Node> {
        let mut out = Vec::new();
        for c in &e.children {
            match c {
                Node::Text(t) => out.push(Node::Text(t.clone())),
                Node::Element(ch) => {
                    let kids = |d: u32| conv(ch, d, bins, el);
                    let node = match ch.tag() {
                        "section" => el("div", Some(if depth == 0 { "section1" } else { "section" }), kids(depth + 1)),
                        "title" => el("div", Some("title"), kids(depth)),
                        "subtitle" => el("p", Some("subtitle"), kids(depth)),
                        "epigraph" => el("div", Some("epigraph"), kids(depth)),
                        "poem" => el("div", Some("poem"), kids(depth)),
                        "stanza" => el("div", Some("stanza"), kids(depth)),
                        "v" => el("p", Some("v"), kids(depth)),
                        "text-author" => el("p", Some("author"), kids(depth)),
                        "cite" => el("blockquote", None, kids(depth)),
                        "empty-line" => el("div", Some("empty"), Vec::new()),
                        "emphasis" => el("em", None, kids(depth)),
                        "strong" => el("strong", None, kids(depth)),
                        "strikethrough" => el("s", None, kids(depth)),
                        "sub" | "sup" | "code" | "p" | "table" | "tr" | "td" | "th" => el(ch.tag(), None, kids(depth)),
                        "a" => {
                            let mut a = el("a", None, kids(depth));
                            a.attrs.extend(ch.attr("href").map(|h| ("href".to_string(), h.to_string())));
                            a
                        }
                        "image" => {
                            let href = ch.attr("href").unwrap_or("");
                            let src = bins.get(href.trim_start_matches('#')).cloned().unwrap_or_default();
                            let mut i = el("img", None, Vec::new());
                            i.attrs.push(("src".into(), src));
                            if let Some(alt) = ch.attr("alt") {
                                i.attrs.push(("alt".into(), alt.to_string()));
                            }
                            i
                        }
                        "body" => el("div", if ch.attr("name").is_some() { Some("notes") } else { None }, kids(0)),
                        _ => el("div", None, kids(depth)),
                    };
                    let mut node = node;
                    node.attrs.extend(ch.attr("id").map(|i| ("id".to_string(), i.to_string())));
                    out.push(Node::Element(node));
                }
            }
        }
        out
    }
    let mut body = Vec::new();
    // The cover image.
    if let Some(cp) = root.find("description").and_then(|d| d.find("coverpage")) {
        for img in cp.elements().filter(|e| e.tag() == "image") {
            if let Some(src) = bins.get(img.attr("href").unwrap_or("").trim_start_matches('#')) {
                let mut i = el("img", None, Vec::new());
                i.attrs.push(("src".into(), src.clone()));
                body.push(Node::Element(el("div", Some("cover"), vec![Node::Element(i)])));
            }
        }
    }
    for b in root.elements().filter(|e| e.tag() == "body") {
        let class = if b.attr("name").is_some() { Some("notes") } else { None };
        body.push(Node::Element(el("div", class, conv(b, 0, &bins, &el))));
    }
    el("html", None, vec![Node::Element(el("head", None, Vec::new())), Node::Element(el("body", None, body))])
}

/// Lays out a reflowable document with `f` and wraps its pages.
fn reflow(kind: &'static str, title: String, on: Paper, f: impl FnOnce(&mut Layout<'_>)) -> EpubDocument {
    PAPER.set(on);
    let mut fonts = Fonts::new();
    let mut pages = {
        let mut lay = Layout::new(&mut fonts, paper().margin[3], page_w() - paper().margin[1], true);
        f(&mut lay);
        std::mem::take(&mut lay.pages)
    };
    if pages.is_empty() {
        pages.push(Page::default());
    }
    EpubDocument { paper: on, pages, fonts: std::sync::Mutex::new(fonts), title, author: String::new(), kind, places: Default::default() }
}

impl EpubDocument {
    pub fn open(zip: Zip) -> Result<Box<dyn PagedDocument>> {
        Ok(Box::new(Self::load(zip)?))
    }

    fn load(zip: Zip) -> Result<EpubDocument> {
        PAPER.set(BOOK);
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
        let mut d = Self::chapters("EPUB", title, &spine, &|p| zip.read_name(p), "");
        d.author = opf.find("creator").map(|t| t.text()).unwrap_or_default();
        Ok(d)
    }

    pub fn from_book(b: &Book) -> EpubDocument {
        let mut d = Self::chapters(b.kind, b.title.clone(), &b.spine, &|p| b.files.get(p).cloned(), b.css);
        d.author = b.author.clone();
        d
    }

    /// Lays out chapters, each on a page of its own.
    fn chapters(kind: &'static str, title: String, spine: &[String], read: &dyn Fn(&str) -> Option<Vec<u8>>, css: &str) -> EpubDocument {
        reflow(kind, title, BOOK, |lay| {
            let mut first = true;
            for path in spine {
                let Some(html) = read(path).and_then(|d| super::html::parse_document(&d)) else { continue };
                if !std::mem::take(&mut first) {
                    lay.new_page();
                }
                layout_html(lay, &html, path, read, css);
            }
        })
    }
}

impl PagedDocument for EpubDocument {
    fn format(&self) -> &'static str {
        self.kind
    }
    fn page_count(&self) -> usize {
        self.pages.len()
    }
    fn page_size(&self, _: usize) -> (f32, f32) {
        (self.paper.w, self.paper.h)
    }
    fn run_page(&self, i: usize, dev: &mut dyn Device, ctm: &Matrix) {
        let Some(p) = self.pages.get(i) else { return };
        for it in &p.items {
            match it {
                Item::Text { x, y, size, font, color, text } => {
                    let ps = PaintState { paint: Paint::Solid(*color), alpha: 1.0, blend: BlendMode::Normal, ink: None };
                    let mut pen = *x;
                    // Runs of one font.
                    let mut runs: Vec<TextRun> = Vec::new();
                    let mut fonts = self.fonts.lock().unwrap();
                    for c in text.chars() {
                        if let Some((f, g)) = fonts.glyph(*font, c) {
                            if runs.last().is_none_or(|r| r.font.id != f.font.id) {
                                runs.push(TextRun { font: f.font.clone(), glyphs: Vec::new(), wmode: 0 });
                            }
                            runs.last_mut().unwrap().glyphs.push(super::glyph_at(g, c, *size, pen, *y, ctm));
                            pen += f.advance(g) * size;
                        }
                    }
                    drop(fonts);
                    runs.iter().for_each(|r| dev.fill_text(r, &ps));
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
                Item::Link { .. } | Item::Place { .. } | Item::Heading { .. } => {}
            }
        }
    }
    fn page_text(&self, i: usize) -> String {
        self.pages.get(i).map(|p| p.text.clone()).unwrap_or_default()
    }
    fn links(&self, i: usize) -> Vec<Link> {
        let places = self.places.get_or_init(|| {
            let mut m = std::collections::HashMap::new();
            for (i, p) in self.pages.iter().enumerate() {
                for it in &p.items {
                    if let Item::Place { y, name, .. } = it {
                        m.entry(name.clone()).or_insert((i, *y));
                    }
                }
            }
            m
        });
        let items = self.pages.get(i).map(|p| &p.items[..]).unwrap_or_default();
        items
            .iter()
            .filter_map(|it| {
                let Item::Link { x, y, w, h, to } = it else { return None };
                let target = match to.strip_prefix('#') {
                    // The start of the file when the place in it is unknown.
                    Some(n) => places.get(n).or_else(|| places.get(&n[..=n.rfind('#')?])).map(|&(p, y)| Target::Page(p, y))?,
                    None => Target::Uri(to.to_string()),
                };
                Some(Link { rect: Rect::new(*x, *y, x + w, y + h), target })
            })
            .collect()
    }
    fn headings(&self) -> Vec<Heading> {
        let mut v = Vec::new();
        for (page, p) in self.pages.iter().enumerate() {
            v.extend(p.items.iter().filter_map(|it| match it {
                Item::Heading { y, level, title, .. } => Some(Heading { title: title.to_string(), level: *level, page, y: *y }),
                _ => None,
            }));
        }
        v
    }
    fn info(&self) -> Info {
        Info { title: self.title.clone(), author: self.author.clone(), ..Info::default() }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PAGE_W: f32 = BOOK.w;
    const MARGIN: f32 = BOOK.margin[0];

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

    /// The rectangles of a colour on page 0: (x, y, w, h).
    fn rects(d: &EpubDocument, c: [u8; 3]) -> Vec<(f32, f32, f32, f32)> {
        d.pages[0].items.iter().filter_map(|i| match i {
            Item::Rect { x, y, w, h, color } if *color == c => Some((*x, *y, *w, *h)),
            _ => None,
        }).collect()
    }

    fn text_x(d: &EpubDocument, word: &str) -> (f32, f32) {
        d.pages[0].items.iter().find_map(|i| match i {
            Item::Text { x, y, text, .. } if text == word => Some((*x, *y)),
            _ => None,
        }).unwrap_or_else(|| panic!("no {word}"))
    }

    #[test]
    fn selectors_and_generated_content() {
        let d = book(
            "<div class=\"note\"><p>inside</p></div><p>outside</p><p lang=\"uz\">salom</p><ul class=\"plain\"><li>a</li><li>b</li></ul><ol type=\"a\"><li>x</li><li>y</li></ol>",
            ".note p { color: #ff0000 } p[lang|=uz]::before { content: \"\\201C\" attr(lang) \": \" } ul.plain { list-style: none } ol li:nth-child(2) { color: #0000ff } ol { list-style-type: upper-roman }",
        );
        let color = |w: &str| d.pages[0].items.iter().find_map(|i| match i {
            Item::Text { text, color, .. } if text == w => Some(*color),
            _ => None,
        });
        assert_eq!(color("inside"), Some([255, 0, 0]));
        assert_eq!(color("outside"), Some([0, 0, 0]));
        assert_eq!(color("y"), Some([0, 0, 255]));
        let t = d.page_text(0);
        assert!(t.contains("\u{201C}uz: salom"), "{t}");
        assert!(!t.contains('•'), "{t}");
        assert!(t.contains("I. x") && t.contains("II. y"), "{t}");
    }

    #[test]
    fn floats_inline_blocks_flex_grid() {
        // A floated box; the text flows beside it.
        let d = book("<div class=\"f\">box</div><p>beside</p>", ".f { float: right; width: 100px; background: #00ff00 }");
        let (bx, by, bw, _) = rects(&d, [0, 255, 0])[0];
        assert!((bw - 75.0).abs() < 0.01 && (bx + bw - (PAGE_W - MARGIN)).abs() < 0.01, "{bx} {bw}");
        let (tx, ty) = text_x(&d, "beside");
        assert!(tx < bx && ty < by + 40.0, "{tx} {ty}");
        // Inline blocks share a line.
        let d = book("<p><span class=\"i\">one</span> <span class=\"i\">two</span></p>", ".i { display: inline-block; width: 60px; background: #0000ff }");
        let r = rects(&d, [0, 0, 255]);
        assert_eq!(r.len(), 2);
        assert!((r[0].1 - r[1].1).abs() < 0.01 && r[1].0 > r[0].0 + 44.0, "{r:?}");
        // Flex: grow and space-between.
        let d = book(
            "<div class=\"row\"><div class=\"a\">A</div><div class=\"b\">B</div></div><div class=\"sb\"><span>L</span><span>R</span></div>",
            ".row { display: flex } .a { flex: 1; background: #ff0000 } .b { width: 50px; background: #00ff00 } .sb { display: flex; justify-content: space-between }",
        );
        let content = (page_w() - paper().margin[1] - paper().margin[3]);
        let a = rects(&d, [255, 0, 0])[0];
        let b = rects(&d, [0, 255, 0])[0];
        assert!((a.2 + b.2 - content).abs() < 0.1 && (b.2 - 37.5).abs() < 0.1, "{a:?} {b:?}");
        assert!((a.1 - b.1).abs() < 0.01 && (a.3 - b.3).abs() < 0.01);
        let (lx, _) = text_x(&d, "L");
        let (rx, _) = text_x(&d, "R");
        assert!((lx - MARGIN).abs() < 0.5 && rx > PAGE_W - MARGIN - 20.0, "{lx} {rx}");
        // Grid: 1fr 2fr columns, a spanning item.
        let d = book(
            "<div class=\"g\"><div class=\"c1\">1</div><div class=\"c2\">2</div><div class=\"wide\">3</div></div>",
            ".g { display: grid; grid-template-columns: 1fr 2fr; gap: 0 } .c1 { background: #ff0000 } .c2 { background: #00ff00 } .wide { grid-column: span 2; background: #0000ff }",
        );
        let c1 = rects(&d, [255, 0, 0])[0];
        let c2 = rects(&d, [0, 255, 0])[0];
        let w = rects(&d, [0, 0, 255])[0];
        assert!((c2.2 - 2.0 * c1.2).abs() < 0.1 && (c1.1 - c2.1).abs() < 0.01, "{c1:?} {c2:?}");
        assert!((w.2 - content).abs() < 0.1 && w.1 > c1.1, "{w:?}");
        assert_eq!(d.page_text(0), "1\t2\n3\n");
    }

    #[test]
    fn html_documents() {
        let html = b"<!doctype html><html><head><style>h1 { color: rgb(0,128,0) }</style></head><body><h1>Title</h1><p>Unclosed <b>bold<p>Next &amp; last</body>";
        let d = HtmlDocument::from_bytes(html, None).unwrap();
        let t = d.page_text(0);
        assert!(t.contains("Title") && t.contains("Unclosed bold") && t.contains("Next & last"), "{t}");
    }
}
