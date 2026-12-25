//! Operations on PDF files, by the names that the command line, the HTTP
//! routes and the stages of a pipe share.
//!
//! An [`Op`] says which options it takes; a [`Stage`] is one with its
//! options. [`run`] takes files through a list of stages.

mod about;
mod forms;
mod last;
mod pages;
mod print;
pub mod read;
pub mod select;
mod stamps;
pub mod tools;

use crate::pdf::document::Document;
use crate::pdf::edit::Edit;
use crate::pdf::pages::{gather, Leaf};
use crate::pdf::{flatten, label};
use crate::pdf::writer::WriteOptions;
use crate::util::json::Json;
use crate::util::{Watch, STOPPED};
use std::sync::Arc;

pub type Res<T> = Result<T, String>;

/// A file that goes through stages, or that they use.
#[derive(Clone, Debug)]
pub struct File {
    pub name: String,
    pub data: Arc<[u8]>,
}

impl File {
    pub fn new(name: impl Into<String>, data: impl Into<Arc<[u8]>>) -> File {
        File { name: name.into(), data: data.into() }
    }

    /// Whether it is called so, with its folders or without.
    pub fn is(&self, name: &str) -> bool {
        self.name == name || self.name.rsplit(['/', '\\']).next() == Some(name)
    }

    /// The name without folders and without what follows its last dot.
    pub fn stem(&self) -> &str {
        let n = self.name.rsplit(['/', '\\']).next().unwrap_or("");
        n.rfind('.').filter(|i| *i > 0).map_or(n, |i| &n[..i])
    }
}

/// Yes or no as Go reads them, and so the clients of Gotenberg write them.
pub fn truth(v: &str) -> Option<bool> {
    match v {
        "1" | "t" | "T" | "true" | "True" | "TRUE" => Some(true),
        "0" | "f" | "F" | "false" | "False" | "FALSE" => Some(false),
        _ => None,
    }
}

/// What an option takes.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Kind {
    Text,
    Number,
    Integer,
    /// A number of inches, or one with a unit.
    Length,
    Flag,
    /// A selection of pages, see [`select`].
    Pages,
    /// The name of one of the files.
    File,
    List,
    Object,
}

/// An option of an operation.
pub struct Opt {
    pub name: &'static str,
    pub kind: Kind,
    pub required: bool,
    pub help: &'static str,
}

/// What an operation does to a file.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Effect {
    /// Writes it anew, which signatures do not survive.
    Rewrites,
    /// Adds to it; signatures stay.
    Updates,
    /// Makes other files of it.
    Reads,
}

pub enum Run {
    /// From each file others.
    Each(fn(&Task) -> Res<Vec<File>>),
    /// From all files together one.
    All(fn(&[Task]) -> Res<File>),
}

pub struct Op {
    pub name: &'static str,
    pub help: &'static str,
    pub effect: Effect,
    pub opts: &'static [Opt],
    pub run: Run,
}

const fn opt(name: &'static str, kind: Kind, help: &'static str) -> Opt {
    Opt { name, kind, required: false, help }
}

const fn need(name: &'static str, kind: Kind, help: &'static str) -> Opt {
    Opt { name, kind, required: true, help }
}

const DROP: Opt = opt("dropSignatures", Kind::Flag, "take the signatures of a signed file away; how they look stays on the page");

/// All operations.
pub const OPS: &[&[Op]] = &[pages::OPS, stamps::OPS, about::OPS, print::OPS, forms::OPS, last::OPS, tools::OPS];

pub fn find(name: &str) -> Option<&'static Op> {
    OPS.iter().flat_map(|o| o.iter()).find(|o| o.name == name)
}

/// All operations with their options as JSON.
pub fn described() -> Json {
    let kind = |k: Kind| match k {
        Kind::Text => "text",
        Kind::Number => "number",
        Kind::Integer => "integer",
        Kind::Length => "length",
        Kind::Flag => "flag",
        Kind::Pages => "pages",
        Kind::File => "file",
        Kind::List => "list",
        Kind::Object => "object",
    };
    use read::object;
    let option = |o: &Opt| object(vec![("name", o.name.into()), ("type", kind(o.kind).into()), ("required", o.required.into()), ("help", o.help.into())]);
    Json::Arr(OPS.iter().copied().flatten().map(|op| object(vec![("name", op.name.into()), ("help", op.help.into()), ("options", Json::Arr(op.opts.iter().map(option).collect()))])).collect())
}

