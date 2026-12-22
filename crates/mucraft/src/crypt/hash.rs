//! Hash algorithm selection, HMAC (RFC 2104), PBKDF2 (RFC 8018) and the
//! PKCS#12 key derivation function (RFC 7292 appendix B).

use super::{Sha1, Sha256, Sha384, Sha512};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HashAlg {
    Sha1,
    Sha256,
    Sha384,
    Sha512,
}

enum State {
    S1(Sha1),
    S256(Sha256),
    S384(Sha384),
    S512(Sha512),
}

/// An incremental hash of a chosen algorithm.
pub struct Hasher(State);

impl Hasher {
    pub fn new(alg: HashAlg) -> Hasher {
        Hasher(match alg {
            HashAlg::Sha1 => State::S1(Sha1::new()),
            HashAlg::Sha256 => State::S256(Sha256::new()),
            HashAlg::Sha384 => State::S384(Sha384::new()),
            HashAlg::Sha512 => State::S512(Sha512::new()),
        })
    }

    pub fn update(&mut self, d: &[u8]) {
        match &mut self.0 {
            State::S1(h) => h.update(d),
            State::S256(h) => h.update(d),
            State::S384(h) => h.update(d),
            State::S512(h) => h.update(d),
        }
    }

    pub fn finish(self) -> Vec<u8> {
        match self.0 {
            State::S1(h) => h.finalize().to_vec(),
            State::S256(h) => h.finalize().to_vec(),
            State::S384(h) => h.finalize().to_vec(),
            State::S512(h) => h.finalize().to_vec(),
        }
    }
}

impl HashAlg {
    /// From a digest-algorithm OID (or an RSA/ECDSA-with-hash OID).
    pub fn from_oid(oid: &str) -> Option<HashAlg> {
        Some(match oid {
            "1.3.14.3.2.26" | "1.2.840.113549.1.1.5" | "1.2.840.10045.4.1" | "1.2.840.113549.2.7" => HashAlg::Sha1,
            "2.16.840.1.101.3.4.2.1" | "1.2.840.113549.1.1.11" | "1.2.840.10045.4.3.2" | "1.2.840.113549.2.9" => HashAlg::Sha256,
            "2.16.840.1.101.3.4.2.2" | "1.2.840.113549.1.1.12" | "1.2.840.10045.4.3.3" | "1.2.840.113549.2.10" => HashAlg::Sha384,
            "2.16.840.1.101.3.4.2.3" | "1.2.840.113549.1.1.13" | "1.2.840.10045.4.3.4" | "1.2.840.113549.2.11" => HashAlg::Sha512,
            _ => return None,
        })
    }

    pub fn from_name(n: &str) -> Option<HashAlg> {
        Some(match n.to_ascii_lowercase().replace('-', "").as_str() {
            "sha1" => HashAlg::Sha1,
            "sha256" => HashAlg::Sha256,
            "sha384" => HashAlg::Sha384,
            "sha512" => HashAlg::Sha512,
            _ => return None,
        })
    }

    pub fn name(self) -> &'static str {
        match self {
            HashAlg::Sha1 => "sha1",
            HashAlg::Sha256 => "sha256",
            HashAlg::Sha384 => "sha384",
            HashAlg::Sha512 => "sha512",
        }
    }

    /// The digest algorithm OID.
    pub fn oid(self) -> &'static str {
        match self {
            HashAlg::Sha1 => "1.3.14.3.2.26",
            HashAlg::Sha256 => "2.16.840.1.101.3.4.2.1",
            HashAlg::Sha384 => "2.16.840.1.101.3.4.2.2",
            HashAlg::Sha512 => "2.16.840.1.101.3.4.2.3",
        }
    }

    pub fn output_len(self) -> usize {
        match self {
            HashAlg::Sha1 => 20,
            HashAlg::Sha256 => 32,
            HashAlg::Sha384 => 48,
            HashAlg::Sha512 => 64,
        }
    }

    pub fn block_len(self) -> usize {
        match self {
            HashAlg::Sha1 | HashAlg::Sha256 => 64,
            HashAlg::Sha384 | HashAlg::Sha512 => 128,
        }
    }

    pub fn digest(self, parts: &[&[u8]]) -> Vec<u8> {
        let mut h = Hasher::new(self);
        for p in parts {
            h.update(p);
        }
        h.finish()
    }
}

pub fn hmac(alg: HashAlg, key: &[u8], parts: &[&[u8]]) -> Vec<u8> {
    let bl = alg.block_len();
    let mut k = if key.len() > bl { alg.digest(&[key]) } else { key.to_vec() };
    k.resize(bl, 0);
    let ipad: Vec<u8> = k.iter().map(|b| b ^ 0x36).collect();
    let opad: Vec<u8> = k.iter().map(|b| b ^ 0x5c).collect();
    let mut inner = Hasher::new(alg);
    inner.update(&ipad);
    for p in parts {
        inner.update(p);
    }
    let ih = inner.finish();
    alg.digest(&[&opad, &ih])
}

/// HKDF-Extract (RFC 5869).
pub fn hkdf_extract(alg: HashAlg, salt: &[u8], ikm: &[u8]) -> Vec<u8> {
    hmac(alg, salt, &[ikm])
}

