//! Inflate: decoder for DEFLATE (RFC 1951) data, optionally wrapped in a zlib (RFC 1950) header.
//!
//! Design (performance notes):
//! * 64-bit bit buffer, refilled branch-free eight bytes at a time in the fast loop (the number of
//!   whole bytes that fit is added to the input position; the partially loaded byte is simply
//!   loaded again next time, which is harmless because it holds the same bits).
//! * One-level lookup tables with subtables: an 11-bit primary table for literal/length codes and
//!   an 8-bit one for distances. Each entry carries the code length, the decoded value (literal
//!   byte or length/distance base) and the extra-bit count, so a symbol costs one load.
//! * The fast loop runs while at least 16 input bytes and `FAST_OUT_MARGIN` bytes of output room
//!   remain; after one refill it can decode up to three literals, or a complete length/distance
//!   pair (at most 48 bits), without further checks. Matches are copied in 16/8-byte chunks that
//!   may overshoot into the margin, with special handling for overlapping (short-distance) copies.
//! * Near the end of the input/output buffers a careful one-symbol-at-a-time path takes over,
//!   which validates every bit it consumes so truncated streams yield exactly the decodable prefix.
//!
//! The decoder is tolerant: on corrupt or truncated data it returns everything decoded up to the
//! problem together with an error. It never panics and the zlib Adler-32 trailer is not verified.

use super::FilterError;
use std::sync::OnceLock;

// Decode table entry layout (u32):
//   bits 0..=7   number of bits the entry consumes from the bit buffer
//   bits 8..=11  extra-bit count (length/distance entries) or index width (subtable pointers)
//   bit  12      SUB: pointer to a subtable starting at index `value`
//   bit  13      EOB: end-of-block symbol
//   bit  14      LEN: length base (litlen table) or distance base (distance table) in `value`
//   bit  15      LIT: literal byte (or precode symbol) in `value`
//   bits 16..=31 value
// An entry with none of the flag bits set is invalid (unused code space or a forbidden symbol).
const F_SUB: u32 = 1 << 12;
const F_EOB: u32 = 1 << 13;
const F_LEN: u32 = 1 << 14;
const F_LIT: u32 = 1 << 15;

const LIT_BITS: u32 = 11;
const DIST_BITS: u32 = 8;
const PRE_BITS: u32 = 7;
const LIT_MASK: u64 = (1 << LIT_BITS) - 1;
const DIST_MASK: u64 = (1 << DIST_BITS) - 1;
const PRE_MASK: u64 = (1 << PRE_BITS) - 1;
/// Primary table plus room for one maximal (15 - root bits) subtable per possible symbol.
const LIT_SIZE: usize = (1 << LIT_BITS) + 288 * (1 << (15 - LIT_BITS));
const DIST_SIZE: usize = (1 << DIST_BITS) + 32 * (1 << (15 - DIST_BITS));
const PRE_SIZE: usize = 1 << PRE_BITS;

/// Output room the fast loop needs per iteration: up to 3 literals or 2 literals plus a 258-byte
/// match whose chunked copy may overshoot by up to 15 bytes.
const FAST_OUT_MARGIN: usize = 320;
/// Input bytes the fast loop needs: two unchecked 8-byte refills per iteration.
const FAST_IN_MARGIN: usize = 16;

pub(crate) const LEN_BASE: [u16; 29] = [
    3, 4, 5, 6, 7, 8, 9, 10, 11, 13, 15, 17, 19, 23, 27, 31, 35, 43, 51, 59, 67, 83, 99, 115, 131,
    163, 195, 227, 258,
];
pub(crate) const LEN_EXTRA: [u8; 29] = [
    0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4, 5, 5, 5, 5, 0,
];
pub(crate) const DIST_BASE: [u16; 30] = [
    1, 2, 3, 4, 5, 7, 9, 13, 17, 25, 33, 49, 65, 97, 129, 193, 257, 385, 513, 769, 1025, 1537,
    2049, 3073, 4097, 6145, 8193, 12289, 16385, 24577,
];
pub(crate) const DIST_EXTRA: [u8; 30] = [
    0, 0, 0, 0, 1, 1, 2, 2, 3, 3, 4, 4, 5, 5, 6, 6, 7, 7, 8, 8, 9, 9, 10, 10, 11, 11, 12, 12, 13,
    13,
];
/// Order in which code-length-code lengths are transmitted (RFC 1951 §3.2.7).
pub(crate) const PRECODE_ORDER: [usize; 19] =
    [16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15];

fn err(msg: &str) -> FilterError {
    FilterError(format!("flate: {msg}"))
}

