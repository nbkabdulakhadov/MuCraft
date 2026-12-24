//! Blocks, floats, placed boxes and columns of text: how wide and high
//! boxes are, and where they go. Distances are in pixels.

use super::fonts::Fonts;
use super::inline::{Content, Run};
use super::style::*;
use super::tree::{Kind, Node, Pic};
use super::value::{Len, Size};
use super::DEEP;
use std::cell::Cell;
use std::collections::{HashMap, VecDeque};
use std::rc::Rc;
use std::sync::Arc;

/// What a piece of the laid-out page is.
pub enum What {
    Box,
    Line,
    Text(Box<Run>),
    /// An inline box on one line, with its left and its right side.
    Span(bool, bool),
    /// A picture, and the place of its content in the box.
    Picture(Option<Rc<Pic>>, [f32; 4]),
    Check(bool, bool),
    Dot(super::tree::Dot),
    /// Text in columns: its height, width, gap and number.
    Columns(Rc<super::page::Placed>, Vec<Column>),
    /// The lines between the cells of a table: from, to, width, pen, colour.
    Rules(Vec<Stroke>),
    /// What is in it is turned a quarter, as wide as it was high.
    Turned(Rc<Frag>),
}

/// A part of a flow shown as a column.
#[derive(Clone, Copy, Debug)]
pub struct Column {
    pub x: f32,
    pub w: f32,
    /// The part of the flow.
    pub from: f32,
    pub to: f32,
}

#[derive(Clone, Copy, Debug)]
pub struct Stroke {
    pub from: (f32, f32),
    pub to: (f32, f32),
    pub width: f32,
    pub pen: Pen,
    pub color: super::color::Color,
}

/// A box that has been laid out, and what is in it.
pub struct Frag {
    pub w: f32,
    pub h: f32,
    pub style: Rc<Style>,
    pub what: What,
    pub kids: Vec<Kid>,
    /// Of the first and the last line, from the top.
    pub baselines: (Option<f32>, Option<f32>),
    /// Placed boxes that no box so far is the base of: where they would
    /// have been, and which.
    pub waiting: Vec<(f32, f32, usize)>,
    pub names: Vec<Arc<str>>,
    pub heading: Option<(u8, Arc<str>)>,
    /// What of the box is border and padding.
    pub frame: [f32; 4],
    /// Margins that go on through its end; and whether the whole of it
    /// does, having no height.
    end: Margin,
    through: bool,
    /// It starts with rows that are repeated on each page.
    pub head: usize,
    pub foot: usize,
    /// The title of a group of fields, which is in its border.
    pub legend: Option<crate::geom::Rect>,
    pub tall: Tall,
    /// How much higher than what is in it its style makes a cell.
    pub spare: f32,
    /// See [`Frag::reach`], when it is known.
    reach: Cell<Option<(f32, f32)>>,
}

/// Where the height of a box comes from, which decides whether it grows with
/// what is in it.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Tall {
    /// From what is in it.
    #[default]
    Fit,
    /// It is higher than that, being at least so high.
    Least,
    /// Its style says it, or the box around.
    Said,
}

impl Tall {
    /// For a height that has been bounded, and that of what is in the box.
    fn of(h: f32, content: f32) -> Tall {
        if h > content + 0.01 {
            Tall::Least
        } else if h < content - 0.01 {
            Tall::Said
        } else {
            Tall::Fit
        }
    }
}

pub struct Kid {
    pub x: f32,
    pub y: f32,
    pub frag: Rc<Frag>,
}

impl Frag {
    pub fn new(w: f32, h: f32, style: Rc<Style>, what: What) -> Frag {
        Frag { w, h, style, what, kids: Vec::new(), baselines: (None, None), waiting: Vec::new(), names: Vec::new(), heading: None, frame: [0.0; 4], end: Margin::default(), through: false, head: 0, foot: 0, legend: None, tall: Tall::Fit, spare: 0.0, reach: Cell::new(None) }
    }

    /// How far down it goes with the boxes in it that go beyond its end, and
    /// how far with the placed ones, too.
    pub fn reach(&self) -> (f32, f32) {
        if let Some(r) = self.reach.get() {
            return r;
        }
        let o = &self.style.own;
        let through = match self.what {
            What::Box => !o.hidden,
            What::Line => true,
            _ => false,
        };
        let mut r = (self.h, self.h);
        if through {
            for k in self.kids.iter().filter(|k| matches!(k.frag.what, What::Box | What::Line | What::Picture(..)) && !(matches!(self.what, What::Line) && k.frag.style.own.display.inline())) {
                let e = k.frag.reach();
                if !matches!(k.frag.what, What::Line) && matches!(k.frag.style.own.position, Position::Absolute | Position::Fixed) {
                    r.1 = r.1.max(k.y + e.1);
                } else {
                    r = (r.0.max(k.y + e.0), r.1.max(k.y + e.1));
                }
            }
        }
        self.reach.set(Some(r));
        r
    }
}

/// Margins that meet: the greatest, and the least below zero.
#[derive(Clone, Copy, Default, Debug, PartialEq)]
pub struct Margin(f32, f32);

impl Margin {
    fn add(&mut self, v: f32) {
        if v >= 0.0 { self.0 = self.0.max(v) } else { self.1 = self.1.min(v) }
    }

    fn join(&mut self, o: Margin) {
        self.0 = self.0.max(o.0);
        self.1 = self.1.min(o.1);
    }

    fn sum(self) -> f32 {
        self.0 + self.1
    }
}

#[derive(Clone)]
struct Float {
    left: bool,
    x0: f32,
    x1: f32,
    y0: f32,
    y1: f32,
}

/// The floats of a block that keeps them in.
#[derive(Default, Clone)]
pub struct Floats {
    list: Vec<Float>,
    /// Where those end that are on other pages.
    past: f32,
}

impl Floats {
    /// The room between floats at a height.
    pub fn edges(&self, y: f32, h: f32, x0: f32, x1: f32) -> (f32, f32) {
        let (mut a, mut b) = (x0, x1);
        for f in self.list.iter().filter(|f| f.y0 < y + h.max(0.01) && f.y1 > y + 0.01) {
            if f.left { a = a.max(f.x1) } else { b = b.min(f.x0) }
        }
        (a, b.max(a))
    }

    /// The next height where there is more room.
    pub fn below(&self, y: f32, h: f32, x0: f32, x1: f32) -> Option<f32> {
        let beside = |f: &&Float| f.y0 < y + h.max(0.01) && f.y1 > y + 0.01 && f.x1 > x0 && f.x0 < x1;
        self.list.iter().filter(beside).map(|f| f.y1).min_by(f32::total_cmp)
    }

    fn end(&self, left: bool, right: bool) -> f32 {
        self.list.iter().filter(|f| if f.left { left } else { right }).map(|f| f.y1).fold(f32::NEG_INFINITY, f32::max)
    }

    /// Finds a place for a float no higher than the ones before it.
    #[allow(clippy::too_many_arguments)]
    pub fn place(&mut self, left: bool, w: f32, h: f32, y: f32, x0: f32, x1: f32, least: f32) -> (f32, f32) {
        let mut y = self.list.iter().map(|f| f.y0).fold(y.max(least), f32::max);
        let x = loop {
            let (a, b) = self.edges(y, h, x0, x1);
            if w <= b - a + 0.02 {
                break if left { a } else { b - w };
            }
            match self.below(y, h, x0, x1) {
                Some(n) if n > y => y = n,
                _ => break if left { a } else { (b - w).max(a.min(b - w)) },
            }
        };
        self.list.push(Float { left, x0: x, x1: x + w, y0: y, y1: y + h });
        (x, y)
    }

