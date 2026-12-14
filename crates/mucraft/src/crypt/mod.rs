//! Cryptography for PDF encryption: MD5, SHA-2, RC4, AES and the standard
//! security handler. Pure Rust, std only, written from the public
//! specifications (RFC 1321, FIPS 180-4, FIPS 197, ISO 32000-1/-2 §7.6).

pub mod aes;
pub mod asn1;
pub mod md5;
pub mod rc4;
pub mod rsa;
pub mod security;
pub mod sha1;
pub mod sha2;

pub use aes::{aes_cbc_decrypt, aes_cbc_encrypt, aes_ecb_decrypt_block, aes_ecb_encrypt_block, Aes};
pub use md5::{md5, Md5};
pub use rc4::Rc4;
pub use security::{
    authenticate, compute_legacy_entries, compute_v5_entries, decrypt_data, encrypt_data, object_key,
    pad_password, verify_perms, AuthResult, CryptMethod, EncryptDict, LegacyEntries, V5Entries,
};
pub use sha1::{sha1, Sha1};
pub use sha2::{sha256, sha384, sha512, Sha256, Sha384, Sha512};
