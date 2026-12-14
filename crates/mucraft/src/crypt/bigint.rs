//! Unsigned big integers for RSA and elliptic-curve arithmetic: schoolbook
//! multiplication, Knuth division (TAOCP vol. 2, algorithm 4.3.1 D) and
//! Montgomery modular exponentiation for odd moduli.
//!
//! The operations are not constant-time; MuCraft signs documents locally and
//! does not serve private-key operations to untrusted parties.

use std::cmp::Ordering;

/// Little-endian base-2^32 limbs without trailing zero limbs (zero = empty).
#[derive(Clone, PartialEq, Eq, Debug, Default, Hash)]
pub struct BigUint {
    limbs: Vec<u32>,
}

impl BigUint {
    pub fn zero() -> Self {
        BigUint { limbs: Vec::new() }
    }

    pub fn from_u64(v: u64) -> Self {
        let mut b = BigUint { limbs: vec![v as u32, (v >> 32) as u32] };
        b.normalize();
        b
    }

    /// The little-endian base-2^32 limbs (no trailing zeros).
    pub fn limbs(&self) -> &[u32] {
        &self.limbs
    }

    pub fn from_limbs(limbs: Vec<u32>) -> Self {
        let mut b = BigUint { limbs };
        b.normalize();
        b
    }

    pub fn from_be(b: &[u8]) -> Self {
        let mut v = Vec::with_capacity(b.len() / 4 + 1);
        let mut i = b.len();
        while i > 0 {
            let s = i.saturating_sub(4);
            let mut w = 0u32;
            for &x in &b[s..i] {
                w = (w << 8) | x as u32;
            }
            v.push(w);
            i = s;
        }
        Self::from_limbs(v)
    }

    pub fn from_hex(h: &str) -> Self {
        let bytes: Vec<u8> = h
            .as_bytes()
            .iter()
            .filter(|c| c.is_ascii_hexdigit())
            .map(|&c| (c as char).to_digit(16).unwrap() as u8)
            .collect::<Vec<_>>()
            .rchunks(2)
            .rev()
            .map(|p| p.iter().fold(0u8, |a, &d| (a << 4) | d))
            .collect();
        Self::from_be(&bytes)
    }

    /// Big-endian bytes, left-padded (or truncated) to `len`.
    pub fn to_be(&self, len: usize) -> Vec<u8> {
        let mut out = vec![0u8; len];
        for (i, w) in self.limbs.iter().enumerate() {
            for k in 0..4 {
                let pos = i * 4 + k;
                if pos < len {
                    out[len - 1 - pos] = (w >> (8 * k)) as u8;
                }
            }
        }
        out
    }

    /// Minimal big-endian bytes (at least one byte).
    pub fn to_be_min(&self) -> Vec<u8> {
        self.to_be(self.bits().div_ceil(8).max(1))
    }

    fn normalize(&mut self) {
        while self.limbs.last() == Some(&0) {
            self.limbs.pop();
        }
    }

    pub fn is_zero(&self) -> bool {
        self.limbs.is_empty()
    }

    pub fn is_odd(&self) -> bool {
        self.limbs.first().map(|w| w & 1 == 1).unwrap_or(false)
    }

    pub fn bits(&self) -> usize {
        match self.limbs.last() {
            None => 0,
            Some(&top) => (self.limbs.len() - 1) * 32 + (32 - top.leading_zeros() as usize),
        }
    }

    pub fn bit(&self, i: usize) -> bool {
        self.limbs.get(i / 32).map(|w| (w >> (i % 32)) & 1 == 1).unwrap_or(false)
    }

    pub fn add(&self, o: &BigUint) -> BigUint {
        let n = self.limbs.len().max(o.limbs.len());
        let mut r = Vec::with_capacity(n + 1);
        let mut c = 0u64;
        for i in 0..n {
            let s = *self.limbs.get(i).unwrap_or(&0) as u64 + *o.limbs.get(i).unwrap_or(&0) as u64 + c;
            r.push(s as u32);
            c = s >> 32;
        }
        r.push(c as u32);
        Self::from_limbs(r)
    }

