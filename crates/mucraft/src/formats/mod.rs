//! Non-PDF document formats rendered through the same device model:
//! images (JPEG, PNG, JPEG 2000, JBIG2, TIFF, GIF, BMP, JPEG XR) and
//! comic-book archives (CBZ), SVG, XPS, EPUB, FictionBook and HTML.
//! `AnyDocument` opens any supported file by content.

pub mod epub;
mod entities;
pub mod html;
mod htmltree;
pub mod image_doc;
pub mod markdown;
pub mod office;
mod palm;
pub mod ps;
pub mod svg;
pub mod svg_filter;
pub mod web;
pub mod xml;
pub mod xps;
pub mod zip;

use crate::codec::par_bands;
use crate::error::{Error, Result};
use crate::font::outline::OutlineSink;
use crate::geom::{IRect, Matrix, Rect};
use crate::pdf::document::Document;
use crate::raster::path::Path;
use crate::raster::pixmap::Pixmap;
use crate::render::cache::DocCaches;
use crate::render::device::{Device, GlyphPos, PaintState, TextRun};
use crate::render::draw::DrawDevice;
use crate::render::font::{FontProgram, PdfFont};
use crate::render::image::Image;
use std::sync::Arc;

/// How documents that have no pages of their own (books, web pages, Markdown,
/// plain text) are put on pages. What is not given is as usual for them.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Flow {
    /// The size of the paper, in points.
    pub size: Option<(f32, f32)>,
    /// Its margins: top, right, bottom, left.
    pub margin: [Option<f32>; 4],
    /// The size that the document's own `@page` rules ask for goes before.
    pub prefer_css: bool,
    /// The size of ordinary text, in points.
    pub font_size: Option<f32>,
    /// Style rules that come after those of the document.
    pub css: String,
    /// The document's own style rules are left out.
    pub plain: bool,
    /// Sheets as Chromium makes them: they lie the way that the rules say,
    /// also when their size is given, and are 300ths of an inch large.
    pub chromium: bool,
    /// How large everything is drawn, 1 being as usual (web pages only, as
    /// all that follows).
    pub scale: Option<f32>,
    /// Rules for screens apply, not those for paper.
    pub screen: bool,
    /// Those for paper apply while scripts run, too, which see a screen
    /// otherwise.
    pub paper_scripts: bool,
    /// What media rules find: `prefers-color-scheme` and `dark`, say.
    pub features: Vec<(String, String)>,
    /// The background of the page itself is left out.
    pub no_canvas: bool,
    /// Pages of HTML that go into the margins of every page, at the top and
    /// at the bottom. Elements of the classes `date`, `title`, `url`,
    /// `pageNumber` and `totalPages` get these values.
    pub header: String,
    pub footer: String,
    pub url: String,
    /// All on one page as high as is needed, but at least so many points.
    pub one_page: Option<f32>,
    /// Headings do not become bookmarks.
    pub no_outline: bool,
    /// What `@page` rules say does not count.
    pub no_page_rules: bool,
    /// The element whose place is asked for, as a CSS selector.
    pub pick: String,
    /// Reads the files that the page names, before those beside it.
    pub load: Option<Loader>,

    // Of documents with pages of their own:
    /// The size of all their pages, in points.
    pub sheet: Option<(f32, f32)>,
    /// The paper sideways.
    pub landscape: bool,
    /// What opens a protected document.
    pub password: String,
    /// Each sheet of a spreadsheet on one page.
    pub whole_sheets: bool,
    /// Changes that were tracked are marked, not accepted.
    pub tracked: bool,
    /// With the slides that are hidden.
    pub hidden_slides: bool,
    /// With pages for the notes to slides, or with these only.
    pub notes: bool,
    pub only_notes: bool,
    /// With the transitions between slides.
    pub motion: bool,
    /// Comments become annotations.
    pub comments: bool,
    /// Comments are printed beside the page.
    pub margin_comments: bool,
    /// Form fields can be filled.
    pub fields: bool,
    /// The document's own bookmarks have their names in the PDF file, too.
    pub places: bool,
    /// Page numbers in tables of contents are those that the pages have.
    pub indexes: bool,
    /// Without the empty pages that let a section start on the right side.
    pub no_blank: bool,
    /// How the reader's dates and numbers look: `de-DE`, say.
    pub locale: String,
}

