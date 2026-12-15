//! EBCOT tier-1 code-block decoding (ISO/IEC 15444-1 Annex D).
//!
//! One word holds the state of the four samples of a stripe column together
//! with the significance and the signs of the samples around them, so a
//! column with nothing to do is passed over at once, every context is a shift
//! and a table lookup, and a sample that becomes significant is one more bit
//! in its own word and the words beside it.

use super::mq::{Mq, State, STATES};

// Rows of a word are three bits apart: shifted right by 3r, the fields of
// row r are where these constants say.
/// Significance of the 3 × 6 samples around the column, row by row from the
/// row above it: for row 0, bits 0–8 are the sample's surroundings and bit 4
/// the sample itself.
const SIG: u64 = 0x3FFFF;
/// Where a sample's own bit is.
const OWN: u32 = 4;
/// The signs of the same 3 × 6 samples.
const SIGN: u32 = 18;
/// Refined before.
const REFINED: u32 = 36;
/// Coded in this bit plane's first pass.
const VISITED: u32 = 37;
/// One bit for each of the four rows.
const ROWS: u64 = 0o1111;

const CX_RL: usize = 17;
const CX_UNI: usize = 18;

/// The contexts (19 of them; a power of two needs no bounds checks).
type Contexts = [State; 32];

/// What the neighbour with its significance at bit `sig` of `n` adds to the
/// sign prediction; its sign is the bit below.
const fn contrib(n: usize, sig: usize) -> i32 {
    if n >> sig & 1 == 0 {
        0
    } else if n >> (sig - 1) & 1 != 0 {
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

/// Zero-coding context for each neighbourhood (bits as in [`SIG`]), per
/// subband kind (0 LL, 1 HL, 2 LH, 3 HH).
const fn zc_table(kind: u8) -> [u8; 512] {
    let mut t = [0u8; 512];
    let mut n = 0;
    while n < 512 {
        let mut h = (n >> 3 & 1) + (n >> 5 & 1);
        let mut v = (n >> 1 & 1) + (n >> 7 & 1);
        let d = (n & 1) + (n >> 2 & 1) + (n >> 6 & 1) + (n >> 8 & 1);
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

static ZC: [[u8; 512]; 4] = [zc_table(0), zc_table(1), zc_table(2), zc_table(3)];

/// Sign context and the bit to flip (bit 7) by the direct neighbours: the
/// significance of N, W, E, S in bits 1, 3, 5, 7, each above its sign.
const fn sc_table() -> [u8; 256] {
    let mut t = [0u8; 256];
    let mut n = 0;
    while n < 256 {
        let hc = clamp1(contrib(n, 3) + contrib(n, 5));
        let vc = clamp1(contrib(n, 1) + contrib(n, 7));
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

fn init_contexts() -> Contexts {
    let mut c = [STATES[0]; 32];
    c[0] = STATES[4 << 1];
    c[CX_RL] = STATES[3 << 1];
    c[CX_UNI] = STATES[46 << 1];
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
    fn bit(&mut self, cx: &mut State) -> u32;
}

impl Bits for Mq<'_> {
    const RAW: bool = false;
    #[inline(always)]
    fn bit(&mut self, cx: &mut State) -> u32 {
        self.symbol(cx)
    }
}

impl Bits for Raw<'_> {
    const RAW: bool = true;
    #[inline(always)]
    fn bit(&mut self, _: &mut State) -> u32 {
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

/// The buffers of a block, kept from one block to the next.
#[derive(Default)]
pub struct Scratch {
    flags: Vec<u64>,
    mag: Vec<u32>,
}

/// A decoded block: the samples row by row, each its magnitude with the sign
/// on top.
pub struct Decoded<'s> {
    pub samples: &'s [u32],
    /// The middle of what the planes not decoded could add, in halves.
    pub half: u32,
}

/// A code block being decoded. The words of a stripe are adjacent, with a
/// guard word on each side and a guard stripe above and below, which take
/// what the samples at the edges tell their neighbours.
struct Block<'s> {
    w: usize,
    h: usize,
    flags: &'s mut [u64],
    mag: &'s mut [u32],
    zc: &'static [u8; 512],
    /// Contexts do not see the stripe below.
    causal: bool,
}

/// The three stripes a column's samples are seen from, and the rows of
/// samples of the middle one.
struct Stripe<'s> {
    above: &'s mut [u64],
    here: &'s mut [u64],
    below: &'s mut [u64],
    mag: &'s mut [u32],
    w: usize,
    /// The rows the stripe has (the last one may have fewer than four).
    rows: u64,
    zc: &'static [u8; 512],
    causal: bool,
}

impl Block<'_> {
    #[inline(always)]
    fn stripe(&mut self, k: usize) -> Stripe<'_> {
        let (w, cs) = (self.w, self.w + 2);
        let (above, rest) = self.flags[k * cs..(k + 3) * cs].split_at_mut(cs);
        let (here, below) = rest.split_at_mut(cs);
        let n = (self.h - 4 * k).min(4);
        let mag = &mut self.mag[4 * k * w..(4 * k + n) * w];
        Stripe { above, here, below, mag, w, rows: ROWS & ((1 << (3 * n)) - 1), zc: self.zc, causal: self.causal }
    }
}

impl Stripe<'_> {
    /// Decodes the sign of the sample at row `r3 / 3` of column `x`, whose
    /// word is `f`, and makes it significant with magnitude `one`.
    #[inline(always)]
    fn appear<C: Bits>(&mut self, c: &mut C, cx: &mut Contexts, f: &mut u64, x: usize, r3: u32, one: u32) {
        let g = *f >> r3;
        let neg = if C::RAW {
            c.bit(&mut cx[0])
        } else {
            let e = SC[((g & 0xAA) | (g >> SIGN & 0xAA) >> 1) as usize];
            c.bit(&mut cx[(e & 0x1F) as usize]) ^ (e >> 7) as u32
        };
        let m = 1 | (neg as u64) << SIGN;
        *f |= m << (OWN + r3);
        self.here[x] |= m << (OWN + 1 + r3);
        self.here[x + 2] |= m << (OWN - 1 + r3);
        if r3 == 0 && !self.causal {
            self.above[x] |= m << 17;
            self.above[x + 1] |= m << 16;
            self.above[x + 2] |= m << 15;
        }
        if r3 == 9 {
            self.below[x] |= m << 2;
            self.below[x + 1] |= m << 1;
            self.below[x + 2] |= m;
        }
        self.mag[r3 as usize / 3 * self.w + x] = one | neg << 31;
    }

    /// Whether the sample at row `r3 / 3` becomes significant.
    #[inline(always)]
    fn appears<C: Bits>(&self, c: &mut C, cx: &mut Contexts, f: u64, r3: u32) -> bool {
        c.bit(&mut cx[(self.zc[(f >> r3 & 0x1FF) as usize] & 31) as usize]) != 0
    }
}

