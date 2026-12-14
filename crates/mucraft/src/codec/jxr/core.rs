//! Macroblock entropy decoding, prediction and dequantisation (ported from
//! jxrlib: segdec.c, strPredQuant.c, strPredQuantDec.c, image.c, decode.c).

use super::bits::Bits;
use super::huff::{get_huff, get_huff_short, AdHuff};

pub const Y_ONLY: u8 = 0;
pub const YUV_420: u8 = 1;
pub const YUV_422: u8 = 2;
pub const YUV_444: u8 = 3;
pub const CMYK: u8 = 4;
pub const NCOMPONENT: u8 = 6;

pub const SB_ALL: u8 = 0;
pub const SB_NO_FLEXBITS: u8 = 1;
pub const SB_NO_HIGHPASS: u8 = 2;
pub const SB_DC_ONLY: u8 = 3;

const CTDC: usize = 5;
const CONTEXTX: usize = 8;
const NUMVLCTABLES: usize = 21;
const MAXTOTAL: u32 = 32767;
const AVG_NDIFF: i32 = 3;
const MODELWEIGHT: i32 = 70;

pub const BLK_OFFSET: [usize; 16] = [0, 64, 16, 80, 128, 192, 144, 208, 32, 96, 48, 112, 160, 224, 176, 240];
pub const BLK_OFFSET_UV: [usize; 4] = [0, 32, 16, 48];
pub const BLK_OFFSET_UV_422: [usize; 8] = [0, 64, 16, 80, 32, 96, 48, 112];
pub const DCT_INDEX: [[usize; 16]; 3] = [
    [0, 5, 1, 6, 10, 12, 8, 14, 2, 4, 3, 7, 9, 13, 11, 15],
    [0, 5, 1, 6, 10, 12, 8, 14, 2, 4, 3, 7, 9, 13, 11, 15],
    [0, 128, 64, 208, 32, 240, 48, 224, 16, 192, 80, 144, 112, 176, 96, 160],
];
const ZIGZAG_LP: [usize; 16] = [0, 1, 4, 5, 2, 8, 6, 9, 3, 12, 10, 7, 13, 11, 14, 15];
const ZIGZAG_H: [usize; 16] = [0, 1, 4, 5, 2, 8, 6, 9, 3, 12, 10, 7, 13, 11, 14, 15];
const ZIGZAG_V: [usize; 16] = [0, 4, 8, 5, 1, 12, 9, 6, 2, 13, 3, 15, 7, 10, 14, 11];
const RUN_BIN: [i32; 15] = [-1, -1, -1, -1, 2, 2, 2, 1, 1, 1, 1, 0, 0, 0, 0];
const RUN_FIXED: [u32; 15] = [0, 0, 1, 1, 3, 0, 0, 1, 1, 2, 0, 0, 0, 0, 1];

/// Coefficient entries per macroblock of a chroma plane.
pub fn chroma_len(cf: u8) -> usize {
    match cf {
        YUV_420 => 64,
        YUV_422 => 128,
        _ => 256,
    }
}

// ---------------------------------------------------------------------------
// Quantisers

#[derive(Clone, Copy, Default)]
pub struct Quant {
    pub index: u8,
    pub qp: i32,
}

/// Step size for a quantiser index (remapQP).
pub fn remap_qp(q: &mut Quant, shift: i32, scaled: bool) {
    let i = q.index as i32;
    if i == 0 {
        q.qp = 1;
        return;
    }
    let (man, exp) = if !scaled {
        if i < 32 {
            ((i + 3) >> 2, 0)
        } else if i < 48 {
            ((16 + (i & 0xf) + 1) >> 1, (i >> 4) - 2)
        } else {
            (16 + (i & 0xf), (i >> 4) - 3)
        }
    } else if i < 16 {
        (i, shift)
    } else {
        (16 + (i & 0xf), (i >> 4) - 1 + shift)
    };
    q.qp = man << exp.clamp(0, 24);
}

/// Copies or keeps channel quantisers per channel mode and remaps them
/// (formatQuantizer). `q[ch][pos]`.
pub fn format_quant(q: &mut [Vec<Quant>], mode: u8, pos: usize, shifted_uv: bool, scaled: bool) {
    for ch in 0..q.len() {
        if ch > 0 {
            if mode == 0 {
                q[ch][pos] = q[0][pos];
            } else if mode == 1 {
                q[ch][pos] = q[1][pos];
            }
        }
        let shift = if ch > 0 && shifted_uv { 0 } else { 1 };
        remap_qp(&mut q[ch][pos], shift, scaled);
    }
}

/// Reads channel mode and indices into `q[..][pos]` (readQuantizer).
pub fn read_quant(q: &mut [Vec<Quant>], b: &mut Bits<'_>, pos: usize) -> u8 {
    let n = q.len();
    let mode = if n > 1 { b.get(2) as u8 } else { 0 };
    q[0][pos].index = b.get(8) as u8;
    if mode == 1 {
        q[1][pos].index = b.get(8) as u8;
    } else if mode > 0 {
        for c in q.iter_mut().take(n).skip(1) {
            c[pos].index = b.get(8) as u8;
        }
    }
    mode
}

pub fn dquant_bits(n: usize) -> u32 {
    match n {
        0 | 1 => 0,
        2 | 3 => 1,
        4 | 5 => 2,
        6..=9 => 3,
        _ => 4,
    }
}

/// Quantisers of one tile column: `[channel][qp index]`.
#[derive(Clone, Default)]
pub struct Tile {
    pub dc: Vec<Vec<Quant>>,
    pub lp: Vec<Vec<Quant>>,
    pub hp: Vec<Vec<Quant>>,
    pub num_lp: usize,
    pub num_hp: usize,
    pub bits_lp: u32,
    pub bits_hp: u32,
}

impl Tile {
    pub fn new(nch: usize) -> Self {
        let q = |n: usize| vec![vec![Quant::default(); n]; nch];
        Tile { dc: q(1), lp: q(16), hp: q(16), num_lp: 1, num_hp: 1, bits_lp: 0, bits_hp: 0 }
    }
}

