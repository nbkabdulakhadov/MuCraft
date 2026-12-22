//! Authenticated encryption for TLS 1.3: AES-GCM (NIST SP 800-38D) and
//! ChaCha20-Poly1305 (RFC 8439), both with 12-byte nonces and 16-byte tags.
//! AES-GCM uses the processor's AES and carry-less multiplication where it
//! has them.

use super::Aes;

pub const TAG: usize = 16;

pub enum Aead {
    Gcm(Box<Gcm>),
    ChaCha([u32; 8]),
}

impl Aead {
    /// AES-GCM with a key of 16 or 32 bytes.
    pub fn aes_gcm(key: &[u8]) -> Option<Aead> {
        let aes = Aes::new(key)?;
        let mut h = [0u8; 16];
        aes.encrypt_block(&mut h);
        Some(Aead::Gcm(Box::new(Gcm { h: twist(u128::from_be_bytes(h)), aes })))
    }

    pub fn chacha20_poly1305(key: &[u8]) -> Option<Aead> {
        let key: &[u8; 32] = key.try_into().ok()?;
        Some(Aead::ChaCha(std::array::from_fn(|i| u32::from_le_bytes(key[i * 4..i * 4 + 4].try_into().unwrap()))))
    }

    /// Encrypts `buf` from `start` on and appends the tag.
    pub fn seal(&self, nonce: &[u8; 12], aad: &[u8], buf: &mut Vec<u8>, start: usize) {
        let data = &mut buf[start..];
        let tag = match self {
            Aead::Gcm(g) => g.run(nonce, aad, data, true),
            Aead::ChaCha(k) => {
                chacha20(k, 1, nonce, data);
                poly_tag(k, nonce, aad, data)
            }
        };
        buf.extend_from_slice(&tag);
    }

    /// Decrypts `buf`, which ends with the tag, in place. Returns the length
    /// of the plain text, or `None` when the tag is wrong.
    pub fn open(&self, nonce: &[u8; 12], aad: &[u8], buf: &mut [u8]) -> Option<usize> {
        let n = buf.len().checked_sub(TAG)?;
        let (data, tag) = buf.split_at_mut(n);
        let good = match self {
            Aead::Gcm(g) => g.run(nonce, aad, data, false),
            Aead::ChaCha(k) => {
                let t = poly_tag(k, nonce, aad, data);
                chacha20(k, 1, nonce, data);
                t
            }
        };
        if !same(&good, tag) {
            data.fill(0);
            return None;
        }
        Some(n)
    }
}

/// Compares in a time that does not depend on where the bytes differ.
pub fn same(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && std::hint::black_box(a.iter().zip(b).fold(0, |d, (x, y)| d | (x ^ y))) == 0
}

/// Whether AES-GCM runs on the processor's own instructions.
pub fn fast_aes() -> bool {
    #[cfg(target_arch = "x86_64")]
    {
        return std::arch::is_x86_feature_detected!("aes") && std::arch::is_x86_feature_detected!("pclmulqdq") && std::arch::is_x86_feature_detected!("ssse3");
    }
    #[allow(unreachable_code)]
    false
}

// ---------------------------------------------------------------------------
// AES-GCM

pub struct Gcm {
    aes: Aes,
    /// The hash key times x, which saves a shift in every product.
    h: u128,
}

/// h·x in GHASH's field, whose bits run from the highest to the lowest.
fn twist(h: u128) -> u128 {
    (h << 1) ^ (((h >> 127).wrapping_neg()) & 0xc200_0000_0000_0000_0000_0000_0000_0001)
}

/// The product of two polynomials over GF(2), without a table.
fn clmul(a: u64, b: u64) -> u128 {
    // Every fourth bit is kept, so sums of up to 15 bits do not mix.
    const M: [u64; 4] = [0x1111_1111_1111_1111, 0x2222_2222_2222_2222, 0x4444_4444_4444_4444, 0x8888_8888_8888_8888];
    let low = |x: u64, y: u64| {
        let (x, y) = (M.map(|m| x & m), M.map(|m| y & m));
        let mut r = 0;
        for i in 0..4 {
            let mut z = 0u64;
            for j in 0..4 {
                z ^= x[j].wrapping_mul(y[(4 + i - j) % 4]);
            }
            r |= z & M[i];
        }
        r
    };
    let high = low(a.reverse_bits(), b.reverse_bits()).reverse_bits() >> 1;
    (high as u128) << 64 | low(a, b) as u128
}

