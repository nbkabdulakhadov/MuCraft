//! Drawings of CorelDRAW (`.cdr`) and Corel Presentation Exchange
//! (`.cmx`), made into slides with a page for each of theirs. Both count in
//! ten-thousandths of a millimetre with y up.

mod cdr;
mod cmx;
mod json;

use super::deck::{paragraph, Deck, Lines, Run};
use super::fonts::{Face, Fonts};
use super::package::Package;
use super::word::{emu, hex};
use crate::error::{Error, Result};
use crate::formats::{zip::Zip, AnyDocument};
use crate::render::colorspace::cmyk8_to_rgb8;
use std::fmt::Write;
use std::sync::Arc;

/// Points to a unit.
const UNIT: f64 = 72.0 / 254_000.0;
/// Shapes beyond this many are left out.
const MAX_SHAPES: usize = 200_000;

/// Reads a drawing that is not a zip archive; `None` when it is of neither
/// kind.
pub fn read(d: &[u8]) -> Option<(&'static str, Result<Package>)> {
    let kind = d.get(8..12).filter(|_| d.starts_with(b"RIFF") || d.starts_with(b"RIFX"))?;
    let bad = || Error::Unsupported("this version of CorelDRAW".into());
    if kind == b"CMX1" {
        return Some(("CMX", cmx::read(d).ok_or_else(bad)));
    }
    (kind.eq_ignore_ascii_case(b"cdr ") || kind[..3].eq_ignore_ascii_case(b"CDR")).then(|| ("CDR", cdr::read(d, &[]).ok_or_else(bad)))
}

/// The drawing in a zip archive of CorelDRAW X4 and later.
pub fn main_part(z: &Zip) -> Option<&'static str> {
    ["content/riffData.cdr", "content/root.dat"].into_iter().find(|n| z.find(n).is_some())
}

pub fn read_zip(z: &Zip) -> Result<Package> {
    let main = main_part(z).and_then(|n| z.read_name(n)).unwrap_or_default();
    // From X6 on, the contents of the chunks are in other files.
    let names = z.read_name("content/dataFileList.dat").map(|l| String::from_utf8_lossy(&l).into_owned()).unwrap_or_default();
    let files: Vec<Vec<u8>> = names.lines().take(10_000).map(|n| z.read_name(&format!("content/data/{}", n.trim())).unwrap_or_default()).collect();
    cdr::read(&main, &files).ok_or_else(|| Error::Unsupported("this version of CorelDRAW".into()))
}

fn u16_at(d: &[u8], p: usize) -> u16 {
    d.get(p..).and_then(|b| b.first_chunk()).map_or(0, |b| u16::from_le_bytes(*b))
}

fn u32_at(d: &[u8], p: usize) -> u32 {
    d.get(p..).and_then(|b| b.first_chunk()).map_or(0, |b| u32::from_le_bytes(*b))
}

/// A signed number as a length.
fn num(d: &[u8], p: usize) -> f64 {
    u32_at(d, p) as i32 as f64
}

/// A floating-point number, zero where it makes no sense.
fn real(d: &[u8], p: usize) -> f64 {
    let v = d.get(p..).and_then(|b| b.first_chunk()).map_or(0.0, |b| f64::from_le_bytes(*b));
    if v.is_finite() && v.abs() < 1e12 { v } else { 0.0 }
}

type Pt = (f64, f64);

/// `x' = a x + c y + e`, `y' = b x + d y + f`.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Map([f64; 6]);

impl Map {
    const SAME: Map = Map([1.0, 0.0, 0.0, 1.0, 0.0, 0.0]);

    fn at(&self, p: Pt) -> Pt {
        let m = &self.0;
        (m[0] * p.0 + m[2] * p.1 + m[4], m[1] * p.0 + m[3] * p.1 + m[5])
    }

