//! Puts the tree of boxes in order before it is laid out: boxes that rules
//! of CSS ask for around text beside blocks and around parts of tables,
//! and the lines that cells of a table share.

use super::color::Color;
use super::style::*;
use super::tree::{Kind, Node};
use super::value::Len;
use std::rc::Rc;

/// A line between cells: its width, pen and colour.
pub type Edge = (f32, Pen, Color);

/// The shared lines of a table: over each cell of each row and under the
/// last, and before each and after the last.
#[derive(Default)]
pub struct Shared {
    pub rows: Vec<Vec<Edge>>,
    pub cols: Vec<Vec<Edge>>,
}

fn restyle(n: &mut Node, f: impl FnOnce(&mut Style)) {
    f(Rc::make_mut(&mut n.style));
}

fn part_of_table(d: Display) -> bool {
    matches!(d, Display::Row | Display::RowGroup | Display::HeadGroup | Display::FootGroup | Display::Cell | Display::Column | Display::ColumnGroup | Display::Caption)
}

fn is_group(d: Display) -> bool {
    matches!(d, Display::RowGroup | Display::HeadGroup | Display::FootGroup)
}

/// Puts runs of children for which `test` is false into boxes of their own.
fn wrap(kids: &mut Vec<Node>, style: &Style, display: Display, test: impl Fn(&Node) -> bool, inner: impl Fn(Vec<Node>, &Style) -> Vec<Node>) {
    if kids.iter().all(&test) {
        return;
    }
    let mut out: Vec<Node> = Vec::with_capacity(kids.len());
    let mut run: Vec<Node> = Vec::new();
    let end = |run: &mut Vec<Node>, out: &mut Vec<Node>| {
        if run.iter().all(|n| n.is_blank()) {
            run.clear();
        } else {
            let r = inner(std::mem::take(run), style);
            out.push(Node::around(style, display, r));
        }
    };
    for k in std::mem::take(kids) {
        if test(&k) {
            end(&mut run, &mut out);
            out.push(k);
        } else {
            run.push(k);
        }
    }
    end(&mut run, &mut out);
    *kids = out;
}

/// Whether there is a block in an inline box.
fn has_block(n: &Node) -> bool {
    n.style.own.display == Display::Inline && matches!(n.kind, Kind::Box) && !n.is_out() && n.kids.iter().any(|k| k.is_block() && !k.is_out() || has_block(k))
}

/// Cuts inline boxes around the blocks in them.
fn split(kids: Vec<Node>) -> Vec<Node> {
    let mut out = Vec::with_capacity(kids.len());
    for mut k in kids {
        if !has_block(&k) {
            out.push(k);
            continue;
        }
        let inner = split(std::mem::take(&mut k.kids));
        let mut run: Vec<Node> = Vec::new();
        let mut first = true;
        let mut end = |run: &mut Vec<Node>, out: &mut Vec<Node>| {
            let mut part = Node::new(k.style.clone(), Kind::Box);
            if std::mem::take(&mut first) {
                part.names = std::mem::take(&mut k.names);
            }
            part.kids = std::mem::take(run);
            if !part.kids.iter().all(|n| n.is_blank()) || !part.names.is_empty() {
                out.push(part);
            }
        };
        for i in inner {
            if i.is_block() && !i.is_out() {
                end(&mut run, &mut out);
                out.push(i);
            } else {
                run.push(i);
            }
        }
        end(&mut run, &mut out);
    }
    out
}

pub fn arrange(n: &mut Node) {
    arrange_in(n, 0);
    // What goes beyond the root is cut by the window only, and so is what
    // goes beyond the body when the root says nothing: paper has none.
    let of = if n.style.own.hidden { Some(n) } else { n.kids.iter_mut().find(|k| matches!(k.kind, Kind::Box)) };
    if let Some(n) = of.filter(|n| n.style.own.hidden) {
        restyle(n, |s| (s.own.hidden, s.own.only_cut) = (false, false));
    }
}

