//! Inverse photo core transform and overlap filters (ported from jxrlib:
//! strInvTransform.c, strTransform.c).
//!
//! Each plane is one buffer of macroblocks in rows (`stride` entries per
//! macroblock, `mbw` per row, one spare row): `p1` is the macroblock being
//! processed and `p0` the one above it, so the offsets of the original
//! two-row window carry over unchanged (negative ones reach the left
//! neighbour).

use super::core::{YUV_420, YUV_422};

type P = isize;

#[inline(always)]
fn ix(p: P) -> usize {
    p as usize
}

#[inline(always)]
fn irot1(b: &mut [i32], a: P, c: P) {
    b[ix(a)] = b[ix(a)].wrapping_sub(b[ix(c)].wrapping_add(1) >> 1);
    b[ix(c)] = b[ix(c)].wrapping_add(b[ix(a)].wrapping_add(1) >> 1);
}

#[inline(always)]
fn irot2(a: &mut i64, b: &mut i64) {
    *a -= (*b * 3 + 4) >> 3;
    *b += (*a * 3 + 4) >> 3;
}

pub fn dct2x2dn(b: &mut [i32], pa: P, pb: P, pc: P, pd: P) {
    let (mut a, mut bb, cc, mut d) = (b[ix(pa)] as i64, b[ix(pb)] as i64, b[ix(pc)] as i64, b[ix(pd)] as i64);
    a += d;
    bb -= cc;
    let t = (a - bb) >> 1;
    let c = t - d;
    d = t - cc;
    a -= d;
    bb += c;
    b[ix(pa)] = (a) as i32;
    b[ix(pb)] = (bb) as i32;
    b[ix(pc)] = (c) as i32;
    b[ix(pd)] = (d) as i32;
}

fn dct2x2up(b: &mut [i32], pa: P, pb: P, pc: P, pd: P) {
    let (mut a, mut bb, cc, mut d) = (b[ix(pa)] as i64, b[ix(pb)] as i64, b[ix(pc)] as i64, b[ix(pd)] as i64);
    a += d;
    bb -= cc;
    let t = (a - bb + 1) >> 1;
    let c = t - d;
    d = t - cc;
    a -= d;
    bb += c;
    b[ix(pa)] = (a) as i32;
    b[ix(pb)] = (bb) as i32;
    b[ix(pc)] = (c) as i32;
    b[ix(pd)] = (d) as i32;
}

/// 2×2 DCT with post-scaling (strDCT2x2dnDec).
pub fn dct2x2dn_dec(b: &mut [i32], pa: P, pb: P, pc: P, pd: P) {
    dct2x2dn(b, pa, pb, pc, pd);
    for p in [pa, pb, pc, pd] {
        b[ix(p)] = b[ix(p)].wrapping_mul(2);
    }
}

fn four_butterfly(b: &mut [i32], p: P, i: [P; 16]) {
    for k in 0..4 {
        dct2x2dn(b, p + i[k * 4], p + i[k * 4 + 1], p + i[k * 4 + 2], p + i[k * 4 + 3]);
    }
}

fn inv_odd(b: &mut [i32], pa: P, pb: P, pc: P, pd: P) {
    let (mut a, mut bb, mut c, mut d) = (b[ix(pa)] as i64, b[ix(pb)] as i64, b[ix(pc)] as i64, b[ix(pd)] as i64);
    bb += d;
    a -= c;
    d -= bb >> 1;
    c += (a + 1) >> 1;
    irot2(&mut a, &mut bb);
    irot2(&mut c, &mut d);
    c -= (bb + 1) >> 1;
    d = ((a + 1) >> 1) - d;
    bb += c;
    a -= d;
    b[ix(pa)] = (a) as i32;
    b[ix(pb)] = (bb) as i32;
    b[ix(pc)] = (c) as i32;
    b[ix(pd)] = (d) as i32;
}

fn inv_odd_odd(b: &mut [i32], pa: P, pb: P, pc: P, pd: P) {
    let (mut a, mut bb, mut c, mut d) = (b[ix(pa)] as i64, b[ix(pb)] as i64, b[ix(pc)] as i64, b[ix(pd)] as i64);
    d += a;
    c -= bb;
    let t1 = d >> 1;
    a -= t1;
    let t2 = c >> 1;
    bb += t2;
    a -= (bb * 3 + 3) >> 3;
    bb += (a * 3 + 3) >> 2;
    a -= (bb * 3 + 4) >> 3;
    bb -= t2;
    a += t1;
    c += bb;
    d -= a;
    b[ix(pa)] = (a) as i32;
    b[ix(pb)] = (-bb) as i32;
    b[ix(pc)] = (-c) as i32;
    b[ix(pd)] = (d) as i32;
}

fn inv_odd_odd_post(b: &mut [i32], pa: P, pb: P, pc: P, pd: P) {
    let (mut a, mut bb, mut c, mut d) = (b[ix(pa)] as i64, b[ix(pb)] as i64, b[ix(pc)] as i64, b[ix(pd)] as i64);
    d += a;
    c -= bb;
    let t1 = d >> 1;
    a -= t1;
    let t2 = c >> 1;
    bb += t2;
    a -= (bb * 3 + 6) >> 3;
    bb += (a * 3 + 2) >> 2;
    a -= (bb * 3 + 4) >> 3;
    bb -= t2;
    a += t1;
    c += bb;
    d -= a;
    b[ix(pa)] = (a) as i32;
    b[ix(pb)] = (bb) as i32;
    b[ix(pc)] = (c) as i32;
    b[ix(pd)] = (d) as i32;
}

fn hst_dec1(b: &mut [i32], pa: P, pd: P, alt: bool) {
    let (mut a, mut d) = (b[ix(pa)] as i64, b[ix(pd)] as i64);
    a += d;
    d = (a >> 1) - d;
    a += (d * 3) >> 3;
    d += (a * 3) >> 4;
    if alt {
        d += a >> 7;
        d -= a >> 10;
    }
    b[ix(pa)] = (a) as i32;
    b[ix(pd)] = (d) as i32;
}

fn hst_dec1_edge(a: &mut i64, d: &mut i64) {
    *a += *d;
    *d = (*a >> 1) - *d;
    *a += (*d * 3) >> 3;
    *d += (*a * 3) >> 4;
    *d += *a >> 7;
    *d -= *a >> 10;
    *a += (*d * 3 + 4) >> 3;
    *d -= *a >> 1;
    *a += *d;
    *d = -*d;
}

