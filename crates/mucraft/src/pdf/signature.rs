//! Digital signatures (ISO 32000-1 §12.8): finding signature fields and
//! verifying them — byte-range coverage, the CMS (PKCS#7) message digest,
//! the signer's RSA (PKCS#1 v1.5) or ECDSA signature over the signed
//! attributes, and the signer certificate's path to a trust anchor (the
//! system CA bundle plus caller-supplied certificates).

use super::document::Document;
use super::forms;
use super::object::Object;
use crate::crypt::asn1::{children, oid, read, Tlv};
use crate::crypt::hash::HashAlg;
use crate::crypt::x509::{self, Certificate, Trust};
use crate::font::encodings::decode_pdf_text_string;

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

#[derive(Debug, Clone)]
pub struct SignatureInfo {
    pub field: String,
    pub sub_filter: String,
    pub signer: String,
    pub issuer: String,
    pub signing_time: Option<String>,
    pub reason: Option<String>,
    pub location: Option<String>,
    pub digest_algorithm: String,
    /// Signer key, e.g. "RSA 2048" or "EC P-256".
    pub key: String,
    pub status: Status,
    /// True if the byte range covers the whole file (no later changes).
    pub covers_whole_file: bool,
    /// Certificate path validation result.
    pub trust: Trust,
}

struct CmsResult {
    status: Status,
    signer: String,
    issuer: String,
    alg: String,
    key: String,
    time: Option<String>,
    trust: Trust,
}

fn utc_time(t: &Tlv<'_>) -> String {
    x509::parse_time(t).map(x509::format_time).unwrap_or_else(|| String::from_utf8_lossy(t.value).into_owned())
}

