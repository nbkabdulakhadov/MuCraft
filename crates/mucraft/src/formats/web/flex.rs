//! Flexible boxes: items in rows or columns that grow and shrink to fill
//! them.

use super::layout::{sum, Engine, Frag, Kid, Space, What};
use super::style::*;
use super::tree::{Kind, Node};
use super::value::{Len, Size};
use std::rc::Rc;

struct Item<'n> {
    node: &'n Node,
    margin: [f32; 4],
    /// Margins that take the free room: at the start and the end of the
    /// line, and across it.
    auto: [bool; 4],
    base: f32,
    size: f32,
    min: f32,
    max: f32,
    /// Margins along the line, and across.
    around: (f32, f32),
    frozen: bool,
    cross: f32,
    frag: Option<Rc<Frag>>,
}

fn pct(n: &Size) -> bool {
    matches!(n, Size::Len(l) if l.has_pct())
}

/// The room before the first and between items that share `free`.
pub fn share(how: Put, free: f32, count: usize, wrap_reverse: bool) -> (f32, f32) {
    let n = count as f32;
    let start = if wrap_reverse { free } else { 0.0 };
    match how {
        Put::End | Put::Right => (if wrap_reverse { 0.0 } else { free }, 0.0),
        Put::Center => (free / 2.0, 0.0),
        Put::Between if free > 0.0 && count > 1 => (0.0, free / (n - 1.0)),
        Put::Around if free > 0.0 => (free / n / 2.0, free / n),
        Put::Evenly if free > 0.0 => (free / (n + 1.0), free / (n + 1.0)),
        _ => (start, 0.0),
    }
}

impl<'n> Engine<'n> {
    pub fn flex_widths(&mut self, n: &'n Node) -> (f32, f32) {
        let o = &n.style.own;
        let gap = if let Len::Px(g) = &o.gap.1 { *g } else { 0.0 };
        let (mut min, mut max, mut count) = (0f32, 0f32, 0);
        for k in n.kids.iter().filter(|k| !k.is_placed()) {
            let (a, mut b) = self.outer_widths(k);
            if let (Some(Size::Len(Len::Px(v))), false) = (&k.style.own.basis, o.column) {
                if k.style.own.grow == 0.0 || *v > 0.0 {
                    let m = b - self.inner_widths(k).1;
                    b = (v + m).max(a);
                }
            }
            if o.column {
                (min, max) = (min.max(a), max.max(b));
            } else {
                min = if o.wrap { min.max(a) } else { min + a };
                max += b;
                count += 1;
            }
        }
        if !o.column && count > 1 {
            let g = gap * (count - 1) as f32;
            max += g;
            if !o.wrap {
                min += g;
            }
        }
        (min, max)
    }

