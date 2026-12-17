//! Documents of every kind, as they were drawn when they were last looked at.
//!
//! The documents are those of `tools/corpus/formats.txt`: without
//! `tools/corpus.py fetch formats` there is nothing to test. What is expected
//! of them is in `golden.txt`: a line `= PAGES TEXT NAME` for a document (the
//! sum of its text without spaces), then for its first pages `WIDTH HEIGHT
//! PICTURE`, the picture as 16 by 20 cells with 64 shades. That finds what
//! moved or is gone, but not that a font has another hinting.
//!
//! Each is also converted to PDF, which must look and read the same.
//!
//! `GOLDEN=write cargo test --release --test golden` takes what is drawn now
//! as right. `GOLDEN=NAME` tests only the documents with that in their names
//! and leaves their pages and texts in `out/golden`.

use mucraft::{AnyDocument, Pixmap, RenderOptions};
use std::collections::BTreeMap;
use std::fmt::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;

const CELLS: (usize, usize) = (16, 20);
const PAGES: usize = 3;
const SHADES: &[u8; 64] = b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz-+";
/// How far the cells of a picture may be off: on average, and any of them.
const OFF: (f32, i32) = (0.8, 14);

#[derive(Default, Clone, PartialEq)]
struct Seen {
    pages: usize,
    text: String,
    pictures: Vec<(i32, i32, String)>,
}

/// The mean shade of each cell; colours count by how light they look.
fn cells(p: &Pixmap) -> String {
    let (w, h, rgb) = (p.w as usize, p.h as usize, p.to_rgb());
    let mut out = String::new();
    for cy in 0..CELLS.1 {
        for cx in 0..CELLS.0 {
            let (x0, y0) = (cx * w / CELLS.0, cy * h / CELLS.1);
            let (x1, y1) = (((cx + 1) * w).div_ceil(CELLS.0), ((cy + 1) * h).div_ceil(CELLS.1));
            let mut sum = 0u64;
            for y in y0..y1 {
                sum += rgb[(y * w + x0) * 3..(y * w + x1) * 3].chunks_exact(3).map(|c| c[0] as u64 * 3 + c[1] as u64 * 5 + c[2] as u64 * 2).sum::<u64>();
            }
            let n = ((x1 - x0) * (y1 - y0)) as u64 * 10;
            out.push(SHADES[(sum * 64 / (n.max(1) * 256)) as usize] as char);
        }
    }
    out
}

fn off(a: &str, b: &str) -> (f32, i32) {
    let shade = |c: u8| SHADES.iter().position(|s| *s == c).unwrap_or(0) as i32;
    let d: Vec<i32> = a.bytes().zip(b.bytes()).map(|(a, b)| (shade(a) - shade(b)).abs()).collect();
    (d.iter().sum::<i32>() as f32 / d.len().max(1) as f32, d.iter().copied().max().unwrap_or(0))
}

/// FNV-1a of the characters that show.
fn sum(text: &str) -> String {
    let h = text.chars().filter(|c| !c.is_whitespace()).flat_map(|c| (c as u32).to_le_bytes()).fold(0xcbf2_9ce4_8422_2325u64, |h, b| (h ^ b as u64).wrapping_mul(0x100_0000_01b3));
    format!("{h:016x}")
}

fn look(doc: &AnyDocument, leave: Option<&Path>) -> (Seen, String) {
    let n = doc.page_count();
    let mut s = Seen { pages: n, ..Default::default() };
    for i in 0..n.min(PAGES) {
        let (w, h) = doc.page_size(i);
        // Pictures of a few pixels, too, are to fill the cells.
        let zoom = (200.0 / w.max(h).max(1.0)).max(1.0);
        let p = doc.render(i, &RenderOptions { zoom, ..Default::default() }).unwrap_or_else(|_| Pixmap::filled(mucraft::IRect::new(0, 0, 1, 1), 3, false, 0));
        if let Some(to) = leave {
            let png = mucraft::codec::png::encode_png(p.w as u32, p.h as u32, 3, &p.to_rgb(), 3);
            std::fs::write(format!("{}-{}.png", to.display(), i + 1), png).unwrap();
        }
        s.pictures.push((p.w, p.h, cells(&p)));
    }
    let text: String = (0..n).map(|i| doc.text(i) + "\n").collect();
    s.text = sum(&text);
    if let Some(to) = leave {
        std::fs::write(format!("{}.txt", to.display()), &text).unwrap();
    }
    (s, text)
}

/// What is wrong with `now`, as against `then`.
fn compare(now: &Seen, then: &Seen) -> Vec<String> {
    let mut bad = Vec::new();
    if now.pages != then.pages {
        bad.push(format!("{} pages instead of {}", now.pages, then.pages));
    }
    if now.text != then.text {
        bad.push("another text".into());
    }
    for (i, (a, b)) in now.pictures.iter().zip(&then.pictures).enumerate() {
        let d = off(&a.2, &b.2);
        if (a.0 - b.0).abs() > 1 || (a.1 - b.1).abs() > 1 {
            bad.push(format!("page {} of {}x{} instead of {}x{}", i + 1, a.0, a.1, b.0, b.1));
        } else if d.0 > OFF.0 || d.1 > OFF.1 {
            bad.push(format!("page {} looks different ({:.1} on average, {} at most)", i + 1, d.0, d.1));
        }
    }
    bad
}

