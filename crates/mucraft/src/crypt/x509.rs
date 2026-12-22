//! X.509 certificates (RFC 5280): parsing, signature checks with RSA
//! PKCS#1 v1.5 and ECDSA keys, and certificate-path building to a set of
//! trust anchors with validity-period and CA checks.

use super::asn1::{children, name_text, oid, read, Tlv};
use super::bigint::BigUint;
use super::ec::{curve_by_oid, Curve};
use super::hash::HashAlg;
use super::rsa::{digest_info_prefix, verify_pkcs1};

#[derive(Clone)]
pub enum PublicKey {
    Rsa { n: Vec<u8>, e: Vec<u8> },
    Ec { curve: &'static Curve, x: BigUint, y: BigUint },
    Ed25519([u8; 32]),
    Unsupported(String),
}

impl std::fmt::Debug for PublicKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            PublicKey::Rsa { n, .. } => write!(f, "RSA-{}", BigUint::from_be(n).bits()),
            PublicKey::Ec { curve, .. } => write!(f, "EC {}", curve.name),
            PublicKey::Ed25519(_) => write!(f, "Ed25519"),
            PublicKey::Unsupported(o) => write!(f, "unsupported key {o}"),
        }
    }
}

impl PublicKey {
    /// Parses a SubjectPublicKeyInfo.
    pub fn from_spki(spki: &[u8]) -> PublicKey {
        let parts = children(spki);
        let Some(alg) = parts.first().map(|a| children(a.value)) else { return PublicKey::Unsupported("bad key".into()) };
        let alg_oid = alg.first().map(|o| oid(o.value)).unwrap_or_default();
        let bits = parts.get(1).map(|b| b.value.get(1..).unwrap_or(&[])).unwrap_or(&[]);
        match alg_oid.as_str() {
            "1.3.101.112" => match <[u8; 32]>::try_from(bits) {
                Ok(k) => PublicKey::Ed25519(k),
                Err(_) => PublicKey::Unsupported("bad Ed25519 key".into()),
            },
            "1.2.840.113549.1.1.1" | "1.2.840.113549.1.1.10" => {
                let Some((key, _)) = read(bits) else { return PublicKey::Unsupported("bad RSA key".into()) };
                let k = children(key.value);
                match (k.first(), k.get(1)) {
                    (Some(n), Some(e)) => PublicKey::Rsa { n: strip(n.value).to_vec(), e: strip(e.value).to_vec() },
                    _ => PublicKey::Unsupported("bad RSA key".into()),
                }
            }
            "1.2.840.10045.2.1" => {
                let curve_oid = alg.get(1).filter(|t| t.tag == 0x06).map(|o| oid(o.value)).unwrap_or_default();
                let Some(curve) = curve_by_oid(&curve_oid) else { return PublicKey::Unsupported(format!("EC curve {curve_oid}")) };
                match curve.decode_point(bits) {
                    Some((x, y)) => PublicKey::Ec { curve, x, y },
                    None => PublicKey::Unsupported("invalid EC point".into()),
                }
            }
            o => PublicKey::Unsupported(o.to_string()),
        }
    }

