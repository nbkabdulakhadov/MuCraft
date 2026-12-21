//! Scripts that a person writes to work on documents (`mucraft run`): the
//! JavaScript of forms, with functions to open, read, draw, change and save
//! files. The names are those of MuPDF's `mutool run` where it has them.

use crate::crypt;
use crate::formats::AnyDocument;
use crate::geom::Matrix;
use crate::js::{native, new_array, new_obj, throw_str, Interp, Kind, Value};
use crate::codec::jpeg::encode::EncodeOptions;
use crate::codec::webp;
use crate::output::raster::{encode, Colors, Format};
use crate::pdf::writer::{SaveMode, WriteOptions};
use crate::raster::pixmap::Pixmap;
use crate::render::RenderOptions;
use crate::text::page::{read, Form};
use std::cell::RefCell;
use std::rc::Rc;

/// What is written in JavaScript itself.
const PRELUDE: &str = r#"
var console = { log: print, info: print, warn: print, error: print };
var Matrix = {
    identity: [1, 0, 0, 1, 0, 0],
    scale: (x, y = x) => [x, 0, 0, y, 0, 0],
    translate: (x, y) => [1, 0, 0, 1, x, y],
    rotate: d => { let a = d * Math.PI / 180, c = Math.cos(a), s = Math.sin(a); return [c, s, -s, c, 0, 0]; },
    concat: (a, b) => [a[0] * b[0] + a[1] * b[2], a[0] * b[1] + a[1] * b[3], a[2] * b[0] + a[3] * b[2], a[2] * b[1] + a[3] * b[3], a[4] * b[0] + a[5] * b[2] + b[4], a[4] * b[1] + a[5] * b[3] + b[5]],
};
var ColorSpace = { DeviceRGB: "rgb", DeviceGray: "gray" };
var Document = { openDocument };
"#;

/// Runs a script; what it prints goes to `print`. `args` are its
/// `scriptArgs`.
pub fn run(source: &str, name: &str, args: &[String], print: Rc<dyn Fn(&str)>) -> Result<(), String> {
    let mut it = Interp::new();
    it.most_steps = u64::MAX;
    let say = print.clone();
    it.set_global("print", native(move |_, _, a| {
        say(&a.iter().map(|v| v.to_str()).collect::<Vec<_>>().join(" "));
        Ok(Value::Undef)
    }));
    it.set_global("scriptPath", Value::str(name));
    it.set_global("scriptArgs", new_array(args.iter().map(|a| Value::str(a)).collect()));
    it.set_global("readFile", native(|_, _, a| match std::fs::read(text(&a, 0)) {
        Ok(d) => Ok(Value::str(&String::from_utf8_lossy(&d))),
        Err(e) => throw_str(&format!("{}: {e}", text(&a, 0))),
    }));
    it.set_global("writeFile", native(|_, _, a| write(&text(&a, 0), text(&a, 1).as_bytes())));
    it.set_global("openDocument", native(|it, _, a| open(it, &text(&a, 0), a.get(1).map(|p| p.to_str()))));
    it.eval(PRELUDE, Value::Undef)?;
    // Other output of the interpreter is for forms.
    let r = it.eval(source, Value::Undef);
    it.output.drain(..).for_each(|l| print(&l));
    r.map(|_| ())
}

fn text(a: &[Value], i: usize) -> String {
    a.get(i).map(|v| v.to_str()).unwrap_or_default()
}

fn number(a: &[Value], i: usize) -> Option<f64> {
    a.get(i).filter(|v| !v.is_nullish()).map(|v| v.to_num())
}

fn write(path: &str, d: &[u8]) -> Result<Value, Value> {
    match std::fs::write(path, d) {
        Ok(()) => Ok(Value::Undef),
        Err(e) => throw_str(&format!("{path}: {e}")),
    }
}

fn fail<T>(e: impl std::fmt::Display) -> Result<T, Value> {
    throw_str(&e.to_string())
}

