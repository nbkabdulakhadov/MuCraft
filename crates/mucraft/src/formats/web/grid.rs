//! Grids: items in rows and columns whose sizes come from the style, from
//! what is in them, and from the room that is left.

use super::flex::share;
use super::layout::{sum, Engine, Frag, Kid, Space, What};
use super::style::*;
use super::tree::{Kind, Node};
use super::value::{Len, Place, Size, Track, Tracks};
use std::collections::HashMap;
use std::rc::Rc;

/// Where an item is: first line and how many tracks, down and across.
#[derive(Clone, Copy, Debug)]
struct Spot {
    row: usize,
    col: usize,
    rows: usize,
    cols: usize,
}

struct Plan<'n> {
    items: Vec<(&'n Node, Spot)>,
    rows: Vec<Track>,
    cols: Vec<Track>,
    /// Tracks that go away when nothing is in them.
    folds: [Option<(usize, usize)>; 2],
}

/// A line by its number or name, in a list of tracks; `end` for the line
/// where something ends.
fn line(p: &Place, names: &HashMap<Rc<str>, Vec<i32>>, count: usize, end: bool) -> Option<i32> {
    match p {
        Place::Line(n) if *n > 0 => Some(n - 1),
        Place::Line(n) => Some(count as i32 + 1 + n),
        Place::Name(s, k) => {
            let look = |s: &str| names.get(s).map(|v| v.as_slice());
            let side = format!("{s}-{}", if end { "end" } else { "start" });
            let v = look(&side).filter(|_| *k == 1).or_else(|| look(s)).unwrap_or(&[]);
            if v.is_empty() {
                // A name that is not there is after all lines.
                return Some(count as i32 + 1);
            }
            let i = if *k > 0 { *k as usize - 1 } else { v.len().checked_sub(k.unsigned_abs() as usize).unwrap_or(0) };
            Some(*v.get(i).unwrap_or(&(count as i32 + (i + 1 - v.len()) as i32)))
        }
        _ => None,
    }
}

fn span(p: &Place) -> usize {
    if let Place::Span(n) = p { *n as usize } else { 1 }
}

/// Start (when it is known) and how many tracks.
fn range(a: &Place, b: &Place, names: &HashMap<Rc<str>, Vec<i32>>, count: usize) -> (Option<i32>, usize) {
    match (line(a, names, count, false), line(b, names, count, true)) {
        (Some(a), Some(b)) if a == b => (Some(a), 1),
        (Some(a), Some(b)) => (Some(a.min(b)), (a - b).unsigned_abs() as usize),
        (Some(a), None) => {
            if let Place::SpanTo(n) = b {
                if let Some(e) = names.get(n).and_then(|v| v.iter().find(|e| **e > a)) {
                    return (Some(a), (e - a) as usize);
                }
            }
            (Some(a), span(b))
        }
        (None, Some(b)) => (Some(b - span(a) as i32), span(a)),
        _ => (None, span(a).max(span(b))),
    }
}