/// Decodes a code block.
#[allow(clippy::too_many_arguments)]
pub fn decode_block<'s>(scratch: &'s mut Scratch, data: &[u8], segs: &[(u32, u32)], w: usize, h: usize, kind: u8, mb: u32, zero_bp: u32, passes: u32, style: u8) -> Decoded<'s> {
    let Scratch { flags, mag } = scratch;
    mag.clear();
    mag.resize(w * h, 0);
    let mb = mb.min(30);
    if zero_bp >= mb || w == 0 || h == 0 {
        return Decoded { samples: mag, half: 0 };
    }
    let stripes = h.div_ceil(4);
    flags.clear();
    flags.resize((w + 2) * (stripes + 2), 0);
    let p0 = (mb - 1 - zero_bp) as i32;
    let bypass = style & 0x01 != 0;
    let reset = style & 0x02 != 0;
    let termall = style & 0x04 != 0;
    let segsym = style & 0x20 != 0;
    let mut b = Block { w, h, flags, mag, zc: &ZC[(kind & 3) as usize], causal: style & 0x08 != 0 };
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
                match (ty, raw.as_mut()) {
            (0, Some(r)) => spp(&mut b, r, &mut cx, bp as u32),
            (0, None) => spp(&mut b, &mut mq, &mut cx, bp as u32),
            (1, Some(r)) => mrp(&mut b, r, &mut cx, bp as u32),
            (1, None) => mrp(&mut b, &mut mq, &mut cx, bp as u32),
            (_, r) => {
                match r {
                    Some(r) => cleanup(&mut b, r, &mut cx, bp as u32),
                    None => {
                        cleanup(&mut b, &mut mq, &mut cx, bp as u32);
                        if segsym {
                            for _ in 0..4 {
                                mq.symbol(&mut cx[CX_UNI]);
                            }
                        }
                    }
                }
            }
        }
        last_bp = bp;
    }
    Decoded { samples: b.mag, half: if last_bp > 0 { 1 << last_bp } else { 0 } }
}

