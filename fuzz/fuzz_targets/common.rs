//! What the targets share.
#![allow(dead_code)]
use mucraft::{AnyDocument, RenderOptions};

/// Draws, reads and converts the first pages of a document.
pub fn look(doc: &AnyDocument) {
    for i in 0..doc.page_count().min(2) {
        let (w, h) = doc.page_size(i);
        let zoom = (300.0 / w.max(h).max(1.0)).min(1.0);
        let _ = doc.render(i, &RenderOptions { zoom, ..Default::default() });
        let _ = doc.text(i);
        let _ = mucraft::output::write_pdf(doc, &[i], &mut std::io::sink());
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
        look(&doc);
    }
}

/// The first byte says which of several things the rest goes to.
pub fn split(data: &[u8]) -> Option<(u8, &[u8])> {
    data.split_first().map(|(a, b)| (*a, b))
}
