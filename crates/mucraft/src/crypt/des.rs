//! DES and Triple DES (FIPS 46-3, SP 800-67) in CBC mode, for legacy
//! PKCS#12 / PKCS#8 / PEM key files.

const IP: [u8; 64] = [
    58, 50, 42, 34, 26, 18, 10, 2, 60, 52, 44, 36, 28, 20, 12, 4, 62, 54, 46, 38, 30, 22, 14, 6, 64, 56, 48, 40, 32, 24, 16, 8, 57, 49, 41, 33, 25, 17,
    9, 1, 59, 51, 43, 35, 27, 19, 11, 3, 61, 53, 45, 37, 29, 21, 13, 5, 63, 55, 47, 39, 31, 23, 15, 7,
];
const FP: [u8; 64] = [
    40, 8, 48, 16, 56, 24, 64, 32, 39, 7, 47, 15, 55, 23, 63, 31, 38, 6, 46, 14, 54, 22, 62, 30, 37, 5, 45, 13, 53, 21, 61, 29, 36, 4, 44, 12, 52, 20,
    60, 28, 35, 3, 43, 11, 51, 19, 59, 27, 34, 2, 42, 10, 50, 18, 58, 26, 33, 1, 41, 9, 49, 17, 57, 25,
];
const E: [u8; 48] = [
    32, 1, 2, 3, 4, 5, 4, 5, 6, 7, 8, 9, 8, 9, 10, 11, 12, 13, 12, 13, 14, 15, 16, 17, 16, 17, 18, 19, 20, 21, 20, 21, 22, 23, 24, 25, 24, 25, 26, 27, 28,
    29, 28, 29, 30, 31, 32, 1,
];
const P: [u8; 32] = [16, 7, 20, 21, 29, 12, 28, 17, 1, 15, 23, 26, 5, 18, 31, 10, 2, 8, 24, 14, 32, 27, 3, 9, 19, 13, 30, 6, 22, 11, 4, 25];
const PC1: [u8; 56] = [
    57, 49, 41, 33, 25, 17, 9, 1, 58, 50, 42, 34, 26, 18, 10, 2, 59, 51, 43, 35, 27, 19, 11, 3, 60, 52, 44, 36, 63, 55, 47, 39, 31, 23, 15, 7, 62, 54, 46,
    38, 30, 22, 14, 6, 61, 53, 45, 37, 29, 21, 13, 5, 28, 20, 12, 4,
];
const PC2: [u8; 48] = [
    14, 17, 11, 24, 1, 5, 3, 28, 15, 6, 21, 10, 23, 19, 12, 4, 26, 8, 16, 7, 27, 20, 13, 2, 41, 52, 31, 37, 47, 55, 30, 40, 51, 45, 33, 48, 44, 49, 39,
    56, 34, 53, 46, 42, 50, 36, 29, 32,
];
const SHIFTS: [u8; 16] = [1, 1, 2, 2, 2, 2, 2, 2, 1, 2, 2, 2, 2, 2, 2, 1];
const S: [[u8; 64]; 8] = [
    [
        14, 4, 13, 1, 2, 15, 11, 8, 3, 10, 6, 12, 5, 9, 0, 7, 0, 15, 7, 4, 14, 2, 13, 1, 10, 6, 12, 11, 9, 5, 3, 8, 4, 1, 14, 8, 13, 6, 2, 11, 15, 12, 9, 7,
        3, 10, 5, 0, 15, 12, 8, 2, 4, 9, 1, 7, 5, 11, 3, 14, 10, 0, 6, 13,
    ],
    [
        15, 1, 8, 14, 6, 11, 3, 4, 9, 7, 2, 13, 12, 0, 5, 10, 3, 13, 4, 7, 15, 2, 8, 14, 12, 0, 1, 10, 6, 9, 11, 5, 0, 14, 7, 11, 10, 4, 13, 1, 5, 8, 12,
        6, 9, 3, 2, 15, 13, 8, 10, 1, 3, 15, 4, 2, 11, 6, 7, 12, 0, 5, 14, 9,
    ],
    [
        10, 0, 9, 14, 6, 3, 15, 5, 1, 13, 12, 7, 11, 4, 2, 8, 13, 7, 0, 9, 3, 4, 6, 10, 2, 8, 5, 14, 12, 11, 15, 1, 13, 6, 4, 9, 8, 15, 3, 0, 11, 1, 2, 12,
        5, 10, 14, 7, 1, 10, 13, 0, 6, 9, 8, 7, 4, 15, 14, 3, 11, 5, 2, 12,
    ],
    [
        7, 13, 14, 3, 0, 6, 9, 10, 1, 2, 8, 5, 11, 12, 4, 15, 13, 8, 11, 5, 6, 15, 0, 3, 4, 7, 2, 12, 1, 10, 14, 9, 10, 6, 9, 0, 12, 11, 7, 13, 15, 1, 3,
        14, 5, 2, 8, 4, 3, 15, 0, 6, 10, 1, 13, 8, 9, 4, 5, 11, 12, 7, 2, 14,
    ],
    [
        2, 12, 4, 1, 7, 10, 11, 6, 8, 5, 3, 15, 13, 0, 14, 9, 14, 11, 2, 12, 4, 7, 13, 1, 5, 0, 15, 10, 3, 9, 8, 6, 4, 2, 1, 11, 10, 13, 7, 8, 15, 9, 12, 5,
        6, 3, 0, 14, 11, 8, 12, 7, 1, 14, 2, 13, 6, 15, 0, 9, 10, 4, 5, 3,
    ],
    [
        12, 1, 10, 15, 9, 2, 6, 8, 0, 13, 3, 4, 14, 7, 5, 11, 10, 15, 4, 2, 7, 12, 9, 5, 6, 1, 13, 14, 0, 11, 3, 8, 9, 14, 15, 5, 2, 8, 12, 3, 7, 0, 4, 10,
        1, 13, 11, 6, 4, 3, 2, 12, 9, 5, 15, 10, 11, 14, 1, 7, 6, 0, 8, 13,
    ],
    [
        4, 11, 2, 14, 15, 0, 8, 13, 3, 12, 9, 7, 5, 10, 6, 1, 13, 0, 11, 7, 4, 9, 1, 10, 14, 3, 5, 12, 2, 15, 8, 6, 1, 4, 11, 13, 12, 3, 7, 14, 10, 15, 6,
        8, 0, 5, 9, 2, 6, 11, 13, 8, 1, 4, 10, 7, 9, 5, 0, 15, 14, 2, 3, 12,
    ],
    [
        13, 2, 8, 4, 6, 15, 11, 1, 10, 9, 3, 14, 5, 0, 12, 7, 1, 15, 13, 8, 10, 3, 7, 4, 12, 5, 6, 11, 0, 14, 9, 2, 7, 11, 4, 1, 9, 12, 14, 2, 0, 6, 10, 13,
        15, 3, 5, 8, 2, 1, 14, 7, 4, 10, 8, 13, 15, 12, 9, 0, 3, 5, 6, 11,
    ],
];

