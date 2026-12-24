//! Cuts what is laid out as one long box into pages (or columns): lines,
//! pictures and rows stay whole, and what does not fit goes on on the next
//! one.

use super::layout::{Frag, Kid, Stroke, Tall, What};
use super::style::*;
use std::cell::RefCell;
use std::rc::Rc;

/// A box at its place, counted from the start of the first page on through
/// all pages, with its height there.
pub struct Placed {
    pub frag: Rc<Frag>,
    pub x: f32,
    pub y: f32,
    pub h: f32,
    pub kids: Vec<Placed>,
    /// How far up and down what is in it reaches.
    pub top: f32,
    pub bottom: f32,
    /// And to the sides.
    pub left: f32,
    pub right: f32,
    /// The same up and down for every [`RUN`] of its children, where there
    /// are many.
    runs: Vec<(f32, f32)>,
}

const RUN: usize = 64;

impl Placed {
    /// The children that may reach into a range of heights.
    pub fn within(&self, (a, b): (f32, f32)) -> impl Iterator<Item = &Placed> {
        let many = !self.runs.is_empty();
        let runs = &self.runs;
        self.kids.chunks(RUN).enumerate().filter(move |(i, _)| !many || runs[*i].1 >= a - 0.1 && runs[*i].0 <= b + 0.1).flat_map(|c| c.1)
    }
}

/// The pages that a flow is cut into.
#[derive(Clone)]
pub struct Pages<'a> {
    /// The height of all pages, where there is no book of them.
    high: f32,
    /// Room kept at the start and the end of each page after the first,
    /// for the head and the foot of a table.
    head: f32,
    foot: f32,
    /// Columns, for which other breaks count.
    columns: bool,
    /// Boxes with other names go to other pages.
    named: bool,
    book: Option<Rc<Book<'a>>>,
}

/// Pages that each have a height of their own.
pub struct Book<'a> {
    /// The height of a page: its number, its name, and whether it is blank.
    high: &'a dyn Fn(usize, &Rc<str>, bool) -> f32,
    /// The first page is a left one.
    left: bool,
    sheets: RefCell<Vec<Sheet>>,
}

struct Sheet {
    start: f32,
    high: f32,
    name: Rc<str>,
    blank: bool,
    /// Something was put on it on purpose.
    kept: bool,
}

const TINY: f32 = 0.05;

/// The height of a page that has no end.
const ENDLESS: f32 = 1e9;

/// So many pages have the height that they are to have. What a page that asks
/// for boxes of absurd heights has after them is on a few very high ones.
const MOST: usize = 200_000;
const FAR: f32 = 2e9;

impl<'a> Pages<'a> {
    /// Pages of one height.
    pub fn new(high: f32) -> Pages<'a> {
        Pages { high, head: 0.0, foot: 0.0, columns: false, named: false, book: None }
    }

    /// One page that everything is on, whatever breaks there are.
    pub fn endless() -> Pages<'a> {
        Pages::new(ENDLESS)
    }

    /// Pages that differ, the first with the name `first`.
    pub fn book(high: &'a dyn Fn(usize, &Rc<str>, bool) -> f32, left: bool, first: &Rc<str>) -> Pages<'a> {
        let sheet = Sheet { start: 0.0, high: high(0, first, false).max(1.0), name: first.clone(), blank: false, kept: true };
        Pages { named: true, book: Some(Rc::new(Book { high, left, sheets: RefCell::new(vec![sheet]) })), ..Pages::new(0.0) }
    }

    fn with<T>(&self, get: impl Fn(&[Sheet]) -> Option<T>) -> T {
        let b = self.book.as_ref().unwrap();
        loop {
            let mut s = b.sheets.borrow_mut();
            if let Some(v) = get(&s) {
                return v;
            }
            // The next one is like the last.
            let (n, l) = (s.len(), s.last().unwrap());
            let high = (b.high)(n, &l.name, false).max(if n < MOST { 1.0 } else { 1e6 });
            let next = Sheet { start: l.start + l.high, high, name: l.name.clone(), blank: false, kept: false };
            s.push(next);
        }
    }

    /// The page that a height is on.
    pub fn number(&self, y: f32) -> usize {
        let y = y.min(FAR);
        if self.book.is_none() {
            return (((y + TINY) / self.high).floor().max(0.0) as usize).min(MOST);
        }
        self.with(|s| {
            let l = s.last().unwrap();
            (y < l.start + l.high - TINY).then(|| s.partition_point(|p| p.start <= y + TINY).max(1) - 1)
        })
    }

    pub fn start(&self, page: usize) -> f32 {
        if self.book.is_none() { page as f32 * self.high } else { self.with(|s| s.get(page).map(|p| p.start)) }
    }

    fn high(&self, page: usize) -> f32 {
        if self.book.is_none() { self.high } else { self.with(|s| s.get(page).map(|p| p.high)) }
    }

    /// The name of a page, and whether it is left blank.
    pub fn name(&self, page: usize) -> (Rc<str>, bool) {
        if self.book.is_none() { ("".into(), false) } else { self.with(|s| s.get(page).map(|p| (p.name.clone(), p.blank))) }
    }

    /// The last page that something was put on on purpose.
    pub fn last(&self) -> usize {
        self.book.as_ref().and_then(|b| b.sheets.borrow().iter().rposition(|s| s.kept)).unwrap_or(0)
    }

    /// Begins a page with what is on pages of this name.
    fn open(&self, page: usize, name: Option<&Rc<str>>, blank: bool) {
        let Some(b) = &self.book else { return };
        self.start(page);
        let mut s = b.sheets.borrow_mut();
        let after = s[page + 1..].iter().any(|s| s.kept);
        let p = &mut s[page];
        let name = name.unwrap_or(&p.name).clone();
        if p.kept || after {
            return;
        }
        p.kept = true;
        if p.name != name || p.blank != blank {
            p.high = (b.high)(page, &name, blank).max(1.0);
            (p.name, p.blank) = (name, blank);
            s.truncate(page + 1);
        }
    }

    fn left(&self, page: usize) -> bool {
        (page % 2 == 1) != self.book.as_ref().is_some_and(|b| b.left)
    }

    fn end(&self, y: f32) -> f32 {
        self.start(self.number(y) + 1) - self.foot
    }

    fn next(&self, y: f32) -> f32 {
        self.start(self.number(y) + 1) + self.head
    }

    /// Whether nothing is above on the page.
    fn at_start(&self, y: f32) -> bool {
        let n = self.number(y);
        y <= self.start(n) + if n > 0 { self.head } else { 0.0 } + TINY
    }

    /// The room on the page that starts here, or on the next.
    fn room(&self, y: f32) -> f32 {
        self.high(self.number(y) + !self.at_start(y) as usize) - self.head - self.foot
    }

    fn endless_here(&self) -> bool {
        self.book.is_none() && self.high >= ENDLESS
    }
}

