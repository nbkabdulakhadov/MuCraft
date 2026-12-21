//! Lossy images written: VP8 key frames, as RFC 6386 describes them.
//!
//! For each macroblock the ways of prediction are compared by what they cost
//! in bits and in likeness; the coefficients of the one chosen are then
//! rounded so that the two together are least.

use super::lossy::{add_block, add_flat, corner, settings, soften, spread, Plane, Probs, Strength, BANDS, DC_PRED, H_PRED, TM_PRED, V_PRED, ZIGZAG};
use super::tables::{AC, COEFFS, DC, MODES, UPDATE};
use std::sync::OnceLock;

/// The arithmetic encoder: bits with probabilities out of 256.
struct Coder {
    out: Vec<u8>,
    low: u64,
    range: u32,
    /// Bits in `low` beyond the eight that `range` is about.
    n: u32,
}

impl Coder {
    fn new() -> Coder {
        Coder { out: Vec::new(), low: 0, range: 255, n: 0 }
    }

    #[inline(always)]
    fn put(&mut self, bit: bool, p: u8) {
        let split = 1 + ((self.range - 1) * p as u32 >> 8);
        if bit {
            self.low += split as u64;
            self.range -= split;
        } else {
            self.range = split;
        }
        let s = self.range.leading_zeros() - 24;
        self.range <<= s;
        self.low <<= s;
        self.n += s;
        if self.n >= 40 {
            self.flush(5);
        }
    }

    /// Writes the `k` bytes at the top, which may add one to those before.
    fn flush(&mut self, k: u32) {
        let below = self.n + 8 - 8 * k;
        let top = self.low >> below;
        if top >> (8 * k) != 0 {
            for b in self.out.iter_mut().rev() {
                *b = b.wrapping_add(1);
                if *b != 0 {
                    break;
                }
            }
        }
        self.out.extend_from_slice(&top.to_be_bytes()[8 - k as usize..]);
        self.low &= (1 << below) - 1;
        self.n -= 8 * k;
    }

    fn bits(&mut self, v: u32, n: u32) {
        (0..n).rev().for_each(|i| self.put(v >> i & 1 == 1, 128));
    }

    fn end(mut self) -> Vec<u8> {
        let k = (self.n + 8).div_ceil(8);
        self.low <<= 8 * k - self.n;
        self.n = 8 * k;
        self.flush(k);
        self.out
    }
}

/// How the size of a coefficient is told: which probabilities are asked and
/// what they answer. The last classes hold several sizes.
const PATHS: [&[(u8, bool)]; 11] = [
    &[(1, false)],
    &[(1, true), (2, false)],
    &[(1, true), (2, true), (3, false), (4, false)],
    &[(1, true), (2, true), (3, false), (4, true), (5, false)],
    &[(1, true), (2, true), (3, false), (4, true), (5, true)],
    &[(1, true), (2, true), (3, true), (6, false), (7, false)],
    &[(1, true), (2, true), (3, true), (6, false), (7, true)],
    &[(1, true), (2, true), (3, true), (6, true), (8, false), (9, false)],
    &[(1, true), (2, true), (3, true), (6, true), (8, false), (9, true)],
    &[(1, true), (2, true), (3, true), (6, true), (8, true), (10, false)],
    &[(1, true), (2, true), (3, true), (6, true), (8, true), (10, true)],
];

/// The first size of each class, and the probabilities of the bits that
/// tell which one it is.
const MORE: [(u32, &[u8]); 11] = [
    (0, &[]),
    (1, &[]),
    (2, &[]),
    (3, &[]),
    (4, &[]),
    (5, &[159]),
    (7, &[165, 145]),
    (11, &[173, 148, 140]),
    (19, &[176, 155, 140, 135]),
    (35, &[180, 157, 141, 134, 130]),
    (67, &[254, 254, 243, 230, 196, 177, 153, 140, 133, 130, 129]),
];

const MOST: usize = 2047;

struct Fixed {
    /// What an answer of no costs, in 1/256 bits, by its probability.
    no: [u16; 257],
    /// The class of each size, and what its bits and the sign cost.
    class: [u8; MOST + 1],
    more: [u16; MOST + 1],
}

fn fixed() -> &'static Fixed {
    static F: OnceLock<Box<Fixed>> = OnceLock::new();
    F.get_or_init(|| {
        let mut f = Box::new(Fixed { no: [0; 257], class: [0; MOST + 1], more: [0; MOST + 1] });
        for p in 1..=256 {
            f.no[p] = (-(p as f32 / 256.0).log2() * 256.0).round() as u16;
        }
        f.no[0] = f.no[1];
        for v in 1..=MOST {
            let c = MORE.iter().rposition(|m| m.0 as usize <= v).unwrap_or(0);
            let (base, probs) = MORE[c];
            f.class[v] = c as u8;
            f.more[v] = 256 + probs.iter().rev().enumerate().map(|(i, p)| f.price((v as u32 - base) >> i & 1 == 1, *p)).sum::<u32>() as u16;
        }
        f
    })
}

impl Fixed {
    #[inline(always)]
    fn price(&self, bit: bool, p: u8) -> u32 {
        self.no[if bit { 256 - p as usize } else { p as usize }] as u32
    }
}