#[inline(always)]
fn low_mask(n: u32) -> u64 {
    (1u64 << n) - 1
}

fn lit_payload(sym: usize) -> u32 {
    if sym < 256 {
        (sym as u32) << 16 | F_LIT
    } else if sym == 256 {
        F_EOB
    } else if sym < 286 {
        let i = sym - 257;
        (LEN_BASE[i] as u32) << 16 | F_LEN | (LEN_EXTRA[i] as u32) << 8
    } else {
        0 // symbols 286/287 take code space but must never occur
    }
}

fn dist_payload(sym: usize) -> u32 {
    if sym < 30 {
        (DIST_BASE[sym] as u32) << 16 | F_LEN | (DIST_EXTRA[sym] as u32) << 8
    } else {
        0 // distance codes 30/31 are invalid
    }
}

fn pre_payload(sym: usize) -> u32 {
    (sym as u32) << 16 | F_LIT
}

/// Builds a canonical-Huffman decoding table for the code lengths `lens` (each 0..=15).
///
/// The first `1 << root` entries form the primary table indexed by the next `root` input bits
/// (LSB-first, i.e. bit-reversed codes); longer codes go to subtables appended after it.
/// Over-subscribed codes are rejected; incomplete codes are accepted and their unused code space
/// decodes to invalid entries (this is more permissive than strictly required, which helps with
/// sloppy encoders, and is still safe because invalid entries are detected when hit).
fn build_table(
    table: &mut [u32],
    root: u32,
    lens: &[u8],
    payload: fn(usize) -> u32,
) -> Result<(), ()> {
    let mut count = [0u16; 16];
    for &l in lens {
        count[(l & 15) as usize] += 1;
    }
    count[0] = 0;
    let mut left: i32 = 1;
    for &c in &count[1..] {
        left = (left << 1) - c as i32;
        if left < 0 {
            return Err(()); // over-subscribed
        }
    }
    // Sort symbols by (length, symbol): canonical code order.
    let mut offs = [0u16; 16];
    for len in 1..15 {
        offs[len + 1] = offs[len] + count[len];
    }
    let mut sorted = [0u16; 288];
    for (sym, &l) in lens.iter().enumerate().take(288) {
        let l = (l & 15) as usize;
        if l != 0 {
            sorted[offs[l] as usize] = sym as u16;
            offs[l] += 1;
        }
    }
    let primary = 1usize << root;
    if table.len() < primary {
        return Err(());
    }
    table[..primary].fill(0);
    let mut remaining = count;
    let mut code: u32 = 0; // canonical code (MSB-first)
    let mut idx = 0usize;
    let mut next_sub = primary;
    let mut cur_prefix = usize::MAX;
    let mut sub_base = 0usize;
    let mut sub_size = 0usize;
    for len in 1..=15u32 {
        for _ in 0..count[len as usize] {
            let sym = sorted[idx] as usize;
            idx += 1;
            let rev = (code.reverse_bits() >> (32 - len)) as usize;
            let pay = payload(sym);
            if len <= root {
                let e = pay | len;
                let mut i = rev;
                while i < primary {
                    table[i] = e;
                    i += 1 << len;
                }
            } else {
                let prefix = rev & (primary - 1);
                if prefix != cur_prefix {
                    // New subtable: make it just large enough for the codes sharing this prefix.
                    let mut sb = len - root;
                    let mut avail: i32 = 1 << sb;
                    loop {
                        avail -= remaining[(root + sb) as usize] as i32;
                        if avail <= 0 || root + sb >= 15 {
                            break;
                        }
                        sb += 1;
                        avail <<= 1;
                    }
                    sub_size = 1usize << sb;
                    sub_base = next_sub;
                    next_sub += sub_size;
                    if next_sub > table.len() {
                        return Err(());
                    }
                    table[sub_base..next_sub].fill(0);
                    table[prefix] = (sub_base as u32) << 16 | F_SUB | sb << 8 | root;
                    cur_prefix = prefix;
                }
                let e = pay | (len - root);
                let mut i = rev >> root;
                while i < sub_size {
                    table[sub_base + i] = e;
                    i += 1 << (len - root);
                }
            }
            remaining[len as usize] -= 1;
            code += 1;
        }
        code <<= 1;
    }
    Ok(())
}

fn boxed_table<const N: usize>() -> Box<[u32; N]> {
    match vec![0u32; N].into_boxed_slice().try_into() {
        Ok(b) => b,
        Err(_) => unreachable!("length is N by construction"),
    }
}

