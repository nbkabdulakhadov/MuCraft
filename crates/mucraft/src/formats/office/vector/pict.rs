//! QuickDraw pictures (PICT, versions 1 and 2) of the Macintosh, by the
//! opcodes in Apple's "Imaging With QuickDraw", appendix A. A unit is a
//! point.

use super::{arc, polygon, round_rect, Label, Reader, Sketch};
use crate::formats::image_from_pixels;
use crate::formats::office::draw::{ellipse, Draw, Fill, Pen};
use crate::formats::office::fonts::Fonts;
use crate::geom::{Matrix, Rect};
use crate::raster::path::Path;
use crate::render::image::Image;
use crate::util::codepage;
use std::collections::HashMap;

/// Where the picture starts: at once, or after the 512 bytes that files
/// have before it.
fn start(d: &[u8]) -> Option<(usize, bool)> {
    [512, 0].into_iter().find_map(|p| {
        let h = d.get(p + 10..p + 14)?;
        match h {
            [0, 0x11, 2, 0xFF] => Some((p, true)),
            [0x11, 1, ..] => Some((p, false)),
            _ => None,
        }
    })
}

pub fn is_pict(d: &[u8]) -> bool {
    // Only the second version can be told for sure.
    start(d).is_some_and(|s| s.1)
}

/// Whether what should be a picture is one, of either version.
pub fn is_picture(d: &[u8]) -> bool {
    start(d).is_some()
}

struct Player<'a> {
    r: Reader<'a>,
    out: Sketch<'a>,
    pen: (f32, f32),
    size: (f32, f32),
    fore: [u8; 3],
    back: [u8; 3],
    /// Densities of the pen's and the fill pattern, as mean colours.
    pen_pat: Ink,
    fill_pat: Ink,
    back_pat: Ink,
    mode: u16,
    /// What was drawn last of each kind.
    rect: Rect,
    poly: Path,
    region: Path,
    oval: (f32, f32),
    font: Label,
    font_id: u16,
    names: HashMap<u16, String>,
    text_at: (f32, f32),
    space: f32,
    origin: (f32, f32),
}

/// A pattern: how much of it is black, or a colour of its own.
#[derive(Clone, Copy)]
enum Ink {
    Share(f32),
    Color([u8; 3]),
}

fn share(p: &[u8]) -> Ink {
    Ink::Share(p.iter().map(|b| b.count_ones()).sum::<u32>() as f32 / (p.len() * 8).max(1) as f32)
}

pub fn read(d: &[u8], fonts: &Fonts) -> Option<(f32, f32, Vec<Draw>)> {
    let (at, wide) = start(d)?;
    let mut r = Reader::at(d, at + 2, true);
    let frame = rect(&mut r);
    if frame.width() <= 0.0 || frame.height() <= 0.0 {
        return None;
    }
    r.p = at + if wide { 14 } else { 12 };
    let mut p = Player {
        r,
        out: Sketch::new(fonts),
        pen: (0.0, 0.0),
        size: (1.0, 1.0),
        fore: [0; 3],
        back: [255; 3],
        pen_pat: Ink::Share(1.0),
        fill_pat: Ink::Share(1.0),
        back_pat: Ink::Share(0.0),
        mode: 8,
        rect: Rect::new(0.0, 0.0, 0.0, 0.0),
        poly: Path::new(),
        region: Path::new(),
        oval: (0.0, 0.0),
        font: Label::new("Helvetica", 12.0),
        font_id: 0,
        names: HashMap::new(),
        text_at: (0.0, 0.0),
        space: 0.0,
        origin: (0.0, 0.0),
    };
    // An extended header gives the frame at the picture's own resolution.
    let mut source = frame;
    for _ in 0..1 << 20 {
        if p.r.left() == 0 || p.out.full() {
            break;
        }
        if wide && (p.r.p - at) % 2 == 1 {
            p.r.u8();
        }
        let op = if wide { p.r.u16() } else { p.r.u8() as u16 };
        if op == 0xFF {
            break;
        }
        if op == 0x0C00 {
            let mut h = Reader::at(p.r.take(24), 0, true);
            if h.i16() == -2 {
                h.p = 12;
                let f = rect(&mut h);
                if f.width() > 0.0 && f.height() > 0.0 {
                    source = f;
                }
            }
            continue;
        }
        p.op(op, wide);
    }
    let m = Matrix::translate(-source.x0, -source.y0).concat(&Matrix::scale(frame.width() / source.width(), frame.height() / source.height()));
    let items = p.out.finish();
    Some((frame.width(), frame.height(), vec![Draw::Group { m, clip: Some(source), items: items.into() }]))
}

