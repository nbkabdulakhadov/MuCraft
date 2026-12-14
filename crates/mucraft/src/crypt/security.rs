//! PDF standard security handler (ISO 32000-1 §7.6.3, ISO 32000-2 §7.6.4).
//!
//! Covers revisions 2-4 (RC4 / AES-128, MD5 based key derivation), revision 5
//! (Adobe extension level 3, AES-256 with plain SHA-256) and revision 6
//! (ISO 32000-2, AES-256 with the iterated hash of algorithm 2.B).

use super::aes::{aes_cbc_decrypt, aes_ecb_decrypt_block, aes_ecb_encrypt_block, Aes};
use super::md5::{md5, Md5};
use super::rc4::Rc4;
use super::sha2::{sha256, sha384, sha512, Sha256};

/// The 32-byte padding string used to pad passwords for revisions 2-4.
pub const PASSWORD_PADDING: [u8; 32] = [
    0x28, 0xBF, 0x4E, 0x5E, 0x4E, 0x75, 0x8A, 0x41, 0x64, 0x00, 0x4E, 0x56, 0xFF, 0xFA, 0x01, 0x08,
    0x2E, 0x2E, 0x00, 0xB6, 0xD0, 0x68, 0x3E, 0x80, 0x2F, 0x0C, 0xA9, 0xFE, 0x64, 0x53, 0x69, 0x7A,
];

/// How a class of objects (streams or strings) is encrypted.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum CryptMethod {
    /// Identity: data is stored in clear.
    None,
    /// RC4 with a per-object key (crypt filter method V2, or V < 4).
    Rc4,
    /// AES-128-CBC with a per-object key (AESV2).
    AesV2,
    /// AES-256-CBC with the file key (AESV3).
    AesV3,
}

/// The values of a standard security handler encryption dictionary.
#[derive(Debug, Clone)]
pub struct EncryptDict {
    /// `/Filter /Standard`.
    pub filter_standard: bool,
    /// `/V`.
    pub v: i32,
    /// `/R`.
    pub r: i32,
    /// `/Length` in bits (0 when absent; 40 is then assumed).
    pub length_bits: u32,
    /// `/O`.
    pub o: Vec<u8>,
    /// `/U`.
    pub u: Vec<u8>,
    /// `/OE` (R5/R6).
    pub oe: Option<Vec<u8>>,
    /// `/UE` (R5/R6).
    pub ue: Option<Vec<u8>>,
    /// `/Perms` (R5/R6).
    pub perms: Option<Vec<u8>>,
    /// `/P`.
    pub p: i32,
    /// `/EncryptMetadata` (default true).
    pub encrypt_metadata: bool,
    /// First element of the trailer `/ID` array.
    pub id0: Vec<u8>,
    /// Method for streams, resolved from `/CF` + `/StmF` (or RC4 for V < 4).
    pub stream_method: CryptMethod,
    /// Method for strings, resolved from `/CF` + `/StrF` (or RC4 for V < 4).
    pub string_method: CryptMethod,
}

/// Outcome of a successful password check.
#[derive(Debug, Clone)]
pub struct AuthResult {
    /// The file encryption key.
    pub file_key: Vec<u8>,
    /// True if the password was recognised as the owner password.
    pub owner: bool,
}

/// Tries `password` as the user password, then as the owner password.
/// Returns the file key on success. The empty password is the common case.
///
/// For R5/R6 the password is expected as UTF-8 and is truncated to 127
/// bytes (SASLprep normalisation is not performed).
pub fn authenticate(d: &EncryptDict, password: &[u8]) -> Option<AuthResult> {
    if !d.filter_standard {
        return None;
    }
    match d.r {
        ..=4 => {
            let n = legacy_key_len(d);
            if let Some(file_key) = check_user_legacy(d, &pad_password(password), n) {
                return Some(AuthResult { file_key, owner: false });
            }
            check_owner_legacy(d, password, n).map(|file_key| AuthResult { file_key, owner: true })
        }
        5 | 6 => {
            let pw = &password[..password.len().min(127)];
            let u = d.u.get(..48)?;
            let o = d.o.get(..48)?;
            if let Some(file_key) = check_v5(d.r, pw, u, &[], d.ue.as_deref()) {
                return Some(AuthResult { file_key, owner: false });
            }
            check_v5(d.r, pw, o, u, d.oe.as_deref()).map(|file_key| AuthResult { file_key, owner: true })
        }
        _ => None,
    }
}