// ---------------------------------------------------------------------------
// Coding contexts

#[derive(Clone, Copy, Default)]
pub struct Scan {
    total: u32,
    scan: usize,
}

#[derive(Clone, Copy, Default)]
pub struct Model {
    state: [i32; 2],
    pub bits: [i32; 2],
    /// 1 DC, 2 LP, 3 AC.
    band: usize,
}

#[derive(Clone, Copy, Default)]
struct CbpModel {
    count0: [i32; 2],
    count1: [i32; 2],
    state: [i32; 2],
}

#[derive(Clone)]
pub struct Context {
    cbpcy: AdHuff,
    cbpcy1: AdHuff,
    ah: Vec<AdHuff>,
    scan_lp: [Scan; 16],
    scan_h: [Scan; 16],
    scan_v: [Scan; 16],
    model_ac: Model,
    model_lp: Model,
    model_dc: Model,
    cbp_count_zero: i32,
    cbp_count_max: i32,
    cbp_model: CbpModel,
    pub trim_flex: i32,
}

impl Context {
    pub fn new(cf: u8) -> Self {
        const ALPHABET: [usize; NUMVLCTABLES] = [5, 4, 8, 7, 7, 12, 6, 6, 12, 6, 6, 7, 7, 12, 6, 6, 12, 6, 6, 7, 7];
        let cbp = if cf == Y_ONLY || cf == NCOMPONENT || cf == CMYK { 5 } else { 9 };
        let mut c = Context {
            cbpcy: AdHuff::new(cbp),
            cbpcy1: AdHuff::new(5),
            ah: ALPHABET.iter().map(|&n| AdHuff::new(n)).collect(),
            scan_lp: [Scan::default(); 16],
            scan_h: [Scan::default(); 16],
            scan_v: [Scan::default(); 16],
            model_ac: Model::default(),
            model_lp: Model::default(),
            model_dc: Model::default(),
            cbp_count_zero: 0,
            cbp_count_max: 0,
            cbp_model: CbpModel::default(),
            trim_flex: 0,
        };
        c.reset();
        c
    }

    /// ResetCodingContextDec.
    pub fn reset(&mut self) {
        self.cbpcy.initialized = false;
        self.cbpcy1.initialized = false;
        for a in self.ah.iter_mut() {
            a.initialized = false;
        }
        self.adapt_lowpass();
        self.adapt_highpass();
        for i in 0..16 {
            self.scan_lp[i].scan = ZIGZAG_LP[i];
            self.scan_h[i].scan = DCT_INDEX[0][ZIGZAG_H[i]];
            self.scan_v[i].scan = DCT_INDEX[0][ZIGZAG_V[i]];
        }
        self.model_ac = Model { band: 3, ..Default::default() };
        self.model_lp = Model { band: 2, bits: [4, 4], ..Default::default() };
        self.model_dc = Model { band: 1, bits: [8, 8], ..Default::default() };
        self.cbp_count_max = 1;
        self.cbp_count_zero = 1;
        self.cbp_model = CbpModel { count0: [-4, -4], count1: [4, 4], state: [0, 0] };
    }

    fn adapt_lowpass(&mut self) {
        for a in self.ah.iter_mut().take(CONTEXTX + CTDC) {
            a.adapt();
        }
    }

    fn adapt_highpass(&mut self) {
        self.cbpcy.adapt();
        self.cbpcy1.adapt();
        for a in self.ah.iter_mut().skip(CONTEXTX + CTDC).take(CONTEXTX) {
            a.adapt();
        }
    }
}

/// UpdateModelMB.
fn update_model(cf: u8, nch: usize, lm: &mut [i32; 2], m: &mut Model) {
    const W0: [i32; 3] = [240, 12, 1];
    const W1: [[i32; 16]; 3] = [
        [0, 240, 120, 80, 60, 48, 40, 34, 30, 27, 24, 22, 20, 18, 17, 16],
        [0, 12, 6, 4, 3, 2, 2, 2, 2, 1, 1, 1, 1, 1, 1, 1],
        [0, 16, 8, 5, 4, 3, 3, 2, 2, 2, 2, 1, 1, 1, 1, 1],
    ];
    const W2: [i32; 6] = [120, 37, 2, 120, 18, 1];
    let b = m.band - 1;
    lm[0] *= W0[b];
    if cf == YUV_420 {
        lm[1] *= W2[b];
    } else if cf == YUV_422 {
        lm[1] *= W2[3 + b];
    } else {
        lm[1] *= W1[b][(nch.clamp(1, 16)) - 1];
        if m.band == 3 {
            lm[1] >>= 4;
        }
    }
    for j in 0..2 {
        let mut ms = m.state[j];
        let mut delta = (lm[j] - MODELWEIGHT) >> 2;
        if delta <= -8 {
            delta += 4;
            if delta < -16 {
                delta = -16;
            }
            ms += delta;
            if ms < -8 {
                if m.bits[j] == 0 {
                    ms = -8;
                } else {
                    ms = 0;
                    m.bits[j] -= 1;
                }
            }
        } else if delta >= 8 {
            delta -= 4;
            if delta > 15 {
                delta = 15;
            }
            ms += delta;
            if ms > 8 {
                if m.bits[j] >= 15 {
                    m.bits[j] = 15;
                    ms = 8;
                } else {
                    ms = 0;
                    m.bits[j] += 1;
                }
            }
        }
        m.state[j] = ms;
        if cf == Y_ONLY {
            break;
        }
    }
}

// ---------------------------------------------------------------------------
// Bit streams of a tile column

/// Bit readers for DC, LP, AC and flexbits of the current tile column
/// (indices into `Streams::io`; all the same in spatial order).
#[derive(Clone, Copy)]
pub struct Bands {
    pub dc: usize,
    pub lp: usize,
    pub ac: usize,
    pub fl: usize,
}

// ---------------------------------------------------------------------------
// Macroblock state

#[derive(Clone, Copy, Default)]
pub struct PredInfo {
    pub qp_index: i32,
    pub cbp: i32,
    pub dc: i32,
    pub ad: [i32; 6],
}