    /// Checks `sig` over `data` with signature algorithm `alg` (OID) and its
    /// DER parameters; `hash` is used for bare key-algorithm OIDs, which
    /// some CMS signers write instead of a signature algorithm.
    pub fn verify(&self, alg: &str, params: &[u8], hash: Option<HashAlg>, data: &[u8], sig: &[u8]) -> Result<bool, String> {
        match alg {
            "1.3.101.112" => {
                return match self {
                    PublicKey::Ed25519(k) => Ok(super::ed25519::verify(k, data, sig)),
                    _ => Err("Ed25519 signature with a non-Ed25519 key".into()),
                }
            }
            "1.2.840.113549.1.1.10" => {
                let (h, mgf, salt) = pss_params(params)?;
                return match self {
                    PublicKey::Rsa { n, e } => Ok(super::rsa::verify_pss(n, e, sig, &h.digest(&[data]), h, mgf, Some(salt))),
                    _ => Err("RSASSA-PSS signature with a non-RSA key".into()),
                };
            }
            _ => {}
        }
        let h = HashAlg::from_oid(alg).or(match alg {
            "1.2.840.113549.1.1.1" | "1.2.840.10045.2.1" => hash,
            _ => None,
        });
        let Some(h) = h else { return Err(format!("signature algorithm {}", alg_name(alg))) };
        let digest = h.digest(&[data]);
        let is_ec_alg = alg.starts_with("1.2.840.10045.");
        match self {
            PublicKey::Rsa { n, e } if !is_ec_alg => Ok(verify_pkcs1(n, e, sig, &digest, digest_info_prefix(h.name()).unwrap_or(&[]))),
            PublicKey::Ec { curve, x, y } if is_ec_alg => {
                let Some((seq, _)) = read(sig) else { return Ok(false) };
                let rs = children(seq.value);
                if rs.len() != 2 {
                    return Ok(false);
                }
                let r = BigUint::from_be(rs[0].value);
                let s = BigUint::from_be(rs[1].value);
                Ok(curve.verify(&(x.clone(), y.clone()), &digest, &r, &s))
            }
            PublicKey::Unsupported(o) => Err(format!("public key algorithm {o}")),
            _ => Err(format!("signature algorithm {} does not match the key", alg_name(alg))),
        }
    }

    /// Short description: "RSA 2048", "EC P-256".
    pub fn describe(&self) -> String {
        match self {
            PublicKey::Rsa { n, .. } => format!("RSA {}", BigUint::from_be(n).bits()),
            PublicKey::Ec { curve, .. } => format!("EC {}", curve.name),
            PublicKey::Ed25519(_) => "Ed25519".into(),
            PublicKey::Unsupported(o) => o.clone(),
        }
    }
}

/// RSASSA-PSS parameters: (hash, MGF1 hash, salt length), with the
/// RFC 8017 defaults (SHA-1, MGF1-SHA-1, 20).
pub fn pss_params(params: &[u8]) -> Result<(HashAlg, HashAlg, usize), String> {
    let (mut h, mut mgf, mut salt) = (HashAlg::Sha1, HashAlg::Sha1, 20usize);
    let fields = read(params).filter(|(t, _)| t.tag == 0x30).map(|(t, _)| children(t.value)).unwrap_or_default();
    for f in fields {
        let inner = read(f.value).map(|(t, _)| t);
        match f.tag {
            0xA0 => {
                let o = inner.and_then(|t| children(t.value).first().map(|x| oid(x.value))).unwrap_or_default();
                h = HashAlg::from_oid(&o).ok_or(format!("PSS hash {o}"))?;
            }
            0xA1 => {
                let parts = inner.map(|t| children(t.value)).unwrap_or_default();
                let o = parts.get(1).and_then(|p| children(p.value).first().map(|x| oid(x.value))).unwrap_or_default();
                mgf = HashAlg::from_oid(&o).ok_or(format!("PSS MGF hash {o}"))?;
            }
            0xA2 => salt = inner.map(|t| t.value.iter().fold(0usize, |a, &b| (a << 8) | b as usize)).unwrap_or(20),
            _ => {}
        }
    }
    Ok((h, mgf, salt))
}

/// The OID and raw parameters of an AlgorithmIdentifier.
pub fn alg_of(t: &Tlv<'_>) -> (String, Vec<u8>) {
    let c = children(t.value);
    (c.first().map(|o| oid(o.value)).unwrap_or_default(), c.get(1).map(|p| p.raw.to_vec()).unwrap_or_default())
}