impl Op {
    pub fn option(&self, name: &str) -> Option<&'static Opt> {
        self.opts.iter().find(|o| o.name == name)
    }

    /// The value of an option that is given as text, as forms and command
    /// lines have it.
    pub fn read(&self, name: &str, value: &str) -> Res<Json> {
        let o = self.option(name).ok_or_else(|| self.unknown(name))?;
        let bad = |want: &str| format!("{}: \"{name}\" must be {want}, got \"{value}\"", self.name);
        Ok(match o.kind {
            Kind::Text | Kind::Pages | Kind::File | Kind::Length => Json::from(value),
            Kind::Number | Kind::Integer => Json::Num(value.trim().parse::<f64>().ok().filter(|v| v.is_finite()).ok_or_else(|| bad("a number"))?),
            Kind::Flag => Json::Bool(value.is_empty() || truth(value).ok_or_else(|| bad("true or false"))?),
            Kind::List | Kind::Object => Json::parse(value).map_err(|e| format!("{}: \"{name}\": {e}", self.name))?,
        })
    }

    fn unknown(&self, name: &str) -> String {
        let known: Vec<&str> = self.opts.iter().map(|o| o.name).collect();
        format!("{}: unknown option \"{name}\"; it takes {}", self.name, known.join(", "))
    }

    /// Whether the options are known, of their kinds and complete.
    fn check(&self, options: &Json) -> Res<()> {
        let Json::Obj(given) = options else { return Err(format!("{}: options must be an object", self.name)) };
        for (k, v) in given {
            let o = self.option(k).ok_or_else(|| self.unknown(k))?;
            let (right, want) = match o.kind {
                Kind::Text | Kind::File => (matches!(v, Json::Str(_)), "a string"),
                Kind::Number => (matches!(v, Json::Num(_)), "a number"),
                Kind::Integer => (v.as_num().is_some_and(|n| n.fract() == 0.0), "a whole number"),
                Kind::Length => (matches!(v, Json::Str(_) | Json::Num(_)), "a length"),
                Kind::Flag => (matches!(v, Json::Bool(_)), "true or false"),
                Kind::Pages => (matches!(v, Json::Str(_)) || v.as_num().is_some_and(|n| n.fract() == 0.0), "a selection of pages"),
                Kind::List => (matches!(v, Json::Arr(_)), "a list"),
                Kind::Object => (matches!(v, Json::Obj(_)), "an object"),
            };
            if !right && *v != Json::Null {
                return Err(format!("{}: \"{k}\" must be {want}", self.name));
            }
        }
        match self.opts.iter().find(|o| o.required && options.get(o.name).is_none_or(|v| *v == Json::Null)) {
            Some(o) => Err(format!("{}: \"{}\" is required", self.name, o.name)),
            None => Ok(()),
        }
    }
}

/// An operation with its options.
#[derive(Clone, Debug)]
pub struct Stage {
    pub op: String,
    /// An object.
    pub options: Json,
}

impl Stage {
    pub fn new(op: &str) -> Stage {
        Stage { op: op.to_string(), options: Json::Obj(Vec::new()) }
    }

    pub fn with(mut self, name: &str, value: impl Into<Json>) -> Stage {
        self.options.set(name, value.into());
        self
    }

    /// Stages as `[{"op": "select", "pages": "1-2"}, …]`.
    pub fn list(j: &Json) -> Res<Vec<Stage>> {
        let list = j.as_arr().ok_or("stages must be a list")?;
        list.iter()
            .enumerate()
            .map(|(i, s)| {
                let Json::Obj(o) = s else { return Err(format!("stage {i} must be an object")) };
                let op = s.get("op").and_then(|o| o.as_str()).ok_or_else(|| format!("stage {i}: \"op\" is required"))?;
                Ok(Stage { op: op.to_string(), options: Json::Obj(o.iter().filter(|(k, _)| k != "op").cloned().collect()) })
            })
            .collect()
    }
}

/// A file with the options of a stage that it goes through.
pub struct Task<'a> {
    file: &'a File,
    doc: Document,
    options: &'a Json,
    /// All files there are.
    files: &'a [File],
    /// What opens files that are encrypted.
    word: &'a str,
}