// The passes work on a local copy of the decoder's state, which stays in
// registers.

/// Significance propagation: insignificant samples with a significant
/// neighbour.
fn spp<C: Bits>(b: &mut Block, c: &mut C, cx: &mut Contexts, bp: u32) {
    let mut l = *c;
    for k in 0..b.h.div_ceil(4) {
        let mut s = b.stripe(k);
        for x in 0..s.w {
            let mut f = s.here[x + 1];
            if f & SIG == 0 {
                continue;
            }
            // Rows that have anything significant around them.
            let open = !(f >> OWN) & s.rows;
            let near = f | f >> 1 | f >> 2;
            let mut todo = (near | near >> 3 | near >> 6) & open;
            if todo == 0 {
                continue;
            }
            while todo != 0 {
                let r3 = todo.trailing_zeros();
                f |= 1 << (VISITED + r3);
                if s.appears(&mut l, cx, f, r3) {
                    s.appear(&mut l, cx, &mut f, x, r3, 1 << bp);
                    // Now the row below has a neighbour too.
                    todo |= (8 << r3) & open;
                }
                todo &= todo - 1;
            }
            s.here[x + 1] = f;
        }
    }
    *c = l;
}

/// Magnitude refinement of samples significant before this bit plane.
fn mrp<C: Bits>(b: &mut Block, c: &mut C, cx: &mut Contexts, bp: u32) {
    let mut l = *c;
    for k in 0..b.h.div_ceil(4) {
        let s = b.stripe(k);
        for x in 0..s.w {
            let f = s.here[x + 1];
            let mut todo = f >> OWN & !(f >> VISITED) & s.rows;
            if todo == 0 {
                continue;
            }
            s.here[x + 1] = f | todo << REFINED;
            while todo != 0 {
                let r3 = todo.trailing_zeros();
                let g = f >> r3;
                let ctx = if g >> REFINED & 1 != 0 { 16 } else { 14 + (g & 0x1EF != 0) as usize };
                s.mag[r3 as usize / 3 * s.w + x] |= l.bit(&mut cx[ctx]) << bp;
                todo &= todo - 1;
            }
        }
    }
    *c = l;
}

/// Cleanup: every sample not coded yet in this bit plane, with run-length
/// coding of empty stripe columns.
fn cleanup<C: Bits>(b: &mut Block, c: &mut C, cx: &mut Contexts, bp: u32) {
    let mut l = *c;
    for k in 0..b.h.div_ceil(4) {
        let mut s = b.stripe(k);
        for x in 0..s.w {
            let mut f = s.here[x + 1];
            let mut todo = !(f >> OWN | f >> VISITED) & s.rows;
            if f == 0 && s.rows == ROWS {
                if C::RAW {
                    return;
                }
                if l.bit(&mut cx[CX_RL]) == 0 {
                    continue;
                }
                let r = l.bit(&mut cx[CX_UNI]) << 1 | l.bit(&mut cx[CX_UNI]);
                s.appear(&mut l, cx, &mut f, x, 3 * r, 1 << bp);
                todo &= !1 << (3 * r);
            }
            while todo != 0 {
                let r3 = todo.trailing_zeros();
                if s.appears(&mut l, cx, f, r3) {
                    s.appear(&mut l, cx, &mut f, x, r3, 1 << bp);
                }
                todo &= todo - 1;
            }
            s.here[x + 1] = f & !(ROWS << VISITED);
        }
    }
    *c = l;
}
