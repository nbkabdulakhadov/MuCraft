//! Corel Presentation Exchange: pages of instructions, each with its length
//! and number. What it says is in fields with a tag and a length in the
//! files of 32 bits, and one after the other in those of 16 bits. Colours,
//! pens and the like are in tables at the end, counted from one.

use super::super::deck::Run;
use super::super::package::Package;
use super::{bitmap, color, ellipse, num, path_of, real, rectangle, u16_at, u32_at, Canvas, Fill, Fountain, Map, Pen, Pt, Seg, UNIT};
use crate::util::codepage::decode;

/// Instructions beyond this many are left out.
const MAX_STEPS: usize = 2_000_000;

/// The field with a tag, when there is one.
fn field(d: &[u8], tag: u8) -> Option<&[u8]> {
    let mut p = 0;
    while d.get(p).is_some_and(|t| *t != 0xFF) {
        let n = u16_at(d, p + 1) as usize;
        if n < 3 {
            return None;
        }
        if d[p] == tag {
            return d.get(p + 3..(p + n).min(d.len()));
        }
        p += n;
    }
    None
}

/// How long fields are, with the mark of their end.
fn length(d: &[u8]) -> usize {
    let mut p = 0;
    while d.get(p).is_some_and(|t| *t != 0xFF) {
        let n = u16_at(d, p + 1) as usize;
        if n < 3 {
            return d.len();
        }
        p += n;
    }
    (p + 1).min(d.len())
}

/// The chunks of a list: their names and contents.
fn chunks(d: &[u8], from: usize) -> Vec<(&[u8], &[u8])> {
    let mut v = Vec::new();
    let mut p = from;
    while let (Some(name), true) = (d.get(p..p.saturating_add(4)), v.len() < 100_000) {
        // Instructions may be between the chunks of drawings within others.
        if !name.iter().all(|c| c.is_ascii_graphic() || *c == b' ') {
            let Some(next) = d[p..].windows(4).take(256).position(|w| w == b"LIST" || w.iter().all(|c| c.is_ascii_lowercase())) else { break };
            p += next;
            continue;
        }
        let n = u32_at(d, p + 4) as usize;
        let Some(body) = d.get(p + 8..(p + 8).saturating_add(n).min(d.len())) else { break };
        v.push((name, body));
        p = p.saturating_add(8 + n + (n & 1));
    }
    v
}

#[derive(Default)]
struct Tables {
    colors: Vec<[u8; 3]>,
    /// Kinds of lines: their type, and the form of ends and corners.
    kinds: Vec<(u8, u8)>,
    widths: Vec<f64>,
    dashes: Vec<Vec<f64>>,
    /// Arrows at the start and end.
    ends: Vec<(usize, usize)>,
    /// Kind, colour, ends, width and dashes of outlines.
    lines: Vec<[usize; 5]>,
    fonts: Vec<String>,
    tips: Vec<Vec<Seg>>,
    /// Pictures in the deck.
    pictures: Vec<Option<String>>,
    /// Where patterns are.
    patterns: Vec<usize>,
}

/// The entries of a table in files of 32 bits: each has fields.
fn entries(d: &[u8]) -> Vec<&[u8]> {
    let mut v = Vec::new();
    let mut p = 2;
    for _ in 0..u16_at(d, 0) {
        let Some(rest) = d.get(p..).filter(|r| !r.is_empty()) else { break };
        let n = length(rest);
        v.push(&rest[..n]);
        p += n;
    }
    v
}

