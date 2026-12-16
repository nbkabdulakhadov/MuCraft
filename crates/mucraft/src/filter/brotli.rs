//! Brotli (RFC 7932): the decoder, for `BrotliDecode` streams and WOFF2
//! fonts. Its dictionary of common words is kept deflated.

use super::FilterError;
use std::sync::OnceLock;

/// The dictionary of the standard.
fn words() -> &'static [u8] {
    static W: OnceLock<Vec<u8>> = OnceLock::new();
    W.get_or_init(|| super::inflate::inflate_raw(include_bytes!("brotli.dict"), 122_784).0)
}

/// How many words of each length there are, as a power of two.
const WORD_BITS: [u8; 25] = [0, 0, 0, 0, 10, 10, 11, 11, 10, 10, 10, 10, 10, 9, 9, 8, 7, 7, 8, 7, 7, 6, 6, 5, 5];

/// What goes before and after words.
const AFFIXES: [&str; 50] = [
    " ", ", ", " of the ", " of ", "s ", ".", " and ", " in ", "\"", " to ", "\">", "\n", ". ", "]", " for ", " a ", " that ", "'", " with ", " from ", " by ", "(", ". The ", " on ", " as ", " is ", "ing ", "\n\t", ":",
    "ed ", "=\"", " at ", "ly ", ",", "='", ".com/", ". This ", " not ", "er ", "al ", "ful ", "ive ", "less ", "est ", "ize ", "\u{A0}", "ous ", " the ", "e ", "",
];
/// What is done to words: before, how (0 nothing; 1 to 9 without that many
/// letters at the end; 10 and 11 in capitals; from 12 without letters at the
/// start), after.
#[rustfmt::skip]
const TRANSFORMS: [(u8, u8, u8); 121] = [
    (49, 0, 49), (49, 0, 0), (0, 0, 0), (49, 12, 49), (49, 10, 0), (49, 0, 47), (0, 0, 49), (4, 0, 0), (49, 0, 3), (49, 10, 49), (49, 0, 6), (49, 13, 49), (49, 1, 49), (1, 0, 0),
    (49, 0, 1), (0, 10, 0), (49, 0, 7), (49, 0, 9), (48, 0, 0), (49, 0, 8), (49, 0, 5), (49, 0, 10), (49, 0, 11), (49, 3, 49), (49, 0, 13), (49, 0, 14), (49, 14, 49), (49, 2, 49),
    (49, 0, 15), (49, 0, 16), (0, 10, 49), (49, 0, 12), (5, 0, 49), (0, 0, 1), (49, 15, 49), (49, 0, 18), (49, 0, 17), (49, 0, 19), (49, 0, 20), (49, 16, 49), (49, 17, 49), (47, 0, 49),
    (49, 4, 49), (49, 0, 22), (49, 11, 49), (49, 0, 23), (49, 0, 24), (49, 0, 25), (49, 7, 49), (49, 1, 26), (49, 0, 27), (49, 0, 28), (0, 0, 12), (49, 0, 29), (49, 20, 49), (49, 18, 49),
    (49, 6, 49), (49, 0, 21), (49, 10, 1), (49, 8, 49), (49, 0, 31), (49, 0, 32), (47, 0, 3), (49, 5, 49), (49, 9, 49), (0, 10, 1), (49, 10, 8), (5, 0, 21), (49, 11, 0), (49, 10, 10),
    (49, 0, 30), (0, 0, 5), (35, 0, 49), (47, 0, 2), (49, 10, 17), (49, 0, 36), (49, 0, 33), (5, 0, 0), (49, 10, 21), (49, 10, 5), (49, 0, 37), (0, 0, 30), (49, 0, 38), (0, 11, 0),
    (49, 0, 39), (0, 11, 49), (49, 0, 34), (49, 11, 8), (49, 10, 12), (0, 0, 21), (49, 0, 40), (0, 10, 12), (49, 0, 41), (49, 0, 42), (49, 11, 17), (49, 0, 43), (0, 10, 5), (49, 11, 10),
    (0, 0, 34), (49, 10, 33), (49, 0, 44), (49, 11, 5), (45, 0, 49), (0, 0, 33), (49, 10, 30), (49, 11, 30), (49, 0, 46), (49, 11, 1), (49, 10, 34), (0, 10, 33), (0, 11, 30), (0, 11, 1),
    (49, 11, 33), (49, 11, 21), (49, 11, 12), (0, 11, 5), (49, 11, 34), (0, 11, 12), (0, 10, 30), (0, 11, 34), (0, 10, 34),
];

