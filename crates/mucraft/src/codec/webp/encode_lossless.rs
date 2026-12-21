//! Lossless images written (VP8L), as RFC 9649 describes them.
//!
//! Pixels become numbers of a palette, or what is left of them after
//! subtracting green and a guess from their neighbours. Runs that were there
//! before are told by where they were, and parts of the picture that differ
//! in kind get prefix codes of their own.

use super::lossless::{mean, plus, NEAR};
use crate::filter::deflate::{build_lengths, gen_codes, rle_lengths};

/// Bits from the least significant on.
#[derive(Default)]
struct Bits {
    out: Vec<u8>,
    hold: u64,
    n: u32,
}

impl Bits {
    /// Appends up to 32 bits.
    #[inline(always)]
    fn put(&mut self, v: u32, n: u32) {
        self.hold |= (v as u64) << self.n;
        self.n += n;
        if self.n >= 32 {
            self.out.extend_from_slice(&(self.hold as u32).to_le_bytes());
            self.hold >>= 32;
            self.n -= 32;
        }
    }

    fn end(mut self) -> Vec<u8> {
        let k = self.n.div_ceil(8) as usize;
        self.out.extend_from_slice(&self.hold.to_le_bytes()[..k]);
        self.out
    }
}

/// The prefix of a length or a distance, how many bits follow it, and these.
#[inline(always)]
fn prefix(v: u32) -> (u32, u32, u32) {
    let d = v - 1;
    if d < 2 {
        return (d, 0, 0);
    }
    let h = d.ilog2();
    let n = h - 1;
    (2 * h + (d >> n & 1), n, d & ((1 << n) - 1))
}

/// The largest length of each prefix.
const ENDS: [u32; 24] = {
    let mut t = [0; 24];
    let mut i = 0;
    while i < 24 {
        t[i] = if i < 4 { i as u32 + 1 } else { (3 + (i as u32 & 1)) << ((i - 2) >> 1) };
        i += 1;
    }
    t
};

const LONGEST: usize = 4096;
/// How far back a run may be.
const FAR: usize = (1 << 20) - 120;
const LENGTHS: usize = 256;
const CACHE: usize = 280;

/// Numbers of distances in a picture of some width: those of near pixels are
/// the small ones.
struct Distances {
    w: usize,
    near: [[u8; 17]; 8],
}

impl Distances {
    fn new(w: usize) -> Distances {
        let mut near = [[0; 17]; 8];
        for (i, (dx, dy)) in NEAR.iter().enumerate() {
            near[*dy as usize][(*dx + 8) as usize] = i as u8 + 1;
        }
        Distances { w, near }
    }

    #[inline(always)]
    fn number(&self, back: usize) -> u32 {
        // Pixels to the right count for the row before.
        let (y, x) = (back / self.w, back % self.w);
        let mut least = u32::MAX;
        if y < 8 && x <= 8 {
            least = (self.near[y][x + 8] as u32).wrapping_sub(1);
        }
        if y < 7 && self.w - x <= 8 {
            least = least.min((self.near[y + 1][8 - (self.w - x)] as u32).wrapping_sub(1));
        }
        if least == u32::MAX { back as u32 + 120 } else { least + 1 }
    }
}

/// How often each symbol is used: green with lengths and cached colours, red,
/// blue, alpha, distances.
#[derive(Clone)]
struct Counts([Vec<u32>; 5]);

impl Counts {
    fn new(cache: u32) -> Counts {
        Counts([vec![0; CACHE + if cache > 0 { 1 << cache } else { 0 }], vec![0; 256], vec![0; 256], vec![0; 256], vec![0; 40]])
    }

    #[inline(always)]
    fn pixel(&mut self, p: u32) {
        self.0[0][(p >> 8 & 255) as usize] += 1;
        self.0[1][(p >> 16 & 255) as usize] += 1;
        self.0[2][(p & 255) as usize] += 1;
        self.0[3][(p >> 24) as usize] += 1;
    }

    #[inline(always)]
    fn run(&mut self, len: u32, number: u32) {
        self.0[0][LENGTHS + prefix(len).0 as usize] += 1;
        self.0[4][prefix(number).0 as usize] += 1;
    }

    fn add(&mut self, o: &Counts) {
        for (a, b) in self.0.iter_mut().zip(&o.0) {
            a.iter_mut().zip(b).for_each(|(a, b)| *a += b);
        }
    }

    /// Bits of the symbols and, roughly, of the codes, when `o` is in it too.
    fn bits(&self, o: Option<&Counts>) -> f32 {
        (0..5).map(|i| cost(&self.0[i], o.map(|o| &o.0[i][..]))).sum()
    }
}

