//! Certificate revocation checking: OCSP (RFC 6960) requests and responses
//! and CRLs (RFC 5280 §5), from embedded data (PDF DSS, CMS attributes) or
//! fetched over HTTP from the URLs in the certificate.

use super::asn1::{alg_id, children, octets, oid, read, seq, tlv, Tlv};
use super::hash::HashAlg;
use super::x509::{self, alg_of, Certificate};

#[derive(Debug, Clone, PartialEq)]
pub enum RevStatus {
    /// Not revoked according to an OCSP response or CRL issued at `at`.
    Good { source: &'static str, at: i64 },
    Revoked { source: &'static str, at: i64 },
    /// No usable revocation information.
    Unknown(String),
}

fn strip(v: &[u8]) -> &[u8] {
    let mut v = v;
    while v.len() > 1 && v[0] == 0 {
        v = &v[1..];
    }
    v
}

fn cert_id(h: HashAlg, cert: &Certificate, issuer: &Certificate) -> Vec<u8> {
    seq(&[alg_id(h.oid(), true), octets(&h.digest(&[&issuer.subject_raw])), octets(&h.digest(&[&issuer.key_bits])), tlv(0x02, &cert.serial)])
}

fn cert_id_matches(id: &Tlv<'_>, cert: &Certificate, issuer: &Certificate) -> bool {
    let f = children(id.value);
    let Some(h) = f.first().and_then(|a| HashAlg::from_oid(&alg_of(a).0)) else { return false };
    f.len() >= 4
        && f[1].value == h.digest(&[&issuer.subject_raw]).as_slice()
        && f[2].value == h.digest(&[&issuer.key_bits]).as_slice()
        && strip(f[3].value) == strip(&cert.serial)
}

/// An OCSP request for one certificate.
pub fn ocsp_request(cert: &Certificate, issuer: &Certificate) -> Vec<u8> {
    seq(&[seq(&[seq(&[seq(&[cert_id(HashAlg::Sha1, cert, issuer)])])])])
}

/// The status of `cert` in an OCSP response, if the response covers it and
/// its signature (by the issuer or a delegated responder) verifies.
pub fn check_ocsp(resp: &[u8], cert: &Certificate, issuer: &Certificate) -> Option<RevStatus> {
    let (r, _) = read(resp)?;
    let f = children(r.value);
    if f.first()?.value != [0] {
        return None; // not "successful"
    }
    let rb = children(read(f.get(1)?.value)?.0.value);
    if oid(rb.first()?.value) != "1.3.6.1.5.5.7.48.1.1" {
        return None;
    }
    let (basic, _) = read(rb.get(1)?.value)?;
    let b = children(basic.value);
    let tbs = b.first()?;
    let (alg, params) = alg_of(b.get(1)?);
    let sig = b.get(2)?.value.get(1..)?;
    let certs: Vec<Certificate> = b.iter().skip(3).find(|t| t.tag == 0xA0).and_then(|t| read(t.value)).map(|(s, _)| children(s.value).iter().filter_map(|c| Certificate::parse(c.raw)).collect()).unwrap_or_default();
    // The responder: the issuer itself or a certificate it issued for OCSP signing.
    let delegated = certs.iter().filter(|c| c.signed_by(issuer) && c.eku.iter().any(|e| e == "1.3.6.1.5.5.7.3.9"));
    let signed = std::iter::once(issuer).chain(delegated).any(|r| r.key.verify(&alg, &params, None, tbs.raw, sig).unwrap_or(false));
    if !signed {
        return None;
    }
    let rd = children(tbs.value);
    let off = if rd.first()?.tag == 0xA0 { 1 } else { 0 };
    let produced = x509::parse_time(rd.get(off + 1)?)?;
    for single in children(rd.get(off + 2)?.value) {
        let s = children(single.value);
        if !s.first().map(|id| cert_id_matches(id, cert, issuer)).unwrap_or(false) {
            continue;
        }
        let st = s.get(1)?;
        let this_update = s.get(2).and_then(x509::parse_time).unwrap_or(produced);
        return Some(match st.tag {
            0x80 => RevStatus::Good { source: "OCSP", at: this_update },
            0xA1 => RevStatus::Revoked { source: "OCSP", at: children(st.value).first().and_then(x509::parse_time).unwrap_or(this_update) },
            _ => RevStatus::Unknown("the OCSP responder does not know the certificate".into()),
        });
    }
    None
}

/// The status of `cert` in a CRL, if the CRL is the issuer's and verifies.
pub fn check_crl(crl: &[u8], cert: &Certificate, issuer: &Certificate) -> Option<RevStatus> {
    let (c, _) = read(crl)?;
    let f = children(c.value);
    let tbs = f.first()?;
    let (alg, params) = alg_of(f.get(1)?);
    let sig = f.get(2)?.value.get(1..)?;
    if !issuer.key.verify(&alg, &params, None, tbs.raw, sig).unwrap_or(false) {
        return None;
    }
    let t = children(tbs.value);
    let off = if t.first()?.tag == 0x02 { 1 } else { 0 };
    if t.get(off + 1)?.raw != issuer.subject_raw.as_slice() {
        return None;
    }
    let this_update = x509::parse_time(t.get(off + 2)?)?;
    let revoked = t.iter().skip(off + 3).find(|x| x.tag == 0x30);
    if let Some(list) = revoked {
        for entry in children(list.value) {
            let e = children(entry.value);
            if e.first().map(|s| strip(s.value) == strip(&cert.serial)).unwrap_or(false) {
                return Some(RevStatus::Revoked { source: "CRL", at: e.get(1).and_then(x509::parse_time).unwrap_or(this_update) });
            }
        }
    }
    Some(RevStatus::Good { source: "CRL", at: this_update })
}

/// Fetches an OCSP response from the certificate's responder.
pub fn fetch_ocsp(cert: &Certificate, issuer: &Certificate) -> Result<Vec<u8>, String> {
    let url = cert.ocsp_urls.iter().find(|u| u.starts_with("http://")).ok_or("no OCSP responder URL")?;
    crate::util::net::post(url, "application/ocsp-request", &ocsp_request(cert, issuer))
}

/// Downloads the certificate's CRL (DER or PEM).
pub fn fetch_crl(cert: &Certificate) -> Result<Vec<u8>, String> {
    let url = cert.crl_urls.iter().find(|u| u.starts_with("http://")).ok_or("no CRL distribution point")?;
    let d = crate::util::net::get(url)?;
    Ok(x509::pem_blocks(&d, "X509 CRL").into_iter().next().unwrap_or(d))
}

/// Revocation information collected or fetched for a certificate path.
#[derive(Debug, Clone, Default)]
pub struct RevData {
    pub ocsps: Vec<Vec<u8>>,
    pub crls: Vec<Vec<u8>>,
}

/// The status of `cert` from `data`, fetching (and adding to `data`) OCSP
/// or CRL data online when allowed and nothing usable is embedded.
pub fn status(cert: &Certificate, issuer: &Certificate, data: &mut RevData, online: bool) -> RevStatus {
    if cert.ocsp_nocheck {
        return RevStatus::Good { source: "ocsp-nocheck", at: cert.not_before };
    }
    let embedded = data.ocsps.iter().find_map(|r| check_ocsp(r, cert, issuer)).or_else(|| data.crls.iter().find_map(|c| check_crl(c, cert, issuer)));
    if let Some(s) = embedded {
        return s;
    }
    if !online {
        return RevStatus::Unknown(if cert.ocsp_urls.is_empty() && cert.crl_urls.is_empty() { "the certificate names no OCSP responder or CRL".into() } else { "no embedded revocation data (check online with -o)".into() });
    }
    let mut errors = Vec::new();
    match fetch_ocsp(cert, issuer) {
        Ok(r) => {
            if let Some(s) = check_ocsp(&r, cert, issuer) {
                data.ocsps.push(r);
                return s;
            }
            errors.push("the OCSP response is unusable".to_string());
        }
        Err(e) => errors.push(e),
    }
    match fetch_crl(cert) {
        Ok(c) => {
            if let Some(s) = check_crl(&c, cert, issuer) {
                data.crls.push(c);
                return s;
            }
            errors.push("the CRL is unusable".to_string());
        }
        Err(e) => errors.push(e),
    }
    RevStatus::Unknown(errors.join("; "))
}