/// The names of the pages that a box starts and ends on: those of the first
/// and the last box in it, or its own.
fn names(f: &Frag, around: &Rc<str>, depth: u32) -> (Rc<str>, Rc<str>) {
    let own = if f.style.own.page.is_empty() { around } else { &f.style.own.page };
    if let What::Columns(p, _) = &f.what {
        return names(&p.frag, own, depth + 1);
    }
    if depth > 100 || !stacks(f) {
        return (own.clone(), own.clone());
    }
    let mut kids = f.kids.iter().filter(|k| flows(&k.frag));
    let Some(first) = kids.next() else { return (own.clone(), own.clone()) };
    let (start, mut end) = names(&first.frag, own, depth + 1);
    if let Some(last) = kids.next_back() {
        end = names(&last.frag, own, depth + 1).1;
    }
    (start, end)
}

/// Whether what is in a box is one under the other, so that it can go on on
/// a page of another name.
fn stacks(f: &Frag) -> bool {
    match f.what {
        What::Box => matches!(f.style.own.display, Display::Block | Display::FlowRoot | Display::ListItem),
        // The flow of columns.
        What::Line => f.kids.iter().any(|k| is_box(&k.frag) && !k.frag.style.own.display.inline()),
        _ => false,
    }
}

fn flows(f: &Frag) -> bool {
    matches!(f.what, What::Line) || is_box(f) && !is_placed(f) && f.style.own.float == Side::None
}

/// Whether pages of other names begin in a box.
fn changes(f: &Frag, around: &Rc<str>, depth: u32) -> bool {
    if depth > 100 || !matches!(f.what, What::Box) {
        return false;
    }
    let own = if f.style.own.page.is_empty() { around } else { &f.style.own.page };
    let mut last: Option<Rc<str>> = None;
    let stacks = stacks(f);
    f.kids.iter().filter(|k| is_box(&k.frag)).any(|k| changes(&k.frag, own, depth + 1))
        || stacks
            && f.kids.iter().filter(|k| flows(&k.frag)).any(|k| {
                let (a, b) = names(&k.frag, own, 0);
                last.replace(b).is_some_and(|l| l != a)
            })
}

fn is_box(f: &Frag) -> bool {
    matches!(f.what, What::Box | What::Picture(..) | What::Check(..) | What::Dot(_) | What::Columns(..))
}

fn is_placed(f: &Frag) -> bool {
    is_box(f) && matches!(f.style.own.position, Position::Absolute | Position::Fixed)
}

/// Whether a box is better not cut.
fn whole(f: &Frag) -> bool {
    match f.what {
        What::Box => {
            let o = &f.style.own;
            o.break_inside == Break::Avoid || o.sized || !o.steps.is_empty()
        }
        What::Line => f.kids.iter().all(|k| !matches!(k.frag.what, What::Box) || k.frag.style.own.display.inline()),
        _ => true,
    }
}

