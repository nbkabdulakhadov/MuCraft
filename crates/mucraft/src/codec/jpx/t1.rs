//! EBCOT tier-1 code-block decoding (ISO/IEC 15444-1 Annex D).
//!
//! Each sample's flags hold, besides its own state, the significance of its
//! eight neighbours and the signs of the four direct ones. They are updated
//! when a sample becomes significant, so every context is one load and a
//! table lookup.

use super::mq::{Cx, Mq};

const SIG: u32 = 1;
const VISITED: u32 = 2;
const REFINED: u32 = 4;
const NEG: u32 = 8;
// Significant neighbours.
const N_SIG: u32 = 1 << 4;
const S_SIG: u32 = 1 << 5;
const W_SIG: u32 = 1 << 6;
const E_SIG: u32 = 1 << 7;
const NW_SIG: u32 = 1 << 8;
const NE_SIG: u32 = 1 << 9;
const SW_SIG: u32 = 1 << 10;
const SE_SIG: u32 = 1 << 11;
// Negative direct neighbours.
const N_NEG: u32 = 1 << 12;
const S_NEG: u32 = 1 << 13;
const W_NEG: u32 = 1 << 14;
const E_NEG: u32 = 1 << 15;
/// Any significant neighbour.
const NB: u32 = 0xFF0;
/// The neighbours below, left out in the last row of a stripe when contexts
/// are vertically causal.
const BELOW: u32 = S_SIG | SW_SIG | SE_SIG | S_NEG;

const CX_RL: usize = 17;
const CX_UNI: usize = 18;

const fn bit(f: u32, m: u32) -> u32 {
    (f & m != 0) as u32
}

const fn contrib(n: usize, sig: usize, neg: usize) -> i32 {
    if n >> sig & 1 == 0 {
        0
    } else if n >> neg & 1 != 0 {
        -1
    } else {
        1
    }
}

const fn clamp1(v: i32) -> i32 {
    if v > 1 {
        1
    } else if v < -1 {
        -1
    } else {
        v
    }
}

/// Zero-coding context for each neighbourhood (flags >> 4 & 0xFF), per
/// subband kind (0 LL, 1 HL, 2 LH, 3 HH).
const fn zc_table(kind: u8) -> [u8; 256] {
    let mut t = [0u8; 256];
    let mut n = 0;
    while n < 256 {
        let f = (n as u32) << 4;
        let mut h = bit(f, W_SIG) + bit(f, E_SIG);
        let mut v = bit(f, N_SIG) + bit(f, S_SIG);
        let d = bit(f, NW_SIG) + bit(f, NE_SIG) + bit(f, SW_SIG) + bit(f, SE_SIG);
        t[n] = if kind == 3 {
            let hv = h + v;
            match d {
                0 => if hv > 2 { 2 } else { hv as u8 },
                1 => 3 + if hv > 2 { 2 } else { hv as u8 },
                2 => if hv == 0 { 6 } else { 7 },
                _ => 8,
            }
        } else {
            if kind == 1 {
                let x = h;
                h = v;
                v = x;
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
                d as u8
            }
        };
        n += 1;
    }
    t
}

static ZC: [[u8; 256]; 4] = [zc_table(0), zc_table(1), zc_table(2), zc_table(3)];

/// Sign context and the bit to flip, per direct neighbourhood:
/// index bits 0–3 significance of N, S, W, E, bits 4–7 their signs.
const fn sc_table() -> [u8; 256] {
    let mut t = [0u8; 256];
    let mut n = 0;
    while n < 256 {
        let hc = clamp1(contrib(n, 2, 6) + contrib(n, 3, 7));
        let vc = clamp1(contrib(n, 0, 4) + contrib(n, 1, 5));
        let (c, x) = match (hc, vc) {
            (1, 1) => (13, 0),
            (1, 0) => (12, 0),
            (1, -1) => (11, 0),
            (0, 1) => (10, 0),
            (0, 0) => (9, 0),
            (0, -1) => (10, 1),
            (-1, 1) => (11, 1),
            (-1, 0) => (12, 1),
            _ => (13, 1),
        };
        t[n] = c | x << 7;
        n += 1;
    }
    t
}

static SC: [u8; 256] = sc_table();

fn init_contexts() -> [Cx; 19] {
    let mut c = [Cx::default(); 19];
    c[0] = Cx { idx: 4, mps: 0 };
    c[CX_RL] = Cx { idx: 3, mps: 0 };
    c[CX_UNI] = Cx { idx: 46, mps: 0 };
    c
}

#[derive(Clone, Copy)]
struct Raw<'a> {
    d: &'a [u8],
    p: usize,
    buf: u32,
    ct: u32,
}