impl<'n> Engine<'n> {
    /// The tracks of a grid in one direction, with as many of those that
    /// repeat as there is room for, and the names of its lines.
    fn explicit(&self, t: &Tracks, room: Option<f32>, gap: f32, areas: &[Vec<Rc<str>>], down: bool) -> (Vec<Track>, HashMap<Rc<str>, Vec<i32>>, Option<(usize, usize)>) {
        let (mut list, mut names, mut fold) = (t.list.clone(), t.names.clone(), None);
        if let Some((at, n, fit)) = t.fill {
            let size = |t: &Track| match t {
                Track::Len(l) => l.of(room.unwrap_or(0.0)),
                Track::Between(a, b) => match (&**a, &**b) {
                    (_, Track::Len(l)) if !matches!(**a, Track::Len(_)) => l.of(room.unwrap_or(0.0)),
                    (Track::Len(l), Track::Len(m)) => l.of(room.unwrap_or(0.0)).max(m.of(room.unwrap_or(0.0))),
                    (Track::Len(l), _) => l.of(room.unwrap_or(0.0)),
                    _ => 0.0,
                },
                Track::Fit(l) => l.of(room.unwrap_or(0.0)),
                _ => 0.0,
            };
            let each: f32 = list[at..at + n].iter().map(size).sum::<f32>() + gap * n as f32;
            let rest: f32 = list.iter().enumerate().filter(|(i, _)| !(at..at + n).contains(i)).map(|(_, t)| size(t) + gap).sum();
            let count = match room {
                Some(r) if each > 0.0 => (((r + gap - rest) / each + 0.001).floor() as usize).clamp(1, 1000),
                _ => 1,
            };
            let part = list[at..at + n].to_vec();
            let inner: Vec<Vec<Rc<str>>> = names[at..at + n].to_vec();
            for _ in 1..count {
                list.splice(at + n..at + n, part.iter().cloned());
                names.splice(at + n..at + n, inner.iter().cloned());
            }
            if fit {
                fold = Some((at, at + n * count));
            }
        }
        let mut map: HashMap<Rc<str>, Vec<i32>> = HashMap::new();
        for (i, l) in names.iter().enumerate() {
            for n in l {
                map.entry(n.clone()).or_default().push(i as i32);
            }
        }
        // Areas name their lines.
        let count = if down { areas.len() } else { areas.iter().map(|r| r.len()).max().unwrap_or(0) };
        let mut ends: HashMap<Rc<str>, (i32, i32)> = HashMap::new();
        for (r, row) in areas.iter().enumerate() {
            for (c, n) in row.iter().enumerate().filter(|n| !n.1.starts_with('.')) {
                let i = if down { r } else { c } as i32;
                let e = ends.entry(n.clone()).or_insert((i, i + 1));
                *e = (e.0.min(i), e.1.max(i + 1));
            }
        }
        for (n, (a, b)) in ends {
            map.entry(format!("{n}-start").into()).or_default().push(a);
            map.entry(format!("{n}-end").into()).or_default().push(b);
        }
        while list.len() < count {
            list.push(Track::Auto);
        }
        (list, map, fold)
    }

