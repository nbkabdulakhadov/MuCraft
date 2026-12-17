//! `mucraft` command line tool.
//!
//! ```text
//! mucraft info  FILE [-p PASSWORD]
//! mucraft draw  [-r DPI] [-o OUT] [-F png|ppm|pam|txt|pdf] [-A] [--[no-]overprint] [-T THREADS] [-p PASSWORD] FILE [PAGES]
//! mucraft text  [-p PASSWORD] FILE [PAGES]
//! mucraft extract [-o DIR] FILE [PAGES]
//! mucraft overlay -o OUT.pdf [-u] [-z] FILE STAMP.pdf [PAGES]
//! mucraft bench [-r DPI] [-n ROUNDS] [-T THREADS] FILE [PAGES]
//! ```
//! PAGES: comma separated list of numbers or ranges ("1,3-5,N" where N = last).

use mucraft::codec::png::encode_png;
use mucraft::{Document, Pixmap, RenderOptions};
use std::borrow::Cow;
use std::io::{Read, Write};
use std::process::exit;
use std::time::Instant;

mod alloc;

#[global_allocator]
static ALLOC: alloc::Alloc = alloc::Alloc;

fn usage() -> ! {
    eprintln!(
        "MuCraft {} — fast MIT-licensed PDF/XPS/EPUB/SVG/CBZ toolkit\n\n\
usage:\n  mucraft info  FILE [-p PASSWORD]\n  mucraft draw  [-r DPI] [-o OUT] [-F png|ppm|pam|txt|pdf] [-A] [--[no-]overprint] [-T THREADS] [-p PASSWORD] FILE [PAGES]\n  \
mucraft convert [-o OUT.pdf] [-T THREADS] [-p PASSWORD] FILE [PAGES]   (a document of any kind as a PDF file)\n  mucraft text  [-p PASSWORD] FILE [PAGES]\n  mucraft extract [-o DIR] FILE [PAGES]   (images and fonts)\n  mucraft overlay -o OUT.pdf [-u] [-z] FILE STAMP.pdf [PAGES]   (STAMP over the pages; -u: under them)\n  mucraft bench [-r DPI] [-n ROUNDS] [-T THREADS] FILE [PAGES]\n  \
mucraft clean [-s] [-O] [-d] [-z] [-L] [-p PASSWORD] IN OUT [PAGES]   (rewrite: -s the smallest file, -O small and quick, -d decompress, -z compress,\n                -L linearize; drops encryption)\n  \
mucraft merge [-z] [-O] [-L] -o OUT IN1 [PAGES] IN2 [PAGES] ...\n  mucraft form  FILE                 (list form fields)\n  \
mucraft fill  [-g [-z]] [-p PASSWORD] IN OUT NAME=VALUE ...  (incremental update; -g rewrites the file)\n  mucraft verify [-t CA.pem]... [-T] [-o] FILE   (signatures, time stamps, trust, revocation; -T: no system CAs, -o: online revocation)\n  \
mucraft sign  -c CERT.p12|CERT.pem [-k KEY.pem] [-P PASS] [-f FIELD | -g PAGE:x0,y0,x1,y1]\n                [-r REASON] [-l LOCATION] [-C CONTACT] [-H sha256|sha384|sha512] [--pss]\n                [--tsa URL] [--certify 1|2|3] [--ltv] IN OUT\n  mucraft timestamp --tsa URL [--ltv] IN OUT   (document time stamp)\n  mucraft ltv   IN OUT               (add certificates and OCSP/CRL data for all signatures)\n  mucraft js    [-r [-o OUT [-g]]] FILE (list JavaScript; -r runs document scripts, -o saves their changes)\n  \
mucraft redact [-s TEXT]... [-S TEXT]... [-a PAGE:x0,y0,x1,y1]... [-i keep|remove|pixels] [-l keep|covered|touched]\n                [-k] [-n] [-t OVERLAY] [-m] [-z] [-p PASSWORD] IN OUT\n                (applies Redact annotations and the given areas: -s/-S text, case-insensitive with -S;\n                 -k keeps text, -n draws no boxes, -m only marks the areas with Redact annotations)\n\n\
OUT may contain %d for the page number (default: out%d.png).\n\
PAGES: e.g. 1,3-5,N (N = last page). -A disables annotations.\n\
THREADS: all cores by default.",
        env!("CARGO_PKG_VERSION")
    );
    exit(2)
}

struct Args {
    file: String,
    pages: Option<String>,
    dpi: f32,
    out: Option<String>,
    format: Option<String>,
    password: Option<String>,
    threads: usize,
    rounds: usize,
    annots: bool,
    alpha: bool,
}

fn parse_args(v: &[String]) -> Args {
    let mut a = Args {
        file: String::new(),
        pages: None,
        dpi: 72.0,
        out: None,
        format: None,
        password: None,
        threads: 0,
        rounds: 1,
        annots: true,
        alpha: false,
    };
    let mut pos = Vec::new();
    let mut i = 0;
    while i < v.len() {
        let s = v[i].as_str();
        let mut val = || {
            i += 1;
            v.get(i).cloned().unwrap_or_else(|| usage())
        };
        match s {
            "-r" => a.dpi = val().parse().unwrap_or_else(|_| usage()),
            "-o" => a.out = Some(val()),
            "-F" => a.format = Some(val()),
            "-p" => a.password = Some(val()),
            "-T" => a.threads = val().parse().unwrap_or_else(|_| usage()),
            "-n" => a.rounds = val().parse().unwrap_or_else(|_| usage()),
            "-A" => a.annots = false,
            "-a" => a.alpha = true,
            "--overprint" | "--no-overprint" => {}
            "-h" | "--help" => usage(),
            _ => pos.push(s.to_string()),
        }
        i += 1;
    }
    if pos.is_empty() {
        usage();
    }
    a.file = pos[0].clone();
    if a.threads > 0 {
        mucraft::codec::set_threads(a.threads);
    }
    a.pages = pos.get(1).cloned();
    a
}