type Shared = Rc<RefCell<Rc<AnyDocument>>>;

fn method(it: &mut Interp, o: &Value, name: &str, f: impl Fn(&mut Interp, Value, Vec<Value>) -> Result<Value, Value> + 'static) {
    it.put(o, name, native(f));
}

fn open(it: &mut Interp, path: &str, password: Option<String>) -> Result<Value, Value> {
    let doc = match AnyDocument::open(path) {
        Ok(d) => d,
        Err(e) => return fail(format!("{path}: {e}")),
    };
    if let AnyDocument::Pdf(d) = &doc {
        if d.needs_password() && !password.is_some_and(|p| d.authenticate(&p)) {
            return fail(format!("{path}: a password is needed"));
        }
    }
    let doc: Shared = Rc::new(RefCell::new(Rc::new(doc)));
    let o = new_obj("Document", Kind::Plain);
    let d = doc.clone();
    method(it, &o, "countPages", move |_, _, _| Ok(Value::Num(d.borrow().page_count() as f64)));
    let d = doc.clone();
    method(it, &o, "isPDF", move |_, _, _| Ok(Value::Bool(matches!(**d.borrow(), AnyDocument::Pdf(_)))));
    let d = doc.clone();
    method(it, &o, "getMetaData", move |_, _, a| {
        let key = text(&a, 0);
        let (d, key) = (d.borrow(), key.strip_prefix("info:").unwrap_or(&key).to_string());
        let v = match &**d {
            _ if key == "format" => Some(d.format().to_string()),
            AnyDocument::Pdf(d) => d.info_string(&key),
            AnyDocument::Other(d) => {
                let i = d.info();
                Some(match key.as_str() {
                    "Title" => i.title,
                    "Author" => i.author,
                    "Subject" => i.subject,
                    "Keywords" => i.keywords,
                    _ => String::new(),
                })
                .filter(|s| !s.is_empty())
            }
        };
        Ok(v.map_or(Value::Undef, |v| Value::str(&v)))
    });
    let d = doc.clone();
    method(it, &o, "loadPage", move |it, _, a| page(it, d.borrow().clone(), number(&a, 0).unwrap_or(0.0)));
    let d = doc.clone();
    // Pages as numbers from 0; all of them when none are given.
    method(it, &o, "saveAsPDF", move |_, _, a| {
        let d = d.borrow();
        let pages: Vec<usize> = match a.get(1) {
            Some(Value::Obj(o)) => match &o.borrow().kind {
                Kind::Array(v) => v.iter().map(|v| v.to_num().max(0.0) as usize).collect(),
                _ => Vec::new(),
            },
            _ => (0..d.page_count()).collect(),
        };
        let mut out = Vec::new();
        match crate::output::write_pdf(&d, &pages, &mut out) {
            Ok(()) => write(&text(&a, 0), &out),
            Err(e) => fail(e),
        }
    });
    let d = doc.clone();
    method(it, &o, "save", move |_, _, a| {
        let d = d.borrow();
        let AnyDocument::Pdf(pdf) = &**d else { return fail("only PDF documents are saved; use saveAsPDF") };
        let options = text(&a, 1);
        let has = |n: &str| options.split(',').any(|o| o.trim().split('=').next() == Some(n));
        if options.is_empty() {
            return write(&text(&a, 0), pdf.data());
        }
        let r = if has("garbage") || has("objstms") {
            crate::pdf::shrink::pages(pdf, None, crate::pdf::shrink::Effort::Quick)
        } else {
            crate::pdf::writer::clean_parts(pdf, None, WriteOptions { compress: has("compress"), decompress: has("decompress"), linearize: has("linearize"), ..Default::default() })
        };
        match r {
            Ok(o) => write(&text(&a, 0), &o.into_vec()),
            Err(e) => fail(e),
        }
    });
    let d = doc;
    // The document's own JavaScript: `this` is the document, with all that
    // forms can do (fields, annotations, pages, bookmarks ...).
    method(it, &o, "execute", move |_, _, a| {
        let now = d.borrow().clone();
        let AnyDocument::Pdf(pdf) = &*now else { return fail("only PDF documents have scripts") };
        let (log, saved) = crate::pdf::javascript::run_scripts_save(pdf, &[("execute".into(), text(&a, 0))], SaveMode::Incremental);
        match saved {
            Some(Ok(v)) => match crate::pdf::document::Document::from_bytes(v) {
                Ok(n) => *d.borrow_mut() = Rc::new(AnyDocument::Pdf(n)),
                Err(e) => return fail(e),
            },
            Some(Err(e)) => return fail(e),
            None => {}
        }
        Ok(Value::str(&log.join("\n")))
    });
    Ok(o)
}

