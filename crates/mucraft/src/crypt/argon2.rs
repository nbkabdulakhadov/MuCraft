//! Argon2id (RFC 9106), which makes keys of words so that guessing them
//! needs much memory, and the hash that it is made of, BLAKE2b (RFC 7693).

const IV: [u64; 8] = [
    0x6a09_e667_f3bc_c908, 0xbb67_ae85_84ca_a73b, 0x3c6e_f372_fe94_f82b, 0xa54f_f53a_5f1d_36f1, 0x510e_527f_ade6_82d1, 0x9b05_688c_2b3e_6c1f, 0x1f83_d9ab_fb41_bd6b, 0x5be0_cd19_137e_2179,
];

const SIGMA: [[u8; 16]; 10] = [
    [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15],
    [14, 10, 4, 8, 9, 15, 13, 6, 1, 12, 0, 2, 11, 7, 5, 3],
    [11, 8, 12, 0, 5, 2, 15, 13, 10, 14, 3, 6, 7, 1, 9, 4],
    [7, 9, 3, 1, 13, 12, 11, 14, 2, 6, 5, 10, 4, 0, 15, 8],
    [9, 0, 5, 7, 2, 4, 10, 15, 14, 1, 11, 12, 6, 8, 3, 13],
    [2, 12, 6, 10, 0, 11, 8, 3, 4, 13, 7, 5, 15, 14, 1, 9],
    [12, 5, 1, 15, 14, 13, 4, 10, 0, 7, 6, 3, 9, 2, 8, 11],
    [13, 11, 7, 14, 12, 1, 3, 9, 5, 0, 15, 4, 8, 6, 2, 10],
    [6, 15, 14, 9, 11, 3, 0, 8, 12, 2, 13, 7, 1, 4, 10, 5],
    [10, 2, 8, 4, 7, 6, 1, 5, 15, 11, 9, 14, 3, 12, 13, 0],
];

/// The hash of the parts, one after another, in 1 to 64 bytes.
pub fn blake2b(parts: &[&[u8]], size: usize) -> Vec<u8> {
    let mut h = IV;
    h[0] ^= 0x0101_0000 ^ size as u64;
    let d = parts.concat();
    let blocks = d.len().div_ceil(128).max(1);
    for i in 0..blocks {
        let c = &d[i * 128..d.len().min(i * 128 + 128)];
        let mut b = [0u8; 128];
        b[..c.len()].copy_from_slice(c);
        let m: [u64; 16] = std::array::from_fn(|k| u64::from_le_bytes(b[k * 8..k * 8 + 8].try_into().expect("8 bytes")));
        let mut v: [u64; 16] = std::array::from_fn(|k| if k < 8 { h[k] } else { IV[k - 8] });
        v[12] ^= (i * 128 + c.len()) as u64;
        if i + 1 == blocks {
            v[14] = !v[14];
        }
        for round in 0..12 {
            let s = &SIGMA[round % 10];
            let mut g = |a: usize, b: usize, c: usize, d: usize, k: usize| {
                v[a] = v[a].wrapping_add(v[b]).wrapping_add(m[s[k] as usize]);
                v[d] = (v[d] ^ v[a]).rotate_right(32);
                v[c] = v[c].wrapping_add(v[d]);
                v[b] = (v[b] ^ v[c]).rotate_right(24);
                v[a] = v[a].wrapping_add(v[b]).wrapping_add(m[s[k + 1] as usize]);
                v[d] = (v[d] ^ v[a]).rotate_right(16);
                v[c] = v[c].wrapping_add(v[d]);
                v[b] = (v[b] ^ v[c]).rotate_right(63);
            };
            g(0, 4, 8, 12, 0);
            g(1, 5, 9, 13, 2);
            g(2, 6, 10, 14, 4);
            g(3, 7, 11, 15, 6);
            g(0, 5, 10, 15, 8);
            g(1, 6, 11, 12, 10);
            g(2, 7, 8, 13, 12);
            g(3, 4, 9, 14, 14);
        }
        for k in 0..8 {
            h[k] ^= v[k] ^ v[k + 8];
        }
    }
    let mut out: Vec<u8> = h.iter().flat_map(|w| w.to_le_bytes()).collect();
    out.truncate(size);
    out
}