fn rect(r: &mut Reader) -> Rect {
    let (t, l, b, rt) = (r.i16() as f32, r.i16() as f32, r.i16() as f32, r.i16() as f32);
    Rect::new(l, t, rt, b)
}

fn point(r: &mut Reader) -> (f32, f32) {
    let v = r.i16() as f32;
    (r.i16() as f32, v)
}

fn rgb(r: &mut Reader) -> [u8; 3] {
    [0; 3].map(|_: u8| (r.u16() >> 8) as u8)
}

/// Rows packed by runs of bytes or of words.
fn unpack(s: &[u8], row: usize, words: bool) -> Vec<u8> {
    let mut out = Vec::with_capacity(row);
    let n = if words { 2 } else { 1 };
    let mut p = 0;
    while p < s.len() && out.len() < row {
        let c = s[p] as i8;
        p += 1;
        if c >= 0 {
            let k = (c as usize + 1) * n;
            out.extend_from_slice(&s[p.min(s.len())..(p + k).min(s.len())]);
            p += k;
        } else if c != -128 {
            let v = s.get(p..p + n).unwrap_or(&[0, 0][..n]);
            (0..1 - c as isize).for_each(|_| out.extend_from_slice(v));
            p += n;
        }
    }
    out.resize(row, 0);
    out
}

impl<'a> Player<'a> {
    fn ink(&self, i: Ink) -> [u8; 3] {
        match i {
            Ink::Color(c) => c,
            Ink::Share(k) => std::array::from_fn(|c| (self.back[c] as f32 + (self.fore[c] as f32 - self.back[c] as f32) * k + 0.5) as u8),
        }
    }