impl Tables {
    fn read(d: &[u8], wide: bool, canvas: &mut Canvas) -> Tables {
        let mut t = Tables::default();
        for (name, b) in chunks(d, 12) {
            let words = |p: usize, n: usize| (0..n).map(|i| u16_at(b, p + 2 * i) as usize).collect::<Vec<_>>();
            let count = u16_at(b, 0) as usize;
            match name {
                b"rclr" if wide => {
                    t.colors = entries(b)
                        .iter()
                        .map(|e| match field(e, 10) {
                            // With a model as in newer drawings.
                            Some(c) if c.len() >= 21 => color(u16_at(c, 9), c[17..21].try_into().unwrap_or_default()),
                            _ => {
                                let (kind, v) = (field(e, 1).unwrap_or(&[]), field(e, 2).unwrap_or(&[]));
                                old_color(kind.first().copied().unwrap_or(0), v)
                            }
                        })
                        .collect();
                }
                b"rclr" => {
                    let mut p = 2;
                    for _ in 0..count {
                        let kind = b.get(p).copied().unwrap_or(0);
                        t.colors.push(old_color(kind, b.get(p + 2..).unwrap_or(&[])));
                        p += 2 + parts(kind);
                    }
                }
                b"rott" if wide => t.kinds = entries(b).iter().map(|e| field(e, 1).map_or((0, 0), |f| (f.first().copied().unwrap_or(0), f.get(1).copied().unwrap_or(0)))).collect(),
                b"rott" => t.kinds = b.get(2..).unwrap_or(&[]).chunks_exact(2).take(count).map(|e| (e[0], e[1])).collect(),
                b"rpen" if wide => t.widths = entries(b).iter().map(|e| field(e, 1).map_or(0.0, |f| u32_at(f, 0) as f64)).collect(),
                b"rpen" => {
                    // A width, its stretch and angle, and a matrix that
                    // may be there.
                    let mut p = 2;
                    for _ in 0..count.min(b.len()) {
                        t.widths.push(u16_at(b, p) as f64);
                        p += if u16_at(b, p + 8) == 1 { 10 } else { 58 };
                    }
                }
                b"rdot" => {
                    let dash = |f: &[u8]| (0..u16_at(f, 0).min(50) as usize).map(|i| u16_at(f, 2 + 2 * i) as f64).collect::<Vec<f64>>();
                    if wide {
                        t.dashes = entries(b).iter().map(|e| field(e, 1).map_or(Vec::new(), dash)).collect();
                    } else {
                        let mut p = 2;
                        for _ in 0..count.min(b.len()) {
                            t.dashes.push(dash(b.get(p..).unwrap_or(&[])));
                            p += 2 + 2 * u16_at(b, p) as usize;
                        }
                    }
                }
                b"rota" => t.ends = words(2, 2 * count).chunks_exact(2).map(|e| (e[0], e[1])).collect(),
                b"rotl" => {
                    // Kind, screen, colour, ends, width and dashes.
                    let line = |f: &[u8]| [0, 4, 6, 8, 10].map(|p| u16_at(f, p) as usize);
                    t.lines = if wide { entries(b).iter().map(|e| field(e, 1).map_or([0; 5], line)).collect() } else { b.get(2..).unwrap_or(&[]).chunks_exact(12).take(count).map(line).collect() };
                }
                b"rfnt" if wide => t.fonts = fonts(b),
                b"LIST" if b.starts_with(b"indx") => {
                    for (name, b) in chunks(b, 4) {
                        let (n, step) = (u16_at(b, 0) as usize, u16_at(b, 2) as usize);
                        let places = |first: usize, at: usize, step: usize| (0..n).map(move |i| u32_at(b, first + i * step + at) as usize);
                        // Each of some has its size before it.
                        match name {
                            b"ixef" if step >= 4 => t.pictures = places(4, 0, step + 2).map(|p| picture(d, p, wide).map(|p| canvas.deck.media(p))).collect(),
                            b"ixpc" if step >= 8 => t.patterns = places(4, 4, step + 2).collect(),
                            b"ixtl" if u16_at(b, 4) == 6 => t.tips = places(6, 0, step.max(4)).map(|p| tip(d, p, wide)).collect(),
                            _ => {}
                        }
                    }
                }
                _ => {}
            }
        }
        t
    }

    fn color(&self, i: usize) -> [u8; 3] {
        i.checked_sub(1).and_then(|i| self.colors.get(i)).copied().unwrap_or([0; 3])
    }

