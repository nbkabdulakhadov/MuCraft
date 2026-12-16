//! CorelDRAW drawings: lists of chunks in a RIFF file, packed as a whole
//! from version 8 on, and from X6 on with the contents of the chunks in
//! files of their own. The layouts were worked out from files of versions
//! 11 to 22; older ones are read as far as they are alike.

use super::super::deck::{paragraph, Lines, Run};
use super::super::package::Package;
use super::json::Json;
use super::{bitmap, color, ellipse, num, path_of, real, rectangle, u16_at, u32_at, Canvas, Fill, Fountain, Map, Pen, Seg, UNIT};
use crate::filter::inflate::zlib_decode;
use crate::util::codepage::{decode, of_charset};
use std::borrow::Cow;
use std::collections::HashMap;

/// A chunk, or a list of chunks with its kind as its name.
struct Node<'a> {
    name: [u8; 4],
    data: Cow<'a, [u8]>,
    kids: Vec<Node<'a>>,
}

impl Node<'_> {
    fn owned(self) -> Node<'static> {
        Node { name: self.name, data: Cow::Owned(self.data.into_owned()), kids: self.kids.into_iter().map(Node::owned).collect() }
    }

    fn kid(&self, name: &[u8; 4]) -> Option<&Node<'_>> {
        self.kids.iter().find(|k| k.name == *name)
    }

    /// The first chunk of this name at any depth.
    fn find(&self, name: &[u8; 4]) -> Option<&Node<'_>> {
        self.kids.iter().find_map(|k| if k.name == *name { Some(k) } else { k.find(name) })
    }
}