/// Readable name of a signature-algorithm OID.
pub fn alg_name(o: &str) -> String {
    match o {
        "1.2.840.113549.1.1.5" => "sha1WithRSA",
        "1.2.840.113549.1.1.11" => "sha256WithRSA",
        "1.2.840.113549.1.1.12" => "sha384WithRSA",
        "1.2.840.113549.1.1.13" => "sha512WithRSA",
        "1.2.840.113549.1.1.10" => "RSASSA-PSS",
        "1.2.840.10045.4.1" => "ecdsa-with-SHA1",
        "1.2.840.10045.4.3.2" => "ecdsa-with-SHA256",
        "1.2.840.10045.4.3.3" => "ecdsa-with-SHA384",
        "1.2.840.10045.4.3.4" => "ecdsa-with-SHA512",
        "1.3.101.112" => "Ed25519",
        _ => return o.to_string(),
    }
    .to_string()
}

fn strip(mut v: &[u8]) -> &[u8] {
    while v.len() > 1 && v[0] == 0 {
        v = &v[1..];
    }
    v
}

#[derive(Clone, Debug)]
pub struct Certificate {
    pub raw: Vec<u8>,
    pub tbs: Vec<u8>,
    /// Serial number (INTEGER content bytes).
    pub serial: Vec<u8>,
    /// Issuer and subject Name encodings (whole TLVs).
    pub issuer_raw: Vec<u8>,
    pub subject_raw: Vec<u8>,
    pub issuer: String,
    pub subject: String,
    /// Validity period (Unix time).
    pub not_before: i64,
    pub not_after: i64,
    pub spki: Vec<u8>,
    pub key: PublicKey,
    pub sig_alg: String,
    pub sig_alg_params: Vec<u8>,
    pub signature: Vec<u8>,
    /// basicConstraints cA.
    pub is_ca: bool,
    /// keyUsage keyCertSign, when the extension is present.
    pub key_cert_sign: Option<bool>,
    /// keyUsage digitalSignature, when the extension is present.
    pub digital_signature: Option<bool>,
    /// basicConstraints pathLenConstraint.
    pub path_len: Option<usize>,
    /// Host names and addresses of subjectAltName.
    pub dns_names: Vec<String>,
    pub ip_names: Vec<Vec<u8>>,
    /// The nameConstraints extension: (permitted, excluded).
    pub constraints: Option<(Subtrees, Subtrees)>,
    /// A critical extension this module does not know.
    pub unknown_critical: bool,
    /// The subjectPublicKey bits (for OCSP issuer key hashes).
    pub key_bits: Vec<u8>,
    /// OCSP responders and CA issuer URLs (authorityInfoAccess).
    pub ocsp_urls: Vec<String>,
    pub ca_issuer_urls: Vec<String>,
    /// CRL distribution point URLs.
    pub crl_urls: Vec<String>,
    /// Extended key usage OIDs.
    pub eku: Vec<String>,
    /// id-pkix-ocsp-nocheck: an OCSP responder certificate not to be checked.
    pub ocsp_nocheck: bool,
    pub subject_key_id: Option<Vec<u8>>,
}

/// URIs (GeneralName [6]) found anywhere inside a DER value.
fn uris(d: &[u8], out: &mut Vec<String>, depth: u32) {
    if depth > 8 {
        return;
    }
    for t in children(d) {
        if t.tag == 0x86 {
            out.push(String::from_utf8_lossy(t.value).into_owned());
        } else if t.tag & 0x20 != 0 {
            uris(t.value, out, depth + 1);
        }
    }
}

