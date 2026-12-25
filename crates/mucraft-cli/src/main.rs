//! `mucraft` command line tool.
//!
//! ```text
//! mucraft info  FILE [-p PASSWORD]
//! mucraft draw  [-r DPI] [-o OUT] [-F FORMAT] [-A] [--[no-]overprint] [-T THREADS] [-p PASSWORD] FILE [PAGES]
//! mucraft text  [-p PASSWORD] FILE [PAGES]
//! mucraft extract [-o DIR] FILE [PAGES]
//! mucraft overlay -o OUT.pdf [-u] [-z] FILE STAMP.pdf [PAGES]
//! mucraft bench [-r DPI] [-n ROUNDS] [-T THREADS] FILE [PAGES]
//! ```
//! PAGES: comma separated list of numbers or ranges ("1,3-5,N" where N = last).

use draw::{cmd_draw, render_pages};
use mucraft::{Document, RenderOptions};
use std::io::{Read, Write};
use std::process::exit;
use std::time::Instant;

mod draw;
mod ops;

#[global_allocator]
static ALLOC: mucraft_alloc::Alloc = mucraft_alloc::Alloc;

fn usage() -> ! {
    eprintln!(
        "MuCraft {} — fast MIT-licensed PDF/XPS/EPUB/SVG/CBZ toolkit\n\n\
usage:\n  mucraft info  FILE [-p PASSWORD]\n  mucraft show  [-b|-e] FILE [trailer|xref|pages|outline|grep|NUMBER|PATH]...   (objects; -b: only the data of streams, -e: as it is in the file)\n  mucraft pages FILE                 (boxes and rotation of the pages)\n  mucraft run   SCRIPT.js [ARGS]     (JavaScript that opens, draws, changes and saves documents)\n  mucraft draw  [-r DPI] [-o OUT] [-F FORMAT] [-w WIDTH] [-h HEIGHT] [-R DEGREES] [-c gray|mono] [-I] [-z LEVEL] [-q QUALITY]\n                [--progressive] [--lossless] [-A] [-a] [--[no-]overprint] [-T THREADS] [-p PASSWORD] FILE [PAGES]\n                (FORMAT: png, jpg, webp, ppm, pgm, pbm, pam, cbz; svg, pdf, trace; txt, html, xhtml, stext, stext.json)\n  \
mucraft convert [-o OUT.pdf] [-T THREADS] [-p PASSWORD] FILE [PAGES]   (a document of any kind as a PDF file)\n  mucraft text  [-p PASSWORD] FILE [PAGES]\n  mucraft extract [-o DIR] FILE [PAGES]   (images and fonts)\n  mucraft overlay -o OUT.pdf [-u] [-z] FILE STAMP.pdf [PAGES]   (STAMP over the pages; -u: under them)\n  mucraft bench [-r DPI] [-n ROUNDS] [-T THREADS] FILE [PAGES]\n  \
mucraft clean [-s] [-O] [-d] [-z] [-L] [-p PASSWORD] [-E PASSWORD] IN OUT [PAGES]   (rewrite: -s the smallest file, -O small and quick, -d decompress, -z compress,\n                -L linearize; drops encryption, -E encrypts with a new password)\n  \
mucraft merge [-z] [-O] [-L] -o OUT IN1 [PAGES] IN2 [PAGES] ...\n  mucraft poster [-x 2] [-y 2] [-m OVERLAP] IN OUT [PAGES]   (pages cut into pieces)\n  mucraft form  FILE                 (list form fields)\n  \
mucraft fill  [-g [-z]] [-p PASSWORD] IN OUT NAME=VALUE ...  (incremental update; -g rewrites the file)\n  mucraft verify [-t CA.pem]... [-T] [-o] FILE   (signatures, time stamps, trust, revocation; -T: no system CAs, -o: online revocation)\n  \
mucraft sign  -c CERT.p12|CERT.pem [-k KEY.pem] [-P PASS] [-f FIELD | -g PAGE:x0,y0,x1,y1]\n                [-r REASON] [-l LOCATION] [-C CONTACT] [-H sha256|sha384|sha512] [--pss]\n                [--tsa URL] [--certify 1|2|3] [--ltv] [--image FILE] IN OUT\n  mucraft timestamp --tsa URL [--ltv] IN OUT   (document time stamp)\n  mucraft ltv   IN OUT               (add certificates and OCSP/CRL data for all signatures)\n  mucraft js    [-r [-o OUT [-g]]] FILE (list JavaScript; -r runs document scripts, -o saves their changes)\n  \
mucraft redact [-s TEXT]... [-S TEXT]... [-a PAGE:x0,y0,x1,y1]... [-i keep|remove|pixels] [-l keep|covered|touched]\n                [-k] [-n] [-t OVERLAY] [-m] [-z] [-p PASSWORD] IN OUT\n                (applies Redact annotations and the given areas: -s/-S text, case-insensitive with -S;\n                 -k keeps text, -n draws no boxes, -m only marks the areas with Redact annotations)\n\n\
Operations on PDF files (mucraft NAME --help says more):\n{}\n\
OUT may contain %d for the page number (default: out%d.png).\n\
Books, web pages, Markdown and plain text: -W, -H the paper and -S the size of text in points, -U FILE.css more styles,\n\
-X without the styles of the document (info, draw, convert, text).\n\
PAGES: e.g. 1,3-5,N (N = last page). -A disables annotations.\n\
THREADS: all cores by default.",
        env!("CARGO_PKG_VERSION"),
        ops::list()
    );
    exit(2)
}