#[derive(Clone, Default)]
pub struct MbInfo {
    pub dc: [[i32; 16]; 16],
    pub orientation: i32,
    pub cbp: [i32; 16],
    pub diff_cbp: [i32; 16],
    pub q_lp: usize,
    pub q_hp: usize,
}

/// What the entropy decoder needs to know about the plane and the
/// position of the macroblock.
pub struct MbCtx<'p> {
    pub cf: u8,
    pub nch: usize,
    pub subband: u8,
    pub spatial: bool,
    pub skip_flex: bool,
    pub tile: &'p Tile,
    pub ctx_left: bool,
    pub ctx_top: bool,
    pub reset_context: bool,
    pub reset_totals: bool,
}

#[inline]
fn decode_qp_index(b: &mut Bits<'_>, bits: u32) -> usize {
    if b.get(1) == 0 {
        return 0;
    }
    b.get(bits) as usize + 1
}

/// DecodeSignificantAbsLevel.
fn abs_level(ah: &mut AdHuff, b: &mut Bits<'_>) -> i32 {
    const REMAP: [i32; 6] = [2, 3, 4, 6, 10, 14];
    const FIXED: [u32; 6] = [0, 0, 1, 2, 2, 2];
    let i = get_huff(ah.dec, b).min(6);
    ah.count(i);
    if i < 2 {
        i as i32 + 2
    } else if i < 6 {
        REMAP[i] + b.get(FIXED[i]) as i32
    } else {
        let mut f = b.get(4) + 4;
        if f == 19 {
            f += b.get(2);
            if f == 22 {
                f += b.get(3);
            }
        }
        let f = f.min(30);
        2i32.wrapping_add(1 << f).wrapping_add(b.get(f) as i32)
    }
}

/// DecodeSignificantRun.
fn significant_run(max_run: i32, ah: &AdHuff, b: &mut Bits<'_>) -> i32 {
    const REMAP: [i32; 15] = [1, 2, 3, 5, 7, 1, 2, 3, 5, 7, 1, 2, 3, 4, 5];
    if max_run < 5 {
        if max_run == 1 || b.bool() != 0 {
            return 1;
        }
        if max_run == 2 || b.bool() != 0 {
            return 2;
        }
        if max_run == 3 || b.bool() != 0 {
            return 3;
        }
        return 4;
    }
    let bin = RUN_BIN[max_run.min(14) as usize];
    let i = (get_huff_short(ah.dec, b) as i32 + bin * 5).clamp(0, 14) as usize;
    let mut run = REMAP[i];
    if RUN_FIXED[i] != 0 {
        run += b.get(RUN_FIXED[i]) as i32;
    }
    run
}

/// DecodeIndex.
fn decode_index(loc: i32, ah: &mut AdHuff, b: &mut Bits<'_>) -> usize {
    if loc < 15 {
        let i = get_huff_short(ah.dec, b);
        ah.count2(i);
        i
    } else if loc == 15 {
        if b.bool() == 0 {
            0
        } else if b.bool() == 0 {
            2
        } else {
            1 + 2 * b.bool() as usize
        }
    } else {
        b.get(1) as usize
    }
}

/// DecodeBlock (lowpass run/level pairs into `coef`); returns the count.
fn decode_block(chroma: bool, coef: &mut [i32; 32], ah: &mut [AdHuff], off: usize, b: &mut Bits<'_>, mut loc: i32) -> usize {
    let h1 = off + chroma as usize * 3;
    let index = get_huff(ah[h1].dec, b);
    ah[h1].count2(index);
    let mut sr = (index & 1) as i32;
    let mut srn = (index >> 2) as i32;
    let mut cont = (sr & srn) as usize;
    let sign = b.sign();
    coef[1] = if index & 2 != 0 { (abs_level(&mut ah[6 + off + cont], b) ^ sign).wrapping_sub(sign) } else { 1 | sign };
    coef[0] = 0;
    if sr == 0 {
        coef[0] = significant_run(15 - loc, &ah[0], b);
    }
    loc += coef[0] + 1;
    let mut n = 1;
    while srn != 0 && n < 16 {
        sr = srn & 1;
        coef[n * 2] = 0;
        if sr == 0 {
            coef[n * 2] = significant_run(15 - loc, &ah[0], b);
        }
        loc += coef[n * 2] + 1;
        let index = decode_index(loc, &mut ah[h1 + cont + 1], b);
        srn = (index >> 1) as i32;
        cont &= srn as usize;
        let sign = b.sign();
        coef[n * 2 + 1] = if index & 1 != 0 { (abs_level(&mut ah[6 + off + cont.min(1)], b) ^ sign).wrapping_sub(sign) } else { 1 | sign };
        n += 1;
    }
    n
}

/// DecodeBlockHighpass: levels × `qp` straight into the block.
fn decode_block_hp(chroma: bool, ah: &mut [AdHuff], b: &mut Bits<'_>, qp: i32, coef: &mut [i32], scan: &mut [Scan; 16]) -> usize {
    let off = CTDC + CONTEXTX;
    let h1 = off + chroma as usize * 3;
    let mut loc: usize = 1;
    let index = get_huff(ah[h1].dec, b);
    ah[h1].count2(index);
    let sr = index & 1;
    let mut srn = index >> 2;
    let mut cont = sr & srn;
    let sign = b.sign();
    let mut level = (qp ^ sign).wrapping_sub(sign);
    if index & 2 != 0 {
        level = level.wrapping_mul(abs_level(&mut ah[6 + off + cont], b));
    }
    if sr == 0 {
        loc += significant_run(15 - loc as i32, &ah[0], b) as usize;
    }
    loc &= 0xf;
    let put = |coef: &mut [i32], scan: &mut [Scan; 16], loc: usize, level: i32| {
        coef[scan[loc].scan] = level;
        scan[loc].total += 1;
        if loc > 0 && scan[loc].total > scan[loc - 1].total {
            scan.swap(loc, loc - 1);
        }
    };
    put(coef, scan, loc, level);
    loc = (loc + 1) & 0xf;
    let mut n = 1;
    while srn != 0 {
        let sr = srn & 1;
        if sr == 0 {
            loc += significant_run(15 - loc as i32, &ah[0], b) as usize;
            if loc >= 16 {
                return 16;
            }
        }
        let index = decode_index(loc as i32 + 1, &mut ah[h1 + cont + 1], b);
        srn = index >> 1;
        cont &= srn;
        let sign = b.sign();
        let mut level = (qp ^ sign).wrapping_sub(sign);
        if index & 1 != 0 {
            level = level.wrapping_mul(abs_level(&mut ah[6 + off + cont.min(1)], b));
        }
        put(coef, scan, loc, level);
        loc = (loc + 1) & 0xf;
        n += 1;
        if n > 16 {
            return 17;
        }
    }
    n
}