impl Task<'_> {
    fn has(&self, name: &str) -> bool {
        self.options.get(name).is_some_and(|v| *v != Json::Null)
    }

    fn text(&self, name: &str) -> Option<&str> {
        self.options.get(name).and_then(|v| v.as_str())
    }

    fn number(&self, name: &str) -> Option<f32> {
        self.options.get(name).and_then(|v| v.as_num()).map(|v| v as f32)
    }

    fn flag(&self, name: &str) -> bool {
        self.options.get(name).and_then(|v| v.as_bool()).unwrap_or(false)
    }

    /// The pages that an option selects, all without it.
    fn pages(&self, name: &str) -> Res<Vec<usize>> {
        pages_of(self.options.get(name), self.doc.page_count(), name)
    }

    fn asset(&self, name: &str) -> Res<&File> {
        let want = self.text(name).unwrap_or("");
        asset(self.files, name, want)
    }

    /// Another PDF file.
    fn other(&self, name: &str) -> Res<Document> {
        open(self.asset(name)?, self.word)
    }

    fn same(&self, data: Vec<u8>) -> Vec<File> {
        vec![File::new(self.file.name.clone(), data)]
    }

    /// The file with changes added to it.
    fn updated(&self, e: Edit) -> Res<Vec<File>> {
        Ok(self.same(e.append().map_err(|e| e.to_string())?))
    }

    /// The file written anew with changes.
    fn rewritten(&self, e: Edit) -> Res<Vec<File>> {
        Ok(self.same(rewrite(e)?))
    }
}

/// A length in points: inches without a unit.
pub fn length(v: &Json) -> Option<f32> {
    let s = match v {
        Json::Num(n) => return Some(*n as f32 * 72.0),
        v => v.as_str()?.trim(),
    };
    let at = s.find(|c: char| c.is_ascii_alphabetic()).unwrap_or(s.len());
    let k = match &s[at..] {
        "" | "in" => 72.0,
        "pt" => 1.0,
        "px" => 0.75,
        "pc" => 12.0,
        "cm" => 72.0 / 2.54,
        "mm" => 72.0 / 25.4,
        _ => return None,
    };
    s[..at].trim().parse::<f64>().ok().filter(|v| v.is_finite()).map(|v| (v * k) as f32)
}

/// The size of paper in points by its name.
pub fn paper(name: &str) -> Res<(f32, f32)> {
    let mm = |w: f32, h: f32| (w * 72.0 / 25.4, h * 72.0 / 25.4);
    Ok(match name.to_ascii_lowercase().as_str() {
        "a0" => mm(841.0, 1189.0),
        "a1" => mm(594.0, 841.0),
        "a2" => mm(420.0, 594.0),
        "a3" => mm(297.0, 420.0),
        "a4" => mm(210.0, 297.0),
        "a5" => mm(148.0, 210.0),
        "b4" => mm(250.0, 353.0),
        "b5" => mm(176.0, 250.0),
        "letter" => (612.0, 792.0),
        "legal" => (612.0, 1008.0),
        "tabloid" => (792.0, 1224.0),
        _ => return Err(format!("there is no paper \"{name}\": A0 to A5, B4, B5, Letter, Legal and Tabloid are known")),
    })
}

fn pages_of(v: Option<&Json>, count: usize, name: &str) -> Res<Vec<usize>> {
    let spec = match v {
        None | Some(Json::Null) => "all".to_string(),
        Some(Json::Num(n)) => n.to_string(),
        Some(v) => v.as_str().unwrap_or("").to_string(),
    };
    select::pages(&spec, count).map_err(|e| format!("\"{name}\": {e}"))
}

fn asset<'a>(files: &'a [File], option: &str, want: &str) -> Res<&'a File> {
    files.iter().find(|f| f.name == want).ok_or_else(|| {
        let names: Vec<&str> = files.iter().map(|f| f.name.as_str()).collect();
        format!("\"{option}\" must name one of the files, got \"{want}\"; the files are {}", names.join(", "))
    })
}

fn rewrite(e: Edit) -> Res<Vec<u8>> {
    e.rewrite(WriteOptions::default()).map(|o| o.into_vec()).map_err(|e| e.to_string())
}

fn is_pdf(d: &[u8]) -> bool {
    d[..d.len().min(1024)].windows(5).any(|w| w == b"%PDF-")
}

fn open(f: &File, word: &str) -> Res<Document> {
    // Documents of other kinds as PDF.
    let doc = if is_pdf(&f.data) { Document::from_shared(f.data.clone()).map_err(|e| format!("{}: {e}", f.name))? } else { label::document(f.data.clone(), &f.name)? };
    if doc.needs_password() && !doc.authenticate("") && !doc.authenticate(word) {
        return Err(format!("{} is encrypted: a decrypt stage with its password has to come first", f.name));
    }
    Ok(doc)
}

