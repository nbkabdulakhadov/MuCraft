//! JPEG encoder (ITU-T T.81): baseline and progressive, with Huffman codes
//! made for each file, chroma at full or half size, gray, RGB and CMYK.

use super::{err, JpegError, ZIGZAG};
use crate::codec::simd::nonzero;
use crate::codec::{par_bands, par_map};
use crate::filter::deflate::build_lengths;
use std::ops::{Add, Mul, Sub};

/// The most pixels that a JPEG file has each way.
pub const LARGEST: usize = 65535;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct EncodeOptions {
    /// 1 to 100, meaning what it does for the IJG library.
    pub quality: u8,
    /// Several passes over the picture, each adding detail; smaller, slower.
    pub progressive: bool,
    /// Colour at the full size of the picture, not at half of it. Unless
    /// said, from quality 90 up.
    pub full_chroma: Option<bool>,
    /// Pixels to an inch; 0 when not known.
    pub dpi: u16,
}

impl Default for EncodeOptions {
    fn default() -> Self {
        EncodeOptions { quality: 90, progressive: false, full_chroma: None, dpi: 0 }
    }
}

/// The tables of annex K, for brightness and for colour.
const LUMA: [u8; 64] = [
    16, 11, 10, 16, 24, 40, 51, 61, 12, 12, 14, 19, 26, 58, 60, 55, 14, 13, 16, 24, 40, 57, 69, 56, 14, 17, 22, 29, 51, 87, 80, 62, 18, 22, 37, 56, 68, 109, 103,
    77, 24, 35, 55, 64, 81, 104, 113, 92, 49, 64, 78, 87, 103, 121, 120, 101, 72, 92, 95, 98, 112, 100, 103, 99,
];
const CHROMA: [u8; 64] = [
    17, 18, 24, 47, 99, 99, 99, 99, 18, 21, 26, 66, 99, 99, 99, 99, 24, 26, 56, 99, 99, 99, 99, 99, 47, 66, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99,
    99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99,
];

fn scaled(base: &[u8; 64], quality: u8) -> [u8; 64] {
    let q = quality.clamp(1, 100) as u32;
    let k = if q < 50 { 5000 / q } else { 200 - 2 * q };
    base.map(|b| ((b as u32 * k + 50) / 100).clamp(1, 255) as u8)
}

/// One colour of a picture.
struct Part {
    /// Blocks in an MCU, across and down.
    h: usize,
    v: usize,
    chroma: bool,
    /// Blocks to a row, with those that fill the last MCU, and without.
    stride: usize,
    across: usize,
    down: usize,
    /// Where its blocks start in the blocks of a row of MCUs.
    first: usize,
}

/// A picture as quantised coefficients.
struct Frame {
    w: usize,
    h: usize,
    parts: Vec<Part>,
    /// MCUs across and down.
    mcus: (usize, usize),
    /// Coefficients to a row of MCUs.
    row: usize,
    /// Row after row of MCUs, in each part after part, block after block in
    /// zigzag order.
    data: Vec<i16>,
}

impl Frame {
    fn new(w: usize, h: usize, parts: &[(usize, bool)]) -> Frame {
        let most = parts.iter().map(|p| p.0).max().unwrap_or(1);
        let mcus = (w.div_ceil(8 * most), h.div_ceil(8 * most));
        let mut first = 0;
        let parts: Vec<Part> = parts
            .iter()
            .map(|&(s, chroma)| {
                let size = |n: usize| (n * s).div_ceil(most).div_ceil(8);
                let p = Part { h: s, v: s, chroma, stride: mcus.0 * s, across: size(w), down: size(h), first };
                first += p.stride * p.v;
                p
            })
            .collect();
        Frame { w, h, parts, mcus, row: first * 64, data: vec![0; first * 64 * mcus.1] }
    }

