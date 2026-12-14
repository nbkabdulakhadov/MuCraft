//! CMS SignedData (RFC 5652) verification for one signer: detached or
//! encapsulated content, the message-digest signed attribute and the
//! signer's signature, plus access to the certificates, attributes and
//! signature value (for time-stamp tokens and revocation data).

use super::asn1::{children, oid, read};
use super::hash::HashAlg;
use super::x509::{self, Certificate};

#[derive(Debug, Clone, PartialEq)]
pub enum Status {
    /// Digest and signature verified.
    Valid,
    /// The signed bytes were changed after signing.
    DigestMismatch,
    /// The cryptographic signature does not verify.
    BadSignature,
    /// Something we cannot check (algorithm, format).
    Unsupported(String),
    /// The signature value is malformed or missing.
    Invalid(String),
}

/// What was signed.
pub enum Content<'a> {
    /// Detached content in pieces (a PDF byte range).
    Detached(&'a [&'a [u8]]),
    /// adbe.pkcs7.sha1: the encapsulated content is the SHA-1 of the pieces.
    Sha1Of(&'a [&'a [u8]]),
    /// The content is encapsulated in the SignedData.
    Encapsulated,
}

#[derive(Debug, Clone)]
pub struct Verified {
    pub status: Status,
    pub signer: Option<Certificate>,
    pub certs: Vec<Certificate>,
    /// Raw CRLs from the SignedData `crls` field.
    pub crls: Vec<Vec<u8>>,
    pub digest: Option<HashAlg>,
    pub signature_alg: String,
    /// The signerInfo signature value (what a signature time stamp covers).
    pub signature: Vec<u8>,
    pub econtent_type: String,
    pub econtent: Option<Vec<u8>>,
    /// Signed and unsigned attributes: (OID, DER of each value).
    pub signed_attrs: Vec<(String, Vec<Vec<u8>>)>,
    pub unsigned_attrs: Vec<(String, Vec<Vec<u8>>)>,
    /// The signing-time attribute (Unix).
    pub signing_time: Option<i64>,
}

fn attrs(t: &[u8]) -> Vec<(String, Vec<Vec<u8>>)> {
    children(t)
        .iter()
        .filter_map(|a| {
            let f = children(a.value);
            let id = oid(f.first()?.value);
            let vals = f.get(1).map(|s| children(s.value).iter().map(|v| v.raw.to_vec()).collect()).unwrap_or_default();
            Some((id, vals))
        })
        .collect()
}

impl Verified {
    pub fn attr(&self, oid: &str) -> Option<&Vec<u8>> {
        self.signed_attrs.iter().chain(&self.unsigned_attrs).find(|(o, _)| o == oid).and_then(|(_, v)| v.first())
    }
}

