//! Adaptive Huffman tables: fixed code sets switched by a running
//! discriminant (ported from jxrlib's adapthuff.c).

use super::bits::Bits;

// Decoding tables: the first 32 entries are indexed by the next 5 bits and
// hold (symbol << 3) | length; a negative entry continues a tree walk at
// entry (entry + 0x8000), one bit at a time.
static G4: [i16; 40] = [19, 19, 19, 19, 27, 27, 27, 27, 10, 10, 10, 10, 10, 10, 10, 10, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 0, 0, 0, 0, 0, 0, 0, 0];
static G5: [[i16; 42]; 2] = [
    [28, 28, 36, 36, 19, 19, 19, 19, 10, 10, 10, 10, 10, 10, 10, 10, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0],
    [11, 11, 11, 11, 19, 19, 19, 19, 27, 27, 27, 27, 35, 35, 35, 35, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0],
];
static G6: [[i16; 44]; 4] = [
    [13, 29, 44, 44, 19, 19, 19, 19, 34, 34, 34, 34, 34, 34, 34, 34, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0],
    [12, 12, 28, 28, 43, 43, 43, 43, 2, 2, 2, 2, 2, 2, 2, 2, 18, 18, 18, 18, 18, 18, 18, 18, 34, 34, 34, 34, 34, 34, 34, 34, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0],
    [4, 4, 12, 12, 43, 43, 43, 43, 18, 18, 18, 18, 18, 18, 18, 18, 26, 26, 26, 26, 26, 26, 26, 26, 34, 34, 34, 34, 34, 34, 34, 34, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0],
    [5, 13, 36, 36, 43, 43, 43, 43, 18, 18, 18, 18, 18, 18, 18, 18, 25, 25, 25, 25, 25, 25, 25, 25, 25, 25, 25, 25, 25, 25, 25, 25, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0],
];
static G7: [[i16; 46]; 2] = [
    [45, 53, 36, 36, 27, 27, 27, 27, 2, 2, 2, 2, 2, 2, 2, 2, 10, 10, 10, 10, 10, 10, 10, 10, 18, 18, 18, 18, 18, 18, 18, 18, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0],
    [-32736, 37, 28, 28, 19, 19, 19, 19, 10, 10, 10, 10, 10, 10, 10, 10, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 5, 6, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0],
];
static G8: [i16; 48] = [53, 21, 28, 28, 11, 11, 11, 11, 43, 43, 43, 43, 59, 59, 59, 59, 2, 2, 2, 2, 2, 2, 2, 2, 34, 34, 34, 34, 34, 34, 34, 34, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
static G9: [[i16; 50]; 2] = [
    [13, 29, 37, 61, 20, 20, 68, 68, 3, 3, 3, 3, 51, 51, 51, 51, 41, 41, 41, 41, 41, 41, 41, 41, 41, 41, 41, 41, 41, 41, 41, 41, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0],
    [-32736, 53, 28, 28, 11, 11, 11, 11, 19, 19, 19, 19, 43, 43, 43, 43, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, -32734, 4, 7, 8, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0],
];
static G12: [[i16; 56]; 5] = [
    [-32736, 5, 76, 76, 37, 53, 69, 85, 43, 43, 43, 43, 91, 91, 91, 91, 57, 57, 57, 57, 57, 57, 57, 57, 57, 57, 57, 57, 57, 57, 57, 57, -32734, 1, 2, 3, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0],
    [-32736, 85, 13, 53, 4, 4, 36, 36, 43, 43, 43, 43, 67, 67, 67, 67, 75, 75, 75, 75, 91, 91, 91, 91, 58, 58, 58, 58, 58, 58, 58, 58, 2, 3, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0],
    [-32736, 37, 92, 92, 11, 11, 11, 11, 43, 43, 43, 43, 59, 59, 59, 59, 67, 67, 67, 67, 75, 75, 75, 75, 2, 2, 2, 2, 2, 2, 2, 2, -32734, -32732, 2, 3, 6, 10, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0],
    [-32736, 29, 37, 69, 3, 3, 3, 3, 43, 43, 43, 43, 59, 59, 59, 59, 75, 75, 75, 75, 91, 91, 91, 91, 10, 10, 10, 10, 10, 10, 10, 10, -32734, 10, 2, 6, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0],
    [-32736, 93, 28, 28, 60, 60, 76, 76, 3, 3, 3, 3, 43, 43, 43, 43, 9, 9, 9, 9, 9, 9, 9, 9, 9, 9, 9, 9, 9, 9, 9, 9, -32734, -32732, -32730, 2, 4, 8, 6, 10, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0],
];

// Discriminant deltas per symbol (rows per table set where there are two
// discriminants).
static D5: [i32; 5] = [0, -1, 0, 1, 1];
static D6: [i32; 18] = [-1, 1, 1, 1, 0, 1, -2, 0, 0, 2, 0, 0, -1, -1, 0, 1, -2, 0];
static D7: [i32; 7] = [1, 0, -1, -1, -1, -1, -1];
static D9: [i32; 9] = [2, 2, 1, 1, -1, -2, -2, -2, -3];
static D12: [i32; 48] = [
    1, 1, 1, 1, 1, 0, 0, -1, 2, 1, 0, 0, 2, 2, -1, -1, -1, 0, -2, -1, 0, 0, -2, -1, -1, 1, 0, 2, 0, 0, 0, 0, -2, 0, 1, 1, 0, 1, 0, 1, -2, 0, -1, -1, -2, -1, -2, -2,
];

const THRESHOLD: i32 = 8;
const MEMORY: i32 = 8;
const MAX_TABLES: [i32; 13] = [0, 0, 0, 0, 1, 2, 4, 2, 2, 2, 0, 0, 5];
const SECOND_DISC: [i32; 13] = [0, 0, 0, 0, 0, 0, 1, 0, 0, 0, 0, 0, 1];

/// One adaptive table: its alphabet, the code set in use and the
/// discriminants that pick the next one.
#[derive(Clone)]
pub struct AdHuff {
    nsym: usize,
    table: usize,
    pub disc: i32,
    pub disc1: i32,
    upper: i32,
    lower: i32,
    pub initialized: bool,
    pub dec: &'static [i16],
    pub delta: &'static [i32],
    pub delta1: &'static [i32],
}

impl AdHuff {
    pub fn new(nsym: usize) -> Self {
        AdHuff { nsym, table: 0, disc: 0, disc1: 0, upper: 0, lower: 0, initialized: false, dec: &G4, delta: &[], delta1: &[] }
    }

    /// Moves to a neighbouring code set when the discriminant leaves its
    /// bounds (AdaptDiscriminant).
    pub fn adapt(&mut self) {
        let n = self.nsym;
        if !self.initialized {
            self.initialized = true;
            self.disc = 0;
            self.disc1 = 0;
            self.table = SECOND_DISC[n] as usize;
        }
        let dl = self.disc;
        let dh = if SECOND_DISC[n] != 0 { self.disc1 } else { self.disc };
        let mut change = false;
        if dl < self.lower {
            self.table -= 1;
            change = true;
        } else if dh > self.upper {
            self.table += 1;
            change = true;
        }
        if change {
            self.disc = 0;
            self.disc1 = 0;
        }
        self.disc = self.disc.clamp(-THRESHOLD * MEMORY, THRESHOLD * MEMORY);
        self.disc1 = self.disc1.clamp(-THRESHOLD * MEMORY, THRESHOLD * MEMORY);
        let t = self.table;
        let max = MAX_TABLES[n] as usize;
        self.lower = if t == 0 { i32::MIN } else { -THRESHOLD };
        self.upper = if t + 1 == max { 1 << 30 } else { THRESHOLD };
        let row = |t: usize| t.saturating_sub(1);
        match n {
            4 => self.dec = &G4,
            5 => {
                self.delta = &D5;
                self.dec = &G5[t];
            }
            6 => {
                let r1 = t - (t + 1 == max) as usize;
                self.delta1 = &D6[6 * r1..6 * r1 + 6];
                let r = row(t);
                self.delta = &D6[6 * r..6 * r + 6];
                self.dec = &G6[t];
            }
            7 => {
                self.delta = &D7;
                self.dec = &G7[t];
            }
            8 => self.dec = &G8,
            9 => {
                self.delta = &D9;
                self.dec = &G9[t];
            }
            12 => {
                let r1 = t - (t + 1 == max) as usize;
                self.delta1 = &D12[12 * r1..12 * r1 + 12];
                let r = row(t);
                self.delta = &D12[12 * r..12 * r + 12];
                self.dec = &G12[t];
            }
            _ => {}
        }
    }

    /// Adds symbol `s`'s delta to the discriminant(s).
    #[inline]
    pub fn count(&mut self, s: usize) {
        if let Some(d) = self.delta.get(s) {
            self.disc += d;
        }
    }

    #[inline]
    pub fn count2(&mut self, s: usize) {
        self.count(s);
        if let Some(d) = self.delta1.get(s) {
            self.disc1 += d;
        }
    }
}

/// Decodes one symbol with a full table (short codes or tree walk).
#[inline]
pub fn get_huff(t: &[i16], b: &mut Bits<'_>) -> usize {
    let s = t[b.peek(5) as usize] as i32;
    if s >= 0 {
        b.skip((s & 7) as u32);
        return (s >> 3) as usize;
    }
    b.skip(5);
    let mut s = s;
    loop {
        let i = (s + 0x8000) as usize + b.get(1) as usize;
        s = *t.get(i).unwrap_or(&0) as i32;
        if s >= 0 {
            return s as usize;
        }
    }
}

/// Decodes one symbol of a table whose codes all fit the first lookup.
#[inline]
pub fn get_huff_short(t: &[i16], b: &mut Bits<'_>) -> usize {
    let s = t[b.peek(5) as usize].max(0) as u32;
    b.skip(s & 7);
    (s >> 3) as usize
}
