//! The C interface of MuCraft: `include/mucraft.h` says what everything is.
//!
//! Nothing is decided here. Pointers become references, strings are checked,
//! errors become numbers with a text, and panics stay inside.

#[path = "../../mucraft-cli/src/alloc.rs"]
mod alloc;

use engine::ops::{self, File, Stage};
use engine::output::{raster, svg, write_pdf_watched};
use engine::formats::Loader;
use engine::util::json::Json;
use engine::util::stop;
use engine::{AnyDocument, Error, Flow, Pixmap, RenderOptions};
use std::any::Any;
use std::cell::RefCell;
use std::ffi::{c_char, c_void, CStr, CString};
use std::panic::{catch_unwind, resume_unwind, AssertUnwindSafe};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{mpsc, Arc, Once};
use std::time::Duration;

#[global_allocator]
static ALLOC: alloc::Alloc = alloc::Alloc;

const ABI_VERSION: u32 = 0x0001_0001;

const SYNTAX: i32 = 1;
const IO: i32 = 2;
const PASSWORD: i32 = 3;
const UNSUPPORTED: i32 = 4;
const PAGE: i32 = 5;
const OTHER: i32 = 6;
const ARGUMENT: i32 = 7;
const PANIC: i32 = 8;
const CANCELLED: i32 = 9;

struct Failure(i32, String);
type Res<T> = Result<T, Failure>;

impl From<Error> for Failure {
    fn from(e: Error) -> Failure {
        let code = match e {
            Error::Syntax(_) => SYNTAX,
            Error::Io(_) => IO,
            Error::Password => PASSWORD,
            Error::Unsupported(_) => UNSUPPORTED,
            Error::PageRange(_) => PAGE,
            Error::Other(_) => OTHER,
        };
        Failure(code, e.to_string())
    }
}

fn wrong(text: impl Into<String>) -> Failure {
    Failure(ARGUMENT, text.into())
}

thread_local! {
    static LAST: RefCell<CString> = RefCell::default();
}

/// Runs what a function does and makes a number of how it ended.
fn guard(f: impl FnOnce() -> Res<()>) -> i32 {
    // Panics are told to the caller, not to the standard error of its
    // program.
    static QUIET: Once = Once::new();
    QUIET.call_once(|| std::panic::set_hook(Box::new(|_| {})));
    let said = |p: Box<dyn Any + Send>| p.downcast_ref::<String>().cloned().or_else(|| p.downcast_ref::<&str>().map(|s| s.to_string())).unwrap_or_default();
    let Failure(code, text) = match catch_unwind(AssertUnwindSafe(f)) {
        Ok(Ok(())) => return 0,
        Ok(Err(e)) => e,
        Err(p) => Failure(PANIC, format!("a mistake in MuCraft: {}", said(p))),
    };
    let text = CString::new(text.replace('\0', " ")).unwrap_or_default();
    // A thread that is about to end may have none any more.
    let _ = LAST.try_with(|l| *l.borrow_mut() = text);
    code
}

/// Runs something on a stack that is large enough for any document,
/// whatever the caller's thread has.
fn deep<R: Send>(f: impl FnOnce() -> R + Send) -> Res<R> {
    std::thread::scope(|s| {
        let t = std::thread::Builder::new().name("mucraft".into()).stack_size(64 << 20).spawn_scoped(s, f).map_err(|e| Failure(IO, format!("no thread: {e}")))?;
        Ok(t.join().unwrap_or_else(|p| resume_unwind(p)))
    })
}

type Progress = Option<extern "C" fn(*mut c_void, u32, u32) -> i32>;

/// The same for work that tells how far it is: the caller hears it on its
/// own thread.
fn deep_watched<R: Send>(progress: Progress, user: *mut c_void, f: impl FnOnce(engine::Watch) -> Res<R> + Send) -> Res<R> {
    let Some(progress) = progress else { return deep(|| f(&|_, _| true))? };
    let stop = &AtomicBool::new(false);
    std::thread::scope(|s| {
        let (tx, rx) = mpsc::channel();
        let work = move || {
            f(&|done, total| {
                let _ = tx.send((done, total));
                !stop.load(Relaxed)
            })
        };
        let t = std::thread::Builder::new().name("mucraft".into()).stack_size(64 << 20).spawn_scoped(s, work).map_err(|e| Failure(IO, format!("no thread: {e}")))?;
        let mut last = None;
        for (done, total) in rx {
            // Threads that work side by side may be heard out of order.
            if last < Some(done) && !stop.load(Relaxed) {
                last = Some(done);
                if progress(user, done as u32, total as u32) != 0 {
                    stop.store(true, Relaxed);
                }
            }
        }
        let made = t.join().unwrap_or_else(|p| resume_unwind(p));
        if stop.load(Relaxed) { Err(Failure(CANCELLED, "cancelled".into())) } else { made }
    })
}