/// A hash of any length.
fn long(parts: &[&[u8]], size: usize) -> Vec<u8> {
    let head = (size as u32).to_le_bytes();
    let all: Vec<&[u8]> = std::iter::once(&head[..]).chain(parts.iter().copied()).collect();
    if size <= 64 {
        return blake2b(&all, size);
    }
    let mut v = blake2b(&all, 64);
    let mut out = v[..32].to_vec();
    while size - out.len() > 64 {
        v = blake2b(&[&v], 64);
        out.extend_from_slice(&v[..32]);
    }
    out.extend(blake2b(&[&v], size - out.len()));
    out
}

type Block = [u64; 128];

/// The permutation of 16 words of a block.
#[inline(always)]
fn mix(z: &mut Block, at: [usize; 16]) {
    let mut g = |a: usize, b: usize, c: usize, d: usize| {
        let (a, b, c, d) = (at[a], at[b], at[c], at[d]);
        let add = |x: u64, y: u64| x.wrapping_add(y).wrapping_add(2u64.wrapping_mul(x as u32 as u64).wrapping_mul(y as u32 as u64));
        z[a] = add(z[a], z[b]);
        z[d] = (z[d] ^ z[a]).rotate_right(32);
        z[c] = add(z[c], z[d]);
        z[b] = (z[b] ^ z[c]).rotate_right(24);
        z[a] = add(z[a], z[b]);
        z[d] = (z[d] ^ z[a]).rotate_right(16);
        z[c] = add(z[c], z[d]);
        z[b] = (z[b] ^ z[c]).rotate_right(63);
    };
    g(0, 4, 8, 12);
    g(1, 5, 9, 13);
    g(2, 6, 10, 14);
    g(3, 7, 11, 15);
    g(0, 5, 10, 15);
    g(1, 6, 11, 12);
    g(2, 7, 8, 13);
    g(3, 4, 9, 14);
}

fn compress(x: &Block, y: &Block) -> Block {
    let r: Block = std::array::from_fn(|i| x[i] ^ y[i]);
    let mut z = r;
    for i in 0..8 {
        mix(&mut z, std::array::from_fn(|k| i * 16 + k));
    }
    for i in 0..8 {
        mix(&mut z, std::array::from_fn(|k| i * 2 + k / 2 * 16 + k % 2));
    }
    std::array::from_fn(|i| z[i] ^ r[i])
}

/// How much work it is.
#[derive(Clone, Copy)]
pub struct Cost {
    pub passes: u32,
    /// In KiB.
    pub memory: u32,
    pub lanes: u32,
}

impl Cost {
    /// Whether it is allowed, and no attack: at most 1 GiB, gone over a few times.
    pub fn sane(self) -> bool {
        self.lanes > 0 && self.lanes <= 64 && self.passes > 0 && self.memory >= 8 * self.lanes && self.memory <= 1 << 20 && self.passes as u64 * self.memory as u64 <= 1 << 22
    }
}

