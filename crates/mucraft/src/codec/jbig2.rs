//! JBIG2 decoder (ITU-T T.88): embedded PDF streams and standalone files.
//! Generic regions (arithmetic templates 0–3 with TPGDON, and MMR),
//! refinement regions, symbol dictionaries and text regions (arithmetic and
//! Huffman, including refinement/aggregation), pattern dictionaries and
//! halftone regions, custom Huffman tables, striped pages.

use super::jpx::mq::{Cx, Mq};
use std::cell::Cell;
use std::collections::HashMap;
use std::fmt;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::Arc;

#[derive(Debug, Clone)]
pub struct Jbig2Error(pub String);

impl fmt::Display for Jbig2Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Jbig2Error {}

pub struct Jbig2Bitmap {
    pub width: u32,
    pub height: u32,
    pub stride: usize,
    /// Packed 1-bit rows, MSB first, 1 = black.
    pub data: Vec<u8>,
}

type R<T> = Result<T, Jbig2Error>;

fn err<T>(m: &str) -> R<T> {
    Err(Jbig2Error(m.to_string()))
}

const MAX_PIXELS: u64 = 1 << 30;

// ---------------------------------------------------------------------------
// Bitmaps

#[derive(Clone)]
struct Bitmap {
    w: u32,
    h: u32,
    stride: usize,
    data: Vec<u8>,
}

thread_local! {
    /// What is left of the time that an image may take, in nanoseconds or
    /// so: a few bytes can ask for hours.
    static LEFT: Cell<u64> = const { Cell::new(u64::MAX) };
}

/// How long an image without data may take. Fuzzers, that run slower, take less.
pub static LEAST_TIME: AtomicU64 = AtomicU64::new(700_000_000);

fn allow(data: usize) {
    let least = LEAST_TIME.load(Relaxed);
    LEFT.set(least + (data as u64).min(20_000) * (least / 1400));
}

fn spend(time: u64) -> R<()> {
    match LEFT.get().checked_sub(time) {
        Some(l) => {
            LEFT.set(l);
            Ok(())
        }
        None => err("too much work for so little data"),
    }
}

/// Pixels that may still be decoded when the data has been read.
const BEYOND: u64 = 1 << 21;

impl Bitmap {
    fn new(w: u32, h: u32) -> R<Bitmap> {
        let stride = (w as usize).div_ceil(8);
        let pixels = stride as u64 * 8 * h as u64;
        if pixels > MAX_PIXELS {
            return err("bitmap too large");
        }
        spend(40 + pixels / 2)?;
        Ok(Bitmap { w, h, stride, data: vec![0; stride * h as usize] })
    }

    #[inline]
    fn get(&self, x: i32, y: i32) -> u32 {
        if x < 0 || y < 0 || x >= self.w as i32 || y >= self.h as i32 {
            return 0;
        }
        ((self.data[y as usize * self.stride + (x as usize >> 3)] >> (7 - (x & 7))) & 1) as u32
    }

    #[inline]
    fn set(&mut self, x: u32, y: u32, v: u32) {
        if x >= self.w || y >= self.h {
            return;
        }
        let b = &mut self.data[y as usize * self.stride + (x as usize >> 3)];
        let m = 0x80u8 >> (x & 7);
        if v != 0 {
            *b |= m;
        } else {
            *b &= !m;
        }
    }

    fn fill(&mut self, v: u32) {
        self.data.fill(if v != 0 { 0xFF } else { 0 });
    }

    /// Eight pixels of a row from `x` on; those outside are 0.
    #[inline]
    fn eight(row: &[u8], x: i32) -> u8 {
        let (i, k) = (x >> 3, x & 7);
        let at = |i: i32| usize::try_from(i).ok().and_then(|i| row.get(i)).copied().unwrap_or(0) as u16;
        ((at(i) << 8 | at(i + 1)) >> (8 - k)) as u8
    }

    /// Composes `src` onto self at (x, y) with operator op (0 OR, 1 AND, 2 XOR, 3 XNOR, 4 REPLACE).
    fn compose(&mut self, src: &Bitmap, x: i32, y: i32, op: u8) {
        let (x0, x1) = (x.max(0), x.saturating_add(src.w as i32).min(self.w as i32));
        let (y0, y1) = (y.max(0), y.saturating_add(src.h as i32).min(self.h as i32));
        if x0 >= x1 {
            return;
        }
        for dy in y0..y1 {
            let from = &src.data[(dy - y) as usize * src.stride..][..src.stride];
            let to = &mut self.data[dy as usize * self.stride..][..self.stride];
            for i in x0 >> 3..=(x1 - 1) >> 3 {
                // The pixels of this byte that are in the area.
                let left = 0xFFu8 >> (x0 - i * 8).clamp(0, 7);
                let right = 0xFFu8 << (i * 8 + 8 - x1).clamp(0, 7);
                let mask = left & right;
                let s = Self::eight(from, i * 8 - x);
                let d = &mut to[i as usize];
                let v = match op {
                    0 => *d | s,
                    1 => *d & s,
                    2 => *d ^ s,
                    3 => !(*d ^ s),
                    _ => s,
                };
                *d = *d & !mask | v & mask;
            }
        }
    }

    fn grow_height(&mut self, h: u32, default: u32) -> R<()> {
        if h <= self.h {
            return Ok(());
        }
        if self.stride as u64 * 8 * h as u64 > MAX_PIXELS {
            return err("page too large");
        }
        spend(self.stride as u64 * 4 * (h - self.h) as u64)?;
        self.data.resize(self.stride * h as usize, if default != 0 { 0xFF } else { 0 });
        self.h = h;
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// Arithmetic integer decoding (Annex A)

struct IntCtx {
    cx: Vec<Cx>,
}

impl IntCtx {
    fn new() -> Self {
        IntCtx { cx: vec![Cx::default(); 512] }
    }

    /// Decodes an integer; None = OOB.
    fn decode(&mut self, mq: &mut Mq<'_>) -> Option<i32> {
        let mut prev = 1usize;
        let mut bit = |mq: &mut Mq<'_>, cx: &mut Vec<Cx>| -> u32 {
            let d = mq.decode(&mut cx[prev]);
            prev = if prev < 256 { (prev << 1) | d as usize } else { (((prev << 1) | d as usize) & 511) | 256 };
            d
        };
        let s = bit(mq, &mut self.cx);
        let (nbits, offset) = if bit(mq, &mut self.cx) == 0 {
            (2, 0)
        } else if bit(mq, &mut self.cx) == 0 {
            (4, 4)
        } else if bit(mq, &mut self.cx) == 0 {
            (6, 20)
        } else if bit(mq, &mut self.cx) == 0 {
            (8, 84)
        } else if bit(mq, &mut self.cx) == 0 {
            (12, 340)
        } else {
            (32, 4436)
        };
        let mut v: u64 = 0;
        for _ in 0..nbits {
            v = (v << 1) | bit(mq, &mut self.cx) as u64;
        }
        let v = (v + offset as u64).min(i32::MAX as u64) as i32;
        if s == 1 {
            if v == 0 {
                None
            } else {
                Some(-v)
            }
        } else {
            Some(v)
        }
    }
}

struct IdCtx {
    cx: Vec<Cx>,
    len: u32,
}

impl IdCtx {
    fn new(len: u32) -> Self {
        IdCtx { cx: vec![Cx::default(); 1 << (len.min(24) + 1)], len: len.min(24) }
    }
    fn decode(&mut self, mq: &mut Mq<'_>) -> u32 {
        let mut prev = 1usize;
        for _ in 0..self.len {
            let d = mq.decode(&mut self.cx[prev]);
            prev = (prev << 1) | d as usize;
        }
        (prev - (1 << self.len)) as u32
    }
}

// ---------------------------------------------------------------------------
// Generic region decoding (6.2)

struct GenericParams<'a> {
    w: u32,
    h: u32,
    template: u8,
    tpgdon: bool,
    at: [(i8, i8); 4],
    skip: Option<&'a Bitmap>,
}

/// One row of a generic region in template T. PLAIN: the adaptive pixels are
/// where they are by default.
fn generic_row<const T: u8, const PLAIN: bool>(bm: &mut Bitmap, mq: &mut Mq<'_>, cx: &mut [Cx], p: &GenericParams<'_>, y: i32) {
    let w = bm.w as i32;
    let pixel = |bm: &Bitmap, x: i32, y: i32| bm.get(x, y);
    // The rows above up to 2 and 3 pixels ahead, and this one up to here:
    // the pixel furthest ahead is the lowest bit.
    let mut above2 = pixel(bm, 0, y - 2) << 2 | pixel(bm, 1, y - 2) << 1 | pixel(bm, 2, y - 2);
    let mut above = pixel(bm, 0, y - 1) << 3 | pixel(bm, 1, y - 1) << 2 | pixel(bm, 2, y - 1) << 1 | pixel(bm, 3, y - 1);
    let mut here = 0u32;
    let stride = bm.stride;
    let start = y as usize * stride;
    let (done, now) = bm.data.split_at_mut(start);
    let row = |k: usize| start.checked_sub(k * stride).map_or(&[][..], |a| &done[a..a + stride]);
    let (row1, row2) = (row(1), row(2));
    let bit = |r: &[u8], x: i32| if x < w { (r.get(x as usize >> 3).copied().unwrap_or(0) >> (7 - (x & 7)) & 1) as u32 } else { 0 };
    for x in 0..w {
        let mut v = 0;
        if p.skip.is_none_or(|s| s.get(x, y) == 0) {
            let at = |i: usize| {
                if PLAIN {
                    return match (T, i) {
                        (0 | 1, 0) => above & 1,
                        (0, 1) => above >> 6 & 1,
                        (0, 2) => above2 & 1,
                        (0, _) => above2 >> 4 & 1,
                        _ => above >> 1 & 1,
                    };
                }
                let (ax, ay) = (x + p.at[i].0 as i32, y + p.at[i].1 as i32);
                if ax < 0 || ax >= w || ay < 0 || ay > y {
                    0
                } else if ay == y {
                    // Of this row only what is before.
                    if ax < x { (now[ax as usize >> 3] >> (7 - (ax & 7)) & 1) as u32 } else { 0 }
                } else {
                    (done[ay as usize * stride + (ax as usize >> 3)] >> (7 - (ax & 7)) & 1) as u32
                }
            };
            let ctx = match T {
                0 => at(3) << 15 | (above2 >> 1 & 7) << 12 | at(2) << 11 | at(1) << 10 | (above >> 1 & 31) << 5 | at(0) << 4 | here & 15,
                1 => (above2 & 15) << 9 | (above >> 1 & 31) << 4 | at(0) << 3 | here & 7,
                2 => (above2 >> 1 & 7) << 7 | (above >> 2 & 15) << 3 | at(0) << 2 | here & 3,
                _ => (above >> 2 & 31) << 5 | at(0) << 4 | here & 15,
            };
            v = mq.decode(&mut cx[ctx as usize]);
            now[x as usize >> 3] |= (v as u8) << (7 - (x & 7));
        }
        above2 = above2 << 1 | bit(row2, x + 3);
        above = above << 1 | bit(row1, x + 4);
        here = here << 1 | v;
    }
}