fn hst_dec(b: &mut [i32], pa: P, pb: P, pc: P, pd: P) {
    let (mut a, mut bb, mut c, mut d) = (b[ix(pa)] as i64, b[ix(pb)] as i64, b[ix(pc)] as i64, b[ix(pd)] as i64);
    bb -= c;
    a += (d * 3 + 4) >> 3;
    d -= bb >> 1;
    c = ((a - bb) >> 1) - c;
    b[ix(pc)] = (d) as i32;
    b[ix(pd)] = (c) as i32;
    b[ix(pa)] = (a - c) as i32;
    b[ix(pb)] = (bb + d) as i32;
}

pub fn idct4x4_stage1(b: &mut [i32], p: P) {
    dct2x2up(b, p, p + 1, p + 2, p + 3);
    inv_odd(b, p + 5, p + 4, p + 7, p + 6);
    inv_odd(b, p + 10, p + 8, p + 11, p + 9);
    inv_odd_odd(b, p + 15, p + 14, p + 13, p + 12);
    for k in 0..4 {
        dct2x2dn(b, p + k, p + 4 + k, p + 8 + k, p + 12 + k);
    }
}

pub fn idct4x4_stage2(b: &mut [i32], p: P) {
    inv_odd(b, p + 32, p + 48, p + 96, p + 112);
    inv_odd(b, p + 128, p + 192, p + 144, p + 208);
    inv_odd_odd(b, p + 160, p + 224, p + 176, p + 240);
    dct2x2up(b, p, p + 64, p + 16, p + 80);
    four_butterfly(b, p, [0, 192, 48, 240, 64, 128, 112, 176, 16, 208, 32, 224, 80, 144, 96, 160]);
}

pub fn normalize_dec(b: &mut [i32], p: P, chroma: bool) {
    if chroma {
        for i in (0..256).step_by(16) {
            b[ix(p + i)] = b[ix(p + i)].wrapping_mul(2);
        }
    }
}

pub fn post2(b: &mut [i32], pa: P, pb: P, alt: bool) {
    let (mut a, mut bb) = (b[ix(pa)] as i64, b[ix(pb)] as i64);
    if alt {
        bb += (a + 2) >> 2;
        a += (bb + 1) >> 1;
        a += bb >> 5;
        a += bb >> 9;
        a += bb >> 13;
        bb += (a + 2) >> 2;
    } else {
        bb += (a + 4) >> 3;
        a += (bb + 2) >> 2;
        bb += (a + 4) >> 3;
    }
    b[ix(pa)] = (a) as i32;
    b[ix(pb)] = (bb) as i32;
}

pub fn post2x2(b: &mut [i32], pa: P, pb: P, pc: P, pd: P, alt: bool) {
    let (mut a, mut bb, mut c, mut d) = (b[ix(pa)] as i64, b[ix(pb)] as i64, b[ix(pc)] as i64, b[ix(pd)] as i64);
    a += d;
    bb += c;
    d -= (a + 1) >> 1;
    c -= (bb + 1) >> 1;
    bb += (a + 2) >> 2;
    a += (bb + 1) >> 1;
    if alt {
        a += bb >> 5;
        a += bb >> 9;
        a += bb >> 13;
    }
    bb += (a + 2) >> 2;
    d += (a + 1) >> 1;
    c += (bb + 1) >> 1;
    a -= d;
    bb -= c;
    b[ix(pa)] = (a) as i32;
    b[ix(pb)] = (bb) as i32;
    b[ix(pc)] = (c) as i32;
    b[ix(pd)] = (d) as i32;
}

pub fn post4(b: &mut [i32], pa: P, pb: P, pc: P, pd: P, alt: bool) {
    let (mut a, mut bb, mut c, mut d) = (b[ix(pa)] as i64, b[ix(pb)] as i64, b[ix(pc)] as i64, b[ix(pd)] as i64);
    a += d;
    bb += c;
    d -= (a + 1) >> 1;
    c -= (bb + 1) >> 1;
    if alt {
        hst_dec1_edge(&mut a, &mut d);
        hst_dec1_edge(&mut bb, &mut c);
        c -= (d + 1) >> 1;
        d += (c + 1) >> 1;
        d += (a + 1) >> 1;
        c += (bb + 1) >> 1;
        a -= d;
        bb -= c;
    } else {
        c -= (d + 1) >> 1;
        d += (c + 1) >> 1;
        d += (a + 1) >> 1;
        c += (bb + 1) >> 1;
        a -= d - ((d * 3 + 16) >> 5);
        bb -= c - ((c * 3 + 16) >> 5);
        d += (a * 3 + 8) >> 4;
        c += (bb * 3 + 8) >> 4;
        a += (d * 3 + 16) >> 5;
        bb += (c * 3 + 16) >> 5;
    }
    b[ix(pa)] = (a) as i32;
    b[ix(pb)] = (bb) as i32;
    b[ix(pc)] = (c) as i32;
    b[ix(pd)] = (d) as i32;
}

fn clip_dcl(dcl: i32, alt: i32) -> i32 {
    if dcl > 0 {
        if alt > 0 {
            dcl.min(alt)
        } else {
            0
        }
    } else if dcl < 0 {
        if alt < 0 {
            dcl.max(alt)
        } else {
            0
        }
    } else {
        0
    }
}

fn dc_compensate(b: &mut [i32], pa: P, pb: P, pc: P, pd: P, dc: i32) {
    let dc = dc >> 1;
    b[ix(pa)] = b[ix(pa)].wrapping_sub(dc);
    b[ix(pd)] = b[ix(pd)].wrapping_sub(dc);
    b[ix(pb)] = b[ix(pb)].wrapping_add(dc);
    b[ix(pc)] = b[ix(pc)].wrapping_add(dc);
}