    fn bottom(&self) -> f32 {
        if self.past > 0.0 { self.end(true, true).max(self.past) } else { self.end(true, true) }
    }

    /// What comes is on another page, with no floats beside it.
    fn forget(&mut self) {
        self.past = self.bottom().max(0.0);
        self.list.clear();
    }

    fn is_empty(&self) -> bool {
        self.list.is_empty()
    }
}

/// The room that a box is laid out in.
#[derive(Clone, Copy, Debug, Default)]
pub struct Space {
    /// Of the block around, for percentages and for what fills it.
    pub w: f32,
    pub h: Option<f32>,
    /// What the box is to be, with its border.
    pub fix_w: Option<f32>,
    pub fix_h: Option<f32>,
    /// It is only as wide as it needs to be.
    pub shrink: bool,
    /// The height given counts for percentages in it.
    pub firm: bool,
    /// It is one that a style says, not that of what is beside it: the box
    /// does not grow over it.
    pub said: bool,
}

impl Space {
    pub fn of(w: f32, h: Option<f32>) -> Space {
        Space { w, h, ..Space::default() }
    }
}

type Key = (*const Node, [u32; 4], [bool; 2]);

pub struct Engine<'n> {
    pub fonts: &'n Fonts<'n>,
    /// Nodes that wait to be placed.
    nodes: Vec<&'n Node>,
    done: HashMap<Key, Rc<Frag>>,
    contents: HashMap<*const Node, Rc<Content<'n>>>,
    widths: HashMap<*const Node, (f32, f32)>,
    /// See [`Engine::leading`]: for a box and the width around it.
    leads: HashMap<(*const Node, u32), (Margin, bool)>,
    pub page: (f32, f32),
    /// What boxes are placed in that stand on the sheet itself.
    pub sheet: (f32, f32),
    pub depth: u32,
    /// Lines without text are only as high as what is in them.
    pub quirks: bool,
    pub tables: HashMap<*const Node, Rc<super::table::Grid<'n>>>,
    /// How wide the sheets of a name are, and the name where it is.
    pub leaves: Option<&'n dyn Fn(&Rc<str>) -> f32>,
    pub leaf: Rc<str>,
    /// The name that the box around has said.
    used: Rc<str>,
    /// Boxes go on pages: where these end for sure, there are no floats
    /// from before.
    pub paged: bool,
    /// The height of the first page, and how much wider it is than others.
    pub first: Option<(f32, f32)>,
}

/// The flow in a block.
struct Flowed {
    kids: Vec<Kid>,
    height: f32,
    end: Margin,
    through: bool,
    baselines: (Option<f32>, Option<f32>),
    waiting: Vec<(f32, f32, usize)>,
}

pub fn sum(a: &[f32; 4]) -> (f32, f32) {
    (a[1] + a[3], a[0] + a[2])
}