impl Certificate {
    pub fn parse(raw: &[u8]) -> Option<Certificate> {
        let (cert, _) = read(raw)?;
        let parts = children(cert.value);
        let tbs_tlv = parts.first()?;
        let (sig_alg, sig_alg_params) = alg_of(parts.get(1)?);
        let signature = parts.get(2)?.value.get(1..)?.to_vec();
        let tbs = children(tbs_tlv.value);
        let off = if tbs.first()?.tag == 0xA0 { 1 } else { 0 };
        let serial = tbs.get(off)?.value.to_vec();
        let issuer = tbs.get(off + 2)?;
        let validity = children(tbs.get(off + 3)?.value);
        let subject = tbs.get(off + 4)?;
        let spki = tbs.get(off + 5)?;
        let mut c = Certificate {
            raw: cert.raw.to_vec(),
            tbs: tbs_tlv.raw.to_vec(),
            serial,
            issuer_raw: issuer.raw.to_vec(),
            subject_raw: subject.raw.to_vec(),
            issuer: name_text(issuer.value),
            subject: name_text(subject.value),
            not_before: validity.first().and_then(parse_time).unwrap_or(i64::MIN),
            not_after: validity.get(1).and_then(parse_time).unwrap_or(i64::MAX),
            spki: spki.raw.to_vec(),
            key: PublicKey::from_spki(spki.value),
            sig_alg,
            sig_alg_params,
            signature,
            is_ca: false,
            key_cert_sign: None,
            digital_signature: None,
            path_len: None,
            dns_names: Vec::new(),
            ip_names: Vec::new(),
            constraints: None,
            unknown_critical: false,
            key_bits: children(spki.value).get(1).and_then(|b| b.value.get(1..)).unwrap_or(&[]).to_vec(),
            ocsp_urls: Vec::new(),
            ca_issuer_urls: Vec::new(),
            crl_urls: Vec::new(),
            eku: Vec::new(),
            ocsp_nocheck: false,
            subject_key_id: None,
        };
        // Extensions [3].
        if let Some(ext) = tbs.iter().skip(off + 6).find(|t| t.tag == 0xA3) {
            let list = read(ext.value).map(|(l, _)| children(l.value)).unwrap_or_default();
            for e in list {
                let f = children(e.value);
                let Some(id) = f.first().map(|o| oid(o.value)) else { continue };
                let Some(val) = f.last().filter(|t| t.tag == 0x04) else { continue };
                match id.as_str() {
                    "2.5.29.19" => {
                        let bc = read(val.value).map(|(s, _)| children(s.value)).unwrap_or_default();
                        c.is_ca = bc.first().map(|b| b.tag == 0x01 && b.value.first() == Some(&0xFF)).unwrap_or(false);
                        c.path_len = bc.iter().find(|t| t.tag == 0x02).map(|t| t.value.iter().fold(0usize, |a, &b| a << 8 | b as usize));
                    }
                    "2.5.29.15" => {
                        if let Some((bits, _)) = read(val.value) {
                            // Bit 5 (keyCertSign) of the first content byte.
                            c.key_cert_sign = Some(bits.value.get(1).map(|b| b & 0x04 != 0).unwrap_or(false));
                            c.digital_signature = Some(bits.value.get(1).map(|b| b & 0x80 != 0).unwrap_or(false));
                        }
                    }
                    "1.3.6.1.5.5.7.1.1" => {
                        // AccessDescription: (method, location).
                        for ad in read(val.value).map(|(s, _)| children(s.value)).unwrap_or_default() {
                            let f = children(ad.value);
                            let (Some(m), Some(loc)) = (f.first(), f.get(1)) else { continue };
                            if loc.tag == 0x86 {
                                let url = String::from_utf8_lossy(loc.value).into_owned();
                                match oid(m.value).as_str() {
                                    "1.3.6.1.5.5.7.48.1" => c.ocsp_urls.push(url),
                                    "1.3.6.1.5.5.7.48.2" => c.ca_issuer_urls.push(url),
                                    _ => {}
                                }
                            }
                        }
                    }
                    "2.5.29.31" => uris(val.value, &mut c.crl_urls, 0),
                    "2.5.29.37" => c.eku = read(val.value).map(|(s, _)| children(s.value).iter().map(|o| oid(o.value)).collect()).unwrap_or_default(),
                    "1.3.6.1.5.5.7.48.1.5" => c.ocsp_nocheck = true,
                    "2.5.29.17" => {
                        for n in read(val.value).map(|(s, _)| children(s.value)).unwrap_or_default() {
                            match n.tag {
                                0x82 => c.dns_names.push(String::from_utf8_lossy(n.value).to_ascii_lowercase()),
                                0x87 => c.ip_names.push(n.value.to_vec()),
                                _ => {}
                            }
                        }
                    }
                    "2.5.29.30" => {
                        let parts = read(val.value).map(|(s, _)| children(s.value)).unwrap_or_default();
                        let of = |tag: u8| parts.iter().find(|t| t.tag == tag).map(|t| Subtrees::parse(t.value)).unwrap_or_default();
                        c.constraints = Some((of(0xA0), of(0xA1)));
                    }
                    "2.5.29.14" => c.subject_key_id = read(val.value).map(|(t, _)| t.value.to_vec()),
                    // Certificate policies and what goes with them.
                    "2.5.29.32" | "2.5.29.33" | "2.5.29.36" | "2.5.29.54" => {}
                    _ => c.unknown_critical |= f.len() > 2 && f[1].value.first().is_some_and(|b| *b != 0),
                }
            }
        }
        Some(c)
    }

