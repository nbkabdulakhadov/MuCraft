//! What is done to PDF files besides drawing them.
#![no_main]
mod common;
use mucraft::pdf::writer::{self, SaveMode, WriteOptions};
use mucraft::pdf::{extract, forms, javascript, overlay, pages, redact, show, shrink, signature};
use mucraft::Document;

libfuzzer_sys::fuzz_target!(|data: &[u8]| {
    common::keep(data);
    let Some((what, data)) = common::split(data) else { return };
    common::setup();
    let Ok(doc) = Document::from_bytes(data.to_vec()) else { return };
    let o = WriteOptions::default();
    let written = match what % 11 {
        0 => writer::clean(&doc, None, o).ok(),
        1 => shrink::pages(&doc, None, shrink::Effort::Quick).ok().map(|o| o.into_vec()),
        2 => overlay::overlay(&doc, &doc, None, false, o).ok().map(|o| o.into_vec()),
        3 => {
            let v: Vec<(String, String)> = forms::fields(&doc).into_iter().map(|f| (f.name, "1".to_string())).collect();
            forms::fill(&doc, &v, SaveMode::Incremental).ok()
        }
        4 => {
            extract::extract(&doc, None, &|i| drop(i.name()));
            None
        }
        5 => {
            signature::verify_all(&doc);
            None
        }
        6 => {
            let mut areas = redact::redaction_areas(&doc);
            areas.extend(redact::search_areas(&doc, "a", true));
            redact::redact(&doc, &areas, &redact::RedactOptions::default()).ok()
        }
        7 => {
            let _ = javascript::run_document_scripts(&doc);
            None
        }
        8 => {
            let mut leaves = pages::poster(&doc, &[0], 2, 2, 5.0).unwrap_or_default();
            leaves.extend((0..doc.page_count().min(4)).rev().map(pages::Leaf::copy));
            leaves.push(pages::Leaf::blank(10.0, 10.0));
            pages::arrange(&doc, &leaves, o).ok().map(|o| o.into_vec())
        }
        9 => {
            let _ = (show::table(&doc), show::lines(&doc), show::outline(&doc), show::find(&doc, "pages/1/Resources").map(|o| show::pretty(&o)));
            None
        }
        _ => writer::merge(&[(Document::from_bytes(data.to_vec()).unwrap(), vec![0]), (doc, vec![0])], WriteOptions::default()).ok(),
    };
    // Files that are written are to open.
    if let Some(Ok(d)) = written.map(Document::from_bytes) {
        for i in 0..d.page_count().min(1) {
            let _ = d.page(i);
        }
    }
});
