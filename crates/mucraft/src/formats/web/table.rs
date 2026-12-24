//! Tables: the widths of columns from what is in their cells, the heights
//! of rows, and cells that go over several of them.

use super::boxes::places;
use super::layout::{sum, Engine, Frag, Kid, Space, Stroke, What};
use super::style::*;
use super::tree::Node;
use super::value::{Len, Size};
use std::rc::Rc;

struct Cell<'n> {
    node: &'n Node,
    row: usize,
    col: usize,
    rows: usize,
    cols: usize,
}

pub struct Grid<'n> {
    cells: Vec<Cell<'n>>,
    groups: Vec<(&'n Node, Vec<&'n Node>)>,
    captions: Vec<&'n Node>,
    /// The boxes of columns and groups of them: first, how many.
    columns: Vec<(&'n Node, usize, usize)>,
    rows: usize,
    cols: usize,
}

/// What a column asks for.
#[derive(Clone, Copy, Default, Debug)]
struct Want {
    min: f32,
    max: f32,
    fixed: bool,
    part: Option<f32>,
}

impl<'n> Grid<'n> {
    fn new(n: &'n Node) -> Grid<'n> {
        let is_group = |k: &&Node| matches!(k.style.own.display, Display::RowGroup | Display::HeadGroup | Display::FootGroup) && !k.is_placed();
        // The head comes first and the foot last, wherever they are.
        let of = |d: Display| n.kids.iter().filter(is_group).filter(move |k| k.style.own.display == d);
        let head = of(Display::HeadGroup).next();
        let foot = of(Display::FootGroup).next();
        let special = |k: &&Node| head.is_some_and(|h| std::ptr::eq(h, *k)) || foot.is_some_and(|f| std::ptr::eq(f, *k));
        let order: Vec<&Node> = head.into_iter().chain(n.kids.iter().filter(is_group).filter(|k| !special(k))).chain(foot).collect();
        let (at, rows, mut cols) = places(order.iter().copied());
        let mut cells = Vec::with_capacity(at.len());
        let mut groups = Vec::new();
        let mut it = at.into_iter();
        for g in order {
            let list: Vec<&Node> = g.kids.iter().filter(|r| !r.is_placed()).collect();
            for r in &list {
                for k in r.kids.iter().filter(|k| !k.is_placed()) {
                    let (row, col, rows, cols) = it.next().unwrap();
                    cells.push(Cell { node: k, row, col, rows, cols });
                }
            }
            groups.push((g, list));
        }
        let mut columns = Vec::new();
        let mut c = 0;
        for k in &n.kids {
            match k.style.own.display {
                Display::Column => {
                    columns.push((k, c, k.span.0 as usize));
                    c += k.span.0 as usize;
                }
                Display::ColumnGroup => {
                    let first = c;
                    let inner: Vec<&Node> = k.kids.iter().filter(|k| k.style.own.display == Display::Column).collect();
                    let at = columns.len();
                    for k in &inner {
                        columns.push((*k, c, k.span.0 as usize));
                        c += k.span.0 as usize;
                    }
                    if inner.is_empty() {
                        c += k.span.0 as usize;
                    }
                    columns.insert(at, (k, first, c - first));
                }
                _ => {}
            }
        }
        if cols > 0 {
            cols = cols.max(c.min(2000));
        }
        Grid { cells, groups, captions: n.kids.iter().filter(|k| k.style.own.display == Display::Caption && !k.is_placed()).collect(), columns, rows, cols }
    }
}

impl<'n> Engine<'n> {
    fn grid_of(&mut self, n: &'n Node) -> Rc<Grid<'n>> {
        if let Some(g) = self.tables.get(&(n as *const Node)) {
            return g.clone();
        }
        let g = Rc::new(Grid::new(n));
        self.tables.insert(n, g.clone());
        g
    }

    /// What the columns ask for.
    fn wants(&mut self, n: &'n Node, g: &Grid<'n>) -> Vec<Want> {
        let mut v = vec![Want::default(); g.cols];
        let gap = n.style.text.spacing.0;
        let said = |s: &Style, frame: f32| match &s.own.width {
            Size::Len(Len::Pct(p)) => (None, Some(*p)),
            Size::Len(l) if !l.has_pct() => (Some(if s.own.border_box { l.of(0.0).max(frame) } else { l.of(0.0) + frame }), None),
            _ => (None, None),
        };
        for &(k, first, count) in &g.columns {
            if k.style.own.display == Display::ColumnGroup && g.columns.iter().any(|c| c.0.style.own.display == Display::Column && (first..first + count).contains(&c.1)) {
                continue;
            }
            let (px, part) = said(&k.style, 0.0);
            for w in v.iter_mut().skip(first).take(count) {
                if let Some(px) = px {
                    (w.max, w.fixed) = (w.max.max(px), true);
                }
                w.part = w.part.or(part);
            }
        }
        for c in g.cells.iter().filter(|c| c.cols == 1) {
            let frame = sum(&self.frame(c.node, 0.0)).0;
            let (a, b) = self.inner_widths(c.node);
            let (px, part) = said(&c.node.style, frame);
            let (content, _) = self.cell_least(c.node);
            let w = &mut v[c.col];
            w.min = w.min.max(if px.is_some() { content } else { a });
            match px {
                Some(px) => {
                    let px = px.max(content);
                    if !w.fixed {
                        w.fixed = true;
                        w.max = px.max(w.min);
                    }
                    w.max = w.max.max(px);
                }
                None if !w.fixed => w.max = w.max.max(b),
                None => {}
            }
            if let Some(p) = part {
                w.part = Some(w.part.unwrap_or(0.0).max(p));
            }
        }
        v.iter_mut().for_each(|w| w.max = w.max.max(w.min));
        // Cells over several columns: what they need more goes to those
        // that are not fixed, by how wide they are.
        let mut wide: Vec<&Cell> = g.cells.iter().filter(|c| c.cols > 1).collect();
        wide.sort_by_key(|c| c.cols);
        for c in wide {
            let frame = sum(&self.frame(c.node, 0.0)).0;
            let (mut a, mut b) = self.inner_widths(c.node);
            let (px, part) = said(&c.node.style, frame);
            if let Some(px) = px {
                (a, b) = (self.cell_least(c.node).0, px);
            }
            let cols = &mut v[c.col..c.col + c.cols];
            let gaps = gap * (c.cols - 1) as f32;
            if let Some(p) = part {
                let have: f32 = cols.iter().filter_map(|w| w.part).sum();
                let free: Vec<usize> = (0..cols.len()).filter(|&i| cols[i].part.is_none()).collect();
                if p > have && !free.is_empty() {
                    let total: f32 = free.iter().map(|&i| cols[i].max).sum();
                    let n = free.len() as f32;
                    for &i in &free {
                        let k = if total > 0.0 { cols[i].max / total } else { 1.0 / n };
                        cols[i].part = Some((p - have) * k);
                    }
                }
            }
            for least in [true, false] {
                let get = |w: &Want| if least { w.min } else { w.max };
                let need = (if least { a } else { b }) - gaps - cols.iter().map(get).sum::<f32>();
                if need <= 0.0 {
                    continue;
                }
                let mut open: Vec<usize> = (0..cols.len()).filter(|&i| !cols[i].fixed && cols[i].part.is_none()).collect();
                if open.is_empty() {
                    open = (0..cols.len()).collect();
                }
                let total: f32 = open.iter().map(|&i| cols[i].max).sum();
                let n = open.len() as f32;
                for &i in &open {
                    let more = need * if total > 0.0 { cols[i].max / total } else { 1.0 / n };
                    if least { cols[i].min += more } else { cols[i].max += more }
                }
            }
            cols.iter_mut().for_each(|w| w.max = w.max.max(w.min));
        }
        v
    }

    /// The width that the content of a cell needs, whatever its style says.
    fn cell_least(&mut self, n: &'n Node) -> (f32, f32) {
        let frame = sum(&self.frame(n, 0.0)).0;
        if n.kids.is_empty() {
            return (frame, frame);
        }
        if Engine::is_text(n) {
            let (a, b) = self.content(n).widths(self);
            return (a + frame, b + frame);
        }
        let mut v = (0f32, 0f32);
        for k in n.kids.iter().filter(|k| !k.is_placed()) {
            let (a, b) = self.outer_widths(k);
            v = (v.0.max(a), v.1.max(b));
        }
        (v.0 + frame, v.1 + frame)
    }

    pub fn table_widths(&mut self, n: &'n Node) -> (f32, f32) {
        let g = self.grid_of(n);
        let gaps = if g.cols > 0 { n.style.text.spacing.0 * (g.cols + 1) as f32 } else { 0.0 };
        let w = self.wants(n, &g);
        let min: f32 = w.iter().map(|w| w.min).sum();
        let mut max: f32 = w.iter().map(|w| w.max).sum();
        // Wide enough for the parts in percent.
        let parts: f32 = w.iter().filter_map(|w| w.part).sum();
        for w in &w {
            if let Some(p) = w.part.filter(|p| *p > 0.0) {
                max = max.max(w.max / p.min(1.0));
            }
        }
        if parts > 0.0 && parts < 1.0 {
            let rest: f32 = w.iter().filter(|w| w.part.is_none()).map(|w| w.max).sum();
            max = max.max(rest / (1.0 - parts));
        }
        let captions: f32 = g.captions.iter().map(|c| self.outer_widths(c).0).fold(0.0, f32::max);
        ((min + gaps).max(captions), (max + gaps).max(captions).min(1e6))
    }

    /// Shares the room out to the columns.
    fn column_widths(&mut self, n: &'n Node, g: &Grid<'n>, room: f32) -> Vec<f32> {
        let o = &n.style.own;
        if g.cols == 0 {
            return Vec::new();
        }
        if o.fixed_table && o.width != Size::Auto {
            // Only the columns and the first row say how wide they are.
            let mut v: Vec<Option<f32>> = vec![None; g.cols];
            let first = g.cells.iter().filter(|c| c.row == 0).map(|c| (&c.node.style, c.col, c.cols, sum(&self.frame(c.node, room)).0));
            let all: Vec<_> = g.columns.iter().map(|c| (&c.0.style, c.1, c.2, 0.0)).chain(first).collect();
            for (s, at, count, frame) in all {
                let Size::Len(l) = &s.own.width else { continue };
                let w = l.of(room);
                let w = if s.own.border_box || l.has_pct() { w.max(frame) } else { w + frame };
                let open = (at..(at + count).min(g.cols)).filter(|&i| v[i].is_none()).count();
                let gaps = n.style.text.spacing.0 * (count.max(1) - 1) as f32;
                for c in v.iter_mut().skip(at).take(count).filter(|c| c.is_none()) {
                    *c = Some((w - gaps).max(0.0) / open as f32);
                }
            }
            let used: f32 = v.iter().flatten().sum();
            let open = v.iter().filter(|c| c.is_none()).count();
            if open == 0 {
                let k = if used > 0.0 { (room / used).max(1.0) } else { 1.0 };
                return v.into_iter().map(|c| c.unwrap() * k).collect();
            }
            let each = ((room - used) / open as f32).max(0.0);
            return v.into_iter().map(|c| c.unwrap_or(each)).collect();
        }
        let w = self.wants(n, g);
        let mut v: Vec<f32> = w.iter().map(|w| w.min).collect();
        let total: f32 = v.iter().sum();
        if total >= room {
            return v;
        }
        // Four guesses, each wider than the one before: the least, parts in
        // percent, fixed ones too, and the greatest.
        let mut parts = 0.0;
        let part = |i: usize, parts: &mut f32| {
            w[i].part.map(|p| {
                let p = p.min((1.0 - *parts).max(0.0));
                *parts += p;
                (p * room).max(w[i].min)
            })
        };
        let pct: Vec<Option<f32>> = (0..w.len()).map(|i| part(i, &mut parts)).collect();
        let guess = |k: usize| -> Vec<f32> {
            (0..w.len())
                .map(|i| match (pct[i], k) {
                    (Some(p), _) => p,
                    (_, 1) => w[i].min,
                    (_, 2) => if w[i].fixed { w[i].max } else { w[i].min },
                    _ => w[i].max,
                })
                .collect()
        };
        let mut low = v.clone();
        for k in 1..4 {
            let high = guess(k);
            let (a, b): (f32, f32) = (low.iter().sum(), high.iter().sum());
            if b >= room {
                let t = if b > a { (room - a) / (b - a) } else { 0.0 };
                return low.iter().zip(&high).map(|(l, h)| l + (h - l) * t).collect();
            }
            low = high;
        }
        // More room than anyone asks for.
        v = low;
        let more = room - v.iter().sum::<f32>();
        let free: Vec<usize> = (0..w.len()).filter(|&i| pct[i].is_none() && !w[i].fixed).collect();
        let fixed: Vec<usize> = (0..w.len()).filter(|&i| pct[i].is_none() && w[i].fixed).collect();
        let list = if !free.is_empty() {
            free
        } else if !fixed.is_empty() {
            fixed
        } else if pct.iter().any(|p| p.is_some_and(|p| p > 0.0)) {
            (0..w.len()).filter(|&i| pct[i].is_some()).collect()
        } else {
            (0..w.len()).collect()
        };
        let total: f32 = list.iter().map(|&i| v[i]).sum();
        let count = list.len() as f32;
        for &i in &list {
            v[i] += more * if total > 0.0 { v[i] / total } else { 1.0 / count };
        }
        v
    }

    /// A cell with its content moved down in a higher box.
    fn stretch(&mut self, c: &Cell<'n>, f: &Rc<Frag>, h: f32, w: f32, base: Option<f32>) -> Rc<Frag> {
        // What is as high as the cell is laid out again.
        let full = c.node.kids.iter().any(|k| matches!(&k.style.own.height, Size::Len(l) if l.has_pct()));
        if full && h > f.h + 0.01 {
            return self.layout(c.node, Space { w, h: None, fix_w: Some(f.w), fix_h: Some(h), shrink: false, firm: true, said: false });
        }
        let free = h - f.h + f.spare;
        let dy = match c.node.style.own.valign {
            VAlign::Middle => free / 2.0,
            VAlign::Bottom => free,
            VAlign::Top => 0.0,
            _ => base.map_or(0.0, |b| b - f.baselines.0.unwrap_or(b)).clamp(0.0, free.max(0.0)),
        };
        if free.abs() < 0.01 && dy == 0.0 {
            return f.clone();
        }
        let mut n = Frag::new(f.w, h, f.style.clone(), What::Box);
        n.kids = f.kids.iter().map(|k| Kid { x: k.x, y: k.y + dy, frag: k.frag.clone() }).collect();
        let up = |b: Option<f32>| b.map(|b| b + dy);
        n.baselines = (up(f.baselines.0), up(f.baselines.1));
        n.waiting = f.waiting.iter().map(|w| (w.0, w.1 + dy, w.2)).collect();
        n.names = f.names.clone();
        n.heading = f.heading.clone();
        n.frame = f.frame;
        Rc::new(n)
    }

    /// Lays out a table with its border as wide as `width`.
    pub fn table(&mut self, n: &'n Node, width: f32, said: Option<f32>, s: Space) -> Frag {
        let g = self.grid_of(n);
        let frame = self.frame(n, s.w);
        let (fw, fh) = sum(&frame);
        let gap = n.style.text.spacing;
        let room = (width - fw - if g.cols > 0 { gap.0 * (g.cols + 1) as f32 } else { 0.0 }).max(0.0);
        let cols = self.column_widths(n, &g, room);
        let rtl = n.style.text.rtl;
        let inner = cols.iter().sum::<f32>() + if g.cols > 0 { gap.0 * (g.cols + 1) as f32 } else { 0.0 };
        let width = width.max(inner + fw);
        // Where each column starts.
        let mut xs = Vec::with_capacity(cols.len());
        let mut x = frame[3] + gap.0;
        for w in &cols {
            xs.push(x);
            x += w + gap.0;
        }
        if rtl {
            for (x, w) in xs.iter_mut().zip(&cols) {
                *x = width - *x - w;
            }
        }
        let span = |c: &Cell| {
            let last = (c.col + c.cols).min(g.cols) - 1;
            let w = cols[c.col..=last].iter().sum::<f32>() + gap.0 * (last - c.col) as f32;
            (if rtl { xs[last] } else { xs[c.col] }, w)
        };
        // --- Heights
        let mut made: Vec<Rc<Frag>> = Vec::with_capacity(g.cells.len());
        for c in &g.cells {
            let (_, w) = span(c);
            made.push(self.layout(c.node, Space { w, h: None, fix_w: Some(w), ..Space::default() }));
        }
        let mut heights = vec![0f32; g.rows];
        let mut bases = vec![0f32; g.rows];
        let mut asked = vec![false; g.rows];
        let based = |c: &Cell| !matches!(c.node.style.own.valign, VAlign::Middle | VAlign::Bottom | VAlign::Top);
        let mut r = 0;
        for (_, rows) in &g.groups {
            for row in rows {
                if let Some(h) = self.said_height(row, said, 0.0) {
                    (heights[r], asked[r]) = (h, true);
                }
                r += 1;
            }
        }
        for (c, f) in g.cells.iter().zip(&made) {
            if based(c) && c.rows == 1 {
                if let Some(b) = f.baselines.0 {
                    bases[c.row] = bases[c.row].max(b);
                }
            }
        }
        for (c, f) in g.cells.iter().zip(&made).filter(|c| c.0.rows == 1) {
            let mut h = f.h;
            if based(c) {
                if let Some(b) = f.baselines.0 {
                    h += bases[c.row] - b;
                }
            }
            heights[c.row] = heights[c.row].max(h);
        }
        let mut tall: Vec<(&Cell, f32)> = g.cells.iter().zip(&made).filter(|c| c.0.rows > 1).map(|(c, f)| (c, f.h)).collect();
        tall.sort_by_key(|c| c.0.rows);
        for (c, h) in tall {
            let rows = &mut heights[c.row..c.row + c.rows];
            let need = h - rows.iter().sum::<f32>() - gap.1 * (c.rows - 1) as f32;
            if need > 0.0 {
                let total: f32 = rows.iter().sum();
                let count = rows.len() as f32;
                rows.iter_mut().for_each(|r| *r += need * if total > 0.0 { *r / total } else { 1.0 / count });
            }
        }
        // --- The captions are outside the border
        let mut f = Frag::new(width, 0.0, n.style.clone(), What::Box);
        let gaps = if g.rows > 0 { gap.1 * (g.rows + 1) as f32 } else { 0.0 };
        let total = heights.iter().sum::<f32>() + gaps + fh;
        let least = self.bound_height(n, said.unwrap_or(0.0).max(total), s.h, fh);
        if least > total + 0.01 && g.rows > 0 {
            let more = least - total;
            let free: Vec<usize> = (0..g.rows).filter(|&r| !asked[r]).collect();
            let list = if free.is_empty() { (0..g.rows).collect() } else { free };
            let sum: f32 = list.iter().map(|&r| heights[r]).sum();
            let count = list.len() as f32;
            for &r in &list {
                heights[r] += more * if sum > 0.0 { heights[r] / sum } else { 1.0 / count };
            }
        }
        let mut ys = Vec::with_capacity(g.rows);
        let mut y = frame[0] + gap.1;
        for h in &heights {
            ys.push(y);
            y += h + gap.1;
        }
        let height = if g.rows > 0 { y + frame[2] } else { least };
        // --- Boxes
        for &(k, first, count) in &g.columns {
            if first >= g.cols || k.style.own.back[3] == 0 && k.style.own.layers.is_empty() {
                continue;
            }
            let last = (first + count).min(g.cols).max(first + 1) - 1;
            let (a, b) = (xs[first].min(xs[last]), (xs[first] + cols[first]).max(xs[last] + cols[last]));
            f.kids.push(Kid { x: a, y: frame[0] + gap.1, frag: Rc::new(Frag::new(b - a, height - fh - 2.0 * gap.1, k.style.clone(), What::Box)) });
        }
        let mut waiting = Vec::new();
        let mut cells = g.cells.iter().zip(made).peekable();
        let mut r = 0;
        let (left, across) = (frame[3] + gap.0, (inner - 2.0 * gap.0).max(0.0));
        for (gi, (group, rows)) in g.groups.iter().enumerate() {
            if rows.is_empty() {
                continue;
            }
            let top = ys[r];
            let end = ys[r + rows.len() - 1] + heights[r + rows.len() - 1];
            let mut gf = Frag::new(across, end - top, group.style.clone(), What::Box);
            gf.names = group.names.clone();
            for row in rows {
                let mut rf = Frag::new(across, heights[r], row.style.clone(), What::Box);
                rf.names = row.names.clone();
                while let Some((c, f)) = cells.next_if(|c| c.0.row == r) {
                    let (x, w) = span(c);
                    let h = heights[r..r + c.rows].iter().sum::<f32>() + gap.1 * (c.rows - 1) as f32;
                    let base = (based(c)).then_some(bases[r]);
                    let cf = self.stretch(c, &f, h, w, base);
                    rf.waiting.extend(cf.waiting.iter().map(|p| (p.0 + x - left, p.1, p.2)));
                    rf.baselines.0 = rf.baselines.0.or(cf.baselines.0);
                    let mut kid = Kid { x: x - left, y: 0.0, frag: cf };
                    self.nudge(c.node, &mut kid, across, None);
                    rf.kids.push(kid);
                }
                f.baselines.0 = f.baselines.0.or(rf.baselines.0.map(|b| b + ys[r]));
                self.place(row, &mut rf);
                gf.waiting.extend(std::mem::take(&mut rf.waiting).into_iter().map(|p| (p.0, p.1 + ys[r] - top, p.2)));
                let mut kid = Kid { x: 0.0, y: ys[r] - top, frag: Rc::new(rf) };
                self.nudge(row, &mut kid, across, None);
                gf.kids.push(kid);
                r += 1;
            }
            if gi == 0 && group.style.own.display == Display::HeadGroup && g.groups.len() > 1 {
                f.head = f.kids.len() + 1;
            }
            if gi + 1 == g.groups.len() && group.style.own.display == Display::FootGroup && gi > 0 {
                f.foot = f.kids.len() + 1;
            }
            self.place(group, &mut gf);
            waiting.extend(std::mem::take(&mut gf.waiting).into_iter().map(|p| (p.0 + left, p.1 + top, p.2)));
            f.kids.push(Kid { x: left, y: top, frag: Rc::new(gf) });
        }
        f.waiting = waiting;
        // --- Lines that cells share
        if let Some(shared) = &n.shared {
            let at_x = |c: usize| if c < g.cols { if rtl { xs[c] + cols[c] } else { xs[c] } } else if rtl { xs[g.cols - 1] } else { xs[g.cols - 1] + cols[g.cols - 1] };
            let at_y = |r: usize| if r < g.rows { ys[r] } else { ys[g.rows - 1] + heights[g.rows - 1] };
            let mut v: Vec<(usize, Stroke)> = Vec::new();
            if g.rows > 0 && g.cols > 0 {
                let seen = |e: &super::boxes::Edge| !matches!(e.1, Pen::None | Pen::Hidden) && e.0 > 0.0;
                for (r, row) in shared.rows.iter().enumerate() {
                    let mut c = 0;
                    while c < row.len() {
                        let first = c;
                        while c < row.len() && row[c] == row[first] {
                            c += 1;
                        }
                        let e = row[first];
                        if seen(&e) {
                            // Corners are filled by the lines across.
                            let cap = |c: usize| {
                                let side = |r: Option<usize>| r.and_then(|r| shared.cols[c].get(r)).filter(|e| seen(e)).map_or(0.0, |e| e.0);
                                side(r.checked_sub(1)).max(side(Some(r))) / 2.0
                            };
                            let (a, b) = (at_x(first), at_x(c));
                            let sign = if rtl { -1.0 } else { 1.0 };
                            v.push((r.saturating_sub((r == g.rows) as usize), Stroke { from: (a - sign * cap(first), at_y(r)), to: (b + sign * cap(c), at_y(r)), width: e.0, pen: e.1, color: e.2 }));
                        }
                    }
                }
                for (c, col) in shared.cols.iter().enumerate() {
                    for (r, e) in col.iter().enumerate().filter(|e| seen(e.1)) {
                        v.push((r, Stroke { from: (at_x(c), at_y(r)), to: (at_x(c), at_y(r + 1)), width: e.0, pen: e.1, color: e.2 }));
                    }
                }
            }
            // With each group its own, for they may go to other pages. Which
            // rows the group of each row has:
            let mut of: Vec<std::ops::Range<usize>> = Vec::with_capacity(g.rows);
            for (_, rows) in &g.groups {
                let r = of.len();
                of.extend(rows.iter().map(|_| r..r + rows.len()));
            }
            let mut lines: Vec<Vec<Stroke>> = vec![Vec::new(); g.rows];
            for (r, s) in v {
                let Some(group) = of.get(r) else { continue };
                // The last one that starts at the line or over it.
                let top = s.from.1.min(s.to.1);
                let row = group.start + ys[group.clone()].partition_point(|y| top >= y - 0.01).saturating_sub(1);
                let y = ys[row];
                lines[row].push(Stroke { from: (s.from.0 - left, s.from.1 - y), to: (s.to.0 - left, s.to.1 - y), ..s });
            }
            let mut lines = lines.into_iter();
            let mut styles = Styles::default();
            // Into the boxes of the rows.
            let mut groups = f.kids.iter_mut().filter(|k| matches!(k.frag.style.own.display, Display::RowGroup | Display::HeadGroup | Display::FootGroup));
            for (_, rows) in g.groups.iter().filter(|g| !g.1.is_empty()) {
                let list: Vec<Vec<Stroke>> = lines.by_ref().take(rows.len()).collect();
                let Some(gk) = groups.next() else { break };
                let Some(gf) = Rc::get_mut(&mut gk.frag) else { continue };
                for (row, strokes) in gf.kids.iter_mut().zip(list) {
                    let Some(rf) = Rc::get_mut(&mut row.frag) else { continue };
                    let (w, h, st) = (rf.w, rf.h, styles.child(&rf.style));
                    rf.kids.push(Kid { x: 0.0, y: 0.0, frag: Rc::new(Frag::new(w, h, st, What::Rules(strokes))) });
                }
            }
        }
        f.h = height;
        if g.captions.is_empty() {
            return f;
        }
        // A box around the table and its captions.
        let mut own = (*n.style).clone();
        own.own = Own { display: Display::Block, ..Own::default() };
        let mut out = Frag::new(width, 0.0, Rc::new(own), What::Line);
        let mut y = 0.0;
        for below in [false, true] {
            if below {
                f.frame = frame;
                let h = f.h;
                out.waiting.extend(f.waiting.iter().map(|w| (w.0, w.1 + y, w.2)));
                f.waiting.clear();
                out.baselines.0 = f.baselines.0.map(|b| b + y);
                let body = std::mem::replace(&mut f, Frag::new(0.0, 0.0, n.style.clone(), What::Box));
                out.kids.push(Kid { x: 0.0, y, frag: Rc::new(body) });
                y += h;
            }
            for c in g.captions.iter().filter(|c| c.style.text.caption_below == below) {
                let m = self.margins(c, width);
                let k = self.layout(c, Space { w: width, fix_w: Some((width - m[1] - m[3]).max(0.0)), ..Space::default() });
                out.kids.push(Kid { x: m[3], y: y + m[0], frag: k.clone() });
                y += k.h + m[0] + m[2];
            }
        }
        out.h = y;
        out
    }
}