    /// This one first, then the other.
    fn then(&self, n: &Map) -> Map {
        let (m, o) = (&self.0, n.at((0.0, 0.0)));
        let dir = |x: f64, y: f64| {
            let p = n.at((x, y));
            (p.0 - o.0, p.1 - o.1)
        };
        let (x, y, t) = (dir(m[0], m[1]), dir(m[2], m[3]), n.at((m[4], m[5])));
        Map([x.0, x.1, y.0, y.1, t.0, t.1])
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Seg {
    Move(Pt),
    Line(Pt),
    Curve(Pt, Pt, Pt),
    Close,
}

/// A path of points with a byte for each: its upper two bits tell moves,
/// lines, the ends of curves and the points that pull them.
fn path_of(d: &[u8], n: usize) -> Vec<Seg> {
    let mut path = Vec::new();
    let (Some(pts), Some(kinds)) = (n.checked_mul(8).and_then(|e| d.get(..e)), d.get(n.saturating_mul(8)..n.saturating_mul(9))) else { return path };
    let mut pull: Vec<Pt> = Vec::new();
    for (p, k) in pts.chunks_exact(8).zip(kinds) {
        let p = (num(p, 0), num(p, 4));
        match k >> 6 {
            0 => path.push(Seg::Move(p)),
            3 => {
                pull.push(p);
                continue;
            }
            2 if pull.len() >= 2 => path.push(Seg::Curve(pull[0], pull[1], p)),
            _ => path.push(Seg::Line(p)),
        }
        pull.clear();
        if k & 8 != 0 && k >> 6 != 0 {
            path.push(Seg::Close);
        }
    }
    if !matches!(path.first(), None | Some(Seg::Move(_))) {
        path.insert(0, Seg::Move((0.0, 0.0)));
    }
    path
}

/// A rectangle from the origin to `(w, h)` with corners of these radii (the
/// first is at the origin, the others follow along the height), cut off
/// where they are not round.
fn rectangle(w: f64, h: f64, radii: [(f64, bool); 4]) -> Vec<Seg> {
    let corners = [(0.0, 0.0), (0.0, h), (w, h), (w, 0.0)];
    let most = w.abs().min(h.abs());
    let mut p = Vec::new();
    for i in 0..4 {
        let (c, prev, next) = (corners[i], corners[(i + 3) % 4], corners[(i + 1) % 4]);
        let (r, round) = radii[i];
        // Neighbours share their side.
        let near = |j: usize| radii[j].0.max(0.0);
        let room = [near((i + 1) % 4), near((i + 3) % 4)].into_iter().map(|o| if o + r > most { most * r / (o + r) } else { r }).fold(r, f64::min);
        let toward = |q: Pt, t: f64| {
            let long = (q.0 - c.0).hypot(q.1 - c.1).max(1e-9);
            (c.0 + (q.0 - c.0) / long * t, c.1 + (q.1 - c.1) / long * t)
        };
        let join = |q: Pt| if i == 0 { Seg::Move(q) } else { Seg::Line(q) };
        if room <= 0.0 {
            p.push(join(c));
        } else {
            p.push(join(toward(prev, room)));
            let end = toward(next, room);
            p.push(if round { Seg::Curve(toward(prev, room * 0.4477), toward(next, room * 0.4477), end) } else { Seg::Line(end) });
        }
    }
    p.push(Seg::Close);
    p
}

/// An ellipse in the box from the origin to `(w, h)`: the whole, or from one
/// angle (in degrees) to another, as a pie or open.
fn ellipse(w: f64, h: f64, from: f64, to: f64, pie: bool) -> Vec<Seg> {
    let sweep = match (to - from).rem_euclid(360.0) {
        s if s < 1e-3 => 360.0,
        s => s,
    };
    let whole = sweep >= 360.0;
    let at = |x: f64, y: f64| ((1.0 + x) * w / 2.0, (1.0 + y) * h / 2.0);
    let n = (sweep / 90.0).ceil().max(1.0) as usize;
    let d = (sweep / n as f64).to_radians();
    let k = 4.0 / 3.0 * (d / 4.0).tan();
    let mut p = Vec::new();
    for i in 0..n {
        let (s0, c0) = (from.to_radians() + d * i as f64).sin_cos();
        let (s1, c1) = (from.to_radians() + d * (i + 1) as f64).sin_cos();
        if i == 0 {
            p.push(Seg::Move(at(c0, s0)));
        }
        p.push(Seg::Curve(at(c0 - k * s0, s0 + k * c0), at(c1 + k * s1, s1 - k * c1), at(c1, s1)));
    }
    if pie && !whole {
        p.push(Seg::Line(at(0.0, 0.0)));
    }
    if pie || whole {
        p.push(Seg::Close);
    }
    p
}

#[derive(Clone, Debug, PartialEq)]
enum Fill {
    None,
    Solid([u8; 3]),
    Fountain(Fountain),
    /// A colour that fades along a line or around a point: between two
    /// places, with how much it hides at them.
    Fade { color: [u8; 3], line: bool, from: (Pt, f64), to: (Pt, f64) },
    /// A picture laid like tiles of a scale, or as large as the shape.
    Picture(String, Option<(f64, f64)>),
}

#[derive(Clone, Debug, PartialEq)]
struct Fountain {
    /// Along a line or not.
    linear: bool,
    /// Against the clock, in degrees.
    angle: f64,
    /// The middle, as shares of the box with y down.
    middle: (f64, f64),
    /// The share that has the first and the last colour alone.
    edge: f64,
    stops: Vec<(f64, [u8; 3])>,
    /// How much its first and its last colour hide.
    hides: (f64, f64),
}

#[derive(Clone, Debug, Default, PartialEq)]
struct Pen {
    color: [u8; 3],
    width: f64,
    /// In widths of the line.
    dash: Vec<f64>,
    cap: u16,
    round: bool,
    /// What is at its start and its end, one unit for a line as wide as
    /// one, pointing to the right.
    tips: [Vec<Seg>; 2],
}

/// A colour by its model, from the four bytes of its parts.
fn color(model: u16, v: [u8; 4]) -> [u8; 3] {
    let share = |i: usize| (v[i].min(100) as f32 * 2.55 + 0.5) as u8;
    match model {
        // Parts of 100 and of 255, and spot colours by their stand-ins.
        2 | 13 => cmyk8_to_rgb8(share(0), share(1), share(2), share(3)),
        3 | 17 => cmyk8_to_rgb8(v[0], v[1], v[2], v[3]),
        4 => [255 - v[0], 255 - v[1], 255 - v[2]],
        5 => [v[2], v[1], v[0]],
        6 | 7 => {
            // Hue in two bytes, then saturation and brightness.
            let (h, a, b) = (u16::from_le_bytes([v[0], v[1]]) as f32 % 360.0 / 60.0, v[2] as f32 / 255.0, v[3] as f32 / 255.0);
            let (max, min) = if model == 6 { (b, b * (1.0 - a)) } else if a <= 0.5 { (a * (1.0 + b), a * (1.0 - b)) } else { (a + b - a * b, a - b + a * b) };
            [5.0, 3.0, 1.0].map(|n| {
                let k = (n + h) % 6.0;
                ((max - (max - min) * k.min(4.0 - k).clamp(0.0, 1.0)) * 255.0 + 0.5) as u8
            })
        }
        8 => [if v[0] == 0 { 255 } else { 0 }; 3],
        9 => [v[0]; 3],
        // A colour that is on all plates.
        20 => [0; 3],
        _ => [128; 3],
    }
}

/// A bitmap of Corel's own (from its mark `RI` on), and the one behind it
/// that tells how much of it is seen.
fn bitmap(d: &[u8]) -> Option<Vec<u8>> {
    struct Plane<'a> {
        w: usize,
        h: usize,
        bits: u16,
        row: usize,
        data: &'a [u8],
        palette: &'a [u8],
    }
    fn plane(d: &[u8]) -> Option<Plane<'_>> {
        if !d.starts_with(b"RI") {
            return None;
        }
        let (w, h, bits) = (u32_at(d, 22) as usize, u32_at(d, 26) as usize, u32_at(d, 34) as u16);
        let (row, at) = (u32_at(d, 38) as usize, u32_at(d, 10) as usize);
        if w == 0 || h == 0 || w > 60_000 || h > 60_000 || !matches!(bits, 1 | 4 | 8 | 24 | 32) || row < (w * bits as usize).div_ceil(8) {
            return None;
        }
        let data = d.get(at..at.checked_add(row.checked_mul(h)?)?)?;
        Some(Plane { w, h, bits, row, data, palette: d.get(78..at).unwrap_or(&[]) })
    }
    let p = plane(d)?;
    let mask = d.get(u32_at(d, 2) as usize..).and_then(plane).filter(|m| m.bits == 8 && (m.w, m.h) == (p.w, p.h));
    // Their colours are after a count, if anywhere.
    let table = p.palette.len().checked_sub(3 << p.bits.min(8)).map(|s| &p.palette[s..]);
    let n = if mask.is_some() { 4 } else { 3 };
    let mut px = Vec::with_capacity(p.w * p.h * n);
    for y in (0..p.h).rev() {
        let line = &p.data[y * p.row..(y + 1) * p.row];
        for x in 0..p.w {
            let c = match p.bits {
                24 => [line[3 * x + 2], line[3 * x + 1], line[3 * x]],
                32 => cmyk8_to_rgb8(line[4 * x], line[4 * x + 1], line[4 * x + 2], line[4 * x + 3]),
                b => {
                    let b = b as usize;
                    let v = (line[x * b / 8] as usize >> (8 - b - x * b % 8)) & ((1 << b) - 1);
                    match table.and_then(|t| t.get(3 * v..3 * v + 3)) {
                        Some(c) => [c[2], c[1], c[0]],
                        None => [(v * 255 / ((1 << b) - 1)) as u8; 3],
                    }
                }
            };
            px.extend(c);
            if let Some(m) = &mask {
                px.push(m.data[y * m.row + x]);
            }
        }
    }
    Some(crate::codec::png::encode_png(p.w as u32, p.h as u32, n as u8, &px, 1))
}