struct Tables {
    lit: Box<[u32; LIT_SIZE]>,
    dist: Box<[u32; DIST_SIZE]>,
}

impl Tables {
    fn new() -> Self {
        Tables { lit: boxed_table(), dist: boxed_table() }
    }
}

fn fixed_tables() -> &'static Tables {
    static FIXED: OnceLock<Tables> = OnceLock::new();
    FIXED.get_or_init(|| {
        let mut t = Tables::new();
        let mut lens = [0u8; 288];
        lens[..144].fill(8);
        lens[144..256].fill(9);
        lens[256..280].fill(7);
        lens[280..].fill(8);
        let ok1 = build_table(&mut t.lit[..], LIT_BITS, &lens, lit_payload).is_ok();
        let ok2 = build_table(&mut t.dist[..], DIST_BITS, &[5u8; 32], dist_payload).is_ok();
        debug_assert!(ok1 && ok2);
        t
    })
}

#[inline(always)]
fn load_u64(d: &[u8], p: usize) -> u64 {
    let mut b = [0u8; 8];
    b.copy_from_slice(&d[p..p + 8]);
    u64::from_le_bytes(b)
}

/// Copies a `len`-byte match from `dist` bytes back. Requires `1 <= dist <= op` and
/// `op + len + 16 <= out.len()`: chunked copies may write up to 15 bytes past the match.
#[inline(always)]
fn copy_match(out: &mut [u8], op: usize, dist: usize, len: usize) {
    let mut s = op - dist;
    let mut d = op;
    let end = op + len;
    if dist >= 16 {
        loop {
            let mut c = [0u8; 16];
            c.copy_from_slice(&out[s..s + 16]);
            out[d..d + 16].copy_from_slice(&c);
            s += 16;
            d += 16;
            if d >= end {
                break;
            }
        }
    } else if dist >= 8 {
        loop {
            let mut c = [0u8; 8];
            c.copy_from_slice(&out[s..s + 8]);
            out[d..d + 8].copy_from_slice(&c);
            s += 8;
            d += 8;
            if d >= end {
                break;
            }
        }
    } else if dist == 1 {
        let b = out[s];
        out[d..end].fill(b);
    } else {
        // Overlapping copy with period `dist` < 8: each 8-byte move contributes `dist` correct
        // bytes (all of them already final), so advance by `dist`.
        loop {
            let mut c = [0u8; 8];
            c.copy_from_slice(&out[s..s + 8]);
            out[d..d + 8].copy_from_slice(&c);
            s += dist;
            d += dist;
            if d >= end {
                break;
            }
        }
    }
}

/// Grows the zero-initialised output region so that at least `min_len` bytes are addressable;
/// fails when that is more than `most`.
#[cold]
fn grow(out: &mut Vec<u8>, min_len: usize, most: usize) -> Result<(), FilterError> {
    if min_len > most {
        return Err(err("too much data"));
    }
    let new_len = out.len().saturating_mul(2).max(min_len).max(4096);
    out.resize(new_len.min(most), 0);
    Ok(())
}

/// How far back a match may reach.
const WINDOW: usize = 1 << 15;

/// Takes pieces of the decoded data in order; false ends the decoding.
type Taker<'a> = &'a mut dyn FnMut(&[u8]) -> bool;

struct Inflater<'a> {
    data: &'a [u8],
    pos: usize,
    /// Bit buffer: the low `bc` bits are unconsumed input. Bits above `bc` are either zero or the
    /// start of `data[pos]` (left over from a wide refill), so they may be read as lookahead.
    bb: u64,
    bc: u32,
    /// Zero-initialised output region; `out[..op]` is the decoded data.
    out: Vec<u8>,
    op: usize,
    /// The most bytes that may come out.
    most: usize,
    /// Takes what is decoded each time `out` is full, but for the bytes that
    /// it already has, `out[..taken]`; then only a window stays in `out`.
    taker: Option<Taker<'a>>,
    taken: usize,
}

impl<'a> Inflater<'a> {
    /// Room for `more` bytes in `out` after the `op` that are there; how many
    /// are there then.
    #[cold]
    fn room(&mut self, out: &mut Vec<u8>, op: usize, more: usize) -> Result<usize, FilterError> {
        let mut op = op;
        if let Some(take) = &mut self.taker {
            if !take(&out[self.taken..op]) {
                return Err(err("stopped"));
            }
            self.taken = op.min(WINDOW);
            out.copy_within(op - self.taken..op, 0);
            op = self.taken;
        }
        if op + more > out.len() {
            grow(out, op + more, self.most)?;
        }
        Ok(op)
    }

