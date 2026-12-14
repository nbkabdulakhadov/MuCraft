//! Private keys and signing identities: PKCS#1 and SEC 1 keys, PKCS#8
//! (plain or PBES2-encrypted, RFC 8018), PEM, and PKCS#12 / PFX files
//! (RFC 7292) protected with PBES2 (AES) and an HMAC integrity check.

use super::asn1::{children, oid, read, Tlv};
use super::bigint::BigUint;
use super::ec::{curve_by_oid, Curve};
use super::hash::{bmp_password, hmac, pbkdf2, pkcs12_kdf, HashAlg};
use super::rsa::RsaPrivateKey;
use super::x509::{pem_blocks, Certificate, PublicKey};
use super::Aes;

#[derive(Clone)]
pub enum PrivateKey {
    Rsa(RsaPrivateKey),
    Ec { curve: &'static Curve, d: BigUint },
}

impl std::fmt::Debug for PrivateKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            PrivateKey::Rsa(k) => write!(f, "RSA-{} private key", k.n.bits()),
            PrivateKey::Ec { curve, .. } => write!(f, "EC {} private key", curve.name),
        }
    }
}

impl PrivateKey {
    /// Does this key belong to the certificate's public key?
    pub fn matches(&self, pk: &PublicKey) -> bool {
        match (self, pk) {
            (PrivateKey::Rsa(k), PublicKey::Rsa { n, .. }) => k.n == BigUint::from_be(n),
            (PrivateKey::Ec { curve, d }, PublicKey::Ec { curve: c2, x, y }) => {
                curve.oid == c2.oid && curve.public_key(d).map(|(px, py)| px == *x && py == *y).unwrap_or(false)
            }
            _ => false,
        }
    }

    /// Upper bound of the encoded signature size in bytes.
    pub fn max_signature_len(&self) -> usize {
        match self {
            PrivateKey::Rsa(k) => k.size(),
            PrivateKey::Ec { curve, .. } => 2 * curve.size + 12,
        }
    }

    /// Signs a digest: PKCS#1 v1.5 for RSA, DER `ECDSA-Sig-Value` for EC.
    pub fn sign_digest(&self, h: HashAlg, digest: &[u8]) -> Option<Vec<u8>> {
        match self {
            PrivateKey::Rsa(k) => k.sign_pkcs1(digest, super::rsa::digest_info_prefix(h.name())?),
            PrivateKey::Ec { curve, d } => {
                let (r, s) = curve.sign(d, digest, h)?;
                use super::asn1::{int_bytes, seq};
                Some(seq(&[int_bytes(&r.to_be_min()), int_bytes(&s.to_be_min())]))
            }
        }
    }

    /// The CMS signatureAlgorithm OID for this key and hash.
    pub fn signature_oid(&self, h: HashAlg) -> &'static str {
        match (self, h) {
            (PrivateKey::Rsa(_), _) => "1.2.840.113549.1.1.1",
            (PrivateKey::Ec { .. }, HashAlg::Sha1) => "1.2.840.10045.4.1",
            (PrivateKey::Ec { .. }, HashAlg::Sha256) => "1.2.840.10045.4.3.2",
            (PrivateKey::Ec { .. }, HashAlg::Sha384) => "1.2.840.10045.4.3.3",
            (PrivateKey::Ec { .. }, HashAlg::Sha512) => "1.2.840.10045.4.3.4",
        }
    }
}

/// A private key with its certificate and the rest of the chain.
#[derive(Clone, Debug)]
pub struct Identity {
    pub key: PrivateKey,
    pub cert: Certificate,
    pub chain: Vec<Certificate>,
}

impl Identity {
    /// Picks the certificate matching `key` from `certs`.
    pub fn from_parts(key: PrivateKey, certs: Vec<Certificate>) -> Result<Identity, String> {
        let pos = certs.iter().position(|c| key.matches(&c.key)).ok_or("no certificate matches the private key")?;
        let mut chain = certs;
        let cert = chain.remove(pos);
        Ok(Identity { key, cert, chain })
    }
}

fn int(t: &Tlv<'_>) -> BigUint {
    BigUint::from_be(t.value)
}

