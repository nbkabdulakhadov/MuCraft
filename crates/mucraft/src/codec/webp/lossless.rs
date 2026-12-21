//! Lossless images (VP8L), as RFC 9649 describes them.

/// Bits from the least significant on.
struct Bits<'a> {
    d: &'a [u8],
    at: usize,
    hold: u64,
    n: u32,
    /// Bits taken after the end of the data.
    over: u32,
}

impl<'a> Bits<'a> {
    #[inline(always)]
    fn fill(&mut self) {
        if let Some(b) = self.d.get(self.at..self.at + 8) {
            self.hold |= u64::from_le_bytes(b.try_into().unwrap()) << self.n;
            let k = (63 - self.n) / 8;
            self.at += k as usize;
            self.n += k * 8;
            return;
        }
        while self.n <= 56 {
            let b = match self.d.get(self.at) {
                Some(b) => *b,
                None => {
                    self.over += 8;
                    0
                }
            };
            self.at += 1;
            self.hold |= (b as u64) << self.n;
            self.n += 8;
        }
    }
    #[inline(always)]
    fn take(&mut self, n: u32) -> u32 {
        if self.n < n {
            self.fill();
        }
        let v = (self.hold & ((1u64 << n) - 1)) as u32;
        self.hold >>= n;
        self.n -= n;
        v
    }
    fn done(&self) -> bool {
        self.over > self.n + 64
    }
}

const ROOT: u32 = 9;

/// A prefix code: a table by the next bits, and the long codes after it.
struct Code {
    root: u32,
    /// Symbol and length; zero for the length when the code is longer.
    table: Vec<(u16, u8)>,
    /// Of each length from `ROOT + 1` on: first code, first symbol, count.
    long: Vec<(u32, u32, u32)>,
    symbols: Vec<u16>,
}

impl Code {
    fn one(s: u16) -> Code {
        Code { root: 0, table: vec![(s, 0)], long: Vec::new(), symbols: Vec::new() }
    }

    fn new(lengths: &[u8]) -> Option<Code> {
        let mut count = [0u32; 16];
        for l in lengths {
            count[*l as usize] += 1;
        }
        let used = lengths.len() as u32 - count[0];
        if used == 0 {
            return None;
        }
        if used == 1 {
            return lengths.iter().position(|l| *l > 0).map(|s| Code::one(s as u16));
        }
        let top = (1..16).rev().find(|l| count[*l] > 0)? as u32;
        // First code and first symbol of each length.
        let (mut code, mut first, mut at) = (0u32, [0u32; 16], [0u32; 16]);
        let mut sum = 0;
        for l in 1..16 {
            code = (code + if l > 1 { count[l - 1] } else { 0 }) << 1;
            first[l] = code;
            at[l] = sum;
            sum += count[l];
        }
        if first[top as usize] + count[top as usize] != 1 << top {
            return None;
        }
        let mut symbols = vec![0u16; used as usize];
        let mut next = at;
        for (s, l) in lengths.iter().enumerate().filter(|(_, l)| **l > 0) {
            symbols[next[*l as usize] as usize] = s as u16;
            next[*l as usize] += 1;
        }
        let root = top.min(ROOT);
        let mut table = vec![(0u16, 0u8); 1 << root];
        for l in 1..=root {
            for i in 0..count[l as usize] {
                let c = (first[l as usize] + i).reverse_bits() >> (32 - l);
                let e = (symbols[(at[l as usize] + i) as usize], l as u8);
                let mut k = c as usize;
                while k < table.len() {
                    table[k] = e;
                    k += 1 << l;
                }
            }
        }
        let long = (root + 1..=top).map(|l| (first[l as usize], at[l as usize], count[l as usize])).collect();
        Some(Code { root, table, long, symbols })
    }

    /// The next symbol; there must be 15 bits at hand.
    #[inline(always)]
    fn read(&self, b: &mut Bits) -> u32 {
        let (s, l) = self.table[(b.hold & ((1 << self.root) - 1)) as usize];
        if l > 0 || self.root == 0 {
            b.hold >>= l;
            b.n -= l as u32;
            return s as u32;
        }
        self.slow(b)
    }

    #[cold]
    fn slow(&self, b: &mut Bits) -> u32 {
        let mut c = (b.hold as u32).reverse_bits() >> (32 - self.root);
        for (i, (first, at, count)) in self.long.iter().enumerate() {
            let l = self.root + 1 + i as u32;
            c = c << 1 | (b.hold >> (l - 1) & 1) as u32;
            if c >= *first && c - first < *count {
                b.hold >>= l;
                b.n -= l;
                return self.symbols[(at + c - first) as usize] as u32;
            }
        }
        b.hold >>= 15;
        b.n -= 15;
        0
    }
}

