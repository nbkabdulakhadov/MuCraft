//! Mutation fuzzer: corrupts PDFs (and the XML inside zipped documents) and
//! renders them, reporting panics.
use std::panic;

/// A zip archive with its entries stored, one XML part of it corrupted.
fn corrupt_zip(d: &[u8], rnd: &mut dyn FnMut() -> u64) -> Option<Vec<u8>> {
    let z = mucraft::formats::zip::Zip::open(std::sync::Arc::from(d))?;
    let xml: Vec<usize> = z.entries.iter().enumerate().filter(|(_, e)| e.name.ends_with(".xml") || e.name.ends_with(".rels") || e.name.ends_with("html") || e.name.ends_with(".apxl") || e.name.ends_with(".iwa")).map(|(i, _)| i).collect();
    let pick = *xml.get((rnd() as usize) % xml.len().max(1))?;
    let (mut out, mut dir) = (Vec::new(), Vec::new());
    for (i, e) in z.entries.iter().enumerate() {
        let mut data = z.read(e)?;
        if i == pick {
            for _ in 0..1 + rnd() % 6 {
                if data.len() < 20 {
                    break;
                }
                let p = (rnd() as usize) % data.len();
                // Packed parts still open with a byte of text changed.
                match if e.name.ends_with(".iwa") { 0 } else { rnd() % 6 } {
                    0 => data[p] = rnd() as u8,
                    // Numbers are what layouts choke on.
                    1 => {
                        let q = data[p..].iter().position(|c| c.is_ascii_digit()).map_or(p, |k| p + k);
                        let n = data[q..].iter().take_while(|c| c.is_ascii_digit()).count();
                        let v = [&b"0"[..], b"-1", b"99999999", b"-99999999", b"1", b"2147483647", b"65535", b"0.0001", b"NaN"][(rnd() % 9) as usize];
                        data.splice(q..q + n, v.iter().copied());
                    }
                    2 => {
                        let e = (p + (rnd() % 200) as usize).min(data.len());
                        data.drain(p..e);
                    }
                    3 => {
                        // A piece of it again, somewhere else.
                        let v = data[p..(p + 400).min(data.len())].to_vec();
                        let at = (rnd() as usize) % data.len();
                        data.splice(at..at, v);
                    }
                    4 => data.truncate(p.max(10)),
                    _ => data[p] = b"<>/\"=&"[(rnd() % 6) as usize],
                }
            }
        }
        let n = data.len() as u32;
        let mut head = vec![20u8, 0, 0, 0, 0, 0, 0, 0, 0, 0];
        head.extend([mucraft::filter::checksum::crc32(&data), n, n].iter().flat_map(|v| v.to_le_bytes()));
        head.extend((e.name.len() as u16).to_le_bytes());
        head.extend([0, 0]);
        let at = out.len() as u32;
        out.extend(b"PK\x03\x04");
        out.extend(&head);
        out.extend(e.name.bytes());
        out.extend(&data);
        dir.extend(b"PK\x01\x02\x14\x00");
        dir.extend(&head);
        dir.extend([0u8; 10]);
        dir.extend(at.to_le_bytes());
        dir.extend(e.name.bytes());
    }
    let (at, count) = (out.len() as u32, z.entries.len() as u16);
    out.extend(&dir);
    out.extend(b"PK\x05\x06\0\0\0\0");
    out.extend([count, count].iter().flat_map(|v| v.to_le_bytes()));
    out.extend((dir.len() as u32).to_le_bytes());
    out.extend(at.to_le_bytes());
    out.extend([0, 0]);
    Some(out)
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let iters: usize = args[1].parse().unwrap();
    let files = &args[2..];
    let mut seed = 0x1234_5678_9abc_def0u64;
    let mut rnd = move || { seed ^= seed << 13; seed ^= seed >> 7; seed ^= seed << 17; seed };
    panic::set_hook(Box::new(|_| {}));
    let mut panics = 0;
    for it in 0..iters {
        let f = &files[(rnd() as usize) % files.len()];
        let mut d = std::fs::read(f).unwrap();
        let zipped = if d.starts_with(b"PK") { corrupt_zip(&d, &mut rnd) } else { None };
        let n = if zipped.is_some() { 0 } else { 1 + (rnd() % 8) as usize };
        d = zipped.unwrap_or(d);
        for _ in 0..n {
            if d.len() < 20 { break; }
            let p = (rnd() as usize) % d.len();
            // Binary formats are better off with odd numbers in place.
            if d[..4].iter().any(|b| !(9..127).contains(b)) && rnd() % 8 != 0 {
                let v = [0u32, 1, 0xFF, 0x7FFF, 0x8000, 0xFFFF, 0x7FFF_FFFF, 0x8000_0000, 0xFFFF_FFFF, rnd() as u32][(rnd() % 10) as usize].to_le_bytes();
                let n = [1, 2, 4][(rnd() % 3) as usize].min(d.len() - p);
                d[p..p + n].copy_from_slice(&v[..n]);
                continue;
            }
            match rnd() % 4 {
                0 => d[p] = rnd() as u8,
                1 => { let e = (p + (rnd() % 64) as usize).min(d.len()); d.drain(p..e); }
                2 => { let v = d[p..(p + 16).min(d.len())].to_vec(); d.splice(p..p, v); }
                _ => d.truncate(p.max(10)),
            }
        }
        let ext = f.rsplit('.').next().unwrap_or("").to_string();
        let ext = ext.as_str();
        // What runs out of memory or time is the file left here.
        if let Ok(to) = std::env::var("FUZZ_LAST") {
            std::fs::write(format!("{to}.{ext}"), &d).unwrap();
        }
        let r = panic::catch_unwind(|| {
            if ext != "pdf" {
                let t = std::time::Instant::now();
                if let Ok(doc) = mucraft::AnyDocument::from_bytes(d.clone(), ext) {
                    for i in 0..doc.page_count().min(2) {
                        let _ = doc.render(i, &mucraft::RenderOptions { zoom: 0.3, ..Default::default() });
                        let _ = doc.text(i);
                        let _ = mucraft::output::write_pdf(&doc, &[i], &mut std::io::sink());
                    }
                }
                if t.elapsed().as_secs() > 4 {
                    panic!("slow");
                }
                return;
            }
            if let Ok(doc) = mucraft::Document::from_bytes(d.clone()) {
                let n = doc.page_count().min(3);
                if it % 4 == 0 {
                    let e = if it % 8 == 0 { mucraft::pdf::shrink::Effort::Best } else { mucraft::pdf::shrink::Effort::Quick };
                    let _ = mucraft::pdf::shrink::pages(&doc, None, e).map(|o| mucraft::Document::from_bytes(o.into_vec()).map(|d| d.page_count()));
                    let o = mucraft::pdf::writer::WriteOptions::default();
                    let v = mucraft::pdf::writer::clean(&doc, None, o).unwrap_or_default();
                    let _ = mucraft::pdf::overlay::overlay(&doc, &doc, None, false, o).map(|o| o.into_vec());
                    mucraft::pdf::extract::extract(&doc, None, &|i| drop(i.name()));
                    let _ = mucraft::Document::from_bytes(v).map(|d| d.page_count());
                }
                for i in 0..n {
                    if let Ok(p) = doc.page(i) {
                        let _ = mucraft::render::render_page(&p, &mucraft::RenderOptions { zoom: 0.5, ..Default::default() });
                        let _ = mucraft::text::extract_text(&p);
                    }
                }
            }
        });
        if r.is_err() {
            panics += 1;
            let name = format!("out/crash-{it}.{ext}");
            std::fs::write(&name, &d).unwrap();
            if panics <= 5 { eprintln!("panic on mutation of {f} -> {name}"); }
        }
    }
    println!("{iters} iterations, {panics} panics");
}
