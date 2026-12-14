//! PDF JavaScript: collecting scripts (document-level, open action, page,
//! annotation and field actions) and running form scripts — field
//! calculations in /CO order and format scripts — with the subset of the
//! Acrobat JavaScript API that forms use (`this.getField`, `event`,
//! `app.alert`, `util.printf`, `AFSimple_Calculate`, `AFNumber_Format`, …).

use super::document::Document;
use super::forms;
use super::object::{Dict, Object};
use crate::font::encodings::decode_pdf_text_string;
use crate::js::{native, new_obj, Interp, Kind, Value};
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

#[derive(Debug, Clone)]
pub struct Script {
    /// Where the script lives, e.g. "document: init", "field total: calculate".
    pub location: String,
    pub code: String,
}

fn js_of(doc: &Document, action: &Object) -> Option<String> {
    let a = doc.resolve(action);
    let d = a.as_dict()?;
    if !doc.dict_get(d, b"S").is_name(b"JavaScript") {
        return None;
    }
    match doc.dict_get(d, b"JS") {
        Object::String(s) => Some(decode_pdf_text_string(&s)),
        Object::Stream(s) => doc.decode_stream(&s).ok().map(|b| decode_pdf_text_string(&b)),
        _ => None,
    }
}

fn aa_scripts(doc: &Document, d: &Dict, prefix: &str, out: &mut Vec<Script>) {
    if let Some(code) = d.get(b"A").and_then(|a| js_of(doc, a)) {
        out.push(Script { location: format!("{prefix}: action"), code });
    }
    let aa = doc.dict_get(d, b"AA");
    if let Some(aa) = aa.as_dict() {
        for (k, v) in aa.iter() {
            if let Some(code) = js_of(doc, v) {
                let what = match k.as_bytes() {
                    b"K" => "keystroke",
                    b"F" => "format",
                    b"V" => "validate",
                    b"C" => "calculate",
                    b"O" => "open",
                    b"WC" => "will close",
                    other => return out.push(Script { location: format!("{prefix}: {}", String::from_utf8_lossy(other)), code }),
                };
                out.push(Script { location: format!("{prefix}: {what}"), code });
            }
        }
    }
}

/// All JavaScript in the document.
pub fn scripts(doc: &Document) -> Vec<Script> {
    let mut out = Vec::new();
    let cat = doc.catalog();
    // Document-level scripts (name tree).
    let names = doc.dict_get(&cat, b"Names");
    if let Some(js) = names.as_dict().map(|n| doc.dict_get(n, b"JavaScript")) {
        let mut stack = vec![js];
        let mut guard = 0;
        while let Some(node) = stack.pop() {
            guard += 1;
            if guard > 10_000 {
                break;
            }
            let Some(nd) = node.as_dict() else { continue };
            if let Some(arr) = doc.dict_get(nd, b"Names").as_array() {
                for pair in arr.chunks(2) {
                    if pair.len() == 2 {
                        if let Some(code) = js_of(doc, &pair[1]) {
                            let name = doc.resolve(&pair[0]).as_string().map(decode_pdf_text_string).unwrap_or_default();
                            out.push(Script { location: format!("document: {name}"), code });
                        }
                    }
                }
            }
            if let Some(kids) = doc.dict_get(nd, b"Kids").as_array() {
                for k in kids.iter() {
                    stack.push(doc.resolve(k));
                }
            }
        }
    }
    if let Some(code) = cat.get(b"OpenAction").and_then(|a| js_of(doc, a)) {
        out.push(Script { location: "document: open action".into(), code });
    }
    aa_scripts(doc, &cat, "document", &mut out);
    for i in 0..doc.page_count() {
        let Ok(p) = doc.page(i) else { continue };
        aa_scripts(doc, p.dict(), &format!("page {}", i + 1), &mut out);
        for a in p.annotations() {
            if a.get_name(b"Subtype") == Some(b"Widget") && (a.contains(b"T") || a.contains(b"Parent")) {
                continue; // reported with the field
            }
            aa_scripts(doc, &a, &format!("page {} annotation", i + 1), &mut out);
        }
    }
    for f in forms::fields(doc) {
        if let Some(id) = f.id {
            let o = doc.get(id);
            if let Some(d) = o.as_dict() {
                aa_scripts(doc, d, &format!("field {}", f.name), &mut out);
            }
        }
        for w in &f.widgets {
            if Some(*w) != f.id {
                let o = doc.get(*w);
                if let Some(d) = o.as_dict() {
                    aa_scripts(doc, d, &format!("field {} widget", f.name), &mut out);
                }
            }
        }
    }
    out
}