/// `n log2 n`.
#[inline(always)]
fn nlog(n: u32) -> f32 {
    static T: std::sync::OnceLock<Box<[f32; 1024]>> = std::sync::OnceLock::new();
    let t = T.get_or_init(|| Box::new(std::array::from_fn(|i| if i == 0 { 0.0 } else { i as f32 * (i as f32).log2() })));
    match t.get(n as usize) {
        Some(v) => *v,
        None => n as f32 * (n as f32).log2(),
    }
}

fn cost(a: &[u32], b: Option<&[u32]>) -> f32 {
    let (mut sum, mut total, mut used, mut turns, mut last) = (0.0, 0, 0, 0, false);
    let mut take = |n: u32| {
        let on = n > 0;
        turns += (on != last) as u32;
        last = on;
        if on {
            total += n;
            used += 1;
            sum += nlog(n);
        }
    };
    match b {
        Some(b) => a.iter().zip(b).for_each(|(a, b)| take(a + b)),
        None => a.iter().for_each(|a| take(*a)),
    }
    let code = match used {
        0 => 4.0,
        1 | 2 => 12.0,
        _ => 40.0 + 3.0 * used as f32 + 2.0 * turns as f32,
    };
    nlog(total) - sum + code
}

/// A prefix code as it is written: for each symbol its bits and how many.
struct Code(Vec<(u16, u8)>);

/// Writes a code for symbols used so often.
fn write_code(b: &mut Bits, freq: &[u32]) -> Code {
    let used: Vec<usize> = (0..freq.len()).filter(|i| freq[*i] > 0).take(3).collect();
    let mut code = vec![(0u16, 0u8); freq.len()];
    if used.len() < 3 && used.iter().all(|s| *s < 256) {
        let first = used.first().copied().unwrap_or(0) as u32;
        let wide = first > 1;
        b.put(1 | (used.len() == 2) as u32 * 2 | (wide as u32) << 2, 3);
        b.put(first, if wide { 8 } else { 1 });
        if let [_, second] = used[..] {
            b.put(second as u32, 8);
            code[first as usize] = (0, 1);
            code[second] = (1, 1);
        }
        return Code(code);
    }
    let mut lens = vec![0u8; freq.len()];
    if let [one] = used[..] {
        // Its code takes no bits.
        lens[one] = 1;
    } else {
        build_lengths(freq, 15, &mut lens);
        let mut codes = vec![0u16; freq.len()];
        gen_codes(&lens, &mut codes);
        code = codes.into_iter().zip(lens.iter().copied()).collect();
    }
    let mut runs = Vec::new();
    rle_lengths(&lens, &mut runs);
    let mut often = [0u32; 19];
    runs.iter().for_each(|r| often[r.0 as usize] += 1);
    let (mut own, mut codes) = ([0u8; 19], [0u16; 19]);
    build_lengths(&often, 7, &mut own);
    gen_codes(&own, &mut codes);
    const ORDER: [usize; 19] = [17, 18, 0, 1, 2, 3, 4, 5, 16, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15];
    let n = ORDER.iter().rposition(|i| own[*i] > 0).map_or(4, |n| (n + 1).max(4));
    b.put(0, 1);
    b.put(n as u32 - 4, 4);
    ORDER[..n].iter().for_each(|i| b.put(own[*i] as u32, 3));
    b.put(0, 1);
    for (s, more) in runs {
        b.put(codes[s as usize] as u32, own[s as usize] as u32);
        b.put(more as u32, [2, 3, 7].get((s as usize).wrapping_sub(16)).copied().unwrap_or(0));
    }
    Code(code)
}

/// A run of pixels: one new one (`back` is 0), or some that were before.
#[derive(Clone, Copy)]
struct Run {
    len: u32,
    back: u32,
}

/// How many pixels from `a` and from `b` on are the same.
#[inline(always)]
fn same(p: &[u32], a: usize, b: usize, most: usize) -> usize {
    let (x, y) = (&p[a..a + most], &p[b..b + most]);
    let mut n = 0;
    for (x, y) in x.as_chunks::<8>().0.iter().zip(y.as_chunks::<8>().0) {
        if x != y {
            break;
        }
        n += 8;
    }
    while n < most && x[n] == y[n] {
        n += 1;
    }
    n
}

