//! StarView metafiles (`VCLMTF`), in which StarOffice and its successors
//! record drawings: a list of numbered actions, each with its version and
//! length.

use super::{arc, polygon, round_rect, Anchor, Label, Reader, Sketch};
use crate::formats::image_from_pixels;
use crate::formats::office::draw::{Draw, Fill, Gradient, GradientKind, Pen};
use crate::formats::office::fonts::Fonts;
use crate::geom::{Matrix, Rect};
use crate::raster::path::Path;
use crate::render::image::Image;
use crate::util::codepage;
use std::f32::consts::TAU;
use std::sync::Arc;

#[derive(Clone)]
struct State {
    map: Matrix,
    line: Option<[u8; 3]>,
    fill: Option<[u8; 3]>,
    text: [u8; 3],
    align: u16,
    font: Label,
    page: u16,
    /// Clips open when the state was saved.
    depth: usize,
}

pub fn read(d: &[u8], fonts: &Fonts) -> Option<(f32, f32, Vec<Draw>)> {
    if !d.starts_with(b"VCLMTF") {
        return None;
    }
    let mut r = Reader::at(d, 6, false);
    play(&mut r, fonts, 0)
}

/// The end of a structure that starts with its version and length.
fn block(r: &mut Reader) -> (u16, usize) {
    let v = r.u16();
    let n = r.u32() as usize;
    (v, r.p.saturating_add(n))
}

fn play(r: &mut Reader, fonts: &Fonts, level: u8) -> Option<(f32, f32, Vec<Draw>)> {
    let (_, end) = block(r);
    r.u32();
    let map = map_mode(r, &Matrix::IDENTITY);
    let (w, h) = (r.i32() as f32, r.i32() as f32);
    let count = r.u32();
    r.p = end;
    // The picture starts at its origin, which the mapping moves there.
    let scale = Matrix { e: 0.0, f: 0.0, ..map };
    let size = scale.transform_xy(w, h);
    let mut p = Player {
        s: State { map, line: Some([0; 3]), fill: Some([255; 3]), text: [0; 3], align: 0, font: Label::new("Arial", 12.0), page: 1252, depth: 0 },
        saved: Vec::new(),
        out: Sketch::new(fonts),
        skip: false,
        level,
    };
    for _ in 0..count {
        if r.left() < 8 || p.out.full() {
            break;
        }
        let kind = r.u16();
        let (version, end) = block(r);
        if end > r.d.len() {
            break;
        }
        p.action(kind, version, r);
        r.p = end;
    }
    (size.0 > 0.0 && size.1 > 0.0).then(|| (size.0, size.1, p.out.finish()))
}

/// Units to points, with the origin; one kind goes on from the mode before.
fn map_mode(r: &mut Reader, before: &Matrix) -> Matrix {
    let (_, end) = block(r);
    let kind = r.u16();
    let unit = match kind {
        0 => 72.0 / 2540.0,
        1 => 72.0 / 254.0,
        2 => 72.0 / 25.4,
        3 => 72.0 / 2.54,
        4 => 0.072,
        5 => 0.72,
        6 => 7.2,
        7 => 72.0,
        8 => 1.0,
        9 => 0.05,
        13 => 1.0,
        _ => 0.75,
    };
    let (x, y) = (r.i32() as f32, r.i32() as f32);
    let mut part = || {
        let (n, d) = (r.i32() as f32, r.i32() as f32);
        if n > 0.0 && d > 0.0 { n / d } else { 1.0 }
    };
    let (sx, sy) = (part() * unit, part() * unit);
    r.p = end;
    let m = Matrix::new(sx, 0.0, 0.0, sy, x * sx, y * sy);
    if kind == 13 { m.concat(before) } else { m }
}

struct Player<'a> {
    s: State,
    saved: Vec<State>,
    out: Sketch<'a>,
    /// Within what stands in for a gradient that was drawn already.
    skip: bool,
    level: u8,
}

fn point(r: &mut Reader) -> (f32, f32) {
    (r.i32() as f32, r.i32() as f32)
}