    fn data(&mut self, n: usize) -> Reader<'a> {
        Reader::new(self.r.take(n), true)
    }

    /// A polygon or region with its length before it.
    fn sized(&mut self) -> Reader<'a> {
        let n = self.r.u16() as usize;
        self.data(n.saturating_sub(2))
    }

    fn read_poly(&mut self) {
        let mut d = self.sized();
        rect(&mut d);
        let pts: Vec<(f32, f32)> = (0..d.left() / 4).map(|_| point(&mut d)).collect();
        self.poly = polygon(&pts, false);
    }

    /// A region as rectangles: rows of points at which it starts and ends.
    fn read_region(&mut self) -> Path {
        let mut d = self.sized();
        let b = rect(&mut d);
        let mut p = Path::new();
        if d.left() < 4 {
            p.rect(b.x0, b.y0, b.width(), b.height());
            return p;
        }
        let (mut edges, mut y): (Vec<i16>, i16) = (Vec::new(), 0);
        loop {
            let next = d.i16();
            if next == 0x7FFF || d.left() == 0 {
                break;
            }
            for e in edges.chunks_exact(2) {
                p.rect(e[0] as f32, y as f32, (e[1] - e[0]) as f32, (next - y) as f32);
            }
            y = next;
            loop {
                let x = d.i16();
                if x == 0x7FFF || d.left() == 0 {
                    break;
                }
                match edges.binary_search(&x) {
                    Ok(i) => drop(edges.remove(i)),
                    Err(i) => edges.insert(i, x),
                }
            }
        }
        p
    }

    /// Frames, paints, erases, inverts or fills a shape: the last three
    /// bits of the opcode say which.
    fn shape(&mut self, verb: u16, p: Path, even_odd: bool) {
        match verb & 7 {
            0 => {
                let pen = Pen::new(self.ink(self.pen_pat), self.size.0.max(self.size.1).max(0.0));
                if pen.width > 0.0 {
                    // The pen hangs below and to the right of its point.
                    let half = Matrix::translate(self.size.0 / 2.0, self.size.1 / 2.0);
                    self.out.path(p.transformed(&half), even_odd, None, Some(pen));
                }
            }
            v @ (1 | 2 | 4) => {
                let c = self.ink([self.pen_pat, self.back_pat, self.back_pat, self.fill_pat][if v == 4 { 3 } else { v as usize - 1 }]);
                self.out.path(p, even_odd, Some(Fill::Solid(c, 1.0)), None);
            }
            _ => {}
        }
    }

    fn line(&mut self, to: (f32, f32)) {
        let p = polygon(&[self.pen, to], false);
        self.pen = to;
        if self.size.0.max(self.size.1) > 0.0 {
            self.shape(0, p, false);
        }
    }

    fn text(&mut self, n: usize) {
        let b = self.r.take(n);
        let mut l = self.font.clone();
        l.family = self.names.get(&self.font_id).cloned().unwrap_or_else(|| {
            match self.font_id {
                2 | 20 => "Times",
                4 | 22 => "Courier",
                23 => "Symbol",
                _ => "Helvetica",
            }
            .into()
        });
        l.color = self.fore;
        let t = codepage::decode(10000, b);
        let (x, y) = self.text_at;
        self.out.text(&t, x, y, &l, &[], &Matrix::IDENTITY);
    }

    fn op(&mut self, op: u16, wide: bool) {
        match op {
            0x01 => {
                let p = self.read_region();
                while self.out.depth() > 0 {
                    self.out.unclip();
                }
                self.out.clip(p, true);
            }
            0x02 => self.back_pat = share(self.r.take(8)),
            0x03 => self.font_id = self.r.u16(),
            0x04 => {
                let f = self.r.u8();
                (self.font.bold, self.font.italic, self.font.underline) = (f & 1 != 0, f & 2 != 0, f & 4 != 0);
            }
            0x05 => drop(self.r.u16()),
            0x06 => self.space = self.r.i32() as f32 / 65536.0,
            0x07 => {
                let (h, v) = point(&mut self.r);
                self.size = (h, v);
            }
            0x08 => self.mode = self.r.u16(),
            0x09 => self.pen_pat = share(self.r.take(8)),
            0x0A => self.fill_pat = share(self.r.take(8)),
            0x0B => self.oval = point(&mut self.r),
            0x0C => {
                let (dh, dv) = (self.r.i16() as f32, self.r.i16() as f32);
                self.origin = (self.origin.0 + dh, self.origin.1 + dv);
            }
            0x0D => self.font.size = self.r.u16().max(1) as f32,
            0x0E | 0x0F => {
                let c = match self.r.u32() {
                    30 => [255; 3],
                    205 => [221, 8, 6],
                    341 => [0, 128, 17],
                    409 => [0, 0, 212],
                    273 => [2, 171, 234],
                    137 => [242, 8, 132],
                    69 => [252, 243, 5],
                    _ => [0; 3],
                };
                *(if op == 0x0E { &mut self.fore } else { &mut self.back }) = c;
            }
            0x10 => drop(self.r.take(8)),
            0x11 => drop(self.r.take(1)),
            0x12..=0x14 => {
                let i = self.pixel_pattern();
                *[&mut self.back_pat, &mut self.pen_pat, &mut self.fill_pat][op as usize - 0x12] = i;
            }
            0x15 | 0x16 => drop(self.r.u16()),
            0x1A => self.fore = rgb(&mut self.r),
            0x1B => self.back = rgb(&mut self.r),
            0x1D | 0x1F => drop(self.r.take(6)),
            0x20 => {
                self.pen = point(&mut self.r);
                let to = point(&mut self.r);
                self.line(to);
            }
            0x21 => {
                let to = point(&mut self.r);
                self.line(to);
            }
            0x22 | 0x23 => {
                if op == 0x22 {
                    self.pen = point(&mut self.r);
                }
                let (dh, dv) = (self.r.u8() as i8 as f32, self.r.u8() as i8 as f32);
                self.line((self.pen.0 + dh, self.pen.1 + dv));
            }
            0x28..=0x2B => {
                if op == 0x28 {
                    self.text_at = point(&mut self.r);
                }
                if op & 1 == 1 {
                    self.text_at.0 += self.r.u8() as f32;
                }
                if op >= 0x2A {
                    self.text_at.1 += self.r.u8() as f32;
                }
                let n = self.r.u8() as usize;
                self.text(n);
            }
            0x2C => {
                let n = self.r.u16() as usize;
                let mut d = self.data(n);
                let id = d.u16();
                let n = d.u8() as usize;
                let name = codepage::decode(10000, d.take(n));
                self.names.insert(id, name);
                self.font_id = id;
            }
            0x24..=0x27 | 0x2D..=0x2F | 0x92..=0x97 | 0x9C..=0x9F | 0xA2..=0xAF => {
                let n = self.r.u16() as usize;
                self.r.take(n);
            }
            0x30..=0x37 | 0x38..=0x3F | 0x40..=0x47 | 0x48..=0x4F | 0x50..=0x57 | 0x58..=0x5F => {
                if op & 8 == 0 {
                    self.rect = rect(&mut self.r);
                }
                let b = self.rect;
                let mut p = Path::new();
                // The pen draws a frame within the rectangle.
                let b = if op & 7 == 0 { Rect::new(b.x0, b.y0, b.x1 - self.size.0, b.y1 - self.size.1) } else { b };
                match op >> 4 {
                    3 => p.rect(b.x0, b.y0, b.width(), b.height()),
                    4 => round_rect(&mut p, b, self.oval.0 / 2.0, self.oval.1 / 2.0),
                    _ => ellipse(&mut p, (b.x0 + b.x1) / 2.0, (b.y0 + b.y1) / 2.0, b.width() / 2.0, b.height() / 2.0),
                }
                self.shape(op, p, false);
            }
            0x60..=0x6F => {
                if op & 8 == 0 {
                    self.rect = rect(&mut self.r);
                }
                let (a, n) = (self.r.i16() as f32, self.r.i16() as f32);
                let b = self.rect;
                // Degrees clockwise from twelve o'clock.
                let mut p = Path::new();
                arc(&mut p, [(b.x0 + b.x1) / 2.0, (b.y0 + b.y1) / 2.0, b.width() / 2.0, b.height() / 2.0], (a - 90.0).to_radians(), n.to_radians(), if op & 7 == 0 { 0 } else { 2 });
                self.shape(op, p, false);
            }
            0x70..=0x7F => {
                if op & 8 == 0 {
                    self.read_poly();
                }
                self.shape(op, self.poly.clone(), true);
            }
            0x80..=0x8F => {
                if op & 8 == 0 {
                    self.region = self.read_region();
                }
                self.shape(op, self.region.clone(), false);
            }
            0x90 | 0x91 | 0x98..=0x9B => self.bits(op),
            0xA0 => drop(self.r.u16()),
            0xA1 => {
                self.r.u16();
                let n = self.r.u16() as usize;
                self.r.take(n);
            }
            0xD0..=0xFE => {
                let n = self.r.u32() as usize;
                self.r.take(n);
            }
            0x100..=0x1FF => drop(self.r.take(2)),
            0x200..=0x7FFF if wide => drop(self.r.take((op as usize >> 8) * 2)),
            0x8200 | 0x8201 => {
                let n = self.r.u32() as usize;
                let d = self.r.take(n);
                self.quicktime(d);
            }
            0x8100..=0xFFFF => {
                let n = self.r.u32() as usize;
                self.r.take(n);
            }
            _ => {}
        }
    }

    /// A picture that QuickTime compressed, when it is a kind of file.
    fn quicktime(&mut self, d: &[u8]) {
        let mut h = Reader::at(d, 2, true);
        let m: Vec<f32> = (0..9).map(|_| h.i32() as f32).collect();
        let (tx, ty) = (m[6] / 65536.0, m[7] / 65536.0);
        let at = [&b"\xFF\xD8\xFF"[..], b"\x89PNG", b"II*\0", b"MM\0*"].iter().find_map(|s| d.windows(s.len()).position(|w| w == *s));
        let Some(i) = at.and_then(|p| crate::formats::image_doc::decode_image_file(&d[p..])) else { return };
        let (w, h) = (i.w as f32 * m[0] / 65536.0, i.h as f32 * m[4] / 65536.0);
        let (w, h) = if w > 0.0 && h > 0.0 { (w, h) } else { (i.w as f32, i.h as f32) };
        self.out.image(i, Matrix::new(w, 0.0, 0.0, h, tx, ty));
    }

    fn pixel_pattern(&mut self) -> Ink {
        let kind = self.r.u16();
        let old = share(self.r.take(8));
        if kind == 2 {
            return Ink::Color(rgb(&mut self.r));
        }
        // A picture as a pattern stands in by its mean colour.
        let row = self.r.u16() & 0x7FFF;
        let Some((i, _)) = self.pixmap(row as usize, true, true) else { return old };
        let n = (i.w * i.h).max(1) as u64;
        let sum = i.data.chunks_exact(3).fold([0u64; 3], |s, p| [s[0] + p[0] as u64, s[1] + p[1] as u64, s[2] + p[2] as u64]);
        Ink::Color(sum.map(|v| (v / n) as u8))
    }

    fn bits(&mut self, op: u16) {
        let direct = op >= 0x9A;
        if direct {
            self.r.u32();
        }
        let row = self.r.u16();
        let color = direct || row & 0x8000 != 0;
        let packed = op >= 0x98;
        let Some((i, bounds)) = self.header_and_rows((row & 0x7FFF) as usize, color, direct, packed, op) else { return };
        let (from, to, region) = i.1;
        let i = i.0;
        let place = Matrix::new(to.width(), 0.0, 0.0, to.height(), to.x0, to.y0);
        let whole = Matrix::new(i.w as f32 / from.width().max(1.0), 0.0, 0.0, i.h as f32 / from.height().max(1.0), (bounds.x0 - from.x0) / from.width().max(1.0), (bounds.y0 - from.y0) / from.height().max(1.0)).concat(&place);
        let cut = region.or_else(|| {
            (from.width() < i.w as f32 || from.height() < i.h as f32).then(|| {
                let mut p = Path::new();
                p.rect(to.x0, to.y0, to.width(), to.height());
                p
            })
        });
        match cut {
            Some(p) => {
                self.out.clip(p, true);
                self.out.image(i, whole);
                self.out.unclip();
            }
            None => self.out.image(i, whole),
        }
    }

    #[allow(clippy::type_complexity)]
    fn header_and_rows(&mut self, row: usize, color: bool, direct: bool, packed: bool, op: u16) -> Option<((Image, (Rect, Rect, Option<Path>)), Rect)> {
        let h = self.pix_head(row, color, direct)?;
        let from = rect(&mut self.r);
        let to = rect(&mut self.r);
        let mode = self.r.u16();
        let region = (op & 1 == 1).then(|| self.read_region());
        let mut i = self.pix_rows(&h, packed)?;
        // White is left out by the modes that only add.
        if mode == 1 || mode == 36 {
            let px = i.data.chunks_exact(3).flat_map(|p| [p[0], p[1], p[2], if p == [255, 255, 255] { 0 } else { 255 }]).collect();
            i = image_from_pixels(i.w, i.h, 4, px);
        }
        Some(((i, (from, to, region)), h.bounds))
    }

    /// A pixel map whose rows follow its header at once (in patterns).
    fn pixmap(&mut self, row: usize, color: bool, packed: bool) -> Option<(Image, Rect)> {
        let h = self.pix_head(row, color, false)?;
        Some((self.pix_rows(&h, packed)?, h.bounds))
    }

    fn pix_head(&mut self, row: usize, color: bool, direct: bool) -> Option<PixMap> {
        let bounds = rect(&mut self.r);
        let (w, h) = (bounds.width(), bounds.height());
        if !(1.0..=32767.0).contains(&w) || !(1.0..=32767.0).contains(&h) || w * h > 1e8 {
            return None;
        }
        let mut m = PixMap { bounds, row, depth: 1, pack: 0, comps: 1, map: vec![self.back, self.fore] };
        if color {
            self.r.u16();
            m.pack = self.r.u16();
            self.r.take(12);
            self.r.u16();
            m.depth = self.r.u16() as usize;
            m.comps = self.r.u16() as usize;
            self.r.take(14);
            if !direct {
                self.r.take(4);
                let flags = self.r.u16();
                let n = self.r.u16() as usize + 1;
                m.map = vec![[0; 3]; n.max(256)];
                for i in 0..n.min(self.r.left() / 8) {
                    let v = self.r.u16() as usize;
                    let c = rgb(&mut self.r);
                    let k = if flags & 0x8000 != 0 { i } else { v };
                    if let Some(s) = m.map.get_mut(k) {
                        *s = c;
                    }
                }
            }
        }
        matches!(m.depth, 1 | 2 | 4 | 8 | 16 | 32).then_some(m)
    }

    fn pix_rows(&mut self, m: &PixMap, packed: bool) -> Option<Image> {
        let (w, h) = (m.bounds.width() as usize, m.bounds.height() as usize);
        let mut out = Vec::with_capacity(w * h * 3);
        let planar = m.depth == 32 && packed && m.pack != 1 && m.pack != 2 && m.row >= 8;
        // Without the padding byte in front of each pixel.
        let row = if m.depth == 32 && m.pack == 2 { w * 3 } else { m.row };
        for _ in 0..h {
            let raw = if m.row < 8 || !packed || (m.pack == 1 || m.pack == 2) && m.depth > 8 {
                self.r.take(row).to_vec()
            } else {
                let n = if m.row > 250 { self.r.u16() as usize } else { self.r.u8() as usize };
                let s = self.r.take(n);
                unpack(s, if planar { w * m.comps.clamp(3, 4) } else { row }, m.depth == 16)
            };
            let at = |i: usize| raw.get(i).copied().unwrap_or(0);
            for x in 0..w {
                out.extend_from_slice(&match m.depth {
                    32 if planar => {
                        let k = (m.comps.clamp(3, 4) - 3) * w;
                        [at(k + x), at(k + w + x), at(k + 2 * w + x)]
                    }
                    32 if m.pack == 2 => [at(x * 3), at(x * 3 + 1), at(x * 3 + 2)],
                    32 => [at(x * 4 + 1), at(x * 4 + 2), at(x * 4 + 3)],
                    16 => {
                        let v = (at(x * 2) as u32) << 8 | at(x * 2 + 1) as u32;
                        [10, 5, 0].map(|s| ((v >> s & 31) * 255 / 31) as u8)
                    }
                    d => {
                        let v = at(x * d / 8) >> (8 - d - x * d % 8) & (0xFFu16 >> (8 - d)) as u8;
                        m.map.get(v as usize).copied().unwrap_or([0; 3])
                    }
                });
            }
        }
        Some(image_from_pixels(w as u32, h as u32, 3, out))
    }
}

struct PixMap {
    bounds: Rect,
    row: usize,
    depth: usize,
    pack: u16,
    comps: usize,
    map: Vec<[u8; 3]>,
}