    /// Checks that `issuer`'s key signed this certificate.
    pub fn signed_by(&self, issuer: &Certificate) -> bool {
        issuer.key.verify(&self.sig_alg, &self.sig_alg_params, None, &self.tbs, &self.signature).unwrap_or(false)
    }

    pub fn is_self_issued(&self) -> bool {
        names_match(&self.subject_raw, &self.issuer_raw)
    }

    fn can_issue(&self) -> bool {
        self.is_ca && self.key_cert_sign != Some(false)
    }
}

fn names_match(a: &[u8], b: &[u8]) -> bool {
    if a == b {
        return true;
    }
    // Same attributes, different string types.
    let ta = read(a).map(|(t, _)| name_text(t.value)).unwrap_or_default();
    let tb = read(b).map(|(t, _)| name_text(t.value)).unwrap_or_default();
    !ta.is_empty() && ta.eq_ignore_ascii_case(&tb)
}

/// The result of building a path from a signer certificate to a trust anchor.
#[derive(Debug, Clone, PartialEq)]
pub enum Trust {
    /// A valid path ends at this trust anchor.
    Trusted { anchor: String },
    /// No valid path: the reason.
    Untrusted(String),
}

/// Builds and checks a certificate path from `leaf` through `pool`
/// (certificates shipped with the signature) to one of `anchors`, with all
/// certificates valid at `at` (Unix time).
pub fn evaluate(leaf: &Certificate, pool: &[Certificate], anchors: &[Certificate], at: i64) -> Trust {
    evaluate_path(leaf, pool, anchors, at).0
}

/// Like [`evaluate`], also returning the path from the leaf up to (and
/// including) the anchor, or as far as it could be built.
pub fn evaluate_path(leaf: &Certificate, pool: &[Certificate], anchors: &[Certificate], at: i64) -> (Trust, Vec<Certificate>) {
    let mut path = vec![leaf.clone()];
    let t = evaluate_inner(leaf, pool, anchors, at, &mut path);
    (t, path)
}

fn evaluate_inner(leaf: &Certificate, pool: &[Certificate], anchors: &[Certificate], at: i64, path: &mut Vec<Certificate>) -> Trust {
    let mut cur = leaf.clone();
    let mut seen: Vec<Vec<u8>> = Vec::new();
    for _ in 0..12 {
        if at < cur.not_before || at > cur.not_after {
            let when = if at < cur.not_before { "not yet valid" } else { "expired" };
            return Trust::Untrusted(format!("certificate {when} at signing time: {}", cur.subject));
        }
        // The certificate itself is a trust anchor.
        if anchors.iter().any(|a| a.raw == cur.raw || (a.subject_raw == cur.subject_raw && a.spki == cur.spki)) {
            return Trust::Trusted { anchor: cur.subject.clone() };
        }
        seen.push(cur.raw.clone());
        let issued_by = |c: &Certificate| names_match(&c.subject_raw, &cur.issuer_raw) && cur.signed_by(c);
        if let Some(a) = anchors.iter().find(|a| issued_by(a)) {
            path.push(a.clone());
            if at > a.not_after {
                return Trust::Untrusted(format!("trust anchor expired: {}", a.subject));
            }
            return Trust::Trusted { anchor: a.subject.clone() };
        }
        match pool.iter().find(|c| !seen.contains(&c.raw) && issued_by(c)) {
            Some(next) => {
                if !next.can_issue() && !next.is_self_issued() {
                    return Trust::Untrusted(format!("issuer is not a CA: {}", next.subject));
                }
                path.push(next.clone());
                cur = next.clone();
            }
            None => {
                return Trust::Untrusted(if cur.is_self_issued() && cur.signed_by(&cur) {
                    format!("self-signed certificate not in the trust store: {}", cur.subject)
                } else {
                    format!("issuer certificate not found: {}", cur.issuer)
                });
            }
        }
    }
    Trust::Untrusted("certificate path too long".into())
}