struct Args {
    file: String,
    pages: Option<String>,
    /// All arguments after the file.
    more: Vec<String>,
    dpi: f32,
    out: Option<String>,
    format: Option<String>,
    password: Option<String>,
    threads: usize,
    rounds: usize,
    annots: bool,
    alpha: bool,
    /// The most pixels that a page may have each way.
    fit: (Option<f32>, Option<f32>),
    rotate: i32,
    colors: mucraft::output::raster::Colors,
    invert: bool,
    level: u8,
    /// Of JPEG and WebP, 1 to 100.
    quality: Option<u8>,
    progressive: bool,
    lossless: bool,
    flow: mucraft::Flow,
}

/// A length in points that paper or text can have.
fn points(s: &str) -> f32 {
    s.parse().ok().filter(|v| (1.0..=14400.0).contains(v)).unwrap_or_else(|| usage())
}

fn parse_args(v: &[String]) -> Args {
    let mut a = Args {
        file: String::new(),
        pages: None,
        more: Vec::new(),
        dpi: 72.0,
        out: None,
        format: None,
        password: None,
        threads: 0,
        rounds: 1,
        annots: true,
        alpha: false,
        fit: (None, None),
        rotate: 0,
        colors: Default::default(),
        invert: false,
        level: draw::LEVEL,
        quality: None,
        progressive: false,
        lossless: false,
        flow: Default::default(),
    };
    let mut paper = (None, None);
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
            "-w" => a.fit.0 = Some(val().parse().unwrap_or_else(|_| usage())),
            "-h" => a.fit.1 = Some(val().parse().unwrap_or_else(|_| usage())),
            "-R" => a.rotate = val().parse().unwrap_or_else(|_| usage()),
            "-I" => a.invert = true,
            "-W" => paper.0 = Some(points(&val())),
            "-H" => paper.1 = Some(points(&val())),
            "-S" => a.flow.font_size = Some(points(&val())),
            "-X" => a.flow.plain = true,
            "-U" => {
                let f = val();
                match std::fs::read(&f) {
                    Ok(d) => a.flow.css += &String::from_utf8_lossy(&d),
                    Err(e) => {
                        eprintln!("error: cannot read {f}: {e}");
                        exit(1)
                    }
                }
            }
            "-z" => a.level = val().parse().ok().filter(|l| *l < 10).unwrap_or_else(|| usage()),
            "-q" => a.quality = Some(val().parse().ok().filter(|q| (1..=100).contains(q)).unwrap_or_else(|| usage())),
            "--progressive" => a.progressive = true,
            "--lossless" => a.lossless = true,
            "-c" => {
                a.colors = match val().as_str() {
                    "gray" | "grey" => mucraft::output::raster::Colors::Gray,
                    "mono" => mucraft::output::raster::Colors::Mono,
                    "rgb" => Default::default(),
                    _ => usage(),
                }
            }
            "--help" => usage(),
            _ => pos.push(s.to_string()),
        }
        i += 1;
    }
    if pos.is_empty() {
        usage();
    }
    // One side alone: a sheet of the A series.
    a.flow.password = a.password.clone().unwrap_or_default();
    a.flow.size = match paper {
        (None, None) => None,
        (w, h) => Some((w.unwrap_or_else(|| h.unwrap_or(0.0) / 2f32.sqrt()), h.unwrap_or_else(|| w.unwrap_or(0.0) * 2f32.sqrt()))),
    };
    a.file = pos[0].clone();
    if a.threads > 0 {
        mucraft::codec::set_threads(a.threads);
    }
    a.pages = pos.get(1).cloned();
    a.more = pos.split_off(1);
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