fn page(it: &mut Interp, doc: Rc<AnyDocument>, n: f64) -> Result<Value, Value> {
    if !(0.0..doc.page_count() as f64).contains(&n) {
        return fail(format!("no page {n}"));
    }
    let n = n as usize;
    let o = new_obj("Page", Kind::Plain);
    let d = doc.clone();
    let bounds = move || {
        let (w, h) = d.page_size(n);
        Ok(new_array([0.0, 0.0, w as f64, h as f64].map(Value::Num).to_vec()))
    };
    let b = bounds.clone();
    method(it, &o, "getBounds", move |_, _, _| bounds());
    method(it, &o, "bound", move |_, _, _| b());
    let d = doc.clone();
    method(it, &o, "getText", move |_, _, _| Ok(Value::str(&d.text(n))));
    let d = doc.clone();
    method(it, &o, "toSVG", move |_, _, _| crate::output::svg::page(&d, n).map(|s| Value::str(&s)).or_else(fail));
    let d = doc.clone();
    method(it, &o, "toStructuredText", move |it, _, _| {
        let t = new_obj("StructuredText", Kind::Plain);
        for (name, form) in [("asJSON", Form::Json), ("asHTML", Form::Html), ("asXML", Form::Xml)] {
            let d = d.clone();
            method(it, &t, name, move |_, _, _| match read(&d, n, form.images()) {
                Ok(p) => Ok(Value::str(&(form.head("") + &form.page(&p, n + 1, true) + form.tail()))),
                Err(e) => fail(e),
            });
        }
        let d = d.clone();
        method(it, &t, "asText", move |_, _, _| Ok(Value::str(&d.text(n))));
        Ok(t)
    });
    // toPixmap(matrix or scale, "gray" or "rgb", with opacity)
    method(it, &o, "toPixmap", move |it, _, a| {
        let m: Vec<f32> = match a.first() {
            Some(Value::Obj(o)) => match &o.borrow().kind {
                Kind::Array(v) => v.iter().map(|v| v.to_num() as f32).collect(),
                _ => Vec::new(),
            },
            Some(v) if !v.is_nullish() => vec![v.to_num() as f32, 0.0],
            _ => vec![1.0, 0.0],
        };
        let m = Matrix::new(m.first().copied().unwrap_or(1.0), m.get(1).copied().unwrap_or(0.0), 0.0, 1.0, 0.0, 0.0);
        let zoom = m.a.hypot(m.b);
        if !(zoom > 0.0 && zoom < 1000.0) {
            return fail("the matrix is not one to draw with");
        }
        let turn = (m.b.atan2(m.a).to_degrees() / 90.0).round() as i32 * 90;
        match doc.render(n, &RenderOptions { zoom, rotate: turn, alpha: a.get(2).is_some_and(|v| v.truthy()), ..Default::default() }) {
            Ok(p) => Ok(pixmap(it, Rc::new(p), if text(&a, 1) == "gray" { Colors::Gray } else { Colors::Rgb })),
            Err(e) => fail(e),
        }
    });
    Ok(o)
}