/// The height of what is not cut, with what goes beyond its end.
fn high(f: &Frag) -> f32 {
    if f.style.own.break_inside == Break::Avoid && is_box(f) { f.reach().0 } else { f.h }
}

fn is_cell(f: &Frag) -> bool {
    f.style.own.display == Display::Cell && matches!(f.what, What::Box)
}

/// Where a box in the flow has to end, or start, to be the last one in `f`.
fn last_of(f: &Frag) -> (f32, f32) {
    let mut kids = f.kids.iter().filter(|k| flows(&k.frag));
    if in_lines(f) || f.style.own.display == Display::Row {
        (kids.map(|k| k.y + k.frag.h).fold(f32::MIN, f32::max), f32::MIN)
    } else {
        kids.next_back().map_or((f32::MIN, f32::MIN), |k| (k.y + k.frag.h, k.y))
    }
}

/// What has to be on the page where one of the boxes in `f` ends: under the
/// last of them, that is the padding and the border of `f` and what has to
/// be under that. No more than there is room for.
fn rest(f: &Frag, k: &Kid, last: (f32, f32), tail: f32, room: f32) -> f32 {
    let end = k.y + k.frag.h;
    if end < last.0 - TINY || k.y < last.1 || !flows(&k.frag) {
        return 0.0;
    }
    // Room that is left in it can be cut.
    let free = f.h - f.frame[2] - end > TINY;
    let v = match f.tall {
        _ if is_cell(f) => f.frame[2] + if free { 0.0 } else { tail },
        Tall::Fit if f.frame[2] + tail > 0.0 => (f.h - end).max(0.0) + tail,
        Tall::Fit => 0.0,
        _ if free => 0.0,
        _ => f.frame[2] + tail,
    };
    v.min(room - k.frag.h).max(0.0)
}

/// How much of a box has to be on the page that it starts on, and whether
/// that is something that is not cut. `tail` has to be under its end.
fn lead(f: &Frag, tail: f32, room: f32, depth: u32) -> (f32, bool) {
    if whole(f) || depth > 200 {
        return (high(f) + tail, true);
    }
    let last = last_of(f);
    let is_line = |k: &&Kid| matches!(k.frag.what, What::Line);
    let lines = f.kids.iter().filter(is_line).count();
    if lines > 0 {
        let t = &f.style.text;
        let mut need = (t.orphans as usize).min(lines);
        if is_cell(f) && f.frame[2] > 0.0 && lines < (t.orphans + t.widows) as usize {
            // Too few for two pages.
            need = lines;
        }
        let k = f.kids.iter().filter(is_line).nth(need - 1).unwrap();
        return (k.y - lift(f) + k.frag.h + rest(f, k, last, tail, room - k.y), false);
    }
    if f.style.own.display == Display::Row && matches!(f.what, What::Box) {
        // Something of each cell.
        let cells = f.kids.iter().filter(|k| flows(&k.frag));
        return cells.map(|k| (k.y, lead(&k.frag, rest(f, k, last, tail, room), room, depth + 1))).fold((0.0, false), |v, (y, l)| if y + l.0 > v.0 { (y + l.0, l.1) } else { v });
    }
    let flows = |k: &&Kid| is_box(&k.frag) && !is_placed(&k.frag) && k.frag.style.own.float == Side::None;
    let first = f.kids.iter().filter(flows).min_by(|a, b| a.y.total_cmp(&b.y));
    match first {
        // After one that takes no room a page may end, too.
        Some(k) if k.frag.h <= 0.0 && f.kids.iter().filter(flows).any(|k| k.frag.h > 0.0) => (k.y, false),
        Some(k) => {
            let l = lead(&k.frag, rest(f, k, last, tail, room - k.y), room - k.y, depth + 1);
            (k.y - lift(f) + l.0, l.1)
        }
        None if f.h - f.frame[0] - f.frame[2] <= TINY => (f.h + tail, false),
        None => (f.h.min(f.frame[0] + f.frame[2] + 1.0), false),
    }
}

/// How far what is in a cell is from its top, which it is not when the cell
/// is cut.
fn lift(f: &Frag) -> f32 {
    if !is_cell(f) {
        return 0.0;
    }
    let top = f.kids.iter().filter(|k| flows(&k.frag)).map(|k| k.y).fold(f32::MAX, f32::min);
    if top < f32::MAX { (top - f.frame[0]).max(0.0) } else { 0.0 }
}

