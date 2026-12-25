//! WordPerfect graphics of the second version (WordPerfect 6 and later,
//! Presentations): records of objects with transforms of their own.

use super::super::legacy::wpchars;
use super::{arc, polygon, round_rect, Anchor, Label, Reader, Sketch};
use crate::formats::office::draw::{Fill, Pen};
use crate::formats::office::fonts::Fonts;
use crate::geom::{Matrix, Rect};
use crate::raster::path::Path;
use crate::render::image::Image;
use std::sync::Arc;

struct Run<'f> {
    k: Sketch<'f>,
    /// Numbers have 32 bits, half of them fraction.
    fine: bool,
    /// Points for a unit.
    unit: (f32, f32),
    page: Matrix,
    colors: Vec<[u8; 4]>,
    pen: [u8; 4],
    width: f32,
    dash: u16,
    caps: (u8, u8),
    fill: [u8; 4],
    blend: Vec<[u8; 4]>,
    pattern: u16,
    /// Objects that are still to become part of one shape, and the shape.
    compound: Option<(usize, Path, Object)>,
    groups: Vec<(usize, Matrix)>,
    /// Where the next text or bitmap goes.
    text: Option<(Object, [f32; 4], Option<(u8, u8, f32)>)>,
    bitmap: Option<(Object, [f32; 4])>,
    definitions: Vec<(u16, Vec<f32>)>,
}

/// What an object starts with.
#[derive(Clone, Copy)]
struct Object {
    m: Matrix,
    winding: bool,
    filled: bool,
    closed: bool,
    framed: bool,
}

fn number(f: &mut Reader) -> usize {
    let n = f.u8() as usize;
    if n < 0xFF {
        return n;
    }
    let n = f.u16() as usize;
    if n & 0x8000 != 0 { (n & 0x7FFF) << 16 | f.u16() as usize } else { n }
}

fn fixed(b: &mut Reader) -> f32 {
    b.i32() as f32 / 65536.0
}

pub fn read(d: &[u8], fonts: &Fonts) -> Option<super::Pages> {
    let start = u32::from_le_bytes(d.get(4..8)?.try_into().ok()?) as usize;
    let mut r = Run {
        k: Sketch::new(fonts),
        fine: false,
        unit: (0.06, 0.06),
        page: Matrix::IDENTITY,
        colors: super::wpg::palette().into_iter().map(|c| [c[0], c[1], c[2], 0]).collect(),
        pen: [0; 4],
        width: 0.5,
        dash: 0,
        caps: (0, 0),
        fill: [0; 4],
        blend: Vec::new(),
        pattern: 0,
        compound: None,
        groups: Vec::new(),
        text: None,
        bitmap: None,
        definitions: Vec::new(),
    };
    let mut size = None;
    let mut f = Reader::at(d, start, false);
    while f.left() > 3 && !r.k.full() {
        let _class = f.u8();
        let kind = f.u8();
        let parts = number(&mut f);
        let n = number(&mut f);
        let body = f.take(n);
        match kind {
            1 if size.is_none() => {
                let mut b = Reader::new(body, false);
                let (x, y) = (b.u16().max(1) as f32, b.u16().max(1) as f32);
                r.unit = (72.0 / x, 72.0 / y);
                r.fine = b.u8() != 0;
                let v: [f32; 8] = std::array::from_fn(|_| if r.fine { fixed(&mut b) } else { b.i16() as f32 });
                // The picture within the area that was shown.
                let v = if v[6] != v[4] && v[7] != v[5] { &v[4..] } else { &v[..4] };
                let (w, h) = ((v[2] - v[0]).abs() * r.unit.0, (v[3] - v[1]).abs() * r.unit.1);
                if w <= 0.0 || h <= 0.0 {
                    return None;
                }
                r.page = Matrix::new(r.unit.0, 0.0, 0.0, -r.unit.1, -v[0].min(v[2]) * r.unit.0, v[1].max(v[3]) * r.unit.1);
                size = Some((w, h));
            }
            2 => break,
            _ if size.is_some() => r.record(kind, parts, body),
            _ => {}
        }
    }
    r.end_compound();
    let (w, h) = size?;
    Some(vec![(w, h, r.k.finish())])
}