/// Reads a file by its address as a page has it, from any thread. It is not
/// used any more when the document is open.
#[derive(Clone)]
pub struct Loader(pub Arc<LoadFn>);

/// What a [`Loader`] calls.
pub type LoadFn = dyn Fn(&str) -> Option<Vec<u8>> + Send + Sync;

impl PartialEq for Loader {
    fn eq(&self, o: &Loader) -> bool {
        Arc::ptr_eq(&self.0, &o.0)
    }
}

impl std::fmt::Debug for Loader {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Loader")
    }
}

impl Flow {
    /// Whether documents that say nothing of paper are for Letter.
    fn letter(&self) -> bool {
        office::locale::find(&self.locale).is_some_and(|l| l.letter)
    }

    /// The size of a page that has this size of its own.
    pub fn paper(&self, own: (f32, f32)) -> (f32, f32) {
        let (w, h) = self.sheet.unwrap_or(own);
        if self.landscape { (w.max(h), w.min(h)) } else { (w, h) }
    }
}

/// A paginated non-PDF document.
pub trait PagedDocument: Send + Sync {
    fn format(&self) -> &'static str;
    fn page_count(&self) -> usize;
    /// Page size in points.
    fn page_size(&self, page: usize) -> (f32, f32);
    /// Draws a page; `ctm` maps page space (points, y down, origin at the
    /// top-left) to device space.
    fn run_page(&self, page: usize, dev: &mut dyn Device, ctm: &Matrix);
    fn page_text(&self, _page: usize) -> String {
        String::new()
    }
    /// The links on a page.
    fn links(&self, _page: usize) -> Vec<Link> {
        Vec::new()
    }
    /// Its headings in order, for an outline.
    fn headings(&self) -> Vec<Heading> {
        Vec::new()
    }
    fn info(&self) -> Info {
        Info::default()
    }
    /// The form fields on a page, when it was opened to have them.
    fn fields(&self, _page: usize) -> Vec<Field> {
        Vec::new()
    }
    /// The comments on a page and where they belong.
    fn comments(&self, _page: usize) -> Vec<((f32, f32), Arc<Comment>)> {
        Vec::new()
    }
    /// The bookmarks of the document itself, when it was opened to have
    /// them: names, pages and heights.
    fn places(&self) -> Vec<(String, usize, f32)> {
        Vec::new()
    }
    /// How a page comes up in a slide show.
    fn motion(&self, _page: usize) -> Option<Motion> {
        None
    }
    /// Fonts that it asks for and that are not there, nor any that is as
    /// wide.
    fn missing_fonts(&self) -> Vec<String> {
        Vec::new()
    }
    /// Caches that rendering its pages may share.
    fn caches(&self) -> Option<&DocCaches> {
        None
    }
}

/// An area of a page (in points, y down) that leads somewhere.
#[derive(Clone, Debug, PartialEq)]
pub struct Link {
    pub rect: Rect,
    pub target: Target,
}

/// What someone wrote about a document.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct Comment {
    pub author: String,
    /// As ISO 8601 has it.
    pub date: String,
    pub text: String,
}