/// a·b for a twisted b.
fn ghash_mul(a: u128, b: u128) -> u128 {
    let (a1, a0, b1, b0) = ((a >> 64) as u64, a as u64, (b >> 64) as u64, b as u64);
    let (lo, hi) = (clmul(a0, b0), clmul(a1, b1));
    let mid = clmul(a0 ^ a1, b0 ^ b1) ^ lo ^ hi;
    let (mut lo, hi) = (lo ^ (mid << 64), hi ^ (mid >> 64));
    for _ in 0..2 {
        let l = (lo as u64) as u128;
        lo = lo.rotate_left(64) ^ (l << 63) ^ (l << 62) ^ (l << 57);
    }
    hi ^ lo
}

impl Gcm {
    fn run(&self, nonce: &[u8; 12], aad: &[u8], data: &mut [u8], seal: bool) -> [u8; TAG] {
        let mut counter = [0u8; 16];
        counter[..12].copy_from_slice(nonce);
        counter[15] = 1;
        #[cfg(target_arch = "x86_64")]
        if fast_aes() {
            // SAFETY: the processor has AES, PCLMULQDQ and SSSE3.
            return unsafe { x86::run(&self.aes, self.h, u128::from_be_bytes(counter), aad, data, seal) };
        }
        let mut y = 0u128;
        let mut hash = |d: &[u8]| {
            for c in d.chunks(16) {
                let mut b = [0u8; 16];
                b[..c.len()].copy_from_slice(c);
                y = ghash_mul(y ^ u128::from_be_bytes(b), self.h);
            }
        };
        hash(aad);
        if !seal {
            hash(data);
        }
        let first = u128::from_be_bytes(counter);
        for (i, c) in data.chunks_mut(16).enumerate() {
            let mut k = (first + 1 + i as u128).to_be_bytes();
            self.aes.encrypt_block(&mut k);
            c.iter_mut().zip(k).for_each(|(d, k)| *d ^= k);
        }
        if seal {
            hash(data);
        }
        hash(&((aad.len() as u128 * 8) << 64 | data.len() as u128 * 8).to_be_bytes());
        self.aes.encrypt_block(&mut counter);
        (y ^ u128::from_be_bytes(counter)).to_be_bytes()
    }
}

#[cfg(target_arch = "x86_64")]
mod x86 {
    use super::{Aes, TAG};
    use std::arch::x86_64::*;

    const WIDE: usize = 8;

    #[inline(always)]
    unsafe fn load(v: u128) -> __m128i {
        _mm_loadu_si128(&v as *const u128 as *const __m128i)
    }

    #[inline(always)]
    unsafe fn store(v: __m128i) -> u128 {
        let mut o = 0u128;
        _mm_storeu_si128(&mut o as *mut u128 as *mut __m128i, v);
        o
    }

    /// The sum of the products x[i]·h[i], reduced once.
    #[target_feature(enable = "aes,pclmulqdq,ssse3")]
    unsafe fn dot(x: &[__m128i], h: &[__m128i]) -> __m128i {
        let (mut lo, mut mid, mut hi) = (_mm_setzero_si128(), _mm_setzero_si128(), _mm_setzero_si128());
        for (&a, &b) in x.iter().zip(h) {
            lo = _mm_xor_si128(lo, _mm_clmulepi64_si128(a, b, 0x00));
            hi = _mm_xor_si128(hi, _mm_clmulepi64_si128(a, b, 0x11));
            mid = _mm_xor_si128(mid, _mm_xor_si128(_mm_clmulepi64_si128(a, b, 0x01), _mm_clmulepi64_si128(a, b, 0x10)));
        }
        lo = _mm_xor_si128(lo, _mm_slli_si128(mid, 8));
        hi = _mm_xor_si128(hi, _mm_srli_si128(mid, 8));
        let poly = _mm_set_epi64x(0, 0xc200_0000_0000_0000u64 as i64);
        for _ in 0..2 {
            lo = _mm_xor_si128(_mm_shuffle_epi32(lo, 0x4e), _mm_clmulepi64_si128(lo, poly, 0x00));
        }
        _mm_xor_si128(hi, lo)
    }