/// The bit readers of the macroblock's tile column.
pub struct Io<'s, 'a> {
    pub s: &'s mut [Bits<'a>],
    pub bands: Bands,
}

/// DC of one macroblock (DecodeMacroblockDC).
pub fn decode_dc(m: &MbCtx<'_>, c: &mut Context, io: &mut Io<'_, '_>, mb: &mut MbInfo) -> bool {
    let b = &mut io.s[io.bands.dc];
    for d in mb.dc.iter_mut().take(m.nch) {
        *d = [0; 16];
    }
    let mut lm = [0i32; 2];
    let mut li = 0;
    let mut bits = c.model_dc.bits[0];
    mb.q_lp = 0;
    mb.q_hp = 0;
    if m.spatial && m.subband != SB_DC_ONLY {
        if m.tile.bits_lp > 0 {
            mb.q_lp = decode_qp_index(b, m.tile.bits_lp);
        }
        if m.subband != SB_NO_HIGHPASS && m.tile.bits_hp > 0 {
            mb.q_hp = decode_qp_index(b, m.tile.bits_hp);
        }
    }
    if m.tile.bits_hp == 0 && m.tile.num_hp > 1 {
        mb.q_hp = mb.q_lp;
    }
    if mb.q_lp >= m.tile.num_lp || mb.q_hp >= m.tile.num_hp {
        return false;
    }
    let value = |b: &mut Bits<'_>, sig: bool, ah: &mut AdHuff, bits: i32, lm: &mut i32| {
        let mut q = 0i32;
        if sig {
            q = abs_level(ah, b) - 1;
            *lm += 1;
        }
        if bits > 0 {
            q = (q << bits) | b.get(bits as u32) as i32;
        }
        if q != 0 && b.bool() != 0 {
            q = q.wrapping_neg();
        }
        q
    };
    if m.cf == Y_ONLY || m.cf == CMYK || m.cf == NCOMPONENT {
        for ch in 0..m.nch {
            let sig = b.bool() != 0;
            mb.dc[ch][0] = value(b, sig, &mut c.ah[3], bits, &mut lm[li]);
            li = 1;
            bits = c.model_dc.bits[1];
        }
    } else {
        let index = get_huff(c.ah[2].dec, b);
        let (y, u, v) = (index >> 2 != 0, (index >> 1) & 1 != 0, index & 1 != 0);
        mb.dc[0][0] = value(b, y, &mut c.ah[3], bits, &mut lm[0]);
        bits = c.model_dc.bits[1];
        mb.dc[1][0] = value(b, u, &mut c.ah[4], bits, &mut lm[1]);
        mb.dc[2][0] = value(b, v, &mut c.ah[4], bits, &mut lm[1]);
    }
    update_model(m.cf, m.nch, &mut lm, &mut c.model_dc);
    if m.subband == SB_DC_ONLY && m.reset_context {
        for k in 2..5 {
            c.ah[k].adapt();
        }
    }
    true
}