/// What coefficients cost, in 1/256 bits, by the kind of the block, the
/// band, and what came before.
struct Costs {
    /// That there are more, and that there are none.
    go: [[[u16; 3]; 8]; 4],
    stop: [[[u16; 3]; 8]; 4],
    size: [[[[u16; 11]; 3]; 8]; 4],
}

impl Costs {
    fn new(p: &Probs) -> Box<Costs> {
        let f = fixed();
        let mut c = Box::new(Costs { go: [[[0; 3]; 8]; 4], stop: [[[0; 3]; 8]; 4], size: [[[[0; 11]; 3]; 8]; 4] });
        for t in 0..4 {
            for b in 0..8 {
                for k in 0..3 {
                    let q = &p[t][b][k];
                    c.go[t][b][k] = f.price(true, q[0]) as u16;
                    c.stop[t][b][k] = f.price(false, q[0]) as u16;
                    for (s, path) in c.size[t][b][k].iter_mut().zip(PATHS) {
                        *s = path.iter().map(|(n, bit)| f.price(*bit, q[*n as usize])).sum::<u32>() as u16;
                    }
                }
            }
        }
        c
    }

    /// The bits of a block with sizes in zigzag order.
    #[inline(always)]
    fn block(&self, f: &Fixed, t: usize, ctx: usize, first: usize, v: &[i16; 16], end: usize) -> u32 {
        let (mut n, mut k, mut told, mut sum) = (first, ctx, true, 0);
        while n < end {
            let b = BANDS[n];
            let a = v[n].unsigned_abs() as usize & MOST;
            if told {
                sum += self.go[t][b][k] as u32;
            }
            sum += self.size[t][b][k][f.class[a] as usize % 11] as u32 + f.more[a] as u32;
            told = a > 0;
            k = a.min(2);
            n += 1;
        }
        if n < 16 { sum + self.stop[t][BANDS[n]][k] as u32 } else { sum }
    }
}

/// How often each question was answered with no and with yes.
type Counts = [[[[[u32; 2]; 11]; 3]; 8]; 4];

/// Something that takes the answers about coefficients.
trait Sink {
    fn node(&mut self, t: usize, b: usize, ctx: usize, node: usize, bit: bool);
    fn plain(&mut self, bit: bool, p: u8);
}

impl Sink for Counts {
    #[inline(always)]
    fn node(&mut self, t: usize, b: usize, ctx: usize, node: usize, bit: bool) {
        self[t][b][ctx][node][bit as usize] += 1;
    }
    #[inline(always)]
    fn plain(&mut self, _: bool, _: u8) {}
}

struct Writer<'a>(&'a mut Coder, &'a Probs);

impl Sink for Writer<'_> {
    #[inline(always)]
    fn node(&mut self, t: usize, b: usize, ctx: usize, node: usize, bit: bool) {
        self.0.put(bit, self.1[t][b][ctx][node]);
    }
    #[inline(always)]
    fn plain(&mut self, bit: bool, p: u8) {
        self.0.put(bit, p);
    }
}

/// Tells the sizes of a block, those from `end` on being zero.
#[inline(always)]
fn tell(s: &mut impl Sink, t: usize, ctx: usize, first: usize, v: &[i16; 16], end: usize) {
    let f = fixed();
    let (mut n, mut k, mut told) = (first, ctx, true);
    while n < end {
        let b = BANDS[n];
        let a = v[n].unsigned_abs() as usize & MOST;
        if told {
            s.node(t, b, k, 0, true);
        }
        let c = f.class[a] as usize;
        PATHS[c].iter().for_each(|(node, bit)| s.node(t, b, k, *node as usize, *bit));
        if a > 0 {
            let (base, probs) = MORE[c];
            probs.iter().rev().enumerate().rev().for_each(|(i, p)| s.plain((a as u32 - base) >> i & 1 == 1, *p));
            s.plain(v[n] < 0, 128);
        }
        told = a > 0;
        k = a.min(2);
        n += 1;
    }
    if n < 16 {
        s.node(t, BANDS[n], k, 0, false);
    }
}

/// A macroblock as it will be written.
#[derive(Clone)]
struct Block {
    /// How all of luma is predicted, if its small blocks are not on their own.
    whole: Option<u8>,
    modes: [u8; 16],
    colour: u8,
    /// Coefficients of the first ones of luma, of the 16 blocks of luma and
    /// of the four of each colour, in zigzag order, and where they end.
    v: [[i16; 16]; 25],
    ends: [u8; 25],
}

const FIRSTS: usize = 24;

impl Block {
    fn empty(&self) -> bool {
        (0..25).all(|i| !self.on(i))
    }

    fn from(&self, i: usize) -> usize {
        (i < 16 && self.whole.is_some()) as usize
    }

    fn on(&self, i: usize) -> bool {
        (i != FIRSTS || self.whole.is_some()) && self.ends[i] as usize > self.from(i)
    }