/// Algorithm 13: checks the decrypted `/Perms` entry of an R6 (or R5)
/// document against the file key and `/P`. Readers may treat a mismatch as
/// a sign of tampering; [`authenticate`] does not require it.
pub fn verify_perms(d: &EncryptDict, file_key: &[u8]) -> bool {
    let Some(perms) = d.perms.as_ref().and_then(|p| p.get(..16)) else {
        return false;
    };
    let plain = aes_ecb_decrypt_block(file_key, perms.try_into().unwrap());
    &plain[9..12] == b"adb" && plain[0..4] == (d.p as u32).to_le_bytes()
}

/// Per-object key (algorithm 1, with the "sAlT" suffix of algorithm 1.A for
/// AESV2). For AESV3 (and `None`) the file key is returned unchanged.
pub fn object_key(file_key: &[u8], method: CryptMethod, num: u32, gen: u16) -> Vec<u8> {
    match method {
        CryptMethod::None | CryptMethod::AesV3 => file_key.to_vec(),
        CryptMethod::Rc4 | CryptMethod::AesV2 => {
            let mut h = Md5::new();
            h.update(file_key);
            h.update(&num.to_le_bytes()[..3]);
            h.update(&gen.to_le_bytes());
            if method == CryptMethod::AesV2 {
                h.update(b"sAlT");
            }
            let digest = h.finalize();
            digest[..(file_key.len() + 5).min(16)].to_vec()
        }
    }
}

/// Decrypts a string or stream body. For AES the first 16 bytes are the IV;
/// data shorter than that yields an empty result, a trailing partial block
/// is dropped and implausible padding is kept.
pub fn decrypt_data(method: CryptMethod, obj_key: &[u8], data: &[u8]) -> Vec<u8> {
    match method {
        CryptMethod::None => data.to_vec(),
        CryptMethod::Rc4 => {
            let mut out = data.to_vec();
            Rc4::new(obj_key).apply(&mut out);
            out
        }
        CryptMethod::AesV2 | CryptMethod::AesV3 => {
            if data.len() < 16 {
                return Vec::new();
            }
            let iv: [u8; 16] = data[..16].try_into().unwrap();
            aes_cbc_decrypt(obj_key, &iv, &data[16..], true)
        }
    }
}

/// Encrypts a string or stream body. For AES the output is `iv` followed by
/// the PKCS#7-padded CBC ciphertext; `iv` is ignored for RC4/None.
pub fn encrypt_data(method: CryptMethod, obj_key: &[u8], iv: [u8; 16], data: &[u8]) -> Vec<u8> {
    match method {
        CryptMethod::None => data.to_vec(),
        CryptMethod::Rc4 => {
            let mut out = data.to_vec();
            Rc4::new(obj_key).apply(&mut out);
            out
        }
        CryptMethod::AesV2 | CryptMethod::AesV3 => {
            let pad = 16 - data.len() % 16;
            let mut out = Vec::with_capacity(16 + data.len() + pad);
            out.extend_from_slice(&iv);
            out.extend_from_slice(data);
            out.resize(16 + data.len() + pad, pad as u8);
            Aes::new_lenient(obj_key).cbc_encrypt_in_place(&iv, &mut out[16..]);
            out
        }
    }
}

// ---------------------------------------------------------------------------
// Revisions 2-4

/// Pads or truncates a password to 32 bytes with [`PASSWORD_PADDING`].
pub fn pad_password(password: &[u8]) -> [u8; 32] {
    let n = password.len().min(32);
    let mut out = [0u8; 32];
    out[..n].copy_from_slice(&password[..n]);
    out[n..].copy_from_slice(&PASSWORD_PADDING[..32 - n]);
    out
}

/// File key length in bytes for R2-R4: 5 for R2, otherwise `/Length` / 8
/// (default 40 bits, clamped to 40..=128). AESV2 always uses 16 bytes.
fn legacy_key_len(d: &EncryptDict) -> usize {
    let aes = d.stream_method == CryptMethod::AesV2 || d.string_method == CryptMethod::AesV2;
    if aes {
        16
    } else {
        key_len_for(d.r, d.length_bits)
    }
}

