//! Documents that open with a key only: those of Office (MS-OFFCRYPTO) and
//! OpenDocument packages.

use super::cfb::Cfb;
use super::dom::{Dom, El};
use crate::crypt::aead::Aead;
use crate::crypt::aes::{aes_cbc_decrypt, Aes};
use crate::crypt::argon2::{argon2id, Cost};
use crate::crypt::hash::{pbkdf2, HashAlg};
use crate::crypt::md5::md5;
use crate::crypt::rc4::Rc4;
use crate::error::{Error, Result};
use crate::util::base64_decode;
use std::collections::HashMap;

/// The key that Excel gives to workbooks that open without asking.
const USUAL: &str = "VelvetSweatshop";
/// Hashing more often than this is an attack, not a protection.
const MOST: u32 = 10_000_000;

fn wrong(key: &str) -> Error {
    Error::Unsupported(if key.is_empty() { "the document is protected and needs its password" } else { "the password of the document is wrong" }.into())
}

fn unknown() -> Error {
    Error::Unsupported("the document is protected in a way that is not known here".into())
}

fn utf16(s: &str) -> Vec<u8> {
    s.encode_utf16().flat_map(|c| c.to_le_bytes()).collect()
}

fn u16_at(d: &[u8], p: usize) -> u16 {
    d.get(p..p + 2).map_or(0, |b| u16::from_le_bytes([b[0], b[1]]))
}

