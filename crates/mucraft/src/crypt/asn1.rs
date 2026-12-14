//! Minimal DER (ASN.1) reader for CMS signatures and X.509 certificates.

#[derive(Debug, Clone, Copy)]
pub struct Tlv<'a> {
    pub tag: u8,
    /// Value bytes.
    pub value: &'a [u8],
    /// Whole encoding (tag + length + value).
    pub raw: &'a [u8],
}

/// Reads one TLV from the front of `d`; returns it and the rest.
pub fn read(d: &[u8]) -> Option<(Tlv<'_>, &[u8])> {
    let tag = *d.first()?;
    let l0 = *d.get(1)? as usize;
    let (len, hdr) = if l0 < 0x80 {
        (l0, 2)
    } else {
        let n = l0 & 0x7F;
        if n == 0 || n > 4 {
            return None;
        }
        let mut v = 0usize;
        for i in 0..n {
            v = (v << 8) | *d.get(2 + i)? as usize;
        }
        (v, 2 + n)
    };
    let end = hdr.checked_add(len)?;
    if end > d.len() {
        return None;
    }
    Some((Tlv { tag, value: &d[hdr..end], raw: &d[..end] }, &d[end..]))
}

/// All TLVs inside a constructed value.
pub fn children(d: &[u8]) -> Vec<Tlv<'_>> {
    let mut out = Vec::new();
    let mut rest = d;
    while !rest.is_empty() {
        match read(rest) {
            Some((t, r)) => {
                out.push(t);
                rest = r;
            }
            None => break,
        }
    }
    out
}

/// Formats an OBJECT IDENTIFIER in dotted notation.
pub fn oid(v: &[u8]) -> String {
    let mut parts = Vec::new();
    if let Some(&f) = v.first() {
        parts.push((f / 40).to_string());
        parts.push((f % 40).to_string());
    }
    let mut acc: u64 = 0;
    for &b in v.iter().skip(1) {
        acc = (acc << 7) | (b & 0x7F) as u64;
        if b & 0x80 == 0 {
            parts.push(acc.to_string());
            acc = 0;
        }
    }
    parts.join(".")
}

/// Reads a distinguished name's common name (or the whole name as text).
pub fn name_text(name: &[u8]) -> String {
    let mut parts = Vec::new();
    for rdn in children(name) {
        for atv in children(rdn.value) {
            let c = children(atv.value);
            if c.len() >= 2 {
                let key = match oid(c[0].value).as_str() {
                    "2.5.4.3" => "CN",
                    "2.5.4.10" => "O",
                    "2.5.4.11" => "OU",
                    "2.5.4.6" => "C",
                    "2.5.4.7" => "L",
                    "1.2.840.113549.1.9.1" => "E",
                    _ => continue,
                };
                parts.push(format!("{key}={}", String::from_utf8_lossy(c[1].value)));
            }
        }
    }
    parts.join(", ")
}

// ---------------------------------------------------------------------------
// DER writing

/// Encodes a TLV with a definite length.
pub fn tlv(tag: u8, value: &[u8]) -> Vec<u8> {
    let mut out = vec![tag];
    let n = value.len();
    if n < 0x80 {
        out.push(n as u8);
    } else {
        let bytes: Vec<u8> = n.to_be_bytes().iter().copied().skip_while(|&b| b == 0).collect();
        out.push(0x80 | bytes.len() as u8);
        out.extend(bytes);
    }
    out.extend_from_slice(value);
    out
}

pub fn seq(items: &[Vec<u8>]) -> Vec<u8> {
    tlv(0x30, &items.concat())
}

/// A SET OF with its elements sorted (DER).
pub fn set_of(items: &[Vec<u8>]) -> Vec<u8> {
    let mut v = items.to_vec();
    v.sort();
    tlv(0x31, &v.concat())
}

/// Context-specific constructed `[n]`.
pub fn ctx(n: u8, content: &[u8]) -> Vec<u8> {
    tlv(0xA0 | n, content)
}

/// A non-negative INTEGER from big-endian magnitude bytes.
pub fn int_bytes(mag: &[u8]) -> Vec<u8> {
    let mut m: Vec<u8> = mag.iter().copied().skip_while(|&b| b == 0).collect();
    if m.is_empty() || m[0] & 0x80 != 0 {
        m.insert(0, 0);
    }
    tlv(0x02, &m)
}

pub fn int(v: u64) -> Vec<u8> {
    int_bytes(&v.to_be_bytes())
}

pub fn octets(v: &[u8]) -> Vec<u8> {
    tlv(0x04, v)
}

pub fn null() -> Vec<u8> {
    vec![0x05, 0x00]
}

/// OBJECT IDENTIFIER from dotted notation.
pub fn oid_der(dotted: &str) -> Vec<u8> {
    let parts: Vec<u64> = dotted.split('.').filter_map(|p| p.parse().ok()).collect();
    let mut body = Vec::new();
    if parts.len() >= 2 {
        body.push((parts[0] * 40 + parts[1]) as u8);
    }
    for &p in parts.iter().skip(2) {
        let mut tmp = vec![(p & 0x7F) as u8];
        let mut v = p >> 7;
        while v > 0 {
            tmp.push(0x80 | (v & 0x7F) as u8);
            v >>= 7;
        }
        tmp.reverse();
        body.extend(tmp);
    }
    tlv(0x06, &body)
}

/// AlgorithmIdentifier with optional NULL parameters.
pub fn alg_id(dotted: &str, null_params: bool) -> Vec<u8> {
    if null_params {
        seq(&[oid_der(dotted), null()])
    } else {
        seq(&[oid_der(dotted)])
    }
}

/// UTCTime (years 1950-2049) or GeneralizedTime for a Unix time.
pub fn time(unix: i64) -> Vec<u8> {
    let (y, mo, d, h, mi, s) = super::x509::civil(unix);
    if (1950..2050).contains(&y) {
        tlv(0x17, format!("{:02}{mo:02}{d:02}{h:02}{mi:02}{s:02}Z", y % 100).as_bytes())
    } else {
        tlv(0x18, format!("{y:04}{mo:02}{d:02}{h:02}{mi:02}{s:02}Z").as_bytes())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn der_round_trip() {
        let o = oid_der("1.2.840.113549.1.7.2");
        assert_eq!(o, vec![0x06, 0x09, 0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x07, 0x02]);
        assert_eq!(oid(read(&o).unwrap().0.value), "1.2.840.113549.1.7.2");
        assert_eq!(int(0x80), vec![0x02, 0x02, 0x00, 0x80]);
        assert_eq!(int(0), vec![0x02, 0x01, 0x00]);
        let big = tlv(0x04, &[7u8; 300]);
        assert_eq!(&big[..4], &[0x04, 0x82, 0x01, 0x2c]);
        assert_eq!(read(&big).unwrap().0.value.len(), 300);
    }
}
