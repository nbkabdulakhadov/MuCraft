//! WordPerfect graphics (WPG) of the first version; [`super::wpg2`] reads
//! the second.

use super::{arc, polygon, Anchor, Label, Reader, Sketch};
use crate::formats::office::draw::{Fill, Hatch, Pen};
use crate::formats::office::fonts::Fonts;
use crate::geom::Matrix;
use crate::raster::path::Path;
use crate::render::image::Image;
use crate::util::codepage;
use std::sync::Arc;

pub fn is_wpg(d: &[u8]) -> bool {
    d.starts_with(b"\xFFWPC") && d.get(8) == Some(&1) && d.get(9) == Some(&0x16)
}

/// The first 16 colours; then shades of gray and a cube.
pub fn palette() -> Vec<[u8; 3]> {
    let mut v: Vec<[u8; 3]> = vec![
        [0, 0, 0], [0, 0, 127], [0, 127, 0], [0, 127, 127], [127, 0, 0], [127, 0, 127], [127, 63, 0], [191, 191, 191],
        [127, 127, 127], [0, 0, 255], [0, 255, 0], [0, 255, 255], [255, 0, 0], [255, 0, 255], [255, 255, 0], [255, 255, 255],
    ];
    v.extend((0..16).map(|i| [(i * 17) as u8; 3]));
    while v.len() < 256 {
        let i = v.len() - 32;
        v.push([(i / 36 % 6 * 51) as u8, (i / 6 % 6 * 51) as u8, (i % 6 * 51) as u8]);
    }
    v
}

struct Run<'f> {
    k: Sketch<'f>,
    colors: Vec<[u8; 3]>,
    h: f32,
    fill: (u8, [u8; 3]),
    line: (u8, [u8; 3], f32),
    /// Size, places across and down, colour and angle of text.
    text: (f32, u8, u8, [u8; 3], f32, String),
}

/// Points for a unit.
const K: f32 = 72.0 / 1200.0;

pub fn read(d: &[u8], fonts: &Fonts) -> Option<super::Pages> {
    if !is_wpg(d) {
        return None;
    }
    if d.get(10) >= Some(&2) {
        return super::wpg2::read(d, fonts);
    }
    let start = u32::from_le_bytes(d.get(4..8)?.try_into().ok()?) as usize;
    let mut r = Run { k: Sketch::new(fonts), colors: palette(), h: 0.0, fill: (1, [0; 3]), line: (1, [0; 3], 0.5), text: (12.0, 0, 3, [0; 3], 0.0, "Helvetica".into()) };
    let mut size = (612.0, 792.0);
    let mut begun = false;
    let mut f = Reader::at(d, start, false);
    while f.left() > 1 {
        let kind = f.u8();
        let mut n = f.u8() as usize;
        if n == 0xFF {
            n = f.u16() as usize;
            if n & 0x8000 != 0 {
                n = (n & 0x7FFF) << 16 | f.u16() as usize;
            }
        }
        let body = f.take(n);
        match kind {
            0x0F | 0x19 if !begun => {
                let mut b = Reader::at(body, 2, false);
                let (w, h) = (b.u16() as f32 * K, b.u16() as f32 * K);
                if w > 0.0 && h > 0.0 {
                    size = (w, h);
                }
                r.h = size.1;
                begun = true;
            }
            0x10 if begun => break,
            _ if begun => r.record(kind, body),
            _ => {}
        }
    }
    begun.then(|| vec![(size.0, size.1, r.k.finish())])
}

