//! Creating digital signatures (ISO 32000-1 §12.8.1): the signature is
//! appended as an incremental update with a `/ByteRange` covering the whole
//! file except the `/Contents` hex string, which receives a detached CMS
//! SignedData (RFC 5652) with signed attributes (content type, signing time,
//! message digest and the ESS signing-certificate-v2 attribute).
//!
//! An existing empty signature field is signed, or a new (invisible or
//! visible) one is added to a page.

use super::document::Document;
use super::forms;
use super::incremental::IncrementalWriter;
use super::object::{Bytes, Dict, ObjRef, Object, Stream};
use crate::crypt::asn1::{alg_id, ctx, int_bytes, octets, oid_der, seq, set_of, tlv};
use crate::crypt::hash::HashAlg;
use crate::crypt::keys::{Identity, PrivateKey};
use crate::crypt::tsp;
use crate::crypt::x509::{self, Certificate};
use crate::error::{Error, Result};
use crate::geom::{Matrix, Rect};
use std::sync::Arc;

#[derive(Debug, Clone)]
pub struct SignOptions {
    /// Name of an existing, unsigned signature field.
    pub field: Option<String>,
    /// Page (0-based) and rectangle of a new signature field; without a
    /// rectangle the new field is invisible.
    pub page: usize,
    pub rect: Option<Rect>,
    pub reason: Option<String>,
    pub location: Option<String>,
    pub contact: Option<String>,
    pub digest: HashAlg,
    /// RSA keys: sign with RSASSA-PSS instead of PKCS#1 v1.5.
    pub pss: bool,
    /// Time-stamp authority (http URL) for a signature time stamp.
    pub tsa: Option<String>,
    /// Certification signature with DocMDP permissions 1-3.
    pub certify: Option<u8>,
    /// Add validation data (certificates, OCSP/CRL) afterwards (PAdES LTV).
    pub ltv: bool,
    /// The name of who signs, if not that in the certificate.
    pub name: Option<String>,
    /// A signature as PAdES has it (ETSI EN 319 142-1).
    pub pades: bool,
    /// An image file that shows in the place of the words.
    pub image: Option<Arc<[u8]>>,
    /// Signing time (Unix); defaults to now.
    pub time: Option<i64>,
}

impl Default for SignOptions {
    fn default() -> Self {
        SignOptions { field: None, page: 0, rect: None, reason: None, location: None, contact: None, digest: HashAlg::Sha256, pss: false, tsa: None, certify: None, ltv: false, name: None, pades: false, image: None, time: None }
    }
}

/// A text string: PDFDocEncoding-compatible ASCII, else UTF-16BE.
fn text(s: &str) -> Object {
    if s.bytes().all(|b| (0x20..0x7F).contains(&b)) {
        Object::string(s.as_bytes())
    } else {
        let mut v = vec![0xFE, 0xFF];
        v.extend(s.encode_utf16().flat_map(|c| c.to_be_bytes()));
        Object::String(Arc::from(v))
    }
}

fn pdf_date(t: i64) -> String {
    let (y, mo, d, h, mi, s) = x509::civil(t);
    format!("D:{y:04}{mo:02}{d:02}{h:02}{mi:02}{s:02}+00'00'")
}

fn common_name(subject: &str) -> String {
    subject
        .split(", ")
        .find_map(|p| p.strip_prefix("CN="))
        .map(|s| s.to_string())
        .unwrap_or_else(|| subject.to_string())
}