fn arrange_in(n: &mut Node, depth: u32) {
    if depth > super::DEEP {
        n.kids.clear();
        return;
    }
    // A box that lines go through, but that is the base of others.
    let o = &n.style.own;
    if o.display == Display::Inline && matches!(n.kind, Kind::Box) && o.position == Position::Relative && n.kids.iter().any(|k| k.is_placed()) {
        restyle(n, |s| s.own.display = Display::InlineBlock);
    }
    let style = n.style.clone();
    let d = style.own.display;
    let same = |k: Vec<Node>, _: &Style| k;
    match d {
        Display::Table | Display::InlineTable => {
            let caption = |d: Display| matches!(d, Display::Caption | Display::Column | Display::ColumnGroup);
            n.kids.retain(|k| !k.is_blank());
            // Cells and text without a row, then rows without a group.
            wrap(&mut n.kids, &style, Display::Row, |k| !k.is_placed() && matches!(k.kind, Kind::Box) && (caption(k.style.own.display) || is_group(k.style.own.display) || k.style.own.display == Display::Row), same);
            wrap(&mut n.kids, &style, Display::RowGroup, |k| caption(k.style.own.display) || is_group(k.style.own.display), same);
        }
        _ if is_group(d) => {
            n.kids.retain(|k| !k.is_blank());
            wrap(&mut n.kids, &style, Display::Row, |k| !k.is_placed() && k.style.own.display == Display::Row && matches!(k.kind, Kind::Box), same);
        }
        Display::Row => {
            n.kids.retain(|k| !k.is_blank());
            wrap(&mut n.kids, &style, Display::Cell, |k| !k.is_placed() && k.style.own.display == Display::Cell && matches!(k.kind, Kind::Box), same);
        }
        Display::ColumnGroup | Display::Column => {}
        _ if matches!(n.kind, Kind::Legend) => {}
        _ => {
            // Parts of a table without one.
            if n.kids.iter().any(|k| part_of_table(k.style.own.display) && matches!(k.kind, Kind::Box) && !k.is_out()) {
                n.kids.retain(|k| !matches!(k.style.own.display, Display::Column | Display::ColumnGroup) || !matches!(k.kind, Kind::Box));
                let t = if d == Display::Inline { Display::InlineTable } else { Display::Table };
                wrap(&mut n.kids, &style, t, |k| !(part_of_table(k.style.own.display) && matches!(k.kind, Kind::Box) && !k.is_out() || k.is_blank()), same);
            }
            match d {
                Display::Flex | Display::InlineFlex | Display::Grid | Display::InlineGrid => {
                    n.kids.retain(|k| !k.is_blank());
                    wrap(&mut n.kids, &style, Display::Block, |k| !matches!(k.kind, Kind::Text(_) | Kind::Break | Kind::Chance), same);
                    for k in &mut n.kids {
                        let d = k.style.own.display;
                        if d.inline() || k.style.own.float != Side::None {
                            restyle(k, |s| {
                                s.own.float = Side::None;
                                s.own.display = match d {
                                    Display::InlineFlex => Display::Flex,
                                    Display::InlineGrid => Display::Grid,
                                    Display::InlineTable => Display::Table,
                                    d if d.inline() => Display::Block,
                                    d => d,
                                };
                            });
                        }
                    }
                    let mut v: Vec<Node> = std::mem::take(&mut n.kids);
                    v.sort_by_key(|k| k.style.own.order);
                    n.kids = v;
                }
                Display::Inline | Display::Ruby | Display::RubyText | Display::Contents | Display::None => {}
                _ => {
                    if n.kids.iter().any(has_block) {
                        n.kids = split(std::mem::take(&mut n.kids));
                    }
                    let block = n.kids.iter().any(|k| k.is_block() && !k.is_out());
                    let text = n.kids.iter().any(|k| !k.is_block() && !k.is_out() && !k.is_blank() && !matches!(k.kind, Kind::Marker));
                    if block && text {
                        wrap(&mut n.kids, &style, Display::Block, |k| k.is_block() && !k.is_out() || matches!(k.kind, Kind::Marker) || k.is_placed() && k.is_block(), same);
                    } else if block {
                        n.kids.retain(|k| !k.is_blank());
                    }
                }
            }
        }
    }
    n.kids.iter_mut().for_each(|k| arrange_in(k, depth + 1));
    if matches!(d, Display::Table | Display::InlineTable) {
        if style.text.collapse_borders {
            share(n);
        }
    }
}