fn decode_generic_arith(mq: &mut Mq<'_>, cx: &mut [Cx], p: &GenericParams<'_>) -> R<Bitmap> {
    let mut bm = Bitmap::new(p.w, p.h)?;
    let sltp_ctx: usize = match p.template {
        0 => 0x9B25,
        1 => 0x0795,
        2 => 0x00E5,
        _ => 0x0195,
    };
    let at: &[(i8, i8)] = match p.template {
        0 => &[(3, -1), (-3, -1), (2, -2), (-2, -2)],
        1 => &[(3, -1)],
        _ => &[(2, -1)],
    };
    let plain = p.at[..at.len()] == *at;
    let rows = match (p.template, plain) {
        (0, true) => generic_row::<0, true>,
        (0, _) => generic_row::<0, false>,
        (1, true) => generic_row::<1, true>,
        (1, _) => generic_row::<1, false>,
        (2, true) => generic_row::<2, true>,
        (2, _) => generic_row::<2, false>,
        (_, true) => generic_row::<3, true>,
        _ => generic_row::<3, false>,
    };
    let mut ltp = 0u32;
    let mut beyond = 0;
    for y in 0..p.h as i32 {
        if mq.spent() {
            beyond += 1 + p.w as u64;
            if beyond > BEYOND {
                break;
            }
        }
        spend(10 + p.w as u64)?;
        if p.tpgdon {
            ltp ^= mq.decode(&mut cx[sltp_ctx]);
            if ltp == 1 {
                if y > 0 {
                    let s = bm.stride;
                    let (a, b) = bm.data.split_at_mut(y as usize * s);
                    b[..s].copy_from_slice(&a[(y as usize - 1) * s..y as usize * s]);
                }
                continue;
            }
        }
        spend(p.w as u64 * 7)?;
        rows(&mut bm, mq, cx, p, y);
    }
    Ok(bm)
}

fn decode_mmr(data: &[u8], w: u32, h: u32) -> R<(Bitmap, usize)> {
    let p = super::ccitt::CcittParams {
        k: -1,
        end_of_line: false,
        encoded_byte_align: false,
        columns: w,
        rows: h,
        end_of_block: true,
        black_is_1: true,
        damaged_rows_before_error: 0,
    };
    let mut bm = Bitmap::new(w, h)?;
    spend(w as u64)?;
    let (rows, used) = super::ccitt::decode_used(data, &p);
    let n = bm.data.len().min(rows.len());
    bm.data[..n].copy_from_slice(&rows[..n]);
    Ok((bm, used))
}

fn gb_context_size(template: u8) -> usize {
    match template {
        0 => 1 << 16,
        1 => 1 << 13,
        _ => 1 << 10,
    }
}

// ---------------------------------------------------------------------------
// Refinement (6.3)

struct RefineParams<'a> {
    w: u32,
    h: u32,
    template: u8,
    reference: &'a Bitmap,
    dx: i32,
    dy: i32,
    tpgron: bool,
    at: [(i8, i8); 2],
}

fn decode_refine(mq: &mut Mq<'_>, cx: &mut [Cx], p: &RefineParams<'_>) -> R<Bitmap> {
    let mut bm = Bitmap::new(p.w, p.h)?;
    let r = p.reference;
    let mut ltp = 0u32;
    let sltp_ctx = if p.template == 0 { 0x0020 } else { 0x0008 };
    let mut beyond = 0;
    for y in 0..p.h as i32 {
        if mq.spent() {
            beyond += 1 + p.w as u64;
            if beyond > BEYOND {
                break;
            }
        }
        spend(10 + p.w as u64 * 30)?;
        if p.tpgron {
            ltp ^= mq.decode(&mut cx[sltp_ctx]);
        }
        for x in 0..p.w as i32 {
            let rx = x - p.dx;
            let ry = y - p.dy;
            if ltp == 1 {
                // Typical prediction: copy when the 3x3 reference is uniform.
                let v = r.get(rx, ry);
                let uniform = (-1..=1).all(|j| (-1..=1).all(|i| r.get(rx + i, ry + j) == v));
                if uniform {
                    if v != 0 {
                        bm.set(x as u32, y as u32, 1);
                    }
                    continue;
                }
            }
            let g = |dx: i32, dy: i32| bm.get(x + dx, y + dy);
            let f = |dx: i32, dy: i32| r.get(rx + dx, ry + dy);
            let ctx = if p.template == 0 {
                let c = (g(0, -1) << 12)
                    | (g(1, -1) << 11)
                    | (g(-1, 0) << 10)
                    | (bm.get(x + p.at[0].0 as i32, y + p.at[0].1 as i32) << 9)
                    | (f(0, -1) << 8)
                    | (f(1, -1) << 7)
                    | (f(-1, 0) << 6)
                    | (f(0, 0) << 5)
                    | (f(1, 0) << 4)
                    | (f(-1, 1) << 3)
                    | (f(0, 1) << 2)
                    | (f(1, 1) << 1)
                    | r.get(rx + p.at[1].0 as i32, ry + p.at[1].1 as i32);
                c as usize
            } else {
                let c = (g(-1, -1) << 9)
                    | (g(0, -1) << 8)
                    | (g(1, -1) << 7)
                    | (g(-1, 0) << 6)
                    | (f(0, -1) << 5)
                    | (f(-1, 0) << 4)
                    | (f(0, 0) << 3)
                    | (f(1, 0) << 2)
                    | (f(0, 1) << 1)
                    | f(1, 1);
                c as usize
            };
            if mq.decode(&mut cx[ctx]) != 0 {
                bm.set(x as u32, y as u32, 1);
            }
        }
    }
    Ok(bm)
}

// ---------------------------------------------------------------------------
// Huffman tables (Annex B)

#[derive(Clone, Copy)]
struct Line {
    preflen: u8,
    rangelen: u8,
    low: i32,
    kind: u8, // 0 normal, 1 lower, 2 upper, 3 OOB
}

#[derive(Clone)]
struct HuffTable {
    /// (code, length, line), the shorter codes first; those of a length
    /// follow each other.
    codes: Vec<(u32, u8, Line)>,
    /// Of each length: its first code and where that is in `codes`.
    first: Vec<(u32, usize)>,
}

fn build_table(lines: &[Line]) -> HuffTable {
    let maxlen = lines.iter().map(|l| l.preflen).max().unwrap_or(0) as usize;
    let mut count = vec![0u32; maxlen + 2];
    for l in lines {
        count[l.preflen as usize] += 1;
    }
    count[0] = 0;
    let mut first = vec![0u32; maxlen + 2];
    let mut codes = Vec::new();
    let mut starts = vec![(0, 0); maxlen + 1];
    for len in 1..=maxlen {
        first[len] = (first[len - 1] + count[len - 1]) << 1;
        let mut cur = first[len];
        starts[len] = (cur, codes.len());
        for l in lines {
            if l.preflen as usize == len {
                codes.push((cur, len as u8, *l));
                cur += 1;
            }
        }
    }
    HuffTable { codes, first: starts }
}

