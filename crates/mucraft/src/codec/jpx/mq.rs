//! MQ arithmetic decoder (ISO/IEC 15444-1 Annex C).

pub const QE: [(u16, u8, u8, u8); 47] = [
    (0x5601, 1, 1, 1), (0x3401, 2, 6, 0), (0x1801, 3, 9, 0), (0x0AC1, 4, 12, 0), (0x0521, 5, 29, 0), (0x0221, 38, 33, 0),
    (0x5601, 7, 6, 1), (0x5401, 8, 14, 0), (0x4801, 9, 14, 0), (0x3801, 10, 14, 0), (0x3001, 11, 17, 0), (0x2401, 12, 18, 0),
    (0x1C01, 13, 20, 0), (0x1601, 29, 21, 0), (0x5601, 15, 14, 1), (0x5401, 16, 14, 0), (0x5101, 17, 15, 0), (0x4801, 18, 16, 0),
    (0x3801, 19, 17, 0), (0x3401, 20, 18, 0), (0x3001, 21, 19, 0), (0x2801, 22, 19, 0), (0x2401, 23, 20, 0), (0x2201, 24, 21, 0),
    (0x1C01, 25, 22, 0), (0x1801, 26, 23, 0), (0x1601, 27, 24, 0), (0x1401, 28, 25, 0), (0x1201, 29, 26, 0), (0x1101, 30, 27, 0),
    (0x0AC1, 31, 28, 0), (0x09C1, 32, 29, 0), (0x08A1, 33, 30, 0), (0x0521, 34, 31, 0), (0x0441, 35, 32, 0), (0x02A1, 36, 33, 0),
    (0x0221, 37, 34, 0), (0x0141, 38, 35, 0), (0x0111, 39, 36, 0), (0x0085, 40, 37, 0), (0x0049, 41, 38, 0), (0x0025, 42, 39, 0),
    (0x0015, 43, 40, 0), (0x0009, 44, 41, 0), (0x0005, 45, 42, 0), (0x0001, 45, 43, 0), (0x5601, 46, 46, 0),
];

/// The probability estimate, in the top bits of a [`State`].
const QMASK: u64 = 0xFFFF << 48;

/// A context's state as one word: the estimate on top, then the states that
/// follow a more and a less probable symbol, then the more probable symbol
/// in bit 0.
pub type State = u64;

/// Every state, at `index · 2 + more probable symbol`.
pub const STATES: [State; 128] = {
    let mut t = [0; 128];
    let mut i = 0;
    while i < 94 {
        let (qe, nmps, nlps, switch) = QE[i / 2];
        let mps = (i % 2) as u64;
        let more = (nmps as u64) << 1 | mps;
        let less = (nlps as u64) << 1 | (mps ^ switch as u64);
        t[i] = (qe as u64) << 48 | less << 16 | more << 8 | mps;
        i += 1;
    }
    t
};

/// A context as its index into [`STATES`] (for the large context arrays of
/// JBIG2).
#[derive(Clone, Copy, Default)]
pub struct Cx(pub u8);

/// The decoder. The interval A and the code C are kept as 64-bit words, the
/// 16 bits the standard calls A and Chigh on top and up to six coming bytes
/// below, so bytes are taken in runs.
///
/// A more probable symbol that needs no renormalisation lowers A and C by the
/// same amount and ends when A falls under one half or C under zero: only
/// `t`, the smaller of the two distances, is updated, and `a` and `c` hold
/// what remains of A and C without it.
#[derive(Clone, Copy)]
pub struct Mq<'a> {
    d: &'a [u8],
    /// The byte taken last.
    p: usize,
    a: u64,
    c: u64,
    t: i64,
    /// Coming bits of C that are filled in.
    ct: u32,
}

const HALF: u64 = 1 << 63;

/// The bytes that follow `d[p]`, added to C below the `ct` bits it has.
#[inline(never)]
fn fill(d: &[u8], p: usize, c: u64, ct: u32) -> (usize, u64, u32) {
    let (mut p, mut c, mut ct) = (p, c, ct);
    if let Some(w) = d.get(p..p + 8) {
        let w = u64::from_be_bytes(w.try_into().unwrap_or_default());
        // No 0xFF among them, so no stuffed bits and no marker.
        if (!w).wrapping_sub(0x0101_0101_0101_0101) & w & 0x8080_8080_8080_8080 == 0 {
            let k = (48 - ct) / 8;
            let v = (w << 8) >> (64 - 8 * k);
            return (p + k as usize, c.wrapping_add(v << (48 - ct - 8 * k)), ct + 8 * k);
        }
    }
    let byte = |i: usize| *d.get(i).unwrap_or(&0xFF) as u64;
    while ct <= 40 {
        if byte(p) == 0xFF {
            let b = byte(p + 1);
            if b > 0x8F {
                // A marker or the end: ones from here on.
                c = c.wrapping_add(0xFF << (40 - ct));
                ct += 8;
            } else {
                p += 1;
                c = c.wrapping_add(b << (41 - ct));
                ct += 7;
            }
        } else {
            p += 1;
            c = c.wrapping_add(byte(p) << (40 - ct));
            ct += 8;
        }
    }
    (p, c, ct)
}

