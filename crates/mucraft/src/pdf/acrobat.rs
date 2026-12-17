//! The Acrobat JavaScript API outside forms: annotations and links,
//! optional content groups, bookmarks, embedded files (data objects),
//! templates, page boxes, rotation, labels, words, insertion, deletion and
//! movement of pages, flattening, text watermarks, document information and
//! XMP metadata.
//!
//! Scripts work on a [`Model`] of the document; [`Model::apply`] turns what
//! they changed into object updates for an incremental save or a rewrite.
//! Calls that need a user interface, the network, other files or media
//! players are logged and do nothing.

use super::document::Document;
use super::object::{Bytes, Dict, ObjRef, Object, Stream};
use crate::font::encodings::decode_pdf_text_string;
use crate::geom::{Matrix, Rect};
use crate::js::{date, native, new_array, new_obj, Interp, Kind, Value};
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;

// ---------------------------------------------------------------------------
// Small conversions

/// A PDF text string: PDFDocEncoding for ASCII, else UTF-16BE with a BOM.
pub fn pdf_text(s: &str) -> Object {
    if s.chars().all(|c| (' '..='~').contains(&c) || c == '\n' || c == '\r' || c == '\t') {
        return Object::string(s.as_bytes());
    }
    let mut b = vec![0xfe, 0xff];
    for u in s.encode_utf16() {
        b.extend_from_slice(&u.to_be_bytes());
    }
    Object::string(&b)
}

fn text_of(doc: &Document, o: &Object) -> Option<String> {
    doc.resolve(o).as_string().map(decode_pdf_text_string)
}

/// Parses a PDF date (`D:YYYYMMDDHHmmSSOHH'mm'`) into ms since the epoch.
pub fn parse_pdf_date(s: &str) -> Option<f64> {
    let s = s.trim();
    let s = s.strip_prefix("D:").unwrap_or(s);
    let digits: String = s.chars().take_while(|c| c.is_ascii_digit()).collect();
    if digits.len() < 4 {
        return None;
    }
    let num = |a: usize, b: usize, d: i64| digits.get(a..b).and_then(|x| x.parse::<i64>().ok()).unwrap_or(d);
    let (y, mo, d, h, mi, se) = (num(0, 4, 1970), num(4, 6, 1), num(6, 8, 1), num(8, 10, 0), num(10, 12, 0), num(12, 14, 0));
    let t = date::make(y as f64, (mo - 1) as f64, d as f64, h as f64, mi as f64, se as f64, 0.0);
    let rest: Vec<char> = s[digits.len()..].chars().collect();
    let off = match rest.first() {
        Some('+') | Some('-') => {
            let sign = if rest[0] == '-' { -1.0 } else { 1.0 };
            let ds: String = rest[1..].iter().filter(|c| c.is_ascii_digit()).collect();
            let oh = ds.get(0..2).and_then(|x| x.parse::<f64>().ok()).unwrap_or(0.0);
            let om = ds.get(2..4).and_then(|x| x.parse::<f64>().ok()).unwrap_or(0.0);
            sign * (oh * 3_600_000.0 + om * 60_000.0)
        }
        Some('Z') | Some('z') => 0.0,
        // No offset: local time.
        _ => date::local_offset(t),
    };
    Some(t - off).filter(|t| t.is_finite())
}

/// Formats ms since the epoch as a PDF date in local time.
pub fn format_pdf_date(t: f64) -> String {
    let off = date::local_offset(t);
    let Some(p) = date::parts(t + off) else { return String::new() };
    let om = (off / 60_000.0).round() as i64;
    let tz = if om == 0 { "Z".to_string() } else { format!("{}{:02}'{:02}'", if om < 0 { '-' } else { '+' }, om.abs() / 60, om.abs() % 60) };
    format!("D:{:04}{:02}{:02}{:02}{:02}{:02}{tz}", p.year, p.month + 1, p.day, p.hour, p.min, p.sec)
}

fn num(o: &Object) -> Option<f32> {
    o.as_f32()
}

fn nums(doc: &Document, o: &Object) -> Vec<f32> {
    doc.resolve(o).as_array().map(|a| a.iter().filter_map(|x| doc.resolve(x).as_f32()).collect()).unwrap_or_default()
}

fn obj_nums(v: &[f32]) -> Object {
    Object::from(v.iter().map(|&x| real(x)).collect::<Vec<_>>())
}

fn real(x: f32) -> Object {
    if x.fract() == 0.0 && x.abs() < 1e9 {
        Object::Int(x as i64)
    } else {
        Object::Real((x as f64 * 10000.0).round() / 10000.0)
    }
}

fn js_num(x: f32) -> Value {
    Value::Num((x as f64 * 10000.0).round() / 10000.0)
}

fn js_nums(v: &[f32]) -> Value {
    new_array(v.iter().map(|&x| js_num(x)).collect())
}

/// The numbers of a JS array (nested arrays are flattened).
fn value_nums(v: &Value) -> Vec<f32> {
    let mut out = Vec::new();
    fn walk(v: &Value, out: &mut Vec<f32>, depth: u32) {
        if depth > 8 {
            return;
        }
        match v {
            Value::Obj(o) => {
                if let Kind::Array(a) = &o.borrow().kind {
                    for x in a {
                        walk(x, out, depth + 1);
                    }
                }
            }
            Value::Undef | Value::Null => {}
            x => out.push(x.to_num() as f32),
        }
    }
    walk(v, &mut out, 0);
    out
}

/// The elements of a JS array.
fn value_items(v: &Value) -> Vec<Value> {
    match v {
        Value::Obj(o) => match &o.borrow().kind {
            Kind::Array(a) => a.clone(),
            _ => Vec::new(),
        },
        _ => Vec::new(),
    }
}

/// An Acrobat colour array (`["RGB", r, g, b]`) as PDF colour components.
fn color_to_pdf(v: &Value) -> Option<Vec<f32>> {
    let items = value_items(v);
    let space = items.first()?.to_str();
    let c: Vec<f32> = items[1..].iter().map(|x| x.to_num() as f32).collect();
    Some(match space.as_str() {
        "T" => vec![],
        "G" => c.into_iter().take(1).collect(),
        "RGB" => c.into_iter().take(3).collect(),
        "CMYK" => c.into_iter().take(4).collect(),
        _ => return None,
    })
}

fn color_to_js(c: &[f32]) -> Value {
    let space = match c.len() {
        0 => "T",
        1 => "G",
        3 => "RGB",
        4 => "CMYK",
        _ => "T",
    };
    let mut v = vec![Value::str(space)];
    v.extend(c.iter().map(|&x| js_num(x)));
    new_array(v)
}

fn color_ops(c: &[f32], stroke: bool) -> String {
    let f = |v: &[f32]| v.iter().map(|x| fmt(*x)).collect::<Vec<_>>().join(" ");
    match (c.len(), stroke) {
        (1, false) => format!("{} g", f(c)),
        (1, true) => format!("{} G", f(c)),
        (3, false) => format!("{} rg", f(c)),
        (3, true) => format!("{} RG", f(c)),
        (4, false) => format!("{} k", f(c)),
        (4, true) => format!("{} K", f(c)),
        _ => String::new(),
    }
}

fn fmt(x: f32) -> String {
    let r = (x as f64 * 1000.0).round() / 1000.0;
    if r.fract() == 0.0 {
        format!("{}", r as i64)
    } else {
        format!("{r}")
    }
}

fn arg(a: &[Value], i: usize) -> Value {
    a.get(i).cloned().unwrap_or(Value::Undef)
}

/// A numeric argument, or `d` when missing.
fn arg_num(a: &[Value], i: usize, d: f64) -> f64 {
    match a.get(i) {
        None | Some(Value::Undef) | Some(Value::Null) => d,
        Some(v) => v.to_num(),
    }
}

/// Acrobat methods take positional arguments or one object of named ones.
fn named(it: &mut Interp, a: &[Value], names: &[&str]) -> Vec<Value> {
    if a.len() == 1 && names.len() > 1 {
        if let Value::Obj(o) = &a[0] {
            let plain = matches!(o.borrow().kind, Kind::Plain) && names.iter().any(|n| o.borrow().has_own(n));
            if plain {
                return names.iter().map(|n| it.get(&a[0], n)).collect();
            }
        }
    }
    let mut v = a.to_vec();
    v.resize(names.len().max(a.len()), Value::Undef);
    v
}

fn js_date(t: f64) -> Value {
    crate::js::make_date(t)
}

fn date_of(v: &Value) -> Option<f64> {
    match v {
        Value::Obj(o) => match o.borrow().kind {
            Kind::Date(t) => Some(t),
            _ => None,
        },
        Value::Str(s) => parse_pdf_date(s).or_else(|| Some(date::parse(s)).filter(|t| t.is_finite())),
        Value::Num(n) => Some(*n),
        _ => None,
    }
}

/// Helvetica advance widths (1/1000 em) for ASCII 32..=126.
const HELV: [u16; 95] = [
    278, 278, 355, 556, 556, 889, 667, 191, 333, 333, 389, 584, 278, 333, 278, 278, 556, 556, 556, 556, 556, 556, 556, 556, 556, 556, 278, 278, 584, 584, 584, 556, 1015, 667, 667, 722, 722, 667, 611, 778, 722, 278, 500, 667, 556, 833, 722, 778, 667, 778, 722, 667, 611, 722, 667, 944, 667, 667, 611, 278, 278, 278, 469, 556, 333, 556, 556, 500, 556, 556, 278, 556, 556, 222, 222, 500, 222, 833, 556, 556, 556, 556, 333, 500, 278, 556, 500, 722, 500, 500, 500, 334, 260, 334, 584,
];

fn helv_width(s: &str, size: f32) -> f32 {
    s.chars().map(|c| if (' '..='~').contains(&c) { HELV[c as usize - 32] as f32 } else { 556.0 }).sum::<f32>() * size / 1000.0
}

/// A literal string for a content stream (WinAnsi, unknown characters as ?).
fn pdf_literal(s: &str) -> String {
    let mut out = String::from("(");
    for c in s.chars() {
        match c {
            '(' | ')' | '\\' => {
                out.push('\\');
                out.push(c);
            }
            c if (c as u32) < 32 => out.push(' '),
            c if (c as u32) < 128 => out.push(c),
            c if (c as u32) < 256 => out.push_str(&format!("\\{:03o}", c as u32)),
            _ => out.push('?'),
        }
    }
    out.push(')');
    out
}

// ---------------------------------------------------------------------------
// The model

/// A page of the edited document: an original page or one added by a script.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum PageKey {
    Orig(usize),
    New(usize),
}

struct NewPage {
    w: f32,
    h: f32,
    /// A copy of this page dictionary (a spawned template).
    copy_of: Option<ObjRef>,
}

struct AnnotState {
    page: PageKey,
    r: Option<ObjRef>,
    dict: Dict,
    dirty: bool,
    deleted: bool,
    /// The appearance must be generated again.
    regen: bool,
}

struct OcgState {
    r: ObjRef,
    name: String,
    init: bool,
    state: bool,
    locked: bool,
    intent: Vec<String>,
    renamed: bool,
}

struct FileState {
    name: String,
    spec: Option<Object>,
    desc: String,
    mime: String,
    data: Option<Vec<u8>>,
    size: usize,
    created: Option<f64>,
    modified: Option<f64>,
    changed: bool,
}

struct Mark {
    title: String,
    color: Vec<f32>,
    style: i64,
    open: bool,
    /// The original action or destination entry.
    action: Option<(Vec<u8>, Object)>,
    children: Vec<usize>,
    parent: Option<usize>,
    alive: bool,
}

#[derive(Clone)]
struct Label {
    start: usize,
    style: Option<String>,
    prefix: String,
    first: i64,
}

#[derive(Clone)]
pub struct Word {
    pub text: String,
    /// Quads in default user space: x1 y1 x2 y2 x3 y3 x4 y4 (upper left,
    /// upper right, lower left, lower right).
    pub quads: Vec<[f32; 8]>,
}

struct Overlay {
    page: PageKey,
    content: Vec<u8>,
    resources: Dict,
    on_top: bool,
}

#[derive(Default)]
struct Edits {
    pages: Vec<PageKey>,
    new_pages: Vec<NewPage>,
    pages_dirty: bool,
    annots: Vec<AnnotState>,
    loaded: Vec<PageKey>,
    nm_seq: u32,
    ocgs: Option<Vec<OcgState>>,
    ocg_dirty: bool,
    ocg_order: Option<Object>,
    info: Vec<(String, Option<Object>)>,
    metadata: Option<String>,
    rotate: HashMap<PageKey, i64>,
    boxes: HashMap<(PageKey, &'static str), [f32; 4]>,
    files: Option<Vec<FileState>>,
    files_dirty: bool,
    marks: Option<Vec<Mark>>,
    marks_dirty: bool,
    labels: Option<Vec<Label>>,
    labels_dirty: bool,
    flatten: Vec<(PageKey, bool)>,
    overlays: Vec<Overlay>,
    words: HashMap<usize, Rc<Vec<Word>>>,
    /// doc.applyRedactions(): (keep the marks, only these marks).
    redact: Option<(bool, Option<Vec<String>>)>,
}

/// What scripts see of a document, and what they changed.
pub struct Model {
    doc: Document,
    e: RefCell<Edits>,
}

const BOX_NAMES: [(&str, &[u8]); 5] = [("Media", b"MediaBox"), ("Crop", b"CropBox"), ("Bleed", b"BleedBox"), ("Trim", b"TrimBox"), ("Art", b"ArtBox")];

impl Model {
    pub fn new(doc: &Document) -> Rc<Model> {
        let e = Edits { pages: (0..doc.page_count()).map(PageKey::Orig).collect(), ..Default::default() };
        Rc::new(Model { doc: doc.clone(), e: RefCell::new(e) })
    }

    /// Whether a script changed anything.
    pub fn changed(&self) -> bool {
        let e = self.e.borrow();
        e.pages_dirty
            || e.annots.iter().any(|a| a.dirty || a.deleted || a.r.is_none())
            || e.ocg_dirty
            || !e.info.is_empty()
            || e.metadata.is_some()
            || !e.rotate.is_empty()
            || !e.boxes.is_empty()
            || e.files_dirty
            || e.marks_dirty
            || e.labels_dirty
            || !e.flatten.is_empty()
            || !e.overlays.is_empty()
            || e.redact.is_some()
    }

    /// The redaction a script asked for: (keep the marks, only these names).
    pub fn redaction(&self) -> Option<(bool, Option<Vec<String>>)> {
        self.e.borrow().redact.clone()
    }

    fn page_count(&self) -> usize {
        self.e.borrow().pages.len()
    }

    fn key(&self, n: f64) -> Option<PageKey> {
        let e = self.e.borrow();
        if n.is_nan() || n < 0.0 {
            return None;
        }
        e.pages.get(n as usize).copied()
    }

    /// The (current) dictionary of an original page.
    fn page_dict(&self, i: usize) -> Option<(Option<ObjRef>, Arc<Dict>, super::document::PageNode)> {
        let p = self.doc.page(i).ok()?;
        Some((p.node.id, p.node.dict.clone(), p.node.clone()))
    }

    /// A page box in default user space.
    fn page_box(&self, k: PageKey, which: &str) -> Rect {
        if let Some(b) = self.e.borrow().boxes.get(&(k, BOX_NAMES.iter().find(|b| b.0 == which).map(|b| b.0).unwrap_or("Crop"))) {
            return Rect::from_corners(b[0], b[1], b[2], b[3]);
        }
        match k {
            PageKey::Orig(i) => {
                let Ok(p) = self.doc.page(i) else { return Rect::EMPTY };
                match which {
                    "Media" => p.media_box(),
                    "Crop" => p.crop_box(),
                    other => {
                        let key = BOX_NAMES.iter().find(|b| b.0 == other).map(|b| b.1).unwrap_or(b"CropBox");
                        p.node.dict.get(key).and_then(|r| self.doc.rect(r)).unwrap_or_else(|| p.crop_box())
                    }
                }
            }
            PageKey::New(n) => {
                let e = self.e.borrow();
                let np = &e.new_pages[n];
                match np.copy_of.map(|r| self.doc.get(r)) {
                    Some(Object::Dict(d)) => d.get(b"MediaBox").and_then(|r| self.doc.rect(r)).unwrap_or(Rect::new(0.0, 0.0, np.w, np.h)),
                    _ => Rect::new(0.0, 0.0, np.w, np.h),
                }
            }
        }
    }

    fn rotation(&self, k: PageKey) -> i64 {
        if let Some(r) = self.e.borrow().rotate.get(&k) {
            return *r;
        }
        match k {
            PageKey::Orig(i) => self.doc.page(i).map(|p| p.rotation() as i64).unwrap_or(0),
            PageKey::New(_) => 0,
        }
    }

    // ---- annotations ----

    fn load_annots(&self, k: PageKey) {
        if self.e.borrow().loaded.contains(&k) {
            return;
        }
        let mut list = Vec::new();
        if let PageKey::Orig(i) = k {
            if let Some((_, d, _)) = self.page_dict(i) {
                if let Some(arr) = self.doc.dict_get(&d, b"Annots").as_array() {
                    for item in arr {
                        let r = item.as_ref();
                        if let Some(ad) = self.doc.resolve(item).as_dict() {
                            list.push(AnnotState { page: k, r, dict: ad.clone(), dirty: false, deleted: false, regen: false });
                        }
                    }
                }
            }
        }
        let mut e = self.e.borrow_mut();
        e.loaded.push(k);
        e.annots.extend(list);
    }

    /// Indices of the live annotations of a page (popups excluded).
    fn annots_on(&self, k: PageKey) -> Vec<usize> {
        self.load_annots(k);
        let e = self.e.borrow();
        e.annots.iter().enumerate().filter(|(_, a)| a.page == k && !a.deleted && a.dict.get_name(b"Subtype") != Some(b"Popup")).map(|(i, _)| i).collect()
    }

    fn all_annots(&self) -> Vec<usize> {
        let keys: Vec<PageKey> = self.e.borrow().pages.clone();
        keys.into_iter().flat_map(|k| self.annots_on(k)).collect()
    }

    fn annot_get(&self, idx: usize, key: &str) -> Option<Value> {
        let e = self.e.borrow();
        let a = e.annots.get(idx)?;
        let d = &a.dict;
        let doc = &self.doc;
        let s = |k: &[u8]| d.get(k).and_then(|o| text_of(doc, o)).map(|t| Value::str(&t)).unwrap_or(Value::str(""));
        let flag = |bit: i64| Value::Bool(doc.dict_get_int(d, b"F").unwrap_or(0) & bit != 0);
        let subtype = d.get_name(b"Subtype").map(|n| String::from_utf8_lossy(n).to_string()).unwrap_or_default();
        let points = |k: &[u8]| {
            let v = nums(doc, d.get(k).unwrap_or(&Object::Null));
            new_array(v.chunks(2).filter(|c| c.len() == 2).map(|c| js_nums(c)).collect())
        };
        let bs_w = || doc.dict_get(d, b"BS").as_dict().and_then(|bs| doc.dict_get_f32(bs, b"W")).or_else(|| d.get(b"Border").map(|b| nums(doc, b)).and_then(|b| b.get(2).copied())).unwrap_or(1.0);
        let da = d.get(b"DA").and_then(|o| text_of(doc, o)).unwrap_or_default();
        let (font, size, _) = parse_da(&da);
        let page = self.e_page_index(&e, a.page);
        Some(match key {
            "type" => Value::str(&subtype),
            "name" => s(b"NM"),
            "page" => Value::Num(page as f64),
            "rect" => js_nums(&d.get(b"Rect").and_then(|r| doc.rect(r)).map(|r| [r.x0, r.y0, r.x1, r.y1]).unwrap_or([0.0; 4])),
            "author" => s(b"T"),
            "contents" => s(b"Contents"),
            "subject" => s(b"Subj"),
            "modDate" => d.get(b"M").and_then(|o| text_of(doc, o)).and_then(|t| parse_pdf_date(&t)).map(js_date).unwrap_or(Value::Undef),
            "creationDate" => d.get(b"CreationDate").and_then(|o| text_of(doc, o)).and_then(|t| parse_pdf_date(&t)).map(js_date).unwrap_or(Value::Undef),
            "strokeColor" | "color" => color_to_js(&nums(doc, d.get(b"C").unwrap_or(&Object::Null))),
            "fillColor" => color_to_js(&nums(doc, d.get(b"IC").unwrap_or(&Object::Null))),
            "opacity" => Value::Num(doc.dict_get_f32(d, b"CA").unwrap_or(1.0) as f64),
            "width" => js_num(bs_w()),
            "hidden" => flag(2),
            "print" => flag(4),
            "noView" => flag(32),
            "readOnly" => flag(64),
            "locked" => flag(128),
            "toggleNoView" => flag(256),
            "lockedContents" => flag(512),
            "noteIcon" | "attachIcon" | "soundIcon" | "AP" => Value::str(&d.get_name(b"Name").map(|n| String::from_utf8_lossy(n).to_string()).unwrap_or_else(|| if subtype == "Text" { "Note".into() } else { String::new() })),
            "popupOpen" => Value::Bool(doc.dict_get(d, b"Open").as_bool().unwrap_or(false)),
            "popupRect" => {
                let p = doc.dict_get(d, b"Popup");
                js_nums(&p.as_dict().and_then(|pd| pd.get(b"Rect").and_then(|r| doc.rect(r))).map(|r| [r.x0, r.y0, r.x1, r.y1]).unwrap_or([0.0; 4]))
            }
            "point" => {
                let r = d.get(b"Rect").and_then(|r| doc.rect(r)).unwrap_or(Rect::EMPTY);
                js_nums(&[r.x0, r.y1])
            }
            "points" => points(b"L"),
            "vertices" => points(b"Vertices"),
            "quads" => js_nums(&nums(doc, d.get(b"QuadPoints").unwrap_or(&Object::Null))),
            "inkList" | "gestures" => {
                let list = doc.dict_get(d, b"InkList");
                new_array(list.as_array().map(|a| a.iter().map(|s| {
                    let v = nums(doc, s);
                    new_array(v.chunks(2).filter(|c| c.len() == 2).map(|c| js_nums(c)).collect())
                }).collect()).unwrap_or_default())
            }
            "arrowBegin" | "arrowEnd" => {
                let le = doc.dict_get(d, b"LE");
                let i = if key == "arrowBegin" { 0 } else { 1 };
                Value::str(&le.as_array().and_then(|a| a.get(i)).and_then(|n| n.as_name()).map(|n| String::from_utf8_lossy(n).to_string()).unwrap_or_else(|| "None".into()))
            }
            "textFont" => Value::str(&match font.as_str() {
                "" | "Helv" => "Helvetica".to_string(),
                "TiRo" => "Times-Roman".to_string(),
                "Cour" => "Courier".to_string(),
                f => f.to_string(),
            }),
            "textSize" => Value::Num(if size > 0.0 { size as f64 } else { 10.0 }),
            "alignment" => Value::Num(doc.dict_get_int(d, b"Q").unwrap_or(0) as f64),
            "state" => s(b"State"),
            "stateModel" => s(b"StateModel"),
            "inReplyTo" => {
                let irt = doc.dict_get(d, b"IRT");
                Value::str(&irt.as_dict().and_then(|x| x.get(b"NM")).and_then(|o| text_of(doc, o)).unwrap_or_default())
            }
            "intent" => Value::str(&d.get_name(b"IT").map(|n| String::from_utf8_lossy(n).to_string()).unwrap_or_default()),
            "style" => {
                let st = doc.dict_get(d, b"BS");
                Value::str(if st.as_dict().and_then(|b| b.get_name(b"S")) == Some(b"D") { "D" } else { "S" })
            }
            "dash" => js_nums(&doc.dict_get(d, b"BS").as_dict().map(|b| nums(doc, b.get(b"D").unwrap_or(&Object::Null))).filter(|v| !v.is_empty()).unwrap_or(vec![3.0])),
            "rotate" => Value::Num(doc.dict_get_int(d, b"Rotate").unwrap_or(0) as f64),
            "seqNum" => Value::Num(e.annots.iter().filter(|x| x.page == a.page && !x.deleted).position(|x| std::ptr::eq(x, a)).unwrap_or(0) as f64),
            "leaderLength" => Value::Num(doc.dict_get_f32(d, b"LL").unwrap_or(0.0) as f64),
            "leaderExtend" => Value::Num(doc.dict_get_f32(d, b"LLE").unwrap_or(0.0) as f64),
            "caption" => Value::Bool(doc.dict_get(d, b"Cap").as_bool().unwrap_or(false)),
            "callout" => js_nums(&nums(doc, d.get(b"CL").unwrap_or(&Object::Null))),
            "borderEffectStyle" => Value::str(if doc.dict_get(d, b"BE").as_dict().and_then(|b| b.get_name(b"S")) == Some(b"C") { "C" } else { "S" }),
            "borderEffectIntensity" => Value::Num(doc.dict_get(d, b"BE").as_dict().and_then(|b| doc.dict_get_f32(b, b"I")).unwrap_or(0.0) as f64),
            "richContents" => {
                let span = new_obj("Object", Kind::Plain);
                if let Value::Obj(o) = &span {
                    o.borrow_mut().set_own("text", s(b"Contents"));
                }
                new_array(vec![span])
            }
            "delay" => Value::Bool(false),
            "transitions" => new_array(vec![]),
            "cAttachmentPath" | "attachment" if subtype == "FileAttachment" => {
                let fs = doc.dict_get(d, b"FS");
                Value::str(&fs.as_dict().and_then(|f| f.get(b"UF").or_else(|| f.get(b"F"))).and_then(|o| text_of(doc, o)).unwrap_or_default())
            }
            _ => return None,
        })
    }

