//! Digital signatures (ISO 32000-1 §12.8): finding signature fields and
//! verifying them — byte-range coverage, CMS (PKCS#7) message digest and
//! RSA PKCS#1 v1.5 signature over the signed attributes.
//!
//! Certificate chains are not validated against a trust store; the signer
//! certificate's subject and issuer are reported.

use super::document::Document;
use super::forms;
use super::object::Object;
use crate::crypt::asn1::{children, name_text, oid, read, Tlv};
use crate::crypt::rsa::{digest_info_prefix, verify_pkcs1};
use crate::crypt::{Sha1, Sha256, Sha384, Sha512};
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
    pub status: Status,
    /// True if the byte range covers the whole file (no later changes).
    pub covers_whole_file: bool,
}

enum Hasher {
    S1(Sha1),
    S256(Sha256),
    S384(Sha384),
    S512(Sha512),
}

impl Hasher {
    fn new(alg: &str) -> Option<Hasher> {
        Some(match alg {
            "sha1" => Hasher::S1(Sha1::new()),
            "sha256" => Hasher::S256(Sha256::new()),
            "sha384" => Hasher::S384(Sha384::new()),
            "sha512" => Hasher::S512(Sha512::new()),
            _ => return None,
        })
    }
    fn update(&mut self, d: &[u8]) {
        match self {
            Hasher::S1(h) => h.update(d),
            Hasher::S256(h) => h.update(d),
            Hasher::S384(h) => h.update(d),
            Hasher::S512(h) => h.update(d),
        }
    }
    fn finish(self) -> Vec<u8> {
        match self {
            Hasher::S1(h) => h.finalize().to_vec(),
            Hasher::S256(h) => h.finalize().to_vec(),
            Hasher::S384(h) => h.finalize().to_vec(),
            Hasher::S512(h) => h.finalize().to_vec(),
        }
    }
}

fn hash(alg: &str, parts: &[&[u8]]) -> Option<Vec<u8>> {
    let mut h = Hasher::new(alg)?;
    for p in parts {
        h.update(p);
    }
    Some(h.finish())
}

fn digest_name(oid_s: &str) -> Option<&'static str> {
    Some(match oid_s {
        "1.3.14.3.2.26" => "sha1",
        "2.16.840.1.101.3.4.2.1" => "sha256",
        "2.16.840.1.101.3.4.2.2" => "sha384",
        "2.16.840.1.101.3.4.2.3" => "sha512",
        // RSA-with-hash OIDs used in place of a plain digest algorithm.
        "1.2.840.113549.1.1.5" => "sha1",
        "1.2.840.113549.1.1.11" => "sha256",
        "1.2.840.113549.1.1.12" => "sha384",
        "1.2.840.113549.1.1.13" => "sha512",
        _ => return None,
    })
}

struct Cert<'a> {
    serial: &'a [u8],
    issuer_raw: &'a [u8],
    subject: String,
    issuer: String,
    /// (modulus, exponent) for RSA keys.
    rsa: Option<(&'a [u8], &'a [u8])>,
    key_alg: String,
}

fn strip(mut v: &[u8]) -> &[u8] {
    while v.len() > 1 && v[0] == 0 {
        v = &v[1..];
    }
    v
}

fn parse_cert(raw: &[u8]) -> Option<Cert<'_>> {
    let (cert, _) = read(raw)?;
    let parts = children(cert.value);
    let tbs = children(parts.first()?.value);
    // Optional [0] version.
    let off = if tbs.first()?.tag == 0xA0 { 1 } else { 0 };
    let serial = tbs.get(off)?.value;
    let issuer = tbs.get(off + 2)?;
    let subject = tbs.get(off + 4)?;
    let spki = children(tbs.get(off + 5)?.value);
    let alg = oid(children(spki.first()?.value).first()?.value);
    let mut rsa = None;
    if alg == "1.2.840.113549.1.1.1" {
        let bits = spki.get(1)?.value;
        let (key, _) = read(bits.get(1..)?)?;
        let k = children(key.value);
        rsa = Some((strip(k.first()?.value), strip(k.get(1)?.value)));
    }
    Some(Cert { serial, issuer_raw: issuer.raw, subject: name_text(subject.value), issuer: name_text(issuer.value), rsa, key_alg: alg })
}

struct CmsResult {
    status: Status,
    signer: String,
    issuer: String,
    alg: String,
    time: Option<String>,
}

