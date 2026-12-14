//! EBCOT tier-1 code-block decoding (ISO/IEC 15444-1 Annex D).

use super::mq::{Cx, Mq};

const SIG: u8 = 1;
const VISITED: u8 = 2;
const REFINED: u8 = 4;
const NEG: u8 = 8;

const CX_RL: usize = 17;
const CX_UNI: usize = 18;

fn init_contexts() -> [Cx; 19] {
    let mut c = [Cx::default(); 19];
    c[0] = Cx { idx: 4, mps: 0 };
    c[CX_RL] = Cx { idx: 3, mps: 0 };
    c[CX_UNI] = Cx { idx: 46, mps: 0 };
    c
}

struct Raw<'a> {
    d: &'a [u8],
    p: usize,
    buf: u32,
    ct: u32,
}

impl Raw<'_> {
    fn bit(&mut self) -> u32 {
        if self.ct == 0 {
            let was_ff = self.buf == 0xFF;
            self.buf = *self.d.get(self.p).unwrap_or(&0xFF) as u32;
            self.p += 1;
            self.ct = if was_ff { 7 } else { 8 };
        }
        self.ct -= 1;
        (self.buf >> self.ct) & 1
    }
}

struct Block {
    w: usize,
    h: usize,
    stride: usize,
    flags: Vec<u8>,
    mag: Vec<u32>,
    kind: u8,
    vcausal: bool,
}

impl Block {
    #[inline]
    fn idx(&self, x: usize, y: usize) -> usize {
        (y + 1) * self.stride + x + 1
    }

    /// (h, v, d) counts of significant neighbours.
    #[inline]
    fn nb(&self, x: usize, y: usize) -> (u32, u32, u32) {
        let i = self.idx(x, y);
        let s = self.stride;
        let f = &self.flags;
        let below = !(self.vcausal && y % 4 == 3);
        let g = |j: usize| (f[j] & SIG) as u32;
        let h = g(i - 1) + g(i + 1);
        let mut v = g(i - s);
        let mut d = g(i - s - 1) + g(i - s + 1);
        if below {
            v += g(i + s);
            d += g(i + s - 1) + g(i + s + 1);
        }
        (h, v, d)
    }

    #[inline]
    fn zc_ctx(&self, x: usize, y: usize) -> usize {
        let (mut h, mut v, d) = self.nb(x, y);
        match self.kind {
            3 => {
                let hv = h + v;
                match d {
                    0 => hv.min(2) as usize,
                    1 => 3 + hv.min(2) as usize,
                    2 => {
                        if hv == 0 {
                            6
                        } else {
                            7
                        }
                    }
                    _ => 8,
                }
            }
            k => {
                if k == 1 {
                    std::mem::swap(&mut h, &mut v);
                }
                if h == 2 {
                    8
                } else if h == 1 {
                    if v >= 1 {
                        7
                    } else if d >= 1 {
                        6
                    } else {
                        5
                    }
                } else if v == 2 {
                    4
                } else if v == 1 {
                    3
                } else if d >= 2 {
                    2
                } else {
                    d as usize
                }
            }
        }
    }

    #[inline]
    fn sign_ctx(&self, x: usize, y: usize) -> (usize, u32) {
        let i = self.idx(x, y);
        let s = self.stride;
        let f = &self.flags;
        let contrib = |j: usize| -> i32 {
            if f[j] & SIG == 0 {
                0
            } else if f[j] & NEG != 0 {
                -1
            } else {
                1
            }
        };
        let below = !(self.vcausal && y % 4 == 3);
        let hc = (contrib(i - 1) + contrib(i + 1)).clamp(-1, 1);
        let vc = (contrib(i - s) + if below { contrib(i + s) } else { 0 }).clamp(-1, 1);
        match (hc, vc) {
            (1, 1) => (13, 0),
            (1, 0) => (12, 0),
            (1, -1) => (11, 0),
            (0, 1) => (10, 0),
            (0, 0) => (9, 0),
            (0, -1) => (10, 1),
            (-1, 1) => (11, 1),
            (-1, 0) => (12, 1),
            _ => (13, 1),
        }
    }
}