/// LP coefficients of one macroblock (DecodeMacroblockLowpass).
pub fn decode_lp(m: &MbCtx<'_>, c: &mut Context, io: &mut Io<'_, '_>, mb: &mut MbInfo) -> bool {
    let cf = m.cf;
    let full = if cf == YUV_420 || cf == YUV_422 { 2 } else { m.nch };
    let b = &mut io.s[io.bands.lp];
    if !m.spatial && m.tile.bits_lp > 0 {
        mb.q_lp = decode_qp_index(b, m.tile.bits_lp);
        if mb.q_lp >= m.tile.num_lp {
            return false;
        }
    }
    if m.reset_totals {
        c.scan_lp[0].total = MAXTOTAL;
        let mut w = 32;
        for k in 1..16 {
            c.scan_lp[k].total = w;
            w -= 2;
        }
    }
    let mut cbp = 0i32;
    if cf == YUV_420 || cf == YUV_422 || cf == YUV_444 {
        let (mut cm, mut cz) = (c.cbp_count_max, c.cbp_count_zero);
        let max = full as i32 * 4 - 5;
        if cz <= 0 || cm < 0 {
            if b.bool() != 0 {
                cbp = 1;
                let k = b.get(full as u32 - 1) as i32;
                if k != 0 {
                    cbp = k * 2 + b.get(1) as i32;
                }
            }
            if cm < cz {
                cbp = max - cbp;
            }
        } else {
            cbp = b.get(full as u32) as i32;
        }
        cm += 1 - 4 * (cbp == max) as i32;
        cz += 1 - 4 * (cbp == 0) as i32;
        c.cbp_count_max = cm.clamp(-8, 7);
        c.cbp_count_zero = cz.clamp(-8, 7);
    } else {
        for ch in 0..m.nch {
            cbp |= (b.get(1) as i32) << ch;
        }
    }
    let mut bits = c.model_lp.bits[0];
    let mut lm = [0i32; 2];
    let mut li = 0;
    let mut rl = [0i32; 32];
    for ch in 0..full {
        if cbp & 1 != 0 {
            let loc = 1 + 9 * (cf == YUV_420 && ch == 1) as i32 + (cf == YUV_422 && ch == 1) as i32;
            let n = decode_block(ch > 0, &mut rl, &mut c.ah, CTDC, b, loc);
            lm[li] += n as i32;
            if (cf == YUV_420 || cf == YUV_422) && ch > 0 {
                const REMAP: [usize; 7] = [4, 1, 2, 3, 5, 6, 7];
                let remap = &REMAP[(cf == YUV_420) as usize..];
                let count = if cf == YUV_420 { 6 } else { 14 };
                let mut tmp = [0i32; 16];
                let mut idx = 0usize;
                for k in 0..n {
                    idx += rl[k * 2] as usize;
                    tmp[idx & 0xf] = rl[k * 2 + 1];
                    idx += 1;
                }
                for k in 0..count {
                    mb.dc[(k & 1) + 1][remap[k >> 1]] = tmp[k];
                }
            } else {
                let mut idx = 1usize;
                for k in 0..n {
                    idx += rl[k * 2] as usize;
                    if idx >= 16 {
                        break;
                    }
                    let s = &mut c.scan_lp;
                    mb.dc[ch][s[idx].scan] = rl[k * 2 + 1];
                    s[idx].total += 1;
                    if s[idx].total > s[idx - 1].total {
                        s.swap(idx, idx - 1);
                    }
                    idx += 1;
                }
            }
        }
        if bits > 0 {
            let bt = bits as u32;
            let refine = |v: &mut i32, b: &mut Bits<'_>, signed_zero: bool| {
                if *v > 0 {
                    *v = (*v << bt).wrapping_add(b.get(bt) as i32);
                } else if *v < 0 {
                    *v = (*v << bt).wrapping_sub(b.get(bt) as i32);
                } else if signed_zero {
                    *v = b.get_signed(bt);
                } else {
                    *v = b.get(bt) as i32;
                    if *v != 0 && b.bool() != 0 {
                        *v = v.wrapping_neg();
                    }
                }
            };
            if (cf == YUV_420 || cf == YUV_422) && ch > 0 {
                for k in 1..(if cf == YUV_420 { 4 } else { 8 }) {
                    refine(&mut mb.dc[1][k], b, false);
                    refine(&mut mb.dc[2][k], b, false);
                }
            } else {
                for k in 1..16 {
                    refine(&mut mb.dc[ch][k], b, true);
                }
            }
        }
        li = 1;
        bits = c.model_lp.bits[1];
        cbp >>= 1;
    }
    update_model(cf, m.nch, &mut lm, &mut c.model_lp);
    if m.reset_context {
        c.adapt_lowpass();
    }
    true
}

/// The CBP of each channel (DecodeCBP) into `mb.diff_cbp`.
fn decode_cbp(m: &MbCtx<'_>, c: &mut Context, b: &mut Bits<'_>, mb: &mut MbInfo) {
    let cf = m.cf;
    let nch = if cf == NCOMPONENT || cf == CMYK { m.nch } else { 1 };
    let four = |b: &mut Bits<'_>, code: usize| -> i32 {
        match code {
            1 => {
                let v = b.get(2) as i32;
                match v {
                    0 => 3,
                    1 => 5,
                    _ => [6, 9, 10, 12][(v * 2 + b.bool() as i32 - 4) as usize],
                }
            }
            0 => 1 << b.get(2),
            2 => 0xf ^ (1 << b.get(2)),
            _ => 0xf,
        }
    };
    for i in 0..nch {
        let (mut y, mut u, mut v) = (0i32, 0i32, 0i32);
        let mut num = get_huff_short(c.cbpcy1.dec, b);
        c.cbpcy1.count(num);
        let num = match num {
            2 => four(b, 1),
            1 => four(b, 0),
            3 => four(b, 2),
            4 => 0xf,
            _ => {
                num = 0;
                num as i32
            }
        };
        for blk in 0..4 {
            if num & (1 << blk) == 0 {
                continue;
            }
            const FLC0: [u32; 6] = [0, 2, 1, 2, 2, 0];
            const OFF0: [usize; 6] = [0, 4, 2, 8, 12, 1];
            const OUT0: [i32; 16] = [0, 15, 3, 12, 1, 2, 4, 8, 5, 6, 9, 10, 7, 11, 13, 14];
            let s = get_huff(c.cbpcy.dec, b);
            c.cbpcy.count(s);
            let mut val = s + 1;
            let mut blkcbp = 0i32;
            if val >= 6 {
                blkcbp = if b.bool() != 0 {
                    0x10
                } else if b.bool() != 0 {
                    0x20
                } else {
                    0x30
                };
                if val == 9 {
                    if b.bool() != 0 {
                    } else if b.bool() != 0 {
                        val = 10;
                    } else {
                        val = 11;
                    }
                }
                val -= 6;
            }
            let val = val.min(5);
            let mut code = OFF0[val];
            if FLC0[val] != 0 {
                code += b.get(FLC0[val]) as usize;
            }
            blkcbp += OUT0[code.min(15)];
            match cf {
                YUV_444 => {
                    y |= (blkcbp & 0xf) << (blk * 4);
                    for k in 0..2 {
                        if (blkcbp >> (k + 4)) & 1 != 0 {
                            let code = get_huff_short(c.ah[1].dec, b);
                            let cc = four(b, code);
                            if k == 0 {
                                u |= cc << (blk * 4);
                            } else {
                                v |= cc << (blk * 4);
                            }
                        }
                    }
                }
                YUV_420 => {
                    y |= (blkcbp & 0xf) << (blk * 4);
                    u |= ((blkcbp >> 4) & 1) << blk;
                    v |= ((blkcbp >> 5) & 1) << blk;
                }
                YUV_422 => {
                    y |= (blkcbp & 0xf) << (blk * 4);
                    const SHIFT: [i32; 4] = [0, 1, 4, 5];
                    for k in 0..2 {
                        if (blkcbp >> (k + 4)) & 1 != 0 {
                            let mut code = 5;
                            if b.bool() != 0 {
                                code = 1;
                            } else if b.bool() != 0 {
                                code = 4;
                            }
                            code <<= SHIFT[blk];
                            if k == 0 {
                                u |= code;
                            } else {
                                v |= code;
                            }
                        }
                    }
                }
                _ => y |= blkcbp << (blk * 4),
            }
        }
        mb.diff_cbp[i] = y;
        if cf == YUV_420 || cf == YUV_444 || cf == YUV_422 {
            mb.diff_cbp[1] = u;
            mb.diff_cbp[2] = v;
        }
    }
}