    /// GHASH of `d`, zero-padded to whole blocks, after `y`. `h` holds the
    /// powers of the hash key from the highest to the first.
    #[target_feature(enable = "aes,pclmulqdq,ssse3")]
    unsafe fn hash(mut y: __m128i, h: &[__m128i; WIDE], d: &[u8]) -> __m128i {
        for c in d.chunks(16 * WIDE) {
            let mut x = [_mm_setzero_si128(); WIDE];
            let n = c.len().div_ceil(16);
            for (x, b) in x.iter_mut().zip(c.chunks(16)) {
                let mut p = [0u8; 16];
                p[..b.len()].copy_from_slice(b);
                *x = load(u128::from_be_bytes(p));
            }
            x[0] = _mm_xor_si128(x[0], y);
            y = dot(&x[..n], &h[WIDE - n..]);
        }
        y
    }

    #[target_feature(enable = "aes,pclmulqdq,ssse3")]
    pub unsafe fn run(aes: &Aes, h: u128, counter: u128, aad: &[u8], data: &mut [u8], seal: bool) -> [u8; TAG] {
        let mut keys = [_mm_setzero_si128(); 15];
        let rounds = aes.round_keys(|i, k| keys[i] = _mm_loadu_si128(k.as_ptr() as *const __m128i));
        let mut powers = [load(h); WIDE];
        for i in (0..WIDE - 1).rev() {
            powers[i] = dot(&[powers[i + 1]], &[powers[WIDE - 1]]);
        }
        let swap = _mm_set_epi8(0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15);
        let stream = |from: u128| {
            let mut s: [__m128i; WIDE] = std::array::from_fn(|i| _mm_xor_si128(_mm_shuffle_epi8(load(from + i as u128), swap), keys[0]));
            for k in &keys[1..rounds] {
                s.iter_mut().for_each(|s| *s = _mm_aesenc_si128(*s, *k));
            }
            s.map(|s| _mm_aesenclast_si128(s, keys[rounds]))
        };
        let mut y = hash(_mm_setzero_si128(), &powers, aad);
        let mut at = counter + 1;
        for c in data.chunks_mut(16 * WIDE) {
            if !seal {
                y = hash(y, &powers, c);
            }
            let s = stream(at);
            at += WIDE as u128;
            if c.len() == 16 * WIDE {
                for (b, s) in c.chunks_exact_mut(16).zip(s) {
                    let p = b.as_mut_ptr() as *mut __m128i;
                    _mm_storeu_si128(p, _mm_xor_si128(_mm_loadu_si128(p), s));
                }
            } else {
                for (b, s) in c.chunks_mut(16).zip(s) {
                    b.iter_mut().zip(store(s).to_le_bytes()).for_each(|(b, s)| *b ^= s);
                }
            }
            if seal {
                y = hash(y, &powers, c);
            }
        }
        y = hash(y, &powers, &((aad.len() as u128 * 8) << 64 | data.len() as u128 * 8).to_be_bytes());
        let last = store(stream(counter)[0]).swap_bytes();
        (store(y) ^ last).to_be_bytes()
    }
}

// ---------------------------------------------------------------------------
// ChaCha20-Poly1305

/// How many blocks are made at once.
const LANES: usize = 8;

