//! Checksums used by zlib (RFC 1950: Adler-32) and PNG (ISO 3309 / ITU-T V.42: CRC-32).
//!
//! CRC-32 uses the reflected polynomial 0xEDB88320 and is computed with the "slicing-by-8"
//! technique: eight 256-entry tables let the inner loop consume eight input bytes per
//! iteration with independent table lookups. The tables are built at compile time.

/// Reflected CRC-32 polynomial (IEEE 802.3).
const CRC_POLY: u32 = 0xEDB8_8320;

/// `CRC_TABLES[k][b]` is the CRC register contribution of byte `b` followed by `k` zero bytes.
static CRC_TABLES: [[u32; 256]; 8] = build_crc_tables();

const fn build_crc_tables() -> [[u32; 256]; 8] {
    let mut t = [[0u32; 256]; 8];
    let mut i = 0;
    while i < 256 {
        let mut c = i as u32;
        let mut k = 0;
        while k < 8 {
            c = if c & 1 != 0 { CRC_POLY ^ (c >> 1) } else { c >> 1 };
            k += 1;
        }
        t[0][i] = c;
        i += 1;
    }
    let mut i = 0;
    while i < 256 {
        let mut k = 1;
        while k < 8 {
            let prev = t[k - 1][i];
            t[k][i] = (prev >> 8) ^ t[0][(prev & 0xFF) as usize];
            k += 1;
        }
        i += 1;
    }
    t
}

/// CRC-32 (as used by PNG, zip and gzip) of `data`.
#[inline]
pub fn crc32(data: &[u8]) -> u32 {
    crc32_update(0, data)
}

/// Continues a CRC-32: `crc32_update(crc32(a), b) == crc32(a ++ b)`; `crc32_update(0, x) == crc32(x)`.
pub fn crc32_update(crc: u32, data: &[u8]) -> u32 {
    let t = &CRC_TABLES;
    let mut c = !crc;
    let mut chunks = data.chunks_exact(8);
    for ch in &mut chunks {
        let lo = u32::from_le_bytes([ch[0], ch[1], ch[2], ch[3]]) ^ c;
        let hi = u32::from_le_bytes([ch[4], ch[5], ch[6], ch[7]]);
        c = t[7][(lo & 0xFF) as usize]
            ^ t[6][((lo >> 8) & 0xFF) as usize]
            ^ t[5][((lo >> 16) & 0xFF) as usize]
            ^ t[4][(lo >> 24) as usize]
            ^ t[3][(hi & 0xFF) as usize]
            ^ t[2][((hi >> 8) & 0xFF) as usize]
            ^ t[1][((hi >> 16) & 0xFF) as usize]
            ^ t[0][(hi >> 24) as usize];
    }
    for &b in chunks.remainder() {
        c = (c >> 8) ^ t[0][((c ^ b as u32) & 0xFF) as usize];
    }
    !c
}

const ADLER_MOD: u32 = 65521;
/// Largest n such that 255*n*(n+1)/2 + (n+1)*(ADLER_MOD-1) fits in a u32 (RFC 1950 / zlib's NMAX);
/// a multiple of 16 so the blocked inner loop needs no remainder handling except at the end.
const ADLER_NMAX: usize = 5552;

/// Adler-32 of `data` (the zlib stream trailer checksum).
#[inline]
pub fn adler32(data: &[u8]) -> u32 {
    adler32_update(1, data)
}

/// Continues an Adler-32 (start value 1): `adler32_update(adler32(a), b) == adler32(a ++ b)`.
pub fn adler32_update(adler: u32, data: &[u8]) -> u32 {
    let mut a = adler & 0xFFFF;
    let mut b = adler >> 16;
    for chunk in data.chunks(ADLER_NMAX) {
        let mut blocks = chunk.chunks_exact(16);
        for blk in &mut blocks {
            // Over a 16-byte block: a' = a + Σx_i, b' = b + 16a + Σ(16-i)x_i.
            let mut s = 0u32;
            let mut w = 0u32;
            for (i, &x) in blk.iter().enumerate() {
                s += x as u32;
                w += (16 - i as u32) * x as u32;
            }
            b += 16 * a + w;
            a += s;
        }
        for &x in blocks.remainder() {
            a += x as u32;
            b += a;
        }
        a %= ADLER_MOD;
        b %= ADLER_MOD;
    }
    (b << 16) | a
}

#[cfg(test)]
mod tests {
    use super::*;

    fn crc32_bitwise(data: &[u8]) -> u32 {
        let mut c = !0u32;
        for &b in data {
            c ^= b as u32;
            for _ in 0..8 {
                c = if c & 1 != 0 { CRC_POLY ^ (c >> 1) } else { c >> 1 };
            }
        }
        !c
    }

    fn adler32_naive(data: &[u8]) -> u32 {
        let (mut a, mut b) = (1u32, 0u32);
        for &x in data {
            a = (a + x as u32) % ADLER_MOD;
            b = (b + a) % ADLER_MOD;
        }
        (b << 16) | a
    }

    #[test]
    fn known_vectors() {
        assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
        assert_eq!(crc32(b""), 0);
        assert_eq!(crc32(b"The quick brown fox jumps over the lazy dog"), 0x414F_A339);
        assert_eq!(adler32(b"Wikipedia"), 0x11E6_0398);
        assert_eq!(adler32(b""), 1);
    }

    #[test]
    fn matches_reference_implementations() {
        let mut x = 0x1234_5678u32;
        let data: Vec<u8> = (0..20_000)
            .map(|_| {
                x ^= x << 13;
                x ^= x >> 17;
                x ^= x << 5;
                x as u8
            })
            .collect();
        for len in [0, 1, 7, 8, 9, 15, 16, 17, 100, 5551, 5552, 5553, 11_104, 20_000] {
            let d = &data[..len];
            assert_eq!(crc32(d), crc32_bitwise(d), "crc len {len}");
            assert_eq!(adler32(d), adler32_naive(d), "adler len {len}");
        }
        // Worst case for Adler overflow: all 0xFF.
        let ff = vec![0xFFu8; 100_000];
        assert_eq!(adler32(&ff), adler32_naive(&ff));
    }

    #[test]
    fn incremental() {
        let data: Vec<u8> = (0..10_000u32).map(|i| (i * 7 + i / 13) as u8).collect();
        for split in [0, 1, 3, 8, 999, 5552, 9_999, 10_000] {
            let (a, b) = data.split_at(split);
            assert_eq!(crc32_update(crc32(a), b), crc32(&data));
            assert_eq!(adler32_update(adler32(a), b), adler32(&data));
        }
    }
}
