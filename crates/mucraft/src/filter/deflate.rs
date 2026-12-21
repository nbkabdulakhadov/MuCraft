//! Deflate encoder (RFC 1951) producing zlib-wrapped (RFC 1950) output.
//!
//! * Level 0: stored blocks.
//! * Levels 1-3: greedy LZ77 parsing over a 4-byte hash (level 1: single candidate per position,
//!   no insertion inside matches; levels 2-3: short hash chains). Built for speed (PNG output).
//! * Levels 4-9: lazy LZ77 parsing over a 3-byte hash with hash chains of growing depth.
//!
//! Symbols are buffered per block; each block is then emitted as stored, fixed-Huffman or
//! dynamic-Huffman, whichever is smallest. Dynamic codes are length-limited Huffman codes that are
//! always complete (strict decoders such as zlib reject incomplete codes).

use super::checksum::adler32;
use super::inflate::{DIST_BASE, DIST_EXTRA, LEN_BASE, LEN_EXTRA, PRECODE_ORDER};
use std::sync::OnceLock;

pub(super) const MIN_MATCH: usize = 3;
pub(super) const MAX_MATCH: usize = 258;
pub(super) const WSIZE: usize = 32768;
pub(super) const WMASK: usize = WSIZE - 1;
/// One less than the format allows, so that a hash chain entry in the window can never have been
/// overwritten by a newer position sharing its `prev` slot (chains then strictly decrease).
pub(super) const MAX_DIST: usize = WSIZE - 1;
/// Empty hash slot: far enough back that the window check always rejects it.
pub(super) const NIL: i32 = -(WSIZE as i32);
/// Positions are stored as i32; longer inputs are parsed in independent chunks.
const CHUNK: usize = 1 << 30;
/// Symbols buffered per block.
const BLOCK_SYMS: usize = 1 << 15;
/// 3-byte matches farther than this are rarely worth it (they usually cost more than literals).
const TOO_FAR: usize = 4096;
const MATCH_FLAG: u32 = 1 << 31;

/// (length - 3) -> length symbol index (0..=28; litlen symbol = 257 + index).
pub(super) static LEN_SYM: [u8; 256] = build_len_sym();

const fn build_len_sym() -> [u8; 256] {
    let mut t = [0u8; 256];
    let mut s = 0;
    while s < 29 {
        let base = LEN_BASE[s] as usize - 3;
        let n = 1usize << LEN_EXTRA[s];
        let mut k = 0;
        while k < n && base + k < 256 {
            t[base + k] = s as u8;
            k += 1;
        }
        s += 1;
    }
    t // index 255 (length 258) ends up as symbol 28 (code 285), as required.
}

/// (distance - 1) -> distance symbol (0..=29).
#[inline(always)]
pub(super) fn dist_sym(d0: u32) -> usize {
    if d0 < 4 {
        d0 as usize
    } else {
        let l = 31 - d0.leading_zeros();
        (2 * l + ((d0 >> (l - 1)) & 1)) as usize
    }
}

#[inline(always)]
fn read_u32(d: &[u8], p: usize) -> u32 {
    u32::from_le_bytes([d[p], d[p + 1], d[p + 2], d[p + 3]])
}

#[inline(always)]
fn read_u64(d: &[u8], p: usize) -> u64 {
    let mut b = [0u8; 8];
    b.copy_from_slice(&d[p..p + 8]);
    u64::from_le_bytes(b)
}

/// Number of equal bytes at `a` and `b` (a < b), at most `max`; requires `b + max <= d.len()`.
#[inline(always)]
pub(super) fn common_len(d: &[u8], a: usize, b: usize, max: usize) -> usize {
    let mut l = 0;
    while l + 8 <= max {
        let x = read_u64(d, a + l) ^ read_u64(d, b + l);
        if x != 0 {
            return l + (x.trailing_zeros() >> 3) as usize;
        }
        l += 8;
    }
    while l < max && d[a + l] == d[b + l] {
        l += 1;
    }
    l
}

// ------------------------------------------------------------------------------------------
// Bit output
// ------------------------------------------------------------------------------------------

pub(super) struct BitWriter {
    pub out: Vec<u8>,
    pub acc: u64,
    pub n: u32,
}

impl BitWriter {
    /// Appends the low `len` bits of `v` (requires `len <= 32`, `v < 1 << len`).
    #[inline(always)]
    pub fn put(&mut self, v: u64, len: u32) {
        self.acc |= v << self.n;
        self.n += len;
        if self.n >= 32 {
            self.out.extend_from_slice(&(self.acc as u32).to_le_bytes());
            self.acc >>= 32;
            self.n -= 32;
        }
    }