fn parse_pages(spec: Option<&str>, count: usize) -> Vec<usize> {
    let Some(spec) = spec else { return (0..count).collect() };
    let num = |s: &str| -> usize {
        if s == "N" {
            count
        } else {
            s.trim().parse::<usize>().unwrap_or(1)
        }
    };
    let mut out = Vec::new();
    for part in spec.split(',') {
        if part.is_empty() {
            continue;
        }
        let (a, b) = match part.split_once('-') {
            Some((x, y)) => (num(x), num(y)),
            None => (num(part), num(part)),
        };
        let (a, b) = (a.clamp(1, count.max(1)), b.clamp(1, count.max(1)));
        if a <= b {
            out.extend(a - 1..b);
        } else {
            out.extend((b - 1..a).rev());
        }
    }
    out.retain(|&p| p < count);
    out
}

/// Opens a document and all that is in it.
fn open(a: &Args) -> Document {
    open_with(a, Document::needs_password)
}

/// Opens a document to look at its pages.
fn open_pages(a: &Args) -> Document {
    open_with(a, |d| d.pages_need_password())
}

fn open_with(a: &Args, locked: fn(&Document) -> bool) -> Document {
    let doc = match Document::open(&a.file) {
        Ok(d) => d,
        Err(e) => {
            eprintln!("error: cannot open {}: {e}", a.file);
            exit(1)
        }
    };
    if locked(&doc) {
        let pw = a.password.clone().unwrap_or_default();
        if !doc.authenticate(&pw) {
            eprintln!("error: document is encrypted; wrong or missing password (-p)");
            exit(1)
        }
    }
    doc
}

/// Opens non-PDF documents (images, CBZ, SVG, XPS, EPUB); None for PDF.
fn open_other(file: &str) -> Option<mucraft::AnyDocument> {
    let mut head = Vec::new();
    std::fs::File::open(file).ok()?.take(1024).read_to_end(&mut head).ok()?;
    if head.windows(5).any(|w| w == b"%PDF-") {
        return None;
    }
    match mucraft::AnyDocument::open(file) {
        Ok(d) => Some(d),
        Err(e) => {
            eprintln!("error: cannot open {file}: {e}");
            exit(1)
        }
    }
}

fn other_info(file: &str, d: &mucraft::AnyDocument) {
    println!("{file}:");
    println!("Format: {}", d.format());
    println!("Pages: {}", d.page_count());
    for i in 0..d.page_count().min(10) {
        let (w, h) = d.page_size(i);
        println!("  page {}: {:.2} x {:.2} pt", i + 1, w, h);
    }
}

fn other_draw(a: &Args, d: &mucraft::AnyDocument, fmt: &str) {
    let pages = parse_pages(a.pages.as_deref(), d.page_count());
    if fmt == "txt" || fmt == "text" {
        write_texts(&pages, a, &|p| Some(d.text(p)));
        return;
    }
    let pattern = a.out.clone().unwrap_or_else(|| format!("out%d.{fmt}"));
    let opts = RenderOptions { zoom: a.dpi / 72.0, alpha: a.alpha, ..Default::default() };
    let t = Instant::now();
    render_pages(&pages, a.threads, &|p, buf| d.render_in(p, &opts, buf), &|p, pix| {
        let name = out_name(&pattern, p + 1, pages.len() > 1);
        if let Err(e) = write_pixmap(&name, fmt, pix) {
            eprintln!("error: writing {name}: {e}");
        }
    });
    eprintln!("rendered {} page(s) in {:.1} ms", pages.len(), t.elapsed().as_secs_f64() * 1000.0);
}

fn cmd_info(a: &Args) {
    if let Some(d) = open_other(&a.file) {
        return other_info(&a.file, &d);
    }
    let doc = open_pages(a);
    let (maj, min) = doc.version();
    println!("{}:", a.file);
    println!("PDF-{maj}.{min}");
    for k in ["Title", "Author", "Subject", "Keywords", "Creator", "Producer", "CreationDate", "ModDate"] {
        if let Some(v) = doc.info_string(k) {
            println!("{k}: {v}");
        }
    }
    println!("Encrypted: {}", if doc.is_encrypted() { "yes" } else { "no" });
    if doc.was_repaired() {
        println!("Repaired: yes (broken xref)");
    }
    println!("Objects: {}", doc.object_count());
    let n = doc.page_count();
    println!("Pages: {n}");
    let mut sizes: Vec<(String, Vec<usize>)> = Vec::new();
    for i in 0..n {
        if let Ok(p) = doc.page(i) {
            let (w, h) = p.size();
            let key = format!("{:.2} x {:.2} pt{}", w, h, if p.rotation() != 0 { format!(" (rotate {})", p.rotation()) } else { String::new() });
            match sizes.iter_mut().find(|s| s.0 == key) {
                Some(s) => s.1.push(i + 1),
                None => sizes.push((key, vec![i + 1])),
            }
        }
    }
    for (k, pages) in sizes.iter().take(20) {
        let list: Vec<String> = pages.iter().take(10).map(|p| p.to_string()).collect();
        println!("  {k}: pages {}{}", list.join(","), if pages.len() > 10 { ",…" } else { "" });
    }
}