/// Contexts of letters after the byte before, from '0' on.
const TEXT: &[u8; 128] = b"000000000440040000000000000000008<@<<D<@HL<<P<T<\\\\\\\\\\\\\\\\\\\\PPHXL<<`ddd`ddd`ddddd`ddddd`dddddH<L<<<hlllhlllhlllllhlllllhlllllH<L<0";

fn context(mode: u8, a: u8, b: u8) -> usize {
    let signed = |v: u8| match v {
        0 => 0,
        1..=15 => 1,
        16..=63 => 2,
        64..=127 => 3,
        128..=191 => 4,
        192..=239 => 5,
        240..=254 => 6,
        255 => 7,
    };
    (match mode {
        0 => a & 63,
        1 => a >> 2,
        2 => {
            let first = match a {
                0..=127 => TEXT[a as usize] - b'0',
                128..=191 => a & 1,
                _ => 2 + (a & 1),
            };
            let second = match b {
                b'a'..=b'z' => 3,
                b'0'..=b'9' | b'A'..=b'Z' | 224..=255 => 2,
                b' ' | 0..=31 | 127..=223 => 0,
                _ => 1,
            };
            first | second
        }
        _ => signed(a) << 3 | signed(b),
    }) as usize
}

struct Bits<'a> {
    d: &'a [u8],
    p: usize,
    /// Bits that are at hand, the next one lowest.
    v: u64,
    n: u32,
    /// Bits that were asked for after the end.
    over: u32,
}

type Res<T> = Result<T, FilterError>;

fn bad<T>(what: &str) -> Res<T> {
    Err(FilterError(format!("brotli: {what}")))
}

impl Bits<'_> {
    fn fill(&mut self) {
        while self.n <= 56 {
            match self.d.get(self.p) {
                Some(b) => self.v |= (*b as u64) << self.n,
                None => self.over += 8,
            }
            self.p += 1;
            self.n += 8;
        }
    }

    fn peek(&mut self) -> u32 {
        if self.n < 32 {
            self.fill();
        }
        self.v as u32
    }

    fn drop(&mut self, n: u32) {
        self.v >>= n;
        self.n -= n;
    }

    /// Up to 24 bits.
    fn get(&mut self, n: u32) -> usize {
        let v = self.peek() & ((1u32 << n) - 1);
        self.drop(n);
        v as usize
    }

    fn at_end(&self) -> bool {
        self.over > self.n
    }
}

/// A prefix code: a table for short codes, and counts for long ones.
struct Code {
    fast: Vec<u16>,
    count: [u16; 16],
    symbols: Vec<u16>,
}

const FAST: u32 = 9;

impl Code {
    fn new(lens: &[u8]) -> Code {
        let mut count = [0u16; 16];
        lens.iter().filter(|l| **l > 0).for_each(|l| count[*l as usize] += 1);
        let mut at = [0u16; 16];
        for i in 1..16 {
            at[i] = at[i - 1] + count[i - 1];
        }
        let mut symbols = vec![0u16; lens.iter().filter(|l| **l > 0).count()];
        for (s, l) in lens.iter().enumerate().filter(|l| *l.1 > 0) {
            symbols[at[*l as usize] as usize] = s as u16;
            at[*l as usize] += 1;
        }
        let mut c = Code { fast: vec![0; 1 << FAST], count, symbols };
        if c.symbols.len() == 1 {
            // One symbol takes no bits.
            let s = c.symbols[0];
            c.fast.fill(s << 4);
            c.count = [0; 16];
            return c;
        }
        let (mut code, mut k) = (0u32, 0);
        for l in 1..=FAST {
            for _ in 0..c.count[l as usize] {
                let first = code.reverse_bits() >> (32 - l);
                for i in (first..1 << FAST).step_by(1 << l) {
                    c.fast[i as usize] = c.symbols[k] << 4 | l as u16;
                }
                k += 1;
                code += 1;
            }
            code <<= 1;
        }
        c
    }