    #[inline(always)]
    fn block(&self, p: &Part, x: usize, y: usize) -> &[i16; 64] {
        let at = y / p.v * self.row + (p.first + y % p.v * p.stride + x) * 64;
        self.data[at..at + 64].try_into().unwrap()
    }
}

// ---------------------------------------------------------------------------
// From pixels to coefficients

/// Eight numbers at once.
#[derive(Clone, Copy)]
struct V([f32; 8]);

macro_rules! each {
    ($t:ident, $f:ident, $op:tt) => {
        impl $t for V {
            type Output = V;
            #[inline(always)]
            fn $f(self, o: V) -> V {
                let mut r = self.0;
                for i in 0..8 {
                    r[i] = r[i] $op o.0[i];
                }
                V(r)
            }
        }
    };
}
each!(Add, add, +);
each!(Sub, sub, -);

impl Mul<f32> for V {
    type Output = V;
    #[inline(always)]
    fn mul(self, k: f32) -> V {
        V(self.0.map(|v| v * k))
    }
}

/// The cosine transform of eight columns (Arai, Agui and Nakajima), each
/// result being larger by its factor in [`FACTOR`].
#[inline(always)]
fn dct(d: [V; 8]) -> [V; 8] {
    let (s0, s1, s2, s3) = (d[0] + d[7], d[1] + d[6], d[2] + d[5], d[3] + d[4]);
    let (d0, d1, d2, d3) = (d[0] - d[7], d[1] - d[6], d[2] - d[5], d[3] - d[4]);
    let (a, b, c, e) = (s0 + s3, s1 + s2, s0 - s3, s1 - s2);
    let z = (e + c) * std::f32::consts::FRAC_1_SQRT_2;
    let (p, q, r) = (d3 + d2, d2 + d1, d1 + d0);
    let z5 = (p - r) * 0.382_683_43;
    let (z2, z4, z3) = (p * 0.541_196_1 + z5, r * 1.306_563 + z5, q * std::f32::consts::FRAC_1_SQRT_2);
    let (y, x) = (d0 + z3, d0 - z3);
    [a + b, y + z4, c + z, x - z2, a - b, x + z2, c - z, y - z4]
}

const FACTOR: [f32; 8] = [1.0, 1.387_039_8, 1.306_563, 1.175_875_6, 1.0, 0.785_694_96, 0.541_196_1, 0.275_899_38];

/// Where the coefficients are that a file has in zigzag order: the transform
/// leaves them with rows and columns exchanged.
const PLACE: [u8; 64] = {
    let mut t = [0; 64];
    let mut k = 0;
    while k < 64 {
        t[k] = (ZIGZAG[k] % 8 * 8 + ZIGZAG[k] / 8) as u8;
        k += 1;
    }
    t
};

/// What to multiply the results of the transform by.
fn divisors(q: &[u8; 64]) -> [[f32; 8]; 8] {
    std::array::from_fn(|u| std::array::from_fn(|v| 1.0 / (q[v * 8 + u] as f32 * FACTOR[u] * FACTOR[v] * 8.0)))
}

/// Transforms and quantises a block of samples around zero into one of zeros.
#[inline(always)]
fn block(s: &[f32], stride: usize, q: &[[f32; 8]; 8], out: &mut [i16; 64]) {
    // Most of a page is empty.
    if (0..8).all(|r| s[r * stride..r * stride + 8].iter().fold(0, |d, v| d | (v.to_bits() ^ s[0].to_bits())) == 0) {
        out[0] = (s[0] * 64.0 * q[0][0]).round_ties_even() as i16;
        return;
    }
    let d = dct(std::array::from_fn(|r| V(s[r * stride..r * stride + 8].try_into().unwrap())));
    let d = dct(std::array::from_fn(|r| V(std::array::from_fn(|c| d[c].0[r]))));
    let mut n = [0i16; 64];
    for ((o, d), q) in n.as_chunks_mut::<8>().0.iter_mut().zip(&d).zip(q) {
        for i in 0..8 {
            // Adding 1.5 · 2²³ leaves the nearest whole number in the low bits.
            o[i] = (d.0[i] * q[i] + 12_582_912.0).to_bits() as i16;
        }
    }
    for (o, p) in out.iter_mut().zip(PLACE) {
        *o = n[p as usize & 63];
    }
}