/// A tile of dots in two colours, from a bitmap for Windows without its file
/// header, with its size.
fn two_colors(d: &[u8], fore: [u8; 3], back: [u8; 3]) -> Option<(Vec<u8>, (f64, f64))> {
    let (w, h) = (u32_at(d, 4) as usize, u32_at(d, 8) as usize);
    if !(1..=4096).contains(&w) || !(1..=4096).contains(&h) || u16_at(d, 14) != 1 {
        return None;
    }
    // Its rows are at its end, the lowest first.
    let row = w.div_ceil(32) * 4;
    let bits = d.get(d.len().checked_sub(row * h)?..)?;
    let px: Vec<u8> = (0..w * h).flat_map(|i| if bits[(h - 1 - i / w) * row + i % w / 8] >> (7 - i % w % 8) & 1 == 0 { fore } else { back }).collect();
    Some((crate::codec::png::encode_png(w as u32, h as u32, 3, &px, 6), (w as f64, h as f64)))
}

/// A drawing in the exchange format as a picture of the part in a box (left,
/// top, right, bottom), with its size.
fn drawn(d: &[u8], [l, t, r, b]: [f64; 4]) -> Option<(Vec<u8>, (f64, f64))> {
    let (package, corner) = cmx::read_at(d)?;
    let page = AnyDocument::Other(Box::new(super::slides::open(package, "ppt/presentation.xml", "CMX", &Default::default()).ok()?));
    let (w, h) = ((r - l).abs() * UNIT, (t - b).abs() * UNIT);
    if !(0.5..5000.0).contains(&w) || !(0.5..5000.0).contains(&h) {
        return None;
    }
    // Small ones in more dots, as they may be seen large.
    let zoom = (400.0 / w.max(h)).clamp(0.5, 8.0);
    let seen = page.render(0, &crate::RenderOptions { zoom: zoom as f32, alpha: true, ..Default::default() }).ok()?;
    let all = (seen.w, seen.h, seen.to_rgba());
    let (x, y) = ((l.min(r) - corner.0) * UNIT * zoom, (corner.1 - t.max(b)) * UNIT * zoom);
    let (w, h) = ((w * zoom).round().max(1.0) as i32, (h * zoom).round().max(1.0) as i32);
    let (x, y) = (x.round() as i32, y.round() as i32);
    let mut px = vec![0; (w * h * 4) as usize];
    for (i, o) in px.chunks_exact_mut(4).enumerate() {
        let (sx, sy) = (x + i as i32 % w, y + i as i32 / w);
        if (0..all.0).contains(&sx) && (0..all.1).contains(&sy) {
            let at = ((sy * all.0 + sx) * 4) as usize;
            o.copy_from_slice(&all.2[at..at + 4]);
        }
    }
    Some((crate::codec::png::encode_png(w as u32, h as u32, 4, &px, 6), (w as f64, h as f64)))
}