fn std_table(n: u8) -> HuffTable {
    let nl = |p: u8, r: u8, l: i32| Line { preflen: p, rangelen: r, low: l, kind: 0 };
    let lo = |p: u8, l: i32| Line { preflen: p, rangelen: 32, low: l, kind: 1 };
    let up = |p: u8, l: i32| Line { preflen: p, rangelen: 32, low: l, kind: 2 };
    let oob = |p: u8| Line { preflen: p, rangelen: 0, low: 0, kind: 3 };
    let lines: Vec<Line> = match n {
        1 => vec![nl(1, 4, 0), nl(2, 8, 16), nl(3, 16, 272), up(3, 65808)],
        2 => vec![nl(1, 0, 0), nl(2, 0, 1), nl(3, 0, 2), nl(4, 3, 3), nl(5, 6, 11), up(6, 75), oob(6)],
        3 => vec![nl(8, 8, -256), nl(1, 0, 0), nl(2, 0, 1), nl(3, 0, 2), nl(4, 3, 3), nl(5, 6, 11), lo(8, -257), up(7, 75), oob(6)],
        4 => vec![nl(1, 0, 1), nl(2, 0, 2), nl(3, 0, 3), nl(4, 3, 4), nl(5, 6, 12), up(5, 76)],
        5 => vec![nl(7, 8, -255), nl(1, 0, 1), nl(2, 0, 2), nl(3, 0, 3), nl(4, 3, 4), nl(5, 6, 12), lo(7, -256), up(6, 76)],
        6 => vec![
            nl(5, 10, -2048), nl(4, 9, -1024), nl(4, 8, -512), nl(4, 7, -256), nl(5, 6, -128), nl(5, 5, -64), nl(4, 5, -32),
            nl(2, 7, 0), nl(3, 7, 128), nl(3, 8, 256), nl(4, 9, 512), nl(4, 10, 1024), lo(6, -2049), up(6, 2048),
        ],
        7 => vec![
            nl(4, 9, -1024), nl(3, 8, -512), nl(4, 7, -256), nl(5, 6, -128), nl(5, 5, -64), nl(4, 5, -32), nl(4, 5, 0),
            nl(5, 5, 32), nl(5, 6, 64), nl(4, 7, 128), nl(3, 8, 256), nl(3, 9, 512), nl(3, 10, 1024), lo(5, -1025), up(5, 2048),
        ],
        8 => vec![
            nl(8, 3, -15), nl(9, 1, -7), nl(8, 1, -5), nl(9, 0, -3), nl(7, 0, -2), nl(4, 0, -1), nl(2, 1, 0), nl(5, 0, 2),
            nl(6, 0, 3), nl(3, 4, 4), nl(6, 1, 20), nl(4, 4, 22), nl(4, 5, 38), nl(5, 6, 70), nl(5, 7, 134), nl(6, 7, 262),
            nl(7, 8, 390), nl(6, 10, 646), lo(9, -16), up(9, 1670), oob(2),
        ],
        9 => vec![
            nl(8, 4, -31), nl(9, 2, -15), nl(8, 2, -11), nl(9, 1, -7), nl(7, 1, -5), nl(4, 1, -3), nl(3, 1, -1), nl(3, 1, 1),
            nl(5, 1, 3), nl(6, 1, 5), nl(3, 5, 7), nl(6, 2, 39), nl(4, 5, 43), nl(4, 6, 75), nl(5, 7, 139), nl(5, 8, 267),
            nl(6, 8, 523), nl(7, 9, 779), nl(6, 11, 1291), lo(9, -32), up(9, 3339), oob(2),
        ],
        10 => vec![
            nl(7, 4, -21), nl(8, 0, -5), nl(7, 0, -4), nl(5, 0, -3), nl(2, 2, -2), nl(5, 0, 2), nl(6, 0, 3), nl(7, 0, 4),
            nl(8, 0, 5), nl(2, 6, 6), nl(5, 5, 70), nl(6, 5, 102), nl(6, 6, 134), nl(6, 7, 198), nl(6, 8, 326), nl(6, 9, 582),
            nl(6, 10, 1094), nl(7, 11, 2118), lo(8, -22), up(8, 4166), oob(2),
        ],
        11 => vec![
            nl(1, 0, 1), nl(2, 1, 2), nl(4, 0, 4), nl(4, 1, 5), nl(5, 1, 7), nl(5, 2, 9), nl(6, 2, 13), nl(7, 2, 17), nl(7, 3, 21),
            nl(7, 4, 29), nl(7, 5, 45), nl(7, 6, 77), up(7, 141),
        ],
        12 => vec![
            nl(1, 0, 1), nl(2, 0, 2), nl(3, 1, 3), nl(5, 0, 5), nl(5, 1, 6), nl(6, 1, 8), nl(7, 0, 10), nl(7, 1, 11), nl(7, 2, 13),
            nl(7, 3, 17), nl(7, 4, 25), nl(8, 5, 41), up(8, 73),
        ],
        13 => vec![
            nl(1, 0, 1), nl(3, 0, 2), nl(4, 0, 3), nl(5, 0, 4), nl(4, 1, 5), nl(3, 3, 7), nl(6, 1, 15), nl(6, 2, 17), nl(6, 3, 21),
            nl(6, 4, 29), nl(6, 5, 45), nl(7, 6, 77), up(7, 141),
        ],
        14 => vec![nl(3, 0, -2), nl(3, 0, -1), nl(1, 0, 0), nl(3, 0, 1), nl(3, 0, 2)],
        _ => vec![
            nl(7, 4, -24), nl(6, 2, -8), nl(5, 1, -4), nl(4, 0, -2), nl(3, 0, -1), nl(1, 0, 0), nl(3, 0, 1), nl(4, 0, 2), nl(5, 1, 3),
            nl(6, 2, 5), nl(7, 4, 9), lo(7, -25), up(7, 25),
        ],
    };
    build_table(&lines)
}

fn parse_custom_table(d: &[u8]) -> R<HuffTable> {
    if d.len() < 9 {
        return err("short table segment");
    }
    let flags = d[0];
    let oob = flags & 1 != 0;
    let ps = ((flags >> 1) & 7) as u32 + 1;
    let rs = ((flags >> 4) & 7) as u32 + 1;
    let low = i32::from_be_bytes([d[1], d[2], d[3], d[4]]);
    let high = i32::from_be_bytes([d[5], d[6], d[7], d[8]]);
    let mut br = BitReader::new(&d[9..]);
    let mut lines = Vec::new();
    let mut cur = low as i64;
    while cur < high as i64 && lines.len() < 4096 {
        let p = br.bits(ps).ok_or_else(|| Jbig2Error("table".into()))? as u8;
        let r = br.bits(rs).ok_or_else(|| Jbig2Error("table".into()))? as u8;
        lines.push(Line { preflen: p, rangelen: r, low: cur as i32, kind: 0 });
        cur += 1i64 << r.min(32);
    }
    let p = br.bits(ps).unwrap_or(0) as u8;
    lines.push(Line { preflen: p, rangelen: 32, low: low.wrapping_sub(1), kind: 1 });
    let p = br.bits(ps).unwrap_or(0) as u8;
    lines.push(Line { preflen: p, rangelen: 32, low: high, kind: 2 });
    if oob {
        let p = br.bits(ps).unwrap_or(0) as u8;
        lines.push(Line { preflen: p, rangelen: 0, low: 0, kind: 3 });
    }
    Ok(build_table(&lines))
}

struct BitReader<'a> {
    pub(crate) d: &'a [u8],
    pub(crate) pos: usize,
}

impl<'a> BitReader<'a> {
    fn new(d: &'a [u8]) -> Self {
        BitReader { d, pos: 0 }
    }
    fn bit(&mut self) -> Option<u32> {
        let b = *self.d.get(self.pos >> 3)?;
        let v = (b >> (7 - (self.pos & 7))) & 1;
        self.pos += 1;
        Some(v as u32)
    }
    fn bits(&mut self, n: u32) -> Option<u32> {
        let mut v = 0u32;
        for _ in 0..n {
            v = (v << 1) | self.bit()?;
        }
        Some(v)
    }
    fn align(&mut self) {
        self.pos = self.pos.div_ceil(8) * 8;
    }
    fn byte_pos(&self) -> usize {
        self.pos.div_ceil(8)
    }
}