/// strPost4x4Stage1Split (and its `_alternate` without DC compensation).
pub fn post4x4_stage1_split(b: &mut [i32], p0: P, p1: P, off: P, hpqp: i32, hp_absent: bool, alt: bool) {
    let p2 = p0 + 72 - off;
    let p3 = p1 + 64 - off;
    let p0 = p0 + 12;
    let p1 = p1 + 4;
    for k in 0..4 {
        dct2x2dn(b, p0 + k, p2 + k, p1 + k, p3 + k);
    }
    inv_odd_odd_post(b, p3, p3 + 1, p3 + 2, p3 + 3);
    irot1(b, p1 + 2, p1 + 3);
    irot1(b, p1, p1 + 1);
    irot1(b, p2 + 1, p2 + 3);
    irot1(b, p2, p2 + 2);
    for k in 0..4 {
        hst_dec1(b, p0 + k, p3 + k, alt);
    }
    for k in 0..4 {
        hst_dec(b, p0 + k, p2 + k, p1 + k, p3 + k);
    }
    if alt {
        return;
    }
    for k in 0..4 {
        let v = |q: P| b[ix(q)] as i64;
        let t = ((v(p0 + k) + v(p1 + k) + v(p2 + k) + v(p3 + k)) >> 1) as i32;
        let mut dcl = (t.wrapping_mul(595).wrapping_add(65536)) >> 17;
        if (dcl.wrapping_abs() < hpqp && hpqp > 20) || hp_absent {
            let a = ((v(p0 + k) - v(p1 + k) - v(p2 + k) + v(p3 + k)) >> 1) as i32;
            dcl = clip_dcl(dcl, a);
            dc_compensate(b, p0 + k, p2 + k, p1 + k, p3 + k, dcl);
        }
    }
}

pub fn post4x4_stage1(b: &mut [i32], p: P, off: P, hpqp: i32, hp_absent: bool, alt: bool) {
    post4x4_stage1_split(b, p, p + 16, off, hpqp, hp_absent, alt);
}

pub fn post4x4_stage2_split(b: &mut [i32], p0: P, p1: P, alt: bool) {
    dct2x2dn(b, p0 - 96, p0 + 96, p1 - 112, p1 + 80);
    dct2x2dn(b, p0 - 32, p0 + 32, p1 - 48, p1 + 16);
    dct2x2dn(b, p0 - 80, p0 + 112, p1 - 128, p1 + 64);
    dct2x2dn(b, p0 - 16, p0 + 48, p1 - 64, p1);
    inv_odd_odd_post(b, p1, p1 + 64, p1 + 16, p1 + 80);
    irot1(b, p0 + 48, p0 + 32);
    irot1(b, p0 + 112, p0 + 96);
    irot1(b, p1 - 64, p1 - 128);
    irot1(b, p1 - 48, p1 - 112);
    hst_dec1(b, p0 - 96, p1 + 80, alt);
    hst_dec1(b, p0 - 32, p1 + 16, alt);
    hst_dec1(b, p0 - 80, p1 + 64, alt);
    hst_dec1(b, p0 - 16, p1, alt);
    hst_dec(b, p0 - 96, p1 - 112, p0 + 96, p1 + 80);
    hst_dec(b, p0 - 32, p1 - 48, p0 + 32, p1 + 16);
    hst_dec(b, p0 - 80, p1 - 128, p0 + 112, p1 + 64);
    hst_dec(b, p0 - 16, p1 - 64, p0 + 48, p1);
}

/// Where a macroblock is and what it needs for the transform.
pub struct MbPos {
    pub col: usize,
    pub row: usize,
    pub mbw: usize,
    pub mbh: usize,
    pub overlap: u8,
    pub scaled: bool,
    pub hp_absent: bool,
    /// HP step of the macroblock's quantiser, per channel.
    pub hpqp: [i32; 16],
}