/// A form field on a page.
#[derive(Clone, Debug, PartialEq)]
pub struct Field {
    pub rect: Rect,
    pub name: String,
    pub kind: FieldKind,
    /// Empty for a box that is not ticked.
    pub value: String,
    pub options: Vec<String>,
    pub hint: String,
    /// The most characters it takes.
    pub most: Option<u32>,
    /// Of the text, in points.
    pub size: f32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum FieldKind {
    Text { lines: bool },
    Check,
    /// One of the options, or with `edit` something else, too.
    Choice { edit: bool },
}

impl Default for FieldKind {
    fn default() -> Self {
        FieldKind::Text { lines: false }
    }
}

/// A transition in the words of PDF (ISO 32000-1, table 162).
#[derive(Clone, Debug, PartialEq, Default)]
pub struct Motion {
    pub style: &'static str,
    pub seconds: f32,
    /// Which way lines lie, whether it goes in or out, and the direction in
    /// degrees.
    pub lines: Option<&'static str>,
    pub inward: Option<bool>,
    pub angle: Option<i64>,
    /// After how many seconds the next page comes by itself.
    pub wait: Option<f32>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Target {
    Uri(String),
    /// A height on a page of the document.
    Page(usize, f32),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Heading {
    pub title: String,
    /// From 1.
    pub level: u8,
    pub page: usize,
    pub y: f32,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Info {
    pub title: String,
    pub author: String,
    pub subject: String,
    pub keywords: String,
}

pub enum AnyDocument {
    Pdf(Document),
    Other(Box<dyn PagedDocument>),
}

impl AnyDocument {
    pub fn open(path: impl AsRef<std::path::Path>) -> Result<AnyDocument> {
        Self::open_with(path, &Flow::default())
    }

    /// The same, saying how documents without pages are put on them.
    pub fn open_with(path: impl AsRef<std::path::Path>, flow: &Flow) -> Result<AnyDocument> {
        let p = path.as_ref();
        let data = crate::util::file::read(p)?;
        let ext = p.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
        Self::from_shared_in(data, &ext, p.parent().map(|d| d.to_path_buf()), flow)
    }

    /// Detects the format from content (falling back to the extension).
    pub fn from_bytes(data: Vec<u8>, ext: &str) -> Result<AnyDocument> {
        Self::from_bytes_in(data, ext, None)
    }

    /// Like [`from_bytes`](Self::from_bytes); `dir` is where an HTML file's
    /// linked resources are.
    pub fn from_bytes_in(data: Vec<u8>, ext: &str, dir: Option<std::path::PathBuf>) -> Result<AnyDocument> {
        Self::from_shared_in(Arc::from(data), ext, dir, &Flow::default())
    }

    /// [`from_bytes_in`](Self::from_bytes_in) for data that is shared, and
    /// with what [`open_with`](Self::open_with) takes.
    pub fn from_shared_in(data: Arc<[u8]>, ext: &str, dir: Option<std::path::PathBuf>, flow: &Flow) -> Result<AnyDocument> {
        let head = data[..data.len().min(1024)].to_vec();
        if ps::is_ps(&data) {
            return ps::open(&data).map(AnyDocument::Pdf);
        }
        let is_pdf = head.windows(5).any(|w| w == b"%PDF-") || ext == "pdf";
        if is_pdf {
            return Document::from_shared(data).map(AnyDocument::Pdf);
        }
        let shared = data;
        if zip::Zip::is_zip(&shared) {
            let z = zip::Zip::open(shared.clone()).ok_or_else(|| Error::Syntax("bad zip archive".into()))?;
            // They have a container like books.
            if office::is_hwpx(&z) {
                return Ok(AnyDocument::Other(office::open_hwpx(z, flow)?));
            }
            if office::is_uof2(&z) {
                return Ok(AnyDocument::Other(office::open_uof2(z, flow)?));
            }
            if office::is_cdr(&z) {
                return Ok(AnyDocument::Other(office::open_cdr(z, flow)?));
            }
            if z.find("META-INF/container.xml").is_some() || z.find("mimetype").and_then(|e| z.read(e)).map(|m| m.starts_with(b"application/epub")).unwrap_or(false) {
                return Ok(AnyDocument::Other(epub::open(z, flow)?));
            }
            if z.find("FixedDocumentSequence.fdseq").is_some() || z.entries.iter().any(|e| e.name.ends_with(".fdseq") || e.name.ends_with(".fpage")) {
                return Ok(AnyDocument::Other(xps::XpsDocument::open(z)?));
            }
            if office::is_office(&z) {
                return Ok(AnyDocument::Other(office::open(z, flow)?));
            }
            if office::odf::is_odf(&z) {
                return Ok(AnyDocument::Other(office::odf::open(z, flow)?));
            }
            if office::is_iwork(&z) && ext != "cbz" {
                return Ok(AnyDocument::Other(office::open_iwork(z, flow)?));
            }
            // A zipped FictionBook (.fb2.zip).
            if let Some(e) = z.entries.iter().find(|e| e.name.to_ascii_lowercase().ends_with(".fb2")) {
                if let Some(d) = z.read(e) {
                    return Ok(AnyDocument::Other(Box::new(epub::open_fb2(&d, flow)?)));
                }
            }
            // Documents of other programs have pictures in them, too.
            if let Some(what) = image_doc::not_pictures(&z).filter(|_| ext != "cbz") {
                return Err(Error::Unsupported(what.into()));
            }
            return Ok(AnyDocument::Other(Box::new(image_doc::ImageDocument::from_zip(z)?)));
        }
        if let Some(b) = palm::open(&shared, flow) {
            return Ok(AnyDocument::Other(Box::new(b?)));
        }
        let text_head = String::from_utf8_lossy(&head);
        let lower = text_head.to_ascii_lowercase();
        if office::is_uof(&text_head) {
            return Ok(AnyDocument::Other(office::open_uof(&shared, flow)?));
        }
        if office::odf::is_flat(&text_head) || office::odf::is_math(&text_head) {
            return Ok(AnyDocument::Other(office::odf::open_flat(&shared, flow)?));
        }
        if lower.contains("<fictionbook") || ext == "fb2" {
            return Ok(AnyDocument::Other(Box::new(epub::open_fb2(&shared, flow)?)));
        }
        let html_ext = matches!(ext, "html" | "htm" | "xhtml" | "xht");
        if html_ext || (!lower.contains("<svg") && (lower.contains("<!doctype html") || lower.contains("<html"))) {
            return Ok(AnyDocument::Other(Box::new(web::open_html(&shared, dir, flow)?)));
        }
        if text_head.contains("<svg") || ext == "svg" {
            return Ok(AnyDocument::Other(svg::SvgDocument::parse(&shared)?));
        }
        if let Some(d) = office::open_old(&shared, ext, flow) {
            return d.map(AnyDocument::Other);
        }
        if let Some(d) = office::open_drawing(&shared, ext) {
            return Ok(AnyDocument::Other(d));
        }
        if let Some(i) = image_doc::ImageDocument::open(&shared, ext) {
            return Ok(AnyDocument::Other(Box::new(i)));
        }
        if office::plain::is_text(&shared, ext) {
            if matches!(ext, "md" | "markdown") {
                let html = markdown::to_html(&office::plain::decode(&shared));
                return Ok(AnyDocument::Other(Box::new(web::open_html(html.as_bytes(), dir, flow)?)));
            }
            return Ok(AnyDocument::Other(office::plain::open(&shared, flow)?));
        }
        Err(Error::Unsupported("unknown document format".into()))
    }

    /// Fonts that it asks for and that are not there.
    pub fn missing_fonts(&self) -> Vec<String> {
        match self {
            AnyDocument::Pdf(_) => Vec::new(),
            AnyDocument::Other(d) => d.missing_fonts(),
        }
    }

    pub fn page_count(&self) -> usize {
        match self {
            AnyDocument::Pdf(d) => d.page_count(),
            AnyDocument::Other(d) => d.page_count(),
        }
    }

    pub fn format(&self) -> &'static str {
        match self {
            AnyDocument::Pdf(_) => "PDF",
            AnyDocument::Other(d) => d.format(),
        }
    }

    pub fn page_size(&self, i: usize) -> (f32, f32) {
        match self {
            AnyDocument::Pdf(d) => d.page(i).map(|p| p.size()).unwrap_or((0.0, 0.0)),
            AnyDocument::Other(d) => d.page_size(i),
        }
    }

    pub fn render(&self, i: usize, opts: &crate::RenderOptions) -> Result<Pixmap> {
        self.render_in(i, opts, Vec::new())
    }

    /// [`render`](Self::render) into the memory of an earlier pixmap.
    pub fn render_in(&self, i: usize, opts: &crate::RenderOptions, buf: Vec<u8>) -> Result<Pixmap> {
        match self {
            AnyDocument::Pdf(d) => crate::render::render_page_in(&d.page(i)?, opts, buf),
            AnyDocument::Other(d) => {
                if i >= d.page_count() {
                    return Err(Error::PageRange(i));
                }
                let (w, h) = d.page_size(i);
                let z = opts.zoom;
                // Turned clockwise, the page's corner is elsewhere.
                let (m, w, h) = match opts.rotate.rem_euclid(360) / 90 {
                    1 => (Matrix::new(0.0, z, -z, 0.0, h * z, 0.0), h, w),
                    2 => (Matrix::new(-z, 0.0, 0.0, -z, w * z, h * z), w, h),
                    3 => (Matrix::new(0.0, -z, z, 0.0, 0.0, w * z), h, w),
                    _ => (Matrix::scale(z, z), w, h),
                };
                let ir = IRect::new(0, 0, (w * z).ceil().max(1.0) as i32, (h * z).ceil().max(1.0) as i32);
                let pix = if opts.alpha { Pixmap::filled_in(buf, ir, 4, true, 0) } else { Pixmap::filled_in(buf, ir, 3, false, 255) };
                let mut dev = DrawDevice::new(pix, d.caches());
                d.run_page(i, &mut dev, &m);
                Ok(dev.finish())
            }
        }
    }

    /// Draws a page on a device, in points with y down.
    pub fn run_page(&self, i: usize, dev: &mut dyn Device) -> Result<()> {
        match self {
            AnyDocument::Pdf(d) => {
                let page = d.page(i)?;
                let (ctm, _) = crate::render::page_transform(&page, 1.0, 0);
                crate::render::run_page(&page, dev, ctm, true);
            }
            AnyDocument::Other(d) if i < d.page_count() => d.run_page(i, dev, &Matrix::IDENTITY),
            AnyDocument::Other(_) => return Err(Error::PageRange(i)),
        }
        Ok(())
    }

    /// Where a text is on a page, in points with y down: see
    /// [`find`](crate::text::find).
    pub fn search(&self, i: usize, needle: &str, ignore_case: bool) -> Result<Vec<Vec<[f32; 8]>>> {
        Ok(crate::text::find(&crate::text::page::chars(self, i)?, needle, ignore_case))
    }

    pub fn text(&self, i: usize) -> String {
        match self {
            AnyDocument::Pdf(d) => d.page(i).map(|p| crate::text::extract_text(&p)).unwrap_or_default(),
            AnyDocument::Other(d) => d.page_text(i),
        }
    }
}

// ---------------------------------------------------------------------------
// Shared helpers

/// Builds an image from 8-bit pixels with 1 (gray), 2 (gray+alpha), 3 (RGB)
/// or 4 (RGBA) channels.
pub fn image_from_pixels(w: u32, h: u32, channels: u8, px: Vec<u8>) -> Image {
    let n = w as usize * h as usize;
    let mut px = px;
    px.resize(n * channels as usize, 0);
    let over = |c: u8, a: u8| ((c as u32 * a as u32 + 127) / 255) as u8;
    let data = match channels {
        1 | 3 => px,
        2 => px.chunks_exact(2).flat_map(|p| [over(p[0], p[1]), over(p[0], p[1]), over(p[0], p[1]), p[1]]).collect(),
        _ => {
            par_bands(&mut px, 4, 1 << 17, |_, band| {
                for p in band.chunks_exact_mut(4) {
                    let a = p[3];
                    if a != 255 {
                        p.copy_from_slice(&[over(p[0], a), over(p[1], a), over(p[2], a), a]);
                    }
                }
            });
            px
        }
    };
    Image { w, h, n: if channels % 2 == 0 { 4 } else { channels }, gray: channels == 1, data: Arc::new(data), interpolate: true, file: None, extra: None }
}

/// A glyph of a given size with its origin at `(x, y)`, where y points down.
pub(crate) fn glyph_at(gid: u32, c: char, size: f32, x: f32, y: f32, ctm: &Matrix) -> GlyphPos {
    GlyphPos { code: c as u32, gid, len: 1, trm: Matrix::new(size, 0.0, 0.0, -size, x, y).concat(ctm), adv: 0.0 }
}

struct Flip<'a>(&'a mut Path);

impl OutlineSink for Flip<'_> {
    fn move_to(&mut self, x: f32, y: f32) {
        self.0.move_to(x, -y)
    }
    fn line_to(&mut self, x: f32, y: f32) {
        self.0.line_to(x, -y)
    }
    fn quad_to(&mut self, a: f32, b: f32, x: f32, y: f32) {
        self.0.quad_to(a, -b, x, -y)
    }
    fn curve_to(&mut self, a: f32, b: f32, c: f32, d: f32, x: f32, y: f32) {
        self.0.curve_to(a, -b, c, -d, x, -y)
    }
    fn close(&mut self) {
        self.0.close()
    }
}

/// A font program plus a glyph outline cache, for drawing text as paths.
pub struct TextFont {
    pub prog: Arc<FontProgram>,
    /// The same font for text runs.
    pub font: Arc<PdfFont>,
    m: Matrix,
    cache: std::sync::Mutex<std::collections::HashMap<u32, Arc<Path>>>,
}

impl TextFont {
    pub fn new(prog: Arc<FontProgram>) -> TextFont {
        let m = prog.matrix();
        TextFont { font: Arc::new(PdfFont::from_program(Some(prog.clone()))), prog, m, cache: Default::default() }
    }