fn num_ones(i: i32) -> i32 {
    (i & 0xffff).count_ones() as i32
}

fn saturate32(x: &mut i32) {
    if (*x + 16) as u32 >= 32 {
        *x = if *x < 0 { -16 } else { 15 };
    }
}

fn cbp_state(model: &mut CbpModel, c1: usize, ones: i32) {
    model.count0[c1] += ones - AVG_NDIFF;
    saturate32(&mut model.count0[c1]);
    model.count1[c1] += 16 - ones - AVG_NDIFF;
    saturate32(&mut model.count1[c1]);
    model.state[c1] = if model.count0[c1] < 0 {
        if model.count0[c1] < model.count1[c1] {
            1
        } else {
            2
        }
    } else if model.count1[c1] < 0 {
        2
    } else {
        0
    };
}

/// CBP prediction (predCBPDec): the actual CBP from the coded difference
/// and the neighbours. `left`/`top` are the neighbours' CBPs per channel.
fn pred_cbp(m: &MbCtx<'_>, c: &mut Context, mb: &mut MbInfo, left: &[i32; 16], top: &[i32; 16]) {
    let cf = m.cf;
    let nch = if cf == YUV_420 || cf == YUV_422 { 1 } else { m.nch };
    let model = &mut c.cbp_model;
    for i in 0..nch {
        let c1 = (i > 0) as usize;
        let mut cbp = mb.diff_cbp[i];
        if model.state[c1] == 0 {
            if m.ctx_left {
                if m.ctx_top {
                    cbp ^= 1;
                } else {
                    cbp ^= (top[i] >> 10) & 1;
                }
            } else {
                cbp ^= (left[i] >> 5) & 1;
            }
            cbp ^= 0x02 & (cbp << 1);
            cbp ^= 0x10 & (cbp << 3);
            cbp ^= 0x20 & (cbp << 1);
            cbp ^= (cbp & 0x33) << 2;
            cbp ^= (cbp & 0xcc) << 6;
            cbp ^= (cbp & 0x3300) << 2;
        } else if model.state[c1] == 2 {
            cbp ^= 0xffff;
        }
        let ones = num_ones(cbp);
        cbp_state(model, c1, ones);
        mb.cbp[i] = cbp;
    }
    if cf == YUV_420 || cf == YUV_422 {
        for i in 1..3 {
            let mut cbp = mb.diff_cbp[i];
            if model.state[1] == 0 {
                if m.ctx_left {
                    if m.ctx_top {
                        cbp ^= 1;
                    } else {
                        cbp ^= (top[i] >> if cf == YUV_420 { 2 } else { 6 }) & 1;
                    }
                } else {
                    cbp ^= (left[i] >> 1) & 1;
                }
                if cf == YUV_420 {
                    cbp ^= 0x02 & (cbp << 1);
                    cbp ^= (cbp & 0x3) << 2;
                } else {
                    cbp ^= (cbp & 0x1) << 1;
                    cbp ^= (cbp & 0x3) << 2;
                    cbp ^= (cbp & 0xc) << 2;
                    cbp ^= (cbp & 0x30) << 2;
                }
            } else if model.state[1] == 2 {
                cbp ^= if cf == YUV_420 { 0xf } else { 0xff };
            }
            let ones = num_ones(cbp) * if cf == YUV_420 { 4 } else { 2 };
            cbp_state(model, 1, ones);
            mb.cbp[i] = cbp;
        }
    }
}

/// HP coefficients and flexbits of one macroblock (DecodeMacroblockHighpass
/// and DecodeCoeffs) into the macroblock's coefficient buffers `bufs`.
#[allow(clippy::too_many_arguments)]
pub fn decode_hp(m: &MbCtx<'_>, c: &mut Context, io: &mut Io<'_, '_>, mb: &mut MbInfo, bufs: &mut [&mut [i32]], left: &[i32; 16], top: &[i32; 16]) -> bool {
    if m.reset_totals {
        c.scan_h[0].total = MAXTOTAL;
        c.scan_v[0].total = MAXTOTAL;
        let mut w = 32;
        for k in 1..16 {
            c.scan_h[k].total = w;
            c.scan_v[k].total = w;
            w -= 2;
        }
    }
    if !m.spatial && m.tile.bits_hp > 0 {
        mb.q_hp = decode_qp_index(&mut io.s[io.bands.ac], m.tile.bits_hp);
        if mb.q_hp >= m.tile.num_hp {
            return false;
        }
    } else if m.tile.bits_hp == 0 && m.tile.num_hp > 1 {
        mb.q_hp = mb.q_lp;
    }
    decode_cbp(m, c, &mut io.s[io.bands.ac], mb);
    pred_cbp(m, c, mb, left, top);
    // DecodeCoeffs.
    let cf = m.cf;
    let planes = if cf == YUV_420 || cf == YUV_422 { 1 } else { m.nch };
    let mut bits = c.model_ac.bits[0];
    let mut lm = [0i32; 2];
    let mut li = 0;
    let order = &DCT_INDEX[0];
    let vert = mb.orientation == 1;
    let mut chroma = false;
    let (cu, cv) = (mb.cbp[1], mb.cbp[2]);
    let mut cy = mb.cbp[0];
    let nblocks = match cf {
        YUV_420 => {
            cy += (cu << 16) + (cv << 20);
            6
        }
        YUV_422 => {
            cy += (cu << 16) + (cv << 24);
            8
        }
        _ => 4,
    };
    for i in 0..planes {
        let mut index = 0usize;
        for blk in 0..nblocks {
            let qch = if planes > 1 {
                i
            } else if blk > 3 {
                if cf == YUV_420 {
                    blk - 3
                } else {
                    blk / 2 - 1
                }
            } else {
                0
            };
            let qp = m.tile.hp[qch][mb.q_hp].qp;
            for sub in 0..4 {
                let (ch, off) = if blk >= 4 {
                    if cf == YUV_420 {
                        (blk - 3, BLK_OFFSET_UV[sub])
                    } else {
                        (1 + (1 & (blk >> 1)), (blk & 1) * 32 + BLK_OFFSET_UV_422[sub])
                    }
                } else {
                    (i, BLK_OFFSET[index & 0xf])
                };
                let coef = &mut bufs[ch][off..off + 16];
                let mut flex = bits - c.trim_flex;
                if flex < 0 || m.skip_flex {
                    flex = 0;
                }
                let mut nz = 0;
                if cy & 1 != 0 {
                    let scan = if vert { &mut c.scan_v } else { &mut c.scan_h };
                    nz = decode_block_hp(chroma, &mut c.ah, &mut io.s[io.bands.ac], qp << bits, coef, scan);
                }
                if flex > 0 {
                    let fl = &mut io.s[io.bands.fl];
                    let f = flex as u32;
                    let q1 = if qp + c.trim_flex == 1 { 1 } else { qp << c.trim_flex };
                    for &o in order.iter().skip(1) {
                        let k = coef[o];
                        if k < 0 {
                            coef[o] = k.wrapping_sub(q1.wrapping_mul(fl.get(f) as i32));
                        } else if k > 0 {
                            coef[o] = k.wrapping_add(q1.wrapping_mul(fl.get(f) as i32));
                        } else {
                            coef[o] = q1.wrapping_mul(fl.get_signed(f));
                        }
                    }
                }
                if nz > 16 {
                    return false;
                }
                lm[li] += nz as i32;
                index += 1;
                cy >>= 1;
            }
            if blk == 3 {
                bits = c.model_ac.bits[1];
                li = 1;
                chroma = true;
            }
        }
        cy = mb.cbp[(i + 1) & 0xf];
    }
    update_model(cf, m.nch, &mut lm, &mut c.model_ac);
    if m.reset_context {
        c.adapt_highpass();
    }
    true
}

