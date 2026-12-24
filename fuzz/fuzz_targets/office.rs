//! Binary documents, and others that are one file: the kind is told from
//! what is in them.
#![no_main]
mod common;

libfuzzer_sys::fuzz_target!(|data: &[u8]| {
    common::keep(data);
    if !data.starts_with(b"PK") {
        common::open(data, "");
    }
});