/// The pixels as RGB, borrowed when they are stored that way.
fn rgb(pix: &Pixmap) -> Cow<'_, [u8]> {
    if pix.n == 3 {
        Cow::Borrowed(&pix.data)
    } else {
        Cow::Owned(pix.to_rgb())
    }
}

fn write_pixmap(path: &str, fmt: &str, pix: &Pixmap) -> std::io::Result<()> {
    let raw = |header: String, data: &[u8]| {
        let mut f = std::fs::File::create(path)?;
        f.write_all(header.as_bytes())?;
        f.write_all(data)
    };
    match fmt {
        "ppm" => raw(format!("P6\n{} {}\n255\n", pix.w, pix.h), &rgb(pix)),
        "pam" => raw(format!("P7\nWIDTH {}\nHEIGHT {}\nDEPTH 4\nMAXVAL 255\nTUPLTYPE RGB_ALPHA\nENDHDR\n", pix.w, pix.h), &pix.to_rgba()),
        _ => {
            let png = if pix.alpha {
                encode_png(pix.w as u32, pix.h as u32, 4, &pix.to_rgba(), 3)
            } else {
                encode_png(pix.w as u32, pix.h as u32, 3, &rgb(pix), 3)
            };
            std::fs::write(path, png)
        }
    }
}

fn out_name(pattern: &str, page: usize, multi: bool) -> String {
    if pattern.contains("%d") {
        pattern.replace("%d", &page.to_string())
    } else if multi {
        match pattern.rsplit_once('.') {
            Some((a, b)) => format!("{a}{page}.{b}"),
            None => format!("{pattern}{page}"),
        }
    } else {
        pattern.to_string()
    }
}

/// Renders pages on `threads` threads (0: all cores). `render` draws a page
/// into the memory of one rendered earlier.
fn render_pages(pages: &[usize], threads: usize, render: &(dyn Fn(usize, Vec<u8>) -> mucraft::Result<Pixmap> + Sync), f: &(dyn Fn(usize, &Pixmap) + Sync)) {
    let total = if threads > 0 { threads } else { std::thread::available_parallelism().map_or(1, |n| n.get()) };
    let workers = total.min(pages.len().max(1));
    // What is left over speeds up the single pages.
    mucraft::codec::set_threads(total.div_ceil(workers));
    let next = std::sync::atomic::AtomicUsize::new(0);
    let work = || {
        let mut buf = Vec::new();
        while let Some(&p) = pages.get(next.fetch_add(1, std::sync::atomic::Ordering::Relaxed)) {
            match render(p, std::mem::take(&mut buf)) {
                Ok(pix) => {
                    f(p, &pix);
                    buf = pix.data;
                }
                Err(e) => eprintln!("warning: page {}: {e}", p + 1),
            }
        }
    };
    std::thread::scope(|s| {
        for _ in 1..workers {
            s.spawn(work);
        }
        work();
    });
}

/// Says what of a document could not be read.
fn tell(doc: &Document) {
    for w in doc.warnings() {
        eprintln!("warning: {w}");
    }
}

/// Writes the text of pages, each followed by a form feed, to the output
/// file or the standard output. Pages are read on all cores.
fn write_texts(pages: &[usize], a: &Args, text: &(dyn Fn(usize) -> Option<String> + Sync)) {
    let total = if a.threads > 0 { a.threads } else { std::thread::available_parallelism().map_or(1, |n| n.get()) };
    let workers = total.min(pages.len().div_ceil(2).max(1));
    // A few pages at a time, so that threads seldom meet.
    let step = (pages.len() / (workers * 16)).clamp(1, 32);
    let parts: Vec<std::sync::OnceLock<String>> = pages.chunks(step).map(|_| Default::default()).collect();
    let next = std::sync::atomic::AtomicUsize::new(0);
    let work = || loop {
        let i = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let Some(cell) = parts.get(i) else { break };
        let mut out = String::new();
        for &p in pages[i * step..].iter().take(step) {
            if let Some(t) = text(p) {
                out.push_str(&t);
                out.push('\u{c}');
            }
        }
        let _ = cell.set(out);
    };
    std::thread::scope(|s| {
        for _ in 1..workers {
            s.spawn(work);
        }
        work();
    });
    let parts: Vec<&[u8]> = parts.iter().filter_map(|p| p.get()).map(|p| p.as_bytes()).collect();
    let r = match a.out.as_ref().filter(|o| *o != "-") {
        Some(o) => mucraft::util::file::write(std::path::Path::new(o), &parts),
        None => {
            let mut o = std::io::stdout().lock();
            parts.iter().try_for_each(|p| o.write_all(p)).and_then(|_| o.flush())
        }
    };
    if let Err(e) = r {
        eprintln!("error: writing the text: {e}");
        exit(1)
    }
}

