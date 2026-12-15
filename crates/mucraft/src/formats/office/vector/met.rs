//! Metafiles of OS/2's Presentation Manager (MET): graphics orders (GOCA) in
//! the structured fields of a document.

use super::{arc, polygon, Anchor, Label, Reader, Sketch};
use crate::formats::office::draw::{Fill, Hatch, Pen};
use crate::formats::office::fonts::Fonts;
use crate::geom::{Matrix, Rect};
use crate::raster::path::Path;
use crate::util::codepage;
use std::sync::Arc;

pub fn is_met(d: &[u8]) -> bool {
    // "Begin document" comes first.
    d.get(2..5) == Some(&[0xD3, 0xA8, 0xA8])
}

const COLORS: [[u8; 3]; 17] = [
    [0, 0, 0], [0, 0, 255], [255, 0, 0], [255, 0, 255], [0, 255, 0], [0, 255, 255], [255, 255, 0], [0, 0, 0], [128, 128, 128],
    [0, 0, 128], [128, 0, 0], [128, 0, 128], [0, 128, 0], [0, 128, 128], [128, 128, 0], [192, 192, 192], [255, 255, 255],
];

/// One of the fixed colours by its number; the highest are special ones.
fn fixed(n: i32) -> [u8; 3] {
    match n {
        -1 | 0xFF | 0xFFFF => [0; 3],
        -2 | 0xFE | 0xFFFE => [255; 3],
        n => COLORS[(n & 0xFF) as usize % 17],
    }
}

struct Run<'f> {
    k: Sketch<'f>,
    m: Matrix,
    /// Whether coordinates have four bytes.
    wide: bool,
    at: (f32, f32),
    color: [u8; 3],
    fill: [u8; 3],
    line: u8,
    width: f32,
    pattern: u8,
    cell: (f32, f32),
    angle: (f32, f32),
    font: usize,
    names: Vec<(String, bool, bool)>,
    round: bool,
    /// Unit circle for arcs: the axes.
    axes: [f32; 4],
    /// The outline of an area or a path that is open, and whether an area
    /// gets a border.
    path: Option<Path>,
    border: Option<bool>,
    kept: Option<Path>,
}

