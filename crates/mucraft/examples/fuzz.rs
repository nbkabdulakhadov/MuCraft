//! Mutation fuzzer: corrupts PDFs and renders them, reporting panics.
use std::panic;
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
        let n = 1 + (rnd() % 8) as usize;
        for _ in 0..n {
            if d.len() < 20 { break; }
            let p = (rnd() as usize) % d.len();
            match rnd() % 4 {
                0 => d[p] = rnd() as u8,
                1 => { let e = (p + (rnd() % 64) as usize).min(d.len()); d.drain(p..e); }
                2 => { let v = d[p..(p + 16).min(d.len())].to_vec(); d.splice(p..p, v); }
                _ => d.truncate(p.max(10)),
            }
        }
        let ext = f.rsplit('.').next().unwrap_or("").to_string();
        let r = panic::catch_unwind(|| {
            if ext != "pdf" {
                if let Ok(doc) = mucraft::AnyDocument::from_bytes(d.clone(), &ext) {
                    for i in 0..doc.page_count().min(2) {
                        let _ = doc.render(i, &mucraft::RenderOptions { zoom: 0.3, ..Default::default() });
                        let _ = doc.text(i);
                    }
                }
                return;
            }
            if let Ok(doc) = mucraft::Document::from_bytes(d.clone()) {
                let n = doc.page_count().min(3);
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
            let name = format!("out/crash-{it}.pdf");
            std::fs::write(&name, &d).unwrap();
            if panics <= 5 { eprintln!("panic on mutation of {f} -> {name}"); }
        }
    }
    println!("{iters} iterations, {panics} panics");
}