/// Acrobat helper functions, written in JavaScript.
const PRELUDE: &str = r#"
function AFMakeNumber(s) {
    if (typeof s == "number") return s;
    if (s === null || s === undefined) return null;
    s = String(s).trim().replace(",", ".");
    if (s == "") return null;
    var n = parseFloat(s);
    return isNaN(n) ? null : n;
}
function AFSimple_Calculate(op, list) {
    if (typeof list == "string") list = list.split(",");
    var r = op == "PRD" ? 1 : 0, n = 0, first = true;
    for (var i = 0; i < list.length; i++) {
        var f = __doc.getField(String(list[i]).trim());
        if (!f) continue;
        var v = AFMakeNumber(f.value);
        if (v === null) v = 0;
        n++;
        if (op == "SUM" || op == "AVG") r += v;
        else if (op == "PRD") r *= v;
        else if (op == "MIN") r = first ? v : Math.min(r, v);
        else if (op == "MAX") r = first ? v : Math.max(r, v);
        first = false;
    }
    if (op == "AVG") r = n ? r / n : 0;
    event.value = r;
}
function __group(s, sep) {
    var out = "";
    while (s.length > 3) { out = sep + s.substring(s.length - 3) + out; s = s.substring(0, s.length - 3); }
    return s + out;
}
function AFNumber_Format(nDec, sepStyle, negStyle, currStyle, strCurrency, bPrepend) {
    var v = AFMakeNumber(event.value);
    if (v === null) { event.value = ""; return; }
    var neg = v < 0;
    var s = Math.abs(v).toFixed(nDec);
    var ip = s, fp = "";
    var dot = s.indexOf(".");
    if (dot >= 0) { ip = s.substring(0, dot); fp = s.substring(dot + 1); }
    var gsep = (sepStyle == 0) ? "," : (sepStyle == 2 ? "." : "");
    var dsep = (sepStyle == 2 || sepStyle == 3) ? "," : ".";
    ip = gsep ? __group(ip, gsep) : ip;
    s = fp.length ? ip + dsep + fp : ip;
    if (strCurrency) s = bPrepend ? strCurrency + s : s + strCurrency;
    if (neg) s = (negStyle == 2 || negStyle == 3) ? "(" + s + ")" : "-" + s;
    event.value = s;
}
function AFNumber_Keystroke() { event.rc = true; }
function AFPercent_Format(nDec, sepStyle) {
    var v = AFMakeNumber(event.value);
    if (v === null) { event.value = ""; return; }
    event.value = (v * 100).toFixed(nDec) + "%";
}
function AFPercent_Keystroke() { event.rc = true; }
function AFDate_FormatEx() {}
function AFDate_KeystrokeEx() { event.rc = true; }
function AFDate_Format() {}
function AFDate_Keystroke() { event.rc = true; }
function AFTime_Format() {}
function AFSpecial_Format() {}
function AFSpecial_Keystroke() { event.rc = true; }
function AFRange_Validate(bGreater, nGreater, bLess, nLess) {
    var v = AFMakeNumber(event.value);
    if (v === null) return;
    if ((bGreater && v < nGreater) || (bLess && v > nLess)) { event.rc = false; app.alert("value out of range"); }
}
"#;

/// Runs form scripts against a set of field values.
pub struct FormScripts {
    pub interp: Interp,
    values: Rc<RefCell<HashMap<String, String>>>,
    doc_obj: Value,
    event: Value,
}

fn field_value_js(s: &str) -> Value {
    let t = s.trim();
    if !t.is_empty() {
        if let Ok(n) = t.parse::<f64>() {
            return Value::Num(n);
        }
    }
    Value::str(s)
}

