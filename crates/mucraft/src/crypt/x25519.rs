//! X25519 key agreement (RFC 7748): the Montgomery ladder over the field of
//! 2^255 - 19 in five limbs of 51 bits, with a running time that does not
//! depend on the key.

const MASK: u64 = (1 << 51) - 1;

#[derive(Clone, Copy)]
struct Fe([u64; 5]);

impl Fe {
    const ZERO: Fe = Fe([0; 5]);
    const ONE: Fe = Fe([1, 0, 0, 0, 0]);

    /// Reads 32 little-endian bytes, without the top bit.
    fn from_bytes(b: &[u8; 32]) -> Fe {
        let w = |i: usize| u64::from_le_bytes(b[i..i + 8].try_into().unwrap());
        Fe([w(0) & MASK, (w(6) >> 3) & MASK, (w(12) >> 6) & MASK, (w(19) >> 1) & MASK, (w(24) >> 12) & MASK])
    }

    fn to_bytes(self) -> [u8; 32] {
        let mut v = self.carry().carry().0;
        // Adding 19 overflows 2^255 exactly when the value is at least p.
        let mut q = (v[0] + 19) >> 51;
        for x in &v[1..] {
            q = (x + q) >> 51;
        }
        v[0] += 19 * q;
        for i in 0..4 {
            v[i + 1] += v[i] >> 51;
            v[i] &= MASK;
        }
        v[4] &= MASK;
        let words = [v[0] | v[1] << 51, v[1] >> 13 | v[2] << 38, v[2] >> 26 | v[3] << 25, v[3] >> 39 | v[4] << 12];
        let mut out = [0u8; 32];
        for (o, w) in out.chunks_exact_mut(8).zip(words) {
            o.copy_from_slice(&w.to_le_bytes());
        }
        out
    }

    fn carry(self) -> Fe {
        let mut v = self.0;
        for i in 0..4 {
            v[i + 1] += v[i] >> 51;
            v[i] &= MASK;
        }
        v[0] += 19 * (v[4] >> 51);
        v[4] &= MASK;
        Fe(v)
    }

    fn add(self, o: Fe) -> Fe {
        let mut v = self.0;
        for (a, b) in v.iter_mut().zip(o.0) {
            *a += b;
        }
        Fe(v)
    }

    /// self - o, with 4p added so that no limb goes below zero.
    fn sub(self, o: Fe) -> Fe {
        let mut v = self.0;
        for i in 0..5 {
            v[i] = v[i] + if i == 0 { 4 * (MASK - 18) } else { 4 * MASK } - o.0[i];
        }
        Fe(v).carry()
    }

    fn mul(self, o: Fe) -> Fe {
        let (a, b) = (self.0, o.0);
        let m = |x: u64, y: u64| x as u128 * y as u128;
        let b19 = [0, b[1] * 19, b[2] * 19, b[3] * 19, b[4] * 19];
        let r = [
            m(a[0], b[0]) + m(a[1], b19[4]) + m(a[2], b19[3]) + m(a[3], b19[2]) + m(a[4], b19[1]),
            m(a[0], b[1]) + m(a[1], b[0]) + m(a[2], b19[4]) + m(a[3], b19[3]) + m(a[4], b19[2]),
            m(a[0], b[2]) + m(a[1], b[1]) + m(a[2], b[0]) + m(a[3], b19[4]) + m(a[4], b19[3]),
            m(a[0], b[3]) + m(a[1], b[2]) + m(a[2], b[1]) + m(a[3], b[0]) + m(a[4], b19[4]),
            m(a[0], b[4]) + m(a[1], b[3]) + m(a[2], b[2]) + m(a[3], b[1]) + m(a[4], b[0]),
        ];
        let mut v = [0u64; 5];
        let mut c = 0u128;
        for i in 0..5 {
            let t = r[i] + c;
            v[i] = t as u64 & MASK;
            c = t >> 51;
        }
        v[0] += 19 * c as u64;
        v[1] += v[0] >> 51;
        v[0] &= MASK;
        Fe(v)
    }

    /// The inverse: self^(p - 2).
    fn invert(self) -> Fe {
        let mut r = Fe::ONE;
        // p - 2 = 2^255 - 21: all bits set but bits 2 and 4.
        for i in (0..255).rev() {
            r = r.mul(r);
            if i != 2 && i != 4 {
                r = r.mul(self);
            }
        }
        r
    }