impl Run<'_> {
    fn coord(&self, b: &mut Reader) -> f32 {
        if self.fine { fixed(b) } else { b.i16() as f32 }
    }

    fn points(&self, b: &mut Reader, n: usize) -> Vec<(f32, f32)> {
        let size = if self.fine { 8 } else { 4 };
        (0..n.min(b.left() / size)).map(|_| (self.coord(b), self.coord(b))).collect()
    }

    fn rect(&self, b: &mut Reader) -> [f32; 4] {
        std::array::from_fn(|_| self.coord(b))
    }

    /// Flags, then the parts of the transform that they announce.
    fn object(&self, b: &mut Reader) -> Object {
        let f = b.u16();
        let on = |bit: u32| f >> bit & 1 != 0;
        let mut m = Matrix::IDENTITY;
        if on(7) {
            b.u32();
        }
        if on(5) && b.u16() & 0x8000 != 0 {
            b.u16();
        }
        if on(4) {
            b.u32();
        }
        if on(4) || on(3) {
            (m.a, m.d) = (fixed(b), fixed(b));
        }
        if on(4) || on(2) {
            (m.c, m.b) = (fixed(b), fixed(b));
        }
        if on(1) {
            let whole = |b: &mut Reader| {
                let part = b.u16() as f32 / 65536.0;
                b.i32() as f32 + part
            };
            (m.e, m.f) = (whole(b), whole(b));
        }
        if on(0) {
            b.take(8);
        }
        let outer = self.groups.iter().rev().fold(Matrix::IDENTITY, |a, g| a.concat(&g.1));
        Object { m: m.concat(&outer).concat(&self.page), winding: on(12), filled: on(13), closed: on(14), framed: on(15) }
    }

    fn paint(&self) -> Option<Fill> {
        let c = match self.blend.len() {
            0 => self.fill,
            // The middle of a blend.
            n => self.blend[n / 2],
        };
        let a = 1.0 - c[3] as f32 / 255.0;
        let a = if self.pattern == 0 { a } else { a * 0.5 };
        (a > 0.0).then(|| Fill::Solid([c[0], c[1], c[2]], a))
    }

    fn stroke(&self) -> Pen {
        let mut p = Pen::new([self.pen[0], self.pen[1], self.pen[2]], self.width.max(0.1));
        p.alpha = 1.0 - self.pen[3] as f32 / 255.0;
        if self.dash != 0 {
            let w = self.width.max(0.5);
            p.dash = match self.definitions.iter().find(|d| d.0 == self.dash) {
                Some(d) => d.1.clone(),
                None => match self.dash {
                    1 => vec![12.0 * w, 4.0 * w],
                    2 => vec![w, 2.0 * w],
                    3 => vec![6.0 * w, 4.0 * w],
                    4 => vec![8.0 * w, 3.0 * w, w, 3.0 * w],
                    5 => vec![8.0 * w, 3.0 * w, w, 3.0 * w, w, 3.0 * w],
                    _ => vec![4.0 * w, 2.0 * w],
                },
            };
        }
        p
    }

    /// Draws a path, or makes it a part of the open compound shape.
    fn shape(&mut self, p: Path, o: Object) {
        let mut p = p.transformed(&o.m);
        if let Some(c) = self.compound.as_mut() {
            c.1.append(&p);
            return;
        }
        if o.closed || o.filled {
            p.close();
        }
        let fill = if o.filled { self.paint() } else { None };
        let pen = o.framed.then(|| self.stroke());
        self.k.path(p, !o.winding, fill, pen);
    }

    fn end_compound(&mut self) {
        if let Some((_, p, o)) = self.compound.take() {
            self.shape(p, Object { m: Matrix::IDENTITY, ..o });
        }
    }

    /// An object is done, with all that belongs to it.
    fn done(&mut self) {
        if let Some(c) = self.compound.as_mut() {
            c.0 = c.0.saturating_sub(1);
            if c.0 == 0 {
                self.end_compound();
            }
        }
        while let Some(g) = self.groups.last_mut() {
            g.0 = g.0.saturating_sub(1);
            if g.0 > 0 {
                break;
            }
            self.groups.pop();
        }
    }

    fn rgba(b: &mut Reader) -> [u8; 4] {
        [b.u8(), b.u8(), b.u8(), b.u8()]
    }

    fn record(&mut self, kind: u8, parts: usize, d: &[u8]) {
        let mut b = Reader::new(d, false);
        let drawn = matches!(kind, 0x15..=0x21 | 0x36 | 0x37);
        match kind {
            // Dashes: pairs of lengths in units.
            8 => {
                let id = b.u16();
                let n = b.u16() as usize;
                let v: Vec<f32> = (0..(n * 2).min(32)).map(|_| if self.fine { fixed(&mut b) } else { b.u16() as f32 } * self.unit.0).collect();
                if v.iter().any(|v| *v > 0.0) {
                    self.definitions.push((id, v));
                }
            }
            0x0C => {
                let (from, n) = (b.u16() as usize, b.u16() as usize);
                for i in from..(from + n).min(256) {
                    if b.left() >= 4 {
                        self.colors[i] = Self::rgba(&mut b);
                    }
                }
            }
            0x25 => self.pen = Self::rgba(&mut b),
            0x2B => {
                let w = if self.fine { fixed(&mut b) } else { b.u16() as f32 };
                self.width = w * self.unit.0;
            }
            0x29 => self.dash = b.u16(),
            0x2D => self.caps.0 = b.u8(),
            0x2E => self.caps.1 = b.u8(),
            0x31 => {
                let blend = b.u8();
                self.blend.clear();
                if blend == 0 {
                    self.fill = Self::rgba(&mut b);
                } else {
                    let n = b.u16() as usize;
                    self.blend = (0..n.min(b.left() / 4)).map(|_| Self::rgba(&mut b)).collect();
                }
            }
            0x35 => self.pattern = b.u16(),
            0x15 => {
                let o = self.object(&mut b);
                let n = b.u16() as usize;
                let p = self.points(&mut b, n);
                self.shape(polygon(&p, o.closed), o);
            }
            0x16 | 0x17 => {
                let o = self.object(&mut b);
                let n = b.u16() as usize;
                let mut p = Path::new();
                if kind == 0x17 {
                    // Each point between the two that guide the curve.
                    let v = self.points(&mut b, n * 3);
                    let mut before = None;
                    for c in v.chunks_exact(3) {
                        match before {
                            None => p.move_to(c[1].0, c[1].1),
                            Some((x, y)) => p.curve_to(x, y, c[0].0, c[0].1, c[1].0, c[1].1),
                        }
                        before = Some(c[2]);
                    }
                    if let (Some(a), Some(f), true) = (before, v.get(..3), o.closed) {
                        p.curve_to(a.0, a.1, f[0].0, f[0].1, f[1].0, f[1].1);
                    }
                } else {
                    // Smoothly through the points.
                    let v = self.points(&mut b, n);
                    for (i, c) in v.iter().enumerate() {
                        if i == 0 {
                            p.move_to(c.0, c.1);
                            continue;
                        }
                        let at = |k: usize| v[k.min(v.len() - 1)];
                        let (a, e, f) = (at(i.saturating_sub(2)), v[i - 1], at(i + 1));
                        p.curve_to(e.0 + (c.0 - a.0) / 6.0, e.1 + (c.1 - a.1) / 6.0, c.0 - (f.0 - e.0) / 6.0, c.1 - (f.1 - e.1) / 6.0, c.0, c.1);
                    }
                }
                self.shape(p, o);
            }
            0x18 => {
                let o = self.object(&mut b);
                let [x0, y0, x1, y1] = self.rect(&mut b);
                let (rx, ry) = (self.coord(&mut b), self.coord(&mut b));
                let mut p = Path::new();
                round_rect(&mut p, Rect::new(x0.min(x1), y0.min(y1), x0.max(x1), y0.max(y1)), rx, ry);
                self.shape(p, Object { closed: true, ..o });
            }
            0x19 => {
                let o = self.object(&mut b);
                let [cx, cy, rx, ry] = self.rect(&mut b);
                let [ix, iy, ex, ey] = self.rect(&mut b);
                let angle = |x: f32, y: f32| (y / ry.abs().max(1e-3)).atan2(x / rx.abs().max(1e-3));
                let mut p = Path::new();
                if (ix, iy) == (ex, ey) {
                    arc(&mut p, [cx, cy, rx, ry], 0.0, std::f32::consts::TAU, 1);
                    self.shape(p, Object { closed: true, ..o });
                } else {
                    let from = angle(ix, iy);
                    let sweep = (angle(ex, ey) - from).rem_euclid(std::f32::consts::TAU);
                    arc(&mut p, [cx, cy, rx, ry], from, sweep, if o.filled || o.closed { 2 } else { 0 });
                    self.shape(p, o);
                }
            }
            0x1A if parts > 0 => {
                let o = self.object(&mut b);
                self.end_compound();
                self.compound = Some((parts, Path::new(), o));
                return;
            }
            0x1B => {
                let o = self.object(&mut b);
                let r = self.rect(&mut b);
                self.bitmap = Some((o, r));
            }
            0x0E => self.bits(&mut b),
            0x1C => {
                let o = self.object(&mut b);
                b.u16();
                let (x, y) = (self.coord(&mut b), self.coord(&mut b));
                let (across, down) = (b.u8(), b.u8());
                let turn = if b.left() >= 4 { fixed(&mut b) } else { 0.0 };
                self.text = Some((o, [x, y, x, y], Some((across, down, turn))));
            }
            0x1D => {
                let o = self.object(&mut b);
                let r = self.rect(&mut b);
                self.text = Some((o, r, None));
            }
            0x0F => self.write(d),
            0x20 if parts > 0 => {
                self.groups.push((parts, Matrix::IDENTITY));
                return;
            }
            0x12 => {
                let o = self.object(&mut b);
                let r = self.rect(&mut b);
                self.bitmap = Some((o, r));
            }
            0x36 | 0x37 => {
                let o = self.object(&mut b);
                let p = self.points(&mut b, 2);
                self.shape(polygon(&p, false), Object { framed: true, ..o });
            }
            // A file of another kind.
            0x21..=0x24 | 0x40.. => self.file(d),
            _ => {}
        }
        if drawn {
            self.done();
        }
    }

    /// The unit square of an image over a rectangle.
    fn over(o: &Object, r: [f32; 4]) -> Matrix {
        Matrix::new(r[2] - r[0], 0.0, 0.0, -(r[3] - r[1]).abs(), r[0], r[1].max(r[3])).concat(&o.m)
    }

    /// An image file within other data.
    fn file(&mut self, d: &[u8]) {
        let Some((o, r)) = self.bitmap else { return };
        let marks: [&[u8]; 6] = [b"\xFF\xD8\xFF", b"\x89PNG\r\n", b"GIF8", b"II*\0", b"MM\0*", b"BM"];
        let at = marks.iter().filter_map(|m| d.windows(m.len()).take(4096).position(|w| w == *m)).min();
        if let Some(i) = at.and_then(|p| crate::formats::image_doc::decode_image_file(&d[p..])) {
            self.k.image(i, Self::over(&o, r));
            self.bitmap = None;
        }
    }

    fn bits(&mut self, b: &mut Reader) {
        let Some((o, r)) = self.bitmap.take() else { return };
        let (w, h, format, packed) = (b.u16() as usize, b.u16() as usize, b.u8(), b.u8());
        // Bits for each pixel.
        let depth = match format {
            1 => 1,
            2 => 2,
            3 => 4,
            4 | 5 => 8,
            6 | 7 => 16,
            8 => 24,
            0x0C | 9 | 10 => 32,
            _ => return,
        };
        if w == 0 || h == 0 || w * h > 100_000_000 {
            return;
        }
        let step = (w * depth).div_ceil(8);
        let rest = b.take(b.left());
        let px = if packed == 0 { rest.to_vec() } else { unpack(rest, step, h, (depth / 8).max(1)) };
        let mut out = Vec::with_capacity(w * h * 3);
        for y in 0..h {
            let row = px.get(y * step..).unwrap_or(&[]);
            for x in 0..w {
                let v = |i: usize| row.get(i).copied().unwrap_or(0);
                out.extend(match format {
                    1..=4 => {
                        let i = v(x * depth / 8) >> (8 - depth - x * depth % 8) & (0xFFu16 >> (8 - depth)) as u8;
                        let c = self.colors[i as usize];
                        if depth == 1 && self.colors[0] == [0; 4] { [if i == 1 { 0 } else { 255 }; 3] } else { [c[0], c[1], c[2]] }
                    }
                    5 => [v(x); 3],
                    6 => [v(x * 2 + 1); 3],
                    7 => {
                        let c = u16::from_le_bytes([v(x * 2), v(x * 2 + 1)]);
                        [c & 31, c >> 5 & 31, c >> 10 & 31].map(|c| (c * 255 / 31) as u8)
                    }
                    8 => [v(x * 3 + 2), v(x * 3 + 1), v(x * 3)],
                    _ => [v(x * 4 + 2), v(x * 4 + 1), v(x * 4)],
                });
            }
        }
        let image = Image { w: w as u32, h: h as u32, n: 3, gray: false, data: Arc::new(out), interpolate: false, file: None, extra: None };
        self.k.image(image, Self::over(&o, r));
    }

    /// Text as WordPerfect has it, at the place that the record before
    /// gave.
    fn write(&mut self, d: &[u8]) {
        let Some((o, r, line)) = self.text.take() else { return };
        let mut t = Text { label: Label::new("Arial", 12.0), lines: vec![(0, Vec::new())] };
        t.walk(d);
        // Text stands upright although the axis points up.
        let (ux, uy) = (1.0 / self.unit.0, 1.0 / self.unit.1);
        let mut y = r[1].max(r[3]);
        for (align, parts) in &t.lines {
            let size = parts.iter().map(|p| p.0.size).fold(0.0, f32::max);
            let size = if size > 0.0 { size } else { t.label.size };
            let mut width = 0.0;
            for (l, s) in parts {
                // Measured away from the page.
                let mut probe = Sketch::new(self.k.fonts);
                width += probe.text(s, 0.0, 0.0, l, &[], &Matrix::IDENTITY);
            }
            let (mut x, base, turn) = match line {
                Some((across, down, turn)) => {
                    let shift = match across {
                        1 | 4 => 1.0,
                        2 | 3 => 0.5,
                        _ => 0.0,
                    };
                    // From the baseline unless another line is meant.
                    let drop = match down {
                        0 => 0.8,
                        1 => 0.35,
                        2 => -0.2,
                        _ => 0.0,
                    };
                    (-width * shift, (r[0], r[1], drop * size), turn)
                }
                None => {
                    y -= size * 1.15 * uy;
                    let w = (r[2] - r[0]).abs() * self.unit.0;
                    let x = match align {
                        2 => (w - width) / 2.0,
                        3 => w - width,
                        _ => 0.0,
                    };
                    (x, (r[0].min(r[2]), y + size * 0.25 * uy, 0.0), 0.0)
                }
            };
            let m = Matrix::translate(0.0, base.2).concat(&Matrix::rotate(-turn)).concat(&Matrix::new(ux, 0.0, 0.0, -uy, base.0, base.1)).concat(&o.m);
            for (l, s) in parts {
                let l = Label { down: Anchor::Baseline, ..l.clone() };
                x += self.k.text(s, x, 0.0, &l, &[], &m);
            }
        }
    }
}

