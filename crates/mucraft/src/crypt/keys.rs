//! Private keys and signing identities: RSA (PKCS#1), EC (SEC 1) and
//! Ed25519 keys; PKCS#8, plain or encrypted with PBES2 (AES, DES, 3DES,
//! RC2), PBES1 or PKCS#12 PBE (3DES, RC2, RC4); traditional encrypted PEM;
//! and PKCS#12 / PFX files (RFC 7292) with their HMAC integrity check.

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
    /// The 32-byte private seed.
    Ed25519([u8; 32]),
}

impl std::fmt::Debug for PrivateKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            PrivateKey::Rsa(k) => write!(f, "RSA-{} private key", k.n.bits()),
            PrivateKey::Ec { curve, .. } => write!(f, "EC {} private key", curve.name),
            PrivateKey::Ed25519(_) => write!(f, "Ed25519 private key"),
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
            (PrivateKey::Ed25519(seed), PublicKey::Ed25519(p)) => super::ed25519::public_key(seed) == *p,
            _ => false,
        }
    }

    /// Upper bound of the encoded signature size in bytes.
    pub fn max_signature_len(&self) -> usize {
        match self {
            PrivateKey::Rsa(k) => k.size(),
            PrivateKey::Ec { curve, .. } => 2 * curve.size + 12,
            PrivateKey::Ed25519(_) => 64,
        }
    }

    /// Signs `msg` for CMS: returns the signature and its DER
    /// AlgorithmIdentifier. RSA uses PKCS#1 v1.5 or, with `pss`, RSASSA-PSS;
    /// EC uses deterministic ECDSA; Ed25519 signs the message itself.
    pub fn sign_message(&self, h: HashAlg, msg: &[u8], pss: bool) -> Option<(Vec<u8>, Vec<u8>)> {
        use super::asn1::{alg_id, ctx, int, int_bytes, oid_der, seq};
        match self {
            PrivateKey::Rsa(k) if pss => {
                let sig = k.sign_pss(&h.digest(&[msg]), h)?;
                let hash_alg = alg_id(h.oid(), true);
                let params = seq(&[ctx(0, &hash_alg), ctx(1, &seq(&[oid_der("1.2.840.113549.1.1.8"), hash_alg.clone()])), ctx(2, &int(h.output_len() as u64))]);
                Some((sig, seq(&[oid_der("1.2.840.113549.1.1.10"), params])))
            }
            PrivateKey::Rsa(k) => Some((k.sign_pkcs1(&h.digest(&[msg]), super::rsa::digest_info_prefix(h.name())?)?, alg_id("1.2.840.113549.1.1.1", true))),
            PrivateKey::Ec { curve, d } => {
                let (r, s) = curve.sign(d, &h.digest(&[msg]), h)?;
                let oid = match h {
                    HashAlg::Sha1 => "1.2.840.10045.4.1",
                    HashAlg::Sha256 => "1.2.840.10045.4.3.2",
                    HashAlg::Sha384 => "1.2.840.10045.4.3.3",
                    HashAlg::Sha512 => "1.2.840.10045.4.3.4",
                };
                Some((seq(&[int_bytes(&r.to_be_min()), int_bytes(&s.to_be_min())]), alg_id(oid, false)))
            }
            PrivateKey::Ed25519(seed) => Some((super::ed25519::sign(seed, msg).to_vec(), alg_id("1.3.101.112", false))),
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
        "1.3.101.112" => {
            let (inner, _) = read(key)?;
            Some(PrivateKey::Ed25519(inner.value.try_into().ok()?))
        }
        "1.2.840.113549.1.1.10" => rsa_key(key),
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
    let key_len_param = kp.iter().skip(2).find(|t| t.tag == 0x02).map(|t| t.value.iter().fold(0usize, |a, &b| (a << 8) | b as usize));
    let enc_oid = enc.first().map(|o| oid(o.value)).unwrap_or_default();
    let ep = enc.get(1);
    match enc_oid.as_str() {
        "2.16.840.1.101.3.4.1.2" | "2.16.840.1.101.3.4.1.22" | "2.16.840.1.101.3.4.1.42" => {
            let key_len = match enc_oid.as_str() {
                "2.16.840.1.101.3.4.1.2" => 16,
                "2.16.840.1.101.3.4.1.22" => 24,
                _ => 32,
            };
            let iv = ep.map(|t| t.value).ok_or("bad IV")?;
            cbc_decrypt(Cipher::Aes, &pbkdf2(h, password, salt, iter, key_len), iv, data)
        }
        "1.2.840.113549.3.7" | "1.3.14.3.2.7" => {
            let key_len = if enc_oid == "1.3.14.3.2.7" { 8 } else { 24 };
            let iv = ep.map(|t| t.value).ok_or("bad IV")?;
            cbc_decrypt(Cipher::Des, &pbkdf2(h, password, salt, iter, key_len), iv, data)
        }
        "1.2.840.113549.3.2" => {
            // RC2-CBC parameters: (version, iv) or just iv.
            let (bits, iv) = match ep {
                Some(t) if t.tag == 0x30 => {
                    let f = children(t.value);
                    let v = f.first().filter(|x| x.tag == 0x02).map(|x| x.value.iter().fold(0usize, |a, &b| (a << 8) | b as usize)).unwrap_or(32);
                    let bits = match v {
                        160 => 40,
                        120 => 64,
                        58 => 128,
                        v if v >= 256 => v,
                        _ => 32,
                    };
                    (bits, f.iter().find(|x| x.tag == 0x04).map(|x| x.value).ok_or("bad IV")?)
                }
                Some(t) => (32, t.value),
                None => return Err("bad RC2 parameters".into()),
            };
            let key_len = key_len_param.unwrap_or(bits / 8).max(1);
            cbc_decrypt(Cipher::Rc2(bits), &pbkdf2(h, password, salt, iter, key_len), iv, data)
        }
        o => Err(format!("unsupported cipher {o}")),
    }
}

#[derive(Clone, Copy)]
enum Cipher {
    Aes,
    Des,
    /// Effective key bits.
    Rc2(usize),
}

/// CBC decryption with strict PKCS#7 padding (detects wrong passwords).
fn cbc_decrypt(c: Cipher, key: &[u8], iv: &[u8], data: &[u8]) -> Result<Vec<u8>, String> {
    let bs = if matches!(c, Cipher::Aes) { 16 } else { 8 };
    if data.is_empty() || data.len() % bs != 0 || iv.len() != bs {
        return Err("bad ciphertext".into());
    }
    let mut out = match c {
        Cipher::Aes => {
            let aes = Aes::new(key).ok_or("bad AES key")?;
            let mut out = data.to_vec();
            aes.cbc_decrypt_in_place(iv.try_into().unwrap(), &mut out);
            out
        }
        Cipher::Des => super::des::BlockDes::new(key).ok_or("bad DES key")?.cbc_decrypt(iv.try_into().unwrap(), data),
        Cipher::Rc2(bits) => super::rc2::Rc2::new(key, bits).ok_or("bad RC2 key")?.cbc_decrypt(iv.try_into().unwrap(), data),
    };
    let pad = *out.last().unwrap() as usize;
    if pad == 0 || pad > bs || out[out.len() - pad..].iter().any(|&b| b as usize != pad) {
        return Err("wrong password".into());
    }
    out.truncate(out.len() - pad);
    Ok(out)
}

/// PBKDF1 (RFC 8018 §5.1) for PBES1: 16 bytes of key and IV.
fn pbkdf1(md5: bool, password: &[u8], salt: &[u8], iter: u32) -> Vec<u8> {
    let hash = |d: &[&[u8]]| -> Vec<u8> {
        if md5 {
            let mut m = super::Md5::new();
            for p in d {
                m.update(p);
            }
            m.finalize().to_vec()
        } else {
            HashAlg::Sha1.digest(d)
        }
    };
    let mut t = hash(&[password, salt]);
    for _ in 1..iter.max(1) {
        t = hash(&[&t]);
    }
    t.truncate(16);
    t
}

/// Decrypts data protected by an AlgorithmIdentifier (PBES2 only).
fn pbe_decrypt(alg: &Tlv<'_>, password: &str, data: &[u8]) -> Result<Vec<u8>, String> {
    let a = children(alg.value);
    let o = a.first().map(|o| oid(o.value)).unwrap_or_default();
    let params = a.get(1).map(|t| children(t.value)).unwrap_or_default();
    let salt_iter = || -> Result<(&[u8], u32), String> {
        let salt = params.first().filter(|t| t.tag == 0x04).ok_or("bad PBE parameters")?.value;
        let iter = params.get(1).map(|t| t.value.iter().fold(0u64, |a, &b| (a << 8) | b as u64)).unwrap_or(1).clamp(1, 10_000_000) as u32;
        Ok((salt, iter))
    };
    match o.as_str() {
        "1.2.840.113549.1.5.13" => pbes2_decrypt(a.get(1).map(|t| t.value).unwrap_or(&[]), password.as_bytes(), data),
        // PKCS#12 password-based encryption (RFC 7292 appendix C).
        o if o.starts_with("1.2.840.113549.1.12.1.") => {
            let (salt, iter) = salt_iter()?;
            let pw = bmp_password(password);
            let kdf = |id: u8, len: usize| pkcs12_kdf(HashAlg::Sha1, &pw, salt, id, iter, len);
            match o.rsplit('.').next() {
                Some(n @ ("1" | "2")) => {
                    let mut out = data.to_vec();
                    super::Rc4::new(&kdf(1, if n == "1" { 16 } else { 5 })).apply(&mut out);
                    Ok(out)
                }
                Some("3") => cbc_decrypt(Cipher::Des, &kdf(1, 24), &kdf(2, 8), data),
                Some("4") => cbc_decrypt(Cipher::Des, &kdf(1, 16), &kdf(2, 8), data),
                Some("5") => cbc_decrypt(Cipher::Rc2(128), &kdf(1, 16), &kdf(2, 8), data),
                Some("6") => cbc_decrypt(Cipher::Rc2(40), &kdf(1, 5), &kdf(2, 8), data),
                _ => Err(format!("unsupported PKCS#12 encryption {o}")),
            }
        }
        // PBES1 (PKCS#5 v1.5): DES or RC2 with an MD5 or SHA-1 derived key.
        "1.2.840.113549.1.5.3" | "1.2.840.113549.1.5.6" | "1.2.840.113549.1.5.10" | "1.2.840.113549.1.5.11" => {
            let (salt, iter) = salt_iter()?;
            let md5 = matches!(o.as_str(), "1.2.840.113549.1.5.3" | "1.2.840.113549.1.5.6");
            let dk = pbkdf1(md5, password.as_bytes(), salt, iter);
            let cipher = if matches!(o.as_str(), "1.2.840.113549.1.5.6" | "1.2.840.113549.1.5.11") { Cipher::Rc2(64) } else { Cipher::Des };
            cbc_decrypt(cipher, &dk[..8], &dk[8..16], data)
        }
        o => Err(format!("unsupported encryption {o}")),
    }
}

/// Decrypts a traditional OpenSSL encrypted PEM body ("Proc-Type:
/// 4,ENCRYPTED" with a DEK-Info header; key from MD5 EVP_BytesToKey).
fn legacy_pem_decrypt(text: &str, label: &str, password: &str) -> Result<Vec<u8>, String> {
    let begin = format!("-----BEGIN {label}-----");
    let block = &text[text.find(&begin).ok_or("no PEM block")?..];
    let dek = block.lines().find_map(|l| l.strip_prefix("DEK-Info:")).ok_or("missing DEK-Info")?;
    let (alg, iv_hex) = dek.trim().split_once(',').ok_or("bad DEK-Info")?;
    let iv: Vec<u8> = iv_hex.trim().as_bytes().chunks_exact(2).filter_map(|h| u8::from_str_radix(std::str::from_utf8(h).ok()?, 16).ok()).collect();
    let (cipher, key_len) = match alg.trim() {
        "DES-EDE3-CBC" => (Cipher::Des, 24),
        "DES-CBC" => (Cipher::Des, 8),
        "AES-128-CBC" => (Cipher::Aes, 16),
        "AES-192-CBC" => (Cipher::Aes, 24),
        "AES-256-CBC" => (Cipher::Aes, 32),
        "RC2-CBC" => (Cipher::Rc2(128), 16),
        a => return Err(format!("unsupported PEM encryption {a}")),
    };
    let salt = iv.get(..8).ok_or("bad IV")?;
    let mut key = Vec::new();
    let mut prev: Vec<u8> = Vec::new();
    while key.len() < key_len {
        let mut m = super::Md5::new();
        m.update(&prev);
        m.update(password.as_bytes());
        m.update(salt);
        prev = m.finalize().to_vec();
        key.extend_from_slice(&prev);
    }
    key.truncate(key_len);
    let data = pem_blocks(text.as_bytes(), label).into_iter().next().ok_or("empty PEM block")?;
    cbc_decrypt(cipher, &key, &iv, &data)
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
            let pw = password.ok_or("the private key is encrypted: password required")?;
            for (label, parse) in [("RSA PRIVATE KEY", rsa_key as fn(&[u8]) -> Option<PrivateKey>), ("EC PRIVATE KEY", |d: &[u8]| ec_key(d, None))] {
                if text.contains(&format!("BEGIN {label}")) {
                    let der = legacy_pem_decrypt(&text, label, pw)?;
                    return parse(&der).ok_or_else(|| "bad private key".into());
                }
            }
            return Err("unsupported encrypted PEM key".into());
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
        let (sig, alg) = k.sign_message(HashAlg::Sha256, b"sample", false).unwrap();
        let PrivateKey::Ec { curve, d } = &k else { panic!() };
        let (x, y) = curve.public_key(d).unwrap();
        let pk = PublicKey::Ec { curve, x, y };
        assert!(k.matches(&pk));
        let (oid_s, params) = super::super::x509::alg_of(&read(&alg).unwrap().0);
        assert_eq!(pk.verify(&oid_s, &params, None, b"sample", &sig), Ok(true));
    }
}