    pub fn flex(&mut self, n: &'n Node, w: f32, h: Option<f32>, said: bool) -> Frag {
        let o = &n.style.own;
        let col = o.column;
        let rtl = n.style.text.rtl;
        // The line goes from the right when one of the two says so.
        let back = o.reverse != (rtl && !col);
        let gaps = (o.gap.1.of(w), o.gap.0.of(h.unwrap_or(0.0)));
        let (gap, between) = if col { (gaps.1, gaps.0) } else { gaps };
        let room = if col { h } else { Some(w) };
        let given = (room.is_some(), said && h.is_some());
        let mut f = Frag::new(w, 0.0, n.style.clone(), What::Box);
        let mut items: Vec<Item<'n>> = Vec::new();
        for k in &n.kids {
            if k.is_placed() || matches!(k.kind, Kind::Marker) {
                continue;
            }
            items.push(self.item(n, k, w, h));
        }
        // --- Lines
        let mut lines: Vec<(usize, usize)> = Vec::new();
        let mut start = 0;
        let mut used = 0.0;
        let limit = room.or_else(|| if col { self.said_height_max(n) } else { None });
        for i in 0..items.len() {
            let size = items[i].base.clamp(items[i].min, items[i].max.max(items[i].min)) + items[i].around.0;
            if o.wrap && i > start && limit.is_some_and(|r| used + gap + size > r + 0.01) {
                lines.push((start, i));
                (start, used) = (i, 0.0);
            }
            used += size + if i > start { gap } else { 0.0 };
        }
        if start < items.len() {
            lines.push((start, items.len()));
        }
        // --- Along the line
        for &(a, b) in &lines {
            let line = &mut items[a..b];
            let gaps = gap * (line.len() - 1) as f32;
            let Some(room) = room else {
                line.iter_mut().for_each(|i| i.size = i.base.min(i.max).max(i.min));
                continue;
            };
            stretch(line, room - gaps);
        }
        // --- Across it
        let cross_room = if col { Some(w) } else { h };
        let mut crosses: Vec<f32> = Vec::new();
        for &(a, b) in &lines {
            let mut cross = 0f32;
            let (mut over, mut under) = (0f32, 0f32);
            for i in a..b {
                let frag = self.item_frag(&items[i], w, h, col, None, given);
                let it = &mut items[i];
                it.cross = if col { frag.w } else { frag.h };
                if !col && Self::put_of(n, it.node) == Put::Baseline && !it.auto[0] && !it.auto[2] {
                    let base = frag.baselines.0.unwrap_or(frag.h) + it.margin[0];
                    over = over.max(base);
                    under = under.max(frag.h + it.around.1 - base);
                } else {
                    cross = cross.max(it.cross + it.around.1);
                }
                if col && room.is_none() {
                    it.size = frag.h;
                }
                it.frag = Some(frag);
            }
            crosses.push(cross.max(over + under));
        }
        if lines.len() == 1 && !o.wrap {
            if let Some(r) = cross_room {
                crosses[0] = r;
            } else {
                let frame = sum(&self.frame(n, w)).1;
                crosses[0] = self.bound_height(n, crosses[0] + frame, None, frame) - frame;
            }
        }
        let count = lines.len();
        let total: f32 = crosses.iter().sum::<f32>() + between * count.saturating_sub(1) as f32;
        let mut before = (0.0, 0.0);
        if let (Some(r), true) = (cross_room.or_else(|| self.least_inner(n, w)), o.wrap) {
            let free = r - total;
            match o.align_content {
                Put::Normal | Put::Stretch | Put::Auto => {
                    if free > 0.0 && count > 0 {
                        crosses.iter_mut().for_each(|c| *c += free / count as f32);
                    }
                }
                how => before = share(how, free, count, false),
            }
        }
        // --- Places
        let mut at = before.0;
        let cross_all: f32 = cross_room.unwrap_or(total.max(crosses.iter().sum::<f32>() + between * count.saturating_sub(1) as f32));
        let mut length = 0f32;
        for (l, &(a, b)) in lines.iter().enumerate() {
            let cross = crosses[l];
            for i in a..b {
                let put = Self::put_of(n, items[i].node);
                let it = &items[i];
                let auto = if col { it.auto[1] || it.auto[3] } else { it.auto[0] || it.auto[2] };
                let free = if col { it.node.style.own.width == Size::Auto } else { it.node.style.own.height == Size::Auto };
                let ratio = it.node.style.own.ratio.is_some() || matches!(&it.node.kind, Kind::Picture(Some(_)));
                let fill = matches!(put, Put::Stretch | Put::Normal | Put::Auto) && !auto && free && !(ratio && matches!(it.node.kind, Kind::Picture(_)) && put != Put::Stretch && !matches!(put, Put::Normal | Put::Auto));
                if fill {
                    let v = (cross - it.around.1).max(0.0);
                    let v = if col { let fr = sum(&self.frame(it.node, w)).0; self.bound_width(it.node, v, w, fr) } else { self.bound_height(it.node, v, h, sum(&self.frame(it.node, w)).1) };
                    if (v - it.cross).abs() > 0.01 {
                        let f = self.item_frag(&items[i], w, h, col, Some(v), given);
                        items[i].cross = v;
                        if col && room.is_none() {
                            items[i].size = f.h;
                        }
                        items[i].frag = Some(f);
                    }
                }
            }
            let line = &items[a..b];
            let used: f32 = line.iter().map(|i| i.size + i.around.0).sum::<f32>() + gap * (line.len() - 1) as f32;
            length = length.max(used);
            let main = room.unwrap_or_else(|| if col { self.least_inner(n, w).unwrap_or(used).max(used) } else { used });
            let free = main - used;
            let autos: usize = line.iter().map(|i| if col { i.auto[0] as usize + i.auto[2] as usize } else { i.auto[1] as usize + i.auto[3] as usize }).sum();
            let how = match o.justify_content {
                // Sides of the page, not of the line.
                Put::Left if !col => if rtl { Put::End } else { Put::Start },
                Put::Right if !col => if rtl { Put::Start } else { Put::End },
                p => p,
            };
            let (mut pos, space) = if autos > 0 && free > 0.0 { (0.0, 0.0) } else { share(how, free, line.len(), false) };
            let extra = if autos > 0 && free > 0.0 { free / autos as f32 } else { 0.0 };
            let base = line.iter().filter(|i| !col && Self::put_of(n, i.node) == Put::Baseline).map(|i| i.frag.as_ref().unwrap().baselines.0.unwrap_or(i.cross) + i.margin[0]).fold(0.0, f32::max);
            for it in line {
                let frag = it.frag.clone().unwrap();
                let put = Self::put_of(n, it.node);
                let (m0, m1, a0, a1, c0, c1, ca0, ca1) = if col {
                    (it.margin[0], it.margin[2], it.auto[0], it.auto[2], it.margin[3], it.margin[1], it.auto[3], it.auto[1])
                } else if rtl {
                    (it.margin[1], it.margin[3], it.auto[1], it.auto[3], it.margin[0], it.margin[2], it.auto[0], it.auto[2])
                } else {
                    (it.margin[3], it.margin[1], it.auto[3], it.auto[1], it.margin[0], it.margin[2], it.auto[0], it.auto[2])
                };
                pos += if a0 { extra } else { 0.0 } + if o.reverse { m1 } else { m0 };
                let mut x = pos;
                pos += it.size + if a1 { extra } else { 0.0 } + if o.reverse { m0 } else { m1 } + gap + space;
                if back {
                    x = main - x - it.size;
                }
                let free = cross - it.cross - it.around.1;
                let end = matches!(put, Put::End) != o.wrap_reverse && !matches!(put, Put::Center);
                let mut y = if ca0 || ca1 {
                    c0 + match (ca0, ca1) {
                        (true, true) => free.max(0.0) / 2.0,
                        (true, false) => free.max(0.0),
                        _ => 0.0,
                    }
                } else if put == Put::Center {
                    c0 + free / 2.0
                } else if put == Put::Baseline && !col {
                    base - frag.baselines.0.unwrap_or(it.cross)
                } else if col && rtl != end {
                    cross - it.cross - c1
                } else if end && !col {
                    cross - it.cross - c1
                } else {
                    c0
                };
                let line_at = if o.wrap_reverse { cross_all - at - cross } else { at };
                y += line_at;
                let (kx, ky) = if col { (y, x) } else { (x, y) };
                let mut kid = Kid { x: kx, y: ky, frag };
                f.baselines.0 = f.baselines.0.or(kid.frag.baselines.0.map(|b| b + kid.y));
                self.nudge(it.node, &mut kid, w, h);
                f.waiting.extend(kid.frag.waiting.iter().map(|p| (p.0 + kid.x, p.1 + kid.y, p.2)));
                f.kids.push(kid);
            }
            at += cross + between + before.1;
        }
        f.baselines.1 = f.baselines.0;
        f.h = if col { length } else { (at - between).max(0.0) };
        // Placed boxes start where the items do.
        for k in n.kids.iter().filter(|k| k.is_placed()) {
            let i = self.wait(k);
            f.waiting.push((0.0, 0.0, i));
        }
        f
    }