fn read_code(b: &mut Bits, size: usize) -> Option<Code> {
    if b.take(1) == 1 {
        let two = b.take(1) == 1;
        let wide = b.take(1) * 7 + 1;
        let first = b.take(wide) as u16;
        if !two {
            return (usize::from(first) < size).then(|| Code::one(first));
        }
        let second = b.take(8) as u16;
        let mut l = vec![0u8; size];
        *l.get_mut(first as usize)? = 1;
        *l.get_mut(second as usize)? = 1;
        return Code::new(&l);
    }
    const ORDER: [usize; 19] = [17, 18, 0, 1, 2, 3, 4, 5, 16, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15];
    let n = b.take(4) as usize + 4;
    let mut l = [0u8; 19];
    for o in &ORDER[..n] {
        l[*o] = b.take(3) as u8;
    }
    let code = Code::new(&l)?;
    let mut most = size;
    if b.take(1) == 1 {
        let w = 2 + 2 * b.take(3);
        most = (2 + b.take(w) as usize).min(size);
    }
    let mut l = vec![0u8; size];
    let (mut i, mut last) = (0, 8);
    while i < size && most > 0 {
        most -= 1;
        if b.n < 24 {
            b.fill();
        }
        let s = code.read(b) as u8;
        let (v, n) = match s {
            0..=15 => {
                if s != 0 {
                    last = s;
                }
                l[i] = s;
                i += 1;
                continue;
            }
            16 => (last, 3 + b.take(2)),
            17 => (0, 3 + b.take(3)),
            _ => (0, 11 + b.take(7)),
        };
        let end = i + n as usize;
        if end > size {
            return None;
        }
        l[i..end].fill(v);
        i = end;
    }
    Code::new(&l)
}

/// Green (with lengths and cached colours), red, blue, alpha, distance.
struct Group([Code; 5]);

include!("near.rs");

/// The value of a prefix of a length or a distance.
#[inline(always)]
fn extra(b: &mut Bits, s: u32) -> usize {
    if s < 4 {
        return s as usize + 1;
    }
    let n = (s - 2) >> 1;
    (((2 + (s & 1)) << n) + b.take(n) + 1) as usize
}

/// An image of its own, or one that helps to decode another (`part`).
fn image(b: &mut Bits, w: usize, h: usize, part: bool) -> Option<Vec<u32>> {
    let cache = if b.take(1) == 1 { b.take(4) } else { 0 };
    if cache > 11 {
        return None;
    }
    let (mut fine, mut which, mut groups) = (0, Vec::new(), 1);
    if !part && b.take(1) == 1 {
        fine = b.take(3) + 2;
        let (gw, gh) = (w.div_ceil(1 << fine), h.div_ceil(1 << fine));
        which = image(b, gw, gh, true)?;
        for p in &mut which {
            *p = *p >> 8 & 0xFFFF;
        }
        groups = *which.iter().max()? as usize + 1;
    }
    let size = 256 + 24 + if cache > 0 { 1 << cache } else { 0 };
    // Only the groups that are used are worth keeping.
    let mut used = vec![which.is_empty(); groups];
    for p in &which {
        used[*p as usize] = true;
    }
    let mut codes: Vec<Option<Box<Group>>> = Vec::with_capacity(groups);
    for u in used {
        if b.done() {
            return None;
        }
        let g = Group([read_code(b, size)?, read_code(b, 256)?, read_code(b, 256)?, read_code(b, 256)?, read_code(b, 40)?]);
        codes.push(u.then(|| Box::new(g)));
    }
    let n = w * h;
    let mut out = vec![0u32; n];
    let mut seen = vec![0u32; if cache > 0 { 1 << cache } else { 0 }];
    let slot = |c: u32| (0x1E35_A7BDu32.wrapping_mul(c) >> (32 - cache)) as usize;
    let across = w.div_ceil(1 << fine);
    let (mut i, mut x, mut y, mut kept) = (0usize, 0usize, 0usize, 0usize);
    let mask = if which.is_empty() { usize::MAX } else { (1usize << fine) - 1 };
    let mut g = codes[if which.is_empty() { 0 } else { which[0] as usize }].as_deref()?;
    while i < n {
        if x & mask == 0 && !which.is_empty() {
            g = codes[which[(y >> fine) * across + (x >> fine)] as usize].as_deref()?;
        }
        if b.n < 45 {
            b.fill();
            if b.done() {
                return None;
            }
        }
        let s = g.0[0].read(b);
        if s < 256 {
            let r = g.0[1].read(b);
            let u = g.0[2].read(b);
            if b.n < 16 {
                b.fill();
            }
            let a = g.0[3].read(b);
            out[i] = a << 24 | r << 16 | s << 8 | u;
            i += 1;
            x += 1;
            if x == w {
                (x, y) = (0, y + 1);
            }
            continue;
        }
        if s < 280 {
            let len = extra(b, s - 256);
            b.fill();
            let d = g.0[4].read(b);
            let d = extra(b, d);
            let back = if d > 120 {
                d - 120
            } else {
                let (dx, dy) = NEAR[d - 1];
                (dy as i64 * w as i64 + dx as i64).max(1) as usize
            };
            if back > i || len > n - i {
                return None;
            }
            if back >= len {
                out.copy_within(i - back..i - back + len, i);
            } else {
                for k in i..i + len {
                    out[k] = out[k - back];
                }
            }
            i += len;
            x += len;
            while x >= w {
                (x, y) = (x - w, y + 1);
            }
            if i < n && !which.is_empty() {
                g = codes[which[(y >> fine) * across + (x >> fine)] as usize].as_deref()?;
            }
            continue;
        }
        // Colours enter the cache when it is asked.
        while kept < i {
            let c = out[kept];
            seen[slot(c)] = c;
            kept += 1;
        }
        out[i] = *seen.get(s as usize - 280)?;
        i += 1;
        x += 1;
        if x == w {
            (x, y) = (0, y + 1);
        }
    }
    Some(out)
}