/// A key of `size` bytes, 4 at least, from a word. `None` when the cost is not sane.
pub fn argon2id(word: &[u8], salt: &[u8], secret: &[u8], more: &[u8], cost: Cost, size: usize) -> Option<Vec<u8>> {
    if !cost.sane() || size < 4 {
        return None;
    }
    let n = |v: usize| (v as u32).to_le_bytes();
    let lanes = cost.lanes as usize;
    let part = cost.memory as usize / (4 * lanes);
    let row = part * 4;
    let head = [n(lanes), n(size), n(cost.memory as usize), n(cost.passes as usize), n(0x13), n(2)].concat();
    let h = blake2b(&[&head, &n(word.len()), word, &n(salt.len()), salt, &n(secret.len()), secret, &n(more.len()), more], 64);
    let mut blocks: Vec<Block> = vec![[0; 128]; row * lanes];
    for lane in 0..lanes {
        for i in 0..2 {
            let d = long(&[&h, &n(i), &n(lane)], 1024);
            blocks[lane * row + i] = std::array::from_fn(|k| u64::from_le_bytes(d[k * 8..k * 8 + 8].try_into().expect("8 bytes")));
        }
    }
    for pass in 0..cost.passes as usize {
        for slice in 0..4 {
            // In the first half of the first pass the word has no say in where it looks.
            let blind = pass == 0 && slice < 2;
            for lane in 0..lanes {
                let mut places: Block = [0; 128];
                for i in if pass == 0 && slice == 0 { 2 } else { 0 }..part {
                    if blind && (i % 128 == 0 || i == 2) {
                        let mut z: Block = [0; 128];
                        z[..7].copy_from_slice(&[pass, lane, slice, row * lanes, cost.passes as usize, 2, i / 128 + 1].map(|v| v as u64));
                        places = compress(&[0; 128], &compress(&[0; 128], &z));
                    }
                    let at = slice * part + i;
                    let before = lane * row + (at + row - 1) % row;
                    let j = if blind { places[i % 128] } else { blocks[before][0] };
                    let from = if pass == 0 && slice == 0 { lane } else { (j >> 32) as usize % lanes };
                    // What is there already, but for the part that the other lanes work on now.
                    let ready = if pass == 0 { slice * part } else { row - part };
                    let ready = if from == lane { ready + i - 1 } else { ready - (i == 0) as usize };
                    let x = (j as u32 as u64).pow(2) >> 32;
                    let back = ready - 1 - ((ready as u64 * x) >> 32) as usize;
                    let start = if pass == 0 { 0 } else { (slice + 1) * part };
                    let mut b = compress(&blocks[before], &blocks[from * row + (start + back) % row]);
                    let to = &mut blocks[lane * row + at];
                    if pass > 0 {
                        b.iter_mut().zip(to.iter()).for_each(|(b, o)| *b ^= o);
                    }
                    *to = b;
                }
            }
        }
    }
    let mut last: Block = [0; 128];
    for lane in 0..lanes {
        last.iter_mut().zip(&blocks[lane * row + row - 1]).for_each(|(a, b)| *a ^= b);
    }
    let last: Vec<u8> = last.iter().flat_map(|w| w.to_le_bytes()).collect();
    Some(long(&[&last], size))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(d: &[u8]) -> String {
        d.iter().map(|b| format!("{b:02x}")).collect()
    }

    /// The examples of the standards.
    #[test]
    fn examples() {
        assert_eq!(hex(&blake2b(&[b"abc"], 64)), "ba80a53f981c4d0d6a2797b69f12f6e94c212f14685ac4b74b12bb6fdbffa2d17d87c5392aab792dc252d5de4533cc9518d38aa8dbf1925ab92386edd4009923");
        let cost = Cost { passes: 3, memory: 32, lanes: 4 };
        assert_eq!(hex(&argon2id(&[1; 32], &[2; 16], &[3; 8], &[4; 12], cost, 32).unwrap()), "0d640df58d78766c08c037a34a8b53c9d01ef0452d75b65eb52520e96b01e659");
    }

    #[test]
    fn costs() {
        let cost = |passes, memory, lanes| argon2id(b"word", b"saltsalt", b"", b"", Cost { passes, memory, lanes }, 32);
        assert!(cost(0, 64, 1).is_none() && cost(1, 7, 1).is_none() && cost(1, 64, 0).is_none() && cost(9, 1 << 20, 1).is_none() && cost(1, u32::MAX, 1).is_none());
        // More than 128 blocks in a part, and memory that is no multiple of the parts.
        // The keys are those of openssl kdf.
        for (p, m, l, want) in [
            (1, 1000, 1, "1e85c3338e986064068b8dfd2ccfa341a7f990aca59418e5f0f439fcb9eb1678"),
            (2, 2051, 3, "66eda5d0b910fa51580a6b3a547e3e934ebef158e7f41c7cce0926e4bd369d44"),
            (3, 8, 1, "8c1353834bd0904371fc2f593a23fe102c21dde9d16575f6919306e675639a32"),
        ] {
            assert_eq!(hex(&cost(p, m, l).unwrap()), want, "{p} {m} {l}");
        }
    }
}