/// The pixels to be encoded.
struct Source<'a> {
    w: usize,
    h: usize,
    /// Bytes to a pixel: 1, 3 or 4.
    n: usize,
    px: &'a [u8],
}

/// Samples of a row of MCUs, part after part.
#[inline(always)]
fn samples(s: &Source, f: &Frame, row: usize, planes: &mut [Vec<f32>; 4], lines: &mut [Vec<f32>; 2]) {
    let most = f.parts[0].v;
    let width = f.mcus.0 * 8 * most;
    let [luma, blue, red, black] = planes;
    let [cb, cr] = lines;
    for l in 0..8 * most {
        let y = (row * 8 * most + l).min(s.h - 1);
        let src = &s.px[y * s.w * s.n..][..s.w * s.n];
        let fill = |d: &mut [f32]| {
            let last = d[s.w - 1];
            d[s.w..].fill(last);
        };
        let luma = &mut luma[l * width..][..width];
        if s.n == 1 {
            luma.iter_mut().zip(src).for_each(|(o, v)| *o = *v as f32 - 128.0);
            fill(luma);
            continue;
        }
        let ycc = |r: f32, g: f32, b: f32| (0.299 * r + 0.587 * g + 0.114 * b - 128.0, -0.168_735_9 * r - 0.331_264_1 * g + 0.5 * b, 0.5 * r - 0.418_687_6 * g - 0.081_312_4 * b);
        let out = luma.iter_mut().zip(cb.iter_mut()).zip(cr.iter_mut());
        if s.n == 3 {
            for (((y, cb), cr), c) in out.zip(src.as_chunks::<3>().0) {
                (*y, *cb, *cr) = ycc(c[0] as f32, c[1] as f32, c[2] as f32);
            }
        } else {
            let black = &mut black[l * width..][..width];
            for ((((y, cb), cr), k), c) in out.zip(black.iter_mut()).zip(src.as_chunks::<4>().0) {
                (*y, *cb, *cr) = ycc(255.0 - c[0] as f32, 255.0 - c[1] as f32, 255.0 - c[2] as f32);
                *k = c[3] as f32 - 128.0;
            }
            fill(black);
        }
        fill(luma);
        for (plane, line) in [&mut *blue, &mut *red].into_iter().zip([&mut *cb, &mut *cr]) {
            fill(line);
            if most == 1 {
                plane[l * width..][..width].copy_from_slice(line);
                continue;
            }
            let half = &mut plane[l / 2 * (width / 2)..][..width / 2];
            for (o, c) in half.iter_mut().zip(line.as_chunks::<2>().0) {
                let v = (c[0] + c[1]) * 0.25;
                *o = if l % 2 == 0 { v } else { *o + v };
            }
        }
    }
}

