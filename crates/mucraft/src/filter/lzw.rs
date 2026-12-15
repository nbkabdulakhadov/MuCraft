//! LZWDecode (ISO 32000-1 §7.4.4): variable-width (9..=12 bit) MSB-first LZW codes with
//! Clear (256) and EOD (257) codes and the /EarlyChange parameter.
//!
//! Every dictionary string equals an earlier string plus one byte, and the decoder writes strings
//! back to back, so each table entry is just a (start, length) range of the output already
//! produced; decoding a code is a single `extend_from_within`.

use super::FilterError;

const CLEAR: u32 = 256;
const EOD: u32 = 257;
const FIRST: u32 = 258;
const MAX_CODES: u32 = 4096;

/// Decodes LZW data. Missing EOD is accepted; an invalid code stops decoding with an error.
/// When the table fills up (4096 entries) without a Clear, decoding continues with 12-bit codes
/// and no further entries are added.
pub fn lzw_decode(input: &[u8], early_change: bool) -> (Vec<u8>, Option<FilterError>) {
    lzw_decode_sized(input, early_change, 0)
}

/// Room kept free after the output, so that short strings can be copied in
/// one go.
const SLACK: usize = 16;

/// [`lzw_decode`] when the decoded size is known (0: it is not); decoding
/// stops once that much has been made.
pub fn lzw_decode_sized(input: &[u8], early_change: bool, size: usize) -> (Vec<u8>, Option<FilterError>) {
    let early = early_change as u32;
    let limit = if size > 0 { size } else { usize::MAX };
    let guess = if size > 0 { size.min(input.len().saturating_mul(1 << 11)) } else { input.len().saturating_mul(3).min(1 << 26) };
    let mut out = vec![0u8; guess + MAX_CODES as usize + SLACK];
    let mut op = 0usize;
    // table[c] = (start, len) into `out` for codes >= FIRST.
    let mut table = vec![(0usize, 0usize); MAX_CODES as usize];
    let mut next = FIRST;
    let mut width = 9u32;
    // Previous string as an output range; empty right after a Clear.
    let (mut ps, mut pl) = (0usize, 0usize);

    let mut bitbuf: u64 = 0;
    let mut bitcnt: u32 = 0;
    let mut pos = 0usize;
    let mut error = None;
    while op < limit {
        if bitcnt < width {
            if let Some(b) = input.get(pos..pos + 4) {
                bitbuf = (bitbuf << 32) | u32::from_be_bytes([b[0], b[1], b[2], b[3]]) as u64;
                pos += 4;
                bitcnt += 32;
            } else {
                while bitcnt <= 56 && pos < input.len() {
                    bitbuf = (bitbuf << 8) | input[pos] as u64;
                    pos += 1;
                    bitcnt += 8;
                }
                if bitcnt < width {
                    break; // end of data (trailing bits are padding)
                }
            }
        }
        let code = ((bitbuf >> (bitcnt - width)) & ((1u64 << width) - 1)) as u32;
        bitcnt -= width;
        // A string is at most as long as the table has codes.
        if op + MAX_CODES as usize + SLACK > out.len() {
            let n = out.len() + out.len() / 2 + MAX_CODES as usize + SLACK;
            out.resize(n, 0);
        }
        let start = op;
        let len = if code < 256 {
            out[op] = code as u8;
            1
        } else if code == CLEAR {
            next = FIRST;
            width = 9;
            pl = 0;
            continue;
        } else if code == EOD {
            break;
        } else if code < next {
            let (s, l) = table[code as usize];
            if l <= SLACK && s + SLACK <= op {
                let v: [u8; SLACK] = out[s..s + SLACK].try_into().unwrap();
                out[op..op + SLACK].copy_from_slice(&v);
            } else {
                out.copy_within(s..s + l, op);
            }
            l
        } else if code == next && pl > 0 {
            // KwKwK: the code being defined right now = previous string + its first byte.
            out.copy_within(ps..ps + pl, op);
            out[op + pl] = out[ps];
            pl + 1
        } else {
            error = Some(FilterError(format!("lzw: invalid code {code}")));
            break;
        };
        op += len;
        if pl > 0 && next < MAX_CODES {
            // Previous string plus the first byte of this one, which directly follows it.
            table[next as usize] = (ps, pl + 1);
            next += 1;
            if next + early >= (1 << width) && width < 12 {
                width += 1;
            }
        }
        (ps, pl) = (start, len);
    }
    out.truncate(op.min(limit));
    if out.capacity() - out.len() > out.len() / 4 + 65536 {
        out.shrink_to_fit();
    }
    (out, error)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Straightforward reference encoder (used only for tests). It adds an
    /// entry one code before the decoder can, hence `next - 1` for the width.
    fn lzw_encode(data: &[u8], early: bool, clear_when_full: bool) -> Vec<u8> {
        use std::collections::HashMap;
        let early = early as u32;
        let mut out = Vec::new();
        let (mut acc, mut nbits) = (0u64, 0u32);
        let mut emit = |code: u32, width: u32, out: &mut Vec<u8>| {
            acc = (acc << width) | code as u64;
            nbits += width;
            while nbits >= 8 {
                out.push((acc >> (nbits - 8)) as u8);
                nbits -= 8;
            }
        };
        let mut dict: HashMap<Vec<u8>, u32> = HashMap::new();
        let mut next = FIRST;
        let mut width = 9;
        emit(CLEAR, width, &mut out);
        let mut w: Vec<u8> = Vec::new();
        for &c in data {
            let mut wc = w.clone();
            wc.push(c);
            if wc.len() == 1 || dict.contains_key(&wc) {
                w = wc;
                continue;
            }
            let code = if w.len() == 1 { w[0] as u32 } else { dict[&w] };
            emit(code, width, &mut out);
            if next < MAX_CODES {
                dict.insert(wc, next);
                next += 1;
                if next - 1 + early >= (1 << width) && width < 12 {
                    width += 1;
                }
            }
            if next == MAX_CODES && clear_when_full {
                emit(CLEAR, width, &mut out);
                dict.clear();
                next = FIRST;
                width = 9;
            }
            w = vec![c];
        }
        if !w.is_empty() {
            let code = if w.len() == 1 { w[0] as u32 } else { dict[&w] };
            emit(code, width, &mut out);
            if next < MAX_CODES {
                next += 1;
                if next - 1 + early >= (1 << width) && width < 12 {
                    width += 1;
                }
            }
        }
        emit(EOD, width, &mut out);
        emit(0, 7, &mut out);
        out
    }

    #[test]
    fn spec_example() {
        // ISO 32000-1 §7.4.4.2 example: "-----A---B" with EarlyChange 1.
        let enc = [0x80, 0x0B, 0x60, 0x50, 0x22, 0x0C, 0x0C, 0x85, 0x01];
        assert_eq!(lzw_decode(&enc, true), (b"-----A---B".to_vec(), None));
        assert_eq!(lzw_encode(b"-----A---B", true, true), enc);
    }

    #[test]
    fn round_trips_across_widths() {
        let mut x = 99u32;
        let mut data = Vec::new();
        for i in 0..60_000u32 {
            x = x.wrapping_mul(1_103_515_245).wrapping_add(12345);
            data.push(if i % 3 == 0 { (x >> 16) as u8 } else { b"abcab"[(x >> 20) as usize % 5] });
        }
        for early in [true, false] {
            for clear in [true, false] {
                let enc = lzw_encode(&data, early, clear);
                let (dec, e) = lzw_decode(&enc, early);
                assert_eq!(e, None, "early {early} clear {clear}");
                assert!(dec == data, "early {early} clear {clear}");
                for size in [1, 777, data.len(), data.len() + 5] {
                    let (dec, _) = lzw_decode_sized(&enc, early, size);
                    assert!(dec == data[..size.min(data.len())]);
                }
            }
        }
    }

    #[test]
    fn tolerant() {
        // No EOD, truncated mid-code, garbage.
        let enc = lzw_encode(b"hello hello hello", true, true);
        for cut in 0..enc.len() {
            let (d, _) = lzw_decode(&enc[..cut], true);
            assert!(b"hello hello hello".starts_with(&d));
        }
        let mut s = 1u32;
        for _ in 0..2000 {
            let g: Vec<u8> = (0..(s % 300))
                .map(|_| {
                    s ^= s << 13;
                    s ^= s >> 17;
                    s ^= s << 5;
                    s as u8
                })
                .collect();
            let _ = lzw_decode(&g, s & 1 == 0);
        }
        // Code beyond the table.
        let (_, e) = lzw_decode(&[0x80, 0x7F, 0xFF], true);
        assert!(e.is_some());
    }
}