#[inline(always)]
fn chacha_blocks(key: &[u32; 8], counter: u32, nonce: &[u8; 12]) -> [[u32; LANES]; 16] {
    let n = |i: usize| u32::from_le_bytes(nonce[i..i + 4].try_into().unwrap());
    let first = [
        0x61707865, 0x3320646e, 0x79622d32, 0x6b206574, key[0], key[1], key[2], key[3], key[4], key[5], key[6], key[7], counter, n(0), n(4), n(8),
    ];
    let mut start = first.map(|w| [w; LANES]);
    for (i, c) in start[12].iter_mut().enumerate() {
        *c = c.wrapping_add(i as u32);
    }
    let mut s = start;
    let mut quarter = |a: usize, b: usize, c: usize, d: usize| {
        for (x, y, z, r) in [(a, b, d, 16), (c, d, b, 12), (a, b, d, 8), (c, d, b, 7)] {
            for l in 0..LANES {
                s[x][l] = s[x][l].wrapping_add(s[y][l]);
            }
            for l in 0..LANES {
                s[z][l] = (s[z][l] ^ s[x][l]).rotate_left(r);
            }
        }
    };
    for _ in 0..10 {
        for i in 0..4 {
            quarter(i, 4 + i, 8 + i, 12 + i);
        }
        for i in 0..4 {
            quarter(i, 4 + (i + 1) % 4, 8 + (i + 2) % 4, 12 + (i + 3) % 4);
        }
    }
    for (s, f) in s.iter_mut().zip(start) {
        for l in 0..LANES {
            s[l] = s[l].wrapping_add(f[l]);
        }
    }
    s
}

crate::util::wide! {
    fn chacha20(key: &[u32; 8], counter: u32, nonce: &[u8; 12], data: &mut [u8]) {
        for (i, c) in data.chunks_mut(64 * LANES).enumerate() {
            let s = chacha_blocks(key, counter.wrapping_add((i * LANES) as u32), nonce);
            for (l, b) in c.chunks_mut(64).enumerate() {
                for (w, d) in b.chunks_mut(4).enumerate() {
                    d.iter_mut().zip(s[w][l].to_le_bytes()).for_each(|(d, k)| *d ^= k);
                }
            }
        }
    }
}

fn poly_tag(key: &[u32; 8], nonce: &[u8; 12], aad: &[u8], data: &[u8]) -> [u8; TAG] {
    let mut otk = [0u8; 32];
    chacha20(key, 0, nonce, &mut otk);
    let mut p = Poly1305::new(&otk);
    let padded = |p: &mut Poly1305, d: &[u8]| {
        let whole = d.len() / 16 * 16;
        p.blocks(&d[..whole]);
        if whole < d.len() {
            let mut b = [0u8; 16];
            b[..d.len() - whole].copy_from_slice(&d[whole..]);
            p.blocks(&b);
        }
    };
    padded(&mut p, aad);
    padded(&mut p, data);
    p.blocks(&(aad.len() as u128 | (data.len() as u128) << 64).to_le_bytes());
    p.finish()
}

/// Poly1305 with numbers of 130 bits in limbs of 44, 44 and 42 bits.
struct Poly1305 {
    r: [u64; 3],
    h: [u64; 3],
    s: u128,
}

const M44: u64 = (1 << 44) - 1;
const M42: u64 = (1 << 42) - 1;

impl Poly1305 {
    fn new(key: &[u8; 32]) -> Poly1305 {
        let r = u128::from_le_bytes(key[..16].try_into().unwrap()) & 0x0fff_fffc_0fff_fffc_0fff_fffc_0fff_ffff;
        Poly1305 { r: split(r), h: [0; 3], s: u128::from_le_bytes(key[16..].try_into().unwrap()) }
    }

    /// Adds whole blocks of 16 bytes.
    fn blocks(&mut self, d: &[u8]) {
        let [r0, r1, r2] = self.r;
        let (s1, s2) = (r1 * 20, r2 * 20);
        let [mut h0, mut h1, mut h2] = self.h;
        let m = |a: u64, b: u64| a as u128 * b as u128;
        for b in d.chunks_exact(16) {
            let t = split(u128::from_le_bytes(b.try_into().unwrap()));
            h0 += t[0];
            h1 += t[1];
            h2 += t[2] | 1 << 40;
            let d0 = m(h0, r0) + m(h1, s2) + m(h2, s1);
            let d1 = m(h0, r1) + m(h1, r0) + m(h2, s2) + (d0 >> 44);
            let d2 = m(h0, r2) + m(h1, r1) + m(h2, r0) + (d1 >> 44);
            h0 = (d0 as u64 & M44) + (d2 >> 42) as u64 * 5;
            h1 = (d1 as u64 & M44) + (h0 >> 44);
            h0 &= M44;
            h2 = d2 as u64 & M42;
        }
        self.h = [h0, h1, h2];
    }