/// Appearance stream of a visible signature.
fn appearance(w: f32, h: f32, lines: &[String]) -> Object {
    let n = lines.len().max(1) as f32;
    let longest = lines.iter().map(|l| l.chars().count()).max().unwrap_or(1).max(1) as f32;
    // Helvetica averages about half an em per character.
    let size = ((h - 4.0) / (n * 1.25)).min((w - 4.0) / (longest * 0.5)).clamp(2.0, 14.0);
    let mut c = String::from("q 0.2 0.2 0.6 rg BT ");
    let mut y = h - 2.0 - size;
    for l in lines {
        let esc: String = l
            .chars()
            .map(|ch| match ch {
                '(' | ')' | '\\' => format!("\\{ch}"),
                c if (c as u32) < 256 => c.to_string(),
                _ => "?".into(),
            })
            .collect();
        c.push_str(&format!("/Helv {size:.2} Tf 1 0 0 1 2 {y:.2} Tm ({esc}) Tj "));
        y -= size * 1.25;
    }
    c.push_str("ET Q");
    let mut font = Dict::new();
    font.set(b"Type", Object::name(b"Font"));
    font.set(b"Subtype", Object::name(b"Type1"));
    font.set(b"BaseFont", Object::name(b"Helvetica"));
    font.set(b"Encoding", Object::name(b"WinAnsiEncoding"));
    let mut fonts = Dict::new();
    fonts.set(b"Helv", Object::from(font));
    let mut res = Dict::new();
    res.set(b"Font", Object::from(fonts));
    let mut d = Dict::new();
    d.set(b"Type", Object::name(b"XObject"));
    d.set(b"Subtype", Object::name(b"Form"));
    d.set(b"BBox", Object::from(vec![Object::Int(0), Object::Int(0), Object::Real(w as f64), Object::Real(h as f64)]));
    d.set(b"Resources", Object::from(res));
    let raw = c.into_bytes();
    d.set(b"Length", Object::Int(raw.len() as i64));
    Object::Stream(Arc::new(Stream { dict: d, raw: Bytes::from_vec(raw), id: None }))
}

/// An image as large as fits, in the middle; or, without one, words.
fn face(w: f32, h: f32, lines: &[String], image: Option<&Arc<[u8]>>) -> Result<Object> {
    let Some(data) = image else { return Ok(appearance(w, h, lines)) };
    let doc = super::label::document(data.clone(), "signature").map_err(Error::Other)?;
    let page = doc.page(0)?;
    let (pw, ph) = page.size();
    let k = (w / pw.max(0.01)).min(h / ph.max(0.01));
    let to = super::label::shown(&page).concat(&Matrix::new(k, 0.0, 0.0, k, (w - k * pw) / 2.0, (h - k * ph) / 2.0));
    Ok(super::label::framed(super::label::nested(&page), &to, w, h, &Matrix::IDENTITY))
}

/// Signs `doc` and returns the file with the signature appended.
pub fn sign(doc: &Document, id: &Identity, opts: &SignOptions) -> Result<Vec<u8>> {
    let out = sign_impl(doc, Some(id), opts)?;
    finish_ltv(out, opts.ltv)
}

/// Adds a document time stamp (ETSI.RFC3161) from the TSA in `opts.tsa`.
pub fn timestamp(doc: &Document, opts: &SignOptions) -> Result<Vec<u8>> {
    if opts.tsa.is_none() {
        return Err(Error::Other("a time-stamp authority URL is required".into()));
    }
    let out = sign_impl(doc, None, opts)?;
    finish_ltv(out, opts.ltv)
}

fn finish_ltv(out: Vec<u8>, ltv: bool) -> Result<Vec<u8>> {
    if !ltv {
        return Ok(out);
    }
    let d = Document::from_bytes(out)?;
    add_validation_data(&d, &x509::system_anchors())
}