    /// The height of the content that a least height leaves.
    pub fn least_inner(&self, n: &Node, w: f32) -> Option<f32> {
        let frame = sum(&self.frame(n, w)).1;
        match &n.style.own.min_height {
            Size::Len(l) if !l.has_pct() => Some(self.bound_height(n, 0.0, None, frame) - frame),
            _ => None,
        }
    }

    fn said_height_max(&self, n: &Node) -> Option<f32> {
        match &n.style.own.max_height {
            Size::Len(l) if !l.has_pct() => Some(l.of(0.0)),
            _ => None,
        }
    }

    fn put_of(n: &Node, k: &Node) -> Put {
        match k.style.own.align_self {
            Put::Auto => match n.style.own.align_items {
                Put::Auto => Put::Stretch,
                p => p,
            },
            p => p,
        }
    }

    /// What an item wants along the line.
    fn item(&mut self, n: &'n Node, k: &'n Node, w: f32, h: Option<f32>) -> Item<'n> {
        let col = n.style.own.column;
        let o = &k.style.own;
        let margin = self.margins(k, w);
        let auto = std::array::from_fn(|i| o.margin[i] == Size::Auto);
        let frame = self.frame(k, w);
        let (fw, fh) = sum(&frame);
        let around = if col { (margin[0] + margin[2], margin[1] + margin[3]) } else { (margin[1] + margin[3], margin[0] + margin[2]) };
        let picture = matches!(k.kind, Kind::Picture(_) | Kind::Check(..) | Kind::Dot(_));
        // How long it is as it is.
        let natural = |e: &mut Self| -> f32 {
            if col {
                let s = e.across_space(n, k, w, h);
                e.layout(k, s).h
            } else if picture {
                e.replaced(k, w, h).0 + fw
            } else {
                e.inner_widths(k).1
            }
        };
        let said = |e: &mut Self, s: &Size| -> Option<f32> {
            let frame = if col { fh } else { fw };
            let room = if col { h } else { Some(w) };
            match s {
                Size::Auto => None,
                Size::Len(l) if l.has_pct() && room.is_none() => None,
                Size::Len(l) => {
                    let v = l.of(room.unwrap_or(0.0)).max(0.0);
                    Some(if k.style.own.border_box { v.max(frame) } else { v + frame })
                }
                Size::Min if !col => Some(e.inner_widths(k).0),
                _ => Some(natural(e)),
            }
        };
        let main = if col { &o.height } else { &o.width };
        let base = match &o.basis {
            Some(Size::Auto) | None => said(self, main),
            Some(b) => said(self, b),
        };
        let base = base.unwrap_or_else(|| natural(self));
        let (min, max) = if col { (&o.min_height, &o.max_height) } else { (&o.min_width, &o.max_width) };
        let max = said(self, max).unwrap_or(f32::INFINITY);
        let frame = if col { fh } else { fw };
        let min = match said(self, min) {
            Some(v) => v,
            None if *min == Size::Auto && !o.hidden => {
                // Not less than what is in it.
                let content = if col {
                    if picture { natural(self) } else { let s = self.across_space(n, k, w, h); self.layout(k, Space { fix_h: None, ..s }).h.min(f32::INFINITY) }
                } else if picture {
                    natural(self)
                } else {
                    self.content_least(k) + fw
                };
                let said = if pct(main) && col && h.is_none() { None } else { said(self, main) };
                said.map_or(content, |s| s.min(content)).min(max)
            }
            None => 0.0,
        }
        .max(frame);
        Item { node: k, margin, auto, base: base.max(frame), size: 0.0, min, max: max.max(min), around, frozen: false, cross: 0.0, frag: None }
    }

    /// The least width of what is in a box, whatever width it has.
    fn content_least(&mut self, k: &'n Node) -> f32 {
        if matches!(k.style.own.width, Size::Auto) {
            let f: f32 = [1, 3].iter().map(|&i| k.style.own.border[i] + if let Len::Px(p) = &k.style.own.padding[i] { *p } else { 0.0 }).sum();
            return (self.inner_widths(k).0 - f).max(0.0);
        }
        if Engine::is_text(k) {
            return self.content(k).widths(self).0;
        }
        k.kids.iter().filter(|c| !c.is_placed()).map(|c| self.outer_widths(c).0).fold(0.0, f32::max)
    }

    /// The space of an item of a column, as wide as it will be.
    fn across_space(&mut self, n: &'n Node, k: &'n Node, w: f32, h: Option<f32>) -> Space {
        let put = Self::put_of(n, k);
        let m = self.margins(k, w);
        let auto = k.style.own.margin[1] == Size::Auto || k.style.own.margin[3] == Size::Auto;
        let fill = matches!(put, Put::Stretch | Put::Normal | Put::Auto) && !auto && k.style.own.width == Size::Auto && !matches!(k.kind, Kind::Picture(_) | Kind::Check(..) | Kind::Dot(_));
        let frame = sum(&self.frame(k, w)).0;
        let fix_w = if fill { Some(self.bound_width(k, w - m[1] - m[3], w, frame)) } else { None };
        Space { w, h, fix_w, shrink: true, ..Space::default() }
    }

    fn item_frag(&mut self, it: &Item<'n>, w: f32, h: Option<f32>, col: bool, cross: Option<f32>, (firm, said): (bool, bool)) -> Rc<Frag> {
        let s = Space { w, h, shrink: true, firm, said, ..Space::default() };
        let s = if col { Space { fix_h: firm.then_some(it.size), fix_w: cross, ..s } } else { Space { fix_w: Some(it.size), fix_h: cross, ..s } };
        self.layout(it.node, s)
    }
}

