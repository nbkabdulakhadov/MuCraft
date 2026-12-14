//! Fixed-width modular arithmetic whose running time does not depend on
//! the (secret) operand values: Montgomery multiplication with a masked
//! final subtraction, masked add/sub, conditional swaps and fixed-window
//! exponentiation with a full table scan. Used for every private-key
//! operation (RSA, ECDSA, Ed25519).

use super::bigint::BigUint;

/// An element in Montgomery form (exactly `n` limbs, little-endian).
pub type Fe = Vec<u32>;

pub struct Field {
    m: Vec<u32>,
    n: usize,
    minv: u32,
    r2: Fe,
    one: Fe,
    pub modulus: BigUint,
}

fn limbs(b: &BigUint, n: usize) -> Vec<u32> {
    let bytes = b.to_be(n * 4);
    (0..n).map(|i| u32::from_be_bytes(bytes[(n - 1 - i) * 4..(n - i) * 4].try_into().unwrap())).collect()
}

fn to_big(v: &[u32]) -> BigUint {
    let mut be = Vec::with_capacity(v.len() * 4);
    for w in v.iter().rev() {
        be.extend_from_slice(&w.to_be_bytes());
    }
    BigUint::from_be(&be)
}

impl Field {
    /// A field (or ring) modulo the odd number `m`.
    pub fn new(m: &BigUint) -> Field {
        let n = m.bits().div_ceil(32).max(1);
        let ml = limbs(m, n);
        let mut inv = 1u32;
        for _ in 0..5 {
            inv = inv.wrapping_mul(2u32.wrapping_sub(ml[0].wrapping_mul(inv)));
        }
        let r = BigUint::from_u64(1).shl(32 * n);
        let r2 = limbs(&r.mul(&r).rem(m), n);
        let one = limbs(&r.rem(m), n);
        Field { m: ml, n, minv: inv.wrapping_neg(), r2, one, modulus: m.clone() }
    }

    /// a·b·R⁻¹ mod m (CIOS) with a masked final subtraction.
    pub fn mul(&self, a: &[u32], b: &[u32]) -> Fe {
        let n = self.n;
        let mut t = vec![0u32; n + 2];
        for i in 0..n {
            let mut c = 0u64;
            let ai = a[i] as u64;
            for j in 0..n {
                let s = t[j] as u64 + ai * b[j] as u64 + c;
                t[j] = s as u32;
                c = s >> 32;
            }
            let s = t[n] as u64 + c;
            t[n] = s as u32;
            t[n + 1] = (s >> 32) as u32;
            let mq = t[0].wrapping_mul(self.minv) as u64;
            let s = t[0] as u64 + mq * self.m[0] as u64;
            let mut c = s >> 32;
            for j in 1..n {
                let s = t[j] as u64 + mq * self.m[j] as u64 + c;
                t[j - 1] = s as u32;
                c = s >> 32;
            }
            let s = t[n] as u64 + c;
            t[n - 1] = s as u32;
            let s2 = t[n + 1] as u64 + (s >> 32);
            t[n] = s2 as u32;
            t[n + 1] = 0;
        }
        self.reduce_once(&t[..n], t[n])
    }

    /// (hi·2^(32n) + v) - m if that is non-negative, else v (masked).
    fn reduce_once(&self, v: &[u32], hi: u32) -> Fe {
        let mut d = vec![0u32; self.n];
        let mut borrow = 0i64;
        for i in 0..self.n {
            let x = v[i] as i64 - self.m[i] as i64 - borrow;
            d[i] = x as u32;
            borrow = (x < 0) as i64;
        }
        // Keep the difference unless it borrowed past the high word.
        let keep_diff = ((hi as i64 - borrow) >= 0) as u32;
        let mask = keep_diff.wrapping_neg();
        (0..self.n).map(|i| (d[i] & mask) | (v[i] & !mask)).collect()
    }

    pub fn add(&self, a: &[u32], b: &[u32]) -> Fe {
        let mut s = vec![0u32; self.n];
        let mut c = 0u64;
        for i in 0..self.n {
            let x = a[i] as u64 + b[i] as u64 + c;
            s[i] = x as u32;
            c = x >> 32;
        }
        self.reduce_once(&s, c as u32)
    }