/// The same for work that cannot say how far it is: the caller is asked now
/// and then whether to go on.
fn deep_asking<R: Send>(progress: Progress, user: *mut c_void, f: impl FnOnce() -> R + Send) -> Res<R> {
    let Some(progress) = progress else { return deep(f) };
    let flag = stop::Flag::default();
    std::thread::scope(|s| {
        let (ends, ended) = mpsc::channel::<()>();
        let mine = flag.clone();
        let work = move || {
            let _ends = ends;
            stop::watched(&mine, f)
        };
        let t = std::thread::Builder::new().name("mucraft".into()).stack_size(64 << 20).spawn_scoped(s, work).map_err(|e| Failure(IO, format!("no thread: {e}")))?;
        loop {
            if progress(user, 0, 0) != 0 {
                flag.store(true, Relaxed);
                break;
            }
            if ended.recv_timeout(Duration::from_millis(50)) != Err(mpsc::RecvTimeoutError::Timeout) {
                break;
            }
        }
        t.join().unwrap_or_else(|p| resume_unwind(p)).map_err(|_| Failure(CANCELLED, "cancelled".into()))
    })
}

/// # Safety
/// `p` is null or points to a `T` that lives as long as the call.
unsafe fn given<'a, T>(p: *const T, what: &str) -> Res<&'a T> {
    p.as_ref().ok_or_else(|| wrong(format!("{what} is NULL")))
}

/// # Safety
/// `p` is null or points to where a `T` can be written.
unsafe fn put<T>(p: *mut T, v: T) -> Res<()> {
    if p.is_null() {
        return Err(wrong("the place for the result is NULL"));
    }
    p.write(v);
    Ok(())
}

/// # Safety
/// `p` is null or a string that ends with a zero byte.
unsafe fn text<'a>(p: *const c_char, what: &str) -> Res<Option<&'a str>> {
    if p.is_null() {
        return Ok(None);
    }
    CStr::from_ptr(p).to_str().map(Some).map_err(|_| wrong(format!("{what} is not UTF-8")))
}

/// # Safety
/// As for [`text`].
unsafe fn needed<'a>(p: *const c_char, what: &str) -> Res<&'a str> {
    text(p, what)?.ok_or_else(|| wrong(format!("{what} is NULL")))
}

/// # Safety
/// `p` points to `len` bytes, or is null and `len` 0.
unsafe fn bytes<'a>(p: *const u8, len: usize) -> Res<&'a [u8]> {
    match (p.is_null(), len) {
        (_, 0) => Ok(&[]),
        (true, _) => Err(wrong("the data is NULL")),
        _ => Ok(std::slice::from_raw_parts(p, len)),
    }
}

#[repr(C)]
pub struct MuBuf {
    data: *mut u8,
    len: usize,
}

impl From<Vec<u8>> for MuBuf {
    fn from(v: Vec<u8>) -> MuBuf {
        let len = v.len();
        MuBuf { data: if len == 0 { std::ptr::null_mut() } else { Box::into_raw(v.into_boxed_slice()).cast() }, len }
    }
}

impl From<String> for MuBuf {
    fn from(s: String) -> MuBuf {
        s.into_bytes().into()
    }
}

#[no_mangle]
pub extern "C" fn mucraft_abi_version() -> u32 {
    ABI_VERSION
}

#[no_mangle]
pub extern "C" fn mucraft_version() -> *const c_char {
    concat!(env!("CARGO_PKG_VERSION"), "\0").as_ptr().cast()
}

#[no_mangle]
pub extern "C" fn mucraft_last_error() -> *const c_char {
    LAST.try_with(|l| l.borrow().as_ptr()).unwrap_or(c"".as_ptr())
}

/// # Safety
/// `buf` is null or a buffer of this library that nobody uses any more.
#[no_mangle]
pub unsafe extern "C" fn mucraft_buf_free(buf: *mut MuBuf) {
    guard(|| {
        if let Some(b) = buf.as_mut().filter(|b| !b.data.is_null()) {
            drop(Box::from_raw(std::ptr::slice_from_raw_parts_mut(b.data, b.len)));
            *b = MuBuf { data: std::ptr::null_mut(), len: 0 };
        }
        Ok(())
    });
}

// ---------------------------------------------------------------------------
// Documents

pub struct Doc {
    doc: AnyDocument,
    name: String,
}

impl Doc {
    /// The pages that a selection names, once they can be read.
    fn pages(&self, spec: Option<&str>) -> Res<Vec<usize>> {
        self.open()?;
        ops::select::pages(spec.unwrap_or("all"), self.doc.page_count()).map_err(|e| Failure(PAGE, e))
    }

