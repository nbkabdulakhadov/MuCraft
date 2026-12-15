//! Windows metafiles (MS-WMF, MS-EMF): the records are played on a model of
//! the drawing context and become a list of drawings. Formulas and drawings
//! in Office documents are often kept in them.

use super::draw::{Draw, Fill, Pen};
use super::fonts::{symbol_char, Fonts};
use super::text::{CharStyle, Frag};
use crate::geom::{Matrix, Rect};
use crate::raster::path::Path;
use crate::raster::stroke::LineCap;
use std::collections::HashMap;
use std::sync::Arc;

const MAX_ITEMS: usize = 200_000;

#[derive(Clone, Copy)]
struct Bytes<'a>(&'a [u8]);

impl Bytes<'_> {
    fn u16(&self, o: usize) -> u16 {
        self.0.get(o..o + 2).map_or(0, |b| u16::from_le_bytes([b[0], b[1]]))
    }
    fn i16(&self, o: usize) -> f32 {
        self.u16(o) as i16 as f32
    }
    fn u32(&self, o: usize) -> u32 {
        self.0.get(o..o + 4).map_or(0, |b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }
    fn i32(&self, o: usize) -> f32 {
        self.u32(o) as i32 as f32
    }
    fn f32(&self, o: usize) -> f32 {
        let v = f32::from_bits(self.u32(o));
        if v.is_finite() { v } else { 0.0 }
    }
    fn from(&self, o: usize) -> &[u8] {
        self.0.get(o..).unwrap_or(&[])
    }
    fn color(&self, o: usize) -> [u8; 3] {
        let v = self.u32(o);
        [v as u8, (v >> 8) as u8, (v >> 16) as u8]
    }
}

#[derive(Clone, Debug)]
struct Font {
    height: f32,
    angle: f32,
    bold: bool,
    italic: bool,
    underline: bool,
    strike: bool,
    charset: u8,
    family: String,
}

#[derive(Clone)]
enum Object {
    Pen(Option<Pen>),
    Brush(Option<[u8; 3]>),
    Font(Font),
    Other,
}

#[derive(Clone)]
struct State {
    /// World transform, window and viewport.
    world: Matrix,
    window: [f32; 4],
    viewport: [f32; 4],
    mode: u32,
    pen: Option<Pen>,
    brush: Option<[u8; 3]>,
    font: Font,
    text: [u8; 3],
    back: [u8; 3],
    opaque: bool,
    align: u32,
    winding: bool,
    pos: (f32, f32),
    clip: Option<Rect>,
}

struct Player<'a> {
    fonts: &'a Fonts,
    s: State,
    saved: Vec<State>,
    objects: HashMap<u32, Object>,
    /// Device units to the picture's points.
    out: Matrix,
    items: Vec<Draw>,
    /// Open path bracket, in the picture's space.
    path: Option<Path>,
    done: Option<Path>,
}

/// The size in points and drawings of a metafile; `None` for other data.
pub fn parse(d: &[u8], fonts: &Fonts) -> Option<(f32, f32, Vec<Draw>)> {
    let b = Bytes(d);
    if b.u32(0) == 1 && b.u32(40) == 0x464D_4520 {
        return emf(b, fonts);
    }
    let placeable = b.u32(0) == 0x9AC6_CDD7;
    let head = if placeable { 22 } else { 0 };
    if !matches!(b.u16(head), 1 | 2) || b.u16(head + 2) != 9 || d.len() < head + 18 {
        return None;
    }
    wmf(b, placeable, head, fonts)
}

