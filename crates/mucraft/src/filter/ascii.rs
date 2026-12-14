//! ASCIIHexDecode and ASCII85Decode (ISO 32000-1 §7.4.2, §7.4.3).

use super::FilterError;

/// PDF white-space characters (NUL, TAB, LF, FF, CR, SPACE).
#[inline(always)]
fn is_pdf_space(c: u8) -> bool {
    matches!(c, 0 | 9 | 10 | 12 | 13 | 32)
}

const HEX_SPACE: u8 = 0x10;
const HEX_END: u8 = 0x11;
const HEX_BAD: u8 = 0xFF;

static HEX_CLASS: [u8; 256] = {
    let mut t = [HEX_BAD; 256];
    let mut i = 0;
    while i < 10 {
        t[b'0' as usize + i] = i as u8;
        i += 1;
    }
    let mut i = 0;
    while i < 6 {
        t[b'a' as usize + i] = 10 + i as u8;
        t[b'A' as usize + i] = 10 + i as u8;
        i += 1;
    }
    t[0] = HEX_SPACE;
    t[9] = HEX_SPACE;
    t[10] = HEX_SPACE;
    t[12] = HEX_SPACE;
    t[13] = HEX_SPACE;
    t[32] = HEX_SPACE;
    t[b'>' as usize] = HEX_END;
    t
};

/// Decodes ASCIIHex data: white space is ignored, `>` ends the data, and an odd final digit is
/// treated as if followed by `0`. Any other character stops decoding with an error.
pub fn ascii_hex_decode(input: &[u8]) -> (Vec<u8>, Option<FilterError>) {
    let mut out = Vec::with_capacity(input.len() / 2 + 1);
    let mut hi: Option<u8> = None;
    let mut error = None;
    for &c in input {
        let v = HEX_CLASS[c as usize];
        if v < 16 {
            match hi.take() {
                Some(h) => out.push(h << 4 | v),
                None => hi = Some(v),
            }
        } else if v == HEX_SPACE {
            continue;
        } else if v == HEX_END {
            break;
        } else {
            error = Some(FilterError(format!("asciihex: invalid character 0x{c:02x}")));
            break;
        }
    }
    if let Some(h) = hi {
        out.push(h << 4);
    }
    (out, error)
}

/// Decodes ASCII85 data: `z` stands for four zero bytes, white space is ignored, `~>` (or a lone
/// `~`) ends the data, and a final partial group of n (2..=4) characters yields n-1 bytes.
/// A leading `<~` is tolerated. Invalid characters or overflowing groups stop with an error.
pub fn ascii85_decode(input: &[u8]) -> (Vec<u8>, Option<FilterError>) {
    let mut out = Vec::with_capacity(input.len() / 5 * 4 + 4);
    let mut i = 0;
    while i < input.len() && is_pdf_space(input[i]) {
        i += 1;
    }
    if input[i..].starts_with(b"<~") {
        i += 2;
    }
    let mut acc: u64 = 0;
    let mut n = 0usize;
    let mut error = None;
    while i < input.len() {
        let c = input[i];
        i += 1;
        if (b'!'..=b'u').contains(&c) {
            acc = acc * 85 + (c - b'!') as u64;
            n += 1;
            if n == 5 {
                if acc > u32::MAX as u64 {
                    error = Some(FilterError("ascii85: group value out of range".into()));
                    n = 0;
                    break;
                }
                out.extend_from_slice(&(acc as u32).to_be_bytes());
                acc = 0;
                n = 0;
            }
        } else if c == b'z' && n == 0 {
            out.extend_from_slice(&[0; 4]);
        } else if is_pdf_space(c) {
            continue;
        } else if c == b'~' {
            break;
        } else {
            error = Some(FilterError(format!("ascii85: invalid character 0x{c:02x}")));
            break;
        }
    }
    match n {
        0 => {}
        1 => {
            if error.is_none() {
                error = Some(FilterError("ascii85: incomplete final group".into()));
            }
        }
        _ => {
            for _ in n..5 {
                acc = acc * 85 + 84;
            }
            if acc > u32::MAX as u64 {
                if error.is_none() {
                    error = Some(FilterError("ascii85: group value out of range".into()));
                }
            } else {
                out.extend_from_slice(&(acc as u32).to_be_bytes()[..n - 1]);
            }
        }
    }
    (out, error)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn a85_encode(data: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        for ch in data.chunks(4) {
            let mut b = [0u8; 4];
            b[..ch.len()].copy_from_slice(ch);
            let mut v = u32::from_be_bytes(b);
            if ch.len() == 4 && v == 0 {
                out.push(b'z');
                continue;
            }
            let mut d = [0u8; 5];
            for k in (0..5).rev() {
                d[k] = (v % 85) as u8 + b'!';
                v /= 85;
            }
            out.extend_from_slice(&d[..ch.len() + 1]);
        }
        out.extend_from_slice(b"~>");
        out
    }

    #[test]
    fn hex() {
        assert_eq!(ascii_hex_decode(b"48 65 6c6C 6f>"), (b"Hello".to_vec(), None));
        assert_eq!(ascii_hex_decode(b"901FA>"), (vec![0x90, 0x1F, 0xA0], None));
        assert_eq!(ascii_hex_decode(b"901FA"), (vec![0x90, 0x1F, 0xA0], None));
        assert_eq!(ascii_hex_decode(b"\n\t\r\x0c\x00 4 1 >zz"), (vec![0x41], None));
        let (d, e) = ascii_hex_decode(b"41 4G");
        assert_eq!(d, vec![0x41, 0x40]);
        assert!(e.is_some());
    }

    #[test]
    fn a85_known() {
        // "Man " -> "9jqo^", from the classic example.
        assert_eq!(ascii85_decode(b"9jqo^~>"), (b"Man ".to_vec(), None));
        assert_eq!(ascii85_decode(b"<~9jqo^~>"), (b"Man ".to_vec(), None));
        assert_eq!(ascii85_decode(b"z~>"), (vec![0; 4], None));
        assert_eq!(ascii85_decode(b"9j q\no ^ z 9jqo~>"), (b"Man \0\0\0\0Man".to_vec(), None));
        assert_eq!(ascii85_decode(b"~>"), (vec![], None));
        assert_eq!(ascii85_decode(b"s8W-!~>"), (vec![0xFF; 4], None));
        assert!(ascii85_decode(b"s8W-\"~>").1.is_some()); // > 2^32-1
        assert!(ascii85_decode(b"9jqo^9~>").1.is_some()); // single trailing char
        assert!(ascii85_decode(b"9jzqo~>").1.is_some()); // z inside a group
        assert!(ascii85_decode(b"9jqo^{").1.is_some());
    }

    #[test]
    fn a85_round_trip() {
        let mut x = 5u32;
        for len in 0..200 {
            let data: Vec<u8> = (0..len)
                .map(|i| {
                    x = x.wrapping_mul(747_796_405).wrapping_add(2_891_336_453);
                    if i % 9 < 4 { 0 } else { (x >> 24) as u8 }
                })
                .collect();
            let enc = a85_encode(&data);
            assert_eq!(ascii85_decode(&enc), (data, None), "len {len}");
        }
    }
}
