//! `draw`: pages as images, as vectors, or as text.

use crate::{cmd_convert, open_other, open_pages, parse_pages, tell, Args};
use mucraft::codec::jpeg::encode::EncodeOptions;
use mucraft::codec::webp;
use mucraft::formats::zip::ZipWriter;
use mucraft::output::raster::{parts, Format};
use mucraft::text::page::{read, Form};
use mucraft::{AnyDocument, Pixmap, RenderOptions};
use std::io::Write;
use std::process::exit;
use std::sync::Mutex;
use std::time::Instant;

pub use mucraft::output::raster::LEVEL;

pub fn cmd_draw(a: &Args) {
    let fmt = a.format.clone().unwrap_or_else(|| {
        let name = a.out.as_deref().unwrap_or("").to_ascii_lowercase();
        if name.ends_with(".stext.json") { "stext.json".into() } else { name.rsplit_once('.').map_or("png".into(), |(_, e)| e.into()) }
    });
    let form = match fmt.as_str() {
        "pdf" => return cmd_convert(a),
        "stext" | "xml" => Some(Form::Xml),
        "stext.json" | "json" => Some(Form::Json),
        "html" => Some(Form::Html),
        "xhtml" => Some(Form::Xhtml),
        _ => None,
    };
    let raster = if fmt == "cbz" { Some(Format::Png) } else { Format::of(&fmt) };
    let raster = raster.map(|f| match f {
        Format::Jpeg(o) => Format::Jpeg(EncodeOptions { quality: a.quality.unwrap_or(o.quality), progressive: a.progressive, dpi: if a.fit == (None, None) { a.dpi.round() as u16 } else { 0 }, ..o }),
        Format::Webp(o) => Format::Webp(webp::EncodeOptions { quality: a.quality.unwrap_or(o.quality), lossless: a.lossless }),
        f => f,
    });
    let plain = matches!(fmt.as_str(), "txt" | "text");
    let marked = matches!(fmt.as_str(), "md" | "markdown");
    if form.is_none() && raster.is_none() && !plain && !marked && !matches!(fmt.as_str(), "svg" | "trace") {
        eprintln!("error: unknown output format '{fmt}' (png, jpg, webp, ppm, pgm, pbm, pam, cbz, svg, pdf, trace, txt, md, html, xhtml, stext or stext.json)");
        exit(1)
    }
    let doc = open_other(a).unwrap_or_else(|| AnyDocument::Pdf(open_pages(a)));
    let pages = parse_pages(a.pages.as_deref(), doc.page_count());
    let done = |code| -> ! {
        if let AnyDocument::Pdf(d) = &doc {
            tell(d);
        }
        // Giving back the memory of a large document takes longer than leaving.
        exit(code)
    };
    if plain {
        write_texts(&pages, a, "", &|p| Some(doc.text(p) + "\u{c}"), "");
        done(0)
    }
    if marked {
        // Pages need each other: what is a heading shows in all of them.
        write_texts(&[], a, &mucraft::text::markdown::markdown(&doc, &pages, a.threads), &|_| None, "");
        done(0)
    }
    if fmt == "trace" {
        write_texts(&pages, a, "<document>\n", &|p| mucraft::output::trace::page(&doc, p).ok(), "</document>\n");
        done(0)
    }
    if let Some(f) = form {
        let name = a.file.rsplit('/').next().unwrap_or("");
        let page = |p: usize| read(&doc, p, f.images()).map(|t| f.page(&t, p + 1, Some(&p) == pages.first())).map_err(|e| eprintln!("warning: page {}: {e}", p + 1)).ok();
        write_texts(&pages, a, &f.head(name), &page, f.tail());
        done(0)
    }
    let t = Instant::now();
    let pattern = a.out.clone().unwrap_or_else(|| format!("out%d.{fmt}"));
    let name = |p: usize| out_name(&pattern, p + 1, pages.len() > 1);
    let failed = Mutex::new(false);
    let save = |name: &str, head: &[u8], rest: &[u8]| {
        if let Err(e) = std::fs::File::create(name).and_then(|mut f| f.write_all(head).and_then(|_| f.write_all(rest))) {
            eprintln!("error: writing {name}: {e}");
            *failed.lock().unwrap() = true;
        }
    };
    if let Some(f) = raster {
        let overprint = std::env::args().find_map(|x| match x.as_str() {
            "--overprint" => Some(true),
            "--no-overprint" => Some(false),
            _ => None,
        });
        let opts = RenderOptions { zoom: a.dpi / 72.0, rotate: a.rotate, annotations: a.annots, alpha: a.alpha, overprint };
        let book: Mutex<Vec<(usize, Vec<u8>)>> = Mutex::new(Vec::new());
        render_pages(&pages, a.threads, &|p, buf| doc.render_in(p, &RenderOptions { zoom: opts.zoom * fit(a, doc.page_size(p), opts.zoom), ..opts.clone() }, buf), &|p, pix| {
            let inverted = a.invert.then(|| invert(pix));
            let (head, rest) = match parts(inverted.as_ref().unwrap_or(pix), f, a.colors, a.level) {
                Ok(d) => d,
                Err(e) => {
                    eprintln!("error: page {}: {e}", p + 1);
                    *failed.lock().unwrap() = true;
                    return;
                }
            };
            if fmt == "cbz" {
                book.lock().unwrap().push((p, head));
            } else {
                save(&name(p), &head, rest);
            }
        });
        if fmt == "cbz" {
            let mut book = book.into_inner().unwrap();
            book.sort_by_key(|b| pages.iter().position(|p| *p == b.0));
            let mut zip = ZipWriter::new();
            let digits = book.len().to_string().len();
            for (i, (_, d)) in book.iter().enumerate() {
                zip.add(&format!("{:0digits$}.png", i + 1), d, false);
            }
            save(a.out.as_deref().unwrap_or("out.cbz"), &zip.finish(), &[]);
        }
    } else {
        for &p in &pages {
            match mucraft::output::svg::page(&doc, p) {
                Ok(s) => save(&name(p), s.as_bytes(), &[]),
                Err(e) => eprintln!("warning: page {}: {e}", p + 1),
            }
        }
    }
    eprintln!("rendered {} page(s) in {:.1} ms", pages.len(), t.elapsed().as_secs_f64() * 1000.0);
    let code = *failed.lock().unwrap() as i32;
    done(code)
}