    fn e_page_index(&self, e: &Edits, k: PageKey) -> usize {
        e.pages.iter().position(|p| *p == k).unwrap_or(0)
    }

    /// Sets an annotation property; false for an unknown or read-only one.
    fn annot_set(&self, idx: usize, key: &str, v: &Value) -> bool {
        let page = if key == "page" { self.key(v.to_num()) } else { None };
        if let Some(k) = page {
            // Its annotations are rewritten, so they must be known.
            self.load_annots(k);
        }
        let mut e = self.e.borrow_mut();
        let Some(a) = e.annots.get_mut(idx) else { return false };
        let d = &mut a.dict;
        let mut regen = true;
        let set_flag = |d: &mut Dict, bit: i64, on: bool| {
            let f = d.get_int(b"F").unwrap_or(0);
            d.set(b"F", Object::Int(if on { f | bit } else { f & !bit }));
        };
        let pts = |v: &Value| obj_nums(&value_nums(v));
        match key {
            "type" => d.set(b"Subtype", Object::name(v.to_str().as_bytes())),
            "name" => {
                d.set(b"NM", pdf_text(&v.to_str()));
                regen = false;
            }
            "page" => match page {
                Some(k) => {
                    a.page = k;
                    regen = false;
                }
                None => return false,
            },
            "rect" => {
                let r = value_nums(v);
                if r.len() < 4 {
                    return false;
                }
                let r = Rect::from_corners(r[0], r[1], r[2], r[3]);
                d.set(b"Rect", obj_nums(&[r.x0, r.y0, r.x1, r.y1]));
            }
            "author" => {
                d.set(b"T", pdf_text(&v.to_str()));
                regen = false;
            }
            "contents" => d.set(b"Contents", pdf_text(&v.to_str())),
            "subject" => {
                d.set(b"Subj", pdf_text(&v.to_str()));
                regen = false;
            }
            "modDate" | "creationDate" => {
                let Some(t) = date_of(v) else { return false };
                d.set(if key == "modDate" { b"M" as &[u8] } else { b"CreationDate" }, pdf_text(&format_pdf_date(t)));
                regen = false;
            }
            "strokeColor" | "color" => match color_to_pdf(v) {
                Some(c) => d.set(b"C", obj_nums(&c)),
                None => return false,
            },
            "fillColor" => match color_to_pdf(v) {
                Some(c) if c.is_empty() => {
                    d.remove(b"IC");
                }
                Some(c) => d.set(b"IC", obj_nums(&c)),
                None => return false,
            },
            "opacity" => d.set(b"CA", real(v.to_num().clamp(0.0, 1.0) as f32)),
            "width" | "style" | "dash" => {
                let mut bs = match d.get(b"BS") {
                    Some(Object::Dict(b)) => (**b).clone(),
                    _ => Dict::new(),
                };
                match key {
                    "width" => bs.set(b"W", real(v.to_num().max(0.0) as f32)),
                    "style" => bs.set(b"S", Object::name(if v.to_str() == "D" { b"D" } else { b"S" })),
                    _ => bs.set(b"D", obj_nums(&value_nums(v))),
                }
                d.set(b"BS", Object::from(bs));
            }
            "hidden" => set_flag(d, 2, v.truthy()),
            "print" => set_flag(d, 4, v.truthy()),
            "noView" => set_flag(d, 32, v.truthy()),
            "readOnly" => set_flag(d, 64, v.truthy()),
            "locked" => set_flag(d, 128, v.truthy()),
            "toggleNoView" => set_flag(d, 256, v.truthy()),
            "lockedContents" => set_flag(d, 512, v.truthy()),
            "noteIcon" | "attachIcon" | "soundIcon" | "AP" => d.set(b"Name", Object::name(v.to_str().as_bytes())),
            "popupOpen" => {
                d.set(b"Open", Object::Bool(v.truthy()));
                regen = false;
            }
            "point" => {
                let p = value_nums(v);
                if p.len() < 2 {
                    return false;
                }
                d.set(b"Rect", obj_nums(&[p[0], p[1] - 20.0, p[0] + 20.0, p[1]]));
            }
            "points" => d.set(b"L", pts(v)),
            "vertices" => d.set(b"Vertices", pts(v)),
            "quads" => d.set(b"QuadPoints", pts(v)),
            "inkList" | "gestures" => {
                let strokes: Vec<Object> = value_items(v).iter().map(|s| obj_nums(&value_nums(s))).collect();
                d.set(b"InkList", Object::from(strokes));
            }
            "arrowBegin" | "arrowEnd" => {
                let mut le: Vec<Object> = d.get(b"LE").and_then(|o| o.as_array()).map(|a| a.to_vec()).unwrap_or_else(|| vec![Object::name(b"None"), Object::name(b"None")]);
                le.resize(2, Object::name(b"None"));
                le[if key == "arrowBegin" { 0 } else { 1 }] = Object::name(v.to_str().as_bytes());
                d.set(b"LE", Object::from(le));
            }
            "textFont" | "textSize" => {
                let da = d.get(b"DA").and_then(|o| o.as_string()).map(decode_pdf_text_string).unwrap_or_else(|| "/Helv 10 Tf 0 g".into());
                let (font, size, color) = parse_da(&da);
                let (font, size) = if key == "textFont" {
                    let f = match v.to_str().as_str() {
                        "Helvetica" | "Helv" => "Helv".to_string(),
                        "Times-Roman" | "TiRo" => "TiRo".to_string(),
                        "Courier" | "Cour" => "Cour".to_string(),
                        other => other.replace(' ', ""),
                    };
                    (f, size)
                } else {
                    (if font.is_empty() { "Helv".into() } else { font }, v.to_num() as f32)
                };
                d.set(b"DA", Object::string(format!("/{font} {} Tf {}", fmt(size), if color.is_empty() { "0 g".to_string() } else { color }).as_bytes()));
            }
            "alignment" => d.set(b"Q", Object::Int(v.to_num() as i64)),
            "state" => {
                d.set(b"State", pdf_text(&v.to_str()));
                regen = false;
            }
            "stateModel" => {
                d.set(b"StateModel", pdf_text(&v.to_str()));
                regen = false;
            }
            "intent" => d.set(b"IT", Object::name(v.to_str().as_bytes())),
            "rotate" => d.set(b"Rotate", Object::Int(v.to_num() as i64)),
            "leaderLength" => d.set(b"LL", real(v.to_num() as f32)),
            "leaderExtend" => d.set(b"LLE", real(v.to_num() as f32)),
            "caption" => d.set(b"Cap", Object::Bool(v.truthy())),
            "callout" => d.set(b"CL", pts(v)),
            "borderEffectStyle" | "borderEffectIntensity" => {
                let mut be = match d.get(b"BE") {
                    Some(Object::Dict(b)) => (**b).clone(),
                    _ => Dict::new(),
                };
                if key == "borderEffectStyle" {
                    be.set(b"S", Object::name(if v.to_str() == "C" { b"C" } else { b"S" }));
                } else {
                    be.set(b"I", real(v.to_num() as f32));
                }
                d.set(b"BE", Object::from(be));
            }
            "richContents" => {
                let text: String = value_items(v).iter().map(|s| match s {
                    Value::Obj(_) => s.as_obj().and_then(|o| o.borrow().get_own("text")).map(|t| t.to_str()).unwrap_or_default(),
                    other => other.to_str(),
                }).collect();
                d.set(b"Contents", pdf_text(&text));
            }
            "inReplyTo" | "seqNum" | "doc" | "delay" | "transitions" | "popupRect" => {
                return true;
            }
            _ => return false,
        }
        a.dirty = true;
        if regen {
            a.regen = true;
        }
        true
    }

    fn new_annot(&self, page: PageKey, subtype: &str) -> usize {
        self.load_annots(page);
        let mut e = self.e.borrow_mut();
        e.nm_seq += 1;
        let now = date::now_ms();
        let mut d = Dict::new();
        d.set(b"Type", Object::name(b"Annot"));
        d.set(b"Subtype", Object::name(subtype.as_bytes()));
        d.set(b"Rect", obj_nums(&[0.0, 0.0, 0.0, 0.0]));
        d.set(b"F", Object::Int(4));
        d.set(b"NM", pdf_text(&format!("mucraft-{:x}-{}", now as u64, e.nm_seq)));
        d.set(b"M", pdf_text(&format_pdf_date(now)));
        d.set(b"CreationDate", pdf_text(&format_pdf_date(now)));
        let c: &[f32] = match subtype {
            "Text" | "Highlight" | "FileAttachment" | "Sound" => &[1.0, 1.0, 0.0],
            "Link" | "FreeText" => &[],
            _ => &[1.0, 0.0, 0.0],
        };
        if !c.is_empty() {
            d.set(b"C", obj_nums(c));
        }
        if subtype == "FreeText" {
            d.set(b"DA", Object::string(b"/Helv 10 Tf 0 g"));
        }
        if subtype == "Link" {
            d.set(b"Border", obj_nums(&[0.0, 0.0, 0.0]));
        }
        e.annots.push(AnnotState { page, r: None, dict: d, dirty: true, deleted: false, regen: true });
        e.annots.len() - 1
    }

    // ---- words ----

    pub fn words(&self, i: usize) -> Rc<Vec<Word>> {
        if let Some(w) = self.e.borrow().words.get(&i) {
            return w.clone();
        }
        let mut out: Vec<Word> = Vec::new();
        if let Ok(page) = self.doc.page(i) {
            let inv = page.base_transform().invert().unwrap_or(Matrix::IDENTITY);
            let chars = crate::text::extract_chars(&page);
            let mut cur: Option<Word> = None;
            let mut prev: Option<&crate::text::TextChar> = None;
            for c in &chars {
                let gap = prev.map(|p| {
                    let dx = c.x - p.x1;
                    let dy = c.y - p.y1;
                    (dx * dx + dy * dy).sqrt() > c.size.max(1.0) * 0.15 || (c.y - p.y).abs() > c.size * 0.5
                });
                let is_space = c.text.chars().all(char::is_whitespace);
                if gap == Some(true) || is_space {
                    if let Some(mut w) = cur.take() {
                        w.text.push(' ');
                        out.push(w);
                    }
                }
                if !is_space {
                    let b = c.bbox();
                    let corners = [(b.x0, b.y0), (b.x1, b.y0), (b.x0, b.y1), (b.x1, b.y1)];
                    let mut q = [0f32; 8];
                    for (n, (x, y)) in corners.iter().enumerate() {
                        let (ux, uy) = inv.transform_xy(*x, *y);
                        q[n * 2] = ux;
                        q[n * 2 + 1] = uy;
                    }
                    let w = cur.get_or_insert_with(|| Word { text: String::new(), quads: Vec::new() });
                    w.text.push_str(&c.text);
                    // One quad per word line: grow the last one.
                    match w.quads.last_mut() {
                        Some(last) if (last[1] - q[1]).abs() < 0.5 => {
                            last[2] = q[2];
                            last[3] = q[3];
                            last[6] = q[6];
                            last[7] = q[7];
                        }
                        _ => w.quads.push(q),
                    }
                }
                prev = Some(c);
            }
            if let Some(w) = cur {
                out.push(w);
            }
            if let Some(w) = out.last_mut() {
                if w.text.ends_with(' ') {
                    w.text.pop();
                }
            }
        }
        let rc = Rc::new(out);
        self.e.borrow_mut().words.insert(i, rc.clone());
        rc
    }

    // ---- optional content ----

    fn ocgs(&self) -> std::cell::RefMut<'_, Vec<OcgState>> {
        if self.e.borrow().ocgs.is_none() {
            let doc = &self.doc;
            let cat = doc.catalog();
            let ocp = doc.dict_get(&cat, b"OCProperties");
            let mut list = Vec::new();
            if let Some(ocp) = ocp.as_dict() {
                let d = doc.dict_get(ocp, b"D");
                let dd = d.as_dict().cloned().unwrap_or_default();
                let base_on = dd.get_name(b"BaseState") != Some(b"OFF");
                let refs = |k: &[u8]| -> Vec<ObjRef> { doc.dict_get(&dd, k).as_array().map(|a| a.iter().filter_map(|x| x.as_ref()).collect()).unwrap_or_default() };
                let (on, off, locked) = (refs(b"ON"), refs(b"OFF"), refs(b"Locked"));
                if let Some(arr) = doc.dict_get(ocp, b"OCGs").as_array() {
                    for x in arr {
                        let Some(r) = x.as_ref() else { continue };
                        let g = doc.get(r);
                        let Some(gd) = g.as_dict() else { continue };
                        let init = if on.contains(&r) { true } else if off.contains(&r) { false } else { base_on };
                        let intent = match doc.dict_get(gd, b"Intent") {
                            Object::Name(n) => vec![n.as_str().to_string()],
                            Object::Array(a) => a.iter().filter_map(|n| n.as_name().map(|b| String::from_utf8_lossy(b).to_string())).collect(),
                            _ => vec!["View".into()],
                        };
                        list.push(OcgState { r, name: gd.get(b"Name").and_then(|o| text_of(doc, o)).unwrap_or_default(), init, state: init, locked: locked.contains(&r), intent, renamed: false });
                    }
                }
            }
            self.e.borrow_mut().ocgs = Some(list);
        }
        std::cell::RefMut::map(self.e.borrow_mut(), |e| e.ocgs.as_mut().unwrap())
    }

    /// OCGs referenced from a page's resources and annotations.
    fn page_ocgs(&self, i: usize) -> Vec<ObjRef> {
        let mut out = Vec::new();
        let Ok(p) = self.doc.page(i) else { return out };
        let doc = &self.doc;
        let add = |o: &Object, out: &mut Vec<ObjRef>| {
            let Some(r) = o.as_ref() else { return };
            let d = doc.get(r);
            let Some(dd) = d.as_dict() else { return };
            if dd.is_type(b"OCMD") {
                match doc.dict_get(dd, b"OCGs") {
                    Object::Array(a) => out.extend(a.iter().filter_map(|x| x.as_ref())),
                    _ => out.extend(dd.get(b"OCGs").and_then(|x| x.as_ref())),
                }
            } else {
                out.push(r);
            }
        };
        if let Some(res) = p.resources() {
            if let Some(props) = doc.dict_get(&res, b"Properties").as_dict() {
                for (_, v) in props.iter() {
                    add(v, &mut out);
                }
            }
            if let Some(xo) = doc.dict_get(&res, b"XObject").as_dict() {
                for (_, v) in xo.iter() {
                    if let Some(s) = doc.resolve(v).as_stream() {
                        if let Some(oc) = s.dict.get(b"OC") {
                            add(oc, &mut out);
                        }
                    }
                }
            }
        }
        for a in p.annotations() {
            if let Some(oc) = a.get(b"OC") {
                add(oc, &mut out);
            }
        }
        out.sort_by_key(|r| r.num);
        out.dedup();
        out
    }

    // ---- embedded files ----

    fn files(&self) -> std::cell::RefMut<'_, Vec<FileState>> {
        if self.e.borrow().files.is_none() {
            let doc = &self.doc;
            let mut list = Vec::new();
            let cat = doc.catalog();
            let names = doc.dict_get(&cat, b"Names");
            if let Some(ef) = names.as_dict().map(|n| doc.dict_get(n, b"EmbeddedFiles")) {
                let mut stack = vec![ef];
                let mut guard = 0;
                while let Some(node) = stack.pop() {
                    guard += 1;
                    if guard > 10_000 {
                        break;
                    }
                    let Some(nd) = node.as_dict() else { continue };
                    if let Some(arr) = doc.dict_get(nd, b"Names").as_array() {
                        for pair in arr.chunks(2) {
                            if pair.len() != 2 {
                                continue;
                            }
                            let name = text_of(doc, &pair[0]).unwrap_or_default();
                            let spec = doc.resolve(&pair[1]);
                            let sd = spec.as_dict().cloned().unwrap_or_default();
                            let ef = doc.dict_get(&sd, b"EF");
                            let stream = ef.as_dict().map(|e| doc.dict_get(e, b"UF")).filter(|o| !o.is_null()).or_else(|| ef.as_dict().map(|e| doc.dict_get(e, b"F")));
                            let st = stream.as_ref().and_then(|s| s.as_stream().cloned());
                            let params = st.as_ref().map(|s| doc.dict_get(&s.dict, b"Params")).and_then(|p| p.as_dict().cloned()).unwrap_or_default();
                            let date = |k: &[u8]| params.get(k).and_then(|o| text_of(doc, o)).and_then(|t| parse_pdf_date(&t));
                            list.push(FileState {
                                name,
                                spec: Some(pair[1].clone()),
                                desc: sd.get(b"Desc").and_then(|o| text_of(doc, o)).unwrap_or_default(),
                                mime: st.as_ref().and_then(|s| s.dict.get_name(b"Subtype")).map(|n| String::from_utf8_lossy(n).replace("#2F", "/")).unwrap_or_default(),
                                data: None,
                                size: doc.dict_get_int(&params, b"Size").map(|s| s as usize).unwrap_or(0),
                                created: date(b"CreationDate"),
                                modified: date(b"ModDate"),
                                changed: false,
                            });
                        }
                    }
                    if let Some(kids) = doc.dict_get(nd, b"Kids").as_array() {
                        for k in kids.iter().rev() {
                            stack.push(doc.resolve(k));
                        }
                    }
                }
            }
            self.e.borrow_mut().files = Some(list);
        }
        std::cell::RefMut::map(self.e.borrow_mut(), |e| e.files.as_mut().unwrap())
    }

    fn file_data(&self, name: &str) -> Option<Vec<u8>> {
        let (spec, data) = {
            let files = self.files();
            let f = files.iter().find(|f| f.name == name)?;
            (f.spec.clone(), f.data.clone())
        };
        if let Some(d) = data {
            return Some(d);
        }
        let doc = &self.doc;
        let sd = doc.resolve(&spec?);
        let ef = doc.dict_get(sd.as_dict()?, b"EF");
        let st = ef.as_dict().map(|e| doc.dict_get(e, b"UF")).filter(|o| !o.is_null()).or_else(|| ef.as_dict().map(|e| doc.dict_get(e, b"F")))?;
        let s = st.as_stream()?;
        doc.decode_stream(s).ok()
    }

    // ---- bookmarks ----

    fn marks(&self) -> std::cell::RefMut<'_, Vec<Mark>> {
        if self.e.borrow().marks.is_none() {
            let doc = &self.doc;
            let mut list = vec![Mark { title: String::new(), color: vec![0.0, 0.0, 0.0], style: 0, open: true, action: None, children: vec![], parent: None, alive: true }];
            let cat = doc.catalog();
            let root = doc.dict_get(&cat, b"Outlines");
            fn walk(doc: &Document, first: Object, parent: usize, list: &mut Vec<Mark>, depth: u32, seen: &mut Vec<ObjRef>) {
                if depth > 64 {
                    return;
                }
                let mut cur = first;
                while let Some(r) = cur.as_ref() {
                    if seen.contains(&r) || seen.len() > 100_000 {
                        break;
                    }
                    seen.push(r);
                    let o = doc.get(r);
                    let Some(d) = o.as_dict() else { break };
                    let action = d.get(b"A").map(|a| (b"A".to_vec(), a.clone())).or_else(|| d.get(b"Dest").map(|a| (b"Dest".to_vec(), a.clone())));
                    let idx = list.len();
                    list.push(Mark {
                        title: d.get(b"Title").and_then(|t| doc.resolve(t).as_string().map(decode_pdf_text_string)).unwrap_or_default(),
                        color: d.get(b"C").map(|c| doc.resolve(c).as_array().map(|a| a.iter().filter_map(|x| x.as_f32()).collect()).unwrap_or_default()).unwrap_or(vec![0.0, 0.0, 0.0]),
                        style: doc.dict_get_int(d, b"F").unwrap_or(0),
                        open: doc.dict_get_int(d, b"Count").unwrap_or(0) > 0,
                        action,
                        children: vec![],
                        parent: Some(parent),
                        alive: true,
                    });
                    list[parent].children.push(idx);
                    if let Some(f) = d.get(b"First") {
                        walk(doc, f.clone(), idx, list, depth + 1, seen);
                    }
                    cur = d.get(b"Next").cloned().unwrap_or(Object::Null);
                }
            }
            if let Some(rd) = root.as_dict() {
                if let Some(f) = rd.get(b"First") {
                    walk(doc, f.clone(), 0, &mut list, 0, &mut Vec::new());
                }
            }
            self.e.borrow_mut().marks = Some(list);
        }
        std::cell::RefMut::map(self.e.borrow_mut(), |e| e.marks.as_mut().unwrap())
    }

    // ---- page labels ----

    fn labels(&self) -> std::cell::RefMut<'_, Vec<Label>> {
        if self.e.borrow().labels.is_none() {
            let doc = &self.doc;
            let mut list = Vec::new();
            let cat = doc.catalog();
            let pl = doc.dict_get(&cat, b"PageLabels");
            let mut stack = vec![pl];
            let mut guard = 0;
            while let Some(node) = stack.pop() {
                guard += 1;
                if guard > 10_000 {
                    break;
                }
                let Some(nd) = node.as_dict() else { continue };
                if let Some(arr) = doc.dict_get(nd, b"Nums").as_array() {
                    for pair in arr.chunks(2) {
                        if pair.len() == 2 {
                            let start = doc.resolve(&pair[0]).as_int().unwrap_or(0).max(0) as usize;
                            let ld = doc.resolve(&pair[1]);
                            let ld = ld.as_dict().cloned().unwrap_or_default();
                            list.push(Label {
                                start,
                                style: ld.get_name(b"S").map(|s| String::from_utf8_lossy(s).to_string()),
                                prefix: ld.get(b"P").and_then(|o| text_of(doc, o)).unwrap_or_default(),
                                first: doc.dict_get_int(&ld, b"St").unwrap_or(1),
                            });
                        }
                    }
                }
                if let Some(kids) = doc.dict_get(nd, b"Kids").as_array() {
                    for k in kids.iter().rev() {
                        stack.push(doc.resolve(k));
                    }
                }
            }
            list.sort_by_key(|l| l.start);
            self.e.borrow_mut().labels = Some(list);
        }
        std::cell::RefMut::map(self.e.borrow_mut(), |e| e.labels.as_mut().unwrap())
    }

    fn page_label(&self, n: usize) -> String {
        let labels = self.labels().clone();
        let Some(l) = labels.iter().rev().find(|l| l.start <= n) else { return (n + 1).to_string() };
        let v = l.first + (n - l.start) as i64;
        let body = match l.style.as_deref() {
            Some("D") => v.to_string(),
            Some("R") => roman(v),
            Some("r") => roman(v).to_lowercase(),
            Some("A") => letters(v),
            Some("a") => letters(v).to_lowercase(),
            _ => String::new(),
        };
        format!("{}{body}", l.prefix)
    }

    // ---- info ----

    fn info_get(&self, key: &str) -> Option<Object> {
        if let Some((_, v)) = self.e.borrow().info.iter().rev().find(|(k, _)| k == key) {
            return v.clone();
        }
        let info = self.doc.info()?;
        info.get(key.as_bytes()).map(|o| self.doc.resolve(o))
    }

    fn info_keys(&self) -> Vec<String> {
        let mut keys: Vec<String> = self.doc.info().map(|i| i.iter().map(|(k, _)| k.as_str().to_string()).collect()).unwrap_or_default();
        for (k, v) in self.e.borrow().info.iter() {
            if v.is_some() && !keys.contains(k) {
                keys.push(k.clone());
            }
            if v.is_none() {
                keys.retain(|x| x != k);
            }
        }
        keys
    }

    fn metadata(&self) -> String {
        if let Some(m) = &self.e.borrow().metadata {
            return m.clone();
        }
        let cat = self.doc.catalog();
        let m = self.doc.dict_get(&cat, b"Metadata");
        m.as_stream().and_then(|s| self.doc.decode_stream(s).ok()).map(|b| String::from_utf8_lossy(&b).to_string()).unwrap_or_default()
    }
}

