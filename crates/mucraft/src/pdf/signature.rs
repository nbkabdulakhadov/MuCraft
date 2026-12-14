//! Digital signatures (ISO 32000-1 §12.8, ISO 32000-2 §12.8, PAdES):
//! finding signature fields and verifying them —
//!
//! - byte-range coverage and the CMS (PKCS#7) signature (`crypt::cms`):
//!   RSA PKCS#1 v1.5 / PSS, ECDSA and Ed25519;
//! - signature time stamps and document time stamps (RFC 3161);
//! - the signer certificate's path to a trust anchor (system CA bundle plus
//!   caller-supplied certificates), evaluated at the time-stamped time
//!   when there is a valid time stamp;
//! - revocation of every certificate on the path from embedded data (the
//!   DSS dictionary, the CMS revocation-info attribute) or online (OCSP,
//!   CRL);
//! - what changed in later incremental updates, and whether a
//!   certification (DocMDP) signature permits it.

use super::document::Document;
use super::forms;
use super::object::{Dict, ObjRef, Object};
use crate::crypt::asn1::{children, read};
use crate::crypt::cms::{self, Content};
pub use crate::crypt::cms::Status;
use crate::crypt::revocation::{self, RevData, RevStatus};
use crate::crypt::tsp;
use crate::crypt::x509::{self, Certificate, Trust};
use crate::font::encodings::decode_pdf_text_string;

#[derive(Debug, Clone, Default)]
pub struct VerifyOptions {
    /// Trust anchors.
    pub anchors: Vec<Certificate>,
    /// Fetch OCSP responses / CRLs when nothing is embedded.
    pub online: bool,
}

/// A verified RFC 3161 time stamp.
#[derive(Debug, Clone)]
pub struct TimeStampInfo {
    pub status: Status,
    pub time: Option<String>,
    pub tsa: String,
    pub trust: Trust,
}

/// What later incremental updates changed.
#[derive(Debug, Clone, Default)]
pub struct Changes {
    pub form_fields: usize,
    pub signatures: usize,
    pub annotations: usize,
    /// Validation data (DSS) was added.
    pub dss: bool,
    /// Changes outside forms, signatures, annotations and DSS.
    pub other: Vec<String>,
}

impl Changes {
    pub fn is_empty(&self) -> bool {
        self.form_fields == 0 && self.signatures == 0 && self.annotations == 0 && !self.dss && self.other.is_empty()
    }
}

#[derive(Debug, Clone)]
pub struct SignatureInfo {
    pub field: String,
    /// "signature", "certification" or "document time stamp".
    pub kind: String,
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
    pub timestamp: Option<TimeStampInfo>,
    /// Revocation status of each certificate on the path (subject, status).
    pub revocation: Vec<(String, RevStatus)>,
    /// DocMDP permission level of a certification signature (1-3).
    pub certification: Option<u8>,
    /// Changes made after this signature.
    pub changes: Changes,
    /// For certification signatures: whether the changes are permitted.
    pub changes_permitted: Option<bool>,
}

fn opt_text(doc: &Document, d: &Dict, k: &[u8]) -> Option<String> {
    doc.dict_get(d, k).as_string().map(decode_pdf_text_string)
}

/// Certificates, OCSP responses and CRLs of the document security store.
fn dss(doc: &Document) -> (Vec<Certificate>, RevData) {
    let cat = doc.catalog();
    let d = doc.dict_get(&cat, b"DSS");
    let Some(d) = d.as_dict() else { return (Vec::new(), RevData::default()) };
    let streams = |key: &[u8]| -> Vec<Vec<u8>> {
        doc.dict_get(d, key).as_array().map(|a| a.iter().filter_map(|o| doc.resolve(o).as_stream().and_then(|s| doc.decode_stream(s).ok())).collect()).unwrap_or_default()
    };
    let certs = streams(b"Certs").iter().filter_map(|c| Certificate::parse(c)).collect();
    (certs, RevData { ocsps: streams(b"OCSPs"), crls: streams(b"CRLs") })
}

/// The adbe-revocationInfoArchival signed attribute.
fn archival(v: &cms::Verified) -> RevData {
    let mut r = RevData::default();
    if let Some(val) = v.attr("1.2.840.113583.1.1.8") {
        if let Some((s, _)) = read(val) {
            for part in children(s.value) {
                let items = read(part.value).map(|(q, _)| children(q.value).iter().map(|x| x.raw.to_vec()).collect::<Vec<_>>()).unwrap_or_default();
                match part.tag {
                    0xA0 => r.crls.extend(items),
                    0xA1 => r.ocsps.extend(items),
                    _ => {}
                }
            }
        }
    }
    r
}