/// Grows or shrinks the items of a line to fill the room.
fn stretch(line: &mut [Item], room: f32) {
    let hypo = |i: &Item| i.base.min(i.max).max(i.min);
    let total: f32 = line.iter().map(|i| hypo(i) + i.around.0).sum();
    let grow = total < room;
    for i in line.iter_mut() {
        i.size = hypo(i);
        let factor = if grow { i.node.style.own.grow } else { i.node.style.own.shrink };
        i.frozen = factor == 0.0 || grow && i.base > i.size || !grow && i.base < i.size;
    }
    let first: f32 = room - line.iter().map(|i| if i.frozen { i.size } else { i.base } + i.around.0).sum::<f32>();
    for _ in 0..line.len() + 1 {
        if line.iter().all(|i| i.frozen) {
            break;
        }
        let mut free = room - line.iter().map(|i| if i.frozen { i.size } else { i.base } + i.around.0).sum::<f32>();
        let factors: f32 = line.iter().filter(|i| !i.frozen).map(|i| if grow { i.node.style.own.grow } else { i.node.style.own.shrink }).sum();
        if factors < 1.0 && (first * factors).abs() < free.abs() {
            free = first * factors;
        }
        let scaled: f32 = line.iter().filter(|i| !i.frozen).map(|i| i.node.style.own.shrink * i.base).sum();
        let mut off = 0.0;
        let mut wanted = Vec::new();
        for i in line.iter_mut().filter(|i| !i.frozen) {
            let v = if free == 0.0 {
                i.base
            } else if grow {
                i.base + free * i.node.style.own.grow / factors
            } else if scaled > 0.0 {
                i.base + free * i.node.style.own.shrink * i.base / scaled
            } else {
                i.base
            };
            i.size = v.min(i.max).max(i.min);
            off += i.size - v;
            wanted.push(v);
        }
        for (i, v) in line.iter_mut().filter(|i| !i.frozen).zip(wanted) {
            i.frozen = off == 0.0 || off > 0.0 && i.size > v || off < 0.0 && i.size < v;
        }
    }
}
