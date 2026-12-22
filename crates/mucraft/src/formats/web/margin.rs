//! What `@page` rules put in the margins of a sheet: sixteen boxes, four in
//! its corners and three on each of its sides, that share the room there.

use super::css::Decl;
use super::fonts::Fonts;
use super::layout::{Engine, Space};
use super::leaf::{Leaf, Leaves};
use super::paint::{Item, Painter};
use super::style::*;
use super::tree::{Kind, Maker, Node};
use super::value::{Len, Size};
use super::{boxes, page, Page, PT};
use crate::geom::Matrix;
use std::collections::HashMap;
use std::rc::Rc;

/// The boxes as they lie over each other, clockwise.
const BOXES: [&str; 16] = [
    "top-left-corner", "top-left", "top-center", "top-right", "top-right-corner", "right-top", "right-middle", "right-bottom", "bottom-right-corner", "bottom-right", "bottom-center", "bottom-left", "bottom-left-corner", "left-bottom", "left-middle",
    "left-top",
];

/// A page as its margins are filled: its sheet, its name, whether it is blank,
/// and where in its items the text begins.
pub type Sheet = (Rc<Leaf>, Rc<str>, bool, usize);

/// A size along the side that a box shares with two others, or that it has
/// for itself, with its margins.
#[derive(Clone, Copy, Default)]
struct Part {
    said: Option<f32>,
    /// The least and the most that its text needs.
    min: f32,
    max: f32,
    low: f32,
    high: f32,
}

/// Room shared by two boxes: what is over, or missing, goes by what they need.
/// `none` is the part of the first when none of them needs any.
fn share(all: f32, a: Part, b: Part, none: f32) -> (f32, f32) {
    match (a.said, b.said) {
        (Some(x), Some(y)) => (x, y),
        (Some(x), None) => (x, all - x),
        (None, Some(y)) => (all - y, y),
        _ => {
            let (from, by) = if a.max + b.max <= all {
                ((a.max, b.max), (a.max, b.max))
            } else if a.min + b.min <= all {
                ((a.min, b.min), (a.max - a.min, b.max - b.min))
            } else {
                ((a.min, b.min), (a.min, b.min))
            };
            let over = all - from.0 - from.1;
            let part = if by.0 + by.1 > 0.0 { by.0 / (by.0 + by.1) } else { none };
            (from.0 + over * part, from.1 + over * (1.0 - part))
        }
    }
}

/// The sizes of the first, the middle and the last box of a side.
fn sizes(all: f32, mut p: [Option<Part>; 3]) -> [f32; 3] {
    let none = Part { said: Some(0.0), ..Part::default() };
    let once = |p: &[Option<Part>; 3]| {
        let (a, c) = (p[0].unwrap_or(none), p[2].unwrap_or(none));
        let Some(b) = p[1] else {
            let (x, y) = share(all, a, c, 0.5);
            return [x, 0.0, y];
        };
        // The middle stands in the middle, so both sides count as the
        // larger one.
        let of = |p: &Part, f: fn(&Part) -> f32| p.said.unwrap_or(f(p));
        let both = Part { said: a.said.zip(c.said).map(|(x, y)| 2.0 * x.max(y)), min: 2.0 * of(&a, |p| p.min).max(of(&c, |p| p.min)), max: 2.0 * of(&a, |p| p.max).max(of(&c, |p| p.max)), ..Part::default() };
        let b = share(all, b, both, 1.0 / 3.0).0;
        let rest = (all - b) / 2.0;
        [a.said.unwrap_or(rest), b, c.said.unwrap_or(rest)]
    };
    let mut v = once(&p);
    for high in [true, false] {
        for i in 0..3 {
            if let Some(b) = &mut p[i] {
                let over = if high { v[i] > b.high } else { v[i] < b.low };
                if b.said.is_none() && over {
                    b.said = Some(if high { b.high } else { b.low });
                    v = once(&p);
                }
            }
        }
    }
    v
}