struct Text {
    label: Label,
    /// How each line is aligned, and its pieces.
    lines: Vec<(u8, Vec<(Label, String)>)>,
}

impl Text {
    fn put(&mut self, c: char) {
        let l = &mut self.lines.last_mut().unwrap().1;
        match l.last_mut().filter(|p| p.0 == self.label) {
            Some(p) => p.1.push(c),
            None => l.push((self.label.clone(), c.to_string())),
        }
    }

    fn walk(&mut self, d: &[u8]) {
        let mut p = 0;
        while let Some(&c) = d.get(p) {
            match c {
                0x21..=0x7E => self.put(c as char),
                0x80 | 0x81 => self.put(' '),
                0x84 => self.put('-'),
                0xCC | 0xCF => self.next(),
                1..=0x20 => wpchars::short(c).into_iter().for_each(|c| self.put(c)),
                0xD0..=0xEF => {
                    let n = d.get(p + 2..p + 4).map_or(0, |v| u16::from_le_bytes([v[0], v[1]])) as usize;
                    let Some(b) = d.get(p..p + n).filter(|b| n >= 8 && b[n - 1] == c) else {
                        p += 1;
                        continue;
                    };
                    p += n;
                    let q = if b[4] & 0x80 != 0 { 6 + b[5] as usize * 2 } else { 5 };
                    let mut v = Reader::at(&b[..n - 3], q, false);
                    let size = v.u16() as usize;
                    let data = v.take(size);
                    let more = v.take(v.left());
                    match (c, b[1]) {
                        (0xD0, 1 | 4) => self.next(),
                        (0xD3, 5) => self.lines.last_mut().unwrap().0 = data.first().copied().unwrap_or(0),
                        (0xD4, 0x18) if data.len() >= 3 => self.label.color = [data[0], data[1], data[2]],
                        (0xD4, 0x1A | 0x1B) => {
                            let s = Reader::new(data, false).u16() as f32 / 50.0;
                            if s > 0.0 {
                                self.label.size = s;
                            }
                            // The description of the font ends with its name.
                            let n = Reader::at(more, 22, false).u16() as usize;
                            let name: String = more.get(24..24 + n).unwrap_or(&[]).chunks_exact(2).take_while(|c| c[0] != 0).filter_map(|c| wpchars::char_of(c[1], c[0])).collect();
                            let name = name.trim_end_matches(" Regular").to_string();
                            if !name.is_empty() {
                                self.label.bold = name.contains(" Bold");
                                self.label.italic = name.contains(" Italic");
                                self.label.family = name.replace(" Bold", "").replace(" Italic", "");
                            }
                        }
                        _ => {}
                    }
                    continue;
                }
                0xF0..=0xFF => {
                    let n = [4, 5, 3, 3, 3, 3, 4, 4, 4, 5, 5, 6, 6, 8, 8, 1][c as usize - 0xF0];
                    if let Some(b) = d.get(p..p + n) {
                        match (c, b.get(1)) {
                            (0xF0, _) => wpchars::char_of(b[2], b[1]).into_iter().for_each(|c| self.put(c)),
                            (0xF2 | 0xF3, Some(8)) => self.label.italic = c == 0xF2,
                            (0xF2 | 0xF3, Some(12)) => self.label.bold = c == 0xF2,
                            (0xF2 | 0xF3, Some(11 | 14)) => self.label.underline = c == 0xF2,
                            (0xF2 | 0xF3, Some(13)) => self.label.strike = c == 0xF2,
                            _ => {}
                        }
                    }
                    p += n;
                    continue;
                }
                _ => {}
            }
            p += 1;
        }
    }