    fn finish(self) -> [u8; TAG] {
        let [mut h0, mut h1, mut h2] = self.h;
        for _ in 0..2 {
            h2 += h1 >> 44;
            h1 &= M44;
            h0 += (h2 >> 42) * 5;
            h2 &= M42;
            h1 += h0 >> 44;
            h0 &= M44;
        }
        // h - p, taken when it is not negative.
        let g0 = h0 + 5;
        let g1 = h1 + (g0 >> 44);
        let g2 = (h2 + (g1 >> 44)).wrapping_sub(1 << 42);
        let keep = (g2 >> 63).wrapping_sub(1);
        let pick = |h: u64, g: u64| h & !keep | g & keep;
        let (h0, h1, h2) = (pick(h0, g0 & M44), pick(h1, g1 & M44), pick(h2, g2));
        let h = (h0 as u128) + ((h1 as u128) << 44) & u128::MAX;
        h.wrapping_add((h2 as u128) << 88).wrapping_add(self.s).to_le_bytes()
    }
}

fn split(v: u128) -> [u64; 3] {
    [v as u64 & M44, (v >> 44) as u64 & M44, (v >> 88) as u64]
}

#[cfg(test)]
pub mod tests {
    use super::*;

    /// Bytes from hexadecimal digits with any white space.
    pub fn hex(s: &str) -> Vec<u8> {
        let d: Vec<u8> = s.bytes().filter_map(|b| (b as char).to_digit(16).map(|v| v as u8)).collect();
        d.chunks(2).map(|c| c[0] << 4 | c[1]).collect()
    }

    fn check(a: &Aead, nonce: &str, aad: &str, plain: &[u8], sealed: &str) {
        let nonce: [u8; 12] = hex(nonce).try_into().unwrap();
        let (aad, sealed) = (hex(aad), hex(sealed));
        let mut buf = b"head".to_vec();
        buf.extend_from_slice(plain);
        a.seal(&nonce, &aad, &mut buf, 4);
        assert_eq!(buf[4..], sealed);
        assert_eq!(a.open(&nonce, &aad, &mut buf[4..]), Some(plain.len()));
        assert_eq!(&buf[4..4 + plain.len()], plain);
        let mut bad = sealed.clone();
        bad[0] ^= 1;
        assert_eq!(a.open(&nonce, &aad, &mut bad), None);
    }

    /// The test cases 2, 4 and 16 of the GCM specification.
    #[test]
    fn gcm() {
        let a = Aead::aes_gcm(&[0; 16]).unwrap();
        check(&a, "000000000000000000000000", "", &[0; 16], "0388dace60b6a392f328c2b971b2fe78 ab6e47d42cec13bdf53a67b21257bddf");
        let plain = hex("d9313225f88406e5a55909c5aff5269a86a7a9531534f7da2e4c303d8a318a721c3c0c95956809532fcf0e2449a6b525b16aedf5aa0de657ba637b39");
        let (nonce, aad) = ("cafebabefacedbaddecaf888", "feedfacedeadbeeffeedfacedeadbeefabaddad2");
        let key = hex("feffe9928665731c6d6a8f9467308308");
        let sealed = "42831ec2217774244b7221b784d0d49ce3aa212f2c02a4e035c17e2329aca12e21d514b25466931c7d8f6a5aac84aa051ba30b396a0aac973d58e091 5bc94fbc3221a5db94fae95ae7121a47";
        check(&Aead::aes_gcm(&key).unwrap(), nonce, aad, &plain, sealed);
        let sealed = "522dc1f099567d07f47f37a32a84427d643a8cdcbfe5c0c97598a2bd2555d1aa8cb08e48590dbb3da7b08b1056828838c5f61e6393ba7a0abcc9f662 76fc6ece0f4e1768cddf8853bb2d551b";
        check(&Aead::aes_gcm(&[&key[..], &key[..]].concat()).unwrap(), nonce, aad, &plain, sealed);
    }