/// Revocation status of each certificate on `path` (a self-signed anchor
/// is not checked).
pub fn path_revocation(path: &[Certificate], data: &mut RevData, online: bool) -> Vec<(String, RevStatus)> {
    let mut out = Vec::new();
    for w in path.windows(2) {
        let (c, issuer) = (&w[0], &w[1]);
        if c.raw == issuer.raw {
            break;
        }
        out.push((c.subject.clone(), revocation::status(c, issuer, data, online)));
    }
    if path.len() == 1 && !path[0].is_self_issued() {
        out.push((path[0].subject.clone(), RevStatus::Unknown("issuer certificate not available".into())));
    }
    out
}

/// Finds and verifies all signatures, checking certificates against the
/// system trust store, with embedded revocation data only.
pub fn verify_all(doc: &Document) -> Vec<SignatureInfo> {
    verify_with(doc, &VerifyOptions { anchors: x509::system_anchors(), online: false })
}

pub fn verify_with(doc: &Document, opts: &VerifyOptions) -> Vec<SignatureInfo> {
    let data = doc.data();
    let (dss_certs, dss_rev) = dss(doc);
    let anchors = &opts.anchors;
    let cat = doc.catalog();
    let docmdp_sig = doc.dict_get(&cat, b"Perms").as_dict().and_then(|p| p.get(b"DocMDP").and_then(|o| o.as_ref()));
    let mut out = Vec::new();
    for f in forms::fields(doc) {
        if f.kind != "Sig" {
            continue;
        }
        let Some(id) = f.id else { continue };
        let fobj = doc.get(id);
        let Some(fd) = fobj.as_dict() else { continue };
        let v_ref = fd.get(b"V").and_then(|o| o.as_ref());
        let v = doc.dict_get(fd, b"V");
        let Some(sd) = v.as_dict() else { continue };
        let sub = sd.get_name(b"SubFilter").map(|n| String::from_utf8_lossy(n).into_owned()).unwrap_or_default();
        // A DocMDP transform marks a certification signature.
        let mut certification = None;
        if let Some(refs) = doc.dict_get(sd, b"Reference").as_array() {
            for r in refs.iter() {
                let rd = doc.resolve(r);
                let Some(rd) = rd.as_dict() else { continue };
                if doc.dict_get(rd, b"TransformMethod").is_name(b"DocMDP") {
                    let p = doc.dict_get(rd, b"TransformParams").as_dict().and_then(|tp| doc.dict_get_int(tp, b"P")).unwrap_or(2);
                    certification = Some(p.clamp(1, 3) as u8);
                }
            }
        }
        if certification.is_none() && docmdp_sig.is_some() && docmdp_sig == v_ref {
            certification = Some(2);
        }
        let is_doc_ts = sub == "ETSI.RFC3161" || doc.dict_get(sd, b"Type").is_name(b"DocTimeStamp");
        let mut info = SignatureInfo {
            field: f.name.clone(),
            kind: if is_doc_ts { "document time stamp" } else if certification.is_some() { "certification" } else { "signature" }.into(),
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
            timestamp: None,
            revocation: Vec::new(),
            certification,
            changes: Changes::default(),
            changes_permitted: None,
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
        info.changes = changes_after(doc, last_end);
        if let Some(p) = certification {
            let c = &info.changes;
            info.changes_permitted = Some(match p {
                1 => c.form_fields == 0 && c.signatures == 0 && c.annotations == 0 && c.other.is_empty(),
                2 => c.annotations == 0 && c.other.is_empty(),
                _ => c.other.is_empty(),
            });
        }
        let contents = doc.dict_get(sd, b"Contents");
        let Some(sig) = contents.as_string() else {
            info.status = Status::Invalid("no /Contents".into());
            out.push(info);
            continue;
        };
        // Strip zero padding of the hex placeholder.
        let der_len = read(sig).map(|(t, _)| t.raw.len()).unwrap_or(sig.len());
        let der = &sig[..der_len.min(sig.len())];
        let mut pool: Vec<Certificate> = dss_certs.clone();
        let mut rev = dss_rev.clone();
        match sub.as_str() {
            "ETSI.RFC3161" => {
                let ts = tsp::verify_token(der, &parts);
                info.status = ts.status.clone();
                info.signer = ts.tsa.clone();
                info.key = ts.signer.as_ref().map(|c| c.key.describe()).unwrap_or_default();
                info.signing_time = ts.time.map(x509::format_time);
                info.digest_algorithm = cms::verify(der, Content::Encapsulated).digest.map(|h| h.name().to_string()).unwrap_or_default();
                if let Some(c) = &ts.signer {
                    info.issuer = c.issuer.clone();
                    pool.extend(ts.certs.iter().cloned());
                    let (t, path) = x509::evaluate_path(c, &pool, anchors, ts.time.unwrap_or_else(x509::now));
                    info.trust = t;
                    info.revocation = path_revocation(&path, &mut rev, opts.online);
                }
            }
            "adbe.pkcs7.detached" | "ETSI.CAdES.detached" | "adbe.pkcs7.sha1" => {
                let content = if sub == "adbe.pkcs7.sha1" { Content::Sha1Of(&parts) } else { Content::Detached(&parts) };
                let v = cms::verify(der, content);
                info.status = v.status.clone();
                info.digest_algorithm = v.digest.map(|h| h.name().to_string()).unwrap_or_default();
                if let Some(t) = v.signing_time {
                    info.signing_time = Some(x509::format_time(t));
                }
                let a = archival(&v);
                rev.ocsps.extend(a.ocsps);
                rev.crls.extend(a.crls.into_iter().chain(v.crls.iter().cloned()));
                pool.extend(v.certs.iter().cloned());
                // Signature time stamp (unsigned attribute) over the signature value.
                let mut at = x509::now();
                if let Some(token) = v.unsigned_attrs.iter().find(|(o, _)| o == "1.2.840.113549.1.9.16.2.14").and_then(|(_, vals)| vals.first()) {
                    let ts = tsp::verify_token(token, &[&v.signature]);
                    let mut tpool = pool.clone();
                    tpool.extend(ts.certs.iter().cloned());
                    let ttrust = match (&ts.signer, ts.time) {
                        (Some(c), Some(t)) => x509::evaluate(c, &tpool, anchors, t),
                        _ => Trust::Untrusted("no TSA certificate".into()),
                    };
                    if ts.status == Status::Valid {
                        if let Some(t) = ts.time {
                            at = t;
                        }
                    }
                    info.timestamp = Some(TimeStampInfo { status: ts.status, time: ts.time.map(x509::format_time), tsa: ts.tsa, trust: ttrust });
                }
                if let Some(c) = &v.signer {
                    info.signer = c.subject.clone();
                    info.issuer = c.issuer.clone();
                    info.key = c.key.describe();
                    let (t, path) = x509::evaluate_path(c, &pool, anchors, at);
                    info.trust = t;
                    info.revocation = path_revocation(&path, &mut rev, opts.online);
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
                        let sig_val = read(der).map(|(t, _)| t.value).unwrap_or(der);
                        let (t, path) = x509::evaluate_path(&c, &pool, anchors, x509::now());
                        info.trust = t;
                        info.revocation = path_revocation(&path, &mut rev, opts.online);
                        match c.key.verify("1.2.840.113549.1.1.5", &[], None, &parts.concat(), sig_val) {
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

// ---------------------------------------------------------------------------
// Modification analysis

fn serialise(doc: &Document, o: &Object) -> Vec<u8> {
    let mut out = Vec::new();
    match o {
        Object::Stream(s) => {
            super::writer::write_dict(&mut out, &s.dict);
            out.extend(doc.stream_raw_decrypted(s));
        }
        o => super::writer::write_obj(&mut out, o),
    }
    out
}

/// Keys whose values differ between two dictionaries.
fn changed_keys(old: &Dict, new: &Dict) -> Vec<String> {
    let enc = |o: Option<&Object>| {
        let mut v = Vec::new();
        if let Some(o) = o {
            super::writer::write_obj(&mut v, o);
        }
        v
    };
    let mut keys: Vec<String> = Vec::new();
    for (k, v) in new.iter() {
        if enc(Some(v)) != enc(old.get(k.as_bytes())) {
            keys.push(k.as_str().into_owned());
        }
    }
    for (k, _) in old.iter() {
        if new.get(k.as_bytes()).is_none() {
            keys.push(k.as_str().into_owned());
        }
    }
    keys
}

const ANNOT_SUBTYPES: &[&[u8]] = &[
    b"Text", b"Link", b"FreeText", b"Line", b"Square", b"Circle", b"Polygon", b"PolyLine", b"Highlight", b"Underline", b"Squiggly", b"StrikeOut",
    b"Stamp", b"Caret", b"Ink", b"Popup", b"FileAttachment", b"Sound", b"Movie", b"Screen", b"PrinterMark", b"TrapNet", b"Watermark", b"3D",
    b"Redact", b"Projection", b"RichMedia",
];

fn is_dss_member(doc: &Document, n: u32) -> bool {
    let cat = doc.catalog();
    let d = doc.dict_get(&cat, b"DSS");
    let Some(d) = d.as_dict() else { return false };
    [&b"Certs"[..], b"OCSPs", b"CRLs"].iter().any(|k| d.get(k).map(|o| o.as_ref().map(|r| r.num) == Some(n) || doc.resolve(o).as_array().map(|a| a.iter().any(|x| x.as_ref().map(|r| r.num) == Some(n))).unwrap_or(false)).unwrap_or(false))
        || d.get(b"VRI").and_then(|o| o.as_ref()).map(|r| r.num) == Some(n)
}

/// Compares the revision that ends at `end` with the whole document and
/// classifies what changed.
pub fn changes_after(doc: &Document, end: usize) -> Changes {
    let mut c = Changes::default();
    let data = doc.data();
    if end >= data.len() {
        return c;
    }
    let Ok(old) = Document::from_bytes(data[..end].to_vec()) else {
        c.other.push("the signed revision cannot be read".into());
        return c;
    };
    let catalog_num = doc.trailer().get(b"Root").and_then(|o| o.as_ref()).map(|r| r.num);
    let info_num = doc.trailer().get(b"Info").and_then(|o| o.as_ref()).map(|r| r.num);
    let acro_num = doc.catalog().get(b"AcroForm").and_then(|o| o.as_ref()).map(|r| r.num);
    for n in 1..doc.object_count() as u32 {
        let new = doc.get(ObjRef::new(n, doc.generation(n)));
        if new.is_null() {
            continue;
        }
        let prev = if (n as usize) < old.object_count() { old.get(ObjRef::new(n, old.generation(n))) } else { Object::Null };
        let existed = !prev.is_null();
        if existed && serialise(doc, &new) == serialise(&old, &prev) {
            continue;
        }
        if Some(n) == info_num {
            continue; // document information (dates, producer)
        }
        let dict = match &new {
            Object::Dict(d) => Some(d.as_ref().clone()),
            Object::Stream(s) => Some(s.dict.clone()),
            _ => None,
        };
        let keys = match (&prev, &new) {
            (Object::Dict(a), Object::Dict(b)) => changed_keys(a, b),
            _ => Vec::new(),
        };
        let only = |allowed: &[&str]| existed && keys.iter().all(|k| allowed.contains(&k.as_str()));
        if is_dss_member(doc, n) {
            c.dss = true;
            continue;
        }
        if Some(n) == catalog_num {
            if keys.iter().any(|k| k == "DSS") {
                c.dss = true;
            }
            let bad: Vec<&str> = keys.iter().map(|s| s.as_str()).filter(|k| !matches!(*k, "AcroForm" | "DSS")).collect();
            if !bad.is_empty() {
                c.other.push(format!("catalog ({})", bad.join(", ")));
            }
            continue;
        }
        if Some(n) == acro_num {
            if !only(&["Fields", "NeedAppearances", "SigFlags", "DR", "DA"]) && existed {
                c.other.push(format!("form dictionary ({})", keys.join(", ")));
            }
            continue;
        }
        let Some(d) = dict else {
            // Arrays: /Annots or /Fields growing with new entries.
            if !matches!(new, Object::Array(_)) {
                c.other.push(format!("object {n}"));
            }
            continue;
        };
        let typ = d.get_name(b"Type").map(|t| t.to_vec());
        let subtype = d.get_name(b"Subtype").map(|t| t.to_vec());
        if matches!(typ.as_deref(), Some(b"XRef") | Some(b"ObjStm")) {
            continue;
        }
        if matches!(typ.as_deref(), Some(b"Sig") | Some(b"DocTimeStamp")) {
            c.signatures += 1;
            continue;
        }
        let is_field = d.contains(b"FT") || d.contains(b"T") || subtype.as_deref() == Some(b"Widget");
        if is_field {
            let ft = d.get_name(b"FT").map(|f| f.to_vec()).or_else(|| d.get(b"Parent").map(|p| doc.resolve(p)).and_then(|p| p.as_dict().and_then(|pd| pd.get_name(b"FT").map(|f| f.to_vec()))));
            if ft.as_deref() == Some(b"Sig") {
                c.signatures += 1;
            } else if !existed || only(&["V", "AS", "AP", "MK", "DV", "Kids"]) {
                c.form_fields += 1;
            } else {
                c.other.push(format!("form field object {n} ({})", keys.join(", ")));
            }
            continue;
        }
        if subtype.as_deref().map(|s| ANNOT_SUBTYPES.contains(&s)).unwrap_or(false) || typ.as_deref() == Some(b"Annot") {
            c.annotations += 1;
            continue;
        }
        if typ.as_deref() == Some(b"Page") {
            if !only(&["Annots"]) {
                c.other.push(format!("page object {n} ({})", keys.join(", ")));
            }
            continue;
        }
        if !existed {
            // New appearance streams, fonts and resources of added annotations.
            continue;
        }
        c.other.push(format!("object {n}"));
    }
    c
}