    /// Pads with zero bits to a byte boundary and flushes the accumulator.
    pub fn align(&mut self) {
        while self.n > 0 {
            self.out.push(self.acc as u8);
            self.acc >>= 8;
            self.n = self.n.saturating_sub(8);
        }
        self.acc = 0;
    }
}

// ------------------------------------------------------------------------------------------
// Huffman code construction
// ------------------------------------------------------------------------------------------

/// Computes Huffman code lengths of at most `max_len` bits for `freq` into `lens`.
/// Unused symbols get 0. At least two symbols always get a code (padding with unused symbols if
/// needed) and the resulting code is complete (Kraft sum exactly 1).
pub(crate) fn build_lengths(freq: &[u32], max_len: u32, lens: &mut [u8]) {
    lens.fill(0);
    let mut syms: Vec<(u32, u16)> = Vec::with_capacity(freq.len());
    for (s, &f) in freq.iter().enumerate() {
        if f > 0 {
            syms.push((f, s as u16));
        }
    }
    for (s, &f) in freq.iter().enumerate() {
        if syms.len() >= 2 {
            break;
        }
        if f == 0 {
            syms.push((0, s as u16));
        }
    }
    let m = syms.len();
    if m < 2 {
        return; // alphabet of < 2 symbols: not used by deflate
    }
    syms.sort_unstable();

    // Two-queue Huffman construction: leaves (sorted) and internal nodes (created in
    // non-decreasing weight order).
    let total_nodes = 2 * m - 1;
    let mut weight = vec![0u64; total_nodes];
    let mut parent = vec![0u32; total_nodes];
    for (k, &(f, _)) in syms.iter().enumerate() {
        weight[k] = f as u64;
    }
    let (mut li, mut ii) = (0usize, m);
    for next in m..total_nodes {
        let mut pick = [0usize; 2];
        for p in &mut pick {
            if li < m && (ii >= next || weight[li] <= weight[ii]) {
                *p = li;
                li += 1;
            } else {
                *p = ii;
                ii += 1;
            }
        }
        weight[next] = weight[pick[0]] + weight[pick[1]];
        parent[pick[0]] = next as u32;
        parent[pick[1]] = next as u32;
    }
    let mut depth = vec![0u32; total_nodes];
    for k in (0..total_nodes - 1).rev() {
        depth[k] = depth[parent[k] as usize] + 1;
    }

    // Length-limit via the length histogram, keeping the Kraft sum exactly 2^max_len.
    let ml = max_len as usize;
    let mut bl_count = [0u32; 17];
    for &d in &depth[..m] {
        bl_count[(d as usize).min(ml)] += 1;
    }
    let cap = 1u64 << max_len;
    let mut total: u64 = (1..=ml).map(|l| (bl_count[l] as u64) << (ml - l)).sum();
    while total > cap {
        // Move a leaf from the deepest level below the limit one level down.
        let mut l = ml - 1;
        while bl_count[l] == 0 {
            l -= 1;
        }
        bl_count[l] -= 1;
        bl_count[l + 1] += 1;
        total -= 1 << (ml - l - 1);
    }
    while total < cap {
        // Fill the gap: move up the shallowest leaf whose promotion still fits.
        let deficit = cap - total;
        let mut l = 2;
        while l <= ml && (bl_count[l] == 0 || (1u64 << (ml - l)) > deficit) {
            l += 1;
        }
        if l > ml {
            break; // cannot happen for m >= 2 (the deepest leaf always fits)
        }
        bl_count[l] -= 1;
        bl_count[l - 1] += 1;
        total += 1 << (ml - l);
    }
    // Shortest codes to the most frequent symbols.
    let mut k = m;
    for (l, &c) in bl_count.iter().enumerate().take(ml + 1).skip(1) {
        for _ in 0..c {
            k -= 1;
            lens[syms[k].1 as usize] = l as u8;
        }
    }
}