/// Host names and address ranges of a name constraint.
#[derive(Clone, Debug, Default)]
pub struct Subtrees {
    dns: Vec<String>,
    /// Addresses with their masks.
    ip: Vec<Vec<u8>>,
}

impl Subtrees {
    fn parse(d: &[u8]) -> Subtrees {
        let mut s = Subtrees::default();
        for t in children(d) {
            match children(t.value).first() {
                Some(n) if n.tag == 0x82 => s.dns.push(String::from_utf8_lossy(n.value).to_ascii_lowercase()),
                Some(n) if n.tag == 0x87 => s.ip.push(n.value.to_vec()),
                _ => {}
            }
        }
        s
    }

    fn has_name(&self, name: &str) -> bool {
        self.dns.iter().any(|d| {
            let d = d.trim_start_matches('.');
            d.is_empty() || name == d || name.strip_suffix(d).is_some_and(|r| r.ends_with('.'))
        })
    }

    fn has_address(&self, a: &[u8]) -> bool {
        self.ip.iter().any(|r| r.len() == 2 * a.len() && (0..a.len()).all(|i| a[i] & r[a.len() + i] == r[i] & r[a.len() + i]))
    }
}

/// What a TLS client asks of a server's certificate `chain`, which has the
/// server's own first: that it is for `host` and leads to one of `anchors`
/// through certificates that are valid at `at` (Unix time).
pub fn check_server(chain: &[Certificate], host: &str, anchors: &[Certificate], at: i64) -> Result<(), String> {
    let leaf = chain.first().ok_or("the server sent no certificate")?;
    if !leaf.is_for(host) {
        let names = leaf.dns_names.iter().take(5).cloned().collect::<Vec<_>>().join(", ");
        return Err(format!("the certificate is not for {host} but for {}", if names.is_empty() { &leaf.subject } else { &names }));
    }
    if leaf.digital_signature == Some(false) || !leaf.may_serve() {
        return Err("the certificate is not for TLS servers".into());
    }
    climb(&mut vec![leaf], &chain[1..], anchors, at)
}

/// Looks for a way from the last certificate of `path` to an anchor.
fn climb<'a>(path: &mut Vec<&'a Certificate>, pool: &'a [Certificate], anchors: &'a [Certificate], at: i64) -> Result<(), String> {
    let cur = path[path.len() - 1];
    if at < cur.not_before {
        return Err(format!("the certificate of {} is valid only from {}", cur.subject, format_time(cur.not_before)));
    }
    if at > cur.not_after {
        return Err(format!("the certificate of {} expired at {}", cur.subject, format_time(cur.not_after)));
    }
    if anchors.iter().any(|a| a.raw == cur.raw) {
        return Ok(());
    }
    if cur.unknown_critical {
        return Err(format!("the certificate of {} has an unknown critical extension", cur.subject));
    }
    if cur.is_weak() {
        return Err(format!("the certificate of {} has a weak signature or key", cur.subject));
    }
    let issues = |c: &Certificate, path: &[&Certificate]| {
        names_match(&c.subject_raw, &cur.issuer_raw)
            && c.key_cert_sign != Some(false)
            && c.may_serve()
            && c.path_len.is_none_or(|n| path[1..].iter().filter(|p| !p.is_self_issued()).count() <= n)
            && c.allows(path[0])
            && cur.signed_by(c)
    };
    if anchors.iter().any(|a| at <= a.not_after && issues(a, path)) {
        return Ok(());
    }
    let mut why = format!("the certificate of {} is issued by {}, which is not trusted here", cur.subject, cur.issuer);
    if path.len() < 8 {
        for c in pool {
            if c.is_ca && !path.iter().any(|p| p.raw == c.raw) && issues(c, path) {
                path.push(c);
                match climb(path, pool, anchors, at) {
                    Ok(()) => return Ok(()),
                    Err(e) => why = e,
                }
                path.pop();
            }
        }
    }
    Err(why)
}