/// Whether an output name, which may have a number in it (`%d`, `%03d`),
/// is that of the file `input`.
fn names_input(out: &str, input: &str) -> bool {
    let full = |p: &std::path::Path| p.parent().and_then(|d| std::fs::canonicalize(if d.as_os_str().is_empty() { std::path::Path::new(".") } else { d }).ok());
    let (o, i) = (std::path::Path::new(out), std::path::Path::new(input));
    let (Some(on), Some(inn)) = (o.file_name().and_then(|n| n.to_str()), i.file_name().and_then(|n| n.to_str())) else { return false };
    let same_name = match on.split_once('%') {
        None => on == inn,
        Some((before, rest)) => {
            let after = rest.trim_start_matches(|c: char| c.is_ascii_digit()).strip_prefix('d').unwrap_or(rest);
            inn.len() > before.len() + after.len() && inn.starts_with(before) && inn.ends_with(after) && inn[before.len()..inn.len() - after.len()].bytes().all(|b| b.is_ascii_digit())
        }
    };
    same_name && full(o) == full(i)
}

fn open_with(a: &Args, locked: fn(&Document) -> bool) -> Document {
    // A large file is mapped, unless it is written to while it is read.
    let mapped = !a.out.as_deref().is_some_and(|o| names_input(o, &a.file));
    let doc = match if mapped { Document::open_mapped(&a.file) } else { Document::open(&a.file) } {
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
fn open_other(a: &Args) -> Option<mucraft::AnyDocument> {
    let file = &a.file;
    let mut head = Vec::new();
    std::fs::File::open(file).ok()?.take(1024).read_to_end(&mut head).ok()?;
    if head.windows(5).any(|w| w == b"%PDF-") {
        return None;
    }
    match mucraft::AnyDocument::open_with(file, &a.flow) {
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

fn cmd_info(a: &Args) {
    if let Some(d) = open_other(a) {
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
    let f = mucraft::pdf::facts::of(&doc);
    for (name, on) in [("Tagged", f.tagged), ("Linearized", f.linearized), ("Form", f.form), ("Signed", f.signed)] {
        println!("{name}: {}", if on { "yes" } else { "no" });
    }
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

/// Says what of a document could not be read.
fn tell(doc: &Document) {
    for w in doc.warnings() {
        eprintln!("warning: {w}");
    }
}

/// Writes a document of any kind as a PDF file.
fn cmd_convert(a: &Args) {
    let doc = open_other(a).unwrap_or_else(|| mucraft::AnyDocument::Pdf(open(a)));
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
    if let Some(d) = open_other(a) {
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
    let mut argv = argv.to_vec();
    let word = argv.iter().position(|x| x == "-E").map(|i| {
        argv.remove(i);
        if i < argv.len() { argv.remove(i) } else { usage() }
    });
    let argv = &argv[..];
    let write = |out: &str, made: mucraft::Result<mucraft::pdf::copy::Output>| {
        use mucraft::pdf::{copy::Output, protect};
        let Some(w) = &word else { return write_parts(out, made) };
        if argv.iter().any(|x| x == "-L") {
            eprintln!("error: -E and -L do not go together");
            exit(1)
        }
        write_parts(out, made.and_then(|m| protect::Seal::new(w, None, Default::default(), protect::ALL).close(m.into_vec())).map(Output::from_vec))
    };
    let a = parse_args(&argv.iter().filter(|x| !matches!(x.as_str(), "-d" | "-z" | "-O" | "-L" | "-s")).cloned().collect::<Vec<_>>());
    let Some(out) = a.pages.clone() else { usage() };
    let doc = open(&a);
    let pages = a.more.get(1).map(|p| parse_pages(Some(p), doc.page_count()));
    let has = |o: &str| argv.iter().any(|x| x == o);
    if has("-s") || has("-O") && !has("-d") && !has("-L") {
        let effort = if has("-s") { mucraft::pdf::shrink::Effort::Best } else { mucraft::pdf::shrink::Effort::Quick };
        return write(&out, mucraft::pdf::shrink::pages(&doc, pages.as_deref(), effort));
    }
    write(&out, mucraft::pdf::writer::clean_parts(&doc, pages.as_deref(), write_opts(argv)));
}

/// Objects, tables and bookmarks of a file as text, and its streams.
fn cmd_show(argv: &[String]) {
    use mucraft::pdf::show;
    let (bytes, raw) = (argv.iter().any(|a| a == "-b"), argv.iter().any(|a| a == "-e"));
    let a = parse_args(&argv.iter().filter(|x| !matches!(x.as_str(), "-b" | "-e")).cloned().collect::<Vec<_>>());
    let doc = open(&a);
    let mut out = std::io::stdout().lock();
    let mut put = |d: &[u8]| out.write_all(d).unwrap_or_else(|_| exit(0));
    let first = ["trailer".to_string()];
    for what in if a.more.is_empty() { &first[..] } else { &a.more } {
        match what.as_str() {
            "xref" => put(show::table(&doc).as_bytes()),
            "outline" => put(show::outline(&doc).as_bytes()),
            "grep" => put(show::lines(&doc).as_bytes()),
            "pages" => (0..doc.page_count()).for_each(|i| put(show::boxes(&doc, i).as_bytes())),
            path => {
                let Some(o) = show::find(&doc, path).map(|o| doc.resolve(&o)) else {
                    eprintln!("error: the document has no {path}");
                    exit(1)
                };
                let stream = o.as_stream();
                if !bytes && !raw {
                    put((show::pretty(&o) + "\n").as_bytes());
                }
                if let Some(s) = stream {
                    let d = if raw { Ok(doc.stream_raw_decrypted(s)) } else { doc.decode_stream(s) };
                    match d {
                        Ok(d) if bytes || raw => put(&d),
                        Ok(d) => put(&[b"stream\n", &d[..], b"\nendstream\n"].concat()),
                        Err(e) => eprintln!("warning: {path}: {e}"),
                    }
                }
            }
        }
    }
}

/// Pages cut into pieces that are printed and put together.
fn cmd_poster(argv: &[String]) {
    let (mut across, mut down, mut overlap, mut rest) = (2usize, 2usize, 0f32, Vec::new());
    let mut it = argv.iter();
    while let Some(x) = it.next() {
        let mut val = || it.next().and_then(|v| v.parse::<f32>().ok()).filter(|v| *v >= 0.0).unwrap_or_else(|| usage());
        match x.as_str() {
            "-x" => across = val() as usize,
            "-y" => down = val() as usize,
            "-m" => overlap = val(),
            _ => rest.push(x.clone()),
        }
    }
    let a = parse_args(&rest);
    let Some(out) = a.pages.clone().filter(|_| (1..=100).contains(&across) && (1..=100).contains(&down)) else { usage() };
    let doc = open(&a);
    let pages = parse_pages(a.more.get(1).map(|s| s.as_str()), doc.page_count());
    let leaves = mucraft::pdf::pages::poster(&doc, &pages, across, down, overlap);
    write_parts(&out, leaves.and_then(|l| mucraft::pdf::pages::arrange(&doc, &l, Default::default())));
}

/// Runs a script that works on documents.
fn cmd_run(argv: &[String]) {
    let Some(name) = argv.first() else { usage() };
    let code = std::fs::read_to_string(name).unwrap_or_else(|e| {
        eprintln!("error: {name}: {e}");
        exit(1)
    });
    let print = std::rc::Rc::new(|s: &str| {
        if writeln!(std::io::stdout(), "{s}").is_err() {
            exit(0)
        }
    });
    if let Err(e) = mucraft::script::run(&code, name, &argv[1..], print) {
        eprintln!("error: {name}: {e}");
        exit(1)
    }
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
    let doc = open(&a);
    let over = open(&parse_args(&[stamp]));
    let pages = a.more.get(1).map(|p| parse_pages(Some(p), doc.page_count()));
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
            "--image" => {
                let f = val(&mut i);
                match std::fs::read(&f) {
                    Ok(d) => opts.image = Some(d.into()),
                    Err(e) => {
                        eprintln!("error: cannot read {f}: {e}");
                        exit(1)
                    }
                }
            }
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
        "show" => return cmd_show(&argv[1..]),
        "pages" => return cmd_show(&[&argv[1..], &["pages".to_string()][..]].concat()),
        "poster" => return cmd_poster(&argv[1..]),
        "run" => return cmd_run(&argv[1..]),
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
        _ => {
            if ops::command(cmd, &argv[1..]) {
                return;
            }
        }
    }
    let a = parse_args(&argv[1..]);
    match cmd {
        "info" => cmd_info(&a),
        "draw" => cmd_draw(&a),
        "convert" => cmd_convert(&a),
        "text" => cmd_draw(&Args { format: Some("txt".into()), ..a }),
        "bench" => cmd_bench(&a),
        _ => usage(),
    }
}

#[cfg(test)]
mod tests {
    use super::names_input;

    #[test]
    fn outputs_that_are_the_input() {
        let dir = std::env::temp_dir();
        let at = |n: &str| dir.join(n).to_string_lossy().into_owned();
        assert!(names_input(&at("a.pdf"), &at("a.pdf")));
        assert!(names_input(&at("page%d.pdf"), &at("page12.pdf")));
        assert!(names_input(&at("page%03d.pdf"), &at("page007.pdf")));
        assert!(!names_input(&at("page%d.pdf"), &at("page.pdf")));
        assert!(!names_input(&at("page%d.png"), &at("page1.pdf")));
        assert!(!names_input(&at("b.pdf"), &at("a.pdf")));
        assert!(!names_input("a.pdf", &dir.join("x").join("a.pdf").to_string_lossy()));
    }
}