/// For each pixel the longest run from there that was before, and one that is
/// as long as such runs get in the row above or beside.
fn runs(p: &[u32], w: usize, tries: usize) -> Vec<[Run; 2]> {
    const NONE: Run = Run { len: 0, back: 0 };
    let n = p.len();
    if n < 2 {
        return vec![[NONE; 2]; n];
    }
    let mut out = vec![[NONE; 2]; n];
    let bits = (n.ilog2() + 1).clamp(8, 19);
    let mut head = vec![u32::MAX; 1 << bits];
    let mut prev = vec![u32::MAX; n];
    // Pixels like the next ones are found by how many of these there are:
    // what comes after them is then the same more often.
    let mut alike = vec![0u32; n];
    for i in (0..n - 1).rev() {
        if p[i] == p[i + 1] {
            alike[i] = (alike[i + 1] + 1).min(LONGEST as u32);
        }
    }
    let hash = |i: usize| {
        let next = if alike[i] > 0 { alike[i] as u64 | 1 << 24 } else { p[i + 1] as u64 };
        ((p[i] as u64 | next << 32).wrapping_mul(0x9E37_79B9_7F4A_7C15) >> (64 - bits)) as usize
    };
    for i in 0..n {
        let most = (n - i).min(LONGEST);
        if most < 2 {
            break;
        }
        let mut best = NONE;
        let mut near = NONE;
        // What was a run one pixel before is one still.
        if i > 0 {
            let [a, b] = out[i - 1];
            for (r, o) in [(&mut best, a), (&mut near, b)] {
                if o.len > 1 {
                    let longer = o.len == LONGEST as u32 && most == LONGEST && p[i + LONGEST - 1] == p[i + LONGEST - 1 - o.back as usize];
                    *r = Run { len: o.len - 1 + longer as u32, back: o.back };
                }
            }
        }
        let mut offer = |back: usize, r: &mut Run| {
            if back <= i && (r.len as usize) < most && p[i - back + r.len as usize] == p[i + r.len as usize] {
                let len = same(p, i - back, i, most) as u32;
                if len > r.len {
                    *r = Run { len, back: back as u32 };
                }
            }
        };
        if near.len < 64 {
            for back in [w, 1, w + 1, w.saturating_sub(1).max(1)] {
                offer(back, &mut near);
            }
        }
        if near.len > best.len {
            best = near;
        }
        // Within many alike pixels only their number matters.
        if alike[i] > 32 && i > 0 && p[i - 1] == p[i] {
            out[i] = [best, near];
            continue;
        }
        let h = hash(i);
        // After a long run a longer one is seldom worth the search.
        let tries = match best.len {
            0..16 => tries,
            16..64 => tries / 4,
            _ => 0,
        };
        if tries > 0 {
            let mut at = head[h];
            for _ in 0..tries {
                if at == u32::MAX || i - at as usize > FAR {
                    break;
                }
                offer(i - at as usize, &mut best);
                at = prev[at as usize];
            }
        }
        prev[i] = head[h];
        head[h] = i as u32;
        out[i] = [best, near];
    }
    out
}

/// Which pixels are in a cache of `1 << bits` colours when they come.
fn cached(p: &[u32], bits: u32) -> Vec<bool> {
    let mut seen = vec![0u32; 1 << bits];
    p.iter()
        .map(|c| {
            let s = &mut seen[slot(*c, bits)];
            std::mem::replace(s, *c) == *c
        })
        .collect()
}

#[inline(always)]
fn slot(c: u32, bits: u32) -> usize {
    (0x1E35_A7BDu32.wrapping_mul(c) >> (32 - bits)) as usize
}

/// A picture cut into runs.
struct Parse {
    runs: Vec<Run>,
    cache: u32,
    hits: Vec<bool>,
}

fn count(p: &[u32], d: &Distances, x: &Parse) -> Counts {
    let mut c = Counts::new(x.cache);
    let mut i = 0;
    for r in &x.runs {
        if r.back > 0 {
            c.run(r.len, d.number(r.back as usize));
        } else if x.cache > 0 && x.hits[i] {
            c.0[0][CACHE + slot(p[i], x.cache)] += 1;
        } else {
            c.pixel(p[i]);
        }
        i += r.len as usize;
    }
    c
}

