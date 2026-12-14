//! RSA PKCS#1 v1.5 signatures (RFC 8017 §8.2): verification, and signing
//! with a private key using the Chinese remainder theorem.

use super::bigint::BigUint;

/// Verifies an RSASSA-PKCS1-v1_5 signature. `digest_info_prefix` is the DER
/// DigestInfo header for the hash algorithm; returns true if valid.
pub fn verify_pkcs1(modulus: &[u8], exponent: &[u8], signature: &[u8], digest: &[u8], digest_info_prefix: &[u8]) -> bool {
    let n = BigUint::from_be(modulus);
    let k = n.bits().div_ceil(8);
    if n.is_zero() || signature.len() > k || k < digest.len() + digest_info_prefix.len() + 11 {
        return false;
    }
    let s = BigUint::from_be(signature);
    if s >= n {
        return false;
    }
    let m = s.modpow(&BigUint::from_be(exponent), &n);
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

/// MGF1 mask generation (RFC 8017 B.2.1).
pub fn mgf1(h: super::hash::HashAlg, seed: &[u8], len: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(len + 64);
    let mut c = 0u32;
    while out.len() < len {
        out.extend(h.digest(&[seed, &c.to_be_bytes()]));
        c += 1;
    }
    out.truncate(len);
    out
}

/// Verifies an RSASSA-PSS signature of the digest `mhash` (RFC 8017 §8.1.2).
pub fn verify_pss(modulus: &[u8], exponent: &[u8], signature: &[u8], mhash: &[u8], h: super::hash::HashAlg, mgf: super::hash::HashAlg, salt_len: Option<usize>) -> bool {
    let n = BigUint::from_be(modulus);
    let mod_bits = n.bits();
    let k = mod_bits.div_ceil(8);
    if n.is_zero() || signature.len() > k {
        return false;
    }
    let s = BigUint::from_be(signature);
    if s >= n {
        return false;
    }
    let em_bits = mod_bits - 1;
    let em_len = em_bits.div_ceil(8);
    let em = s.modpow(&BigUint::from_be(exponent), &n).to_be(em_len);
    let hl = h.output_len();
    if em_len < hl + 2 || em[em_len - 1] != 0xbc {
        return false;
    }
    let (masked, hh) = (&em[..em_len - hl - 1], &em[em_len - hl - 1..em_len - 1]);
    let top = 8 * em_len - em_bits;
    if top > 0 && masked[0] >> (8 - top) != 0 {
        return false;
    }
    let mut db: Vec<u8> = masked.iter().zip(mgf1(mgf, hh, masked.len())).map(|(a, b)| a ^ b).collect();
    if top > 0 {
        db[0] &= 0xFF >> top;
    }
    let Some(one) = db.iter().position(|&b| b != 0) else { return false };
    if db[one] != 1 {
        return false;
    }
    let salt = &db[one + 1..];
    if salt_len.map(|l| l != salt.len()).unwrap_or(false) {
        return false;
    }
    h.digest(&[&[0u8; 8], mhash, salt]) == hh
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

/// An RSA private key (PKCS#1 RSAPrivateKey components).
#[derive(Clone, Debug)]
pub struct RsaPrivateKey {
    pub n: BigUint,
    pub e: BigUint,
    pub d: BigUint,
    pub p: BigUint,
    pub q: BigUint,
    pub dp: BigUint,
    pub dq: BigUint,
    pub qinv: BigUint,
}

impl RsaPrivateKey {
    /// Modulus length in bytes.
    pub fn size(&self) -> usize {
        self.n.bits().div_ceil(8)
    }

    /// m^d mod n. With the primes known: CRT, with the message blinded by
    /// a random r^e and all secret-dependent arithmetic in constant time.
    pub fn private_op(&self, m: &BigUint) -> BigUint {
        use super::ct::Field;
        if self.p.is_zero() || self.q.is_zero() {
            let f = Field::new(&self.n);
            return f.to_big(&f.pow(&f.from_big(&m.rem(&self.n)), &self.d, self.n.bits()));
        }
        let (fp, fq, fnn) = (Field::new(&self.p), Field::new(&self.q), Field::new(&self.n));
        // Blinding factor r, its inverse from the CRT of Fermat inverses.
        let k = self.size();
        let r = loop {
            let r = BigUint::from_be(&super::random_bytes(k)).rem(&self.n);
            if !r.is_zero() && !r.rem(&self.p).is_zero() && !r.rem(&self.q).is_zero() {
                break r;
            }
        };
        let rp = r.rem(&self.p).modinv_prime(&self.p);
        let rq = r.rem(&self.q).modinv_prime(&self.q);
        let rinv = rq.add(&self.q.mul(&self.qinv.mod_mul(&rp.mod_sub(&rq.rem(&self.p), &self.p), &self.p)));
        let mb = m.mod_mul(&r.modpow(&self.e, &self.n), &self.n);
        let m1 = fp.pow(&fp.from_big(&mb.rem(&self.p)), &self.dp, self.p.bits());
        let m2 = fq.to_big(&fq.pow(&fq.from_big(&mb.rem(&self.q)), &self.dq, self.q.bits()));
        let m2p = if self.q.bits() <= 32 * self.p.bits().div_ceil(32) { fp.from_big(&m2) } else { fp.from_big(&m2.rem(&self.p)) };
        let h = fp.to_big(&fp.mul(&fp.from_big(&self.qinv), &fp.sub(&m1, &m2p)));
        // s' = m2 + q·h, then unblind.
        let sb = fnn.add(&fnn.from_big(&m2), &fnn.mul(&fnn.from_big(&self.q), &fnn.from_big(&h)));
        fnn.to_big(&fnn.mul(&sb, &fnn.from_big(&rinv)))
    }

    /// RSASSA-PKCS1-v1_5 signature of a precomputed digest.
    pub fn sign_pkcs1(&self, digest: &[u8], digest_info_prefix: &[u8]) -> Option<Vec<u8>> {
        let k = self.size();
        let t_len = digest_info_prefix.len() + digest.len();
        if k < t_len + 11 {
            return None;
        }
        let mut em = vec![0xFFu8; k];
        em[0] = 0;
        em[1] = 1;
        em[k - t_len - 1] = 0;
        em[k - t_len..k - digest.len()].copy_from_slice(digest_info_prefix);
        em[k - digest.len()..].copy_from_slice(digest);
        let sig = self.private_op(&BigUint::from_be(&em)).to_be(k);
        // Guard against faults: the signature must verify.
        verify_pkcs1(&self.n.to_be_min(), &self.e.to_be_min(), &sig, digest, digest_info_prefix).then_some(sig)
    }
}

impl RsaPrivateKey {
    /// RSASSA-PSS signature with MGF1 over the same hash and a salt as
    /// long as the hash (RFC 8017 §8.1.1).
    pub fn sign_pss(&self, mhash: &[u8], h: super::hash::HashAlg) -> Option<Vec<u8>> {
        let k = self.size();
        let em_bits = self.n.bits() - 1;
        let em_len = em_bits.div_ceil(8);
        let hl = h.output_len();
        if em_len < 2 * hl + 2 {
            return None;
        }
        let salt = super::random_bytes(hl);
        let hh = h.digest(&[&[0u8; 8], mhash, &salt]);
        let mut db = vec![0u8; em_len - hl - 1];
        let ps = db.len() - salt.len() - 1;
        db[ps] = 1;
        db[ps + 1..].copy_from_slice(&salt);
        for (d, m) in db.iter_mut().zip(mgf1(h, &hh, em_len - hl - 1)) {
            *d ^= m;
        }
        let top = 8 * em_len - em_bits;
        if top > 0 {
            db[0] &= 0xFF >> top;
        }
        let mut em = db;
        em.extend(&hh);
        em.push(0xbc);
        let sig = self.private_op(&BigUint::from_be(&em)).to_be(k);
        verify_pss(&self.n.to_be_min(), &self.e.to_be_min(), &sig, mhash, h, h, Some(hl)).then_some(sig)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sign_matches_reference_and_verifies() {
        // A test key made of the Mersenne primes 2^521-1 and 2^607-1.
        let one = BigUint::from_u64(1);
        let p = one.shl(521).sub(&one);
        let q = one.shl(607).sub(&one);
        let d = BigUint::from_hex(D_HEX);
        let key = RsaPrivateKey {
            n: p.mul(&q),
            e: BigUint::from_u64(65537),
            dp: d.rem(&p.sub(&one)),
            dq: d.rem(&q.sub(&one)),
            qinv: q.modinv_prime(&p),
            d,
            p,
            q,
        };
        let digest = super::super::sha256(b"sample");
        let sig = key.sign_pkcs1(&digest, digest_info_prefix("sha256").unwrap()).unwrap();
        let hex: String = sig.iter().map(|b| format!("{b:02x}")).collect();
        assert_eq!(hex, SIG_HEX);
        // Without CRT components the plain exponentiation agrees.
        let plain = RsaPrivateKey { p: BigUint::zero(), q: BigUint::zero(), ..key.clone() };
        assert_eq!(plain.sign_pkcs1(&digest, digest_info_prefix("sha256").unwrap()).unwrap(), sig);
        let pss = key.sign_pss(&digest, super::super::hash::HashAlg::Sha256).unwrap();
        assert!(verify_pss(&key.n.to_be_min(), &[1, 0, 1], &pss, &digest, super::super::hash::HashAlg::Sha256, super::super::hash::HashAlg::Sha256, None));
        let mut bad = sig.clone();
        bad[10] ^= 1;
        assert!(!verify_pkcs1(&key.n.to_be_min(), &[1, 0, 1], &bad, &digest, digest_info_prefix("sha256").unwrap()));
    }

    const D_HEX: &str = "2a7fd5802a7fd5802a7fd5802a7fd5802a7fd5802a7fd5802a7fd5802a7fd5802a7fd5802a7fd5802a7fd5802a7fd5802a7fd5802a7fd5802a7fd5802a7fd5802a5555aaaa5555aaaa5555aa0055ffaa0055ffaa0055ffaa0055ffaa0055ffaa0055ffaa0055ffaa0055ffaa0055ffaa0055ffaa0055ffaa0055ffaa0055ffaa0055ffaa0055ffaa0055ffaa01";
    const SIG_HEX: &str = "e67dd70ceed4564b6174105a36bf383d769c8ff1886c5ceaaafcdf7ced5b4972dde17ed4ac89fa5896528436f43e424813dfaf7fbaa023984a3e3338a0be1e7e5bc330718a4c028bc6c399112cae120ca574f77ced3d76adcc717590145f67d11a098093f72d8f3ddc195b9122b68c596a7811f1af7914b6f49bf5e1b817ce20d8341e26df51f4a0a33d8e3df6";
}