    /// The outline of this number.
    fn pen(&self, i: usize, unit: f64) -> Option<Pen> {
        let [kind, color, ends, width, dash] = *self.lines.get(i.checked_sub(1)?)?;
        let pick = |i: usize| i.checked_sub(1);
        let (kind, form) = pick(kind).and_then(|i| self.kinds.get(i)).copied().unwrap_or((2, 0));
        if kind & 1 != 0 {
            return None;
        }
        let dash = if kind & 4 != 0 { pick(dash).and_then(|i| self.dashes.get(i)).cloned().unwrap_or_default() } else { Vec::new() };
        let tip = |i: usize| pick(i).and_then(|i| self.tips.get(i)).cloned().unwrap_or_default();
        let (a, b) = pick(ends).and_then(|i| self.ends.get(i)).copied().unwrap_or_default();
        Some(Pen { color: self.color(color), width: pick(width).and_then(|i| self.widths.get(i)).copied().unwrap_or(0.0) * unit, dash, cap: (form & 15) as u16, round: form >> 4 == 1, tips: [tip(a), tip(b)] })
    }
}

/// How many bytes a colour of a model has.
fn parts(kind: u8) -> usize {
    match kind {
        1 | 2 | 3 | 5 | 6 | 7 | 10 | 11 | 12 | 17 => if matches!(kind, 1 | 2 | 3 | 17 | 6 | 7) { 4 } else { 3 },
        4 => 3,
        _ => 1,
    }
}

/// A colour of the first kind: red comes first in it.
fn old_color(kind: u8, v: &[u8]) -> [u8; 3] {
    let b = |i: usize| v.get(i).copied().unwrap_or(0);
    if kind == 5 { [b(0), b(1), b(2)] } else { color(kind as u16, [b(0), b(1), b(2), b(3)]) }
}

fn fonts(b: &[u8]) -> Vec<String> {
    entries(b).iter().map(|e| field(e, 1).map_or(String::new(), |f| decode(1252, f.get(2..(2 + u16_at(f, 0) as usize).min(f.len())).unwrap_or(&[])).trim_end_matches('\0').to_string())).collect()
}

/// The end of a line, for one of the width of a unit.
fn tip(d: &[u8], p: usize, wide: bool) -> Vec<Seg> {
    let Some(f) = (if wide { d.get(p..).and_then(|d| field(d, 1)) } else { None }) else { return Vec::new() };
    let k = |p: (f64, f64)| (p.0 / 127_000.0, p.1 / 127_000.0);
    path_of(f.get(2..).unwrap_or(&[]), u16_at(f, 0) as usize)
        .into_iter()
        .map(|s| match s {
            Seg::Move(p) => Seg::Move(k(p)),
            Seg::Line(p) => Seg::Line(k(p)),
            Seg::Curve(a, b, c) => Seg::Curve(k(a), k(b), k(c)),
            Seg::Close => Seg::Close,
        })
        .collect()
}

/// The picture in a list at a place in the file.
fn picture(d: &[u8], at: usize, wide: bool) -> Option<Vec<u8>> {
    let list = d.get(at..).filter(|l| l.starts_with(b"LIST"))?;
    let list = list.get(8..(8 + u32_at(list, 4) as usize).min(list.len()))?;
    let (_, b) = chunks(list, 4).into_iter().find(|c| c.0 == b"data")?;
    let b = if wide { b.get(5..).filter(|_| b[0] != b'B' && b[0] != b'R').unwrap_or(b) } else { b };
    if b.starts_with(b"RI") { bitmap(b) } else { b.starts_with(b"BM").then(|| b.to_vec()) }
}

/// Text at hand: its matrix, look and font.
struct Story {
    m: Map,
    run: Run,
}

struct Reader<'a> {
    d: &'a [u8],
    wide: bool,
    /// Units to one of the file.
    unit: f64,
    t: Tables,
    canvas: Canvas,
    story: Story,
    steps: usize,
}