/// Cuts a picture into runs: first the longest ones, then, knowing what each
/// symbol costs, those that cost least together.
fn cut(p: &[u32], w: usize, d: &Distances, tries: usize) -> Parse {
    let found = runs(p, w, tries);
    let mut first = Vec::new();
    let mut i = 0;
    while i < p.len() {
        let [best, near] = found[i];
        let r = if near.len + 2 >= best.len { near } else { best };
        // One that starts a pixel later may be longer.
        let later = found.get(i + 1).map_or(0, |r| r[0].len);
        let r = if r.len >= 3 && later <= r.len + 1 { r } else { Run { len: 1, back: 0 } };
        first.push(r);
        i += r.len as usize;
    }
    let mut x = Parse { runs: first, cache: 0, hits: Vec::new() };
    let choose = |x: &mut Parse| {
        let mut least = (f32::INFINITY, 0, Vec::new());
        for bits in 0..=10 {
            let hits = if bits > 0 { cached(p, bits) } else { Vec::new() };
            let t = Parse { runs: std::mem::take(&mut x.runs), cache: bits, hits };
            let bits_all = count(p, d, &t).bits(None);
            x.runs = t.runs;
            if bits_all < least.0 {
                least = (bits_all, bits, t.hits);
            }
        }
        (x.cache, x.hits) = (least.1, least.2);
    };
    choose(&mut x);
    let c = count(p, d, &x);
    let price = |v: &[u32]| -> Vec<f32> {
        let total = v.iter().sum::<u32>().max(1) as f32;
        v.iter().map(|n| (total / (*n as f32).max(0.5)).log2()).collect()
    };
    let [green, red, blue, alpha, dist] = &c.0;
    let (green, red, blue, alpha, dist) = (price(green), price(red), price(blue), price(alpha), price(dist));
    let mut sum = vec![f32::INFINITY; p.len() + 1];
    let mut by = vec![Run { len: 1, back: 0 }; p.len() + 1];
    sum[0] = 0.0;
    for i in 0..p.len() {
        let here = sum[i];
        let c = p[i];
        let one = if x.cache > 0 && x.hits[i] {
            green[CACHE + slot(c, x.cache)]
        } else {
            green[(c >> 8 & 255) as usize] + red[(c >> 16 & 255) as usize] + blue[(c & 255) as usize] + alpha[(c >> 24) as usize]
        };
        if here + one < sum[i + 1] {
            sum[i + 1] = here + one;
            by[i + 1] = Run { len: 1, back: 0 };
        }
        let [best, near] = found[i];
        for (k, r) in [near, best].into_iter().enumerate() {
            if r.len < 2 || k == 1 && r.back == near.back {
                continue;
            }
            let (s, n, _) = prefix(d.number(r.back as usize));
            let far = here + dist[s as usize] + n as f32;
            let mut offer = |len: u32| {
                let (s, n, _) = prefix(len);
                let v = far + green[LENGTHS + s as usize] + n as f32;
                if v < sum[i + len as usize] {
                    sum[i + len as usize] = v;
                    by[i + len as usize] = Run { len, back: r.back };
                }
            };
            offer(r.len);
            // Where a long run goes on, it was cut at the pixel before.
            if r.len < 64 || i == 0 || r.len < 512 && found[i - 1].iter().all(|o| o.back != r.back) {
                ENDS.iter().take_while(|e| **e < r.len).for_each(|e| offer(*e));
            }
        }
    }
    x.runs.clear();
    let mut i = p.len();
    while i > 0 {
        x.runs.push(by[i]);
        i -= by[i].len as usize;
    }
    x.runs.reverse();
    choose(&mut x);
    x
}

/// Writes a picture; `part` for one that helps to decode another.
fn image(b: &mut Bits, p: &[u32], w: usize, part: bool) {
    let d = Distances::new(w);
    let x = cut(p, w, &d, if part { 16 } else { 48 });
    b.put((x.cache > 0) as u32, 1);
    if x.cache > 0 {
        b.put(x.cache, 4);
    }
    let all = count(p, &d, &x);
    let h = p.len().div_ceil(w);
    let (mut fine, mut which, mut groups) = (0, Vec::new(), vec![all]);
    if !part {
        let tiled = tiles(p, w, h, &d, &x);
        b.put(tiled.is_some() as u32, 1);
        if let Some(t) = tiled {
            (fine, which, groups) = t;
            b.put(fine - 2, 3);
            let picture: Vec<u32> = which.iter().map(|g| 0xFF00_0000 | (*g as u32) << 8).collect();
            image(b, &picture, w.div_ceil(1 << fine), true);
        }
    }
    let codes: Vec<[Code; 5]> = groups.iter().map(|g| std::array::from_fn(|i| write_code(b, &g.0[i]))).collect();
    let across = w.div_ceil(1 << fine);
    let mut i = 0;
    for r in &x.runs {
        let g = if which.is_empty() { &codes[0] } else { &codes[which[(i / w >> fine) * across + (i % w >> fine)] as usize] };
        let mut put = |c: usize, s: usize| b.put(g[c].0[s].0 as u32, g[c].0[s].1 as u32);
        let c = p[i];
        if r.back > 0 {
            let (s, n, more) = prefix(r.len);
            put(0, LENGTHS + s as usize);
            b.put(more, n);
            let (s, n, more) = prefix(d.number(r.back as usize));
            b.put(g[4].0[s as usize].0 as u32, g[4].0[s as usize].1 as u32);
            b.put(more, n);
        } else if x.cache > 0 && x.hits[i] {
            put(0, CACHE + slot(c, x.cache));
        } else {
            put(0, (c >> 8 & 255) as usize);
            put(1, (c >> 16 & 255) as usize);
            put(2, (c & 255) as usize);
            put(3, (c >> 24) as usize);
        }
        i += r.len as usize;
    }
}