/// Canonical codes (RFC 1951 §3.2.2), bit-reversed for LSB-first output.
pub(crate) fn gen_codes(lens: &[u8], codes: &mut [u16]) {
    let mut bl_count = [0u32; 16];
    for &l in lens {
        bl_count[l as usize & 15] += 1;
    }
    bl_count[0] = 0;
    let mut next = [0u32; 16];
    let mut code = 0u32;
    for bits in 1..16 {
        code = (code + bl_count[bits - 1]) << 1;
        next[bits] = code;
    }
    for (s, &l) in lens.iter().enumerate() {
        if l != 0 {
            let l = l as usize & 15;
            codes[s] = (next[l].reverse_bits() >> (32 - l)) as u16;
            next[l] += 1;
        }
    }
}

struct FixedCodes {
    lit_lens: [u8; 288],
    lit_codes: [u16; 288],
    dist_lens: [u8; 30],
    dist_codes: [u16; 30],
}

fn fixed_codes() -> &'static FixedCodes {
    static F: OnceLock<FixedCodes> = OnceLock::new();
    F.get_or_init(|| {
        let mut f = FixedCodes {
            lit_lens: [0; 288],
            lit_codes: [0; 288],
            dist_lens: [5; 30],
            dist_codes: [0; 30],
        };
        f.lit_lens[..144].fill(8);
        f.lit_lens[144..256].fill(9);
        f.lit_lens[256..280].fill(7);
        f.lit_lens[280..].fill(8);
        gen_codes(&f.lit_lens, &mut f.lit_codes);
        // The fixed distance code has 32 five-bit codes; codes 0..29 are the first 30.
        let mut dc = [0u16; 32];
        gen_codes(&[5u8; 32], &mut dc);
        f.dist_codes.copy_from_slice(&dc[..30]);
        f
    })
}

/// Run-length encodes code lengths into precode symbols (sym, extra value).
pub(crate) fn rle_lengths(lens: &[u8], out: &mut Vec<(u8, u8)>) {
    let mut i = 0;
    while i < lens.len() {
        let v = lens[i];
        let mut run = 1;
        while i + run < lens.len() && lens[i + run] == v {
            run += 1;
        }
        i += run;
        if v == 0 {
            let mut r = run;
            while r >= 11 {
                let k = r.min(138);
                out.push((18, (k - 11) as u8));
                r -= k;
            }
            if r >= 3 {
                out.push((17, (r - 3) as u8));
                r = 0;
            }
            for _ in 0..r {
                out.push((0, 0));
            }
        } else {
            out.push((v, 0));
            let mut r = run - 1;
            while r >= 3 {
                let k = r.min(6);
                out.push((16, (k - 3) as u8));
                r -= k;
            }
            for _ in 0..r {
                out.push((v, 0));
            }
        }
    }
}

const PRE_EXTRA: [u32; 19] = [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 2, 3, 7];

// ------------------------------------------------------------------------------------------
// Block assembly
// ------------------------------------------------------------------------------------------

pub(super) struct BlockWriter<'a> {
    input: &'a [u8],
    pub w: BitWriter,
    syms: Vec<u32>,
    lit_freq: [u32; 286],
    dist_freq: [u32; 30],
    /// Absolute input offset of the current block's first byte, and bytes covered so far.
    block_start: usize,
    covered: usize,
    /// Symbols after which a block ends by itself.
    limit: usize,
}

/// The codes of a block and its size in bits.
pub(super) struct Plan {
    lit_lens: [u8; 286],
    dist_lens: [u8; 30],
    hlit: usize,
    hdist: usize,
    hclen: usize,
    rle: Vec<(u8, u8)>,
    pre_lens: [u8; 19],
    pub dyn_bits: u64,
    pub fix_bits: u64,
}