    fn refill_slow(&mut self) {
        while self.bc <= 48 {
            match self.data.get(self.pos) {
                Some(&b) => {
                    self.bb |= (b as u64) << self.bc;
                    self.pos += 1;
                    self.bc += 8;
                }
                None => break,
            }
        }
    }

    fn bits(&mut self, n: u32) -> Result<u32, FilterError> {
        if self.bc < n {
            self.refill_slow();
            if self.bc < n {
                return Err(err("unexpected end of data"));
            }
        }
        let v = (self.bb & low_mask(n)) as u32;
        self.bb >>= n;
        self.bc -= n;
        Ok(v)
    }

    fn run(&mut self) -> Result<(), FilterError> {
        let mut dynamic: Option<Tables> = None;
        loop {
            let hdr = self.bits(3)?;
            match hdr >> 1 {
                0 => self.stored()?,
                1 => {
                    let t = fixed_tables();
                    self.codes(&t.lit, &t.dist)?;
                }
                2 => {
                    let t = dynamic.get_or_insert_with(Tables::new);
                    self.read_dynamic(t)?;
                    self.codes(&t.lit, &t.dist)?;
                }
                _ => return Err(err("invalid block type")),
            }
            if hdr & 1 != 0 {
                return Ok(());
            }
        }
    }

    fn stored(&mut self) -> Result<(), FilterError> {
        // Byte-align, then hand the whole bytes still buffered back to the input.
        let drop = self.bc & 7;
        self.bb >>= drop;
        self.bc -= drop;
        self.pos -= (self.bc / 8) as usize;
        self.bb = 0;
        self.bc = 0;
        let d = self.data;
        let p = self.pos;
        if d.len() < p + 4 {
            self.pos = d.len();
            return Err(err("unexpected end of data"));
        }
        let len = u16::from_le_bytes([d[p], d[p + 1]]);
        let nlen = u16::from_le_bytes([d[p + 2], d[p + 3]]);
        if len != !nlen {
            return Err(err("invalid stored block lengths"));
        }
        let p = p + 4;
        let n = (len as usize).min(d.len() - p);
        if self.op + n > self.out.len() {
            let mut out = std::mem::take(&mut self.out);
            let op = self.room(&mut out, self.op, n + FAST_OUT_MARGIN);
            self.out = out;
            self.op = op?;
        }
        self.out[self.op..self.op + n].copy_from_slice(&d[p..p + n]);
        self.op += n;
        self.pos = p + n;
        if n < len as usize {
            return Err(err("unexpected end of data"));
        }
        Ok(())
    }

    /// Careful single-symbol decode for tables without subtables (the precode).
    fn decode_precode(&mut self, table: &[u32; PRE_SIZE]) -> Result<u32, FilterError> {
        self.refill_slow();
        let e = table[(self.bb & PRE_MASK) as usize];
        let n = e & 0xFF;
        if n > self.bc {
            return Err(err("unexpected end of data"));
        }
        if e & F_LIT == 0 {
            return Err(err("invalid code lengths code"));
        }
        self.bb >>= n;
        self.bc -= n;
        Ok(e >> 16)
    }

    fn read_dynamic(&mut self, t: &mut Tables) -> Result<(), FilterError> {
        let hlit = self.bits(5)? as usize + 257;
        let hdist = self.bits(5)? as usize + 1;
        let hclen = self.bits(4)? as usize + 4;
        let mut pre_lens = [0u8; 19];
        for &i in &PRECODE_ORDER[..hclen] {
            pre_lens[i] = self.bits(3)? as u8;
        }
        let mut pre = [0u32; PRE_SIZE];
        build_table(&mut pre, PRE_BITS, &pre_lens, pre_payload)
            .map_err(|_| err("invalid code lengths set"))?;
        let n = hlit + hdist;
        let mut lens = [0u8; 288 + 32];
        let mut i = 0;
        while i < n {
            let sym = self.decode_precode(&pre)?;
            let (val, rep) = match sym {
                0..=15 => (sym as u8, 1),
                16 => {
                    if i == 0 {
                        return Err(err("repeat with no previous length"));
                    }
                    (lens[i - 1], 3 + self.bits(2)? as usize)
                }
                17 => (0, 3 + self.bits(3)? as usize),
                _ => (0, 11 + self.bits(7)? as usize),
            };
            if i + rep > n {
                return Err(err("too many code lengths"));
            }
            lens[i..i + rep].fill(val);
            i += rep;
        }
        if lens[256] == 0 {
            return Err(err("missing end-of-block code"));
        }
        build_table(&mut t.lit[..], LIT_BITS, &lens[..hlit], lit_payload)
            .map_err(|_| err("invalid literal/length code lengths"))?;
        build_table(&mut t.dist[..], DIST_BITS, &lens[hlit..n], dist_payload)
            .map_err(|_| err("invalid distance code lengths"))?;
        Ok(())
    }