    fn open(&self) -> Res<()> {
        match &self.doc {
            AnyDocument::Pdf(d) if d.pages_need_password() => Err(Failure(PASSWORD, "the document needs a password".into())),
            _ => Ok(()),
        }
    }

    fn pdf(&self) -> Res<&engine::Document> {
        match &self.doc {
            AnyDocument::Pdf(d) => Ok(d),
            _ => Err(Failure(UNSUPPORTED, "only PDF files have this; convert the document first".into())),
        }
    }
}

/// How a document is opened, from JSON.
fn flow(options: Option<&str>) -> Res<Flow> {
    let mut f = Flow::default();
    let Some(options) = options.filter(|o| !o.trim().is_empty()) else { return Ok(f) };
    let Json::Obj(given) = Json::parse(options).map_err(|e| wrong(format!("options: {e}")))? else { return Err(wrong("options must be a JSON object")) };
    let (mut width, mut height) = (None, None);
    for (name, v) in &given {
        let bad = |want: &str| wrong(format!("options: \"{name}\" must be {want}"));
        let number = |v: &Json| v.as_num().filter(|n| (0.0..100_000.0).contains(n)).map(|n| n as f32).ok_or_else(|| bad("a number of points"));
        let flag = || v.as_bool().ok_or_else(|| bad("true or false"));
        let string = || v.as_str().map(|s| s.to_string()).ok_or_else(|| bad("a string"));
        if *v == Json::Null {
            continue;
        }
        match name.as_str() {
            "password" => f.password = string()?,
            "width" => width = Some(number(v)?),
            "height" => height = Some(number(v)?),
            "margin" => match v.as_arr() {
                None => f.margin = [Some(number(v)?); 4],
                Some([a, b, c, d]) => f.margin = [Some(number(a)?), Some(number(b)?), Some(number(c)?), Some(number(d)?)],
                Some(_) => return Err(bad("a number or four of them")),
            },
            "fontSize" => f.font_size = Some(number(v)?),
            "css" => f.css = string()?,
            "plain" => f.plain = flag()?,
            "screen" => f.screen = flag()?,
            "landscape" => f.landscape = flag()?,
            "locale" => f.locale = string()?,
            "comments" => f.comments = flag()?,
            "notes" => f.notes = flag()?,
            "hiddenSlides" => f.hidden_slides = flag()?,
            "trackedChanges" => f.tracked = flag()?,
            _ => return Err(wrong(format!("there is no option \"{name}\""))),
        }
    }
    f.size = match (width, height) {
        (None, None) => None,
        (Some(w), Some(h)) if w > 0.0 && h > 0.0 => Some((w, h)),
        _ => return Err(wrong("options: width and height go together")),
    };
    Ok(f)
}

/// A handle for a document that has just been opened.
unsafe fn opened(doc: AnyDocument, name: &str, password: &str, out: *mut *const Doc) -> Res<()> {
    if let AnyDocument::Pdf(d) = &doc {
        if d.needs_password() && !password.is_empty() && !d.authenticate(password) {
            return Err(Error::Password.into());
        }
    }
    let name = name.rsplit(['/', '\\']).next().unwrap_or("").to_string();
    put(out, Arc::into_raw(Arc::new(Doc { doc, name })))
}

/// # Safety
/// `path` and `options` are null or strings; a document can be written to
/// `doc`.
#[no_mangle]
pub unsafe extern "C" fn mucraft_doc_open(path: *const c_char, options: *const c_char, doc: *mut *const Doc) -> i32 {
    guard(|| {
        let (path, f) = (needed(path, "path")?, flow(text(options, "options")?)?);
        let made = deep(|| AnyDocument::open_with(path, &f))??;
        opened(made, path, &f.password, doc)
    })
}

/// # Safety
/// `data` points to `len` bytes; the others are as for `mucraft_doc_open`.
#[no_mangle]
pub unsafe extern "C" fn mucraft_doc_open_memory(data: *const u8, len: usize, name: *const c_char, options: *const c_char, doc: *mut *const Doc) -> i32 {
    guard(|| {
        let (data, name, f) = (bytes(data, len)?, text(name, "name")?.unwrap_or(""), flow(text(options, "options")?)?);
        let ext = name.rsplit_once('.').map_or(name, |n| n.1).to_ascii_lowercase();
        let made = deep(|| AnyDocument::from_shared_in(Arc::from(data), &ext, None, &f))??;
        opened(made, name, &f.password, doc)
    })
}

/// Reads a file that a page names; the caller fills the buffer with
/// `mucraft_buf_set` and returns 1, or 0 when there is none.
type Load = Option<extern "C" fn(*mut c_void, *const c_char, *mut MuBuf) -> i32>;

#[repr(C)]
pub struct MuOpen {
    size: usize,
    user_data: *mut c_void,
    progress: Progress,
    load: Load,
}