    fn swap(a: &mut Fe, b: &mut Fe, bit: u64) {
        let mask = bit.wrapping_neg();
        for (x, y) in a.0.iter_mut().zip(b.0.iter_mut()) {
            let t = (*x ^ *y) & mask;
            *x ^= t;
            *y ^= t;
        }
    }
}

/// The shared point of a private key and another side's public key.
pub fn x25519(private: &[u8; 32], public: &[u8; 32]) -> [u8; 32] {
    let mut k = *private;
    k[0] &= 248;
    k[31] = k[31] & 127 | 64;
    let x1 = Fe::from_bytes(public);
    let (mut x2, mut z2, mut x3, mut z3) = (Fe::ONE, Fe::ZERO, x1, Fe::ONE);
    let mut swap = 0;
    for t in (0..255).rev() {
        let bit = (k[t / 8] >> (t % 8) & 1) as u64;
        Fe::swap(&mut x2, &mut x3, swap ^ bit);
        Fe::swap(&mut z2, &mut z3, swap ^ bit);
        swap = bit;
        let (a, b) = (x2.add(z2), x2.sub(z2));
        let (aa, bb) = (a.mul(a), b.mul(b));
        let e = aa.sub(bb);
        let (da, cb) = (x3.sub(z3).mul(a), x3.add(z3).mul(b));
        let (s, d) = (da.add(cb), da.sub(cb));
        x3 = s.mul(s);
        z3 = x1.mul(d.mul(d));
        x2 = aa.mul(bb);
        z2 = e.mul(aa.add(Fe([121665, 0, 0, 0, 0]).mul(e)));
    }
    Fe::swap(&mut x2, &mut x3, swap);
    Fe::swap(&mut z2, &mut z3, swap);
    x2.mul(z2.invert()).to_bytes()
}

/// The public key of a private key.
pub fn public_key(private: &[u8; 32]) -> [u8; 32] {
    let mut base = [0u8; 32];
    base[0] = 9;
    x25519(private, &base)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::crypt::aead::tests::hex;

    fn key(h: &str) -> [u8; 32] {
        hex(h).try_into().unwrap()
    }

    #[test]
    fn rfc7748() {
        let out = x25519(
            &key("a546e36bf0527c9d3b16154b82465edd62144c0ac1fc5a18506a2244ba449ac4"),
            &key("e6db6867583030db3594c1a424b15f7c726624ec26b3353b10a903a6d0ab1c4c"),
        );
        assert_eq!(out, key("c3da55379de9c6908e94ea4df28d084f32eccf03491c71f754b4075577a28552"));
        // A public key with the top bit set.
        let out = x25519(
            &key("4b66e9d4d1b4673c5ad22691957d6af5c11b6421e0ea01d42ca4169e7918ba0d"),
            &key("e5210f12786811d3f4b7959d0538ae2c31dbe7106fc03c3efc4cd549c715a493"),
        );
        assert_eq!(out, key("95cbde9476e8907d7aade45cb4b873f88b595a68799fa152e6f8f7647aac7957"));
        let (mut k, mut u) = (key("0900000000000000000000000000000000000000000000000000000000000000"), key("0900000000000000000000000000000000000000000000000000000000000000"));
        for _ in 0..1000 {
            (k, u) = (x25519(&k, &u), k);
        }
        assert_eq!(k, key("684cf59ba83309552800ef566f2f4d3c1c3887c49360e3875f2eb94d99532c51"));
    }

    #[test]
    fn both_sides_agree() {
        let a = key("77076d0a7318a57d3c16c17251b26645df4c2f87ebc0992ab177fba51db92c2a");
        let b = key("5dab087e624a8a4b79e17f8b83800ee66f3bb1292618b6fd1c2f8b27ff88e0eb");
        assert_eq!(public_key(&a), key("8520f0098930a754748b7ddcb43ef75a0dbf3a0d26381af4eba4a98eaa9b4e6a"));
        assert_eq!(x25519(&a, &public_key(&b)), x25519(&b, &public_key(&a)));
        assert_eq!(x25519(&a, &public_key(&b)), key("4a5d9d5ba4ce2de1728e3bf480350f25e07e21c947d19e3376f09b3c1e161742"));
    }

    #[test]
    fn values_above_the_prime_are_reduced() {
        // 2^255 - 18 is 1.
        let mut u = [0xff; 32];
        u[0] = 0xee;
        u[31] = 0x7f;
        assert_eq!(Fe::from_bytes(&u).to_bytes(), Fe::ONE.to_bytes());
        u[0] = 0xed;
        assert_eq!(Fe::from_bytes(&u).to_bytes(), [0; 32]);
    }
}