    /// Tells all coefficients; `a` and `l` say which blocks above and to the
    /// left have some, as they do for the next ones afterwards.
    #[inline(always)]
    fn tell(&self, s: &mut impl Sink, a: &mut [u8; 9], l: &mut [u8; 9]) {
        if self.whole.is_some() {
            tell(s, 1, (a[8] + l[8]) as usize, 0, &self.v[FIRSTS], self.ends[FIRSTS] as usize);
            (a[8], l[8]) = (self.on(FIRSTS) as u8, self.on(FIRSTS) as u8);
        }
        let first = self.from(0);
        for i in 0..24 {
            let (x, y) = place(i);
            let t = if i > 15 { 2 } else if first == 1 { 0 } else { 3 };
            tell(s, t, (a[x] + l[y]) as usize, self.from(i), &self.v[i], self.ends[i] as usize);
            (a[x], l[y]) = (self.on(i) as u8, self.on(i) as u8);
        }
    }

    fn pass(&self, a: &mut [u8; 9], l: &mut [u8; 9]) {
        a[..8].fill(0);
        l[..8].fill(0);
        if self.whole.is_some() {
            (a[8], l[8]) = (0, 0);
        }
    }
}

/// Which marks beside a block tell about its neighbours.
#[inline(always)]
fn place(i: usize) -> (usize, usize) {
    if i < 16 {
        (i & 3, i >> 2)
    } else {
        let c = 4 + (i - 16 >> 2) * 2;
        (c + (i & 1), c + (i >> 1 & 1))
    }
}

type Square = [f32; 16];

/// What is left of a block after its prediction.
#[inline(always)]
fn left(src: &[u8], at: usize, step: usize, p: &[u8], pat: usize, pstep: usize) -> Square {
    let mut r = [0f32; 16];
    for y in 0..4 {
        let (a, b) = (&src[at + y * step..][..4], &p[pat + y * pstep..][..4]);
        for x in 0..4 {
            r[4 * y + x] = (a[x] as i32 - b[x] as i32) as f32;
        }
    }
    r
}

/// The transform whose inverse the format has; squares of what comes out sum
/// up to four times those of what goes in.
#[inline(always)]
fn transform(d: &Square) -> Square {
    const C: f32 = 1.306_563;
    const S: f32 = 0.541_196_1;
    let mut t = [0f32; 16];
    for i in 0..4 {
        let (a, b, c, e) = (d[i] + d[12 + i], d[4 + i] + d[8 + i], d[i] - d[12 + i], d[4 + i] - d[8 + i]);
        (t[4 * i], t[4 * i + 1], t[4 * i + 2], t[4 * i + 3]) = (a + b, C * c + S * e, a - b, S * c - C * e);
    }
    let mut o = [0f32; 16];
    for i in 0..4 {
        let (a, b, c, e) = (t[i] + t[12 + i], t[4 + i] + t[8 + i], t[i] - t[12 + i], t[4 + i] - t[8 + i]);
        (o[4 * i], o[4 * i + 1], o[4 * i + 2], o[4 * i + 3]) = ((a + b) * 0.5, (C * c + S * e) * 0.5, (a - b) * 0.5, (S * c - C * e) * 0.5);
    }
    // Turned twice, so rows are rows again.
    o
}

/// The transform of the first coefficients of the sixteen luma blocks.
fn gather(d: &Square) -> Square {
    let mut t = [0f32; 16];
    for i in 0..4 {
        let (a, b, c, e) = (d[i], d[4 + i], d[8 + i], d[12 + i]);
        (t[4 * i], t[4 * i + 1], t[4 * i + 2], t[4 * i + 3]) = (a + b + c + e, a + b - c - e, a - b - c + e, a - b + c - e);
    }
    let mut o = [0f32; 16];
    for i in 0..4 {
        let (a, b, c, e) = (t[i], t[4 + i], t[8 + i], t[12 + i]);
        (o[4 * i], o[4 * i + 1], o[4 * i + 2], o[4 * i + 3]) = ((a + b + c + e) * 0.5, (a + b - c - e) * 0.5, (a - b - c + e) * 0.5, (a - b + c - e) * 0.5);
    }
    o
}

/// Steps of one kind of block: of the first coefficient and of the others.
#[derive(Clone, Copy)]
struct Steps {
    step: [f32; 2],
    whole: [i32; 2],
    /// What a 1/256 bit is worth in squares of coefficients.
    price: f32,
}

impl Steps {
    fn new(s: [i32; 2], price: f32) -> Steps {
        Steps { step: s.map(|v| v as f32), whole: s, price }
    }
}

/// Coefficients in steps, in zigzag order; where they end, and the squares of
/// what is lost.
#[inline(always)]
fn round(c: &Square, s: &Steps, first: usize) -> ([i16; 16], usize, f32) {
    let mut v = [0i16; 16];
    let (mut end, mut off) = (first, 0.0);
    let inv = [1.0 / s.step[0], 1.0 / s.step[1]];
    for n in first..16 {
        let x = c[ZIGZAG[n]];
        let k = (n > 0) as usize;
        let q = ((x.abs() * inv[k] + 0.4) as i32).min(MOST as i32);
        let d = x.abs() - q as f32 * s.step[k];
        off += d * d;
        if q > 0 {
            end = n + 1;
            v[n] = if x < 0.0 { -q } else { q } as i16;
        }
    }
    (v, end, off)
}