/// Signs with `id`, or adds a document time stamp when `id` is None.
fn sign_impl(doc: &Document, id: Option<&Identity>, opts: &SignOptions) -> Result<Vec<u8>> {
    if doc.is_encrypted() {
        return Err(Error::Unsupported("signing encrypted documents".into()));
    }
    let t = opts.time.unwrap_or_else(x509::now);
    let cn = opts.name.clone().or_else(|| id.map(|i| common_name(&i.cert.subject))).unwrap_or_default();
    if opts.certify.is_some() {
        if id.is_none() {
            return Err(Error::Other("a document time stamp cannot certify".into()));
        }
        if forms::fields(doc).iter().any(|f| f.kind == "Sig" && is_signed(doc, f.id)) {
            return Err(Error::Other("a certification signature must be the document's first signature".into()));
        }
    }
    let mut iw = IncrementalWriter::new(doc)?;

    // The signature dictionary with placeholders.
    let reserve = match id {
        Some(id) => {
            let certs_len: usize = std::iter::once(&id.cert).chain(&id.chain).map(|c| c.raw.len()).sum();
            certs_len + id.key.max_signature_len() + 2048 + if opts.tsa.is_some() { 12288 } else { 0 }
        }
        None => 16384,
    };
    let mut sd = Dict::new();
    sd.set(b"Type", Object::name(if id.is_some() { b"Sig" } else { b"DocTimeStamp" }));
    sd.set(b"Filter", Object::name(b"Adobe.PPKLite"));
    sd.set(b"SubFilter", Object::name(match id {
        Some(_) if opts.pades => b"ETSI.CAdES.detached",
        Some(_) => b"adbe.pkcs7.detached",
        None => b"ETSI.RFC3161",
    }));
    sd.set(b"ByteRange", Object::from(vec![Object::Int(9_999_999_999); 4]));
    sd.set(b"Contents", Object::String(Arc::from(vec![0u8; reserve])));
    if let Some(p) = opts.certify {
        let mut tp = Dict::new();
        tp.set(b"Type", Object::name(b"TransformParams"));
        tp.set(b"P", Object::Int(p.clamp(1, 3) as i64));
        tp.set(b"V", Object::name(b"1.2"));
        let mut r = Dict::new();
        r.set(b"Type", Object::name(b"SigRef"));
        r.set(b"TransformMethod", Object::name(b"DocMDP"));
        r.set(b"TransformParams", Object::from(tp));
        sd.set(b"Reference", Object::from(vec![Object::from(r)]));
    }
    if id.is_some() {
        sd.set(b"M", Object::string(pdf_date(t).as_bytes()));
        sd.set(b"Name", text(&cn));
    }
    if let Some(r) = &opts.reason {
        sd.set(b"Reason", text(r));
    }
    if let Some(l) = &opts.location {
        sd.set(b"Location", text(l));
    }
    if let Some(c) = &opts.contact {
        sd.set(b"ContactInfo", text(c));
    }
    let sig_ref = iw.add(Object::from(sd));

    let mut lines = if id.is_some() { vec![format!("Digitally signed by {cn}"), format!("Date: {}", x509::format_time(t))] } else { vec!["Document time stamp".to_string()] };
    if let Some(r) = &opts.reason {
        lines.push(format!("Reason: {r}"));
    }
    if let Some(l) = &opts.location {
        lines.push(format!("Location: {l}"));
    }

    // Find or create the field.
    let fields = forms::fields(doc);
    let target = match &opts.field {
        Some(name) => {
            let f = fields.iter().find(|f| &f.name == name).ok_or_else(|| Error::Other(format!("no such field: {name}")))?;
            if f.kind != "Sig" {
                return Err(Error::Other(format!("{name} is not a signature field")));
            }
            Some(f.clone())
        }
        None if opts.rect.is_none() => fields.iter().find(|f| f.kind == "Sig" && f.value.is_empty() && !is_signed(doc, f.id)).cloned(),
        None => None,
    };
    let cat = doc.catalog();
    let root = doc.trailer().get(b"Root").and_then(|o| o.as_ref()).ok_or_else(|| Error::Other("no catalog".into()))?;
    match target {
        Some(f) => {
            let fid = f.id.ok_or_else(|| Error::Other("signature field is not an indirect object".into()))?;
            if is_signed(doc, Some(fid)) {
                return Err(Error::Other(format!("field {} is already signed", f.name)));
            }
            let mut fd = doc.get(fid).as_dict().cloned().ok_or_else(|| Error::Other("bad field".into()))?;
            fd.set(b"V", Object::Ref(sig_ref));
            // Appearance on each visible widget.
            for wid in f.widgets.iter() {
                let mut wd = if *wid == fid { fd.clone() } else { doc.get(*wid).as_dict().cloned().unwrap_or_default() };
                if let Some(r) = wd.get(b"Rect").and_then(|r| doc.rect(r)) {
                    if r.width() > 1.0 && r.height() > 1.0 {
                        let mut ap = Dict::new();
                        ap.set(b"N", face(r.width(), r.height(), &lines, opts.image.as_ref())?);
                        wd.set(b"AP", Object::from(ap));
                    }
                }
                if *wid == fid {
                    fd = wd;
                } else {
                    iw.update(*wid, Object::from(wd));
                }
            }
            iw.update(fid, Object::from(fd));
            // SigFlags: signatures exist, append only.
            set_acroform(doc, &mut iw, root, &cat, None)?;
        }
        None => {
            let page = doc.page_node(opts.page)?.clone();
            let page_id = page.id.ok_or_else(|| Error::Other("page is not an indirect object".into()))?;
            let n = fields.iter().filter(|f| f.kind == "Sig").count() + 1;
            let mut name = format!("Signature{n}");
            let mut k = n;
            while fields.iter().any(|f| f.name == name) {
                k += 1;
                name = format!("Signature{k}");
            }
            let rect = opts.rect.unwrap_or(Rect::from_corners(0.0, 0.0, 0.0, 0.0));
            let mut wd = Dict::new();
            wd.set(b"Type", Object::name(b"Annot"));
            wd.set(b"Subtype", Object::name(b"Widget"));
            wd.set(b"FT", Object::name(b"Sig"));
            wd.set(b"T", text(&name));
            wd.set(
                b"Rect",
                Object::from(vec![Object::Real(rect.x0 as f64), Object::Real(rect.y0 as f64), Object::Real(rect.x1 as f64), Object::Real(rect.y1 as f64)]),
            );
            wd.set(b"F", Object::Int(if opts.rect.is_some() { 4 } else { 2 | 4 }));
            wd.set(b"P", Object::Ref(page_id));
            wd.set(b"V", Object::Ref(sig_ref));
            if opts.rect.is_some() && rect.width() > 1.0 && rect.height() > 1.0 {
                let mut ap = Dict::new();
                ap.set(b"N", face(rect.width(), rect.height(), &lines, opts.image.as_ref())?);
                wd.set(b"AP", Object::from(ap));
            }
            let wref = iw.add(Object::from(wd));
            // Page /Annots.
            let mut pd = (*page.dict).clone();
            match pd.get(b"Annots").cloned() {
                Some(Object::Ref(ar)) => {
                    let mut a = doc.get(ar).as_array().map(|a| a.to_vec()).unwrap_or_default();
                    a.push(Object::Ref(wref));
                    iw.update(ar, Object::from(a));
                }
                Some(Object::Array(a)) => {
                    let mut a = a.to_vec();
                    a.push(Object::Ref(wref));
                    pd.set(b"Annots", Object::from(a));
                    iw.update(page_id, Object::from(pd));
                }
                _ => {
                    pd.set(b"Annots", Object::from(vec![Object::Ref(wref)]));
                    iw.update(page_id, Object::from(pd));
                }
            }
            set_acroform(doc, &mut iw, root, &cat, Some(wref))?;
        }
    }

    if opts.certify.is_some() {
        let root = doc.trailer().get(b"Root").and_then(|o| o.as_ref()).ok_or_else(|| Error::Other("no catalog".into()))?;
        let mut c = iw.get(root).as_dict().cloned().unwrap_or_default();
        let mut perms = Dict::new();
        perms.set(b"DocMDP", Object::Ref(sig_ref));
        c.set(b"Perms", Object::from(perms));
        iw.update(root, Object::from(c));
    }
    let (mut out, offsets) = iw.write_with_offsets()?;
    // Locate the placeholders inside the signature dictionary.
    let start = offsets[&sig_ref.num];
    let end = start + find(&out[start..], b"endobj").ok_or_else(|| Error::Other("signature object not written".into()))?;
    let br_key = start + find(&out[start..end], b"/ByteRange").ok_or_else(|| Error::Other("ByteRange placeholder".into()))?;
    let br_open = br_key + find(&out[br_key..end], b"[").unwrap();
    let br_close = br_open + find(&out[br_open..end], b"]").unwrap();
    let c_key = start + find(&out[start..end], b"/Contents").ok_or_else(|| Error::Other("Contents placeholder".into()))?;
    let c_open = c_key + find(&out[c_key..end], b"<").unwrap();
    let c_close = c_open + find(&out[c_open..end], b">").unwrap();
    let a = c_open;
    let b = c_close + 1;
    let ranges = format!("0 {a} {b} {}", out.len() - b);
    let width = br_close - br_open - 1;
    if ranges.len() > width {
        return Err(Error::Other("ByteRange placeholder too small".into()));
    }
    let padded = format!("{ranges:<width$}");
    out[br_open + 1..br_close].copy_from_slice(padded.as_bytes());
    // The CMS signature or the time-stamp token over the byte ranges.
    let cms = match id {
        Some(id) => {
            // Ed25519 in CMS uses SHA-512 for the message digest (RFC 8419).
            let h = if matches!(id.key, PrivateKey::Ed25519(_)) { HashAlg::Sha512 } else { opts.digest };
            let digest = h.digest(&[&out[..a], &out[b..]]);
            build_cms(id, h, &digest, (!opts.pades).then_some(t), opts.pss, opts.tsa.as_deref())?
        }
        None => tsp::request(opts.tsa.as_deref().unwrap_or(""), &[&out[..a], &out[b..]], opts.digest).map_err(Error::Other)?,
    };
    let hex: Vec<u8> = cms.iter().flat_map(|x| format!("{x:02X}").into_bytes()).collect();
    if hex.len() > c_close - c_open - 1 {
        return Err(Error::Other("signature larger than the reserved space".into()));
    }
    out[c_open + 1..c_open + 1 + hex.len()].copy_from_slice(&hex);
    Ok(out)
}