/// How much of a box is before the first break in it that has to be.
fn unbroken(f: &Frag, p: &Pages, depth: u32) -> Option<f32> {
    if depth > 100 || !matches!(f.what, What::Box) {
        return None;
    }
    let last = f.kids.len();
    let of = |(i, k): (usize, &Kid)| {
        let o = &k.frag.style.own;
        let before = (i > 0 && forced(o.break_before, p)).then_some(k.y);
        let after = (i + 1 < last && forced(o.break_after, p)).then_some(k.y + k.frag.h);
        before.or_else(|| unbroken(&k.frag, p, depth + 1).map(|h| k.y + h)).or(after)
    };
    f.kids.iter().enumerate().filter(|k| is_box(&k.1.frag)).filter_map(of).min_by(f32::total_cmp)
}

/// Whether the boxes in it are in lines beside each other.
fn in_lines(f: &Frag) -> bool {
    matches!(f.what, What::Box) && matches!(f.style.own.display, Display::Flex | Display::InlineFlex | Display::Grid | Display::InlineGrid)
}

/// Which boxes of a grid or a flexible box begin a page: a break by one of a
/// line is for all of it.
fn begin(f: &Frag, order: &[usize], p: &Pages) -> Option<Vec<bool>> {
    if !in_lines(f) {
        return None;
    }
    let mut v = vec![false; f.kids.len()];
    let (mut line, mut end, mut after) = (Vec::new(), f32::MIN, false);
    let mut close = |line: &mut Vec<usize>, after: bool| {
        let edges = |before: bool| line.iter().any(|i: &usize| forced(edge(&f.kids[*i].frag, before, 0), p));
        let (before, next) = (edges(true) || after, edges(false));
        line.drain(..).for_each(|i| v[i] = before);
        next
    };
    for &i in order.iter().filter(|i| is_box(&f.kids[**i].frag) && !is_placed(&f.kids[**i].frag)) {
        let k = &f.kids[i];
        if !line.is_empty() && k.y >= end - TINY {
            after = close(&mut line, after);
            end = f32::MIN;
        }
        line.push(i);
        end = end.max(k.y + k.frag.h);
    }
    close(&mut line, after);
    Some(v)
}

/// The break before or after a box: its own, or that of the first or last box
/// in it.
fn edge(f: &Frag, before: bool, depth: u32) -> Break {
    let o = &f.style.own;
    let own = if before { o.break_before } else { o.break_after };
    let lines = in_lines(f);
    if depth > 100 || !matches!(own, Break::Auto | Break::Avoid) || !(lines || stacks(f)) || !matches!(f.what, What::Box) {
        return own;
    }
    let mut kids = f.kids.iter().filter(|k| flows(&k.frag));
    let found = if lines {
        // Any box of the first or the last line.
        let first = kids.clone().map(|k| k.y + k.frag.h).fold(f32::MAX, f32::min);
        let last = kids.clone().map(|k| k.y).fold(f32::MIN, f32::max);
        kids.filter(|k| is_box(&k.frag) && if before { k.y < first - TINY } else { k.y + k.frag.h > last + TINY }).map(|k| edge(&k.frag, before, depth + 1)).find(|b| !matches!(b, Break::Auto | Break::Avoid))
    } else {
        let kid = if before { kids.next() } else { kids.next_back() };
        kid.filter(|k| is_box(&k.frag)).map(|k| edge(&k.frag, before, depth + 1))
    };
    match found {
        Some(b) if !matches!(b, Break::Auto | Break::Avoid) => b,
        _ => own,
    }
}

/// The margin over a box, one with those of the first boxes in it.
fn top_margin(f: &Frag, depth: u32) -> f32 {
    let o = &f.style.own;
    let own = if let super::value::Size::Len(l) = &o.margin[0] { l.of(f.w) } else { 0.0 };
    if depth > 100 || o.display != Display::Block || !matches!(f.what, What::Box) || o.hidden || f.frame[0] > 0.0 {
        return own;
    }
    match f.kids.iter().find(|k| flows(&k.frag)).filter(|k| is_box(&k.frag)) {
        Some(k) => {
            let kid = top_margin(&k.frag, depth + 1);
            if own < 0.0 && kid < 0.0 { own.min(kid) } else if own < 0.0 || kid < 0.0 { own + kid } else { own.max(kid) }
        }
        None => own,
    }
}

fn forced(b: Break, p: &Pages) -> bool {
    if p.columns { matches!(b, Break::Column) } else { !p.endless_here() && matches!(b, Break::Page | Break::Left | Break::Right) }
}

/// Places a box at `(x, y)` or on a page after that. Returns it, and how
/// much higher it has become.
pub fn set(f: &Rc<Frag>, x: f32, y: f32, p: &Pages) -> (Placed, f32) {
    let mut p = p.clone();
    p.named &= changes(f, &"".into(), 0);
    set_in(f, x, y, &p, 0, true, &"".into(), 0.0)
}