    /// Decodes the Huffman-coded data of one block, up to and including its end-of-block code.
    fn codes(
        &mut self,
        lt: &[u32; LIT_SIZE],
        dt: &[u32; DIST_SIZE],
    ) -> Result<(), FilterError> {
        let data = self.data;
        let mut pos = self.pos;
        let mut bb = self.bb;
        let mut bc = self.bc;
        let mut op = self.op;
        let mut out = std::mem::take(&mut self.out);

        // Branch-free refill to 56..=63 valid bits; requires `pos + 8 <= data.len()`, `bc <= 63`.
        macro_rules! refill_fast {
            () => {
                bb |= load_u64(data, pos) << bc;
                pos += ((63 - bc) >> 3) as usize;
                bc |= 56;
            };
        }
        macro_rules! refill_slow {
            () => {
                while bc <= 48 && pos < data.len() {
                    bb |= (data[pos] as u64) << bc;
                    pos += 1;
                    bc += 8;
                }
            };
        }
        macro_rules! consume {
            ($n:expr) => {{
                let n: u32 = $n;
                bb >>= n;
                bc -= n;
            }};
        }

        let result = 'outer: loop {
            // ------------------------------- fast path -------------------------------
            if pos + FAST_IN_MARGIN <= data.len() {
                if op + FAST_OUT_MARGIN > out.len() {
                    match self.room(&mut out, op, FAST_OUT_MARGIN) {
                        Ok(n) => op = n,
                        Err(e) => break Err(e),
                    }
                }
                let in_end = data.len() - FAST_IN_MARGIN;
                let out_end = out.len() - FAST_OUT_MARGIN;
                'fast: while pos <= in_end && op <= out_end {
                    refill_fast!(); // bc >= 56
                    let mut e = lt[(bb & LIT_MASK) as usize];
                    if e & F_LIT != 0 {
                        // Up to three primary-table literals (<= 11 bits each) per refill.
                        consume!(e & 0xFF);
                        out[op] = (e >> 16) as u8;
                        op += 1;
                        e = lt[(bb & LIT_MASK) as usize];
                        if e & F_LIT != 0 {
                            consume!(e & 0xFF);
                            out[op] = (e >> 16) as u8;
                            op += 1;
                            e = lt[(bb & LIT_MASK) as usize];
                            if e & F_LIT != 0 {
                                consume!(e & 0xFF);
                                out[op] = (e >> 16) as u8;
                                op += 1;
                                continue 'fast;
                            }
                        }
                        // `e` was looked up with >= 34 valid bits, so it stays valid; top up
                        // the buffer for a full length/distance pair (<= 48 bits).
                        refill_fast!();
                    }
                    if e & F_SUB != 0 {
                        consume!(LIT_BITS);
                        e = lt[(e >> 16) as usize + (bb & low_mask((e >> 8) & 0xF)) as usize];
                        if e & F_LIT != 0 {
                            consume!(e & 0xFF);
                            out[op] = (e >> 16) as u8;
                            op += 1;
                            continue 'fast;
                        }
                    }
                    if e & F_LEN == 0 {
                        if e & F_EOB != 0 {
                            consume!(e & 0xFF);
                            break 'outer Ok(());
                        }
                        break 'outer Err(err("invalid literal/length code"));
                    }
                    consume!(e & 0xFF);
                    let extra = (e >> 8) & 0xF;
                    let length = (e >> 16) as usize + (bb & low_mask(extra)) as usize;
                    consume!(extra);

                    let mut d = dt[(bb & DIST_MASK) as usize];
                    if d & F_SUB != 0 {
                        consume!(DIST_BITS);
                        d = dt[(d >> 16) as usize + (bb & low_mask((d >> 8) & 0xF)) as usize];
                    }
                    if d & F_LEN == 0 {
                        break 'outer Err(err("invalid distance code"));
                    }
                    consume!(d & 0xFF);
                    let dextra = (d >> 8) & 0xF;
                    let dist = (d >> 16) as usize + (bb & low_mask(dextra)) as usize;
                    consume!(dextra);
                    if dist > op {
                        break 'outer Err(err("invalid distance too far back"));
                    }
                    copy_match(&mut out, op, dist, length);
                    op += length;
                }
                if pos <= in_end {
                    continue 'outer; // stopped for output room only: grow and resume
                }
            }