struct Edge {
    /// Its place in [`BOXES`].
    n: usize,
    node: Node,
    /// Margins, where they are said.
    margin: [Option<f32>; 4],
    frame: [f32; 4],
    /// Width and height as said, with the frame, and their limits.
    said: [Option<f32>; 2],
    /// Sizes that are said to be as the text needs.
    by_text: [Size; 2],
    low: [f32; 2],
    high: [f32; 2],
}

/// How a box lies along one direction for itself: its margin before it and
/// its size. The margin on the `outer` side gives way.
fn alone(all: f32, (a, b): (Option<f32>, Option<f32>), said: Option<f32>, (low, high): (f32, f32), first: bool) -> (f32, f32) {
    let auto = (all - a.unwrap_or(0.0) - b.unwrap_or(0.0)).max(0.0);
    let v = said.unwrap_or(auto);
    let held = v.min(high).max(low);
    if said.is_none() && held == v {
        return (a.unwrap_or(0.0), v);
    }
    let over = all - held;
    let before = match (a, b) {
        (None, None) => if over >= 0.0 { over / 2.0 } else if first { over } else { 0.0 },
        // The one by the text is never less than nothing.
        (None, Some(b)) => if first { over - b } else { (over - b).max(0.0) },
        (Some(a), None) => if first && over - a < 0.0 { over } else { a },
        (Some(a), Some(b)) => if first { over - b } else { a },
    };
    (before, held)
}