impl Plan {
    pub fn new(lit_freq: &[u32; 286], dist_freq: &[u32; 30]) -> Plan {
        let mut lit_freq = *lit_freq;
        lit_freq[256] = 1;

        let mut lit_lens = [0u8; 286];
        let mut dist_lens = [0u8; 30];
        build_lengths(&lit_freq, 15, &mut lit_lens);
        build_lengths(dist_freq, 15, &mut dist_lens);
        let hlit = lit_lens.iter().rposition(|&l| l != 0).map_or(0, |p| p + 1).max(257);
        let hdist = dist_lens.iter().rposition(|&l| l != 0).map_or(0, |p| p + 1).max(1);
        let mut all = [0u8; 286 + 30];
        all[..hlit].copy_from_slice(&lit_lens[..hlit]);
        all[hlit..hlit + hdist].copy_from_slice(&dist_lens[..hdist]);
        let mut rle = Vec::with_capacity(hlit + hdist);
        rle_lengths(&all[..hlit + hdist], &mut rle);
        let mut pre_freq = [0u32; 19];
        for &(s, _) in &rle {
            pre_freq[s as usize] += 1;
        }
        let mut pre_lens = [0u8; 19];
        build_lengths(&pre_freq, 7, &mut pre_lens);
        let mut hclen = 19;
        while hclen > 4 && pre_lens[PRECODE_ORDER[hclen - 1]] == 0 {
            hclen -= 1;
        }

        // Exact block sizes in bits.
        let fx = fixed_codes();
        let mut extra: u64 = 0;
        let (mut dyn_bits, mut fix_bits): (u64, u64) = (0, 0);
        for s in 0..286 {
            let f = lit_freq[s] as u64;
            if f != 0 {
                dyn_bits += f * lit_lens[s] as u64;
                fix_bits += f * fx.lit_lens[s] as u64;
                if s >= 257 {
                    extra += f * LEN_EXTRA[s - 257] as u64;
                }
            }
        }
        for s in 0..30 {
            let f = dist_freq[s] as u64;
            dyn_bits += f * dist_lens[s] as u64;
            fix_bits += f * 5;
            extra += f * DIST_EXTRA[s] as u64;
        }
        dyn_bits += 3 + 14 + 3 * hclen as u64 + extra;
        for &(s, _) in &rle {
            dyn_bits += pre_lens[s as usize] as u64 + PRE_EXTRA[s as usize] as u64;
        }
        fix_bits += 3 + extra;
        Plan { lit_lens, dist_lens, hlit, hdist, hclen, rle, pre_lens, dyn_bits, fix_bits }
    }
}