impl Reader<'_> {
    /// The fill and outline at the start of an instruction, and how long
    /// they are.
    fn look(&self, d: &[u8]) -> (Fill, Option<Pen>, usize) {
        let flags = d.first().copied().unwrap_or(0);
        let mut p = 1;
        let (mut fill, mut pen) = (Fill::None, None);
        if flags & 1 != 0 {
            let part = d.get(p..).unwrap_or(&[]);
            if self.wide {
                let f = field(part, 1).unwrap_or(&[]);
                fill = self.fill(u16_at(f, 0), f.get(2..).unwrap_or(&[]));
                p += length(part);
            } else {
                // Only plain colours are read, as others tell no length.
                let kind = u16_at(part, 0);
                if kind == 1 {
                    fill = Fill::Solid(self.t.color(u16_at(part, 2) as usize));
                }
                p += match kind {
                    0 => 2,
                    1 => 6,
                    _ => return (Fill::None, None, d.len()),
                };
            }
        }
        if flags & 2 != 0 {
            let part = d.get(p..).unwrap_or(&[]);
            let i = if self.wide { field(part, 1).map_or(0, |f| u16_at(f, 0)) } else { u16_at(part, 0) };
            pen = self.t.pen(i as usize, self.unit);
            p += if self.wide { length(part) } else { 2 };
        }
        (fill, pen, p)
    }

    fn fill(&self, kind: u16, f: &[u8]) -> Fill {
        let one = field(f, 1).unwrap_or(&[]);
        let index = u16_at(one, 0) as usize;
        match kind {
            1 => Fill::Solid(self.t.color(index)),
            2 => {
                let list = field(f, 2).unwrap_or(&[]);
                let stops: Vec<(f64, [u8; 3])> = list.get(2..).unwrap_or(&[]).chunks_exact(4).take(u16_at(list, 0) as usize).map(|s| (u16_at(s, 2) as f64 / 100.0, self.t.color(u16_at(s, 0) as usize))).collect();
                match stops.as_slice() {
                    [] => Fill::None,
                    [one] => Fill::Solid(one.1),
                    _ => Fill::Fountain(Fountain { linear: index == 0, angle: num(one, 6) / 1e6, middle: (0.5 + num(one, 10) / 100.0, 0.5 - num(one, 14) / 100.0), edge: u16_at(one, 4) as f64 / 100.0, stops, hides: (1.0, 1.0) }),
                }
            }
            // Patterns of two colours by the mean of them.
            7 | 8 => {
                let tail = length(one.get(2..).unwrap_or(&[])) + 2;
                let (a, b) = (self.t.color(u16_at(one, tail) as usize), self.t.color(u16_at(one, tail + 2) as usize));
                Fill::Solid([0, 1, 2].map(|i| ((a[i] as u16 + b[i] as u16) / 2) as u8))
            }
            // Others are drawings: of them the first picture or colour.
            9..=11 => index.checked_sub(1).and_then(|i| self.t.patterns.get(i)).map_or(Fill::None, |p| self.pattern(*p)),
            _ => Fill::None,
        }
    }

    fn pattern(&self, at: usize) -> Fill {
        let Some(b) = self.d.get(at..).filter(|b| b.starts_with(b"proc")) else { return Fill::None };
        let b = &b[8..(8 + u32_at(b, 4) as usize).min(b.len())];
        let mut p = 0;
        for _ in 0..200 {
            let (n, code) = (u16_at(b, p) as usize, (u16_at(b, p + 2) as i16).unsigned_abs());
            let Some(body) = b.get(p + 4..p + n).filter(|_| n >= 4) else { break };
            match code {
                67 | 68 | 66 => {
                    let shape = field(body, 1).unwrap_or(&[]);
                    // Not into patterns of patterns.
                    let f = if shape.first().is_some_and(|f| f & 1 != 0) { field(&shape[1..], 1).unwrap_or(&[]) } else { &[] };
                    if u16_at(f, 0) == 1 {
                        return self.fill(1, &f[2..]);
                    }
                }
                69 => {
                    if let Some(Some(id)) = self.image(body).map(|i| i.0) {
                        return Fill::Picture(id, None);
                    }
                }
                _ => {}
            }
            p += n;
        }
        Fill::None
    }

    /// The picture that is drawn, its size and place.
    fn image(&self, d: &[u8]) -> Option<(Option<String>, [f64; 4], Map)> {
        let f = field(d, 2)?;
        let b = [0, 4, 8, 12].map(|p| num(f, p));
        let at = f.len().checked_sub(6 + 2 + 48)?;
        let v = |i: usize| real(f, at + 2 + 8 * i);
        // The matrix, then which one it is.
        let m = Map([v(0), v(1), v(2), v(3), v(4), v(5)]);
        let i = u16_at(f, f.len() - 4) as usize;
        Some((self.t.pictures.get(i.checked_sub(1)?).cloned().flatten(), b, m))
    }

    /// Points and their kinds, as a path.
    fn curve(&self, d: &[u8]) -> Vec<Seg> {
        let n = u16_at(d, 0) as usize;
        if self.wide {
            return path_of(d.get(2..).unwrap_or(&[]), n);
        }
        let Some(all) = d.get(2..2 + 5 * n) else { return Vec::new() };
        let mut b: Vec<u8> = all[..4 * n].chunks_exact(2).flat_map(|v| (u16_at(v, 0) as i16 as i32).to_le_bytes()).collect();
        b.extend(&all[4 * n..]);
        path_of(&b, n)
    }

    fn run(&mut self, code: u16, d: &[u8]) {
        let wide = self.wide;
        let scale = Map([self.unit, 0.0, 0.0, self.unit, 0.0, 0.0]);
        match code {
            // Curves, rectangles and ellipses.
            66..=68 => {
                let head = if wide { field(d, 1).unwrap_or(&[]) } else { d };
                let (fill, pen, used) = self.look(head);
                let b = if wide { field(d, 2).unwrap_or(&[]) } else { d.get(used..).unwrap_or(&[]) };
                if code == 67 {
                    let path = self.curve(b);
                    return self.canvas.path(&path, &scale, &fill, pen.as_ref());
                }
                let step = if wide { 4 } else { 2 };
                let v = |i: usize| if wide { num(b, i * step) } else { u16_at(b, i * step) as i16 as f64 };
                let (cx, cy, w, h) = (v(0), v(1), v(2), v(3));
                // Around the middle, turned against the clock.
                let (path, turn) = if code == 68 {
                    let r = v(4);
                    (rectangle(w, h, [(r, true); 4]), u32_at(b, 5 * step) as i32 as f64)
                } else {
                    (ellipse(w, h, num(b, 4 * step) / 1e6, num(b, 4 * step + 4) / 1e6, b.get(5 * step + 8).is_some_and(|p| *p != 0)), num(b, 4 * step + 8))
                };
                let (s, c) = (turn / 1e6).to_radians().sin_cos();
                let m = Map([1.0, 0.0, 0.0, 1.0, -w / 2.0, -h / 2.0]).then(&Map([c, s, -s, c, cx, cy])).then(&scale);
                self.canvas.path(&path, &m, &fill, pen.as_ref());
            }
            69 if wide => {
                if let Some((Some(id), [l, t, r, b], m)) = self.image(d) {
                    let at = Map([1.0, 0.0, 0.0, 1.0, l.min(r), t.min(b)]).then(&m).then(&scale);
                    self.canvas.picture(&id, (r - l).abs(), (t - b).abs(), &at);
                }
            }
            // The matrix of a text and the look of its characters.
            70 => self.story = Story { m: Map::SAME, run: Run::default() },
            72 if wide => {
                if let Some(f) = field(d, 2).filter(|f| f.len() >= 50) {
                    let v = |i: usize| real(f, 2 + 8 * i);
                    self.story.m = Map([v(0), v(1), v(2), v(3), v(4), v(5)]);
                }
            }
            85 if wide => {
                if let (Fill::Solid(c), ..) = self.look(field(d, 1).unwrap_or(&[])) {
                    self.story.run.color = Some(c);
                }
                let f = field(d, 2).unwrap_or(&[]);
                if let Some(n) = (u16_at(f, 0) as usize).checked_sub(1).and_then(|i| self.t.fonts.get(i)) {
                    self.story.run.font = n.clone();
                }
                self.story.run.size = (u32_at(f, 2) as f64 * UNIT).clamp(0.1, 5000.0) as f32;
            }
            65 if wide => self.letters(field(d, 1).unwrap_or(&[])),
            _ => {}
        }
    }

    /// Characters, then the place of each.
    fn letters(&mut self, f: &[u8]) {
        let n = u16_at(f, 0) as usize;
        let (Some(text), Some(places)) = (f.get(2..2 + 2 * n), f.get(2 + 2 * n..2 + 10 * n)) else { return };
        let mut words: Vec<(f64, f64, String)> = Vec::new();
        let mut apart = true;
        for (c, p) in text.chunks_exact(2).zip(places.chunks_exact(8)) {
            let (c, x, y) = (char::from_u32(u16_at(c, 0) as u32).unwrap_or('?'), num(p, 0), num(p, 4));
            match words.last_mut() {
                // Words go together, as the fonts at hand set them.
                Some(w) if !apart && w.1 == y => w.2.push(c),
                _ if c == ' ' => {}
                _ => words.push((x, y, c.to_string())),
            }
            apart = c == ' ';
        }
        for (x, y, t) in words {
            let m = Map([1.0, 0.0, 0.0, 1.0, x, y]).then(&self.story.m).then(&Map([self.unit, 0.0, 0.0, self.unit, 0.0, 0.0]));
            let run = self.story.run.clone();
            self.canvas.text(&[(run, t)], "l", &m);
        }
    }

    /// Runs the instructions of a page.
    fn page(&mut self, mut p: usize) {
        let mut around = [0.0; 4];
        loop {
            self.steps += 1;
            let mut n = u16_at(self.d, p) as i16 as i32 as usize;
            let mut head = 4;
            if n == usize::MAX {
                // Long ones have their length after that.
                n = u32_at(self.d, p + 2) as usize;
                head = 8;
            }
            let code = (u16_at(self.d, p + head - 2) as i16).unsigned_abs();
            let Some(body) = self.d.get(p + head..p.saturating_add(n)) else { break };
            if n < head || self.steps > MAX_STEPS {
                break;
            }
            match code {
                9 => {
                    let f = if self.wide { field(body, 1).unwrap_or(&[]) } else { body };
                    around = if self.wide { [6, 10, 14, 18].map(|p| num(f, p)) } else { [6, 8, 10, 12].map(|p| u16_at(f, p) as i16 as f64) }.map(|v| v * self.unit);
                    self.canvas.corner = (around[0].min(around[2]), around[1].max(around[3]));
                }
                10 => break,
                111 => {
                    let to = if self.wide { field(body, 1).map_or(0, |f| u32_at(f, 0)) } else { u32_at(body, 0) } as usize;
                    if to <= p {
                        break;
                    }
                    p = to;
                    continue;
                }
                _ => self.run(code, body),
            }
            p += n;
        }
        let side = |a: f64, b: f64| (a - b).abs().max(1000.0);
        self.canvas.page(side(around[0], around[2]), side(around[1], around[3]));
    }
}