impl FormScripts {
    pub fn new(values: HashMap<String, String>) -> FormScripts {
        let values = Rc::new(RefCell::new(values));
        let mut interp = Interp::new();
        let vals = values.clone();
        let doc_obj = new_obj("Doc", Kind::Plain);
        let field_ctor = move |name: String| -> Value {
            let (g, s) = (vals.clone(), vals.clone());
            let n1 = name.clone();
            let n2 = name;
            new_obj(
                "Field",
                Kind::Host(
                    Rc::new(move |k: &str| match k {
                        "value" => Some(g.borrow().get(&n1).map(|v| field_value_js(v)).unwrap_or(Value::str(""))),
                        "valueAsString" => Some(Value::str(g.borrow().get(&n1).map(|s| s.as_str()).unwrap_or(""))),
                        "name" => Some(Value::str(&n1)),
                        _ => None,
                    }),
                    Rc::new(move |k: &str, v: Value| {
                        if k == "value" {
                            s.borrow_mut().insert(n2.clone(), v.to_str());
                            true
                        } else {
                            false
                        }
                    }),
                ),
            )
        };
        let fc = Rc::new(field_ctor);
        let vals2 = values.clone();
        let fc2 = fc.clone();
        interp.put(
            &doc_obj,
            "getField",
            native(move |_, _, a| {
                let n = a.first().map(|v| v.to_str()).unwrap_or_default();
                Ok(if vals2.borrow().contains_key(&n) { fc2(n) } else { Value::Null })
            }),
        );
        let vals3 = values.clone();
        interp.put(&doc_obj, "numFields", Value::Num(vals3.borrow().len() as f64));
        let app = new_obj("App", Kind::Plain);
        interp.put(
            &app,
            "alert",
            native(|it, _, a| {
                let msg = match a.first() {
                    Some(Value::Obj(o)) => {
                        let m = it.get(&Value::Obj(o.clone()), "cMsg");
                        m.to_str()
                    }
                    Some(v) => v.to_str(),
                    None => String::new(),
                };
                it.output.push(format!("alert: {msg}"));
                Ok(Value::Num(1.0))
            }),
        );
        interp.put(&app, "beep", native(|_, _, _| Ok(Value::Undef)));
        interp.put(&app, "viewerVersion", Value::Num(11.0));
        interp.put(&app, "viewerType", Value::str("Reader"));
        let util = new_obj("Util", Kind::Plain);
        interp.put(&util, "printf", native(|_, _, a| Ok(Value::str(&printf(a.first().map(|v| v.to_str()).unwrap_or_default().as_str(), &a[1.min(a.len())..])))));
        let event = new_obj("Event", Kind::Plain);
        interp.set_global("app", app);
        interp.set_global("util", util);
        interp.set_global("event", event.clone());
        interp.set_global("__doc", doc_obj.clone());
        let _ = interp.eval(PRELUDE, Value::Undef);
        FormScripts { interp, values, doc_obj, event }
    }

    pub fn values(&self) -> HashMap<String, String> {
        self.values.borrow().clone()
    }

    /// Runs a script as `this` = document; returns Err(message) on failure.
    pub fn run(&mut self, code: &str) -> Result<(), String> {
        let d = self.doc_obj.clone();
        self.interp.eval(code, d).map(|_| ())
    }

    /// Runs a field event script with `event.value` = `value`; returns the
    /// resulting event value (None if event.rc was set to false).
    pub fn run_event(&mut self, code: &str, field: &str, value: &str) -> Result<Option<String>, String> {
        let ev = self.event.clone();
        self.interp.put(&ev, "value", field_value_js(value));
        self.interp.put(&ev, "rc", Value::Bool(true));
        self.interp.put(&ev, "willCommit", Value::Bool(true));
        self.interp.put(&ev, "targetName", Value::str(field));
        let target = self.interp.eval(&format!("__doc.getField({:?})", field), Value::Undef).unwrap_or(Value::Null);
        self.interp.put(&ev, "target", target);
        self.run(code)?;
        let rc = self.interp.get(&ev, "rc").truthy();
        Ok(if rc { Some(self.interp.get(&ev, "value").to_str()) } else { None })
    }
}