/// The same with each coefficient rounded up or down, and the last ones left
/// out, as bits and loss together are least.
fn weigh(c: &Square, s: &Steps, first: usize, costs: &Costs, t: usize, ctx: usize) -> ([i16; 16], usize) {
    let f = fixed();
    let mut v = [0i16; 16];
    let near: [i32; 16] = std::array::from_fn(|n| if n < first { 0 } else { ((c[ZIGZAG[n]].abs() / s.step[(n > 0) as usize] + 0.5) as i32).min(MOST as i32) });
    let Some(last) = (first..16).rev().find(|n| near[*n] > 0) else { return (v, first) };
    // For each place and choice: its cost so far, the choice before it.
    let mut cost = [[f32::INFINITY; 2]; 16];
    let mut from = [[0u8; 2]; 16];
    let mut best = (s.price * costs.stop[t][BANDS[first]][ctx] as f32, usize::MAX, 0);
    for n in first..=last {
        let b = BANDS[n];
        let (x, step) = (c[ZIGZAG[n]].abs(), s.step[(n > 0) as usize]);
        for k in 0..2 {
            let q = near[n] - k as i32;
            if q < 0 {
                break;
            }
            let class = f.class[q as usize] as usize;
            let mut least = (f32::INFINITY, 0);
            let mut from_here = |before: f32, ctx: usize, told: bool, j: u8| {
                let bits = costs.size[t][b][ctx][class] as u32 + if told { costs.go[t][b][ctx] as u32 } else { 0 };
                let sum = before + s.price * bits as f32;
                if sum < least.0 {
                    least = (sum, j);
                }
            };
            if n == first {
                from_here(0.0, ctx, true, 0);
            } else {
                for j in 0..2 {
                    let p = near[n - 1] - j;
                    if p >= 0 {
                        from_here(cost[n - 1][j as usize], p.min(2) as usize, p > 0, j as u8);
                    }
                }
            }
            let d = x - q as f32 * step;
            let sum = least.0 + s.price * f.more[q as usize] as f32 + d * d - x * x;
            cost[n][k] = sum;
            from[n][k] = least.1;
            if q > 0 {
                let total = sum + if n < 15 { s.price * costs.stop[t][BANDS[n + 1]][q.min(2) as usize] as f32 } else { 0.0 };
                if total < best.0 {
                    best = (total, n, k);
                }
            }
        }
    }
    let (_, end, mut k) = best;
    if end == usize::MAX {
        return (v, first);
    }
    for n in (first..=end).rev() {
        let q = near[n] - k as i32;
        v[n] = if c[ZIGZAG[n]] < 0.0 { -q } else { q } as i16;
        k = from[n][k] as usize;
    }
    (v, end + 1)
}

/// What the decoder makes of a block of coefficients, in rows.
#[inline(always)]
fn unround(v: &[i16; 16], s: &Steps, first: usize, end: usize) -> [i16; 16] {
    let mut c = [0i16; 16];
    for n in first..end {
        c[ZIGZAG[n]] = (v[n] as i32 * s.whole[(n > 0) as usize]) as i16;
    }
    c
}

#[inline(always)]
fn add(c: &[i16; 16], end: usize, d: &mut Plane, at: usize) {
    match (end, c[0]) {
        (0..=1, 0) => {}
        (0..=1, v) => add_flat(v, &mut d.d, at, d.step),
        _ => add_block(c, &mut d.d, at, d.step),
    }
}

/// The picture to be encoded: planes that end with whole macroblocks.
struct Source {
    mw: usize,
    mh: usize,
    y: Vec<u8>,
    uv: [Vec<u8>; 2],
}

impl Source {
    /// From pixels of `n` bytes, the first three being RGB.
    fn new(w: usize, h: usize, n: usize, px: &[u8]) -> Source {
        let (mw, mh) = (w.div_ceil(16), h.div_ceil(16));
        let (step, half) = (mw * 16, mw * 8);
        let mut s = Source { mw, mh, y: vec![0; step * mh * 16], uv: [vec![0; half * mh * 8], vec![0; half * mh * 8]] };
        let mut sums = vec![[0f32; 3]; half];
        for y in 0..mh * 16 {
            let row = &px[y.min(h - 1) * w * n..][..w * n];
            let out = &mut s.y[y * step..][..step];
            if y % 2 == 0 {
                sums.fill([0.0; 3]);
            }
            for (o, p) in out.iter_mut().zip(row.chunks_exact(n)) {
                // Brightness from 16 to 235.
                *o = ((p[0] as u32 * 16829 + p[1] as u32 * 33039 + p[2] as u32 * 6416 + (16 << 16) + (1 << 15)) >> 16) as u8;
            }
            let last = out[w - 1];
            out[w..].fill(last);
            for (x, s) in sums.iter_mut().enumerate() {
                let at = |x: usize| &row[x.min(w - 1) * n..][..3];
                let (a, b) = (at(2 * x), at(2 * x + 1));
                (0..3).for_each(|i| s[i] += (a[i] as u32 + b[i] as u32) as f32);
            }
            if y % 2 == 1 {
                let [u, v] = &mut s.uv;
                for ((c, u), v) in sums.iter().zip(&mut u[y / 2 * half..]).zip(&mut v[y / 2 * half..]) {
                    let [r, g, b] = c.map(|v| v * 0.25);
                    *u = (-0.148_223 * r - 0.290_993 * g + 0.439_216 * b + 128.5) as u8;
                    *v = (0.439_216 * r - 0.367_788 * g - 0.071_427 * b + 128.5) as u8;
                }
            }
        }
        s
    }
}