impl Run<'_> {
    fn color(&self, i: u8) -> [u8; 3] {
        self.colors[i as usize]
    }

    fn point(&self, b: &mut Reader) -> (f32, f32) {
        let (x, y) = (b.i16() as f32, b.i16() as f32);
        (x * K, self.h - y * K)
    }

    fn pen(&self) -> Option<Pen> {
        let (style, color, width) = self.line;
        if style == 0 {
            return None;
        }
        let mut p = Pen::new(color, width.max(0.2));
        p.dash = match style {
            2 => vec![12.0, 4.0],
            3 => vec![1.0, 2.0],
            4 => vec![12.0, 4.0, 1.0, 4.0],
            5 => vec![8.0, 4.0],
            6 => vec![12.0, 4.0, 1.0, 4.0, 1.0, 4.0],
            7 => vec![5.0, 2.0],
            _ => Vec::new(),
        };
        Some(p)
    }

    fn paint(&self) -> Option<Fill> {
        let (style, color) = self.fill;
        let hatch = |a: &[f32], step: f32| Some(Fill::Hatch(Arc::new(Hatch { color, alpha: 1.0, back: None, lines: a.iter().map(|a| (*a, step, 0.6)).collect() })));
        match style {
            0 => None,
            1 => Some(Fill::Solid(color, 1.0)),
            2 | 3 => hatch(&[135.0], 4.0),
            4 | 5 => hatch(&[45.0, 135.0], 4.0),
            6 => hatch(&[90.0], 4.0),
            7 | 8 => hatch(&[0.0], 4.0),
            // Dots of growing density.
            9..=20 => Some(Fill::Solid(color, 0.1 + (style - 9) as f32 * 0.07)),
            _ => Some(Fill::Solid(color, 1.0)),
        }
    }

    fn shape(&mut self, p: Path) {
        let (fill, pen) = (self.paint(), self.pen());
        self.k.path(p, true, fill, pen);
    }

    fn record(&mut self, kind: u8, d: &[u8]) {
        let mut b = Reader::new(d, false);
        match kind {
            1 => self.fill = (b.u8(), self.color(d.get(1).copied().unwrap_or(0))),
            2 => {
                let style = b.u8();
                let c = self.color(b.u8());
                self.line = (style, c, b.u16() as f32 * K);
            }
            5 | 6 | 8 => {
                let n = if kind == 5 { 2 } else { b.u16() as usize };
                let p: Vec<(f32, f32)> = (0..n.min(b.left() / 4)).map(|_| self.point(&mut b)).collect();
                if kind == 8 {
                    self.shape(polygon(&p, true));
                } else {
                    let pen = self.pen();
                    self.k.path(polygon(&p, false), false, None, pen);
                }
            }
            7 => {
                let (x, y) = self.point(&mut b);
                let (w, h) = (b.i16() as f32 * K, b.i16() as f32 * K);
                let mut p = Path::new();
                p.rect(x, y - h, w, h);
                self.shape(p);
            }
            9 => {
                let (x, y) = self.point(&mut b);
                let (rx, ry) = (b.i16() as f32 * K, b.i16() as f32 * K);
                let turn = b.i16() as f32;
                let (from, to, flags) = (b.i16() as f32, b.i16() as f32, b.u16());
                let mut p = Path::new();
                let whole = from == to || (to - from).abs() >= 360.0;
                let sweep = if whole { 360.0 } else { (to - from).rem_euclid(360.0) };
                // Both to the centre, or straight from end to end.
                let kind = if whole { 1 } else if flags & 1 != 0 { 2 } else if flags & 2 != 0 { 1 } else { 0 };
                arc(&mut p, [0.0, 0.0, rx, ry], -from.to_radians(), -sweep.to_radians(), kind);
                let p = p.transformed(&Matrix::rotate(-turn).concat(&Matrix::translate(x, y)));
                if kind == 0 {
                    let pen = self.pen();
                    self.k.path(p, false, None, pen);
                } else {
                    self.shape(p);
                }
            }
            0x0B | 0x14 => {
                let (mut turn, mut place) = (0.0, [0.0, 0.0, 0.0, 0.0]);
                if kind == 0x14 {
                    turn = b.i16() as f32;
                    place = std::array::from_fn(|_| b.i16() as f32 * K);
                }
                let (w, h, bits) = (b.u16() as usize, b.u16() as usize, b.u16() as usize);
                let (rx, ry) = (b.u16().max(1) as f32, b.u16().max(1) as f32);
                if w == 0 || h == 0 || !matches!(bits, 1 | 2 | 4 | 8) || w * h > 100_000_000 {
                    return;
                }
                let step = (w * bits).div_ceil(8);
                let px = unpack(b.take(b.left()), step, h);
                let mut out = Vec::with_capacity(w * h * 3);
                for row in px.chunks_exact(step) {
                    for x in 0..w {
                        let i = row[x * bits / 8] >> (8 - bits - x * bits % 8) & (0xFFu16 >> (8 - bits)) as u8;
                        out.extend(if bits == 1 { [if i == 1 { 255 } else { 0 }; 3] } else { self.color(i) });
                    }
                }
                let image = Image { w: w as u32, h: h as u32, n: 3, gray: false, data: Arc::new(out), interpolate: false, file: None, extra: None };
                let m = if kind == 0x14 {
                    let (w, h) = (place[2] - place[0], place[3] - place[1]);
                    Matrix::new(w, 0.0, 0.0, h, place[0], self.h - place[3])
                } else {
                    Matrix::new(w as f32 / rx * 72.0, 0.0, 0.0, h as f32 / ry * 72.0, 0.0, 0.0)
                };
                let (cx, cy) = (m.e + m.a / 2.0, m.f + m.d / 2.0);
                let m = m.concat(&Matrix::translate(-cx, -cy)).concat(&Matrix::rotate(-turn)).concat(&Matrix::translate(cx, cy));
                self.k.image(image, m);
            }
            0x0C => {
                let n = b.u16() as usize;
                let (x, y) = self.point(&mut b);
                let t = codepage::decode(437, b.take(n));
                let (size, across, down, color, angle, font) = self.text.clone();
                let mut l = Label::new(&font, size);
                (l.color, l.angle) = (color, angle);
                l.across = [0.0, 0.5, 1.0][across.min(2) as usize];
                l.down = match down {
                    1 => Anchor::Top,
                    2 => Anchor::Middle,
                    4 => Anchor::Bottom,
                    _ => Anchor::Baseline,
                };
                self.k.text(t.trim_end_matches('\0'), x, y, &l, &[], &Matrix::IDENTITY);
            }
            0x0D => {
                let (_, h) = (b.u16(), b.u16());
                b.take(10);
                let font = b.u16();
                b.u8();
                let (across, down, color) = (b.u8(), b.u8(), b.u8());
                let angle = b.i16() as f32;
                let name = match font {
                    0x0DF0 => "Courier",
                    0x1150 => "Helvetica",
                    0x1950 | 0x1960 => "Times New Roman",
                    _ => "Helvetica",
                };
                self.text = ((h as f32 * K).clamp(1.0, 2000.0), across, down, self.color(color), angle, name.into());
            }
            0x0E => {
                let (from, n) = (b.u16() as usize, b.u16() as usize);
                for i in from..(from + n).min(256) {
                    if b.left() < 3 {
                        break;
                    }
                    self.colors[i] = [b.u8(), b.u8(), b.u8()];
                }
            }
            0x13 => {
                b.u32();
                let n = b.u16() as usize;
                let p: Vec<(f32, f32)> = (0..n.min(b.left() / 4)).map(|_| self.point(&mut b)).collect();
                let mut o = Path::new();
                if let Some(f) = p.first() {
                    o.move_to(f.0, f.1);
                    for c in p[1..].chunks_exact(3) {
                        o.curve_to(c[0].0, c[0].1, c[1].0, c[1].1, c[2].0, c[2].1);
                    }
                }
                let pen = self.pen();
                self.k.path(o, false, None, pen);
            }
            _ => {}
        }
    }
}