/// Groups of tiles that are alike: how large a tile is, the group of each,
/// and what the groups count; none if one code for all is as good.
fn tiles(p: &[u32], w: usize, h: usize, d: &Distances, x: &Parse) -> Option<(u32, Vec<u16>, Vec<Counts>)> {
    // About a thousand tiles, but not smaller than makes sense.
    let mut fine = 4;
    while fine < 9 && w.div_ceil(1 << fine) * h.div_ceil(1 << fine) > 1500 {
        fine += 1;
    }
    let across = w.div_ceil(1 << fine);
    let n = across * h.div_ceil(1 << fine);
    if n < 2 {
        return None;
    }
    let mut own: Vec<Counts> = vec![Counts::new(x.cache); n];
    let mut i = 0;
    for r in &x.runs {
        let c = &mut own[(i / w >> fine) * across + (i % w >> fine)];
        if r.back > 0 {
            c.run(r.len, d.number(r.back as usize));
        } else if x.cache > 0 && x.hits[i] {
            c.0[0][CACHE + slot(p[i], x.cache)] += 1;
        } else {
            c.pixel(p[i]);
        }
        i += r.len as usize;
    }
    // Tiles in classes by how much is in them, each class a group at first.
    let bits: Vec<f32> = own.iter().map(|c| c.bits(None)).collect();
    let empty: Vec<bool> = own.iter().map(|c| c.0[0].iter().all(|n| *n == 0)).collect();
    let mut order: Vec<usize> = (0..n).filter(|i| !empty[*i]).collect();
    order.sort_by(|a, b| bits[*a].total_cmp(&bits[*b]));
    let mut groups: Vec<Counts> = order
        .chunks(order.len().div_ceil(48).max(1))
        .map(|c| {
            let mut g = Counts::new(x.cache);
            c.iter().for_each(|i| g.add(&own[*i]));
            g
        })
        .collect();
    let mut which = vec![0u16; n];
    for _ in 0..3 {
        // Each tile to the group that it adds least to.
        let costs: Vec<f32> = groups.iter().map(|g| g.bits(None)).collect();
        let mut new = vec![Counts::new(x.cache); groups.len()];
        for i in 0..n {
            if empty[i] {
                which[i] = if i > 0 { which[i - 1] } else { 0 };
                continue;
            }
            let best = (0..groups.len()).map(|g| (groups[g].bits(Some(&own[i])) - costs[g], g)).min_by(|a, b| a.0.total_cmp(&b.0));
            which[i] = best.map_or(0, |b| b.1) as u16;
            new[which[i] as usize].add(&own[i]);
        }
        groups = new;
        merge(&mut groups, &mut which);
    }
    if groups.len() < 2 {
        return None;
    }
    Some((fine, which, groups))
}

/// Joins groups as long as that saves bits, and leaves out those without use.
fn merge(groups: &mut Vec<Counts>, which: &mut [u16]) {
    let mut to: Vec<usize> = (0..groups.len()).collect();
    let mut costs: Vec<f32> = groups.iter().map(|g| g.bits(None)).collect();
    let mut live: Vec<usize> = (0..groups.len()).filter(|g| groups[*g].0[0].iter().any(|n| *n > 0)).collect();
    // What each pair would save.
    let mut saved: Vec<(f32, usize, usize)> = Vec::new();
    let gain = |groups: &[Counts], costs: &[f32], a: usize, b: usize| costs[a] + costs[b] - groups[a].bits(Some(&groups[b]));
    for (k, &a) in live.iter().enumerate() {
        for &b in &live[k + 1..] {
            saved.push((gain(groups, &costs, a, b), a, b));
        }
    }
    while let Some(&(v, a, b)) = saved.iter().max_by(|x, y| x.0.total_cmp(&y.0)) {
        if v <= 0.0 {
            break;
        }
        let from = std::mem::replace(&mut groups[b], Counts(Default::default()));
        groups[a].add(&from);
        costs[a] = groups[a].bits(None);
        to[b] = a;
        live.retain(|g| *g != b);
        saved.retain(|s| ![s.1, s.2].iter().any(|g| *g == a || *g == b));
        for &c in live.iter().filter(|c| **c != a) {
            saved.push((gain(groups, &costs, a.min(c), a.max(c)), a.min(c), a.max(c)));
        }
    }
    for w in which.iter_mut() {
        let mut g = *w as usize;
        while to[g] != g {
            g = to[g];
        }
        *w = live.iter().position(|l| *l == g).unwrap_or(0) as u16;
    }
    let mut kept = Vec::with_capacity(live.len());
    for g in live {
        kept.push(std::mem::replace(&mut groups[g], Counts(Default::default())));
    }
    *groups = kept;
}