    pub fn gid(&self, c: char) -> u32 {
        self.prog.lookup_unicode(c as u32).unwrap_or(0)
    }

    /// The glyph for a character, `None` when the font lacks it (in Type 1
    /// and CFF fonts glyph 0 can be a real glyph).
    pub fn lookup(&self, c: char) -> Option<u32> {
        self.prog.lookup_unicode(c as u32)
    }

    /// Advance of a glyph in em units.
    pub fn advance(&self, gid: u32) -> f32 {
        self.prog.advance(gid).map(|a| a * self.m.a).unwrap_or(0.5)
    }

    /// Outline in em units with y pointing down.
    pub fn outline(&self, gid: u32) -> Arc<Path> {
        if let Some(p) = self.cache.lock().unwrap().get(&gid) {
            return p.clone();
        }
        let mut raw = Path::new();
        self.prog.glyph_outline(gid, &mut raw);
        raw.transform(&self.m);
        let mut flipped = Path::new();
        let mut f = Flip(&mut flipped);
        // Re-emit with y flipped.
        let mut pi = 0;
        for v in &raw.verbs {
            use crate::raster::path::Verb;
            match v {
                Verb::Move => {
                    f.move_to(raw.pts[pi].x, raw.pts[pi].y);
                    pi += 1;
                }
                Verb::Line => {
                    f.line_to(raw.pts[pi].x, raw.pts[pi].y);
                    pi += 1;
                }
                Verb::Quad => {
                    f.quad_to(raw.pts[pi].x, raw.pts[pi].y, raw.pts[pi + 1].x, raw.pts[pi + 1].y);
                    pi += 2;
                }
                Verb::Cubic => {
                    f.curve_to(raw.pts[pi].x, raw.pts[pi].y, raw.pts[pi + 1].x, raw.pts[pi + 1].y, raw.pts[pi + 2].x, raw.pts[pi + 2].y);
                    pi += 3;
                }
                Verb::Close => f.close(),
            }
        }
        let p = Arc::new(flipped);
        self.cache.lock().unwrap().insert(gid, p.clone());
        p
    }