    /// The processor's instructions and the plain code give the same.
    #[test]
    #[cfg(target_arch = "x86_64")]
    fn gcm_plain_code() {
        if !fast_aes() {
            return;
        }
        let Some(Aead::Gcm(g)) = Aead::aes_gcm(&[7; 32]) else { panic!() };
        for n in [0usize, 1, 16, 17, 127, 128, 129, 1000] {
            let data: Vec<u8> = (0..n).map(|i| (i * 7) as u8).collect();
            let counter = [3u8; 16];
            let mut y = 0u128;
            for c in data.chunks(16) {
                let mut b = [0u8; 16];
                b[..c.len()].copy_from_slice(c);
                y = ghash_mul(y ^ u128::from_be_bytes(b), g.h);
            }
            y = ghash_mul(y ^ (n as u128 * 8), g.h);
            let mut k = counter;
            g.aes.encrypt_block(&mut k);
            let tag = (y ^ u128::from_be_bytes(k)).to_be_bytes();
            // SAFETY: fast_aes() was checked.
            let fast = unsafe { x86::run(&g.aes, g.h, u128::from_be_bytes(counter), &[], &mut data.clone(), false) };
            assert_eq!(fast, tag, "{n} bytes");
        }
    }

    #[test]
    fn chacha20_poly1305() {
        let key: Vec<u8> = (0x80..=0x9f).collect();
        let plain = b"Ladies and Gentlemen of the class of '99: If I could offer you only one tip for the future, sunscreen would be it.";
        let sealed = "d31a8d34648e60db7b86afbc53ef7ec2 a4aded51296e08fea9e2b5a736ee62d6 3dbea45e8ca9671282fafb69da92728b 1a71de0a9e060b2905d6a5b67ecd3b36
            92ddbd7f2d778b8c9803aee328091b58 fab324e4fad675945585808b4831d7bc 3ff4def08e4b7a9de576d26586cec64b 6116 1ae10b594f09e26a7e902ecbd0600691";
        check(&Aead::chacha20_poly1305(&key).unwrap(), "070000004041424344454647", "50515253c0c1c2c3c4c5c6c7", plain, sealed);
    }

    /// The test vectors 5 to 11 of RFC 8439, appendix A.3.
    #[test]
    fn poly1305_edges() {
        let ff = "ff".repeat(16);
        let z = "00".repeat(16);
        let two = format!("02{}", "00".repeat(15));
        let one = format!("01{}", "00".repeat(15));
        let r10 = "01000000000000000400000000000000";
        let d10 = format!("e33594d7505e43b900000000000000003394d7505e4379cd01000000000000{}00", "00".repeat(16));
        let cases = [
            (&two[..], &z[..], ff.clone(), "03000000000000000000000000000000".to_string()),
            (&two, &ff, two.clone(), "03000000000000000000000000000000".into()),
            (&one, &z, format!("{ff}f0{}11{}", "ff".repeat(15), "00".repeat(15)), format!("05{}", "00".repeat(15))),
            (&one, &z, format!("{ff}fb{}{}", "fe".repeat(15), "01".repeat(16)), z.clone()),
            (&two, &z, format!("fd{}", "ff".repeat(15)), format!("fa{}", "ff".repeat(15))),
            (r10, &z, format!("{d10}{one}"), "14000000000000005500000000000000".into()),
            (r10, &z, d10.clone(), format!("13{}", "00".repeat(15))),
        ];
        for (r, s, data, tag) in cases {
            let mut p = Poly1305::new(&hex(&format!("{r}{s}")).try_into().unwrap());
            p.blocks(&hex(&data));
            assert_eq!(p.finish().to_vec(), hex(&tag), "{data}");
        }
    }
}