impl<'a> BlockWriter<'a> {
    /// A writer for blocks whose ends are chosen by the caller.
    pub fn for_blocks(input: &'a [u8], start: usize) -> BlockWriter<'a> {
        BlockWriter { input, w: BitWriter { out: Vec::new(), acc: 0, n: 0 }, syms: Vec::new(), lit_freq: [0; 286], dist_freq: [0; 30], block_start: start, covered: 0, limit: usize::MAX }
    }

    #[inline(always)]
    pub fn literal(&mut self, b: u8) {
        self.syms.push(b as u32);
        self.lit_freq[b as usize] += 1;
        self.covered += 1;
        if self.syms.len() >= self.limit {
            self.flush(false);
        }
    }

    #[inline(always)]
    pub fn matched(&mut self, len: usize, dist: usize) {
        let l0 = (len - MIN_MATCH) as u32;
        let d0 = (dist - 1) as u32;
        self.syms.push(MATCH_FLAG | l0 << 16 | d0);
        self.lit_freq[257 + LEN_SYM[l0 as usize] as usize] += 1;
        self.dist_freq[dist_sym(d0)] += 1;
        self.covered += len;
        if self.syms.len() >= self.limit {
            self.flush(false);
        }
    }

    fn emit_symbols(&mut self, lit_codes: &[u16], lit_lens: &[u8], dc: &[u16], dl: &[u8]) {
        let w = &mut self.w;
        for &s in &self.syms {
            if s & MATCH_FLAG == 0 {
                let b = s as usize;
                w.put(lit_codes[b] as u64, lit_lens[b] as u32);
            } else {
                let l0 = (s >> 16) & 0xFF;
                let d0 = s & 0xFFFF;
                let ls = LEN_SYM[l0 as usize] as usize;
                let clen = lit_lens[257 + ls] as u32;
                let lx = (l0 - (LEN_BASE[ls] as u32 - 3)) as u64;
                w.put(lit_codes[257 + ls] as u64 | lx << clen, clen + LEN_EXTRA[ls] as u32);
                let ds = dist_sym(d0);
                let dlen = dl[ds] as u32;
                let dx = (d0 - (DIST_BASE[ds] as u32 - 1)) as u64;
                w.put(dc[ds] as u64 | dx << dlen, dlen + DIST_EXTRA[ds] as u32);
            }
        }
        w.put(lit_codes[256] as u64, lit_lens[256] as u32);
    }

    fn write_stored(&mut self, data: &[u8], last: bool) {
        let mut chunks = data.chunks(65535).peekable();
        if data.is_empty() {
            self.stored_block(&[], last);
            return;
        }
        while let Some(c) = chunks.next() {
            let is_last = last && chunks.peek().is_none();
            self.stored_block(c, is_last);
        }
    }

    fn stored_block(&mut self, c: &[u8], last: bool) {
        self.w.put(last as u64, 3);
        self.w.align();
        let len = c.len() as u16;
        self.w.out.extend_from_slice(&len.to_le_bytes());
        self.w.out.extend_from_slice(&(!len).to_le_bytes());
        self.w.out.extend_from_slice(c);
    }

    pub fn flush(&mut self, last: bool) {
        let Plan { lit_lens, dist_lens, hlit, hdist, hclen, rle, pre_lens, dyn_bits, fix_bits } = Plan::new(&self.lit_freq, &self.dist_freq);
        let fx = fixed_codes();
        let raw_len = self.covered;
        let stored_bits = (raw_len.div_ceil(65535).max(1) as u64) * 40 + 8 * raw_len as u64;

        if stored_bits < dyn_bits.min(fix_bits) {
            let input = self.input;
            let raw = &input[self.block_start..self.block_start + raw_len];
            self.write_stored(raw, last);
        } else if fix_bits <= dyn_bits {
            self.w.put(last as u64 | 1 << 1, 3);
            self.emit_symbols(&fx.lit_codes, &fx.lit_lens, &fx.dist_codes, &fx.dist_lens);
        } else {
            let w = &mut self.w;
            w.put(last as u64 | 2 << 1, 3);
            w.put((hlit - 257) as u64, 5);
            w.put((hdist - 1) as u64, 5);
            w.put((hclen - 4) as u64, 4);
            for &i in &PRECODE_ORDER[..hclen] {
                w.put(pre_lens[i] as u64, 3);
            }
            let mut pre_codes = [0u16; 19];
            gen_codes(&pre_lens, &mut pre_codes);
            for &(s, x) in &rle {
                let s = s as usize;
                w.put(pre_codes[s] as u64, pre_lens[s] as u32);
                if s >= 16 {
                    w.put(x as u64, PRE_EXTRA[s]);
                }
            }
            let mut lit_codes = [0u16; 286];
            let mut dist_codes = [0u16; 30];
            gen_codes(&lit_lens, &mut lit_codes);
            gen_codes(&dist_lens, &mut dist_codes);
            self.emit_symbols(&lit_codes, &lit_lens, &dist_codes, &dist_lens);
        }

        self.block_start += raw_len;
        self.covered = 0;
        self.syms.clear();
        self.lit_freq = [0; 286];
        self.dist_freq = [0; 30];
    }
}

// ------------------------------------------------------------------------------------------
// LZ77 parsing
// ------------------------------------------------------------------------------------------

struct Params {
    lazy: bool,
    /// Maximum hash chain positions examined per search.
    chain: u32,
    /// Stop searching once a match this long is found.
    nice: usize,
    /// Lazy: search with a quarter of the chain when the previous match is at least this long.
    good: usize,
    /// Lazy: do not look for a better match when the previous one is at least this long.
    lazy_limit: usize,
    /// Greedy: insert every position of matches up to this length into the hash (0 = none).
    insert_limit: usize,
    hash_bits: u32,
}

fn params(level: u8) -> Params {
    let p = |lazy, chain, nice, good, lazy_limit, insert_limit, hash_bits| Params {
        lazy,
        chain,
        nice,
        good,
        lazy_limit,
        insert_limit,
        hash_bits,
    };
    match level {
        0 | 1 => p(false, 1, MAX_MATCH, 0, 0, 0, 14),
        2 => p(false, 4, 32, 0, 0, 8, 15),
        3 => p(false, 8, 64, 0, 0, 16, 15),
        4 => p(true, 16, 16, 4, 8, 0, 16),
        5 => p(true, 32, 32, 8, 16, 0, 16),
        6 => p(true, 128, 128, 8, 24, 0, 16),
        7 => p(true, 384, 160, 16, 64, 0, 16),
        8 => p(true, 1024, MAX_MATCH, 32, 128, 0, 16),
        _ => p(true, 4096, MAX_MATCH, 32, MAX_MATCH, 0, 16),
    }
}

#[inline(always)]
fn hash4(d: &[u8], p: usize, shift: u32) -> usize {
    (read_u32(d, p).wrapping_mul(0x9E37_79B1) >> shift) as usize
}

#[inline(always)]
pub(super) fn hash3(d: &[u8], p: usize, shift: u32) -> usize {
    let v = if p + 4 <= d.len() {
        read_u32(d, p) & 0x00FF_FFFF
    } else {
        d[p] as u32 | (d[p + 1] as u32) << 8 | (d[p + 2] as u32) << 16
    };
    (v.wrapping_mul(0x9E37_79B1) >> shift) as usize
}

/// Longest match for `cur` along the hash chain starting at `cand`, longer than `best`.
/// Returns (0, 0) when none is found.
#[inline(always)]
fn longest_match(
    d: &[u8],
    cur: usize,
    mut cand: i32,
    prev: &[i32],
    mut chain: u32,
    nice: usize,
    mut best: usize,
) -> (usize, usize) {
    let max = (d.len() - cur).min(MAX_MATCH);
    if best >= max {
        return (0, 0);
    }
    let lim = cur as i32 - MAX_DIST as i32;
    let mut best_dist = 0;
    while cand >= lim && chain > 0 {
        let c = cand as usize;
        if d[c + best] == d[cur + best] {
            let l = common_len(d, c, cur, max);
            if l > best {
                best = l;
                best_dist = cur - c;
                if l >= nice || l >= max {
                    break;
                }
            }
        }
        let next = prev[c & WMASK];
        if next >= cand {
            break;
        }
        cand = next;
        chain -= 1;
    }
    if best_dist == 0 {
        (0, 0)
    } else {
        (best, best_dist)
    }
}

/// Greedy parsing over a 4-byte hash (levels 1-3).
fn compress_greedy(d: &[u8], bw: &mut BlockWriter, p: &Params) {
    let n = d.len();
    let shift = 32 - p.hash_bits;
    let mut head = vec![NIL; 1 << p.hash_bits];
    let use_chain = p.chain > 1;
    let mut prev = if use_chain { vec![NIL; WSIZE] } else { Vec::new() };
    let mut i = 0;
    let mut misses = 0usize;
    while i + 4 <= n {
        let h = hash4(d, i, shift);
        let cand = head[h];
        head[h] = i as i32;
        let (len, dist) = if use_chain {
            prev[i & WMASK] = cand;
            longest_match(d, i, cand, &prev, p.chain, p.nice, 3)
        } else if cand >= i as i32 - MAX_DIST as i32 && read_u32(d, cand as usize) == read_u32(d, i) {
            let c = cand as usize;
            (4 + common_len(d, c + 4, i + 4, (n - i).min(MAX_MATCH) - 4), i - c)
        } else {
            (0, 0)
        };
        if len >= 4 {
            bw.matched(len, dist);
            let end = i + len;
            if use_chain && len <= p.insert_limit {
                for q in i + 1..end.min(n.saturating_sub(3)) {
                    let h = hash4(d, q, shift);
                    prev[q & WMASK] = head[h];
                    head[h] = q as i32;
                }
            } else if end + 2 <= n {
                // Cheap partial insertion keeps long matches findable.
                let q = end - 2;
                let h = hash4(d, q, shift);
                if use_chain {
                    prev[q & WMASK] = head[h];
                }
                head[h] = q as i32;
            }
            i = end;
            misses = 0;
        } else {
            bw.literal(d[i]);
            i += 1;
            if !use_chain {
                // Skip faster through incompressible data (positions skipped are emitted as
                // literals but not hashed).
                misses += 1;
                let skip = misses >> 6;
                let stop = (i + skip).min(n);
                while i < stop {
                    bw.literal(d[i]);
                    i += 1;
                }
            }
        }
    }
    while i < n {
        bw.literal(d[i]);
        i += 1;
    }
}

/// Lazy-evaluation parsing over a 3-byte hash with chains (levels 4-9).
fn compress_lazy(d: &[u8], bw: &mut BlockWriter, p: &Params) {
    let n = d.len();
    let shift = 32 - p.hash_bits;
    let mut head = vec![NIL; 1 << p.hash_bits];
    let mut prev = vec![NIL; WSIZE];
    let mut i = 0;
    let mut have_prev = false;
    let mut prev_len = 0usize;
    let mut prev_dist = 0usize;
    while i < n {
        let (mut len, mut dist) = (0, 0);
        if i + MIN_MATCH <= n {
            let h = hash3(d, i, shift);
            let cand = head[h];
            head[h] = i as i32;
            prev[i & WMASK] = cand;
            if prev_len < p.lazy_limit {
                let chain = if prev_len >= p.good { p.chain >> 2 } else { p.chain };
                let threshold = prev_len.max(MIN_MATCH - 1);
                (len, dist) = longest_match(d, i, cand, &prev, chain.max(1), p.nice, threshold);
                if len == MIN_MATCH && dist > TOO_FAR {
                    len = 0;
                }
            }
        }
        if have_prev && prev_len >= MIN_MATCH && len <= prev_len {
            bw.matched(prev_len, prev_dist);
            // The match covers i-1 .. i-1+prev_len; i-1 and i are already hashed.
            let stop = i - 1 + prev_len;
            let hash_stop = stop.min(n.saturating_sub(MIN_MATCH - 1));
            // In a long run (short period) the later positions repeat the
            // first ones: only its end is worth finding again.
            let from = if prev_len >= 64 && prev_dist <= 8 { (stop - 16).max(i + 1) } else { i + 1 };
            for q in from..hash_stop {
                let h = hash3(d, q, shift);
                prev[q & WMASK] = head[h];
                head[h] = q as i32;
            }
            i = stop;
            have_prev = false;
            prev_len = 0;
        } else {
            if have_prev {
                bw.literal(d[i - 1]);
            }
            have_prev = true;
            prev_len = len;
            prev_dist = dist;
            i += 1;
        }
    }
    if have_prev {
        bw.literal(d[n - 1]);
    }
}

fn zlib_flg(level: u8) -> u8 {
    // FLEVEL hint (bits 6-7), FCHECK makes (CMF*256 + FLG) a multiple of 31 with CMF = 0x78.
    match level {
        0 | 1 => 0x01,
        2..=5 => 0x5E,
        6 => 0x9C,
        _ => 0xDA,
    }
}

/// Raw DEFLATE encoding of `input` at `level` (0..=9; larger values are treated as 9).
pub fn deflate_raw(input: &[u8], level: u8, out: Vec<u8>) -> Vec<u8> {
    deflate_part(input, level, out, true)
}

/// DEFLATE blocks for one part of a stream. Parts are compressed on their
/// own and simply follow each other: all but the `last` end on a byte
/// boundary (with an empty stored block) and without the final-block mark.
pub fn deflate_part(input: &[u8], level: u8, out: Vec<u8>, last: bool) -> Vec<u8> {
    let level = level.min(9);
    let mut bw = BlockWriter {
        input,
        w: BitWriter { out, acc: 0, n: 0 },
        syms: Vec::with_capacity(if level == 0 { 0 } else { BLOCK_SYMS }),
        lit_freq: [0; 286],
        dist_freq: [0; 30],
        block_start: 0,
        covered: 0,
        limit: BLOCK_SYMS,
    };
    if level == 0 {
        bw.write_stored(input, last);
    } else {
        let p = params(level);
        for chunk in input.chunks(CHUNK) {
            if p.lazy {
                compress_lazy(chunk, &mut bw, &p);
            } else {
                compress_greedy(chunk, &mut bw, &p);
            }
        }
        if last {
            bw.flush(true);
        } else {
            if bw.covered > 0 {
                bw.flush(false);
            }
            bw.stored_block(&[], false);
        }
    }
    bw.w.align();
    bw.w.out
}

/// The two bytes a zlib stream of this level starts with.
pub fn zlib_header(level: u8) -> [u8; 2] {
    [0x78, zlib_flg(level.min(9))]
}

/// zlib (RFC 1950) encoding of `input`, `level` 0..=9.
pub fn zlib_encode(input: &[u8], level: u8) -> Vec<u8> {
    let level = level.min(9);
    let cap = if level == 0 {
        input.len() + input.len() / 65535 * 5 + 16
    } else {
        input.len() / 2 + 1024
    };
    let mut out = Vec::with_capacity(cap);
    out.push(0x78);
    out.push(zlib_flg(level));
    let mut out = deflate_raw(input, level, out);
    out.extend_from_slice(&adler32(input).to_be_bytes());
    out
}

#[cfg(test)]
mod tests {
    use super::super::inflate::{inflate_raw, zlib_decode};
    use super::*;

