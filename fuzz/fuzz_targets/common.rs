//! What the targets share.
#![allow(dead_code)]
use mucraft::{AnyDocument, RenderOptions};

/// Writes an input to the file that `$FUZZ_LAST` names before it is tried:
/// libFuzzer leaves none when a stack overflows.
pub fn keep(data: &[u8]) {
    static LAST: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();
    if let Some(f) = LAST.get_or_init(|| std::env::var("FUZZ_LAST").ok()) {
        let _ = std::fs::write(f, data);
    }
}

/// Draws, reads or converts the first pages of a document: `data` says which,
/// so that each input is quick and always does the same.
pub fn look(doc: &AnyDocument, data: &[u8]) {
    let which = mucraft::filter::checksum::crc32(data) % 3;
    for i in 0..doc.page_count().min(2) {
        match which {
            0 => {
                let (w, h) = doc.page_size(i);
                let zoom = (200.0 / w.max(h).max(1.0)).min(1.0);
                let _ = doc.render(i, &RenderOptions { zoom, ..Default::default() });
            }
            1 => drop(doc.text(i)),
            _ => drop(mucraft::output::write_pdf(doc, &[i], &mut std::io::sink())),
        }
    }
}

/// On one thread: libFuzzer follows no others. Limits of time are those of
/// a program that is not watched, which is some 20 times as fast.
pub fn setup() {
    mucraft::codec::set_threads(1);
    mucraft::codec::jbig2::LEAST_TIME.store(30_000_000, std::sync::atomic::Ordering::Relaxed);
}

pub fn open(data: &[u8], ext: &str) {
    setup();
    if let Ok(doc) = AnyDocument::from_bytes(data.to_vec(), ext) {
        look(&doc, data);
    }
}

/// The first byte says which of several things the rest goes to.
pub fn split(data: &[u8]) -> Option<(u8, &[u8])> {
    data.split_first().map(|(a, b)| (*a, b))
}