/// Each channel less the other's.
#[inline(always)]
fn less(a: u32, b: u32) -> u32 {
    plus(a, (!b & 0xFF00_FF00).wrapping_add(0x0100_0100) & 0xFF00_FF00 | (!b & 0x00FF_00FF).wrapping_add(0x0001_0001) & 0x00FF_00FF)
}

#[inline(always)]
fn each(f: impl Fn(u32) -> i32) -> u32 {
    (0..4).fold(0, |v, k| v | (f(8 * k).clamp(0, 255) as u32) << (8 * k))
}

/// The guess of a mode from the pixels to the left, above, above to the right
/// and above to the left.
#[inline(always)]
fn guess(mode: u32, l: u32, t: u32, tr: u32, tl: u32) -> u32 {
    let at = |v: u32, s: u32| (v >> s & 0xFF) as i32;
    match mode {
        1 => l,
        2 => t,
        3 => tr,
        4 => tl,
        5 => mean(mean(l, tr), t),
        6 => mean(l, tl),
        7 => mean(l, t),
        8 => mean(tl, t),
        9 => mean(t, tr),
        10 => mean(mean(l, tl), mean(t, tr)),
        11 => {
            let far = |a: u32| (0..4).map(|k| (at(a, 8 * k) - at(tl, 8 * k)).abs()).sum::<i32>();
            if far(t) < far(l) { l } else { t }
        }
        12 => each(|s| at(l, s) + at(t, s) - at(tl, s)),
        13 => {
            let m = mean(l, t);
            each(|s| at(m, s) + (at(m, s) - at(tl, s)) / 2)
        }
        _ => 0xFF00_0000,
    }
}

/// What is left of each pixel after the guess of the best mode for its tile,
/// and the modes as a picture.
fn unpredict(p: &[u32], w: usize, bits: u32) -> (Vec<u32>, Vec<u32>) {
    let h = p.len() / w;
    let across = w.div_ceil(1 << bits);
    let mut modes = Vec::with_capacity(across * h.div_ceil(1 << bits));
    let mut out = vec![0u32; p.len()];
    // What was left so far, for each channel, and what it costs.
    let mut seen = [[0u32; 256]; 4];
    let mut price: Box<[[f32; 256]; 4]> = Box::new(std::array::from_fn(|_| std::array::from_fn(|v| 1.0 + 1.6 * (1.0 + (v as u8 as i8 as f32).abs()).log2())));
    let mut row = vec![0u32; 1 << bits];
    for ty in 0..h.div_ceil(1 << bits) {
        for tx in 0..across {
            let (x0, x1) = ((tx << bits).max(1), ((tx + 1) << bits).min(w));
            let (y0, y1) = ((ty << bits).max(1), ((ty + 1) << bits).min(h));
            let left = |mode: u32, y: usize, out: &mut [u32]| {
                let (above, here) = (&p[(y - 1) * w..][..w + 1], &p[y * w..][..w]);
                macro_rules! modes {
                    ($($m:literal)*) => { match mode { $($m => for (x, o) in (x0..x1).zip(out) { *o = less(here[x], guess($m, here[x - 1], above[x], above[x + 1], above[x - 1])); })* _ => {} } };
                }
                modes!(0 1 2 3 4 5 6 7 8 9 10 11 12 13);
            };
            let mut best = (f32::INFINITY, modes.last().copied().unwrap_or(1));
            if x0 < x1 && y0 < y1 && (y0 - 1..y1).all(|y| p[y * w + x0 - 1..(y * w + x1 + 1).min(p.len())].iter().all(|c| *c == p[y0 * w + x0])) {
                // One colour: every guess but the first is right.
                best.1 = best.1.max(1);
                seen.iter_mut().for_each(|s| s[0] += ((x1 - x0) * (y1 - y0)) as u32);
            } else if x0 < x1 && y0 < y1 {
                for mode in 0..14 {
                    let mut sum = if modes.last() == Some(&mode) { 0.0 } else { 2.0 };
                    for y in y0..y1 {
                        let row = &mut row[..x1 - x0];
                        left(mode, y, row);
                        sum += row.iter().map(|v| (0..4).map(|k| price[k][(v >> (8 * k) & 255) as usize]).sum::<f32>()).sum::<f32>();
                        if sum >= best.0 {
                            break;
                        }
                    }
                    if sum < best.0 {
                        best = (sum, mode);
                    }
                }
                for y in y0..y1 {
                    left(best.1, y, &mut out[y * w + x0..][..x1 - x0]);
                    out[y * w + x0..][..x1 - x0].iter().for_each(|v| (0..4).for_each(|k| seen[k][(v >> (8 * k) & 255) as usize] += 1));
                }
            }
            modes.push(best.1);
        }
        for (price, seen) in price.iter_mut().zip(&mut seen) {
            let total = seen.iter().sum::<u32>() as f32 + 128.0;
            price.iter_mut().zip(seen.iter()).for_each(|(p, n)| *p = (total / (*n as f32 + 0.5)).log2());
            // What was long ago counts less.
            seen.iter_mut().for_each(|n| *n -= *n / 4);
        }
    }
    out[0] = less(p[0], 0xFF00_0000);
    for x in 1..w {
        out[x] = less(p[x], p[x - 1]);
    }
    for y in 1..h {
        out[y * w] = less(p[y * w], p[(y - 1) * w]);
    }
    (out, modes.into_iter().map(|m| 0xFF00_0000 | m << 8).collect())
}