/// Fills whole rows of MCUs, from row `first`.
#[inline(always)]
fn fill(s: &Source, f: &Frame, q: &[[[f32; 8]; 8]; 2], first: usize, out: &mut [i16]) {
    let size = f.mcus.0 * f.parts[0].h * 8;
    let mut planes: [Vec<f32>; 4] = std::array::from_fn(|i| vec![0.0; f.parts.get(i).map_or(0, |p| p.stride * p.v * 64)]);
    let mut lines: [Vec<f32>; 2] = std::array::from_fn(|_| vec![0.0; size]);
    for (i, out) in out.chunks_exact_mut(f.row).enumerate() {
        samples(s, f, first + i, &mut planes, &mut lines);
        let mut blocks = out.as_chunks_mut::<64>().0.iter_mut();
        for (p, plane) in f.parts.iter().zip(&planes) {
            let stride = p.stride * 8;
            for y in 0..p.v {
                for x in 0..p.stride {
                    if let Some(b) = blocks.next() {
                        block(&plane[y * 8 * stride + x * 8..], stride, &q[p.chroma as usize], b);
                    }
                }
            }
        }
    }
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2,fma")]
fn fill_avx2(s: &Source, f: &Frame, q: &[[[f32; 8]; 8]; 2], first: usize, out: &mut [i16]) {
    fill(s, f, q, first, out)
}

// ---------------------------------------------------------------------------
// From coefficients to symbols

/// What is to be written: from the top, 3 bits for the table ([`RAW`]: no
/// symbol), 8 for the symbol, 5 for how many bits follow it, 16 with these.
type Token = u32;
const RAW: u32 = 7;

#[inline(always)]
fn token(table: u32, symbol: u32, len: u32, bits: u32) -> Token {
    table << 29 | symbol << 21 | len << 16 | bits
}

/// How many bits a number takes, and these: those of negative ones are the
/// other way round.
#[inline(always)]
fn sized(v: i32) -> (u32, u32) {
    let n = 32 - v.unsigned_abs().leading_zeros();
    (n, (v + (v >> 31)) as u32 & ((1 << n) - 1))
}

/// A pass over the picture.
#[derive(Clone, Debug, PartialEq)]
struct Scan {
    parts: Vec<usize>,
    /// The coefficients from and to.
    from: usize,
    to: usize,
    /// The bit that was sent last (0: none was) and the one sent now.
    before: u32,
    now: u32,
}

/// The passes of a progressive file: what matters most comes first.
fn passes(f: &Frame) -> Vec<Scan> {
    let all: Vec<usize> = (0..f.parts.len()).collect();
    let mut out = vec![Scan { parts: all.clone(), from: 0, to: 0, before: 0, now: 1 }];
    let mut ac = |chroma: bool, from, to, before, now| {
        out.extend(all.iter().filter(|i| f.parts[**i].chroma == chroma).map(|&i| Scan { parts: vec![i], from, to, before, now }));
    };
    ac(false, 1, 5, 0, 2);
    ac(true, 1, 63, 0, 1);
    ac(false, 6, 63, 0, 2);
    ac(false, 1, 63, 2, 1);
    ac(true, 1, 63, 1, 0);
    ac(false, 1, 63, 1, 0);
    out.insert(out.len() - f.parts.len(), Scan { parts: all, from: 0, to: 0, before: 1, now: 0 });
    out
}

/// The tokens of a baseline file for some rows of MCUs.
fn whole(f: &Frame, rows: std::ops::Range<usize>) -> Vec<Token> {
    let mut out = Vec::with_capacity(rows.len() * f.row / 12);
    let mut last: Vec<i32> = f
        .parts
        .iter()
        .map(|p| if rows.start == 0 { 0 } else { f.block(p, p.stride - 1, rows.start * p.v - 1)[0] as i32 })
        .collect();
    for my in rows {
        for mx in 0..f.mcus.0 {
            for (p, last) in f.parts.iter().zip(&mut last) {
                let (dc, ac) = (p.chroma as u32, 2 + p.chroma as u32);
                for i in 0..p.h * p.v {
                    let b = f.block(p, mx * p.h + i % p.h, my * p.v + i / p.h);
                    let (n, bits) = sized(b[0] as i32 - *last);
                    *last = b[0] as i32;
                    out.push(token(dc, n, n, bits));
                    let mut left = nonzero(b) & !1;
                    let mut at = 0;
                    while left != 0 {
                        let k = left.trailing_zeros();
                        left &= left - 1;
                        let mut run = k - at - 1;
                        at = k;
                        while run > 15 {
                            out.push(token(ac, 0xF0, 0, 0));
                            run -= 16;
                        }
                        let (n, bits) = sized(b[k as usize & 63] as i32);
                        out.push(token(ac, run << 4 | n, n, bits));
                    }
                    if at != 63 {
                        out.push(token(ac, 0, 0, 0));
                    }
                }
            }
        }
    }
    out
}

/// Blocks that end early, and bits that go after what tells how many.
#[derive(Default)]
struct Ends {
    run: u32,
    bits: Vec<bool>,
}

fn put_bits(out: &mut Vec<Token>, bits: &[bool]) {
    out.extend(bits.chunks(16).map(|c| token(RAW, 0, c.len() as u32, c.iter().fold(0, |v, b| v << 1 | *b as u32))));
}

impl Ends {
    fn flush(&mut self, out: &mut Vec<Token>) {
        if self.run > 0 {
            let n = self.run.ilog2();
            out.push(token(2, n << 4, n, self.run - (1 << n)));
            self.run = 0;
        }
        put_bits(out, &self.bits);
        self.bits.clear();
    }
}

/// The tokens of one pass of a progressive file.
fn pass(f: &Frame, s: &Scan) -> Vec<Token> {
    let mut out = Vec::new();
    if s.from == 0 {
        let mut last = [0i32; 4];
        let mut dc = |i: usize, x: usize, y: usize| {
            let p = &f.parts[i];
            let v = f.block(p, x, y)[0] as i32 >> s.now;
            if s.before > 0 {
                return out.push(token(RAW, 0, 1, v as u32 & 1));
            }
            let (n, bits) = sized(v - last[i]);
            last[i] = v;
            out.push(token(p.chroma as u32, n, n, bits));
        };
        if let [i] = s.parts[..] {
            (0..f.parts[i].down).for_each(|y| (0..f.parts[i].across).for_each(|x| dc(i, x, y)));
            return out;
        }
        for my in 0..f.mcus.1 {
            for mx in 0..f.mcus.0 {
                for &i in &s.parts {
                    let p = &f.parts[i];
                    (0..p.h * p.v).for_each(|k| dc(i, mx * p.h + k % p.h, my * p.v + k / p.h));
                }
            }
        }
        return out;
    }
    let p = &f.parts[s.parts[0]];
    let within = (u64::MAX >> (63 - s.to)) & (u64::MAX << s.from);
    let mut ends = Ends::default();
    let mut waiting: Vec<bool> = Vec::new();
    for y in 0..p.down {
        for x in 0..p.across {
            let b = f.block(p, x, y);
            let mut left = nonzero(b) & within;
            // Leaves those that are zero as far as they are sent now.
            let mut fresh = 0u64;
            let mut m = left;
            while m != 0 {
                let k = m.trailing_zeros();
                m &= m - 1;
                match b[k as usize & 63].unsigned_abs() >> s.now {
                    0 => left &= !(1 << k),
                    1 => fresh |= 1 << k,
                    _ => {}
                }
            }
            if s.before == 0 {
                let mut at = s.from as u32;
                while left != 0 {
                    let k = left.trailing_zeros();
                    left &= left - 1;
                    ends.flush(&mut out);
                    let mut run = k - at;
                    at = k + 1;
                    while run > 15 {
                        out.push(token(2, 0xF0, 0, 0));
                        run -= 16;
                    }
                    let v = b[k as usize & 63] as i32;
                    let (n, bits) = sized((v.abs() >> s.now) * v.signum());
                    out.push(token(2, run << 4 | n, n, bits));
                }
                ends.run += (at <= s.to as u32) as u32;
            } else {
                // Zeros between, not counting those that were sent before.
                let (mut run, mut at) = (0, s.from as u32);
                while left != 0 {
                    let k = left.trailing_zeros();
                    left &= left - 1;
                    run += k - at;
                    at = k + 1;
                    // Behind the last fresh one no zeros are told.
                    while run > 15 && fresh != 0 {
                        ends.flush(&mut out);
                        out.push(token(2, 0xF0, 0, 0));
                        put_bits(&mut out, &waiting);
                        waiting.clear();
                        run -= 16;
                    }
                    let v = b[k as usize & 63];
                    if fresh >> k & 1 == 0 {
                        waiting.push(v.unsigned_abs() >> s.now & 1 == 1);
                        continue;
                    }
                    fresh &= !(1 << k);
                    ends.flush(&mut out);
                    out.push(token(2, run << 4 | 1, 1, (v > 0) as u32));
                    put_bits(&mut out, &waiting);
                    waiting.clear();
                    run = 0;
                }
                if at <= s.to as u32 || run > 0 || !waiting.is_empty() {
                    ends.run += 1;
                    ends.bits.append(&mut waiting);
                }
            }
            if ends.run == 0x7FFF {
                ends.flush(&mut out);
            }
        }
    }
    ends.flush(&mut out);
    out
}

// ---------------------------------------------------------------------------
// Writing

/// A Huffman code: how many symbols have codes of each length, the symbols,
/// and for each symbol its code and, in the low bits, the length of that.
struct Code {
    counts: [u8; 16],
    symbols: Vec<u8>,
    codes: [u32; 256],
}

impl Code {
    fn new(freq: &[u32; 256]) -> Code {
        // One more symbol gets the code of ones only, which is not allowed.
        let mut all = [1u32; 257];
        all[..256].copy_from_slice(freq);
        let mut lens = [0u8; 257];
        build_lengths(&all, 16, &mut lens);
        let mut lengths: Vec<u8> = lens.into_iter().filter(|l| *l > 0).collect();
        lengths.sort_unstable();
        let mut symbols: Vec<u8> = (0..=255).filter(|s| freq[*s as usize] > 0).collect();
        symbols.sort_by_key(|s| std::cmp::Reverse(freq[*s as usize]));
        let mut c = Code { counts: [0; 16], symbols, codes: [0; 256] };
        let (mut code, mut before) = (0u32, 0);
        for (s, l) in c.symbols.iter().zip(lengths) {
            code <<= l - before;
            before = l;
            c.counts[l as usize - 1] += 1;
            c.codes[*s as usize] = code << 5 | l as u32;
            code += 1;
        }
        c
    }
}

struct Bits {
    out: Vec<u8>,
    acc: u64,
    n: u32,
}

impl Bits {
    /// Appends up to 32 bits.
    #[inline(always)]
    fn put(&mut self, v: u32, len: u32) {
        self.acc = self.acc << len | v as u64;
        self.n += len;
        if self.n >= 32 {
            self.n -= 32;
            let w = (self.acc >> self.n) as u32;
            // Whether one of the bytes is FF, which a zero has to follow.
            if (!w).wrapping_sub(0x0101_0101) & w & 0x8080_8080 == 0 {
                self.out.extend_from_slice(&w.to_be_bytes());
            } else {
                w.to_be_bytes().into_iter().for_each(|b| self.byte(b));
            }
        }
    }

    fn byte(&mut self, b: u8) {
        self.out.push(b);
        if b == 0xFF {
            self.out.push(0);
        }
    }

    /// Fills the last byte with ones.
    fn end(mut self) -> Vec<u8> {
        self.put(0x7F, 7);
        while self.n >= 8 {
            self.n -= 8;
            self.byte((self.acc >> self.n) as u8);
        }
        self.out
    }
}

fn marker(out: &mut Vec<u8>, m: u8, body: &[u8]) {
    out.extend([0xFF, m]);
    out.extend((body.len() as u16 + 2).to_be_bytes());
    out.extend(body);
}

/// Writes the tables of a scan, its head and what is in it.
fn write_scan(out: &mut Vec<u8>, f: &Frame, s: &Scan, tokens: &[Vec<Token>]) {
    let mut freq = [[0u32; 256]; 8];
    for t in tokens.iter().flatten() {
        freq[(t >> 29) as usize][(t >> 21) as usize & 255] += 1;
    }
    let mut codes = [[0u32; 256]; 8];
    let mut tables = Vec::new();
    for (i, freq) in freq[..4].iter().enumerate().filter(|(_, f)| f.iter().any(|n| *n > 0)) {
        let c = Code::new(freq);
        tables.push([0x00, 0x01, 0x10, 0x11][i]);
        tables.extend(c.counts);
        tables.extend(c.symbols);
        codes[i] = c.codes;
    }
    if !tables.is_empty() {
        marker(out, 0xC4, &tables);
    }
    let mut head = vec![s.parts.len() as u8];
    for &i in &s.parts {
        // A pass over one part has its only table in the first place.
        let c = f.parts[i].chroma as u8;
        head.extend([i as u8 + 1, if s.from > 0 { 0 } else { c << 4 | c }]);
    }
    head.extend([s.from as u8, s.to as u8, (s.before << 4 | s.now) as u8]);
    marker(out, 0xDA, &head);
    let mut bits = Bits { out: std::mem::take(out), acc: 0, n: 0 };
    for t in tokens.iter().flatten() {
        let (c, len) = (codes[(t >> 29) as usize][(t >> 21) as usize & 255], t >> 16 & 31);
        bits.put((c >> 5) << len | (t & 0xFFFF), (c & 31) + len);
    }
    *out = bits.end();
}

/// Encodes `n` bytes a pixel: gray, RGB, or CMYK with 255 being full ink.
pub fn encode(w: usize, h: usize, n: usize, px: &[u8], o: &EncodeOptions) -> Result<Vec<u8>, JpegError> {
    if w == 0 || h == 0 || w > LARGEST || h > LARGEST {
        return err("JPEG files have from 1 to 65535 pixels each way");
    }
    if !matches!(n, 1 | 3 | 4) || px.len() < w * h * n {
        return err("not enough pixels");
    }
    let full = o.full_chroma.unwrap_or(o.quality >= 90);
    let s = if full { 1 } else { 2 };
    let mut f = match n {
        1 => Frame::new(w, h, &[(1, false)]),
        3 => Frame::new(w, h, &[(s, false), (1, true), (1, true)]),
        _ => Frame::new(w, h, &[(s, false), (1, true), (1, true), (s, false)]),
    };
    let tables = [scaled(&LUMA, o.quality), scaled(&CHROMA, o.quality)];
    let q = [divisors(&tables[0]), divisors(&tables[1])];
    let source = Source { w, h, n, px };
    let mut data = std::mem::take(&mut f.data);
    par_bands(&mut data, f.row, 8, |first, band| {
        #[cfg(target_arch = "x86_64")]
        if std::arch::is_x86_feature_detected!("avx2") && std::arch::is_x86_feature_detected!("fma") {
            // SAFETY: the processor has both.
            return unsafe { fill_avx2(&source, &f, &q, first, band) };
        }
        fill(&source, &f, &q, first, band)
    });
    f.data = data;

    let mut out = Vec::with_capacity(w * h * n / 8 + 1024);
    out.extend([0xFF, 0xD8]);
    if n == 4 {
        // Inks as a picture of brightness and colour, and black.
        marker(&mut out, 0xEE, b"Adobe\0\x64\0\0\0\0\x02");
    } else {
        let [a, b] = o.dpi.max(1).to_be_bytes();
        marker(&mut out, 0xE0, &[b'J', b'F', b'I', b'F', 0, 1, 1, (o.dpi > 0) as u8, a, b, a, b, 0, 0]);
    }
    for (i, t) in tables.iter().take(if n == 1 { 1 } else { 2 }).enumerate() {
        let body: Vec<u8> = [i as u8].into_iter().chain(ZIGZAG.iter().map(|z| t[*z])).collect();
        marker(&mut out, 0xDB, &body);
    }
    let mut head = vec![8];
    head.extend((h as u16).to_be_bytes());
    head.extend((w as u16).to_be_bytes());
    head.push(n as u8);
    for (i, p) in f.parts.iter().enumerate() {
        head.extend([i as u8 + 1, (p.h << 4 | p.v) as u8, p.chroma as u8]);
    }
    marker(&mut out, if o.progressive { 0xC2 } else { 0xC0 }, &head);
    if o.progressive {
        let scans = passes(&f);
        for (s, t) in scans.iter().zip(par_map(&scans, |s| pass(&f, s))) {
            write_scan(&mut out, &f, s, &[t]);
        }
    } else {
        let rows: Vec<usize> = (0..f.mcus.1).step_by(8).collect();
        let tokens = par_map(&rows, |&r| whole(&f, r..(r + 8).min(f.mcus.1)));
        write_scan(&mut out, &f, &Scan { parts: (0..n).collect(), from: 0, to: 63, before: 0, now: 0 }, &tokens);
    }
    out.extend([0xFF, 0xD9]);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::super::{decode, DecodeOptions};
    use super::*;

    /// A picture with soft shades, hard edges and some noise.
    fn picture(w: usize, h: usize, n: usize) -> Vec<u8> {
        let mut seed = 7u32;
        let mut out = Vec::new();
        for y in 0..h {
            for x in 0..w {
                for c in 0..n {
                    seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12345);
                    let soft = 128.0 + 90.0 * ((x as f32 / 17.0 + c as f32).sin() * (y as f32 / 23.0).cos());
                    let v = if (x / 24 + y / 24) % 5 == 0 { 255.0 * (c == 0) as u8 as f32 } else { soft + (seed >> 28) as f32 };
                    out.push(v as u8);
                }
            }
        }
        out
    }

    fn off(a: &[u8], b: &[u8]) -> f32 {
        assert_eq!(a.len(), b.len());
        a.iter().zip(b).map(|(a, b)| (*a as f32 - *b as f32).powi(2)).sum::<f32>() / a.len() as f32
    }

    #[test]
    fn read_again() {
        for n in [1, 3, 4] {
            for (w, h) in [(1, 1), (7, 9), (16, 16), (17, 33), (200, 130)] {
                let px = picture(w, h, n);
                for full in [true, false] {
                    let mut sizes = Vec::new();
                    let mut all = Vec::new();
                    for progressive in [false, true] {
                        let o = EncodeOptions { quality: 95, progressive, full_chroma: Some(full), dpi: 0 };
                        let file = encode(w, h, n, &px, &o).unwrap();
                        let back = decode(&file, &DecodeOptions::default()).unwrap();
                        assert_eq!((back.width as usize, back.height as usize, back.components as usize, back.truncated), (w, h, n, false));
                        if full || n == 1 {
                            assert!(off(&px, &back.data) < 12.0, "{w}x{h}x{n}: {}", off(&px, &back.data));
                        }
                        sizes.push(file.len());
                        all.push(back.data);
                    }
                    // The same coefficients in another order.
                    assert_eq!(all[0], all[1]);
                    assert!(w < 200 || sizes[1] < sizes[0], "{sizes:?}");
                }
            }
        }
    }

    #[test]
    fn long_runs_of_empty_blocks() {
        let (w, h) = (2000, 2000);
        let mut px = vec![255; w * h];
        px[w * h - 1] = 0;
        px[5 * w + 3] = 0;
        for progressive in [false, true] {
            let file = encode(w, h, 1, &px, &EncodeOptions { quality: 75, progressive, full_chroma: None, dpi: 300 }).unwrap();
            assert!(file.len() < if progressive { 24_000 } else { 16_500 });
            assert_eq!(&file[13..18], [1, 1, 44, 1, 44]);
            assert!(off(&px, &decode(&file, &DecodeOptions::default()).unwrap().data) < 1.0);
        }
    }

    #[test]
    fn wrong_sizes() {
        assert!(encode(0, 5, 1, &[], &EncodeOptions::default()).is_err());
        assert!(encode(70000, 1, 1, &vec![0; 70000], &EncodeOptions::default()).is_err());
        assert!(encode(5, 5, 3, &[0; 10], &EncodeOptions::default()).is_err());
    }
}