enum Change {
    Predict(u32, Vec<u32>),
    Colour(u32, Vec<u32>),
    Green,
    Index(u32, Vec<u32>),
}

/// Pixels as ARGB from the stream after its size.
fn pixels(b: &mut Bits, full: usize, h: usize) -> Option<Vec<u32>> {
    let mut w = full;
    let mut changes = Vec::new();
    let mut had = 0u32;
    while b.take(1) == 1 {
        let kind = b.take(2);
        if had >> kind & 1 == 1 {
            return None;
        }
        had |= 1 << kind;
        changes.push((w, match kind {
            0 | 1 => {
                let bits = b.take(3) + 2;
                let data = image(b, w.div_ceil(1 << bits), h.div_ceil(1 << bits), true)?;
                if kind == 0 { Change::Predict(bits, data) } else { Change::Colour(bits, data) }
            }
            2 => Change::Green,
            _ => {
                let n = b.take(8) as usize + 1;
                let mut t = image(b, n, 1, true)?;
                for i in 1..n {
                    t[i] = plus(t[i], t[i - 1]);
                }
                let bits = match n {
                    0..=2 => 3,
                    3..=4 => 2,
                    5..=16 => 1,
                    _ => 0,
                };
                w = w.div_ceil(1 << bits);
                Change::Index(bits, t)
            }
        }));
    }
    let mut p = image(b, w, h, false)?;
    for (w, c) in changes.into_iter().rev() {
        match c {
            Change::Green => {
                for v in &mut p {
                    let g = *v >> 8 & 0xFF;
                    *v = *v & 0xFF00_FF00 | (*v & 0x00FF_00FF).wrapping_add(g << 16 | g) & 0x00FF_00FF;
                }
            }
            Change::Colour(bits, data) => {
                let across = w.div_ceil(1 << bits);
                for (y, row) in p.chunks_exact_mut(w).enumerate() {
                    for (k, run) in row.chunks_mut(1 << bits).enumerate() {
                        let e = data[(y >> bits) * across + k];
                        let (gr, gb, rb) = (e as u8 as i8 as i32, (e >> 8) as u8 as i8 as i32, (e >> 16) as u8 as i8 as i32);
                        for v in run {
                            let g = (*v >> 8) as u8 as i8 as i32;
                            let r = ((*v >> 16) as i32 + (gr * g >> 5)) as u8;
                            let u = (*v as i32 + (gb * g >> 5) + (rb * r as i8 as i32 >> 5)) as u8;
                            *v = *v & 0xFF00_FF00 | (r as u32) << 16 | u as u32;
                        }
                    }
                }
            }
            Change::Predict(bits, data) => predict(&mut p, w, bits, &data),
            Change::Index(bits, t) => {
                let from = w.div_ceil(1 << bits);
                let mut out = Vec::with_capacity(w * h);
                let (each, mask) = (8 >> bits, (1u32 << (8 >> bits)) - 1);
                for row in p.chunks_exact(from) {
                    for x in 0..w {
                        let v = row[x >> bits] >> 8 & 0xFF;
                        let i = v >> (each * (x & ((1 << bits) - 1))) & mask;
                        out.push(t.get(i as usize).copied().unwrap_or(0));
                    }
                }
                p = out;
            }
        }
    }
    Some(p)
}

