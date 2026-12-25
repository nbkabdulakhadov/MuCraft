//! Lossy images (VP8 key frames), as RFC 6386 describes them.

use super::tables::{AC, COEFFS, DC, MODES, UPDATE};

/// The arithmetic decoder: bits with probabilities out of 256.
struct Bools<'a> {
    d: &'a [u8],
    at: usize,
    value: u64,
    range: u32,
    /// Bits at hand beyond the eight that decide next.
    n: i32,
}

impl<'a> Bools<'a> {
    fn new(d: &'a [u8]) -> Bools<'a> {
        Bools { d, at: 0, value: 0, range: 255, n: -8 }
    }

    #[inline(always)]
    fn fill(&mut self) {
        if let Some(b) = self.d.get(self.at..self.at + 8) {
            self.value = self.value << 48 | u64::from_be_bytes(b.try_into().unwrap()) >> 16;
            self.at += 6;
            self.n += 48;
        } else {
            let b = self.d.get(self.at).copied().unwrap_or(0);
            // No sound stream is read so far after its end. A cut one gives
            // zeros from there on, and no coefficients without an end.
            let left = if self.at < self.d.len() + 8 { self.value } else { 0 };
            self.value = left << 8 | b as u64;
            self.at += 1;
            self.n += 8;
        }
    }

    #[inline(always)]
    fn read(&mut self, p: u8) -> bool {
        if self.n < 0 {
            self.fill();
        }
        let split = 1 + ((self.range - 1) * p as u32 >> 8);
        let top = (split as u64) << self.n;
        let hit = self.value >= top;
        if hit {
            self.range -= split;
            self.value -= top;
        } else {
            self.range = split;
        }
        let shift = self.range.leading_zeros() - 24;
        self.range <<= shift;
        self.n -= shift as i32;
        hit
    }

    fn bit(&mut self) -> bool {
        self.read(128)
    }

    fn bits(&mut self, n: u32) -> i32 {
        (0..n).fold(0, |v, _| v << 1 | self.bit() as i32)
    }

    /// A number with its sign after it.
    fn signed(&mut self, n: u32) -> i32 {
        let v = self.bits(n);
        if self.bit() { -v } else { v }
    }

    /// The same when a bit says that there is one.
    fn maybe(&mut self, n: u32) -> i32 {
        if self.bit() { self.signed(n) } else { 0 }
    }
}

/// Planes of a picture: luma and the two of colour at half the size. Each has
/// a row before the first and a column before each row that are not seen.
pub struct Planes {
    pub w: usize,
    pub h: usize,
    pub y: Vec<u8>,
    pub u: Vec<u8>,
    pub v: Vec<u8>,
    /// Bytes in a row of luma and of colour.
    pub step: usize,
    pub half: usize,
}

pub(super) const BANDS: [usize; 17] = [0, 1, 2, 3, 6, 4, 5, 6, 6, 6, 6, 6, 6, 6, 6, 7, 0];
pub(super) const ZIGZAG: [usize; 16] = [0, 1, 4, 8, 5, 2, 3, 6, 9, 12, 13, 10, 7, 11, 14, 15];

pub(super) type Probs = [[[[u8; 11]; 3]; 8]; 4];

/// Reads the coefficients of a block from `first` on; the place after the
/// last one, zero for none.
#[inline]
fn block(b: &mut Bools, p: &[[[u8; 11]; 3]; 8], ctx: usize, steps: [i32; 2], first: usize, out: &mut [i16; 16]) -> usize {
    let mut n = first;
    let mut q = &p[BANDS[n]][ctx];
    while n < 16 {
        if !b.read(q[0]) {
            return n;
        }
        while !b.read(q[1]) {
            n += 1;
            if n == 16 {
                return 16;
            }
            q = &p[BANDS[n]][0];
        }
        let next = &p[BANDS[n + 1]];
        let v = if !b.read(q[2]) {
            q = &next[1];
            1
        } else {
            let v = if !b.read(q[3]) {
                if !b.read(q[4]) { 2 } else { 3 + b.read(q[5]) as i32 }
            } else if !b.read(q[6]) {
                if !b.read(q[7]) { 5 + b.read(159) as i32 } else { 7 + 2 * b.read(165) as i32 + b.read(145) as i32 }
            } else {
                let more = |b: &mut Bools, p: &[u8], base: i32| base + p.iter().fold(0, |v, p| v << 1 | b.read(*p) as i32);
                if !b.read(q[8]) {
                    if !b.read(q[9]) { more(b, &[173, 148, 140], 11) } else { more(b, &[176, 155, 140, 135], 19) }
                } else if !b.read(q[10]) {
                    more(b, &[180, 157, 141, 134, 130], 35)
                } else {
                    more(b, &[254, 254, 243, 230, 196, 177, 153, 140, 133, 130, 129], 67)
                }
            };
            q = &next[2];
            v
        };
        let v = if b.bit() { -v } else { v };
        out[ZIGZAG[n]] = (v * steps[(n > 0) as usize]) as i16;
        n += 1;
    }
    16
}

/// The inverse transform of a block, added to what was predicted.
pub(super) fn add_block(c: &[i16; 16], d: &mut [u8], at: usize, step: usize) {
    let m1 = |v: i32| v + (v * 20091 >> 16);
    let m2 = |v: i32| v * 35468 >> 16;
    let mut t = [0i32; 16];
    for i in 0..4 {
        let v = |k: usize| c[i + 4 * k] as i32;
        let (a, b) = (v(0) + v(2), v(0) - v(2));
        let (x, y) = (m2(v(1)) - m1(v(3)), m1(v(1)) + m2(v(3)));
        (t[i], t[i + 12], t[i + 4], t[i + 8]) = (a + y, a - y, b + x, b - x);
    }
    for i in 0..4 {
        let v = |k: usize| t[4 * i + k];
        let (a, b) = (v(0) + v(2) + 4, v(0) - v(2) + 4);
        let (x, y) = (m2(v(1)) - m1(v(3)), m1(v(1)) + m2(v(3)));
        let row = &mut d[at + i * step..][..4];
        for (p, r) in row.iter_mut().zip([a + y, b + x, b - x, a - y]) {
            *p = (*p as i32 + (r >> 3)).clamp(0, 255) as u8;
        }
    }
}

pub(super) fn add_flat(dc: i16, d: &mut [u8], at: usize, step: usize) {
    let v = dc as i32 + 4 >> 3;
    for i in 0..4 {
        for p in &mut d[at + i * step..][..4] {
            *p = (*p as i32 + v).clamp(0, 255) as u8;
        }
    }
}

/// The transform of the first coefficients of the sixteen luma blocks.
pub(super) fn spread(c: &[i16; 16]) -> [i16; 16] {
    let mut t = [0i32; 16];
    for i in 0..4 {
        let v = |k: usize| c[i + 4 * k] as i32;
        let (a, b, x, y) = (v(0) + v(3), v(1) + v(2), v(1) - v(2), v(0) - v(3));
        (t[i], t[i + 4], t[i + 8], t[i + 12]) = (a + b, x + y, a - b, y - x);
    }
    let mut out = [0i16; 16];
    for i in 0..4 {
        let v = |k: usize| t[4 * i + k];
        let (a, b, x, y) = (v(0) + v(3) + 3, v(1) + v(2), v(1) - v(2), v(0) - v(3) + 3);
        for (o, r) in out[4 * i..4 * i + 4].iter_mut().zip([a + b, x + y, a - b, y - x]) {
            *o = (r >> 3) as i16;
        }
    }
    out
}

pub(super) const DC_PRED: u8 = 0;
pub(super) const TM_PRED: u8 = 1;
pub(super) const V_PRED: u8 = 2;
pub(super) const H_PRED: u8 = 3;

/// A plane with a row above and a column to the left of the picture.
pub(super) struct Plane {
    pub d: Vec<u8>,
    pub step: usize,
}

impl Plane {
    /// `extra` pixels follow each row, for what lies up and to the right.
    pub(super) fn new(w: usize, h: usize, extra: usize) -> Plane {
        let step = w + 1 + extra;
        let mut d = vec![0; step * (h + 1)];
        d[..step].fill(127);
        for r in d.chunks_exact_mut(step).skip(1) {
            r[0] = 129;
        }
        Plane { d, step }
    }
    pub(super) fn at(&self, x: usize, y: usize) -> usize {
        (y + 1) * self.step + x + 1
    }