impl Player<'_> {
    fn new(fonts: &Fonts) -> Player<'_> {
        let font = Font { height: -12.0, angle: 0.0, bold: false, italic: false, underline: false, strike: false, charset: 0, family: "Arial".into() };
        Player {
            fonts,
            s: State {
                world: Matrix::IDENTITY,
                window: [0.0, 0.0, 1.0, 1.0],
                viewport: [0.0, 0.0, 1.0, 1.0],
                mode: 8,
                pen: Some(Pen::new([0; 3], 0.0)),
                brush: Some([255; 3]),
                font,
                text: [0; 3],
                back: [255; 3],
                opaque: true,
                align: 0,
                winding: false,
                pos: (0.0, 0.0),
                clip: None,
            },
            saved: Vec::new(),
            objects: HashMap::new(),
            out: Matrix::IDENTITY,
            items: Vec::new(),
            path: None,
            done: None,
        }
    }

    /// Logical units to the picture's points.
    fn map(&self) -> Matrix {
        let [ox, oy, w, h] = self.s.window;
        let [vx, vy, vw, vh] = self.s.viewport;
        let k = |a: f32, b: f32| if b == 0.0 { 1.0 } else { a / b };
        let (mut sx, mut sy) = (k(vw, w), k(vh, h));
        if self.s.mode == 7 {
            // Isotropic: the smaller scale both ways.
            let m = sx.abs().min(sy.abs());
            (sx, sy) = (m.copysign(sx), m.copysign(sy));
        }
        let page = Matrix::new(sx, 0.0, 0.0, sy, vx - ox * sx, vy - oy * sy);
        self.s.world.concat(&page).concat(&self.out)
    }

    fn push(&mut self, d: Draw) {
        if self.items.len() >= MAX_ITEMS {
            return;
        }
        match self.s.clip {
            Some(c) => match self.items.last_mut() {
                // Drawings under the same clip share one group.
                Some(Draw::Group { clip: Some(k), items, m }) if *k == c && *m == Matrix::IDENTITY => Arc::make_mut(items).push(d),
                _ => self.items.push(Draw::Group { m: Matrix::IDENTITY, clip: Some(c), items: Arc::new(vec![d]) }),
            },
            None => self.items.push(d),
        }
    }

    fn pen(&self) -> Option<Pen> {
        let m = self.map();
        let k = ((m.a.abs() + m.b.abs() + m.c.abs() + m.d.abs()) / 2.0).abs();
        self.s.pen.clone().map(|p| Pen { width: (p.width * k).max(0.4), ..p })
    }

    /// Draws a path in the picture's space, or adds it to the open bracket.
    fn shape(&mut self, p: Path, filled: bool, stroked: bool) {
        if let Some(b) = &mut self.path {
            b.append(&p);
            return;
        }
        let fill = if filled { self.s.brush.map(|c| Fill::Solid(c, 1.0)) } else { None };
        let pen = if stroked { self.pen() } else { None };
        if (fill.is_some() || pen.is_some()) && !p.is_empty() {
            self.push(Draw::Path { path: Arc::new(p), even_odd: !self.s.winding, fill, pen, m: Matrix::IDENTITY });
        }
    }

    fn poly(&mut self, pts: &[(f32, f32)], close: bool) -> Path {
        let m = self.map();
        let mut p = Path::new();
        for (i, &(x, y)) in pts.iter().enumerate() {
            let (x, y) = m.transform_xy(x, y);
            if i == 0 { p.move_to(x, y) } else { p.line_to(x, y) }
        }
        if close && !pts.is_empty() {
            p.close();
        }
        p
    }

    fn bezier(&mut self, pts: &[(f32, f32)]) -> Path {
        let m = self.map();
        let q: Vec<(f32, f32)> = pts.iter().map(|&(x, y)| m.transform_xy(x, y)).collect();
        let mut p = Path::new();
        if let Some(&(x, y)) = q.first() {
            p.move_to(x, y);
            for c in q[1..].chunks_exact(3) {
                p.curve_to(c[0].0, c[0].1, c[1].0, c[1].1, c[2].0, c[2].1);
            }
        }
        p
    }

    fn rect_path(&mut self, l: f32, t: f32, r: f32, b: f32) -> Path {
        self.poly(&[(l, t), (r, t), (r, b), (l, b)], true)
    }

    /// Ellipse, or part of it between two rays: `kind` 0 arc, 1 chord, 2 pie.
    fn arc(&mut self, b: [f32; 4], rays: Option<([f32; 4], u8)>) {
        let m = self.map();
        let (cx, cy) = ((b[0] + b[2]) / 2.0, (b[1] + b[3]) / 2.0);
        let (rx, ry) = ((b[2] - b[0]).abs() / 2.0, (b[3] - b[1]).abs() / 2.0);
        let mut p = Path::new();
        let Some((r, kind)) = rays else {
            super::draw::ellipse(&mut p, cx, cy, rx, ry);
            p.transform(&m);
            return self.shape(p, true, true);
        };
        let param = |x: f32, y: f32| ((y - cy) * rx).atan2((x - cx) * ry);
        // Counterclockwise on the screen, from the first ray to the second.
        let a0 = param(r[0], r[1]);
        let mut sweep = param(r[2], r[3]) - a0;
        if sweep >= 0.0 {
            sweep -= std::f32::consts::TAU;
        }
        let n = (sweep.abs() / 0.8).ceil().max(1.0) as usize;
        let d = sweep / n as f32;
        let k = 4.0 / 3.0 * (d / 4.0).tan();
        let at = |x: f32, y: f32| (cx + rx * x, cy + ry * y);
        let (x, y) = at(a0.cos(), a0.sin());
        p.move_to(x, y);
        for i in 0..n {
            let (s0, c0) = (a0 + d * i as f32).sin_cos();
            let (s1, c1) = (a0 + d * (i + 1) as f32).sin_cos();
            let (a, b, c) = (at(c0 - k * s0, s0 + k * c0), at(c1 + k * s1, s1 - k * c1), at(c1, s1));
            p.curve_to(a.0, a.1, b.0, b.1, c.0, c.1);
        }
        if kind == 2 {
            p.line_to(cx, cy);
        }
        if kind > 0 {
            p.close();
        }
        p.transform(&m);
        self.shape(p, kind > 0, true);
    }

    fn round_rect(&mut self, b: [f32; 4], ew: f32, eh: f32) {
        let m = self.map();
        let (w, h) = (b[2] - b[0], b[3] - b[1]);
        let r = (ew.abs() / 2.0).min(w.abs() / 2.0);
        let ry = (eh.abs() / 2.0).min(h.abs() / 2.0);
        let (x0, y0, x1, y1) = (b[0].min(b[2]), b[1].min(b[3]), b[0].max(b[2]), b[1].max(b[3]));
        let (kx, ky) = (r * 0.4477, ry * 0.4477);
        let mut p = Path::new();
        p.move_to(x0 + r, y0);
        p.line_to(x1 - r, y0);
        p.curve_to(x1 - kx, y0, x1, y0 + ky, x1, y0 + ry);
        p.line_to(x1, y1 - ry);
        p.curve_to(x1, y1 - ky, x1 - kx, y1, x1 - r, y1);
        p.line_to(x0 + r, y1);
        p.curve_to(x0 + kx, y1, x0, y1 - ky, x0, y1 - ry);
        p.line_to(x0, y0 + ry);
        p.curve_to(x0, y0 + ky, x0 + kx, y0, x0 + r, y0);
        p.close();
        p.transform(&m);
        self.shape(p, true, true);
    }

    fn line_to(&mut self, x: f32, y: f32) {
        let from = self.s.pos;
        self.s.pos = (x, y);
        if self.path.is_some() {
            let (px, py) = self.map().transform_xy(x, y);
            let (fx, fy) = self.map().transform_xy(from.0, from.1);
            let p = self.path.as_mut().unwrap();
            if p.current_point().is_none_or(|c| (c.x - fx).abs() + (c.y - fy).abs() > 1e-3) {
                p.move_to(fx, fy);
            }
            p.line_to(px, py);
            return;
        }
        let p = self.poly(&[from, (x, y)], false);
        self.shape(p, false, true);
    }

    fn intersect_clip(&mut self, l: f32, t: f32, r: f32, b: f32) {
        let c = self.map().transform_rect(&Rect::from_corners(l, t, r, b));
        self.s.clip = Some(self.s.clip.map_or(c, |k| {
            let r = k.intersect(&c);
            if r.is_empty() { Rect::new(0.0, 0.0, 0.0, 0.0) } else { r }
        }));
    }

    fn select(&mut self, o: Object) {
        match o {
            Object::Pen(p) => self.s.pen = p,
            Object::Brush(b) => self.s.brush = b,
            Object::Font(f) => self.s.font = f,
            Object::Other => {}
        }
    }

    fn save(&mut self) {
        if self.saved.len() < 1024 {
            self.saved.push(self.s.clone());
        }
    }

    fn restore(&mut self, n: i32) {
        let keep = if n < 0 { self.saved.len() as i32 + n } else { n - 1 };
        if keep >= 0 && (keep as usize) < self.saved.len() {
            self.saved.truncate(keep as usize + 1);
            self.s = self.saved.pop().unwrap();
        }
    }

    /// Text at a reference point; `dx` are the characters' advances in
    /// logical units (empty: the font's).
    fn text(&mut self, x: f32, y: f32, chars: &[char], dx: &[f32], box_: Option<[f32; 4]>, opaque_box: bool) {
        if let (Some(b), true) = (box_, opaque_box) {
            let p = self.rect_path(b[0], b[1], b[2], b[3]);
            let c = self.s.back;
            self.push(Draw::Path { path: Arc::new(p), even_odd: false, fill: Some(Fill::Solid(c, 1.0)), pen: None, m: Matrix::IDENTITY });
        }
        if chars.is_empty() {
            return;
        }
        let f = self.s.font.clone();
        let face = self.fonts.face(&f.family, f.bold, f.italic);
        let em = if f.height < 0.0 { -f.height } else if f.height > 0.0 { f.height / (face.ascent + face.descent) } else { 12.0 };
        let (x, y) = if self.s.align & 1 != 0 { self.s.pos } else { (x, y) };
        let mut st = CharStyle::plain(self.fonts, &f.family, em);
        (st.face, st.color) = (face.clone(), self.s.text);
        let st = Arc::new(st);
        // Runs of one font, at their offsets.
        let mut frags: Vec<Frag> = Vec::new();
        let mut pen = 0f32;
        for (i, &c) in chars.iter().enumerate() {
            let shown = symbol_char(&f.family, c).unwrap_or(match c as u32 {
                v @ 0xF020..=0xF0FF => char::from_u32(v - 0xF000).unwrap_or(c),
                _ => c,
            });
            let g = self.fonts.glyph(&face, shown, true);
            let adv = dx.get(i).copied().unwrap_or_else(|| g.as_ref().map_or(0.5, |g| g.2) * em);
            if let Some((gf, gid, w)) = g {
                if frags.last().is_none_or(|f: &Frag| !Arc::ptr_eq(&f.face, &gf)) {
                    frags.push(Frag { x: pen, width: 0.0, face: gf, style: st.clone(), size: em, glyphs: Vec::new(), text: String::new() });
                }
                let fr = frags.last_mut().unwrap();
                fr.glyphs.push((gid, pen - fr.x, shown));
                fr.text.push(shown);
                fr.width = pen + w * em - fr.x;
            }
            pen += adv;
        }
        let left = match self.s.align & 6 {
            6 => -pen / 2.0,
            2 => -pen,
            _ => 0.0,
        };
        let down = match self.s.align & 24 {
            24 => 0.0,
            8 => -face.descent * em,
            _ => face.ascent * em,
        };
        // Upright whatever way the axes run.
        let m = self.map();
        let (sx, sy) = ((m.a.hypot(m.b)).max(1e-6), (m.c.hypot(m.d)).max(1e-6));
        let turn = -f.angle / 10.0 + m.b.atan2(m.a).to_degrees() * if m.a < 0.0 && m.b == 0.0 { 0.0 } else { 1.0 };
        let (px, py) = m.transform_xy(x, y);
        let at = Matrix::translate(left, down).concat(&Matrix::scale(sx, sy)).concat(&Matrix::rotate(turn)).concat(&Matrix::translate(px, py));
        let mut items: Vec<Draw> = Vec::new();
        if self.s.opaque && box_.is_none() && self.s.back != [255; 3] {
            items.push(Draw::Rect { r: Rect::new(0.0, -face.ascent * em, pen, face.descent * em), color: self.s.back, alpha: 1.0 });
        }
        let t = em * 0.05;
        for (on, y) in [(f.underline, em * 0.1), (f.strike, -em * 0.27)] {
            if on {
                items.push(Draw::Rect { r: Rect::new(0.0, y, pen, y + t), color: self.s.text, alpha: 1.0 });
            }
        }
        items.extend(frags.into_iter().map(|f| Draw::Text { x: f.x, y: 0.0, frag: Box::new(f) }));
        self.push(Draw::group(at, items));
        if self.s.align & 1 != 0 {
            self.s.pos.0 += pen;
        }
    }

    /// Draws a device-independent bitmap: its header with the colours, its
    /// bits, the part of it and where that goes.
    fn bitmap(&mut self, info: &[u8], bits: &[u8], src: [f32; 4], dst: [f32; 4]) {
        let mut f = b"BM".to_vec();
        let at = 14 + info.len() as u32;
        f.extend_from_slice(&(at + bits.len() as u32).to_le_bytes());
        f.extend_from_slice(&[0; 4]);
        f.extend_from_slice(&at.to_le_bytes());
        f.extend_from_slice(info);
        f.extend_from_slice(bits);
        let Some(i) = crate::formats::image_doc::decode_image_file(&f) else { return };
        let (iw, ih) = (i.w as f32, i.h as f32);
        let whole = src[2] == 0.0 || src[3] == 0.0;
        let [sx, sy, sw, sh] = if whole { [0.0, 0.0, iw, ih] } else { src };
        let i = Arc::new(i);
        let m = self.map();
        // Source pixels to the destination, then the unit square to pixels.
        let place = Matrix::new(dst[2] / sw, 0.0, 0.0, dst[3] / sh, dst[0] - sx * dst[2] / sw, dst[1] - sy * dst[3] / sh).concat(&m);
        let d = Draw::Image { img: i, m: Matrix::scale(iw, ih).concat(&place) };
        if sx == 0.0 && sy == 0.0 && sw >= iw && sh >= ih {
            return self.push(d);
        }
        let c = m.transform_rect(&Rect::from_corners(dst[0], dst[1], dst[0] + dst[2], dst[1] + dst[3]));
        self.push(Draw::Group { m: Matrix::IDENTITY, clip: Some(c), items: Arc::new(vec![d]) });
    }

    /// A rectangle painted with the brush by a raster operation.
    fn pat_blt(&mut self, rop: u32, x: f32, y: f32, w: f32, h: f32) {
        let c = match rop {
            0x0000_0042 => Some([0; 3]),
            0x00FF_0062 => Some([255; 3]),
            0x00F0_0021 => self.s.brush,
            _ => None,
        };
        if let Some(c) = c {
            let p = self.rect_path(x, y, x + w, y + h);
            self.push(Draw::Path { path: Arc::new(p), even_odd: false, fill: Some(Fill::Solid(c, 1.0)), pen: None, m: Matrix::IDENTITY });
        }
    }
}