/// Fills the margins of all pages.
pub fn fill(pages: &mut [Page], leaves: &Leaves, sheets: &[Sheet], maker: &mut Maker, fonts: &Fonts) {
    if leaves.rules.iter().all(|r| r.boxes.is_empty()) {
        return;
    }
    let count = pages.len();
    // Counters go on from page to page, from those of the document's root.
    let mut counters: Vec<(Rc<str>, i32)> = leaves.root.own.reset.iter().cloned().collect();
    let page_name: Rc<str> = "page".into();
    for (n, page) in pages.iter_mut().enumerate() {
        let (leaf, name, blank, start) = &sheets[n];
        let sheet = &leaf.style.own;
        let mut here: Vec<(Rc<str>, i32)> = Vec::new();
        for (c, v) in sheet.reset.iter() {
            // The number of the page goes on from there.
            if *c == page_name {
                counters.retain(|c| c.0 != page_name);
                counters.push((c.clone(), *v));
            } else {
                here.push((c.clone(), *v));
            }
        }
        if !sheet.increment.iter().any(|c| c.0 == page_name) {
            bump(&mut counters, &mut here, &page_name, None, 1);
        }
        sheet.increment.iter().for_each(|(c, v)| bump(&mut counters, &mut here, c, None, *v));
        let mut found: HashMap<&str, Vec<&Decl>> = HashMap::new();
        for r in leaves.rules_of(n, name, *blank) {
            r.boxes.iter().for_each(|(b, d)| found.entry(b).or_default().extend(d));
        }
        let (w, h) = (leaf.w, page.size.1 / PT);
        let m = leaf.margin;
        // The room of a box: its corner, or all of its side.
        let area = |i: usize| -> [f32; 4] {
            let (x, cw) = if (1..4).contains(&i) || (9..12).contains(&i) { (m[3], w - m[1] - m[3]) } else if (4..9).contains(&i) { (w - m[1], m[1]) } else { (0.0, m[3]) };
            let (y, ch) = if i <= 4 { (0.0, m[0]) } else if (8..=12).contains(&i) { (h - m[2], m[2]) } else { (m[0], h - m[0] - m[2]) };
            [x, y, cw, ch]
        };
        let mut edges: Vec<Edge> = Vec::new();
        for (i, b) in BOXES.iter().enumerate() {
            let Some(mut decls) = found.remove(b) else { continue };
            decls.sort_by_key(|d| d.important);
            decls.retain(|d| !matches!(&*d.name, "display" | "position" | "float" | "columns" | "column-count" | "column-width" | "transform" | "rotate" | "translate" | "scale"));
            let c = Context { rem: leaves.root.text.font.size, vw: w, vh: h, metrics: leaves.metrics, attr: &|_| None };
            let mut s = leaf.style.start();
            s.own.display = Display::Block;
            s.text.align = match i {
                1 | 4 | 8 | 11 => Align::Left,
                0 | 3 | 9 | 12 => Align::Right,
                _ => Align::Center,
            };
            s.own.valign = match i {
                5 | 15 => VAlign::Top,
                7 | 13 => VAlign::Bottom,
                _ => VAlign::Middle,
            };
            s.apply(&decls, &leaf.style, &c);
            s.settle(false);
            let Some(content) = s.own.content.clone() else { continue };
            // Nothing is not the same as no text.
            if content.is_empty() && !decls.iter().rev().find(|d| &*d.name == "content").is_some_and(|d| matches!(d.value.first(), Some(super::css::Tok::Str(_)))) {
                continue;
            }
            let [_, _, cw, ch] = area(i);
            let base = |i: usize| if i % 2 == 0 { ch } else { cw };
            let o = &mut s.own;
            let margin = std::array::from_fn(|i| if let Size::Len(l) = &o.margin[i] { Some(l.of(base(i))) } else { None });
            let pad: [f32; 4] = std::array::from_fn(|i| o.padding[i].of(base(i)).max(0.0));
            let frame: [f32; 4] = std::array::from_fn(|i| pad[i] + o.border[i]);
            o.padding = pad.map(Len::Px);
            o.margin = std::array::from_fn(|_| Size::Len(Len::Px(0.0)));
            let around = [frame[1] + frame[3], frame[0] + frame[2]];
            let more = |k: usize| if o.border_box { 0.0 } else { around[k] };
            let get = |s: &Size, k: usize| if let Size::Len(l) = s { Some((l.of([cw, ch][k]) + more(k)).max(around[k])) } else { None };
            let said = [get(&o.width, 0), get(&o.height, 1)];
            let by_text = [&o.width, &o.height].map(|s| if matches!(s, Size::Min | Size::Max | Size::Fit(_)) { s.clone() } else { Size::Auto });
            let low = [get(&o.min_width, 0).unwrap_or(around[0]), get(&o.min_height, 1).unwrap_or(around[1])];
            let high = [get(&o.max_width, 0).unwrap_or(f32::MAX), get(&o.max_height, 1).unwrap_or(f32::MAX)];
            (o.width, o.height, o.min_width, o.min_height, o.max_width, o.max_height) = Default::default();
            let mut own = here.clone();
            let mut all = counters.clone();
            o.reset.iter().for_each(|(c, v)| bump(&mut all, &mut own, c, Some(*v), 0));
            o.increment.iter().for_each(|(c, v)| bump(&mut all, &mut own, c, None, *v));
            all.retain(|c| own.iter().all(|o| o.0 != c.0) && &*c.0 != "pages");
            all.extend(own.into_iter().filter(|c| &*c.0 != "pages"));
            all.push(("pages".into(), count as i32));
            let s = Rc::new(s);
            let mut node = Node::new(s.clone(), Kind::Box);
            node.kids = maker.words(&content, &Rc::new(s.child()), all);
            boxes::arrange(&mut node);
            edges.push(Edge { n: i, node, margin, frame, said, by_text, low, high });
        }
        // Where each is, and how large.
        let mut places: Vec<[f32; 4]> = vec![[0.0; 4]; edges.len()];
        // The widths first, for the heights go by them.
        for across in [true, false] {
            let d = !across as usize;
            // The margins before and after in this direction.
            let sides = if across { (3, 1) } else { (0, 2) };
            let need = |e: &Edge, wide: f32| {
                let [_, _, cw, ch] = area(e.n);
                let mut eng = Engine::new(fonts, (cw, ch));
                if across {
                    return eng.inner_widths(&e.node);
                }
                let h = eng.layout(&e.node, Space { fix_w: Some(wide), ..Space::of(wide, None) }).h;
                (h, h)
            };
            for (k, e) in edges.iter_mut().enumerate() {
                let (from, all) = (area(e.n)[d], area(e.n)[2 + d]);
                if e.by_text[d] != Size::Auto {
                    let (min, max) = need(e, places[k][2]);
                    let g = &e.margin;
                    e.said[d] = Some(match e.by_text[d] {
                        Size::Min => min,
                        Size::Max => max,
                        _ => max.min((all - g[sides.0].unwrap_or(0.0) - g[sides.1].unwrap_or(0.0)).max(min)),
                    });
                }
                if (e.n % 4 == 0) || across != matches!(e.n, 1..=3 | 9..=11) {
                    let outer = if across { !(4..=8).contains(&e.n) } else { e.n <= 4 };
                    let (a, v) = alone(all, (e.margin[sides.0], e.margin[sides.1]), e.said[d], (e.low[d], e.high[d]), outer);
                    (places[k][d], places[k][2 + d]) = (from + a, v);
                }
            }
            for three in if across { [[1, 2, 3], [11, 10, 9]] } else { [[5, 6, 7], [15, 14, 13]] } {
                let at = three.map(|n| edges.iter().position(|e| e.n == n));
                let (from, all) = (area(three[0])[d], area(three[0])[2 + d]);
                let parts = at.map(|k| {
                    let e = &edges[k?];
                    // Margins by the other boxes are nothing when auto.
                    let more = e.margin[sides.0].unwrap_or(0.0) + e.margin[sides.1].unwrap_or(0.0);
                    let (min, max) = need(e, places[k?][2]);
                    Some(Part { said: e.said[d].map(|v| v.min(e.high[d]).max(e.low[d]) + more), min: min + more, max: max + more, low: e.low[d] + more, high: e.high[d] + more })
                });
                let v = sizes(all, parts);
                for i in 0..3 {
                    let Some(k) = at[i] else { continue };
                    let (a, b) = (edges[k].margin[sides.0].unwrap_or(0.0), edges[k].margin[sides.1].unwrap_or(0.0));
                    let start = from + [0.0, (all - v[1]) / 2.0, all - v[2]][i];
                    (places[k][d], places[k][2 + d]) = (start + a, (v[i] - a - b).max(0.0));
                }
            }
        }
        // Those with a number below zero are under the text.
        let mut order: Vec<usize> = (0..edges.len()).collect();
        order.sort_by_key(|k| edges[*k].node.style.own.z.unwrap_or(0));
        let (mut under, mut over) = (Vec::new(), Vec::new());
        for k in order {
            let [x, y, bw, bh] = places[k];
            let e = &mut edges[k];
            let space = Space { fix_w: Some(bw), ..Space::of(bw, Some(bh)) };
            let own = Engine::new(fonts, (bw, bh)).layout(&e.node, space).h;
            let part = match e.node.style.own.valign {
                VAlign::Top => 0.0,
                VAlign::Bottom => 1.0,
                _ => 0.5,
            };
            let mut s = (*e.node.style).clone();
            s.own.padding[0] = Len::Px(e.frame[0] - s.own.border[0] + ((bh - own) * part).max(0.0));
            let z = s.own.z.take().unwrap_or(0);
            e.node.style = Rc::new(s);
            let f = Engine::new(fonts, (bw, bh)).layout(&e.node, Space { fix_h: Some(bh), firm: true, ..space });
            let pictures = |u: &str| maker.picture(u);
            let mut p = Painter::new(&pictures, (w, h));
            let endless = page::Pages::endless();
            p.page(&page::set(&f, x, y, &endless).0, &[], &endless, 0);
            let to = if z < 0 { &mut under } else { &mut over };
            to.push(Item::Space(Matrix::scale(PT, PT)));
            to.append(&mut p.out);
            to.push(Item::Back);
        }
        page.items.splice(*start..*start, under);
        page.items.append(&mut over);
    }
}

/// Sets or raises a counter: one of the page hides that of the document.
fn bump(all: &mut Vec<(Rc<str>, i32)>, own: &mut Vec<(Rc<str>, i32)>, name: &Rc<str>, set: Option<i32>, by: i32) {
    if set.is_some() {
        own.retain(|c| c.0 != *name);
    }
    match own.iter_mut().find(|c| c.0 == *name) {
        Some(c) => c.1 = c.1.saturating_add(by),
        None if set.is_some() => own.push((name.clone(), set.unwrap_or(0))),
        None => match all.iter_mut().rev().find(|c| c.0 == *name) {
            Some(c) => c.1 = c.1.saturating_add(by),
            None => all.push((name.clone(), by)),
        },
    }
}