/// Each channel added to the other's.
#[inline(always)]
pub(super) fn plus(a: u32, b: u32) -> u32 {
    (a & 0xFF00_FF00).wrapping_add(b & 0xFF00_FF00) & 0xFF00_FF00 | (a & 0x00FF_00FF).wrapping_add(b & 0x00FF_00FF) & 0x00FF_00FF
}

#[inline(always)]
pub(super) fn mean(a: u32, b: u32) -> u32 {
    ((a ^ b) & 0xFEFE_FEFE) / 2 + (a & b)
}

#[inline(always)]
fn each(f: impl Fn(i32) -> i32) -> u32 {
    (f(0).clamp(0, 255) | f(8).clamp(0, 255) << 8 | f(16).clamp(0, 255) << 16) as u32 | (f(24).clamp(0, 255) as u32) << 24
}

fn predict(p: &mut [u32], w: usize, bits: u32, data: &[u32]) {
    const BLACK: u32 = 0xFF00_0000;
    let across = w.div_ceil(1 << bits);
    let Some(first) = p.first_mut() else { return };
    *first = plus(*first, BLACK);
    for x in 1..w {
        p[x] = plus(p[x], p[x - 1]);
    }
    let h = p.len() / w;
    for y in 1..h {
        let (above, row) = p[(y - 1) * w..].split_at_mut(w);
        // The pixel up and to the right of the last one is the row's first.
        row[0] = plus(row[0], above[0]);
        let edge = row[0];
        let mut x = 1;
        while x < w {
            let end = ((x >> bits) + 1 << bits).min(w);
            let mode = data[(y >> bits) * across + (x >> bits)] >> 8 & 15;
            macro_rules! run {
                (|$l:ident, $t:ident, $tr:ident, $tl:ident| $e:expr) => {{
                    let (mut $l, mut $tl) = (row[x - 1], above[x - 1]);
                    for i in x..end {
                        let $t = above[i];
                        let $tr = if i + 1 < w { above[i + 1] } else { edge };
                        let _ = ($tr, $tl, $l);
                        $l = plus(row[i], $e);
                        row[i] = $l;
                        $tl = $t;
                    }
                    let _ = $tl;
                }};
            }
            let at = |v: u32, s: i32| (v >> s & 0xFF) as i32;
            match mode {
                1 => run!(|l, t, tr, tl| l),
                2 => run!(|l, t, tr, tl| t),
                3 => run!(|l, t, tr, tl| tr),
                4 => run!(|l, t, tr, tl| tl),
                5 => run!(|l, t, tr, tl| mean(mean(l, tr), t)),
                6 => run!(|l, t, tr, tl| mean(l, tl)),
                7 => run!(|l, t, tr, tl| mean(l, t)),
                8 => run!(|l, t, tr, tl| mean(tl, t)),
                9 => run!(|l, t, tr, tl| mean(t, tr)),
                10 => run!(|l, t, tr, tl| mean(mean(l, tl), mean(t, tr))),
                11 => run!(|l, t, tr, tl| {
                    // How far the guess l + t - tl is from each of the two.
                    let far = |a: u32| (0..4).map(|k| (at(a, 8 * k) - at(tl, 8 * k)).abs()).sum::<i32>();
                    if far(t) < far(l) { l } else { t }
                }),
                12 => run!(|l, t, tr, tl| each(|s| at(l, s) + at(t, s) - at(tl, s))),
                13 => run!(|l, t, tr, tl| {
                    let m = mean(l, t);
                    each(|s| at(m, s) + (at(m, s) - at(tl, s)) / 2)
                }),
                _ => run!(|l, t, tr, tl| BLACK),
            }
            x = end;
        }
    }
}

/// Size and whether there may be alpha, from the start of the stream.
pub fn size(d: &[u8]) -> Option<(u32, u32, bool)> {
    let v = u32::from_le_bytes(d.get(1..5)?.try_into().ok()?);
    (d[0] == 0x2F && v >> 29 == 0).then_some(((v & 0x3FFF) + 1, (v >> 14 & 0x3FFF) + 1, v >> 28 & 1 == 1))
}

/// Decodes a stream into ARGB pixels.
pub fn decode(d: &[u8]) -> Option<(u32, u32, bool, Vec<u32>)> {
    let (w, h, alpha) = size(d)?;
    let mut b = Bits { d: &d[5..], at: 0, hold: 0, n: 0, over: 0 };
    Some((w, h, alpha, pixels(&mut b, w as usize, h as usize)?))
}

/// The opacity of a lossy image, in the green channel of one without header.
pub fn alpha(d: &[u8], w: usize, h: usize) -> Option<Vec<u8>> {
    let mut b = Bits { d, at: 0, hold: 0, n: 0, over: 0 };
    Some(pixels(&mut b, w, h)?.into_iter().map(|p| (p >> 8) as u8).collect())
}