/// Puts shapes on pages.
struct Canvas {
    deck: Deck,
    fonts: Fonts,
    /// The shapes of the page at hand, and its left and top sides.
    out: String,
    corner: Pt,
    /// How much hides what is behind it, of what is drawn next.
    alpha: f64,
    count: usize,
}

impl Canvas {
    fn new(w: f64, h: f64) -> Canvas {
        Canvas { deck: Deck::new((w * UNIT) as f32, (h * UNIT) as f32), fonts: Fonts::new(), out: String::new(), corner: (0.0, 0.0), alpha: 1.0, count: 0 }
    }

    /// Ends the page at hand, of this size.
    fn page(&mut self, w: f64, h: f64) {
        let shapes = std::mem::take(&mut self.out);
        self.deck.page("", &shapes, Some(((w * UNIT) as f32, (h * UNIT) as f32)), true);
    }

    /// Points on the page.
    fn pt(&self, p: Pt) -> Pt {
        ((p.0 - self.corner.0) * UNIT, (self.corner.1 - p.1) * UNIT)
    }

    fn room(&mut self) -> bool {
        self.count += 1;
        self.count <= MAX_SHAPES
    }

    fn path(&mut self, segs: &[Seg], m: &Map, fill: &Fill, pen: Option<&Pen>) {
        if segs.len() < 2 || (*fill == Fill::None && pen.is_none()) || !self.room() {
            return;
        }
        let on = |p: Pt| self.pt(m.at(p));
        let segs: Vec<Seg> = segs
            .iter()
            .map(|s| match *s {
                Seg::Move(p) => Seg::Move(on(p)),
                Seg::Line(p) => Seg::Line(on(p)),
                Seg::Curve(a, b, c) => Seg::Curve(on(a), on(b), on(c)),
                Seg::Close => Seg::Close,
            })
            .collect();
        match fill {
            // Its places are those of objects, too.
            Fill::Fade { color, line, from, to } => {
                let fill = Fill::Fade { color: *color, line: *line, from: (self.pt(from.0), from.1), to: (self.pt(to.0), to.1) };
                shape(&mut self.out, &segs, &fill, pen, self.alpha);
            }
            _ => shape(&mut self.out, &segs, fill, pen, self.alpha),
        }
        // The tips of its lines.
        let Some(pen) = pen.filter(|p| p.tips.iter().any(|t| !t.is_empty())) else { return };
        for line in segs.split(|s| *s == Seg::Close).filter(|_| !segs.contains(&Seg::Close)) {
            let pts: Vec<Pt> = line
                .iter()
                .flat_map(|s| match *s {
                    Seg::Move(p) | Seg::Line(p) => vec![p],
                    Seg::Curve(a, b, c) => vec![a, b, c],
                    Seg::Close => Vec::new(),
                })
                .collect();
            let (Some(&a), Some(&z)) = (pts.first(), pts.last()) else { continue };
            let far = |p: Pt| move |q: &&Pt| (q.0 - p.0).hypot(q.1 - p.1) > 1e-3;
            let (next, last) = (pts.iter().find(far(a)), pts.iter().rev().find(far(z)));
            for (tip, at, from) in [(&pen.tips[0], a, next), (&pen.tips[1], z, last)] {
                let Some(from) = from.filter(|_| !tip.is_empty()) else { continue };
                let long = (at.0 - from.0).hypot(at.1 - from.1);
                let (ux, uy) = ((at.0 - from.0) / long, (at.1 - from.1) / long);
                let k = pen.width.max(700.0) * UNIT;
                let m = Map([ux * k, uy * k, uy * k, -ux * k, at.0, at.1]);
                let turned: Vec<Seg> = tip
                    .iter()
                    .map(|s| match *s {
                        Seg::Move(p) => Seg::Move(m.at(p)),
                        Seg::Line(p) => Seg::Line(m.at(p)),
                        Seg::Curve(a, b, c) => Seg::Curve(m.at(a), m.at(b), m.at(c)),
                        Seg::Close => Seg::Close,
                    })
                    .collect();
                let thin = Pen { dash: Vec::new(), tips: Default::default(), ..pen.clone() };
                let shut = tip.contains(&Seg::Close);
                shape(&mut self.out, &turned, &if shut { Fill::Solid(pen.color) } else { Fill::None }, Some(&thin).filter(|_| !shut), self.alpha);
            }
        }
    }

