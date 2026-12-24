//! Documents that are zip archives. What is fuzzed is not the archive but
//! its parts, as "PART name" lines each with the contents below; the archive
//! is made from them.
#![no_main]
mod common;

libfuzzer_sys::fuzz_target!(|data: &[u8]| {
    common::keep(data);
    let mark = b"\n\0PART ";
    let mut parts: Vec<(String, &[u8])> = Vec::new();
    let mut at = 0;
    while let Some(p) = mucraft::pdf::lexer::find_bytes(data, mark, at) {
        let from = p + mark.len();
        let end = mucraft::pdf::lexer::find_bytes(data, mark, from).unwrap_or(data.len());
        let line = data[from..end].iter().position(|c| *c == b'\n').map_or(end, |n| from + n);
        parts.push((String::from_utf8_lossy(&data[from..line]).into_owned(), &data[(line + 1).min(end)..end]));
        at = end;
    }
    if parts.is_empty() {
        return;
    }
    let (mut out, mut dir) = (Vec::new(), Vec::new());
    for (name, data) in &parts {
        let n = (data.len() as u32).to_le_bytes();
        let mut head = vec![20u8, 0, 0, 0, 0, 0, 0, 0, 0, 0];
        head.extend(mucraft::filter::checksum::crc32(data).to_le_bytes());
        head.extend(n);
        head.extend(n);
        head.extend((name.len() as u16).to_le_bytes());
        head.extend([0, 0]);
        let at = out.len() as u32;
        out.extend(b"PK\x03\x04");
        out.extend(&head);
        out.extend(name.bytes());
        out.extend(*data);
        dir.extend(b"PK\x01\x02\x14\x00");
        dir.extend(&head);
        dir.extend([0u8; 10]);
        dir.extend(at.to_le_bytes());
        dir.extend(name.bytes());
    }
    let at = out.len() as u32;
    let count = (parts.len() as u16).to_le_bytes();
    out.extend(&dir);
    out.extend(b"PK\x05\x06\0\0\0\0");
    out.extend(count);
    out.extend(count);
    out.extend((dir.len() as u32).to_le_bytes());
    out.extend(at.to_le_bytes());
    out.extend([0, 0]);
    common::open(&out, "");
});