const WHOLE: [u8; 4] = [DC_PRED, TM_PRED, V_PRED, H_PRED];

/// The bits that tell how all of luma, or the colours, are predicted.
fn whole_bits(m: u8) -> &'static [(bool, u8)] {
    match m {
        DC_PRED => &[(true, 145), (false, 156), (false, 163)],
        V_PRED => &[(true, 145), (false, 156), (true, 163)],
        H_PRED => &[(true, 145), (true, 156), (false, 128)],
        _ => &[(true, 145), (true, 156), (true, 128)],
    }
}

fn colour_bits(m: u8) -> &'static [(bool, u8)] {
    match m {
        DC_PRED => &[(false, 142)],
        V_PRED => &[(true, 142), (false, 114)],
        H_PRED => &[(true, 142), (true, 114), (false, 183)],
        _ => &[(true, 142), (true, 114), (true, 183)],
    }
}

/// The same for a small block: which of its probabilities say what.
const SMALL: [&[(u8, bool)]; 10] = [
    &[(0, false)],
    &[(0, true), (1, false)],
    &[(0, true), (1, true), (2, false)],
    &[(0, true), (1, true), (2, true), (3, false), (4, false)],
    &[(0, true), (1, true), (2, true), (3, true), (6, false)],
    &[(0, true), (1, true), (2, true), (3, false), (4, true), (5, false)],
    &[(0, true), (1, true), (2, true), (3, false), (4, true), (5, true)],
    &[(0, true), (1, true), (2, true), (3, true), (6, true), (7, false)],
    &[(0, true), (1, true), (2, true), (3, true), (6, true), (7, true), (8, false)],
    &[(0, true), (1, true), (2, true), (3, true), (6, true), (7, true), (8, true)],
];

fn price(bits: &[(bool, u8)]) -> f32 {
    bits.iter().map(|(b, p)| fixed().price(*b, *p)).sum::<u32>() as f32
}

struct Encoder<'a> {
    s: &'a Source,
    /// The picture as the decoder will have it, before its filter.
    y: Plane,
    uv: [Plane; 2],
    /// Steps of luma, of its first coefficients, and of colour.
    steps: [Steps; 3],
    costs: Box<Costs>,
    small: Box<[[[f32; 10]; 10]; 10]>,
    /// Whether small blocks may be predicted on their own.
    fine: bool,
}

