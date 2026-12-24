#![no_main]
mod common;

libfuzzer_sys::fuzz_target!(|data: &[u8]| {
    common::keep(data);
    common::setup();
    // Endless programs are ended after seconds; here, sooner.
    mucraft::formats::ps::MOST_STEPS.store(3_000_000, std::sync::atomic::Ordering::Relaxed);
    let mut d = b"%!PS\n".to_vec();
    d.extend(data);
    if let Ok(doc) = mucraft::formats::ps::open(&d) {
        common::look(&mucraft::AnyDocument::Pdf(doc), data);
    }
});