fn pixmap(it: &mut Interp, p: Rc<Pixmap>, colors: Colors) -> Value {
    let o = new_obj("Pixmap", Kind::Plain);
    let (w, h) = (p.w, p.h);
    method(it, &o, "getWidth", move |_, _, _| Ok(Value::Num(w as f64)));
    method(it, &o, "getHeight", move |_, _, _| Ok(Value::Num(h as f64)));
    for (name, format) in [("saveAsPNG", Format::Png), ("saveAsPNM", Format::Ppm), ("saveAsPAM", Format::Pam), ("saveAsPBM", Format::Pbm)] {
        let p = p.clone();
        method(it, &o, name, move |_, _, a| match encode(&p, format, colors, 6) {
            Ok(d) => write(&text(&a, 0), &d),
            Err(e) => fail(e),
        });
    }
    for (name, usual) in [("saveAsJPEG", 90.0), ("saveAsWebP", 80.0)] {
        let p = p.clone();
        method(it, &o, name, move |_, _, a| {
            let quality = number(&a, 1).unwrap_or(usual) as u8;
            let format = if name == "saveAsJPEG" { Format::Jpeg(EncodeOptions { quality, ..Default::default() }) } else { Format::Webp(webp::EncodeOptions { quality, lossless: false }) };
            match encode(&p, format, colors, 0) {
                Ok(d) => write(&text(&a, 0), &d),
                Err(e) => fail(e),
            }
        });
    }
    let q = p.clone();
    method(it, &o, "getSample", move |_, _, a| {
        let (x, y, k) = (number(&a, 0).unwrap_or(0.0) as i32, number(&a, 1).unwrap_or(0.0) as i32, number(&a, 2).unwrap_or(0.0) as usize);
        let inside = (0..q.w).contains(&x) && (0..q.h).contains(&y) && k < q.n;
        Ok(Value::Num(if inside { q.data[(y as usize * q.w as usize + x as usize) * q.n + k] as f64 } else { 0.0 }))
    });
    method(it, &o, "computeMD5", move |_, _, _| Ok(Value::str(&crypt::md5(&p.data).iter().map(|b| format!("{b:02x}")).collect::<String>())));
    o
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_script_works_on_a_document() {
        let dir = std::env::temp_dir().join(format!("mucraft-script-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let at = |n: &str| dir.join(n).display().to_string();
        std::fs::write(at("a.md"), "# Title\n\nsome *text*").unwrap();
        let said = Rc::new(RefCell::new(Vec::new()));
        let out = said.clone();
        let code = r#"
            let d = Document.openDocument(scriptArgs[0]);
            d.saveAsPDF(scriptArgs[1]);
            let p = Document.openDocument(scriptArgs[1]);
            print(p.countPages(), p.isPDF(), p.loadPage(0).getText().trim().split("\n").join("|"));
            p.execute("this.newPage(1, 100, 50)");
            p.save(scriptArgs[1], "garbage");
            p = openDocument(scriptArgs[1]);
            print(p.countPages(), p.loadPage(1).getBounds());
            let m = p.loadPage(1).toPixmap(Matrix.concat(Matrix.scale(2), Matrix.rotate(90)), ColorSpace.DeviceRGB, false);
            print(m.getWidth(), m.getHeight(), m.getSample(0, 0, 1));
            m.saveAsPNG(scriptArgs[2]);
            let n = 0; for (let i = 0; i < 2e6; i++) n += i % 3; console.log(n);
            try { openDocument("/nowhere") } catch (e) { print("caught", String(e).includes("nowhere")) }
        "#;
        run(code, "test", &[at("a.md"), at("b.pdf"), at("c.png")], Rc::new(move |s| out.borrow_mut().push(s.to_string()))).unwrap();
        assert_eq!(*said.borrow(), ["1 true Title|some text", "2 0,0,100,50", "100 200 255", "1999999", "caught true"]);
        assert!(std::fs::read(at("c.png")).unwrap().starts_with(b"\x89PNG"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