impl Encoder<'_> {
    /// Finds how to encode a macroblock, and leaves in the planes what the
    /// decoder will have.
    #[inline(always)]
    fn block(&mut self, mx: usize, my: usize, a: &[u8; 9], l: &[u8; 9], above: &mut [u8; 4], beside: &mut [u8; 4]) -> Block {
        let mut b = Block { whole: None, modes: [0; 16], colour: 0, v: [[0; 16]; 25], ends: [0; 25] };
        let (px, py) = (mx * 16, my * 16);
        let (step, price16, price8) = (self.s.mw * 16, self.steps[0].price, self.steps[2].price);
        let f = fixed();

        // All of luma together.
        let mut best = (f32::INFINITY, 0u8, [[0f32; 16]; 16]);
        for m in WHOLE {
            self.y.square(px, py, 16, m);
            let mut c = [[0f32; 16]; 16];
            for (i, c) in c.iter_mut().enumerate() {
                let (x, y) = (px + (i & 3) * 4, py + (i >> 2) * 4);
                *c = transform(&left(&self.s.y, y * step + x, step, &self.y.d, self.y.at(x, y), self.y.step));
            }
            let mut cost = price16 * price(whole_bits(m));
            let firsts: Square = std::array::from_fn(|i| c[i][0]);
            let (v, end, _) = round(&gather(&firsts), &self.steps[1], 0);
            cost += price16 * self.costs.block(f, 1, (a[8] + l[8]) as usize, 0, &v, end) as f32;
            let back = spread(&unround(&v, &self.steps[1], 0, end));
            cost += firsts.iter().zip(back).map(|(a, b)| (a - b as f32).powi(2)).sum::<f32>();
            let (mut a, mut l) = (*a, *l);
            for (i, c) in c.iter().enumerate() {
                if cost >= best.0 {
                    break;
                }
                let (v, end, off) = round(c, &self.steps[0], 1);
                cost += off + price16 * self.costs.block(f, 0, (a[i & 3] + l[i >> 2]) as usize, 1, &v, end) as f32;
                (a[i & 3], l[i >> 2]) = ((end > 1) as u8, (end > 1) as u8);
            }
            if cost < best.0 {
                best = (cost, m, c);
            }
        }

        // Each small block on its own.
        let flat = best.2.iter().all(|c| c[1..].iter().all(|v| v.abs() < 0.5 * self.steps[0].step[1]));
        if self.fine && !flat {
            let mut cost = price16 * price(&[(false, 145)]);
            let (mut a, mut l, mut up, mut before) = (*a, *l, *above, *beside);
            let right = corner(&self.y, px, py, mx + 1 == self.s.mw);
            for i in 0..16 {
                let (x, y) = (px + (i & 3) * 4, py + (i >> 2) * 4);
                let (at, src) = (self.y.at(x, y), y * step + x);
                let t = at - self.y.step;
                let r = if i & 3 == 3 { right } else { self.y.d[t + 4..t + 8].try_into().unwrap() };
                let bits = self.small[up[i & 3] as usize][before[i >> 2] as usize];
                // The likeliest modes by how large their coefficients are.
                let mut tried: [(f32, u8, Square); 10] = std::array::from_fn(|m| {
                    self.y.small(at, m as u8, r);
                    let c = transform(&left(&self.s.y, src, step, &self.y.d, at, self.y.step));
                    (c.iter().map(|v| v.abs()).sum::<f32>() * self.steps[0].step[1] * 0.25 + price16 * bits[m], m as u8, c)
                });
                for k in 0..3 {
                    let least = (k..10).min_by(|a, b| tried[*a].0.total_cmp(&tried[*b].0)).unwrap_or(k);
                    tried.swap(k, least);
                }
                let ctx = (a[i & 3] + l[i >> 2]) as usize;
                let mut own = (f32::INFINITY, 0);
                for (k, (_, m, c)) in tried[..3].iter().enumerate() {
                    let (v, end, off) = round(c, &self.steps[0], 0);
                    let sum = off + price16 * (bits[*m as usize] + self.costs.block(f, 3, ctx, 0, &v, end) as f32);
                    if sum < own.0 {
                        own = (sum, k);
                    }
                }
                cost += own.0;
                if cost >= best.0 {
                    break;
                }
                let (_, m, c) = &tried[own.1];
                let (v, end) = weigh(c, &self.steps[0], 0, &self.costs, 3, ctx);
                self.y.small(at, *m, r);
                add(&unround(&v, &self.steps[0], 0, end), end, &mut self.y, at);
                (b.modes[i], b.v[i], b.ends[i]) = (*m, v, end as u8);
                (a[i & 3], l[i >> 2]) = ((end > 0) as u8, (end > 0) as u8);
                (up[i & 3], before[i >> 2]) = (*m, *m);
            }
            if cost < best.0 {
                best.0 = -1.0;
                (*above, *beside) = (up, before);
            }
        }
        if best.0 >= 0.0 {
            let (_, m, c) = &best;
            b.whole = Some(*m);
            (*above, *beside) = ([*m; 4], [*m; 4]);
            self.y.square(px, py, 16, *m);
            let firsts: Square = std::array::from_fn(|i| c[i][0]);
            let (v, end) = weigh(&gather(&firsts), &self.steps[1], 0, &self.costs, 1, (a[8] + l[8]) as usize);
            (b.v[FIRSTS], b.ends[FIRSTS]) = (v, end as u8);
            let back = spread(&unround(&v, &self.steps[1], 0, end));
            let (mut a, mut l) = (*a, *l);
            for i in 0..16 {
                let (v, end) = weigh(&c[i], &self.steps[0], 1, &self.costs, 0, (a[i & 3] + l[i >> 2]) as usize);
                (a[i & 3], l[i >> 2]) = ((end > 1) as u8, (end > 1) as u8);
                let mut c = unround(&v, &self.steps[0], 1, end);
                c[0] = back[i];
                let at = self.y.at(px + (i & 3) * 4, py + (i >> 2) * 4);
                add(&c, end, &mut self.y, at);
                (b.v[i], b.ends[i]) = (v, end as u8);
            }
        }

        // The colours.
        let half = step / 2;
        let mut best = (f32::INFINITY, 0u8, [[0f32; 16]; 8]);
        for m in WHOLE {
            let mut cost = price8 * price(colour_bits(m));
            let mut c = [[0f32; 16]; 8];
            let (mut a, mut l) = (*a, *l);
            for (i, c) in c.iter_mut().enumerate() {
                let p = &mut self.uv[i >> 2];
                if i & 3 == 0 {
                    p.square(mx * 8, my * 8, 8, m);
                }
                let (x, y) = (mx * 8 + (i & 1) * 4, my * 8 + (i >> 1 & 1) * 4);
                *c = transform(&left(&self.s.uv[i >> 2], y * half + x, half, &p.d, p.at(x, y), p.step));
                let (v, end, off) = round(c, &self.steps[2], 0);
                let (x, y) = place(16 + i);
                cost += off + price8 * self.costs.block(f, 2, (a[x] + l[y]) as usize, 0, &v, end) as f32;
                (a[x], l[y]) = ((end > 0) as u8, (end > 0) as u8);
            }
            if cost < best.0 {
                best = (cost, m, c);
            }
        }
        b.colour = best.1;
        self.uv.iter_mut().for_each(|p| p.square(mx * 8, my * 8, 8, best.1));
        let (mut a, mut l) = (*a, *l);
        for (i, c) in best.2.iter().enumerate() {
            let (x, y) = place(16 + i);
            let (v, end) = weigh(c, &self.steps[2], 0, &self.costs, 2, (a[x] + l[y]) as usize);
            (a[x], l[y]) = ((end > 0) as u8, (end > 0) as u8);
            let p = &mut self.uv[i >> 2];
            let at = p.at(mx * 8 + (i & 1) * 4, my * 8 + (i >> 1 & 1) * 4);
            add(&unround(&v, &self.steps[2], 0, end), end, p, at);
            (b.v[16 + i], b.ends[16 + i]) = (v, end as u8);
        }
        b
    }

    /// Encodes all, counting what there is to tell.
    #[inline(always)]
    fn all(&mut self, counts: &mut Counts) -> Vec<Block> {
        let (mw, mh) = (self.s.mw, self.s.mh);
        let mut out = Vec::with_capacity(mw * mh);
        let mut above = vec![([0u8; 9], [0u8; 4]); mw];
        // The costs follow what was seen, a few times on the way.
        let each = mh.div_ceil(12).max((64 / mw.max(1)).max(1));
        for my in 0..mh {
            if my > 0 && my % each == 0 {
                self.costs = Costs::new(&learnt(counts).0);
            }
            let mut beside = ([0u8; 9], [0u8; 4]);
            for (mx, (a, up)) in above.iter_mut().enumerate() {
                let b = self.block(mx, my, a, &beside.0, up, &mut beside.1);
                if b.empty() {
                    b.pass(a, &mut beside.0);
                } else {
                    b.tell(counts, a, &mut beside.0);
                }
                out.push(b);
            }
        }
        out
    }
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2,fma")]
fn all_avx2(e: &mut Encoder, counts: &mut Counts) -> Vec<Block> {
    e.all(counts)
}