    fn one(s: u16) -> Code {
        Code { fast: vec![s << 4; 1 << FAST], count: [0; 16], symbols: vec![s] }
    }

    #[inline]
    fn read(&self, b: &mut Bits) -> usize {
        let v = b.peek();
        let e = self.fast[(v & ((1 << FAST) - 1)) as usize];
        if e & 15 > 0 || self.symbols.len() < 2 {
            b.drop((e & 15) as u32);
            return (e >> 4) as usize;
        }
        let (mut code, mut first, mut index) = (0i32, 0i32, 0i32);
        for l in 1..16 {
            code |= (v >> (l - 1) & 1) as i32;
            let n = self.count[l] as i32;
            if code - n < first {
                b.drop(l as u32);
                return self.symbols[(index + code - first) as usize] as usize;
            }
            index += n;
            first = (first + n) << 1;
            code <<= 1;
        }
        b.drop(15);
        0
    }

    /// Reads a code from the stream.
    fn parse(b: &mut Bits, size: usize) -> Res<Code> {
        let skip = b.get(2);
        if skip == 1 {
            let bits = usize::BITS - (size - 1).leading_zeros();
            let n = b.get(2) + 1;
            let mut s = [0u16; 4];
            for v in s.iter_mut().take(n) {
                *v = b.get(bits) as u16;
                if *v as usize >= size {
                    return bad("a symbol beyond its alphabet");
                }
            }
            if n == 1 {
                return Ok(Code::one(s[0]));
            }
            let lens: &[u8] = match n {
                2 => &[1, 1],
                3 => &[1, 2, 2],
                _ => if b.get(1) == 1 { &[1, 2, 3, 3] } else { &[2, 2, 2, 2] },
            };
            let mut all = vec![0u8; size];
            for (s, l) in s.iter().zip(lens) {
                if std::mem::replace(&mut all[*s as usize], *l) != 0 {
                    return bad("a symbol twice");
                }
            }
            return Ok(Code::new(&all));
        }
        const ORDER: [usize; 18] = [1, 2, 3, 4, 0, 5, 17, 6, 16, 7, 8, 9, 10, 11, 12, 13, 14, 15];
        let mut own = [0u8; 18];
        let (mut space, mut codes) = (32i32, 0);
        for &i in &ORDER[skip..] {
            let v = b.peek() & 15;
            let (len, n) = ([0, 4, 3, 2, 0, 4, 3, 1, 0, 4, 3, 2, 0, 4, 3, 5][v as usize], [2, 2, 2, 3, 2, 2, 2, 4, 2, 2, 2, 3, 2, 2, 2, 4][v as usize]);
            b.drop(n);
            own[i] = len;
            if len > 0 {
                space -= 32 >> len;
                codes += 1;
                if space <= 0 {
                    break;
                }
            }
        }
        if space != 0 && codes != 1 {
            return bad("a code that is not whole");
        }
        let c = Code::new(&own);
        let mut lens = vec![0u8; size];
        let (mut at, mut space, mut last, mut repeat, mut of) = (0, 32768i32, 8u8, 0usize, 0u8);
        while at < size && space > 0 {
            let l = c.read(b) as u8;
            if l < 16 {
                (lens[at], repeat) = (l, 0);
                at += 1;
                if l > 0 {
                    last = l;
                    space -= 32768 >> l;
                }
                continue;
            }
            let more = l as u32 - 14;
            let new = if l == 16 { last } else { 0 };
            if of != new {
                (repeat, of) = (0, new);
            }
            let old = repeat;
            if repeat > 0 {
                repeat = (repeat - 2) << more;
            }
            repeat += b.get(more) + 3;
            let n = repeat - old;
            if at + n > size {
                return bad("too many lengths");
            }
            lens[at..at + n].fill(new);
            at += n;
            if new > 0 {
                space -= (n as i32) << (15 - new);
            }
        }
        if space != 0 {
            return bad("a code that is not whole");
        }
        Ok(Code::new(&lens))
    }
}

/// A number from 1 to 256.
fn small(b: &mut Bits) -> usize {
    if b.get(1) == 0 {
        return 1;
    }
    let n = b.get(3) as u32;
    (1 << n) + 1 + b.get(n)
}

