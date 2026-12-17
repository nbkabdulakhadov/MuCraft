#![no_main]
mod common;

libfuzzer_sys::fuzz_target!(|data: &[u8]| {
    mucraft::codec::set_threads(1);
    let mut d = b"%!PS\n".to_vec();
    d.extend(data);
    if let Ok(doc) = mucraft::formats::ps::open(&d) {
        common::look(&mucraft::AnyDocument::Pdf(doc));
    }
});
