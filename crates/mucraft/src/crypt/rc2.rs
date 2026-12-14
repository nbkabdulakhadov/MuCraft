//! RC2 (RFC 2268) in CBC mode, used by legacy PKCS#12 files for
//! certificate bags (pbeWithSHAAnd40BitRC2-CBC).

const PITABLE: [u8; 256] = [
    0xd9, 0x78, 0xf9, 0xc4, 0x19, 0xdd, 0xb5, 0xed, 0x28, 0xe9, 0xfd, 0x79, 0x4a, 0xa0, 0xd8, 0x9d, 0xc6, 0x7e, 0x37, 0x83, 0x2b, 0x76, 0x53, 0x8e,
    0x62, 0x4c, 0x64, 0x88, 0x44, 0x8b, 0xfb, 0xa2, 0x17, 0x9a, 0x59, 0xf5, 0x87, 0xb3, 0x4f, 0x13, 0x61, 0x45, 0x6d, 0x8d, 0x09, 0x81, 0x7d, 0x32,
    0xbd, 0x8f, 0x40, 0xeb, 0x86, 0xb7, 0x7b, 0x0b, 0xf0, 0x95, 0x21, 0x22, 0x5c, 0x6b, 0x4e, 0x82, 0x54, 0xd6, 0x65, 0x93, 0xce, 0x60, 0xb2, 0x1c,
    0x73, 0x56, 0xc0, 0x14, 0xa7, 0x8c, 0xf1, 0xdc, 0x12, 0x75, 0xca, 0x1f, 0x3b, 0xbe, 0xe4, 0xd1, 0x42, 0x3d, 0xd4, 0x30, 0xa3, 0x3c, 0xb6, 0x26,
    0x6f, 0xbf, 0x0e, 0xda, 0x46, 0x69, 0x07, 0x57, 0x27, 0xf2, 0x1d, 0x9b, 0xbc, 0x94, 0x43, 0x03, 0xf8, 0x11, 0xc7, 0xf6, 0x90, 0xef, 0x3e, 0xe7,
    0x06, 0xc3, 0xd5, 0x2f, 0xc8, 0x66, 0x1e, 0xd7, 0x08, 0xe8, 0xea, 0xde, 0x80, 0x52, 0xee, 0xf7, 0x84, 0xaa, 0x72, 0xac, 0x35, 0x4d, 0x6a, 0x2a,
    0x96, 0x1a, 0xd2, 0x71, 0x5a, 0x15, 0x49, 0x74, 0x4b, 0x9f, 0xd0, 0x5e, 0x04, 0x18, 0xa4, 0xec, 0xc2, 0xe0, 0x41, 0x6e, 0x0f, 0x51, 0xcb, 0xcc,
    0x24, 0x91, 0xaf, 0x50, 0xa1, 0xf4, 0x70, 0x39, 0x99, 0x7c, 0x3a, 0x85, 0x23, 0xb8, 0xb4, 0x7a, 0xfc, 0x02, 0x36, 0x5b, 0x25, 0x55, 0x97, 0x31,
    0x2d, 0x5d, 0xfa, 0x98, 0xe3, 0x8a, 0x92, 0xae, 0x05, 0xdf, 0x29, 0x10, 0x67, 0x6c, 0xba, 0xc9, 0xd3, 0x00, 0xe6, 0xcf, 0xe1, 0x9e, 0xa8, 0x2c,
    0x63, 0x16, 0x01, 0x3f, 0x58, 0xe2, 0x89, 0xa9, 0x0d, 0x38, 0x34, 0x1b, 0xab, 0x33, 0xff, 0xb0, 0xbb, 0x48, 0x0c, 0x5f, 0xb9, 0xb1, 0xcd, 0x2e,
    0xc5, 0xf3, 0xdb, 0x47, 0xe5, 0xa5, 0x9c, 0x77, 0x0a, 0xa6, 0x20, 0x68, 0xfe, 0x7f, 0xc1, 0xad,
];

pub struct Rc2 {
    k: [u16; 64],
}

impl Rc2 {
    /// `bits`: effective key length (40, 64, 128, …).
    pub fn new(key: &[u8], bits: usize) -> Option<Rc2> {
        let t = key.len();
        if t == 0 || t > 128 {
            return None;
        }
        let mut l = [0u8; 128];
        l[..t].copy_from_slice(key);
        for i in t..128 {
            l[i] = PITABLE[(l[i - 1] as usize + l[i - t] as usize) & 255];
        }
        let t1 = bits.clamp(1, 1024);
        let t8 = t1.div_ceil(8);
        let tm = (255u32 >> (8 * t8 - t1)) as u8;
        l[128 - t8] = PITABLE[(l[128 - t8] & tm) as usize];
        for i in (0..128 - t8).rev() {
            l[i] = PITABLE[(l[i + 1] ^ l[i + t8]) as usize];
        }
        let mut k = [0u16; 64];
        for (i, w) in k.iter_mut().enumerate() {
            *w = l[2 * i] as u16 | (l[2 * i + 1] as u16) << 8;
        }
        Some(Rc2 { k })
    }

