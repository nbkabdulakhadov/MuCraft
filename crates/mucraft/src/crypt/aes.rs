//! AES block cipher (FIPS 197) with CBC/ECB helpers.
//!
//! Table-driven implementation: the S-box and the combined
//! SubBytes/ShiftRows/MixColumns lookup tables are derived at compile time
//! from the GF(2^8) definitions in FIPS 197, so no constant tables are
//! transcribed by hand.

// ---------------------------------------------------------------------------
// Compile-time table generation

const fn xtime(x: u8) -> u8 {
    (x << 1) ^ if x & 0x80 != 0 { 0x1b } else { 0 }
}

const fn gmul(mut a: u8, mut b: u8) -> u8 {
    let mut p = 0u8;
    while b != 0 {
        if b & 1 != 0 {
            p ^= a;
        }
        a = xtime(a);
        b >>= 1;
    }
    p
}

/// Multiplicative inverse in GF(2^8) (`x^254`), with 0 mapped to 0.
const fn ginv(x: u8) -> u8 {
    let mut result = 1u8;
    let mut base = x;
    let mut e = 254u32;
    while e != 0 {
        if e & 1 != 0 {
            result = gmul(result, base);
        }
        base = gmul(base, base);
        e >>= 1;
    }
    if x == 0 {
        0
    } else {
        result
    }
}

const fn make_sbox() -> [u8; 256] {
    let mut s = [0u8; 256];
    let mut i = 0;
    while i < 256 {
        let b = ginv(i as u8);
        s[i] = b ^ b.rotate_left(1) ^ b.rotate_left(2) ^ b.rotate_left(3) ^ b.rotate_left(4) ^ 0x63;
        i += 1;
    }
    s
}

const fn make_inv_sbox(sbox: &[u8; 256]) -> [u8; 256] {
    let mut inv = [0u8; 256];
    let mut i = 0;
    while i < 256 {
        inv[sbox[i] as usize] = i as u8;
        i += 1;
    }
    inv
}

/// Encryption tables: `TE[k][x]` is column `k` of MixColumns applied to `S[x]`,
/// packed big-endian (row 0 in the high byte).
const fn make_te(sbox: &[u8; 256]) -> [[u32; 256]; 4] {
    let mut t = [[0u32; 256]; 4];
    let mut i = 0;
    while i < 256 {
        let s = sbox[i];
        let w = (gmul(s, 2) as u32) << 24 | (s as u32) << 16 | (s as u32) << 8 | gmul(s, 3) as u32;
        t[0][i] = w;
        t[1][i] = w.rotate_right(8);
        t[2][i] = w.rotate_right(16);
        t[3][i] = w.rotate_right(24);
        i += 1;
    }
    t
}

/// Decryption tables: InvMixColumns applied to `InvS[x]`.
const fn make_td(inv: &[u8; 256]) -> [[u32; 256]; 4] {
    let mut t = [[0u32; 256]; 4];
    let mut i = 0;
    while i < 256 {
        let s = inv[i];
        let w = (gmul(s, 14) as u32) << 24
            | (gmul(s, 9) as u32) << 16
            | (gmul(s, 13) as u32) << 8
            | gmul(s, 11) as u32;
        t[0][i] = w;
        t[1][i] = w.rotate_right(8);
        t[2][i] = w.rotate_right(16);
        t[3][i] = w.rotate_right(24);
        i += 1;
    }
    t
}

static SBOX: [u8; 256] = make_sbox();
static INV_SBOX: [u8; 256] = make_inv_sbox(&make_sbox());
static TE: [[u32; 256]; 4] = make_te(&make_sbox());
static TD: [[u32; 256]; 4] = make_td(&make_inv_sbox(&make_sbox()));

// ---------------------------------------------------------------------------
// Cipher

/// An expanded AES key (128, 192 or 256 bits) usable for both directions.
#[derive(Clone)]
pub struct Aes {
    ek: [u32; 60],
    dk: [u32; 60],
    rounds: usize,
}

#[inline(always)]
fn sub_word(w: u32) -> u32 {
    (SBOX[(w >> 24) as usize] as u32) << 24
        | (SBOX[(w >> 16 & 0xff) as usize] as u32) << 16
        | (SBOX[(w >> 8 & 0xff) as usize] as u32) << 8
        | SBOX[(w & 0xff) as usize] as u32
}