fn is_signed(doc: &Document, fid: Option<ObjRef>) -> bool {
    fid.map(|r| doc.get(r).as_dict().map(|d| !doc.dict_get(d, b"V").is_null()).unwrap_or(false)).unwrap_or(false)
}

/// Sets /SigFlags 3 and (for new fields) appends to /Fields.
fn set_acroform(doc: &Document, iw: &mut IncrementalWriter<'_>, root: ObjRef, cat: &Dict, new_field: Option<ObjRef>) -> Result<()> {
    let af_entry = cat.get(b"AcroForm").cloned();
    let mut af = match &af_entry {
        Some(o) => doc.resolve(o).as_dict().cloned().unwrap_or_default(),
        None => Dict::new(),
    };
    let flags = doc.dict_get_int(&af, b"SigFlags").unwrap_or(0);
    let mut changed = flags & 3 != 3;
    af.set(b"SigFlags", Object::Int(flags | 3));
    if let Some(f) = new_field {
        match af.get(b"Fields").cloned() {
            Some(Object::Ref(fr)) => {
                let mut a = doc.get(fr).as_array().map(|a| a.to_vec()).unwrap_or_default();
                a.push(Object::Ref(f));
                iw.update(fr, Object::from(a));
            }
            Some(Object::Array(a)) => {
                let mut a = a.to_vec();
                a.push(Object::Ref(f));
                af.set(b"Fields", Object::from(a));
                changed = true;
            }
            _ => {
                af.set(b"Fields", Object::from(vec![Object::Ref(f)]));
                changed = true;
            }
        }
    }
    if !changed {
        return Ok(());
    }
    match af_entry {
        Some(Object::Ref(r)) => iw.update(r, Object::from(af)),
        _ => {
            let mut c = cat.clone();
            c.set(b"AcroForm", Object::from(af));
            iw.update(root, Object::from(c));
        }
    }
    Ok(())
}