            // ------------------- careful path: one symbol at a time -------------------
            refill_slow!();
            let mut e = lt[(bb & LIT_MASK) as usize];
            let mut used = e & 0xFF;
            if e & F_SUB != 0 {
                let s = lt[(e >> 16) as usize + ((bb >> LIT_BITS) & low_mask((e >> 8) & 0xF)) as usize];
                used = LIT_BITS + (s & 0xFF);
                e = s;
            }
            if e & (F_LIT | F_LEN | F_EOB) == 0 {
                break if pos >= data.len() && bc < 15 {
                    Err(err("unexpected end of data"))
                } else {
                    Err(err("invalid literal/length code"))
                };
            }
            if used > bc {
                break Err(err("unexpected end of data"));
            }
            consume!(used);
            if e & F_LIT != 0 {
                if op >= out.len() {
                    match self.room(&mut out, op, FAST_OUT_MARGIN) {
                        Ok(n) => op = n,
                        Err(e) => break Err(e),
                    }
                }
                out[op] = (e >> 16) as u8;
                op += 1;
                continue;
            }
            if e & F_EOB != 0 {
                break Ok(());
            }
            let extra = (e >> 8) & 0xF;
            refill_slow!();
            if extra > bc {
                break Err(err("unexpected end of data"));
            }
            let length = (e >> 16) as usize + (bb & low_mask(extra)) as usize;
            consume!(extra);

            refill_slow!();
            let mut d = dt[(bb & DIST_MASK) as usize];
            let mut used = d & 0xFF;
            if d & F_SUB != 0 {
                let s =
                    dt[(d >> 16) as usize + ((bb >> DIST_BITS) & low_mask((d >> 8) & 0xF)) as usize];
                used = DIST_BITS + (s & 0xFF);
                d = s;
            }
            if d & F_LEN == 0 {
                break if pos >= data.len() && bc < 15 {
                    Err(err("unexpected end of data"))
                } else {
                    Err(err("invalid distance code"))
                };
            }
            if used > bc {
                break Err(err("unexpected end of data"));
            }
            consume!(used);
            let dextra = (d >> 8) & 0xF;
            refill_slow!();
            if dextra > bc {
                break Err(err("unexpected end of data"));
            }
            let dist = (d >> 16) as usize + (bb & low_mask(dextra)) as usize;
            consume!(dextra);
            if dist > op {
                break Err(err("invalid distance too far back"));
            }
            if op + length + FAST_OUT_MARGIN > out.len() {
                match self.room(&mut out, op, length + FAST_OUT_MARGIN) {
                    Ok(n) => op = n,
                    Err(e) => break Err(e),
                }
            }
            copy_match(&mut out, op, dist, length);
            op += length;
        };

        self.pos = pos;
        self.bb = bb;
        self.bc = bc;
        self.op = op;
        self.out = out;
        result
    }
}

fn initial_capacity(in_len: usize, size_hint: usize) -> usize {
    // Never trust the hint beyond what the input could possibly expand to (deflate's maximum
    // ratio is ~1032:1), so a bogus /Length or /DL cannot trigger a huge allocation.
    let max_possible = in_len.saturating_mul(1032).saturating_add(1024);
    let guess = if size_hint > 0 { size_hint } else { in_len.saturating_mul(4) };
    guess.min(max_possible).saturating_add(FAST_OUT_MARGIN)
}

/// Decodes raw DEFLATE data (no zlib header). Returns the decoded bytes and, if the stream was
/// corrupt or truncated, the error that stopped decoding (the bytes before it are still returned).
pub fn inflate_raw(data: &[u8], size_hint: usize) -> (Vec<u8>, Option<FilterError>) {
    inflate(data, size_hint, usize::MAX)
}

/// The same, ending with an error when more than about `most` bytes come out.
pub fn inflate_most(data: &[u8], most: usize) -> (Vec<u8>, Option<FilterError>) {
    inflate(data, 0, most.saturating_add(FAST_OUT_MARGIN))
}

/// Zlib or raw DEFLATE data in the same way.
pub fn zlib_most(input: &[u8], most: usize) -> (Vec<u8>, Option<FilterError>) {
    inflate_most(&input[zlib_header_len(input).unwrap_or(0).min(input.len())..], most)
}