fn roman(mut n: i64) -> String {
    if n <= 0 {
        return n.to_string();
    }
    let table = [(1000, "M"), (900, "CM"), (500, "D"), (400, "CD"), (100, "C"), (90, "XC"), (50, "L"), (40, "XL"), (10, "X"), (9, "IX"), (5, "V"), (4, "IV"), (1, "I")];
    let mut s = String::new();
    for (v, r) in table {
        while n >= v {
            s.push_str(r);
            n -= v;
        }
    }
    s
}

/// A, B, …, Z, AA, BB, … (the PDF page label letter style).
fn letters(n: i64) -> String {
    if n <= 0 {
        return String::new();
    }
    let c = (b'A' + ((n - 1) % 26) as u8) as char;
    c.to_string().repeat(((n - 1) / 26 + 1) as usize)
}

/// Splits a default appearance string into (font, size, colour operators).
fn parse_da(da: &str) -> (String, f32, String) {
    let toks: Vec<&str> = da.split_whitespace().collect();
    let mut font = String::new();
    let mut size = 0.0;
    let mut color = String::new();
    for (i, t) in toks.iter().enumerate() {
        match *t {
            "Tf" if i >= 2 => {
                font = toks[i - 2].trim_start_matches('/').to_string();
                size = toks[i - 1].parse().unwrap_or(0.0);
            }
            "g" | "rg" | "k" => {
                let n = match *t {
                    "g" => 1,
                    "rg" => 3,
                    _ => 4,
                };
                if i >= n {
                    color = toks[i - n..=i].join(" ");
                }
            }
            _ => {}
        }
    }
    (font, size, color)
}

// ---------------------------------------------------------------------------
// Appearance streams for annotations made or changed by scripts

fn ellipse(r: &Rect) -> String {
    let (cx, cy) = ((r.x0 + r.x1) / 2.0, (r.y0 + r.y1) / 2.0);
    let (rx, ry) = (r.width() / 2.0, r.height() / 2.0);
    let k = 0.552_284_8;
    let (ox, oy) = (rx * k, ry * k);
    format!(
        "{} {} m {} {} {} {} {} {} c {} {} {} {} {} {} c {} {} {} {} {} {} c {} {} {} {} {} {} c h",
        fmt(cx + rx), fmt(cy),
        fmt(cx + rx), fmt(cy + oy), fmt(cx + ox), fmt(cy + ry), fmt(cx), fmt(cy + ry),
        fmt(cx - ox), fmt(cy + ry), fmt(cx - rx), fmt(cy + oy), fmt(cx - rx), fmt(cy),
        fmt(cx - rx), fmt(cy - oy), fmt(cx - ox), fmt(cy - ry), fmt(cx), fmt(cy - ry),
        fmt(cx + ox), fmt(cy - ry), fmt(cx + rx), fmt(cy - oy), fmt(cx + rx), fmt(cy),
    )
}

fn polyline(p: &[f32]) -> String {
    let mut s = String::new();
    for (i, c) in p.chunks(2).filter(|c| c.len() == 2).enumerate() {
        s.push_str(&format!("{} {} {} ", fmt(c[0]), fmt(c[1]), if i == 0 { "m" } else { "l" }));
    }
    s
}

/// A line ending at (x, y) pointing away from (fx, fy).
fn line_ending(kind: &str, x: f32, y: f32, fx: f32, fy: f32, w: f32) -> String {
    let (dx, dy) = (x - fx, y - fy);
    let len = (dx * dx + dy * dy).sqrt().max(1e-3);
    let (ux, uy) = (dx / len, dy / len);
    let s = (w * 3.0).max(6.0);
    let (bx, by) = (x - ux * s, y - uy * s);
    let (px, py) = (-uy * s * 0.5, ux * s * 0.5);
    match kind {
        "OpenArrow" => format!("{} {} m {} {} l {} {} l S ", fmt(bx + px), fmt(by + py), fmt(x), fmt(y), fmt(bx - px), fmt(by - py)),
        "ClosedArrow" => format!("{} {} m {} {} l {} {} l h B ", fmt(bx + px), fmt(by + py), fmt(x), fmt(y), fmt(bx - px), fmt(by - py)),
        "Square" => format!("{} {} {} {} re B ", fmt(x - s / 2.0), fmt(y - s / 2.0), fmt(s), fmt(s)),
        "Circle" => format!("{} B ", ellipse(&Rect::new(x - s / 2.0, y - s / 2.0, x + s / 2.0, y + s / 2.0))),
        "Diamond" => format!("{} {} m {} {} l {} {} l {} {} l h B ", fmt(x), fmt(y + s / 2.0), fmt(x + s / 2.0), fmt(y), fmt(x), fmt(y - s / 2.0), fmt(x - s / 2.0), fmt(y)),
        "Butt" => format!("{} {} m {} {} l S ", fmt(x + px), fmt(y + py), fmt(x - px), fmt(y - py)),
        "Slash" => format!("{} {} m {} {} l S ", fmt(x + px + ux * s * 0.3), fmt(y + py + uy * s * 0.3), fmt(x - px - ux * s * 0.3), fmt(y - py - uy * s * 0.3)),
        _ => String::new(),
    }
}

/// Wraps text into lines that fit `width` at `size` (Helvetica metrics).
fn wrap(text: &str, size: f32, width: f32) -> Vec<String> {
    let mut lines = Vec::new();
    for para in text.split(['\r', '\n']) {
        let mut cur = String::new();
        for word in para.split(' ') {
            let cand = if cur.is_empty() { word.to_string() } else { format!("{cur} {word}") };
            if helv_width(&cand, size) > width && !cur.is_empty() {
                lines.push(std::mem::take(&mut cur));
                cur = word.to_string();
            } else {
                cur = cand;
            }
        }
        lines.push(cur);
    }
    lines
}

/// What to draw for a markup or shape annotation that has no /AP: the
/// annotation, with the rectangle that fits the drawing, and its appearance.
pub(crate) fn appearance(doc: &Document, annot: &Dict) -> Option<(Dict, Object)> {
    let sub = annot.get_name(b"Subtype")?;
    let markup = matches!(sub, b"Highlight" | b"Underline" | b"StrikeOut" | b"Squiggly");
    if !markup && !matches!(sub, b"Square" | b"Circle" | b"Line" | b"Ink" | b"PolyLine" | b"Polygon") {
        return None;
    }
    let mut d = annot.clone();
    for k in [&b"Rect"[..], b"C", b"IC", b"BS", b"CA", b"L", b"LE", b"Vertices", b"QuadPoints", b"InkList"] {
        if d.contains(k) {
            let v = match doc.dict_get(annot, k) {
                Object::Array(a) => Object::from(a.iter().map(|x| doc.resolve(x)).collect::<Vec<_>>()),
                v => v,
            };
            d.set(k, v);
        }
    }
    if !d.contains(b"BS") {
        if let Some(w) = doc.dict_get(annot, b"Border").as_array().and_then(|b| b.get(2)).and_then(|w| doc.resolve(w).as_f32()) {
            let mut bs = Dict::new();
            bs.set(b"W", real(w));
            d.set(b"BS", Object::from(bs));
        }
    }
    if !d.contains(b"C") {
        d.set(b"C", obj_nums(if sub == b"Highlight" { &[1.0, 1.0, 0.0] } else { &[0.0, 0.0, 0.0] }));
    }
    // An empty /C is no colour at all.
    let clear = d.get(b"C").and_then(|c| c.as_array()).is_some_and(|c| c.is_empty());
    if clear && !matches!(sub, b"Square" | b"Circle") {
        return None;
    }
    let ap = synthesize(&mut d)?;
    Some((d, ap))
}

/// The normal appearance of an annotation, when its type is drawn by
/// MuCraft; the rectangle may grow to fit what is drawn.
fn synthesize(d: &mut Dict) -> Option<Object> {
    let sub = d.get_name(b"Subtype")?.to_vec();
    let rect = d.get(b"Rect").and_then(|r| r.to_f32_array::<4>()).map(|r| Rect::from_corners(r[0], r[1], r[2], r[3])).unwrap_or(Rect::EMPTY);
    let n = |k: &[u8]| d.get(k).and_then(|o| o.as_array()).map(|a| a.iter().filter_map(num).collect::<Vec<f32>>()).unwrap_or_default();
    let stroke = n(b"C");
    let fill = n(b"IC");
    let w = d.get(b"BS").and_then(|b| b.as_dict()).and_then(|b| b.get_f32(b"W")).unwrap_or(1.0);
    let dash = d.get(b"BS").and_then(|b| b.as_dict()).filter(|b| b.get_name(b"S") == Some(b"D")).map(|b| b.get(b"D").and_then(|x| x.as_array()).map(|a| a.iter().filter_map(num).collect::<Vec<f32>>()).unwrap_or(vec![3.0]));
    let opacity = d.get_f32(b"CA").unwrap_or(1.0);
    let mut c = String::new();
    let mut bbox = rect;
    let mut gs = Dict::new();
    let mut fonts = Dict::new();
    let stroke_setup = |c: &mut String| {
        c.push_str(&format!("{} w ", fmt(w)));
        if let Some(dash) = &dash {
            c.push_str(&format!("[{}] 0 d ", dash.iter().map(|x| fmt(*x)).collect::<Vec<_>>().join(" ")));
        }
        c.push_str(&color_ops(&stroke, true));
        c.push(' ');
    };
    match sub.as_slice() {
        b"Square" | b"Circle" => {
            let r = Rect::new(rect.x0 + w / 2.0, rect.y0 + w / 2.0, rect.x1 - w / 2.0, rect.y1 - w / 2.0);
            stroke_setup(&mut c);
            if !fill.is_empty() {
                c.push_str(&color_ops(&fill, false));
                c.push(' ');
            }
            let path = if sub == b"Square" { format!("{} {} {} {} re", fmt(r.x0), fmt(r.y0), fmt(r.width()), fmt(r.height())) } else { ellipse(&r) };
            let op = match (fill.is_empty(), stroke.is_empty() || w == 0.0) {
                (true, true) => "n",
                (true, false) => "S",
                (false, true) => "f",
                (false, false) => "B",
            };
            c.push_str(&format!("{path} {op}\n"));
        }
        b"Line" | b"PolyLine" | b"Polygon" | b"Ink" => {
            let strokes: Vec<Vec<f32>> = match sub.as_slice() {
                b"Line" => vec![n(b"L")],
                b"Ink" => d.get(b"InkList").and_then(|o| o.as_array()).map(|a| a.iter().map(|s| s.as_array().map(|p| p.iter().filter_map(num).collect()).unwrap_or_default()).collect()).unwrap_or_default(),
                _ => vec![n(b"Vertices")],
            };
            let mut b = Rect::EMPTY;
            let mut first = true;
            for s in &strokes {
                for p in s.chunks(2).filter(|p| p.len() == 2) {
                    if first {
                        b = Rect::new(p[0], p[1], p[0], p[1]);
                        first = false;
                    } else {
                        b.include_point(p[0], p[1]);
                    }
                }
            }
            if first {
                return None;
            }
            let pad = (w * 4.0).max(6.0);
            bbox = Rect::new(b.x0 - pad, b.y0 - pad, b.x1 + pad, b.y1 + pad);
            d.set(b"Rect", obj_nums(&[bbox.x0, bbox.y0, bbox.x1, bbox.y1]));
            stroke_setup(&mut c);
            c.push_str("1 J 1 j ");
            if !fill.is_empty() {
                c.push_str(&color_ops(&fill, false));
                c.push(' ');
            } else {
                c.push_str(&color_ops(&stroke, false));
                c.push(' ');
            }
            for s in &strokes {
                let close = sub == b"Polygon";
                let op = if close && !fill.is_empty() { "h B" } else if close { "h S" } else { "S" };
                c.push_str(&format!("{}{op}\n", polyline(s)));
            }
            if sub == b"Line" || sub == b"PolyLine" {
                let le: Vec<String> = d.get(b"LE").and_then(|o| o.as_array()).map(|a| a.iter().filter_map(|x| x.as_name().map(|b| String::from_utf8_lossy(b).to_string())).collect()).unwrap_or_default();
                let p = &strokes[0];
                if p.len() >= 4 {
                    let k = p.len();
                    if let Some(e0) = le.first() {
                        c.push_str(&line_ending(e0, p[0], p[1], p[2], p[3], w));
                    }
                    if let Some(e1) = le.get(1) {
                        c.push_str(&line_ending(e1, p[k - 2], p[k - 1], p[k - 4], p[k - 3], w));
                    }
                }
            }
        }
        b"Highlight" | b"Underline" | b"StrikeOut" | b"Squiggly" => {
            let q = n(b"QuadPoints");
            if q.len() < 8 {
                return None;
            }
            let mut b = Rect::new(q[0], q[1], q[0], q[1]);
            for p in q.chunks(2) {
                if p.len() == 2 {
                    b.include_point(p[0], p[1]);
                }
            }
            bbox = Rect::new(b.x0 - 2.0, b.y0 - 2.0, b.x1 + 2.0, b.y1 + 2.0);
            d.set(b"Rect", obj_nums(&[bbox.x0, bbox.y0, bbox.x1, bbox.y1]));
            for quad in q.chunks(8).filter(|x| x.len() == 8) {
                // x1 y1 (upper left) x2 y2 (upper right) x3 y3 (lower left) x4 y4 (lower right)
                let (ulx, uly, urx, ury, llx, lly, lrx, lry) = (quad[0], quad[1], quad[2], quad[3], quad[4], quad[5], quad[6], quad[7]);
                let h = ((ulx - llx).powi(2) + (uly - lly).powi(2)).sqrt();
                match sub.as_slice() {
                    b"Highlight" => {
                        c.push_str(&format!("{} {} {} m {} {} l {} {} l {} {} l h f\n", color_ops(&stroke, false), fmt(llx), fmt(lly), fmt(lrx), fmt(lry), fmt(urx), fmt(ury), fmt(ulx), fmt(uly)));
                    }
                    b"Underline" => {
                        let t = (h / 14.0).max(0.5);
                        c.push_str(&format!("{} {} w {} {} m {} {} l S\n", color_ops(&stroke, true), fmt(t), fmt(llx), fmt(lly + t), fmt(lrx), fmt(lry + t)));
                    }
                    b"StrikeOut" => {
                        let t = (h / 14.0).max(0.5);
                        let (my0, my1) = ((uly + lly) / 2.0, (ury + lry) / 2.0);
                        c.push_str(&format!("{} {} w {} {} m {} {} l S\n", color_ops(&stroke, true), fmt(t), fmt(llx), fmt(my0 - h * 0.1), fmt(lrx), fmt(my1 - h * 0.1)));
                    }
                    _ => {
                        let t = (h / 18.0).max(0.5);
                        let amp = h / 12.0;
                        let step = (h / 6.0).max(1.0);
                        let mut s = format!("{} {} w {} {} m ", color_ops(&stroke, true), fmt(t), fmt(llx), fmt(lly + amp));
                        let mut x = llx;
                        let mut up = false;
                        while x < lrx {
                            x = (x + step).min(lrx);
                            s.push_str(&format!("{} {} l ", fmt(x), fmt(lly + if up { amp * 2.0 } else { 0.0 })));
                            up = !up;
                        }
                        s.push_str("S\n");
                        c.push_str(&s);
                    }
                }
            }
            if sub == b"Highlight" {
                // Highlights multiply with what is under them.
                let mut g = Dict::new();
                g.set(b"BM", Object::name(b"Multiply"));
                gs.set(b"GSHi", Object::from(g));
                c = format!("/GSHi gs\n{c}");
            }
        }
        b"FreeText" => {
            let da = d.get(b"DA").and_then(|o| o.as_string()).map(decode_pdf_text_string).unwrap_or_else(|| "/Helv 10 Tf 0 g".into());
            let (_, size, color) = parse_da(&da);
            let size = if size > 0.0 { size } else { 10.0 };
            let text = d.get(b"Contents").and_then(|o| o.as_string()).map(decode_pdf_text_string).unwrap_or_default();
            if !stroke.is_empty() {
                c.push_str(&format!("{} {} {} {} {} re f\n", color_ops(&stroke, false), fmt(rect.x0), fmt(rect.y0), fmt(rect.width()), fmt(rect.height())));
            }
            if w > 0.0 && d.get(b"BS").is_some() {
                c.push_str(&format!("{} w 0 G {} {} {} {} re S\n", fmt(w), fmt(rect.x0 + w / 2.0), fmt(rect.y0 + w / 2.0), fmt(rect.width() - w), fmt(rect.height() - w)));
            }
            let q = d.get_int(b"Q").unwrap_or(0);
            let inner = rect.width() - 4.0;
            let mut y = rect.y1 - 2.0 - size;
            c.push_str(&format!("BT /Helv {} Tf {}\n", fmt(size), if color.is_empty() { "0 g".to_string() } else { color }));
            for line in wrap(&text, size, inner) {
                if y < rect.y0 {
                    break;
                }
                let lw = helv_width(&line, size);
                let x = match q {
                    1 => rect.x0 + 2.0 + (inner - lw) / 2.0,
                    2 => rect.x1 - 2.0 - lw,
                    _ => rect.x0 + 2.0,
                };
                c.push_str(&format!("1 0 0 1 {} {} Tm {} Tj\n", fmt(x), fmt(y), pdf_literal(&line)));
                y -= size * 1.15;
            }
            c.push_str("ET\n");
            let mut f = Dict::new();
            f.set(b"Type", Object::name(b"Font"));
            f.set(b"Subtype", Object::name(b"Type1"));
            f.set(b"BaseFont", Object::name(b"Helvetica"));
            f.set(b"Encoding", Object::name(b"WinAnsiEncoding"));
            fonts.set(b"Helv", Object::from(f));
        }
        b"Text" => {
            // A note icon in the top-left corner of the rectangle.
            let r = Rect::new(rect.x0, rect.y1 - 20.0, rect.x0 + 20.0, rect.y1);
            d.set(b"Rect", obj_nums(&[r.x0, r.y0, r.x1, r.y1]));
            bbox = r;
            let col = if stroke.is_empty() { vec![1.0, 1.0, 0.0] } else { stroke.clone() };
            c.push_str(&format!(
                "{} 0.5 w 0 G {} {} 18 15 re B\n{} {} m {} {} l {} {} l f\n0 G {} {} m {} {} l {} {} m {} {} l {} {} m {} {} l S\n",
                color_ops(&col, false),
                fmt(r.x0 + 1.0), fmt(r.y0 + 4.0),
                fmt(r.x0 + 4.0), fmt(r.y0 + 4.0), fmt(r.x0 + 4.0), fmt(r.y0 + 1.0), fmt(r.x0 + 8.0), fmt(r.y0 + 4.0),
                fmt(r.x0 + 4.0), fmt(r.y0 + 15.0), fmt(r.x0 + 16.0), fmt(r.y0 + 15.0),
                fmt(r.x0 + 4.0), fmt(r.y0 + 12.0), fmt(r.x0 + 16.0), fmt(r.y0 + 12.0),
                fmt(r.x0 + 4.0), fmt(r.y0 + 9.0), fmt(r.x0 + 12.0), fmt(r.y0 + 9.0),
            ));
        }
        b"Stamp" => {
            let name = d.get_name(b"Name").map(|n| String::from_utf8_lossy(n).to_string()).unwrap_or_else(|| "Draft".into());
            let label = name.trim_start_matches('#').replace("SB", "").to_uppercase();
            let col = if stroke.is_empty() { vec![0.8, 0.1, 0.1] } else { stroke.clone() };
            let size = (rect.height() * 0.5).min(rect.width() / (label.len().max(1) as f32 * 0.7)).max(4.0);
            let lw = helv_width(&label, size);
            c.push_str(&format!(
                "{} 2 w {} {} {} {} re S\nBT /Helv {} Tf {} 1 0 0 1 {} {} Tm {} Tj ET\n",
                color_ops(&col, true),
                fmt(rect.x0 + 2.0), fmt(rect.y0 + 2.0), fmt(rect.width() - 4.0), fmt(rect.height() - 4.0),
                fmt(size), color_ops(&col, false),
                fmt(rect.x0 + (rect.width() - lw) / 2.0), fmt(rect.y0 + (rect.height() - size * 0.7) / 2.0),
                pdf_literal(&label),
            ));
            let mut f = Dict::new();
            f.set(b"Type", Object::name(b"Font"));
            f.set(b"Subtype", Object::name(b"Type1"));
            f.set(b"BaseFont", Object::name(b"Helvetica-Bold"));
            f.set(b"Encoding", Object::name(b"WinAnsiEncoding"));
            fonts.set(b"Helv", Object::from(f));
        }
        b"Redact" => {
            let col = if stroke.is_empty() { vec![1.0, 0.0, 0.0] } else { stroke.clone() };
            let q = n(b"QuadPoints");
            c.push_str(&format!("{} 1 w ", color_ops(&col, true)));
            if q.len() >= 8 {
                for quad in q.chunks(8).filter(|x| x.len() == 8) {
                    c.push_str(&format!("{} {} m {} {} l {} {} l {} {} l h S\n", fmt(quad[0]), fmt(quad[1]), fmt(quad[2]), fmt(quad[3]), fmt(quad[6]), fmt(quad[7]), fmt(quad[4]), fmt(quad[5])));
                }
            } else {
                c.push_str(&format!("{} {} {} {} re S\n", fmt(rect.x0 + 0.5), fmt(rect.y0 + 0.5), fmt(rect.width() - 1.0), fmt(rect.height() - 1.0)));
            }
        }
        b"Caret" => {
            let col = if stroke.is_empty() { vec![0.0, 0.0, 1.0] } else { stroke.clone() };
            c.push_str(&format!("{} {} {} m {} {} l {} {} l h f\n", color_ops(&col, false), fmt(rect.x0), fmt(rect.y0), fmt((rect.x0 + rect.x1) / 2.0), fmt(rect.y1), fmt(rect.x1), fmt(rect.y0)));
        }
        b"FileAttachment" | b"Sound" => {
            let col = if stroke.is_empty() { vec![1.0, 1.0, 0.0] } else { stroke.clone() };
            let r = Rect::new(rect.x0, rect.y1 - 20.0, rect.x0 + 14.0, rect.y1);
            d.set(b"Rect", obj_nums(&[r.x0, r.y0, r.x1, r.y1]));
            bbox = r;
            c.push_str(&format!("{} 0 G 1 w {} {} 12 18 re B\n", color_ops(&col, false), fmt(r.x0 + 1.0), fmt(r.y0 + 1.0)));
        }
        _ => return None,
    }
    if opacity < 1.0 {
        let mut g = Dict::new();
        g.set(b"CA", real(opacity));
        g.set(b"ca", real(opacity));
        gs.set(b"GSOp", Object::from(g));
        c = format!("/GSOp gs\n{c}");
    }
    let mut res = Dict::new();
    if !gs.is_empty() {
        res.set(b"ExtGState", Object::from(gs));
    }
    if !fonts.is_empty() {
        res.set(b"Font", Object::from(fonts));
    }
    let mut sd = Dict::new();
    sd.set(b"Type", Object::name(b"XObject"));
    sd.set(b"Subtype", Object::name(b"Form"));
    sd.set(b"BBox", obj_nums(&[bbox.x0, bbox.y0, bbox.x1, bbox.y1]));
    sd.set(b"Resources", Object::from(res));
    let data = format!("q\n{c}Q\n").into_bytes();
    sd.set(b"Length", Object::Int(data.len() as i64));
    Some(Object::Stream(Arc::new(Stream { dict: sd, raw: Bytes::from_vec(data), id: None })))
}