fn find(hay: &[u8], needle: &[u8]) -> Option<usize> {
    hay.windows(needle.len()).position(|w| w == needle)
}

/// Detached CMS SignedData over `digest` (RFC 5652 §5).
fn build_cms(id: &Identity, h: HashAlg, digest: &[u8], t: Option<i64>, pss: bool, tsa: Option<&str>) -> Result<Vec<u8>> {
    const DATA: &str = "1.2.840.113549.1.7.1";
    let attr = |o: &str, v: Vec<u8>| seq(&[oid_der(o), set_of(&[v])]);
    let cert_hash = HashAlg::Sha256.digest(&[&id.cert.raw]);
    let issuer_serial = seq(&[id.cert.issuer_raw.clone(), tlv(0x02, &id.cert.serial)]);
    // ESS signingCertificateV2 (RFC 5035): SHA-256 is the default hash.
    let ess = seq(&[seq(&[seq(&[octets(&cert_hash), seq(&[seq(&[ctx(4, &id.cert.issuer_raw)]), tlv(0x02, &id.cert.serial)])])])]);
    let mut attrs = vec![
        attr("1.2.840.113549.1.9.3", oid_der(DATA)),
        attr("1.2.840.113549.1.9.4", octets(digest)),
        attr("1.2.840.113549.1.9.16.2.47", ess),
    ];
    attrs.extend(t.map(|t| attr("1.2.840.113549.1.9.5", crate::crypt::asn1::time(t))));
    let signed_attrs = set_of(&attrs);
    let (signature, sig_alg) = id.key.sign_message(h, &signed_attrs, pss).ok_or_else(|| Error::Other("signing failed".into()))?;
    let mut sa_implicit = signed_attrs.clone();
    sa_implicit[0] = 0xA0;
    let digest_alg = alg_id(h.oid(), false);
    let mut si = vec![int_bytes(&[1]), issuer_serial, digest_alg.clone(), sa_implicit, sig_alg, octets(&signature)];
    if let Some(url) = tsa {
        // Signature time stamp over the signature value (unsigned attribute).
        let token = tsp::request(url, &[&signature], HashAlg::Sha256).map_err(Error::Other)?;
        si.push(ctx(1, &tsp::token_attribute(&token)));
    }
    let signer_info = seq(&si);
    let certs: Vec<u8> = std::iter::once(&id.cert).chain(&id.chain).flat_map(|c| c.raw.clone()).collect();
    let signed_data = seq(&[int_bytes(&[1]), set_of(&[digest_alg]), seq(&[oid_der(DATA)]), ctx(0, &certs), set_of(&[signer_info])]);
    Ok(seq(&[oid_der("1.2.840.113549.1.7.2"), ctx(0, &signed_data)]))
}