#[inline(always)]
fn load(block: &[u8; 16]) -> [u32; 4] {
    [
        u32::from_be_bytes([block[0], block[1], block[2], block[3]]),
        u32::from_be_bytes([block[4], block[5], block[6], block[7]]),
        u32::from_be_bytes([block[8], block[9], block[10], block[11]]),
        u32::from_be_bytes([block[12], block[13], block[14], block[15]]),
    ]
}

#[inline(always)]
fn store(s: [u32; 4], block: &mut [u8; 16]) {
    block[0..4].copy_from_slice(&s[0].to_be_bytes());
    block[4..8].copy_from_slice(&s[1].to_be_bytes());
    block[8..12].copy_from_slice(&s[2].to_be_bytes());
    block[12..16].copy_from_slice(&s[3].to_be_bytes());
}

impl Aes {
    /// Expands `key`; returns `None` unless it is 16, 24 or 32 bytes long.
    pub fn new(key: &[u8]) -> Option<Self> {
        let nk = match key.len() {
            16 | 24 | 32 => key.len() / 4,
            _ => return None,
        };
        let rounds = nk + 6;
        let total = 4 * (rounds + 1);
        let mut ek = [0u32; 60];
        for (i, chunk) in key.chunks_exact(4).enumerate() {
            ek[i] = u32::from_be_bytes(chunk.try_into().unwrap());
        }
        let mut rcon: u8 = 1;
        for i in nk..total {
            let mut t = ek[i - 1];
            if i % nk == 0 {
                t = sub_word(t.rotate_left(8)) ^ (rcon as u32) << 24;
                rcon = xtime(rcon);
            } else if nk > 6 && i % nk == 4 {
                t = sub_word(t);
            }
            ek[i] = ek[i - nk] ^ t;
        }
        // Equivalent inverse cipher: reverse round order and apply
        // InvMixColumns to all inner round keys.
        let mut dk = [0u32; 60];
        for r in 0..=rounds {
            for c in 0..4 {
                let w = ek[4 * (rounds - r) + c];
                dk[4 * r + c] = if r == 0 || r == rounds {
                    w
                } else {
                    TD[0][SBOX[(w >> 24) as usize] as usize]
                        ^ TD[1][SBOX[(w >> 16 & 0xff) as usize] as usize]
                        ^ TD[2][SBOX[(w >> 8 & 0xff) as usize] as usize]
                        ^ TD[3][SBOX[(w & 0xff) as usize] as usize]
                };
            }
        }
        Some(Aes { ek, dk, rounds })
    }

    /// Like [`Aes::new`] but never fails: keys of other lengths are
    /// zero-extended to the next valid size (or truncated to 32 bytes).
    pub fn new_lenient(key: &[u8]) -> Self {
        if let Some(aes) = Aes::new(key) {
            return aes;
        }
        let size = match key.len() {
            0..=16 => 16,
            17..=24 => 24,
            _ => 32,
        };
        let mut k = [0u8; 32];
        let n = key.len().min(size);
        k[..n].copy_from_slice(&key[..n]);
        Aes::new(&k[..size]).expect("valid AES key size")
    }

    /// Hands every round key to `f` in the byte order of the standard and
    /// returns the number of rounds.
    pub fn round_keys(&self, mut f: impl FnMut(usize, &[u8; 16])) -> usize {
        for r in 0..=self.rounds {
            let mut k = [0u8; 16];
            store(self.ek[4 * r..4 * r + 4].try_into().unwrap(), &mut k);
            f(r, &k);
        }
        self.rounds
    }