/// Runs of bytes, and of whole rows.
fn unpack(d: &[u8], step: usize, h: usize) -> Vec<u8> {
    let most = step * h;
    let mut out: Vec<u8> = Vec::with_capacity(most);
    let mut b = Reader::new(d, false);
    while out.len() < most && b.left() > 0 {
        let c = b.u8();
        let n = (c & 0x7F) as usize;
        match (c & 0x80 != 0, n) {
            (true, 0) => {
                let n = b.u8() as usize;
                out.resize(out.len() + n, 0xFF);
            }
            (true, n) => {
                let v = b.u8();
                out.resize(out.len() + n, v);
            }
            (false, 0) => {
                // The row before again, so many times.
                let n = b.u8() as usize;
                for _ in 0..n {
                    if out.len() < step || out.len() >= most {
                        break;
                    }
                    let from = out.len() - step;
                    out.extend_from_within(from..from + step);
                }
            }
            (false, n) => out.extend_from_slice(b.take(n)),
        }
    }
    out.resize(most, 0);
    out
}

#[cfg(test)]
mod tests {
    #[test]
    fn shapes_and_packed_rows() {
        let mut d = b"\xFFWPC\x10\0\0\0\x01\x16\x01\0\0\0\0\0".to_vec();
        let mut put = |kind: u8, v: &[u8]| {
            d.extend([kind, v.len() as u8]);
            d.extend(v);
        };
        let w = |v: &[i16]| v.iter().flat_map(|v| v.to_le_bytes()).collect::<Vec<u8>>();
        // Two inches square.
        put(0x0F, &[&[1, 0][..], &w(&[2400, 2400])].concat());
        put(2, &[0, 0, 0, 0]);
        put(1, &[1, 12]);
        put(7, &w(&[0, 0, 1200, 1200]));
        put(0x10, &[]);
        let doc = crate::AnyDocument::from_bytes(d, "wpg").unwrap();
        let p = doc.render(0, &crate::RenderOptions::default()).unwrap();
        let at = |x: i32, y: i32| -> [u8; 3] { p.row(y, x)[..3].try_into().unwrap() };
        assert_eq!((p.w, p.h, at(36, 108), at(36, 36)), (144, 144, [255, 0, 0], [255; 3]));
        assert_eq!(super::unpack(&[0x82, 7, 1, 9, 0, 1], 3, 2), [7, 7, 9, 7, 7, 9]);
    }
}