const SIGNED: &str = "the file is signed, and writing it anew breaks signatures: dropSignatures takes them away";

/// Whether the stages may follow each other like this.
pub fn check(stages: &[Stage]) -> Res<()> {
    if stages.is_empty() {
        return Err("there are no stages".into());
    }
    let last = |n: &str| find(n).is_some_and(|o| o.effect == Effect::Reads);
    let seal = |n: &str| matches!(n, "sign" | "timestamp");
    for (i, s) in stages.iter().enumerate() {
        let n = s.op.as_str();
        let at = |e: String| format!("stage {i}: {e}");
        let op = find(n).ok_or_else(|| at(format!("there is no operation \"{n}\"")))?;
        op.check(&s.options).map_err(at)?;
        let before = &stages[..i];
        if n == "decrypt" && i > 0 {
            return Err(at("decrypt comes first".into()));
        }
        if let Some(b) = before.iter().find(|b| last(&b.op)) {
            return Err(at(format!("{} comes last", b.op)));
        }
        if matches!(n, "encrypt" | "sign" | "timestamp") && before.iter().any(|b| b.op == n) {
            return Err(at(format!("there can be one {n} only")));
        }
        if before.iter().any(|b| b.op == "encrypt") && n != "optimize" && !last(n) {
            return Err(at(format!("{n} cannot follow encrypt")));
        }
        if before.iter().any(|b| seal(&b.op)) && !seal(n) && !last(n) {
            return Err(at(format!("{n} cannot follow a signature")));
        }
        if seal(n) && before.iter().any(|b| b.op == "decrypt") {
            return Err(at(format!("{n} and decrypt do not go together: sign the decrypted file on its own")));
        }
    }
    Ok(())
}

/// Takes PDF files through stages; the files that stages name by their
/// options are not among those that go through. What comes out is the files,
/// and what the last stage made of them if it only reads.
pub fn run(stages: &[Stage], files: &[File]) -> Res<Vec<File>> {
    run_with(stages, files, "")
}

/// The same with a password for files that are encrypted: they stay so when
/// something is added to them.
pub fn run_with(stages: &[Stage], files: &[File], password: &str) -> Res<Vec<File>> {
    run_watched(stages, files, password, &|_, _| true)
}

/// Lets a password open files that are written anew: they are decrypted
/// first. Those that are only added to stay encrypted.
pub fn unlock(stages: &mut Vec<Stage>, files: &[File], password: &str) {
    let Some(first) = stages.first_mut() else { return };
    if first.op == "decrypt" {
        if !password.is_empty() && first.options.get("password").is_none() {
            first.options.set("password", Json::from(password));
        }
        return;
    }
    let locked = files.iter().any(|f| f.data.windows(8).any(|w| w == b"/Encrypt"));
    if locked && stages.iter().any(|s| find(&s.op).is_some_and(|o| o.effect == Effect::Rewrites)) {
        let mut d = Stage::new("decrypt").with("password", password);
        if let Some(v) = stages.iter().find_map(|s| s.options.get("dropSignatures").cloned()) {
            d.options.set("dropSignatures", v);
        }
        stages.insert(0, d);
    }
}