enum Coder<'a> {
    Mq(Mq<'a>),
    Raw(Raw<'a>),
}

/// Decodes a code-block. Returns coefficients scaled by 2 (one fractional
/// bit for midpoint reconstruction), signed.
#[allow(clippy::too_many_arguments)]
pub fn decode_block(data: &[u8], segs: &[(u32, u32)], w: usize, h: usize, kind: u8, mb: u32, zero_bp: u32, passes: u32, style: u8) -> Vec<i32> {
    let mut out = vec![0i32; w * h];
    let mb = mb.min(30);
    if zero_bp >= mb || w == 0 || h == 0 {
        return out;
    }
    let p0 = (mb - 1 - zero_bp) as i32;
    let bypass = style & 0x01 != 0;
    let reset = style & 0x02 != 0;
    let termall = style & 0x04 != 0;
    let segsym = style & 0x20 != 0;
    let stride = w + 2;
    let mut b = Block { w, h, stride, flags: vec![0; stride * (h + 2)], mag: vec![0; stride * (h + 2)], kind, vcausal: style & 0x08 != 0 };
    let mut cx = init_contexts();
    // Segment boundaries in pass indices.
    let mut seg_bounds: Vec<(u32, usize, usize)> = Vec::new(); // (first pass, start, end)
    {
        let mut pass = 0u32;
        let mut off = 0usize;
        for &(np, len) in segs {
            let e = (off + len as usize).min(data.len());
            seg_bounds.push((pass, off.min(data.len()), e));
            pass += np;
            off += len as usize;
        }
    }
    let multi = termall || bypass;
    let mut coder = Coder::Mq(Mq::new(if multi { &data[..seg_bounds.first().map(|s| s.2).unwrap_or(0)] } else { data }));
    let mut seg_i = 0usize;
    let mut last_bp = p0;
    for k in 0..passes.min(3 * 31 + 1) {
        let (bp, ty) = if k == 0 { (p0, 2) } else { (p0 - ((k as i32 + 2) / 3), ((k - 1) % 3) as u8) };
        if bp < 0 {
            break;
        }
        let raw_pass = bypass && k >= 10 && ty != 2;
        if multi && k > 0 {
            // New segment starting at this pass?
            if seg_i + 1 < seg_bounds.len() && seg_bounds[seg_i + 1].0 == k {
                seg_i += 1;
                let (_, s, e) = seg_bounds[seg_i];
                let sl = &data[s..e];
                coder = if raw_pass { Coder::Raw(Raw { d: sl, p: 0, buf: 0, ct: 0 }) } else { Coder::Mq(Mq::new(sl)) };
            } else if termall {
                // Terminated pass without its own segment data: nothing left.
                let sl: &[u8] = &[];
                coder = Coder::Mq(Mq::new(sl));
            }
        }
        if reset && k > 0 {
            cx = init_contexts();
        }
        let one = 1u32 << bp;
        match ty {
            0 => spp(&mut b, &mut coder, &mut cx, one),
            1 => mrp(&mut b, &mut coder, &mut cx, one),
            _ => {
                cleanup(&mut b, &mut coder, &mut cx, one);
                if segsym {
                    if let Coder::Mq(m) = &mut coder {
                        for _ in 0..4 {
                            m.decode(&mut cx[CX_UNI]);
                        }
                    }
                }
                for f in b.flags.iter_mut() {
                    *f &= !VISITED;
                }
            }
        }
        last_bp = bp;
    }
    let half = if last_bp > 0 { 1u32 << last_bp } else { 0 };
    for y in 0..h {
        for x in 0..w {
            let i = b.idx(x, y);
            let m = b.mag[i];
            if m != 0 {
                let v = ((m as i64) << 1) + half as i64;
                let v = v.min(i32::MAX as i64) as i32;
                out[y * w + x] = if b.flags[i] & NEG != 0 { -v } else { v };
            }
        }
    }
    out
}

#[inline]
fn bit(coder: &mut Coder<'_>, cx: &mut [Cx; 19], c: usize) -> u32 {
    match coder {
        Coder::Mq(m) => m.decode(&mut cx[c]),
        Coder::Raw(r) => r.bit(),
    }
}

fn decode_sign(b: &mut Block, coder: &mut Coder<'_>, cx: &mut [Cx; 19], x: usize, y: usize, one: u32) {
    let s = match coder {
        Coder::Raw(r) => r.bit(),
        Coder::Mq(m) => {
            let (c, xr) = b.sign_ctx(x, y);
            m.decode(&mut cx[c]) ^ xr
        }
    };
    let i = b.idx(x, y);
    b.flags[i] |= SIG | if s == 1 { NEG } else { 0 };
    b.mag[i] |= one;
}

fn spp(b: &mut Block, coder: &mut Coder<'_>, cx: &mut [Cx; 19], one: u32) {
    for y0 in (0..b.h).step_by(4) {
        for x in 0..b.w {
            for y in y0..(y0 + 4).min(b.h) {
                let i = b.idx(x, y);
                if b.flags[i] & SIG != 0 {
                    continue;
                }
                let (h, v, d) = b.nb(x, y);
                if h + v + d == 0 {
                    continue;
                }
                let c = b.zc_ctx(x, y);
                let v = bit(coder, cx, c);
                b.flags[i] |= VISITED;
                if v == 1 {
                    decode_sign(b, coder, cx, x, y, one);
                }
            }
        }
    }
}

fn mrp(b: &mut Block, coder: &mut Coder<'_>, cx: &mut [Cx; 19], one: u32) {
    for y0 in (0..b.h).step_by(4) {
        for x in 0..b.w {
            for y in y0..(y0 + 4).min(b.h) {
                let i = b.idx(x, y);
                let f = b.flags[i];
                if f & SIG == 0 || f & VISITED != 0 {
                    continue;
                }
                let c = if f & REFINED != 0 {
                    16
                } else {
                    let (h, v, d) = b.nb(x, y);
                    if h + v + d == 0 {
                        14
                    } else {
                        15
                    }
                };
                let v = bit(coder, cx, c);
                if v == 1 {
                    b.mag[i] |= one;
                }
                b.flags[i] |= REFINED;
            }
        }
    }
}

fn cleanup(b: &mut Block, coder: &mut Coder<'_>, cx: &mut [Cx; 19], one: u32) {
    for y0 in (0..b.h).step_by(4) {
        for x in 0..b.w {
            let mut y = y0;
            let full = y0 + 4 <= b.h;
            if full {
                let all_zero = (y0..y0 + 4).all(|yy| {
                    let i = b.idx(x, yy);
                    b.flags[i] & (SIG | VISITED) == 0 && {
                        let (h, v, d) = b.nb(x, yy);
                        h + v + d == 0
                    }
                });
                if all_zero {
                    let Coder::Mq(m) = coder else { return };
                    if m.decode(&mut cx[CX_RL]) == 0 {
                        continue;
                    }
                    let r = (m.decode(&mut cx[CX_UNI]) << 1) | m.decode(&mut cx[CX_UNI]);
                    y = y0 + r as usize;
                    decode_sign(b, coder, cx, x, y, one);
                    y += 1;
                }
            }
            while y < (y0 + 4).min(b.h) {
                let i = b.idx(x, y);
                if b.flags[i] & (SIG | VISITED) == 0 {
                    let c = b.zc_ctx(x, y);
                    if bit(coder, cx, c) == 1 {
                        decode_sign(b, coder, cx, x, y, one);
                    }
                }
                y += 1;
            }
        }
    }
}