// ---------------------------------------------------------------------------
// Prediction and dequantisation

/// AC prediction mode from the lowpass coefficients: 0 left, 1 top, 2 none.
fn ac_pred_mode(mb: &MbInfo, cf: u8) -> i32 {
    let a = |v: i32| (v as i64).abs();
    let p = &mb.dc[0];
    let mut h = a(p[1]) + a(p[2]) + a(p[3]);
    let mut v = a(p[4]) + a(p[8]) + a(p[12]);
    if cf != Y_ONLY && cf != NCOMPONENT {
        let (u, w) = (&mb.dc[1], &mb.dc[2]);
        h += a(u[1]) + a(w[1]);
        if cf == YUV_420 {
            v += a(u[2]) + a(w[2]);
        } else if cf == YUV_422 {
            v += a(u[2]) + a(w[2]) + a(u[6]) + a(w[6]);
            h += a(u[5]) + a(w[5]);
        } else {
            v += a(u[4]) + a(w[4]);
        }
    }
    if h * 4 < v {
        1
    } else if v * 4 < h {
        0
    } else {
        2
    }
}

/// The neighbours of a macroblock for prediction.
pub struct Neighbours<'a> {
    /// Per channel: left, top and top-left macroblocks (when inside the tile).
    pub left: &'a [PredInfo],
    pub top: &'a [PredInfo],
    pub top_left: &'a [PredInfo],
}

/// DC/AD prediction of the lowpass band (predDCACDec).
pub fn pred_dcac(m: &MbCtx<'_>, mb: &mut MbInfo, n: &Neighbours<'_>) {
    let cf = m.cf;
    let dc_mode = if m.ctx_left && m.ctx_top {
        3
    } else if m.ctx_left {
        1
    } else if m.ctx_top {
        0
    } else {
        let d = |a: i32, b: i32| (a as i64 - b as i64).abs();
        let (l, t, tl) = (n.left[0].dc, n.top[0].dc, n.top_left[0].dc);
        let (h, v) = if cf == Y_ONLY || cf == NCOMPONENT {
            (d(tl, l), d(tl, t))
        } else {
            let scale = match cf {
                YUV_420 => 8,
                YUV_422 => 4,
                _ => 2,
            };
            (
                d(tl, l) * scale + d(n.top_left[1].dc, n.left[1].dc) + d(n.top_left[2].dc, n.left[2].dc),
                d(tl, t) * scale + d(n.top_left[1].dc, n.top[1].dc) + d(n.top_left[2].dc, n.top[2].dc),
            )
        };
        if h * 4 < v {
            1
        } else if v * 4 < h {
            0
        } else {
            2
        }
    };
    let mut ad_mode = 2;
    if dc_mode == 1 && mb.q_lp as i32 == n.top[0].qp_index {
        ad_mode = 1;
    }
    if dc_mode == 0 && mb.q_lp as i32 == n.left[0].qp_index {
        ad_mode = 0;
    }
    let chans = if cf == YUV_420 || cf == YUV_422 { 1 } else { m.nch };
    for ii in 0..chans {
        let o = &mut mb.dc[ii];
        match dc_mode {
            1 => o[0] = o[0].wrapping_add(n.top[ii].dc),
            0 => o[0] = o[0].wrapping_add(n.left[ii].dc),
            2 => o[0] = o[0].wrapping_add(((n.left[ii].dc as i64 + n.top[ii].dc as i64) >> 1) as i32),
            _ => {}
        }
        if ad_mode == 1 {
            let r = &n.top[ii].ad;
            o[4] = o[4].wrapping_add(r[3]);
            o[8] = o[8].wrapping_add(r[4]);
            o[12] = o[12].wrapping_add(r[5]);
        } else if ad_mode == 0 {
            let r = &n.left[ii].ad;
            o[1] = o[1].wrapping_add(r[0]);
            o[2] = o[2].wrapping_add(r[1]);
            o[3] = o[3].wrapping_add(r[2]);
        }
    }
    if cf == YUV_420 || cf == YUV_422 {
        for ii in 1..3 {
            let o = &mut mb.dc[ii];
            match dc_mode {
                1 => o[0] = o[0].wrapping_add(n.top[ii].dc),
                0 => o[0] = o[0].wrapping_add(n.left[ii].dc),
                2 => o[0] = o[0].wrapping_add(((n.left[ii].dc as i64 + n.top[ii].dc as i64 + 1) >> 1) as i32),
                _ => {}
            }
            if cf == YUV_420 {
                if ad_mode == 1 {
                    o[2] = o[2].wrapping_add(n.top[ii].ad[1]);
                } else if ad_mode == 0 {
                    o[1] = o[1].wrapping_add(n.left[ii].ad[0]);
                }
            } else if ad_mode == 1 {
                o[4] = o[4].wrapping_add(n.top[ii].ad[4]);
                o[2] = o[2].wrapping_add(n.top[ii].ad[3]);
                o[6] = o[6].wrapping_add(o[2]);
            } else if ad_mode == 0 {
                o[4] = o[4].wrapping_add(n.left[ii].ad[4]);
                o[1] = o[1].wrapping_add(n.left[ii].ad[0]);
                o[5] = o[5].wrapping_add(n.left[ii].ad[2]);
            } else if dc_mode == 1 {
                o[6] = o[6].wrapping_add(o[2]);
            }
        }
    }
    mb.orientation = 2 - ac_pred_mode(mb, cf);
}