/// A source of pass bits: the MQ decoder, or raw bits (bypass mode), which
/// ignore contexts.
trait Bits: Copy {
    const RAW: bool;
    fn bit(&mut self, cx: &mut Cx) -> u32;
}

impl Bits for Mq<'_> {
    const RAW: bool = false;
    #[inline(always)]
    fn bit(&mut self, cx: &mut Cx) -> u32 {
        self.decode(cx)
    }
}

impl Bits for Raw<'_> {
    const RAW: bool = true;
    #[inline(always)]
    fn bit(&mut self, _: &mut Cx) -> u32 {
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

/// Sample state in stripe-column order: the four samples of a stripe
/// column are adjacent, so a column is checked at once. Stripes are padded
/// by a guard stripe above and below and a guard column on each side, which
/// take the neighbour bits of the edge samples.
struct Block {
    w: usize,
    h: usize,
    /// Entries per stripe: (w + 2) columns of 4.
    cs: usize,
    flags: Vec<u32>,
    mag: Vec<u32>,
    zc: &'static [u8; 256],
    vcausal: bool,
}

impl Block {
    /// Index of sample (x, y).
    #[inline(always)]
    fn idx(&self, x: usize, y: usize) -> usize {
        (y / 4 + 1) * self.cs + (x + 1) * 4 + y % 4
    }

    /// The neighbourhood mask for stripe row `r` (stripe-causal contexts drop
    /// the row below the stripe).
    #[inline(always)]
    fn mask(&self, r: usize) -> u32 {
        if self.vcausal && r == 3 {
            !BELOW
        } else {
            !0
        }
    }

    /// Marks sample `i` (in stripe row `r`) significant and tells its
    /// neighbours.
    #[inline(always)]
    fn set_sig(&mut self, i: usize, r: usize, neg: bool) {
        let n = if r == 0 { i - self.cs + 3 } else { i - 1 };
        let s = if r == 3 { i + self.cs - 3 } else { i + 1 };
        let f = &mut self.flags;
        let g = neg as u32;
        f[i] |= SIG | (g * NEG);
        f[n] |= S_SIG | (g * S_NEG);
        f[s] |= N_SIG | (g * N_NEG);
        f[i - 4] |= E_SIG | (g * E_NEG);
        f[i + 4] |= W_SIG | (g * W_NEG);
        f[n - 4] |= SE_SIG;
        f[n + 4] |= SW_SIG;
        f[s - 4] |= NE_SIG;
        f[s + 4] |= NW_SIG;
    }

    #[inline(always)]
    fn decode_sign<C: Bits>(&mut self, c: &mut C, cx: &mut [Cx; 19], i: usize, r: usize, one: u32) {
        let s = if C::RAW {
            c.bit(&mut cx[0])
        } else {
            let f = self.flags[i] & self.mask(r);
            let e = SC[(((f >> 4) & 0xF) | (((f >> 12) & 0xF) << 4)) as usize];
            c.bit(&mut cx[(e & 0x1F) as usize]) ^ (e >> 7) as u32
        };
        self.set_sig(i, r, s == 1);
        self.mag[i] |= one;
    }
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
    let cs = (w + 2) * 4;
    let n = cs * (h.div_ceil(4) + 2);
    let mut b = Block { w, h, cs, flags: vec![0; n], mag: vec![0; n], zc: &ZC[(kind & 3) as usize], vcausal: style & 0x08 != 0 };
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
    let mut mq = Mq::new(if multi { &data[..seg_bounds.first().map(|s| s.2).unwrap_or(0)] } else { data });
    let mut raw: Option<Raw<'_>> = None;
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
                if raw_pass {
                    raw = Some(Raw { d: sl, p: 0, buf: 0, ct: 0 });
                } else {
                    raw = None;
                    mq = Mq::new(sl);
                }
            } else if termall {
                // Terminated pass without its own segment data: nothing left.
                raw = None;
                mq = Mq::new(&[]);
            }
        }
        if reset && k > 0 {
            cx = init_contexts();
        }
        let one = 1u32 << bp;
        match (ty, raw.as_mut()) {
            (0, Some(r)) => spp(&mut b, r, &mut cx, one),
            (0, None) => spp(&mut b, &mut mq, &mut cx, one),
            (1, Some(r)) => mrp(&mut b, r, &mut cx, one),
            (1, None) => mrp(&mut b, &mut mq, &mut cx, one),
            (_, r) => {
                match r {
                    Some(r) => cleanup(&mut b, r, &mut cx, one),
                    None => {
                        cleanup(&mut b, &mut mq, &mut cx, one);
                        if segsym {
                            for _ in 0..4 {
                                mq.decode(&mut cx[CX_UNI]);
                            }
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

/// Significance propagation: insignificant samples with a significant
/// neighbour.
fn spp<C: Bits>(b: &mut Block, c: &mut C, cx: &mut [Cx; 19], one: u32) {
    // The decoder state is worked on as a local copy, which stays in
    // registers through the pass.
    let mut l = *c;
    spp_in(b, &mut l, cx, one);
    *c = l;
}

#[inline(always)]
fn spp_in<C: Bits>(b: &mut Block, c: &mut C, cx: &mut [Cx; 19], one: u32) {
    for y0 in (0..b.h).step_by(4) {
        let rows = (b.h - y0).min(4);
        let mut i0 = b.idx(0, y0);
        for _ in 0..b.w {
            let f = &b.flags[i0..i0 + 4];
            // Nothing to do without a significant neighbour, or when all are
            // significant already.
            if (f[0] | f[1] | f[2] | f[3]) & NB != 0 && f[0] & f[1] & f[2] & f[3] & SIG == 0 {
                for r in 0..rows {
                    let i = i0 + r;
                    let f = b.flags[i];
                    let mask = b.mask(r);
                    if f & SIG == 0 && f & NB & mask != 0 {
                        let ctx = b.zc[((f & mask) >> 4 & 0xFF) as usize] as usize;
                        let v = c.bit(&mut cx[ctx]);
                        b.flags[i] |= VISITED;
                        if v == 1 {
                            b.decode_sign(c, cx, i, r, one);
                        }
                    }
                }
            }
            i0 += 4;
        }
    }
}

/// Magnitude refinement of samples significant before this bit plane.
fn mrp<C: Bits>(b: &mut Block, c: &mut C, cx: &mut [Cx; 19], one: u32) {
    // The decoder state is worked on as a local copy, which stays in
    // registers through the pass.
    let mut l = *c;
    mrp_in(b, &mut l, cx, one);
    *c = l;
}

#[inline(always)]
fn mrp_in<C: Bits>(b: &mut Block, c: &mut C, cx: &mut [Cx; 19], one: u32) {
    for y0 in (0..b.h).step_by(4) {
        let rows = (b.h - y0).min(4);
        let mut i0 = b.idx(0, y0);
        for _ in 0..b.w {
            let f = &b.flags[i0..i0 + 4];
            if (f[0] | f[1] | f[2] | f[3]) & SIG != 0 {
                for r in 0..rows {
                    let i = i0 + r;
                    let f = b.flags[i];
                    if f & (SIG | VISITED) == SIG {
                        let ctx = if f & REFINED != 0 {
                            16
                        } else if f & NB & b.mask(r) != 0 {
                            15
                        } else {
                            14
                        };
                        if c.bit(&mut cx[ctx]) == 1 {
                            b.mag[i] |= one;
                        }
                        b.flags[i] |= REFINED;
                    }
                }
            }
            i0 += 4;
        }
    }
}

/// Cleanup: every sample not coded yet in this bit plane, with run-length
/// coding of empty stripe columns.
fn cleanup<C: Bits>(b: &mut Block, c: &mut C, cx: &mut [Cx; 19], one: u32) {
    // The decoder state is worked on as a local copy, which stays in
    // registers through the pass.
    let mut l = *c;
    cleanup_in(b, &mut l, cx, one);
    *c = l;
}

#[inline(always)]
fn cleanup_in<C: Bits>(b: &mut Block, c: &mut C, cx: &mut [Cx; 19], one: u32) {
    for y0 in (0..b.h).step_by(4) {
        let rows = (b.h - y0).min(4);
        let mut i0 = b.idx(0, y0);
        for _ in 0..b.w {
            let mut r = 0;
            if rows == 4 {
                let f = &b.flags[i0..i0 + 4];
                let busy = SIG | VISITED | NB;
                if (f[0] | f[1] | f[2]) & busy == 0 && f[3] & (SIG | VISITED | (NB & b.mask(3))) == 0 {
                    if C::RAW {
                        return;
                    }
                    if c.bit(&mut cx[CX_RL]) == 0 {
                        i0 += 4;
                        continue;
                    }
                    r = ((c.bit(&mut cx[CX_UNI]) << 1) | c.bit(&mut cx[CX_UNI])) as usize;
                    b.decode_sign(c, cx, i0 + r, r, one);
                    r += 1;
                }
            }
            while r < rows {
                let i = i0 + r;
                let f = b.flags[i];
                if f & (SIG | VISITED) == 0 {
                    let mask = b.mask(r);
                    let ctx = b.zc[((f & mask) >> 4 & 0xFF) as usize] as usize;
                    if c.bit(&mut cx[ctx]) == 1 {
                        b.decode_sign(c, cx, i, r, one);
                    }
                }
                r += 1;
            }
            i0 += 4;
        }
    }
}