/// `fresh`: nothing is above on the page yet but margins. `tail`: how much
/// has to be on the page where the box ends, under it.
#[allow(clippy::too_many_arguments)]
fn set_in(f: &Rc<Frag>, x: f32, mut y: f32, p: &Pages, depth: u32, fresh: bool, around: &Rc<str>, tail: f32) -> (Placed, f32) {
    crate::util::stop::check();
    let used = if f.style.own.page.is_empty() { around } else { &f.style.own.page };
    let room = p.room(y);
    let fits = high(f) <= room + TINY;
    // Under the head of the table.
    let page = p.number(y);
    if p.head > 0.0 && page > 0 && y > p.start(page) + TINY && !is_placed(f) {
        y = y.max(p.start(page) + p.head);
    }
    if depth > 0 && !is_placed(f) && !p.at_start(y) {
        // What is not cut goes to the next page even when that is too small.
        let (need, firm) = match unbroken(f, p, 0) {
            Some(h) if whole(f) => (h, true),
            _ => lead(f, tail, room, 0),
        };
        if y + need > p.end(y) + TINY && (need <= room + TINY || firm && !fresh && y > p.start(page) + p.head + TINY) {
            y = p.next(y);
        }
    }
    let mut out = Placed { frag: f.clone(), x, y, h: f.h, kids: Vec::with_capacity(f.kids.len()), top: y, bottom: y + f.h, left: x, right: x + f.w, runs: Vec::new() };
    if depth > super::DEEP {
        return (out, 0.0);
    }
    // What is whole needs no more care.
    if y + f.reach().1.max(f.h + tail) <= p.end(y) + TINY && !has_breaks(f, 0, p) && !(p.named && changes(f, around, 0)) || (whole(f) && fits) || f.style.own.sized || !matches!(f.what, What::Box | What::Line) {
        fill(&mut out);
        return (out, 0.0);
    }
    // The text of a cell that is cut starts at its top.
    let lift = lift(f);
    let last = last_of(f);
    let lines = shifts(f, y - lift, p, last, tail);
    let mut order: Vec<usize> = (0..f.kids.len()).collect();
    order.sort_by(|a, b| f.kids[*a].y.total_cmp(&f.kids[*b].y));
    // Ends of boxes, as laid out and here: of those that the next one may
    // be beside, and the lowest of those that are above it.
    let mut open: Vec<(f32, f32)> = Vec::new();
    let mut above: Option<(f32, f32)> = None;
    // Where the lowest of them ends, as laid out and here.
    let (mut old_end, mut new_end) = (f32::NEG_INFINITY, f32::NEG_INFINITY);
    let mut line = 0;
    let mut broken = false;
    // The name of the pages before, and where the last box began.
    let mut name: Option<Rc<str>> = None;
    let (mut began, mut flow_end) = (f32::NEG_INFINITY, f32::NEG_INFINITY);
    let stacks = p.named && stacks(f);
    let begins = begin(f, &order, p);
    let mut made: Vec<(usize, Placed)> = Vec::with_capacity(f.kids.len());
    for (n, &i) in order.iter().enumerate() {
        let k = &f.kids[i];
        if matches!(k.frag.what, What::Rules(_)) {
            // They go as far as the row does.
            made.push((i, Placed { frag: k.frag.clone(), x: x + k.x, y: y + k.y, h: k.frag.h, kids: Vec::new(), top: y, bottom: y, left: x, right: x, runs: Vec::new() }));
            continue;
        }
        open.retain(|o| {
            let done = o.0 <= k.y + TINY;
            if done {
                above = Some(above.map_or(*o, |a| (a.0.max(o.0), a.1.max(o.1))));
            }
            !done
        });
        let mut shift = above.map_or(-lift, |a| a.1 - a.0);
        let own = is_box(&k.frag);
        let o = &k.frag.style.own;
        if is_placed(&k.frag) && o.inset[0] != super::value::Size::Auto {
            // It stands where the page is, not where the text is.
            shift = 0.0;
        }
        let mut turn = false;
        let mut next_name = None;
        if stacks && flows(&k.frag) {
            let (a, b) = names(&k.frag, used, 0);
            turn = name.replace(b).is_some_and(|n| n != a);
            next_name = Some(a);
        }
        if own && !is_placed(&k.frag) || turn {
            let mut at = y + k.y + shift;
            // Margins do not go over a break.
            let from = if new_end == f32::NEG_INFINITY { y + f.frame[0] } else { (new_end - TINY * 2.0).max(y) };
            if k.y >= old_end - TINY && p.number(at) > p.number(from) && own && o.float == Side::None {
                let start = p.next(from);
                if start < at {
                    shift -= at - start;
                    at = start;
                }
            }
            let before = if own { edge(&k.frag, true, 0) } else { Break::Auto };
            let must = begins.as_ref().map_or(broken || forced(before, p) || turn, |b| b[i]);
            if begins.is_some() {
                // What is beside it does not count.
                (flow_end, began) = (above.map_or(f32::NEG_INFINITY, |a| y + a.1), f32::NEG_INFINITY);
            }
            let here = p.number(at);
            if must && !(fresh && flow_end == f32::NEG_INFINITY && here == p.number(y)) {
                // After the page where what is before ends; what has no
                // height is something, too.
                let mut page = if flow_end == f32::NEG_INFINITY { here + !p.at_start(at) as usize } else { p.number((flow_end - TINY * 2.0).max(began)) + 1 };
                // A left or a right page.
                if matches!(before, Break::Left | Break::Right) && p.left(page) != (before == Break::Left) {
                    p.open(page, None, true);
                    page += 1;
                }
                p.open(page, next_name.as_ref(), false);
                // The margin after such a break stays.
                shift += p.start(page) + p.head + if own { top_margin(&k.frag, 0) } else { 0.0 } - at;
            } else {
                // Those that want to stay with the next.
                let mut need = None;
                let mut m = n;
                while m + 1 < order.len() && f.kids[order[m]].frag.style.own.break_after == Break::Avoid || m + 1 < order.len() && is_box(&f.kids[order[m + 1]].frag) && f.kids[order[m + 1]].frag.style.own.break_before == Break::Avoid {
                    m += 1;
                    let next = &f.kids[order[m]];
                    need = Some(next.y + lead(&next.frag, 0.0, room, 0).0 - k.y);
                    if m - n > 8 {
                        break;
                    }
                }
                if let Some(need) = need {
                    if !p.at_start(at) && at + need > p.end(at) + TINY && need <= p.room(at) {
                        shift += p.next(at) - at;
                    }
                }
            }
            broken = own && forced(edge(&k.frag, false, 0), p);
        }
        if matches!(k.frag.what, What::Line) {
            if let Some(s) = lines.get(line) {
                shift = shift.max(*s - lift);
            }
            line += 1;
        }
        // The rows of a table leave room for its head and foot.
        let mut pages = p.clone();
        if f.head > 0 && i + 1 != f.head && matches!(k.frag.what, What::Box) {
            let h = f.kids[f.head - 1].frag.h;
            if h < p.high(p.number(y)) / 3.0 {
                pages.head += h;
            }
        }
        if f.foot > 0 && i + 1 != f.foot && matches!(k.frag.what, What::Box) {
            let h = f.kids[f.foot - 1].frag.h;
            if h < p.high(p.number(y)) / 3.0 {
                pages.foot += h;
            }
        }
        let at = y + k.y + shift;
        let alone = new_end == f32::NEG_INFINITY || p.number(new_end - TINY * 2.0) < p.number(at);
        let (b, grown) = set_in(&k.frag, x + k.x, at, &pages, depth + 1, alone && (fresh || p.number(at) > p.number(y)), used, rest(f, k, last, tail, room));
        let total = b.y - y - k.y + grown;
        if flows(&k.frag) {
            began = b.y;
            flow_end = flow_end.max(y + k.y + k.frag.h + total);
        }
        if !is_placed(&k.frag) {
            open.push((k.y + k.frag.h, k.y + k.frag.h + total));
            old_end = old_end.max(k.y + k.frag.h);
            new_end = new_end.max(y + k.y + k.frag.h + total);
        }
        made.push((i, b));
    }
    made.sort_by_key(|m| m.0);
    out.kids = made.into_iter().map(|m| m.1).collect();
    let most = if old_end > f32::NEG_INFINITY { new_end - y - old_end } else { 0.0 };
    // It can have room for more, or be as high as it is said to be.
    let most = match f.tall {
        Tall::Said => 0.0,
        Tall::Fit if !is_cell(f) => most,
        _ if old_end > f32::NEG_INFINITY => (new_end - y + f.frame[2] - f.h).max(0.0).min(if is_cell(f) { f32::MAX } else { most.max(0.0) }),
        _ => 0.0,
    };
    out.h = (f.h + most).max(0.0);
    if f.style.own.display == Display::Row {
        // All cells end with the row.
        let end = out.y + out.h;
        for (k, o) in out.kids.iter_mut().zip(&f.kids).filter(|(_, o)| o.y + o.frag.h >= f.h - TINY) {
            k.h = end - k.y;
            let _ = o;
            extent(k);
        }
    }
    if matches!(f.style.own.display, Display::RowGroup | Display::HeadGroup | Display::FootGroup) {
        close(&mut out.kids, p);
    }
    repeat(&mut out, p);
    extent(&mut out);
    (out, most)
}