pub fn read(d: &[u8]) -> Option<Package> {
    read_at(d).map(|r| r.0)
}

/// The same, and where the upper left corner of the last page is.
pub fn read_at(d: &[u8]) -> Option<(Package, Pt)> {
    let all = chunks(d, 12);
    let cont = all.iter().find(|c| c.0 == b"cont")?.1;
    // How many bytes numbers have, as a digit, and what one of them is of
    // an inch or a metre.
    let wide = cont.get(52) != Some(&b'2');
    let unit = real(cont, 64) * if u16_at(cont, 62) == 64 { 254_000.0 } else { 1e7 };
    let unit = if (0.01..100_000.0).contains(&unit) { unit } else if wide { 1.0 } else { 254.0 };
    let mut canvas = Canvas::new(2_100_000.0, 2_970_000.0);
    let t = Tables::read(d, wide, &mut canvas);
    let mut r = Reader { d, wide, unit, t, canvas, story: Story { m: Map::SAME, run: Run::default() }, steps: 0 };
    for (name, b) in all.iter().take(20_000) {
        if *name == b"page" && r.steps < MAX_STEPS {
            r.page(b.as_ptr() as usize - d.as_ptr() as usize);
        }
    }
    let corner = r.canvas.corner;
    r.canvas.finish().map(|p| (p, corner))
}