/// Writes a document of any kind as a PDF file.
fn cmd_convert(a: &Args) {
    let doc = open_other(&a.file).unwrap_or_else(|| mucraft::AnyDocument::Pdf(open(a)));
    let pages = parse_pages(a.pages.as_deref(), doc.page_count());
    let name = a.out.clone().unwrap_or_else(|| format!("{}.pdf", a.file.rsplit_once('.').filter(|(_, e)| !e.contains('/')).map_or(a.file.as_str(), |(b, _)| b)));
    if std::fs::canonicalize(&name).is_ok_and(|o| std::fs::canonicalize(&a.file).is_ok_and(|i| i == o)) {
        eprintln!("error: {name} is the file to convert; name another one with -o");
        exit(1)
    }
    let t = Instant::now();
    let r = std::fs::File::create(&name).map_err(mucraft::Error::from).and_then(|f| {
        let mut f = std::io::BufWriter::with_capacity(1 << 18, f);
        mucraft::output::write_pdf(&doc, &pages, &mut f)?;
        Ok(f.flush()?)
    });
    if let Err(e) = r {
        eprintln!("error: writing {name}: {e}");
        let _ = std::fs::remove_file(&name);
        exit(1)
    }
    eprintln!("{name}: {} page(s) in {:.1} ms", pages.len(), t.elapsed().as_secs_f64() * 1000.0);
}

fn cmd_draw(a: &Args) {
    let fmt = a.format.clone().unwrap_or_else(|| a.out.as_deref().and_then(|o| o.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase())).unwrap_or_else(|| "png".into()));
    match fmt.as_str() {
        "pdf" => return cmd_convert(a),
        "png" | "ppm" | "pam" | "txt" | "text" => {}
        _ => {
            eprintln!("error: unknown output format '{fmt}' (png, ppm, pam, txt or pdf)");
            exit(1)
        }
    }
    if let Some(d) = open_other(&a.file) {
        return other_draw(a, &d, &fmt);
    }
    let doc = open_pages(a);
    let pages = parse_pages(a.pages.as_deref(), doc.page_count());
    if fmt == "txt" || fmt == "text" {
        write_texts(&pages, a, &|p| doc.page(p).ok().map(|p| mucraft::text::extract_text(&p)));
        tell(&doc);
        // Giving back the memory of a large document takes longer than leaving.
        exit(0)
    }
    let pattern = a.out.clone().unwrap_or_else(|| format!("out%d.{fmt}"));
    let overprint = if std::env::args().any(|x| x == "--overprint") {
        Some(true)
    } else if std::env::args().any(|x| x == "--no-overprint") {
        Some(false)
    } else {
        None
    };
    let opts = RenderOptions { zoom: a.dpi / 72.0, annotations: a.annots, alpha: a.alpha, overprint, ..Default::default() };
    let multi = pages.len() > 1;
    let t = Instant::now();
    render_pages(&pages, a.threads, &|p, buf| mucraft::render::render_page_in(&doc.page(p)?, &opts, buf), &|p, pix| {
        let name = out_name(&pattern, p + 1, multi);
        if let Err(e) = write_pixmap(&name, &fmt, pix) {
            eprintln!("error: writing {name}: {e}");
        }
    });
    tell(&doc);
    eprintln!("rendered {} page(s) in {:.1} ms", pages.len(), t.elapsed().as_secs_f64() * 1000.0);
}

fn cmd_text(a: &Args) {
    if let Some(d) = open_other(&a.file) {
        return other_draw(a, &d, "txt");
    }
    let doc = open_pages(a);
    let pages = parse_pages(a.pages.as_deref(), doc.page_count());
    write_texts(&pages, a, &|p| doc.page(p).ok().map(|p| mucraft::text::extract_text(&p)));
    tell(&doc);
    exit(0)
}

/// Writes the images and fonts of a document into files.
fn cmd_extract(a: &Args) {
    let doc = open(a);
    let pages = a.pages.as_deref().map(|p| parse_pages(Some(p), doc.page_count()));
    let dir = std::path::PathBuf::from(a.out.as_deref().unwrap_or("."));
    if let Err(e) = std::fs::create_dir_all(&dir) {
        eprintln!("error: {}: {e}", dir.display());
        exit(1)
    }
    let t = Instant::now();
    let (images, fonts, bad) = (std::sync::atomic::AtomicUsize::new(0), std::sync::atomic::AtomicUsize::new(0), std::sync::atomic::AtomicBool::new(false));
    let relaxed = std::sync::atomic::Ordering::Relaxed;
    mucraft::pdf::extract::extract(&doc, pages.as_deref(), &|i| {
        let name = dir.join(i.name());
        if let Err(e) = std::fs::write(&name, &i.data) {
            eprintln!("error: writing {}: {e}", name.display());
            bad.store(true, relaxed);
        }
        if i.kind == "font" { &fonts } else { &images }.fetch_add(1, relaxed);
    });
    eprintln!("{} image(s) and {} font(s) in {:.1} ms", images.load(relaxed), fonts.load(relaxed), t.elapsed().as_secs_f64() * 1000.0);
    exit(bad.load(relaxed) as i32)
}