/// Bit permutation; table entries count from 1 at the most significant of
/// `width` input bits.
fn permute(input: u64, width: u32, table: &[u8]) -> u64 {
    table.iter().fold(0u64, |out, &t| (out << 1) | ((input >> (width - t as u32)) & 1))
}

pub struct Des {
    subkeys: [u64; 16],
}

impl Des {
    pub fn new(key: &[u8; 8]) -> Des {
        let k = permute(u64::from_be_bytes(*key), 64, &PC1);
        let (mut c, mut d) = ((k >> 28) & 0x0FFF_FFFF, k & 0x0FFF_FFFF);
        let mut subkeys = [0u64; 16];
        for (i, &s) in SHIFTS.iter().enumerate() {
            c = ((c << s) | (c >> (28 - s))) & 0x0FFF_FFFF;
            d = ((d << s) | (d >> (28 - s))) & 0x0FFF_FFFF;
            subkeys[i] = permute((c << 28) | d, 56, &PC2);
        }
        Des { subkeys }
    }

    fn feistel(r: u32, k: u64) -> u32 {
        let x = permute(r as u64, 32, &E) ^ k;
        let mut out = 0u32;
        for (i, sbox) in S.iter().enumerate() {
            let b = ((x >> (42 - 6 * i)) & 0x3F) as usize;
            let row = ((b >> 4) & 2) | (b & 1);
            let col = (b >> 1) & 0xF;
            out = (out << 4) | sbox[row * 16 + col] as u32;
        }
        permute(out as u64, 32, &P) as u32
    }