// ---------------------------------------------------------------------------
// Writing the changes back

struct Out<'a> {
    doc: &'a Document,
    changes: &'a mut HashMap<ObjRef, Object>,
    next: &'a mut u32,
}

impl Out<'_> {
    fn get(&self, r: ObjRef) -> Object {
        self.changes.get(&r).cloned().unwrap_or_else(|| self.doc.get(r))
    }
    fn dict(&self, r: ObjRef) -> Dict {
        self.get(r).as_dict().cloned().unwrap_or_default()
    }
    fn alloc(&mut self) -> ObjRef {
        let r = ObjRef::new(*self.next, 0);
        *self.next += 1;
        r
    }
    fn add(&mut self, o: Object) -> ObjRef {
        let r = self.alloc();
        self.changes.insert(r, o);
        r
    }
    fn set(&mut self, r: ObjRef, o: Object) {
        self.changes.insert(r, o);
    }
    fn stream(&mut self, dict: Dict, data: Vec<u8>) -> ObjRef {
        let mut dict = dict;
        let z = crate::filter::flate_encode(&data, 6);
        let data = if z.len() < data.len() {
            dict.set(b"Filter", Object::name(b"FlateDecode"));
            z
        } else {
            data
        };
        dict.set(b"Length", Object::Int(data.len() as i64));
        self.add(Object::Stream(Arc::new(Stream { dict, raw: Bytes::from_vec(data), id: None })))
    }
}

/// A dictionary entry: an indirect one is changed in place (its reference
/// returned), a direct one is returned for the caller to store.
fn sub_dict(out: &Out, parent: &Dict, key: &[u8]) -> (Option<ObjRef>, Dict) {
    match parent.get(key) {
        Some(Object::Ref(r)) => (Some(*r), out.dict(*r)),
        Some(o) => (None, o.as_dict().cloned().unwrap_or_default()),
        None => (None, Dict::new()),
    }
}

fn put_sub(out: &mut Out, parent: &mut Dict, key: &[u8], r: Option<ObjRef>, d: Dict) {
    match r {
        Some(r) => out.set(r, Object::from(d)),
        None => parent.set(key, Object::from(d)),
    }
}

impl Model {
    /// Adds the script changes to `changes` (new objects numbered from
    /// `next`); returns a new document information dictionary when one had
    /// to be created (the trailer must point to it).
    pub fn apply(&self, changes: &mut HashMap<ObjRef, Object>, next: &mut u32) -> Option<ObjRef> {
        let doc = &self.doc;
        let mut out = Out { doc, changes, next };
        let root = doc.trailer().get(b"Root").and_then(|o| o.as_ref())?;
        let mut cat = out.dict(root);
        let cat0 = cat.clone();
        let mut new_info = None;
        let e = self.e.borrow();

        // Page dictionaries (original pages by number, new ones created).
        let mut page_dicts: HashMap<PageKey, (Option<ObjRef>, Dict)> = HashMap::new();
        let page_dict = |out: &Out, k: PageKey, cache: &mut HashMap<PageKey, (Option<ObjRef>, Dict)>| {
            if !cache.contains_key(&k) {
                let v = match k {
                    PageKey::Orig(i) => match self.page_dict(i) {
                        Some((Some(r), _, _)) => (Some(r), out.dict(r)),
                        Some((None, d, _)) => (None, (*d).clone()),
                        None => (None, Dict::new()),
                    },
                    PageKey::New(n) => {
                        let np = &e.new_pages[n];
                        let mut d = match np.copy_of.map(|r| out.get(r)) {
                            Some(Object::Dict(src)) => {
                                let mut d = (*src).clone();
                                d.remove(b"Annots");
                                d.remove(b"Parent");
                                d.remove(b"B");
                                d.remove(b"StructParents");
                                d
                            }
                            _ => Dict::new(),
                        };
                        d.set(b"Type", Object::name(b"Page"));
                        if !d.contains(b"MediaBox") {
                            d.set(b"MediaBox", obj_nums(&[0.0, 0.0, np.w, np.h]));
                        }
                        if !d.contains(b"Resources") {
                            d.set(b"Resources", Object::from(Dict::new()));
                        }
                        (None, d)
                    }
                };
                cache.insert(k, v);
            }
        };

        // ---- annotations ----
        let mut annot_pages: Vec<PageKey> = Vec::new();
        let mut annot_refs: Vec<Option<ObjRef>> = vec![None; e.annots.len()];
        for (i, a) in e.annots.iter().enumerate() {
            if a.deleted {
                if !annot_pages.contains(&a.page) {
                    annot_pages.push(a.page);
                }
                continue;
            }
            let mut d = a.dict.clone();
            if a.regen {
                if let Some(ap) = synthesize(&mut d) {
                    let mut apd = Dict::new();
                    apd.set(b"N", ap);
                    d.set(b"AP", Object::from(apd));
                }
            }
            match a.r {
                Some(r) => {
                    annot_refs[i] = Some(r);
                    if a.dirty {
                        out.set(r, Object::from(d));
                    }
                    // Moved to another page?
                    let orig_page = self.annot_home(r);
                    if orig_page != Some(a.page) {
                        if let Some(p) = orig_page {
                            if !annot_pages.contains(&p) {
                                annot_pages.push(p);
                            }
                        }
                        if !annot_pages.contains(&a.page) {
                            annot_pages.push(a.page);
                        }
                    }
                }
                None => {
                    let r = out.add(Object::from(d));
                    annot_refs[i] = Some(r);
                    if !annot_pages.contains(&a.page) {
                        annot_pages.push(a.page);
                    }
                }
            }
        }
        // Flattening removes annotations into the page content.
        let mut flat_content: HashMap<PageKey, (Vec<u8>, Vec<(Vec<u8>, Object)>)> = HashMap::new();
        for &(k, nonprint) in &e.flatten {
            let mut content = Vec::new();
            let mut xobjs = Vec::new();
            for (i, a) in e.annots.iter().enumerate() {
                if a.page != k || a.deleted {
                    continue;
                }
                let sub = a.dict.get_name(b"Subtype").unwrap_or(b"");
                if matches!(sub, b"Popup" | b"Link") {
                    continue;
                }
                let flags = a.dict.get_int(b"F").unwrap_or(0);
                if flags & (2 | 32) != 0 || (!nonprint && flags & 4 == 0) {
                    continue;
                }
                let Some(r) = annot_refs[i] else { continue };
                let ad = out.dict(r);
                let ap = doc.resolve(ad.get(b"AP").unwrap_or(&Object::Null));
                let Some(apd) = ap.as_dict() else { continue };
                let mut n = apd.get(b"N").cloned().unwrap_or(Object::Null);
                if let Some(states) = doc.resolve(&n).as_dict().filter(|_| out.get_stream(&n).is_none()) {
                    let Some(st) = ad.get_name(b"AS") else { continue };
                    n = states.get(st).cloned().unwrap_or(Object::Null);
                }
                let Some(s) = out.get_stream(&n) else { continue };
                let Some(rect) = ad.get(b"Rect").and_then(|x| doc.rect(x)) else { continue };
                let bbox = s.dict.get(b"BBox").and_then(|b| doc.rect(b)).unwrap_or(rect);
                let fm = doc.dict_get(&s.dict, b"Matrix").to_f32_array::<6>().map(Matrix::from_array).unwrap_or_default();
                let t = fm.transform_rect(&bbox);
                if t.width() <= 0.0 || t.height() <= 0.0 {
                    continue;
                }
                let (sx, sy) = (rect.width() / t.width(), rect.height() / t.height());
                let xref = match n {
                    Object::Ref(r) => r,
                    other => out.add(other),
                };
                let name = format!("FlatAnnot{}", xref.num);
                content.extend_from_slice(format!("q {} 0 0 {} {} {} cm /{name} Do Q\n", fmt(sx), fmt(sy), fmt(rect.x0 - t.x0 * sx), fmt(rect.y0 - t.y0 * sy)).as_bytes());
                xobjs.push((name.into_bytes(), Object::Ref(xref)));
                annot_refs[i] = None;
                if !annot_pages.contains(&k) {
                    annot_pages.push(k);
                }
            }
            let entry = flat_content.entry(k).or_default();
            entry.0.extend(content);
            entry.1.extend(xobjs);
        }
        for k in &annot_pages {
            page_dict(&out, *k, &mut page_dicts);
            let refs: Vec<Object> = e.annots.iter().enumerate().filter(|(_, a)| a.page == *k && !a.deleted).filter_map(|(i, _)| annot_refs[i]).map(Object::Ref).collect();
            // Annotations of this page not loaded by scripts stay as they were.
            let pd = &mut page_dicts.get_mut(k).unwrap().1;
            if refs.is_empty() {
                pd.remove(b"Annots");
            } else {
                pd.set(b"Annots", Object::from(refs));
            }
        }
        // New annotations point to their page (set when the page has a reference).

        // ---- page content additions (flattening, watermarks) ----
        let mut add_content: HashMap<PageKey, (Vec<u8>, Vec<u8>, Vec<(Vec<u8>, Vec<u8>, Object)>)> = HashMap::new();
        for (k, (c, x)) in flat_content {
            let ent = add_content.entry(k).or_default();
            ent.1.extend(c);
            ent.2.extend(x.into_iter().map(|(n, o)| (b"XObject".to_vec(), n, o)));
        }
        for ov in &e.overlays {
            let ent = add_content.entry(ov.page).or_default();
            if ov.on_top {
                ent.1.extend_from_slice(&ov.content);
            } else {
                ent.0.extend_from_slice(&ov.content);
            }
            for (cat_name, entries) in ov.resources.iter() {
                if let Some(ed) = entries.as_dict() {
                    for (n, o) in ed.iter() {
                        ent.2.push((cat_name.as_bytes().to_vec(), n.as_bytes().to_vec(), o.clone()));
                    }
                }
            }
        }
        for (k, (before, after, res)) in add_content {
            page_dict(&out, k, &mut page_dicts);
            let inherited = match k {
                PageKey::Orig(i) => self.page_dict(i).and_then(|(_, _, n)| n.resources.clone()),
                PageKey::New(_) => None,
            };
            let pd = &mut page_dicts.get_mut(&k).unwrap().1;
            let mut contents: Vec<Object> = match pd.get(b"Contents") {
                Some(Object::Array(a)) => a.to_vec(),
                Some(o) if !o.is_null() => match doc.resolve(o) {
                    Object::Array(a) => a.to_vec(),
                    _ => vec![o.clone()],
                },
                _ => vec![],
            };
            if !before.is_empty() {
                let mut b = b"q\n".to_vec();
                b.extend(before);
                b.extend_from_slice(b"Q\n");
                let r = out.stream(Dict::new(), b);
                contents.insert(0, Object::Ref(r));
            }
            if !after.is_empty() {
                // Wrap the existing content so its graphics state cannot leak.
                let r0 = out.stream(Dict::new(), b"q\n".to_vec());
                contents.insert(0, Object::Ref(r0));
                let mut a = b"\nQ\n".to_vec();
                a.extend(after);
                let r = out.stream(Dict::new(), a);
                contents.push(Object::Ref(r));
            }
            pd.set(b"Contents", Object::from(contents));
            // Resources (made direct on the page, so inherited ones are not shared).
            let base = pd.get(b"Resources").cloned().or(inherited).map(|o| doc.resolve(&o)).and_then(|o| o.as_dict().cloned()).unwrap_or_default();
            let mut resd = base;
            for (cat_name, n, o) in res {
                let mut sub = resd.get(&cat_name).map(|x| doc.resolve(x)).and_then(|x| x.as_dict().cloned()).unwrap_or_default();
                sub.set(&n, o);
                resd.set(&cat_name, Object::from(sub));
            }
            pd.set(b"Resources", Object::from(resd));
        }

        // ---- rotation and boxes ----
        for (k, r) in &e.rotate {
            page_dict(&out, *k, &mut page_dicts);
            page_dicts.get_mut(k).unwrap().1.set(b"Rotate", Object::Int(*r));
        }
        for ((k, which), b) in &e.boxes {
            page_dict(&out, *k, &mut page_dicts);
            let key = BOX_NAMES.iter().find(|x| x.0 == *which).map(|x| x.1).unwrap_or(b"CropBox");
            page_dicts.get_mut(k).unwrap().1.set(key, obj_nums(b));
        }

        // ---- the page tree ----
        let mut page_refs: HashMap<PageKey, ObjRef> = HashMap::new();
        if e.pages_dirty {
            for k in &e.pages {
                page_dict(&out, *k, &mut page_dicts);
            }
            let tree = out.alloc();
            let mut kids = Vec::new();
            for k in &e.pages {
                let (r, mut d) = page_dicts.remove(k).unwrap();
                if let PageKey::Orig(i) = k {
                    // Inherited attributes move onto the page.
                    if let Some((_, _, node)) = self.page_dict(*i) {
                        if !d.contains(b"Resources") {
                            if let Some(res) = node.resources.clone() {
                                d.set(b"Resources", res);
                            }
                        }
                        if !d.contains(b"MediaBox") {
                            if let Some(mb) = node.media_box.clone() {
                                d.set(b"MediaBox", mb);
                            }
                        }
                        if !d.contains(b"CropBox") {
                            if let Some(cb) = node.crop_box.clone() {
                                d.set(b"CropBox", cb);
                            }
                        }
                        if !d.contains(b"Rotate") && node.rotate != 0 {
                            d.set(b"Rotate", Object::Int(node.rotate));
                        }
                    }
                }
                d.set(b"Parent", Object::Ref(tree));
                let r = match r {
                    Some(r) => {
                        out.set(r, Object::from(d));
                        r
                    }
                    None => out.add(Object::from(d)),
                };
                page_refs.insert(*k, r);
                kids.push(Object::Ref(r));
            }
            let mut t = Dict::new();
            t.set(b"Type", Object::name(b"Pages"));
            t.set(b"Count", Object::Int(kids.len() as i64));
            t.set(b"Kids", Object::from(kids));
            out.set(tree, Object::from(t));
            cat.set(b"Pages", Object::Ref(tree));
        }
        // Remaining page dictionaries (pages not in a rebuilt tree).
        for (k, (r, d)) in page_dicts {
            match r {
                Some(r) => {
                    out.set(r, Object::from(d));
                    page_refs.insert(k, r);
                }
                None => {
                    // A direct page dictionary (rare) cannot be updated in place.
                    let r = out.add(Object::from(d));
                    page_refs.insert(k, r);
                }
            }
        }
        for (i, a) in e.annots.iter().enumerate() {
            if a.deleted || !(a.dirty || a.r.is_none()) {
                continue;
            }
            let Some(r) = annot_refs[i] else { continue };
            let pr = page_refs.get(&a.page).copied().or_else(|| match a.page {
                PageKey::Orig(p) => self.page_dict(p).and_then(|x| x.0),
                _ => None,
            });
            if let Some(pr) = pr {
                let mut d = out.dict(r);
                d.set(b"P", Object::Ref(pr));
                out.set(r, Object::from(d));
            }
        }

        // ---- optional content ----
        if e.ocg_dirty {
            if let Some(ocgs) = &e.ocgs {
                let (ocp_ref, mut ocp) = sub_dict(&out, &cat, b"OCProperties");
                let (d_ref, mut dd) = sub_dict(&out, &ocp, b"D");
                let base_on = dd.get_name(b"BaseState") != Some(b"OFF");
                let on: Vec<Object> = ocgs.iter().filter(|g| g.init).map(|g| Object::Ref(g.r)).collect();
                let off: Vec<Object> = ocgs.iter().filter(|g| !g.init).map(|g| Object::Ref(g.r)).collect();
                let locked: Vec<Object> = ocgs.iter().filter(|g| g.locked).map(|g| Object::Ref(g.r)).collect();
                if base_on {
                    dd.remove(b"ON");
                    dd.set(b"OFF", Object::from(off));
                } else {
                    dd.remove(b"OFF");
                    dd.set(b"ON", Object::from(on));
                }
                if locked.is_empty() {
                    dd.remove(b"Locked");
                } else {
                    dd.set(b"Locked", Object::from(locked));
                }
                if let Some(order) = &e.ocg_order {
                    dd.set(b"Order", order.clone());
                }
                put_sub(&mut out, &mut ocp, b"D", d_ref, dd);
                put_sub(&mut out, &mut cat, b"OCProperties", ocp_ref, ocp);
                for g in ocgs.iter().filter(|g| g.renamed) {
                    let mut gd = out.dict(g.r);
                    gd.set(b"Name", pdf_text(&g.name));
                    let intent: Vec<Object> = g.intent.iter().map(|i| Object::name(i.as_bytes())).collect();
                    gd.set(b"Intent", Object::from(intent));
                    out.set(g.r, Object::from(gd));
                }
            }
        }

        // ---- document information and metadata ----
        if !e.info.is_empty() {
            let info_ref = doc.trailer().get(b"Info").and_then(|o| o.as_ref());
            let mut info = info_ref.map(|r| out.dict(r)).unwrap_or_default();
            for (k, v) in &e.info {
                match v {
                    Some(v) => info.set(k.as_bytes(), v.clone()),
                    None => {
                        info.remove(k.as_bytes());
                    }
                }
            }
            match info_ref {
                Some(r) => out.set(r, Object::from(info)),
                None => new_info = Some(out.add(Object::from(info))),
            }
        }
        if let Some(xmp) = &e.metadata {
            let mut sd = Dict::new();
            sd.set(b"Type", Object::name(b"Metadata"));
            sd.set(b"Subtype", Object::name(b"XML"));
            let data = xmp.as_bytes().to_vec();
            sd.set(b"Length", Object::Int(data.len() as i64));
            // XMP stays uncompressed so other tools can find it.
            let st = Object::Stream(Arc::new(Stream { dict: sd, raw: Bytes::from_vec(data), id: None }));
            match cat.get(b"Metadata").and_then(|o| o.as_ref()) {
                Some(r) => out.set(r, st),
                None => {
                    let r = out.add(st);
                    cat.set(b"Metadata", Object::Ref(r));
                }
            }
        }

        // ---- embedded files ----
        if e.files_dirty {
            if let Some(files) = &e.files {
                let mut pairs: Vec<(String, Object)> = Vec::new();
                for f in files {
                    let spec = match (&f.spec, f.changed) {
                        (Some(s), false) => s.clone(),
                        _ => {
                            let data = f.data.clone().unwrap_or_default();
                            let mut params = Dict::new();
                            params.set(b"Size", Object::Int(data.len() as i64));
                            let now = date::now_ms();
                            params.set(b"CreationDate", pdf_text(&format_pdf_date(f.created.unwrap_or(now))));
                            params.set(b"ModDate", pdf_text(&format_pdf_date(f.modified.unwrap_or(now))));
                            let mut sd = Dict::new();
                            sd.set(b"Type", Object::name(b"EmbeddedFile"));
                            if !f.mime.is_empty() {
                                sd.set(b"Subtype", Object::name(f.mime.as_bytes()));
                            }
                            sd.set(b"Params", Object::from(params));
                            let sr = out.stream(sd, data);
                            let mut efd = Dict::new();
                            efd.set(b"F", Object::Ref(sr));
                            efd.set(b"UF", Object::Ref(sr));
                            let mut fs = match &f.spec {
                                Some(s) => doc.resolve(s).as_dict().cloned().unwrap_or_default(),
                                None => Dict::new(),
                            };
                            fs.set(b"Type", Object::name(b"Filespec"));
                            fs.set(b"F", pdf_text(&f.name));
                            fs.set(b"UF", pdf_text(&f.name));
                            fs.set(b"EF", Object::from(efd));
                            if !f.desc.is_empty() {
                                fs.set(b"Desc", pdf_text(&f.desc));
                            }
                            match f.spec.as_ref().and_then(|s| s.as_ref()) {
                                Some(r) => {
                                    out.set(r, Object::from(fs));
                                    Object::Ref(r)
                                }
                                None => Object::Ref(out.add(Object::from(fs))),
                            }
                        }
                    };
                    pairs.push((f.name.clone(), spec));
                }
                pairs.sort_by(|a, b| a.0.cmp(&b.0));
                let (names_ref, mut names) = sub_dict(&out, &cat, b"Names");
                if pairs.is_empty() {
                    names.remove(b"EmbeddedFiles");
                } else {
                    let mut arr = Vec::new();
                    for (n, s) in pairs {
                        arr.push(pdf_text(&n));
                        arr.push(s);
                    }
                    let mut tree = Dict::new();
                    tree.set(b"Names", Object::from(arr));
                    let tr = out.add(Object::from(tree));
                    names.set(b"EmbeddedFiles", Object::Ref(tr));
                }
                put_sub(&mut out, &mut cat, b"Names", names_ref, names);
            }
        }

        // ---- bookmarks ----
        if e.marks_dirty {
            if let Some(marks) = &e.marks {
                let mut refs: Vec<Option<ObjRef>> = vec![None; marks.len()];
                fn assign(marks: &[Mark], i: usize, refs: &mut Vec<Option<ObjRef>>, out: &mut Out) {
                    for &c in &marks[i].children {
                        if marks[c].alive {
                            refs[c] = Some(out.alloc());
                            assign(marks, c, refs, out);
                        }
                    }
                }
                let root_ref = out.alloc();
                refs[0] = Some(root_ref);
                assign(marks, 0, &mut refs, &mut out);
                fn visible(marks: &[Mark], i: usize) -> i64 {
                    marks[i].children.iter().filter(|&&c| marks[c].alive).map(|&c| 1 + if marks[c].open { visible(marks, c) } else { 0 }).sum()
                }
                for i in 0..marks.len() {
                    let Some(r) = refs[i] else { continue };
                    let m = &marks[i];
                    let kids: Vec<usize> = m.children.iter().copied().filter(|&c| marks[c].alive).collect();
                    let mut d = Dict::new();
                    if i == 0 {
                        d.set(b"Type", Object::name(b"Outlines"));
                    } else {
                        d.set(b"Title", pdf_text(&m.title));
                        let p = m.parent.unwrap_or(0);
                        d.set(b"Parent", Object::Ref(refs[p].unwrap_or(root_ref)));
                        let sibs: Vec<usize> = marks[p].children.iter().copied().filter(|&c| marks[c].alive).collect();
                        let pos = sibs.iter().position(|&c| c == i).unwrap_or(0);
                        if pos > 0 {
                            d.set(b"Prev", Object::Ref(refs[sibs[pos - 1]].unwrap()));
                        }
                        if pos + 1 < sibs.len() {
                            d.set(b"Next", Object::Ref(refs[sibs[pos + 1]].unwrap()));
                        }
                        if m.color.iter().any(|&x| x != 0.0) {
                            d.set(b"C", obj_nums(&m.color));
                        }
                        if m.style != 0 {
                            d.set(b"F", Object::Int(m.style));
                        }
                        if let Some((k, a)) = &m.action {
                            d.set(k, a.clone());
                        }
                    }
                    if let (Some(&f), Some(&l)) = (kids.first(), kids.last()) {
                        d.set(b"First", Object::Ref(refs[f].unwrap()));
                        d.set(b"Last", Object::Ref(refs[l].unwrap()));
                        let n = visible(marks, i);
                        d.set(b"Count", Object::Int(if i == 0 || m.open { n } else { -n }));
                    }
                    out.set(r, Object::from(d));
                }
                if marks[0].children.iter().any(|&c| marks[c].alive) {
                    cat.set(b"Outlines", Object::Ref(root_ref));
                } else {
                    cat.remove(b"Outlines");
                }
            }
        }

        // ---- page labels ----
        if e.labels_dirty {
            if let Some(labels) = &e.labels {
                if labels.is_empty() {
                    cat.remove(b"PageLabels");
                } else {
                    let mut nums = Vec::new();
                    for l in labels {
                        let mut d = Dict::new();
                        if let Some(s) = &l.style {
                            d.set(b"S", Object::name(s.as_bytes()));
                        }
                        if !l.prefix.is_empty() {
                            d.set(b"P", pdf_text(&l.prefix));
                        }
                        if l.first != 1 {
                            d.set(b"St", Object::Int(l.first));
                        }
                        nums.push(Object::Int(l.start as i64));
                        nums.push(Object::from(d));
                    }
                    let mut t = Dict::new();
                    t.set(b"Nums", Object::from(nums));
                    cat.set(b"PageLabels", Object::from(t));
                }
            }
        }

        if !dict_eq(&cat, &cat0) {
            out.set(root, Object::from(cat));
        }
        new_info
    }