    fn rng(seed: &mut u64) -> u64 {
        *seed ^= *seed << 13;
        *seed ^= *seed >> 7;
        *seed ^= *seed << 17;
        *seed
    }

    fn samples() -> Vec<Vec<u8>> {
        let mut seed = 42u64;
        let mut v = vec![
            Vec::new(),
            b"a".to_vec(),
            b"ab".to_vec(),
            b"abc".to_vec(),
            b"aaaa".to_vec(),
            vec![0u8; 100_000],
            (0..300_000u32).map(|i| (i % 251) as u8).collect(),
            (0..200_000).map(|_| rng(&mut seed) as u8).collect(),
            (0..200_000).map(|_| b"ab \n"[(rng(&mut seed) % 4) as usize]).collect(),
        ];
        let mut text = Vec::new();
        let words = ["stream", "endobj", "0 obj", "/Type", "/Page", " ", "\n", "BT", "ET", "Tj"];
        while text.len() < 500_000 {
            let w = words[(rng(&mut seed) % words.len() as u64) as usize];
            text.extend_from_slice(w.as_bytes());
            if rng(&mut seed) % 7 == 0 {
                text.extend_from_slice(format!("{}", rng(&mut seed) % 1000).as_bytes());
            }
        }
        v.push(text);
        // Longer than one 64K stored block and with long-distance repeats.
        let mut rep: Vec<u8> = (0..40_000).map(|_| rng(&mut seed) as u8).collect();
        let copy = rep.clone();
        rep.extend_from_slice(&copy);
        rep.extend_from_slice(&copy[..1000]);
        v.push(rep);
        v
    }