/// The caller's way to read files.
fn loader(load: extern "C" fn(*mut c_void, *const c_char, *mut MuBuf) -> i32, user: *mut c_void) -> Loader {
    // The header says that it is called from any thread.
    let user = user as usize;
    Loader(Arc::new(move |name| {
        let name = CString::new(name).ok()?;
        let mut b = MuBuf { data: std::ptr::null_mut(), len: 0 };
        let found = load(user as *mut c_void, name.as_ptr(), &mut b);
        // SAFETY: it is empty, or `mucraft_buf_set` has made it.
        let data = if b.data.is_null() { Vec::new() } else { unsafe { Vec::from_raw_parts(b.data, b.len, b.len) } };
        (found != 0).then_some(data)
    }))
}

/// # Safety
/// `buf` points to a buffer of this library or an empty one, `data` to `len`
/// bytes.
#[no_mangle]
pub unsafe extern "C" fn mucraft_buf_set(buf: *mut MuBuf, data: *const u8, len: usize) -> i32 {
    guard(|| {
        let new = bytes(data, len)?.to_vec();
        let b = buf.as_mut().ok_or_else(|| wrong("buf is NULL"))?;
        mucraft_buf_free(b);
        *b = new.into();
        Ok(())
    })
}

/// # Safety
/// `path` and `options` are null or strings, `data` is null or points to
/// `len` bytes, `how` is null or points to as many bytes as its `size` says;
/// a document can be written to `doc`.
#[no_mangle]
pub unsafe extern "C" fn mucraft_doc_open_with(path: *const c_char, data: *const u8, len: usize, options: *const c_char, how: *const MuOpen, doc: *mut *const Doc) -> i32 {
    guard(|| {
        let mut f = flow(text(options, "options")?)?;
        let (mut user, mut progress) = (std::ptr::null_mut(), None);
        if let Some(h) = how.as_ref() {
            if h.size < std::mem::size_of::<MuOpen>() {
                return Err(wrong("MuOpen: size must be sizeof(MuOpen)"));
            }
            (user, progress) = (h.user_data, h.progress);
            f.load = h.load.map(|l| loader(l, user));
        }
        if data.is_null() && len == 0 {
            let path = needed(path, "path")?;
            let made = deep_asking(progress, user, || AnyDocument::open_with(path, &f))??;
            return opened(made, path, &f.password, doc);
        }
        let (data, name) = (bytes(data, len)?, text(path, "path")?.unwrap_or(""));
        let ext = name.rsplit_once('.').map_or(name, |n| n.1).to_ascii_lowercase();
        let made = deep_asking(progress, user, || AnyDocument::from_shared_in(Arc::from(data), &ext, None, &f))??;
        opened(made, name, &f.password, doc)
    })
}

/// # Safety
/// `doc` is null or a document that nobody uses any more.
#[no_mangle]
pub unsafe extern "C" fn mucraft_doc_free(doc: *const Doc) {
    guard(|| {
        if !doc.is_null() {
            drop(Arc::from_raw(doc));
        }
        Ok(())
    });
}

/// # Safety
/// `doc` is null or a document, `needed` null or a place for a number.
#[no_mangle]
pub unsafe extern "C" fn mucraft_doc_needs_password(doc: *const Doc, needed: *mut i32) -> i32 {
    guard(|| put(needed, given(doc, "doc")?.open().is_err() as i32))
}

/// # Safety
/// `doc` is null or a document, `password` null or a string.
#[no_mangle]
pub unsafe extern "C" fn mucraft_doc_authenticate(doc: *const Doc, password: *const c_char) -> i32 {
    guard(|| {
        let (d, password) = (given(doc, "doc")?, needed(password, "password")?);
        match &d.doc {
            AnyDocument::Pdf(d) if d.is_encrypted() && !d.authenticate(password) => Err(Error::Password.into()),
            _ => Ok(()),
        }
    })
}

/// # Safety
/// `doc` is null or a document, `count` null or a place for a number.
#[no_mangle]
pub unsafe extern "C" fn mucraft_doc_page_count(doc: *const Doc, count: *mut u32) -> i32 {
    guard(|| {
        let d = given(doc, "doc")?;
        d.open()?;
        put(count, d.doc.page_count() as u32)
    })
}

/// # Safety
/// `doc` is null or a document, `format` null or a place for a pointer.
#[no_mangle]
pub unsafe extern "C" fn mucraft_doc_format(doc: *const Doc, format: *mut *const c_char) -> i32 {
    /// The names of formats that were asked for, with their zero bytes.
    static NAMES: std::sync::Mutex<Vec<CString>> = std::sync::Mutex::new(Vec::new());
    guard(|| {
        let name = CString::new(given(doc, "doc")?.doc.format()).unwrap_or_default();
        let mut names = NAMES.lock().unwrap_or_else(|e| e.into_inner());
        let i = names.iter().position(|n| *n == name).unwrap_or(names.len());
        if i == names.len() {
            names.push(name);
        }
        // The text stays where it is when the list grows.
        put(format, names[i].as_ptr())
    })
}