fn cmd_bench(a: &Args) {
    if let Some(d) = open_other(&a.file) {
        let pages = parse_pages(a.pages.as_deref(), d.page_count());
        let opts = RenderOptions { zoom: a.dpi / 72.0, ..Default::default() };
        let t = Instant::now();
        render_pages(&pages, a.threads, &|p, buf| d.render_in(p, &opts, buf), &|_, _| {});
        let ms = t.elapsed().as_secs_f64() * 1000.0;
        println!("{}: {} pages in {:.1} ms ({:.2} ms/page)", d.format(), pages.len(), ms, ms / pages.len().max(1) as f64);
        return;
    }
    let t0 = Instant::now();
    let doc = open_pages(a);
    let open_ms = t0.elapsed().as_secs_f64() * 1000.0;
    let pages = parse_pages(a.pages.as_deref(), doc.page_count());
    let opts = RenderOptions { zoom: a.dpi / 72.0, annotations: a.annots, ..Default::default() };
    println!("open: {open_ms:.2} ms, {} pages, {} dpi, {} thread(s)", doc.page_count(), a.dpi, if a.threads == 0 { "all".into() } else { a.threads.to_string() });
    let mut best = f64::MAX;
    for round in 0..a.rounds.max(1) {
        let t = Instant::now();
        let times = std::sync::Mutex::new(Vec::new());
        render_pages(&pages, a.threads, &|p, buf| mucraft::render::render_page_in(&doc.page(p)?, &opts, buf), &|p, pix| {
            times.lock().unwrap().push((p, pix.w, pix.h));
        });
        let ms = t.elapsed().as_secs_f64() * 1000.0;
        best = best.min(ms);
        println!(
            "round {}: {} pages in {:.1} ms ({:.2} ms/page)",
            round + 1,
            pages.len(),
            ms,
            ms / pages.len().max(1) as f64
        );
    }
    println!("best: {:.1} ms total, {:.2} ms/page", best, best / pages.len().max(1) as f64);
}

fn write_out(path: &str, data: mucraft::Result<Vec<u8>>) {
    match data {
        Ok(d) => {
            if let Err(e) = std::fs::write(path, d) {
                eprintln!("error: writing {path}: {e}");
                exit(1)
            }
        }
        Err(e) => {
            eprintln!("error: {e}");
            exit(1)
        }
    }
}

fn write_parts(path: &str, data: mucraft::Result<mucraft::pdf::copy::Output>) {
    match data.and_then(|d| d.write_file(path).map_err(|e| e.into())) {
        // Nothing is left to do but to give memory back.
        Ok(()) => exit(0),
        Err(e) => {
            eprintln!("error: writing {path}: {e}");
            exit(1)
        }
    }
}

fn write_opts(argv: &[String]) -> mucraft::pdf::writer::WriteOptions {
    mucraft::pdf::writer::WriteOptions {
        decompress: argv.iter().any(|a| a == "-d"),
        compress: argv.iter().any(|a| a == "-z"),
        object_streams: argv.iter().any(|a| a == "-O"),
        linearize: argv.iter().any(|a| a == "-L"),
    }
}

fn cmd_clean(argv: &[String]) {
    let a = parse_args(&argv.iter().filter(|x| !matches!(x.as_str(), "-d" | "-z" | "-O" | "-L" | "-s")).cloned().collect::<Vec<_>>());
    let Some(out) = a.pages.clone() else { usage() };
    let rest: Vec<&String> = argv.iter().filter(|x| !x.starts_with('-')).collect();
    let pages_spec = rest.get(2).map(|s| s.as_str());
    let doc = open(&a);
    let pages = pages_spec.map(|p| parse_pages(Some(p), doc.page_count()));
    let has = |o: &str| argv.iter().any(|x| x == o);
    if has("-s") || has("-O") && !has("-d") && !has("-L") {
        let effort = if has("-s") { mucraft::pdf::shrink::Effort::Best } else { mucraft::pdf::shrink::Effort::Quick };
        return write_parts(&out, mucraft::pdf::shrink::pages(&doc, pages.as_deref(), effort));
    }
    write_parts(&out, mucraft::pdf::writer::clean_parts(&doc, pages.as_deref(), write_opts(argv)));
}

fn cmd_merge(argv: &[String]) {
    let mut out = None;
    let mut inputs: Vec<(mucraft::Document, Option<String>)> = Vec::new();
    let mut i = 0;
    while i < argv.len() {
        let s = &argv[i];
        if s == "-o" {
            i += 1;
            out = argv.get(i).cloned();
        } else if matches!(s.as_str(), "-z" | "-d" | "-O" | "-L") {
        } else if std::path::Path::new(s).is_file() {
            match mucraft::Document::open(s) {
                Ok(d) => {
                    if d.needs_password() && !d.authenticate("") {
                        eprintln!("error: {s} is encrypted");
                        exit(1)
                    }
                    inputs.push((d, None))
                }
                Err(e) => {
                    eprintln!("error: cannot open {s}: {e}");
                    exit(1)
                }
            }
        } else if let Some(last) = inputs.last_mut() {
            last.1 = Some(s.clone());
        } else {
            usage();
        }
        i += 1;
    }
    let Some(out) = out else { usage() };
    if inputs.is_empty() {
        usage();
    }
    let list: Vec<(mucraft::Document, Vec<usize>)> = inputs
        .into_iter()
        .map(|(d, p)| {
            let pages = parse_pages(p.as_deref(), d.page_count());
            (d, pages)
        })
        .collect();
    write_parts(&out, mucraft::pdf::writer::merge_parts(&list, write_opts(argv)));
}

/// Puts the pages of one document over or under those of another.
fn cmd_overlay(argv: &[String]) {
    let a = parse_args(&argv.iter().filter(|x| !matches!(x.as_str(), "-d" | "-z" | "-u")).cloned().collect::<Vec<_>>());
    let (Some(out), Some(stamp)) = (a.out.clone(), a.pages.clone()) else { usage() };
    let rest: Vec<&String> = argv.iter().filter(|x| !x.starts_with('-') && **x != out).collect();
    let doc = open(&a);
    let over = open(&parse_args(&[stamp]));
    let pages = rest.get(2).map(|p| parse_pages(Some(p), doc.page_count()));
    write_parts(&out, mucraft::pdf::overlay::overlay(&doc, &over, pages.as_deref(), argv.iter().any(|x| x == "-u"), write_opts(argv)));
}

