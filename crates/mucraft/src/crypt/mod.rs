//! Cryptography for PDF encryption, signatures and TLS: MD5, SHA-2, RC4, AES
//! and the standard security handler, certificates and public keys, key
//! agreement and authenticated encryption. Pure Rust, std only, written from
//! the public specifications (RFC 1321, FIPS 180-4, FIPS 197, ISO 32000-1/-2
//! §7.6 and others named in the modules).

pub mod aead;
pub mod aes;
pub mod argon2;
pub mod asn1;
pub mod bigint;
pub mod cms;
pub mod ct;
pub mod des;
pub mod ec;
pub mod ed25519;
pub mod hash;
pub mod keys;
pub mod md5;
pub mod rc2;
pub mod revocation;
pub mod rc4;
pub mod rsa;
pub mod security;
pub mod sha1;
pub mod sha2;
pub mod tls;
pub mod tsp;
pub mod x25519;
pub mod x509;

pub use aes::{aes_cbc_decrypt, aes_cbc_encrypt, aes_ecb_decrypt_block, aes_ecb_encrypt_block, Aes};
pub use md5::{md5, Md5};
pub use rc4::Rc4;
pub use security::{
    authenticate, compute_legacy_entries, compute_v5_entries, decrypt_data, encrypt_data, object_key,
    pad_password, verify_perms, AuthResult, CryptMethod, EncryptDict, LegacyEntries, V5Entries,
};
pub use sha1::{sha1, Sha1};
pub use sha2::{sha256, sha384, sha512, Sha256, Sha384, Sha512};

/// Unpredictable bytes from the operating system (`/dev/urandom`), or, where
/// that is unavailable, from hashing the keys the operating system gives
/// std's hash maps with the clock, the process id and a counter.
pub fn random_bytes(n: usize) -> Vec<u8> {
    use std::io::Read;
    let mut out = vec![0u8; n];
    if let Ok(mut f) = std::fs::File::open("/dev/urandom") {
        if f.read_exact(&mut out).is_ok() {
            return out;
        }
    }
    static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let mut i = 0;
    while i < n {
        let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
        let c = COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let mut seed = Vec::new();
        for _ in 0..4 {
            use std::hash::{BuildHasher, Hasher};
            let keys = std::collections::hash_map::RandomState::new();
            seed.extend_from_slice(&keys.build_hasher().finish().to_le_bytes());
        }
        seed.extend_from_slice(&t.to_le_bytes());
        seed.extend_from_slice(&c.to_le_bytes());
        seed.extend_from_slice(&std::process::id().to_le_bytes());
        seed.extend_from_slice(&(out.as_ptr() as usize).to_le_bytes());
        for b in sha256(&seed) {
            if i < n {
                out[i] = b;
                i += 1;
            }
        }
    }
    out
}