    #[inline(always)]
    fn encrypt_words(&self, s: [u32; 4]) -> [u32; 4] {
        let rk = &self.ek;
        let (t0, t1, t2, t3) = (&TE[0], &TE[1], &TE[2], &TE[3]);
        let mut s0 = s[0] ^ rk[0];
        let mut s1 = s[1] ^ rk[1];
        let mut s2 = s[2] ^ rk[2];
        let mut s3 = s[3] ^ rk[3];
        for r in 1..self.rounds {
            let k = &rk[4 * r..4 * r + 4];
            let n0 = t0[(s0 >> 24) as usize]
                ^ t1[(s1 >> 16 & 0xff) as usize]
                ^ t2[(s2 >> 8 & 0xff) as usize]
                ^ t3[(s3 & 0xff) as usize]
                ^ k[0];
            let n1 = t0[(s1 >> 24) as usize]
                ^ t1[(s2 >> 16 & 0xff) as usize]
                ^ t2[(s3 >> 8 & 0xff) as usize]
                ^ t3[(s0 & 0xff) as usize]
                ^ k[1];
            let n2 = t0[(s2 >> 24) as usize]
                ^ t1[(s3 >> 16 & 0xff) as usize]
                ^ t2[(s0 >> 8 & 0xff) as usize]
                ^ t3[(s1 & 0xff) as usize]
                ^ k[2];
            let n3 = t0[(s3 >> 24) as usize]
                ^ t1[(s0 >> 16 & 0xff) as usize]
                ^ t2[(s1 >> 8 & 0xff) as usize]
                ^ t3[(s2 & 0xff) as usize]
                ^ k[3];
            s0 = n0;
            s1 = n1;
            s2 = n2;
            s3 = n3;
        }
        let k = &rk[4 * self.rounds..4 * self.rounds + 4];
        let last = |a: u32, b: u32, c: u32, d: u32| {
            (SBOX[(a >> 24) as usize] as u32) << 24
                | (SBOX[(b >> 16 & 0xff) as usize] as u32) << 16
                | (SBOX[(c >> 8 & 0xff) as usize] as u32) << 8
                | SBOX[(d & 0xff) as usize] as u32
        };
        [
            last(s0, s1, s2, s3) ^ k[0],
            last(s1, s2, s3, s0) ^ k[1],
            last(s2, s3, s0, s1) ^ k[2],
            last(s3, s0, s1, s2) ^ k[3],
        ]
    }

    #[inline(always)]
    fn decrypt_words(&self, s: [u32; 4]) -> [u32; 4] {
        let rk = &self.dk;
        let (t0, t1, t2, t3) = (&TD[0], &TD[1], &TD[2], &TD[3]);
        let mut s0 = s[0] ^ rk[0];
        let mut s1 = s[1] ^ rk[1];
        let mut s2 = s[2] ^ rk[2];
        let mut s3 = s[3] ^ rk[3];
        for r in 1..self.rounds {
            let k = &rk[4 * r..4 * r + 4];
            let n0 = t0[(s0 >> 24) as usize]
                ^ t1[(s3 >> 16 & 0xff) as usize]
                ^ t2[(s2 >> 8 & 0xff) as usize]
                ^ t3[(s1 & 0xff) as usize]
                ^ k[0];
            let n1 = t0[(s1 >> 24) as usize]
                ^ t1[(s0 >> 16 & 0xff) as usize]
                ^ t2[(s3 >> 8 & 0xff) as usize]
                ^ t3[(s2 & 0xff) as usize]
                ^ k[1];
            let n2 = t0[(s2 >> 24) as usize]
                ^ t1[(s1 >> 16 & 0xff) as usize]
                ^ t2[(s0 >> 8 & 0xff) as usize]
                ^ t3[(s3 & 0xff) as usize]
                ^ k[2];
            let n3 = t0[(s3 >> 24) as usize]
                ^ t1[(s2 >> 16 & 0xff) as usize]
                ^ t2[(s1 >> 8 & 0xff) as usize]
                ^ t3[(s0 & 0xff) as usize]
                ^ k[3];
            s0 = n0;
            s1 = n1;
            s2 = n2;
            s3 = n3;
        }
        let k = &rk[4 * self.rounds..4 * self.rounds + 4];
        let last = |a: u32, b: u32, c: u32, d: u32| {
            (INV_SBOX[(a >> 24) as usize] as u32) << 24
                | (INV_SBOX[(b >> 16 & 0xff) as usize] as u32) << 16
                | (INV_SBOX[(c >> 8 & 0xff) as usize] as u32) << 8
                | INV_SBOX[(d & 0xff) as usize] as u32
        };
        [
            last(s0, s3, s2, s1) ^ k[0],
            last(s1, s0, s3, s2) ^ k[1],
            last(s2, s1, s0, s3) ^ k[2],
            last(s3, s2, s1, s0) ^ k[3],
        ]
    }