impl HuffTable {
    /// Decodes a value; Some(None) = OOB.
    fn decode(&self, br: &mut BitReader<'_>) -> Option<Option<i32>> {
        let mut code = 0u32;
        let mut len = 0u8;
        loop {
            code = (code << 1) | br.bit()?;
            len += 1;
            let &(first, at) = self.first.get(len as usize)?;
            let found = code.checked_sub(first).and_then(|k| self.codes.get(at + k as usize));
            if let Some(&(_, l, line)) = found {
                if l == len {
                    return Some(match line.kind {
                        3 => None,
                        1 => Some(line.low.wrapping_sub(br.bits(32)? as i32)),
                        2 => Some(line.low.wrapping_add(br.bits(32)? as i32)),
                        _ => Some(line.low.wrapping_add(br.bits(line.rangelen as u32)? as i32)),
                    });
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Segments

struct Segment<'a> {
    number: u32,
    kind: u8,
    referred: Vec<u32>,
    page: u32,
    data: &'a [u8],
}

fn read_u32(d: &[u8], p: usize) -> Option<u32> {
    Some(u32::from_be_bytes([*d.get(p)?, *d.get(p + 1)?, *d.get(p + 2)?, *d.get(p + 3)?]))
}

/// Parses a segment header at `p`; returns (header fields, data length, header size).
fn parse_header(d: &[u8], p: usize) -> Option<(u32, u8, Vec<u32>, u32, u32, usize)> {
    let number = read_u32(d, p)?;
    let flags = *d.get(p + 4)?;
    let kind = flags & 63;
    let page4 = flags & 64 != 0;
    let mut q = p + 5;
    let b = *d.get(q)?;
    let mut count = (b >> 5) as u32;
    if count == 7 {
        count = read_u32(d, q)? & 0x1FFF_FFFF;
        q += 4 + (count as usize + 1).div_ceil(8);
    } else {
        q += 1;
    }
    if count > 1 << 16 {
        return None;
    }
    let rsize = if number <= 256 {
        1
    } else if number <= 65536 {
        2
    } else {
        4
    };
    let mut referred = Vec::with_capacity(count as usize);
    for _ in 0..count {
        let v = match rsize {
            1 => *d.get(q)? as u32,
            2 => ((*d.get(q)? as u32) << 8) | *d.get(q + 1)? as u32,
            _ => read_u32(d, q)?,
        };
        q += rsize;
        referred.push(v);
    }
    let page = if page4 {
        let v = read_u32(d, q)?;
        q += 4;
        v
    } else {
        let v = *d.get(q)? as u32;
        q += 1;
        v
    };
    let len = read_u32(d, q)?;
    q += 4;
    Some((number, kind, referred, page, len, q - p))
}

/// For unknown-length immediate generic regions: find the end marker.
fn unknown_length(d: &[u8], start: usize) -> usize {
    // Region info (17) + flags (1) + AT (2 or 8)
    let flags = *d.get(start + 17).unwrap_or(&0);
    let mmr = flags & 1 != 0;
    let at = if mmr { 0 } else if (flags >> 1) & 3 == 0 { 8 } else { 2 };
    let mut i = start + 18 + at;
    let pat: [u8; 2] = if mmr { [0x00, 0x00] } else { [0xFF, 0xAC] };
    while i + 6 <= d.len() {
        if d[i] == pat[0] && d[i + 1] == pat[1] {
            return i + 6 - start;
        }
        i += 1;
    }
    d.len() - start
}

fn parse_segments(d: &[u8], sequential: bool) -> Vec<Segment<'_>> {
    let mut out = Vec::new();
    let mut p = 0usize;
    if sequential {
        while p < d.len() {
            let Some((number, kind, referred, page, len, hs)) = parse_header(d, p) else { break };
            let start = p + hs;
            let len = if len == 0xFFFF_FFFF { unknown_length(d, start) } else { len as usize };
            let end = (start + len).min(d.len());
            out.push(Segment { number, kind, referred, page, data: &d[start..end] });
            p = end;
            if kind == 51 {
                break;
            }
        }
    } else {
        let mut hdrs = Vec::new();
        while p < d.len() {
            let Some((number, kind, referred, page, len, hs)) = parse_header(d, p) else { break };
            hdrs.push((number, kind, referred, page, len));
            p += hs;
            if kind == 51 {
                break;
            }
        }
        for (number, kind, referred, page, len) in hdrs {
            let len = if len == 0xFFFF_FFFF { d.len() - p } else { len as usize };
            let end = (p + len).min(d.len());
            out.push(Segment { number, kind, referred, page, data: &d[p.min(d.len())..end] });
            p = end;
        }
    }
    out
}

struct RegionInfo {
    w: u32,
    h: u32,
    x: u32,
    y: u32,
    op: u8,
}

fn region_info(d: &[u8]) -> R<RegionInfo> {
    if d.len() < 17 {
        return err("short region info");
    }
    Ok(RegionInfo {
        w: read_u32(d, 0).unwrap(),
        h: read_u32(d, 4).unwrap(),
        x: read_u32(d, 8).unwrap(),
        y: read_u32(d, 12).unwrap(),
        op: d[16] & 7,
    })
}

fn read_at(d: &[u8], p: usize, n: usize) -> Vec<(i8, i8)> {
    (0..n).map(|i| (*d.get(p + 2 * i).unwrap_or(&0) as i8, *d.get(p + 2 * i + 1).unwrap_or(&0) as i8)).collect()
}

// ---------------------------------------------------------------------------
// Decoder state

#[derive(Default)]
struct State {
    page: Option<Bitmap>,
    page_default: u32,
    page_op: u8,
    striped_unknown: bool,
    symbols: HashMap<u32, Arc<Vec<Bitmap>>>,
    patterns: HashMap<u32, Arc<Vec<Bitmap>>>,
    tables: HashMap<u32, HuffTable>,
    regions: HashMap<u32, (Bitmap, u32, u32)>,
    page_done: bool,
    /// What the decoders of symbol dictionaries had learnt at their ends,
    /// for those that go on from there: of symbols and of refinements.
    learnt: HashMap<u32, (Vec<Cx>, Vec<Cx>)>,
}

/// Shared arithmetic contexts for text region decoding.
struct TextCtx {
    iadt: IntCtx,
    iafs: IntCtx,
    iads: IntCtx,
    iait: IntCtx,
    iari: IntCtx,
    iardw: IntCtx,
    iardh: IntCtx,
    iardx: IntCtx,
    iardy: IntCtx,
    iaid: IdCtx,
    gr: Vec<Cx>,
}

impl TextCtx {
    fn new(symcodelen: u32) -> Self {
        TextCtx {
            iadt: IntCtx::new(),
            iafs: IntCtx::new(),
            iads: IntCtx::new(),
            iait: IntCtx::new(),
            iari: IntCtx::new(),
            iardw: IntCtx::new(),
            iardh: IntCtx::new(),
            iardx: IntCtx::new(),
            iardy: IntCtx::new(),
            iaid: IdCtx::new(symcodelen),
            gr: vec![Cx::default(); 1 << 13],
        }
    }
}

struct TextParams<'a> {
    w: u32,
    h: u32,
    #[allow(dead_code)]
    huff: bool,
    refine: bool,
    strips: u32,
    instances: u32,
    corner: u8,
    transposed: bool,
    op: u8,
    defpixel: u32,
    dsoffset: i32,
    rtemplate: u8,
    rat: [(i8, i8); 2],
    symbols: &'a [&'a Bitmap],
    symcodelen: u32,
    // Huffman tables
    tfs: Option<HuffTable>,
    tds: Option<HuffTable>,
    tdt: Option<HuffTable>,
    trdw: Option<HuffTable>,
    trdh: Option<HuffTable>,
    trdx: Option<HuffTable>,
    trdy: Option<HuffTable>,
    trsize: Option<HuffTable>,
    tsymid: Option<HuffTable>,
}

enum Src<'a, 'b> {
    Arith(&'b mut Mq<'a>, &'b mut TextCtx),
    /// With the contexts of refinements, which are coded like the others.
    Huff(&'b mut BitReader<'a>, &'b mut Vec<Cx>),
}

fn hval(t: &Option<HuffTable>, br: &mut BitReader<'_>) -> Option<Option<i32>> {
    t.as_ref()?.decode(br)
}

fn decode_text_region(src: &mut Src<'_, '_>, p: &TextParams<'_>) -> R<Bitmap> {
    let mut bm = Bitmap::new(p.w, p.h)?;
    if p.defpixel != 0 {
        bm.fill(1);
    }
    let strips = p.strips.max(1) as i32;
    let bad = || Jbig2Error("text region data".into());
    // STRIPT
    let first_strip = match src {
        Src::Arith(mq, cx) => cx.iadt.decode(mq).ok_or_else(bad)?,
        Src::Huff(br, _) => hval(&p.tdt, br).ok_or_else(bad)?.ok_or_else(bad)?,
    };
    let mut stript = first_strip.wrapping_mul(strips).wrapping_neg();
    let mut firsts = 0i32;
    let mut ninst = 0u32;
    let mut guard = 0u32;
    while ninst < p.instances {
        guard += 1;
        if guard > 10_000_000 {
            break;
        }
        spend(100)?;
        let dt = match src {
            Src::Arith(mq, cx) => cx.iadt.decode(mq).ok_or_else(bad)?,
            Src::Huff(br, _) => hval(&p.tdt, br).ok_or_else(bad)?.ok_or_else(bad)?,
        } * strips;
        stript += dt;
        let mut first = true;
        let mut curs = 0i32;
        loop {
            if first {
                let dfs = match src {
                    Src::Arith(mq, cx) => cx.iafs.decode(mq).ok_or_else(bad)?,
                    Src::Huff(br, _) => hval(&p.tfs, br).ok_or_else(bad)?.ok_or_else(bad)?,
                };
                firsts += dfs;
                curs = firsts;
                first = false;
            } else {
                let ids = match src {
                    Src::Arith(mq, cx) => cx.iads.decode(mq),
                    Src::Huff(br, _) => hval(&p.tds, br).ok_or_else(bad)?,
                };
                match ids {
                    None => break,
                    Some(v) => curs += v + p.dsoffset,
                }
            }
            if ninst >= p.instances {
                break;
            }
            let curt = if strips == 1 {
                0
            } else {
                match src {
                    Src::Arith(mq, cx) => cx.iait.decode(mq).ok_or_else(bad)?,
                    Src::Huff(br, _) => br.bits(p.strips.trailing_zeros()).ok_or_else(bad)? as i32,
                }
            };
            let t = stript + curt;
            let id = match src {
                Src::Arith(mq, cx) => cx.iaid.decode(mq),
                Src::Huff(br, _) => match &p.tsymid {
                    Some(tab) => tab.decode(br).ok_or_else(bad)?.ok_or_else(bad)? as u32,
                    None => br.bits(p.symcodelen).ok_or_else(bad)?,
                },
            };
            let ri = if p.refine {
                match src {
                    Src::Arith(mq, cx) => cx.iari.decode(mq).unwrap_or(0),
                    Src::Huff(br, _) => br.bit().ok_or_else(bad)? as i32,
                }
            } else {
                0
            };
            let Some(sym) = p.symbols.get(id as usize) else { return err("symbol id out of range") };
            let refined;
            let ib: &Bitmap = if ri != 0 {
                let mut bmsize = 0usize;
                let (rdw, rdh, rdx, rdy) = match src {
                    Src::Arith(mq, cx) => (
                        cx.iardw.decode(mq).ok_or_else(bad)?,
                        cx.iardh.decode(mq).ok_or_else(bad)?,
                        cx.iardx.decode(mq).ok_or_else(bad)?,
                        cx.iardy.decode(mq).ok_or_else(bad)?,
                    ),
                    Src::Huff(br, _) => {
                        let a = hval(&p.trdw, br).ok_or_else(bad)?.ok_or_else(bad)?;
                        let b = hval(&p.trdh, br).ok_or_else(bad)?.ok_or_else(bad)?;
                        let c = hval(&p.trdx, br).ok_or_else(bad)?.ok_or_else(bad)?;
                        let d = hval(&p.trdy, br).ok_or_else(bad)?.ok_or_else(bad)?;
                        bmsize = hval(&p.trsize, br).ok_or_else(bad)?.ok_or_else(bad)?.max(0) as usize;
                        br.align();
                        (a, b, c, d)
                    }
                };
                let gw = (sym.w as i32 + rdw).max(0) as u32;
                let gh = (sym.h as i32 + rdh).max(0) as u32;
                let rp = RefineParams {
                    w: gw,
                    h: gh,
                    template: p.rtemplate,
                    reference: sym,
                    dx: rdw.div_euclid(2) + rdx,
                    dy: rdh.div_euclid(2) + rdy,
                    tpgron: false,
                    at: p.rat,
                };
                refined = match src {
                    Src::Arith(mq, cx) => decode_refine(mq, &mut cx.gr, &rp)?,
                    Src::Huff(br, gr) => {
                        // 6.4.11: the refinement bitmap is arithmetic coded in BMSIZE bytes.
                        let start = br.byte_pos();
                        let end = (start + bmsize).min(br.d.len());
                        let mut mq = Mq::new(&br.d[start.min(end)..end]);
                        let r = decode_refine(&mut mq, gr, &rp)?;
                        br.pos = (start + bmsize) * 8;
                        r
                    }
                };
                &refined
            } else {
                sym
            };
            let (wi, hi) = (ib.w as i32, ib.h as i32);
            // Placement (6.4.5 step 3c).
            let corner = p.corner;
            if !p.transposed && (corner == 2 || corner == 3) {
                curs += wi - 1;
            } else if p.transposed && (corner == 0 || corner == 2) {
                curs += hi - 1;
            }
            let s = curs;
            let (x, y) = if !p.transposed {
                match corner {
                    1 => (s, t),
                    3 => (s - wi + 1, t),
                    0 => (s, t - hi + 1),
                    _ => (s - wi + 1, t - hi + 1),
                }
            } else {
                match corner {
                    1 => (t, s),
                    3 => (t - wi + 1, s),
                    0 => (t, s - hi + 1),
                    _ => (t - wi + 1, s - hi + 1),
                }
            };
            spend(100 + ib.data.len() as u64 * 2)?;
            bm.compose(ib, x, y, p.op);
            if !p.transposed && (corner == 0 || corner == 1) {
                curs += wi - 1;
            } else if p.transposed && (corner == 1 || corner == 3) {
                curs += hi - 1;
            }
            ninst += 1;
        }
    }
    Ok(bm)
}

fn table_for(sel: u32, std: &[u8], custom: &mut std::slice::Iter<'_, HuffTable>) -> R<HuffTable> {
    match std.get(sel as usize) {
        Some(&n) => Ok(std_table(n)),
        None => custom.next().cloned().ok_or_else(|| Jbig2Error("missing custom Huffman table".into())),
    }
}

impl State {
    fn input_symbols(&self, seg: &Segment<'_>) -> R<Vec<Arc<Vec<Bitmap>>>> {
        let all: Vec<_> = seg.referred.iter().filter_map(|r| self.symbols.get(r).cloned()).collect();
        spend(all.iter().map(|s| s.len() as u64 * 8).sum())?;
        Ok(all)
    }

    fn custom_tables(&self, seg: &Segment<'_>) -> Vec<HuffTable> {
        seg.referred.iter().filter_map(|r| self.tables.get(r).cloned()).collect()
    }

    fn symbol_dictionary(&mut self, seg: &Segment<'_>) -> R<()> {
        let d = seg.data;
        if d.len() < 2 {
            return err("short symbol dictionary");
        }
        let flags = u16::from_be_bytes([d[0], d[1]]);
        let huff = flags & 1 != 0;
        let refagg = flags & 2 != 0;
        let template = ((flags >> 10) & 3) as u8;
        let rtemplate = ((flags >> 12) & 1) as u8;
        let mut p = 2;
        let at: Vec<(i8, i8)> = if !huff {
            let n = if template == 0 { 4 } else { 1 };
            let a = read_at(d, p, n);
            p += 2 * n;
            a
        } else {
            vec![]
        };
        let rat: Vec<(i8, i8)> = if refagg && rtemplate == 0 {
            let a = read_at(d, p, 2);
            p += 4;
            a
        } else {
            vec![(-1, -1), (-1, -1)]
        };
        let num_ex = read_u32(d, p).ok_or_else(|| Jbig2Error("sd".into()))?;
        let num_new = read_u32(d, p + 4).ok_or_else(|| Jbig2Error("sd".into()))?;
        p += 8;
        if num_new > 1 << 20 || num_ex > 1 << 21 {
            return err("too many symbols");
        }
        let inputs = self.input_symbols(seg)?;
        let mut in_syms: Vec<&Bitmap> = Vec::new();
        for s in &inputs {
            in_syms.extend(s.iter());
        }
        let total = in_syms.len() as u32 + num_new;
        let symcodelen = 32 - total.saturating_sub(1).leading_zeros();
        let mut gat = [(3i8, -1i8), (-3, -1), (2, -2), (-2, -2)];
        for (i, a) in at.iter().enumerate().take(4) {
            gat[i] = *a;
        }
        let data = &d[p.min(d.len())..];
        let mut new_syms: Vec<Bitmap> = Vec::with_capacity(num_new as usize);
        let mut gb = vec![Cx::default(); gb_context_size(template)];
        let mut gr = vec![Cx::default(); 1 << 13];
        if flags & 0x100 != 0 {
            if let Some(l) = seg.referred.iter().rev().find_map(|r| self.learnt.get(r)) {
                if l.0.len() == gb.len() {
                    gb.clone_from(&l.0);
                }
                gr.clone_from(&l.1);
            }
        }
        if !huff {
            let mut mq = Mq::new(data);
            let mut iadh = IntCtx::new();
            let mut iadw = IntCtx::new();
            let mut iaex = IntCtx::new();
            let mut iaai = IntCtx::new();
            let mut tctx = TextCtx::new(symcodelen);
            std::mem::swap(&mut tctx.gr, &mut gr);
            let mut hcheight = 0i32;
            let mut guard = 0;
            while (new_syms.len() as u32) < num_new {
                guard += 1;
                if guard > 1_000_000 {
                    break;
                }
                let dh = iadh.decode(&mut mq).ok_or_else(|| Jbig2Error("sd height".into()))?;
                hcheight += dh;
                if hcheight < 0 || hcheight > 1 << 16 {
                    return err("bad symbol height");
                }
                let mut symw = 0i32;
                loop {
                    let Some(dw) = iadw.decode(&mut mq) else { break };
                    symw += dw;
                    if symw < 0 || symw > 1 << 16 || new_syms.len() as u32 >= num_new {
                        return err("bad symbol width");
                    }
                    let bm = if !refagg {
                        decode_generic_arith(
                            &mut mq,
                            &mut gb,
                            &GenericParams { w: symw as u32, h: hcheight as u32, template, tpgdon: false, at: gat, skip: None },
                        )?
                    } else {
                        let n = iaai.decode(&mut mq).unwrap_or(1);
                        spend(in_syms.len() as u64 + new_syms.len() as u64)?;
                        let mut all: Vec<&Bitmap> = in_syms.clone();
                        all.extend(new_syms.iter());
                        if n == 1 {
                            let id = tctx.iaid.decode(&mut mq);
                            let rdx = tctx.iardx.decode(&mut mq).unwrap_or(0);
                            let rdy = tctx.iardy.decode(&mut mq).unwrap_or(0);
                            let Some(reference) = all.get(id as usize) else { return err("bad refagg id") };
                            decode_refine(
                                &mut mq,
                                &mut tctx.gr,
                                &RefineParams {
                                    w: symw as u32,
                                    h: hcheight as u32,
                                    template: rtemplate,
                                    reference,
                                    dx: rdx,
                                    dy: rdy,
                                    tpgron: false,
                                    at: [rat[0], rat[1]],
                                },
                            )?
                        } else {
                            let tp = TextParams {
                                w: symw as u32,
                                h: hcheight as u32,
                                huff: false,
                                refine: true,
                                strips: 1,
                                instances: n.max(0) as u32,
                                corner: 1,
                                transposed: false,
                                op: 0,
                                defpixel: 0,
                                dsoffset: 0,
                                rtemplate,
                                rat: [rat[0], rat[1]],
                                symbols: &all,
                                symcodelen,
                                tfs: None,
                                tds: None,
                                tdt: None,
                                trdw: None,
                                trdh: None,
                                trdx: None,
                                trdy: None,
                                trsize: None,
                                tsymid: None,
                            };
                            decode_text_region(&mut Src::Arith(&mut mq, &mut tctx), &tp)?
                        }
                    };
                    new_syms.push(bm);
                }
            }
            // Export flags.
            let exported = export_flags(total, &mut |_| iaex.decode(&mut mq));
            std::mem::swap(&mut tctx.gr, &mut gr);
            self.finish_dict(seg.number, &in_syms, new_syms, exported, num_ex)?;
        } else {
            let custom = self.custom_tables(seg);
            let mut cit = custom.iter();
            let tdh = table_for(((flags >> 2) & 3) as u32, &[4, 5], &mut cit)?;
            let tdw = table_for(((flags >> 4) & 3) as u32, &[2, 3], &mut cit)?;
            let tbm = table_for(((flags >> 6) & 1) as u32, &[1], &mut cit)?;
            let tagg = table_for(((flags >> 7) & 1) as u32, &[1], &mut cit)?;
            let mut br = BitReader::new(data);
            // Here a symbol has one bit, even when there is no other.
            let symcodelen = symcodelen.max(1);
            let bad = || Jbig2Error("sd huffman".into());
            let mut hcheight = 0i32;
            let mut guard = 0;
            while (new_syms.len() as u32) < num_new {
                guard += 1;
                if guard > 1_000_000 {
                    break;
                }
                hcheight += tdh.decode(&mut br).ok_or_else(bad)?.ok_or_else(bad)?;
                if hcheight < 0 || hcheight > 1 << 16 {
                    return err("bad symbol height");
                }
                let mut widths = Vec::new();
                let mut symw = 0i32;
                loop {
                    let Some(dw) = tdw.decode(&mut br).ok_or_else(bad)? else { break };
                    symw += dw;
                    if symw < 0 || symw > 1 << 16 {
                        return err("bad symbol width");
                    }
                    if refagg {
                        let n = tagg.decode(&mut br).ok_or_else(bad)?.ok_or_else(bad)?;
                        spend(in_syms.len() as u64 + new_syms.len() as u64)?;
                        let mut all: Vec<&Bitmap> = in_syms.clone();
                        all.extend(new_syms.iter());
                        let bm = if n == 1 {
                            let id = br.bits(symcodelen).ok_or_else(bad)?;
                            let t15 = std_table(15);
                            let rdx = t15.decode(&mut br).ok_or_else(bad)?.ok_or_else(bad)?;
                            let rdy = t15.decode(&mut br).ok_or_else(bad)?.ok_or_else(bad)?;
                            let bmsize = std_table(1).decode(&mut br).ok_or_else(bad)?.ok_or_else(bad)?.max(0) as usize;
                            br.align();
                            let Some(reference) = all.get(id as usize) else { return err("bad refagg id") };
                            let start = br.byte_pos();
                            let end = (start + bmsize).min(data.len());
                            let mut mq = Mq::new(&data[start.min(end)..end]);
                            let b = decode_refine(
                                &mut mq,
                                &mut gr,
                                &RefineParams {
                                    w: symw as u32,
                                    h: hcheight as u32,
                                    template: rtemplate,
                                    reference,
                                    dx: rdx,
                                    dy: rdy,
                                    tpgron: false,
                                    at: [rat[0], rat[1]],
                                },
                            )?;
                            br.pos = (start + bmsize) * 8;
                            b
                        } else {
                            let tp = TextParams {
                                w: symw as u32,
                                h: hcheight as u32,
                                huff: true,
                                refine: true,
                                strips: 1,
                                instances: n.max(0) as u32,
                                corner: 1,
                                transposed: false,
                                op: 0,
                                defpixel: 0,
                                dsoffset: 0,
                                rtemplate,
                                rat: [rat[0], rat[1]],
                                symbols: &all,
                                symcodelen,
                                tfs: Some(std_table(6)),
                                tds: Some(std_table(8)),
                                tdt: Some(std_table(11)),
                                trdw: Some(std_table(15)),
                                trdh: Some(std_table(15)),
                                trdx: Some(std_table(15)),
                                trdy: Some(std_table(15)),
                                trsize: Some(std_table(1)),
                                tsymid: None,
                            };
                            decode_text_region(&mut Src::Huff(&mut br, &mut gr), &tp)?
                        };
                        new_syms.push(bm);
                        continue;
                    }
                    widths.push(symw as u32);
                    if widths.len() as u32 + new_syms.len() as u32 > num_new {
                        return err("too many symbols in height class");
                    }
                }
                if refagg {
                    continue;
                }
                // Collective bitmap.
                let bmsize = usize::try_from(tbm.decode(&mut br).ok_or_else(bad)?.ok_or_else(bad)?).map_err(|_| bad())?;
                br.align();
                let totw: u32 = widths.iter().sum();
                let start = br.byte_pos();
                let coll = if bmsize == 0 {
                    let mut c = Bitmap::new(totw, hcheight as u32)?;
                    let n = c.data.len();
                    let src = data.get(start..start + n).unwrap_or(&[]);
                    c.data[..src.len()].copy_from_slice(src);
                    br.pos = (start + n) * 8;
                    c
                } else {
                    let src = data.get(start..(start + bmsize).min(data.len())).unwrap_or(&[]);
                    let (c, _) = decode_mmr(src, totw, hcheight as u32)?;
                    br.pos = (start + bmsize) * 8;
                    c
                };
                let mut x0 = 0;
                for w in widths {
                    let mut s = Bitmap::new(w, hcheight as u32)?;
                    s.compose(&coll, -x0, 0, 4);
                    x0 += w as i32;
                    new_syms.push(s);
                }
            }
            let t1 = std_table(1);
            let exported = export_flags(total, &mut |_| t1.decode(&mut br).flatten());
            self.finish_dict(seg.number, &in_syms, new_syms, exported, num_ex)?;
        }
        if flags & 0x200 != 0 {
            self.learnt.insert(seg.number, (gb, gr));
        }
        Ok(())
    }

    fn finish_dict(&mut self, number: u32, in_syms: &[&Bitmap], new_syms: Vec<Bitmap>, exported: Vec<bool>, num_ex: u32) -> R<()> {
        let mut out = Vec::with_capacity(num_ex as usize);
        let nin = in_syms.len();
        for (i, &e) in exported.iter().enumerate() {
            if !e {
                continue;
            }
            if let Some(s) = if i < nin { Some(in_syms[i]) } else { new_syms.get(i - nin) } {
                spend(40 + s.data.len() as u64 * 4)?;
                out.push(s.clone());
            }
        }
        self.symbols.insert(number, Arc::new(out));
        Ok(())
    }

    fn text_region(&mut self, seg: &Segment<'_>) -> R<(RegionInfo, Bitmap)> {
        let d = seg.data;
        let ri = region_info(d)?;
        let mut p = 17;
        let flags = u16::from_be_bytes([*d.get(p).unwrap_or(&0), *d.get(p + 1).unwrap_or(&0)]);
        p += 2;
        let huff = flags & 1 != 0;
        let refine = flags & 2 != 0;
        let logstrips = ((flags >> 2) & 3) as u32;
        let corner = ((flags >> 4) & 3) as u8;
        let transposed = flags & 0x40 != 0;
        let op = ((flags >> 7) & 3) as u8;
        let defpixel = ((flags >> 9) & 1) as u32;
        let mut dsoffset = ((flags >> 10) & 0x1F) as i32;
        if dsoffset > 15 {
            dsoffset -= 32;
        }
        let rtemplate = ((flags >> 15) & 1) as u8;
        let mut hflags = 0u16;
        if huff {
            hflags = u16::from_be_bytes([*d.get(p).unwrap_or(&0), *d.get(p + 1).unwrap_or(&0)]);
            p += 2;
        }
        let rat = if refine && rtemplate == 0 {
            let a = read_at(d, p, 2);
            p += 4;
            [a[0], a[1]]
        } else {
            [(-1, -1), (-1, -1)]
        };
        let instances = read_u32(d, p).ok_or_else(|| Jbig2Error("text region".into()))?;
        p += 4;
        let inputs = self.input_symbols(seg)?;
        let mut syms: Vec<&Bitmap> = Vec::new();
        for s in &inputs {
            syms.extend(s.iter());
        }
        let nsyms = syms.len() as u32;
        let symcodelen = 32 - nsyms.saturating_sub(1).leading_zeros();
        let data = &d[p.min(d.len())..];
        let mut tp = TextParams {
            w: ri.w,
            h: ri.h,
            huff,
            refine,
            strips: 1 << logstrips,
            instances,
            corner,
            transposed,
            op,
            defpixel,
            dsoffset,
            rtemplate,
            rat,
            symbols: &syms,
            symcodelen,
            tfs: None,
            tds: None,
            tdt: None,
            trdw: None,
            trdh: None,
            trdx: None,
            trdy: None,
            trsize: None,
            tsymid: None,
        };
        let bm = if !huff {
            let mut mq = Mq::new(data);
            let mut cx = TextCtx::new(symcodelen);
            decode_text_region(&mut Src::Arith(&mut mq, &mut cx), &tp)?
        } else {
            let custom = self.custom_tables(seg);
            let mut cit = custom.iter();
            tp.tfs = Some(table_for((hflags & 3) as u32, &[6, 7], &mut cit)?);
            tp.tds = Some(table_for(((hflags >> 2) & 3) as u32, &[8, 9, 10], &mut cit)?);
            tp.tdt = Some(table_for(((hflags >> 4) & 3) as u32, &[11, 12, 13], &mut cit)?);
            tp.trdw = Some(table_for(((hflags >> 6) & 3) as u32, &[14, 15], &mut cit)?);
            tp.trdh = Some(table_for(((hflags >> 8) & 3) as u32, &[14, 15], &mut cit)?);
            tp.trdx = Some(table_for(((hflags >> 10) & 3) as u32, &[14, 15], &mut cit)?);
            tp.trdy = Some(table_for(((hflags >> 12) & 3) as u32, &[14, 15], &mut cit)?);
            tp.trsize = Some(table_for(((hflags >> 14) & 1) as u32, &[1], &mut cit)?);
            let mut br = BitReader::new(data);
            // Symbol ID Huffman table (7.4.3.1.7).
            let mut runlens = Vec::with_capacity(35);
            for i in 0..35 {
                runlens.push(Line { preflen: br.bits(4).unwrap_or(0) as u8, rangelen: 0, low: i, kind: 0 });
            }
            let runtab = build_table(&runlens);
            let mut lens: Vec<u8> = Vec::with_capacity(nsyms as usize);
            let mut guard = 0;
            while (lens.len() as u32) < nsyms {
                guard += 1;
                if guard > 1 << 22 {
                    return err("symbol id table");
                }
                let code = runtab.decode(&mut br).flatten().ok_or_else(|| Jbig2Error("symbol id table".into()))?;
                match code {
                    0..=31 => lens.push(code as u8),
                    32 => {
                        let n = 3 + br.bits(2).unwrap_or(0) as usize;
                        let prev = *lens.last().unwrap_or(&0);
                        lens.extend(std::iter::repeat(prev).take(n));
                    }
                    33 => {
                        let n = 3 + br.bits(3).unwrap_or(0) as usize;
                        lens.extend(std::iter::repeat(0).take(n));
                    }
                    _ => {
                        let n = 11 + br.bits(7).unwrap_or(0) as usize;
                        lens.extend(std::iter::repeat(0).take(n));
                    }
                }
            }
            br.align();
            lens.truncate(nsyms as usize);
            let lines: Vec<Line> = lens.iter().enumerate().map(|(i, &l)| Line { preflen: l, rangelen: 0, low: i as i32, kind: 0 }).collect();
            tp.tsymid = Some(build_table(&lines));
            decode_text_region(&mut Src::Huff(&mut br, &mut vec![Cx::default(); 1 << 13]), &tp)?
        };
        Ok((ri, bm))
    }

    fn generic_region(&mut self, seg: &Segment<'_>) -> R<(RegionInfo, Bitmap)> {
        let d = seg.data;
        let mut ri = region_info(d)?;
        let flags = *d.get(17).unwrap_or(&0);
        let mmr = flags & 1 != 0;
        let template = (flags >> 1) & 3;
        let tpgdon = flags & 8 != 0;
        let mut p = 18;
        let mut at = [(3i8, -1i8), (-3, -1), (2, -2), (-2, -2)];
        if !mmr {
            let n = if template == 0 { 4 } else { 1 };
            let a = read_at(d, p, n);
            for (i, v) in a.into_iter().enumerate() {
                at[i] = v;
            }
            p += 2 * n;
        }
        let mut data = &d[p.min(d.len())..];
        // Unknown height: data ends with marker + row count.
        if ri.h == 0xFFFF_FFFF && data.len() >= 6 {
            let rows = read_u32(data, data.len() - 4).unwrap_or(0);
            ri.h = rows;
            data = &data[..data.len() - 6];
        }
        if ri.w as u64 * ri.h as u64 > MAX_PIXELS {
            return err("region too large");
        }
        let bm = if mmr {
            decode_mmr(data, ri.w, ri.h)?.0
        } else {
            let mut mq = Mq::new(data);
            let mut cx = vec![Cx::default(); gb_context_size(template)];
            decode_generic_arith(&mut mq, &mut cx, &GenericParams { w: ri.w, h: ri.h, template, tpgdon, at, skip: None })?
        };
        Ok((ri, bm))
    }

    fn refinement_region(&mut self, seg: &Segment<'_>) -> R<(RegionInfo, Bitmap)> {
        let d = seg.data;
        let ri = region_info(d)?;
        let flags = *d.get(17).unwrap_or(&0);
        let template = flags & 1;
        let tpgron = flags & 2 != 0;
        let mut p = 18;
        let mut at = [(-1i8, -1i8), (-1, -1)];
        if template == 0 {
            let a = read_at(d, p, 2);
            at = [a[0], a[1]];
            p += 4;
        }
        // Reference: referred intermediate region, else the page area.
        let reference = match seg.referred.first().and_then(|r| self.regions.remove(r)) {
            Some((b, _, _)) => b,
            None => {
                let page = self.page.as_ref().ok_or_else(|| Jbig2Error("no page".into()))?;
                let mut b = Bitmap::new(ri.w, ri.h)?;
                let (w, h) = (ri.w.min(page.w.saturating_sub(ri.x)), ri.h.min(page.h.saturating_sub(ri.y)));
                spend(w as u64 * h as u64 * 4)?;
                for y in 0..h {
                    for x in 0..w {
                        if page.get((ri.x + x) as i32, (ri.y + y) as i32) != 0 {
                            b.set(x, y, 1);
                        }
                    }
                }
                b
            }
        };
        let mut mq = Mq::new(&d[p.min(d.len())..]);
        let mut cx = vec![Cx::default(); 1 << 13];
        let bm = decode_refine(&mut mq, &mut cx, &RefineParams { w: ri.w, h: ri.h, template, reference: &reference, dx: 0, dy: 0, tpgron, at })?;
        Ok((ri, bm))
    }

    fn pattern_dictionary(&mut self, seg: &Segment<'_>) -> R<()> {
        let d = seg.data;
        if d.len() < 7 {
            return err("short pattern dictionary");
        }
        let flags = d[0];
        let mmr = flags & 1 != 0;
        let template = (flags >> 1) & 3;
        let pw = d[1] as u32;
        let ph = d[2] as u32;
        let graymax = read_u32(d, 3).unwrap_or(0);
        if pw == 0 || ph == 0 || graymax > 1 << 16 {
            return err("bad pattern dictionary");
        }
        let w = (graymax + 1) * pw;
        let data = &d[7..];
        let coll = if mmr {
            decode_mmr(data, w, ph)?.0
        } else {
            let mut mq = Mq::new(data);
            let mut cx = vec![Cx::default(); gb_context_size(template)];
            let at = [(-(pw as i32) as i8, 0), (-3, -1), (2, -2), (-2, -2)];
            decode_generic_arith(&mut mq, &mut cx, &GenericParams { w, h: ph, template, tpgdon: false, at, skip: None })?
        };
        let mut pats = Vec::with_capacity(graymax as usize + 1);
        for g in 0..=graymax {
            let mut b = Bitmap::new(pw, ph)?;
            b.compose(&coll, -((g * pw) as i32), 0, 4);
            pats.push(b);
        }
        self.patterns.insert(seg.number, Arc::new(pats));
        Ok(())
    }

    fn halftone_region(&mut self, seg: &Segment<'_>) -> R<(RegionInfo, Bitmap)> {
        let d = seg.data;
        let ri = region_info(d)?;
        let flags = *d.get(17).unwrap_or(&0);
        let mmr = flags & 1 != 0;
        let template = (flags >> 1) & 3;
        let op = (flags >> 4) & 7;
        let defpixel = ((flags >> 7) & 1) as u32;
        let gw = read_u32(d, 18).unwrap_or(0);
        let gh = read_u32(d, 22).unwrap_or(0);
        let gx = read_u32(d, 26).unwrap_or(0) as i32;
        let gy = read_u32(d, 30).unwrap_or(0) as i32;
        let rx = u16::from_be_bytes([*d.get(34).unwrap_or(&0), *d.get(35).unwrap_or(&0)]) as i32;
        let ry = u16::from_be_bytes([*d.get(36).unwrap_or(&0), *d.get(37).unwrap_or(&0)]) as i32;
        if gw as u64 * gh as u64 > 1 << 26 {
            return err("halftone grid too large");
        }
        let pats: Vec<Bitmap> = seg.referred.iter().filter_map(|r| self.patterns.get(r)).flat_map(|v| v.iter().cloned()).collect();
        if pats.is_empty() {
            return err("halftone without patterns");
        }
        let bpp = 32 - (pats.len() as u32 - 1).leading_zeros();
        let data = &d[38.min(d.len())..];
        let place = |ng: i32, mg: i32| {
            let x = gx.wrapping_add(mg.wrapping_mul(ry)).wrapping_add(ng.wrapping_mul(rx)) >> 8;
            let y = gy.wrapping_add(mg.wrapping_mul(rx)).wrapping_sub(ng.wrapping_mul(ry)) >> 8;
            (x, y)
        };
        // Cells outside of the region may have no values (6.6.5.1).
        let mut skip = None;
        if flags & 8 != 0 {
            let mut s = Bitmap::new(gw, gh)?;
            let (pw, ph) = (pats[0].w as i64, pats[0].h as i64);
            for mg in 0..gh {
                for ng in 0..gw {
                    let (x, y) = place(ng as i32, mg as i32);
                    if x as i64 + pw <= 0 || x as i64 >= ri.w as i64 || y as i64 + ph <= 0 || y as i64 >= ri.h as i64 {
                        s.set(ng, mg, 1);
                    }
                }
            }
            skip = Some(s);
        }
        // Gray-scale image decoding (Annex C.5).
        let mut planes: Vec<Bitmap> = Vec::with_capacity(bpp as usize);
        if mmr {
            let mut off = 0;
            for _ in 0..bpp {
                let (b, used) = decode_mmr(&data[off.min(data.len())..], gw, gh)?;
                off += used;
                planes.push(b);
            }
        } else {
            let mut mq = Mq::new(data);
            let mut cx = vec![Cx::default(); gb_context_size(template)];
            let at = [(if template <= 1 { 3 } else { 2 }, -1), (-3, -1), (2, -2), (-2, -2)];
            for _ in 0..bpp {
                planes.push(decode_generic_arith(&mut mq, &mut cx, &GenericParams { w: gw, h: gh, template, tpgdon: false, at, skip: skip.as_ref() })?);
            }
        }
        planes.reverse(); // planes[0] = LSB after reversal? decode order is MSB first
        // planes now LSB..MSB; apply Gray-code decoding from the MSB down.
        let n = planes.len();
        for j in (0..n.saturating_sub(1)).rev() {
            let (lo, hi) = planes.split_at_mut(j + 1);
            let upper = &hi[0];
            let cur = &mut lo[j];
            for (a, b) in cur.data.iter_mut().zip(upper.data.iter()) {
                *a ^= *b;
            }
        }
        let mut bm = Bitmap::new(ri.w, ri.h)?;
        if defpixel != 0 {
            bm.fill(1);
        }
        for mg in 0..gh as i32 {
            for ng in 0..gw as i32 {
                let mut v = 0usize;
                for (j, pl) in planes.iter().enumerate() {
                    v |= (pl.get(ng, mg) as usize) << j;
                }
                let v = v.min(pats.len() - 1);
                let (x, y) = place(ng, mg);
                spend(20 + pats[v].data.len() as u64 * 2)?;
                bm.compose(&pats[v], x, y, op);
            }
        }
        Ok((ri, bm))
    }

    fn place_region(&mut self, seg: &Segment<'_>, ri: RegionInfo, bm: Bitmap) -> R<()> {
        let immediate = matches!(seg.kind, 6 | 7 | 22 | 23 | 38 | 39 | 42 | 43);
        if !immediate {
            self.regions.insert(seg.number, (bm, ri.x, ri.y));
            return Ok(());
        }
        let default = self.page_default;
        let Some(page) = self.page.as_mut() else { return Ok(()) };
        if self.striped_unknown {
            page.grow_height(ri.y.saturating_add(ri.h), default)?;
        }
        page.compose(&bm, ri.x as i32, ri.y as i32, ri.op);
        Ok(())
    }

    fn run(&mut self, segs: &[Segment<'_>]) -> R<()> {
        for seg in segs {
            if self.page_done && seg.kind != 51 {
                // Only the first page is decoded.
                if seg.kind == 48 {
                    break;
                }
            }
            let res = match seg.kind {
                0 => self.symbol_dictionary(seg),
                4 | 6 | 7 => self.text_region(seg).and_then(|(ri, bm)| self.place_region(seg, ri, bm)),
                16 => self.pattern_dictionary(seg),
                20 | 22 | 23 => self.halftone_region(seg).and_then(|(ri, bm)| self.place_region(seg, ri, bm)),
                36 | 38 | 39 => self.generic_region(seg).and_then(|(ri, bm)| self.place_region(seg, ri, bm)),
                40 | 42 | 43 => self.refinement_region(seg).and_then(|(ri, bm)| self.place_region(seg, ri, bm)),
                48 => {
                    let d = seg.data;
                    if self.page.is_some() {
                        self.page_done = true;
                        break;
                    }
                    let w = read_u32(d, 0).unwrap_or(0);
                    let h = read_u32(d, 4).unwrap_or(0);
                    let flags = *d.get(16).unwrap_or(&0);
                    let striping = u16::from_be_bytes([*d.get(17).unwrap_or(&0), *d.get(18).unwrap_or(&0)]);
                    self.page_default = ((flags >> 2) & 1) as u32;
                    self.page_op = (flags >> 3) & 3;
                    let unknown = h == 0xFFFF_FFFF;
                    self.striped_unknown = unknown && striping & 0x8000 != 0 || unknown;
                    let mut page = Bitmap::new(w, if unknown { 0 } else { h })?;
                    if self.page_default != 0 {
                        page.fill(1);
                    }
                    self.page = Some(page);
                    Ok(())
                }
                49 => {
                    self.page_done = true;
                    Ok(())
                }
                50 => {
                    // End of stripe: y coordinate of last row.
                    let y = read_u32(seg.data, 0).unwrap_or(0);
                    let default = self.page_default;
                    if let Some(page) = self.page.as_mut() {
                        if self.striped_unknown {
                            page.grow_height(y.saturating_add(1), default)?;
                        }
                    }
                    Ok(())
                }
                53 => {
                    let t = parse_custom_table(seg.data)?;
                    self.tables.insert(seg.number, t);
                    Ok(())
                }
                51 => break,
                _ => Ok(()),
            };
            if let Err(e) = res {
                // Keep what was decoded so far when a later segment is broken.
                if self.page.is_none() {
                    return Err(e);
                }
            }
            let _ = seg.page;
        }
        Ok(())
    }
}

fn export_flags(total: u32, next: &mut dyn FnMut(()) -> Option<i32>) -> Vec<bool> {
    let mut v = Vec::with_capacity(total as usize);
    let mut flag = false;
    let mut guard = 0;
    while (v.len() as u32) < total {
        guard += 1;
        if guard > 1 << 22 {
            break;
        }
        let Some(run) = next(()) else { break };
        let run = run.max(0) as usize;
        let n = run.min(total as usize - v.len());
        v.extend(std::iter::repeat(flag).take(n));
        flag = !flag;
    }
    v.resize(total as usize, false);
    v
}

fn finish(st: State) -> R<Jbig2Bitmap> {
    let page = st.page.ok_or_else(|| Jbig2Error("no page information".into()))?;
    Ok(Jbig2Bitmap { width: page.w, height: page.h, stride: page.stride, data: page.data })
}

/// PDF JBIG2Decode: embedded page data plus optional /JBIG2Globals.
pub fn decode_embedded(data: &[u8], globals: Option<&[u8]>) -> Result<Jbig2Bitmap, Jbig2Error> {
    allow(data.len() + globals.map_or(0, |g| g.len()));
    let mut st = State::default();
    if let Some(g) = globals {
        let gsegs = parse_segments(g, true);
        st.run(&gsegs)?;
    }
    let segs = parse_segments(data, true);
    st.run(&segs)?;
    finish(st)
}

/// Standalone JBIG2 file (first page).
pub fn decode_file(data: &[u8]) -> Result<Jbig2Bitmap, Jbig2Error> {
    const ID: [u8; 8] = [0x97, 0x4A, 0x42, 0x32, 0x0D, 0x0A, 0x1A, 0x0A];
    if data.len() < 9 || data[..8] != ID {
        return err("not a JBIG2 file");
    }
    allow(data.len());
    let flags = data[8];
    let sequential = flags & 1 != 0;
    let p = if flags & 2 == 0 { 13 } else { 9 };
    let segs = parse_segments(&data[p.min(data.len())..], sequential);
    let mut st = State::default();
    st.run(&segs)?;
    finish(st)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::codec::jpx::mq::Cx;

    /// Minimal MQ encoder (Annex E) used only to produce test streams.
    struct Enc {
        a: u32,
        c: u32,
        ct: i32,
        b: i32,
        out: Vec<u8>,
    }
    impl Enc {
        fn new() -> Self {
            Enc { a: 0x8000, c: 0, ct: 12, b: -1, out: Vec::new() }
        }
        fn byteout(&mut self) {
            if self.b == 0xFF {
                self.out.push(0xFF);
                self.b = (self.c >> 20) as i32;
                self.c &= 0xFFFFF;
                self.ct = 7;
            } else if self.c < 0x8000000 {
                if self.b >= 0 {
                    self.out.push(self.b as u8);
                }
                self.b = (self.c >> 19) as i32;
                self.c &= 0x7FFFF;
                self.ct = 8;
            } else {
                self.b += 1;
                if self.b == 0xFF {
                    self.c &= 0x7FFFFFF;
                    self.out.push(0xFF);
                    self.b = (self.c >> 20) as i32;
                    self.c &= 0xFFFFF;
                    self.ct = 7;
                } else {
                    if self.b >= 0 {
                        self.out.push(self.b as u8);
                    }
                    self.b = (self.c >> 19) as i32;
                    self.c &= 0x7FFFF;
                    self.ct = 8;
                }
            }
        }
        fn renorm(&mut self) {
            loop {
                self.a <<= 1;
                self.c <<= 1;
                self.ct -= 1;
                if self.ct == 0 {
                    self.byteout();
                }
                if self.a & 0x8000 != 0 {
                    break;
                }
            }
        }
        fn encode(&mut self, cx: &mut Cx, d: u32) {
            use crate::codec::jpx::mq::QE;
            let (qe, nmps, nlps, sw) = QE[(cx.0 >> 1) as usize];
            let mps = cx.0 & 1;
            let qe = qe as u32;
            if d == mps as u32 {
                self.a -= qe;
                if self.a & 0x8000 == 0 {
                    if self.a < qe {
                        self.a = qe;
                    } else {
                        self.c += qe;
                    }
                    cx.0 = nmps << 1 | mps;
                    self.renorm();
                } else {
                    self.c += qe;
                }
            } else {
                self.a -= qe;
                if self.a < qe {
                    self.c += qe;
                } else {
                    self.a = qe;
                }
                cx.0 = nlps << 1 | (mps ^ sw);
                self.renorm();
            }
        }
        fn flush(mut self) -> Vec<u8> {
            let temp = self.c + self.a;
            self.c |= 0xFFFF;
            if self.c >= temp {
                self.c -= 0x8000;
            }
            self.c <<= self.ct;
            self.byteout();
            self.c <<= self.ct;
            self.byteout();
            if self.b >= 0 && self.b != 0xFF {
                self.out.push(self.b as u8);
            }
            self.out.push(0xFF);
            self.out.push(0xAC);
            self.out
        }
    }

    #[test]
    fn generic_region_roundtrip_template0() {
        // Encode a test bitmap with the same context model, then decode it.
        let (w, h) = (67u32, 23u32);
        let mut src = Bitmap::new(w, h).unwrap();
        for y in 0..h {
            for x in 0..w {
                if (x * 7 + y * 3) % 11 < 4 || (x as i32 - 30).abs() + (y as i32 - 11).abs() < 8 {
                    src.set(x, y, 1);
                }
            }
        }
        let mut enc = Enc::new();
        let mut cx = vec![Cx::default(); 1 << 16];
        for y in 0..h as i32 {
            for x in 0..w as i32 {
                let g = |dx: i32, dy: i32| src.get(x + dx, y + dy);
                let ctx = (g(-2, -2) << 15) | (g(-1, -2) << 14) | (g(0, -2) << 13) | (g(1, -2) << 12) | (g(2, -2) << 11)
                    | (g(-3, -1) << 10) | (g(-2, -1) << 9) | (g(-1, -1) << 8) | (g(0, -1) << 7) | (g(1, -1) << 6) | (g(2, -1) << 5)
                    | (g(3, -1) << 4) | (g(-4, 0) << 3) | (g(-3, 0) << 2) | (g(-2, 0) << 1) | g(-1, 0);
                enc.encode(&mut cx[ctx as usize], src.get(x, y));
            }
        }
        let data = enc.flush();
        let mut mq = Mq::new(&data);
        let mut dcx = vec![Cx::default(); 1 << 16];
        let out = decode_generic_arith(
            &mut mq,
            &mut dcx,
            &GenericParams { w, h, template: 0, tpgdon: false, at: [(3, -1), (-3, -1), (2, -2), (-2, -2)], skip: None },
        )
        .unwrap();
        assert!(out.data == src.data);
    }

    #[test]
    fn huffman_tables_build() {
        for n in 1..=15 {
            let t = std_table(n);
            assert!(!t.codes.is_empty());
        }
        // B.1: value 5 is coded as 0 + 4 bits 0101.
        let t = std_table(1);
        let data = [0b0010_1000];
        let mut br = BitReader::new(&data);
        assert_eq!(t.decode(&mut br), Some(Some(5)));
    }

    fn put(bits: &mut Vec<bool>, t: &HuffTable, v: Option<i32>) {
        for &(code, len, line) in &t.codes {
            let hit = match (v, line.kind) {
                (None, 3) => true,
                (Some(v), 0) => v >= line.low && (v as i64) < line.low as i64 + (1i64 << line.rangelen),
                _ => false,
            };
            if hit {
                for i in (0..len).rev() {
                    bits.push((code >> i) & 1 == 1);
                }
                if let Some(v) = v {
                    let off = (v - line.low) as u32;
                    for i in (0..line.rangelen).rev() {
                        bits.push((off >> i) & 1 == 1);
                    }
                }
                return;
            }
        }
        panic!("value not encodable");
    }

    fn put_raw(bits: &mut Vec<bool>, v: u32, n: u32) {
        for i in (0..n).rev() {
            bits.push((v >> i) & 1 == 1);
        }
    }

    fn pack(bits: &[bool]) -> Vec<u8> {
        let mut out = vec![0u8; bits.len().div_ceil(8)];
        for (i, &b) in bits.iter().enumerate() {
            if b {
                out[i / 8] |= 0x80 >> (i % 8);
            }
        }
        out
    }

    #[test]
    fn huffman_dictionaries_with_refinement() {
        let (w, h) = (6u32, 5u32);
        let mut base = Bitmap::new(w, h).unwrap();
        let mut target = Bitmap::new(w, h).unwrap();
        for y in 0..h {
            for x in 0..w {
                let v = ((x + y) % 3 == 0) as u32;
                base.set(x, y, v);
                target.set(x, y, v ^ ((x == 2 && y == 3) as u32));
            }
        }
        // Dictionary A: Huffman, one symbol, uncompressed collective bitmap.
        let mut bits = Vec::new();
        put(&mut bits, &std_table(4), Some(h as i32));
        put(&mut bits, &std_table(2), Some(w as i32));
        put(&mut bits, &std_table(2), None);
        put(&mut bits, &std_table(1), Some(0));
        let mut a = pack(&bits);
        a.extend_from_slice(&base.data);
        let mut bits = Vec::new();
        put(&mut bits, &std_table(1), Some(0));
        put(&mut bits, &std_table(1), Some(1));
        a.extend_from_slice(&pack(&bits));
        let mut seg_a = vec![0x00, 0x01]; // SDHUFF
        seg_a.extend_from_slice(&1u32.to_be_bytes());
        seg_a.extend_from_slice(&1u32.to_be_bytes());
        seg_a.extend_from_slice(&a);

        // Refinement data (template 0, default AT) for `target` with reference `base`.
        let mut enc = Enc::new();
        let mut cx = vec![Cx::default(); 1 << 13];
        for y in 0..h as i32 {
            for x in 0..w as i32 {
                let g = |dx: i32, dy: i32| target.get(x + dx, y + dy);
                let f = |dx: i32, dy: i32| base.get(x + dx, y + dy);
                let ctx = (g(0, -1) << 12) | (g(1, -1) << 11) | (g(-1, 0) << 10) | (g(-1, -1) << 9)
                    | (f(0, -1) << 8) | (f(1, -1) << 7) | (f(-1, 0) << 6) | (f(0, 0) << 5) | (f(1, 0) << 4)
                    | (f(-1, 1) << 3) | (f(0, 1) << 2) | (f(1, 1) << 1) | f(-1, -1);
                enc.encode(&mut cx[ctx as usize], target.get(x, y));
            }
        }
        let rdata = enc.flush();
        // Dictionary B: Huffman + refinement/aggregation of A's symbol.
        let mut bits = Vec::new();
        put(&mut bits, &std_table(4), Some(h as i32));
        put(&mut bits, &std_table(2), Some(w as i32));
        put(&mut bits, &std_table(1), Some(1)); // REFAGGNINST
        put_raw(&mut bits, 0, 1); // symbol id (SBSYMCODELEN = 1)
        put(&mut bits, &std_table(15), Some(0));
        put(&mut bits, &std_table(15), Some(0));
        put(&mut bits, &std_table(1), Some(rdata.len() as i32));
        let mut b = pack(&bits);
        b.extend_from_slice(&rdata);
        let mut bits = Vec::new();
        put(&mut bits, &std_table(2), None);
        put(&mut bits, &std_table(1), Some(1)); // input symbol not exported
        put(&mut bits, &std_table(1), Some(1)); // new symbol exported
        b.extend_from_slice(&pack(&bits));
        let mut seg_b = vec![0x00, 0x03]; // SDHUFF | SDREFAGG, SDRTEMPLATE 0
        seg_b.extend_from_slice(&[0xFF, 0xFF, 0xFF, 0xFF]); // RAT (-1,-1),(-1,-1)
        seg_b.extend_from_slice(&1u32.to_be_bytes());
        seg_b.extend_from_slice(&1u32.to_be_bytes());
        seg_b.extend_from_slice(&b);

        let mut st = State::default();
        st.symbol_dictionary(&Segment { number: 1, kind: 0, referred: vec![], page: 1, data: &seg_a }).unwrap();
        assert!(st.symbols[&1][0].data == base.data);
        st.symbol_dictionary(&Segment { number: 2, kind: 0, referred: vec![1], page: 1, data: &seg_b }).unwrap();
        let out = &st.symbols[&2][0];
        assert_eq!((out.w, out.h), (w, h));
        assert!(out.data == target.data);
    }

    #[test]
    fn garbage_no_panic() {
        let mut seed = 7u64;
        for len in [0usize, 5, 20, 64, 300, 2000] {
            let mut d = vec![0u8; len];
            for b in d.iter_mut() {
                seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
                *b = (seed >> 56) as u8;
            }
            let _ = decode_embedded(&d, None);
            let _ = decode_file(&d);
        }
    }
}