/// # Safety
/// `doc` is null or a document, the others null or places for results.
#[no_mangle]
pub unsafe extern "C" fn mucraft_doc_data(doc: *const Doc, data: *mut *const u8, len: *mut usize) -> i32 {
    guard(|| {
        let d = given(doc, "doc")?.pdf()?.data();
        put(len, d.len())?;
        put(data, d.as_ptr())
    })
}

/// # Safety
/// `doc` is null or a document, `what` null or a string, `json` null or a
/// place for a buffer.
#[no_mangle]
pub unsafe extern "C" fn mucraft_doc_json(doc: *const Doc, what: *const c_char, json: *mut MuBuf) -> i32 {
    guard(|| {
        let (d, what) = (given(doc, "doc")?, needed(what, "what")?);
        d.open()?;
        let made = deep(|| -> Res<Json> {
            Ok(match what {
                "info" => ops::read::info_of(&d.doc),
                "metadata" => ops::read::metadata_of(&d.doc),
                "bookmarks" => ops::read::bookmarks_of(&d.doc),
                "attachments" => ops::read::attachments(d.pdf()?),
                "form" => ops::read::form(d.pdf()?, None),
                _ => return Err(wrong(format!("nothing is known as \"{what}\""))),
            })
        })??;
        put(json, made.to_string().into())
    })
}

/// # Safety
/// `doc` is null or a document, `pages` and `format` null or strings, `out`
/// null or a place for a buffer.
#[no_mangle]
pub unsafe extern "C" fn mucraft_doc_text(doc: *const Doc, pages: *const c_char, format: *const c_char, out: *mut MuBuf) -> i32 {
    guard(|| {
        let (d, pages, format) = (given(doc, "doc")?, text(pages, "pages")?, needed(format, "format")?);
        let pages = d.pages(pages)?;
        put(out, deep(|| engine::text::export(&d.doc, &d.name, &pages, format))??.into())
    })
}

/// # Safety
/// `doc` is null or a document, `pages` null or a string, `pdf` null or a
/// place for a buffer; `progress` takes `user_data`.
#[no_mangle]
pub unsafe extern "C" fn mucraft_doc_convert(doc: *const Doc, pages: *const c_char, progress: Progress, user_data: *mut c_void, pdf: *mut MuBuf) -> i32 {
    guard(|| {
        let d = given(doc, "doc")?;
        let pages = d.pages(text(pages, "pages")?)?;
        let made = deep_watched(progress, user_data, |watch| {
            let mut out = Vec::new();
            write_pdf_watched(&d.doc, &pages, &mut out, watch)?;
            Ok(out)
        })?;
        put(pdf, made.into())
    })
}

// ---------------------------------------------------------------------------
// Pages

pub struct Page {
    doc: Arc<Doc>,
    index: usize,
}

/// # Safety
/// `doc` is null or a document, `page` null or a place for a page.
#[no_mangle]
pub unsafe extern "C" fn mucraft_page_open(doc: *const Doc, index: u32, page: *mut *mut Page) -> i32 {
    guard(|| {
        let d = given(doc, "doc")?;
        d.open()?;
        let index = index as usize;
        if index >= d.doc.page_count() {
            return Err(Failure(PAGE, format!("there is no page {index}: the document has {}, counted from 0", d.doc.page_count())));
        }
        if page.is_null() {
            return Err(wrong("the place for the result is NULL"));
        }
        Arc::increment_strong_count(doc);
        put(page, Box::into_raw(Box::new(Page { doc: Arc::from_raw(doc), index })))
    })
}

/// # Safety
/// `page` is null or a page that nobody uses any more.
#[no_mangle]
pub unsafe extern "C" fn mucraft_page_free(page: *mut Page) {
    guard(|| {
        if !page.is_null() {
            drop(Box::from_raw(page));
        }
        Ok(())
    });
}

/// # Safety
/// `page` is null or a page, the others null or places for numbers.
#[no_mangle]
pub unsafe extern "C" fn mucraft_page_size(page: *const Page, width: *mut f32, height: *mut f32, rotation: *mut i32) -> i32 {
    guard(|| {
        let p = given(page, "page")?;
        let (w, h) = p.doc.doc.page_size(p.index);
        let turned = match &p.doc.doc {
            AnyDocument::Pdf(d) => d.page(p.index)?.rotation(),
            _ => 0,
        };
        // Who does not want one of them passes NULL.
        for (at, v) in [(width, w), (height, h)] {
            if !at.is_null() {
                at.write(v);
            }
        }
        if !rotation.is_null() {
            rotation.write(turned);
        }
        Ok(())
    })
}