fn rect(r: &mut Reader) -> Rect {
    let v = [r.i32(), r.i32(), r.i32(), r.i32()];
    // An empty side is marked by a number of its own.
    let far = |a: i32, b: i32| if b == -32767 { a as f32 } else { b as f32 + 1.0 };
    Rect::new(v[0] as f32, v[1] as f32, far(v[0], v[2]), far(v[1], v[3]))
}

fn color(v: u32) -> [u8; 3] {
    [(v >> 16) as u8, (v >> 8) as u8, v as u8]
}

fn utf16(r: &mut Reader, n: usize) -> String {
    let v: Vec<u16> = r.take(n * 2).chunks_exact(2).map(|b| u16::from_le_bytes([b[0], b[1]])).collect();
    String::from_utf16_lossy(&v)
}

/// A polygon's points, or a path when it has control points.
fn simple(r: &mut Reader) -> Vec<(f32, f32)> {
    let n = r.u16() as usize;
    (0..n.min(r.left() / 8)).map(|_| point(r)).collect()
}

fn flagged(r: &mut Reader, p: &mut Path, close: bool) {
    let (_, end) = block(r);
    let pts = simple(r);
    let flags = if r.u8() != 0 { r.take(pts.len()) } else { &[] };
    let is_control = |i: usize| flags.get(i) == Some(&2);
    let mut i = 0;
    while i < pts.len() {
        if i == 0 {
            p.move_to(pts[0].0, pts[0].1);
            i = 1;
        } else if is_control(i) && i + 2 < pts.len() + 1 {
            let (a, b) = (pts[i], *pts.get(i + 1).unwrap_or(&pts[i]));
            let c = *pts.get(i + 2).unwrap_or(&pts[0]);
            p.curve_to(a.0, a.1, b.0, b.1, c.0, c.1);
            i += 3;
        } else {
            p.line_to(pts[i].0, pts[i].1);
            i += 1;
        }
    }
    if close && !pts.is_empty() {
        p.close();
    }
    r.p = end;
}

/// Several polygons; from version 2 on the curved ones follow anew.
fn polypolygon(r: &mut Reader, curves: bool) -> Path {
    let n = r.u16() as usize;
    let mut all: Vec<Path> = (0..n.min(r.left() / 2)).map(|_| polygon(&simple(r), true)).collect();
    if curves {
        for _ in 0..r.u16() {
            if r.left() < 8 {
                break;
            }
            let i = r.u16() as usize;
            let mut p = Path::new();
            flagged(r, &mut p, true);
            if let Some(a) = all.get_mut(i) {
                *a = p;
            }
        }
    }
    let mut out = Path::new();
    all.iter().for_each(|p| out.append(p));
    out
}

/// Polygons stored with their own versions, as in regions and for
/// transparent areas.
fn polygons(r: &mut Reader) -> Path {
    let (_, end) = block(r);
    let n = r.u16();
    let mut out = Path::new();
    for _ in 0..n {
        if r.left() < 8 {
            break;
        }
        let pts = simple(r);
        out.append(&polygon(&pts, true));
    }
    r.p = end;
    out
}

fn region(r: &mut Reader) -> Path {
    let (_, end) = block(r);
    let (version, kind) = (r.u16(), r.u16());
    let mut p = Path::new();
    if kind >= 2 {
        let (mut top, mut bottom) = (0.0, 0.0);
        while r.p < end {
            match r.u16() {
                0 => (top, bottom) = (r.i32() as f32, r.i32() as f32 + 1.0),
                1 => {
                    let (a, b) = (r.i32() as f32, r.i32() as f32 + 1.0);
                    p.rect(a, top, b - a, bottom - top);
                }
                _ => break,
            }
        }
        if version >= 2 && r.p < end && r.u8() != 0 {
            let q = polygons(r);
            if !q.is_empty() {
                p = q;
            }
        }
    }
    r.p = end;
    p
}