    /// A picture over the box from the origin to `(w, h)`, its foot at 0.
    fn picture(&mut self, id: &str, w: f64, h: f64, m: &Map) {
        if !self.room() {
            return;
        }
        let o = self.pt(m.at((0.0, h)));
        let (u, v) = (self.pt(m.at((w, h))), self.pt(m.at((0.0, 0.0))));
        let (place, _) = placed(o, (u.0 - o.0, u.1 - o.1), (v.0 - o.0, v.1 - o.1));
        let _ = write!(self.out, "<pic><blipFill><blip r:embed=\"{id}\"/></blipFill><spPr>{place}<prstGeom prst=\"rect\"/></spPr></pic>");
    }

    /// The face of a run, its height above the baseline (with the gap
    /// between lines) and below it.
    fn heights(&self, r: &Run) -> (Arc<Face>, f64, f64) {
        let f = self.fonts.face(&r.font, r.bold, r.italic);
        let k = r.size as f64;
        let (up, down) = ((f.ascent + f.gap) as f64 * k, f.descent as f64 * k);
        (f, up, down)
    }

    fn width(&self, runs: &[(Run, String)]) -> f64 {
        runs.iter()
            .map(|(r, t)| {
                let (f, ..) = self.heights(r);
                t.chars().map(|c| self.fonts.glyph(&f, c, true).map_or(0.5, |g| g.2) as f64 * r.size as f64).sum::<f64>()
            })
            .sum()
    }

    /// A line of text on a baseline from the origin of `m`, which is in
    /// units; sizes of the runs are in points.
    fn text(&mut self, runs: &[(Run, String)], align: &'static str, m: &Map) {
        if runs.iter().all(|r| r.1.trim().is_empty()) || !self.room() {
            return;
        }
        let (mut up, mut down) = (0f64, 0f64);
        for (r, _) in runs {
            let (_, a, b) = self.heights(r);
            (up, down) = (up.max(a), down.max(b));
        }
        let (w, h) = (self.width(runs) + 2.0, up + down);
        let left = match align {
            "ctr" => -w / 2.0,
            "r" => -w,
            _ => 0.0,
        };
        // From points beside the baseline to points on the page.
        let o = self.pt(m.at((0.0, 0.0)));
        let dir = |x: f64, y: f64| {
            let p = self.pt(m.at((x / UNIT, -y / UNIT)));
            (p.0 - o.0, p.1 - o.1)
        };
        let (x, y) = (dir(1.0, 0.0), dir(0.0, 1.0));
        let start = (o.0 + x.0 * left - y.0 * up, o.1 + x.1 * left - y.1 * up);
        let (place, k) = placed(start, (x.0 * w, x.1 * w), (y.0 * h, y.1 * h));
        let (kx, ky) = (k.0 / w, k.1 / h);
        let even = k.2.abs() < 0.02 && ky > 0.0 && (kx / ky - 1.0).abs() < 0.02;
        let mut body = String::new();
        let grow = if even { ky as f32 } else { 1.0 };
        let runs: Vec<(Run, String)> = runs
            .iter()
            .map(|(r, t)| {
                let mut r = r.clone();
                r.size *= grow;
                r.spacing *= grow;
                (r, t.clone())
            })
            .collect();
        paragraph(&mut body, &Lines { align, ..Lines::default() }, &runs, &runs[0].0);
        let words = |place: &str| format!("<sp><spPr>{place}<prstGeom prst=\"rect\"/><noFill/><ln><noFill/></ln></spPr><txBody><bodyPr wrap=\"none\" anchor=\"t\" lIns=\"0\" tIns=\"0\" rIns=\"0\" bIns=\"0\"/>{body}</txBody></sp>");
        let s = if even {
            words(&place)
        } else {
            // Stretched, slanted or mirrored: the text is in a box of its
            // own size, and that in a group.
            let inner = format!("<off x=\"0\" y=\"0\"/><ext cx=\"{}\" cy=\"{}\"/>", emu(w as f32), emu(h as f32));
            let group = place.replace("</xfrm>", &format!("<chOff x=\"0\" y=\"0\"/><chExt cx=\"{}\" cy=\"{}\"/></xfrm>", emu(w as f32), emu(h as f32)));
            format!("<grpSp><grpSpPr>{group}</grpSpPr>{}</grpSp>", words(&format!("<xfrm>{inner}</xfrm>")))
        };
        self.out.push_str(&s);
    }

