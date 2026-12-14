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