fn pen(style: u32, width: f32, color: [u8; 3]) -> Option<Pen> {
    let mut p = Pen::new(color, width.abs());
    match style & 15 {
        1 => p.dash = vec![3.0, 1.0],
        2 => p.dash = vec![1.0, 1.0],
        3 => p.dash = vec![3.0, 1.0, 1.0, 1.0],
        4 => p.dash = vec![3.0, 1.0, 1.0, 1.0, 1.0, 1.0],
        5 => return None,
        _ => {}
    }
    p.cap = match style & 0xF00 {
        0x100 => LineCap::Square,
        0x200 => LineCap::Butt,
        _ if p.dash.is_empty() => LineCap::Round,
        _ => LineCap::Butt,
    };
    p.round = style & 0xF000 == 0;
    Some(p)
}

/// 8-bit text in the code page of a character set.
fn decode(b: &[u8], charset: u8) -> Vec<char> {
    b.iter()
        .map(|&c| {
            let v = match (charset, c) {
                (2, _) => 0xF000 + c as u32,
                (_, 0..=0x7F) => c as u32,
                (204, _) => cp1251(c),
                (161, 0xC1..=0xFE) => c as u32 + 0x2D0,
                _ => cp1252(c),
            };
            char::from_u32(v).unwrap_or('\u{FFFD}')
        })
        .collect()
}