    /// Encrypts one 16-byte block in place.
    pub fn encrypt_block(&self, block: &mut [u8; 16]) {
        let out = self.encrypt_words(load(block));
        store(out, block);
    }

    /// Decrypts one 16-byte block in place.
    pub fn decrypt_block(&self, block: &mut [u8; 16]) {
        let out = self.decrypt_words(load(block));
        store(out, block);
    }

    /// CBC-encrypts the whole 16-byte blocks of `data` in place (a trailing
    /// partial block is left untouched). Returns the last ciphertext block,
    /// i.e. the chaining value for a continuation.
    pub fn cbc_encrypt_in_place(&self, iv: &[u8; 16], data: &mut [u8]) -> [u8; 16] {
        let mut prev = load(iv);
        for chunk in data.chunks_exact_mut(16) {
            let block: &mut [u8; 16] = chunk.try_into().unwrap();
            let p = load(block);
            prev = self.encrypt_words([p[0] ^ prev[0], p[1] ^ prev[1], p[2] ^ prev[2], p[3] ^ prev[3]]);
            store(prev, block);
        }
        let mut out = [0u8; 16];
        store(prev, &mut out);
        out
    }

    /// CBC-decrypts the whole 16-byte blocks of `data` in place (a trailing
    /// partial block is left untouched). Returns the last ciphertext block,
    /// i.e. the chaining value for a continuation.
    pub fn cbc_decrypt_in_place(&self, iv: &[u8; 16], data: &mut [u8]) -> [u8; 16] {
        let mut prev = load(iv);
        for chunk in data.chunks_exact_mut(16) {
            let block: &mut [u8; 16] = chunk.try_into().unwrap();
            let c = load(block);
            let d = self.decrypt_words(c);
            store([d[0] ^ prev[0], d[1] ^ prev[1], d[2] ^ prev[2], d[3] ^ prev[3]], block);
            prev = c;
        }
        let mut out = [0u8; 16];
        store(prev, &mut out);
        out
    }
}

// ---------------------------------------------------------------------------
// Convenience functions

/// Removes PKCS#7-style padding if the last byte is a plausible pad length
/// (1..=16 and not longer than the data); otherwise leaves `data` unchanged.
pub fn strip_pkcs7(data: &mut Vec<u8>) {
    if let Some(&last) = data.last() {
        let n = last as usize;
        if (1..=16).contains(&n) && n <= data.len() {
            data.truncate(data.len() - n);
        }
    }
}

/// AES-CBC decryption. `key` should be 16, 24 or 32 bytes (other lengths are
/// zero-extended/truncated, see [`Aes::new_lenient`]). A trailing partial
/// block is discarded. With `strip_padding`, PKCS#7 padding is removed when
/// plausible and silently kept otherwise.
pub fn aes_cbc_decrypt(key: &[u8], iv: &[u8; 16], data: &[u8], strip_padding: bool) -> Vec<u8> {
    let aes = Aes::new_lenient(key);
    let mut out = data[..data.len() / 16 * 16].to_vec();
    aes.cbc_decrypt_in_place(iv, &mut out);
    if strip_padding {
        strip_pkcs7(&mut out);
    }
    out
}

/// AES-CBC encryption. With `pad`, PKCS#7 padding (1..=16 bytes) is always
/// appended; without it, a trailing partial block is zero-filled.
pub fn aes_cbc_encrypt(key: &[u8], iv: &[u8; 16], data: &[u8], pad: bool) -> Vec<u8> {
    let aes = Aes::new_lenient(key);
    let mut out = Vec::with_capacity(data.len() + 16);
    out.extend_from_slice(data);
    if pad {
        let n = 16 - data.len() % 16;
        out.resize(data.len() + n, n as u8);
    } else if out.len() % 16 != 0 {
        out.resize(out.len().div_ceil(16) * 16, 0);
    }
    aes.cbc_encrypt_in_place(iv, &mut out);
    out
}

/// Encrypts a single block (ECB).
pub fn aes_ecb_encrypt_block(key: &[u8], block: &[u8; 16]) -> [u8; 16] {
    let mut b = *block;
    Aes::new_lenient(key).encrypt_block(&mut b);
    b
}

/// Decrypts a single block (ECB).
pub fn aes_ecb_decrypt_block(key: &[u8], block: &[u8; 16]) -> [u8; 16] {
    let mut b = *block;
    Aes::new_lenient(key).decrypt_block(&mut b);
    b
}

