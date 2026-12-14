//! RunLengthDecode (ISO 32000-1 §7.4.5).

use super::FilterError;

/// Decodes RunLength data: a length byte L in 0..=127 copies the next L+1 bytes, 129..=255
/// repeats the next byte 257-L times, and 128 is EOD (missing EOD is accepted).
/// A truncated literal run keeps the bytes present and reports an error.
pub fn run_length_decode(input: &[u8]) -> (Vec<u8>, Option<FilterError>) {
    let mut out = Vec::with_capacity(input.len().saturating_mul(2).min(1 << 26));
    let mut i = 0;
    while i < input.len() {
        let l = input[i] as usize;
        i += 1;
        if l < 128 {
            let n = l + 1;
            let avail = input.len() - i;
            if avail < n {
                out.extend_from_slice(&input[i..]);
                return (out, Some(FilterError("runlength: truncated literal run".into())));
            }
            out.extend_from_slice(&input[i..i + n]);
            i += n;
        } else if l > 128 {
            let Some(&b) = input.get(i) else {
                return (out, Some(FilterError("runlength: truncated repeat run".into())));
            };
            i += 1;
            out.resize(out.len() + (257 - l), b);
        } else {
            break;
        }
    }
    (out, None)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decode() {
        let enc = [2, b'a', b'b', b'c', 253, b'x', 0, b'y', 128, 5, 5];
        assert_eq!(run_length_decode(&enc), (b"abcxxxxy".to_vec(), None));
        assert_eq!(run_length_decode(&[129, 0]), (vec![0; 128], None));
        assert_eq!(run_length_decode(&[]), (vec![], None));
        let (d, e) = run_length_decode(&[3, b'a', b'b']);
        assert_eq!(d, b"ab");
        assert!(e.is_some());
        let (d, e) = run_length_decode(&[0, b'q', 200]);
        assert_eq!(d, b"q");
        assert!(e.is_some());
    }
}