/// The line between two rows is with the lower one: where that is on another
/// page, the upper one gets it, too.
fn close(rows: &mut [Placed], p: &Pages) {
    let rules = |k: &Placed| k.kids.iter().position(|k| matches!(k.frag.what, What::Rules(_)));
    for i in 1..rows.len() {
        let (a, b) = rows.split_at_mut(i);
        let (a, b) = (&mut a[i - 1], &b[0]);
        if p.number(a.y + a.h - TINY * 2.0) >= p.number(b.y) {
            continue;
        }
        let (Some(at), Some(from)) = (rules(a), rules(b)) else { continue };
        let old = a.kids[at].frag.clone();
        let (What::Rules(own), What::Rules(next)) = (&old.what, &b.kids[from].frag.what) else { continue };
        let over = next.iter().filter(|s| s.from.1.abs() < TINY && s.to.1.abs() < TINY);
        let strokes = own.iter().copied().chain(over.map(|s| Stroke { from: (s.from.0, old.h), to: (s.to.0, old.h), ..*s })).collect();
        a.kids[at].frag = Rc::new(Frag::new(old.w, old.h, old.style.clone(), What::Rules(strokes)));
    }
}

/// Whether a box has breaks of its own in it.
fn has_breaks(f: &Frag, depth: u32, p: &Pages) -> bool {
    depth < 100
        && matches!(f.what, What::Box)
        && f.kids.iter().any(|k| is_box(&k.frag) && (forced(k.frag.style.own.break_before, p) || forced(k.frag.style.own.break_after, p) || has_breaks(&k.frag, depth + 1, p)))
}