/// Verifies a detached CMS SignedData over the byte ranges `data_parts`.
fn verify_cms(der: &[u8], data_parts: &[&[u8]], sha1_inner: bool, anchors: &[Certificate]) -> CmsResult {
    let mut res = CmsResult {
        status: Status::Invalid("bad CMS".into()),
        signer: String::new(),
        issuer: String::new(),
        alg: String::new(),
        key: String::new(),
        time: None,
        trust: Trust::Untrusted("not checked".into()),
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
    let certs: Vec<Certificate> = sd.iter().filter(|t| t.tag == 0xA0).flat_map(|t| children(t.value)).filter_map(|c| Certificate::parse(c.raw)).collect();
    let Some(signer_infos) = sd.last().filter(|t| t.tag == 0x31) else { return res };
    let Some(si) = children(signer_infos.value).into_iter().next() else { return res };
    let si = children(si.value);
    // version, sid, digestAlgorithm, [0] signedAttrs?, signatureAlgorithm, signature
    let sid = si.get(1);
    let dig_alg = si.get(2).and_then(|t| children(t.value).first().map(|o| oid(o.value))).unwrap_or_default();
    let Some(h) = HashAlg::from_oid(&dig_alg) else {
        res.status = Status::Unsupported(format!("digest algorithm {dig_alg}"));
        return res;
    };
    res.alg = h.name().to_string();
    let signed_attrs = si.get(3).filter(|t| t.tag == 0xA0);
    let sig_idx = if signed_attrs.is_some() { 5 } else { 4 };
    let sig_alg = si.get(sig_idx - 1).and_then(|t| children(t.value).first().map(|o| oid(o.value))).unwrap_or_default();
    let Some(signature) = si.get(sig_idx).map(|t| t.value) else { return res };
    // The signer certificate (issuerAndSerialNumber).
    let cert = sid.and_then(|s| {
        let p = children(s.value);
        if s.tag == 0x30 && p.len() == 2 {
            certs.iter().find(|c| c.serial == p[1].value && c.issuer_raw == p[0].raw)
        } else {
            certs.first()
        }
    });
    if let Some(c) = cert {
        res.signer = c.subject.clone();
        res.issuer = c.issuer.clone();
        res.key = c.key.describe();
    }
    // Content digest.
    let content_digest = if sha1_inner {
        // adbe.pkcs7.sha1: the signed content is the SHA-1 of the ranges.
        let inner = HashAlg::Sha1.digest(data_parts);
        let econtent = encap.get(1).and_then(|t| read(t.value).map(|(o, _)| o.value.to_vec()));
        if econtent.as_deref() != Some(&inner[..]) {
            res.status = Status::DigestMismatch;
            return res;
        }
        h.digest(&[&inner])
    } else {
        h.digest(data_parts)
    };
    // What the signature is computed over.
    let to_verify: Vec<u8> = match signed_attrs {
        Some(sa) => {
            let mut md = None;
            for attr in children(sa.value) {
                let a = children(attr.value);
                if a.len() < 2 {
                    continue;
                }
                let vals = children(a[1].value);
                match oid(a[0].value).as_str() {
                    "1.2.840.113549.1.9.4" => md = vals.first().map(|v| v.value.to_vec()),
                    "1.2.840.113549.1.9.5" => res.time = vals.first().map(utc_time),
                    _ => {}
                }
            }
            if md.as_deref() != Some(&content_digest[..]) {
                res.status = Status::DigestMismatch;
                return res;
            }
            // DER of the attributes with the SET OF tag (0x31).
            let mut v = sa.raw.to_vec();
            v[0] = 0x31;
            h.digest(&[&v])
        }
        None => content_digest,
    };
    let Some(cert) = cert else {
        res.status = Status::Unsupported("signer certificate not embedded".into());
        return res;
    };
    if sig_alg == "1.2.840.113549.1.1.10" {
        res.status = Status::Unsupported("RSASSA-PSS signatures".into());
        return res;
    }
    res.status = match cert.key.verify_digest(&sig_alg, h, &to_verify, signature) {
        Ok(true) => Status::Valid,
        Ok(false) => Status::BadSignature,
        Err(m) => Status::Unsupported(m),
    };
    res.trust = x509::evaluate(cert, &certs, anchors, x509::now());
    res
}

fn opt_text(doc: &Document, d: &super::object::Dict, k: &[u8]) -> Option<String> {
    doc.dict_get(d, k).as_string().map(decode_pdf_text_string)
}

/// Finds and verifies all signed signature fields, checking certificates
/// against the system trust store.
pub fn verify_all(doc: &Document) -> Vec<SignatureInfo> {
    verify_with(doc, &x509::system_anchors())
}

/// Like [`verify_all`] with an explicit set of trust anchors.
pub fn verify_with(doc: &Document, anchors: &[Certificate]) -> Vec<SignatureInfo> {
    let data = doc.data();
    let mut out = Vec::new();
    for f in forms::fields(doc) {
        if f.kind != "Sig" {
            continue;
        }
        let Some(id) = f.id else { continue };
        let fobj = doc.get(id);
        let Some(fd) = fobj.as_dict() else { continue };
        let v = doc.dict_get(fd, b"V");
        let Some(sd) = v.as_dict() else { continue };
        let sub = sd.get_name(b"SubFilter").map(|n| String::from_utf8_lossy(n).into_owned()).unwrap_or_default();
        let mut info = SignatureInfo {
            field: f.name.clone(),
            sub_filter: sub.clone(),
            signer: opt_text(doc, sd, b"Name").unwrap_or_default(),
            issuer: String::new(),
            signing_time: opt_text(doc, sd, b"M"),
            reason: opt_text(doc, sd, b"Reason"),
            location: opt_text(doc, sd, b"Location"),
            digest_algorithm: String::new(),
            key: String::new(),
            status: Status::Invalid("missing byte range".into()),
            covers_whole_file: false,
            trust: Trust::Untrusted("not checked".into()),
        };
        let br: Vec<usize> = doc.dict_get(sd, b"ByteRange").as_array().map(|a| a.iter().filter_map(|x| doc.resolve(x).as_int()).map(|v| v.max(0) as usize).collect()).unwrap_or_default();
        if br.len() < 4 || br.len() % 2 != 0 {
            out.push(info);
            continue;
        }
        let mut parts: Vec<&[u8]> = Vec::new();
        let mut ok_range = true;
        for c in br.chunks(2) {
            match c[0].checked_add(c[1]) {
                Some(e) if e <= data.len() => parts.push(&data[c[0]..e]),
                _ => ok_range = false,
            }
        }
        if !ok_range {
            info.status = Status::Invalid("byte range outside the file".into());
            out.push(info);
            continue;
        }
        let last_end = br[br.len() - 2] + br[br.len() - 1];
        info.covers_whole_file = br[0] == 0 && last_end == data.len();
        let contents = doc.dict_get(sd, b"Contents");
        let Some(sig) = contents.as_string() else {
            info.status = Status::Invalid("no /Contents".into());
            out.push(info);
            continue;
        };
        // Strip zero padding of the hex placeholder.
        let der_len = read(sig).map(|(t, _)| t.raw.len()).unwrap_or(sig.len());
        let der = &sig[..der_len.min(sig.len())];
        match sub.as_str() {
            "adbe.pkcs7.detached" | "ETSI.CAdES.detached" | "adbe.pkcs7.sha1" => {
                let r = verify_cms(der, &parts, sub == "adbe.pkcs7.sha1", anchors);
                info.status = r.status;
                info.key = r.key;
                info.trust = r.trust;
                if !r.signer.is_empty() {
                    info.signer = r.signer;
                }
                info.issuer = r.issuer;
                info.digest_algorithm = r.alg;
                if r.time.is_some() {
                    info.signing_time = r.time;
                }
            }
            "adbe.x509.rsa_sha1" => {
                let cert_obj = doc.dict_get(sd, b"Cert");
                let cert_bytes = match &cert_obj {
                    Object::String(s) => Some(s.to_vec()),
                    Object::Array(a) => a.first().and_then(|c| doc.resolve(c).as_string().map(|s| s.to_vec())),
                    _ => None,
                };
                info.digest_algorithm = "sha1".into();
                info.status = match cert_bytes.as_deref().and_then(Certificate::parse) {
                    Some(c) => {
                        info.signer = c.subject.clone();
                        info.issuer = c.issuer.clone();
                        info.key = c.key.describe();
                        let digest = HashAlg::Sha1.digest(&parts);
                        let sig_val = read(der).map(|(t, _)| t.value).unwrap_or(der);
                        info.trust = x509::evaluate(&c, &[], anchors, x509::now());
                        match c.key.verify_digest("1.2.840.113549.1.1.5", HashAlg::Sha1, &digest, sig_val) {
                            Ok(true) => Status::Valid,
                            Ok(false) => Status::BadSignature,
                            Err(m) => Status::Unsupported(m),
                        }
                    }
                    None => Status::Invalid("missing /Cert".into()),
                };
            }
            other => info.status = Status::Unsupported(format!("SubFilter {other}")),
        }
        out.push(info);
    }
    out
}