    /// Paragraphs in a box from the origin to `(w, h)` of `m`.
    fn frame(&mut self, body: &str, w: f64, h: f64, m: &Map) {
        if body.is_empty() || !self.room() {
            return;
        }
        let top = if h > 0.0 { h } else { 0.0 };
        let (o, u, v) = (self.pt(m.at((0.0, top))), self.pt(m.at((w, top))), self.pt(m.at((0.0, top - h.abs()))));
        let (place, _) = placed(o, (u.0 - o.0, u.1 - o.1), (v.0 - o.0, v.1 - o.1));
        let _ = write!(self.out, "<sp><spPr>{place}<prstGeom prst=\"rect\"/><noFill/><ln><noFill/></ln></spPr><txBody><bodyPr anchor=\"t\" lIns=\"0\" tIns=\"0\" rIns=\"0\" bIns=\"0\"/>{body}</txBody></sp>");
    }

    fn finish(self) -> Option<Package> {
        (self.deck.len() > 0).then(|| self.deck.finish())
    }
}

/// The place of a box whose corner is at `o` and whose sides are `u` and
/// `v`, with its width, height (below zero when mirrored) and slant.
fn placed(o: Pt, u: Pt, v: Pt) -> (String, (f64, f64, f64)) {
    let w = u.0.hypot(u.1);
    let (cos, sin) = if w > 1e-9 { (u.0 / w, u.1 / w) } else { (1.0, 0.0) };
    let (along, h) = (v.0 * cos + v.1 * sin, v.1 * cos - v.0 * sin);
    let slant = if h.abs() > 1e-9 { along / h } else { 0.0 };
    let mid = (o.0 + (u.0 + v.0) / 2.0, o.1 + (u.1 + v.1) / 2.0);
    let slant = if slant.abs() < 1e-4 { 0.0 } else { slant.clamp(-50.0, 50.0) };
    let s = format!(
        "<xfrm rot=\"{}\" flipV=\"{}\" skew=\"{slant:.5}\"><off x=\"{}\" y=\"{}\"/><ext cx=\"{}\" cy=\"{}\"/></xfrm>",
        (sin.atan2(cos).to_degrees() * 60_000.0).round() as i64,
        (h < 0.0) as u8,
        emu((mid.0 - w / 2.0) as f32),
        emu((mid.1 - h.abs() / 2.0) as f32),
        emu(w as f32),
        emu(h.abs() as f32)
    );
    (s, (w.max(1e-9), h, slant))
}