    /// Draws a string with its baseline origin at (x, y) in page space;
    /// returns the advance.
    pub fn draw(&self, dev: &mut dyn Device, text: &str, x: f32, y: f32, size: f32, ctm: &Matrix, ps: &PaintState) -> f32 {
        let mut pen = 0f32;
        let mut run = TextRun { font: self.font.clone(), glyphs: Vec::new(), wmode: 0 };
        for c in text.chars() {
            let g = self.gid(c);
            run.glyphs.push(glyph_at(g, c, size, x + pen, y, ctm));
            pen += self.advance(g) * size;
        }
        dev.fill_text(&run, ps);
        pen
    }

    pub fn measure(&self, text: &str, size: f32) -> f32 {
        text.chars().map(|c| self.advance(self.gid(c)) * size).sum()
    }
}

/// Loads a system font for a CSS-like family/weight/style.
pub fn system_font(family: &str, bold: bool, italic: bool) -> Option<Arc<TextFont>> {
    use crate::render::fontsub::{load, Family, SubstKey};
    let f = family.to_ascii_lowercase();
    let fam = if f.contains("mono") || f.contains("courier") || f.contains("consol") {
        Family::Mono
    } else if f.contains("serif") && !f.contains("sans") || f.contains("times") || f.contains("georgia") || f.contains("roman") {
        Family::Serif
    } else {
        Family::Sans
    };
    // Prefer TrueType/OpenType families with wide Unicode coverage for these formats.
    let prog = load(SubstKey { family: fam, bold, italic })?;
    Some(Arc::new(TextFont::new(prog)))
}