fn cp1252(c: u8) -> u32 {
    const T: [u16; 32] = [
        0x20AC, 0x81, 0x201A, 0x192, 0x201E, 0x2026, 0x2020, 0x2021, 0x2C6, 0x2030, 0x160, 0x2039, 0x152, 0x8D, 0x17D, 0x8F, 0x90, 0x2018, 0x2019, 0x201C, 0x201D, 0x2022, 0x2013, 0x2014, 0x2DC, 0x2122,
        0x161, 0x203A, 0x153, 0x9D, 0x17E, 0x178,
    ];
    if (0x80..0xA0).contains(&c) { T[c as usize - 0x80] as u32 } else { c as u32 }
}

fn cp1251(c: u8) -> u32 {
    const T: [u16; 64] = [
        0x402, 0x403, 0x201A, 0x453, 0x201E, 0x2026, 0x2020, 0x2021, 0x20AC, 0x2030, 0x409, 0x2039, 0x40A, 0x40C, 0x40B, 0x40F, 0x452, 0x2018, 0x2019, 0x201C, 0x201D, 0x2022, 0x2013, 0x2014, 0x98, 0x2122,
        0x459, 0x203A, 0x45A, 0x45C, 0x45B, 0x45F, 0xA0, 0x40E, 0x45E, 0x408, 0xA4, 0x490, 0xA6, 0xA7, 0x401, 0xA9, 0x404, 0xAB, 0xAC, 0xAD, 0xAE, 0x407, 0xB0, 0xB1, 0x406, 0x456, 0x491, 0xB5, 0xB6,
        0xB7, 0x451, 0x2116, 0x454, 0xBB, 0x458, 0x405, 0x455, 0x457,
    ];
    match c {
        0xC0.. => c as u32 - 0xC0 + 0x410,
        0x80..=0xBF => T[c as usize - 0x80] as u32,
        _ => c as u32,
    }
}