/// [`run_with`]; `watch` is told how many steps are done: files made PDF,
/// and stages.
pub fn run_watched(stages: &[Stage], files: &[File], password: &str, watch: Watch) -> Res<Vec<File>> {
    check(stages)?;
    let mut word = password.to_string();
    let mut used: Vec<&str> = Vec::new();
    for s in stages {
        for o in find(&s.op).map_or(&[][..], |o| o.opts).iter().filter(|o| o.kind == Kind::File) {
            if let Some(n) = s.options.get(o.name).and_then(|v| v.as_str()) {
                asset(files, o.name, n).map_err(|e| format!("stage '{}' failed: {e}", s.op))?;
                used.push(n);
            }
        }
    }
    let mut now: Vec<File> = files.iter().filter(|f| !used.contains(&f.name.as_str())).cloned().collect();
    let other = now.iter().filter(|f| !is_pdf(&f.data)).count();
    let (mut done, steps) = (0, other + stages.len());
    let mut step = || {
        done += 1;
        if watch(done - 1, steps) { Ok(()) } else { Err(STOPPED.to_string()) }
    };
    for f in now.iter_mut().filter(|f| !is_pdf(&f.data)) {
        step()?;
        // As PDF from here on, under the name that this has.
        let doc = label::document(f.data.clone(), &f.name)?;
        let folder = f.name.rfind(['/', '\\']).map_or("", |i| &f.name[..=i]);
        *f = File::new(format!("{folder}{}.pdf", f.stem()), doc.data().to_vec());
    }
    if now.is_empty() {
        return Err("there is no PDF file".into());
    }
    // Damaged files get a sound structure first.
    if stages[0].op != "decrypt" {
        for f in now.iter_mut() {
            let doc = open(f, &word)?;
            // An empty file can only get pages.
            if doc.page_count() == 0 && !matches!(stages[0].op.as_str(), "insert" | "merge") {
                return Err(format!("{} has no pages", f.name));
            }
            if doc.was_repaired() && !doc.is_encrypted() && !flatten::is_signed(&doc) {
                let leaves: Vec<Leaf> = (0..doc.page_count()).map(Leaf::copy).collect();
                f.data = rewrite(gather(&[&doc], &leaves, None).map_err(|e| e.to_string())?)?.into();
            }
        }
    }
    let opened = stages.iter().any(|s| matches!(s.op.as_str(), "decrypt" | "encrypt"));
    for (i, s) in stages.iter().enumerate() {
        step()?;
        let Some(op) = find(&s.op) else { continue };
        let task = |f: &File| -> Res<File> {
            // What cannot survive is to be given up openly.
            if op.effect != Effect::Rewrites || s.op == "decrypt" {
                return Ok(f.clone());
            }
            let doc = open(f, &word)?;
            if doc.is_encrypted() && !opened {
                return Err("the file is encrypted, which writing it anew would end: a decrypt or an encrypt stage is needed".into());
            }
            if !flatten::is_signed(&doc) {
                return Ok(f.clone());
            }
            if s.options.get("dropSignatures") != Some(&Json::Bool(true)) {
                return Err(SIGNED.into());
            }
            let mut e = Edit::new(&doc);
            flatten::unsign(&mut e);
            Ok(File::new(f.name.clone(), rewrite(e)?))
        };
        let failed = |f: &File, e: String| format!("stage '{}' failed on '{}': {e}", s.op, f.name);
        let ready: Vec<File> = now.iter().map(|f| task(f).map_err(|e| failed(f, e))).collect::<Res<_>>()?;
        let tasks: Vec<Task> = ready
            .iter()
            .map(|f| {
                let doc = if s.op == "decrypt" { Document::from_shared(f.data.clone()).map_err(|e| e.to_string()) } else { open(f, &word) };
                Ok(Task { file: f, doc: doc.map_err(|e| failed(f, e))?, options: &s.options, files, word: &word })
            })
            .collect::<Res<_>>()?;
        let mut out = match &op.run {
            Run::All(run) => vec![run(&tasks).map_err(|e| failed(&now[0], e))?],
            Run::Each(run) => {
                let mut out = Vec::new();
                for t in &tasks {
                    out.extend(run(t).map_err(|e| failed(t.file, e))?);
                }
                out
            }
        };
        if s.op == "encrypt" {
            word = ["ownerPassword", "userPassword"].iter().find_map(|n| s.options.get(n)?.as_str()).unwrap_or("").to_string();
        }
        if op.effect == Effect::Reads && i > 0 {
            now.append(&mut out);
        } else {
            now = out;
        }
    }
    watch(steps, steps);
    Ok(now)
}

#[cfg(test)]
pub mod tests {
    use super::*;