pub fn read(d: &[u8], fonts: &Fonts) -> Option<super::Pages> {
    if !is_met(d) {
        return None;
    }
    // Structured fields: length, kind, and data after a few flags.
    let mut at = 0;
    let mut page = Rect::new(0.0, 0.0, 0.0, 0.0);
    let mut unit = 2540.0f32;
    let mut orders = Vec::new();
    let mut names = Vec::new();
    while let Some(h) = d.get(at..at + 8) {
        let n = u16::from_be_bytes([h[0], h[1]]) as usize;
        if n < 8 {
            break;
        }
        let body = &d[at + 8..(at + n).min(d.len())];
        match [h[2], h[3], h[4]] {
            // The description of the picture: its units and extent.
            [0xD3, 0xA6, 0xBB] => {
                let mut i = 0;
                while i + 2 <= body.len() {
                    let n = body[i + 1] as usize;
                    if body[i] == 0xF6 {
                        let mut r = Reader::at(body, i + 2, false);
                        r.take(4);
                        let (ux, uy) = (r.i32(), r.i32());
                        r.take(4);
                        let v: [f32; 4] = [r.i32() as f32, r.i32() as f32, r.i32() as f32, r.i32() as f32];
                        // So many units in ten inches or ten centimetres.
                        let ten = if body.get(i + 5) == Some(&0) { 10.0 } else { 10.0 / 2.54 };
                        if ux > 0 && uy > 0 && v[1] > v[0] && v[3] > v[2] {
                            unit = ux as f32 / ten;
                            page = Rect::new(v[0], v[2], v[1], v[3]);
                        }
                    }
                    i += n + 2;
                }
            }
            [0xD3, 0xEE, 0xBB] => orders.extend_from_slice(body),
            // Fonts: triplets with a name in one of them.
            [0xD3, 0xAB, 0x8A] => {
                let mut name = (String::new(), false, false);
                let mut i = 2;
                while i + 4 < body.len() {
                    let n = body[i] as usize;
                    let t = &body[(i + 2).min(body.len())..(i + n.max(2)).min(body.len())];
                    if body[i + 1] == 2 && t.len() > 2 {
                        name.0 = codepage::decode(850, &t[2..]).trim_matches(['\0', ' ']).to_string();
                    } else if body[i + 1] == 0x1F && !t.is_empty() {
                        name.1 = t[0] >= 7;
                    }
                    i += n.max(1);
                }
                let l = name.0.to_ascii_lowercase();
                names.push((name.0, name.1 || l.contains("bold"), l.contains("italic")));
            }
            _ => {}
        }
        at += n;
    }
    if orders.is_empty() {
        return None;
    }
    if page.width() <= 0.0 || page.height() <= 0.0 {
        page = Rect::new(0.0, 0.0, 21_000.0, 29_700.0);
    }
    let s = 72.0 / unit;
    let s = if page.width().max(page.height()) * s > 14_400.0 || page.width().max(page.height()) * s < 10.0 { 785.0 / page.width().max(page.height()) } else { s };
    let m = Matrix::new(s, 0.0, 0.0, -s, -page.x0 * s, page.y1 * s);
    let mut r = Run {
        k: Sketch::new(fonts),
        m,
        wide: true,
        at: (0.0, 0.0),
        color: [0; 3],
        fill: [0; 3],
        line: 7,
        width: 0.5,
        pattern: 16,
        cell: (unit * 0.1, unit * 0.14),
        angle: (1.0, 0.0),
        font: 0,
        names,
        round: false,
        axes: [1.0, 1.0, 0.0, 0.0],
        path: None,
        border: None,
        kept: None,
    };
    r.orders(&orders);
    Some(vec![(page.width() * s, page.height() * s, r.k.finish())])
}