#[cfg(test)]
mod tests {
    use crate::AnyDocument;

    fn num2(v: &[i16]) -> Vec<u8> {
        v.iter().flat_map(|v| v.to_le_bytes()).collect()
    }

    fn num4(v: &[i32]) -> Vec<u8> {
        v.iter().flat_map(|v| v.to_le_bytes()).collect()
    }

    fn chunk(name: &[u8; 4], b: &[u8]) -> Vec<u8> {
        [&name[..], &(b.len() as u32).to_le_bytes(), b, &[0][..b.len() % 2]].concat()
    }

    fn step(code: i16, b: &[u8]) -> Vec<u8> {
        [num2(&[b.len() as i16 + 4, code]), b.to_vec()].concat()
    }

    fn tag(t: u8, b: &[u8]) -> Vec<u8> {
        [&[t][..], &(b.len() as u16 + 3).to_le_bytes(), b].concat()
    }

    fn file(wide: bool, page: &[Vec<u8>], tables: &[Vec<u8>]) -> Vec<u8> {
        let mut cont = vec![0; 180];
        cont[52] = if wide { b'4' } else { b'2' };
        cont[62] = if wide { 35 } else { 64 };
        cont[64..72].copy_from_slice(&if wide { 1e-7f64 } else { 0.001 }.to_le_bytes());
        let body = [b"CMX1".to_vec(), chunk(b"cont", &cont), chunk(b"page", &page.concat()), tables.concat()].concat();
        chunk(b"RIFF", &body)
    }