    /// The page an existing annotation is listed on.
    fn annot_home(&self, r: ObjRef) -> Option<PageKey> {
        (0..self.doc.page_count()).find_map(|i| {
            let (_, d, _) = self.page_dict(i)?;
            self.doc.dict_get(&d, b"Annots").as_array()?.iter().any(|x| x.as_ref() == Some(r)).then_some(PageKey::Orig(i))
        })
    }
}

impl Out<'_> {
    fn get_stream(&self, o: &Object) -> Option<Arc<Stream>> {
        match o {
            Object::Ref(r) => self.get(*r).as_stream().cloned(),
            Object::Stream(s) => Some(s.clone()),
            _ => None,
        }
    }
}

fn dict_eq(a: &Dict, b: &Dict) -> bool {
    let mut x = Vec::new();
    let mut y = Vec::new();
    super::writer::write_dict(&mut x, a);
    super::writer::write_dict(&mut y, b);
    x == y
}

// ---------------------------------------------------------------------------
// JavaScript objects

fn log(it: &mut Interp, what: &str) {
    it.output.push(what.to_string());
}

/// An object whose properties are read and written through closures.
fn host(class: &'static str, get: impl Fn(&str) -> Option<Value> + 'static, set: impl Fn(&str, Value) -> bool + 'static) -> Value {
    new_obj(class, Kind::Host(Rc::new(get), Rc::new(set)))
}

fn annot_object(it: &mut Interp, m: &Rc<Model>, doc_obj: &Value, idx: usize) -> Value {
    let (m1, m2, d1) = (m.clone(), m.clone(), doc_obj.clone());
    let obj = host(
        "Annotation",
        move |k| if k == "doc" { Some(d1.clone()) } else { m1.annot_get(idx, k) },
        move |k, v| m2.annot_set(idx, k, &v),
    );
    let m3 = m.clone();
    it.put(&obj, "setProps", native(move |it, this, a| {
        let props = arg(&a, 0);
        for k in it.own_keys(&props) {
            let v = it.get(&props, &k);
            if !m3.annot_set(idx, &k, &v) {
                it.output.push(format!("annotation property {k} ignored"));
            }
        }
        Ok(this)
    }));
    let m4 = m.clone();
    it.put(&obj, "getProps", native(move |_, _, _| {
        let o = new_obj("Object", Kind::Plain);
        for k in ANNOT_PROPS {
            if let Some(v) = m4.annot_get(idx, k) {
                if let Value::Obj(ob) = &o {
                    ob.borrow_mut().set_own(k, v);
                }
            }
        }
        Ok(o)
    }));
    let m5 = m.clone();
    it.put(&obj, "destroy", native(move |_, _, _| {
        if let Some(a) = m5.e.borrow_mut().annots.get_mut(idx) {
            a.deleted = true;
        }
        Ok(Value::Undef)
    }));
    let m6 = m.clone();
    it.put(&obj, "getStateInModel", native(move |_, _, a| {
        let model = arg(&a, 0).to_str();
        let cur_model = m6.annot_get(idx, "stateModel").map(|v| v.to_str()).unwrap_or_default();
        Ok(new_array(if cur_model == model { m6.annot_get(idx, "state").into_iter().collect() } else { vec![] }))
    }));
    let m7 = m.clone();
    it.put(&obj, "transitionToState", native(move |_, _, a| {
        m7.annot_set(idx, "stateModel", &arg(&a, 0));
        m7.annot_set(idx, "state", &arg(&a, 1));
        Ok(Value::Undef)
    }));
    obj
}

const ANNOT_PROPS: &[&str] = &[
    "type", "name", "page", "rect", "author", "contents", "subject", "modDate", "creationDate", "strokeColor", "fillColor", "opacity", "width", "hidden", "print", "noView", "readOnly", "locked", "toggleNoView", "lockedContents", "noteIcon", "popupOpen", "popupRect", "points", "vertices", "quads", "inkList", "arrowBegin", "arrowEnd", "textFont", "textSize", "alignment", "state", "stateModel", "inReplyTo", "intent", "style", "dash", "rotate", "seqNum",
];

fn link_object(it: &mut Interp, m: &Rc<Model>, idx: usize) -> Value {
    let (m1, m2) = (m.clone(), m.clone());
    let obj = host(
        "Link",
        move |k| {
            let e = m1.e.borrow();
            let a = e.annots.get(idx)?;
            let d = &a.dict;
            Some(match k {
                "rect" => js_nums(&d.get(b"Rect").and_then(|r| m1.doc.rect(r)).map(|r| [r.x0, r.y0, r.x1, r.y1]).unwrap_or([0.0; 4])),
                "borderColor" => color_to_js(&nums(&m1.doc, d.get(b"C").unwrap_or(&Object::Null))),
                "borderWidth" => Value::Num(nums(&m1.doc, d.get(b"Border").unwrap_or(&Object::Null)).get(2).copied().unwrap_or(1.0) as f64),
                "highlightMode" => Value::str(match d.get_name(b"H") {
                    Some(b"N") => "None",
                    Some(b"O") => "Outline",
                    Some(b"P") => "Push",
                    _ => "Invert",
                }),
                _ => return None,
            })
        },
        move |k, v| {
            let mut e = m2.e.borrow_mut();
            let Some(a) = e.annots.get_mut(idx) else { return false };
            match k {
                "rect" => {
                    let r = value_nums(&v);
                    if r.len() < 4 {
                        return false;
                    }
                    let r = Rect::from_corners(r[0], r[1], r[2], r[3]);
                    a.dict.set(b"Rect", obj_nums(&[r.x0, r.y0, r.x1, r.y1]));
                }
                "borderColor" => match color_to_pdf(&v) {
                    Some(c) => a.dict.set(b"C", obj_nums(&c)),
                    None => return false,
                },
                "borderWidth" => a.dict.set(b"Border", obj_nums(&[0.0, 0.0, v.to_num() as f32])),
                "highlightMode" => a.dict.set(b"H", Object::name(match v.to_str().as_str() {
                    "None" => b"N",
                    "Outline" => b"O",
                    "Push" => b"P",
                    _ => b"I",
                })),
                _ => return false,
            }
            a.dirty = true;
            true
        },
    );
    let m3 = m.clone();
    it.put(&obj, "setAction", native(move |_, _, a| {
        let mut e = m3.e.borrow_mut();
        if let Some(an) = e.annots.get_mut(idx) {
            let mut act = Dict::new();
            act.set(b"S", Object::name(b"JavaScript"));
            act.set(b"JS", pdf_text(&arg(&a, 0).to_str()));
            an.dict.set(b"A", Object::from(act));
            an.dict.remove(b"Dest");
            an.dirty = true;
        }
        Ok(Value::Undef)
    }));
    obj
}

fn ocg_object(it: &mut Interp, m: &Rc<Model>, r: ObjRef) -> Value {
    let (m1, m2) = (m.clone(), m.clone());
    let obj = host(
        "OCG",
        move |k| {
            let ocgs = m1.ocgs();
            let g = ocgs.iter().find(|g| g.r == r)?;
            Some(match k {
                "name" => Value::str(&g.name),
                "state" => Value::Bool(g.state),
                "initState" => Value::Bool(g.init),
                "locked" => Value::Bool(g.locked),
                _ => return None,
            })
        },
        move |k, v| {
            let mut ocgs = m2.ocgs();
            let Some(g) = ocgs.iter_mut().find(|g| g.r == r) else { return false };
            let persist = match k {
                "name" => {
                    g.name = v.to_str();
                    g.renamed = true;
                    true
                }
                // The current state is the viewer's; only the initial one is saved.
                "state" => {
                    g.state = v.truthy();
                    false
                }
                "initState" => {
                    g.init = v.truthy();
                    true
                }
                "locked" => {
                    g.locked = v.truthy();
                    true
                }
                _ => return false,
            };
            drop(ocgs);
            if persist {
                m2.e.borrow_mut().ocg_dirty = true;
            }
            true
        },
    );
    let consts = new_obj("Object", Kind::Plain);
    let intents = new_obj("Object", Kind::Plain);
    it.put(&intents, "design", Value::str("Design"));
    it.put(&intents, "view", Value::str("View"));
    let states = new_obj("Object", Kind::Plain);
    it.put(&states, "on", Value::Bool(true));
    it.put(&states, "off", Value::Bool(false));
    it.put(&consts, "intents", intents);
    it.put(&consts, "states", states);
    it.put(&obj, "constants", consts);
    let m3 = m.clone();
    it.put(&obj, "getIntent", native(move |_, _, _| {
        let ocgs = m3.ocgs();
        Ok(new_array(ocgs.iter().find(|g| g.r == r).map(|g| g.intent.iter().map(|i| Value::str(i)).collect()).unwrap_or_default()))
    }));
    let m4 = m.clone();
    it.put(&obj, "setIntent", native(move |_, _, a| {
        let intent: Vec<String> = value_items(&arg(&a, 0)).iter().map(|v| v.to_str()).collect();
        {
            let mut ocgs = m4.ocgs();
            if let Some(g) = ocgs.iter_mut().find(|g| g.r == r) {
                g.intent = intent;
                g.renamed = true;
            }
        }
        m4.e.borrow_mut().ocg_dirty = true;
        Ok(Value::Undef)
    }));
    it.put(&obj, "setAction", native(|it, _, _| {
        log(it, "OCG.setAction ignored: state-change actions need a viewer");
        Ok(Value::Undef)
    }));
    obj
}

fn bookmark_object(it: &mut Interp, m: &Rc<Model>, doc_obj: &Value, idx: usize) -> Value {
    let (m1, m2, d1) = (m.clone(), m.clone(), doc_obj.clone());
    let mm = m.clone();
    let dd = doc_obj.clone();
    let obj = host(
        "Bookmark",
        move |k| {
            let marks = m1.marks();
            let b = marks.get(idx)?;
            Some(match k {
                "name" => Value::str(&b.title),
                "color" => color_to_js(&b.color),
                "style" => Value::Num(b.style as f64),
                "open" => Value::Bool(b.open),
                "doc" => d1.clone(),
                _ => return None,
            })
        },
        move |k, v| {
            let mut marks = m2.marks();
            let Some(b) = marks.get_mut(idx) else { return false };
            match k {
                "name" => b.title = v.to_str(),
                "color" => match color_to_pdf(&v) {
                    Some(c) => b.color = c,
                    None => return false,
                },
                "style" => b.style = v.to_num() as i64 & 3,
                "open" => b.open = v.truthy(),
                _ => return false,
            }
            drop(marks);
            m2.e.borrow_mut().marks_dirty = true;
            true
        },
    );
    // children / parent need the interpreter to make objects: accessors.
    let (mc, dc) = (mm.clone(), dd.clone());
    let children = native(move |it, _, _| {
        let kids: Vec<usize> = {
            let marks = mc.marks();
            marks.get(idx).map(|b| b.children.iter().copied().filter(|&c| marks[c].alive).collect()).unwrap_or_default()
        };
        if kids.is_empty() {
            return Ok(Value::Null);
        }
        let v: Vec<Value> = kids.into_iter().map(|c| bookmark_object(it, &mc, &dc, c)).collect();
        Ok(new_array(v))
    });
    it.define_accessor(&obj, "children", Some(children), None);
    let (mp, dp) = (mm.clone(), dd.clone());
    let parent = native(move |it, _, _| {
        let p = mp.marks().get(idx).and_then(|b| b.parent);
        Ok(match p {
            Some(p) => bookmark_object(it, &mp, &dp, p),
            None => Value::Null,
        })
    });
    it.define_accessor(&obj, "parent", Some(parent), None);
    let m3 = m.clone();
    it.put(&obj, "createChild", native(move |_, _, a| {
        let name = arg(&a, 0).to_str();
        let js = arg(&a, 1);
        let at = arg_num(&a, 2, 0.0).max(0.0) as usize;
        let mut marks = m3.marks();
        let action = (!js.is_nullish() && !js.to_str().is_empty()).then(|| {
            let mut act = Dict::new();
            act.set(b"S", Object::name(b"JavaScript"));
            act.set(b"JS", pdf_text(&js.to_str()));
            (b"A".to_vec(), Object::from(act))
        });
        let n = marks.len();
        marks.push(Mark { title: name, color: vec![0.0, 0.0, 0.0], style: 0, open: false, action, children: vec![], parent: Some(idx), alive: true });
        let kids = &mut marks[idx].children;
        let pos = at.min(kids.len());
        kids.insert(pos, n);
        drop(marks);
        m3.e.borrow_mut().marks_dirty = true;
        Ok(Value::Undef)
    }));
    let m4 = m.clone();
    it.put(&obj, "remove", native(move |_, _, _| {
        if idx == 0 {
            return Ok(Value::Undef);
        }
        let mut marks = m4.marks();
        if let Some(b) = marks.get_mut(idx) {
            b.alive = false;
        }
        drop(marks);
        m4.e.borrow_mut().marks_dirty = true;
        Ok(Value::Undef)
    }));
    let m5 = m.clone();
    it.put(&obj, "setAction", native(move |_, _, a| {
        let mut marks = m5.marks();
        if let Some(b) = marks.get_mut(idx) {
            let mut act = Dict::new();
            act.set(b"S", Object::name(b"JavaScript"));
            act.set(b"JS", pdf_text(&arg(&a, 0).to_str()));
            b.action = Some((b"A".to_vec(), Object::from(act)));
        }
        drop(marks);
        m5.e.borrow_mut().marks_dirty = true;
        Ok(Value::Undef)
    }));
    let m6 = m.clone();
    it.put(&obj, "insertChild", native(move |it, _, a| {
        // The bookmark object's index is found through its name and parent.
        let child = arg(&a, 0);
        let at = arg_num(&a, 1, 0.0).max(0.0) as usize;
        let cidx = it.get(&child, "\u{0}bm").to_num();
        if cidx.is_nan() {
            return Err(it.type_error("insertChild needs a bookmark"));
        }
        let c = cidx as usize;
        let mut marks = m6.marks();
        // A bookmark cannot become its own descendant.
        let mut p = Some(idx);
        while let Some(x) = p {
            if x == c {
                return Ok(Value::Undef);
            }
            p = marks.get(x).and_then(|b| b.parent);
        }
        if let Some(old) = marks.get(c).and_then(|b| b.parent) {
            marks[old].children.retain(|&k| k != c);
        }
        marks[c].parent = Some(idx);
        let kids = &mut marks[idx].children;
        let pos = at.min(kids.len());
        kids.insert(pos, c);
        drop(marks);
        m6.e.borrow_mut().marks_dirty = true;
        Ok(Value::Undef)
    }));
    let m7 = m.clone();
    let d7 = doc_obj.clone();
    it.put(&obj, "execute", native(move |it, _, _| {
        let act = m7.marks().get(idx).and_then(|b| b.action.clone());
        match act {
            Some((_, a)) => {
                let doc = &m7.doc;
                let ad = doc.resolve(&a);
                let js = ad.as_dict().filter(|d| d.get_name(b"S") == Some(b"JavaScript")).and_then(|d| d.get(b"JS").cloned());
                match js {
                    Some(js) => {
                        let code = match doc.resolve(&js) {
                            Object::String(s) => decode_pdf_text_string(&s),
                            Object::Stream(s) => doc.decode_stream(&s).map(|b| decode_pdf_text_string(&b)).unwrap_or_default(),
                            _ => String::new(),
                        };
                        let f = it.eval_nested(&format!("(function() {{\n{code}\n}})"))?;
                        it.call(&f, d7.clone(), vec![])?;
                    }
                    None => log(it, "bookmark action ignored: navigation needs a viewer"),
                }
            }
            None => {}
        }
        Ok(Value::Undef)
    }));
    it.put(&obj, "\u{0}bm", Value::Num(idx as f64));
    obj
}

/// A ReadStream over bytes (`read(n)` returns hex).
fn read_stream(data: Vec<u8>) -> Value {
    let pos = Rc::new(RefCell::new(0usize));
    let data = Rc::new(data);
    let o = new_obj("ReadStream", Kind::Plain);
    let (d1, p1) = (data.clone(), pos.clone());
    if let Value::Obj(ob) = &o {
        ob.borrow_mut().set_own("read", native(move |_, _, a| {
            let n = arg_num(&a, 0, f64::INFINITY);
            let mut p = p1.borrow_mut();
            let end = if n.is_finite() { (*p + n.max(0.0) as usize).min(d1.len()) } else { d1.len() };
            let hex: String = d1[*p..end].iter().map(|b| format!("{b:02x}")).collect();
            *p = end;
            Ok(Value::str(&hex))
        }));
        ob.borrow_mut().set_own("\u{0}bytes", Value::str(&data.iter().map(|b| format!("{b:02x}")).collect::<String>()));
    }
    o
}