impl Certificate {
    /// Whether subjectAltName has a host name or an address.
    pub fn is_for(&self, host: &str) -> bool {
        let host = host.trim_matches(|c| c == '[' || c == ']').trim_end_matches('.').to_ascii_lowercase();
        if let Ok(ip) = host.parse::<std::net::IpAddr>() {
            let b = match ip {
                std::net::IpAddr::V4(a) => a.octets().to_vec(),
                std::net::IpAddr::V6(a) => a.octets().to_vec(),
            };
            return self.ip_names.contains(&b);
        }
        self.dns_names.iter().any(|n| match n.strip_prefix("*.") {
            // A star stands for one label, never right under a top domain.
            Some(rest) => rest.contains('.') && host.split_once('.').is_some_and(|(first, r)| !first.is_empty() && r == rest),
            None => *n == host,
        })
    }

    /// extendedKeyUsage, when present, has serverAuth or any use.
    fn may_serve(&self) -> bool {
        self.eku.is_empty() || self.eku.iter().any(|e| e == "1.3.6.1.5.5.7.3.1" || e == "2.5.29.37.0")
    }

    /// Whether the name constraints leave the names of `leaf` alone.
    fn allows(&self, leaf: &Certificate) -> bool {
        let Some((yes, no)) = &self.constraints else { return true };
        leaf.dns_names.iter().all(|n| {
            let n = n.trim_start_matches("*.");
            (yes.dns.is_empty() || yes.has_name(n)) && !no.has_name(n)
        }) && leaf.ip_names.iter().all(|a| (yes.ip.is_empty() || yes.has_address(a)) && !no.has_address(a))
    }

    fn is_weak(&self) -> bool {
        let hash = match self.sig_alg.as_str() {
            "1.2.840.113549.1.1.10" => pss_params(&self.sig_alg_params).ok().map(|p| p.0),
            "1.3.101.112" => Some(HashAlg::Sha512),
            a => HashAlg::from_oid(a),
        };
        let small = matches!(&self.key, PublicKey::Rsa { n, .. } if BigUint::from_be(n).bits() < 2048);
        small || matches!(hash, None | Some(HashAlg::Sha1))
    }
}

/// Reads certificates from PEM (any number) or DER data.
pub fn load_certificates(data: &[u8]) -> Vec<Certificate> {
    let pem = pem_blocks(data, "CERTIFICATE");
    if !pem.is_empty() {
        return pem.iter().filter_map(|d| Certificate::parse(d)).collect();
    }
    Certificate::parse(data).into_iter().collect()
}

/// The decoded contents of PEM blocks with the given label.
pub fn pem_blocks(data: &[u8], label: &str) -> Vec<Vec<u8>> {
    let text = String::from_utf8_lossy(data);
    let begin = format!("-----BEGIN {label}-----");
    let end = format!("-----END {label}-----");
    let mut out = Vec::new();
    let mut rest: &str = &text;
    while let Some(b) = rest.find(&begin) {
        let after = &rest[b + begin.len()..];
        let Some(e) = after.find(&end) else { break };
        let body: String = after[..e].lines().filter(|l| !l.contains(':')).collect::<Vec<_>>().join("");
        out.push(crate::util::base64_decode(&body));
        rest = &after[e + end.len()..];
    }
    out
}

