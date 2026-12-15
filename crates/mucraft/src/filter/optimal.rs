//! The smallest deflate streams: of all ways to write the data with the
//! matches found, the one that the codes make cheapest, with the codes
//! made from the way found before, and so on until it gets no smaller.
//! Blocks end where the statistics change. Parts are done by all cores;
//! matches reach back into the parts before them.

use super::checksum::{adler32, adler32_combine};
use super::deflate::{common_len, dist_sym, hash3, BitWriter, BlockWriter, Plan, LEN_SYM, MAX_DIST, MAX_MATCH, MIN_MATCH, NIL, WMASK, WSIZE};
use super::inflate::{DIST_EXTRA, LEN_EXTRA};
use crate::codec::par_map;

const PART: usize = 1 << 19;
/// Candidates looked at for each position.
const CHAIN: usize = 128;
/// Another try is made while the last one took off this share.
const GAIN: u64 = 2000;
/// Matches this long are taken as they are.
const LONG: usize = 128;
/// Symbols in the pieces that blocks are put together from.
const PIECE: usize = 1024;

/// The matches at each position: longer ones farther away.
struct Matches {
    at: Vec<u32>,
    list: Vec<(u16, u16)>,
}

fn find(d: &[u8], start: usize, end: usize) -> Matches {
    const BITS: u32 = 16;
    let mut head = vec![NIL; 1 << BITS];
    let mut prev = vec![NIL; WSIZE];
    let base = start.saturating_sub(MAX_DIST);
    let mut m = Matches { at: Vec::with_capacity(end - start + 1), list: Vec::with_capacity(2 * (end - start)) };
    let mut run: Option<(usize, usize)> = None;
    for p in base..end {
        let mut cand = NIL;
        if p + MIN_MATCH <= end {
            let h = hash3(d, p, 32 - BITS);
            cand = head[h];
            head[h] = p as i32;
            prev[p & WMASK] = cand;
        }
        if p < start {
            continue;
        }
        m.at.push(m.list.len() as u32);
        let max = (end - p).min(MAX_MATCH);
        if max < MIN_MATCH {
            continue;
        }
        // Within a long match the same distance goes on being good.
        if let Some((len, dist)) = run {
            if len > LONG {
                let mut l = (len - 1).min(max);
                while l < max && d[p + l - dist] == d[p + l] {
                    l += 1;
                }
                if l > LONG {
                    m.list.push((l as u16, (dist - 1) as u16));
                    run = Some((l, dist));
                    continue;
                }
            }
            run = None;
        }
        let lim = p as i32 - MAX_DIST as i32;
        let mut best = MIN_MATCH - 1;
        let mut chain = CHAIN;
        while cand >= lim && chain > 0 {
            let c = cand as usize;
            if d[c + best] == d[p + best] {
                let l = common_len(d, c, p, max);
                if l > best {
                    best = l;
                    m.list.push((l as u16, (p - c - 1) as u16));
                    if l >= max || l > LONG {
                        run = Some((l, p - c));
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
    }
    m.at.push(m.list.len() as u32);
    m
}

/// What symbols cost, in 64ths of a bit.
struct Costs {
    lit: [u32; 256],
    len: [u32; MAX_MATCH + 1],
    dist: [u32; 30],
}

fn fixed(bits: f32) -> u32 {
    (bits * 64.0).round() as u32
}

impl Costs {
    fn new(lit: &[u32; 286], dist: &[u32; 30]) -> Costs {
        let bits = |f: &[u32]| -> Vec<f32> {
            let total = f.iter().sum::<u32>().max(1) as f32;
            f.iter().map(|&n| (total.log2() - (n.max(1) as f32).log2() + if n == 0 { 1.0 } else { 0.0 }).clamp(0.3, 15.0)).collect()
        };
        let (l, d) = (bits(lit), bits(dist));
        Costs {
            lit: std::array::from_fn(|i| fixed(l[i])),
            len: std::array::from_fn(|n| if n < MIN_MATCH { 0 } else { let s = LEN_SYM[n - MIN_MATCH] as usize; fixed(l[257 + s] + LEN_EXTRA[s] as f32) }),
            dist: std::array::from_fn(|i| fixed(d[i] + DIST_EXTRA[i] as f32)),
        }
    }

    /// Before anything is known: as most data has it.
    fn usual() -> Costs {
        Costs {
            lit: [525; 256],
            len: std::array::from_fn(|n| if n < MIN_MATCH { 0 } else { let s = LEN_SYM[n - MIN_MATCH] as usize; fixed(5.0 + s as f32 / 8.0 + LEN_EXTRA[s] as f32) }),
            dist: std::array::from_fn(|i| fixed(5.0 + DIST_EXTRA[i] as f32)),
        }
    }
}

/// A literal (length 1) or a match with its distance less one.
type Step = (u16, u16);

/// The cheapest way through `from..to` (counted from the part's start).
fn cheapest(d: &[u8], m: &Matches, from: usize, to: usize, c: &Costs, cost: &mut Vec<u32>, step: &mut Vec<Step>) -> Vec<Step> {
    let n = to - from;
    cost.clear();
    cost.resize(n + 1, 0);
    step.clear();
    step.resize(n, (1, 0));
    for i in (0..n).rev() {
        let p = from + i;
        let mut best = c.lit[d[p] as usize] + cost[i + 1];
        let mut how = (1u16, 0u16);
        let mut k = MIN_MATCH;
        let list = &m.list[m.at[p] as usize..m.at[p + 1] as usize];
        // Long ones are taken whole.
        if let Some(&(len, dist)) = list.last().filter(|l| l.0 as usize > LONG) {
            let len = (len as usize).min(n - i);
            if len >= MIN_MATCH {
                cost[i] = c.dist[dist_sym(dist as u32)] + c.len[len] + cost[i + len];
                step[i] = (len as u16, dist);
                continue;
            }
        }
        for &(len, dist) in list {
            let len = (len as usize).min(n - i);
            let dc = c.dist[dist_sym(dist as u32)];
            while k <= len {
                let v = dc + c.len[k] + cost[i + k];
                if v < best {
                    (best, how) = (v, (k as u16, dist));
                }
                // Long ones of the same code cost the same: only the
                // longest of each is worth a look.
                k += 1;
                if k > 34 {
                    while k < len && LEN_SYM[k - MIN_MATCH] == LEN_SYM[k + 1 - MIN_MATCH] {
                        k += 1;
                    }
                }
            }
        }
        cost[i] = best;
        step[i] = how;
    }
    let mut out = Vec::with_capacity(n / 4 + 16);
    let mut i = 0;
    while i < n {
        out.push(step[i]);
        i += step[i].0 as usize;
    }
    out
}

#[derive(Clone)]
struct Counts {
    lit: [u32; 286],
    dist: [u32; 30],
}

impl Counts {
    fn new() -> Counts {
        Counts { lit: [0; 286], dist: [0; 30] }
    }

    fn of(d: &[u8], mut p: usize, steps: &[Step]) -> Counts {
        let mut c = Counts::new();
        for &(len, dist) in steps {
            if len == 1 {
                c.lit[d[p] as usize] += 1;
            } else {
                c.lit[257 + LEN_SYM[len as usize - MIN_MATCH] as usize] += 1;
                c.dist[dist_sym(dist as u32)] += 1;
            }
            p += len as usize;
        }
        c
    }

    fn with(&self, o: &Counts) -> Counts {
        Counts { lit: std::array::from_fn(|i| self.lit[i] + o.lit[i]), dist: std::array::from_fn(|i| self.dist[i] + o.dist[i]) }
    }

    /// About how many bits a block with these takes, codes included.
    fn bits(&self) -> f32 {
        let part = |f: &[u32]| {
            let (mut sum, mut bits, mut used) = (0u32, 0f32, 0);
            for &n in f.iter().filter(|n| **n > 0) {
                sum += n;
                used += 1;
                bits -= n as f32 * (n as f32).log2();
            }
            bits + if sum > 0 { sum as f32 * (sum as f32).log2() } else { 0.0 } + 4.5 * used as f32
        };
        part(&self.lit) + part(&self.dist) + 90.0
    }
}

/// Puts the pieces together to blocks: neighbours that are smaller as one.
/// Returns where each block ends, in pieces.
fn blocks(pieces: Vec<Counts>) -> Vec<usize> {
    let mut v: Vec<(Counts, f32, usize)> = pieces.into_iter().enumerate().map(|(i, c)| (c.clone(), c.bits(), i + 1)).collect();
    let gain = |a: &(Counts, f32, usize), b: &(Counts, f32, usize)| a.1 + b.1 - a.0.with(&b.0).bits();
    let mut g: Vec<f32> = v.windows(2).map(|w| gain(&w[0], &w[1])).collect();
    while let Some((i, best)) = g.iter().copied().enumerate().max_by(|a, b| a.1.total_cmp(&b.1)) {
        if best < 0.0 {
            break;
        }
        let b = v.remove(i + 1);
        let c = v[i].0.with(&b.0);
        v[i] = (c.clone(), c.bits(), b.2);
        g.remove(i);
        if i > 0 {
            g[i - 1] = gain(&v[i - 1], &v[i]);
        }
        if i < g.len() {
            g[i] = gain(&v[i], &v[i + 1]);
        }
    }
    v.into_iter().map(|b| b.2).collect()
}

/// Compresses `start..end`; the bits are not brought to a whole byte.
fn part(all: &[u8], start: usize, end: usize) -> BitWriter {
    let last = end == all.len();
    let m = find(all, start, end);
    let d = &all[start..end];
    let (mut cost, mut step) = (Vec::new(), Vec::new());
    let mut steps = cheapest(d, &m, 0, d.len(), &Costs::usual(), &mut cost, &mut step);
    let first = Counts::of(d, 0, &steps);
    steps = cheapest(d, &m, 0, d.len(), &Costs::new(&first.lit, &first.dist), &mut cost, &mut step);
    let mut at = 0;
    let mut ends = Vec::new();
    let pieces: Vec<Counts> = steps
        .chunks(PIECE)
        .map(|s| {
            let c = Counts::of(d, at, s);
            at += s.iter().map(|s| s.0 as usize).sum::<usize>();
            ends.push(at);
            c
        })
        .collect();
    let mut w = BlockWriter::for_blocks(all, start);
    let (mut from, mut piece) = (0, 0);
    let list = blocks(pieces);
    let count = list.len();
    for (i, b) in list.into_iter().enumerate() {
        let to = ends[b - 1];
        let mut way = steps[piece * PIECE..(b * PIECE).min(steps.len())].to_vec();
        let mut best: Option<(u64, Vec<Step>)> = None;
        for _ in 0..12 {
            let c = Counts::of(d, from, &way);
            let plan = Plan::new(&c.lit, &c.dist);
            let bits = plan.dyn_bits.min(plan.fix_bits);
            let better = best.as_ref().is_none_or(|b| bits < b.0);
            let little = best.as_ref().is_some_and(|b| bits + b.0 / GAIN >= b.0);
            if better {
                best = Some((bits, way));
            }
            if little {
                break;
            }
            way = cheapest(d, &m, from, to, &Costs::new(&c.lit, &c.dist), &mut cost, &mut step);
        }
        let mut p = from;
        for (len, dist) in best.map(|b| b.1).unwrap_or_default() {
            if len == 1 { w.literal(d[p]) } else { w.matched(len as usize, dist as usize + 1) }
            p += len as usize;
        }
        w.flush(last && i + 1 == count);
        (from, piece) = (to, b);
    }
    w.w
}

/// The smallest zlib stream for the data that is found in fair time.
pub fn zlib_smallest(d: &[u8]) -> Vec<u8> {
    let parts: Vec<(usize, usize)> = (0..d.len()).step_by(PART).map(|s| (s, (s + PART).min(d.len()))).collect();
    let made = par_map(&parts, |&(a, b)| (part(d, a, b), adler32(&d[a..b]), b - a));
    let mut w = BitWriter { out: vec![0x78, 0xDA], acc: 0, n: 0 };
    let mut sum = 1;
    for (p, s, n) in made {
        // Bits follow bits, wherever the part before ended.
        if w.n == 0 {
            w.out.extend_from_slice(&p.out);
        } else {
            for c in p.out.chunks(4) {
                w.put(c.iter().rev().fold(0, |v, b| v << 8 | *b as u64), 8 * c.len() as u32);
            }
        }
        if p.n > 0 {
            w.put(p.acc, p.n);
        }
        sum = adler32_combine(sum, s, n);
    }
    if d.is_empty() {
        // An empty block.
        w.put(0b011, 3);
        w.put(0, 7);
    }
    w.align();
    w.out.extend_from_slice(&sum.to_be_bytes());
    w.out
}

#[cfg(test)]
mod tests {
    use super::super::inflate::zlib_decode;
    use super::super::deflate::zlib_encode;
    use super::*;

    #[test]
    fn small_and_right() {
        let mut seed = 7u64;
        let mut next = || {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            (seed >> 33) as u32
        };
        let words: Vec<String> = (0..400).map(|_| (0..2 + next() % 8).map(|_| (b'a' + (next() % 26) as u8) as char).collect()).collect();
        let text: String = (0..250_000).map(|_| words[(next() % 400 * (next() % 400) / 400) as usize].clone() + " ").collect();
        let noise: Vec<u8> = (0..70_000).map(|_| next() as u8).collect();
        for d in [&b""[..], b"a", b"abcabcabcabcabc", &[0; 100_000], text.as_bytes(), &noise, &[&noise[..], text.as_bytes(), &[7; 70_000]].concat()] {
            let z = zlib_smallest(d);
            let (back, err) = zlib_decode(&z, d.len());
            assert!(err.is_none() && back == d, "{}", d.len());
            let usual = zlib_encode(d, 9);
            assert!(z.len() <= usual.len() + 8, "{} {} {}", d.len(), z.len(), usual.len());
        }
    }
}