/// The bytes of a ReadStream (all of them, from its start).
fn stream_bytes(it: &mut Interp, s: &Value) -> Option<Vec<u8>> {
    let hex = match it.get(s, "\u{0}bytes") {
        Value::Str(h) => h.to_string(),
        _ => {
            let read = it.get(s, "read");
            if !read.is_callable() {
                return None;
            }
            it.call(&read, s.clone(), vec![]).ok()?.to_str()
        }
    };
    let b = hex.as_bytes();
    let v = |c: u8| (c as char).to_digit(16).unwrap_or(0) as u8;
    Some(b.chunks(2).filter(|c| c.len() == 2).map(|c| v(c[0]) << 4 | v(c[1])).collect())
}

fn decode_charset(b: &[u8], cs: &str) -> String {
    match cs.to_ascii_lowercase().as_str() {
        "utf-16" | "utf-16be" | "ucs-2" => {
            let b = b.strip_prefix(&[0xfe, 0xff]).unwrap_or(b);
            String::from_utf16_lossy(&b.chunks(2).filter(|c| c.len() == 2).map(|c| u16::from_be_bytes([c[0], c[1]])).collect::<Vec<_>>())
        }
        "iso-8859-1" | "latin1" | "windows-1252" | "ascii" => b.iter().map(|&c| c as char).collect(),
        _ => String::from_utf8_lossy(b).to_string(),
    }
}

fn encode_charset(s: &str, cs: &str) -> Vec<u8> {
    match cs.to_ascii_lowercase().as_str() {
        "utf-16" | "utf-16be" | "ucs-2" => {
            let mut b = vec![0xfe, 0xff];
            for u in s.encode_utf16() {
                b.extend_from_slice(&u.to_be_bytes());
            }
            b
        }
        "iso-8859-1" | "latin1" | "windows-1252" | "ascii" => s.chars().map(|c| if (c as u32) < 256 { c as u8 } else { b'?' }).collect(),
        _ => s.as_bytes().to_vec(),
    }
}

fn data_object(m: &Model, name: &str) -> Value {
    let files = m.files();
    let Some(f) = files.iter().find(|f| f.name == name) else { return Value::Null };
    let o = new_obj("Data", Kind::Plain);
    if let Value::Obj(ob) = &o {
        let mut b = ob.borrow_mut();
        b.set_own("name", Value::str(&f.name));
        b.set_own("path", Value::str(&f.name));
        b.set_own("size", Value::Num(f.data.as_ref().map(|d| d.len()).unwrap_or(f.size) as f64));
        b.set_own("MIMEType", Value::str(&f.mime));
        b.set_own("description", Value::str(&f.desc));
        b.set_own("creationDate", f.created.map(js_date).unwrap_or(Value::Undef));
        b.set_own("modDate", f.modified.map(js_date).unwrap_or(Value::Undef));
    }
    o
}

/// Splits a URL into Acrobat's util.crackURL parts.
fn crack_url(it: &mut Interp, url: &str) -> Result<Value, Value> {
    let Some((scheme, rest)) = url.split_once("://") else { return Err(it.type_error("util.crackURL: not an absolute URL")) };
    let (rest, frag) = rest.split_once('#').map(|(a, b)| (a, Some(b))).unwrap_or((rest, None));
    let (rest, query) = rest.split_once('?').map(|(a, b)| (a, Some(b))).unwrap_or((rest, None));
    let (auth, path) = match rest.find('/') {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, "/"),
    };
    let (user, host) = auth.rsplit_once('@').map(|(u, h)| (Some(u), h)).unwrap_or((None, auth));
    let (user, pass) = user.map(|u| u.split_once(':').map(|(a, b)| (Some(a), Some(b))).unwrap_or((Some(u), None))).unwrap_or((None, None));
    let (host, port) = match host.rsplit_once(':') {
        Some((h, p)) if p.chars().all(|c| c.is_ascii_digit()) && !p.is_empty() => (h, p.parse::<f64>().ok()),
        _ => (host, None),
    };
    let port = port.or(match scheme {
        "http" => Some(80.0),
        "https" => Some(443.0),
        "ftp" => Some(21.0),
        _ => None,
    });
    let o = new_obj("Object", Kind::Plain);
    it.put(&o, "cScheme", Value::str(scheme));
    if let Some(u) = user {
        it.put(&o, "cUser", Value::str(u));
    }
    if let Some(p) = pass {
        it.put(&o, "cPassword", Value::str(p));
    }
    it.put(&o, "cHost", Value::str(host));
    if let Some(p) = port {
        it.put(&o, "nPort", Value::Num(p));
    }
    it.put(&o, "cPath", Value::str(path));
    if let Some(q) = query {
        it.put(&o, "cParameters", Value::str(&format!("?{q}")));
    }
    if let Some(f) = frag {
        it.put(&o, "cFragments", Value::str(f));
    }
    Ok(o)
}

/// A text watermark as page content.
#[allow(clippy::too_many_arguments)]
fn watermark_content(text: &str, size: f32, color: &[f32], rect: Rect, rotation: f32, opacity: f32, halign: i64, valign: i64, hval: f32, vval: f32, scale: f32) -> (Vec<u8>, Dict) {
    let lines: Vec<&str> = text.split(['\r', '\n']).collect();
    let size = if size > 0.0 { size } else { 24.0 } * if scale > 0.0 { scale } else { 1.0 };
    let width = lines.iter().map(|l| helv_width(l, size)).fold(0.0, f32::max);
    let height = size * 1.2 * lines.len() as f32;
    // Anchor (centre of the text block) by alignment: 0 left/top, 1 centre, 2 right/bottom.
    let cx = match halign {
        0 => rect.x0 + width / 2.0,
        2 => rect.x1 - width / 2.0,
        _ => (rect.x0 + rect.x1) / 2.0,
    } + hval;
    let cy = match valign {
        0 => rect.y1 - height / 2.0,
        2 => rect.y0 + height / 2.0,
        _ => (rect.y0 + rect.y1) / 2.0,
    } + vval;
    let (s, c) = (rotation.to_radians().sin(), rotation.to_radians().cos());
    let mut out = String::from("q /GSWm gs ");
    out.push_str(&format!("{} {} {} {} {} {} cm BT /HelvWm {} Tf {} ", fmt(c), fmt(s), fmt(-s), fmt(c), fmt(cx), fmt(cy), fmt(size), color_ops(if color.is_empty() { &[0.0] } else { color }, false)));
    for (i, l) in lines.iter().enumerate() {
        let lw = helv_width(l, size);
        let y = height / 2.0 - size * (i as f32 + 1.0) * 1.2 + size * 0.25;
        out.push_str(&format!("1 0 0 1 {} {} Tm {} Tj ", fmt(-lw / 2.0), fmt(y), pdf_literal(l)));
    }
    out.push_str("ET Q\n");
    let mut res = Dict::new();
    let mut gs = Dict::new();
    let mut g = Dict::new();
    g.set(b"ca", real(opacity));
    g.set(b"CA", real(opacity));
    gs.set(b"GSWm", Object::from(g));
    res.set(b"ExtGState", Object::from(gs));
    let mut f = Dict::new();
    f.set(b"Type", Object::name(b"Font"));
    f.set(b"Subtype", Object::name(b"Type1"));
    f.set(b"BaseFont", Object::name(b"Helvetica"));
    f.set(b"Encoding", Object::name(b"WinAnsiEncoding"));
    let mut fonts = Dict::new();
    fonts.set(b"HelvWm", Object::from(f));
    res.set(b"Font", Object::from(fonts));
    (out.into_bytes(), res)
}

/// Template pages by name (`/Names /Templates` hidden, `/Names /Pages` shown).
fn templates(doc: &Document) -> Vec<(String, ObjRef, bool)> {
    let mut out = Vec::new();
    let cat = doc.catalog();
    let names = doc.dict_get(&cat, b"Names");
    let Some(nd) = names.as_dict() else { return out };
    for (key, hidden) in [(&b"Templates"[..], true), (b"Pages", false)] {
        let mut stack = vec![doc.dict_get(nd, key)];
        let mut guard = 0;
        while let Some(node) = stack.pop() {
            guard += 1;
            if guard > 10_000 {
                break;
            }
            let Some(d) = node.as_dict() else { continue };
            if let Some(arr) = doc.dict_get(d, b"Names").as_array() {
                for pair in arr.chunks(2) {
                    if let (Some(n), Some(r)) = (pair.first().and_then(|x| text_of(doc, x)), pair.get(1).and_then(|x| x.as_ref())) {
                        out.push((n, r, hidden));
                    }
                }
            }
            if let Some(kids) = doc.dict_get(d, b"Kids").as_array() {
                stack.extend(kids.iter().map(|k| doc.resolve(k)));
            }
        }
    }
    out
}