fn key_len_for(r: i32, length_bits: u32) -> usize {
    if r <= 2 {
        return 5;
    }
    let bytes = match length_bits {
        0 => 5,
        // Some writers give the length in bytes.
        5..=16 => length_bits,
        _ => length_bits / 8,
    };
    bytes.clamp(5, 16) as usize
}

/// Algorithm 2: file key from a padded password.
fn file_key_legacy(
    padded: &[u8; 32],
    o: &[u8],
    p: i32,
    id0: &[u8],
    r: i32,
    encrypt_metadata: bool,
    n: usize,
) -> Vec<u8> {
    let mut h = Md5::new();
    h.update(padded);
    h.update(&o[..o.len().min(32)]);
    h.update(&(p as u32).to_le_bytes());
    h.update(id0);
    if r >= 4 && !encrypt_metadata {
        h.update(&[0xFF; 4]);
    }
    let mut digest = h.finalize();
    if r >= 3 {
        for _ in 0..50 {
            digest = md5(&digest[..n]);
        }
    }
    digest[..n].to_vec()
}

/// RC4 with `key` (R2), or the 20-pass key-XOR scheme of R3+ (forward for
/// encryption, reverse for decryption).
fn rc4_passes(r: i32, key: &[u8], data: &mut [u8], decrypt: bool) {
    if r <= 2 {
        Rc4::new(key).apply(data);
        return;
    }
    let mut k = [0u8; 16];
    let k = &mut k[..key.len()];
    for step in 0..20u8 {
        let i = if decrypt { 19 - step } else { step };
        for (dst, src) in k.iter_mut().zip(key) {
            *dst = src ^ i;
        }
        Rc4::new(k).apply(data);
    }
}

/// Algorithms 4 (R2) and 5 (R3+): the `/U` value for a file key. For R3+
/// only the first 16 bytes are significant; the rest is zero.
fn u_legacy(r: i32, file_key: &[u8], id0: &[u8]) -> [u8; 32] {
    if r <= 2 {
        let mut u = PASSWORD_PADDING;
        Rc4::new(file_key).apply(&mut u);
        return u;
    }
    let mut h = Md5::new();
    h.update(&PASSWORD_PADDING);
    h.update(id0);
    let mut x = h.finalize();
    rc4_passes(r, file_key, &mut x, false);
    let mut u = [0u8; 32];
    u[..16].copy_from_slice(&x);
    u
}

/// Algorithm 6: checks a padded user password; returns the file key.
fn check_user_legacy(d: &EncryptDict, padded: &[u8; 32], n: usize) -> Option<Vec<u8>> {
    let key = file_key_legacy(padded, &d.o, d.p, &d.id0, d.r, d.encrypt_metadata, n);
    let u = u_legacy(d.r, &key, &d.id0);
    let cmp = if d.r >= 3 { 16 } else { 32 };
    (d.u.get(..cmp)? == &u[..cmp]).then_some(key)
}

/// Algorithm 3 steps a-d: RC4 key derived from the owner password.
///
/// For R3+ the 50 re-hashes use the first `n` bytes of each digest (as
/// Ghostscript and MuPDF do); `full_digest` selects the literal reading of
/// the ISO text (whole 16-byte digest). Both agree when `n == 16`.
fn owner_rc4_key(owner_pw: &[u8], r: i32, n: usize, full_digest: bool) -> Vec<u8> {
    let mut digest = md5(&pad_password(owner_pw));
    if r >= 3 {
        let m = if full_digest { 16 } else { n };
        for _ in 0..50 {
            digest = md5(&digest[..m]);
        }
    }
    digest[..n].to_vec()
}

/// Algorithm 7: recovers the user password from `/O` and checks it. Short
/// R3+ keys are tried with both readings of algorithm 3 step c.
fn check_owner_legacy(d: &EncryptDict, password: &[u8], n: usize) -> Option<Vec<u8>> {
    let o: [u8; 32] = d.o.get(..32)?.try_into().unwrap();
    let variants: &[bool] = if d.r >= 3 && n < 16 { &[false, true] } else { &[false] };
    variants.iter().find_map(|&full_digest| {
        let mut user = o;
        rc4_passes(d.r, &owner_rc4_key(password, d.r, n, full_digest), &mut user, true);
        check_user_legacy(d, &user, n)
    })
}