/// Takes from red what green tells about it, and from blue what green and red
/// do, by a factor for each tile; the factors as a picture.
fn uncolour(p: &[u32], w: usize, bits: u32) -> (Vec<u32>, Vec<u32>) {
    let h = p.len() / w;
    let across = w.div_ceil(1 << bits);
    let mut out = p.to_vec();
    let mut factors = Vec::with_capacity(across * h.div_ceil(1 << bits));
    // How often what is left was so much, for red and for blue.
    let mut seen = [[0u32; 256]; 2];
    p.iter().step_by(7).for_each(|c| {
        seen[0][(c >> 16 & 255) as usize] += 1;
        seen[1][(c & 255) as usize] += 1;
    });
    let part = |f: i32, v: u8| f * v as i8 as i32 >> 5;
    let mut tile: Vec<[u8; 3]> = Vec::with_capacity(1 << (2 * bits));
    for ty in 0..h.div_ceil(1 << bits) {
        let price: [[f32; 256]; 2] = std::array::from_fn(|k| {
            let total = seen[k].iter().sum::<u32>() as f32 + 128.0;
            std::array::from_fn(|v| (total / (seen[k][v] as f32 + 0.5)).log2())
        });
        for tx in 0..across {
            let rows = (ty << bits)..((ty + 1) << bits).min(h);
            let (x0, x1) = (tx << bits, ((tx + 1) << bits).min(w));
            tile.clear();
            for y in rows.clone() {
                tile.extend(p[y * w + x0..y * w + x1].iter().map(|c| [(c >> 8) as u8, (c >> 16) as u8, *c as u8]));
            }
            // From steps of a quarter down to small ones.
            let search = |cost: &dyn Fn(i32) -> f32| {
                let mut best = (cost(0) - 6.0, 0);
                let mut step = 16;
                while step > 0 {
                    let from = best.1;
                    for f in [from - step, from + step] {
                        let c = cost(f);
                        if c < best.0 {
                            best = (c, f);
                        }
                    }
                    step /= 2;
                }
                best.1
            };
            let gr = search(&|f| tile.iter().map(|[g, r, _]| price[0][r.wrapping_sub(part(f, *g) as u8) as usize]).sum());
            let gb = search(&|f| tile.iter().map(|[g, _, b]| price[1][b.wrapping_sub(part(f, *g) as u8) as usize]).sum());
            let rb = search(&|f| tile.iter().map(|[g, r, b]| price[1][b.wrapping_sub(part(gb, *g) as u8).wrapping_sub(part(f, *r) as u8) as usize]).sum());
            for y in rows {
                for c in &mut out[y * w + x0..y * w + x1] {
                    let (g, r, b) = ((*c >> 8) as u8, (*c >> 16) as u8, *c as u8);
                    let r1 = r.wrapping_sub(part(gr, g) as u8);
                    let b1 = b.wrapping_sub(part(gb, g) as u8).wrapping_sub(part(rb, r) as u8);
                    *c = *c & 0xFF00_FF00 | (r1 as u32) << 16 | b1 as u32;
                    seen[0][r1 as usize] += 1;
                    seen[1][b1 as usize] += 1;
                }
            }
            factors.push(0xFF00_0000 | (rb as u8 as u32) << 16 | (gb as u8 as u32) << 8 | gr as u8 as u32);
        }
        seen.iter_mut().flatten().for_each(|n| *n -= *n / 4);
    }
    (out, factors)
}

/// The colours of a picture that has at most 256, in order.
fn palette(p: &[u32]) -> Option<Vec<u32>> {
    let mut table = [(0u32, false); 1024];
    let mut out = Vec::new();
    let mut last = None;
    for c in p {
        if last == Some(*c) {
            continue;
        }
        last = Some(*c);
        let mut at = slot(*c, 10);
        while table[at].1 && table[at].0 != *c {
            at = (at + 1) & 1023;
        }
        if !table[at].1 {
            if out.len() == 256 {
                return None;
            }
            table[at] = (*c, true);
            out.push(*c);
        }
    }
    out.sort_unstable();
    Some(out)
}