fn utc_time(t: &Tlv<'_>) -> String {
    let s = String::from_utf8_lossy(t.value).into_owned();
    if s.len() >= 12 {
        let (yy, rest) = if t.tag == 0x18 { (s[..4].to_string(), &s[4..]) } else {
            let y: u32 = s[..2].parse().unwrap_or(0);
            (format!("{}", if y < 50 { 2000 + y } else { 1900 + y }), &s[2..])
        };
        if rest.len() >= 10 {
            return format!("{}-{}-{} {}:{}:{} UTC", yy, &rest[0..2], &rest[2..4], &rest[4..6], &rest[6..8], &rest[8..10]);
        }
    }
    s
}

/// Verifies a detached CMS SignedData over `content_digest_of`.
fn verify_cms(der: &[u8], data_parts: &[&[u8]], sha1_inner: bool) -> CmsResult {
    let mut res = CmsResult { status: Status::Invalid("bad CMS".into()), signer: String::new(), issuer: String::new(), alg: String::new(), time: None };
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
    let certs: Vec<Cert<'_>> = sd.iter().filter(|t| t.tag == 0xA0).flat_map(|t| children(t.value)).filter_map(|c| parse_cert(c.raw)).collect();
    let Some(signer_infos) = sd.last().filter(|t| t.tag == 0x31) else { return res };
    let Some(si) = children(signer_infos.value).into_iter().next() else { return res };
    let si = children(si.value);
    // version, sid, digestAlgorithm, [0] signedAttrs?, signatureAlgorithm, signature
    let sid = si.get(1);
    let dig_alg = si.get(2).and_then(|t| children(t.value).first().map(|o| oid(o.value))).unwrap_or_default();
    let Some(alg) = digest_name(&dig_alg) else {
        res.status = Status::Unsupported(format!("digest algorithm {dig_alg}"));
        return res;
    };
    res.alg = alg.to_string();
    let signed_attrs = si.get(3).filter(|t| t.tag == 0xA0);
    let sig_idx = if signed_attrs.is_some() { 5 } else { 4 };
    let sig_alg = si.get(sig_idx - 1).and_then(|t| children(t.value).first().map(|o| oid(o.value))).unwrap_or_default();
    let Some(signature) = si.get(sig_idx).map(|t| t.value) else { return res };
    // Find the signer certificate (issuerAndSerialNumber).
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
    }
    // Content digest.
    let content_digest = if sha1_inner {
        // adbe.pkcs7.sha1: the signed content is the SHA-1 of the ranges.
        let inner = hash("sha1", data_parts).unwrap_or_default();
        let econtent = encap.get(1).and_then(|t| read(t.value).map(|(o, _)| o.value.to_vec()));
        if econtent.as_deref() != Some(&inner[..]) {
            res.status = Status::DigestMismatch;
            return res;
        }
        hash(alg, &[&inner]).unwrap_or_default()
    } else {
        hash(alg, data_parts).unwrap_or_default()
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
            hash(alg, &[&v]).unwrap_or_default()
        }
        None => content_digest,
    };
    let Some(cert) = cert else {
        res.status = Status::Unsupported("signer certificate not embedded".into());
        return res;
    };
    let Some((n, e)) = cert.rsa else {
        res.status = Status::Unsupported(format!("public key algorithm {} (only RSA is verified)", cert.key_alg));
        return res;
    };
    if !(sig_alg.starts_with("1.2.840.113549.1.1.")) {
        res.status = Status::Unsupported(format!("signature algorithm {sig_alg}"));
        return res;
    }
    let ok = verify_pkcs1(n, e, signature, &to_verify, digest_info_prefix(alg).unwrap_or(&[]));
    res.status = if ok { Status::Valid } else { Status::BadSignature };
    res
}

fn opt_text(doc: &Document, d: &super::object::Dict, k: &[u8]) -> Option<String> {
    doc.dict_get(d, k).as_string().map(decode_pdf_text_string)
}

/// Finds and verifies all signed signature fields.
pub fn verify_all(doc: &Document) -> Vec<SignatureInfo> {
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
            status: Status::Invalid("missing byte range".into()),
            covers_whole_file: false,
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
                let r = verify_cms(der, &parts, sub == "adbe.pkcs7.sha1");
                info.status = r.status;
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
                info.status = match cert_bytes.as_deref().and_then(parse_cert) {
                    Some(c) => {
                        info.signer = c.subject.clone();
                        info.issuer = c.issuer.clone();
                        let digest = hash("sha1", &parts).unwrap_or_default();
                        let sig_val = read(der).map(|(t, _)| t.value).unwrap_or(der);
                        match c.rsa {
                            Some((n, e)) => {
                                if verify_pkcs1(n, e, sig_val, &digest, digest_info_prefix("sha1").unwrap()) {
                                    Status::Valid
                                } else {
                                    Status::BadSignature
                                }
                            }
                            None => Status::Unsupported("non-RSA certificate".into()),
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