    /// A document whose page `i` is `100 + i` wide and says so, with a
    /// bookmark and a field for each page.
    pub fn sample(pages: usize, more: &str) -> Vec<u8> {
        let mut s = String::from("%PDF-1.7\n");
        let mut put = |n: usize, o: String| s += &format!("{n} 0 obj\n{o}\nendobj\n");
        let refs = |from: usize| (0..pages).map(|i| format!("{} 0 R", from + i)).collect::<Vec<_>>().join(" ");
        put(1, format!("<< /Type /Catalog /Pages 2 0 R /Outlines 3 0 R /AcroForm << /Fields [{}] >> {more} >>", refs(300)));
        put(2, format!("<< /Type /Pages /Kids [{}] /Count {pages} >>", refs(100)));
        put(3, format!("<< /First 200 0 R /Last {} 0 R /Count {pages} >>", 199 + pages));
        put(4, "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".into());
        for i in 0..pages {
            put(100 + i, format!("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 {} 200] /Resources << /Font << /F 4 0 R >> >> /Contents {} 0 R /Annots [{} 0 R] >>", 100 + i, 400 + i, 300 + i));
            let link = |j: usize, k: &str| if j < pages && j != i { format!("/{k} {} 0 R", 200 + j) } else { String::new() };
            put(200 + i, format!("<< /Title (Page {i}) /Parent 3 0 R /Dest [{} 0 R /Fit] {} {} >>", 100 + i, link(i.wrapping_sub(1), "Prev"), link(i + 1, "Next")));
            put(300 + i, format!("<< /Type /Annot /Subtype /Widget /FT /Tx /T (field{i}) /V (v{i}) /Rect [10 10 60 30] /P {} 0 R >>", 100 + i));
            let c = format!("BT /F 12 Tf 10 100 Td (page {i}) Tj ET");
            put(400 + i, format!("<< /Length {} >>\nstream\n{c}\nendstream", c.len()));
        }
        s += "trailer << /Root 1 0 R /Size 500 >>\n";
        s.into_bytes()
    }

    /// The widths of the pages, less 100.
    pub fn shape(f: &File) -> Vec<i32> {
        let d = Document::from_shared(f.data.clone()).unwrap();
        (0..d.page_count()).map(|i| d.page(i).unwrap().media_box().width() as i32 - 100).collect()
    }

    pub fn one(stage: Stage, data: &[u8]) -> File {
        let mut out = run(&[stage], &[File::new("a.pdf", data)]).unwrap();
        assert_eq!(out.len(), 1);
        out.remove(0)
    }

    #[test]
    fn rules() {
        let s = |n: &str| Stage::new(n);
        assert!(check(&[]).is_err());
        assert!(check(&[s("nothing")]).unwrap_err().contains("no operation"));
        assert!(check(&[s("select")]).unwrap_err().contains("\"pages\" is required"));
        assert!(check(&[s("select").with("pages", "1").with("page", "2")]).unwrap_err().contains("unknown option \"page\""));
        assert!(check(&[s("rotate").with("angle", "x")]).unwrap_err().contains("a whole number"));
        assert!(run(&[s("select").with("pages", "9")], &[File::new("a.pdf", sample(2, ""))]).unwrap_err().contains("'a.pdf'"));
        let list = Stage::list(&Json::parse(r#"[{"op":"select","pages":"2,1"},{"op":"rotate","angle":90}]"#).unwrap()).unwrap();
        let out = run(&list, &[File::new("a.pdf", sample(2, ""))]).unwrap();
        assert_eq!(shape(&out[0]), [1, 0]);
        assert_eq!(Document::from_shared(out[0].data.clone()).unwrap().page(0).unwrap().rotation(), 90);
    }

    #[test]
    fn work_that_is_watched() {
        let list = [Stage::new("rotate").with("angle", 90), Stage::new("select").with("pages", "1")];
        let files = [File::new("a.pdf", sample(2, "")), File::new("b.md", "text".as_bytes())];
        let heard = std::sync::Mutex::new(Vec::new());
        let made = run_watched(&list, &files, "", &|done, all| {
            heard.lock().unwrap().push((done, all));
            true
        });
        assert_eq!((made.unwrap().len(), heard.into_inner().unwrap()), (2, vec![(0, 3), (1, 3), (2, 3), (3, 3)]));
        assert_eq!(run_watched(&list, &files, "", &|done, _| done < 2).unwrap_err(), STOPPED);
    }

    #[test]
    fn a_password_opens_what_is_written_anew() {
        let locked = one(Stage::new("encrypt").with("userPassword", "word"), &sample(2, ""));
        let mut list = vec![Stage::new("select").with("pages", "2")];
        assert!(run_with(&list, &[locked.clone()], "word").is_err());
        unlock(&mut list, &[locked.clone()], "word");
        assert_eq!((list.len(), shape(&run_with(&list, &[locked.clone()], "word").unwrap()[0])), (2, vec![1]));
        // What is only added to needs no decryption, nor what is open.
        let mut list = vec![Stage::new("set-metadata").with("metadata", "{}")];
        let stays = find("set-metadata").unwrap().effect != Effect::Rewrites;
        unlock(&mut list, &[locked], "word");
        assert_eq!(list.len() == 1, stays);
        let mut list = vec![Stage::new("select").with("pages", "2")];
        unlock(&mut list, &[File::new("a.pdf", sample(2, ""))], "word");
        assert_eq!(list.len(), 1);
    }
}
