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

#[derive(Clone, Copy, Default)]
pub struct Cx {
    pub idx: u8,
    pub mps: u8,
}

#[derive(Clone, Copy)]
pub struct Mq<'a> {
    d: &'a [u8],
    p: usize,
    c: u32,
    a: u32,
    ct: u32,
}

impl<'a> Mq<'a> {
    pub fn new(d: &'a [u8]) -> Self {
        let mut m = Mq { d, p: 0, c: 0, a: 0, ct: 0 };
        m.c = (m.byte(0) as u32) << 16;
        m.bytein();
        m.c <<= 7;
        m.ct = m.ct.saturating_sub(7);
        m.a = 0x8000;
        m
    }

    #[inline(always)]
    fn byte(&self, i: usize) -> u8 {
        *self.d.get(i).unwrap_or(&0xFF)
    }

    #[inline(always)]
    fn bytein(&mut self) {
        if self.byte(self.p) == 0xFF {
            let b1 = self.byte(self.p + 1);
            if b1 > 0x8F {
                self.c += 0xFF00;
                self.ct = 8;
            } else {
                self.p += 1;
                self.c += (b1 as u32) << 9;
                self.ct = 7;
            }
        } else {
            self.p += 1;
            self.c += (self.byte(self.p) as u32) << 8;
            self.ct = 8;
        }
    }

    /// Shifts until A ≥ 0x8000, as many bits at once as C holds.
    #[inline(always)]
    fn renorm(&mut self) {
        let mut n = (self.a as u16).leading_zeros();
        loop {
            if self.ct == 0 {
                self.bytein();
            }
            let k = n.min(self.ct);
            self.a <<= k;
            self.c <<= k;
            self.ct -= k;
            n -= k;
            if n == 0 {
                break;
            }
        }
    }

    #[inline(always)]
    pub fn decode(&mut self, cx: &mut Cx) -> u32 {
        let (qe, nmps, nlps, sw) = QE[cx.idx as usize];
        let qe = qe as u32;
        let mut a = self.a - qe;
        let d;
        if (self.c >> 16) < qe {
            // LPS sub-interval (lower), with conditional exchange.
            if a < qe {
                d = cx.mps as u32;
                cx.idx = nmps;
            } else {
                d = 1 - cx.mps as u32;
                if sw == 1 {
                    cx.mps ^= 1;
                }
                cx.idx = nlps;
            }
            a = qe;
        } else {
            self.c -= qe << 16;
            if a & 0x8000 != 0 {
                self.a = a;
                return cx.mps as u32;
            }
            if a < qe {
                d = 1 - cx.mps as u32;
                if sw == 1 {
                    cx.mps ^= 1;
                }
                cx.idx = nlps;
            } else {
                d = cx.mps as u32;
                cx.idx = nmps;
            }
        }
        self.a = a;
        self.renorm();
        d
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