/// Roughly the bits that a picture takes: pixels like the one before or above
/// are told as runs, the others channel by channel.
fn estimate(p: &[u32], w: usize) -> f32 {
    let mut c = Counts::new(0);
    for (y, row) in p.chunks_exact(w).enumerate() {
        let mut last = !row[0];
        for (x, v) in row.iter().enumerate() {
            if *v != last && (y == 0 || p[(y - 1) * w + x] != *v) {
                c.pixel(*v);
            }
            last = *v;
        }
    }
    c.bits(None)
}

/// The numbers of the colours of a palette, several to a pixel if there are
/// few, and how many times two that is.
fn numbers(p: &[u32], w: usize, colours: &[u32]) -> (Vec<u32>, u32) {
    let bits = match colours.len() {
        0..=2 => 3,
        3..=4 => 2,
        5..=16 => 1,
        _ => 0,
    };
    let mut out = Vec::with_capacity(p.len() >> bits);
    let mut last = (colours[0], 0u32);
    for row in p.chunks(w) {
        out.extend(row.chunks(1 << bits).map(|c| {
            let v = c.iter().enumerate().fold(0, |v, (i, c)| {
                if *c != last.0 {
                    last = (*c, colours.binary_search(c).unwrap_or(0) as u32);
                }
                v | last.1 << (i * (8 >> bits))
            });
            0xFF00_0000 | v << 8
        }));
    }
    (out, bits)
}

/// The stream for ARGB pixels, without its size.
fn pixels(b: &mut Bits, p: &[u32], w: usize) {
    let colours = palette(p);
    let packed = colours.as_ref().map(|c| numbers(p, w, c));
    let packed_bits = packed.as_ref().zip(colours.as_ref()).map_or(f32::INFINITY, |(q, c)| estimate(&q.0, w.div_ceil(1 << q.1)) + 8.0 * c.len() as f32);
    // Red and blue less green, then all less a guess.
    let green: Vec<u32> = p
        .iter()
        .map(|c| {
            let g = c >> 8 & 255;
            less(*c, g << 16 | g)
        })
        .collect();
    let green_bits = estimate(&green, w);
    let bits = 4;
    let (left, modes) = unpredict(&green, w, bits);
    let left_bits = estimate(&left, w) + estimate(&modes, w.div_ceil(1 << bits));
    let pick = if packed_bits <= green_bits.min(left_bits) { 0 } else if green_bits <= left_bits { 1 } else { 2 };
    if let Some(((packed, bits), colours)) = packed.zip(colours).filter(|_| pick == 0) {
        let n = colours.len();
        b.put(1 | 3 << 1, 3);
        b.put(n as u32 - 1, 8);
        let steps: Vec<u32> = (0..n).map(|i| if i == 0 { colours[0] } else { less(colours[i], colours[i - 1]) }).collect();
        image(b, &steps, n, true);
        b.put(0, 1);
        return image(b, &packed, w.div_ceil(1 << bits), false);
    }
    b.put(1 | 2 << 1, 3);
    if pick == 1 {
        b.put(0, 1);
        return image(b, &green, w, false);
    }
    b.put(1, 3);
    b.put(bits - 2, 3);
    image(b, &modes, w.div_ceil(1 << bits), true);
    let (rest, factors) = uncolour(&left, w, bits);
    let less = estimate(&rest, w) + estimate(&factors, w.div_ceil(1 << bits)) < left_bits;
    if less {
        b.put(1 | 1 << 1, 3);
        b.put(bits - 2, 3);
        image(b, &factors, w.div_ceil(1 << bits), true);
    }
    b.put(0, 1);
    image(b, if less { &rest } else { &left }, w, false);
}

/// Encodes ARGB pixels; `alpha` when some are not opaque.
pub fn encode(w: usize, h: usize, p: &[u32], alpha: bool) -> Vec<u8> {
    let mut b = Bits::default();
    b.put(0x2F, 8);
    b.put(w as u32 - 1, 14);
    b.put(h as u32 - 1, 14);
    b.put(alpha as u32, 4);
    pixels(&mut b, p, w);
    b.end()
}

/// The opacity that goes with a lossy picture, as a stream without header.
pub fn opacity(w: usize, a: &[u8]) -> Vec<u8> {
    let mut b = Bits::default();
    let p: Vec<u32> = a.iter().map(|a| 0xFF00_0000 | (*a as u32) << 8).collect();
    pixels(&mut b, &p, w);
    b.end()
}