impl<'n> Engine<'n> {
    pub fn new(fonts: &'n Fonts<'n>, page: (f32, f32)) -> Engine<'n> {
        Engine { fonts, nodes: Vec::new(), done: HashMap::new(), contents: HashMap::new(), widths: HashMap::new(), leads: HashMap::new(), page, sheet: page, depth: 0, quirks: false, tables: HashMap::new(), leaves: None, leaf: "".into(), used: "".into(), paged: false, first: None }
    }

    /// The whole page as one long box, and what is fixed to each sheet.
    pub fn run(&mut self, root: &'n Node) -> (Rc<Frag>, Vec<Kid>) {
        let w = self.page.0;
        let m = self.margins(root, w);
        let mut floats = Floats::default();
        let mut top = Margin::default();
        self.leading(root, w, &mut top);
        let at = (m[3], top.sum());
        let h = Some(self.sheet.1);
        let f = if self.is_root(root) { self.layout(root, Space::of(w, h)) } else { self.block(root, Space::of(w, h), &mut floats, at) };
        let own = f.h + at.1 + m[2];
        let mut style = Style::root().child();
        style.own.display = Display::Block;
        let mut page = Frag::new(w, own.max(floats.bottom()).max(0.0), Rc::new(style), What::Box);
        let mut fixed = Vec::new();
        let mut waiting: VecDeque<_> = f.waiting.iter().map(|p| (p.0 + at.0, p.1 + at.1, p.2)).collect();
        page.kids.push(Kid { x: at.0, y: at.1, frag: f });
        while let Some((x, y, i)) = waiting.pop_front() {
            let n = self.nodes[i];
            let still = n.style.own.position == Position::Fixed;
            // The sheet is the base of both, the first one for what is
            // not fixed.
            let k = self.settle(n, (x, y), self.sheet, page.kids[0].frag.style.text.rtl);
            // What waits in it finds its place there, too.
            waiting.extend(k.frag.waiting.iter().map(|w| (w.0 + k.x, w.1 + k.y, w.2)));
            if still {
                fixed.push(k);
            } else {
                page.kids.push(k);
            }
        }
        (Rc::new(page), fixed)
    }

    /// Lets a box wait for its place.
    pub fn wait(&mut self, n: &'n Node) -> usize {
        self.nodes.push(n);
        self.nodes.len() - 1
    }

    pub fn margins(&self, n: &Node, base: f32) -> [f32; 4] {
        std::array::from_fn(|i| if let Size::Len(l) = &n.style.own.margin[i] { l.of(base) } else { 0.0 })
    }

    /// Border and padding.
    pub fn frame(&self, n: &Node, base: f32) -> [f32; 4] {
        let o = &n.style.own;
        std::array::from_fn(|i| o.border[i] + o.padding[i].of(base).max(0.0))
    }

    /// Whether what is in a box keeps its margins and floats in.
    pub fn is_root(&self, n: &Node) -> bool {
        let o = &n.style.own;
        !matches!(o.display, Display::Block | Display::ListItem) || o.hidden || n.is_out() || o.columns.is_some() || o.column_width.is_some() || o.span_all || !matches!(n.kind, Kind::Box) || n.style.text.vertical || n.kids.first().is_some_and(|k| matches!(k.kind, Kind::Legend))
    }

    /// The least that a float or block is to be below others.
    pub fn clearance(&self, n: &Node, floats: &Floats) -> f32 {
        let (l, r) = n.style.own.clear;
        if l || r { floats.end(l, r) } else { f32::NEG_INFINITY }
    }

    // --- Widths -----------------------------------------------------------

    /// The size that a length says for the box with its border.
    fn size(&self, n: &Node, s: &Size, base: Option<f32>, frame: f32) -> Option<f32> {
        match s {
            Size::Len(l) => {
                if l.has_pct() && base.is_none() {
                    return None;
                }
                let v = l.of(base.unwrap_or(0.0)).max(0.0);
                Some(if n.style.own.border_box { v.max(frame) } else { v + frame })
            }
            _ => None,
        }
    }

    /// The same for any kind of width.
    fn width_of(&mut self, n: &'n Node, s: &Size, w: f32, frame: f32) -> Option<f32> {
        match s {
            Size::Auto => None,
            Size::Len(_) => self.size(n, s, Some(w), frame),
            Size::Min => Some(self.inner_widths(n).0),
            Size::Max => Some(self.inner_widths(n).1),
            Size::Fit(l) => {
                let (a, b) = self.inner_widths(n);
                let m = self.margins(n, w);
                let room = l.as_ref().map_or(w - m[1] - m[3], |l| l.of(w));
                Some(room.max(a).min(b))
            }
        }
    }

    /// Keeps a width within the least and the greatest.
    pub fn bound_width(&mut self, n: &'n Node, v: f32, w: f32, frame: f32) -> f32 {
        let o = &n.style.own;
        let max = self.width_of(n, &o.max_width, w, frame).unwrap_or(f32::INFINITY);
        let min = self.width_of(n, &o.min_width, w, frame).unwrap_or(0.0);
        v.min(max).max(min).max(frame)
    }

    pub fn bound_height(&self, n: &Node, v: f32, h: Option<f32>, frame: f32) -> f32 {
        let o = &n.style.own;
        let max = self.size(n, &o.max_height, h, frame).unwrap_or(f32::INFINITY);
        let min = self.size(n, &o.min_height, h, frame).unwrap_or(0.0);
        v.min(max).max(min).max(frame)
    }

    /// The height that is said of a box, if it is.
    pub fn said_height(&self, n: &Node, h: Option<f32>, frame: f32) -> Option<f32> {
        self.size(n, &n.style.own.height, h, frame)
    }

    /// How wide a box with its border is in a space.
    pub fn width(&mut self, n: &'n Node, s: &Space) -> f32 {
        if let Some(w) = s.fix_w {
            return w;
        }
        let m = self.margins(n, s.w);
        let frame = sum(&self.frame(n, s.w)).0;
        if matches!(n.kind, Kind::Picture(_) | Kind::Check(..) | Kind::Dot(_)) {
            return self.replaced(n, s.w, s.h).0 + frame;
        }
        let o = &n.style.own;
        let v = match self.width_of(n, &o.width, s.w, frame) {
            Some(v) => v,
            None => {
                let room = (s.w - m[1] - m[3]).max(frame);
                let ratio = o.ratio.and_then(|r| {
                    let h = self.said_height(n, s.h, sum(&self.frame(n, s.w)).1)?;
                    Some(if o.border_box { h * r } else { (h - sum(&self.frame(n, s.w)).1) * r + frame })
                });
                match ratio {
                    Some(v) => v,
                    None if s.shrink || matches!(o.display, Display::Table | Display::InlineTable) => {
                        let (a, b) = self.inner_widths(n);
                        b.min(room).max(a)
                    }
                    None => room,
                }
            }
        };
        self.bound_width(n, v, s.w, frame)
    }

    /// The least and the greatest width of a box with its margins.
    pub fn outer_widths(&mut self, n: &'n Node) -> (f32, f32) {
        let (a, b) = self.inner_widths(n);
        let m: f32 = [1, 3].iter().map(|&i| if let Size::Len(Len::Px(v)) = &n.style.own.margin[i] { *v } else { 0.0 }).sum();
        ((a + m).max(0.0), (b + m).max(0.0))
    }

    /// The same without margins.
    pub fn inner_widths(&mut self, n: &'n Node) -> (f32, f32) {
        if let Some(w) = self.widths.get(&(n as *const Node)) {
            return *w;
        }
        if self.depth > DEEP {
            return (0.0, 0.0);
        }
        self.depth += 1;
        let o = &n.style.own;
        let frame: f32 = [1, 3].iter().map(|&i| o.border[i] + if let Len::Px(p) = &o.padding[i] { *p } else { 0.0 }).sum();
        let fixed = |s: &Size| match s {
            Size::Len(l) if !l.has_pct() => Some(if o.border_box { l.of(0.0).max(frame) } else { l.of(0.0) + frame }),
            _ => None,
        };
        let v = if matches!(n.kind, Kind::Picture(_) | Kind::Check(..) | Kind::Dot(_)) {
            let w = self.replaced(n, 0.0, None).0 + frame;
            // Those in parts of the width can become small.
            let part = matches!(&o.width, Size::Len(l) if l.has_pct()) || matches!(&o.max_width, Size::Len(l) if l.has_pct());
            if part {
                let natural = if let Kind::Picture(Some(p)) = &n.kind { p.w.unwrap_or(300.0) } else { 0.0 };
                (0.0, natural + frame)
            } else {
                (w, w)
            }
        } else if let Some(w) = fixed(&o.width) {
            (w, w)
        } else {
            let (a, b) = self.content_widths(n);
            let v = (a + frame, b + frame);
            match o.width {
                Size::Min => (v.0, v.0),
                Size::Max => (v.1, v.1),
                _ => v,
            }
        };
        let max = fixed(&o.max_width).unwrap_or(f32::INFINITY);
        let min = fixed(&o.min_width).unwrap_or(0.0);
        let v = (v.0.min(max).max(min), v.1.min(max).max(min));
        self.depth -= 1;
        self.widths.insert(n, v);
        v
    }

    fn content_widths(&mut self, n: &'n Node) -> (f32, f32) {
        let o = &n.style.own;
        if n.style.text.vertical {
            let f = self.upright(n);
            return (f.h, f.h);
        }
        match o.display {
            Display::Flex | Display::InlineFlex => return self.flex_widths(n),
            Display::Grid | Display::InlineGrid => return self.grid_widths(n),
            Display::Table | Display::InlineTable => return self.table_widths(n),
            Display::Ruby => return self.ruby_widths(n),
            _ => {}
        }
        if Self::is_text(n) {
            return self.content(n).widths(self);
        }
        let (mut min, mut max, mut floats) = (0f32, 0f32, 0f32);
        for k in n.kids.iter().filter(|k| !k.is_placed() && !matches!(k.kind, Kind::Marker)) {
            let (a, b) = self.outer_widths(k);
            min = min.max(a);
            if k.style.own.float != Side::None {
                floats += b;
            } else {
                max = max.max(b);
                if k.style.own.clear != (false, false) {
                    max = max.max(floats);
                    floats = 0.0;
                }
            }
        }
        let max = max.max(floats);
        if let Some(c) = o.columns {
            let gap = self.column_gap(n, 0.0);
            let c = c as f32;
            return (min, max * c + gap * (c - 1.0));
        }
        (min, max.max(min))
    }

    /// Whether lines of text are what is in a box.
    pub fn is_text(n: &Node) -> bool {
        n.kids.iter().any(|k| !k.is_block() && !k.is_out() && !matches!(k.kind, Kind::Marker))
    }

    pub fn content(&mut self, n: &'n Node) -> Rc<Content<'n>> {
        if let Some(c) = self.contents.get(&(n as *const Node)) {
            return c.clone();
        }
        let c = Rc::new(Content::new(self.fonts, &n.kids, &n.style));
        self.contents.insert(n, c.clone());
        c
    }

    /// The size of the content of a picture.
    pub fn replaced(&mut self, n: &'n Node, w: f32, h: Option<f32>) -> (f32, f32) {
        let o = &n.style.own;
        let frame = self.frame(n, w);
        let (fw, fh) = sum(&frame);
        let inner = |v: Option<f32>, f: f32| v.map(|v| (v - f).max(0.0));
        let (natural_w, natural_h, ratio) = match &n.kind {
            Kind::Picture(Some(p)) => (p.w, p.h, p.ratio),
            Kind::Check(..) => (Some(13.0), Some(13.0), Some(1.0)),
            Kind::Dot(_) => (Some(5.0), Some(5.0), Some(1.0)),
            Kind::Picture(None) if o.width != Size::Auto && o.height != Size::Auto => (None, None, None),
            _ => (Some(0.0), Some(0.0), None),
        };
        let ratio = o.ratio.or(ratio);
        let said_w = match &o.width {
            Size::Len(_) => inner(self.size(n, &o.width, Some(w), fw), fw),
            _ => None,
        };
        let said_h = inner(self.size(n, &o.height, h, fh), fh);
        let max_w = inner(self.size(n, &o.max_width, Some(w).filter(|w| *w > 0.0), fw), fw).unwrap_or(f32::INFINITY);
        let min_w = inner(self.size(n, &o.min_width, Some(w), fw), fw).unwrap_or(0.0);
        let max_h = inner(self.size(n, &o.max_height, h, fh), fh).unwrap_or(f32::INFINITY);
        let min_h = inner(self.size(n, &o.min_height, h, fh), fh).unwrap_or(0.0);
        match (said_w, said_h) {
            (Some(a), Some(b)) => (a.min(max_w).max(min_w), b.min(max_h).max(min_h)),
            (Some(a), None) => {
                let a = a.min(max_w).max(min_w);
                let b = ratio.map(|r| a / r).or(natural_h).unwrap_or(150.0);
                (a, b.min(max_h).max(min_h))
            }
            (None, Some(b)) => {
                let b = b.min(max_h).max(min_h);
                let a = ratio.map(|r| b * r).or(natural_w).unwrap_or(300.0);
                (a.min(max_w).max(min_w), b)
            }
            (None, None) => {
                let (mut a, mut b) = match (natural_w, natural_h, ratio) {
                    (Some(a), Some(b), _) => (a, o.ratio.map_or(b, |r| a / r)),
                    (Some(a), _, Some(r)) => (a, a / r),
                    (_, Some(b), Some(r)) => (b * r, b),
                    // A drawing without a size fills what it is in.
                    (None, None, Some(r)) => {
                        let a = if w > 0.0 { w - fw } else { 300.0 };
                        (a, a / r)
                    }
                    (a, b, _) => (a.unwrap_or(300.0), b.unwrap_or(150.0)),
                };
                // Both bounds, keeping the ratio.
                if let Some(r) = ratio.filter(|r| *r > 0.0) {
                    if a > max_w {
                        (a, b) = (max_w, max_w / r);
                    }
                    if b > max_h {
                        (a, b) = (max_h * r, max_h);
                    }
                    if a < min_w {
                        (a, b) = (min_w, (min_w / r).min(max_h));
                    }
                    if b < min_h {
                        (a, b) = ((min_h * r).min(max_w), min_h);
                    }
                }
                (a.min(max_w).max(min_w), b.min(max_h).max(min_h))
            }
        }
    }

    // --- Boxes by themselves ----------------------------------------------

    /// Lays out a box that keeps its margins and floats in.
    pub fn layout(&mut self, n: &'n Node, s: Space) -> Rc<Frag> {
        let bits = |v: Option<f32>| v.map_or(u32::MAX, f32::to_bits);
        let key = (n as *const Node, [s.w.to_bits(), bits(s.h), bits(s.fix_w), bits(s.fix_h)], [s.shrink | s.firm, s.said]);
        if let Some(f) = self.done.get(&key) {
            return f.clone();
        }
        if self.depth > DEEP {
            return Rc::new(Frag::new(0.0, 0.0, n.style.clone(), What::Box));
        }
        self.depth += 1;
        let f = self.layout_new(n, s);
        self.depth -= 1;
        self.done.insert(key, f.clone());
        f
    }

    fn layout_new(&mut self, n: &'n Node, s: Space) -> Rc<Frag> {
        crate::util::stop::check();
        let o = &n.style.own;
        let frame = self.frame(n, s.w);
        let (fw, fh) = sum(&frame);
        if matches!(n.kind, Kind::Picture(_) | Kind::Check(..) | Kind::Dot(_)) {
            let (mut w, mut h) = self.replaced(n, s.w, s.h);
            (w, h) = (s.fix_w.map_or(w, |v| (v - fw).max(0.0)), s.fix_h.map_or(h, |v| (v - fh).max(0.0)));
            if let (Some(v), None, Size::Auto, Some(r)) = (s.fix_w, s.fix_h, &o.height, o.ratio.or(if let Kind::Picture(Some(p)) = &n.kind { p.ratio } else { None })) {
                h = self.bound_height(n, (v - fw) / r + fh, s.h, fh) - fh;
            }
            let what = match &n.kind {
                Kind::Picture(p) => What::Picture(p.clone(), [frame[3], frame[0], w, h]),
                Kind::Check(a, b) => What::Check(*a, *b),
                Kind::Dot(d) => What::Dot(*d),
                _ => What::Box,
            };
            let mut f = Frag::new(w + fw, h + fh, n.style.clone(), what);
            if let Kind::Picture(Some(p)) = &n.kind {
                if p.depth > 0.0 {
                    let k = h / p.h.unwrap_or(h).max(0.01);
                    f.baselines = (Some(f.h - p.depth * k), Some(f.h - p.depth * k));
                }
            }
            if matches!(n.kind, Kind::Check(..)) {
                f.baselines = (Some(f.h), Some(f.h));
            }
            f.frame = frame;
            f.names = n.names.clone();
            return Rc::new(f);
        }
        let width = self.width(n, &s);
        if n.style.text.vertical {
            let inner = self.upright(n);
            let mut f = Frag::new(s.fix_w.unwrap_or(inner.h + fw).max(width.min(inner.h + fw)), s.fix_h.or(self.said_height(n, s.h, fh)).unwrap_or(inner.w + fh), n.style.clone(), What::Box);
            f.frame = frame;
            f.kids.push(Kid { x: frame[3], y: frame[0], frag: Rc::new(Frag::new(inner.h, inner.w, Rc::new(n.style.child()), What::Turned(inner))) });
            return Rc::new(f);
        }
        let inner = (width - fw).max(0.0);
        // The height, when it does not come from what is in it.
        let said = s.fix_h.or_else(|| self.said_height(n, s.h, fh).map(|v| self.bound_height(n, v, s.h, fh))).or_else(|| {
            let r = o.ratio?;
            let v = if o.border_box { width / r } else { inner / r + fh };
            Some(self.bound_height(n, v, s.h, fh))
        });
        let room = said.map(|v| (v - fh).max(0.0));
        let mut f = match o.display {
            Display::Flex | Display::InlineFlex => self.flex(n, inner, room, s.said || s.fix_h.is_none()),
            Display::Grid | Display::InlineGrid => self.grid(n, inner, room),
            Display::Table | Display::InlineTable => {
                let f = self.table(n, width, said, s);
                return Rc::new(self.finish(n, f, frame, s));
            }
            Display::Ruby => self.ruby(n),
            _ if o.columns.is_some() || o.column_width.is_some() => self.columns(n, inner, room),
            _ if n.kids.first().is_some_and(|k| matches!(k.kind, Kind::Legend)) => return self.fields(n, width, said, s),
            _ => {
                let mut floats = Floats::default();
                let fl = self.flow(n, inner, room, &mut floats, (0.0, 0.0), false);
                let h = (fl.height + fl.end.sum().max(0.0)).max(floats.bottom()).max(0.0);
                let mut f = Frag::new(inner, h, n.style.clone(), What::Box);
                (f.kids, f.baselines, f.waiting) = (fl.kids, fl.baselines, fl.waiting);
                f
            }
        };
        let content = f.h;
        // From the content to the whole box.
        f.kids.iter_mut().for_each(|k| (k.x, k.y) = (k.x + frame[3], k.y + frame[0]));
        f.waiting.iter_mut().for_each(|w| (w.0, w.1) = (w.0 + frame[3], w.1 + frame[0]));
        let up = |b: Option<f32>| b.map(|b| b + frame[0]);
        f.baselines = (up(f.baselines.0), up(f.baselines.1));
        f.w = width;
        f.h = said.unwrap_or_else(|| self.bound_height(n, content + fh, s.h, fh));
        if o.display == Display::Cell && s.fix_h.is_none() {
            f.spare = (f.h - content - fh).max(0.0);
        }
        f.tall = match o.display {
            Display::Cell => Tall::Fit,
            _ if said.is_some() && (s.fix_h.is_none() || s.said) => Tall::Said,
            _ => Tall::of(f.h, content + fh),
        };
        if o.hidden && !o.only_cut {
            // The bottom edge is what stands on the line.
            f.baselines.1 = None;
        }
        Rc::new(self.finish(n, f, frame, s))
    }

    /// A group of fields with its title in the border.
    fn fields(&mut self, n: &'n Node, width: f32, said: Option<f32>, s: Space) -> Rc<Frag> {
        let frame = self.frame(n, s.w);
        let o = &n.style.own;
        let inner = (width - sum(&frame).0).max(0.0);
        let title = &n.kids[0].kids[0];
        let l = self.layout(title, Space { w: inner, shrink: true, ..Space::default() });
        let m = self.margins(title, inner);
        let top = l.h.max(o.border[0]);
        let pad = frame[0] - o.border[0];
        let mut floats = Floats::default();
        let fl = self.part(n, 1, n.kids.len(), inner, &mut floats);
        let h = (fl.height + fl.end.sum().max(0.0)).max(floats.bottom()).max(0.0);
        let mut f = Frag::new(width, said.unwrap_or(top + pad + h + frame[2]), n.style.clone(), What::Box);
        let free = inner - l.w - m[1] - m[3];
        let x = frame[3] + m[3] + match title.style.text.align {
            Align::Center => free / 2.0,
            Align::Right | Align::End => free,
            _ => 0.0,
        }.max(0.0);
        f.legend = Some(crate::geom::Rect::new(x, 0.0, x + l.w, l.h));
        let up = |b: Option<f32>| b.map(|b| b + top + pad);
        f.baselines = (up(fl.baselines.0), up(fl.baselines.1));
        f.waiting = fl.waiting.iter().map(|w| (w.0 + frame[3], w.1 + top + pad, w.2)).collect();
        f.kids.push(Kid { x, y: ((o.border[0] - l.h) / 2.0).max(0.0), frag: l });
        f.kids.extend(fl.kids.into_iter().map(|k| Kid { x: k.x + frame[3], y: k.y + top + pad, frag: k.frag }));
        Rc::new(self.finish(n, f, frame, s))
    }

    /// The last of a box: its names, and what is placed in it.
    fn finish(&mut self, n: &'n Node, mut f: Frag, frame: [f32; 4], _s: Space) -> Frag {
        f.frame = frame;
        f.names.extend(n.names.iter().cloned());
        f.heading = n.heading.clone();
        self.place(n, &mut f);
        f
    }

    /// Places what waits for this box, when it is the base of it.
    pub fn place(&mut self, n: &'n Node, f: &mut Frag) {
        let o = &n.style.own;
        let turned = !o.steps.is_empty() || o.own_steps.iter().any(|s| s.is_some()) || !o.filters.is_empty();
        if o.position == Position::Static && !turned || f.waiting.is_empty() {
            return;
        }
        let b = o.border;
        let mut i = 0;
        while i < f.waiting.len() {
            let (x, y, k) = f.waiting[i];
            let node = self.nodes[k];
            if node.style.own.position == Position::Fixed && !turned {
                i += 1;
                continue;
            }
            f.waiting.remove(i);
            let base = ((f.w - b[1] - b[3]).max(0.0), (f.h - b[0] - b[2]).max(0.0));
            let mut kid = self.settle(node, (x - b[3], y - b[0]), base, n.style.text.rtl);
            kid.x += b[3];
            kid.y += b[0];
            // Fixed ones in it go on waiting.
            f.waiting.extend(kid.frag.waiting.iter().map(|w| (w.0 + kid.x, w.1 + kid.y, w.2)));
            f.kids.push(kid);
        }
    }

    /// Lays out a placed box over its base.
    fn settle(&mut self, n: &'n Node, still: (f32, f32), (w, h): (f32, f32), rtl: bool) -> Kid {
        let o = &n.style.own;
        let m = self.margins(n, w);
        let get = |i: usize, base: f32| if let Size::Len(l) = &o.inset[i] { Some(l.of(base)) } else { None };
        let (t, r, b, l) = (get(0, h), get(1, w), get(2, h), get(3, w));
        let auto = |i: usize| o.margin[i] == Size::Auto;
        let mut s = Space { w, h: Some(h), shrink: true, ..Space::default() };
        let own = matches!(n.kind, Kind::Picture(_) | Kind::Check(..) | Kind::Dot(_));
        if let (Some(l), Some(r), Size::Auto, false) = (l, r, &o.width, own) {
            let v = (w - l - r - m[1] - m[3]).max(0.0);
            let frame = sum(&self.frame(n, w)).0;
            s.fix_w = Some(self.bound_width(n, v, w, frame));
        } else if o.width == Size::Auto && !own {
            // As wide as it needs to be, in the room from where it is.
            let from = l.or(r).unwrap_or(if rtl { 0.0 } else { still.0.max(0.0) });
            let (a, c) = self.inner_widths(n);
            let frame = sum(&self.frame(n, w)).0;
            let v = c.min((w - from - m[1] - m[3]).max(0.0)).max(a);
            s.fix_w = Some(self.bound_width(n, v, w, frame));
        }
        if let (Some(t), Some(b), Size::Auto, false) = (t, b, &o.height, own) {
            let frame = sum(&self.frame(n, w)).1;
            let v = (h - t - b - m[0] - m[2]).max(0.0);
            s.fix_h = Some(self.bound_height(n, v, Some(h), frame));
            (s.firm, s.said) = (true, true);
        }
        let f = self.layout(n, s);
        let x = match (l, r) {
            (Some(l), Some(r)) => {
                let free = w - l - r - f.w;
                match (auto(3), auto(1)) {
                    (true, true) => l + free.max(0.0) / 2.0,
                    (true, false) => l + free - m[1],
                    _ if rtl && !auto(1) && o.width != Size::Auto && !auto(3) => l + free - m[1],
                    _ => l + m[3],
                }
            }
            (Some(l), None) => l + m[3],
            (None, Some(r)) => w - r - m[1] - f.w,
            _ => if rtl { still.0 - f.w + m[3] } else { still.0 + m[3] },
        };
        let y = match (t, b) {
            (Some(t), Some(b)) => {
                let free = h - t - b - f.h;
                match (auto(0), auto(2)) {
                    (true, true) => t + free.max(0.0) / 2.0,
                    (true, false) => t + free - m[2],
                    _ => t + m[0],
                }
            }
            (Some(t), None) => t + m[0],
            (None, Some(b)) => h - b - m[2] - f.h,
            _ => still.1 + m[0],
        };
        Kid { x, y, frag: f }
    }

    /// A box with lines from top to bottom, as it is before it is turned.
    fn upright(&mut self, n: &'n Node) -> Rc<Frag> {
        let o = &n.style.own;
        let long = match &o.height {
            Size::Len(l) if !l.has_pct() => Some(l.of(0.0)),
            _ => None,
        };
        let t = Rc::new(Content::new(self.fonts, &n.kids, &n.style));
        let w = long.unwrap_or_else(|| t.widths(self).1.min(self.page.1));
        let mut floats = Floats::default();
        let l = if Self::is_text(n) {
            let l = self.lines(&t, w, None, &mut floats, (0.0, 0.0), None);
            (l.kids, l.height)
        } else {
            let f = self.flow(n, w, None, &mut floats, (0.0, 0.0), false);
            (f.kids, f.height)
        };
        let mut f = Frag::new(w, l.1, n.style.clone(), What::Line);
        f.kids = l.0;
        Rc::new(f)
    }

    // --- What lines ask for -----------------------------------------------

    pub fn layout_float(&mut self, n: &'n Node, w: f32) -> Rc<Frag> {
        self.layout(n, Space { w, shrink: true, ..Space::default() })
    }

    pub fn layout_atom(&mut self, n: &'n Node, w: f32, h: Option<f32>) -> Rc<Frag> {
        self.layout(n, Space { w, h, shrink: true, ..Space::default() })
    }

    /// A block within a line.
    pub fn layout_inner(&mut self, n: &'n Node, w: f32, h: Option<f32>) -> Rc<Frag> {
        self.layout(n, Space::of(w, h))
    }

    pub fn layout_marker(&mut self, n: &'n Node) -> Rc<Frag> {
        self.layout(n, Space { w: 1e5, shrink: true, ..Space::default() })
    }

    /// Text with its reading over it.
    fn ruby_parts(n: &'n Node) -> Vec<(&'n Node, bool)> {
        n.kids.iter().filter(|k| !k.is_blank()).map(|k| (k, k.style.own.display == Display::RubyText)).collect()
    }

    fn ruby_widths(&mut self, n: &'n Node) -> (f32, f32) {
        let f = self.ruby(n);
        (f.w, f.w)
    }

    fn ruby(&mut self, n: &'n Node) -> Frag {
        let parts = Self::ruby_parts(n);
        let mut f = Frag::new(0.0, 0.0, n.style.clone(), What::Box);
        // Each reading is for what comes before it.
        let mut groups: Vec<(Vec<&'n Node>, Option<&'n Node>)> = vec![(Vec::new(), None)];
        for (k, reading) in parts {
            if reading {
                groups.last_mut().unwrap().1 = Some(k);
                groups.push((Vec::new(), None));
            } else {
                groups.last_mut().unwrap().0.push(k);
            }
        }
        let mut made = Vec::new();
        for (base, reading) in groups.into_iter().filter(|g| !g.0.is_empty() || g.1.is_some()) {
            let line = |e: &mut Self, kids: &'n [Node], style: &Rc<Style>| {
                let t = Content::new(e.fonts, kids, style);
                let w = t.widths(e).1 + 0.01;
                let mut fl = Floats::default();
                let l = e.lines(&t, w, None, &mut fl, (0.0, 0.0), None);
                (w, l)
            };
            let b: Vec<_> = base.iter().map(|k| line(self, std::slice::from_ref(*k), &n.style)).collect();
            let r = reading.map(|k| line(self, &k.kids, &k.style));
            made.push((b, r));
        }
        // Readings use the room that lines leave over their letters.
        let top = 0.0;
        let mut x = 0.0;
        for (b, r) in made {
            let wide: f32 = b.iter().map(|b| b.0).sum();
            let w = wide.max(r.as_ref().map_or(0.0, |r| r.0));
            let mut at = x + (w - wide) / 2.0;
            for (bw, l) in b {
                f.baselines = (f.baselines.0.or(l.first.map(|v| v + top)), l.last.map(|v| v + top).or(f.baselines.1));
                f.h = f.h.max(top + l.height);
                f.kids.extend(l.kids.into_iter().map(|k| Kid { x: k.x + at, y: k.y + top, frag: k.frag }));
                at += bw;
            }
            if let Some((rw, l)) = r {
                let letter = f.baselines.0.unwrap_or(0.0) - n.style.text.font.size * 0.88;
                f.kids.extend(l.kids.into_iter().map(|k| Kid { x: k.x + x + (w - rw) / 2.0, y: k.y + letter - l.height, frag: k.frag }));
            }
            x += w;
        }
        f.w = x;
        f
    }

    // --- Blocks one under the other ---------------------------------------

    /// The margins that meet at the start of a box; whether nothing in it
    /// keeps them apart.
    fn leading(&mut self, n: &'n Node, w: f32, m: &mut Margin) -> bool {
        let key = (n as *const Node, w.to_bits());
        let (own, through) = match self.leads.get(&key) {
            Some(l) => *l,
            None => {
                let mut own = Margin::default();
                let through = self.leading_of(n, w, &mut own);
                self.leads.insert(key, (own, through));
                (own, through)
            }
        };
        m.join(own);
        through
    }

    fn leading_of(&mut self, n: &'n Node, w: f32, m: &mut Margin) -> bool {
        let own = self.margins(n, w);
        m.add(own[0]);
        let frame = self.frame(n, w);
        let o = &n.style.own;
        if frame[0] > 0.0 || self.is_root(n) {
            return false;
        }
        let set = |s: &Size| matches!(s, Size::Len(l) if l.of(1.0) > 0.0);
        if Self::is_text(n) {
            return self.content(n).is_empty() && frame[2] == 0.0 && !set(&o.height) && !set(&o.min_height);
        }
        let inner = (w - own[1] - own[3] - frame[1] - frame[3]).max(0.0);
        for k in &n.kids {
            if k.is_out() || matches!(k.kind, Kind::Marker) {
                continue;
            }
            let mut km = *m;
            if !self.leading(k, inner, &mut km) {
                *m = km;
                return false;
            }
            // It has no height, and its other margin meets them, too.
            km.add(self.margins(k, inner)[2]);
            *m = km;
        }
        frame[2] == 0.0 && !set(&o.height) && !set(&o.min_height)
    }

    /// Lays out what is in a block, in the space of its floats, where the
    /// content starts at `at`. `meets` says that the margin at its start
    /// is one with that of the block around.
    fn flow(&mut self, n: &'n Node, w: f32, h: Option<f32>, floats: &mut Floats, at: (f32, f32), meets: bool) -> Flowed {
        let mut out = Flowed { kids: Vec::new(), height: 0.0, end: Margin::default(), through: true, baselines: (None, None), waiting: Vec::new() };
        if Self::is_text(n) {
            let t = self.content(n);
            let l = self.lines(&t, w, h, floats, at, n.style.own.clamp);
            out.through = t.is_empty();
            (out.kids, out.height, out.baselines) = (l.kids, l.height, (l.first, l.last));
            for (x, y, k) in l.placed {
                let i = self.wait(k);
                out.waiting.push((x, y, i));
            }
            self.gather(&mut out);
            return out;
        }
        self.flow_of(n, &n.kids, w, h, floats, at, meets)
    }

    /// The same for some of the boxes in a block.
    #[allow(clippy::too_many_arguments)]
    fn flow_of(&mut self, n: &'n Node, kids: &'n [Node], w: f32, h: Option<f32>, floats: &mut Floats, at: (f32, f32), meets: bool) -> Flowed {
        let mut out = Flowed { kids: Vec::new(), height: 0.0, end: Margin::default(), through: true, baselines: (None, None), waiting: Vec::new() };
        let rtl = n.style.text.rtl;
        let mut y = 0.0;
        let mut carry = Margin::default();
        // Nothing yet that keeps the margins from meeting the one outside.
        let mut first = meets;
        let mut ends = false;
        for k in kids {
            if k.is_blank() {
                continue;
            }
            if matches!(k.kind, Kind::Marker) {
                // It stands beside the first line of what comes.
                let f = self.layout_marker(k);
                let x = if rtl { w } else { -f.w };
                out.kids.push(Kid { x, y: f32::NAN, frag: f });
                continue;
            }
            let here = y + if first { 0.0 } else { carry.sum() };
            if k.is_placed() {
                let i = self.wait(k);
                out.waiting.push((if rtl { w } else { 0.0 }, here, i));
                continue;
            }
            if k.style.own.float != Side::None {
                let f = self.layout_float(k, w);
                let m = self.margins(k, w);
                let least = self.clearance(k, floats);
                let (fx, fy) = floats.place(k.style.own.float == Side::Left, f.w + m[1] + m[3], f.h + m[0] + m[2], at.1 + here, at.0, at.0 + w, least);
                let mut kid = Kid { x: fx - at.0 + m[3], y: fy - at.1 + m[0], frag: f };
                self.nudge(k, &mut kid, w, h);
                out.kids.push(kid);
                continue;
            }
            // On sheets of its own it is as wide as these.
            let (mut w, around) = (w, (self.leaf.clone(), self.used.clone()));
            let mut other = false;
            if self.paged {
                if !k.style.own.page.is_empty() {
                    self.used = k.style.own.page.clone();
                }
                let name = super::first_name(k, &self.used, 0);
                other = name != self.leaf;
                if let (true, Some(wide)) = (other, self.leaves) {
                    w += wide(&name) - wide(&self.leaf);
                }
                self.leaf = name;
            }
            let forced = |b: Break| matches!(b, Break::Page | Break::Left | Break::Right);
            let breaks = self.paged && (ends || other || forced(k.style.own.break_before));
            if breaks {
                floats.forget();
                if !out.through || !out.kids.is_empty() {
                    self.first = None;
                }
            }
            ends = other || forced(k.style.own.break_after);
            let mut m = Margin::default();
            self.leading(k, w, &mut m);
            let mut joined = carry;
            joined.join(m);
            let mut top = if first { y } else { y + joined.sum() };
            if breaks {
                // Its margin goes from the start of the page.
                top = top.max(y);
            }
            let clear = self.clearance(k, floats);
            let moved = clear > at.1 + top;
            if moved {
                top = clear - at.1;
                first = false;
            }
            let own = self.margins(k, w);
            let lay = |e: &mut Self, w: f32, floats: &mut Floats, top: &mut f32| {
                if e.is_root(k) {
                    return e.beside(k, w, h, floats, at, top, &n.style);
                }
                let f = e.block_in(k, Space::of(w, h), floats, at, *top, &n.style);
                let x = e.across(k, f.w, w, &n.style);
                (f, x)
            };
            // What is all on the first page is as wide as that.
            let mut made = None;
            if let Some((high, wider)) = self.first.filter(|f| f.1 != 0.0 && at.1 + top < f.0) {
                let old = (self.nodes.len(), floats.clone(), top);
                self.first = Some((high, 0.0));
                let new = lay(self, w + wider, floats, &mut top);
                if self.first.is_some() && at.1 + top + new.0.h <= high + 0.5 {
                    w += wider;
                    made = Some(new);
                } else {
                    self.nodes.truncate(old.0);
                    (*floats, top) = (old.1, old.2);
                }
                self.first = Some((high, wider));
            }
            let (f, x) = match made {
                Some(m) => m,
                None => lay(self, w, floats, &mut top),
            };
            let mut kid = Kid { x, y: top, frag: f.clone() };
            self.nudge(k, &mut kid, w, h);
            (self.leaf, self.used) = around;
            if f.through {
                if moved {
                    // What comes next is below the floats, too.
                    (y, carry, out.through) = (top, f.end, false);
                } else {
                    carry = joined;
                    carry.join(f.end);
                }
                out.kids.push(kid);
                continue;
            }
            out.through = false;
            first = false;
            out.baselines = (out.baselines.0.or(f.baselines.0.map(|b| b + top)), f.baselines.1.map(|b| b + top).or(out.baselines.1));
            y = top + f.h;
            carry = if self.is_root(k) {
                let mut c = Margin::default();
                c.add(own[2]);
                c
            } else {
                f.end
            };
            out.kids.push(kid);
        }
        // Marks of lists, beside the first line.
        let line = out.baselines.0;
        for k in out.kids.iter_mut().filter(|k| k.y.is_nan()) {
            let b = k.frag.baselines.0.unwrap_or(k.frag.h);
            k.y = line.map_or(0.0, |l| l - b);
            if line.is_none() {
                y = y.max(k.frag.h);
                out.through = false;
            }
        }
        out.height = y;
        out.end = carry;
        self.gather(&mut out);
        out
    }

    /// Takes over what waits in the boxes of a flow.
    fn gather(&self, out: &mut Flowed) {
        fn up(k: &Kid, out: &mut Vec<(f32, f32, usize)>) {
            out.extend(k.frag.waiting.iter().map(|w| (w.0 + k.x, w.1 + k.y, w.2)));
            if matches!(k.frag.what, What::Line) {
                for k2 in &k.frag.kids {
                    let mut v = Vec::new();
                    up(k2, &mut v);
                    out.extend(v.into_iter().map(|w| (w.0 + k.x, w.1 + k.y, w.2)));
                }
            }
        }
        let mut v = std::mem::take(&mut out.waiting);
        out.kids.iter().for_each(|k| up(k, &mut v));
        out.waiting = v;
    }

    /// The left edge of a block by its margins.
    fn across(&self, n: &Node, own: f32, w: f32, around: &Style) -> f32 {
        let rtl = around.text.rtl;
        let m = self.margins(n, w);
        let auto = |i: usize| n.style.own.margin[i] == Size::Auto;
        let free = w - own - m[1] - m[3];
        match (auto(3), auto(1)) {
            (true, true) if free > 0.0 => free / 2.0,
            (true, false) if free > 0.0 => free + m[3],
            (false, false) if around.text.align_blocks && free > 0.0 => match around.text.align {
                Align::Center => m[3] + free / 2.0,
                Align::Right => m[3] + free,
                _ => m[3],
            },
            (false, false) if rtl => w - own - m[1],
            (false, true) => m[3],
            _ => m[3],
        }
    }

    /// Moves a box from its place, when it is asked to be elsewhere.
    pub fn nudge(&self, n: &Node, k: &mut Kid, w: f32, h: Option<f32>) {
        let o = &n.style.own;
        if o.position != Position::Relative {
            return;
        }
        let get = |i: usize, base: Option<f32>| if let Size::Len(l) = &o.inset[i] { if l.has_pct() && base.is_none() { None } else { Some(l.of(base.unwrap_or(0.0))) } } else { None };
        let (t, r, b, l) = (get(0, h), get(1, Some(w)), get(2, h), get(3, Some(w)));
        k.x += l.unwrap_or_else(|| -r.unwrap_or(0.0));
        k.y += t.unwrap_or_else(|| -b.unwrap_or(0.0));
    }

    /// A box that keeps floats out goes beside them, or below.
    #[allow(clippy::too_many_arguments)]
    fn beside(&mut self, n: &'n Node, w: f32, h: Option<f32>, floats: &mut Floats, at: (f32, f32), top: &mut f32, around: &Style) -> (Rc<Frag>, f32) {
        let s = Space::of(w, h);
        if floats.is_empty() || floats.bottom() <= at.1 + *top {
            let f = self.layout(n, s);
            let x = self.across(n, f.w, w, around);
            return (f, x);
        }
        let m = self.margins(n, w);
        loop {
            let y = at.1 + *top;
            let (a, b) = floats.edges(y, 1.0, at.0, at.0 + w);
            let room = b - a;
            let fills = n.style.own.width == Size::Auto && !matches!(n.style.own.display, Display::Table);
            let f = if fills && room < w - 0.01 {
                let frame = sum(&self.frame(n, w)).0;
                let v = (room - if a > at.0 { 0.0 } else { m[3] } - if b < at.0 + w { 0.0 } else { m[1] }).max(frame);
                let v = self.bound_width(n, v, w, frame);
                // Only if what is in it has room there.
                if self.inner_widths(n).0 > v + 0.01 && floats.below(y, 1.0, at.0, at.0 + w).is_some_and(|n| n > y) {
                    *top = floats.below(y, 1.0, at.0, at.0 + w).unwrap() - at.1;
                    continue;
                }
                self.layout(n, Space { fix_w: Some(v), ..s })
            } else {
                self.layout(n, s)
            };
            // As high as it is, there has to be room beside all floats.
            let (a, b) = floats.edges(y, f.h, at.0, at.0 + w);
            if f.w <= b - a + 0.02 || floats.below(y, f.h, at.0, at.0 + w).is_none_or(|n| n <= y) {
                let x = if b - a < w - 0.01 {
                    let x = self.across(n, f.w, b - a, around);
                    (a - at.0) + if a > at.0 { (x - m[3]).max(0.0) } else { x }
                } else {
                    self.across(n, f.w, w, around)
                };
                return (f, x);
            }
            *top = floats.below(y, f.h, at.0, at.0 + w).unwrap() - at.1;
        }
    }

    /// A block in the flow around it.
    fn block_in(&mut self, n: &'n Node, s: Space, floats: &mut Floats, at: (f32, f32), top: f32, around: &Style) -> Rc<Frag> {
        if self.depth > DEEP {
            return Rc::new(Frag::new(0.0, 0.0, n.style.clone(), What::Box));
        }
        self.depth += 1;
        let w = self.width(n, &s);
        let x = self.across(n, w, s.w, around);
        let f = self.block(n, s, floats, (at.0 + x, at.1 + top));
        self.depth -= 1;
        f
    }

    /// The box itself is at `at` in the space of the floats.
    fn block(&mut self, n: &'n Node, s: Space, floats: &mut Floats, at: (f32, f32)) -> Rc<Frag> {
        let o = &n.style.own;
        let frame = self.frame(n, s.w);
        let (fw, fh) = sum(&frame);
        let w = self.width(n, &s);
        let inner = (w - fw).max(0.0);
        let said = self.said_height(n, s.h, fh).map(|v| self.bound_height(n, v, s.h, fh));
        let room = said.map(|v| (v - fh).max(0.0));
        let mut fl = self.flow(n, inner, room, floats, (at.0 + frame[3], at.1 + frame[0]), frame[0] == 0.0);
        let own = self.margins(n, s.w);
        let mut end = Margin::default();
        // The margin at the end of the last box goes out through the end
        // of this one, if nothing is between.
        let open = frame[2] == 0.0 && said.is_none();
        let mut h = fl.height;
        let mut through = fl.through && fh == 0.0 && said.is_none();
        if open {
            end = fl.end;
        } else {
            h += fl.end.sum();
        }
        let content = h;
        h = said.unwrap_or_else(|| self.bound_height(n, h.max(0.0) + fh, s.h, fh));
        if h > 0.0 {
            through = false;
        }
        if open && h > content + fh + 0.01 {
            // A least height keeps it in.
            end = Margin::default();
        }
        end.add(own[2]);
        if through {
            end.add(own[0]);
        }
        let mut f = Frag::new(w, h, n.style.clone(), What::Box);
        f.tall = if said.is_some() { Tall::Said } else { Tall::of(h, content + fh) };
        fl.kids.iter_mut().for_each(|k| (k.x, k.y) = (k.x + frame[3], k.y + frame[0]));
        f.kids = fl.kids;
        f.waiting = fl.waiting.iter().map(|w| (w.0 + frame[3], w.1 + frame[0], w.2)).collect();
        let up = |b: Option<f32>| b.map(|b| b + frame[0]);
        f.baselines = (up(fl.baselines.0), up(fl.baselines.1));
        (f.end, f.through) = (end, through);
        let _ = o;
        Rc::new(self.finish(n, f, frame, s))
    }

    // --- Columns ----------------------------------------------------------

    fn column_gap(&self, n: &Node, w: f32) -> f32 {
        match &n.style.own.gap.1 {
            Len::Px(v) if *v == 0.0 && v.is_sign_negative() => n.style.text.font.size,
            l => l.of(w),
        }
    }

    /// Text in columns side by side.
    fn columns(&mut self, n: &'n Node, w: f32, h: Option<f32>) -> Frag {
        let o = &n.style.own;
        let gap = self.column_gap(n, w);
        let count = match (o.column_width, o.columns) {
            (Some(cw), c) => {
                let fit = ((w + gap) / (cw + gap)).floor().max(1.0);
                c.map_or(fit, |c| fit.min(c as f32))
            }
            (None, c) => c.unwrap_or(1) as f32,
        };
        let cw = ((w - gap * (count - 1.0)) / count).max(1.0);
        let mut f = Frag::new(w, 0.0, n.style.clone(), What::Box);
        // Boxes over all columns cut the flow.
        let mut y = 0.0;
        let mut from = 0;
        while from <= n.kids.len() {
            let to = n.kids[from..].iter().position(|k| k.style.own.span_all).map_or(n.kids.len(), |i| i + from);
            if to > from {
                let all = from == 0 && to == n.kids.len();
                let mut floats = Floats::default();
                let fl = if all { self.flow(n, cw, None, &mut floats, (0.0, 0.0), false) } else { self.part(n, from, to, cw, &mut floats) };
                // The margin at the end goes away with the last column.
                let fl_end = fl.end.sum().max(0.0);
                let total = fl.height.max(floats.bottom()).max(0.0);
                let mut flow = Frag::new(cw, total, Rc::new(n.style.child()), What::Line);
                (flow.kids, flow.baselines) = (fl.kids, fl.baselines);
                f.waiting.extend(fl.waiting);
                let flow = Rc::new(flow);
                let room = h.map(|h| (h - y).max(1.0));
                let (tall, placed, cuts) = super::page::balance(&flow, fl_end, count as usize, room, o.balance);
                let cols: Vec<Column> = (0..cuts)
                    .map(|i| {
                        let x = i as f32 * (cw + gap);
                        let x = if n.style.text.rtl { w - x - cw } else { x };
                        Column { x, w: cw, from: i as f32 * tall, to: (i + 1) as f32 * tall }
                    })
                    .collect();
                // The rule between them.
                let mut part = Frag::new(w, tall, Rc::new(n.style.child()), What::Columns(Rc::new(placed), cols.clone()));
                let (rw, pen, color) = o.column_rule;
                if !matches!(pen, Pen::None | Pen::Hidden) {
                    let strokes = (1..cols.len())
                        .map(|i| {
                            let x = cols[i].x - gap / 2.0;
                            Stroke { from: (x, 0.0), to: (x, tall), width: rw, pen, color: color.unwrap_or(n.style.text.color) }
                        })
                        .collect();
                    part.kids.push(Kid { x: 0.0, y: 0.0, frag: Rc::new(Frag::new(w, tall, Rc::new(n.style.child()), What::Rules(strokes))) });
                }
                f.baselines.0 = f.baselines.0.or(flow.baselines.0.map(|b| b + y));
                f.kids.push(Kid { x: 0.0, y, frag: Rc::new(part) });
                y += tall;
            }
            if to >= n.kids.len() {
                break;
            }
            let k = &n.kids[to];
            let m = self.margins(k, w);
            let g = self.layout(k, Space::of(w, None));
            f.kids.push(Kid { x: self.across(k, g.w, w, &n.style), y: y + m[0], frag: g.clone() });
            y += m[0] + g.h + m[2];
            from = to + 1;
        }
        f.h = y;
        f
    }

    /// The flow of some of the boxes in a box.
    fn part(&mut self, n: &'n Node, from: usize, to: usize, w: f32, floats: &mut Floats) -> Flowed {
        self.flow_of(n, &n.kids[from..to], w, None, floats, (0.0, 0.0), false)
    }
}