fn cmd_form(argv: &[String]) {
    let a = parse_args(argv);
    let doc = open(&a);
    let fields = mucraft::pdf::forms::fields(&doc);
    if fields.is_empty() {
        println!("no form fields");
    }
    for f in fields {
        let opts = if f.options.is_empty() { String::new() } else { format!(" options={:?}", f.options) };
        println!("{} [{}] = {:?}{}", f.name, f.kind, f.value, opts);
    }
}

fn cmd_fill(argv: &[String]) {
    let mut pos: Vec<&String> = Vec::new();
    let mut password = None;
    let mut i = 0;
    while i < argv.len() {
        if argv[i] == "-p" {
            i += 1;
            password = argv.get(i).cloned();
        } else if !argv[i].starts_with('-') {
            pos.push(&argv[i]);
        }
        i += 1;
    }
    if pos.len() < 3 {
        usage();
    }
    let mut a = parse_args(&[pos[0].clone()]);
    a.password = password;
    let doc = open(&a);
    let values: Vec<(String, String)> = pos[2..]
        .iter()
        .filter_map(|kv| kv.split_once('=').map(|(k, v)| (k.to_string(), v.to_string())))
        .collect();
    let mode = if argv.iter().any(|a| a == "-g") {
        mucraft::pdf::writer::SaveMode::Rewrite(write_opts(argv))
    } else {
        mucraft::pdf::writer::SaveMode::Incremental
    };
    write_out(pos[1], mucraft::pdf::forms::fill(&doc, &values, mode));
}

fn cmd_verify(argv: &[String]) {
    use mucraft::crypt::revocation::RevStatus;
    use mucraft::crypt::x509::{format_time, load_certificates, system_anchors, Trust};
    use mucraft::pdf::signature::{verify_with, Status, VerifyOptions};
    // -t FILE adds trusted certificates (PEM or DER); -T ignores the system
    // store; -o checks revocation online when nothing is embedded.
    let mut opts = VerifyOptions { anchors: if argv.iter().any(|a| a == "-T") { Vec::new() } else { system_anchors() }, online: argv.iter().any(|a| a == "-o") };
    let mut rest = Vec::new();
    let mut i = 0;
    while i < argv.len() {
        if argv[i] == "-t" {
            i += 1;
            let Some(f) = argv.get(i) else { usage() };
            match std::fs::read(f) {
                Ok(d) => opts.anchors.extend(load_certificates(&d)),
                Err(e) => {
                    eprintln!("error: cannot read {f}: {e}");
                    exit(1)
                }
            }
        } else if argv[i] != "-T" && argv[i] != "-o" {
            rest.push(argv[i].clone());
        }
        i += 1;
    }
    let a = parse_args(&rest);
    let doc = open(&a);
    let sigs = verify_with(&doc, &opts);
    if sigs.is_empty() {
        println!("no signatures");
        return;
    }
    let status_text = |st: &Status, bad: &mut bool| match st {
        Status::Valid => "VALID".to_string(),
        Status::DigestMismatch => {
            *bad = true;
            "INVALID: document modified after signing".to_string()
        }
        Status::BadSignature => {
            *bad = true;
            "INVALID: signature does not verify".to_string()
        }
        Status::Unsupported(m) => format!("UNCHECKED: {m}"),
        Status::Invalid(m) => {
            *bad = true;
            format!("INVALID: {m}")
        }
    };
    let trust_text = |t: &Trust| match t {
        Trust::Trusted { anchor } => format!("trusted (chain to {anchor})"),
        Trust::Untrusted(why) => format!("not trusted ({why})"),
    };
    let mut bad = false;
    for s in sigs {
        let st = status_text(&s.status, &mut bad);
        println!("{}: {} [{}]", s.field, st, s.kind);
        println!("  signer: {}", s.signer);
        if !s.issuer.is_empty() {
            println!("  issuer: {}", s.issuer);
        }
        if s.key.is_empty() {
            println!("  type: {} ({})", s.sub_filter, s.digest_algorithm);
        } else {
            println!("  type: {} ({}, {})", s.sub_filter, s.digest_algorithm, s.key);
        }
        if let Some(t) = &s.signing_time {
            println!("  time: {t}");
        }
        if let Some(r) = &s.reason {
            println!("  reason: {r}");
        }
        if let Some(ts) = &s.timestamp {
            let mut tb = false;
            println!("  time stamp: {} at {} by {} — TSA {}", status_text(&ts.status, &mut tb), ts.time.as_deref().unwrap_or("?"), ts.tsa, trust_text(&ts.trust));
        }
        println!("  certificate: {}", trust_text(&s.trust));
        for (subject, r) in &s.revocation {
            let txt = match r {
                RevStatus::Good { source, at } => format!("not revoked ({source}, {})", format_time(*at)),
                RevStatus::Revoked { source, at } => {
                    bad = true;
                    format!("REVOKED on {} ({source})", format_time(*at))
                }
                RevStatus::Unknown(why) => format!("unknown ({why})"),
            };
            println!("  revocation: {subject}: {txt}");
        }
        if s.covers_whole_file {
            println!("  covers whole document: yes");
        } else {
            let c = &s.changes;
            let mut what = Vec::new();
            if c.form_fields > 0 {
                what.push(format!("{} form field(s) filled", c.form_fields));
            }
            if c.signatures > 0 {
                what.push(format!("{} signature object(s) added", c.signatures));
            }
            if c.annotations > 0 {
                what.push(format!("{} annotation(s) changed", c.annotations));
            }
            if c.dss {
                what.push("validation data added".into());
            }
            for o in &c.other {
                what.push(format!("other change: {o}"));
            }
            println!("  covers whole document: no — later updates: {}", if what.is_empty() { "none".into() } else { what.join("; ") });
        }
        if let Some(p) = s.certification {
            let ok = s.changes_permitted.unwrap_or(true);
            if !ok {
                bad = true;
            }
            println!("  certification: P={p} ({}) — later changes {}", match p {
                1 => "no changes allowed",
                2 => "form filling and signing allowed",
                _ => "form filling, signing and annotations allowed",
            }, if ok { "permitted" } else { "NOT permitted" });
        }
    }
    if bad {
        exit(3);
    }
}