    /// `self - o`; requires `self >= o`.
    pub fn sub(&self, o: &BigUint) -> BigUint {
        debug_assert!(*self >= *o);
        let mut r = Vec::with_capacity(self.limbs.len());
        let mut borrow = 0i64;
        for i in 0..self.limbs.len() {
            let t = self.limbs[i] as i64 - *o.limbs.get(i).unwrap_or(&0) as i64 - borrow;
            r.push(t as u32);
            borrow = (t < 0) as i64;
        }
        Self::from_limbs(r)
    }

    pub fn mul(&self, o: &BigUint) -> BigUint {
        if self.is_zero() || o.is_zero() {
            return BigUint::zero();
        }
        let mut r = vec![0u32; self.limbs.len() + o.limbs.len()];
        for (i, &a) in self.limbs.iter().enumerate() {
            let mut carry = 0u64;
            for (j, &b) in o.limbs.iter().enumerate() {
                let t = r[i + j] as u64 + a as u64 * b as u64 + carry;
                r[i + j] = t as u32;
                carry = t >> 32;
            }
            r[i + o.limbs.len()] = carry as u32;
        }
        Self::from_limbs(r)
    }

    pub fn shl(&self, bits: usize) -> BigUint {
        if self.is_zero() {
            return BigUint::zero();
        }
        let (w, b) = (bits / 32, bits % 32);
        let mut r = vec![0u32; w];
        if b == 0 {
            r.extend_from_slice(&self.limbs);
        } else {
            let mut carry = 0u32;
            for &x in &self.limbs {
                r.push((x << b) | carry);
                carry = x >> (32 - b);
            }
            r.push(carry);
        }
        Self::from_limbs(r)
    }

    pub fn shr(&self, bits: usize) -> BigUint {
        let (w, b) = (bits / 32, bits % 32);
        if w >= self.limbs.len() {
            return BigUint::zero();
        }
        let src = &self.limbs[w..];
        let mut r = Vec::with_capacity(src.len());
        for i in 0..src.len() {
            let lo = src[i] >> b;
            let hi = if b > 0 { src.get(i + 1).map(|&x| x << (32 - b)).unwrap_or(0) } else { 0 };
            r.push(lo | hi);
        }
        Self::from_limbs(r)
    }

    /// (quotient, remainder). Panics on division by zero.
    pub fn divrem(&self, d: &BigUint) -> (BigUint, BigUint) {
        assert!(!d.is_zero(), "division by zero");
        if self < d {
            return (BigUint::zero(), self.clone());
        }
        if d.limbs.len() == 1 {
            let dv = d.limbs[0] as u64;
            let mut q = vec![0u32; self.limbs.len()];
            let mut r = 0u64;
            for i in (0..self.limbs.len()).rev() {
                let cur = (r << 32) | self.limbs[i] as u64;
                q[i] = (cur / dv) as u32;
                r = cur % dv;
            }
            return (Self::from_limbs(q), BigUint::from_u64(r));
        }
        // Normalise so the divisor's top bit is set.
        let s = d.limbs.last().unwrap().leading_zeros() as usize;
        let v = d.shl(s).limbs;
        let mut u = self.shl(s).limbs;
        u.resize(self.limbs.len() + 1, 0);
        let n = v.len();
        let m = u.len() - n - 1;
        let mut q = vec![0u32; m + 1];
        let b = 1u64 << 32;
        for j in (0..=m).rev() {
            let num = ((u[j + n] as u64) << 32) | u[j + n - 1] as u64;
            let mut qhat = num / v[n - 1] as u64;
            let mut rhat = num % v[n - 1] as u64;
            while qhat >= b || qhat * v[n - 2] as u64 > ((rhat << 32) | u[j + n - 2] as u64) {
                qhat -= 1;
                rhat += v[n - 1] as u64;
                if rhat >= b {
                    break;
                }
            }
            // u[j..j+n+1] -= qhat * v
            let mut borrow = 0i64;
            let mut carry = 0u64;
            for i in 0..n {
                let p = qhat * v[i] as u64 + carry;
                carry = p >> 32;
                let t = u[i + j] as i64 - borrow - (p & 0xFFFF_FFFF) as i64;
                u[i + j] = t as u32;
                borrow = (t < 0) as i64;
            }
            let t = u[j + n] as i64 - borrow - carry as i64;
            u[j + n] = t as u32;
            if t < 0 {
                qhat -= 1;
                let mut c = 0u64;
                for i in 0..n {
                    let s = u[i + j] as u64 + v[i] as u64 + c;
                    u[i + j] = s as u32;
                    c = s >> 32;
                }
                u[j + n] = u[j + n].wrapping_add(c as u32);
            }
            q[j] = qhat as u32;
        }
        u.truncate(n);
        (Self::from_limbs(q), Self::from_limbs(u).shr(s))
    }