    fn plan(&mut self, n: &'n Node, w: Option<f32>, h: Option<f32>) -> Plan<'n> {
        let o = &n.style.own;
        let gaps = (o.gap.1.of(w.unwrap_or(0.0)), o.gap.0.of(h.unwrap_or(0.0)));
        let (mut cols, col_names, fold_cols) = self.explicit(&o.cols, w, gaps.0, &o.areas, false);
        let (mut rows, row_names, fold_rows) = self.explicit(&o.rows, h, gaps.1, &o.areas, true);
        let (nc, nr) = (cols.len(), rows.len());
        // --- Places: those that are said, then the others in order
        let kids: Vec<&'n Node> = n.kids.iter().filter(|k| !k.is_placed() && !matches!(k.kind, Kind::Marker)).collect();
        let wanted: Vec<_> = kids
            .iter()
            .map(|k| {
                let p = &k.style.own.place;
                (range(&p[0], &p[2], &row_names, nr), range(&p[1], &p[3], &col_names, nc))
            })
            .collect();
        // Lines before the first make tracks there.
        let least = |v: &mut dyn Iterator<Item = Option<i32>>| v.flatten().min().unwrap_or(0).min(0);
        let (r0, c0) = (least(&mut wanted.iter().map(|w| w.0 .0)), least(&mut wanted.iter().map(|w| w.1 .0)));
        let by_col = o.by_column;
        let mut width = wanted.iter().map(|w| w.1 .0.map_or(w.1 .1 as i32, |s| s - c0 + w.1 .1 as i32)).max().unwrap_or(0).max(nc as i32 - c0) as usize;
        let mut height = wanted.iter().map(|w| w.0 .0.map_or(w.0 .1 as i32, |s| s - r0 + w.0 .1 as i32)).max().unwrap_or(0).max(nr as i32 - r0) as usize;
        (width, height) = (width.clamp(1, 1000), height.clamp(1, 10_000));
        let mut taken: std::collections::HashSet<(usize, usize)> = Default::default();
        let mut spots: Vec<Option<Spot>> = vec![None; kids.len()];
        let mark = |taken: &mut std::collections::HashSet<(usize, usize)>, s: Spot| {
            for r in s.row..s.row + s.rows {
                for c in s.col..s.col + s.cols {
                    taken.insert((r, c));
                }
            }
        };
        let is_free = |taken: &std::collections::HashSet<(usize, usize)>, s: &Spot| (s.row..s.row + s.rows).all(|r| (s.col..s.col + s.cols).all(|c| !taken.contains(&(r, c))));
        for (i, (r, c)) in wanted.iter().enumerate() {
            if let (Some(a), Some(b)) = (r.0, c.0) {
                let s = Spot { row: (a - r0) as usize, col: (b - c0) as usize, rows: r.1.min(1000), cols: c.1.min(1000) };
                mark(&mut taken, s);
                spots[i] = Some(s);
            }
        }
        // Those fixed to a row (or a column, when filling goes down).
        for (i, (r, c)) in wanted.iter().enumerate().filter(|_| true) {
            let fixed = if by_col { c.0 } else { r.0 };
            let (Some(at), None) = (fixed, spots[i]) else { continue };
            let mut s = Spot { row: 0, col: 0, rows: r.1.min(1000), cols: c.1.min(1000) };
            if by_col { s.col = (at - c0) as usize } else { s.row = (at - r0) as usize }
            while !is_free(&taken, &s) {
                if by_col { s.row += 1 } else { s.col += 1 }
            }
            mark(&mut taken, s);
            (width, height) = (width.max(s.col + s.cols), height.max(s.row + s.rows));
            spots[i] = Some(s);
        }
        let mut cursor = (0usize, 0usize);
        // Where the search for a place of this size ended before: what is
        // before that is taken for all that come later.
        let mut ends: std::collections::HashMap<(usize, usize, Option<usize>, usize), (usize, usize)> = Default::default();
        for (i, (r, c)) in wanted.iter().enumerate() {
            if spots[i].is_some() {
                continue;
            }
            let mut s = Spot { row: 0, col: 0, rows: r.1.min(1000), cols: c.1.min(1000) };
            let other = if by_col { r.0.map(|r| (r - r0) as usize) } else { c.0.map(|c| (c - c0) as usize) };
            let limit = if by_col { height } else { width };
            let size = if by_col { s.rows } else { s.cols };
            let key = (s.rows, s.cols, other, limit);
            if o.dense {
                cursor = ends.get(&key).copied().unwrap_or((0, 0));
            }
            // Along the line, then the next line.
            let (mut a, mut b) = cursor;
            if let Some(x) = other {
                if x < b {
                    a += 1;
                }
                b = x;
            }
            for _ in 0..1_000_000 {
                if other.is_none() && b + size > limit.max(size) {
                    a += 1;
                    b = 0;
                }
                (s.row, s.col) = if by_col { (b, a) } else { (a, b) };
                if is_free(&taken, &s) {
                    break;
                }
                if other.is_some() { a += 1 } else { b += 1 }
            }
            mark(&mut taken, s);
            cursor = (a, b);
            ends.insert(key, cursor);
            (width, height) = (width.max(s.col + s.cols), height.max(s.row + s.rows));
            spots[i] = Some(s);
        }
        // --- Tracks that nobody named
        let add = |list: &mut Vec<Track>, before: usize, total: usize, auto: &[Track]| {
            let get = |i: usize| if auto.is_empty() { Track::Auto } else { auto[i % auto.len()].clone() };
            let n = list.len();
            if before > 0 {
                let l = auto.len().max(1);
                list.splice(0..0, (0..before).map(|i| get((l * before + i - before) % l)));
            }
            for i in 0..total.saturating_sub(before + n) {
                list.push(get(i));
            }
        };
        add(&mut cols, (-c0) as usize, width, &o.auto_cols);
        add(&mut rows, (-r0) as usize, height, &o.auto_rows);
        let shift = |f: Option<(usize, usize)>, by: i32| f.map(|(a, b)| (a + by as usize, b + by as usize));
        Plan { items: kids.into_iter().zip(spots.into_iter().map(|s| s.unwrap())).collect(), rows, cols, folds: [shift(fold_cols, -c0), shift(fold_rows, -r0)] }
    }

    /// The sizes of tracks. `want` gives what an item needs at least and at
    /// most.
    #[allow(clippy::too_many_arguments)]
    fn sizes(&mut self, tracks: &[Track], spots: &[(usize, usize)], want: &mut dyn FnMut(&mut Self, usize, bool) -> f32, room: Option<f32>, gap: f32, fold: Option<(usize, usize)>, stretch: bool, max_content: bool) -> Vec<f32> {
        let n = tracks.len();
        let base = room.unwrap_or(0.0);
        let known = |l: &Len| if l.has_pct() && room.is_none() { None } else { Some(l.of(base)) };
        let least = |t: &Track| match t {
            Track::Between(a, _) => (**a).clone(),
            Track::Fr(_) | Track::Fit(_) => Track::Auto,
            t => t.clone(),
        };
        let most = |t: &Track| match t {
            Track::Between(_, b) => (**b).clone(),
            t => t.clone(),
        };
        let mut size = vec![0f32; n];
        let mut limit = vec![f32::INFINITY; n];
        let empty: Vec<bool> = (0..n).map(|i| fold.is_some_and(|(a, b)| (a..b).contains(&i)) && !spots.iter().any(|s| (s.0..s.0 + s.1).contains(&i))).collect();
        for (i, t) in tracks.iter().enumerate() {
            if empty[i] {
                limit[i] = 0.0;
                continue;
            }
            if let Track::Len(l) = least(t) {
                size[i] = known(&l).unwrap_or(0.0).max(0.0);
            }
            if let Track::Len(l) = most(t) {
                if let Some(v) = known(&l) {
                    limit[i] = v.max(size[i]);
                }
            }
        }
        let flexible = |i: usize| matches!(most(&tracks[i]), Track::Fr(_)) && !empty[i];
        // What is in them, those over fewer tracks first.
        let mut order: Vec<usize> = (0..spots.len()).collect();
        order.sort_by_key(|&i| spots[i].1);
        for &k in &order {
            let (at, count) = spots[k];
            let range: Vec<usize> = (at..at + count).filter(|&i| i < n && !empty[i]).collect();
            if range.is_empty() {
                continue;
            }
            let gaps = gap * (range.len() - 1) as f32;
            let over_flex = range.iter().any(|&i| flexible(i));
            let intrinsic = |i: usize| matches!(least(&tracks[i]), Track::Auto | Track::Min | Track::Max) || matches!(least(&tracks[i]), Track::Len(ref l) if known(l).is_none());
            // At least.
            let mut open: Vec<usize> = range.iter().copied().filter(|&i| intrinsic(i) && (!over_flex || flexible(i))).collect();
            if !open.is_empty() {
                let use_max = open.iter().all(|&i| matches!(least(&tracks[i]), Track::Max));
                let mut need = want(self, k, use_max);
                // Not more than a fixed limit allows.
                if count == 1 {
                    if let Some(&i) = open.first() {
                        if limit[i].is_finite() && matches!(least(&tracks[i]), Track::Auto) {
                            need = need.min(limit[i]);
                        }
                    }
                }
                let mut more = need - gaps - range.iter().map(|&i| size[i]).sum::<f32>();
                while more > 0.005 && !open.is_empty() {
                    let each = more / open.len() as f32;
                    let mut left = 0.0;
                    let mut next = Vec::new();
                    for &i in &open {
                        let top = if limit[i].is_finite() && count > 1 { limit[i] } else { f32::INFINITY };
                        let v = (size[i] + each).min(top.max(size[i]));
                        left += size[i] + each - v;
                        if v < top {
                            next.push(i);
                        }
                        size[i] = v;
                    }
                    if next.len() == open.len() || next.is_empty() {
                        if next.is_empty() {
                            let k = left / open.len() as f32;
                            open.iter().for_each(|&i| size[i] += k);
                        }
                        break;
                    }
                    (more, open) = (left, next);
                }
            }
            for &i in &range {
                limit[i] = limit[i].max(size[i]);
            }
        }
        // How far each may grow to show all that is in it.
        let mut grown = vec![0f32; n];
        for i in 0..n {
            grown[i] = match most(&tracks[i]) {
                Track::Len(l) => known(&l).map_or(size[i], |v| v.max(size[i])),
                _ => size[i],
            };
        }
        for &k in &order {
            let (at, count) = spots[k];
            let range: Vec<usize> = (at..at + count).filter(|&i| i < n && !empty[i]).collect();
            if range.is_empty() || range.iter().any(|&i| flexible(i)) {
                continue;
            }
            let open: Vec<usize> = range.iter().copied().filter(|&i| matches!(most(&tracks[i]), Track::Auto | Track::Max | Track::Fit(_))).collect();
            let small: Vec<usize> = range.iter().copied().filter(|&i| matches!(most(&tracks[i]), Track::Min)).collect();
            if open.is_empty() && small.is_empty() {
                continue;
            }
            let all = want(self, k, !open.is_empty());
            let more = all - gap * (range.len() - 1) as f32 - range.iter().map(|&i| grown[i]).sum::<f32>();
            if more > 0.0 {
                let list = if open.is_empty() { &small } else { &open };
                for &i in list {
                    grown[i] += more / list.len() as f32;
                    if let Track::Fit(l) = &tracks[i] {
                        grown[i] = grown[i].min(known(l).unwrap_or(f32::INFINITY)).max(size[i]);
                    }
                }
            }
        }
        let count = empty.iter().filter(|e| !**e).count();
        let gaps = gap * count.saturating_sub(1) as f32;
        match room {
            Some(r) => {
                // The free room goes to all alike, until they are full.
                let mut free = r - gaps - size.iter().sum::<f32>();
                let mut open: Vec<usize> = (0..n).filter(|&i| grown[i] > size[i] && !flexible(i)).collect();
                while free > 0.005 && !open.is_empty() {
                    let each = free / open.len() as f32;
                    for &i in &open {
                        let v = (size[i] + each).min(grown[i]);
                        free -= v - size[i];
                        size[i] = v;
                    }
                    open.retain(|&i| grown[i] > size[i] + 0.001);
                }
            }
            None => size.iter_mut().zip(&grown).for_each(|(s, g)| *s = s.max(*g)),
        }
        // Parts of what is left.
        let fr: Vec<f32> = (0..n).map(|i| if let (Track::Fr(f), false) = (most(&tracks[i]), empty[i]) { f } else { 0.0 }).collect();
        if fr.iter().any(|f| *f > 0.0) {
            let unit = match room {
                Some(r) if !max_content => {
                    let mut out = vec![false; n];
                    loop {
                        let used: f32 = (0..n).filter(|&i| fr[i] == 0.0 || out[i]).map(|i| size[i]).sum();
                        let parts: f32 = (0..n).filter(|&i| fr[i] > 0.0 && !out[i]).map(|i| fr[i]).sum();
                        let unit = ((r - gaps - used).max(0.0)) / parts.max(1.0);
                        let Some(i) = (0..n).find(|&i| fr[i] > 0.0 && !out[i] && unit * fr[i] < size[i] - 0.001) else { break unit };
                        out[i] = true;
                    }
                }
                _ => {
                    // As large as the greatest item asks for.
                    let mut unit = (0..n).filter(|&i| fr[i] > 0.0).map(|i| size[i] / fr[i].max(1.0)).fold(0.0, f32::max);
                    for (k, &(at, count)) in spots.iter().enumerate() {
                        let parts: f32 = (at..(at + count).min(n)).map(|i| fr[i]).sum();
                        if parts > 0.0 {
                            let rest: f32 = (at..(at + count).min(n)).filter(|&i| fr[i] == 0.0).map(|i| size[i]).sum::<f32>() + gap * (count - 1) as f32;
                            unit = unit.max((want(self, k, true) - rest) / parts.max(1.0));
                        }
                    }
                    unit
                }
            };
            for i in 0..n {
                if fr[i] > 0.0 {
                    size[i] = size[i].max(unit * fr[i]);
                }
            }
        } else if let (Some(r), true) = (room, stretch) {
            let autos: Vec<usize> = (0..n).filter(|&i| matches!(most(&tracks[i]), Track::Auto) && !empty[i]).collect();
            let free = r - gaps - size.iter().sum::<f32>();
            if free > 0.0 {
                autos.iter().for_each(|&i| size[i] += free / autos.len() as f32);
            }
        }
        size
    }

    pub fn grid_widths(&mut self, n: &'n Node) -> (f32, f32) {
        let p = self.plan(n, None, None);
        let gap = if let Len::Px(g) = &n.style.own.gap.1 { *g } else { 0.0 };
        let spots: Vec<(usize, usize)> = p.items.iter().map(|i| (i.1.col, i.1.cols)).collect();
        let gaps = gap * p.cols.len().saturating_sub(1) as f32;
        let run = |e: &mut Self, big: bool| {
            let mut want = |e: &mut Self, k: usize, max: bool| {
                let w = e.outer_widths(p.items[k].0);
                if big && max { w.1 } else { w.0 }
            };
            // Parts of the room only matter when there is some.
            let cols: Vec<Track> = if big { p.cols.clone() } else { p.cols.iter().map(|t| if matches!(t, Track::Fr(_)) { Track::Auto } else { t.clone() }).collect() };
            e.sizes(&cols, &spots, &mut want, None, gap, p.folds[0], false, true).iter().sum::<f32>() + gaps
        };
        let min = run(self, false);
        let max = run(self, true);
        (min.min(max), max)
    }

    pub fn grid(&mut self, n: &'n Node, w: f32, h: Option<f32>) -> Frag {
        let o = &n.style.own;
        let p = self.plan(n, Some(w), h);
        let gaps = (o.gap.1.of(w), o.gap.0.of(h.unwrap_or(0.0)));
        let stretches = |p: Put| matches!(p, Put::Normal | Put::Stretch | Put::Auto);
        let spots: Vec<(usize, usize)> = p.items.iter().map(|i| (i.1.col, i.1.cols)).collect();
        let mut want = |e: &mut Self, k: usize, max: bool| {
            let n = p.items[k].0;
            let (a, b) = e.outer_widths(n);
            if max { b } else if n.style.own.hidden && n.style.own.min_width == Size::Auto && !max && n.style.own.width == Size::Auto { 0.0 } else { a }
        };
        let cols = self.sizes(&p.cols, &spots, &mut want, Some(w), gaps.0, p.folds[0], stretches(o.justify_content), false);
        let lines = |size: &[f32], room: Option<f32>, gap: f32, how: Put, fold: Option<(usize, usize)>| -> (Vec<(f32, f32)>, f32) {
            let gone = |i: usize| size[i] == 0.0 && fold.is_some_and(|(a, b)| (a..b).contains(&i));
            let count = (0..size.len()).filter(|&i| !gone(i)).count();
            let total = size.iter().sum::<f32>() + gap * count.saturating_sub(1) as f32;
            let (mut at, space) = match room {
                Some(r) if !stretches(how) => share(how, r - total, count, false),
                _ => (0.0, 0.0),
            };
            let mut v = Vec::new();
            for (i, s) in size.iter().enumerate() {
                v.push((at, *s));
                if !gone(i) {
                    at += s + gap + space;
                }
            }
            (v, total)
        };
        let (xs, _) = lines(&cols, Some(w), gaps.0, o.justify_content, p.folds[0]);
        let area = |v: &[(f32, f32)], at: usize, count: usize| {
            let (a, b) = (v[at], v[(at + count).min(v.len()) - 1]);
            (a.0, b.0 + b.1 - a.0)
        };
        // --- Heights, now that the widths are known
        let spaces: Vec<(f32, f32)> = p.items.iter().map(|i| area(&xs, i.1.col, i.1.cols)).collect();
        let across = |k: &Node| match k.style.own.justify_self {
            Put::Auto => match o.justify_items {
                Put::Auto | Put::Normal => Put::Stretch,
                p => p,
            },
            Put::Normal => Put::Stretch,
            p => p,
        };
        let down = |k: &Node| match k.style.own.align_self {
            Put::Auto => match o.align_items {
                Put::Auto | Put::Normal => Put::Stretch,
                p => p,
            },
            Put::Normal => Put::Stretch,
            p => p,
        };
        let space = |e: &mut Self, k: &'n Node, aw: f32, ah: Option<f32>, fill_h: bool| -> Space {
            let m = e.margins(k, aw);
            let auto = k.style.own.margin[1] == Size::Auto || k.style.own.margin[3] == Size::Auto;
            let picture = matches!(k.kind, Kind::Picture(_) | Kind::Check(..) | Kind::Dot(_));
            let mut s = Space { w: aw, h: ah, shrink: true, ..Space::default() };
            let (fw, fh) = sum(&e.frame(k, aw));
            let asked = k.style.own.justify_self == Put::Stretch || o.justify_items == Put::Stretch;
            if across(k) == Put::Stretch && !auto && k.style.own.width == Size::Auto && (!picture || asked) && k.style.own.ratio.is_none() {
                s.fix_w = Some(e.bound_width(k, aw - m[1] - m[3], aw, fw));
            }
            let auto = k.style.own.margin[0] == Size::Auto || k.style.own.margin[2] == Size::Auto;
            let asked = k.style.own.align_self == Put::Stretch || o.align_items == Put::Stretch;
            if let (true, Some(h)) = (fill_h && down(k) == Put::Stretch && !auto && k.style.own.height == Size::Auto && (!picture || asked) && k.style.own.ratio.is_none(), ah) {
                s.fix_h = Some(e.bound_height(k, h - m[0] - m[2], ah, fh));
                s.firm = true;
            }
            s
        };
        let spots: Vec<(usize, usize)> = p.items.iter().map(|i| (i.1.row, i.1.rows)).collect();
        let mut tall = |e: &mut Self, k: usize, _: bool| {
            let n = p.items[k].0;
            let aw = spaces[k].1;
            let s = space(e, n, aw, None, false);
            let m = e.margins(n, aw);
            e.layout(n, s).h + m[0] + m[2]
        };
        let least = h.or_else(|| self.least_inner(n, w).filter(|l| *l > 0.0));
        let mut rows = self.sizes(&p.rows, &spots, &mut tall, h, gaps.1, p.folds[1], stretches(o.align_content), false);
        if let (None, Some(l)) = (h, least) {
            let total = rows.iter().sum::<f32>() + gaps.1 * rows.len().saturating_sub(1) as f32;
            if l > total {
                rows = self.sizes(&p.rows, &spots, &mut tall, Some(l), gaps.1, p.folds[1], stretches(o.align_content), false);
            }
        }
        let (ys, total) = lines(&rows, h.or(least), gaps.1, o.align_content, p.folds[1]);
        // --- Items in their areas
        let mut f = Frag::new(w, total.max(0.0), n.style.clone(), What::Box);
        let mut made = Vec::new();
        for (i, (k, spot)) in p.items.iter().enumerate() {
            let (x, aw) = spaces[i];
            let (y, ah) = area(&ys, spot.row, spot.rows);
            let s = space(self, k, aw, Some(ah), true);
            made.push((self.layout(k, s), x, aw, y, ah));
        }
        // Items of a row that stand on one line.
        let mut bases: HashMap<usize, f32> = HashMap::new();
        for ((k, spot), m) in p.items.iter().zip(&made) {
            if down(k) == Put::Baseline {
                let b = m.0.baselines.0.unwrap_or(m.0.h) + self.margins(k, m.2)[0];
                let e = bases.entry(spot.row).or_insert(0.0);
                *e = e.max(b);
            }
        }
        let rtl = n.style.text.rtl;
        for ((k, spot), (frag, x, aw, y, ah)) in p.items.iter().zip(made) {
            let m = self.margins(k, aw);
            let auto = |i: usize| k.style.own.margin[i] == Size::Auto;
            let put = |p: Put, free: f32, start: f32, a: bool, b: bool| match (a, b) {
                (true, true) => start + free.max(0.0) / 2.0,
                (true, false) => start + free.max(0.0),
                (false, true) => start,
                _ => match p {
                    Put::End | Put::Right => start + free,
                    Put::Center => start + free / 2.0,
                    _ => start,
                },
            };
            let free = aw - frag.w - m[1] - m[3];
            let how = match across(k) {
                Put::Start | Put::Stretch | Put::Normal | Put::Auto if rtl => Put::End,
                Put::End if rtl => Put::Start,
                p => p,
            };
            let x = if rtl { w - x - aw } else { x };
            let kx = x + put(how, free, m[3], auto(3), auto(1));
            let ky = match down(k) {
                Put::Baseline => y + bases[&spot.row] - frag.baselines.0.unwrap_or(frag.h),
                d => y + put(d, ah - frag.h - m[0] - m[2], m[0], auto(0), auto(2)),
            };
            let mut kid = Kid { x: kx, y: ky, frag };
            f.baselines.0 = f.baselines.0.or(kid.frag.baselines.0.map(|b| b + kid.y));
            self.nudge(k, &mut kid, aw, Some(ah));
            f.waiting.extend(kid.frag.waiting.iter().map(|p| (p.0 + kid.x, p.1 + kid.y, p.2)));
            f.kids.push(kid);
        }
        f.baselines.1 = f.baselines.0;
        for k in n.kids.iter().filter(|k| k.is_placed()) {
            let i = self.wait(k);
            f.waiting.push((0.0, 0.0, i));
        }
        f
    }
}