/// Where each cell of a table is: row, column, rows and columns.
pub fn places<'a>(groups: impl Iterator<Item = &'a Node>) -> (Vec<(usize, usize, usize, usize)>, usize, usize) {
    let mut v = Vec::new();
    let (mut row, mut cols) = (0, 0);
    for g in groups {
        let first = row;
        let rows = g.kids.iter().filter(|r| !r.is_placed()).count();
        // Columns that cells from above still take: for how many rows.
        let mut busy: Vec<usize> = Vec::new();
        for r in g.kids.iter().filter(|r| !r.is_placed()) {
            let mut c = 0;
            for k in r.kids.iter().filter(|k| !k.is_placed()) {
                while busy.get(c).is_some_and(|b| *b > 0) {
                    c += 1;
                }
                let cs = (k.span.0 as usize).min(2000);
                let left = rows - (row - first);
                let rs = if k.span.1 == 0 { left } else { (k.span.1 as usize).min(left) };
                if busy.len() < c + cs {
                    busy.resize(c + cs, 0);
                }
                busy[c..c + cs].iter_mut().for_each(|b| *b = rs);
                v.push((row, c, rs, cs));
                c += cs;
                cols = cols.max(c);
            }
            busy.iter_mut().for_each(|b| *b = b.saturating_sub(1));
            row += 1;
        }
    }
    (v, row, cols)
}

/// Which of two lines is seen where they meet.
fn stronger(a: Edge, b: Edge) -> Edge {
    if a.1 == Pen::Hidden || b.1 == Pen::None {
        return a;
    }
    if b.1 == Pen::Hidden || a.1 == Pen::None {
        return b;
    }
    let rank = |p: Pen| [Pen::Double, Pen::Solid, Pen::Dashed, Pen::Dotted, Pen::Ridge, Pen::Outset, Pen::Groove, Pen::Inset].iter().position(|x| *x == p).unwrap_or(9);
    if b.0 > a.0 || b.0 == a.0 && rank(b.1) < rank(a.1) { b } else { a }
}