/// invTransformMacroblock: the part of the inverse transform and overlap
/// that becomes possible once macroblock (`col`, `row`) is decoded
/// (`col` ≤ mbw, `row` ≤ mbh). `bufs[ch]` per channel.
pub fn inv_transform_mb(bufs: &mut [Vec<i32>], cf: u8, nch: usize, m: &MbPos) {
    let ol = m.overlap;
    let left = m.col == 0;
    let right = m.col == m.mbw;
    let top = m.row == 0;
    let bottom = m.row == m.mbh;
    let tb = top || bottom;
    let lr = left || right;
    let br = bottom || right;
    let chans = if cf == YUV_420 || cf == YUV_422 { 1 } else { nch };
    let base = |stride: usize, row: usize| -> P { ((row * m.mbw + m.col) * stride) as P };
    for i in 0..chans {
        let b = &mut bufs[i][..];
        let p1 = base(256, m.row);
        let p0 = if m.row > 0 { base(256, m.row - 1) } else { -1_000_000 };
        let hpqp = if m.hp_absent { 255 } else { m.hpqp[i] };
        if !br {
            idct4x4_stage2(b, p1);
            if m.scaled {
                normalize_dec(b, p1, i != 0);
            }
        }
        if ol == 2 {
            if lr && !tb {
                let j = if left { 0 } else { -128 };
                post4(b, p0 + j + 32, p0 + j + 48, p1 + j, p1 + j + 16, false);
                post4(b, p0 + j + 96, p0 + j + 112, p1 + j + 64, p1 + j + 80, false);
            }
            if !lr {
                if tb {
                    let p = if top { p1 } else { p0 + 32 };
                    post4(b, p - 128, p - 64, p, p + 64, false);
                    post4(b, p - 112, p - 48, p + 16, p + 80, false);
                } else {
                    post4x4_stage2_split(b, p0, p1, false);
                }
            }
        }
        if !top {
            let mut j: P = if left { 32 } else { -96 };
            while j < if right { 32 } else { 160 } {
                idct4x4_stage1(b, p0 + j);
                idct4x4_stage1(b, p0 + j + 16);
                j += 64;
            }
        }
        if !bottom {
            let mut j: P = if left { 0 } else { -128 };
            while j < if right { 0 } else { 128 } {
                idct4x4_stage1(b, p1 + j);
                idct4x4_stage1(b, p1 + j + 16);
                j += 64;
            }
        }
        if ol != 0 {
            if lr {
                let j: P = if left { 10 } else { -64 + 14 };
                if !top {
                    let p = p0 + 16 + j;
                    post4(b, p, p - 2, p + 6, p + 8, false);
                    post4(b, p + 1, p - 1, p + 7, p + 9, false);
                    post4(b, p + 16, p + 14, p + 22, p + 24, false);
                    post4(b, p + 17, p + 15, p + 23, p + 25, false);
                }
                if !bottom {
                    let p = p1 + j;
                    post4(b, p, p - 2, p + 6, p + 8, false);
                    post4(b, p + 1, p - 1, p + 7, p + 9, false);
                }
                if !tb {
                    post4(b, p0 + 48 + j, p0 + 48 + j - 2, p1 - 10 + j, p1 - 8 + j, false);
                    post4(b, p0 + 48 + j + 1, p0 + 48 + j - 1, p1 - 9 + j, p1 - 7 + j, false);
                }
            }
            let mut j: P = if left { 0 } else { -192 };
            let end: P = if right { -64 } else { 64 };
            while j < end {
                if top {
                    let p = p1 + j;
                    post4(b, p + 5, p + 4, p + 64, p + 65, false);
                    post4(b, p + 7, p + 6, p + 66, p + 67, false);
                    post4x4_stage1(b, p1 + j, 0, hpqp, m.hp_absent, false);
                } else if bottom {
                    post4x4_stage1(b, p0 + 16 + j, 0, hpqp, m.hp_absent, false);
                    post4x4_stage1(b, p0 + 32 + j, 0, hpqp, m.hp_absent, false);
                    let p = p0 + 48 + j;
                    post4(b, p + 15, p + 14, p + 74, p + 75, false);
                    post4(b, p + 13, p + 12, p + 72, p + 73, false);
                } else {
                    post4x4_stage1(b, p0 + 16 + j, 0, hpqp, m.hp_absent, false);
                    post4x4_stage1(b, p0 + 32 + j, 0, hpqp, m.hp_absent, false);
                    post4x4_stage1_split(b, p0 + 48 + j, p1 + j, 0, hpqp, m.hp_absent, false);
                    post4x4_stage1(b, p1 + j, 0, hpqp, m.hp_absent, false);
                }
                j += 64;
            }
        }
    }
    if cf == YUV_420 {
        for i in 0..2 {
            let b = &mut bufs[1 + i][..];
            let p1 = base(64, m.row);
            let p0 = if m.row > 0 { base(64, m.row - 1) } else { -1_000_000 };
            // As in the original, chroma uses the quantisers of channels 0 and 1.
            let hpqp = if m.hp_absent { 255 } else { m.hpqp[i] };
            if !br {
                if !m.scaled {
                    dct2x2dn(b, p1, p1 + 32, p1 + 16, p1 + 48);
                } else {
                    dct2x2dn_dec(b, p1, p1 + 32, p1 + 16, p1 + 48);
                }
            }
            if ol == 2 {
                if lr && !tb {
                    let j = if left { 0 } else { -32 };
                    post2(b, p0 + j + 16, p1 + j, false);
                }
                if !lr {
                    if tb {
                        let p = if top { p1 } else { p0 + 16 };
                        post2(b, p - 32, p, false);
                    } else {
                        post2x2(b, p0 - 16, p0 + 16, p1 - 32, p1, false);
                    }
                }
            }
            if !top {
                let mut j: P = if left { 16 } else { -16 };
                while j < if right { 16 } else { 48 } {
                    idct4x4_stage1(b, p0 + j);
                    j += 32;
                }
            }
            if !bottom {
                let mut j: P = if left { 0 } else { -32 };
                while j < if right { 0 } else { 32 } {
                    idct4x4_stage1(b, p1 + j);
                    j += 32;
                }
            }
            if ol != 0 {
                if !left && !top {
                    let mut j: P = -48;
                    while j < if right { -16 } else { 16 } {
                        if bottom {
                            let p = p0 + j;
                            post4(b, p + 15, p + 14, p + 42, p + 43, false);
                            post4(b, p + 13, p + 12, p + 40, p + 41, false);
                        } else {
                            post4x4_stage1_split(b, p0 + j, p1 - 16 + j, 32, hpqp, m.hp_absent, false);
                        }
                        j += 32;
                    }
                    if right {
                        if !bottom {
                            post4(b, p0 - 2, p0 - 4, p1 - 28, p1 - 26, false);
                            post4(b, p0 - 1, p0 - 3, p1 - 27, p1 - 25, false);
                        }
                        post4(b, p0 - 18, p0 - 20, p0 - 12, p0 - 10, false);
                        post4(b, p0 - 17, p0 - 19, p0 - 11, p0 - 9, false);
                    } else {
                        post4x4_stage1(b, p0 - 32, 32, hpqp, m.hp_absent, false);
                    }
                    post4x4_stage1(b, p0 - 64, 32, hpqp, m.hp_absent, false);
                } else if top {
                    let mut j: P = if left { 0 } else { -64 };
                    while j < if right { -32 } else { 0 } {
                        let p = p1 + j + 4;
                        post4(b, p + 1, p, p + 28, p + 29, false);
                        post4(b, p + 3, p + 2, p + 30, p + 31, false);
                        j += 32;
                    }
                } else if left {
                    if !bottom {
                        post4(b, p0 + 26, p0 + 24, p1, p1 + 2, false);
                        post4(b, p0 + 27, p0 + 25, p1 + 1, p1 + 3, false);
                    }
                    post4(b, p0 + 10, p0 + 8, p0 + 16, p0 + 18, false);
                    post4(b, p0 + 11, p0 + 9, p0 + 17, p0 + 19, false);
                }
            }
        }
    }
    if cf == YUV_422 {
        for i in 0..2 {
            let b = &mut bufs[1 + i][..];
            let p1 = base(128, m.row);
            let p0 = if m.row > 0 { base(128, m.row - 1) } else { -1_000_000 };
            let hpqp = if m.hp_absent { 255 } else { m.hpqp[i] };
            if !br {
                b[ix(p1)] = b[ix(p1)].wrapping_sub(b[ix(p1 + 32)].wrapping_add(1) >> 1);
                b[ix(p1 + 32)] = b[ix(p1 + 32)].wrapping_add(b[ix(p1)]);
                if !m.scaled {
                    dct2x2dn(b, p1, p1 + 64, p1 + 16, p1 + 80);
                    dct2x2dn(b, p1 + 32, p1 + 96, p1 + 48, p1 + 112);
                } else {
                    dct2x2dn_dec(b, p1, p1 + 64, p1 + 16, p1 + 80);
                    dct2x2dn_dec(b, p1 + 32, p1 + 96, p1 + 48, p1 + 112);
                }
            }
            if ol == 2 {
                if !bottom {
                    if lr {
                        if !top {
                            let j = if left { 0 } else { -64 };
                            post2(b, p0 + 48 + j, p1 + j, false);
                        }
                        let j = if left { 16 } else { -48 };
                        post2(b, p1 + j, p1 + j + 16, false);
                    } else {
                        if top {
                            post2(b, p1 - 64, p1, false);
                        } else {
                            post2x2(b, p0 - 16, p0 + 48, p1 - 64, p1, false);
                        }
                        post2x2(b, p1 - 48, p1 + 16, p1 - 32, p1 + 32, false);
                    }
                } else if !lr {
                    post2(b, p0 - 16, p0 + 48, false);
                }
            }
            if !top {
                let mut j: P = if left { 48 } else { -16 };
                while j < if right { 48 } else { 112 } {
                    idct4x4_stage1(b, p0 + j);
                    j += 64;
                }
            }
            if !bottom {
                let mut j: P = if left { 0 } else { -64 };
                while j < if right { 0 } else { 64 } {
                    idct4x4_stage1(b, p1 + j);
                    idct4x4_stage1(b, p1 + j + 16);
                    idct4x4_stage1(b, p1 + j + 32);
                    j += 64;
                }
            }
            if ol != 0 {
                let lo: P = if left { 0 } else { -128 };
                let hi: P = if right { -64 } else { 0 };
                if !top {
                    if lr {
                        let j: P = if left { 32 + 10 } else { -32 + 14 };
                        let p = p0 + j;
                        post4(b, p, p - 2, p + 6, p + 8, false);
                        post4(b, p + 1, p - 1, p + 7, p + 9, false);
                    }
                    let mut j = lo;
                    while j < hi {
                        post4x4_stage1(b, p0 + j + 32, 0, hpqp, m.hp_absent, false);
                        j += 64;
                    }
                }
                if !bottom {
                    if lr {
                        let j: P = if left { 10 } else { -64 + 14 };
                        let mut p = p1 + j;
                        post4(b, p, p - 2, p + 6, p + 8, false);
                        post4(b, p + 1, p - 1, p + 7, p + 9, false);
                        p += 16;
                        post4(b, p, p - 2, p + 6, p + 8, false);
                        post4(b, p + 1, p - 1, p + 7, p + 9, false);
                    }
                    let mut j = lo;
                    while j < hi {
                        post4x4_stage1(b, p1 + j, 0, hpqp, m.hp_absent, false);
                        post4x4_stage1(b, p1 + j + 16, 0, hpqp, m.hp_absent, false);
                        j += 64;
                    }
                }
                if tb {
                    let p = if top { p1 + 5 } else { p0 + 48 + 13 };
                    let mut j = lo;
                    while j < hi {
                        post4(b, p + j, p + j - 1, p + j + 59, p + j + 60, false);
                        post4(b, p + j + 2, p + j + 1, p + j + 61, p + j + 62, false);
                        j += 64;
                    }
                } else {
                    if lr {
                        let j: P = if left { 0 } else { -64 + 4 };
                        post4(b, p0 + j + 58, p0 + j + 56, p1 + j, p1 + j + 2, false);
                        post4(b, p0 + j + 59, p0 + j + 57, p1 + j + 1, p1 + j + 3, false);
                    }
                    let mut j = lo;
                    while j < hi {
                        post4x4_stage1_split(b, p0 + j + 48, p1 + j, 0, hpqp, m.hp_absent, false);
                        j += 64;
                    }
                }
            }
        }
    }
}