/// What the next macroblocks predict from (updatePredInfo); `out[ch]`.
pub fn update_pred(m: &MbCtx<'_>, mb: &MbInfo, out: &mut [PredInfo]) {
    let cf = m.cf;
    let chans = if cf == YUV_420 || cf == YUV_422 { 1 } else { m.nch };
    for i in 0..chans {
        let p = &mb.dc[i];
        let o = &mut out[i];
        o.dc = p[0];
        o.qp_index = mb.q_lp as i32;
        o.ad = [p[1], p[2], p[3], p[4], p[8], p[12]];
    }
    if cf == YUV_420 {
        for i in 1..3 {
            let p = &mb.dc[i];
            let o = &mut out[i];
            o.dc = p[0];
            o.qp_index = mb.q_lp as i32;
            o.ad[0] = p[1];
            o.ad[1] = p[2];
        }
    } else if cf == YUV_422 {
        for i in 1..3 {
            let p = &mb.dc[i];
            let o = &mut out[i];
            o.qp_index = mb.q_lp as i32;
            o.dc = p[0];
            o.ad[0] = p[1];
            o.ad[1] = p[2];
            o.ad[2] = p[5];
            o.ad[3] = p[6];
            o.ad[4] = p[4];
        }
    }
}

/// DC and LP into the coefficient buffers (dequantizeMacroblock).
pub fn dequantize(m: &MbCtx<'_>, mb: &MbInfo, bufs: &mut [&mut [i32]]) {
    let cf = m.cf;
    for i in 0..m.nch {
        let b = &mut bufs[i];
        let d = &mb.dc[i];
        b[0] = d[0].wrapping_mul(m.tile.dc[i][0].qp);
        if m.subband == SB_DC_ONLY {
            continue;
        }
        let qp = m.tile.lp[i][mb.q_lp].qp;
        if i == 0 || (cf != YUV_422 && cf != YUV_420) {
            for k in 1..16 {
                b[DCT_INDEX[2][k]] = d[k].wrapping_mul(qp);
            }
        } else if cf == YUV_422 {
            for (k, &o) in [64usize, 16, 80, 32, 96, 48, 112].iter().enumerate() {
                b[o] = d[k + 1].wrapping_mul(qp);
            }
        } else {
            b[32] = d[1].wrapping_mul(qp);
            b[16] = d[2].wrapping_mul(qp);
            b[48] = d[3].wrapping_mul(qp);
        }
    }
}

/// AC prediction inside the macroblock (predACDec).
pub fn pred_ac(m: &MbCtx<'_>, mb: &MbInfo, bufs: &mut [&mut [i32]]) {
    let cf = m.cf;
    let chans = if cf == YUV_420 || cf == YUV_422 { 1 } else { m.nch };
    let mode = 2 - mb.orientation;
    for b in bufs.iter_mut().take(chans) {
        match mode {
            1 => {
                for j in [1usize, 2, 3, 5, 6, 7, 9, 10, 11, 13, 14, 15] {
                    let (o, r) = (16 * j, 16 * j - 16);
                    for k in [2usize, 10, 9] {
                        b[o + k] = b[o + k].wrapping_add(b[r + k]);
                    }
                }
            }
            0 => {
                for o in (64..256).step_by(16) {
                    for k in [1usize, 5, 6] {
                        b[o + k] = b[o + k].wrapping_add(b[o - 64 + k]);
                    }
                }
            }
            _ => {}
        }
    }
    if cf == YUV_420 {
        for b in bufs.iter_mut().skip(1).take(2) {
            match mode {
                1 => {
                    for j in [1usize, 3] {
                        let (o, r) = (16 * j, 16 * j - 16);
                        for k in [2usize, 10, 9] {
                            b[o + k] = b[o + k].wrapping_add(b[r + k]);
                        }
                    }
                }
                0 => {
                    for j in [2usize, 3] {
                        let (o, r) = (16 * j, 16 * j - 32);
                        for k in [1usize, 5, 6] {
                            b[o + k] = b[o + k].wrapping_add(b[r + k]);
                        }
                    }
                }
                _ => {}
            }
        }
    } else if cf == YUV_422 {
        for b in bufs.iter_mut().skip(1).take(2) {
            match mode {
                1 => {
                    for &o in &BLK_OFFSET_UV_422[2..8] {
                        for k in [10usize, 2, 9] {
                            b[o + k] = b[o + k].wrapping_add(b[o - 16 + k]);
                        }
                    }
                }
                0 => {
                    for j in (1..8).step_by(2) {
                        let o = BLK_OFFSET_UV_422[j];
                        for k in [1usize, 5, 6] {
                            b[o + k] = b[o + k].wrapping_add(b[o - 64 + k]);
                        }
                    }
                }
                _ => {}
            }
        }
    }
}