/// A bitmap as in BMP files, which may be compressed by zlib as a whole.
fn dib(r: &mut Reader) -> Option<Image> {
    let start = r.p;
    let d = &r.d[start.min(r.d.len())..];
    if !d.starts_with(b"BM") {
        return None;
    }
    let mut h = Reader::at(d, 10, false);
    let bits = h.u32() as usize;
    let head = h.u32() as usize;
    let (w, ht) = (h.i32(), h.i32());
    h.u16();
    let (depth, method, size) = (h.u16() as usize, h.u32(), h.u32() as usize);
    let stride = (w.unsigned_abs() as usize).checked_mul(depth)?.div_ceil(32) * 4;
    let raw = stride.checked_mul(ht.unsigned_abs() as usize)?;
    if method == 0x0100_4453 {
        // Sizes before and after, the method within, then the stream.
        h.p = bits;
        let (packed, whole, inner) = (h.u32() as usize, h.u32() as usize, h.u32());
        let body = crate::filter::flate_decode(h.take(packed), whole.min(1 << 28)).0;
        r.p = start + bits + 12 + packed;
        // The colour table is within the stream, too.
        let mut f = d.get(..14 + head)?.to_vec();
        f[30..34].copy_from_slice(&inner.to_le_bytes());
        let table = if bits > 14 + head { d.get(14 + head..bits)? } else { &[] };
        f.extend_from_slice(table);
        let pal = if table.is_empty() && depth <= 8 { 4 * (1usize << depth) } else { 0 };
        let at = (f.len() + pal) as u32;
        f[10..14].copy_from_slice(&at.to_le_bytes());
        f.extend_from_slice(&body);
        return crate::formats::image_doc::decode_image_file(&f);
    }
    let n = bits + if size > 0 && method != 0 { size } else { raw };
    r.p = start + n;
    crate::formats::image_doc::decode_image_file(d.get(..n.min(d.len()))?)
}

/// A bitmap with its mask or transparent colour.
fn bitmap_ex(r: &mut Reader) -> Option<Image> {
    let i = dib(r)?;
    let mut q = r.clone();
    if q.u32() != 0x2509_1962 || q.u32() != 0xACB2_0201 {
        return Some(i);
    }
    r.p = q.p;
    match r.u8() {
        2 => {
            let m = dib(r)?;
            if (m.w, m.h) != (i.w, i.h) {
                return Some(i);
            }
            let rgb = |i: &Image, k: usize| -> [u8; 3] {
                let n = i.n as usize;
                let p = &i.data[k * n..];
                if n >= 3 { [p[0], p[1], p[2]] } else { [p[0]; 3] }
            };
            let n = i.w as usize * i.h as usize;
            let px = (0..n).flat_map(|k| { let c = rgb(&i, k); [c[0], c[1], c[2], 255 - rgb(&m, k)[0]] }).collect();
            Some(image_from_pixels(i.w, i.h, 4, px))
        }
        1 => {
            let c = color(r.u32());
            let n = i.n as usize;
            let px = i.data.chunks_exact(n).flat_map(|p| { let v = if n >= 3 { [p[0], p[1], p[2]] } else { [p[0]; 3] }; [v[0], v[1], v[2], if v == c { 0 } else { 255 }] }).collect();
            Some(image_from_pixels(i.w, i.h, 4, px))
        }
        _ => Some(i),
    }
}

fn gradient(r: &mut Reader) -> Fill {
    let (_, end) = block(r);
    let style = r.u16();
    let (a, b) = (color(r.u32()), color(r.u32()));
    let (angle, border, x, y) = (r.u16() as f32 / 10.0, r.u16() as f32 / 100.0, r.u16() as f32 / 100.0, r.u16() as f32 / 100.0);
    let (ia, ib) = (r.u16() as f32 / 100.0, r.u16() as f32 / 100.0);
    r.p = end;
    let dim = |c: [u8; 3], k: f32| c.map(|v| (v as f32 * k.min(1.0)) as u8);
    let (a, b) = (dim(a, ia), dim(b, ib));
    let border = border.clamp(0.0, 0.99);
    let (stops, kind) = match style {
        0 => (vec![(0.0, a, 1.0), (border, a, 1.0), (1.0, b, 1.0)], GradientKind::Linear(90.0 - angle)),
        1 => (vec![(0.0, a, 1.0), (0.5, b, 1.0), (1.0, a, 1.0)], GradientKind::Linear(90.0 - angle)),
        _ => (vec![(0.0, b, 1.0), (1.0 - border, a, 1.0), (1.0, a, 1.0)], GradientKind::Radial(x, y)),
    };
    Fill::Gradient(Arc::new(Gradient { stops, kind }))
}