impl<'a> Mq<'a> {
    pub fn new(d: &'a [u8]) -> Self {
        let first = *d.first().unwrap_or(&0xFF) as u64;
        let (p, c, ct) = fill(d, 0, first << 48, 0);
        let mut m = Mq { d, p, a: 0, c: 0, t: 0, ct: ct - 7 };
        m.split(HALF, c << 7);
        m
    }

    /// Whether all the data has been read; what is decoded from then on is
    /// made of ones.
    pub fn spent(&self) -> bool {
        self.p + 2 >= self.d.len()
    }

    /// Takes the distance to the next renormalisation out of A and C.
    #[inline(always)]
    fn split(&mut self, a: u64, c: u64) {
        let t = (a - HALF).min(c);
        self.a = a - t;
        self.c = c - t;
        self.t = t as i64;
    }

    /// Ends a symbol that was not decided by `t`: the symbol and the state
    /// its context goes to.
    #[inline(always)]
    fn exchange(&mut self, s: State) -> (u32, u8) {
        let q = s & QMASK;
        let t = (self.t as u64).wrapping_add(q);
        let a = self.a.wrapping_add(t).wrapping_sub(q);
        let c = self.c.wrapping_add(t);
        // The lower part of the interval is the less probable symbol's,
        // unless it is the larger one.
        let lower = c < q;
        let less = lower != (a < q);
        let a = if lower { q } else { a };
        let c = if lower { c } else { c.wrapping_sub(q) };
        let n = a.leading_zeros() & 15;
        let mut c = c << n;
        self.ct = self.ct.wrapping_sub(n);
        if self.ct < 16 {
            (self.p, c, self.ct) = fill(self.d, self.p, c, self.ct);
        }
        self.split((a << n) | HALF, c);
        ((s as u32 & 1) ^ less as u32, (s >> (8 + 8 * less as u32)) as u8)
    }

    /// Decodes a symbol in the context of state `s`.
    #[inline(always)]
    pub fn symbol(&mut self, s: &mut State) -> u32 {
        let v = *s;
        self.t = self.t.wrapping_sub((v & QMASK) as i64);
        if self.t >= 0 {
            return v as u32 & 1;
        }
        let (bit, next) = self.exchange(v);
        *s = STATES[next as usize & 127];
        bit
    }

    #[inline(always)]
    pub fn decode(&mut self, cx: &mut Cx) -> u32 {
        let v = STATES[cx.0 as usize & 127];
        self.t = self.t.wrapping_sub((v & QMASK) as i64);
        if self.t >= 0 {
            return v as u32 & 1;
        }
        let (bit, next) = self.exchange(v);
        cx.0 = next;
        bit
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// ITU-T T.88 Annex H.2 arithmetic decoder test sequence (also valid for the
    /// JPEG 2000 MQ coder, which is identical).
    #[test]
    fn t88_h2_sequence() {
        let enc = [
            0x84, 0xC7, 0x3B, 0xFC, 0xE1, 0xA1, 0x43, 0x04, 0x02, 0x20, 0x00, 0x00, 0x41, 0x0D, 0xBB, 0x86, 0xF4, 0x31, 0x7F, 0xFF,
            0x88, 0xFF, 0x37, 0x47, 0x1A, 0xDB, 0x6A, 0xDF, 0xFF, 0xAC,
        ];
        let expected = [
            0x00, 0x02, 0x00, 0x51, 0x00, 0x00, 0x00, 0xC0, 0x03, 0x52, 0x87, 0x2A, 0xAA, 0xAA, 0xAA, 0xAA, 0x82, 0xC0, 0x20, 0x00,
            0xFC, 0xD7, 0x9E, 0xF6, 0xBF, 0x7F, 0xED, 0x90, 0x4F, 0x46, 0xA3, 0xBF,
        ];
        let mut m = Mq::new(&enc);
        let mut cx = Cx::default();
        let mut out = [0u8; 32];
        for i in 0..256 {
            let b = m.decode(&mut cx);
            out[i / 8] |= (b as u8) << (7 - i % 8);
        }
        assert_eq!(out, expected);
    }
}