/// Entries of an R2-R4 encryption dictionary computed by [`compute_legacy_entries`].
#[derive(Debug, Clone)]
pub struct LegacyEntries {
    /// `/O` (32 bytes).
    pub o: Vec<u8>,
    /// `/U` (32 bytes).
    pub u: Vec<u8>,
    /// The file encryption key (5..=16 bytes).
    pub file_key: Vec<u8>,
}

/// Computes `/O`, `/U` and the file key for revisions 2-4 (algorithms 2-5).
/// An empty owner password means "same as the user password". Use
/// `length_bits = 128` for AESV2.
pub fn compute_legacy_entries(
    user_pw: &[u8],
    owner_pw: &[u8],
    r: i32,
    length_bits: u32,
    p: i32,
    encrypt_metadata: bool,
    id0: &[u8],
) -> LegacyEntries {
    let n = key_len_for(r, length_bits);
    let owner_pw = if owner_pw.is_empty() { user_pw } else { owner_pw };
    let mut o = pad_password(user_pw);
    rc4_passes(r, &owner_rc4_key(owner_pw, r, n, false), &mut o, false);
    let file_key = file_key_legacy(&pad_password(user_pw), &o, p, id0, r, encrypt_metadata, n);
    let u = u_legacy(r, &file_key, id0);
    LegacyEntries { o: o.to_vec(), u: u.to_vec(), file_key }
}

// ---------------------------------------------------------------------------
// Revisions 5 and 6

/// Password hash: SHA-256 for R5, algorithm 2.B for R6.
fn hash_v5(r: i32, password: &[u8], salt: &[u8], udata: &[u8]) -> [u8; 32] {
    if r == 5 {
        let mut h = Sha256::new();
        h.update(password);
        h.update(salt);
        h.update(udata);
        h.finalize()
    } else {
        hash_2b(password, salt, udata)
    }
}

/// Algorithm 2.B: the iterated SHA-2/AES hash of revision 6.
fn hash_2b(password: &[u8], salt: &[u8], udata: &[u8]) -> [u8; 32] {
    let mut h = Sha256::new();
    h.update(password);
    h.update(salt);
    h.update(udata);
    let mut k = [0u8; 64];
    k[..32].copy_from_slice(&h.finalize());
    let mut k_len = 32;

    let mut buf: Vec<u8> = Vec::with_capacity(64 * (password.len() + 64 + udata.len()));
    let mut round: u32 = 0;
    loop {
        buf.clear();
        for _ in 0..64 {
            buf.extend_from_slice(password);
            buf.extend_from_slice(&k[..k_len]);
            buf.extend_from_slice(udata);
        }
        let aes = Aes::new(&k[..16]).expect("16-byte key");
        let iv: [u8; 16] = k[16..32].try_into().unwrap();
        // The length is 64 * x, hence always a whole number of blocks.
        aes.cbc_encrypt_in_place(&iv, &mut buf);
        let selector: u32 = buf[..16].iter().map(|&b| b as u32).sum::<u32>() % 3;
        k_len = match selector {
            0 => {
                k[..32].copy_from_slice(&sha256(&buf));
                32
            }
            1 => {
                k[..48].copy_from_slice(&sha384(&buf));
                48
            }
            _ => {
                k.copy_from_slice(&sha512(&buf));
                64
            }
        };
        round += 1;
        let last = *buf.last().expect("non-empty") as u32;
        if round >= 64 && last <= round - 32 {
            break;
        }
    }
    k[..32].try_into().unwrap()
}

/// Algorithm 2.A for one of user/owner: `entry` is the 48-byte U or O
/// string, `udata` is empty (user) or the 48-byte U string (owner), `ekey`
/// is UE or OE.
fn check_v5(r: i32, pw: &[u8], entry: &[u8], udata: &[u8], ekey: Option<&[u8]>) -> Option<Vec<u8>> {
    if hash_v5(r, pw, &entry[32..40], udata) != entry[..32] {
        return None;
    }
    let ekey = ekey?.get(..32)?;
    let ik = hash_v5(r, pw, &entry[40..48], udata);
    Some(aes_cbc_decrypt(&ik, &[0; 16], ekey, false))
}

