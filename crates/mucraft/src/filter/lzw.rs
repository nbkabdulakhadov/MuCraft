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
    let early = early_change as u32;
    let mut out: Vec<u8> = Vec::with_capacity(input.len().saturating_mul(3).min(1 << 26));
    // table[c] = (start, len) into `out` for codes >= FIRST.
    let mut table = vec![(0usize, 0usize); MAX_CODES as usize];
    let mut next = FIRST;
    let mut width = 9u32;
    // Previous string as an output range, if any since the last Clear.
    let mut prev: Option<(usize, usize)> = None;

    let mut bitbuf: u64 = 0;
    let mut bitcnt: u32 = 0;
    let mut pos = 0usize;
    let mut error = None;
    loop {
        while bitcnt <= 56 && pos < input.len() {
            bitbuf = (bitbuf << 8) | input[pos] as u64;
            pos += 1;
            bitcnt += 8;
        }
        if bitcnt < width {
            break; // end of data (trailing bits are padding)
        }
        let code = ((bitbuf >> (bitcnt - width)) & ((1u64 << width) - 1)) as u32;
        bitcnt -= width;
        if code == CLEAR {
            next = FIRST;
            width = 9;
            prev = None;
            continue;
        }
        if code == EOD {
            break;
        }
        let start = out.len();
        let len = if code < 256 {
            out.push(code as u8);
            1
        } else if code < next {
            let (s, l) = table[code as usize];
            out.extend_from_within(s..s + l);
            l
        } else if let (true, Some((ps, pl))) = (code == next, prev) {
            // KwKwK: the code being defined right now = previous string + its first byte.
            out.extend_from_within(ps..ps + pl);
            out.push(out[ps]);
            pl + 1
        } else {
            error = Some(FilterError(format!("lzw: invalid code {code}")));
            break;
        };
        if let Some((ps, pl)) = prev {
            if next < MAX_CODES {
                // Previous string plus the first byte of this one, which directly follows it.
                table[next as usize] = (ps, pl + 1);
                next += 1;
            }
        }
        prev = Some((start, len));
        // The encoder adds its entry one code before we do, hence the +1.
        if next + 1 + early >= (1 << width) && width < 12 {
            width += 1;
        }
    }
    (out, error)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Straightforward reference encoder (used only for tests).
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
                if next + early >= (1 << width) && width < 12 {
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
                if next + early >= (1 << width) && width < 12 {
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