/// The chunks one after the other in `d`. In packed data their lengths are
/// numbers of entries in a table of sizes.
fn chunks<'a>(d: &'a [u8], sizes: Option<&[u32]>, files: &'a [Vec<u8>], depth: u32, left: &mut usize) -> Vec<Node<'a>> {
    let mut v = Vec::new();
    let mut p = 0;
    while let Some(head) = d.get(p..p + 8) {
        if *left == 0 {
            break;
        }
        *left -= 1;
        let mut n = u32_at(head, 4) as usize;
        if let Some(s) = sizes.and_then(|s| s.get(n)) {
            n = *s as usize;
        }
        let body = &d[p + 8..(p + 8).saturating_add(n).min(d.len())];
        let name: [u8; 4] = head[..4].try_into().unwrap_or_default();
        p = p.saturating_add(8 + n + (n & 1));
        if !matches!(&name, b"LIST" | b"RIFF") {
            let data = if files.is_empty() {
                body
            } else {
                // Which file, how much of it and from where; or the
                // contents themselves.
                let (f, n, at) = (u32_at(body, 0) as i32, u32_at(body, 4) as usize, u32_at(body, 8) as usize);
                match usize::try_from(f).ok().and_then(|f| files.get(f)) {
                    Some(f) => f.get(at..at.saturating_add(n)).unwrap_or(&[]),
                    None => body.get(8..8 + n.min(8)).unwrap_or(&[]),
                }
            };
            v.push(Node { name, data: Cow::Borrowed(data), kids: Vec::new() });
            continue;
        }
        let Some(kind) = body.get(..4).and_then(|b| b.try_into().ok()) else { continue };
        if depth > 60 {
            continue;
        }
        if &kind == b"cmpr" {
            let packed = |at: usize| body.get(at..).map(|b| zlib_decode(b, 0).0).unwrap_or_default();
            let table: Vec<u32> = packed(28 + u32_at(body, 4) as usize).chunks_exact(4).map(|b| u32_at(b, 0)).collect();
            let plain = packed(28);
            v.extend(chunks(&plain, Some(&table), &[], depth + 1, left).into_iter().map(|k| -> Node<'a> { k.owned() }));
        } else if &kind == b"stlt" {
            // No chunks are in this one.
            v.push(Node { name: kind, data: Cow::Borrowed(&body[4..]), kids: Vec::new() });
        } else {
            v.push(Node { name: kind, data: Cow::Borrowed(&[]), kids: chunks(&body[4..], sizes, files, depth + 1, left) });
        }
    }
    v
}

/// A colour with its model before it, and its length in the file.
fn color_at(d: &[u8], p: usize, new: bool) -> [u8; 3] {
    let p = if new { p + 5 } else { p };
    let v = d.get(p + 8..).and_then(|b| b.first_chunk()).copied().unwrap_or_default();
    color(u16_at(d, p), v)
}

fn fill(d: &[u8], new: bool) -> Fill {
    let kind = u16_at(d, if new { 12 } else { 4 });
    match kind {
        1 => Fill::Solid(color_at(d, if new { 22 } else { 8 }, new)),
        2 => {
            // Where the parts are: its type, the edge and what follows it,
            // the number of colours, the first and the distance of them.
            let (kind, edge, angle, count, first, step) = if new { (22, 40, 42, 62, 64, 45) } else { (8, 28, 32, 52, 56, 16) };
            let stops: Vec<(f64, [u8; 3])> = (0..u16_at(d, count).min(200) as usize)
                .map(|i| first + i * step)
                .take_while(|p| p + step <= d.len())
                .map(|p| (u16_at(d, p + if new { 43 } else { 12 }) as f64 / 100.0, color_at(d, p, new)))
                .collect();
            match stops.as_slice() {
                [] => Fill::None,
                [one] => Fill::Solid(one.1),
                _ => Fill::Fountain(Fountain { linear: u16_at(d, kind) <= 1, angle: num(d, angle) / 1e6, middle: (0.5 + num(d, angle + 4) / 100.0, 0.5 - num(d, angle + 8) / 100.0), edge: u16_at(d, edge) as f64 / 100.0, stops }),
            }
        }
        _ => Fill::None,
    }
}

fn pen(d: &[u8], new: bool) -> Option<Pen> {
    // Newer ones have parts with a number and a length, the last is this.
    let (base, width, tint, dash) = if new {
        let mut p = 4;
        while u32_at(d, p) != 1 {
            p = p.checked_add(8 + u32_at(d, p + 4) as usize).filter(|p| p + 8 < d.len())?;
        }
        (p + 8, 6, 64, 90)
    } else {
        (4, 8, 72, 100)
    };
    let kind = u16_at(d, base);
    if kind & 1 != 0 || base + tint + 12 > d.len() {
        return None;
    }
    let v = d.get(base + tint + 8..).and_then(|b| b.first_chunk()).copied().unwrap_or_default();
    let n = u16_at(d, base + dash).min(11) as usize;
    let dash = if kind & 4 != 0 { (0..n).map(|i| u16_at(d, base + dash + 2 + 2 * i) as f64).collect() } else { Vec::new() };
    Some(Pen { color: color(u16_at(d, base + tint), v), width: u32_at(d, base + width) as f64, dash, cap: u16_at(d, base + 2), round: u16_at(d, base + 4) == 1, tips: Default::default() })
}

/// What an object says of itself, by kinds of parts.
struct Parts<'a> {
    kind: u32,
    list: Vec<(u32, &'a [u8])>,
}

impl<'a> Parts<'a> {
    fn new(d: &'a [u8]) -> Parts<'a> {
        let (n, at, kinds) = (u32_at(d, 4).min(1000) as usize, u32_at(d, 8) as usize, u32_at(d, 12) as usize);
        let place = |i: usize| u32_at(d, at.saturating_add(4 * i)) as usize;
        let list = (0..n)
            .map(|i| {
                let end = if i + 1 < n { place(i + 1) } else { d.len() };
                // The kinds are in the opposite order.
                (u32_at(d, kinds.saturating_add(4 * (n - 1 - i))), d.get(place(i)..end).unwrap_or(&[]))
            })
            .collect();
        Parts { kind: u32_at(d, 16), list }
    }

    fn get(&self, kind: u32) -> Option<&'a [u8]> {
        self.list.iter().find(|p| p.0 == kind).map(|p| p.1)
    }

    fn number(&self, kind: u32) -> Option<u32> {
        self.get(kind).filter(|d| d.len() >= 4).map(|d| u32_at(d, 0))
    }
}

struct Reader {
    /// Version 13 (X3) and later, 15 (X5) and later.
    new: bool,
    x5: bool,
    fills: HashMap<u32, Fill>,
    pens: HashMap<u32, Option<Pen>>,
    styles: Vec<u8>,
    /// Pictures in the deck by their numbers.
    pictures: HashMap<u32, String>,
    canvas: Canvas,
}

impl Reader {
    /// Fill and outline by the style of an object, for those that have none
    /// of their own.
    fn styled(&self, id: u32) -> (Option<&Fill>, Option<&Option<Pen>>) {
        let d = &self.styles;
        // Names for the fills, then for the outlines.
        let fills = u32_at(d, 4).min(10_000) as usize;
        let after = 8 + 60 * fills;
        let lines = u32_at(d, after).min(10_000) as usize;
        let find = |n: usize, at: usize, step: usize, id: u32| (0..n).map(|i| at + step * i).find(|p| u32_at(d, *p) == id).map(|p| u32_at(d, p + 8));
        let key = id.to_le_bytes();
        for p in d.windows(4).enumerate().skip(after).filter(|w| w.1 == key).map(|w| w.0).take(50) {
            let name = u32_at(d, p + 16) as usize;
            if name > 100 || id == 0 {
                continue;
            }
            let ids = || (0..20).map(|i| u32_at(d, p + 20 + 2 * name + 4 * i)).filter(|v| *v != 0);
            let (f, l) = (ids().find_map(|v| find(fills, 8, 60, v)), ids().find_map(|v| find(lines, after + 4, 12, v)));
            if f.is_some() || l.is_some() {
                return (f.and_then(|f| self.fills.get(&f)), l.and_then(|l| self.pens.get(&l)));
            }
        }
        (None, None)
    }

    fn matrix(&self, list: &Node) -> Map {
        let Some(d) = list.kid(b"trfl").and_then(|l| l.kid(b"trfd")).map(|t| &t.data) else { return Map::SAME };
        let at = u32_at(d, 8) as usize;
        let mut m = Map::SAME;
        for i in 0..u32_at(d, 4).min(20) as usize {
            let p = (u32_at(d, at.saturating_add(4 * i)) as usize).saturating_add(if self.new { 8 } else { 0 });
            if u16_at(d, p) == 8 && d.len() >= p + 56 {
                let v = |i: usize| real(d, p + 8 + 8 * i);
                m = m.then(&Map([v(0), v(3), v(1), v(4), v(2), v(5)]));
            }
        }
        m
    }

    /// The objects of a layer or a group: the first is in front.
    fn objects(&mut self, list: &Node, depth: u32) {
        if depth > 50 {
            return;
        }
        for k in list.kids.iter().rev() {
            match &k.name {
                b"grp " => {
                    // What is around it is behind it.
                    self.object(k);
                    self.objects(k, depth + 1);
                }
                b"obj " => self.object(k),
                _ => {}
            }
        }
    }

    fn object(&mut self, o: &Node) {
        self.canvas.alpha = 1.0;
        let Some(list) = o.kid(b"lgob") else { return };
        let Some(loda) = list.kid(b"loda") else { return };
        let parts = Parts::new(&loda.data);
        let m = self.matrix(list);
        let (mut fill, mut line) = (parts.number(20).and_then(|i| self.fills.get(&i)), parts.number(10).and_then(|i| self.pens.get(&i)));
        if fill.is_none() || line.is_none() {
            let s = parts.number(200).map_or((None, None), |s| self.styled(s));
            (fill, line) = (fill.or(s.0), line.or(s.1));
        }
        let (mut fill, mut line) = (fill.cloned().unwrap_or(Fill::None), line.cloned().flatten());
        // Newer files say it again in words, which has spot colours, too.
        if let Some((style, _)) = parts.get(201).and_then(|d| style_at(d, 4)) {
            if let (Fill::Solid(c), Some(n)) = (&mut fill, style.text(&["fill", "primaryColor"]).and_then(named)) {
                *c = n;
            }
            if let (Some(l), Some(n)) = (&mut line, style.text(&["outline", "color"]).and_then(named)) {
                l.color = n;
            }
        }
        if let Some(lens) = parts.get(8000) {
            if lens.get(8) == Some(&5) {
                self.canvas.alpha = 1.0 - real(lens, 69).clamp(0.0, 100.0) / 100.0;
            } else {
                // Behind others, other things than the fill are seen.
                fill = Fill::None;
            }
        }
        let Some(d) = parts.get(30) else { return };
        let path = match parts.kind {
            1 if self.x5 => {
                let (w, h) = (real(d, 0), real(d, 8));
                let (sx, sy) = (real(d, 16).abs().max(1e-6), real(d, 24).abs().max(1e-6));
                let half = (w * sx).abs().min((h * sy).abs()) / 2.0 / ((sx + sy) / 2.0);
                let r = [3usize, 0, 1, 2].map(|i| {
                    let (p, v) = (32 + 24 * i, real(d, 40 + 24 * i));
                    (if u32_at(d, p) == 0 { v * half } else { v }, d.get(p + 16) != Some(&2))
                });
                rectangle(w, h, r)
            }
            1 => rectangle(num(d, 0), num(d, 4), [3usize, 0, 1, 2].map(|i| (num(d, 8 + 4 * i), true))),
            2 => ellipse(num(d, 0), num(d, 4), num(d, 8) / 1e6, num(d, 12) / 1e6, u32_at(d, 16) != 0),
            3 | 38 => path_of(d.get(4..).unwrap_or(&[]), u32_at(d, 0) as usize),
            20 => star(d, parts.get(11000).unwrap_or(&[])),
            5 => {
                let path = path_of(d.get(76..).unwrap_or(&[]), u32_at(d, 72) as usize);
                let Some(id) = self.pictures.get(&u32_at(d, 48)).cloned() else { return };
                let far = path.iter().fold((0f64, 0f64), |a, s| match *s {
                    Seg::Move(p) | Seg::Line(p) | Seg::Curve(_, _, p) => (a.0.max(p.0), a.1.max(p.1)),
                    Seg::Close => a,
                });
                // Cut to another form than a box, it fills that.
                if path.len() > 6 {
                    self.canvas.path(&path, &m, &Fill::Picture(id, None), line.as_ref());
                } else {
                    self.canvas.picture(&id, far.0, far.1, &m);
                    self.canvas.path(&path, &m, &Fill::None, line.as_ref());
                }
                return;
            }
            4 | 6 => {
                let Some(t) = o.kid(b"txsm") else { return };
                let size = if parts.kind == 6 { Some((num(d, 4), num(d, 8))) } else { None };
                let around = o.kid(b"bbox").map(|b| [0, 4, 8, 12].map(|p| num(&b.data, p)));
                self.text(&t.data, size, &m, around);
                return;
            }
            _ => return,
        };
        // Open lines have nothing inside.
        if parts.kind == 3 && !path.contains(&Seg::Close) {
            fill = Fill::None;
        }
        self.canvas.path(&path, &m, &fill, line.as_ref());
    }

    fn text(&mut self, d: &[u8], size: Option<(f64, f64)>, m: &Map, around: Option<[f64; 4]>) {
        let paras = paragraphs(d);
        if let Some((w, h)) = size {
            let mut s = String::new();
            for p in &paras {
                paragraph(&mut s, &Lines { align: p.align, line: p.line as f32, ..Lines::default() }, &p.runs, p.runs.first().map(|r| &r.0).unwrap_or(&Run::default()));
            }
            return self.canvas.frame(&s, w, h, m);
        }
        let mut down = 0.0;
        for p in &paras {
            let size = p.runs.iter().map(|r| r.0.size).fold(0.0, f32::max) as f64;
            match around {
                Some(b) if !p.angles.is_empty() => self.along(p, b),
                _ => self.canvas.text(&p.runs, p.align, &Map([1.0, 0.0, 0.0, 1.0, 0.0, -down]).then(m)),
            }
            down += size / UNIT * p.line * 1.2;
        }
    }

    /// Text on a path: each letter has its angle, and the box around them
    /// all tells where they are.
    fn along(&mut self, p: &Para, [x0, y0, x1, y1]: [f64; 4]) {
        let letters: Vec<(Run, String)> = p.runs.iter().flat_map(|(r, t)| t.chars().map(|c| (r.clone(), c.to_string()))).collect();
        let wide: Vec<f64> = letters.iter().map(|l| self.canvas.width(std::slice::from_ref(l)) / UNIT).collect();
        let n = letters.len().min(p.angles.len());
        // The middles of their feet, with the steps between them stretched.
        let places = |k: f64| {
            let (mut v, mut at) = (Vec::new(), (0.0, 0.0));
            for i in 0..n {
                if i > 0 {
                    let (s, c) = ((p.angles[i - 1] + p.angles[i]) / 2.0).sin_cos();
                    let step = (wide[i - 1] + wide[i]) / 2.0 * k;
                    at = (at.0 + c * step, at.1 + s * step);
                }
                v.push(at);
            }
            v
        };
        let bounds = |v: &[(f64, f64)]| {
            let mut b = [f64::MAX, f64::MAX, f64::MIN, f64::MIN];
            for (i, at) in v.iter().enumerate().filter(|e| !letters[e.0].1.trim().is_empty()) {
                let (s, c) = p.angles[i].sin_cos();
                let up = letters[i].0.size as f64 / UNIT * 0.72;
                for (x, y) in [(-0.45, 0.0), (0.45, 0.0), (-0.45, up), (0.45, up)] {
                    let x = x * wide[i];
                    let q = (at.0 + c * x - s * y, at.1 + s * x + c * y);
                    b = [b[0].min(q.0), b[1].min(q.1), b[2].max(q.0), b[3].max(q.1)];
                }
            }
            b
        };
        let want = [x0.min(x1), y0.min(y1), x0.max(x1), y0.max(y1)];
        let (mut lo, mut hi) = (0.2, 5.0);
        for _ in 0..40 {
            let k = (lo + hi) / 2.0;
            let b = bounds(&places(k));
            if b[2] - b[0] + b[3] - b[1] < want[2] - want[0] + want[3] - want[1] { lo = k } else { hi = k }
        }
        let v = places((lo + hi) / 2.0);
        let b = bounds(&v);
        let (dx, dy) = ((want[0] + want[2] - b[0] - b[2]) / 2.0, (want[1] + want[3] - b[1] - b[3]) / 2.0);
        for (i, at) in v.iter().enumerate() {
            let (s, c) = p.angles[i].sin_cos();
            self.canvas.text(&letters[i..i + 1], "ctr", &Map([c, s, -s, c, at.0 + dx, at.1 + dy]));
        }
    }
}

/// A polygon or a star: one side of it, turned as often as it has sides.
fn star(d: &[u8], how: &[u8]) -> Vec<Seg> {
    let side = path_of(d.get(4..).unwrap_or(&[]), u32_at(d, 0) as usize);
    let n = u32_at(how, 0);
    if !(2..=1000).contains(&n) || side.len() > 1000 || how.len() < 40 {
        return side;
    }
    let size = Map([real(how, 16), 0.0, 0.0, real(how, 24), num(how, 32), num(how, 36)]);
    let mut p = Vec::new();
    for i in 0..n {
        let (s, c) = (-(i as f64) * std::f64::consts::TAU / n as f64).sin_cos();
        let m = Map([c, s, -s, c, 0.0, 0.0]).then(&size);
        for q in &side {
            match *q {
                Seg::Move(a) if i == 0 => p.push(Seg::Move(m.at(a))),
                Seg::Line(a) => p.push(Seg::Line(m.at(a))),
                Seg::Curve(a, b, c) => p.push(Seg::Curve(m.at(a), m.at(b), m.at(c))),
                _ => {}
            }
        }
    }
    p.push(Seg::Close);
    p
}

struct Para {
    runs: Vec<(Run, String)>,
    align: &'static str,
    /// Distance of its lines, one for the usual.
    line: f64,
    /// Of the letters against the clock (in radians) when it is on a path.
    angles: Vec<f64>,
}

/// An object of styles with its length before it, in two bytes or one for a
/// character; and the place after it.
fn style_at(d: &[u8], p: usize) -> Option<(Json, usize)> {
    let n = u32_at(d, p) as usize;
    if d.get(p + 4) != Some(&b'{') || n < 2 {
        return None;
    }
    let (t, end): (Vec<char>, usize) = if d.get(p + 5) == Some(&0) {
        let end = n.checked_mul(2)?.checked_add(p + 4)?;
        (d.get(p + 4..end)?.chunks_exact(2).map(|b| char::from_u32(u16_at(b, 0) as u32).unwrap_or('?')).collect(), end)
    } else {
        let end = n.checked_add(p + 4)?;
        (String::from_utf8_lossy(d.get(p + 4..end)?).chars().collect(), end)
    };
    Some((Json::parse(&t)?.0, end))
}

/// The paragraphs of a text: each has its style, the styles of its runs
/// (those of them that differ), a style for each character and the text.
fn paragraphs(d: &[u8]) -> Vec<Para> {
    let near = |from: usize, far: usize| (from..(from + far).min(d.len())).find_map(|p| style_at(d, p));
    let mut out: Vec<Para> = Vec::new();
    let mut p = 40;
    while let Some((base, next)) = near(p, if out.is_empty() { 400 } else { 64 }) {
        let mut looks = Vec::new();
        p = next + 4;
        for _ in 0..u32_at(d, next).min(10_000) {
            let Some((j, next)) = near(p + 6, 60) else { break };
            looks.push(base.over(&j));
            p = next;
        }
        let n = u32_at(d, p) as usize;
        let Some(marks) = n.checked_mul(8).and_then(|e| d.get(p + 4..(p + 4).checked_add(e)?)) else { break };
        p += 4 + marks.len();
        let long = u32_at(d, p) as usize;
        let Some(text) = long.checked_add(p + 4).and_then(|e| d.get(p + 4..e)) else { break };
        p += 4 + long;
        // The first bit of a mark tells characters of two bytes.
        let (mut at, mut runs) = (0, Vec::<(usize, String)>::new());
        let all = if n > 0 { long / n } else { 1 };
        for m in marks.chunks_exact(8) {
            let two = if long % n == 0 { all == 2 } else { u16_at(m, 0) & 1 != 0 };
            let k = u16_at(m, 2) as usize / 2;
            let c = if two {
                char::from_u32(u16_at(text, at) as u32).unwrap_or('?')
            } else {
                let set = looks.get(k).unwrap_or(&base).num(&["character", "latin", "charset"]).unwrap_or(0.0) as u8;
                decode(of_charset(set), text.get(at..at + 1).unwrap_or(b" ")).chars().next().unwrap_or(' ')
            };
            at += if two { 2 } else { 1 };
            match runs.last_mut() {
                Some(r) if r.0 == k => r.1.push(c),
                _ => runs.push((k, c.to_string())),
            }
        }
        let mut angles = Vec::new();
        if d.get(p) == Some(&1) && p + 1 + 24 * n <= d.len() && n > 0 {
            angles = (0..n).map(|i| (num(d, p + 9 + 24 * i) / 1e6).to_radians()).collect();
            // Each is near the one before it.
            for i in 1..n {
                let turns = ((angles[i - 1] - angles[i]) / std::f64::consts::TAU).round();
                angles[i] += turns * std::f64::consts::TAU;
            }
            // Those on the other side of it are upside down.
            if angles.iter().map(|a| a.cos()).sum::<f64>() < 0.0 {
                angles.iter_mut().for_each(|a| *a -= std::f64::consts::PI);
            }
            p += 24 * n;
        }
        p += 1;
        let whole = looks.first().unwrap_or(&base);
        let align = match whole.num(&["paragraph", "justify"]).unwrap_or(0.0) as i32 {
            2 => "ctr",
            3 => "r",
            4 | 5 => "just",
            _ => "l",
        };
        let line = whole.num(&["paragraph", "interLineSpacing"]).map_or(1.0, |v| (v / 1e6).clamp(0.1, 10.0));
        let runs = runs.into_iter().map(|(k, t)| (look(looks.get(k).unwrap_or(whole)), t.replace(['\r', '\u{B}'], "\n"))).collect();
        out.push(Para { runs, align, line, angles });
        if out.len() >= 10_000 {
            break;
        }
    }
    out
}

/// The look of characters by their style.
fn look(j: &Json) -> Run {
    let part = |n: &str| j.num(&["character", "latin", n]).unwrap_or(0.0);
    let size = (part("size") * UNIT) as f32;
    let font = j.text(&["character", "latin", "font"]).unwrap_or("Arial");
    Run {
        font: font.into(),
        size: if size > 0.1 && size < 5000.0 { size } else { 24.0 },
        // Or it is a heavy font that may be missing.
        bold: part("weight") >= 512.0 || ["Black", "Heavy"].iter().any(|n| font.ends_with(n)),
        italic: part("italic") > 0.0,
        underline: part("underline") > 0.0,
        strike: part("strikeout") > 0.0,
        color: if j.text(&["character", "fill", "type"]) == Some("0") { None } else { j.text(&["character", "fill", "primaryColor"]).and_then(named) },
        ..Run::default()
    }
}

/// A colour as it is in styles: its model, whose it is and its parts.
fn named(t: &str) -> Option<[u8; 3]> {
    // Spot colours have what they look like after their names.
    let t = if t.starts_with("SPOT") { &t[t.find("RGB255,")?..] } else { t };
    let mut p = t.split(',');
    let model = p.next()?;
    let v: Vec<f64> = p.skip(1).take(4).map(|v| v.trim().parse().unwrap_or(0.0)).collect();
    let b = |i: usize| v.get(i).copied().unwrap_or(0.0).clamp(0.0, 255.0) as u8;
    Some(match model {
        "RGB255" | "RGB" => [b(0), b(1), b(2)],
        "CMYK" => color(2, [b(0), b(1), b(2), b(3)]),
        "CMYK255" | "CMYK100" => color(3, [b(0), b(1), b(2), b(3)]),
        "GRAY255" | "GRAY" => [b(0); 3],
        _ => return None,
    })
}

/// Reads a drawing; `files` are those with the contents of its chunks.
pub fn read(d: &[u8], files: &[Vec<u8>]) -> Option<Package> {
    let mut left = 3_000_000;
    let root = chunks(d, None, files, 0, &mut left).into_iter().next()?;
    let letter = root.name[3].to_ascii_uppercase();
    let version = match root.kid(b"vrsn").map(|v| u16_at(&v.data, 0)) {
        Some(v) if v >= 100 => v as u32,
        _ => char::from(letter).to_digit(36).unwrap_or(6) * 100,
    };
    // Before version 6 numbers have two bytes.
    if version < 600 {
        return None;
    }
    let new = version >= 1300;
    let (mut w, mut h) = (2_100_000.0, 2_970_000.0);
    let sound = |w: f64, h: f64| (1_000.0..100_000_000.0).contains(&w) && (1_000.0..100_000_000.0).contains(&h);
    if let Some(c) = root.find(b"mcfg") {
        // Where it is has changed.
        if let Some(s) = [12, 4, 8, 0].into_iter().skip(!new as usize).map(|p| (num(&c.data, p), num(&c.data, p + 4))).find(|s| sound(s.0, s.1)) {
            (w, h) = s;
        }
    }
    let mut r = Reader { new, x5: version >= 1500, fills: HashMap::new(), pens: HashMap::new(), styles: Vec::new(), pictures: HashMap::new(), canvas: Canvas::new(w, h) };
    if let Some(l) = root.find(b"filt") {
        for f in l.kids.iter().flat_map(|k| if k.name == *b"fild" { std::slice::from_ref(k) } else { k.kids.as_slice() }).filter(|f| f.name == *b"fild") {
            r.fills.insert(u32_at(&f.data, 0), fill(&f.data, new));
        }
    }
    for l in root.find(b"otlt").into_iter().flat_map(|l| &l.kids).filter(|l| l.name == *b"outl") {
        r.pens.insert(u32_at(&l.data, 0), pen(&l.data, new));
    }
    if new && version < 1600 {
        r.styles = root.find(b"stlt").map(|s| s.data.to_vec()).unwrap_or_default();
    }
    for b in root.find(b"bmpt").into_iter().flat_map(|l| &l.kids).filter(|b| b.name == *b"bmp ").take(20_000) {
        let at = b.data.iter().take(200).zip(b.data.iter().skip(1)).position(|p| p == (&b'R', &b'I'));
        if let Some(png) = at.and_then(|at| bitmap(&b.data[at..])) {
            let id = r.canvas.deck.media(png);
            r.pictures.insert(u32_at(&b.data, 0), id);
        }
    }
    pages(&root, (w, h), &mut r);
    if r.canvas.deck.len() == 0 {
        r.canvas.page(w, h);
    }
    r.canvas.finish()
}

fn pages(root: &Node, size: (f64, f64), r: &mut Reader) {
    for page in root.kids.iter().filter(|k| k.name == *b"page").take(5000) {
        // The first one is the master of all.
        if page.kid(b"flgs").is_some_and(|f| u32_at(&f.data, 0) & 0x1_0000 != 0) {
            continue;
        }
        let own = page.kid(b"lgob").and_then(|l| l.kid(b"loda")).and_then(|l| Parts::new(&l.data).get(19130).map(|d| (num(d, 0), num(d, 4))));
        let (w, h) = own.filter(|s| s.0 >= 1000.0 && s.1 >= 1000.0).unwrap_or(size);
        r.canvas.corner = (-w / 2.0, h / 2.0);
        let layers: Vec<&Node> = page.kid(b"gobj").into_iter().flat_map(|g| g.kids.iter()).filter(|l| l.name == *b"layr").collect();
        for l in layers.into_iter().rev() {
            // Guides, the grid and what lies beside the page are not shown.
            let kind = l.kid(b"lgob").and_then(|g| g.kid(b"loda")).map_or(0, |l| u32_at(&l.data, 16));
            if !matches!(kind, 11 | 12 | 17) {
                r.objects(l, 0);
            }
        }
        r.canvas.page(w, h);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::AnyDocument;

    fn num4(v: &[i32]) -> Vec<u8> {
        v.iter().flat_map(|v| v.to_le_bytes()).collect()
    }

    fn chunk(name: &[u8; 4], b: &[u8]) -> Vec<u8> {
        [&name[..], &(b.len() as u32).to_le_bytes(), b, &[0][..b.len() % 2]].concat()
    }

    fn list(kind: &[u8; 4], kids: &[Vec<u8>]) -> Vec<u8> {
        chunk(b"LIST", &[kind.to_vec(), kids.concat()].concat())
    }

    /// An object of a kind with its parts, which are in the order of their
    /// places.
    fn loda(kind: i32, parts: &[(i32, Vec<u8>)]) -> Vec<u8> {
        let n = parts.len() as i32;
        let mut at = 20 + 8 * n;
        let mut d = num4(&[0, n, 20, 20 + 4 * n, kind]);
        for p in parts {
            d.extend(num4(&[at]));
            at += p.1.len() as i32;
        }
        parts.iter().rev().for_each(|p| d.extend(num4(&[p.0])));
        parts.iter().for_each(|p| d.extend(&p.1));
        chunk(b"loda", &d)
    }

    fn place(x: f64, y: f64) -> Vec<u8> {
        let m: Vec<u8> = [1.0, 0.0, x, 0.0, 1.0, y].iter().flat_map(|v: &f64| v.to_le_bytes()).collect();
        list(b"trfl", &[chunk(b"trfd", &[num4(&[72, 1, 16, 0, 24, 72, 8, 0]), m].concat())])
    }

    /// A drawing of version 11 of 40 by 20 mm: a page that is not shown, and
    /// one with a red box and a green one behind it.
    fn drawing() -> Vec<Vec<u8>> {
        let fill = |id: i32, c: [u8; 4]| list(b"filc", &[chunk(b"fild", &[num4(&[id, 1]), vec![5, 0, 5, 0, 0, 0, 0, 0], c.to_vec()].concat())]);
        let doc = list(b"doc ", &[chunk(b"mcfg", &num4(&[0, 400_000, 200_000, 0])), list(b"filt", &[fill(1, [0, 0, 255, 0]), fill(2, [0, 255, 0, 0])])]);
        let layer = |kind: i32, kids: &[Vec<u8>]| list(b"layr", &[vec![list(b"lgob", &[loda(kind, &[])])], kids.to_vec()].concat());
        let rect = |w: i32, h: i32, f: i32, x: f64, y: f64| list(b"obj ", &[list(b"lgob", &[loda(1, &[(30, num4(&[w, h, 0, 0, 0, 0])), (20, num4(&[f]))]), place(x, y)])]);
        let page = |flags: i32, kids: &[Vec<u8>]| list(b"page", &[chunk(b"flgs", &num4(&[flags])), list(b"gobj", kids)]);
        let all = |f| rect(400_000, -200_000, f, -200_000.0, 100_000.0);
        let red = rect(100_000, -100_000, 1, -200_000.0, 100_000.0);
        vec![doc, page(0x1_0000, &[layer(0, &[all(1)])]), page(0, &[layer(12, &[all(1)]), layer(0, &[red, rect(200_000, -200_000, 2, -200_000.0, 100_000.0)])])]
    }

    fn riff(kids: &[Vec<u8>]) -> Vec<u8> {
        chunk(b"RIFF", &[b"CDRB".to_vec(), chunk(b"vrsn", &1100u16.to_le_bytes()), kids.concat()].concat())
    }

    fn check(d: Vec<u8>) {
        let a = AnyDocument::from_bytes(d, "cdr").unwrap();
        assert_eq!((a.format(), a.page_count()), ("CDR", 1));
        let (w, h) = a.page_size(0);
        assert!((w - 113.386).abs() < 0.01 && (h - 56.693).abs() < 0.01, "{w} {h}");
        let p = a.render(0, &crate::RenderOptions::default()).unwrap();
        for (x, y, c) in [(10, 10, [255, 0, 0]), (40, 10, [0, 255, 0]), (10, 45, [0, 255, 0]), (80, 30, [255; 3])] {
            assert_eq!(p.row(y, x)[..3], c, "{x} {y}");
        }
    }

    #[test]
    fn plain_and_packed() {
        let d = riff(&drawing());
        for n in (12..d.len()).step_by(11) {
            drop(read(&d[..n], &[]));
        }
        check(d);
        // Packed, with the sizes of the chunks in a table.
        let mut sizes = Vec::new();
        fn pack(d: &[u8], sizes: &mut Vec<i32>) -> Vec<u8> {
            let mut out = Vec::new();
            let mut p = 0;
            while p + 8 <= d.len() {
                let n = u32_at(d, p + 4) as usize;
                let body = &d[p + 8..p + 8 + n];
                out.extend(&d[p..p + 4]);
                out.extend((sizes.len() as u32).to_le_bytes());
                sizes.push(n as i32);
                if d[p..].starts_with(b"LIST") {
                    out.extend(&body[..4]);
                    out.extend(pack(&body[4..], sizes));
                } else {
                    out.extend(body);
                    out.extend(&[0][..n % 2]);
                }
                p += 8 + n + n % 2;
            }
            out
        }
        let plain = pack(&drawing().concat(), &mut sizes);
        let [a, b] = [plain, num4(&sizes)].map(|d| [b"CPng\x01\0\x04\0".to_vec(), crate::filter::deflate::zlib_encode(&d, 6)].concat());
        let packed = list(b"cmpr", &[num4(&[a.len() as i32, 0, b.len() as i32, 0]), a, b]);
        check(riff(&[packed]));
    }

    #[test]
    fn contents_in_other_files() {
        // The same drawing with what its chunks have in one file.
        fn split(d: &[u8], file: &mut Vec<u8>) -> Vec<u8> {
            let mut out = Vec::new();
            let mut p = 0;
            while p + 8 <= d.len() {
                let n = u32_at(d, p + 4) as usize;
                let body = &d[p + 8..p + 8 + n];
                if d[p..].starts_with(b"LIST") {
                    let kids = split(&body[4..], file);
                    out.extend(chunk(b"LIST", &[&body[..4], &kids].concat()));
                } else {
                    let (f, at) = if n <= 4 { (-1, [body, &[0; 8]].concat()[..8].to_vec()) } else { (0, num4(&[file.len() as i32, 0])) };
                    if f == 0 {
                        file.extend(body);
                    }
                    out.extend(chunk(d[p..p + 4].try_into().unwrap(), &[num4(&[f, n as i32]), at].concat()));
                }
                p += 8 + n + n % 2;
            }
            out
        }
        let mut file = Vec::new();
        let kids = split(&[chunk(b"vrsn", &1100u16.to_le_bytes()), drawing().concat()].concat(), &mut file);
        let root = chunk(b"RIFF", &[b"CDRB".to_vec(), kids].concat());
        let p = read(&root, &[file.clone()]).unwrap();
        let x = String::from_utf8(p.part("ppt/slides/s0.xml").unwrap()).unwrap();
        assert_eq!((x.matches("<sp>").count(), x.matches("FF0000").count(), x.find("00FF00") < x.find("FF0000")), (2, 1, true));
        assert!(read(&root, &[Vec::new()]).is_some());
    }

    #[test]
    fn newer_records() {
        // A fountain of two colours with an edge.
        let tint = |c: [u8; 4], at: u16| [vec![1, 12, 0, 0, 0, 5, 0, 5, 0, 0, 0, 0, 0], c.to_vec(), vec![0; 26], at.to_le_bytes().to_vec()].concat();
        let d = [num4(&[7, 0, 0]), vec![2, 0], vec![0; 8], num4(&[2]), vec![0; 14], vec![10, 0], num4(&[0, 20, -10]), vec![0; 8], vec![2, 0], tint([1, 2, 3, 0], 0), tint([9, 8, 7, 0], 100)].concat();
        let Fill::Fountain(f) = fill(&d, true) else { panic!() };
        assert_eq!((f.linear, f.middle, f.edge, f.stops), (false, (0.7, 0.6), 0.1, vec![(0.0, [3, 2, 1]), (1.0, [7, 8, 9])]));
        (0..d.len()).for_each(|n| drop(fill(&d[..n], true)));
        // An outline after another part.
        let main = [vec![4, 0, 1, 0, 1, 0], num4(&[2540]), vec![0; 54], vec![5, 0, 5, 0, 0, 0, 0, 0, 0, 0, 255, 0], vec![0; 14], vec![2, 0, 3, 0, 1, 0], vec![0; 34]].concat();
        let d = [num4(&[1, 3, 4, 0, 1, main.len() as i32]), main].concat();
        let p = pen(&d, true).unwrap();
        assert_eq!((p.color, p.width, p.dash, p.cap, p.round), ([255, 0, 0], 2540.0, vec![3.0, 1.0], 1, true));
        (0..d.len()).for_each(|n| drop(pen(&d[..n], true)));
    }

    #[test]
    fn styled_text() {
        let wide = |s: &str| [(s.len() as u32).to_le_bytes().to_vec(), s.bytes().flat_map(|b| [b, 0]).collect()].concat();
        let base = r#"{"character":{"latin":{"font":"Arial","size":"42333","weight":"64"},"fill":{"type":"1","primaryColor":"RGB255,USER,1,2,3,100"}},"paragraph":{"justify":"2"}}"#;
        let mark = |k: u8| [0, 0, 2 * k, 0, 0, 0, 0, 0];
        let d = [vec![0; 100], wide(base), num4(&[2]), vec![0; 6], wide("{}"), vec![0; 6], wide(r#"{"character":{"latin":{"weight":"1024"}}}"#), num4(&[3]), mark(0).to_vec(), mark(0).to_vec(), mark(1).to_vec(), num4(&[3]), b"abc".to_vec(), vec![0]].concat();
        let p = paragraphs(&d);
        assert_eq!((p.len(), p[0].align), (1, "ctr"));
        let r: Vec<_> = p[0].runs.iter().map(|r| (r.1.as_str(), r.0.bold, r.0.size.round(), r.0.color)).collect();
        assert_eq!(r, [("ab", false, 12.0, Some([1, 2, 3])), ("c", true, 12.0, Some([1, 2, 3]))]);
        (0..d.len()).for_each(|n| drop(paragraphs(&d[..n])));
        assert_eq!(named("SPOT,USER,5,X,RGB255,USER,9,8,7,100"), Some([9, 8, 7]));
    }
}