/// Entries of an R5/R6 encryption dictionary computed by [`compute_v5_entries`].
#[derive(Debug, Clone)]
pub struct V5Entries {
    /// `/U` (48 bytes).
    pub u: Vec<u8>,
    /// `/UE` (32 bytes).
    pub ue: Vec<u8>,
    /// `/O` (48 bytes).
    pub o: Vec<u8>,
    /// `/OE` (32 bytes).
    pub oe: Vec<u8>,
    /// `/Perms` (16 bytes).
    pub perms: Vec<u8>,
}

/// Computes `/U`, `/UE`, `/O`, `/OE` and `/Perms` for revision 5 or 6
/// (algorithms 8, 9 and 10). Passwords are UTF-8 and truncated to 127
/// bytes. `file_key` should be 32 random bytes; `random` supplies the four
/// 8-byte salts (user validation, user key, owner validation, owner key) and
/// the 4 trailing random bytes of `/Perms`.
pub fn compute_v5_entries(
    r: i32,
    user_pw: &[u8],
    owner_pw: &[u8],
    file_key: &[u8; 32],
    p: i32,
    encrypt_metadata: bool,
    random: &[u8; 36],
) -> V5Entries {
    let upw = &user_pw[..user_pw.len().min(127)];
    let opw = &owner_pw[..owner_pw.len().min(127)];
    let zero_iv = [0u8; 16];

    let mut u = hash_v5(r, upw, &random[0..8], &[]).to_vec();
    u.extend_from_slice(&random[0..16]);
    let mut ue = file_key.to_vec();
    Aes::new(&hash_v5(r, upw, &random[8..16], &[])).expect("32-byte key").cbc_encrypt_in_place(&zero_iv, &mut ue);

    let mut o = hash_v5(r, opw, &random[16..24], &u).to_vec();
    o.extend_from_slice(&random[16..32]);
    let mut oe = file_key.to_vec();
    Aes::new(&hash_v5(r, opw, &random[24..32], &u)).expect("32-byte key").cbc_encrypt_in_place(&zero_iv, &mut oe);

    let mut perms = [0u8; 16];
    perms[0..4].copy_from_slice(&(p as u32).to_le_bytes());
    perms[4..8].copy_from_slice(&[0xFF; 4]);
    perms[8] = if encrypt_metadata { b'T' } else { b'F' };
    perms[9..12].copy_from_slice(b"adb");
    perms[12..16].copy_from_slice(&random[32..36]);
    let perms = aes_ecb_encrypt_block(file_key, &perms).to_vec();

    V5Entries { u, ue, o, oe, perms }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dict_legacy(r: i32, length_bits: u32, method: CryptMethod, e: &LegacyEntries, id0: &[u8], p: i32, em: bool) -> EncryptDict {
        EncryptDict {
            filter_standard: true,
            v: if r >= 4 { 4 } else if r == 3 { 2 } else { 1 },
            r,
            length_bits,
            o: e.o.clone(),
            u: e.u.clone(),
            oe: None,
            ue: None,
            perms: None,
            p,
            encrypt_metadata: em,
            id0: id0.to_vec(),
            stream_method: method,
            string_method: method,
        }
    }

    #[test]
    fn pad_password_layout() {
        assert_eq!(pad_password(b""), PASSWORD_PADDING);
        let p = pad_password(b"abc");
        assert_eq!(&p[..3], b"abc");
        assert_eq!(&p[3..], &PASSWORD_PADDING[..29]);
        let long = [b'x'; 40];
        assert_eq!(pad_password(&long), [b'x'; 32]);
    }

    #[test]
    fn legacy_round_trip() {
        let id0 = b"0123456789abcdef";
        let configs = [
            (2, 40, CryptMethod::Rc4, true),
            (3, 40, CryptMethod::Rc4, true),
            (3, 128, CryptMethod::Rc4, true),
            (4, 128, CryptMethod::Rc4, false),
            (4, 128, CryptMethod::AesV2, true),
            (4, 128, CryptMethod::AesV2, false),
        ];
        for (r, bits, method, em) in configs {
            let cases: [(&[u8], &[u8]); 3] = [(b"", b"owner"), (b"user", b"owner"), (b"same", b"")];
            for (user, owner) in cases {
                let e = compute_legacy_entries(user, owner, r, bits, -3904, em, id0);
                let d = dict_legacy(r, bits, method, &e, id0, -3904, em);
                let a = authenticate(&d, user).expect("user password");
                assert!(!a.owner);
                assert_eq!(a.file_key, e.file_key);
                if !owner.is_empty() {
                    let a = authenticate(&d, owner).expect("owner password");
                    assert!(a.owner);
                    assert_eq!(a.file_key, e.file_key);
                }
                assert!(authenticate(&d, b"wrong").is_none(), "r{r} {bits} wrong password");
            }
        }
    }

    #[test]
    fn owner_short_key_literal_variant_accepted() {
        let id0 = b"id";
        let e = compute_legacy_entries(b"u", b"o", 3, 40, -4, true, id0);
        // Re-create /O with the whole-digest reading of algorithm 3 step c.
        let mut o = pad_password(b"u");
        rc4_passes(3, &owner_rc4_key(b"o", 3, 5, true), &mut o, false);
        assert_ne!(o.to_vec(), e.o);
        let file_key = file_key_legacy(&pad_password(b"u"), &o, -4, id0, 3, true, 5);
        let alt = LegacyEntries { o: o.to_vec(), u: u_legacy(3, &file_key, id0).to_vec(), file_key };
        let d = dict_legacy(3, 40, CryptMethod::Rc4, &alt, id0, -4, true);
        assert!(authenticate(&d, b"o").expect("owner").owner);
        assert!(!authenticate(&d, b"u").expect("user").owner);
    }

    #[test]
    fn v5_round_trip() {
        let random: [u8; 36] = core::array::from_fn(|i| (i as u8).wrapping_mul(37).wrapping_add(11));
        let file_key: [u8; 32] = core::array::from_fn(|i| (i as u8) ^ 0x5A);
        for r in [5, 6] {
            let cases: [(&[u8], &[u8]); 2] = [(b"", b"owner"), ("pässwörd".as_bytes(), b"0wn3r")];
            for (user, owner) in cases {
                let e = compute_v5_entries(r, user, owner, &file_key, -1028, true, &random);
                let d = EncryptDict {
                    filter_standard: true,
                    v: 5,
                    r,
                    length_bits: 256,
                    o: e.o.clone(),
                    u: e.u.clone(),
                    oe: Some(e.oe.clone()),
                    ue: Some(e.ue.clone()),
                    perms: Some(e.perms.clone()),
                    p: -1028,
                    encrypt_metadata: true,
                    id0: Vec::new(),
                    stream_method: CryptMethod::AesV3,
                    string_method: CryptMethod::AesV3,
                };
                let a = authenticate(&d, user).expect("user");
                assert!(!a.owner);
                assert_eq!(a.file_key, file_key);
                let a = authenticate(&d, owner).expect("owner");
                assert!(a.owner);
                assert_eq!(a.file_key, file_key);
                assert!(verify_perms(&d, &a.file_key));
                assert!(authenticate(&d, b"nope").is_none());
            }
        }
    }

    #[test]
    fn data_round_trip() {
        let file_key = [3u8; 16];
        let data = b"BT /F1 12 Tf (hello) Tj ET".to_vec();
        for method in [CryptMethod::None, CryptMethod::Rc4, CryptMethod::AesV2, CryptMethod::AesV3] {
            let key = if method == CryptMethod::AesV3 { vec![4u8; 32] } else { object_key(&file_key, method, 12, 0) };
            let ct = encrypt_data(method, &key, [0x42; 16], &data);
            assert_eq!(decrypt_data(method, &key, &ct), data, "{method:?}");
        }
        assert!(decrypt_data(CryptMethod::AesV2, &[0; 16], &[1, 2, 3]).is_empty());
        assert_eq!(object_key(&[1; 5], CryptMethod::Rc4, 1, 0).len(), 10);
        assert_eq!(object_key(&[1; 16], CryptMethod::AesV2, 1, 0).len(), 16);
    }
}