/// The probabilities that suit what was counted, where telling them pays,
/// and which these are.
fn learnt(counts: &Counts) -> (Box<Probs>, Box<[[[[bool; 11]; 3]; 8]; 4]>) {
    let f = fixed();
    let mut p = Box::new(COEFFS);
    let mut new = Box::new([[[[false; 11]; 3]; 8]; 4]);
    for t in 0..4 {
        for b in 0..8 {
            for k in 0..3 {
                for n in 0..11 {
                    let [no, yes] = counts[t][b][k][n];
                    if no + yes == 0 {
                        continue;
                    }
                    let own = ((no as u64 * 256 + (no + yes) as u64 / 2) / (no + yes) as u64).clamp(1, 255) as u8;
                    let cost = |p: u8| no as u64 * f.price(false, p) as u64 + yes as u64 * f.price(true, p) as u64;
                    let u = UPDATE[t][b][k][n];
                    let (stay, change) = (cost(p[t][b][k][n]) + f.price(false, u) as u64, cost(own) + f.price(true, u) as u64 + 8 * 256);
                    if change < stay {
                        p[t][b][k][n] = own;
                        new[t][b][k][n] = true;
                    }
                }
            }
        }
    }
    (p, new)
}

/// The place in the tables of steps for a quality from 0 to 100.
fn place_of(quality: u8) -> i32 {
    const AT: [i32; 21] = [127, 78, 68, 61, 55, 51, 47, 43, 40, 37, 34, 32, 29, 27, 25, 23, 18, 13, 8, 4, 0];
    let (i, r) = (quality.min(100) as usize / 5, quality.min(100) as i32 % 5);
    if r == 0 { AT[i] } else { (AT[i] * (5 - r) + AT[i + 1] * r + 2) / 5 }
}

/// The strength of the filter that leaves the picture most like the source,
/// tried on some rows of macroblocks.
fn strength(e: &Encoder, blocks: &[Block], q: i32) -> u32 {
    const ROWS: usize = 3;
    let (mw, step) = (e.s.mw, e.y.step);
    let guess = AC[q as usize] as u32 * 3 / 10;
    let mut best = (u64::MAX, 0);
    let mut tried = Vec::new();
    for level in [0, guess / 2, guess, guess * 3 / 2, guess * 2].map(|l| l.min(63)) {
        if tried.contains(&level) {
            continue;
        }
        tried.push(level);
        let mut off = 0;
        for from in (0..e.s.mh).step_by((e.s.mh / 4).max(ROWS)) {
            let rows = ROWS.min(e.s.mh - from);
            let mut y = Plane { d: e.y.d[from * 16 * step..][..(rows * 16 + 1) * step].to_vec(), step };
            let all: Vec<Strength> = blocks[from * mw..][..rows * mw].iter().map(|b| settings(level as i32, 0, b.whole.is_none() || !b.empty())).collect();
            if level > 0 {
                soften(&mut y, &mut [], &all, mw, false);
            }
            for r in 0..rows * 16 {
                let (a, b) = (&y.d[y.at(0, r)..][..mw * 16], &e.s.y[(from * 16 + r) * mw * 16..][..mw * 16]);
                off += a.iter().zip(b).map(|(a, b)| (*a as i32 - *b as i32).pow(2) as u32).sum::<u32>() as u64;
            }
        }
        if off < best.0 {
            best = (off, level);
        }
    }
    best.1
}