#[cfg(test)]
mod tests {
    use super::*;

    fn unhex(s: &str) -> Vec<u8> {
        (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap()).collect()
    }

    fn block(s: &str) -> [u8; 16] {
        unhex(s).try_into().unwrap()
    }

    #[test]
    fn sbox_spot_checks() {
        // FIPS 197 Figure 7 / Figure 14.
        assert_eq!(SBOX[0x00], 0x63);
        assert_eq!(SBOX[0x53], 0xed);
        assert_eq!(SBOX[0xff], 0x16);
        assert_eq!(INV_SBOX[0x63], 0x00);
        assert_eq!(INV_SBOX[0xed], 0x53);
    }

    #[test]
    fn fips197_appendix_b() {
        let key = unhex("2b7e151628aed2a6abf7158809cf4f3c");
        let pt = block("3243f6a8885a308d313198a2e0370734");
        let ct = aes_ecb_encrypt_block(&key, &pt);
        assert_eq!(ct, block("3925841d02dc09fbdc118597196a0b32"));
        assert_eq!(aes_ecb_decrypt_block(&key, &ct), pt);
    }

    #[test]
    fn fips197_appendix_c() {
        let pt = block("00112233445566778899aabbccddeeff");
        let cases = [
            ("000102030405060708090a0b0c0d0e0f", "69c4e0d86a7b0430d8cdb78070b4c55a"),
            ("000102030405060708090a0b0c0d0e0f1011121314151617", "dda97ca4864cdfe06eaf70a0ec0d7191"),
            (
                "000102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f",
                "8ea2b7ca516745bfeafc49904b496089",
            ),
        ];
        for (key, expected) in cases {
            let key = unhex(key);
            let ct = aes_ecb_encrypt_block(&key, &pt);
            assert_eq!(ct, block(expected), "encrypt, key len {}", key.len());
            assert_eq!(aes_ecb_decrypt_block(&key, &ct), pt, "decrypt, key len {}", key.len());
        }
    }

    #[test]
    fn sp800_38a_cbc_aes128() {
        let key = unhex("2b7e151628aed2a6abf7158809cf4f3c");
        let iv = block("000102030405060708090a0b0c0d0e0f");
        let pt = unhex(concat!(
            "6bc1bee22e409f96e93d7e117393172a",
            "ae2d8a571e03ac9c9eb76fac45af8e51",
            "30c81c46a35ce411e5fbc1191a0a52ef",
            "f69f2445df4f9b17ad2b417be66c3710"
        ));
        let ct = unhex(concat!(
            "7649abac8119b246cee98e9b12e9197d",
            "5086cb9b507219ee95db113a917678b2",
            "73bed6b8e3c1743b7116e69e22229516",
            "3ff1caa1681fac09120eca307586e1a7"
        ));
        assert_eq!(aes_cbc_encrypt(&key, &iv, &pt, false), ct);
        assert_eq!(aes_cbc_decrypt(&key, &iv, &ct, false), pt);
    }

    #[test]
    fn cbc_padding_round_trip_and_tolerance() {
        let key = [7u8; 32];
        let iv = [9u8; 16];
        for len in [0usize, 1, 15, 16, 17, 31, 32, 100] {
            let data: Vec<u8> = (0..len).map(|i| i as u8).collect();
            let ct = aes_cbc_encrypt(&key, &iv, &data, true);
            assert_eq!(ct.len(), (len / 16 + 1) * 16);
            assert_eq!(aes_cbc_decrypt(&key, &iv, &ct, true), data);
            // A trailing partial block is ignored rather than rejected.
            let mut ragged = ct.clone();
            ragged.extend_from_slice(&[1, 2, 3]);
            assert_eq!(aes_cbc_decrypt(&key, &iv, &ragged, true), data);
        }
        // Implausible padding byte: data is kept as is.
        let plain = [0xAAu8; 16];
        let ct = aes_cbc_encrypt(&key, &iv, &plain, false);
        assert_eq!(aes_cbc_decrypt(&key, &iv, &ct, true), plain);
        assert!(aes_cbc_decrypt(&key, &iv, &[1, 2, 3], true).is_empty());
    }
}