    pub fn encrypt_block(&self, b: &mut [u8; 8]) {
        let mut r = [0u16; 4];
        for i in 0..4 {
            r[i] = u16::from_le_bytes([b[2 * i], b[2 * i + 1]]);
        }
        let mut j = 0;
        let s = [1u32, 2, 3, 5];
        let mix = |r: &mut [u16; 4], j: &mut usize| {
            for i in 0..4 {
                r[i] = r[i]
                    .wrapping_add(self.k[*j])
                    .wrapping_add(r[(i + 3) % 4] & r[(i + 2) % 4])
                    .wrapping_add(!r[(i + 3) % 4] & r[(i + 1) % 4]);
                *j += 1;
                r[i] = r[i].rotate_left(s[i]);
            }
        };
        let mash = |r: &mut [u16; 4]| {
            for i in 0..4 {
                r[i] = r[i].wrapping_add(self.k[(r[(i + 3) % 4] & 63) as usize]);
            }
        };
        for round in 0..16 {
            mix(&mut r, &mut j);
            if round == 4 || round == 10 {
                mash(&mut r);
            }
        }
        for i in 0..4 {
            b[2 * i..2 * i + 2].copy_from_slice(&r[i].to_le_bytes());
        }
    }

    pub fn decrypt_block(&self, b: &mut [u8; 8]) {
        let mut r = [0u16; 4];
        for i in 0..4 {
            r[i] = u16::from_le_bytes([b[2 * i], b[2 * i + 1]]);
        }
        let mut j: isize = 63;
        let s = [1u32, 2, 3, 5];
        let rmix = |r: &mut [u16; 4], j: &mut isize| {
            for i in (0..4).rev() {
                r[i] = r[i].rotate_right(s[i]);
                r[i] = r[i]
                    .wrapping_sub(self.k[*j as usize])
                    .wrapping_sub(r[(i + 3) % 4] & r[(i + 2) % 4])
                    .wrapping_sub(!r[(i + 3) % 4] & r[(i + 1) % 4]);
                *j -= 1;
            }
        };
        let rmash = |r: &mut [u16; 4]| {
            for i in (0..4).rev() {
                r[i] = r[i].wrapping_sub(self.k[(r[(i + 3) % 4] & 63) as usize]);
            }
        };
        for round in 0..16 {
            rmix(&mut r, &mut j);
            if round == 4 || round == 10 {
                rmash(&mut r);
            }
        }
        for i in 0..4 {
            b[2 * i..2 * i + 2].copy_from_slice(&r[i].to_le_bytes());
        }
    }

    pub fn cbc_decrypt(&self, iv: &[u8; 8], data: &[u8]) -> Vec<u8> {
        let mut prev = *iv;
        let mut out = Vec::with_capacity(data.len());
        for c in data.chunks_exact(8) {
            let mut b: [u8; 8] = c.try_into().unwrap();
            let ct = b;
            self.decrypt_block(&mut b);
            for i in 0..8 {
                b[i] ^= prev[i];
            }
            out.extend_from_slice(&b);
            prev = ct;
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn enc(key: &[u8], bits: usize, pt: [u8; 8]) -> [u8; 8] {
        let mut b = pt;
        Rc2::new(key, bits).unwrap().encrypt_block(&mut b);
        b
    }

    #[test]
    fn rfc2268_vectors() {
        assert_eq!(enc(&[0; 8], 63, [0; 8]), [0xeb, 0xb7, 0x73, 0xf9, 0x93, 0x27, 0x8e, 0xff]);
        assert_eq!(enc(&[0xff; 8], 64, [0xff; 8]), [0x27, 0x8b, 0x27, 0xe4, 0x2e, 0x2f, 0x0d, 0x49]);
        let mut b = [0xeb, 0xb7, 0x73, 0xf9, 0x93, 0x27, 0x8e, 0xff];
        Rc2::new(&[0; 8], 63).unwrap().decrypt_block(&mut b);
        assert_eq!(b, [0; 8]);
        let mut sorted = PITABLE.to_vec();
        sorted.sort();
        assert_eq!(sorted, (0..=255u8).collect::<Vec<_>>());
    }
}
