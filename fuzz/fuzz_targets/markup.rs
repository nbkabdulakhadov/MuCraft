//! HTML with its styles, SVG, Markdown, XML, plain text.
#![no_main]
mod common;

libfuzzer_sys::fuzz_target!(|data: &[u8]| {
    common::keep(data);
    let Some((what, data)) = common::split(data) else { return };
    common::open(data, ["html", "svg", "md", "txt", "fb2", "csv", "mml", "dxf"][what as usize % 8]);
});