    pub fn rem(&self, m: &BigUint) -> BigUint {
        self.divrem(m).1
    }

    pub fn mod_add(&self, o: &BigUint, m: &BigUint) -> BigUint {
        let s = self.add(o);
        if s >= *m {
            s.sub(m)
        } else {
            s
        }
    }

    /// `(self - o) mod m` for `self, o < m`.
    pub fn mod_sub(&self, o: &BigUint, m: &BigUint) -> BigUint {
        if self >= o {
            self.sub(o)
        } else {
            self.add(m).sub(o)
        }
    }

    pub fn mod_mul(&self, o: &BigUint, m: &BigUint) -> BigUint {
        self.mul(o).rem(m)
    }

    /// `self^e mod m` (Montgomery for odd `m`).
    pub fn modpow(&self, e: &BigUint, m: &BigUint) -> BigUint {
        if m.limbs.len() == 1 && m.limbs[0] == 1 {
            return BigUint::zero();
        }
        if !m.is_odd() {
            let mut r = BigUint::from_u64(1);
            let base = self.rem(m);
            for i in (0..e.bits()).rev() {
                r = r.mod_mul(&r, m);
                if e.bit(i) {
                    r = r.mod_mul(&base, m);
                }
            }
            return r;
        }
        let mont = Montgomery::new(m);
        let base = mont.to_mont(&self.rem(m));
        // 4-bit fixed window.
        let mut table = Vec::with_capacity(16);
        table.push(mont.one());
        for i in 1..16 {
            let prev: &Vec<u32> = &table[i - 1];
            table.push(mont.mul(prev, &base));
        }
        let mut r = mont.one();
        let nb = e.bits();
        let mut i = nb.div_ceil(4);
        while i > 0 {
            i -= 1;
            for _ in 0..4 {
                r = mont.mul(&r, &r);
            }
            let mut w = 0usize;
            for k in (0..4).rev() {
                w = (w << 1) | e.bit(i * 4 + k) as usize;
            }
            if w != 0 {
                r = mont.mul(&r, &table[w]);
            }
        }
        mont.from_mont(&r)
    }

    /// Inverse modulo a prime `p` (Fermat).
    pub fn modinv_prime(&self, p: &BigUint) -> BigUint {
        self.modpow(&p.sub(&BigUint::from_u64(2)), p)
    }
}

impl PartialOrd for BigUint {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for BigUint {
    fn cmp(&self, o: &Self) -> Ordering {
        if self.limbs.len() != o.limbs.len() {
            return self.limbs.len().cmp(&o.limbs.len());
        }
        for i in (0..self.limbs.len()).rev() {
            if self.limbs[i] != o.limbs[i] {
                return self.limbs[i].cmp(&o.limbs[i]);
            }
        }
        Ordering::Equal
    }
}

/// Montgomery arithmetic modulo an odd `m` with R = 2^(32·n).
struct Montgomery {
    m: Vec<u32>,
    /// -m^-1 mod 2^32.
    minv: u32,
    modulus: BigUint,
}

impl Montgomery {
    fn new(m: &BigUint) -> Self {
        let m0 = m.limbs[0];
        // Newton iteration for the inverse modulo 2^32.
        let mut inv = 1u32;
        for _ in 0..5 {
            inv = inv.wrapping_mul(2u32.wrapping_sub(m0.wrapping_mul(inv)));
        }
        Montgomery { m: m.limbs.clone(), minv: inv.wrapping_neg(), modulus: m.clone() }
    }