/// Writes a path in points as a shape.
fn shape(out: &mut String, segs: &[Seg], fill: &Fill, pen: Option<&Pen>, alpha: f64) {
    let (mut a, mut b) = ((f64::MAX, f64::MAX), (f64::MIN, f64::MIN));
    let mut grow = |p: Pt| {
        a = (a.0.min(p.0), a.1.min(p.1));
        b = (b.0.max(p.0), b.1.max(p.1));
    };
    for s in segs {
        match *s {
            Seg::Move(p) | Seg::Line(p) => grow(p),
            Seg::Curve(p, q, r) => [p, q, r].into_iter().for_each(&mut grow),
            Seg::Close => {}
        }
    }
    if !(b.0 - a.0).is_finite() || [a.0, a.1, b.0, b.1].iter().any(|v| v.abs() > 1e6) {
        return;
    }
    let (w, h) = (b.0 - a.0, b.1 - a.1);
    let _ = write!(out, "<sp><spPr><xfrm><off x=\"{}\" y=\"{}\"/><ext cx=\"{}\" cy=\"{}\"/></xfrm><custGeom><pathLst><path evenodd=\"1\" w=\"{}\" h=\"{}\">", emu(a.0 as f32), emu(a.1 as f32), emu(w as f32), emu(h as f32), emu(w as f32), emu(h as f32));
    let pt = |p: Pt| format!("<pt x=\"{}\" y=\"{}\"/>", emu((p.0 - a.0) as f32), emu((p.1 - a.1) as f32));
    for s in segs {
        let _ = match *s {
            Seg::Move(p) => write!(out, "<moveTo>{}</moveTo>", pt(p)),
            Seg::Line(p) => write!(out, "<lnTo>{}</lnTo>", pt(p)),
            Seg::Curve(p, q, r) => write!(out, "<cubicBezTo>{}{}{}</cubicBezTo>", pt(p), pt(q), pt(r)),
            Seg::Close => write!(out, "<close/>"),
        };
    }
    out.push_str("</path></pathLst></custGeom>");
    match fill {
        Fill::None => out.push_str("<noFill/>"),
        Fill::Solid(c) => {
            let _ = write!(out, "<solidFill>{}</solidFill>", shade(*c, alpha));
        }
        Fill::Fountain(f) => fountain(out, f, alpha),
        Fill::Fade { color, line, from, to } => {
            let mid = ((a.0 + b.0) / 2.0, (a.1 + b.1) / 2.0);
            let (dx, dy) = (to.0 .0 - from.0 .0, to.0 .1 - from.0 .1);
            let far = dx.hypot(dy).max(1e-6);
            // Where the two are on the way through the whole box.
            let (stops, way) = if *line {
                let (ux, uy) = (dx / far, dy / far);
                let long = ((w * ux).abs() + (h * uy).abs()).max(1e-6);
                let at = |p: Pt| 0.5 + ((p.0 - mid.0) * ux + (p.1 - mid.1) * uy) / long;
                ([(at(from.0), from.1), (at(to.0), to.1)], format!("<lin ang=\"{}\"/>", (uy.atan2(ux).to_degrees().rem_euclid(360.0) * 60_000.0) as i64))
            } else {
                let share = |v: f64, from: f64, long: f64| (((v - from) / long.max(1e-6)).clamp(0.0, 1.0) * 100_000.0) as i64;
                let (x, y) = (share(from.0 .0, a.0, w), share(from.0 .1, a.1, h));
                let reach = w.max(h) / 2.0;
                ([(0.0, from.1), (far / reach.max(1e-6), to.1)], format!("<path path=\"circle\"><fillToRect l=\"{x}\" t=\"{y}\" r=\"{}\" b=\"{}\"/></path>", 100_000 - x, 100_000 - y))
            };
            let [(t0, a0), (t1, a1)] = stops;
            let mix = |t: f64| if t <= t0 { a0 } else if t >= t1 { a1 } else { a0 + (a1 - a0) * (t - t0) / (t1 - t0) };
            out.push_str("<gradFill><gsLst>");
            let mut places: Vec<f64> = [0.0, t0, t1, 1.0].into_iter().filter(|t| (0.0..=1.0).contains(t)).collect();
            places.sort_by(f64::total_cmp);
            places.dedup_by(|a, b| (*a - *b).abs() < 1e-6);
            for t in places {
                let _ = write!(out, "<gs pos=\"{}\">{}</gs>", (t * 100_000.0) as i64, shade(*color, alpha * mix(t)));
            }
            let _ = write!(out, "</gsLst>{way}</gradFill>");
        }
        Fill::Picture(id, tile) => {
            let _ = write!(out, "<blipFill><blip r:embed=\"{id}\"/>");
            if let Some((x, y)) = tile {
                let _ = write!(out, "<tile sx=\"{}\" sy=\"{}\"/>", (x * 100_000.0) as i64, (y * 100_000.0) as i64);
            }
            out.push_str("</blipFill>");
        }
    }
    match pen {
        None => out.push_str("<ln><noFill/></ln>"),
        Some(p) => {
            // Hairlines are as thin as can be seen.
            let width = (p.width * UNIT).clamp(0.2, 2000.0) as f32;
            let _ = write!(out, "<ln w=\"{}\" cap=\"{}\"><solidFill>{}</solidFill>", emu(width), ["flat", "rnd", "sq"][p.cap.min(2) as usize], shade(p.color, alpha));
            if p.dash.len() > 1 {
                out.push_str("<custDash>");
                for d in p.dash.chunks_exact(2) {
                    let _ = write!(out, "<ds d=\"{}\" sp=\"{}\"/>", (d[0].clamp(0.01, 1000.0) * 100_000.0) as i64, (d[1].clamp(0.01, 1000.0) * 100_000.0) as i64);
                }
                out.push_str("</custDash>");
            }
            out.push_str(if p.round { "<round/></ln>" } else { "<miter/></ln>" });
        }
    }
    out.push_str("</spPr></sp>");
}