/// What else a page is enlarged by to be as large as `-w` and `-h` allow.
fn fit(a: &Args, (w, h): (f32, f32), zoom: f32) -> f32 {
    let (w, h) = if a.rotate % 180 == 0 { (w, h) } else { (h, w) };
    let by = |most: Option<f32>, size: f32| most.map_or(f32::INFINITY, |m| m.max(1.0) / (size * zoom).max(1e-3));
    let k = by(a.fit.0, w).min(by(a.fit.1, h));
    // A little less, or rounding up may give one pixel more.
    if k.is_finite() { k * (1.0 - 1e-6) } else { 1.0 }
}

fn invert(p: &Pixmap) -> Pixmap {
    let mut p = p.clone();
    let n = p.n;
    if p.alpha {
        // Colours are multiplied by the opacity, which stays.
        p.data.chunks_exact_mut(n).for_each(|c| {
            let a = c[n - 1];
            c[..n - 1].iter_mut().for_each(|v| *v = a - (*v).min(a));
        });
    } else {
        p.data.iter_mut().for_each(|v| *v = 255 - *v);
    }
    p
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
pub fn render_pages(pages: &[usize], threads: usize, render: &(dyn Fn(usize, Vec<u8>) -> mucraft::Result<Pixmap> + Sync), f: &(dyn Fn(usize, &Pixmap) + Sync)) {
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

/// Writes what `text` says of pages, between a head and a tail, to the
/// output file or the standard output. Pages are read on all cores, and what
/// is ready goes out as soon as all before it has.
fn write_texts(pages: &[usize], a: &Args, head: &str, text: &(dyn Fn(usize) -> Option<String> + Sync), tail: &str) {
    let total = if a.threads > 0 { a.threads } else { std::thread::available_parallelism().map_or(1, |n| n.get()) };
    let workers = total.min(pages.len().div_ceil(2).max(1));
    // A few pages at a time, so that threads seldom meet.
    let step = (pages.len() / (workers * 16)).clamp(1, 32);
    let file = a.out.as_deref().filter(|o| *o != "-");
    // The file that is read is not written before the end.
    let real = |f: &str| std::fs::canonicalize(f).ok();
    let waits = file.is_some_and(|o| real(o).is_some_and(|o| Some(o) == real(&a.file)));
    let out = Mutex::new(Texts { file, head, out: None, next: 0, ready: Default::default() });
    let fine = |r: std::io::Result<()>| {
        if let Err(e) = r {
            eprintln!("error: writing the text: {e}");
            exit(1)
        }
    };
    let next = std::sync::atomic::AtomicUsize::new(0);
    let work = || loop {
        let i = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let Some(pages) = pages.chunks(step).nth(i) else { break };
        let t: String = pages.iter().filter_map(|&p| text(p)).collect();
        let mut out = out.lock().unwrap();
        out.ready.insert(i, t);
        if !waits {
            fine(out.write());
        }
    };
    std::thread::scope(|s| {
        for _ in 1..workers {
            s.spawn(work);
        }
        work();
    });
    let mut out = out.into_inner().unwrap();
    fine(out.write().and_then(|_| {
        let Some(o) = &mut out.out else { return Ok(()) };
        o.write_all(tail.as_bytes())?;
        o.flush()
    }));
}

struct Texts<'a> {
    /// None: the standard output.
    file: Option<&'a str>,
    head: &'a str,
    out: Option<Box<dyn Write + Send>>,
    /// The part that comes next, and those that are ready.
    next: usize,
    ready: std::collections::BTreeMap<usize, String>,
}

impl Texts<'_> {
    /// Writes the parts whose turn it is.
    fn write(&mut self) -> std::io::Result<()> {
        if self.out.is_none() {
            let mut o: Box<dyn Write + Send> = match self.file {
                Some(f) => Box::new(std::fs::File::create(f)?),
                None => Box::new(std::io::stdout()),
            };
            o.write_all(self.head.as_bytes())?;
            self.out = Some(o);
        }
        while let (Some(o), Some(t)) = (&mut self.out, self.ready.remove(&self.next)) {
            o.write_all(t.as_bytes())?;
            self.next += 1;
        }
        Ok(())
    }
}