pub fn verify(der: &[u8], content: Content<'_>) -> Verified {
    let mut res = Verified {
        status: Status::Invalid("bad CMS".into()),
        signer: None,
        certs: Vec::new(),
        crls: Vec::new(),
        digest: None,
        signature_alg: String::new(),
        signature: Vec::new(),
        econtent_type: String::new(),
        econtent: None,
        signed_attrs: Vec::new(),
        unsigned_attrs: Vec::new(),
        signing_time: None,
    };
    let Some((ci, _)) = read(der) else { return res };
    let ci = children(ci.value);
    if ci.len() < 2 || oid(ci[0].value) != "1.2.840.113549.1.7.2" {
        res.status = Status::Invalid("not a SignedData".into());
        return res;
    }
    let Some((sd, _)) = read(ci[1].value) else { return res };
    let sd = children(sd.value);
    // version, digestAlgorithms, encapContentInfo, [0] certificates?, [1] crls?, signerInfos
    let encap = sd.get(2).map(|t| children(t.value)).unwrap_or_default();
    res.econtent_type = encap.first().map(|o| oid(o.value)).unwrap_or_default();
    res.econtent = encap.get(1).and_then(|t| read(t.value)).map(|(o, _)| {
        // A constructed OCTET STRING is the concatenation of its parts.
        if o.tag == 0x24 {
            children(o.value).iter().flat_map(|p| p.value.to_vec()).collect()
        } else {
            o.value.to_vec()
        }
    });
    res.certs = sd.iter().filter(|t| t.tag == 0xA0).flat_map(|t| children(t.value)).filter_map(|c| Certificate::parse(c.raw)).collect();
    res.crls = sd.iter().filter(|t| t.tag == 0xA1).flat_map(|t| children(t.value)).filter(|c| c.tag == 0x30).map(|c| c.raw.to_vec()).collect();
    let Some(signer_infos) = sd.last().filter(|t| t.tag == 0x31) else { return res };
    let Some(si) = children(signer_infos.value).into_iter().next() else { return res };
    let si = children(si.value);
    // version, sid, digestAlgorithm, [0] signedAttrs?, signatureAlgorithm, signature, [1] unsignedAttrs?
    let sid = si.get(1);
    let dig_alg = si.get(2).and_then(|t| children(t.value).first().map(|o| oid(o.value))).unwrap_or_default();
    let Some(h) = HashAlg::from_oid(&dig_alg) else {
        res.status = Status::Unsupported(format!("digest algorithm {dig_alg}"));
        return res;
    };
    res.digest = Some(h);
    let signed = si.get(3).filter(|t| t.tag == 0xA0);
    let sig_idx = if signed.is_some() { 5 } else { 4 };
    let (sig_alg, sig_params) = si.get(sig_idx - 1).map(x509::alg_of).unwrap_or_default();
    res.signature_alg = sig_alg.clone();
    let Some(signature) = si.get(sig_idx).map(|t| t.value) else { return res };
    res.signature = signature.to_vec();
    if let Some(u) = si.get(sig_idx + 1).filter(|t| t.tag == 0xA1) {
        res.unsigned_attrs = attrs(u.value);
    }
    if let Some(sa) = signed {
        res.signed_attrs = attrs(sa.value);
    }
    if let Some(t) = res.attr("1.2.840.113549.1.9.5").and_then(|v| read(v)).and_then(|(t, _)| x509::parse_time(&t)) {
        res.signing_time = Some(t);
    }
    // The signer certificate: issuerAndSerialNumber or [0] subjectKeyIdentifier.
    res.signer = sid.and_then(|s| {
        let p = children(s.value);
        if s.tag == 0x30 && p.len() == 2 {
            res.certs.iter().find(|c| c.serial == p[1].value && c.issuer_raw == p[0].raw).cloned()
        } else if s.tag == 0x80 {
            res.certs.iter().find(|c| c.subject_key_id.as_deref() == Some(s.value)).cloned()
        } else {
            None
        }
    });
    if res.signer.is_none() && res.certs.len() == 1 {
        res.signer = res.certs.first().cloned();
    }
    // The content and its digest.
    let inner;
    let parts: Vec<&[u8]> = match content {
        Content::Detached(p) => p.to_vec(),
        Content::Sha1Of(p) => {
            inner = HashAlg::Sha1.digest(p);
            if res.econtent.as_deref() != Some(&inner[..]) {
                res.status = Status::DigestMismatch;
                return res;
            }
            vec![&inner[..]]
        }
        Content::Encapsulated => match &res.econtent {
            Some(e) => vec![e.as_slice()],
            None => {
                res.status = Status::Invalid("no encapsulated content".into());
                return res;
            }
        },
    };
    let content_digest = h.digest(&parts);
    let message: Vec<u8> = match signed {
        Some(sa) => {
            let md = res.attr("1.2.840.113549.1.9.4").and_then(|v| read(v)).map(|(t, _)| t.value.to_vec());
            if md.as_deref() != Some(&content_digest[..]) {
                res.status = Status::DigestMismatch;
                return res;
            }
            // DER of the attributes with the SET OF tag.
            let mut v = sa.raw.to_vec();
            v[0] = 0x31;
            v
        }
        None => parts.concat(),
    };
    let Some(cert) = &res.signer else {
        res.status = Status::Unsupported("signer certificate not embedded".into());
        return res;
    };
    res.status = match cert.key.verify(&sig_alg, &sig_params, Some(h), &message, signature) {
        Ok(true) => Status::Valid,
        Ok(false) => Status::BadSignature,
        Err(m) => Status::Unsupported(m),
    };
    res
}
