//! RSA PKCS#1 v1.5 signature verification with a small big-integer
//! implementation (public-key operations only).

/// Little-endian base-2^32 unsigned integer.
#[derive(Clone, Debug, PartialEq)]
struct Big(Vec<u32>);

impl Big {
    fn from_be(b: &[u8]) -> Big {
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
        let mut r = Big(v);
        r.trim();
        r
    }

    fn trim(&mut self) {
        while self.0.len() > 1 && *self.0.last().unwrap() == 0 {
            self.0.pop();
        }
        if self.0.is_empty() {
            self.0.push(0);
        }
    }

    fn bits(&self) -> usize {
        let top = *self.0.last().unwrap();
        (self.0.len() - 1) * 32 + (32 - top.leading_zeros() as usize)
    }

    fn bit(&self, i: usize) -> bool {
        self.0.get(i / 32).map(|w| (w >> (i % 32)) & 1 == 1).unwrap_or(false)
    }

    fn mul(&self, o: &Big) -> Big {
        let mut r = vec![0u32; self.0.len() + o.0.len()];
        for (i, &a) in self.0.iter().enumerate() {
            let mut carry = 0u64;
            for (j, &b) in o.0.iter().enumerate() {
                let t = r[i + j] as u64 + a as u64 * b as u64 + carry;
                r[i + j] = t as u32;
                carry = t >> 32;
            }
            let mut k = i + o.0.len();
            while carry > 0 {
                let t = r[k] as u64 + carry;
                r[k] = t as u32;
                carry = t >> 32;
                k += 1;
            }
        }
        let mut b = Big(r);
        b.trim();
        b
    }

    fn cmp_shifted(&self, m: &Big, shift_words: usize) -> std::cmp::Ordering {
        let n = self.0.len().max(m.0.len() + shift_words);
        for i in (0..n).rev() {
            let a = *self.0.get(i).unwrap_or(&0);
            let b = if i >= shift_words { *m.0.get(i - shift_words).unwrap_or(&0) } else { 0 };
            if a != b {
                return a.cmp(&b);
            }
        }
        std::cmp::Ordering::Equal
    }

    /// self mod m (bitwise long division; fine for public exponents).
    fn rem(&self, m: &Big) -> Big {
        let mut r = Big(vec![0]);
        let nb = self.bits();
        let mut acc = Vec::with_capacity(m.0.len() + 1);
        acc.push(0u32);
        let mut cur = Big(acc);
        for i in (0..nb).rev() {
            // cur = cur*2 + bit
            let mut carry = self.bit(i) as u32;
            for w in cur.0.iter_mut() {
                let nc = *w >> 31;
                *w = (*w << 1) | carry;
                carry = nc;
            }
            if carry != 0 {
                cur.0.push(carry);
            }
            if cur.cmp_shifted(m, 0) != std::cmp::Ordering::Less {
                // cur -= m
                let mut borrow = 0i64;
                for k in 0..cur.0.len() {
                    let t = cur.0[k] as i64 - *m.0.get(k).unwrap_or(&0) as i64 - borrow;
                    if t < 0 {
                        cur.0[k] = (t + (1i64 << 32)) as u32;
                        borrow = 1;
                    } else {
                        cur.0[k] = t as u32;
                        borrow = 0;
                    }
                }
                cur.trim();
            }
        }
        r.0 = cur.0;
        r.trim();
        r
    }

    fn modpow(&self, e: &Big, m: &Big) -> Big {
        let mut result = Big(vec![1]);
        let base = self.rem(m);
        for i in (0..e.bits()).rev() {
            result = result.mul(&result).rem(m);
            if e.bit(i) {
                result = result.mul(&base).rem(m);
            }
        }
        result
    }

    fn to_be(&self, len: usize) -> Vec<u8> {
        let mut out = vec![0u8; len];
        for (i, w) in self.0.iter().enumerate() {
            for k in 0..4 {
                let pos = i * 4 + k;
                if pos < len {
                    out[len - 1 - pos] = (w >> (8 * k)) as u8;
                }
            }
        }
        out
    }
}

/// Verifies an RSASSA-PKCS1-v1_5 signature. `digest_info_prefix` is the DER
/// DigestInfo header for the hash algorithm; returns true if valid.
pub fn verify_pkcs1(modulus: &[u8], exponent: &[u8], signature: &[u8], digest: &[u8], digest_info_prefix: &[u8]) -> bool {
    let n = Big::from_be(modulus);
    let k = n.bits().div_ceil(8);
    if signature.len() > k || k < digest.len() + digest_info_prefix.len() + 11 {
        return false;
    }
    let s = Big::from_be(signature);
    let m = s.modpow(&Big::from_be(exponent), &n);
    let em = m.to_be(k);
    let t_len = digest_info_prefix.len() + digest.len();
    if em[0] != 0 || em[1] != 1 {
        return false;
    }
    let ps_end = k - t_len - 1;
    if em[2..ps_end].iter().any(|&b| b != 0xFF) || em[ps_end] != 0 {
        return false;
    }
    &em[ps_end + 1..ps_end + 1 + digest_info_prefix.len()] == digest_info_prefix && &em[k - digest.len()..] == digest
}

/// DER DigestInfo prefixes (RFC 8017 §9.2 note 1).
pub fn digest_info_prefix(alg: &str) -> Option<&'static [u8]> {
    Some(match alg {
        "sha1" => &[0x30, 0x21, 0x30, 0x09, 0x06, 0x05, 0x2b, 0x0e, 0x03, 0x02, 0x1a, 0x05, 0x00, 0x04, 0x14],
        "sha256" => &[0x30, 0x31, 0x30, 0x0d, 0x06, 0x09, 0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x02, 0x01, 0x05, 0x00, 0x04, 0x20],
        "sha384" => &[0x30, 0x41, 0x30, 0x0d, 0x06, 0x09, 0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x02, 0x02, 0x05, 0x00, 0x04, 0x30],
        "sha512" => &[0x30, 0x51, 0x30, 0x0d, 0x06, 0x09, 0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x02, 0x03, 0x05, 0x00, 0x04, 0x40],
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn modpow_small() {
        let b = Big::from_be(&[4]);
        let e = Big::from_be(&[13]);
        let m = Big::from_be(&[0x01, 0xF1]); // 497
        assert_eq!(b.modpow(&e, &m), Big::from_be(&[0x01, 0xBD])); // 445
    }
}