/// Boxes that are not cut, with all in them where it is.
fn fill(out: &mut Placed) {
    fn deep(f: &Rc<Frag>, x: f32, y: f32, depth: u32) -> Placed {
        let mut p = Placed { frag: f.clone(), x, y, h: f.h, kids: Vec::new(), top: y, bottom: y + f.h, left: x, right: x + f.w, runs: Vec::new() };
        if depth < super::DEEP {
            p.kids = f.kids.iter().map(|k| deep(&k.frag, x + k.x, y + k.y, depth + 1)).collect();
        }
        extent(&mut p);
        p
    }
    let f = out.frag.clone();
    out.kids = f.kids.iter().map(|k| deep(&k.frag, out.x + k.x, out.y + k.y, 1)).collect();
    extent(out);
}

/// How far a box and what is in it reach.
fn extent(p: &mut Placed) {
    let o = &p.frag.style.own;
    let (mut a, mut b) = (p.y, p.y + p.h);
    let (mut l, mut r) = (p.x, p.x + p.frag.w);
    if is_box(&p.frag) || matches!(p.frag.what, What::Span(..)) {
        for s in o.shadows.iter().filter(|s| !s.inset) {
            let e = s.blur + s.spread.max(0.0);
            (a, b) = (a.min(p.y + s.y - e), b.max(p.y + p.h + s.y + e));
            (l, r) = (l.min(p.x + s.x - e), r.max(p.x + p.frag.w + s.x + e));
        }
        let out = o.outline.0 + o.outline.3.max(0.0);
        (a, b, l, r) = (a - out, b + out, l - out, r + out);
    }
    if let What::Text(t) = &p.frag.what {
        // Letters may be higher than their line.
        (a, b) = (a.min(p.y + t.base - t.size * 1.3), b.max(p.y + t.base + t.size * 0.6));
        (l, r) = (l - t.size * 0.5, r + t.size * 0.5);
    }
    let clips = o.hidden && is_box(&p.frag);
    if !clips {
        for k in &p.kids {
            (a, b) = (a.min(k.top), b.max(k.bottom));
            (l, r) = (l.min(k.left), r.max(k.right));
        }
    }
    if is_box(&p.frag) && (!o.steps.is_empty() || o.own_steps.iter().any(|s| s.is_some())) {
        let m = super::paint::transform(&p.frag.style, p.x, p.y, p.frag.w, p.h);
        let t = m.transform_rect(&crate::geom::Rect::new(l, a, r, b));
        (a, b, l, r) = (t.y0, t.y1, t.x0, t.x1);
    }
    (p.top, p.bottom, p.left, p.right) = (a, b, l, r);
    if p.kids.len() > 4 * RUN {
        p.runs = p.kids.chunks(RUN).map(|c| c.iter().fold((f32::MAX, f32::MIN), |r, k| (r.0.min(k.top), r.1.max(k.bottom)))).collect();
    }
}

