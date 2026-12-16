//! WOFF 1.0 files: sfnt fonts with each table packed on its own.

/// The sfnt font in a WOFF file of either version, or `None` when the data
/// is none.
pub fn unpack(d: &[u8]) -> Option<Vec<u8>> {
    let u32_at = |o: usize| d.get(o..o + 4).map(|b| u32::from_be_bytes([b[0], b[1], b[2], b[3]]) as usize);
    match d.get(..4)? {
        b"wOFF" => {}
        b"wOF2" => return super::woff2::unpack(d),
        _ => return None,
    }
    let n = u16::from_be_bytes([*d.get(12)?, *d.get(13)?]) as usize;
    let mut tables = Vec::with_capacity(n);
    for i in 0..n {
        let e = 44 + 20 * i;
        let (at, packed, full) = (u32_at(e + 4)?, u32_at(e + 8)?, u32_at(e + 12)?);
        let body = d.get(at..at.checked_add(packed)?)?;
        let body = if packed < full && full < 1 << 28 { crate::filter::inflate::zlib_decode(body, full).0 } else { body.to_vec() };
        tables.push((d.get(e..e + 4)?.try_into().ok()?, body));
    }
    Some(sfnt(u32_at(4)? as u32, tables))
}

/// The tables as one font file.
pub(super) fn sfnt(flavor: u32, mut tables: Vec<([u8; 4], Vec<u8>)>) -> Vec<u8> {
    tables.sort_by_key(|t| t.0);
    let n = tables.len();
    let mut out = flavor.to_be_bytes().to_vec();
    let power = (n.max(1) as u16).ilog2();
    for v in [n as u16, 16 << power, power as u16, (16 * n as u16).wrapping_sub(16 << power)] {
        out.extend_from_slice(&v.to_be_bytes());
    }
    let mut at = 12 + 16 * n;
    for (tag, body) in &tables {
        let sum = body.chunks(4).fold(0u32, |s, c| s.wrapping_add((0..4).fold(0, |v, i| v << 8 | c.get(i).copied().unwrap_or(0) as u32)));
        out.extend_from_slice(tag);
        for v in [sum, at as u32, body.len() as u32] {
            out.extend_from_slice(&v.to_be_bytes());
        }
        at += body.len().next_multiple_of(4);
    }
    for (_, body) in tables {
        out.extend_from_slice(&body);
        out.resize(out.len().next_multiple_of(4), 0);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_table_comes_out_whole() {
        let body = vec![7u8; 500];
        let packed = crate::filter::deflate::zlib_encode(&body, 6);
        let mut w = b"wOFF\0\x01\0\0".to_vec();
        w.extend([0; 4]);
        w.extend([0, 1, 0, 0]);
        w.resize(44, 0);
        w.extend(b"glyf");
        for v in [64u32, packed.len() as u32, 500, 9] {
            w.extend(v.to_be_bytes());
        }
        w.extend(&packed);
        let f = unpack(&w).unwrap();
        assert_eq!((&f[..6], &f[12..16], &f[28..]), (&b"\0\x01\0\0\0\x01"[..], &b"glyf"[..], &body[..]));
        assert!(unpack(&w[..70]).is_none() && unpack(b"OTTO").is_none());
    }
}