/// Installs the document API on `doc_obj` and the related globals.
pub fn install(it: &mut Interp, doc_obj: &Value, m: Rc<Model>) {
    let d = doc_obj.clone();
    let acc = |it: &mut Interp, name: &str, get: Value, set: Option<Value>| {
        it.define_accessor(&d, name, Some(get), set);
    };

    // ---- pages ----
    let mm = m.clone();
    acc(it, "numPages", native(move |_, _, _| Ok(Value::Num(mm.page_count() as f64))), None);
    let page_arg = |m: &Model, it: &mut Interp, v: f64| -> Result<PageKey, Value> {
        m.key(v).ok_or_else(|| it.make_error("RangeError", &format!("invalid page number {v}")))
    };
    let mm = m.clone();
    it.put(&d, "getPageBox", native(move |it, _, a| {
        let a = named(it, &a, &["cBox", "nPage"]);
        let which = match &a[0] {
            Value::Undef => "Crop".to_string(),
            v => v.to_str(),
        };
        let k = page_arg(&mm, it, arg_num(&a, 1, 0.0))?;
        let r = mm.page_box(k, &which);
        Ok(js_nums(&[r.x0, r.y1, r.x1, r.y0]))
    }));
    let mm = m.clone();
    it.put(&d, "setPageBoxes", native(move |it, _, a| {
        let a = named(it, &a, &["cBox", "nStart", "nEnd", "rBox"]);
        let which = match &a[0] {
            Value::Undef => "Crop".to_string(),
            v => v.to_str(),
        };
        let Some(&(name, _)) = BOX_NAMES.iter().find(|b| b.0 == which) else { return Err(it.type_error("invalid page box")) };
        let start = arg_num(&a, 1, 0.0);
        let end = arg_num(&a, 2, start);
        let r = value_nums(&a[3]);
        let n = mm.page_count();
        for p in start.max(0.0) as usize..=(end.max(0.0) as usize).min(n.saturating_sub(1)) {
            let k = mm.key(p as f64).unwrap();
            let mut e = mm.e.borrow_mut();
            if r.len() >= 4 {
                let b = Rect::from_corners(r[0], r[1], r[2], r[3]);
                e.boxes.insert((k, name), [b.x0, b.y0, b.x1, b.y1]);
            } else {
                e.boxes.remove(&(k, name));
            }
        }
        Ok(Value::Undef)
    }));
    let mm = m.clone();
    it.put(&d, "getPageRotation", native(move |it, _, a| {
        let a = named(it, &a, &["nPage"]);
        let k = page_arg(&mm, it, arg_num(&a, 0, 0.0))?;
        Ok(Value::Num(mm.rotation(k) as f64))
    }));
    let mm = m.clone();
    it.put(&d, "setPageRotations", native(move |it, _, a| {
        let a = named(it, &a, &["nStart", "nEnd", "nRotate"]);
        let start = arg_num(&a, 0, 0.0);
        let end = arg_num(&a, 1, start);
        let rot = arg_num(&a, 2, 0.0) as i64;
        if rot.rem_euclid(90) != 0 {
            return Err(it.make_error("RangeError", "rotation must be a multiple of 90"));
        }
        let n = mm.page_count();
        for p in start.max(0.0) as usize..=(end.max(0.0) as usize).min(n.saturating_sub(1)) {
            let k = mm.key(p as f64).unwrap();
            mm.e.borrow_mut().rotate.insert(k, rot.rem_euclid(360));
        }
        Ok(Value::Undef)
    }));
    let mm = m.clone();
    it.put(&d, "getPageLabel", native(move |it, _, a| {
        let a = named(it, &a, &["nPage"]);
        let n = arg_num(&a, 0, 0.0);
        page_arg(&mm, it, n)?;
        Ok(Value::str(&mm.page_label(n as usize)))
    }));
    let mm = m.clone();
    it.put(&d, "setPageLabels", native(move |it, _, a| {
        let a = named(it, &a, &["nPage", "aLabel"]);
        let n = arg_num(&a, 0, 0.0).max(0.0) as usize;
        let lab = value_items(&a[1]);
        {
            let mut labels = mm.labels();
            labels.retain(|l| l.start != n);
            if !lab.is_empty() || !matches!(a[1], Value::Undef | Value::Null) {
                let style = lab.first().map(|s| s.to_str()).filter(|s| !s.is_empty());
                if let Some(s) = &style {
                    if !["D", "R", "r", "A", "a"].contains(&s.as_str()) {
                        return Err(it.type_error("invalid page label style"));
                    }
                }
                let prefix = lab.get(1).map(|s| s.to_str()).unwrap_or_default();
                let first = lab.get(2).map(|s| s.to_num() as i64).unwrap_or(1);
                labels.push(Label { start: n, style, prefix, first });
                labels.sort_by_key(|l| l.start);
            }
        }
        mm.e.borrow_mut().labels_dirty = true;
        Ok(Value::Undef)
    }));
    let mm = m.clone();
    it.put(&d, "deletePages", native(move |it, _, a| {
        let a = named(it, &a, &["nStart", "nEnd"]);
        let start = arg_num(&a, 0, 0.0).max(0.0) as usize;
        let end = arg_num(&a, 1, start as f64).max(0.0) as usize;
        let n = mm.page_count();
        if start >= n || end < start {
            return Err(it.make_error("RangeError", "invalid page range"));
        }
        let end = end.min(n - 1);
        if end - start + 1 >= n {
            return Err(it.make_error("RangeError", "cannot delete all pages"));
        }
        let mut e = mm.e.borrow_mut();
        e.pages.drain(start..=end);
        e.pages_dirty = true;
        Ok(Value::Undef)
    }));
    let mm = m.clone();
    it.put(&d, "movePage", native(move |it, _, a| {
        let a = named(it, &a, &["nPage", "nAfter"]);
        let n = mm.page_count();
        let p = arg_num(&a, 0, 0.0);
        let after = arg_num(&a, 1, n as f64 - 1.0);
        if p < 0.0 || p as usize >= n || after < -1.0 || after >= n as f64 {
            return Err(it.make_error("RangeError", "invalid page number"));
        }
        let mut e = mm.e.borrow_mut();
        let k = e.pages.remove(p as usize);
        let pos = if after < 0.0 {
            0
        } else {
            let a = after as usize;
            if a >= p as usize {
                a
            } else {
                a + 1
            }
        };
        let pos = pos.min(e.pages.len());
        e.pages.insert(pos, k);
        e.pages_dirty = true;
        Ok(Value::Undef)
    }));
    let mm = m.clone();
    it.put(&d, "newPage", native(move |it, _, a| {
        let a = named(it, &a, &["nPage", "nWidth", "nHeight"]);
        let n = mm.page_count();
        let at = arg_num(&a, 0, n as f64).clamp(0.0, n as f64) as usize;
        let w = arg_num(&a, 1, 612.0) as f32;
        let h = arg_num(&a, 2, 792.0) as f32;
        if !(w > 0.0 && h > 0.0) {
            return Err(it.make_error("RangeError", "invalid page size"));
        }
        let mut e = mm.e.borrow_mut();
        e.new_pages.push(NewPage { w, h, copy_of: None });
        let k = PageKey::New(e.new_pages.len() - 1);
        e.pages.insert(at, k);
        e.pages_dirty = true;
        Ok(Value::Undef)
    }));
    for name in ["insertPages", "replacePages", "extractPages", "importIcon", "importSound", "importAnFDF", "importAnXFDF", "importTextData", "importXFAData", "exportAsFDF", "exportAsXFDF", "exportAsText", "exportXFAData", "exportAsFDFStr", "exportAsXFDFStr", "saveAs", "addWatermarkFromFile", "encryptForRecipients", "encryptUsingPolicy", "addRecipientListCryptFilter", "certifyInvisibleSign", "openDataObject"] {
        it.put(&d, name, native(move |it, _, _| {
            log(it, &format!("doc.{name}() ignored: it needs access to other files"));
            Ok(if name == "openDataObject" { Value::Null } else { Value::Bool(false) })
        }));
    }

    // ---- words ----
    let mm = m.clone();
    it.put(&d, "getPageNumWords", native(move |it, _, a| {
        let a = named(it, &a, &["nPage"]);
        let k = page_arg(&mm, it, arg_num(&a, 0, 0.0))?;
        Ok(Value::Num(match k {
            PageKey::Orig(i) => mm.words(i).len() as f64,
            PageKey::New(_) => 0.0,
        }))
    }));
    let mm = m.clone();
    it.put(&d, "getPageNthWord", native(move |it, _, a| {
        let a = named(it, &a, &["nPage", "nWord", "bStrip"]);
        let k = page_arg(&mm, it, arg_num(&a, 0, 0.0))?;
        let n = arg_num(&a, 1, 0.0);
        let strip = matches!(a[2], Value::Undef) || a[2].truthy();
        let PageKey::Orig(i) = k else { return Err(it.make_error("RangeError", "no such word")) };
        let words = mm.words(i);
        let Some(w) = (n >= 0.0).then(|| words.get(n as usize)).flatten() else { return Err(it.make_error("RangeError", "no such word")) };
        Ok(Value::str(&if strip { w.text.trim_matches(|c: char| !c.is_alphanumeric()).to_string() } else { w.text.clone() }))
    }));
    let mm = m.clone();
    it.put(&d, "getPageNthWordQuads", native(move |it, _, a| {
        let a = named(it, &a, &["nPage", "nWord"]);
        let k = page_arg(&mm, it, arg_num(&a, 0, 0.0))?;
        let n = arg_num(&a, 1, 0.0);
        let PageKey::Orig(i) = k else { return Err(it.make_error("RangeError", "no such word")) };
        let words = mm.words(i);
        let Some(w) = (n >= 0.0).then(|| words.get(n as usize)).flatten() else { return Err(it.make_error("RangeError", "no such word")) };
        Ok(new_array(w.quads.iter().map(|q| js_nums(q)).collect()))
    }));
    it.put(&d, "selectPageNthWord", native(|_, _, _| Ok(Value::Bool(true))));

    // ---- annotations ----
    let (mm, dd) = (m.clone(), d.clone());
    it.put(&d, "getAnnots", native(move |it, _, a| {
        let a = named(it, &a, &["nPage", "nSortBy", "bReverse", "nFilterBy"]);
        let mut list = match &a[0] {
            Value::Undef | Value::Null => mm.all_annots(),
            v => mm.annots_on(page_arg(&mm, it, v.to_num())?),
        };
        // Widgets belong to forms; links are reached through getLinks.
        list.retain(|&i| !matches!(mm.e.borrow().annots[i].dict.get_name(b"Subtype"), Some(b"Widget") | Some(b"Link")));
        let sort = arg_num(&a, 1, 0.0) as i64;
        let key = |i: usize, k: &str| mm.annot_get(i, k).map(|v| v.to_str()).unwrap_or_default();
        match sort {
            1 => list.sort_by_key(|&i| key(i, "author")),
            2 => list.sort_by(|&x, &y| date_of(&mm.annot_get(x, "modDate").unwrap_or(Value::Undef)).unwrap_or(0.0).total_cmp(&date_of(&mm.annot_get(y, "modDate").unwrap_or(Value::Undef)).unwrap_or(0.0))),
            3 => list.sort_by_key(|&i| key(i, "type")),
            _ => {}
        }
        if a[2].truthy() {
            list.reverse();
        }
        if list.is_empty() {
            return Ok(Value::Null);
        }
        let v: Vec<Value> = list.into_iter().map(|i| annot_object(it, &mm, &dd, i)).collect();
        Ok(new_array(v))
    }));
    let (mm, dd) = (m.clone(), d.clone());
    it.put(&d, "getAnnot", native(move |it, _, a| {
        let a = named(it, &a, &["nPage", "cName"]);
        let k = page_arg(&mm, it, arg_num(&a, 0, 0.0))?;
        let name = a[1].to_str();
        let found = mm.annots_on(k).into_iter().find(|&i| mm.annot_get(i, "name").map(|v| v.to_str()) == Some(name.clone()));
        Ok(match found {
            Some(i) => annot_object(it, &mm, &dd, i),
            None => Value::Null,
        })
    }));
    let (mm, dd) = (m.clone(), d.clone());
    it.put(&d, "addAnnot", native(move |it, _, a| {
        let props = arg(&a, 0);
        let typ = it.get(&props, "type").to_str();
        let typ = if typ == "undefined" || typ.is_empty() { "Text".to_string() } else { typ };
        let page = match it.get(&props, "page") {
            Value::Undef => 0.0,
            v => v.to_num(),
        };
        let k = page_arg(&mm, it, page)?;
        let idx = mm.new_annot(k, &typ);
        for key in it.own_keys(&props) {
            if key == "type" || key == "page" {
                continue;
            }
            let v = it.get(&props, &key);
            if !mm.annot_set(idx, &key, &v) {
                it.output.push(format!("annotation property {key} ignored"));
            }
        }
        // A rectangle from the geometry when none was given.
        let has_rect = !matches!(it.get(&props, "rect"), Value::Undef) || !matches!(it.get(&props, "point"), Value::Undef);
        if !has_rect {
            let pts: Vec<f32> = ["points", "vertices", "quads", "inkList"].iter().flat_map(|k| value_nums(&it.get(&props, k))).collect();
            if pts.len() >= 2 {
                let mut r = Rect::new(pts[0], pts[1], pts[0], pts[1]);
                for p in pts.chunks(2).filter(|p| p.len() == 2) {
                    r.include_point(p[0], p[1]);
                }
                mm.annot_set(idx, "rect", &js_nums(&[r.x0, r.y0, r.x1, r.y1]));
            } else if typ == "Text" {
                let b = mm.page_box(k, "Crop");
                mm.annot_set(idx, "rect", &js_nums(&[b.x0 + 20.0, b.y1 - 40.0, b.x0 + 40.0, b.y1 - 20.0]));
            }
        }
        Ok(annot_object(it, &mm, &dd, idx))
    }));
    it.put(&d, "syncAnnotScan", native(|_, _, _| Ok(Value::Undef)));
    let mm = m.clone();
    it.put(&d, "applyRedactions", native(move |it, _, a| {
        let a = named(it, &a, &["aMarks", "bKeepMarks", "bShowConfirmation", "cProgText"]);
        let only = match &a[0] {
            Value::Undef | Value::Null => None,
            v => Some(value_items(v).iter().map(|x| it.get(x, "name").to_str()).collect::<Vec<_>>()),
        };
        // The marks are applied when the document is saved.
        mm.e.borrow_mut().redact = Some((a[1].truthy(), only));
        Ok(Value::Bool(true))
    }));
    it.put(&d, "getAnnots3D", native(|_, _, _| Ok(Value::Undef)));
    it.put(&d, "getAnnot3D", native(|_, _, _| Ok(Value::Null)));
    it.put(&d, "getAnnotsRichMedia", native(|_, _, _| Ok(Value::Undef)));
    it.put(&d, "getAnnotRichMedia", native(|_, _, _| Ok(Value::Null)));
    let mm = m.clone();
    it.put(&d, "flattenPages", native(move |it, _, a| {
        let a = named(it, &a, &["nStart", "nEnd", "nNonPrint"]);
        let n = mm.page_count();
        let (start, end) = match (&a[0], &a[1]) {
            (Value::Undef, _) => (0, n.saturating_sub(1)),
            (s, Value::Undef) => (s.to_num().max(0.0) as usize, s.to_num().max(0.0) as usize),
            (s, e) => (s.to_num().max(0.0) as usize, e.to_num().max(0.0) as usize),
        };
        let nonprint = arg_num(&a, 2, 0.0) as i64;
        for p in start..=end.min(n.saturating_sub(1)) {
            let k = mm.key(p as f64).unwrap();
            mm.load_annots(k);
            if nonprint == 2 {
                // Non-printing annotations are removed instead.
                let mut e = mm.e.borrow_mut();
                for an in e.annots.iter_mut().filter(|x| x.page == k) {
                    if an.dict.get_int(b"F").unwrap_or(0) & 4 == 0 && an.dict.get_name(b"Subtype") != Some(b"Popup") {
                        an.deleted = true;
                    }
                }
            }
            mm.e.borrow_mut().flatten.push((k, nonprint == 1));
        }
        Ok(Value::Undef)
    }));

    // ---- links ----
    let mm = m.clone();
    let in_rect = |m: &Model, i: usize, c: &[f32]| -> bool {
        if c.len() < 4 {
            return true;
        }
        let q = Rect::from_corners(c[0], c[1], c[2], c[3]);
        let e = m.e.borrow();
        let r = e.annots[i].dict.get(b"Rect").and_then(|r| m.doc.rect(r)).unwrap_or(Rect::EMPTY);
        !q.intersect(&r).is_empty()
    };
    it.put(&d, "getLinks", native(move |it, _, a| {
        let a = named(it, &a, &["nPage", "oCoords"]);
        let k = page_arg(&mm, it, arg_num(&a, 0, 0.0))?;
        let c = value_nums(&a[1]);
        let list: Vec<usize> = mm.annots_on(k).into_iter().filter(|&i| mm.e.borrow().annots[i].dict.get_name(b"Subtype") == Some(b"Link") && in_rect(&mm, i, &c)).collect();
        let v: Vec<Value> = list.into_iter().map(|i| link_object(it, &mm, i)).collect();
        Ok(new_array(v))
    }));
    let mm = m.clone();
    it.put(&d, "addLink", native(move |it, _, a| {
        let a = named(it, &a, &["nPage", "oCoords"]);
        let k = page_arg(&mm, it, arg_num(&a, 0, 0.0))?;
        let c = value_nums(&a[1]);
        if c.len() < 4 {
            return Err(it.type_error("addLink needs oCoords"));
        }
        let idx = mm.new_annot(k, "Link");
        mm.annot_set(idx, "rect", &js_nums(&c[..4]));
        Ok(link_object(it, &mm, idx))
    }));
    let mm = m.clone();
    it.put(&d, "removeLinks", native(move |it, _, a| {
        let a = named(it, &a, &["nPage", "oCoords"]);
        let k = page_arg(&mm, it, arg_num(&a, 0, 0.0))?;
        let c = value_nums(&a[1]);
        let list: Vec<usize> = mm.annots_on(k).into_iter().filter(|&i| mm.e.borrow().annots[i].dict.get_name(b"Subtype") == Some(b"Link") && in_rect(&mm, i, &c)).collect();
        for i in list {
            mm.e.borrow_mut().annots[i].deleted = true;
        }
        Ok(Value::Undef)
    }));

    // ---- optional content ----
    let mm = m.clone();
    it.put(&d, "getOCGs", native(move |it, _, a| {
        let a = named(it, &a, &["nPage"]);
        let refs: Vec<ObjRef> = match &a[0] {
            Value::Undef | Value::Null => mm.ocgs().iter().map(|g| g.r).collect(),
            v => match page_arg(&mm, it, v.to_num())? {
                PageKey::Orig(i) => {
                    let on_page = mm.page_ocgs(i);
                    mm.ocgs().iter().map(|g| g.r).filter(|r| on_page.contains(r)).collect()
                }
                PageKey::New(_) => vec![],
            },
        };
        if refs.is_empty() {
            return Ok(Value::Null);
        }
        let v: Vec<Value> = refs.into_iter().map(|r| ocg_object(it, &mm, r)).collect();
        Ok(new_array(v))
    }));
    let mm = m.clone();
    it.put(&d, "getOCGOrder", native(move |it, _, _| {
        let doc = &mm.doc;
        let order = match &mm.e.borrow().ocg_order {
            Some(o) => o.clone(),
            None => {
                let cat = doc.catalog();
                let ocp = doc.dict_get(&cat, b"OCProperties");
                ocp.as_dict().map(|o| doc.dict_get(o, b"D")).and_then(|d| d.as_dict().map(|dd| doc.dict_get(dd, b"Order"))).unwrap_or(Object::Null)
            }
        };
        fn conv(it: &mut Interp, m: &Rc<Model>, o: &Object, depth: u32) -> Value {
            if depth > 32 {
                return Value::Null;
            }
            match o {
                Object::Ref(r) if m.doc.get(*r).as_dict().is_some_and(|d| d.is_type(b"OCG")) => ocg_object(it, m, *r),
                Object::String(s) => Value::str(&decode_pdf_text_string(s)),
                Object::Array(a) => {
                    let v: Vec<Value> = a.iter().map(|x| conv(it, m, x, depth + 1)).collect();
                    new_array(v)
                }
                Object::Ref(r) => {
                    let x = m.doc.get(*r);
                    conv(it, m, &x, depth + 1)
                }
                _ => Value::Null,
            }
        }
        if order.is_null() {
            return Ok(Value::Null);
        }
        Ok(conv(it, &mm, &order, 0))
    }));
    let mm = m.clone();
    it.put(&d, "setOCGOrder", native(move |it, _, a| {
        fn conv(it: &mut Interp, v: &Value, m: &Model, depth: u32) -> Object {
            if depth > 32 {
                return Object::Null;
            }
            if let Value::Obj(o) = v {
                if matches!(o.borrow().kind, Kind::Array(_)) {
                    return Object::from(value_items(v).iter().map(|x| conv(it, x, m, depth + 1)).collect::<Vec<_>>());
                }
                // An OCG object: find it by name.
                let name = it.get(v, "name").to_str();
                return m.ocgs().iter().find(|g| g.name == name).map(|g| Object::Ref(g.r)).unwrap_or(Object::Null);
            }
            pdf_text(&v.to_str())
        }
        let order = conv(it, &arg(&a, 0), &mm, 0);
        mm.ocgs();
        let mut e = mm.e.borrow_mut();
        e.ocg_order = Some(order);
        e.ocg_dirty = true;
        Ok(Value::Undef)
    }));

    // ---- bookmarks ----
    let (mm, dd) = (m.clone(), d.clone());
    acc(it, "bookmarkRoot", native(move |it, _, _| Ok(bookmark_object(it, &mm, &dd, 0))), None);

    // ---- data objects ----
    let mm = m.clone();
    acc(it, "dataObjects", native(move |_, _, _| {
        let names: Vec<String> = mm.files().iter().map(|f| f.name.clone()).collect();
        if names.is_empty() {
            return Ok(Value::Undef);
        }
        Ok(new_array(names.iter().map(|n| data_object(&mm, n)).collect()))
    }), None);
    let mm = m.clone();
    it.put(&d, "getDataObject", native(move |it, _, a| {
        let a = named(it, &a, &["cName"]);
        Ok(data_object(&mm, &a[0].to_str()))
    }));
    let mm = m.clone();
    it.put(&d, "getDataObjectContents", native(move |it, _, a| {
        let a = named(it, &a, &["cName", "bAllowAuth"]);
        match mm.file_data(&a[0].to_str()) {
            Some(b) => Ok(read_stream(b)),
            None => Err(it.type_error(&format!("no data object {}", a[0].to_str()))),
        }
    }));
    let mm = m.clone();
    it.put(&d, "createDataObject", native(move |it, _, a| {
        let a = named(it, &a, &["cName", "cValue", "cMIMEType", "cCryptFilter"]);
        let name = a[0].to_str();
        let data = a[1].to_str().into_bytes();
        let mime = match &a[2] {
            Value::Undef => "text/plain".to_string(),
            v => v.to_str(),
        };
        let now = date::now_ms();
        {
            let mut files = mm.files();
            files.retain(|f| f.name != name);
            files.push(FileState { name, spec: None, desc: String::new(), mime, size: data.len(), data: Some(data), created: Some(now), modified: Some(now), changed: true });
        }
        mm.e.borrow_mut().files_dirty = true;
        Ok(Value::Undef)
    }));
    let mm = m.clone();
    it.put(&d, "setDataObjectContents", native(move |it, _, a| {
        let a = named(it, &a, &["cName", "oStream", "cCryptFilter"]);
        let name = a[0].to_str();
        let Some(data) = stream_bytes(it, &a[1]) else { return Err(it.type_error("setDataObjectContents needs a stream")) };
        {
            let mut files = mm.files();
            match files.iter_mut().find(|f| f.name == name) {
                Some(f) => {
                    f.size = data.len();
                    f.data = Some(data);
                    f.modified = Some(date::now_ms());
                    f.changed = true;
                }
                None => {
                    let now = date::now_ms();
                    files.push(FileState { name, spec: None, desc: String::new(), mime: String::new(), size: data.len(), data: Some(data), created: Some(now), modified: Some(now), changed: true });
                }
            }
        }
        mm.e.borrow_mut().files_dirty = true;
        Ok(Value::Undef)
    }));
    let mm = m.clone();
    it.put(&d, "removeDataObject", native(move |it, _, a| {
        let a = named(it, &a, &["cName"]);
        let name = a[0].to_str();
        mm.files().retain(|f| f.name != name);
        mm.e.borrow_mut().files_dirty = true;
        Ok(Value::Undef)
    }));
    for name in ["importDataObject", "exportDataObject"] {
        it.put(&d, name, native(move |it, _, _| {
            log(it, &format!("doc.{name}() ignored: it needs access to other files"));
            Ok(Value::Bool(false))
        }));
    }

    // ---- templates ----
    let tpls = Rc::new(templates(&m.doc));
    let make_template = {
        let (mm, tpls) = (m.clone(), tpls.clone());
        Rc::new(move |it: &mut Interp, name: &str| -> Value {
            let Some((n, r, hidden)) = tpls.iter().find(|t| t.0 == name).cloned() else { return Value::Null };
            let o = new_obj("Template", Kind::Plain);
            it.put(&o, "name", Value::str(&n));
            it.put(&o, "hidden", Value::Bool(hidden));
            let m2 = mm.clone();
            it.put(&o, "spawn", native(move |it, _, a| {
                let a = named(it, &a, &["nPage", "bRename", "bOverlay", "oXObject"]);
                spawn(it, &m2, r, arg_num(&a, 0, 0.0), matches!(a[2], Value::Undef) || a[2].truthy())
            }));
            o
        })
    };
    let (tp, mt) = (tpls.clone(), make_template.clone());
    acc(it, "templates", native(move |it, _, _| {
        let v: Vec<Value> = tp.iter().map(|t| mt(it, &t.0)).collect();
        Ok(new_array(v))
    }), None);
    let tp = tpls.clone();
    acc(it, "numTemplates", native(move |_, _, _| Ok(Value::Num(tp.len() as f64))), None);
    let (tp, mt) = (tpls.clone(), make_template.clone());
    it.put(&d, "getNthTemplate", native(move |it, _, a| {
        let i = arg_num(&a, 0, 0.0);
        Ok(tp.get(i.max(0.0) as usize).map(|t| t.0.clone()).map(|n| mt(it, &n)).unwrap_or(Value::Null))
    }));
    let mt = make_template.clone();
    it.put(&d, "getTemplate", native(move |it, _, a| {
        let a = named(it, &a, &["cName"]);
        Ok(mt(it, &a[0].to_str()))
    }));
    let (mm, tp) = (m.clone(), tpls.clone());
    it.put(&d, "spawnPageFromTemplate", native(move |it, _, a| {
        let a = named(it, &a, &["cTemplate", "nPage", "bRename", "bOverlay", "oXObject"]);
        let name = a[0].to_str();
        let Some((_, r, _)) = tp.iter().find(|t| t.0 == name).cloned() else { return Err(it.type_error(&format!("no template {name}"))) };
        spawn(it, &mm, r, arg_num(&a, 1, 0.0), matches!(a[3], Value::Undef) || a[3].truthy())
    }));
    for name in ["createTemplate", "removeTemplate"] {
        it.put(&d, name, native(move |it, _, _| {
            log(it, &format!("doc.{name}() ignored"));
            Ok(Value::Undef)
        }));
    }

    // ---- watermarks ----
    let mm = m.clone();
    it.put(&d, "addWatermarkFromText", native(move |it, _, a| {
        let a = named(it, &a, &["cText", "nTextAlign", "cFont", "nFontSize", "aColor", "nStart", "nEnd", "bOnTop", "bOnScreen", "bOnPrint", "nHorizAlign", "nVertAlign", "nHorizValue", "nVertValue", "bPercentage", "nScale", "bFixedPrint", "nRotation", "nOpacity"]);
        let text = a[0].to_str();
        let size = arg_num(&a, 3, 24.0) as f32;
        let color = color_to_pdf(&a[4]).unwrap_or(vec![0.0]);
        let n = mm.page_count();
        let start = arg_num(&a, 5, 0.0).max(0.0) as usize;
        let end = match &a[6] {
            Value::Undef if matches!(a[5], Value::Undef) => n.saturating_sub(1),
            Value::Undef => start,
            v => v.to_num().max(0.0) as usize,
        };
        let on_top = matches!(a[7], Value::Undef) || a[7].truthy();
        let (halign, valign) = (arg_num(&a, 10, 1.0) as i64, arg_num(&a, 11, 1.0) as i64);
        let (hval0, vval0) = (arg_num(&a, 12, 0.0) as f32, arg_num(&a, 13, 0.0) as f32);
        let pct = a[14].truthy();
        let scale = arg_num(&a, 15, 1.0) as f32;
        let rot = arg_num(&a, 17, 0.0) as f32;
        let opacity = arg_num(&a, 18, 1.0) as f32;
        for p in start..=end.min(n.saturating_sub(1)) {
            let k = mm.key(p as f64).unwrap();
            let rect = mm.page_box(k, "Crop");
            let (hval, vval) = if pct { (hval0 * rect.width(), vval0 * rect.height()) } else { (hval0, vval0) };
            let (content, resources) = watermark_content(&text, size, &color, rect, rot, opacity.clamp(0.0, 1.0), halign, valign, hval, vval, if scale > 0.0 { scale } else { 1.0 });
            mm.e.borrow_mut().overlays.push(Overlay { page: k, content, resources, on_top });
        }
        Ok(Value::Undef)
    }));

    // ---- information and metadata ----
    const INFO_KEYS: [(&str, &str); 8] = [("title", "Title"), ("author", "Author"), ("subject", "Subject"), ("keywords", "Keywords"), ("creator", "Creator"), ("producer", "Producer"), ("creationDate", "CreationDate"), ("modDate", "ModDate")];
    let info_value = |m: &Model, key: &str| -> Value {
        match m.info_get(key) {
            Some(Object::String(s)) => {
                let t = decode_pdf_text_string(&s);
                if key.ends_with("Date") {
                    parse_pdf_date(&t).map(js_date).unwrap_or(Value::str(&t))
                } else {
                    Value::str(&t)
                }
            }
            Some(Object::Name(n)) => Value::str(&n.as_str()),
            Some(o) => o.as_f64().map(Value::Num).unwrap_or(Value::Undef),
            None => if key.ends_with("Date") { Value::Undef } else { Value::str("") },
        }
    };
    let to_info = |key: &str, v: &Value| -> Option<Object> {
        match v {
            Value::Undef | Value::Null => None,
            v if key.ends_with("Date") => Some(pdf_text(&date_of(v).map(format_pdf_date).unwrap_or_else(|| v.to_str()))),
            v => Some(pdf_text(&v.to_str())),
        }
    };
    for (prop, key) in INFO_KEYS {
        let (m1, m2) = (m.clone(), m.clone());
        let get = native(move |_, _, _| Ok(info_value(&m1, key)));
        let set = native(move |_, _, a| {
            let v = to_info(key, &arg(&a, 0));
            m2.e.borrow_mut().info.push((key.to_string(), v));
            Ok(Value::Undef)
        });
        acc(it, prop, get, Some(set));
    }
    let (m1, m2, m3) = (m.clone(), m.clone(), m.clone());
    let info = host(
        "Info",
        move |k| {
            if m1.info_keys().iter().any(|x| x == k) || INFO_KEYS.iter().any(|x| x.1 == k) {
                Some(info_value(&m1, k))
            } else {
                None
            }
        },
        move |k, v| {
            if k.starts_with('\u{0}') {
                return false;
            }
            let v = to_info(k, &v);
            m2.e.borrow_mut().info.push((k.to_string(), v));
            true
        },
    );
    // for-in over doc.info lists the entries.
    let _ = m3;
    it.put(&d, "info", info);
    let (m1, m2) = (m.clone(), m.clone());
    acc(it, "metadata", native(move |_, _, _| Ok(Value::str(&m1.metadata()))), Some(native(move |_, _, a| {
        m2.e.borrow_mut().metadata = Some(arg(&a, 0).to_str());
        Ok(Value::Undef)
    })));
    let mm = m.clone();
    acc(it, "filesize", native(move |_, _, _| Ok(Value::Num(mm.doc.data().len() as f64))), None);
    for (name, v) in [("layout", Value::str("SinglePage")), ("zoom", Value::Num(100.0)), ("zoomType", Value::str("NoVary")), ("hidden", Value::Bool(false)), ("disclosed", Value::Bool(false)), ("spellDictionaryOrder", new_array(vec![])), ("spellLanguageOrder", new_array(vec![]))] {
        it.put(&d, name, v);
    }
    it.put(&d, "getLegalWarnings", native(|_, _, _| Ok(new_obj("Object", Kind::Plain))));
    it.put(&d, "getPrintParams", native(|it, _, _| {
        let p = new_obj("PrintParams", Kind::Plain);
        it.put(&p, "interactive", Value::Num(1.0));
        it.put(&p, "firstPage", Value::Num(0.0));
        it.put(&p, "lastPage", Value::Num(-1.0));
        Ok(p)
    }));
    it.put(&d, "scroll", native(|_, _, _| Ok(Value::Undef)));
    it.put(&d, "getSound", native(|_, _, _| Ok(Value::Null)));
    it.put(&d, "getIcon", native(|_, _, _| Ok(Value::Null)));
    it.put(&d, "addIcon", native(|_, _, _| Ok(Value::Undef)));
    it.put(&d, "removeIcon", native(|_, _, _| Ok(Value::Undef)));
    it.put(&d, "icons", Value::Null);
    it.put(&d, "addRequirement", native(|_, _, _| Ok(Value::Undef)));
    it.put(&d, "removeRequirement", native(|_, _, _| Ok(Value::Undef)));
    it.put(&d, "getURL", native(|it, _, a| {
        log(it, &format!("doc.getURL ignored (network): {}", arg(&a, 0).to_str()));
        Ok(Value::Undef)
    }));
    let media = new_obj("DocMedia", Kind::Plain);
    for name in ["getRendition", "getAnnot", "newPlayer", "getOpenPlayers"] {
        it.put(&media, name, native(|_, _, _| Ok(Value::Null)));
    }
    it.put(&media, "getAnnots", native(|_, _, _| Ok(new_array(vec![]))));
    it.put(&media, "canPlayOrAlert", native(|it, _, _| {
        log(it, "media playback ignored: no media player");
        Ok(Value::Bool(false))
    }));
    it.put(&d, "media", media);

    install_globals(it);
}

/// Copies or overlays a template page.
fn spawn(it: &mut Interp, m: &Rc<Model>, r: ObjRef, page: f64, overlay: bool) -> Result<Value, Value> {
    let n = m.page_count();
    if overlay {
        let Some(k) = m.key(page) else { return Err(it.make_error("RangeError", "invalid page number")) };
        let doc = &m.doc;
        let tpl = doc.get(r);
        let Some(td) = tpl.as_dict() else { return Ok(Value::Null) };
        // The template page as a form XObject drawn over the page.
        let content = {
            let c = doc.dict_get(td, b"Contents");
            let mut out = Vec::new();
            let parts: Vec<Object> = match &c {
                Object::Array(a) => a.to_vec(),
                Object::Stream(_) => vec![c.clone()],
                _ => vec![],
            };
            for p in parts {
                if let Some(s) = doc.resolve(&p).as_stream() {
                    out.extend(doc.decode_stream(s).unwrap_or_default());
                    out.push(b'\n');
                }
            }
            out
        };
        let bbox = td.get(b"MediaBox").and_then(|x| doc.rect(x)).unwrap_or(Rect::new(0.0, 0.0, 612.0, 792.0));
        let mut sd = Dict::new();
        sd.set(b"Type", Object::name(b"XObject"));
        sd.set(b"Subtype", Object::name(b"Form"));
        sd.set(b"BBox", obj_nums(&[bbox.x0, bbox.y0, bbox.x1, bbox.y1]));
        if let Some(res) = td.get(b"Resources") {
            sd.set(b"Resources", res.clone());
        }
        sd.set(b"Length", Object::Int(content.len() as i64));
        let xo = Object::Stream(Arc::new(Stream { dict: sd, raw: Bytes::from_vec(content), id: None }));
        let name = format!("Tpl{}", r.num);
        let mut res = Dict::new();
        let mut xd = Dict::new();
        xd.set(name.as_bytes(), xo);
        res.set(b"XObject", Object::from(xd));
        m.e.borrow_mut().overlays.push(Overlay { page: k, content: format!("q /{name} Do Q\n").into_bytes(), resources: res, on_top: true });
    } else {
        let at = (page.max(-1.0) + 1.0).min(n as f64) as usize;
        let mut e = m.e.borrow_mut();
        e.new_pages.push(NewPage { w: 612.0, h: 792.0, copy_of: Some(r) });
        let k = PageKey::New(e.new_pages.len() - 1);
        e.pages.insert(at, k);
        e.pages_dirty = true;
    }
    Ok(Value::Undef)
}