const BLOCKS: [(u32, u32); 26] = [
    (1, 2), (5, 2), (9, 2), (13, 2), (17, 3), (25, 3), (33, 3), (41, 3), (49, 4), (65, 4), (81, 4), (97, 4), (113, 5), (145, 5), (177, 5), (209, 5), (241, 6), (305, 6), (369, 7), (497, 8), (753, 9), (1265, 10), (2289, 11),
    (4337, 12), (8433, 13), (16625, 24),
];
const INSERT: [(u32, u32); 24] = [
    (0, 0), (1, 0), (2, 0), (3, 0), (4, 0), (5, 0), (6, 1), (8, 1), (10, 2), (14, 2), (18, 3), (26, 3), (34, 4), (50, 4), (66, 5), (98, 5), (130, 6), (194, 7), (322, 8), (578, 9), (1090, 10), (2114, 12), (6210, 14), (22594, 24),
];
const COPY: [(u32, u32); 24] = [
    (2, 0), (3, 0), (4, 0), (5, 0), (6, 0), (7, 0), (8, 0), (9, 0), (10, 1), (12, 1), (14, 2), (18, 2), (22, 3), (30, 3), (38, 4), (54, 4), (70, 5), (102, 5), (134, 6), (198, 7), (326, 8), (582, 9), (1094, 10), (2118, 24),
];

/// Kinds of blocks of one category: which is on, and for how long.
struct Kinds {
    n: usize,
    codes: Option<(Code, Code)>,
    now: usize,
    before: usize,
    left: usize,
}

impl Kinds {
    fn parse(b: &mut Bits) -> Res<Kinds> {
        let n = small(b);
        let mut k = Kinds { n, codes: None, now: 0, before: 1, left: usize::MAX };
        if n > 1 {
            let (a, c) = (Code::parse(b, n + 2)?, Code::parse(b, 26)?);
            let (base, bits) = BLOCKS[c.read(b)];
            k.left = base as usize + b.get(bits);
            k.codes = Some((a, c));
        }
        Ok(k)
    }

    #[inline]
    fn step(&mut self, b: &mut Bits) {
        if self.left == 0 {
            if let Some((kind, count)) = &self.codes {
                let next = match kind.read(b) {
                    0 => self.before,
                    1 => (self.now + 1) % self.n,
                    s => s - 2,
                };
                (self.before, self.now) = (self.now, next.min(self.n - 1));
                let (base, bits) = BLOCKS[count.read(b)];
                self.left = base as usize + b.get(bits);
            }
        }
        self.left -= 1;
    }
}

fn context_map(b: &mut Bits, size: usize) -> Res<(Vec<u8>, usize)> {
    let trees = small(b);
    let mut m = vec![0u8; size];
    if trees < 2 {
        return Ok((m, trees));
    }
    let most = if b.get(1) == 1 { b.get(4) + 1 } else { 0 };
    let c = Code::parse(b, trees + most)?;
    let mut i = 0;
    while i < size {
        match c.read(b) {
            0 => i += 1,
            n if n <= most => {
                i += (1 << n) + b.get(n as u32);
                if i > size {
                    return bad("a context map that is too long");
                }
            }
            n => {
                m[i] = (n - most) as u8;
                i += 1;
            }
        }
        if b.at_end() {
            return bad("the end comes too early");
        }
    }
    if b.get(1) == 1 {
        let mut order: Vec<u8> = (0..=255).collect();
        for v in &mut m {
            let i = *v as usize;
            *v = order[i];
            order[..=i].rotate_right(1);
        }
    }
    Ok((m, trees))
}