impl Player<'_> {
    fn pen(&self, width: f32) -> Option<Pen> {
        Some(Pen::new(self.s.line?, (width * self.s.map.expansion()).max(0.25)))
    }

    fn line_info(&self, r: &mut Reader) -> Option<Pen> {
        let (v, end) = block(r);
        let (style, width) = (r.u16(), r.i32() as f32);
        let mut p = self.pen(width);
        if v >= 2 && style == 2 {
            let (dashes, dash, dots, dot, gap) = (r.u16(), r.i32() as f32, r.u16(), r.i32() as f32, r.i32() as f32);
            let w = width.max(1.0);
            if let Some(p) = &mut p {
                let on = (0..dashes.min(8)).map(|_| dash).chain((0..dots.min(8)).map(|_| dot));
                p.dash = on.flat_map(|l| [l.max(w * 0.1) / w, gap.max(w * 0.1) / w]).collect();
            }
        }
        r.p = end;
        if style == 0 { None } else { p }
    }

    fn shape(&mut self, p: Path, filled: bool, pen: Option<Pen>) {
        let fill = self.s.fill.filter(|_| filled).map(|c| Fill::Solid(c, 1.0));
        self.out.path(p.transformed(&self.s.map), true, fill, pen);
    }

    fn string(&self, r: &mut Reader) -> String {
        let n = r.u16() as usize;
        let d = r.take(n);
        codepage::decode(if self.s.page == 1200 { 65001 } else { self.s.page }, d)
    }

    /// Text with the positions its characters end at.
    fn text(&mut self, (x, y): (f32, f32), t: &str, ends: &[f32], width: Option<f32>) {
        let mut l = self.s.font.clone();
        l.color = self.s.text;
        l.down = match self.s.align {
            0 => Anchor::Top,
            2 => Anchor::Bottom,
            _ => Anchor::Baseline,
        };
        let chars = t.chars().count();
        let dx: Vec<f32> = if ends.len() >= chars && chars > 0 {
            (0..chars).map(|i| ends[i] - if i == 0 { 0.0 } else { ends[i - 1] }).collect()
        } else {
            match width {
                Some(w) if chars > 0 => vec![w / chars as f32; chars],
                _ => Vec::new(),
            }
        };
        self.out.text(t, x, y, &l, &dx, &self.s.map);
    }

    fn image(&mut self, i: Option<Image>, at: (f32, f32), size: Option<(f32, f32)>, part: Option<[f32; 4]>) {
        let Some(i) = i else { return };
        let (w, h) = size.unwrap_or((i.w as f32, i.h as f32));
        let place = Matrix::new(w, 0.0, 0.0, h, at.0, at.1).concat(&self.s.map);
        match part {
            Some([x, y, pw, ph]) if pw > 0.0 && ph > 0.0 && (x, y, pw, ph) != (0.0, 0.0, i.w as f32, i.h as f32) => {
                let mut p = Path::new();
                p.rect(0.0, 0.0, 1.0, 1.0);
                self.out.clip(p.transformed(&place), false);
                let whole = Matrix::new(i.w as f32 / pw, 0.0, 0.0, i.h as f32 / ph, -x / pw, -y / ph).concat(&place);
                self.out.image(i, whole);
                self.out.unclip();
            }
            _ => self.out.image(i, place),
        }
    }

    fn set_clip(&mut self, p: Path, replace: bool) {
        if replace {
            while self.out.depth() > self.s.depth {
                self.out.unclip();
            }
        }
        self.out.clip(p.transformed(&self.s.map), true);
    }

    fn action(&mut self, kind: u16, v: u16, r: &mut Reader) {
        if self.skip && kind != 512 && !(139..=140).contains(&kind) {
            return;
        }
        match kind {
            100 | 101 => {
                let (x, y) = point(r);
                let c = if kind == 100 { Some(color(r.u32())) } else { self.s.line };
                let k = 1.0 / self.s.map.expansion().max(1e-6) * 0.5;
                if let Some(c) = c {
                    let mut p = Path::new();
                    p.rect(x, y, k, k);
                    self.out.fill(p.transformed(&self.s.map), c);
                }
            }
            102 => {
                let pts = [point(r), point(r)];
                let pen = if v >= 2 { self.line_info(r) } else { self.pen(0.0) };
                self.shape(polygon(&pts, false), false, pen);
            }
            103 => {
                let b = rect(r);
                let mut p = Path::new();
                p.rect(b.x0, b.y0, b.width(), b.height());
                self.shape(p, true, self.pen(0.0));
            }
            104 => {
                let b = rect(r);
                let (h, w) = (r.u32() as f32, r.u32() as f32);
                let mut p = Path::new();
                round_rect(&mut p, b, h, w);
                self.shape(p, true, self.pen(0.0));
            }
            105..=108 => {
                let b = rect(r);
                let e = [(b.x0 + b.x1) / 2.0, (b.y0 + b.y1) / 2.0, b.width() / 2.0, b.height() / 2.0];
                let mut p = Path::new();
                if kind == 105 {
                    crate::formats::office::draw::ellipse(&mut p, e[0], e[1], e[2], e[3]);
                } else {
                    let ray = |q: (f32, f32)| ((q.1 - e[1]) * e[2]).atan2((q.0 - e[0]) * e[3]);
                    let (a, z) = (ray(point(r)), ray(point(r)));
                    // Counterclockwise from the first to the second.
                    let mut sweep = z - a;
                    if sweep >= 0.0 {
                        sweep -= TAU;
                    }
                    arc(&mut p, e, a, sweep, match kind { 106 => 0, 107 => 2, _ => 1 });
                }
                self.shape(p, kind != 106, self.pen(0.0));
            }
            109 | 110 => {
                let mut p = polygon(&simple(r), kind == 110);
                let pen = if kind == 109 && v >= 2 { self.line_info(r) } else { self.pen(0.0) };
                if v >= if kind == 109 { 3 } else { 2 } && r.u8() != 0 {
                    p = Path::new();
                    flagged(r, &mut p, kind == 110);
                }
                self.shape(p, kind == 110, pen);
            }
            111 => {
                let p = polypolygon(r, v >= 2);
                self.shape(p, true, self.pen(0.0));
            }
            112..=115 => {
                let at = if kind == 115 {
                    let b = rect(r);
                    (b.x0, b.y0)
                } else {
                    point(r)
                };
                // Text of fonts without a character set of their own.
                let mut t = if self.s.page == 1200 {
                    let n = r.u32() as usize;
                    utf16(r, n.min(1 << 20))
                } else {
                    self.string(r)
                };
                let width = (kind == 114).then(|| r.u32() as f32);
                let (from, len) = if kind == 115 { r.u16(); (0, usize::MAX) } else { (r.u16() as usize, r.u16() as usize) };
                let mut ends = Vec::new();
                if kind == 113 {
                    let n = r.i32().clamp(0, 1 << 16);
                    ends = (0..n).map(|_| r.i32() as f32).collect();
                }
                if v >= 2 {
                    let n = r.u16() as usize;
                    let wide = utf16(r, n);
                    if !wide.is_empty() {
                        t = wide;
                    }
                }
                let t: String = t.chars().skip(from).take(len).collect();
                self.text(at, &t, &ends, width);
            }
            116..=121 => {
                let i = if kind < 119 { dib(r) } else { bitmap_ex(r) };
                let at = point(r);
                let size = (kind != 116 && kind != 119).then(|| point(r));
                let part = matches!(kind, 118 | 121).then(|| { let (a, b) = (point(r), point(r)); [a.0, a.1, b.0, b.1] });
                self.image(i, at, size, part);
            }
            125 | 148 => {
                let p = if kind == 125 {
                    let b = rect(r);
                    let mut p = Path::new();
                    p.rect(b.x0, b.y0, b.width(), b.height());
                    p
                } else {
                    polygons(r)
                };
                let g = gradient(r);
                self.out.path(p.transformed(&self.s.map), true, Some(g), None);
            }
            128 => {
                let p = region(r);
                let on = r.u8() != 0;
                if on && !p.is_empty() {
                    self.set_clip(p, true);
                } else {
                    while self.out.depth() > self.s.depth {
                        self.out.unclip();
                    }
                }
            }
            129 => {
                let b = rect(r);
                let mut p = Path::new();
                p.rect(b.x0, b.y0, b.width(), b.height());
                self.set_clip(p, false);
            }
            130 => {
                let p = region(r);
                if !p.is_empty() {
                    self.set_clip(p, false);
                }
            }
            132 | 133 => {
                let c = color(r.u32());
                let on = r.u8() != 0;
                *(if kind == 132 { &mut self.s.line } else { &mut self.s.fill }) = on.then_some(c);
            }
            134 => self.s.text = color(r.u32()),
            136 => self.s.align = r.u16(),
            137 => self.s.map = map_mode(r, &self.s.map),
            138 => self.font(r),
            139 => {
                let s = State { ..self.s.clone() };
                self.saved.push(s);
                self.s.depth = self.out.depth();
            }
            140 => {
                while self.out.depth() > self.s.depth {
                    self.out.unclip();
                }
                if let Some(s) = self.saved.pop() {
                    self.s = s;
                }
            }
            142 => {
                let p = polypolygon(r, false);
                let k = 1.0 - (r.u16() as f32 / 100.0).min(1.0);
                let fill = self.s.fill.map(|c| Fill::Solid(c, k));
                let pen = self.pen(0.0).map(|p| Pen { alpha: k, ..p });
                self.out.path(p.transformed(&self.s.map), true, fill, pen);
            }
            147 | 143 => {
                // A picture within the picture; the first form is see-through
                // and the second stands in for EPS data.
                if kind == 143 {
                    return;
                }
                if self.level < 4 && r.take(6) == b"VCLMTF" {
                    let Some((w, h, items)) = play(r, self.out.fonts, self.level + 1) else { return };
                    let (at, size) = (point(r), point(r));
                    let m = Matrix::new(size.0 / w, 0.0, 0.0, size.1 / h, at.0, at.1).concat(&self.s.map);
                    self.out.push(Draw::group(m, items));
                }
            }
            512 => {
                let n = r.u16() as usize;
                match r.take(n) {
                    b"XGRAD_SEQ_BEGIN" => self.skip = false,
                    b"XGRAD_SEQ_END" => self.skip = false,
                    _ => {}
                }
            }
            _ => {}
        }
        // What follows a gradient draws it again in strips.
        if kind == 148 {
            self.skip = true;
        }
    }

    fn font(&mut self, r: &mut Reader) {
        let (_, end) = block(r);
        let family = self.string(r);
        self.string(r);
        r.i32();
        let height = r.i32().abs() as f32;
        let (charset, _family, _pitch, weight, underline, strike, italic) = (r.u16(), r.u16(), r.u16(), r.u16(), r.u16(), r.u16(), r.u16());
        r.u16();
        r.u16();
        let angle = r.i16() as f32 / 10.0;
        self.s.page = match charset {
            0xFFFF => 1200,
            2 => 10000,
            c if (3..=9).contains(&c) => [437, 850, 860, 861, 863, 865, 1252][c as usize - 3],
            33 => 1250,
            34 => 1251,
            35 => 1253,
            36 => 1254,
            37 => 1255,
            38 => 1256,
            39 => 1257,
            40 => 1258,
            _ => 1252,
        };
        let mut l = Label::new(family.split(';').next().unwrap_or("Arial"), if height > 0.0 { height } else { 12.0 / self.s.map.expansion().max(1e-6) });
        (l.bold, l.italic, l.underline, l.strike, l.angle) = (weight >= 7, italic == 1 || italic == 2, !matches!(underline, 0 | 4), !matches!(strike, 0 | 3), angle);
        self.s.font = l;
        r.p = end;
    }
}