fn read(list: &str) -> BTreeMap<String, Seen> {
    let mut out: BTreeMap<String, Seen> = BTreeMap::new();
    let mut last = String::new();
    for line in list.lines().filter(|l| !l.starts_with('#')) {
        let mut f = line.splitn(4, ' ');
        let mut next = || f.next().unwrap_or("");
        match next() {
            "=" => {
                let (pages, text) = (next().parse().unwrap(), next().to_string());
                last = next().to_string();
                out.insert(last.clone(), Seen { pages, text, pictures: Vec::new() });
            }
            w => {
                let p = (w.parse().unwrap(), next().parse().unwrap(), next().to_string());
                out.get_mut(&last).unwrap().pictures.push(p);
            }
        }
    }
    out
}

#[test]
fn documents_look_as_before() {
    let here = Path::new(env!("CARGO_MANIFEST_DIR"));
    let corpus = std::env::var_os("MUCRAFT_CORPUS").map(PathBuf::from);
    let dir = corpus.clone().unwrap_or_else(|| here.join("../../out/corpus")).join("formats");
    if corpus.is_none() && !dir.is_dir() {
        println!("no documents: tools/corpus.py fetch formats gets them");
        return;
    }
    std::env::set_var("SOURCE_DATE_EPOCH", "1000000000");
    let mode = std::env::var("GOLDEN").unwrap_or_default();
    let (write, only) = (mode == "write", Some(mode.as_str()).filter(|m| !m.is_empty() && *m != "write"));
    let mut files: Vec<PathBuf> = std::fs::read_dir(&dir).expect("the folder of documents").map(|e| e.unwrap().path()).collect();
    files.retain(|f| only.is_none_or(|o| f.to_string_lossy().contains(o)));
    files.sort();
    let leave = here.join("../../out/golden");
    if only.is_some() {
        std::fs::create_dir_all(&leave).unwrap();
    }
    let expected = std::fs::read_to_string(here.join("tests/golden.txt")).unwrap_or_default();
    let then = read(&expected);
    let (next, results) = (AtomicUsize::new(0), Mutex::new(BTreeMap::new()));
    let work = || {
        while let Some(f) = files.get(next.fetch_add(1, Ordering::Relaxed)) {
            let name = f.file_name().unwrap().to_string_lossy().to_string();
            let to = only.map(|_| leave.join(&name));
            let mut bad = Vec::new();
            let mut now = Seen::default();
            match AnyDocument::open(f) {
                Err(e) => bad.push(format!("does not open: {e}")),
                Ok(doc) => {
                    let (seen, text) = look(&doc, to.as_deref());
                    let mut pdf = Vec::new();
                    let pages: Vec<usize> = (0..doc.page_count()).collect();
                    match mucraft::output::write_pdf(&doc, &pages, &mut pdf).and_then(|_| AnyDocument::from_bytes(pdf, "pdf")) {
                        Err(e) => bad.push(format!("no PDF: {e}")),
                        Ok(p) => {
                            let to = to.map(|t| t.with_extension("pdf"));
                            let (there, read) = look(&p, to.as_deref());
                            let differs = compare(&there, &Seen { text: there.text.clone(), ..seen.clone() });
                            bad.extend(differs.into_iter().map(|b| format!("as PDF: {b}")));
                            let (a, b) = (text.chars().filter(|c| c.is_alphanumeric()).count(), read.chars().filter(|c| c.is_alphanumeric()).count());
                            if a.abs_diff(b) > a / 50 + 2 {
                                bad.push(format!("as PDF: {b} letters and digits instead of {a}"));
                            }
                        }
                    }
                    now = seen;
                    match then.get(&name) {
                        _ if write => {}
                        None => bad.push("not in golden.txt".into()),
                        Some(t) => bad.extend(compare(&now, t)),
                    }
                }
            }
            results.lock().unwrap().insert(name, (now, bad));
        }
    };
    std::thread::scope(|s| {
        for _ in 0..std::thread::available_parallelism().map_or(2, |n| n.get()).min(16) {
            s.spawn(work);
        }
    });
    let results = results.into_inner().unwrap();
    if write {
        let mut out = String::from("# Written by crates/mucraft/tests/golden.rs, which says what this is.\n");
        for (name, (s, _)) in &results {
            let _ = writeln!(out, "= {} {} {name}", s.pages, s.text);
            for (w, h, p) in &s.pictures {
                let _ = writeln!(out, "{w} {h} {p}");
            }
        }
        std::fs::write(here.join("tests/golden.txt"), out).unwrap();
    }
    let mut bad = 0;
    for (name, (_, b)) in results.iter().filter(|r| !r.1 .1.is_empty()) {
        bad += 1;
        println!("{name}: {}", b.join("; "));
    }
    if only.is_none() && !write {
        for name in then.keys().filter(|n| !results.contains_key(*n)) {
            bad += 1;
            println!("{name}: not there");
        }
    }
    println!("{} documents, {bad} with differences", results.len());
    assert!(bad == 0, "{bad} of {} documents are not as they were", results.len());
}
