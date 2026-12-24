//! Certificates, signatures and key files.
#![no_main]
mod common;
use mucraft::crypt::{cms, keys, x509};

libfuzzer_sys::fuzz_target!(|data: &[u8]| {
    common::keep(data);
    let Some((what, data)) = common::split(data) else { return };
    match what % 4 {
        0 => drop(x509::load_certificates(data)),
        1 => drop(cms::verify(data, cms::Content::Detached(&[b"x"]))),
        2 => drop(keys::load_private_key(data, Some("a"))),
        _ => drop(keys::load_pkcs12(data, "a")),
    }
});