    pub fn crypt_block(&self, block: u64, decrypt: bool) -> u64 {
        let b = permute(block, 64, &IP);
        let (mut l, mut r) = ((b >> 32) as u32, b as u32);
        for i in 0..16 {
            let k = if decrypt { self.subkeys[15 - i] } else { self.subkeys[i] };
            let t = r;
            r = l ^ Self::feistel(r, k);
            l = t;
        }
        permute(((r as u64) << 32) | l as u64, 64, &FP)
    }
}

/// DES (8-byte key) or Triple DES (16- or 24-byte key, EDE).
pub struct BlockDes {
    keys: Vec<Des>,
}

impl BlockDes {
    pub fn new(key: &[u8]) -> Option<BlockDes> {
        let k = |i: usize| -> Option<Des> { Some(Des::new(key.get(i * 8..i * 8 + 8)?.try_into().ok()?)) };
        let keys = match key.len() {
            8 => vec![k(0)?],
            16 => vec![k(0)?, k(1)?, k(0)?],
            24 => vec![k(0)?, k(1)?, k(2)?],
            _ => return None,
        };
        Some(BlockDes { keys })
    }

    fn block(&self, b: u64, decrypt: bool) -> u64 {
        if self.keys.len() == 1 {
            return self.keys[0].crypt_block(b, decrypt);
        }
        if decrypt {
            let b = self.keys[2].crypt_block(b, true);
            let b = self.keys[1].crypt_block(b, false);
            self.keys[0].crypt_block(b, true)
        } else {
            let b = self.keys[0].crypt_block(b, false);
            let b = self.keys[1].crypt_block(b, true);
            self.keys[2].crypt_block(b, false)
        }
    }

    pub fn cbc_decrypt(&self, iv: &[u8; 8], data: &[u8]) -> Vec<u8> {
        let mut prev = u64::from_be_bytes(*iv);
        let mut out = Vec::with_capacity(data.len());
        for c in data.chunks_exact(8) {
            let cv = u64::from_be_bytes(c.try_into().unwrap());
            out.extend_from_slice(&(self.block(cv, true) ^ prev).to_be_bytes());
            prev = cv;
        }
        out
    }

    pub fn cbc_encrypt(&self, iv: &[u8; 8], data: &[u8]) -> Vec<u8> {
        let mut prev = u64::from_be_bytes(*iv);
        let mut out = Vec::with_capacity(data.len());
        for c in data.chunks_exact(8) {
            prev = self.block(u64::from_be_bytes(c.try_into().unwrap()) ^ prev, false);
            out.extend_from_slice(&prev.to_be_bytes());
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_answers() {
        // The classic worked example.
        let d = Des::new(&0x1334_5779_9BBC_DFF1u64.to_be_bytes());
        assert_eq!(d.crypt_block(0x0123_4567_89AB_CDEF, false), 0x85E8_1354_0F0A_B405);
        assert_eq!(d.crypt_block(0x85E8_1354_0F0A_B405, true), 0x0123_4567_89AB_CDEF);
        // Triple DES with three equal keys is single DES.
        let key: Vec<u8> = [0x1334_5779_9BBC_DFF1u64.to_be_bytes(); 3].concat();
        let t = BlockDes::new(&key).unwrap();
        let ct = t.cbc_encrypt(&[0; 8], &0x0123_4567_89AB_CDEFu64.to_be_bytes());
        assert_eq!(ct, 0x85E8_1354_0F0A_B405u64.to_be_bytes().to_vec());
        assert_eq!(t.cbc_decrypt(&[0; 8], &ct), 0x0123_4567_89AB_CDEFu64.to_be_bytes().to_vec());
    }
}