/// # Safety
/// `page` is null or a page, `format` null or a string, `out` null or a
/// place for a buffer.
#[no_mangle]
pub unsafe extern "C" fn mucraft_page_text(page: *const Page, format: *const c_char, out: *mut MuBuf) -> i32 {
    guard(|| {
        let (p, format) = (given(page, "page")?, needed(format, "format")?);
        put(out, deep(|| engine::text::export(&p.doc.doc, &p.doc.name, &[p.index], format))??.into())
    })
}

/// # Safety
/// `page` is null or a page, `out` null or a place for a buffer.
#[no_mangle]
pub unsafe extern "C" fn mucraft_page_svg(page: *const Page, out: *mut MuBuf) -> i32 {
    guard(|| {
        let p = given(page, "page")?;
        put(out, deep(|| svg::page(&p.doc.doc, p.index))??.into())
    })
}

/// # Safety
/// `page` is null or a page, `text` null or a string, `json` null or a place
/// for a buffer.
#[no_mangle]
pub unsafe extern "C" fn mucraft_page_search(page: *const Page, text: *const c_char, ignore_case: i32, json: *mut MuBuf) -> i32 {
    guard(|| {
        let (p, text) = (given(page, "page")?, needed(text, "text")?);
        let found = deep(|| p.doc.doc.search(p.index, text, ignore_case != 0))??;
        let list = |v: Vec<Json>| Json::Arr(v);
        let found = list(found.into_iter().map(|f| list(f.into_iter().map(|q| list(q.map(|v| Json::Num((v as f64 * 1000.0).round() / 1000.0)).to_vec())).collect())).collect());
        put(json, found.to_string().into())
    })
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct MuRenderOptions {
    size: usize,
    zoom: f32,
    rotate: i32,
    alpha: i32,
    annotations: i32,
    overprint: i32,
}

/// # Safety
/// `options` is null or a place for options.
#[no_mangle]
pub unsafe extern "C" fn mucraft_render_options_init(options: *mut MuRenderOptions) {
    guard(|| put(options, MuRenderOptions { size: size_of::<MuRenderOptions>(), zoom: 1.0, rotate: 0, alpha: 0, annotations: 1, overprint: -1 }));
}

/// # Safety
/// `page` is null or a page, `options` null or options, `pixmap` null or a
/// place for a pixmap.
#[no_mangle]
pub unsafe extern "C" fn mucraft_page_render(page: *const Page, options: *const MuRenderOptions, pixmap: *mut *mut Pixmap) -> i32 {
    guard(|| {
        let p = given(page, "page")?;
        let opts = match options.as_ref() {
            None => RenderOptions::default(),
            Some(o) if o.size < size_of::<MuRenderOptions>() => return Err(wrong("size in MuRenderOptions is not set: mucraft_render_options_init does it")),
            Some(o) => RenderOptions { zoom: o.zoom, rotate: o.rotate, alpha: o.alpha != 0, annotations: o.annotations != 0, overprint: (o.overprint >= 0).then_some(o.overprint != 0) },
        };
        let (w, h) = p.doc.doc.page_size(p.index);
        // A finite number of pixels that fits into memory.
        if !(opts.zoom > 0.0 && w as f64 * h as f64 * (opts.zoom as f64).powi(2) < 4e9 && w.max(h) * opts.zoom < 1e6) {
            return Err(wrong(format!("a page of {w} by {h} points cannot be drawn {} times as large", opts.zoom)));
        }
        if opts.rotate % 90 != 0 {
            return Err(wrong("pages can be turned by 90 degrees at a time"));
        }
        put(pixmap, Box::into_raw(Box::new(deep(|| p.doc.doc.render(p.index, &opts))??)))
    })
}

/// # Safety
/// `pixmap` is null or a pixmap that nobody uses any more.
#[no_mangle]
pub unsafe extern "C" fn mucraft_pixmap_free(pixmap: *mut Pixmap) {
    guard(|| {
        if !pixmap.is_null() {
            drop(Box::from_raw(pixmap));
        }
        Ok(())
    });
}

#[repr(C)]
pub struct MuPixmapInfo {
    data: *const u8,
    len: usize,
    stride: usize,
    width: u32,
    height: u32,
    channels: u32,
}

/// # Safety
/// `pixmap` is null or a pixmap, `info` null or a place for facts.
#[no_mangle]
pub unsafe extern "C" fn mucraft_pixmap_info(pixmap: *const Pixmap, info: *mut MuPixmapInfo) -> i32 {
    guard(|| {
        let p = given(pixmap, "pixmap")?;
        put(info, MuPixmapInfo { data: p.data.as_ptr(), len: p.data.len(), stride: p.stride(), width: p.w as u32, height: p.h as u32, channels: p.n as u32 })
    })
}

/// # Safety
/// `pixmap` is null or a pixmap, `format` null or a string, `file` null or a
/// place for a buffer.
#[no_mangle]
pub unsafe extern "C" fn mucraft_pixmap_encode(pixmap: *const Pixmap, format: *const c_char, quality: i32, file: *mut MuBuf) -> i32 {
    guard(|| {
        let (p, name) = (given(pixmap, "pixmap")?, needed(format, "format")?);
        let mut format = raster::Format::of(&name.to_ascii_lowercase()).ok_or_else(|| wrong(format!("there is no image format \"{name}\": png, jpeg, webp, ppm, pgm, pbm and pam are known")))?;
        if quality != 0 {
            let quality = quality.clamp(1, 100) as u8;
            match &mut format {
                raster::Format::Jpeg(o) => o.quality = quality,
                raster::Format::Webp(o) => o.quality = quality,
                _ => {}
            }
        }
        put(file, deep(|| raster::encode(p, format, raster::Colors::Rgb, raster::LEVEL))??.into())
    })
}

// ---------------------------------------------------------------------------
// Operations

#[repr(C)]
pub struct MuFile {
    name: *const c_char,
    data: *const u8,
    len: usize,
}

pub struct Files(Vec<(CString, Arc<[u8]>)>);

/// # Safety
/// `json` is null or a place for a buffer.
#[no_mangle]
pub unsafe extern "C" fn mucraft_operations(json: *mut MuBuf) -> i32 {
    guard(|| put(json, ops::described().to_string().into()))
}

/// # Safety
/// `stages` and `password` are null or strings, `files` points to `count`
/// files, `out` is null or a place for files; `progress` takes `user_data`.
#[no_mangle]
pub unsafe extern "C" fn mucraft_run(stages: *const c_char, files: *const MuFile, count: usize, password: *const c_char, progress: Progress, user_data: *mut c_void, out: *mut *mut Files) -> i32 {
    guard(|| {
        let j = Json::parse(needed(stages, "stages")?).map_err(|e| wrong(format!("stages: {e}")))?;
        let j = if matches!(j, Json::Obj(_)) { Json::Arr(vec![j]) } else { j };
        let mut stages = Stage::list(&j).map_err(wrong)?;
        ops::check(&stages).map_err(wrong)?;
        let password = text(password, "password")?.unwrap_or("");
        if files.is_null() && count > 0 {
            return Err(wrong("files is NULL"));
        }
        let mut given = Vec::new();
        for i in 0..count {
            let f = &*files.add(i);
            given.push(File::new(needed(f.name, "the name of a file")?, bytes(f.data, f.len)?));
        }
        let made = deep_watched(progress, user_data, |watch| {
            ops::unlock(&mut stages, &given, password);
            ops::run_watched(&stages, &given, password, watch).map_err(|e| Failure(OTHER, e))
        })?;
        put(out, Box::into_raw(Box::new(Files(made.into_iter().map(|f| (CString::new(f.name).unwrap_or_default(), f.data)).collect()))))
    })
}

/// # Safety
/// `files` is null or files, `count` null or a place for a number.
#[no_mangle]
pub unsafe extern "C" fn mucraft_files_count(files: *const Files, count: *mut usize) -> i32 {
    guard(|| put(count, given(files, "files")?.0.len()))
}

/// # Safety
/// `files` is null or files, `file` null or a place for one.
#[no_mangle]
pub unsafe extern "C" fn mucraft_files_get(files: *const Files, index: usize, file: *mut MuFile) -> i32 {
    guard(|| {
        let all = &given(files, "files")?.0;
        let (name, data) = all.get(index).ok_or_else(|| wrong(format!("there is no file {index} among {}", all.len())))?;
        put(file, MuFile { name: name.as_ptr(), data: data.as_ptr(), len: data.len() })
    })
}

/// # Safety
/// `files` is null or files that nobody uses any more.
#[no_mangle]
pub unsafe extern "C" fn mucraft_files_free(files: *mut Files) {
    guard(|| {
        if !files.is_null() {
            drop(Box::from_raw(files));
        }
        Ok(())
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Functions by their names, each with the number of its arguments.
    fn functions(text: &str, start: &str) -> Vec<(String, usize)> {
        let mut v: Vec<_> = text
            .match_indices(start)
            .filter_map(|(at, _)| {
                let (name, rest) = text[at + start.len()..].split_once('(')?;
                let args = &rest[..rest.find([')', '{', ';'])?];
                let count = if matches!(args.trim(), "" | "void") { 0 } else { args.split(',').filter(|a| !a.trim().is_empty()).count() };
                name.bytes().all(|c| c.is_ascii_lowercase() || c == b'_').then(|| (name.to_string(), count))
            })
            .collect();
        v.sort();
        v
    }

    #[test]
    fn the_header_has_what_there_is() {
        let header = include_str!("../include/mucraft.h");
        // Without its comments.
        let code: String = header.split("/*").map(|p| p.split_once("*/").map_or(p, |(_, c)| c)).collect();
        let mut declared = functions(&code, " mucraft_");
        declared.extend(functions(&code, "*mucraft_"));
        declared.sort();
        let made = functions(include_str!("lib.rs"), concat!("extern \"C\" fn ", "mucraft_"));
        assert_eq!(declared, made);
        assert!(made.len() > 25);
        assert!(header.contains(&format!("#define MUCRAFT_ABI_VERSION {ABI_VERSION:#010x}u")));
        for (name, code) in [("SYNTAX", SYNTAX), ("IO", IO), ("PASSWORD", PASSWORD), ("UNSUPPORTED", UNSUPPORTED), ("PAGE", PAGE), ("OTHER", OTHER), ("ARGUMENT", ARGUMENT), ("PANIC", PANIC), ("CANCELLED", CANCELLED)] {
            assert!(header.contains(&format!("MU_ERR_{name} = {code}")), "{name}");
        }
    }

    fn last() -> String {
        unsafe { CStr::from_ptr(mucraft_last_error()) }.to_str().unwrap().to_string()
    }

    #[test]
    fn what_goes_wrong_is_said() {
        unsafe {
            let mut doc = std::ptr::null();
            assert_eq!((mucraft_doc_open(std::ptr::null(), std::ptr::null(), &mut doc), last().as_str()), (ARGUMENT, "path is NULL"));
            assert_eq!(mucraft_doc_open(c"/no/such/file.pdf".as_ptr(), std::ptr::null(), &mut doc), IO);
            assert_eq!(mucraft_doc_open_memory(b"\0\x01\x02".as_ptr(), 3, c"a.bin".as_ptr(), std::ptr::null(), &mut doc), UNSUPPORTED);
            for (options, says) in [(c"{\"width\": 100}", "go together"), (c"{\"what\": 1}", "no option \"what\""), (c"[1]", "JSON object"), (c"{\"margin\": [1, 2]}", "four of them")] {
                assert_eq!(mucraft_doc_open_memory(b"text".as_ptr(), 4, c"a.txt".as_ptr(), options.as_ptr(), &mut doc), ARGUMENT);
                assert!(last().contains(says), "{}", last());
            }
            assert!(doc.is_null());
            assert_eq!(guard(|| panic!("oh {}", 1)), PANIC);
            assert_eq!(last(), "a mistake in MuCraft: oh 1");
            assert_eq!(guard(|| deep(|| panic!("within")).map(|()| ())), PANIC);
            // Nothing is no document.
            let (mut n, mut buf) = (0, MuBuf::from(Vec::new()));
            assert_eq!(mucraft_doc_page_count(doc, &mut n), ARGUMENT);
            mucraft_doc_free(doc);
            mucraft_buf_free(&mut buf);
            mucraft_buf_free(std::ptr::null_mut());
        }
    }

    #[test]
    fn pages_outlive_their_document_and_work_stops_when_asked() {
        extern "C" fn stop(user: *mut c_void, _: u32, total: u32) -> i32 {
            unsafe { *user.cast::<u32>() = total };
            1
        }
        let long = "text\n\n".repeat(400);
        unsafe {
            let (mut doc, mut page, mut out) = (std::ptr::null(), std::ptr::null_mut(), MuBuf::from(Vec::new()));
            assert_eq!(mucraft_doc_open_memory(long.as_ptr(), long.len(), c"a.md".as_ptr(), c"{\"width\": 300, \"height\": 200, \"margin\": 20}".as_ptr(), &mut doc), 0);
            let mut total = 0u32;
            assert_eq!(mucraft_doc_convert(doc, std::ptr::null(), Some(stop), (&raw mut total).cast(), &mut out), CANCELLED);
            assert!(total > 10 && out.data.is_null());
            assert_eq!(mucraft_page_open(doc, 1000, &mut page), PAGE);
            assert_eq!(mucraft_page_open(doc, 1, &mut page), 0);
            mucraft_doc_free(doc);
            let (mut w, mut h) = (0.0, 0.0);
            assert_eq!((mucraft_page_size(page, &mut w, &mut h, std::ptr::null_mut()), w, h), (0, 300.0, 200.0));
            assert_eq!(mucraft_page_search(page, c"text".as_ptr(), 0, &mut out), 0);
            assert!(std::slice::from_raw_parts(out.data, out.len).starts_with(b"[[["));
            mucraft_buf_free(&mut out);
            assert!(out.data.is_null());
            mucraft_page_free(page);
        }
    }
}