/// The trust anchors of [`system_anchors`], read once.
pub fn anchors() -> &'static [Certificate] {
    static ANCHORS: std::sync::OnceLock<Vec<Certificate>> = std::sync::OnceLock::new();
    ANCHORS.get_or_init(system_anchors)
}

/// Trust anchors from the file named by `SSL_CERT_FILE`, or from the
/// operating system's CA bundle.
pub fn system_anchors() -> Vec<Certificate> {
    if let Some(d) = std::env::var_os("SSL_CERT_FILE").and_then(|p| std::fs::read(p).ok()) {
        return load_certificates(&d);
    }
    const BUNDLES: &[&str] = &[
        "/etc/ssl/certs/ca-certificates.crt",
        "/etc/pki/tls/certs/ca-bundle.crt",
        "/etc/ssl/ca-bundle.pem",
        "/etc/ssl/cert.pem",
        "/usr/local/etc/openssl/cert.pem",
    ];
    for b in BUNDLES {
        if let Ok(d) = std::fs::read(b) {
            let v = load_certificates(&d);
            if !v.is_empty() {
                return v;
            }
        }
    }
    Vec::new()
}

// ---------------------------------------------------------------------------
// Time

/// Days since 1970-01-01 for a proleptic Gregorian date.
pub fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe - 719468
}

/// (year, month, day, hour, minute, second) of a Unix time (UTC).
pub fn civil(t: i64) -> (i64, i64, i64, i64, i64, i64) {
    let days = t.div_euclid(86400);
    let secs = t.rem_euclid(86400);
    let z = days + 719468;
    let era = z.div_euclid(146097);
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + (m <= 2) as i64;
    (y, m, d, secs / 3600, secs % 3600 / 60, secs % 60)
}

pub fn now() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

/// Parses UTCTime / GeneralizedTime (with `Z` or numeric offsets).
pub fn parse_time(t: &Tlv<'_>) -> Option<i64> {
    let s = std::str::from_utf8(t.value).ok()?;
    let (y, rest) = match t.tag {
        0x17 => {
            let yy: i64 = s.get(..2)?.parse().ok()?;
            (if yy < 50 { 2000 + yy } else { 1900 + yy }, s.get(2..)?)
        }
        0x18 => (s.get(..4)?.parse().ok()?, s.get(4..)?),
        _ => return None,
    };
    let num = |r: std::ops::Range<usize>| -> Option<i64> { rest.get(r)?.parse().ok() };
    let (mo, d, h, mi) = (num(0..2)?, num(2..4)?, num(4..6)?, num(6..8)?);
    let sec = num(8..10).unwrap_or(0);
    let mut t = days_from_civil(y, mo, d) * 86400 + h * 3600 + mi * 60 + sec;
    // Optional offset "+hhmm" / "-hhmm".
    if let Some(p) = rest.find(['+', '-']) {
        let sign = if &rest[p..p + 1] == "-" { -1 } else { 1 };
        let oh: i64 = rest.get(p + 1..p + 3).and_then(|v| v.parse().ok()).unwrap_or(0);
        let om: i64 = rest.get(p + 3..p + 5).and_then(|v| v.parse().ok()).unwrap_or(0);
        t -= sign * (oh * 3600 + om * 60);
    }
    Some(t)
}

pub fn format_time(t: i64) -> String {
    let (y, mo, d, h, mi, s) = civil(t);
    format!("{y:04}-{mo:02}-{d:02} {h:02}:{mi:02}:{s:02} UTC")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn civil_round_trip() {
        for t in [0i64, 951782400, 1700000000, 4102444800, -86400] {
            let (y, m, d, h, mi, s) = civil(t);
            assert_eq!(days_from_civil(y, m, d) * 86400 + h * 3600 + mi * 60 + s, t);
        }
        assert_eq!(civil(951782400), (2000, 2, 29, 0, 0, 0));
        let der = super::super::asn1::time(1700000000);
        let (tlv, _) = read(&der).unwrap();
        assert_eq!(parse_time(&tlv), Some(1700000000));
    }
}