fn wmf(b: Bytes, placeable: bool, head: usize, fonts: &Fonts) -> Option<(f32, f32, Vec<Draw>)> {
    let mut p = Player::new(fonts);
    let mut frame = None;
    if placeable {
        let (l, t, r, bt) = (b.i16(6), b.i16(8), b.i16(10), b.i16(12));
        let inch = (b.u16(14) as f32).max(1.0);
        if r != l && bt != t {
            frame = Some((l, t, r - l, bt - t, (r - l).abs() / inch * 72.0, (bt - t).abs() / inch * 72.0));
        }
    }
    // The size of the window is known from the first records at the latest.
    let mut at = head + 18;
    if frame.is_none() {
        let (mut org, mut ext, mut o) = ((0.0, 0.0), None, at);
        while o + 6 <= b.0.len() {
            let n = b.u32(o) as usize * 2;
            match b.u16(o + 4) {
                0x20B => org = (b.i16(o + 8), b.i16(o + 6)),
                0x20C => {
                    ext = Some((b.i16(o + 8), b.i16(o + 6)));
                    break;
                }
                _ => {}
            }
            if n < 6 {
                break;
            }
            o += n;
        }
        let (w, h) = ext.filter(|e| e.0 != 0.0 && e.1 != 0.0)?;
        // Units of a twentieth of a point are usual.
        frame = Some((org.0, org.1, w, h, w.abs() / 20.0, h.abs() / 20.0));
    }
    let (l, t, w, h, pw, ph) = frame?;
    p.s.window = [l, t, w, h];
    p.s.viewport = [0.0, 0.0, 1.0, 1.0];
    p.out = Matrix::scale(pw, ph);
    // Objects take the first free place.
    let create = |p: &mut Player, o: Object| {
        let i = (0..).find(|i| !p.objects.contains_key(i)).unwrap();
        p.objects.insert(i, o);
    };
    while at + 6 <= b.0.len() {
        let n = b.u32(at) as usize * 2;
        if n < 6 {
            break;
        }
        let r = Bytes(b.0.get(at + 6..(at + n).min(b.0.len())).unwrap_or(&[]));
        let f = b.u16(at + 4);
        at += n;
        let pts = |o: usize, n: usize| -> Vec<(f32, f32)> { (0..n.min(r.0.len() / 4)).map(|i| (r.i16(o + 4 * i), r.i16(o + 4 * i + 2))).collect() };
        let ltrb = |o: usize| [r.i16(o + 6), r.i16(o + 4), r.i16(o + 2), r.i16(o)];
        match f {
            0x000 => break,
            0x201 => p.s.back = r.color(0),
            0x102 => p.s.opaque = r.u16(0) == 2,
            0x103 => p.s.mode = r.u16(0) as u32,
            0x106 => p.s.winding = r.u16(0) == 2,
            0x209 => p.s.text = r.color(0),
            0x12E => p.s.align = r.u16(0) as u32,
            0x20B => (p.s.window[0], p.s.window[1]) = (r.i16(2), r.i16(0)),
            0x20C if r.i16(2) != 0.0 && r.i16(0) != 0.0 => (p.s.window[2], p.s.window[3]) = (r.i16(2), r.i16(0)),
            0x20F => {
                p.s.window[0] += r.i16(2);
                p.s.window[1] += r.i16(0);
            }
            0x410 => {
                // Scales: y denominator, y numerator, x denominator, x numerator.
                let k = |n: f32, d: f32| if d == 0.0 { 1.0 } else { n / d };
                p.s.window[3] *= k(r.i16(2), r.i16(0));
                p.s.window[2] *= k(r.i16(6), r.i16(4));
            }
            0x214 => p.s.pos = (r.i16(2), r.i16(0)),
            0x213 => p.line_to(r.i16(2), r.i16(0)),
            0x416 => {
                let [l, t, rr, bb] = ltrb(0);
                p.intersect_clip(l, t, rr, bb);
            }
            0x12C => p.s.clip = None,
            0x418 => p.arc(ltrb(0), None),
            0x817 | 0x81A | 0x830 => {
                let rays = [r.i16(6), r.i16(4), r.i16(2), r.i16(0)];
                p.arc(ltrb(8), Some((rays, match f {
                    0x817 => 0,
                    0x830 => 1,
                    _ => 2,
                })));
            }
            0x41B => {
                let [l, t, rr, bb] = ltrb(0);
                let q = p.rect_path(l, t, rr, bb);
                p.shape(q, true, true);
            }
            0x61C => p.round_rect(ltrb(4), r.i16(2), r.i16(0)),
            0x61D => p.pat_blt(r.u32(0), r.i16(10), r.i16(8), r.i16(6), r.i16(4)),
            0x324 | 0x325 => {
                let q = p.poly(&pts(2, r.u16(0) as usize), f == 0x324);
                p.shape(q, f == 0x324, true);
            }
            0x538 => {
                let n = r.u16(0) as usize;
                let mut o = 2 + 2 * n;
                let mut all = Path::new();
                for i in 0..n {
                    let k = r.u16(2 + 2 * i) as usize;
                    all.append(&p.poly(&pts(o, k), true));
                    o += 4 * k;
                }
                p.shape(all, true, true);
            }
            0x01E => p.save(),
            0x127 => p.restore(r.i16(0) as i32),
            0x12D => {
                if let Some(o) = p.objects.get(&(r.u16(0) as u32)).cloned() {
                    p.select(o);
                }
            }
            // What is selected stays selected.
            0x1F0 => {
                p.objects.remove(&(r.u16(0) as u32));
            }
            0x2FA => create(&mut p, Object::Pen(pen(r.u16(0) as u32, r.i16(2), r.color(6)))),
            0x2FC => create(&mut p, Object::Brush(if r.u16(0) == 1 { None } else { Some(r.color(2)) })),
            0x2FB => {
                let name = r.from(18);
                let name = &name[..name.iter().position(|&c| c == 0).unwrap_or(name.len())];
                let charset = r.0.get(13).copied().unwrap_or(0);
                let flag = |o: usize| r.0.get(o).is_some_and(|v| *v != 0);
                create(
                    &mut p,
                    Object::Font(Font {
                        height: r.i16(0),
                        angle: r.i16(4),
                        bold: r.i16(8) >= 600.0,
                        italic: flag(10),
                        underline: flag(11),
                        strike: flag(12),
                        charset,
                        family: decode(name, 0).into_iter().collect(),
                    }),
                );
            }
            // Pattern brushes, palettes, regions: they take a place.
            0x142 | 0x1F9 => create(&mut p, Object::Brush(Some([128; 3]))),
            0x0F7 | 0x6FF => create(&mut p, Object::Other),
            0x521 => {
                let n = r.u16(0) as usize;
                let s = r.0.get(2..2 + n).unwrap_or(&[]);
                let o = 2 + n + (n & 1);
                let c = decode(s, p.s.font.charset);
                p.text(r.i16(o + 2), r.i16(o), &c, &[], None, false);
            }
            0xA32 => {
                let (y, x, n, opts) = (r.i16(0), r.i16(2), r.u16(4) as usize, r.u16(6));
                let has_box = opts & 6 != 0;
                let o = if has_box { 16 } else { 8 };
                let bx = has_box.then(|| [r.i16(8), r.i16(10), r.i16(12), r.i16(14)]);
                let s = r.0.get(o..o + n).unwrap_or(&[]);
                let d = o + n + (n & 1);
                let dx: Vec<f32> = if r.0.len() >= d + 2 * n { (0..n).map(|i| r.i16(d + 2 * i)).collect() } else { Vec::new() };
                let c = decode(s, p.s.font.charset);
                p.text(x, y, &c, &dx, bx, opts & 2 != 0);
            }
            0x940 | 0xB41 | 0xF43 | 0xD33 => {
                // With a bitmap: raster operation, source, destination, DIB.
                let (o, src, dst) = match f {
                    0x940 if r.0.len() > 24 => (16, [r.i16(6), r.i16(4), r.i16(10), r.i16(8)], [r.i16(14), r.i16(12), r.i16(10), r.i16(8)]),
                    0xB41 if r.0.len() > 28 => (20, [r.i16(10), r.i16(8), r.i16(6), r.i16(4)], [r.i16(18), r.i16(16), r.i16(14), r.i16(12)]),
                    0xF43 => (22, [r.i16(12), r.i16(10), r.i16(8), r.i16(6)], [r.i16(20), r.i16(18), r.i16(16), r.i16(14)]),
                    0xD33 => (18, [r.i16(8), r.i16(6), r.i16(12), r.i16(10)], [r.i16(16), r.i16(14), r.i16(12), r.i16(10)]),
                    0x940 => {
                        p.pat_blt(r.u32(0), r.i16(16), r.i16(14), r.i16(12), r.i16(10));
                        continue;
                    }
                    _ => continue,
                };
                let dib = Bytes(r.from(o));
                let k = dib_header(dib);
                p.bitmap(dib.0.get(..k).unwrap_or(&[]), dib.from(k), src, dst);
            }
            _ => {}
        }
    }
    Some((pw, ph, p.items))
}