    /// A square predicted from the pixels around it.
    pub(super) fn square(&mut self, x: usize, y: usize, n: usize, mode: u8) {
        let (at, step) = (self.at(x, y), self.step);
        let (before, rows) = self.d.split_at_mut(at - 1);
        let top = at - step;
        match mode {
            DC_PRED => {
                let a: u32 = if y > 0 { before[top..top + n].iter().map(|v| *v as u32).sum() } else { 0 };
                let l: u32 = if x > 0 { (0..n).map(|i| rows[i * step] as u32).sum() } else { 0 };
                let k = n.trailing_zeros();
                let v = match (x > 0, y > 0) {
                    (true, true) => a + l + n as u32 >> (k + 1),
                    (false, false) => 128,
                    _ => a + l + n as u32 / 2 >> k,
                };
                for i in 0..n {
                    rows[i * step + 1..][..n].fill(v as u8);
                }
            }
            V_PRED => {
                for i in 0..n {
                    rows[i * step + 1..][..n].copy_from_slice(&before[top..top + n]);
                }
            }
            H_PRED => {
                for i in 0..n {
                    let v = rows[i * step];
                    rows[i * step + 1..][..n].fill(v);
                }
            }
            _ => {
                let c = before[top - 1] as i32;
                for i in 0..n {
                    let l = rows[i * step] as i32 - c;
                    for (p, t) in rows[i * step + 1..][..n].iter_mut().zip(&before[top..top + n]) {
                        *p = (*t as i32 + l).clamp(0, 255) as u8;
                    }
                }
            }
        }
    }