/// Certificates from a CA-issuers URL (DER, PEM or a certs-only PKCS#7).
fn fetch_issuer(url: &str) -> Vec<Certificate> {
    let Ok(d) = crate::util::net::get(url) else { return Vec::new() };
    let mut v = x509::load_certificates(&d);
    if v.is_empty() {
        v = crate::crypt::cms::verify(&d, crate::crypt::cms::Content::Encapsulated).certs;
    }
    v
}

/// Adds a document security store (PAdES LTV, ETSI EN 319 142-1 §5.4):
/// the certificates on the path of every signature and time stamp, with OCSP
/// responses or CRLs for them fetched online, and per-signature VRI entries.
pub fn add_validation_data(doc: &Document, anchors: &[Certificate]) -> Result<Vec<u8>> {
    use crate::crypt::cms::{verify, Content};
    use crate::crypt::revocation::RevData;
    let mut certs: Vec<Vec<u8>> = Vec::new();
    let mut ocsps: Vec<Vec<u8>> = Vec::new();
    let mut crls: Vec<Vec<u8>> = Vec::new();
    let mut vri: Vec<(String, Vec<usize>, Vec<usize>, Vec<usize>)> = Vec::new();
    fn idx(list: &mut Vec<Vec<u8>>, item: &[u8]) -> usize {
        match list.iter().position(|x| x == item) {
            Some(i) => i,
            None => {
                list.push(item.to_vec());
                list.len() - 1
            }
        }
    }
    let mut errors = Vec::new();
    for f in forms::fields(doc) {
        if f.kind != "Sig" {
            continue;
        }
        let Some(fd) = f.id.map(|r| doc.get(r)) else { continue };
        let v = fd.as_dict().map(|d| doc.dict_get(d, b"V")).unwrap_or(Object::Null);
        let Some(sd) = v.as_dict() else { continue };
        let contents = doc.dict_get(sd, b"Contents");
        let Some(raw) = contents.as_string() else { continue };
        let der_len = crate::crypt::asn1::read(raw).map(|(t, _)| t.raw.len()).unwrap_or(raw.len());
        let der = &raw[..der_len.min(raw.len())];
        // Signers: the signature (or time stamp) and its signature time stamp.
        let main = verify(der, Content::Encapsulated);
        let mut signers = vec![(main.signer.clone(), main.certs.clone())];
        if let Some((_, vals)) = main.unsigned_attrs.iter().find(|(o, _)| o == "1.2.840.113549.1.9.16.2.14") {
            for tok in vals {
                let t = verify(tok, Content::Encapsulated);
                signers.push((t.signer.clone(), t.certs.clone()));
            }
        }
        let (mut ci, mut oi, mut li) = (Vec::new(), Vec::new(), Vec::new());
        for (signer, pool) in signers {
            let Some(leaf) = signer else { continue };
            let mut pool = pool;
            let (_, mut path) = x509::evaluate_path(&leaf, &pool, anchors, x509::now());
            // Complete the path from CA-issuers URLs.
            for _ in 0..4 {
                let last = path.last().unwrap().clone();
                if last.is_self_issued() {
                    break;
                }
                let more: Vec<Certificate> = last.ca_issuer_urls.iter().filter(|u| u.starts_with("http://")).flat_map(|u| fetch_issuer(u)).collect();
                if more.is_empty() {
                    break;
                }
                pool.extend(more);
                path = x509::evaluate_path(&leaf, &pool, anchors, x509::now()).1;
            }
            let mut rev = RevData::default();
            for (subject, st) in super::signature::path_revocation(&path, &mut rev, true) {
                if let crate::crypt::revocation::RevStatus::Unknown(why) = st {
                    errors.push(format!("{subject}: {why}"));
                }
            }
            for c in &path {
                ci.push(idx(&mut certs, &c.raw));
            }
            for o in &rev.ocsps {
                oi.push(idx(&mut ocsps, o));
            }
            for c in &rev.crls {
                li.push(idx(&mut crls, c));
            }
        }
        let key: String = HashAlg::Sha1.digest(&[raw]).iter().map(|b| format!("{b:02X}")).collect();
        vri.push((key, ci, oi, li));
    }
    if ocsps.is_empty() && crls.is_empty() && !errors.is_empty() {
        return Err(Error::Other(format!("no revocation data could be fetched: {}", errors.join("; "))));
    }
    let mut iw = IncrementalWriter::new(doc)?;
    let mut put = |data: &[u8]| -> Object {
        let mut d = Dict::new();
        d.set(b"Length", Object::Int(data.len() as i64));
        Object::Ref(iw.add(Object::Stream(Arc::new(Stream { dict: d, raw: Bytes::from_vec(data.to_vec()), id: None }))))
    };
    let cref: Vec<Object> = certs.iter().map(|c| put(c)).collect();
    let oref: Vec<Object> = ocsps.iter().map(|c| put(c)).collect();
    let lref: Vec<Object> = crls.iter().map(|c| put(c)).collect();
    let cat = doc.catalog();
    let old = doc.dict_get(&cat, b"DSS");
    let old = old.as_dict();
    let merge = |key: &[u8], new: &[Object]| -> Object {
        let mut v: Vec<Object> = old.and_then(|d| doc.dict_get(d, key).as_array().map(|a| a.to_vec())).unwrap_or_default();
        v.extend(new.iter().cloned());
        Object::from(v)
    };
    let mut dss = Dict::new();
    dss.set(b"Certs", merge(b"Certs", &cref));
    dss.set(b"OCSPs", merge(b"OCSPs", &oref));
    dss.set(b"CRLs", merge(b"CRLs", &lref));
    let mut vd = old.and_then(|d| doc.dict_get(d, b"VRI").as_dict().cloned()).unwrap_or_default();
    for (key, ci, oi, li) in vri {
        let mut e = Dict::new();
        e.set(b"Cert", Object::from(ci.iter().map(|&i| cref[i].clone()).collect::<Vec<_>>()));
        e.set(b"OCSP", Object::from(oi.iter().map(|&i| oref[i].clone()).collect::<Vec<_>>()));
        e.set(b"CRL", Object::from(li.iter().map(|&i| lref[i].clone()).collect::<Vec<_>>()));
        vd.set(key.as_bytes(), Object::from(e));
    }
    dss.set(b"VRI", Object::from(vd));
    let dss_ref = iw.add(Object::from(dss));
    let root = doc.trailer().get(b"Root").and_then(|o| o.as_ref()).ok_or_else(|| Error::Other("no catalog".into()))?;
    let mut c = (*cat).clone();
    c.set(b"DSS", Object::Ref(dss_ref));
    iw.update(root, Object::from(c));
    iw.write()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::crypt::asn1::{int, oid_der, tlv};
    use crate::crypt::bigint::BigUint;
    use crate::crypt::ec::p256;
    use crate::crypt::x509::{Certificate, Trust};
    use crate::pdf::signature::{verify_with, Status, VerifyOptions};
    use crate::pdf::writer::{PdfWriter, WriteOptions};

    /// A self-signed P-256 certificate built from scratch.
    fn identity() -> Identity {
        let c = p256();
        let d = BigUint::from_hex("c9afa9d845ba75166b5c215767b1d6934e50c3db36e89b127b8a622b120f6721");
        let (x, y) = c.public_key(&d).unwrap();
        let name = seq(&[set_of(&[seq(&[oid_der("2.5.4.3"), tlv(0x0C, b"MuCraft Unit Test")])])]);
        let sig_alg = alg_id("1.2.840.10045.4.3.2", false);
        let mut bits = vec![0u8];
        bits.extend(c.encode_point(&x, &y));
        let spki = seq(&[seq(&[oid_der("1.2.840.10045.2.1"), oid_der(c.oid)]), tlv(0x03, &bits)]);
        let now = x509::now();
        let validity = seq(&[crate::crypt::asn1::time(now - 86400), crate::crypt::asn1::time(now + 86400)]);
        let tbs = seq(&[ctx(0, &int(2)), int(7), sig_alg.clone(), name.clone(), validity, name, spki]);
        let key = PrivateKey::Ec { curve: c, d };
        let (sig, _) = key.sign_message(HashAlg::Sha256, &tbs, false).unwrap();
        let mut sbits = vec![0u8];
        sbits.extend(sig);
        let cert = Certificate::parse(&seq(&[tbs, sig_alg, tlv(0x03, &sbits)])).unwrap();
        Identity { key, cert, chain: vec![] }
    }

    fn one_page_pdf() -> Vec<u8> {
        let mut w = PdfWriter::new(vec![], WriteOptions::default());
        let page = w.alloc();
        let pages = w.alloc();
        let mut pd = Dict::new();
        pd.set(b"Type", Object::name(b"Page"));
        pd.set(b"Parent", Object::Ref(ObjRef::new(pages, 0)));
        pd.set(b"MediaBox", Object::from(vec![Object::Int(0), Object::Int(0), Object::Int(300), Object::Int(300)]));
        w.set(page, Object::from(pd));
        let mut ps = Dict::new();
        ps.set(b"Type", Object::name(b"Pages"));
        ps.set(b"Kids", Object::from(vec![Object::Ref(ObjRef::new(page, 0))]));
        ps.set(b"Count", Object::Int(1));
        w.set(pages, Object::from(ps));
        let mut cat = Dict::new();
        cat.set(b"Type", Object::name(b"Catalog"));
        cat.set(b"Pages", Object::Ref(ObjRef::new(pages, 0)));
        let root = w.add(Object::from(cat));
        w.write(root, None)
    }

    #[test]
    fn sign_then_verify() {
        let id = identity();
        assert!(id.cert.signed_by(&id.cert));
        let doc = Document::from_bytes(one_page_pdf()).unwrap();
        let opts = SignOptions { rect: Some(Rect::from_corners(10.0, 10.0, 200.0, 60.0)), reason: Some("Test".into()), ..Default::default() };
        let signed = sign(&doc, &id, &opts).unwrap();
        let d2 = Document::from_bytes(signed.clone()).unwrap();
        let v = verify_with(&d2, &VerifyOptions { anchors: vec![id.cert.clone()], online: false });
        assert_eq!(v.len(), 1);
        assert_eq!(v[0].status, Status::Valid);
        assert!(v[0].covers_whole_file);
        assert!(matches!(v[0].trust, Trust::Trusted { .. }));
        assert_eq!(v[0].reason.as_deref(), Some("Test"));
        // Without the anchor the self-signed certificate is not trusted.
        assert!(matches!(verify_with(&d2, &VerifyOptions::default())[0].trust, Trust::Untrusted(_)));
        // Changing a signed byte breaks the digest.
        let mut bad = signed;
        let p = bad.windows(7).position(|w| w == b"/Count ").unwrap();
        bad[p + 7] = b'2';
        let d3 = Document::from_bytes(bad).unwrap();
        assert_eq!(verify_with(&d3, &VerifyOptions::default())[0].status, Status::DigestMismatch);
    }
}