/// State the altered-operator transform keeps from one macroblock to the
/// next (tile boundary tracking and chroma corner predictions).
#[derive(Clone, Default)]
pub struct HardState {
    mbx: usize,
    mby: usize,
    tile_x: usize,
    tile_y: usize,
    vert_tb: bool,
    hori_tb: bool,
    one_left: bool,
    one_right: bool,
    pred_before: [[i32; 2]; 2],
    pred_after: [[i32; 2]; 2],
}

fn pred_of(st: &mut HardState, add: bool) -> &mut [[i32; 2]; 2] {
    if add {
        &mut st.pred_after
    } else {
        &mut st.pred_before
    }
}

/// Tile layout as the transform sees it.
pub struct TileGrid<'a> {
    pub hard: bool,
    /// Starts of the tile columns and rows, in macroblocks.
    pub xs: &'a [usize],
    pub ys: &'a [usize],
}

/// invTransformMacroblock_alteredOperators_hard: the transform of codec
/// sub-versions 1 and 9 (alternate operators at image and hard tile edges).
pub fn inv_transform_mb_alt(bufs: &mut [Vec<i32>], cf: u8, nch: usize, m: &MbPos, g: &TileGrid<'_>, st: &mut HardState) {
    let ol = m.overlap;
    let (col, row) = (m.col, m.row);
    let left = col == 0;
    let right = col == m.mbw;
    let top = row == 0;
    let bottom = row == m.mbh;
    let tb = top || bottom;
    let lr = left || right;
    let br = bottom || right;
    let left_adj = col == 1;
    let right_adj = col + 1 == m.mbw;
    // As in the original, columns are compared with the row starts and
    // rows with the column starts.
    let num_h = g.ys.len() - 1;
    let num_v = g.xs.len() - 1;
    if g.hard {
        if col == 0 {
            st.vert_tb = false;
            st.tile_y = 0;
        }
        st.one_left = false;
        st.one_right = false;
        if st.tile_y > 0 && st.tile_y <= num_h && col.wrapping_sub(1) == g.ys[st.tile_y] {
            st.one_right = true;
        }
        if st.tile_y < num_h && col == g.ys[st.tile_y + 1] {
            st.vert_tb = true;
            st.tile_y += 1;
        } else {
            st.vert_tb = false;
        }
        if st.tile_y < num_h && col + 1 == g.ys[st.tile_y + 1] {
            st.one_left = true;
        }
        if row == 0 {
            st.hori_tb = false;
            st.tile_x = 0;
        } else if st.mby != row && st.tile_x < num_v && row == g.xs[st.tile_x + 1] {
            st.hori_tb = true;
            st.tile_x += 1;
        } else if st.mby != row {
            st.hori_tb = false;
        }
    } else {
        st.vert_tb = false;
        st.hori_tb = false;
        st.one_left = false;
        st.one_right = false;
    }
    st.mbx = col;
    st.mby = row;
    let (vt, ht) = (st.vert_tb, st.hori_tb);
    let (adj_l, adj_r) = (left_adj || st.one_right, right_adj || st.one_left);
    let chans = if cf == YUV_420 || cf == YUV_422 { 1 } else { nch };
    let base = |stride: usize, row: usize| -> P { ((row * m.mbw + col) * stride) as P };
    let a = true;
    for i in 0..chans {
        let b = &mut bufs[i][..];
        let p1 = base(256, row);
        let p0 = if row > 0 { base(256, row - 1) } else { -1_000_000 };
        if !br {
            idct4x4_stage2(b, p1);
            if m.scaled {
                normalize_dec(b, p1, i != 0);
            }
        }
        if ol == 2 {
            if (top || ht) && (left || vt) {
                post4(b, p1, p1 + 64, p1 + 16, p1 + 80, a);
            }
            if (top || ht) && (right || vt) {
                post4(b, p1 - 128, p1 - 64, p1 - 112, p1 - 48, a);
            }
            if (bottom || ht) && (left || vt) {
                post4(b, p0 + 32, p0 + 96, p0 + 48, p0 + 112, a);
            }
            if (bottom || ht) && (right || vt) {
                post4(b, p0 - 96, p0 - 32, p0 - 80, p0 - 16, a);
            }
            if (lr || vt) && !tb && !ht {
                for (on, j) in [(left || vt, 0 as P), (right || vt, -128)] {
                    if on {
                        post4(b, p0 + j + 32, p0 + j + 48, p1 + j, p1 + j + 16, a);
                        post4(b, p0 + j + 96, p0 + j + 112, p1 + j + 64, p1 + j + 80, a);
                    }
                }
            }
            if !lr {
                if (tb || ht) && !vt {
                    if top || ht {
                        let p = p1;
                        post4(b, p - 128, p - 64, p, p + 64, a);
                        post4(b, p - 112, p - 48, p + 16, p + 80, a);
                    }
                    if bottom || ht {
                        let p = p0 + 32;
                        post4(b, p - 128, p - 64, p, p + 64, a);
                        post4(b, p - 112, p - 48, p + 16, p + 80, a);
                    }
                }
                if !tb && !ht && !vt {
                    post4x4_stage2_split(b, p0, p1, a);
                }
            }
        }
        if !top {
            let mut j: P = if left { 32 } else { -96 };
            while j < if right { 32 } else { 160 } {
                idct4x4_stage1(b, p0 + j);
                idct4x4_stage1(b, p0 + j + 16);
                j += 64;
            }
        }
        if !bottom {
            let mut j: P = if left { 0 } else { -128 };
            while j < if right { 0 } else { 128 } {
                idct4x4_stage1(b, p1 + j);
                idct4x4_stage1(b, p1 + j + 16);
                j += 64;
            }
        }
        if ol != 0 {
            if lr || vt {
                if (top || ht) && (left || vt) {
                    post4(b, p1, p1 + 1, p1 + 2, p1 + 3, a);
                }
                if (top || ht) && (right || vt) {
                    post4(b, p1 - 59, p1 - 60, p1 - 57, p1 - 58, a);
                }
                if (bottom || ht) && (left || vt) {
                    post4(b, p0 + 58, p0 + 59, p0 + 56, p0 + 57, a);
                }
                if (bottom || ht) && (right || vt) {
                    post4(b, p0 - 1, p0 - 2, p0 - 3, p0 - 4, a);
                }
                for (on, j) in [(left || vt, 10 as P), (right || vt, -64 + 14)] {
                    if !on {
                        continue;
                    }
                    if !top {
                        let p = p0 + 16 + j;
                        post4(b, p, p - 2, p + 6, p + 8, a);
                        post4(b, p + 1, p - 1, p + 7, p + 9, a);
                        post4(b, p + 16, p + 14, p + 22, p + 24, a);
                        post4(b, p + 17, p + 15, p + 23, p + 25, a);
                    }
                    if !bottom {
                        let p = p1 + j;
                        post4(b, p, p - 2, p + 6, p + 8, a);
                        post4(b, p + 1, p - 1, p + 7, p + 9, a);
                    }
                    if !tb && !ht {
                        post4(b, p0 + 48 + j, p0 + 48 + j - 2, p1 - 10 + j, p1 - 8 + j, a);
                        post4(b, p0 + 48 + j + 1, p0 + 48 + j - 1, p1 - 9 + j, p1 - 7 + j, a);
                    }
                }
            }
            let lo: P = if left { 0 } else { -192 };
            let hi: P = if right { -64 } else { 64 };
            if top || ht {
                let mut j = lo;
                while j < hi {
                    if !vt || j != -64 {
                        let p = p1 + j;
                        post4(b, p + 5, p + 4, p + 64, p + 65, a);
                        post4(b, p + 7, p + 6, p + 66, p + 67, a);
                        post4x4_stage1(b, p1 + j, 0, 0, false, a);
                    }
                    j += 64;
                }
            }
            if bottom || ht {
                let mut j = lo;
                while j < hi {
                    if !vt || j != -64 {
                        post4x4_stage1(b, p0 + 16 + j, 0, 0, false, a);
                        post4x4_stage1(b, p0 + 32 + j, 0, 0, false, a);
                        let p = p0 + 48 + j;
                        post4(b, p + 15, p + 14, p + 74, p + 75, a);
                        post4(b, p + 13, p + 12, p + 72, p + 73, a);
                    }
                    j += 64;
                }
            }
            if !top && !bottom && !ht {
                let mut j = lo;
                while j < hi {
                    if !vt || j != -64 {
                        post4x4_stage1(b, p0 + 16 + j, 0, 0, false, a);
                        post4x4_stage1(b, p0 + 32 + j, 0, 0, false, a);
                        post4x4_stage1_split(b, p0 + 48 + j, p1 + j, 0, 0, false, a);
                        post4x4_stage1(b, p1 + j, 0, 0, false, a);
                    }
                    j += 64;
                }
            }
        }
    }
    if cf == YUV_420 {
        for i in 0..2 {
            let b = &mut bufs[1 + i][..];
            let p1 = base(64, row);
            let p0 = if row > 0 { base(64, row - 1) } else { -1_000_000 };
            if !br {
                if !m.scaled {
                    dct2x2dn(b, p1, p1 + 32, p1 + 16, p1 + 48);
                } else {
                    dct2x2dn_dec(b, p1, p1 + 32, p1 + 16, p1 + 48);
                }
            }
            if ol == 2 {
                // Corner predictions taken out around the filters, put back after.
                let corners = |b: &mut [i32], st: &mut HardState, add: bool| {
                    let sgn: i32 = if add { 1 } else { -1 };
                    if adj_l && (top || ht) {
                        let v = b[ix(p1 - 64 + 32)];
                        b[ix(p1 - 64)] = b[ix(p1 - 64)].wrapping_add(sgn.wrapping_mul(v));
                    }
                    if adj_r && (top || ht) {
                        pred_of(st, add)[i][0] = b[ix(p1)];
                    }
                    if (right || vt) && (top || ht) {
                        let v = pred_of(st, add)[i][0];
                        b[ix(p1 - 64 + 32)] = b[ix(p1 - 64 + 32)].wrapping_add(sgn.wrapping_mul(v));
                    }
                    if adj_l && (bottom || ht) {
                        let v = b[ix(p0 - 64 + 48)];
                        b[ix(p0 - 64 + 16)] = b[ix(p0 - 64 + 16)].wrapping_add(sgn.wrapping_mul(v));
                    }
                    if adj_r && (bottom || ht) {
                        pred_of(st, add)[i][1] = b[ix(p0 + 16)];
                    }
                    if (right || vt) && (bottom || ht) {
                        let v = pred_of(st, add)[i][1];
                        b[ix(p0 - 64 + 48)] = b[ix(p0 - 64 + 48)].wrapping_add(sgn.wrapping_mul(v));
                    }
                };
                corners(b, st, false);
                if (lr || vt) && !tb && !ht {
                    if left || vt {
                        post2(b, p0 + 16, p1, a);
                    }
                    if right || vt {
                        post2(b, p0 - 16, p1 - 32, a);
                    }
                }
                if !lr {
                    if (tb || ht) && !vt {
                        if top || ht {
                            post2(b, p1 - 32, p1, a);
                        }
                        if bottom || ht {
                            post2(b, p0 + 16 - 32, p0 + 16, a);
                        }
                    } else if !tb && !ht && !vt {
                        post2x2(b, p0 - 16, p0 + 16, p1 - 32, p1, a);
                    }
                }
                corners(b, st, true);
            }
            if !top {
                let mut j: P = if left {
                    48
                } else if adj_l {
                    -48
                } else {
                    -16
                };
                while j < if right || vt { 16 } else { 48 } {
                    idct4x4_stage1(b, p0 + j);
                    j += 32;
                }
            }
            if !bottom {
                let mut j: P = if left {
                    32
                } else if adj_l {
                    -64
                } else {
                    -32
                };
                while j < if right || vt { 0 } else { 32 } {
                    idct4x4_stage1(b, p1 + j);
                    j += 32;
                }
            }
            if ol != 0 {
                if (top || ht) && adj_l {
                    post4(b, p1 - 64, p1 - 63, p1 - 62, p1 - 61, a);
                }
                if (top || ht) && (right || vt) {
                    post4(b, p1 - 27, p1 - 28, p1 - 25, p1 - 26, a);
                }
                if (bottom || ht) && adj_l {
                    post4(b, p0 - 64 + 26, p0 - 64 + 27, p0 - 64 + 24, p0 - 64 + 25, a);
                }
                if (bottom || ht) && (right || vt) {
                    post4(b, p0 - 1, p0 - 2, p0 - 3, p0 - 4, a);
                }
                if !left && !top {
                    if adj_l {
                        if !bottom && !ht {
                            post4(b, p0 - 64 + 26, p0 - 64 + 24, p1 - 64, p1 - 64 + 2, a);
                            post4(b, p0 - 64 + 27, p0 - 64 + 25, p1 - 64 + 1, p1 - 64 + 3, a);
                        }
                        post4(b, p0 - 64 + 10, p0 - 64 + 8, p0 - 64 + 16, p0 - 64 + 18, a);
                        post4(b, p0 - 64 + 11, p0 - 64 + 9, p0 - 64 + 17, p0 - 64 + 19, a);
                    }
                    if bottom || ht {
                        let p = p0 - 48;
                        post4(b, p + 15, p + 14, p + 42, p + 43, a);
                        post4(b, p + 13, p + 12, p + 40, p + 41, a);
                        if !right && !vt {
                            let p = p0 - 16;
                            post4(b, p + 15, p + 14, p + 42, p + 43, a);
                            post4(b, p + 13, p + 12, p + 40, p + 41, a);
                        }
                    } else {
                        post4x4_stage1_split(b, p0 - 48, p1 - 16 - 48, 32, 0, false, a);
                        if !right && !vt {
                            post4x4_stage1_split(b, p0 - 16, p1 - 16 - 16, 32, 0, false, a);
                        }
                    }
                    if right || vt {
                        if !bottom && !ht {
                            post4(b, p0 - 2, p0 - 4, p1 - 28, p1 - 26, a);
                            post4(b, p0 - 1, p0 - 3, p1 - 27, p1 - 25, a);
                        }
                        post4(b, p0 - 18, p0 - 20, p0 - 12, p0 - 10, a);
                        post4(b, p0 - 17, p0 - 19, p0 - 11, p0 - 9, a);
                    } else {
                        post4x4_stage1(b, p0 - 32, 32, 0, false, a);
                    }
                    post4x4_stage1(b, p0 - 64, 32, 0, false, a);
                }
                if top || ht {
                    if !left {
                        let p = p1 - 64 + 4;
                        post4(b, p + 1, p, p + 28, p + 29, a);
                        post4(b, p + 3, p + 2, p + 30, p + 31, a);
                    }
                    if !left && !right && !vt {
                        let p = p1 - 32 + 4;
                        post4(b, p + 1, p, p + 28, p + 29, a);
                        post4(b, p + 3, p + 2, p + 30, p + 31, a);
                    }
                }
            }
        }
    }
    if cf == YUV_422 {
        for i in 0..2 {
            let b = &mut bufs[1 + i][..];
            let p1 = base(128, row);
            let p0 = if row > 0 { base(128, row - 1) } else { -1_000_000 };
            if !br {
                b[ix(p1)] = b[ix(p1)].wrapping_sub(b[ix(p1 + 32)].wrapping_add(1) >> 1);
                b[ix(p1 + 32)] = b[ix(p1 + 32)].wrapping_add(b[ix(p1)]);
                if !m.scaled {
                    dct2x2dn(b, p1, p1 + 64, p1 + 16, p1 + 80);
                    dct2x2dn(b, p1 + 32, p1 + 96, p1 + 48, p1 + 112);
                } else {
                    dct2x2dn_dec(b, p1, p1 + 64, p1 + 16, p1 + 80);
                    dct2x2dn_dec(b, p1 + 32, p1 + 96, p1 + 48, p1 + 112);
                }
            }
            if ol == 2 {
                let corners = |b: &mut [i32], st: &mut HardState, add: bool| {
                    let sgn: i32 = if add { 1 } else { -1 };
                    if adj_l && (top || ht) {
                        let v = b[ix(p1 - 128 + 64)];
                        b[ix(p1 - 128)] = b[ix(p1 - 128)].wrapping_add(sgn.wrapping_mul(v));
                    }
                    if adj_r && (top || ht) {
                        pred_of(st, add)[i][0] = b[ix(p1)];
                    }
                    if (right || vt) && (top || ht) {
                        let v = pred_of(st, add)[i][0];
                        b[ix(p1 - 128 + 64)] = b[ix(p1 - 128 + 64)].wrapping_add(sgn.wrapping_mul(v));
                    }
                    if adj_l && (bottom || ht) {
                        let v = b[ix(p0 - 128 + 112)];
                        b[ix(p0 - 128 + 48)] = b[ix(p0 - 128 + 48)].wrapping_add(sgn.wrapping_mul(v));
                    }
                    if adj_r && (bottom || ht) {
                        pred_of(st, add)[i][1] = b[ix(p0 + 48)];
                    }
                    if (right || vt) && (bottom || ht) {
                        let v = pred_of(st, add)[i][1];
                        b[ix(p0 - 128 + 112)] = b[ix(p0 - 128 + 112)].wrapping_add(sgn.wrapping_mul(v));
                    }
                };
                corners(b, st, false);
                if !bottom {
                    if lr || vt {
                        if !top && !ht {
                            if left || vt {
                                post2(b, p0 + 48, p1, a);
                            }
                            if right || vt {
                                post2(b, p0 + 48 - 64, p1 - 64, a);
                            }
                        }
                        if left || vt {
                            post2(b, p1 + 16, p1 + 32, a);
                        }
                        if right || vt {
                            post2(b, p1 - 48, p1 - 32, a);
                        }
                    }
                    if !lr && !vt {
                        if top || ht {
                            post2(b, p1 - 64, p1, a);
                        } else {
                            post2x2(b, p0 - 16, p0 + 48, p1 - 64, p1, a);
                        }
                        post2x2(b, p1 - 48, p1 + 16, p1 - 32, p1 + 32, a);
                    }
                }
                if (bottom || ht) && !lr && !vt {
                    post2(b, p0 - 16, p0 + 48, a);
                }
                corners(b, st, true);
            }
            if !top {
                let mut j: P = if left {
                    112
                } else if adj_l {
                    -80
                } else {
                    -16
                };
                while j < if right || vt { 48 } else { 112 } {
                    idct4x4_stage1(b, p0 + j);
                    j += 64;
                }
            }
            if !bottom {
                let mut j: P = if left {
                    64
                } else if adj_l {
                    -128
                } else {
                    -64
                };
                while j < if right || vt { 0 } else { 64 } {
                    idct4x4_stage1(b, p1 + j);
                    idct4x4_stage1(b, p1 + j + 16);
                    idct4x4_stage1(b, p1 + j + 32);
                    j += 64;
                }
            }
            if ol != 0 {
                if (top || ht) && adj_l {
                    post4(b, p1 - 128, p1 - 127, p1 - 126, p1 - 125, a);
                }
                if (top || ht) && (right || vt) {
                    post4(b, p1 - 59, p1 - 60, p1 - 57, p1 - 58, a);
                }
                if (bottom || ht) && adj_l {
                    post4(b, p0 - 128 + 58, p0 - 128 + 59, p0 - 128 + 56, p0 - 128 + 57, a);
                }
                if (bottom || ht) && (right || vt) {
                    post4(b, p0 - 1, p0 - 2, p0 - 3, p0 - 4, a);
                }
                let lo: P = if left { 0 } else { -128 };
                let hi: P = if right || vt { -64 } else { 0 };
                if !top {
                    if adj_l {
                        let p = p0 + 32 + 10 - 128;
                        post4(b, p, p - 2, p + 6, p + 8, a);
                        post4(b, p + 1, p - 1, p + 7, p + 9, a);
                    }
                    if right || vt {
                        let p = p0 - 32 + 14;
                        post4(b, p, p - 2, p + 6, p + 8, a);
                        post4(b, p + 1, p - 1, p + 7, p + 9, a);
                    }
                    let mut j = lo;
                    while j < hi {
                        post4x4_stage1(b, p0 + j + 32, 0, 0, false, a);
                        j += 64;
                    }
                }
                if !bottom {
                    for (on, start) in [(adj_l, p1 + 10 - 128), (right || vt, p1 - 64 + 14)] {
                        if on {
                            let mut p = start;
                            post4(b, p, p - 2, p + 6, p + 8, a);
                            post4(b, p + 1, p - 1, p + 7, p + 9, a);
                            p += 16;
                            post4(b, p, p - 2, p + 6, p + 8, a);
                            post4(b, p + 1, p - 1, p + 7, p + 9, a);
                        }
                    }
                    let mut j = lo;
                    while j < hi {
                        post4x4_stage1(b, p1 + j, 0, 0, false, a);
                        post4x4_stage1(b, p1 + j + 16, 0, 0, false, a);
                        j += 64;
                    }
                }
                if tb || ht {
                    for (on, p) in [(top || ht, p1 + 5), (bottom || ht, p0 + 48 + 13)] {
                        if on {
                            let mut j = lo;
                            while j < hi {
                                post4(b, p + j, p + j - 1, p + j + 59, p + j + 60, a);
                                post4(b, p + j + 2, p + j + 1, p + j + 61, p + j + 62, a);
                                j += 64;
                            }
                        }
                    }
                } else {
                    for (on, j) in [(adj_l, -128 as P), (right || vt, -64 + 4)] {
                        if on {
                            post4(b, p0 + j + 58, p0 + j + 56, p1 + j, p1 + j + 2, a);
                            post4(b, p0 + j + 59, p0 + j + 57, p1 + j + 1, p1 + j + 3, a);
                        }
                    }
                    let mut j = lo;
                    while j < hi {
                        post4x4_stage1_split(b, p0 + j + 48, p1 + j, 0, 0, false, a);
                        j += 64;
                    }
                }
            }
        }
    }
}