    /// A block of four by four; `right` are the pixels up and to the right.
    pub(super) fn small(&mut self, at: usize, mode: u8, right: [u8; 4]) {
        let (d, step) = (&mut self.d, self.step);
        let t = at - step;
        // Along the edge: the left side from below, the corner, the top.
        let mut e = [0u8; 13];
        for i in 0..4 {
            e[3 - i] = d[at + i * step - 1];
        }
        e[4..9].copy_from_slice(&d[t - 1..t + 4]);
        e[9..].copy_from_slice(&right);
        let two = |i: usize| (e[i] as u32 + e[i + 1] as u32 + 1 >> 1) as u8;
        // Three pixels around one of the edge.
        let three = |i: usize| (e[i - 1] as u32 + 2 * e[i] as u32 + e[i + 1] as u32 + 2 >> 2) as u8;
        let mut p = [[0u8; 4]; 4];
        match mode {
            0 => {
                let s: u32 = e[..4].iter().chain(&e[5..9]).map(|v| *v as u32).sum();
                p = [[(s + 4 >> 3) as u8; 4]; 4];
            }
            1 => {
                for (y, r) in p.iter_mut().enumerate() {
                    for (x, v) in r.iter_mut().enumerate() {
                        *v = (e[3 - y] as i32 + e[5 + x] as i32 - e[4] as i32).clamp(0, 255) as u8;
                    }
                }
            }
            2 => p = [[three(5), three(6), three(7), three(8)]; 4],
            3 => {
                for (y, r) in p.iter_mut().enumerate() {
                    *r = [if y == 3 { (e[1] as u32 + 3 * e[0] as u32 + 2 >> 2) as u8 } else { three(3 - y) }; 4];
                }
            }
            4 => {
                for (y, r) in p.iter_mut().enumerate() {
                    for (x, v) in r.iter_mut().enumerate() {
                        *v = if x + y == 6 { (e[11] as u32 + 3 * e[12] as u32 + 2 >> 2) as u8 } else { three(6 + x + y) };
                    }
                }
            }
            5 => {
                for (y, r) in p.iter_mut().enumerate() {
                    for (x, v) in r.iter_mut().enumerate() {
                        *v = three(4 + x - y);
                    }
                }
            }
            6 => {
                p[3][0] = three(2);
                p[2][0] = three(3);
                (p[3][1], p[1][0]) = (three(4), three(4));
                (p[2][1], p[0][0]) = (two(4), two(4));
                (p[3][2], p[1][1]) = (three(5), three(5));
                (p[2][2], p[0][1]) = (two(5), two(5));
                (p[3][3], p[1][2]) = (three(6), three(6));
                (p[2][3], p[0][2]) = (two(6), two(6));
                p[1][3] = three(7);
                p[0][3] = two(7);
            }
            7 => {
                p[0][0] = two(5);
                p[1][0] = three(6);
                (p[2][0], p[0][1]) = (two(6), two(6));
                (p[1][1], p[3][0]) = (three(7), three(7));
                (p[2][1], p[0][2]) = (two(7), two(7));
                (p[3][1], p[1][2]) = (three(8), three(8));
                (p[2][2], p[0][3]) = (two(8), two(8));
                (p[3][2], p[1][3]) = (three(9), three(9));
                p[2][3] = three(10);
                p[3][3] = three(11);
            }
            8 => {
                p[3][0] = two(0);
                p[3][1] = three(1);
                (p[2][0], p[3][2]) = (two(1), two(1));
                (p[2][1], p[3][3]) = (three(2), three(2));
                (p[2][2], p[1][0]) = (two(2), two(2));
                (p[2][3], p[1][1]) = (three(3), three(3));
                (p[1][2], p[0][0]) = (two(3), two(3));
                (p[1][3], p[0][1]) = (three(4), three(4));
                p[0][2] = three(5);
                p[0][3] = three(6);
            }
            _ => {
                let last = e[0];
                p[0][0] = two(2);
                p[0][1] = three(2);
                (p[0][2], p[1][0]) = (two(1), two(1));
                (p[0][3], p[1][1]) = (three(1), three(1));
                (p[1][2], p[2][0]) = (two(0), two(0));
                let v = (e[1] as u32 + 3 * last as u32 + 2 >> 2) as u8;
                (p[1][3], p[2][1]) = (v, v);
                for (y, x) in [(2, 2), (2, 3), (3, 0), (3, 1), (3, 2), (3, 3)] {
                    p[y][x] = last;
                }
            }
        }
        for (i, r) in p.iter().enumerate() {
            d[at + i * step..][..4].copy_from_slice(r);
        }
    }
}

/// The pixels up and to the right of the small blocks at the right side of a
/// macroblock: for all four, those of the row above it.
pub(super) fn corner(y: &Plane, px: usize, py: usize, last: bool) -> [u8; 4] {
    let top = y.at(px, py) - y.step;
    if py > 0 && last {
        return [y.d[top + 15]; 4];
    }
    y.d[top + 16..top + 20].try_into().unwrap()
}

/// How strong the filter is for a macroblock.
#[derive(Clone, Copy, Default)]
pub(super) struct Strength {
    /// Limits for the outer and inner edges, and inside of them.
    outer: i32,
    inner: i32,
    within: i32,
    sharp: i32,
    /// Whether the inner edges are filtered too.
    all: bool,
}

/// Four pixels on each side of an edge, `k` apart.
#[inline(always)]
fn px(d: &[u8], at: usize, k: usize) -> [i32; 8] {
    std::array::from_fn(|i| d[at + i * k - 4 * k] as i32)
}

#[inline(always)]
fn low(v: i32) -> i32 {
    v.clamp(-128, 127)
}

/// The filter that changes one pixel on each side, or two.
#[inline(always)]
fn common(d: &mut [u8], at: usize, k: usize, p: &[i32; 8], tap: bool) -> i32 {
    let s = |v: i32| v - 128;
    let a = low((if tap { low(s(p[2]) - s(p[5])) } else { 0 }) + 3 * (p[4] - p[3]));
    let (f, g) = (low(a + 4) >> 3, low(a + 3) >> 3);
    d[at] = (low(s(p[4]) - f) + 128) as u8;
    d[at - k] = (low(s(p[3]) + g) + 128) as u8;
    f
}

/// Filters along an edge of `n` pixels, `along` apart, across it by `k`.
fn edge(d: &mut [u8], mut at: usize, along: usize, k: usize, n: usize, limit: i32, s: &Strength, outer: bool) {
    for _ in 0..n {
        let p = px(d, at, k);
        let i = s.within;
        let on = (p[3] - p[4]).abs() * 2 + ((p[2] - p[5]).abs() >> 1) <= limit
            && (p[0] - p[1]).abs() <= i
            && (p[1] - p[2]).abs() <= i
            && (p[2] - p[3]).abs() <= i
            && (p[7] - p[6]).abs() <= i
            && (p[6] - p[5]).abs() <= i
            && (p[5] - p[4]).abs() <= i;
        if on {
            let busy = (p[2] - p[3]).abs() > s.sharp || (p[5] - p[4]).abs() > s.sharp;
            if busy {
                common(d, at, k, &p, true);
            } else if outer {
                let q = p.map(|v| v - 128);
                let w = low(low(q[2] - q[5]) + 3 * (q[4] - q[3]));
                for (j, m) in [27, 18, 9].into_iter().enumerate() {
                    let a = low(m * w + 63 >> 7);
                    d[at + j * k] = (low(q[4 + j] - a) + 128) as u8;
                    d[at - (j + 1) * k] = (low(q[3 - j] + a) + 128) as u8;
                }
            } else {
                let a = common(d, at, k, &p, false) + 1 >> 1;
                d[at + k] = (low(p[5] - 128 - a) + 128) as u8;
                d[at - 2 * k] = (low(p[2] - 128 + a) + 128) as u8;
            }
        }
        at += along;
    }
}

/// The plain filter: luma only, one pixel on each side.
fn plain(d: &mut [u8], mut at: usize, along: usize, k: usize, limit: i32) {
    for _ in 0..16 {
        let p = [d[at - 2 * k], d[at - k], d[at], d[at + k]].map(|v| v as i32);
        if (p[1] - p[2]).abs() * 2 + ((p[0] - p[3]).abs() >> 1) <= limit {
            common(d, at, k, &[0, 0, p[0], p[1], p[2], p[3], 0, 0], true);
        }
        at += along;
    }
}

/// How strong the filter is at a level from 0 to 63.
pub(super) fn settings(v: i32, sharpness: i32, all: bool) -> Strength {
    if v == 0 {
        return Strength::default();
    }
    let mut within = v >> if sharpness > 4 { 2 } else { (sharpness > 0) as i32 };
    if sharpness > 0 {
        within = within.min(9 - sharpness);
    }
    let within = within.max(1);
    let inner = 2 * v + within;
    Strength { outer: inner + 4, inner, within, sharp: if v >= 40 { 2 } else { (v >= 15) as i32 }, all }
}

/// Filters the edges of all blocks; `mw` macroblocks are in a row.
pub(super) fn soften(y: &mut Plane, uv: &mut [Plane], filters: &[Strength], mw: usize, simple: bool) {
    for (my, row) in filters.chunks_exact(mw).enumerate() {
        for (mx, s) in row.iter().enumerate() {
            if s.outer == 0 {
                continue;
            }
            let (at, step) = (y.at(mx * 16, my * 16), y.step);
            let d = &mut y.d;
            if simple {
                if mx > 0 {
                    plain(d, at, step, 1, s.outer);
                }
                for i in [4, 8, 12].into_iter().filter(|_| s.all) {
                    plain(d, at + i, step, 1, s.inner);
                }
                if my > 0 {
                    plain(d, at, 1, step, s.outer);
                }
                for i in [4, 8, 12].into_iter().filter(|_| s.all) {
                    plain(d, at + i * step, 1, step, s.inner);
                }
                continue;
            }
            for (d, at, step, n) in std::iter::once((d, at, step, 16)).chain(uv.iter_mut().map(|p| {
                let at = p.at(mx * 8, my * 8);
                (&mut p.d, at, p.step, 8)
            })) {
                if mx > 0 {
                    edge(d, at, step, 1, n, s.outer, s, true);
                }
                for i in (4..n).step_by(4).filter(|_| s.all) {
                    edge(d, at + i, step, 1, n, s.inner, s, false);
                }
                if my > 0 {
                    edge(d, at, 1, step, n, s.outer, s, true);
                }
                for i in (4..n).step_by(4).filter(|_| s.all) {
                    edge(d, at + i * step, 1, step, n, s.inner, s, false);
                }
            }
        }
    }
}

/// Size from the start of a key frame.
pub fn size(d: &[u8]) -> Option<(u32, u32)> {
    let n = |i: usize| (d[i] as u32 | (d[i + 1] as u32) << 8) & 0x3FFF;
    (d.len() >= 10 && d[0] & 1 == 0 && d[3..6] == [0x9D, 1, 0x2A] && n(6) > 0 && n(8) > 0).then(|| (n(6), n(8)))
}

pub fn decode(d: &[u8]) -> Option<Planes> {
    let (w, h) = size(d)?;
    let (w, h) = (w as usize, h as usize);
    let tag = d[0] as usize | (d[1] as usize) << 8 | (d[2] as usize) << 16;
    let first = tag >> 5;
    let body = &d[10..];
    let b = &mut Bools::new(&body[..first.min(body.len())]);
    b.bits(2);
    // Segments with their own steps and filter.
    let segments = b.bit();
    let (mut map, mut fixed) = (false, false);
    let (mut quant, mut level) = ([0i32; 4], [0i32; 4]);
    let mut tree = [255u8; 3];
    if segments {
        map = b.bit();
        if b.bit() {
            fixed = b.bit();
            quant = std::array::from_fn(|_| b.maybe(7));
            level = std::array::from_fn(|_| b.maybe(6));
        }
        if map {
            for t in &mut tree {
                if b.bit() {
                    *t = b.bits(8) as u8;
                }
            }
        }
    }
    let simple = b.bit();
    let strength = b.bits(6);
    let sharpness = b.bits(3);
    let (mut by_frame, mut by_mode) = (0, 0);
    if b.bit() && b.bit() {
        for i in 0..8 {
            let v = b.maybe(6);
            match i {
                0 => by_frame = v,
                4 => by_mode = v,
                _ => {}
            }
        }
    }
    let parts = 1usize << b.bits(2);
    let base = b.bits(7);
    let delta: [i32; 5] = std::array::from_fn(|_| b.maybe(4));
    b.bit();
    let mut probs: Probs = COEFFS;
    for (p, u) in probs.iter_mut().flatten().flatten().flatten().zip(UPDATE.iter().flatten().flatten().flatten()) {
        if b.read(*u) {
            *p = b.bits(8) as u8;
        }
    }
    let skipping = b.bit();
    let skip = if skipping { b.bits(8) as u8 } else { 0 };
    // Steps for luma, its first coefficients, and colour: first and others.
    let steps: [[[i32; 2]; 3]; 4] = std::array::from_fn(|s| {
        let q = if !segments { base } else if fixed { quant[s] } else { base + quant[s] };
        let at = |t: &[u16; 128], d: i32| t[(q + d).clamp(0, 127) as usize] as i32;
        [[at(&DC, delta[0]), at(&AC, 0)], [at(&DC, delta[1]) * 2, (at(&AC, delta[2]) * 155 / 100).max(8)], [at(&DC, delta[3]).min(132), at(&AC, delta[4])]]
    });

    // The coefficients, in parts that the rows take turns with.
    let rest = body.get(first..)?;
    let sizes = rest.get(..3 * (parts - 1))?;
    let mut left = &rest[3 * (parts - 1)..];
    let mut streams: Vec<Bools> = Vec::with_capacity(parts);
    for i in 0..parts {
        let n = sizes.get(3 * i..3 * i + 3).map_or(left.len(), |s| s[0] as usize | (s[1] as usize) << 8 | (s[2] as usize) << 16).min(left.len());
        let (a, r) = left.split_at(n);
        streams.push(Bools::new(a));
        left = r;
    }

    let (mw, mh) = (w.div_ceil(16), h.div_ceil(16));
    let mut y = Plane::new(mw * 16, mh * 16, 4);
    let mut uv = [Plane::new(mw * 8, mh * 8, 0), Plane::new(mw * 8, mh * 8, 0)];
    let mut filters = vec![Strength::default(); mw * mh];
    // What the blocks above and to the left were: modes, and whether there
    // were coefficients (four of luma, two of each colour, one for the first).
    let mut modes_above = vec![[0u8; 4]; mw];
    let mut any_above = vec![[0u8; 9]; mw];
    for my in 0..mh {
        let t = &mut streams[my & (parts - 1)];
        let (mut modes_left, mut any_left) = ([0u8; 4], [0u8; 9]);
        for mx in 0..mw {
            let seg = if map { if b.read(tree[0]) { 2 + b.read(tree[2]) as usize } else { b.read(tree[1]) as usize } } else { 0 };
            let empty = skipping && b.read(skip);
            let mut modes = [[0u8; 4]; 4];
            let whole = if b.read(145) {
                Some(if b.read(156) { if b.read(128) { TM_PRED } else { H_PRED } } else if b.read(163) { V_PRED } else { DC_PRED })
            } else {
                None
            };
            let above = &mut modes_above[mx];
            if let Some(m) = whole {
                *above = [m; 4];
                modes_left = [m; 4];
            } else {
                for (r, l) in modes.iter_mut().zip(&mut modes_left) {
                    for (m, a) in r.iter_mut().zip(above.iter_mut()) {
                        let p = &MODES[*a as usize][*l as usize];
                        *m = if !b.read(p[0]) {
                            0
                        } else if !b.read(p[1]) {
                            1
                        } else if !b.read(p[2]) {
                            2
                        } else if !b.read(p[3]) {
                            if !b.read(p[4]) { 3 } else { 5 + b.read(p[5]) as u8 }
                        } else if !b.read(p[6]) {
                            4
                        } else if !b.read(p[7]) {
                            7
                        } else {
                            8 + b.read(p[8]) as u8
                        };
                        (*a, *l) = (*m, *m);
                    }
                }
            }
            let colour = if !b.read(142) { DC_PRED } else if !b.read(114) { V_PRED } else if b.read(183) { TM_PRED } else { H_PRED };

            // Coefficients of the 25 blocks, and where they end.
            let mut c = [[0i16; 16]; 24];
            let mut ends = [0usize; 24];
            let (a, l) = (&mut any_above[mx], &mut any_left);
            let mut some = false;
            if empty {
                a[..8].fill(0);
                l[..8].fill(0);
                if whole.is_some() {
                    (a[8], l[8]) = (0, 0);
                }
            } else {
                let q = &steps[seg];
                let (kind, from) = if whole.is_some() {
                    let mut f = [0i16; 16];
                    let n = block(t, &probs[1], (a[8] + l[8]) as usize, q[1], 0, &mut f);
                    (a[8], l[8]) = ((n > 0) as u8, (n > 0) as u8);
                    if n > 0 {
                        some = true;
                        for (c, v) in c.iter_mut().zip(spread(&f)) {
                            c[0] = v;
                        }
                    }
                    (0, 1)
                } else {
                    (3, 0)
                };
                for i in 0..24 {
                    // Luma, then the two colours with four blocks each.
                    let (x, yy, p, st, from) = if i < 16 { (i & 3, i >> 2, kind, q[0], from) } else { (4 + (i - 16 >> 2) * 2 + (i & 1), 4 + (i - 16 >> 2) * 2 + (i >> 1 & 1), 2, q[2], 0) };
                    let n = block(t, &probs[p], (a[x] + l[yy]) as usize, st, from, &mut c[i]);
                    let on = n > from;
                    (a[x], l[yy]) = (on as u8, on as u8);
                    some |= on;
                    ends[i] = if on { n } else { 0 };
                }
            }

            // Prediction with the rest added.
            let (px, py) = (mx * 16, my * 16);
            let put = |d: &mut Plane, at: usize, i: usize| match (ends[i], c[i][0]) {
                (0..=1, 0) => {}
                (0..=1, v) => add_flat(v, &mut d.d, at, d.step),
                _ => add_block(&c[i], &mut d.d, at, d.step),
            };
            if let Some(m) = whole {
                y.square(px, py, 16, m);
                for i in 0..16 {
                    let at = y.at(px + (i & 3) * 4, py + (i >> 2) * 4);
                    put(&mut y, at, i);
                }
            } else {
                let right = corner(&y, px, py, mx + 1 == mw);
                for i in 0..16 {
                    let at = y.at(px + (i & 3) * 4, py + (i >> 2) * 4);
                    let t = at - y.step;
                    let r = if i & 3 == 3 { right } else { y.d[t + 4..t + 8].try_into().unwrap() };
                    y.small(at, modes[i >> 2][i & 3], r);
                    put(&mut y, at, i);
                }
            }
            for (k, p) in uv.iter_mut().enumerate() {
                p.square(mx * 8, my * 8, 8, colour);
                for i in 0..4 {
                    let at = p.at(mx * 8 + (i & 1) * 4, my * 8 + (i >> 1) * 4);
                    put(p, at, 16 + 4 * k + i);
                }
            }

            let mut v = if !segments { strength } else if fixed { level[seg] } else { strength + level[seg] };
            v = (v + by_frame + if whole.is_none() { by_mode } else { 0 }).clamp(0, 63);
            filters[my * mw + mx] = settings(v, sharpness, some || whole.is_none());
        }
    }

    soften(&mut y, &mut uv, &filters, mw, simple);
    let [u, v] = uv;
    Some(Planes { w, h, step: y.step, half: u.step, y: y.d, u: u.d, v: v.d })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_stream_gives_zeros_after_its_end() {
        for d in [&[0xFF; 4][..], &[0x5A; 40], &[]] {
            let mut b = Bools::new(d);
            b.bits(8 * (d.len() as u32 + 16));
            assert!((0..1000).all(|i| !b.read(i as u8 | 1)));
        }
    }
}