/// Where the DEFLATE data of a gzip file starts (RFC 1952).
pub fn gzip_start(d: &[u8]) -> Option<usize> {
    if d.get(..3)? != [0x1F, 0x8B, 8] {
        return None;
    }
    let flags = *d.get(3)?;
    let mut at = 10;
    if flags & 4 != 0 {
        at += 2 + u16::from_le_bytes([*d.get(at)?, *d.get(at + 1)?]) as usize;
    }
    // A name and a remark, each ending in a zero.
    for bit in [8, 16] {
        if flags & bit != 0 {
            at += d.get(at..)?.iter().position(|b| *b == 0)? + 1;
        }
    }
    if flags & 2 != 0 {
        at += 2;
    }
    (at <= d.len()).then_some(at)
}

fn inflate(data: &[u8], size_hint: usize, most: usize) -> (Vec<u8>, Option<FilterError>) {
    let mut st = Inflater {
        data,
        pos: 0,
        bb: 0,
        bc: 0,
        out: vec![0u8; initial_capacity(data.len(), size_hint).min(most)],
        op: 0,
        most,
        taker: None,
        taken: 0,
    };
    let res = st.run();
    let mut out = st.out;
    out.truncate(st.op);
    if out.capacity() - out.len() > out.len() / 4 + 65536 {
        out.shrink_to_fit();
    }
    (out, res.err())
}

/// Zlib or raw DEFLATE data given to `take` in pieces of about a megabyte
/// at most, without holding all of it; decoding ends where `take` says
/// false or the data is corrupt.
pub fn zlib_pieces(input: &[u8], take: &mut dyn FnMut(&[u8]) -> bool) {
    let data = &input[zlib_header_len(input).unwrap_or(0).min(input.len())..];
    let mut going = true;
    let mut taker = |d: &[u8]| {
        going = take(d);
        going
    };
    let out = vec![0u8; 1 << 20];
    let mut st = Inflater { data, pos: 0, bb: 0, bc: 0, out, op: 0, most: usize::MAX, taker: Some(&mut taker), taken: 0 };
    // What was decoded before an error counts.
    let _ = st.run();
    let (out, from, to) = (st.out, st.taken, st.op);
    if going && from < to {
        take(&out[from..to]);
    }
}

/// Length of a plausible zlib header at the start of `d` (2, or 6 with a preset dictionary id).
fn zlib_header_len(d: &[u8]) -> Option<usize> {
    if d.len() < 2 {
        return None;
    }
    let (cmf, flg) = (d[0], d[1]);
    if cmf & 0x0F != 8 || cmf >> 4 > 7 || (((cmf as u16) << 8) | flg as u16) % 31 != 0 {
        return None;
    }
    Some(if flg & 0x20 != 0 { 6 } else { 2 })
}

/// Decodes a zlib stream; also accepts raw DEFLATE data (missing or bogus zlib header).
/// The Adler-32 trailer is ignored.
pub fn zlib_decode(input: &[u8], size_hint: usize) -> (Vec<u8>, Option<FilterError>) {
    let Some(skip) = zlib_header_len(input) else {
        return inflate_raw(input, size_hint);
    };
    let (out, e) = inflate_raw(input.get(skip..).unwrap_or(&[]), size_hint);
    if e.is_none() {
        return (out, None);
    }
    // The header may have been a coincidence: see whether the data decodes better as raw deflate.
    let (raw, raw_e) = inflate_raw(input, size_hint);
    if raw_e.is_none() || raw.len() > out.len() {
        (raw, raw_e)
    } else {
        (out, e)
    }
}