/// PKCS#1 RSAPrivateKey.
fn rsa_key(der: &[u8]) -> Option<PrivateKey> {
    let (s, _) = read(der)?;
    let f = children(s.value);
    if f.len() < 9 || f.iter().take(9).any(|t| t.tag != 0x02) {
        return None;
    }
    Some(PrivateKey::Rsa(RsaPrivateKey {
        n: int(&f[1]),
        e: int(&f[2]),
        d: int(&f[3]),
        p: int(&f[4]),
        q: int(&f[5]),
        dp: int(&f[6]),
        dq: int(&f[7]),
        qinv: int(&f[8]),
    }))
}

/// SEC 1 ECPrivateKey; `curve_oid` from the enclosing PKCS#8 if any.
fn ec_key(der: &[u8], curve_oid: Option<String>) -> Option<PrivateKey> {
    let (s, _) = read(der)?;
    let f = children(s.value);
    let d = f.get(1).filter(|t| t.tag == 0x04)?;
    let inner = f.iter().find(|t| t.tag == 0xA0).and_then(|t| read(t.value)).map(|(o, _)| oid(o.value));
    let curve = curve_by_oid(&inner.or(curve_oid)?)?;
    Some(PrivateKey::Ec { curve, d: BigUint::from_be(d.value) })
}

/// PKCS#8 PrivateKeyInfo.
fn pkcs8(der: &[u8]) -> Option<PrivateKey> {
    let (s, _) = read(der)?;
    let f = children(s.value);
    let alg = children(f.get(1)?.value);
    let key = f.get(2).filter(|t| t.tag == 0x04)?.value;
    match oid(alg.first()?.value).as_str() {
        "1.2.840.113549.1.1.1" => rsa_key(key),
        "1.2.840.10045.2.1" => ec_key(key, alg.get(1).map(|o| oid(o.value))),
        _ => None,
    }
}

/// Decrypts PBES2 (PBKDF2 + AES-CBC) data; `password` as raw octets.
fn pbes2_decrypt(params: &[u8], password: &[u8], data: &[u8]) -> Result<Vec<u8>, String> {
    let p = children(params);
    let kdf = children(p.first().ok_or("bad PBES2 parameters")?.value);
    let enc = children(p.get(1).ok_or("bad PBES2 parameters")?.value);
    if kdf.first().map(|o| oid(o.value)).as_deref() != Some("1.2.840.113549.1.5.12") {
        return Err("unsupported key derivation (only PBKDF2)".into());
    }
    let kp = children(kdf.get(1).ok_or("bad PBKDF2 parameters")?.value);
    let salt = kp.first().filter(|t| t.tag == 0x04).ok_or("PBKDF2 salt")?.value;
    let iter = kp.get(1).map(|t| t.value.iter().fold(0u64, |a, &b| (a << 8) | b as u64)).unwrap_or(1).min(10_000_000) as u32;
    let prf = kp.iter().skip(2).find(|t| t.tag == 0x30).and_then(|a| children(a.value).first().map(|o| oid(o.value)));
    let h = match prf {
        Some(o) => HashAlg::from_oid(&o).ok_or(format!("PBKDF2 PRF {o}"))?,
        None => HashAlg::Sha1,
    };
    let enc_oid = enc.first().map(|o| oid(o.value)).unwrap_or_default();
    let key_len = match enc_oid.as_str() {
        "2.16.840.1.101.3.4.1.2" => 16,
        "2.16.840.1.101.3.4.1.22" => 24,
        "2.16.840.1.101.3.4.1.42" => 32,
        o => return Err(format!("unsupported cipher {o} (AES-CBC is supported)")),
    };
    let iv: [u8; 16] = enc.get(1).and_then(|t| t.value.try_into().ok()).ok_or("bad IV")?;
    let key = pbkdf2(h, password, salt, iter, key_len);
    cbc_decrypt_checked(&key, &iv, data)
}

/// AES-CBC decryption with strict PKCS#7 padding (detects wrong passwords).
fn cbc_decrypt_checked(key: &[u8], iv: &[u8; 16], data: &[u8]) -> Result<Vec<u8>, String> {
    if data.is_empty() || data.len() % 16 != 0 {
        return Err("bad ciphertext length".into());
    }
    let aes = Aes::new(key).ok_or("bad AES key")?;
    let mut out = data.to_vec();
    aes.cbc_decrypt_in_place(iv, &mut out);
    let pad = *out.last().unwrap() as usize;
    if pad == 0 || pad > 16 || out[out.len() - pad..].iter().any(|&b| b as usize != pad) {
        return Err("wrong password".into());
    }
    out.truncate(out.len() - pad);
    Ok(out)
}