impl Run<'_> {
    fn pen(&self) -> Pen {
        let mut p = Pen::new(self.color, self.width.max(0.1));
        p.round = self.round;
        p.dash = match self.line {
            1 => vec![1.0, 2.0],
            2 => vec![3.0, 2.0],
            3 => vec![4.0, 2.0, 1.0, 2.0],
            4 => vec![1.0, 2.0, 1.0, 5.0],
            5 => vec![6.0, 3.0],
            6 => vec![6.0, 2.0, 1.0, 2.0, 1.0, 2.0],
            _ => Vec::new(),
        };
        p
    }

    fn paint(&self) -> Option<Fill> {
        let hatch = |a: &[f32], step: f32| Some(Fill::Hatch(Arc::new(Hatch { color: self.fill, alpha: 1.0, back: None, lines: a.iter().map(|a| (*a, step, 0.5)).collect() })));
        match self.pattern {
            15 => None,
            // Less and less dense dots, as tints.
            n @ 1..=8 => {
                let k = 1.0 - n as f32 / 9.0;
                Some(Fill::Solid(self.fill, k))
            }
            9 => hatch(&[90.0], 3.0),
            10 => hatch(&[0.0], 3.0),
            11 | 12 => hatch(&[45.0], 3.0),
            13 | 14 => hatch(&[135.0], 3.0),
            _ => Some(Fill::Solid(self.fill, 1.0)),
        }
    }

    fn point(&self, r: &mut Reader) -> (f32, f32) {
        if self.wide { (r.i32() as f32, r.i32() as f32) } else { (r.i16() as f32, r.i16() as f32) }
    }

    /// Draws a path, or adds it to the one that is open.
    fn add(&mut self, p: Path) {
        if let Some(o) = &mut self.path {
            // Goes on where the last one ended.
            let same = o.current_point().zip(p.pts.first()).is_some_and(|(a, b)| a.x == b.x && a.y == b.y);
            let (v, q) = if same && !o.is_empty() { (1, 1) } else { (0, 0) };
            o.verbs.extend_from_slice(&p.verbs[v..]);
            o.pts.extend_from_slice(&p.pts[q..]);
            return;
        }
        let pen = self.pen();
        self.k.path(p.transformed(&self.m), false, None, Some(pen));
    }

    fn orders(&mut self, d: &[u8]) {
        let mut at = 0;
        while at < d.len() {
            let code = d[at];
            at += 1;
            // The size depends on the code: none, one byte, or told.
            let n = match code {
                0 | 0xFF => continue,
                0xFE => {
                    at += 1;
                    let n = u16::from_be_bytes([d.get(at).copied().unwrap_or(0), d.get(at + 1).copied().unwrap_or(0)]) as usize;
                    at += 2 + n;
                    continue;
                }
                c if c & 0x88 == 0x08 => 1,
                _ => {
                    at += 1;
                    d.get(at - 1).copied().unwrap_or(0) as usize
                }
            };
            let body = &d[at.min(d.len())..(at + n).min(d.len())];
            at += n;
            self.order(code, body);
        }
    }

    fn order(&mut self, code: u8, b: &[u8]) {
        let mut r = Reader::new(b, false);
        let size = if self.wide { 8 } else { 4 };
        match code {
            0x0A | 0x4A => (self.color, self.fill) = (fixed(r.u8() as i32), fixed(b.first().copied().unwrap_or(0) as i32)),
            0x26 | 0x66 => {
                let c = fixed(r.u16() as i16 as i32);
                (self.color, self.fill) = (c, c);
            }
            0xA6 | 0xE6 => {
                // Flags, then blue, green and red.
                r.u8();
                let (blue, green, red) = (r.u8(), r.u8(), r.u8());
                (self.color, self.fill) = ([red, green, blue], [red, green, blue]);
            }
            0x18 | 0x58 => self.line = r.u8(),
            0x19 | 0x59 => self.width = 0.5 * r.u8().max(1) as f32,
            0x15 | 0x55 => {
                // In units, as a fixed number where it is long.
                let w = if b.len() >= 4 { r.i32() as f32 / if b.len() > 4 { 1.0 } else { 65_536.0 } } else { r.i16() as f32 };
                self.width = (w.abs() * self.m.a).clamp(0.1, 500.0);
            }
            0x1B | 0x5B => self.round = r.u8() == 3 || b.first() == Some(&2),
            0x21 | 0x61 => self.at = self.point(&mut r),
            0x22 | 0x62 => {
                let v: [f32; 4] = if b.len() >= 16 { std::array::from_fn(|_| r.i32() as f32) } else { std::array::from_fn(|_| r.i16() as f32) };
                self.axes = v;
            }
            0x28 => self.pattern = r.u8(),
            0x33 | 0x73 => {
                let c = self.point(&mut r);
                self.cell = (c.0.abs(), c.1.abs());
            }
            0x34 | 0x74 => {
                let a = self.point(&mut r);
                self.angle = if a == (0.0, 0.0) { (1.0, 0.0) } else { a };
            }
            0x38 | 0x78 => self.font = r.u8() as usize,
            // Areas: an outline from here to there is filled.
            0x68 => {
                self.path = Some(Path::new());
                self.border = Some(b.first().is_some_and(|f| f & 0x40 != 0));
            }
            0x60 => {
                if let (Some(p), Some(border)) = (self.path.take(), self.border.take()) {
                    let pen = border.then(|| self.pen());
                    let fill = self.paint();
                    self.k.path(p.transformed(&self.m), true, fill, pen);
                }
            }
            // Paths, and what is done with them afterwards.
            0xD0 => self.path = Some(Path::new()),
            0x7F => self.kept = self.path.take(),
            0xD4 => {
                if let Some(p) = self.kept.take() {
                    let mut pen = self.pen();
                    pen.dash.clear();
                    self.k.path(p.transformed(&self.m), true, None, Some(pen));
                }
            }
            0xD7 => {
                if let Some(p) = self.kept.take() {
                    let fill = self.paint();
                    self.k.path(p.transformed(&self.m), true, fill, None);
                }
            }
            0xC1 | 0x81 | 0xE1 | 0xA1 => {
                let mut p = vec![if code & 0x40 != 0 { self.point(&mut r) } else { self.at }];
                while r.left() >= if code & 0x20 != 0 { 2 } else { size } {
                    let q = if code & 0x20 != 0 {
                        let l = p[p.len() - 1];
                        (l.0 + r.u8() as i8 as f32, l.1 + r.u8() as i8 as f32)
                    } else {
                        self.point(&mut r)
                    };
                    p.push(q);
                }
                self.at = p[p.len() - 1];
                if p.len() > 1 {
                    self.add(polygon(&p, false));
                }
            }
            0xC0 | 0x80 => {
                // Flags, then one corner and the other.
                let kind = r.u16();
                let a = if code == 0xC0 { self.point(&mut r) } else { self.at };
                let c = self.point(&mut r);
                let (rx, ry) = if r.left() >= size { self.point(&mut r) } else { (0.0, 0.0) };
                let mut p = Path::new();
                super::round_rect(&mut p, Rect::new(a.0.min(c.0), a.1.min(c.1), a.0.max(c.0), a.1.max(c.1)), rx / 2.0, ry / 2.0);
                if self.path.is_some() {
                    return self.add(p);
                }
                let (fill, line) = (kind & 0x40 != 0, kind & 0x20 != 0 || kind & 0x60 == 0);
                let paint = if fill { self.paint() } else { None };
                let pen = line.then(|| self.pen());
                self.k.path(p.transformed(&self.m), false, paint, pen);
            }
            0xC5 | 0x85 | 0xE5 | 0xA5 => {
                let mut p = Path::new();
                let a = if code & 0x40 != 0 { self.point(&mut r) } else { self.at };
                let mut q = Vec::new();
                while r.left() >= size {
                    q.push(self.point(&mut r));
                }
                p.move_to(a.0, a.1);
                if code & 0x20 != 0 {
                    for c in q.chunks_exact(3) {
                        p.curve_to(c[0].0, c[0].1, c[1].0, c[1].1, c[2].0, c[2].1);
                        self.at = c[2];
                    }
                } else if let Some(last) = q.last() {
                    // Touches each line in its middle.
                    for (i, c) in q.iter().enumerate().take(q.len() - 1) {
                        let n = q[i + 1];
                        let e = if i + 2 == q.len() { n } else { ((c.0 + n.0) / 2.0, (c.1 + n.1) / 2.0) };
                        p.quad_to(c.0, c.1, e.0, e.1);
                    }
                    self.at = *last;
                }
                self.add(p);
            }
            0xC7 | 0x87 | 0xE3 | 0xA3 => {
                // Around a centre, as large as a multiple of the axes; a part
                // of it has angles after that.
                let start = if code & 0x40 != 0 { self.point(&mut r) } else { self.at };
                let part = code & 0x20 != 0;
                let c = if part { self.point(&mut r) } else { start };
                let k = if b.len() - r.p.min(b.len()) >= 4 { r.i32() as f32 / 65_536.0 } else { r.u16() as f32 / 256.0 };
                let (from, sweep) = if part { (r.i32() as f32 / 65_536.0, r.i32() as f32 / 65_536.0) } else { (0.0, 360.0) };
                let mut p = Path::new();
                arc(&mut p, [0.0, 0.0, 1.0, 1.0], from.to_radians(), sweep.to_radians(), if part { 0 } else { 1 });
                let [a, b, d, e] = self.axes.map(|v| v * k);
                let p = p.transformed(&Matrix::new(a, e, d, b, c.0, c.1));
                if part {
                    let mut q = Path::new();
                    q.move_to(start.0, start.1);
                    if let Some(f) = p.pts.first() {
                        q.line_to(f.x, f.y);
                    }
                    q.verbs.extend_from_slice(&p.verbs[1.min(p.verbs.len())..]);
                    q.pts.extend_from_slice(&p.pts[1.min(p.pts.len())..]);
                    if let Some(l) = q.pts.last() {
                        self.at = (l.x, l.y);
                    }
                    return self.add(q);
                }
                self.add(p);
            }
            0xC6 | 0x86 => {
                let a = if code & 0x40 != 0 { self.point(&mut r) } else { self.at };
                let (b, c) = (self.point(&mut r), self.point(&mut r));
                let mut p = Path::new();
                p.move_to(a.0, a.1);
                // Through the middle point.
                let q = (2.0 * b.0 - (a.0 + c.0) / 2.0, 2.0 * b.1 - (a.1 + c.1) / 2.0);
                p.quad_to(q.0, q.1, c.0, c.1);
                self.at = c;
                self.add(p);
            }
            0xC2 | 0x82 => {
                while r.left() >= size {
                    let q = self.point(&mut r);
                    let c = self.m.transform_xy(q.0, q.1);
                    let mut x = Path::new();
                    for (a, b) in [(2.5, 2.5), (2.5, -2.5)] {
                        x.move_to(c.0 - a, c.1 - b);
                        x.line_to(c.0 + a, c.1 + b);
                    }
                    self.k.path(x, false, None, Some(Pen::new(self.color, 0.5)));
                }
            }
            0xC3 | 0x83 => {
                let a = if code == 0xC3 { self.point(&mut r) } else { self.at };
                let t = codepage::decode(850, &b[r.p.min(b.len())..]);
                let t = t.trim_end_matches('\0');
                let (f, bold, italic) = self.names.get(self.font.wrapping_sub(1)).cloned().unwrap_or(("Helvetica".into(), false, false));
                let f = if f.is_empty() { "Helvetica".to_string() } else { f };
                let mut l = Label::new(&f, 10.0);
                (l.bold, l.italic, l.color, l.down) = (bold, italic, self.color, Anchor::Baseline);
                let k = self.cell.1 / 10.0;
                let s = self.angle.0.hypot(self.angle.1).max(1e-6);
                let (c, n) = (self.angle.0 / s * k, self.angle.1 / s * k);
                let m = Matrix::new(c, n, n, -c, a.0, a.1).concat(&self.m);
                let w = self.k.text(t, 0.0, 0.0, &l, &[], &m) * k;
                self.at = (a.0 + w * c / k, a.1 + w * n / k);
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_filled_path() {
        let mut d = Vec::new();
        let mut put = |kind: [u8; 3], v: &[u8]| {
            d.extend((v.len() as u16 + 8).to_be_bytes());
            d.extend(kind);
            d.extend([0; 3]);
            d.extend(v);
        };
        let w = |v: &[i32]| v.iter().flat_map(|v| v.to_le_bytes()).collect::<Vec<u8>>();
        put([0xD3, 0xA8, 0xA8], b"00000001");
        // A square of one inch in hundredths of a millimetre.
        put([0xD3, 0xA6, 0xBB], &[&[0xF6, 0x28, 0x40, 0, 5, 1][..], &w(&[10_000, 10_000, 0, 0, 2540, 0, 2540, 0, 0])].concat());
        let line = w(&[0, 0, 1270, 0, 1270, 1270, 0, 1270]);
        put([0xD3, 0xEE, 0xBB], &[&[0xA6, 4, 0, 0, 0, 255, 0xD0, 6, 0, 1, 0, 0, 0, 0, 0xC1, 32][..], &line, &[0x7F, 0, 0xD7, 6, 0, 1, 0, 0, 0, 0]].concat());
        let doc = crate::AnyDocument::from_bytes(d, "met").unwrap();
        let p = doc.render(0, &crate::RenderOptions::default()).unwrap();
        let at = |x: i32, y: i32| -> [u8; 3] { p.row(y, x)[..3].try_into().unwrap() };
        assert_eq!((p.w, p.h, at(18, 54), at(18, 18)), (72, 72, [255, 0, 0], [255; 3]));
    }
}