    fn pad(&self, b: &BigUint) -> Vec<u32> {
        let mut v = b.limbs.clone();
        v.resize(self.m.len(), 0);
        v
    }

    fn to_mont(&self, a: &BigUint) -> Vec<u32> {
        self.pad(&a.shl(32 * self.m.len()).rem(&self.modulus))
    }

    fn one(&self) -> Vec<u32> {
        self.to_mont(&BigUint::from_u64(1))
    }

    fn from_mont(&self, a: &[u32]) -> BigUint {
        let mut one = vec![0u32; self.m.len()];
        one[0] = 1;
        BigUint::from_limbs(self.mul(a, &one))
    }

    /// a·b·R^-1 mod m (CIOS).
    fn mul(&self, a: &[u32], b: &[u32]) -> Vec<u32> {
        let n = self.m.len();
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
        // Conditional subtraction.
        let ge = t[n] != 0 || {
            let mut ord = Ordering::Equal;
            for i in (0..n).rev() {
                if t[i] != self.m[i] {
                    ord = t[i].cmp(&self.m[i]);
                    break;
                }
            }
            ord != Ordering::Less
        };
        if ge {
            let mut borrow = 0i64;
            for i in 0..n {
                let d = t[i] as i64 - self.m[i] as i64 - borrow;
                t[i] = d as u32;
                borrow = (d < 0) as i64;
            }
        }
        t.truncate(n);
        t
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn h(s: &str) -> BigUint {
        BigUint::from_hex(s)
    }

    #[test]
    fn arithmetic() {
        let a = h("123456789abcdef0123456789abcdef0fedcba98");
        let b = h("fedcba9876543210f");
        let (q, r) = a.divrem(&b);
        assert_eq!(q.mul(&b).add(&r), a);
        assert!(r < b);
        assert_eq!(a.shl(37).shr(37), a);
        assert_eq!(a.add(&b).sub(&b), a);
        assert_eq!(h("ff").to_be_min(), vec![0xff]);
        assert_eq!(BigUint::from_u64(4).modpow(&BigUint::from_u64(13), &BigUint::from_u64(497)), BigUint::from_u64(445));
    }

    #[test]
    fn division_edge_cases() {
        // Cases that exercise the qhat correction and add-back steps.
        let a = h("7fffffff800000010000000000000000");
        let b = h("800000008000000200000005");
        let (q, r) = a.divrem(&b);
        assert_eq!(q.mul(&b).add(&r), a);
        assert!(r < b);
        let a = h("ffffffffffffffffffffffffffffffffffffffff");
        let b = h("ffffffff00000001");
        let (q, r) = a.divrem(&b);
        assert_eq!(q.mul(&b).add(&r), a);
        assert!(r < b);
    }

    #[test]
    fn montgomery_matches_plain() {
        let m = h("f123456789abcdef0123456789abcdef0123456789abcdef1");
        let x = h("abcdef0123456789abcdef");
        let e = h("10001");
        let mut plain = BigUint::from_u64(1);
        for _ in 0..0x10001 {
            plain = plain.mod_mul(&x, &m);
        }
        assert_eq!(x.modpow(&e, &m), plain);
        // Fermat inverse modulo the P-256 prime.
        let p = h("ffffffff00000001000000000000000000000000ffffffffffffffffffffffff");
        let inv = x.modinv_prime(&p);
        assert_eq!(inv.mod_mul(&x, &p), BigUint::from_u64(1));
    }
}