/// Decrypts data protected by an AlgorithmIdentifier (PBES2 only).
fn pbe_decrypt(alg: &Tlv<'_>, password: &str, data: &[u8]) -> Result<Vec<u8>, String> {
    let a = children(alg.value);
    let o = a.first().map(|o| oid(o.value)).unwrap_or_default();
    match o.as_str() {
        "1.2.840.113549.1.5.13" => pbes2_decrypt(a.get(1).map(|t| t.value).unwrap_or(&[]), password.as_bytes(), data),
        o if o.starts_with("1.2.840.113549.1.12.1.") => Err(
            "legacy PKCS#12 encryption (3DES/RC2) is not supported; re-export the file with AES, e.g. \
             `openssl pkcs12 -export` from OpenSSL 3"
                .into(),
        ),
        o => Err(format!("unsupported encryption {o}")),
    }
}

/// EncryptedPrivateKeyInfo.
fn encrypted_pkcs8(der: &[u8], password: &str) -> Result<PrivateKey, String> {
    let (s, _) = read(der).ok_or("bad encrypted key")?;
    let f = children(s.value);
    let alg = f.first().ok_or("bad encrypted key")?;
    let data = f.get(1).filter(|t| t.tag == 0x04).ok_or("bad encrypted key")?.value;
    let plain = pbe_decrypt(alg, password, data)?;
    pkcs8(&plain).ok_or_else(|| "unsupported private key".into())
}

/// Loads a private key from PEM or DER data.
pub fn load_private_key(data: &[u8], password: Option<&str>) -> Result<PrivateKey, String> {
    let text = String::from_utf8_lossy(data);
    if text.contains("-----BEGIN") {
        if let Some(d) = pem_blocks(data, "PRIVATE KEY").first() {
            return pkcs8(d).ok_or_else(|| "unsupported private key".into());
        }
        if let Some(d) = pem_blocks(data, "ENCRYPTED PRIVATE KEY").first() {
            return encrypted_pkcs8(d, password.ok_or("the private key is encrypted: password required")?);
        }
        if text.contains("Proc-Type: 4,ENCRYPTED") {
            return Err("legacy PEM encryption is not supported; convert with `openssl pkcs8 -topk8`".into());
        }
        if let Some(d) = pem_blocks(data, "RSA PRIVATE KEY").first() {
            return rsa_key(d).ok_or_else(|| "bad RSA private key".into());
        }
        if let Some(d) = pem_blocks(data, "EC PRIVATE KEY").first() {
            return ec_key(d, None).ok_or_else(|| "bad or unsupported EC private key".into());
        }
        return Err("no private key found".into());
    }
    if let Some(k) = pkcs8(data).or_else(|| rsa_key(data)).or_else(|| ec_key(data, None)) {
        return Ok(k);
    }
    match password {
        Some(p) => encrypted_pkcs8(data, p),
        None => Err("unrecognised private key".into()),
    }
}