    #[test]
    fn round_trip_all_levels() {
        for data in samples() {
            for level in 0..=9u8 {
                let z = zlib_encode(&data, level);
                let (out, e) = zlib_decode(&z, data.len());
                assert_eq!(e, None, "level {level} len {}", data.len());
                assert!(out == data, "level {level} len {} mismatch", data.len());
                let ad = u32::from_be_bytes(z[z.len() - 4..].try_into().unwrap());
                assert_eq!(ad, adler32(&data));
                assert_eq!((0x78u16 << 8 | z[1] as u16) % 31, 0);
            }
        }
    }

    #[test]
    fn ratio_sanity() {
        let data: Vec<u8> = (0..300_000u32).map(|i| (i % 251) as u8).collect();
        assert!(zlib_encode(&data, 1).len() < 5_000);
        assert!(zlib_encode(&data, 6).len() < 2_000);
        // Incompressible data falls back to stored blocks: small, bounded expansion.
        let mut seed = 7u64;
        let rnd: Vec<u8> = (0..100_000).map(|_| rng(&mut seed) as u8).collect();
        for level in [1, 6, 9] {
            assert!(zlib_encode(&rnd, level).len() <= rnd.len() + 64);
        }
    }

    #[test]
    fn length_limited_codes_are_complete() {
        // Fibonacci frequencies force very deep Huffman trees.
        let mut freq = [0u32; 286];
        let (mut a, mut b) = (1u32, 1u32);
        for f in freq.iter_mut().take(30) {
            *f = a;
            let c = a.saturating_add(b);
            a = b;
            b = c;
        }
        for max in [7u32, 15] {
            let mut lens = [0u8; 286];
            build_lengths(&freq, max, &mut lens);
            let kraft: u64 = lens.iter().filter(|&&l| l > 0).map(|&l| 1u64 << (max - l as u32)).sum();
            assert_eq!(kraft, 1 << max);
            assert!(lens.iter().all(|&l| (l as u32) <= max));
        }
        // One used symbol still yields a complete two-symbol code.
        let mut f = [0u32; 30];
        f[5] = 10;
        let mut l = [0u8; 30];
        build_lengths(&f, 15, &mut l);
        assert_eq!(l.iter().filter(|&&x| x == 1).count(), 2);
    }

    #[test]
    fn dist_and_len_symbols() {
        for d in 1..=32768u32 {
            let s = dist_sym(d - 1);
            assert!(DIST_BASE[s] as u32 <= d);
            assert!(d < DIST_BASE[s] as u32 + (1 << DIST_EXTRA[s]));
        }
        for len in 3..=258usize {
            let s = LEN_SYM[len - 3] as usize;
            assert!(LEN_BASE[s] as usize <= len && len < LEN_BASE[s] as usize + (1 << LEN_EXTRA[s]));
        }
        assert_eq!(LEN_SYM[255], 28);
    }

    #[test]
    fn raw_round_trip() {
        let data = b"hello hello hello hello world".repeat(100);
        let raw = deflate_raw(&data, 6, Vec::new());
        assert_eq!(inflate_raw(&raw, 0), (data.clone(), None));
        // In parts, including an empty one.
        for level in 0..=9 {
            let mut out = Vec::new();
            for (r, last) in [(0..1000, false), (1000..1000, false), (1000..1700, false), (1700..data.len(), true)] {
                out = deflate_part(&data[r], level, out, last);
            }
            assert_eq!(inflate_raw(&out, 0), (data.clone(), None), "level {level}");
        }
    }
}