/// Decides the lines that cells share with each other and the table.
fn share(t: &mut Node) {
    const NONE: Edge = (0.0, Pen::None, [0; 4]);
    let edge = |s: &Style, i: usize| -> Edge {
        let o = &s.own;
        (o.border[i], o.pens[i], s.border_color(i))
    };
    let groups = || t.kids.iter().filter(|k| is_group(k.style.own.display));
    let (cells, rows, cols) = places(groups());
    if rows * cols > 4_000_000 {
        return;
    }
    let mut over = vec![vec![NONE; cols]; rows + 1];
    let mut before = vec![vec![NONE; rows]; cols + 1];
    // Cells win over rows, groups and the table, as they come first.
    let mut it = cells.iter();
    for g in groups() {
        for r in g.kids.iter().filter(|r| !r.is_placed()) {
            for k in r.kids.iter().filter(|k| !k.is_placed()) {
                let &(y, x, rs, cs) = it.next().unwrap();
                for c in x..(x + cs).min(cols) {
                    over[y][c] = stronger(over[y][c], edge(&k.style, 0));
                    over[y + rs][c] = stronger(over[y + rs][c], edge(&k.style, 2));
                }
                for r in y..(y + rs).min(rows) {
                    before[x][r] = stronger(before[x][r], edge(&k.style, 3));
                    before[(x + cs).min(cols)][r] = stronger(before[(x + cs).min(cols)][r], edge(&k.style, 1));
                }
            }
        }
    }
    let mut y = 0;
    for g in groups() {
        let first = y;
        for r in g.kids.iter().filter(|r| !r.is_placed()) {
            for c in 0..cols {
                over[y][c] = stronger(over[y][c], edge(&r.style, 0));
                over[y + 1][c] = stronger(over[y + 1][c], edge(&r.style, 2));
            }
            before[0][y] = stronger(before[0][y], edge(&r.style, 3));
            before[cols][y] = stronger(before[cols][y], edge(&r.style, 1));
            y += 1;
        }
        if y > first {
            for c in 0..cols {
                over[first][c] = stronger(over[first][c], edge(&g.style, 0));
                over[y][c] = stronger(over[y][c], edge(&g.style, 2));
            }
            for r in first..y {
                before[0][r] = stronger(before[0][r], edge(&g.style, 3));
                before[cols][r] = stronger(before[cols][r], edge(&g.style, 1));
            }
        }
    }
    if rows > 0 && cols > 0 {
        for c in 0..cols {
            over[0][c] = stronger(over[0][c], edge(&t.style, 0));
            over[rows][c] = stronger(over[rows][c], edge(&t.style, 2));
        }
        for r in 0..rows {
            before[0][r] = stronger(before[0][r], edge(&t.style, 3));
            before[cols][r] = stronger(before[cols][r], edge(&t.style, 1));
        }
    }
    // No lines within a cell.
    for &(y, x, rs, cs) in &cells {
        for r in over.iter_mut().take((y + rs).min(rows)).skip(y + 1) {
            r[x..(x + cs).min(cols)].fill(NONE);
        }
        for c in before.iter_mut().take((x + cs).min(cols)).skip(x + 1) {
            c[y..(y + rs).min(rows)].fill(NONE);
        }
    }
    // Each cell has half of the lines around it.
    let most = |v: &mut dyn Iterator<Item = &Edge>| v.map(|e| if matches!(e.1, Pen::Hidden | Pen::None) { 0.0 } else { e.0 }).fold(0.0, f32::max);
    let mut it = cells.iter();
    let mut styles = Styles::default();
    let bare = |n: &mut Node| {
        if n.style.own.border != [0.0; 4] {
            restyle(n, |s| s.own.border = [0.0; 4]);
        }
    };
    for g in t.kids.iter_mut().filter(|k| is_group(k.style.own.display)) {
        bare(g);
        for r in g.kids.iter_mut().filter(|r| !r.is_placed()) {
            bare(r);
            for k in r.kids.iter_mut().filter(|k| !k.is_placed()) {
                let &(y, x, rs, cs) = it.next().unwrap();
                let (x1, y1) = ((x + cs).min(cols), (y + rs).min(rows));
                let b = [
                    most(&mut over[y][x..x1].iter()) / 2.0,
                    most(&mut before[x1][y..y1].iter()) / 2.0,
                    most(&mut over[y1][x..x1].iter()) / 2.0,
                    most(&mut before[x][y..y1].iter()) / 2.0,
                ];
                k.style = styles.from(&k.style, b, |s| {
                    let mut s = s.clone();
                    (s.own.border, s.own.pens) = (b, [Pen::Hidden; 4]);
                    s
                });
            }
        }
    }
    let b = if rows > 0 && cols > 0 {
        [most(&mut over[0].iter()) / 2.0, most(&mut before[cols].iter()) / 2.0, most(&mut over[rows].iter()) / 2.0, most(&mut before[0].iter()) / 2.0]
    } else {
        t.style.own.border
    };
    restyle(t, |s| {
        (s.own.border, s.own.pens) = (b, [Pen::Hidden; 4]);
        s.own.padding = std::array::from_fn(|_| Len::Px(0.0));
        s.text.spacing = (0.0, 0.0);
    });
    t.shared = Some(Box::new(Shared { rows: over, cols: before }));
}

/// What old pages take for granted: the margins that browsers give to
/// elements are lost at the start of the body and of cells, and at the end
/// of cells.
pub fn quirks(n: &mut Node, body: bool) {
    fn edge(n: &mut Node, end: bool) {
        let seen = |k: &Node| !k.is_blank() && !k.is_out() && !matches!(k.kind, Kind::Marker);
        let found = if end { n.kids.iter().rposition(seen) } else { n.kids.iter().position(seen) };
        let Some(k) = found.map(|i| &mut n.kids[i]) else { return };
        if !k.is_block() {
            return;
        }
        let o = &k.style.own;
        if if end { o.usual.1 } else { o.usual.0 } {
            restyle(k, |s| s.own.margin[if end { 2 } else { 0 }] = super::value::Size::Len(Len::Px(0.0)));
        }
        let o = &k.style.own;
        let i = if end { 2 } else { 0 };
        if o.border[i] == 0.0 && o.padding[i].of(1.0) == 0.0 && matches!(o.display, Display::Block | Display::ListItem) {
            edge(k, end);
        }
    }
    let cell = n.style.own.display == Display::Cell && matches!(n.kind, Kind::Box);
    if body || cell {
        edge(n, false);
    }
    if cell {
        edge(n, true);
    }
    n.kids.iter_mut().for_each(|k| quirks(k, false));
}