    pub fn sub(&self, a: &[u32], b: &[u32]) -> Fe {
        let mut d = vec![0u32; self.n];
        let mut borrow = 0i64;
        for i in 0..self.n {
            let x = a[i] as i64 - b[i] as i64 - borrow;
            d[i] = x as u32;
            borrow = (x < 0) as i64;
        }
        // Add m back when the subtraction borrowed.
        let mask = (borrow as u32).wrapping_neg();
        let mut c = 0u64;
        for i in 0..self.n {
            let x = d[i] as u64 + (self.m[i] & mask) as u64 + c;
            d[i] = x as u32;
            c = x >> 32;
        }
        d
    }

    /// Montgomery form of `a` (any value below 2^(32n)).
    pub fn from_big(&self, a: &BigUint) -> Fe {
        self.mul(&limbs(a, self.n), &self.r2)
    }

    pub fn to_big(&self, a: &[u32]) -> BigUint {
        let mut one = vec![0u32; self.n];
        one[0] = 1;
        to_big(&self.mul(a, &one))
    }

    pub fn one(&self) -> Fe {
        self.one.clone()
    }

    pub fn zero(&self) -> Fe {
        vec![0u32; self.n]
    }

    /// Swaps `a` and `b` when `bit` is 1.
    pub fn cswap(a: &mut [u32], b: &mut [u32], bit: u32) {
        let mask = (bit & 1).wrapping_neg();
        for i in 0..a.len() {
            let t = (a[i] ^ b[i]) & mask;
            a[i] ^= t;
            b[i] ^= t;
        }
    }

    /// a^e with a fixed 4-bit window over `bits` exponent bits; every
    /// window reads the whole table.
    pub fn pow(&self, a: &[u32], e: &BigUint, bits: usize) -> Fe {
        let mut table = Vec::with_capacity(16);
        table.push(self.one());
        for i in 1..16 {
            table.push(self.mul(&table[i - 1], a));
        }
        let mut r = self.one();
        let windows = bits.div_ceil(4);
        for w in (0..windows).rev() {
            for _ in 0..4 {
                r = self.mul(&r, &r);
            }
            let mut idx = 0u32;
            for k in (0..4).rev() {
                idx = (idx << 1) | e.bit(w * 4 + k) as u32;
            }
            let mut sel = self.zero();
            for (j, t) in table.iter().enumerate() {
                let mask = (((j as u32) ^ idx).wrapping_sub(1) >> 31).wrapping_neg();
                for i in 0..self.n {
                    sel[i] |= t[i] & mask;
                }
            }
            r = self.mul(&r, &sel);
        }
        r
    }

    /// Inverse modulo a prime modulus (Fermat), constant time.
    pub fn inv(&self, a: &[u32]) -> Fe {
        let e = self.modulus.sub(&BigUint::from_u64(2));
        self.pow(a, &e, self.modulus.bits())
    }

    pub fn is_zero(&self, a: &[u32]) -> bool {
        a.iter().fold(0u32, |acc, &x| acc | x) == 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_bigint() {
        let p = BigUint::from_hex("ffffffff00000001000000000000000000000000ffffffffffffffffffffffff");
        let f = Field::new(&p);
        let a = BigUint::from_hex("123456789abcdef0fedcba9876543210112233445566778899aabbccddeeff00");
        let b = BigUint::from_hex("fedcba98765432100123456789abcdef00ffeeddccbbaa998877665544332211");
        let (fa, fb) = (f.from_big(&a.rem(&p)), f.from_big(&b.rem(&p)));
        assert_eq!(f.to_big(&f.mul(&fa, &fb)), a.mod_mul(&b, &p));
        assert_eq!(f.to_big(&f.add(&fa, &fb)), a.rem(&p).mod_add(&b.rem(&p), &p));
        assert_eq!(f.to_big(&f.sub(&fa, &fb)), a.rem(&p).mod_sub(&b.rem(&p), &p));
        let e = BigUint::from_hex("10001abcdef");
        assert_eq!(f.to_big(&f.pow(&fa, &e, 64)), a.modpow(&e, &p));
        assert_eq!(f.to_big(&f.mul(&f.inv(&fa), &fa)), BigUint::from_u64(1));
        let (mut x, mut y) = (fa.clone(), fb.clone());
        Field::cswap(&mut x, &mut y, 1);
        assert_eq!((x, y), (fb, fa));
    }
}