fn shade(c: [u8; 3], alpha: f64) -> String {
    format!("<srgbClr val=\"{}\"><alpha val=\"{}\"/></srgbClr>", hex(c), (alpha.clamp(0.0, 1.0) * 100_000.0) as i64)
}

fn fountain(out: &mut String, f: &Fountain, alpha: f64) {
    out.push_str("<gradFill><gsLst>");
    let edge = f.edge.clamp(0.0, 0.49);
    let mut stop = |at: f64, c: [u8; 3], place: f64| {
        let _ = write!(out, "<gs pos=\"{}\">{}</gs>", (at.clamp(0.0, 1.0) * 100_000.0) as i64, shade(c, alpha * (f.hides.0 + (f.hides.1 - f.hides.0) * place)));
    };
    if f.linear {
        for &(at, c) in &f.stops {
            stop(edge + at * (1.0 - 2.0 * edge), c, at);
        }
    } else {
        // From the last colour in the middle to the first one outside.
        for &(at, c) in f.stops.iter().rev() {
            stop((1.0 - at) * (1.0 - edge), c, at);
        }
    }
    if f.linear {
        let _ = write!(out, "</gsLst><lin ang=\"{}\" scaled=\"0\"/></gradFill>", ((-f.angle).rem_euclid(360.0) * 60_000.0) as i64);
    } else {
        let part = |v: f64| (v.clamp(0.0, 1.0) * 100_000.0) as i64;
        let (x, y) = f.middle;
        let _ = write!(out, "</gsLst><path path=\"circle\"><fillToRect l=\"{}\" t=\"{}\" r=\"{}\" b=\"{}\"/></path></gradFill>", part(x), part(y), part(1.0 - x), part(1.0 - y));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_and_shapes() {
        let ints = |v: &[i32]| v.iter().flat_map(|v| v.to_le_bytes()).collect::<Vec<u8>>();
        let d = [ints(&[0, 0, 10, 0, 10, 5, 0, 10, 0, 0]), vec![0x0C, 0x44, 0xC0, 0xC0, 0x88]].concat();
        let p = path_of(&d, 5);
        assert_eq!(p, [Seg::Move((0.0, 0.0)), Seg::Line((10.0, 0.0)), Seg::Curve((10.0, 5.0), (0.0, 10.0), (0.0, 0.0)), Seg::Close]);
        assert!((0..d.len()).all(|n| path_of(&d[..n], 5).is_empty()) && path_of(&d, usize::MAX).is_empty());
        // One corner is round, as far as the shorter side goes.
        let r = rectangle(100.0, -40.0, [(90.0, true), (0.0, true), (0.0, true), (0.0, false)]);
        assert_eq!((r[0], r.len()), (Seg::Move((40.0, 0.0)), 6));
        let e = ellipse(20.0, 10.0, 0.0, 270.0, true);
        assert_eq!((e[0], e.len()), (Seg::Move((20.0, 5.0)), 6));
        assert_eq!(ellipse(20.0, 10.0, 270.0, 270.0, false).len(), 6);
    }

    #[test]
    fn colours_by_model() {
        assert_eq!(color(5, [1, 2, 3, 0]), [3, 2, 1]);
        assert_eq!(color(6, [120, 0, 255, 255]), [0, 255, 0]);
        assert_eq!((color(9, [7; 4]), color(4, [255, 0, 0, 0])), ([7; 3], [0, 255, 255]));
        assert_eq!(color(2, [0, 0, 0, 100]), color(3, [0, 0, 0, 255]));
    }

    #[test]
    fn boxes_turned_and_mirrored() {
        let (s, k) = placed((10.0, 10.0), (0.0, 20.0), (-10.0, 0.0));
        assert!(s.contains("rot=\"5400000\" flipV=\"0\" skew=\"0.00000\""), "{s}");
        assert!((k.0 - 20.0).abs() < 1e-9 && (k.1 - 10.0).abs() < 1e-9);
        let m = Map([2.0, 0.0, 0.0, 3.0, 5.0, 7.0]);
        assert_eq!(m.then(&Map([0.0, 1.0, -1.0, 0.0, 1.0, 1.0])).at((1.0, 1.0)), (-9.0, 8.0));
    }

    #[test]
    fn bitmaps() {
        let head = |bits: u32, row: u32, h: u32| {
            let mut d = b"RI".to_vec();
            d.extend([78 + row * h, 0, 78, 1, 1, 2, h, 1, bits, row, row * h].iter().flat_map(|v| v.to_le_bytes()));
            d.resize(78, 0);
            d
        };
        let mut d = head(24, 8, 1);
        d.extend([255, 0, 0, 0, 0, 255, 0, 0]);
        let png = crate::codec::png::decode_png(&bitmap(&d).unwrap()).unwrap();
        assert_eq!((png.width, png.height), (2, 1));
        assert!((0..d.len()).all(|n| bitmap(&d[..n]).is_none()));
    }
}