/// Size of a bitmap's header with its masks and colours.
fn dib_header(d: Bytes) -> usize {
    let size = d.u32(0) as usize;
    if size == 12 {
        let bpp = d.u16(10);
        return 12 + if bpp <= 8 { 3 << bpp } else { 0 };
    }
    let (bpp, comp, used) = (d.u16(14), d.u32(16), d.u32(32) as usize);
    let masks = if size == 40 && comp == 3 { 12 } else { 0 };
    let colors = if used > 0 { used.min(256) } else if bpp <= 8 { 1 << bpp } else { 0 };
    size.saturating_add(masks + 4 * colors)
}

fn emf(b: Bytes, fonts: &Fonts) -> Option<(f32, f32, Vec<Draw>)> {
    let mut p = Player::new(fonts);
    let frame = [b.i32(24), b.i32(28), b.i32(32), b.i32(36)];
    let (dw, dh, mw, mh) = (b.i32(72), b.i32(76), b.i32(80), b.i32(84));
    const PT: f32 = 72.0 / 2540.0;
    let (w, h) = ((frame[2] - frame[0]) * PT, (frame[3] - frame[1]) * PT);
    if !(w > 0.0 && h > 0.0 && dw > 0.0 && dh > 0.0 && mw > 0.0 && mh > 0.0) {
        return None;
    }
    // Device pixels to hundredths of a millimetre to points.
    let (kx, ky) = (mw * 100.0 / dw * PT, mh * 100.0 / dh * PT);
    p.out = Matrix::new(kx, 0.0, 0.0, ky, -frame[0] * PT, -frame[1] * PT);
    p.s.mode = 1;
    let mut at = 0usize;
    while at + 8 <= b.0.len() {
        let (kind, n) = (b.u32(at), b.u32(at + 4) as usize);
        if n < 8 {
            break;
        }
        let r = Bytes(b.0.get(at + 8..(at + n).min(b.0.len())).unwrap_or(&[]));
        let whole = Bytes(b.0.get(at..(at + n).min(b.0.len())).unwrap_or(&[]));
        at += n;
        emf_record(&mut p, kind, r, whole);
        if kind == 14 || p.items.len() >= MAX_ITEMS {
            break;
        }
    }
    Some((w, h, p.items))
}