    fn next(&mut self) {
        let align = self.lines.last().unwrap().0;
        self.lines.push((align, Vec::new()));
    }
}

/// Runs of pixels, of white and of whole rows.
fn unpack(d: &[u8], step: usize, h: usize, size: usize) -> Vec<u8> {
    let most = step * h;
    let mut out: Vec<u8> = Vec::with_capacity(most.min(1 << 24));
    let mut b = Reader::new(d, false);
    let (mut size, mut pixel, mut xor) = (size, vec![0u8; 8], false);
    while out.len() < most && b.left() > 0 {
        let from = out.len();
        match b.u8() {
            0x7D => size = (b.u8() as usize).clamp(1, 8),
            0x7E => {
                xor = !xor;
                continue;
            }
            0x7F => {
                let n = (b.u8() as usize + 1) * size;
                out.resize(from + n, 0);
            }
            0xFD => {
                for _ in 0..=b.u8() {
                    out.extend_from_slice(&pixel[..size]);
                }
            }
            0xFE => {
                for _ in 0..=b.u8() {
                    if out.len() < step || out.len() >= most {
                        break;
                    }
                    let at = out.len() - step;
                    out.extend_from_within(at..at + step);
                }
                continue;
            }
            0xFF => {
                let n = (b.u8() as usize + 1) * size;
                out.resize(from + n, 0xFF);
            }
            c if c & 0x80 != 0 => {
                pixel[..size].fill(0);
                let v = b.take(size);
                pixel[..v.len()].copy_from_slice(v);
                for _ in 0..=c & 0x7F {
                    out.extend_from_slice(&pixel[..size]);
                }
            }
            c => out.extend_from_slice(b.take((c as usize + 1) * size)),
        }
        if xor {
            for i in from.max(step)..out.len() {
                out[i] ^= out[i - step];
            }
        }
    }
    out.resize(most, 0xFF);
    out
}