/// Adds a word of the dictionary, changed in one of 121 ways.
fn word(out: &mut Vec<u8>, len: usize, id: usize) -> Res<usize> {
    let bits = WORD_BITS.get(len).copied().unwrap_or(0) as usize;
    if len < 4 || bits == 0 {
        return bad("a distance that is too far");
    }
    let start: usize = (4..len).map(|l| l << WORD_BITS[l]).sum();
    let at = start + (id & ((1 << bits) - 1)) * len;
    let Some(&(before, how, after)) = TRANSFORMS.get(id >> bits) else { return bad("a change of a word that is none") };
    let w = words().get(at..at + len).unwrap_or(&[]);
    let from = out.len();
    out.extend_from_slice(AFFIXES[before as usize].as_bytes());
    let how = how as usize;
    let w = match how {
        1..=9 => &w[..w.len().saturating_sub(how)],
        12.. => &w[(how - 11).min(w.len())..],
        _ => w,
    };
    let start = out.len();
    out.extend_from_slice(w);
    if matches!(how, 10 | 11) {
        let mut i = start;
        while i < out.len() {
            let n = match out[i] {
                c @ 0..=0xBF => {
                    if c.is_ascii_lowercase() {
                        out[i] ^= 32;
                    }
                    1
                }
                0xC0..=0xDF => {
                    if let Some(c) = out.get_mut(i + 1) {
                        *c ^= 32;
                    }
                    2
                }
                _ => {
                    if let Some(c) = out.get_mut(i + 2) {
                        *c ^= 5;
                    }
                    3
                }
            };
            if how == 10 {
                break;
            }
            i += n;
        }
    }
    out.extend_from_slice(AFFIXES[after as usize].as_bytes());
    Ok(out.len() - from)
}

/// Decodes a Brotli stream. Returns the bytes up to its end, or up to what
/// is wrong with it.
pub fn decode(d: &[u8], hint: usize) -> (Vec<u8>, Option<FilterError>) {
    let mut out = Vec::with_capacity(hint.min(d.len().saturating_mul(64)));
    let err = run(d, &mut out).err();
    (out, err)
}

/// No more than this comes out of a stream.
const MOST: usize = 1 << 30;