fn cmd_sign(argv: &[String], doc_timestamp: bool) {
    use mucraft::crypt::hash::HashAlg;
    use mucraft::pdf::sign::{sign, SignOptions};
    let mut opts = SignOptions::default();
    let (mut cert, mut key, mut pass, mut doc_pass) = (None, None, None, None);
    let mut pos = Vec::new();
    let mut i = 0;
    let val = |i: &mut usize| -> String {
        *i += 1;
        argv.get(*i).cloned().unwrap_or_else(|| usage())
    };
    while i < argv.len() {
        match argv[i].as_str() {
            "-c" => cert = Some(val(&mut i)),
            "-k" => key = Some(val(&mut i)),
            "-P" => pass = Some(val(&mut i)),
            "-p" => doc_pass = Some(val(&mut i)),
            "-f" => opts.field = Some(val(&mut i)),
            "-r" => opts.reason = Some(val(&mut i)),
            "-l" => opts.location = Some(val(&mut i)),
            "-C" => opts.contact = Some(val(&mut i)),
            "--pss" => opts.pss = true,
            "--ltv" => opts.ltv = true,
            "--tsa" => opts.tsa = Some(val(&mut i)),
            "--certify" => {
                let v = val(&mut i);
                opts.certify = Some(v.parse::<u8>().ok().filter(|p| (1..=3).contains(p)).unwrap_or_else(|| {
                    eprintln!("error: --certify takes 1, 2 or 3");
                    exit(2)
                }))
            }
            "-H" => {
                let h = val(&mut i);
                opts.digest = HashAlg::from_name(&h).unwrap_or_else(|| {
                    eprintln!("error: unknown digest {h}");
                    exit(2)
                })
            }
            "-g" => {
                // -g PAGE:x0,y0,x1,y1 — visible signature on a new field.
                let g = val(&mut i);
                let (pg, r) = g.split_once(':').unwrap_or(("1", &g));
                let v: Vec<f32> = r.split(',').filter_map(|x| x.trim().parse().ok()).collect();
                if v.len() != 4 {
                    usage();
                }
                opts.page = pg.parse::<usize>().unwrap_or(1).max(1) - 1;
                opts.rect = Some(mucraft::geom::Rect::from_corners(v[0], v[1], v[2], v[3]));
            }
            s if s.starts_with('-') => usage(),
            _ => pos.push(argv[i].clone()),
        }
        i += 1;
    }
    if pos.len() != 2 {
        usage();
    }
    let read = |f: &str| {
        std::fs::read(f).unwrap_or_else(|e| {
            eprintln!("error: cannot read {f}: {e}");
            exit(1)
        })
    };
    let mut a = parse_args(&[pos[0].clone()]);
    a.password = doc_pass;
    let doc = open(&a);
    if doc_timestamp {
        if opts.tsa.is_none() {
            eprintln!("error: --tsa URL is required");
            exit(2)
        }
        write_out(&pos[1], mucraft::pdf::sign::timestamp(&doc, &opts));
        return;
    }
    let Some(cert) = cert else {
        eprintln!("error: -c CERT (PKCS#12 file or PEM certificate) is required");
        exit(2)
    };
    let cert_data = read(&cert);
    let key_data = key.as_deref().map(read);
    let id = match mucraft::crypt::keys::load_identity(&cert_data, key_data.as_deref(), pass.as_deref()) {
        Ok(id) => id,
        Err(e) => {
            eprintln!("error: {e}");
            exit(1)
        }
    };
    write_out(&pos[1], sign(&doc, &id, &opts));
}

fn cmd_js(argv: &[String]) {
    let run = argv.iter().any(|a| a == "-r");
    let a = parse_args(&argv.iter().filter(|x| *x != "-r").cloned().collect::<Vec<_>>());
    let doc = open(&a);
    if run {
        let Some(out) = a.out.clone() else {
            for line in mucraft::pdf::javascript::run_document_scripts(&doc) {
                println!("{line}");
            }
            return;
        };
        // With -o, what the scripts changed is saved.
        let mode = if argv.iter().any(|a| a == "-g") {
            mucraft::pdf::writer::SaveMode::Rewrite(write_opts(argv))
        } else {
            mucraft::pdf::writer::SaveMode::Incremental
        };
        let (log, saved) = mucraft::pdf::javascript::run_document_scripts_save(&doc, mode);
        for line in log {
            println!("{line}");
        }
        match saved {
            Some(data) => write_out(&out, data),
            None => {
                eprintln!("scripts changed nothing; {out} not written");
            }
        }
        return;
    }
    let s = mucraft::pdf::javascript::scripts(&doc);
    if s.is_empty() {
        println!("no JavaScript");
    }
    for sc in s {
        println!("// {}\n{}\n", sc.location, sc.code.trim_end());
    }
}