#[cfg(test)]
mod tests {
    #[test]
    fn shapes() {
        let mut d = b"\xFFWPC\x1A\0\0\0\x01\x16\x02\0\0\0\0\0".to_vec();
        d.resize(26, 0);
        let w = |v: &[i16]| v.iter().flat_map(|v| v.to_le_bytes()).collect::<Vec<u8>>();
        let mut put = |kind: u8, v: &[u8]| {
            d.extend([4, kind, 0, v.len() as u8]);
            d.extend(v);
        };
        // Two inches square, the lower left quarter red.
        put(1, &[&w(&[1200, 1200])[..], &[0], &w(&[0, 0, 2400, 2400, 0, 0, 2400, 2400])].concat());
        put(0x31, &[0, 255, 0, 0, 0]);
        put(0x18, &[&0x2000u16.to_le_bytes()[..], &w(&[0, 0, 1200, 1200, 0, 0])].concat());
        put(2, &[]);
        let doc = crate::AnyDocument::from_bytes(d, "wpg").unwrap();
        let p = doc.render(0, &crate::RenderOptions::default()).unwrap();
        let at = |x: i32, y: i32| -> [u8; 3] { p.row(y, x)[..3].try_into().unwrap() };
        assert_eq!((p.w, p.h, at(36, 108), at(36, 36)), (144, 144, [255, 0, 0], [255; 3]));
        assert_eq!(super::unpack(&[0x81, 7, 0, 9, 0xFE, 0], 3, 2, 1), [7, 7, 9, 7, 7, 9]);
    }
}