/// HKDF-Expand (RFC 5869): `len` bytes, at most 255 times the hash's length.
pub fn hkdf_expand(alg: HashAlg, prk: &[u8], info: &[u8], len: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(len + alg.output_len());
    let mut t = Vec::new();
    for i in 1..=len.div_ceil(alg.output_len()) {
        t = hmac(alg, prk, &[&t, info, &[i as u8]]);
        out.extend_from_slice(&t);
    }
    out.truncate(len);
    out
}

pub fn pbkdf2(alg: HashAlg, password: &[u8], salt: &[u8], iterations: u32, len: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(len);
    let mut block = 1u32;
    while out.len() < len {
        let mut u = hmac(alg, password, &[salt, &block.to_be_bytes()]);
        let mut t = u.clone();
        for _ in 1..iterations {
            u = hmac(alg, password, &[&u]);
            for (a, b) in t.iter_mut().zip(&u) {
                *a ^= b;
            }
        }
        out.extend_from_slice(&t);
        block += 1;
    }
    out.truncate(len);
    out
}

/// PKCS#12 password-based key derivation. `id` is 1 (key), 2 (IV) or 3 (MAC
/// key); `password` is the BMPString form with its two-byte terminator.
pub fn pkcs12_kdf(alg: HashAlg, password: &[u8], salt: &[u8], id: u8, iterations: u32, len: usize) -> Vec<u8> {
    let v = alg.block_len();
    let u = alg.output_len();
    let d = vec![id; v];
    let fill = |src: &[u8]| -> Vec<u8> {
        if src.is_empty() {
            return Vec::new();
        }
        let n = v * src.len().div_ceil(v);
        (0..n).map(|i| src[i % src.len()]).collect()
    };
    let mut i_buf = fill(salt);
    i_buf.extend(fill(password));
    let mut out = Vec::with_capacity(len);
    while out.len() < len {
        let mut a = alg.digest(&[&d, &i_buf]);
        for _ in 1..iterations {
            a = alg.digest(&[&a]);
        }
        out.extend_from_slice(&a[..u.min(len - out.len())]);
        if out.len() >= len {
            break;
        }
        // B = A repeated to v bytes; each v-byte block of I += B + 1.
        let b: Vec<u8> = (0..v).map(|k| a[k % u]).collect();
        for chunk in i_buf.chunks_mut(v) {
            let mut carry = 1u16;
            for k in (0..v).rev() {
                let s = chunk[k] as u16 + b[k] as u16 + carry;
                chunk[k] = s as u8;
                carry = s >> 8;
            }
        }
    }
    out
}

/// The PKCS#12 BMPString form of a password (UTF-16BE plus two zero bytes).
pub fn bmp_password(p: &str) -> Vec<u8> {
    let mut v: Vec<u8> = p.encode_utf16().flat_map(|c| c.to_be_bytes()).collect();
    v.extend_from_slice(&[0, 0]);
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(b: &[u8]) -> String {
        b.iter().map(|x| format!("{x:02x}")).collect()
    }

    /// Test cases 1 and 3 of RFC 5869.
    #[test]
    fn hkdf() {
        use crate::crypt::aead::tests::hex;
        let ikm = [0x0b; 22];
        let prk = hkdf_extract(HashAlg::Sha256, &hex("000102030405060708090a0b0c"), &ikm);
        assert_eq!(prk, hex("077709362c2e32df0ddc3f0dc47bba6390b6c73bb50f9c3122ec844ad7c2b3e5"));
        let okm = hkdf_expand(HashAlg::Sha256, &prk, &hex("f0f1f2f3f4f5f6f7f8f9"), 42);
        assert_eq!(okm, hex("3cb25f25faacd57a90434f64d0362f2a2d2d0a90cf1a5a4c5db02d56ecc4c5bf34007208d5b887185865"));
        let okm = hkdf_expand(HashAlg::Sha256, &hkdf_extract(HashAlg::Sha256, &[], &ikm), &[], 42);
        assert_eq!(okm, hex("8da4e775a563c18f715f802a063c5a31b8a11f5c5ee1879ec3454e5f3c738d2d9d201395faa4b61a96c8"));
    }

    #[test]
    fn hmac_rfc4231_case2() {
        let m = hmac(HashAlg::Sha256, b"Jefe", &[b"what do ya want for nothing?"]);
        assert_eq!(hex(&m), "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843");
        let m = hmac(HashAlg::Sha512, b"Jefe", &[b"what do ya want ", b"for nothing?"]);
        assert!(hex(&m).starts_with("164b7a7bfcf819e2e395fbe73b56e0a387bd64222e831fd610270cd7ea250554"));
    }

    #[test]
    fn pbkdf2_rfc6070() {
        assert_eq!(hex(&pbkdf2(HashAlg::Sha1, b"password", b"salt", 2, 20)), "ea6c014dc72d6f8ccd1ed92ace1d41f0d8de8957");
        assert_eq!(hex(&pbkdf2(HashAlg::Sha1, b"password", b"salt", 4096, 20)), "4b007901b765489abead49d926f721d065a429c1");
    }
}
