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
        let m = BigUint::from_be(&em);
        let s = if self.p.is_zero() || self.q.is_zero() {
            m.modpow(&self.d, &self.n)
        } else {
            // CRT: s = m2 + q·(qinv·(m1 - m2) mod p).
            let m1 = m.modpow(&self.dp, &self.p);
            let m2 = m.modpow(&self.dq, &self.q);
            let diff = m1.mod_sub(&m2.rem(&self.p), &self.p);
            let hh = self.qinv.mod_mul(&diff, &self.p);
            m2.add(&hh.mul(&self.q))
        };
        let sig = s.to_be(k);
        // Guard against faults: the signature must verify.
        verify_pkcs1(&self.n.to_be_min(), &self.e.to_be_min(), &sig, digest, digest_info_prefix).then_some(sig)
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
        let mut bad = sig.clone();
        bad[10] ^= 1;
        assert!(!verify_pkcs1(&key.n.to_be_min(), &[1, 0, 1], &bad, &digest, digest_info_prefix("sha256").unwrap()));
    }

    const D_HEX: &str = "2a7fd5802a7fd5802a7fd5802a7fd5802a7fd5802a7fd5802a7fd5802a7fd5802a7fd5802a7fd5802a7fd5802a7fd5802a7fd5802a7fd5802a7fd5802a7fd5802a5555aaaa5555aaaa5555aa0055ffaa0055ffaa0055ffaa0055ffaa0055ffaa0055ffaa0055ffaa0055ffaa0055ffaa0055ffaa0055ffaa0055ffaa0055ffaa0055ffaa0055ffaa0055ffaa01";
    const SIG_HEX: &str = "e67dd70ceed4564b6174105a36bf383d769c8ff1886c5ceaaafcdf7ced5b4972dde17ed4ac89fa5896528436f43e424813dfaf7fbaa023984a3e3338a0be1e7e5bc330718a4c028bc6c399112cae120ca574f77ced3d76adcc717590145f67d11a098093f72d8f3ddc195b9122b68c596a7811f1af7914b6f49bf5e1b817ce20d8341e26df51f4a0a33d8e3df6";
}