/// Loads a PKCS#12 (PFX) file.
pub fn load_pkcs12(data: &[u8], password: &str) -> Result<Identity, String> {
    let (pfx, _) = read(data).ok_or("not a PKCS#12 file (or BER-encoded, which is not supported)")?;
    let f = children(pfx.value);
    let auth_safe = f.get(1).ok_or("bad PKCS#12 file")?;
    let content = data_content(auth_safe).ok_or("bad PKCS#12 authSafe")?;
    // Integrity check (password-based MAC).
    if let Some(mac) = f.get(2) {
        let m = children(mac.value);
        let di = children(m.first().ok_or("bad MAC data")?.value);
        let alg = di.first().and_then(|a| children(a.value).first().map(|o| oid(o.value))).unwrap_or_default();
        let expected = di.get(1).map(|t| t.value).unwrap_or(&[]);
        let salt = m.get(1).map(|t| t.value).unwrap_or(&[]);
        let iter = m.get(2).map(|t| t.value.iter().fold(0u64, |a, &b| (a << 8) | b as u64)).unwrap_or(1).clamp(1, 10_000_000) as u32;
        let h = HashAlg::from_oid(&alg).ok_or(format!("unsupported PKCS#12 MAC {alg}"))?;
        let key = pkcs12_kdf(h, &bmp_password(password), salt, 3, iter, h.output_len());
        if hmac(h, &key, &[&content]) != expected {
            return Err("wrong password (PKCS#12 MAC check failed)".into());
        }
    }
    let mut keys = Vec::new();
    let mut certs = Vec::new();
    let (safes, _) = read(&content).ok_or("bad AuthenticatedSafe")?;
    for ci in children(safes.value) {
        let parts = children(ci.value);
        let kind = parts.first().map(|o| oid(o.value)).unwrap_or_default();
        let safe_contents = match kind.as_str() {
            "1.2.840.113549.1.7.1" => data_content(&ci).ok_or("bad data content")?,
            "1.2.840.113549.1.7.6" => {
                let ed = parts.get(1).and_then(|t| read(t.value)).ok_or("bad encrypted data")?.0;
                let eci = children(ed.value);
                let info = children(eci.get(1).ok_or("bad encrypted data")?.value);
                let alg = info.get(1).ok_or("bad encrypted data")?;
                let enc = info.get(2).ok_or("bad encrypted data")?;
                let bytes = if enc.tag == 0xA0 { children(enc.value).iter().flat_map(|t| t.value.to_vec()).collect() } else { enc.value.to_vec() };
                pbe_decrypt(alg, password, &bytes)?
            }
            _ => continue,
        };
        let Some((bags, _)) = read(&safe_contents) else { continue };
        for bag in children(bags.value) {
            let b = children(bag.value);
            let id = b.first().map(|o| oid(o.value)).unwrap_or_default();
            let Some((val, _)) = b.get(1).and_then(|t| read(t.value)) else { continue };
            match id.as_str() {
                "1.2.840.113549.1.12.10.1.1" => keys.extend(pkcs8(val.raw)),
                "1.2.840.113549.1.12.10.1.2" => keys.push(encrypted_pkcs8(val.raw, password)?),
                "1.2.840.113549.1.12.10.1.3" => {
                    let cb = children(val.value);
                    if let Some((oct, _)) = cb.get(1).and_then(|t| read(t.value)) {
                        certs.extend(Certificate::parse(oct.value));
                    }
                }
                _ => {}
            }
        }
    }
    let key = keys.into_iter().next().ok_or("no private key in the PKCS#12 file")?;
    Identity::from_parts(key, certs)
}

/// The OCTET STRING content of a `data` ContentInfo (`[0] EXPLICIT`).
fn data_content(ci: &Tlv<'_>) -> Option<Vec<u8>> {
    let p = children(ci.value);
    let (inner, _) = read(p.get(1)?.value)?;
    Some(if inner.tag == 0x24 { children(inner.value).iter().flat_map(|t| t.value.to_vec()).collect() } else { inner.value.to_vec() })
}

/// Loads a signing identity: a PKCS#12 file, or PEM/DER certificates plus a
/// private key (which may be in the same file).
pub fn load_identity(cert_data: &[u8], key_data: Option<&[u8]>, password: Option<&str>) -> Result<Identity, String> {
    let is_pem = cert_data.windows(10).any(|w| w == b"-----BEGIN");
    if !is_pem && Certificate::parse(cert_data).is_none() {
        return load_pkcs12(cert_data, password.unwrap_or(""));
    }
    let certs = super::x509::load_certificates(cert_data);
    if certs.is_empty() {
        return Err("no certificate found".into());
    }
    let key = load_private_key(key_data.unwrap_or(cert_data), password)?;
    Identity::from_parts(key, certs)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sec1_key_and_signature() {
        // RFC 6979 A.2.5 key as a SEC 1 structure with the P-256 OID.
        use super::super::asn1::{ctx, int, octets, oid_der, seq};
        let d = BigUint::from_hex("c9afa9d845ba75166b5c215767b1d6934e50c3db36e89b127b8a622b120f6721");
        let der = seq(&[int(1), octets(&d.to_be(32)), ctx(0, &oid_der("1.2.840.10045.3.1.7"))]);
        let k = load_private_key(&der, None).unwrap();
        let digest = super::super::sha256(b"sample");
        let sig = k.sign_digest(HashAlg::Sha256, &digest).unwrap();
        let PrivateKey::Ec { curve, d } = &k else { panic!() };
        let (x, y) = curve.public_key(d).unwrap();
        let pk = PublicKey::Ec { curve, x, y };
        assert!(k.matches(&pk));
        assert_eq!(pk.verify_digest("1.2.840.10045.4.3.2", HashAlg::Sha256, &digest, &sig), Ok(true));
    }
}
