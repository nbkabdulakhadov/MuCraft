//! MSB-first bit reader over a byte slice (zeros past the end).

#[derive(Clone)]
pub struct Bits<'a> {
    d: &'a [u8],
    /// Position in bits.
    pos: usize,
}

impl<'a> Bits<'a> {
    pub fn new(d: &'a [u8]) -> Self {
        Bits { d, pos: 0 }
    }

    /// The next `n` (≤ 32) bits without consuming them.
    #[inline]
    pub fn peek(&self, n: u32) -> u32 {
        if n == 0 {
            return 0;
        }
        let byte = self.pos >> 3;
        let mut w = 0u64;
        if byte + 8 <= self.d.len() {
            w = u64::from_be_bytes(self.d[byte..byte + 8].try_into().unwrap());
        } else {
            for k in 0..8 {
                w = (w << 8) | *self.d.get(byte + k).unwrap_or(&0) as u64;
            }
        }
        ((w << (self.pos & 7)) >> (64 - n)) as u32
    }

    #[inline]
    pub fn skip(&mut self, n: u32) {
        self.pos += n as usize;
    }

    /// `n` (≤ 32) bits.
    #[inline]
    pub fn get(&mut self, n: u32) -> u32 {
        let v = self.peek(n);
        self.skip(n);
        v
    }

    #[inline]
    pub fn bool(&mut self) -> u32 {
        self.get(1)
    }

    /// One bit as a sign: 0 or −1.
    #[inline]
    pub fn sign(&mut self) -> i32 {
        -(self.get(1) as i32)
    }

    /// `n` bits of magnitude followed, when it is not zero, by a sign bit.
    #[inline]
    pub fn get_signed(&mut self, n: u32) -> i32 {
        let r = self.peek(n + 1) as i32;
        let v = ((r >> 1) ^ (-(r & 1))) + (r & 1);
        self.skip(n + (v != 0) as u32);
        v
    }

    pub fn align(&mut self) {
        self.pos = (self.pos + 7) & !7;
    }

    /// Bytes consumed (rounded up).
    pub fn byte_pos(&self) -> usize {
        self.pos.div_ceil(8)
    }

    /// Whether reading has gone well past the data.
    pub fn overrun(&self) -> bool {
        self.pos > self.d.len() * 8 + 64 * 8
    }
}