/// Decodes a zlib stream that other data may follow: the bytes, how many of
/// the input belong to it, and whether its end was reached.
pub fn zlib_decode_used(input: &[u8]) -> (Vec<u8>, usize, bool) {
    let skip = zlib_header_len(input).unwrap_or(0).min(input.len());
    let d = &input[skip..];
    let mut st = Inflater { data: d, pos: 0, bb: 0, bc: 0, out: vec![0u8; initial_capacity(d.len(), 0)], op: 0, most: usize::MAX, taker: None, taken: 0 };
    let res = st.run();
    let mut out = st.out;
    out.truncate(st.op);
    if res.is_err() {
        return (out, input.len(), false);
    }
    // Whole bytes that were read ahead go back; the checksum comes last.
    let used = skip + st.pos.min(d.len()) - (st.bc as usize / 8).min(st.pos.min(d.len()));
    (out, (used + if skip > 0 { 4 } else { 0 }).min(input.len()), true)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rng(seed: &mut u64) -> u64 {
        *seed ^= *seed << 13;
        *seed ^= *seed >> 7;
        *seed ^= *seed << 17;
        *seed
    }

    #[test]
    fn data_in_pieces() {
        let mut seed = 77;
        // Words, noise that is stored as it is, and matches far back.
        let noise: Vec<u8> = (0..200_000).map(|_| rng(&mut seed) as u8).collect();
        let mut data = Vec::new();
        while data.len() < 3 << 20 {
            let from = rng(&mut seed) as usize % (noise.len() - 40_000);
            data.extend_from_slice(&noise[from..from + 32_000]);
            data.extend_from_within(data.len() - 32_000..);
            data.extend(std::iter::repeat_n(rng(&mut seed) as u8, 5000));
        }
        let packed = crate::filter::deflate::zlib_encode(&data, 6);
        let mut out = Vec::new();
        zlib_pieces(&packed, &mut |d| {
            assert!(d.len() <= 1 << 20);
            out.extend_from_slice(d);
            true
        });
        assert!(out == data);
        // As much as there is of a file that was cut.
        out.clear();
        zlib_pieces(&packed[..packed.len() / 2], &mut |d| {
            out.extend_from_slice(d);
            true
        });
        assert!(out == zlib_decode(&packed[..packed.len() / 2], 0).0);
        let mut calls = 0;
        zlib_pieces(&packed, &mut |_| {
            calls += 1;
            false
        });
        assert_eq!(calls, 1);
    }

    #[test]
    fn known_streams() {
        // zlib.compress(b"") and zlib.compress(b"hello")
        let (o, e) = zlib_decode(&[0x78, 0x9C, 0x03, 0x00, 0x00, 0x00, 0x00, 0x01], 0);
        assert!(e.is_none() && o.is_empty());
        let hello = [
            0x78, 0x9C, 0xCB, 0x48, 0xCD, 0xC9, 0xC9, 0x07, 0x00, 0x06, 0x2C, 0x02, 0x15,
        ];
        let (o, e) = zlib_decode(&hello, 0);
        assert_eq!(e, None);
        assert_eq!(o, b"hello");
        // Raw deflate (no header) and a bogus header are tolerated.
        let (o, e) = zlib_decode(&hello[2..], 0);
        assert_eq!((o.as_slice(), e), (&b"hello"[..], None));
        // Bad adler32 is ignored.
        let mut bad = hello;
        bad[12] ^= 0xFF;
        assert_eq!(zlib_decode(&bad, 0), (b"hello".to_vec(), None));
        // Stored block.
        let stored = [0x01, 0x03, 0x00, 0xFC, 0xFF, b'a', b'b', b'c'];
        assert_eq!(inflate_raw(&stored, 0), (b"abc".to_vec(), None));
    }

    #[test]
    fn truncation_returns_prefix() {
        let hello = [0x78, 0x9C, 0xCB, 0x48, 0xCD, 0xC9, 0xC9, 0x07, 0x00];
        for cut in 0..hello.len() {
            let (o, _) = zlib_decode(&hello[..cut], 0);
            assert!(b"hello".starts_with(&o), "cut {cut}: {o:?}");
        }
        let stored = [0x01, 0x03, 0x00, 0xFC, 0xFF, b'a', b'b'];
        let (o, e) = inflate_raw(&stored, 0);
        assert_eq!(o, b"ab");
        assert!(e.is_some());
    }

    #[test]
    fn garbage_never_panics() {
        let mut seed = 0x9E37_79B9_7F4A_7C15u64;
        for round in 0..3000 {
            let len = (rng(&mut seed) % 600) as usize;
            let mut buf: Vec<u8> = (0..len).map(|_| rng(&mut seed) as u8).collect();
            if round % 3 == 0 && len > 2 {
                buf[0] = 0x78;
                buf[1] = 0x9C;
            }
            if round % 5 == 0 && len > 3 {
                buf[2] = (buf[2] & !7) | 0b101; // final dynamic block
            }
            let _ = zlib_decode(&buf, (rng(&mut seed) % 5000) as usize);
            let _ = inflate_raw(&buf, 0);
        }
    }

    #[test]
    fn incomplete_and_oversubscribed_codes() {
        let mut t = vec![0u32; LIT_SIZE];
        // Over-subscribed: three 1-bit codes.
        assert!(build_table(&mut t, LIT_BITS, &[1, 1, 1], lit_payload).is_err());
        // Single 1-bit code: incomplete, accepted.
        assert!(build_table(&mut t, LIT_BITS, &[1], lit_payload).is_ok());
        // All 15-bit codes (worst case subtable usage).
        assert!(build_table(&mut t, LIT_BITS, &[15u8; 288], lit_payload).is_ok());
        let mut d = vec![0u32; DIST_SIZE];
        assert!(build_table(&mut d, DIST_BITS, &[15u8; 32], dist_payload).is_ok());
    }
}