fn run(d: &[u8], out: &mut Vec<u8>) -> Res<()> {
    let mut b = Bits { d, p: 0, v: 0, n: 0, over: 0 };
    let window = 1usize
        << if b.get(1) == 0 {
            16
        } else {
            match b.get(3) {
                0 => match b.get(3) {
                    0 => 17,
                    1 => return bad("a window that is too large"),
                    n => 8 + n,
                },
                n => 17 + n,
            }
        };
    let window = window - 16;
    let mut dist = [16usize, 15, 11, 4];
    let mut di = 0usize;
    loop {
        let last = b.get(1) == 1;
        if last && b.get(1) == 1 {
            return Ok(());
        }
        let nibbles = b.get(2) as u32 + 4;
        if nibbles == 7 {
            b.get(1);
            let n = b.get(2) as u32;
            let skip = if n == 0 { 0 } else { (0..n).fold(0, |v, i| v | b.get(8) << (8 * i)) + 1 };
            let odd = b.n % 8;
            b.drop(odd);
            for _ in 0..skip {
                b.get(8);
                if b.at_end() {
                    return bad("the end comes too early");
                }
            }
            if last {
                return Ok(());
            }
            continue;
        }
        let len = (0..nibbles).fold(0, |v, i| v | b.get(4) << (4 * i)) + 1;
        let end = out.len() + len;
        if end > MOST {
            return bad("too much data");
        }
        if !last && b.get(1) == 1 {
            let odd = b.n % 8;
            b.drop(odd);
            for _ in 0..len {
                let v = b.get(8) as u8;
                if b.at_end() {
                    return bad("the end comes too early");
                }
                out.push(v);
            }
            continue;
        }
        let mut lit = Kinds::parse(&mut b)?;
        let mut cmd = Kinds::parse(&mut b)?;
        let mut far = Kinds::parse(&mut b)?;
        let post = b.get(2);
        let direct = b.get(4) << post;
        let modes: Vec<u8> = (0..lit.n).map(|_| b.get(2) as u8).collect();
        let (lit_map, lit_trees) = context_map(&mut b, 64 * lit.n)?;
        let (far_map, far_trees) = context_map(&mut b, 4 * far.n)?;
        let mut codes = |n: usize, size: usize| (0..n).map(|_| Code::parse(&mut b, size)).collect::<Res<Vec<Code>>>();
        let lit_codes = codes(lit_trees, 256)?;
        let cmd_codes = codes(cmd.n, 704)?;
        let far_codes = codes(far_trees, 16 + direct + (48 << post))?;
        while out.len() < end {
            cmd.step(&mut b);
            let s = cmd_codes[cmd.now].read(&mut b);
            let cell = s >> 6;
            let (cell, same) = if cell >= 2 { (cell - 2, false) } else { (cell, true) };
            let (i, c) = ([0, 0, 8, 8, 0, 16, 8, 16, 16][cell] + (s >> 3 & 7), [0, 8, 0, 8, 16, 0, 16, 8, 16][cell] + (s & 7));
            let insert = INSERT[i].0 as usize + b.get(INSERT[i].1);
            let copy = COPY[c].0 as usize + b.get(COPY[c].1);
            if out.len() + insert > end {
                return bad("too many bytes");
            }
            let (mut p1, mut p2) = (out.last().copied().unwrap_or(0), if out.len() > 1 { out[out.len() - 2] } else { 0 });
            for _ in 0..insert {
                lit.step(&mut b);
                let k = lit_map[lit.now * 64 + context(modes[lit.now], p1, p2)];
                let v = lit_codes[k as usize].read(&mut b) as u8;
                out.push(v);
                (p2, p1) = (p1, v);
            }
            if b.at_end() {
                return bad("the end comes too early");
            }
            if out.len() >= end {
                break;
            }
            let code = if same {
                0
            } else {
                far.step(&mut b);
                far_codes[far_map[far.now * 4 + (copy - 2).min(3)] as usize].read(&mut b)
            };
            // The last ones again, or a little off them.
            let old = |n: usize| dist[(di + 4 - n) % 4];
            let distance = match code {
                0..=3 => old(code + 1),
                4..=15 => {
                    let v = old(if code < 10 { 1 } else { 2 }) as i64;
                    let k = (code - if code < 10 { 4 } else { 10 }) as i64;
                    let v = v + (k / 2 + 1) * if k % 2 == 0 { -1 } else { 1 };
                    if v <= 0 {
                        return bad("a distance below one");
                    }
                    v as usize
                }
                _ if code < 16 + direct => code - 15,
                _ => {
                    let v = code - direct - 16;
                    let bits = 1 + (v >> (post + 1)) as u32;
                    let offset = ((2 + (v >> post & 1)) << bits) - 4;
                    ((offset + b.get(bits)) << post) + (v & ((1 << post) - 1)) + direct + 1
                }
            };
            let most = window.min(out.len());
            if distance > most {
                word(out, copy, distance - most - 1)?;
            } else {
                if code != 0 {
                    dist[di] = distance;
                    di = (di + 1) % 4;
                }
                let from = out.len() - distance;
                if distance >= copy {
                    out.extend_from_within(from..from + copy);
                } else {
                    for k in 0..copy {
                        out.push(out[from + k]);
                    }
                }
            }
        }
        out.truncate(end);
        if last {
            return Ok(());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn streams() {
        // Nothing, plain bytes, and a word of the dictionary in capitals.
        assert_eq!(decode(&[0x06], 0), (vec![], None));
        assert_eq!(words().len(), 122_784);
        for (packed, text) in SAMPLES {
            let d: Vec<u8> = (0..packed.len() / 2).map(|i| u8::from_str_radix(&packed[2 * i..2 * i + 2], 16).unwrap()).collect();
            let (out, err) = decode(&d, 0);
            assert_eq!((String::from_utf8_lossy(&out).into_owned(), err), (text.repeat(if text.len() == 9 { 300 } else { 1 }), None));
            // Cut short, it says so.
            assert!(decode(&d[..d.len() - 2], 0).1.is_some());
        }
    }

    const SAMPLES: [(&str, &str); 3] = [("1b9800a08cd4467773289561546f10ab23d2054ae9852609ea4e27070edfe520f722a928cd2ce7e1f55524634696a501878928fc43820780a7fc871ed723bb3f875422eeacfd72ab794a03a12fcd208e0425", "The quick brown fox jumps over the lazy dog, and then the information of the Government was available at https://example.com/ with the following results."), ("1b8b0af8a541c2c4c6c46fc1c01e0100db3600", "abcabcab "), ("1b5300709c07364ed4237bee3942a527340b88dbd898cb2b788e6bdb88222841dce83a0cc4c52d6cc08173a92e38e26ac740233c44cd39b051da6dc7ea8b44d60e7e4442d201", "Ўзбекистон Республикаси, matn va yana matn, matn va yana matn.")];
}