/// Minimal util.printf: %d, %s, %f, %.Nf, %x and %%.
fn printf(fmt: &str, args: &[Value]) -> String {
    let mut out = String::new();
    let mut it = fmt.chars().peekable();
    let mut ai = 0;
    while let Some(c) = it.next() {
        if c != '%' {
            out.push(c);
            continue;
        }
        let mut spec = String::new();
        while let Some(&n) = it.peek() {
            spec.push(n);
            it.next();
            if n.is_ascii_alphabetic() || n == '%' {
                break;
            }
        }
        let arg = args.get(ai).cloned().unwrap_or(Value::Undef);
        let conv = spec.chars().last().unwrap_or('s');
        let prec = spec.split('.').nth(1).and_then(|p| p.trim_end_matches(|c: char| c.is_ascii_alphabetic()).parse::<usize>().ok());
        match conv {
            '%' => out.push('%'),
            'd' => {
                out.push_str(&format!("{}", arg.to_num().trunc() as i64));
                ai += 1;
            }
            'f' => {
                out.push_str(&format!("{:.*}", prec.unwrap_or(6), arg.to_num()));
                ai += 1;
            }
            'x' => {
                out.push_str(&format!("{:x}", arg.to_num() as i64));
                ai += 1;
            }
            _ => {
                out.push_str(&arg.to_str());
                ai += 1;
            }
        }
    }
    out
}

/// Recomputes calculated fields (in /CO order) for the given values and
/// returns (new values, formatted display text per field, messages).
pub fn calculate(doc: &Document, values: HashMap<String, String>) -> (HashMap<String, String>, HashMap<String, String>, Vec<String>) {
    let fields = forms::fields(doc);
    let mut rt = FormScripts::new(values);
    let mut log = Vec::new();
    let cat = doc.catalog();
    let co: Vec<_> = doc
        .dict_get(&cat, b"AcroForm")
        .as_dict()
        .and_then(|af| doc.dict_get(af, b"CO").as_array().map(|a| a.iter().filter_map(|x| x.as_ref()).collect()))
        .unwrap_or_default();
    let script_of = |f: &forms::Field, key: &[u8]| -> Option<String> {
        let mut objs = vec![];
        if let Some(id) = f.id {
            objs.push(id);
        }
        objs.extend(f.widgets.iter().copied());
        objs.into_iter().find_map(|r| {
            let o = doc.get(r);
            let d = o.as_dict()?;
            let aa = doc.dict_get(d, b"AA");
            js_of(doc, aa.as_dict()?.get(key)?)
        })
    };
    // Document-level scripts may define helper functions.
    for s in scripts(doc).iter().filter(|s| s.location.starts_with("document: ") && s.location != "document: open action") {
        if let Err(e) = rt.run(&s.code) {
            log.push(format!("{}: {e}", s.location));
        }
    }
    for r in co {
        let Some(f) = fields.iter().find(|f| f.id == Some(r)) else { continue };
        let Some(code) = script_of(f, b"C") else { continue };
        let cur = rt.values().get(&f.name).cloned().unwrap_or_default();
        match rt.run_event(&code, &f.name, &cur) {
            Ok(Some(v)) => {
                rt.values.borrow_mut().insert(f.name.clone(), v);
            }
            Ok(None) => {}
            Err(e) => log.push(format!("field {} calculate: {e}", f.name)),
        }
    }
    let values = rt.values();
    let mut display = HashMap::new();
    for f in &fields {
        if let Some(code) = script_of(f, b"F") {
            let v = values.get(&f.name).cloned().unwrap_or_default();
            match rt.run_event(&code, &f.name, &v) {
                Ok(Some(t)) => {
                    display.insert(f.name.clone(), t);
                }
                Ok(None) => {}
                Err(e) => log.push(format!("field {} format: {e}", f.name)),
            }
        }
    }
    log.extend(rt.interp.output.drain(..));
    (values, display, log)
}

/// Runs document-level and open-action scripts; returns their output.
pub fn run_document_scripts(doc: &Document) -> Vec<String> {
    let values: HashMap<String, String> = forms::fields(doc).into_iter().map(|f| (f.name, f.value)).collect();
    let mut rt = FormScripts::new(values);
    let mut log = Vec::new();
    for s in scripts(doc).iter().filter(|s| s.location.starts_with("document: ")) {
        if let Err(e) = rt.run(&s.code) {
            log.push(format!("{}: {e}", s.location));
        }
    }
    log.extend(rt.interp.output.drain(..));
    log
}
