//! Cross-reference tables, their repair, and pages of PDF files.
#![no_main]
mod common;

libfuzzer_sys::fuzz_target!(|data: &[u8]| {
    common::keep(data);
    common::open(data, "pdf");
});