fn cmd_redact(argv: &[String]) {
    use mucraft::pdf::redact::{self, Area, ImageMode, LineArt, RedactOptions};
    let mut pos: Vec<String> = Vec::new();
    let mut searches: Vec<(String, bool)> = Vec::new();
    let mut rects: Vec<(usize, [f32; 4])> = Vec::new();
    let mut opts = RedactOptions::default();
    let mut pass = None;
    let mut overlay = None;
    let mut mark = false;
    let mut i = 0;
    while i < argv.len() {
        let arg = argv[i].clone();
        let mut val = || {
            i += 1;
            argv.get(i).cloned().unwrap_or_else(|| usage())
        };
        match arg.as_str() {
            "-s" => searches.push((val(), false)),
            "-S" => searches.push((val(), true)),
            "-a" => {
                let v = val();
                let Some((p, r)) = v.split_once(':') else { usage() };
                let page: usize = p.parse().unwrap_or_else(|_| usage());
                let n: Vec<f32> = r.split(',').map(|x| x.trim().parse().unwrap_or_else(|_| usage())).collect();
                if n.len() != 4 || page == 0 {
                    usage();
                }
                rects.push((page - 1, [n[0], n[1], n[2], n[3]]));
            }
            "-i" => {
                opts.images = match val().as_str() {
                    "keep" => ImageMode::Keep,
                    "remove" => ImageMode::Remove,
                    "pixels" => ImageMode::Pixels,
                    _ => usage(),
                }
            }
            "-l" => {
                opts.line_art = match val().as_str() {
                    "keep" => LineArt::Keep,
                    "covered" => LineArt::Covered,
                    "touched" => LineArt::Touched,
                    _ => usage(),
                }
            }
            "-k" => opts.text = false,
            "-n" => opts.boxes = false,
            "-t" => overlay = Some(val()),
            "-m" => mark = true,
            "-z" => opts.write.compress = true,
            "-p" => pass = Some(val()),
            s if s.starts_with('-') => usage(),
            _ => pos.push(arg.clone()),
        }
        i += 1;
    }
    if pos.len() != 2 {
        usage();
    }
    let mut a = parse_args(&[pos[0].clone()]);
    a.password = pass;
    let doc = open(&a);
    let mut areas: Vec<Area> = Vec::new();
    for (text, ic) in &searches {
        let found = redact::search_areas(&doc, text, *ic);
        eprintln!("{text:?}: {} occurrence(s)", found.len());
        areas.extend(found);
    }
    for (page, r) in rects {
        if page >= doc.page_count() {
            eprintln!("error: no page {}", page + 1);
            exit(1)
        }
        let rect = mucraft::geom::Rect::from_corners(r[0], r[1], r[2], r[3]);
        areas.push(Area { page, quads: vec![redact::rect_quad(rect)], ..Default::default() });
    }
    for ar in areas.iter_mut() {
        ar.overlay_text = overlay.clone();
    }
    if mark {
        if areas.is_empty() {
            eprintln!("error: nothing to mark (use -s, -S or -a)");
            exit(1)
        }
        return write_out(&pos[1], redact::mark(&doc, &areas, overlay.as_deref()));
    }
    let existing = redact::redaction_areas(&doc).len();
    if areas.is_empty() && existing == 0 {
        eprintln!("error: the document has no Redact annotations and no areas were given");
        exit(1)
    }
    write_out(&pos[1], redact::redact(&doc, &areas, &opts));
}

fn main() {
    let argv: Vec<String> = std::env::args().skip(1).collect();
    if argv.is_empty() {
        usage();
    }
    let cmd = argv[0].as_str();
    match cmd {
        "clean" => return cmd_clean(&argv[1..]),
        "merge" => return cmd_merge(&argv[1..]),
        "overlay" => return cmd_overlay(&argv[1..]),
        "form" => return cmd_form(&argv[1..]),
        "fill" => return cmd_fill(&argv[1..]),
        "verify" => return cmd_verify(&argv[1..]),
        "sign" => return cmd_sign(&argv[1..], false),
        "timestamp" => return cmd_sign(&argv[1..], true),
        "ltv" => {
            let pos: Vec<String> = argv[1..].iter().filter(|x| !x.starts_with('-')).cloned().collect();
            if pos.len() != 2 {
                usage();
            }
            let doc = open(&parse_args(&[pos[0].clone()]));
            return write_out(&pos[1], mucraft::pdf::sign::add_validation_data(&doc, &mucraft::crypt::x509::system_anchors()));
        }
        "js" => return cmd_js(&argv[1..]),
        "extract" => return cmd_extract(&parse_args(&argv[1..])),
        "redact" => return cmd_redact(&argv[1..]),
        _ => {}
    }
    let a = parse_args(&argv[1..]);
    match cmd {
        "info" => cmd_info(&a),
        "draw" => cmd_draw(&a),
        "convert" => cmd_convert(&a),
        "text" => cmd_text(&a),
        "bench" => cmd_bench(&a),
        _ => usage(),
    }
}