/// Globals of the Acrobat API that need a viewer, the network or media:
/// present, logging what scripts ask of them.
fn install_globals(it: &mut Interp) {
    let stub = |it: &mut Interp, obj: &Value, names: &[&'static str], what: &'static str, result: fn() -> Value| {
        for &n in names {
            it.put(obj, n, native(move |it, _, _| {
                log(it, &format!("{n} ignored: {what}"));
                Ok(result())
            }));
        }
    };
    let null = || Value::Null;
    let undef = || Value::Undef;

    let soap = new_obj("SOAP", Kind::Plain);
    stub(it, &soap, &["connect", "request", "response", "queryServices", "resolveService", "streamDecode", "streamEncode", "streamDigest"], "SOAP needs the network", null);
    it.put(&soap, "wireDump", Value::Bool(false));
    it.set_global("SOAP", soap);

    let net = new_obj("Net", Kind::Plain);
    let http = new_obj("HTTP", Kind::Plain);
    stub(it, &http, &["request"], "Net.HTTP needs the network", undef);
    it.put(&net, "HTTP", http);
    let nsoap = new_obj("SOAP", Kind::Plain);
    stub(it, &nsoap, &["connect", "request", "response"], "Net.SOAP needs the network", null);
    it.put(&net, "SOAP", nsoap);
    let disc = new_obj("Discovery", Kind::Plain);
    stub(it, &disc, &["queryServices", "resolveService"], "Net.Discovery needs the network", null);
    it.put(&net, "Discovery", disc);
    it.put(&net, "streamFromString", native(|_, _, a| Ok(read_stream(arg(&a, 0).to_str().into_bytes()))));
    it.set_global("Net", net);

    let adbc = new_obj("ADBC", Kind::Plain);
    stub(it, &adbc, &["getDataSourceList", "newConnection"], "databases are not available", null);
    it.set_global("ADBC", adbc);

    let search = new_obj("search", Kind::Plain);
    stub(it, &search, &["query", "addIndex", "removeIndex", "getIndexForPath"], "search needs a viewer", undef);
    it.put(&search, "available", Value::Bool(false));
    it.put(&search, "indexes", new_array(vec![]));
    it.set_global("search", search);

    let spell = new_obj("spell", Kind::Plain);
    stub(it, &spell, &["check", "checkText", "checkWord", "customDictionaryOpen", "customDictionaryClose", "userWords"], "spelling needs a viewer", null);
    it.put(&spell, "available", Value::Bool(false));
    it.set_global("spell", spell);

    let security = new_obj("security", Kind::Plain);
    stub(it, &security, &["getHandler", "chooseRecipientsDialog", "exportToFile", "importFromFile", "getSecurityPolicies"], "security handlers are not available", null);
    it.put(&security, "handlers", new_array(vec![]));
    it.set_global("security", security);

    let collab = new_obj("Collab", Kind::Plain);
    stub(it, &collab, &["addStateModel", "removeStateModel", "documentToStream", "registerReview"], "collaboration needs a viewer", undef);
    it.set_global("Collab", collab);

    let tts = new_obj("tts", Kind::Plain);
    stub(it, &tts, &["qSilence", "qSound", "qText", "reset", "talk", "stop", "pause", "resume", "getNthTTSEngineName", "getNthTTSEngineType"], "speech needs a viewer", undef);
    it.put(&tts, "available", Value::Bool(false));
    it.set_global("tts", tts);

    let identity = new_obj("identity", Kind::Plain);
    for k in ["name", "loginName", "corporation", "email"] {
        it.put(&identity, k, Value::str(""));
    }
    it.set_global("identity", identity);

    // Persistent globals: kept for the run.
    let global = new_obj("global", Kind::Plain);
    it.put(&global, "setPersistent", native(|_, _, _| Ok(Value::Undef)));
    it.put(&global, "subscribe", native(|_, _, _| Ok(Value::Undef)));
    it.set_global("global", global);

    let app = it.global_get("app");
    if matches!(app, Value::Obj(_)) {
        let media = new_obj("AppMedia", Kind::Plain);
        stub(it, &media, &["createPlayer", "openPlayer", "getPlayers", "getAltTextData", "getAltTextSettings", "getAnnotStockEvents", "getAnnotTraceEvents", "getPlayerStockEvents", "getPlayerTraceEvents", "getRenditionSettings", "getURLData", "getURLSettings", "getWindowBorderSize", "removeStateModel", "startPlayer", "stopPlayer", "alert", "computeFloatWinRect", "constrainRectToScreen", "createPlayerAsync"], "media playback needs a viewer", null);
        it.put(&media, "canPlayOrAlert", native(|_, _, _| Ok(Value::Bool(false))));
        it.put(&media, "version", Value::Num(7.0));
        it.put(&app, "media", media);
        stub(it, &app, &["popUpMenu", "popUpMenuEx", "browseForDoc", "newDoc", "newFDF", "openFDF", "mailMsg", "mailGetAddrs", "execDialog", "printColorProfiles", "addMenuItem", "addSubMenu", "addToolButton", "removeToolButton", "hideMenuItem", "hideToolbarButton", "listMenuItems", "listToolbarButtons", "goBack", "goForward", "loadPolicyFile", "getPath", "setPath", "playSound", "hideMenuItem"], "it needs a viewer", null);
        it.put(&app, "trustedFunction", native(|_, _, a| Ok(arg(&a, 0))));
        it.put(&app, "beginPriv", native(|_, _, _| Ok(Value::Undef)));
        it.put(&app, "endPriv", native(|_, _, _| Ok(Value::Undef)));
        it.put(&app, "isValidSaveLocation", native(|_, _, _| Ok(Value::Bool(false))));
        let therm = new_obj("Thermometer", Kind::Plain);
        for k in ["begin", "end"] {
            it.put(&therm, k, native(|_, _, _| Ok(Value::Undef)));
        }
        it.put(&therm, "cancelled", Value::Bool(false));
        it.put(&therm, "duration", Value::Num(100.0));
        it.put(&therm, "value", Value::Num(0.0));
        it.put(&therm, "text", Value::str(""));
        it.put(&app, "thermometer", therm);
        let fs = new_obj("FullScreen", Kind::Plain);
        it.put(&fs, "isFullScreen", Value::Bool(false));
        it.put(&app, "fs", fs);
        it.put(&app, "fullscreen", Value::Bool(false));
        it.put(&app, "toolbar", Value::Bool(false));
        it.put(&app, "toolbarHorizontal", Value::Bool(false));
        it.put(&app, "toolbarVertical", Value::Bool(false));
        it.put(&app, "printerNames", new_array(vec![]));
        it.put(&app, "plugIns", new_array(vec![]));
        it.put(&app, "numPlugIns", Value::Num(0.0));
        it.put(&app, "fromPDFConverters", new_array(vec![]));
        it.put(&app, "constants", new_obj("Object", Kind::Plain));
        it.put(&app, "runtimeHighlight", Value::Bool(false));
        it.put(&app, "focusRect", Value::Bool(false));
        it.put(&app, "calculate", Value::Bool(true));
    }

    let util = it.global_get("util");
    if matches!(util, Value::Obj(_)) {
        it.put(&util, "stringFromStream", native(|it, _, a| {
            let b = stream_bytes(it, &arg(&a, 0)).unwrap_or_default();
            let cs = match arg(&a, 1) {
                Value::Undef => "utf-8".to_string(),
                v => v.to_str(),
            };
            Ok(Value::str(&decode_charset(&b, &cs)))
        }));
        it.put(&util, "streamFromString", native(|_, _, a| {
            let cs = match arg(&a, 1) {
                Value::Undef => "utf-8".to_string(),
                v => v.to_str(),
            };
            Ok(read_stream(encode_charset(&arg(&a, 0).to_str(), &cs)))
        }));
        it.put(&util, "crackURL", native(|it, _, a| crack_url(it, &arg(&a, 0).to_str())));
        it.put(&util, "readFileIntoStream", native(|it, _, _| {
            log(it, "util.readFileIntoStream ignored: it needs access to other files");
            Ok(Value::Undef)
        }));
        it.put(&util, "iconStreamFromIcon", native(|_, _, _| Ok(Value::Null)));
        it.put(&util, "xmlToSpans", native(|it, _, a| {
            // The text of the XML, as one span.
            let xml = arg(&a, 0).to_str();
            let mut text = String::new();
            let mut in_tag = false;
            for c in xml.chars() {
                match c {
                    '<' => in_tag = true,
                    '>' => in_tag = false,
                    c if !in_tag => text.push(c),
                    _ => {}
                }
            }
            let span = new_obj("Object", Kind::Plain);
            it.put(&span, "text", Value::str(&text));
            Ok(new_array(vec![span]))
        }));
        it.put(&util, "spansToXML", native(|it, _, a| {
            let mut body = String::new();
            for s in value_items(&arg(&a, 0)) {
                let t = it.get(&s, "text").to_str().replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;");
                body.push_str(&format!("<span>{t}</span>"));
            }
            Ok(Value::str(&format!("<?xml version=\"1.0\"?><body xmlns=\"http://www.w3.org/1999/xhtml\" xmlns:xfa=\"http://www.xfa.org/schema/xfa-data/1.0/\"><p>{body}</p></body>")))
        }));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pdf::javascript::{DocFacts, FormScripts};

    /// A small PDF: numbered object bodies (1-based), catalog = 1.
    fn build(objs: &[&str]) -> Vec<u8> {
        let mut out = b"%PDF-1.7\n".to_vec();
        let mut offs = Vec::new();
        for (i, o) in objs.iter().enumerate() {
            offs.push(out.len());
            out.extend_from_slice(format!("{} 0 obj\n{o}\nendobj\n", i + 1).as_bytes());
        }
        let x = out.len();
        out.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objs.len() + 1).as_bytes());
        for o in offs {
            out.extend_from_slice(format!("{o:010} 00000 n \n").as_bytes());
        }
        out.extend_from_slice(format!("trailer\n<< /Size {} /Root 1 0 R /Info 16 0 R >>\nstartxref\n{x}\n%%EOF\n", objs.len() + 1).as_bytes());
        out
    }

    fn stream(dict: &str, data: &str) -> String {
        format!("<< {dict} /Length {} >>\nstream\n{data}\nendstream", data.len())
    }

    fn sample() -> Document {
        let c1 = stream("", "BT /F1 12 Tf 20 250 Td (Hello, world.) Tj 0 -20 Td (Second line) Tj ET /OC /L1 BDC 0 0 1 rg 10 10 50 50 re f EMC");
        let c2 = stream("", "BT /F1 12 Tf 20 250 Td (Page two) Tj ET");
        let ap = stream("/Type /XObject /Subtype /Form /BBox [100 100 150 150]", "1 0 0 RG 100 100 50 50 re S");
        let xmp = stream("/Type /Metadata /Subtype /XML", "<x:xmpmeta xmlns:x=\"adobe:ns:meta/\"></x:xmpmeta>");
        let file = stream("/Type /EmbeddedFile /Params << /Size 10 >>", "hello file");
        let tpl_c = stream("", "0 1 0 rg 0 0 30 30 re f");
        let objs: Vec<String> = vec![
            // 1 catalog
            "<< /Type /Catalog /Pages 2 0 R /Outlines 9 0 R /OCProperties << /OCGs [8 0 R] /D << /BaseState /ON /OFF [] /Order [8 0 R] >> >> /Names << /EmbeddedFiles << /Names [(notes.txt) 13 0 R] >> /Templates << /Names [(tpl) 17 0 R] >> >> /Metadata 14 0 R /PageLabels << /Nums [0 << /S /r >> 1 << /S /D /P (p) >>] >> >>".into(),
            // 2 pages
            "<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 /MediaBox [0 0 300 300] /Resources << /Font << /F1 7 0 R >> /Properties << /L1 8 0 R >> >> >>".into(),
            // 3, 4 pages
            "<< /Type /Page /Parent 2 0 R /Contents 5 0 R /Annots [6 0 R 15 0 R] >>".into(),
            "<< /Type /Page /Parent 2 0 R /Contents 18 0 R >>".into(),
            c1,
            // 6 square with an appearance
            "<< /Type /Annot /Subtype /Square /Rect [100 100 150 150] /C [1 0 0] /NM (sq1) /T (Ann) /Contents (box) /F 4 /AP << /N 19 0 R >> >>".into(),
            "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>".into(),
            "<< /Type /OCG /Name (Layer A) >>".into(),
            // 9 outlines: 10 (child 12), 11
            "<< /Type /Outlines /First 10 0 R /Last 11 0 R /Count 3 >>".into(),
            "<< /Title (One) /Parent 9 0 R /Next 11 0 R /First 12 0 R /Last 12 0 R /Count 1 /A << /S /JavaScript /JS (console.println\\(\"bookmark ran\"\\)) >> >>".into(),
            "<< /Title (Two) /Parent 9 0 R /Prev 10 0 R >>".into(),
            "<< /Title (One.1) /Parent 10 0 R >>".into(),
            "<< /Type /Filespec /F (notes.txt) /UF (notes.txt) /EF << /F 20 0 R >> /Desc (Notes) >>".into(),
            xmp,
            "<< /Type /Annot /Subtype /Link /Rect [20 240 120 265] /Border [0 0 0] /A << /S /URI /URI (http://example.com/) >> >>".into(),
            "<< /Title (Acrobat test) /Author (Someone) /CreationDate (D:20260101120000Z) >>".into(),
            // 17 template page (not in the tree)
            "<< /Type /Page /MediaBox [0 0 300 300] /Contents 21 0 R /Resources << >> >>".into(),
            c2,
            ap,
            file,
            tpl_c,
        ];
        let refs: Vec<&str> = objs.iter().map(|s| s.as_str()).collect();
        Document::from_bytes(build(&refs)).unwrap()
    }

    fn run(doc: &Document, code: &str) -> (FormScripts, String) {
        let mut rt = FormScripts::new(DocFacts::of(doc), HashMap::new());
        rt.run(code).unwrap_or_else(|e| panic!("script failed: {e}"));
        let out = rt.interp.output.join("\n");
        (rt, out)
    }

    fn save(doc: &Document, rt: &FormScripts) -> Document {
        let m = rt.model.clone().unwrap();
        assert!(m.changed());
        let mut changes = HashMap::new();
        let mut next = super::super::writer::next_object_number(doc);
        let info = m.apply(&mut changes, &mut next);
        let list: Vec<_> = changes.into_iter().collect();
        let bytes = super::super::writer::save_changes_info(doc, list, info, super::super::writer::SaveMode::Incremental).unwrap();
        Document::from_bytes(bytes).unwrap()
    }

    #[test]
    fn reading_the_document() {
        let doc = sample();
        let (_, out) = run(&doc, r#"
            var o = [];
            o.push(this.numPages, this.getPageNumWords(0), this.getPageNthWord(0, 0), this.getPageNthWord(0, 1));
            var q = this.getPageNthWordQuads(0, 0)[0];
            o.push(q.length, q[0] > 19 && q[0] < 21, q[1] > 255);
            var a = this.getAnnots(0);
            o.push(a.length, a[0].type, a[0].name, a[0].author, a[0].contents, a[0].rect.join(' '), a[0].strokeColor.join(' '));
            o.push(this.getLinks(0, [0, 0, 300, 300]).length, this.getAnnot(0, 'sq1').contents);
            var g = this.getOCGs();
            o.push(g.length, g[0].name, g[0].initState, this.getOCGs(0).length, this.getOCGs(1).length, this.getOCGOrder()[0].name);
            var b = this.bookmarkRoot.children;
            o.push(b.length, b[0].name, b[0].children[0].name, b[0].children[0].parent.name, b[1].children);
            b[0].execute();
            o.push(this.dataObjects.length, this.dataObjects[0].name, this.dataObjects[0].description, util.stringFromStream(this.getDataObjectContents('notes.txt')));
            o.push(this.getPageLabel(0), this.getPageLabel(1), this.getPageBox('Media', 1).join(' '), this.getPageRotation(0));
            o.push(this.info.Title, this.author, this.creationDate.getUTCFullYear(), this.metadata.indexOf('xmpmeta') > 0);
            o.push(this.templates.length, this.templates[0].name, this.templates[0].hidden);
            o.push(util.crackURL('https://u:p@host.example:8443/a/b?x=1#f').nPort, util.crackURL('http://h/').cPath);
            SOAP.request({cURL: 'http://x/'});
            console.println(o.join('|'));
        "#);
        let line = out.lines().find(|l| l.contains('|')).unwrap();
        assert_eq!(
            line,
            "2|4|Hello|world|8|true|true|1|Square|sq1|Ann|box|100 100 150 150|RGB 1 0 0|1|box|1|Layer A|true|1|1|Layer A|2|One|One.1|One||1|notes.txt|Notes|hello file|i|p1|0 300 300 0|0|Acrobat test|Someone|2026|true|1|tpl|true|8443|/"
        );
        assert!(out.contains("bookmark ran"));
        assert!(out.contains("SOAP"));
    }

    #[test]
    fn writing_changes() {
        let doc = sample();
        let (rt, _) = run(&doc, r#"
            var a = this.getAnnots(0)[0];
            a.strokeColor = color.blue;
            a.contents = 'changed';
            var n = this.addAnnot({type: 'Square', page: 1, rect: [10, 10, 100, 100], strokeColor: color.red, fillColor: color.green, contents: 'new', author: 'Bot'});
            this.addAnnot({type: 'Highlight', page: 0, quads: [20, 262, 90, 262, 20, 248, 90, 248]});
            this.addAnnot({type: 'FreeText', page: 1, rect: [10, 150, 200, 200], contents: 'Some text that wraps around', textSize: 12});
            this.removeLinks(0, [0, 0, 300, 300]);
            this.addLink(1, [0, 0, 50, 50]).setAction('app.alert(1)');
            this.getOCGs()[0].initState = false;
            this.bookmarkRoot.createChild('Added', 'app.alert(2)', 2);
            this.bookmarkRoot.children[1].remove();
            this.createDataObject('new.txt', 'created');
            this.setPageLabels(1, ['A', 'P-', 3]);
            this.setPageRotations(0, 0, 90);
            this.setPageBoxes('Crop', 1, 1, [10, 290, 290, 10]);
            this.info.Title = 'Changed';
            this.author = 'Me';
            this.info.Custom = 'x';
            this.metadata = '<x:xmpmeta xmlns:x="adobe:ns:meta/"><new/></x:xmpmeta>';
            this.newPage(2, 200, 100);
            this.spawnPageFromTemplate('tpl', 2, false, false);
            this.movePage(3, -1);
            this.addWatermarkFromText({cText: 'DRAFT', nStart: 1, nOpacity: 0.3, nRotation: 45});
        "#);
        let d2 = save(&doc, &rt);
        assert_eq!(d2.page_count(), 4);
        // The spawned template page moved to the front.
        let p0 = d2.page(0).unwrap();
        assert!(String::from_utf8_lossy(&p0.contents()).contains("0 1 0 rg"));
        let p1 = d2.page(1).unwrap();
        assert_eq!(p1.rotation(), 90);
        let annots = p1.annotations();
        let types: Vec<String> = annots.iter().map(|a| String::from_utf8_lossy(a.get_name(b"Subtype").unwrap()).to_string()).collect();
        assert_eq!(types, vec!["Square", "Highlight"]);
        assert!(annots.iter().all(|a| a.get(b"AP").is_some()));
        assert!(String::from_utf8_lossy(&p1.contents()).contains("DRAFT"));
        let p2 = d2.page(2).unwrap();
        assert_eq!(p2.crop_box(), Rect::new(10.0, 10.0, 290.0, 290.0));
        let t2: Vec<String> = p2.annotations().iter().map(|a| String::from_utf8_lossy(a.get_name(b"Subtype").unwrap()).to_string()).collect();
        assert_eq!(t2, vec!["Square", "FreeText", "Link"]);
        assert_eq!(d2.page(3).unwrap().media_box(), Rect::new(0.0, 0.0, 200.0, 100.0));
        assert_eq!(d2.info_string("Title").as_deref(), Some("Changed"));
        assert_eq!(d2.info_string("Author").as_deref(), Some("Me"));
        // Read the result back through the API.
        let (_, out) = run(&d2, r#"
            var o = [];
            o.push(this.getOCGs()[0].initState, this.bookmarkRoot.children.map(function (b) { return b.name; }).join(','));
            o.push(this.dataObjects.map(function (d) { return d.name; }).join(','), util.stringFromStream(this.getDataObjectContents('new.txt')));
            o.push(this.getPageLabel(1), this.getPageLabel(2), this.metadata.indexOf('<new/>') > 0, this.info.Custom);
            var a = this.getAnnots(1);
            o.push(a[0].contents, a[0].strokeColor.join(' '));
            var s = this.getAnnots(2)[0];
            o.push(s.contents, s.author, s.fillColor.join(' '));
            console.println(o.join('|'));
        "#);
        let line = out.lines().find(|l| l.contains('|')).unwrap();
        assert_eq!(line, "false|One,Added|new.txt,notes.txt|created|P-C|P-D|true|x|changed|RGB 0 0 1|new|Bot|RGB 0 1 0");
        // Pages render with the new annotations.
        for i in 0..d2.page_count() {
            let p = d2.page(i).unwrap();
            crate::render::render_page(&p, &crate::render::RenderOptions::default()).unwrap();
        }
    }

    #[test]
    fn flattening_and_deleting() {
        let doc = sample();
        let (rt, _) = run(&doc, "this.flattenPages(0); this.deletePages(1);");
        let d2 = save(&doc, &rt);
        assert_eq!(d2.page_count(), 1);
        let p = d2.page(0).unwrap();
        // The square went into the content; the link stays.
        let t: Vec<String> = p.annotations().iter().map(|a| String::from_utf8_lossy(a.get_name(b"Subtype").unwrap()).to_string()).collect();
        assert_eq!(t, vec!["Link"]);
        assert!(String::from_utf8_lossy(&p.contents()).contains("FlatAnnot"));
    }
}