/// How far the lines of a block move, so that they are whole and that none
/// of a paragraph is alone on a page. What is under the last one is to be
/// on its page.
fn shifts(f: &Frag, y: f32, p: &Pages, last: (f32, f32), tail: f32) -> Vec<f32> {
    let lines: Vec<&Kid> = f.kids.iter().filter(|k| matches!(k.frag.what, What::Line)).collect();
    let n = lines.len();
    if n == 0 || lines.iter().any(|l| !whole(&l.frag)) {
        return Vec::new();
    }
    let (orphans, widows) = (f.style.text.orphans as usize, f.style.text.widows as usize);
    let mut v = vec![0f32; n];
    // After the first page end, the lines from `start` on begin a page.
    let (mut shift, mut start, mut i, mut moved) = (0.0, 0, 0, false);
    while i < n {
        let at = y + lines[i].y + shift;
        let high = lines[i].frag.h + if i + 1 == n { rest(f, lines[i], last, tail, p.room(at)) } else { 0.0 };
        if at + high > p.end(at) + TINY && !p.at_start(at) && high <= p.room(at) + TINY {
            let mut b = i;
            if n - b < widows {
                // Lines before count more than lines after.
                b = n.saturating_sub(widows).max(start + orphans).min(i);
            }
            if b - start < orphans && b > start {
                // Too few before it: all of them go, unless the page
                // starts with them.
                let first = y + lines[start].y + v[start];
                b = if moved || p.at_start(first) { i.max(start + 1) } else { start };
            }
            let at = y + lines[b].y + if b == i { shift } else { v[b] };
            shift = if b == i { shift } else { v[b] } + (p.next(at) - at).max(0.0);
            (start, i, moved) = (b, b, true);
            v[i] = shift;
            i += 1;
            continue;
        }
        v[i] = shift;
        i += 1;
    }
    v
}

/// Shows the head of a table again on each page that it goes on to, and
/// its foot on those before.
fn repeat(t: &mut Placed, p: &Pages) {
    let f = t.frag.clone();
    if f.head == 0 && f.foot == 0 {
        return;
    }
    let get = |i: usize| f.kids.get(i.wrapping_sub(1)).filter(|k| k.frag.h < p.high(p.number(t.y)) / 3.0);
    let (head, foot) = (get(f.head), get(f.foot));
    let first = p.number(t.y);
    let last = p.number(t.y + t.h - TINY);
    let bare = Pages { head: 0.0, foot: 0.0, named: false, ..p.clone() };
    let mut heads = Vec::new();
    for n in first..=last {
        // Only where there are rows.
        let (a, b) = (p.start(n), p.start(n + 1));
        let rows = |goes: bool| t.kids.iter().enumerate().any(|(i, k)| i + 1 != f.head && i + 1 != f.foot && matches!(k.frag.what, What::Box) && k.kids.iter().any(|r| r.y < b - TINY && if goes { r.y + r.h > a + TINY } else { r.y >= a - TINY }));
        let begins = rows(false);
        if !begins && !rows(true) {
            continue;
        }
        if let (Some(h), true) = (head, n > first) {
            let (k, _) = set_in(&h.frag, t.x + h.x, a + p.head, &bare, 0, true, &"".into(), 0.0);
            // Over a row that goes on from the page before.
            if begins { heads.push(k) } else { t.kids.push(k) }
        }
        if let (Some(h), true) = (foot, n < last && !t.kids.iter().enumerate().any(|(i, k)| i + 1 == f.foot && p.number(k.y) == n)) {
            // Right under the last row there.
            let rows = t.kids.iter().enumerate().filter(|(i, k)| i + 1 != f.head && matches!(k.frag.what, What::Box)).flat_map(|(_, k)| &k.kids);
            let end = rows.filter(|r| r.y >= a - TINY && r.y < b - TINY).map(|r| r.y + r.h).fold(a, f32::max).min(b - p.foot - h.frag.h);
            let (k, _) = set_in(&h.frag, t.x + h.x, end, &bare, 0, true, &"".into(), 0.0);
            t.kids.push(k);
        }
    }
    // Before the rows, as they are read.
    let at = f.head.saturating_sub(1);
    t.kids.splice(at..at, heads);
}

/// Cuts a flow into columns: as high as they may be, or such that they are
/// all about the same; `margin` is what comes after the flow. Returns their height, the flow, and their number.
pub fn balance(f: &Rc<Frag>, margin: f32, count: usize, room: Option<f32>, even: bool) -> (f32, Placed, usize) {
    let cut = |h: f32| {
        let p = Pages { columns: true, ..Pages::new(h) };
        let (b, _) = set(f, 0.0, 0.0, &p);
        let n = p.number((b.y + b.h - TINY * 2.0).max(0.0)) + 1;
        (b, n)
    };
    let full = room.unwrap_or(f.h + margin).max(1.0);
    if !even && room.is_some() {
        let (b, n) = cut(full);
        return (full, b, n);
    }
    let least = ((f.h + margin) / count as f32).ceil().max(1.0);
    let (mut low, mut high) = (least, full.max(least));
    if cut(high).1 > count {
        // Even at its highest there are more.
        let (b, n) = cut(high);
        return (high, b, n);
    }
    if cut(low).1 <= count {
        high = low;
    }
    for _ in 0..16 {
        if high - low < 0.5 {
            break;
        }
        let m = (low + high) / 2.0;
        if cut(m).1 <= count { high = m } else { low = m }
    }
    let high = high.ceil().min(full.max(high));
    let (b, n) = cut(high);
    (high, b, n)
}