/// Encodes pixels of `n` bytes, the first three being RGB; at most 16383
/// each way.
pub fn encode(w: usize, h: usize, n: usize, px: &[u8], quality: u8) -> Vec<u8> {
    let s = Source::new(w, h, n, px);
    let q = place_of(quality);
    // The first coefficients of colour have smaller steps: the eye sees when
    // a whole area is off.
    let deltas = [0, 0, 0, -q.min(6), 0];
    let at = |t: &[u16; 128], i: usize| t[(q + deltas[i]).max(0) as usize] as i32;
    let price = 0.07 / 256.0 * (at(&AC, 0) * at(&AC, 0)) as f32;
    let steps = [
        Steps::new([at(&DC, 0), at(&AC, 0)], price),
        // Squares of these count four times.
        Steps::new([at(&DC, 1) * 2, (at(&AC, 2) * 155 / 100).max(8)], 4.0 * price),
        Steps::new([at(&DC, 3).min(132), at(&AC, 4)], 0.3 * price),
    ];
    let mut fine = true;
    loop {
        let mut e = Encoder {
            s: &s,
            y: Plane::new(s.mw * 16, s.mh * 16, 4),
            uv: std::array::from_fn(|_| Plane::new(s.mw * 8, s.mh * 8, 0)),
            steps,
            costs: Costs::new(&COEFFS),
            small: Box::new(std::array::from_fn(|a| std::array::from_fn(|l| std::array::from_fn(|m| SMALL[m].iter().map(|(i, b)| fixed().price(*b, MODES[a][l][*i as usize])).sum::<u32>() as f32)))),
            fine,
        };
        let mut counts: Box<Counts> = Box::new([[[[[0; 2]; 11]; 3]; 8]; 4]);
        #[cfg(target_arch = "x86_64")]
        let blocks = if std::arch::is_x86_feature_detected!("avx2") && std::arch::is_x86_feature_detected!("fma") {
            // SAFETY: the processor has both.
            unsafe { all_avx2(&mut e, &mut counts) }
        } else {
            e.all(&mut counts)
        };
        #[cfg(not(target_arch = "x86_64"))]
        let blocks = e.all(&mut counts);
        let level = strength(&e, &blocks, q);
        if let Some(d) = write(w, h, &s, &blocks, &counts, q as u32, &deltas, level) {
            return d;
        }
        // The part with the modes has at most half a megabyte.
        fine = false;
    }
}

/// The file's stream, unless its first part is too long.
fn write(w: usize, h: usize, s: &Source, blocks: &[Block], counts: &Counts, q: u32, deltas: &[i32; 5], level: u32) -> Option<Vec<u8>> {
    let (probs, new) = learnt(counts);
    let mut c = Coder::new();
    // Colours, no segments, the filter and its strength, one stream.
    c.bits(0, 2);
    c.bits(0, 1);
    c.bits(0, 1);
    c.bits(level, 6);
    c.bits(0, 3);
    c.bits(0, 1);
    c.bits(0, 2);
    c.bits(q, 7);
    for d in deltas {
        c.bits((*d != 0) as u32, 1);
        if *d != 0 {
            c.bits(d.unsigned_abs(), 4);
            c.bits((*d < 0) as u32, 1);
        }
    }
    c.bits(0, 1);
    for ((p, new), u) in probs.iter().flatten().flatten().flatten().zip(new.iter().flatten().flatten().flatten()).zip(UPDATE.iter().flatten().flatten().flatten()) {
        c.put(*new, *u);
        if *new {
            c.bits(*p as u32, 8);
        }
    }
    let empty = blocks.iter().filter(|b| b.empty()).count();
    let full = ((blocks.len() - empty) * 255 / blocks.len()).clamp(1, 255) as u8;
    c.bits((empty > 0) as u32, 1);
    if empty > 0 {
        c.bits(full as u32, 8);
    }
    let mut t = Coder::new();
    let mut above = vec![([0u8; 9], [0u8; 4]); s.mw];
    for row in blocks.chunks(s.mw) {
        let mut beside = ([0u8; 9], [0u8; 4]);
        for (b, (a, up)) in row.iter().zip(&mut above) {
            if empty > 0 {
                c.put(b.empty(), full);
            }
            if let Some(m) = b.whole {
                whole_bits(m).iter().for_each(|(b, p)| c.put(*b, *p));
                (*up, beside.1) = ([m; 4], [m; 4]);
            } else {
                c.put(false, 145);
                for (i, m) in b.modes.iter().enumerate() {
                    let (u, l) = (&mut up[i & 3], &mut beside.1[i >> 2]);
                    let p = &MODES[*u as usize][*l as usize];
                    SMALL[*m as usize].iter().for_each(|(i, b)| c.put(*b, p[*i as usize]));
                    (*u, *l) = (*m, *m);
                }
            }
            colour_bits(b.colour).iter().for_each(|(b, p)| c.put(*b, *p));
            if b.empty() {
                b.pass(a, &mut beside.0);
            } else {
                b.tell(&mut Writer(&mut t, &probs), a, &mut beside.0);
            }
        }
    }
    let (first, rest) = (c.end(), t.end());
    if first.len() >= 1 << 19 {
        return None;
    }
    let mut out = Vec::with_capacity(first.len() + rest.len() + 10);
    out.extend_from_slice(&((first.len() as u32) << 5 | 1 << 4).to_le_bytes()[..3]);
    out.extend([0x9D, 1, 0x2A]);
    out.extend((w as u16).to_le_bytes());
    out.extend((h as u16).to_le_bytes());
    out.extend(first);
    out.extend(rest);
    Some(out)
}