    /// Two pixels, each as its row and column, and what they are.
    fn check(d: Vec<u8>, size: (f32, f32), pixels: &[(i32, i32, [u8; 3])]) {
        for n in (12..d.len()).step_by(7) {
            if let Ok(a) = AnyDocument::from_bytes(d[..n].to_vec(), "cmx") {
                a.page_size(0);
            }
        }
        let a = AnyDocument::from_bytes(d, "cmx").unwrap();
        assert_eq!((a.format(), a.page_count()), ("CMX", 1));
        let s = a.page_size(0);
        assert!((s.0 - size.0).abs() < 0.01 && (s.1 - size.1).abs() < 0.01, "{s:?}");
        let p = a.render(0, &crate::RenderOptions::default()).unwrap();
        for (x, y, c) in pixels {
            assert_eq!(&p.row(*y, *x)[..3], c, "{x} {y}");
        }
    }

    #[test]
    fn fields_of_32_bits() {
        // A page of an inch; a red box of half of it at the top left, and
        // a curve around a blue triangle that is jumped over.
        let end = |v: Vec<u8>| [v, vec![0xFF]].concat();
        let begin = step(9, &end(tag(1, &[num2(&[1, 0, 0]), num4(&[0, 254_000, 254_000, 0])].concat())));
        let look = |c: i16| tag(1, &[vec![1], end(tag(1, &[num2(&[1]), end(tag(1, &num2(&[c, 1])))].concat()))].concat());
        let rect = step(68, &end([look(1), tag(2, &num4(&[63_500, 190_500, 127_000, 127_000, 0, 0]))].concat()));
        let path = |c| step(67, &end([look(c), tag(2, &[num2(&[3]), num4(&[254_000, 0, 254_000, 127_000, 127_000, 0]), vec![0x0C, 0x44, 0x48]].concat())].concat()));
        let colors = [num2(&[2]), [0u8, 255].iter().flat_map(|r| end([tag(1, &[5, 5]), tag(2, &[255 - r, 0, *r])].concat())).collect()].concat();
        let pages = [begin, rect, path(2), step(10, &[])];
        let d = file(true, &pages, &[chunk(b"rclr", &colors)]);
        check(d, (72.0, 72.0), &[(18, 18, [255, 0, 0]), (60, 18, [255; 3]), (68, 68, [0, 0, 255]), (45, 45, [255; 3])]);
    }

    #[test]
    fn numbers_of_16_bits() {
        // In thousandths of an inch, with a line around it.
        let begin = step(9, &num2(&[1, 0, 0, 0, 1000, 2000, 0]));
        let rect = step(68, &[vec![3], num2(&[1, 1, 1, 1]), num2(&[500, 500, 800, 800, 0, 0, 0])].concat());
        let tables = [
            chunk(b"rclr", &[num2(&[2]), vec![5, 5, 0, 255, 0, 5, 5, 0, 0, 0]].concat()),
            chunk(b"rotl", &num2(&[1, 1, 1, 2, 1, 1, 1])),
            chunk(b"rott", &[num2(&[1]), vec![2, 0]].concat()),
            chunk(b"rpen", &num2(&[1, 100, 0, 0, 0, 1])),
        ];
        let d = file(false, &[begin, rect, step(10, &[])], &tables);
        check(d, (144.0, 72.0), &[(36, 36, [0, 255, 0]), (7, 36, [0; 3]), (120, 36, [255; 3])]);
    }
}