fn emf_record(p: &mut Player, kind: u32, r: Bytes, whole: Bytes) {
    let points = |o: usize, n: usize, short: bool| -> Vec<(f32, f32)> {
        let n = n.min(r.0.len() / if short { 4 } else { 8 });
        (0..n).map(|i| if short { (r.i16(o + 4 * i), r.i16(o + 4 * i + 2)) } else { (r.i32(o + 8 * i), r.i32(o + 8 * i + 4)) }).collect()
    };
    let ltrb = |o: usize| [r.i32(o), r.i32(o + 4), r.i32(o + 8), r.i32(o + 12)];
    let anisotropic = matches!(p.s.mode, 7 | 8);
    match kind {
        2..=6 | 85..=89 => {
            let short = kind >= 85;
            let k = if short { kind - 83 } else { kind };
            let pts = points(20, r.u32(16) as usize, short);
            let from = p.s.pos;
            let with_pos: Vec<(f32, f32)> = std::iter::once(from).chain(pts.iter().copied()).collect();
            let path = match k {
                2 => p.bezier(&pts),
                3 => p.poly(&pts, true),
                4 => p.poly(&pts, false),
                5 => p.bezier(&with_pos),
                _ => p.poly(&with_pos, false),
            };
            if k >= 5 {
                p.s.pos = pts.last().copied().unwrap_or(from);
                if let Some(open) = &mut p.path {
                    // Goes on from the path's last point.
                    join(open, &path);
                    return;
                }
            }
            p.shape(path, k == 3, true);
        }
        7 | 8 | 90 | 91 => {
            let short = kind >= 90;
            let (n, filled) = (r.u32(16) as usize, matches!(kind, 8 | 91));
            let mut o = 24 + 4 * n;
            let mut all = Path::new();
            for i in 0..n.min(r.0.len() / 4) {
                let k = r.u32(24 + 4 * i) as usize;
                let pts = points(o, k, short);
                o += pts.len() * if short { 4 } else { 8 };
                all.append(&p.poly(&pts, filled));
            }
            p.shape(all, filled, true);
        }
        9 if anisotropic && r.i32(0) != 0.0 && r.i32(4) != 0.0 => (p.s.window[2], p.s.window[3]) = (r.i32(0), r.i32(4)),
        10 => (p.s.window[0], p.s.window[1]) = (r.i32(0), r.i32(4)),
        11 if anisotropic => {
            (p.s.viewport[2], p.s.viewport[3]) = (r.i32(0), r.i32(4));
        }
        12 => (p.s.viewport[0], p.s.viewport[1]) = (r.i32(0), r.i32(4)),
        17 => {
            p.s.mode = r.u32(0);
            // Fixed modes: units of a tenth or hundredth of a millimetre,
            // of an inch, or twips, with y up.
            let unit = match p.s.mode {
                2 => 0.1 / 25.4,
                3 => 0.01 / 25.4,
                4 => 0.01,
                5 => 0.001,
                6 => 1.0 / 1440.0,
                _ => 0.0,
            };
            if unit > 0.0 {
                let k = unit * 72.0;
                (p.s.window[2], p.s.window[3]) = (1.0, 1.0);
                (p.s.viewport[2], p.s.viewport[3]) = (k / p.out.a, -k / p.out.d);
            } else if p.s.mode == 1 {
                (p.s.window[2], p.s.window[3], p.s.viewport[2], p.s.viewport[3]) = (1.0, 1.0, 1.0, 1.0);
            }
        }
        18 => p.s.opaque = r.u32(0) == 2,
        19 => p.s.winding = r.u32(0) == 2,
        22 => p.s.align = r.u32(0),
        24 => p.s.text = r.color(0),
        25 => p.s.back = r.color(0),
        27 => p.s.pos = (r.i32(0), r.i32(4)),
        30 => p.intersect_clip(r.i32(0), r.i32(4), r.i32(8), r.i32(12)),
        31 | 32 => {
            let k = |n: f32, d: f32| if d == 0.0 { 1.0 } else { n / d };
            let (x, y) = (k(r.i32(0), r.i32(4)), k(r.i32(8), r.i32(12)));
            let v = if kind == 31 { &mut p.s.viewport } else { &mut p.s.window };
            v[2] *= x;
            v[3] *= y;
        }
        33 => p.save(),
        34 => p.restore(r.i32(0) as i32),
        35 | 36 => {
            let m = Matrix::new(r.f32(0), r.f32(4), r.f32(8), r.f32(12), r.f32(16), r.f32(20));
            p.s.world = match if kind == 35 { 4 } else { r.u32(24) } {
                1 => Matrix::IDENTITY,
                2 => m.concat(&p.s.world),
                3 => p.s.world.concat(&m),
                4 => m,
                _ => p.s.world,
            };
        }
        37 => {
            let i = r.u32(0);
            let o = if i & 0x8000_0000 != 0 {
                match i & 0xFF {
                    0 => Object::Brush(Some([255; 3])),
                    1 => Object::Brush(Some([192; 3])),
                    2 => Object::Brush(Some([128; 3])),
                    3 => Object::Brush(Some([64; 3])),
                    4 => Object::Brush(Some([0; 3])),
                    5 => Object::Brush(None),
                    6 => Object::Pen(Some(Pen::new([255; 3], 0.0))),
                    7 => Object::Pen(Some(Pen::new([0; 3], 0.0))),
                    8 => Object::Pen(None),
                    _ => Object::Other,
                }
            } else {
                match p.objects.get(&i) {
                    Some(o) => o.clone(),
                    None => return,
                }
            };
            p.select(o);
        }
        38 => {
            let o = Object::Pen(pen(r.u32(4), r.i32(8), r.color(16)));
            p.objects.insert(r.u32(0), o);
        }
        39 => {
            let o = Object::Brush(if r.u32(4) == 1 { None } else { Some(r.color(8)) });
            p.objects.insert(r.u32(0), o);
        }
        93 | 94 => {
            p.objects.insert(r.u32(0), Object::Brush(Some([128; 3])));
        }
        95 => {
            let o = Object::Pen(pen(r.u32(20), r.i32(24), r.color(32)));
            p.objects.insert(r.u32(0), o);
        }
        40 => {
            p.objects.remove(&r.u32(0));
        }
        82 => {
            let flag = |o: usize| r.0.get(o).is_some_and(|v| *v != 0);
            let name: Vec<u16> = (0..32).map(|i| r.u16(32 + 2 * i)).take_while(|c| *c != 0).collect();
            let o = Object::Font(Font {
                height: r.i32(4),
                angle: r.i32(12),
                bold: r.i32(20) >= 600.0,
                italic: flag(24),
                underline: flag(25),
                strike: flag(26),
                charset: r.0.get(27).copied().unwrap_or(0),
                family: String::from_utf16_lossy(&name),
            });
            p.objects.insert(r.u32(0), o);
        }
        42 => p.arc(ltrb(0), None),
        43 => {
            let [l, t, rr, bb] = ltrb(0);
            let q = p.rect_path(l, t, rr, bb);
            p.shape(q, true, true);
        }
        44 => p.round_rect(ltrb(0), r.i32(16), r.i32(20)),
        45..=47 => p.arc(ltrb(0), Some((ltrb(16), (kind - 45) as u8))),
        54 => p.line_to(r.i32(0), r.i32(4)),
        59 => p.path = Some(Path::new()),
        60 => p.done = p.path.take(),
        61 => {
            if let Some(q) = &mut p.path {
                q.close();
            }
        }
        62..=64 => {
            if let Some(q) = p.done.take() {
                p.shape(q, kind != 64, kind != 62);
            }
        }
        67 => {
            if let Some(q) = p.done.take() {
                let c = q.bounds();
                p.s.clip = Some(match p.s.clip {
                    Some(k) if r.u32(0) == 1 => k.intersect(&c),
                    _ => c,
                });
            }
        }
        68 => (p.path, p.done) = (None, None),
        75 => {
            // Regions: their bounds.
            if r.u32(0) < 16 {
                p.s.clip = None;
            } else {
                let c = p.out.transform_rect(&Rect::from_corners(r.i32(24), r.i32(28), r.i32(32), r.i32(36)));
                p.s.clip = Some(match p.s.clip {
                    Some(k) if r.u32(4) == 1 => k.intersect(&c),
                    _ => c,
                });
            }
        }
        76 | 77 | 81 | 80 | 114 => {
            let dst0 = [r.i32(16), r.i32(20)];
            let (info, src, dst) = match kind {
                81 => (40, [r.i32(24), r.i32(28), r.i32(32), r.i32(36)], [dst0[0], dst0[1], r.i32(64), r.i32(68)]),
                80 => (40, [r.i32(24), r.i32(28), r.i32(32), r.i32(36)], [dst0[0], dst0[1], r.i32(32), r.i32(36)]),
                _ => {
                    let d = [dst0[0], dst0[1], r.i32(24), r.i32(28)];
                    let s = if kind == 76 { [r.i32(36), r.i32(40), d[2], d[3]] } else { [r.i32(36), r.i32(40), r.i32(92), r.i32(96)] };
                    (76, s, d)
                }
            };
            let [a, n, o, m] = [0, 4, 8, 12].map(|k| r.u32(info + k) as usize);
            if n == 0 {
                if kind != 114 {
                    p.pat_blt(r.u32(32), dst[0], dst[1], dst[2], dst[3]);
                }
                return;
            }
            let part = |a: usize, n: usize| whole.0.get(a..a.saturating_add(n).min(whole.0.len())).unwrap_or(&[]);
            p.bitmap(part(a, n), part(o, m), src, dst);
        }
        83 | 84 => {
            let (x, y, n, o, opts) = (r.i32(28), r.i32(32), r.u32(36) as usize, r.u32(40) as usize, r.u32(44));
            let dx_at = r.u32(64) as usize;
            let n = n.min(whole.0.len());
            let c: Vec<char> = if kind == 84 {
                (0..n).map(|i| char::from_u32(whole.u16(o + 2 * i) as u32).unwrap_or('\u{FFFD}')).collect()
            } else {
                decode(whole.0.get(o..o + n).unwrap_or(&[]), p.s.font.charset)
            };
            // Glyph indices instead of characters cannot be read.
            if opts & 0x10 != 0 {
                return;
            }
            let dx: Vec<f32> = if dx_at > 0 && whole.0.len() >= dx_at + 4 * n { (0..n).map(|i| whole.i32(dx_at + 4 * i)).collect() } else { Vec::new() };
            let bx = (opts & 6 != 0).then(|| ltrb(48));
            p.text(x, y, &c, &dx, bx, opts & 2 != 0);
        }
        _ => {}
    }
}

/// Appends a path that starts where `open` ends.
fn join(open: &mut Path, more: &Path) {
    use crate::raster::path::Verb;
    let mut i = 0;
    for (k, v) in more.verbs.iter().enumerate() {
        let q = &more.pts;
        match v {
            Verb::Move => {
                if k > 0 || open.current_point().is_none() {
                    open.move_to(q[i].x, q[i].y);
                }
                i += 1;
            }
            Verb::Line => {
                open.line_to(q[i].x, q[i].y);
                i += 1;
            }
            Verb::Quad => {
                open.quad_to(q[i].x, q[i].y, q[i + 1].x, q[i + 1].y);
                i += 2;
            }
            Verb::Cubic => {
                open.curve_to(q[i].x, q[i].y, q[i + 1].x, q[i + 1].y, q[i + 2].x, q[i + 2].y);
                i += 3;
            }
            Verb::Close => open.close(),
        }
    }
}