fn u32_at(d: &[u8], p: usize) -> u32 {
    d.get(p..p + 4).map_or(0, |b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
}

fn block(d: &[u8]) -> [u8; 16] {
    std::array::from_fn(|i| d.get(i).copied().unwrap_or(0x36))
}

/// The zip package within a protected document of Office 2007 and later.
pub fn package(c: &Cfb, key: &str) -> Option<Result<Vec<u8>>> {
    let info = c.stream("EncryptionInfo")?;
    let data = c.stream("EncryptedPackage")?;
    let open = |k: &str| match (u16_at(&info, 0), u16_at(&info, 2)) {
        (4, 4) => agile(info.get(8..)?, &data, k),
        (2..=4, 2) => standard(&info, &data, k),
        _ => None,
    };
    // Of those that open without a key nobody knows that they have one.
    let made = open(if key.is_empty() { USUAL } else { key });
    Some(match made {
        Some(Some(d)) => Ok(d),
        Some(None) => Err(wrong(key)),
        None => Err(unknown()),
    })
}

/// `None` when it is not known, `Some(None)` when the key is wrong.
type Opened<T> = Option<Option<T>>;

/// The size of the package comes before it.
fn cut(mut d: Vec<u8>, whole: &[u8]) -> Vec<u8> {
    d.truncate(u32_at(whole, 0) as usize | (u32_at(whole, 4) as usize) << 32);
    d
}

fn agile(xml: &[u8], data: &[u8], key: &str) -> Opened<Vec<u8>> {
    let dom = Dom::parse(xml.to_vec());
    let of_data = dom.root().child("keyData")?;
    let of_key = dom.root().find("encryptedKey")?;
    let hash = |e: El| HashAlg::from_name(&e.attr("hashAlgorithm")?.to_ascii_lowercase().replace('-', ""));
    let aes = |e: El| e.attr("cipherAlgorithm") == Some("AES") && e.attr("cipherChaining") == Some("ChainingModeCBC");
    if !aes(of_data) || !aes(of_key) {
        return None;
    }
    let get = |e: El, n: &str| base64_decode(e.attr(n).unwrap_or(""));
    let (alg, salt) = (hash(of_key)?, get(of_key, "saltValue"));
    let spins = of_key.num::<u32>("spinCount").filter(|n| *n <= MOST)?;
    let size = of_key.num::<usize>("keyBits")? / 8;
    let mut h = alg.digest(&[&salt, &utf16(key)]);
    for i in 0..spins {
        h = alg.digest(&[&i.to_le_bytes(), &h]);
    }
    let part = |name: &str, what: [u8; 8]| {
        let mut k = alg.digest(&[&h, &what]);
        k.resize(size, 0x36);
        aes_cbc_decrypt(&k, &block(&salt), &get(of_key, name), false)
    };
    let said = part("encryptedVerifierHashInput", [0xFE, 0xA7, 0xD2, 0x76, 0x3B, 0x4B, 0x9E, 0x79]);
    let is = part("encryptedVerifierHashValue", [0xD7, 0xAA, 0x0F, 0x6D, 0x30, 0x61, 0x34, 0x4E]);
    let said = alg.digest(&[&said]);
    if is.len() < said.len() || is[..said.len()] != said[..] {
        return Some(None);
    }
    let mut own = part("encryptedKeyValue", [0x14, 0x6E, 0x0B, 0xE7, 0xAB, 0xAC, 0xD0, 0xD6]);
    own.truncate(of_data.num::<usize>("keyBits")? / 8);
    let (alg, salt) = (hash(of_data)?, get(of_data, "saltValue"));
    let parts: Vec<(usize, &[u8])> = data.get(8..)?.chunks(4096).enumerate().collect();
    let out = crate::codec::par_map(&parts, |(i, d)| aes_cbc_decrypt(&own, &block(&alg.digest(&[&salt, &(*i as u32).to_le_bytes()])), d, false));
    Some(Some(cut(out.concat(), data)))
}

/// What the header for ciphers of Windows says: whether it is AES, the size
/// of the key in bytes, and the salt and verifiers after it.
fn header(info: &[u8]) -> Option<(bool, usize, &[u8])> {
    let n = u32_at(info, 8) as usize;
    let h = info.get(12..)?.get(..n)?;
    let aes = match u32_at(h, 8) {
        0x660E..=0x6610 => true,
        0x6801 => false,
        0 => u32_at(h, 0) & 0x20 != 0,
        _ => return None,
    };
    let bits = match u32_at(h, 16) {
        0 => 40,
        b => b as usize,
    };
    (bits <= 256).then_some((aes, bits / 8, &info[12 + n..]))
}

fn standard(info: &[u8], data: &[u8], key: &str) -> Opened<Vec<u8>> {
    let (true, size, v) = header(info)? else { return None };
    let sha = HashAlg::Sha1;
    let mut h = sha.digest(&[v.get(4..20)?, &utf16(key)]);
    for i in 0..50_000u32 {
        h = sha.digest(&[&i.to_le_bytes(), &h]);
    }
    h = sha.digest(&[&h, &[0; 4]]);
    let half = |with: u8| sha.digest(&[&std::array::from_fn::<u8, 64, _>(|i| h.get(i).unwrap_or(&0) ^ with)]);
    let own = [half(0x36), half(0x5C)].concat();
    let aes = Aes::new(own.get(..size)?)?;
    let open = |d: &[u8]| {
        let mut d = d[..d.len() / 16 * 16].to_vec();
        for b in d.chunks_exact_mut(16) {
            aes.decrypt_block(b.try_into().unwrap());
        }
        d
    };
    let (said, is) = (sha.digest(&[&open(v.get(20..36)?)]), open(v.get(40..72)?));
    if is[..20] != said[..] {
        return Some(None);
    }
    Some(Some(cut(open(data.get(8..)?), data)))
}

/// The stream cipher of older documents: a key for each block of them.
pub struct Stream {
    base: Vec<u8>,
    /// The size of the key with SHA-1, or 0 with MD5.
    size: usize,
}

impl Stream {
    /// From the header that says how a document is protected.
    pub fn new(info: &[u8], key: &str) -> Result<Stream> {
        let open = |k: &str| Self::opened(info, k);
        match open(if key.is_empty() { USUAL } else { key }) {
            Some(Some(s)) => Ok(s),
            Some(None) => Err(wrong(key)),
            None => Err(unknown()),
        }
    }

    fn opened(info: &[u8], key: &str) -> Opened<Stream> {
        let (s, said, is) = match (u16_at(info, 0), u16_at(info, 2)) {
            (1, 1) => {
                let first = md5(&utf16(key));
                let one = [&first[..5], info.get(4..20)?].concat();
                (Stream { base: md5(&one.repeat(16))[..5].to_vec(), size: 0 }, info.get(20..36)?, info.get(36..52)?)
            }
            (2..=4, 2) => {
                let (false, size, v) = header(info)? else { return None };
                (Stream { base: HashAlg::Sha1.digest(&[v.get(4..20)?, &utf16(key)]), size }, v.get(20..36)?, v.get(40..60)?)
            }
            _ => return None,
        };
        let mut both = [said, is].concat();
        s.block(0).apply(&mut both);
        let sum = if s.size == 0 { md5(&both[..16]).to_vec() } else { HashAlg::Sha1.digest(&[&both[..16]]) };
        Some((both[16..] == sum[..]).then_some(s))
    }

    pub fn block(&self, n: u32) -> Rc4 {
        let n = n.to_le_bytes();
        if self.size == 0 {
            return Rc4::new(&md5(&[&self.base[..], &n].concat()));
        }
        let mut k = HashAlg::Sha1.digest(&[&self.base, &n]);
        k.truncate(self.size);
        // Keys of 40 bits are filled up.
        if self.size == 5 {
            k.resize(16, 0);
        }
        Rc4::new(&k)
    }

    /// Opens a stream whose blocks have keys of their own, from a place on.
    pub fn open(&self, d: &mut [u8], size: usize, from: usize) {
        let keep = d[..from.min(d.len())].to_vec();
        for (i, b) in d.chunks_mut(size).enumerate() {
            self.block(i as u32).apply(b);
        }
        d[..keep.len()].copy_from_slice(&keep);
    }
}

/// The records of a workbook with their contents opened, when it is
/// protected.
pub fn workbook(d: &[u8], key: &str) -> Result<Option<Vec<u8>>> {
    let mut at = Vec::new();
    let mut p = 0;
    while p + 4 <= d.len() {
        let (kind, n) = (u16_at(d, p), u16_at(d, p + 2) as usize);
        if kind == 0 && n == 0 {
            break;
        }
        at.push((p, kind, n));
        p += 4 + n;
    }
    let Some(i) = at.iter().take(100).position(|r| r.1 == 0x2F) else { return Ok(None) };
    let info = d.get(at[i].0 + 4..).unwrap_or(&[]);
    if u16_at(info, 0) != 1 {
        return Err(unknown());
    }
    let s = Stream::new(&info[2..], key)?;
    let mut open = d.to_vec();
    s.open(&mut open, 1024, 0);
    let mut out = d.to_vec();
    for (k, (p, kind, n)) in at.into_iter().enumerate() {
        // These are never protected, nor is where a sheet starts.
        let plain = match kind {
            0x809 | 0x2F | 0xE1 | 0x194 | 0x195 | 0x196 | 0x138 => n,
            0x85 => 4,
            _ => 0,
        };
        if k == i {
            out[p] = 0xFF;
        }
        let (a, b) = ((p + 4 + plain.min(n)).min(d.len()), (p + 4 + n).min(d.len()));
        out[a..b].copy_from_slice(&open[a..b]);
    }
    Ok(Some(out))
}

/// How a file in an OpenDocument package is protected.
struct Lock {
    algorithm: String,
    iv: Vec<u8>,
    salt: Vec<u8>,
    rounds: u32,
    size: usize,
    /// Of Argon2id, when that makes the key and not PBKDF2.
    cost: Option<Cost>,
    /// The hash of the key that others are made of.
    start: HashAlg,
    sum: Option<(HashAlg, Vec<u8>)>,
}

/// The files of a protected OpenDocument package.
pub struct Locks {
    files: HashMap<String, Lock>,
    key: String,
}

impl Locks {
    /// From the package's list of files; `None` when nothing is protected.
    pub fn new(manifest: Vec<u8>, key: &str) -> Option<Locks> {
        let dom = Dom::parse(manifest);
        let mut files = HashMap::new();
        for f in dom.root().elements() {
            let (Some(e), Some(name)) = (f.child("encryption-data"), f.attr_text("full-path")) else { continue };
            let (a, k, s) = (e.child("algorithm"), e.child("key-derivation"), e.child("start-key-generation"));
            let get = |e: Option<El>, n: &str| e.and_then(|e| e.attr(n)).unwrap_or("").to_ascii_lowercase();
            let bytes = |e: Option<El>, n: &str| base64_decode(e.and_then(|e| e.attr(n)).unwrap_or(""));
            let by = |t: &str| if t.contains("sha256") { HashAlg::Sha256 } else { HashAlg::Sha1 };
            let sum = Some(get(Some(e), "checksum-type")).filter(|t| t.contains("1k")).map(|t| (by(&t), bytes(Some(e), "checksum")));
            let start = s.map(|_| by(&get(s, "start-key-generation-name"))).unwrap_or(HashAlg::Sha1);
            let kind = get(k, "key-derivation-name");
            let cost = kind.contains("argon2id").then(|| {
                let n = |n: &str| k.and_then(|k| k.num(n)).unwrap_or(0);
                Cost { passes: n("argon2-iterations"), memory: n("argon2-memory"), lanes: n("argon2-lanes") }
            });
            files.insert(name.into_owned(), Lock { algorithm: get(a, "algorithm-name"), cost, iv: bytes(a, "initialisation-vector"), salt: bytes(k, "salt"), rounds: k.and_then(|k| k.num("iteration-count")).unwrap_or(1024), size: k.and_then(|k| k.num("key-size")).unwrap_or(16), start, sum });
        }
        (!files.is_empty()).then(|| Locks { files, key: key.into() })
    }

    /// Opens a file that is as it was in the package.
    pub fn open(&self, name: &str, d: Vec<u8>) -> Result<Vec<u8>> {
        let Some(l) = self.files.get(name) else { return Ok(d) };
        if !l.algorithm.contains("aes") || !matches!(l.size, 16 | 24 | 32) || l.rounds > MOST {
            return Err(unknown());
        }
        let start = l.start.digest(&[self.key.as_bytes()]);
        let own = match l.cost {
            Some(c) => argon2id(&start, &l.salt, &[], &[], c, l.size).ok_or_else(unknown)?,
            None => pbkdf2(HashAlg::Sha1, &start, &l.salt, l.rounds, l.size),
        };
        if l.algorithm.contains("gcm") {
            // The vector is in front of the data, too.
            let (Some((iv, data)), Some(gcm)) = (d.split_first_chunk::<12>(), Aead::aes_gcm(&own)) else { return Err(unknown()) };
            let mut data = data.to_vec();
            let n = gcm.open(iv, &[], &mut data).ok_or_else(|| wrong(&self.key))?;
            return Ok(crate::filter::inflate::inflate_raw(&data[..n], n * 4).0);
        }
        if !l.algorithm.contains("cbc") {
            return Err(unknown());
        }
        let open = aes_cbc_decrypt(&own, &block(&l.iv), &d, false);
        if l.sum.as_ref().is_some_and(|(alg, sum)| alg.digest(&[&open[..open.len().min(1024)]]) != *sum) {
            return Err(wrong(&self.key));
        }
        Ok(crate::filter::inflate::inflate_raw(&open, open.len() * 4).0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bytes(hex: &str) -> Vec<u8> {
        (0..hex.len() / 2).map(|i| u8::from_str_radix(&hex[2 * i..2 * i + 2], 16).unwrap()).collect()
    }

    const KEY: &str = "Zebra7";

    /// Files that other programs (openssl, hashlib) made.
    #[test]
    fn packages_open_with_their_key() {
        let xml = r#"<encryption><keyData saltSize="16" blockSize="16" keyBits="256" hashSize="64" cipherAlgorithm="AES" cipherChaining="ChainingModeCBC" hashAlgorithm="SHA512" saltValue="SlVga3aBjJeirbjDztnk7w=="/><keyEncryptors><keyEncryptor><encryptedKey spinCount="1000" saltSize="16" blockSize="16" keyBits="256" hashSize="64" cipherAlgorithm="AES" cipherChaining="ChainingModeCBC" hashAlgorithm="SHA512" saltValue="JTA7RlFcZ3J9iJOeqbS/yg==" encryptedVerifierHashInput="ctk34enn5a4goRB3DCILcg==" encryptedVerifierHashValue="OZ+EKDZDUfT5EdKlfiXuEXjsCqZHwzpHnf+zyInXeIu9Xa7DUyRcLpmzU9r28d33I2LrPGR51D6yNj/KGKodMw==" encryptedKeyValue="+GY8r74i/Pjlv6aGjChWjcPy7RKshDXNv6yvxIXjxwU="/></keyEncryptor></keyEncryptors></encryption>"#;
        let data = bytes("21000000000000008d394a9738b72eb6e59688f465a1400f1898a014dfc7bc74f5b0bce45bafed6d5b4fc7e5c464dec5ac691dfcfecc61e9");
        let whole = b"PK package PK package PK package ".to_vec();
        assert_eq!(agile(xml.as_bytes(), &data, KEY), Some(Some(whole.clone())));
        assert_eq!(agile(xml.as_bytes(), &data, "zebra7"), Some(None));
        assert_eq!(agile(xml.replace("AES", "RC2").as_bytes(), &data, KEY), None);
        assert_eq!(agile(xml.replace("spinCount=\"1000\"", "spinCount=\"4000000000\"").as_bytes(), &data, KEY), None);
        let info = bytes("03000200240000004600000024000000000000000e66000004800000800000000100000000000000000000004d006900630072006f0073006f0066007400200045006e00680061006e00630065006400000010000000b9c4cfdae5f0fb06111c27323d48535e928b35deffc28e974e27added9d9aa0b14000000ebda5926956efc602336e6ef86ec0446fd7d071effafc08a08913c544010f6cb");
        let data = bytes("2100000000000000fd89780d1fb6ec56aaa69466dbf5b45b541b2c1a346a378a5a14443584a8f4ac002a36f93869412ffa1f0a6462b16750");
        assert_eq!(standard(&info, &data, KEY), Some(Some(whole)));
        assert_eq!(standard(&info, &data, ""), Some(None));
        for n in 0..info.len() {
            let _ = standard(&info[..n], &data[..n.min(data.len())], KEY);
        }
    }

    /// As LibreOffice protects packages since version 24.8, with less memory.
    #[test]
    fn packages_with_argon2() {
        let cost = Cost { passes: 2, memory: 64, lanes: 2 };
        let key = argon2id(&HashAlg::Sha256.digest(&[KEY.as_bytes()]), b"saltsaltsaltsalt", &[], &[], cost, 32).unwrap();
        let mut d = b"twelve bytes".to_vec();
        // One stored block of Deflate.
        d.extend_from_slice(b"\x01\x05\x00\xfa\xffhello");
        Aead::aes_gcm(&key).unwrap().seal(b"twelve bytes", &[], &mut d, 12);
        let list = r#"<m><file-entry full-path="encrypted-package"><encryption-data><algorithm algorithm-name="http://www.w3.org/2009/xmlenc11#aes256-gcm" initialisation-vector="dHdlbHZlIGJ5dGVz"/><start-key-generation start-key-generation-name="http://www.w3.org/2001/04/xmlenc#sha256" key-size="32"/><key-derivation key-derivation-name="urn:org:documentfoundation:names:experimental:office:manifest:argon2id" argon2-iterations="2" argon2-memory="64" argon2-lanes="2" salt="c2FsdHNhbHRzYWx0c2FsdA==" key-size="32"/></encryption-data></file-entry></m>"#;
        let open = |list: &str, key: &str, d: &[u8]| Locks::new(list.into(), key).unwrap().open("encrypted-package", d.to_vec());
        assert_eq!(open(list, KEY, &d).unwrap(), b"hello");
        assert!(open(list, "zebra7", &d).unwrap_err().to_string().contains("wrong"));
        assert!(open(list, "", &d).unwrap_err().to_string().contains("needs its"));
        assert!(open(list, KEY, &d[..20]).is_err() && open(list, KEY, b"").is_err());
        assert!(open(&list.replace("argon2-memory=\"64\"", "argon2-memory=\"4000000000\""), KEY, &d).unwrap_err().to_string().contains("not known"));
    }

    #[test]
    fn blocks_of_older_files() {
        for (info, data) in [
            ("01000100030e19242f3a45505b66717c87929da86c29438a8c5ee8613e646b2310775697f7604079f4120c6b590b8c96c843ac5b", "2b7418e3ba6ded77d5c32e4b42c21d80fe94fa862c8e"),
            ("03000200040000004600000004000000000000000168000004800000800000000100000000000000000000004d006900630072006f0073006f0066007400200045006e00680061006e006300650064000000100000004d58636e79848f9aa5b0bbc6d1dce7f21dbe5c123446fd32f0f334b77215855414000000c80ab92208ad1d20983dedca8c12c87b28dab69f", "00adb1a1c88326ee510a93b878343d5e754e365cb41f"),
            ("03000200040000004600000004000000000000000168000004800000280000000100000000000000000000004d006900630072006f0073006f0066007400200045006e00680061006e0063006500640000001000000097a2adb8c3ced9e4effa05101b26313c62245534097b5451c12565e30560f0ad1400000006baec7d9498e0705f978aa19cde92e39d9ffdff", "b18de2c983e4c53bbe160b9b3ac1e1c5a93aa0891c42"),
        ] {
            let s = Stream::new(&bytes(info), KEY).unwrap();
            let mut d = bytes(data);
            s.open(&mut d, 10, 0);
            assert_eq!(d, b"one block, and another");
            let mut d = bytes(data);
            s.open(&mut d, 10, 13);
            assert_eq!((&d[..13], &d[13..]), (&bytes(data)[..13], &b"d another"[..]));
            assert!(Stream::new(&bytes(info), "").is_err_and(|e| e.to_string().contains("needs its")));
            assert!(Stream::new(&bytes(info), "x").is_err_and(|e| e.to_string().contains("wrong")));
        }
    }
}
