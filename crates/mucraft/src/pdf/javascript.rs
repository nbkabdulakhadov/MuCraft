//! PDF JavaScript: collecting scripts (document-level, open action, page,
//! annotation and field actions) and running form scripts — keystroke and
//! validation scripts for typed values, field calculations in /CO order
//! and format scripts — with the Acrobat JavaScript API that forms use:
//! `Doc` (getField, numFields, info, resetForm, …), `Field` (value, type,
//! items, check boxes, getArray, …), `event`, `app`, `util` (printf,
//! printd, scand, printx), `color`, and the AF* format/keystroke/validate
//! functions for numbers, percentages, dates, times and special formats.

use super::acrobat;
use super::document::Document;
use super::forms;
use super::object::{Dict, Object};
use crate::font::encodings::decode_pdf_text_string;
use crate::js::{date, native, new_obj, Interp, Kind, Value};
use crate::util::deep::apart;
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
    s = String(s).replace(/^\s+|\s+$/g, "");
    if (s == "") return null;
    var neg = /^\(.*\)$/.test(s);
    if (neg) s = s.substring(1, s.length - 1);
    s = s.replace(/[\s$€£¥%]/g, "");
    // "1.234,5" and "12,5" use a decimal comma; otherwise commas group.
    if (/^[-+]?\d{1,3}(\.\d{3})+,\d+$/.test(s) || /^[-+]?\d*,\d+$/.test(s)) s = s.replace(/\./g, "").replace(",", ".");
    else s = s.replace(/,/g, "");
    if (!/^[-+]?(\d+\.?\d*|\.\d+)([eE][-+]?\d+)?$/.test(s)) return null;
    var n = parseFloat(s);
    return neg ? -n : n;
}
function AFExtractNums(s) {
    var m = String(s).match(/\d+/g);
    return m ? m : null;
}
function AFMakeArrayFromList(s) {
    return typeof s == "string" ? s.split(/\s*,\s*/) : s;
}
function AFSimple(op, a, b) {
    a = Number(a); b = Number(b);
    if (op == "AVG") return (a + b) / 2;
    if (op == "SUM") return a + b;
    if (op == "PRD") return a * b;
    if (op == "MIN") return Math.min(a, b);
    if (op == "MAX") return Math.max(a, b);
    throw new Error("AFSimple: unknown function " + op);
}
function AFSimple_Calculate(op, list) {
    list = AFMakeArrayFromList(list);
    var r = op == "PRD" ? 1 : 0, n = 0, first = true;
    for (var i = 0; i < list.length; i++) {
        var f = __doc.getField(String(list[i]).replace(/^\s+|\s+$/g, ""));
        if (!f) continue;
        var vals = f.getArray().length ? f.getArray() : [f];
        for (var j = 0; j < vals.length; j++) {
            var v = AFMakeNumber(vals[j].value);
            if (v === null) v = 0;
            n++;
            if (op == "SUM" || op == "AVG") r += v;
            else if (op == "PRD") r *= v;
            else if (op == "MIN") r = first ? v : Math.min(r, v);
            else if (op == "MAX") r = first ? v : Math.max(r, v);
            first = false;
        }
    }
    if (op == "AVG") r = n ? r / n : 0;
    event.value = r;
}
function AFMergeChange(e) {
    var v = String(e.value);
    if (e.willCommit) return v;
    var start = e.selStart >= 0 ? e.selStart : v.length, end = e.selEnd >= 0 ? e.selEnd : v.length;
    return v.substring(0, start) + e.change + v.substring(end);
}
function __group(s, sep) {
    var out = "";
    while (s.length > 3) { out = sep + s.substring(s.length - 3) + out; s = s.substring(0, s.length - 3); }
    return s + out;
}
function __number(v, nDec, sepStyle, negStyle, strCurrency, bPrepend) {
    var neg = v < 0;
    var s = Math.abs(v).toFixed(nDec);
    var ip = s, fp = "";
    var dot = s.indexOf(".");
    if (dot >= 0) { ip = s.substring(0, dot); fp = s.substring(dot + 1); }
    var gsep = (sepStyle == 0) ? "," : (sepStyle == 2 ? "." : (sepStyle == 4 ? "'" : ""));
    var dsep = (sepStyle == 2 || sepStyle == 3) ? "," : ".";
    ip = gsep ? __group(ip, gsep) : ip;
    s = fp.length ? ip + dsep + fp : ip;
    if (strCurrency) s = bPrepend ? strCurrency + s : s + strCurrency;
    if (neg) s = (negStyle == 2 || negStyle == 3) ? "(" + s + ")" : "-" + s;
    return s;
}
function AFNumber_Format(nDec, sepStyle, negStyle, currStyle, strCurrency, bPrepend) {
    var v = AFMakeNumber(event.value);
    if (v === null) { event.value = ""; return; }
    event.value = __number(v, nDec, sepStyle, negStyle, strCurrency, bPrepend);
    if (negStyle == 1 || negStyle == 3) {
        if (v < 0 && event.target) event.target.textColor = color.red;
        else if (event.target) event.target.textColor = color.black;
    }
}
function AFNumber_Keystroke(nDec, sepStyle) {
    if (!event.willCommit) {
        event.rc = /^[-+]?[\d\s.,]*$/.test(AFMergeChange(event));
        return;
    }
    var v = String(event.value);
    if (v != "" && AFMakeNumber(v) === null) {
        event.rc = false;
        app.alert("The value entered does not match the format of the field [ " + event.targetName + " ]");
    }
}
function AFPercent_Format(nDec, sepStyle, bPercentPrepend) {
    var v = AFMakeNumber(event.value);
    if (v === null) { event.value = ""; return; }
    var s = __number(v * 100, nDec, sepStyle, 0, "", false);
    event.value = bPercentPrepend ? "%" + s : s + "%";
}
function AFPercent_Keystroke(nDec, sepStyle) { AFNumber_Keystroke(nDec, sepStyle); }
function AFParseDateEx(s, cOrder) { return util.scand(cOrder, s); }
var __dateFormats = ["m/d", "m/d/yy", "mm/dd/yy", "mm/yy", "d-mmm", "d-mmm-yy", "dd-mmm-yy", "yy-mm-dd", "mmm-yy",
    "mmmm-yy", "mmm d, yyyy", "mmmm d, yyyy", "m/d/yy h:MM tt", "m/d/yy HH:MM"];
var __timeFormats = ["HH:MM", "h:MM tt", "HH:MM:ss", "h:MM:ss tt"];
function AFDate_FormatEx(cFormat) {
    if (String(event.value) == "") return;
    var d = util.scand(cFormat, event.value);
    if (d) event.value = util.printd(cFormat, d);
}
function AFDate_Format(n) { AFDate_FormatEx(__dateFormats[n]); }
function AFDate_KeystrokeEx(cFormat) {
    if (!event.willCommit || String(event.value) == "") return;
    if (!util.scand(cFormat, event.value)) {
        event.rc = false;
        app.alert("Invalid date/time: please ensure that the date/time exists. Field [ " + event.targetName + " ] should match format " + cFormat);
    }
}
function AFDate_Keystroke(n) { AFDate_KeystrokeEx(__dateFormats[n]); }
function AFTime_FormatEx(cFormat) { AFDate_FormatEx(cFormat); }
function AFTime_Format(n) { AFDate_FormatEx(__timeFormats[n]); }
function AFTime_KeystrokeEx(cFormat) { AFDate_KeystrokeEx(cFormat); }
function AFTime_Keystroke(n) { AFDate_KeystrokeEx(__timeFormats[n]); }
var __specialMasks = ["99999", "99999-9999", "(999) 999-9999", "999-99-9999"];
function AFSpecial_Format(psf) {
    var v = String(event.value);
    if (v == "") return;
    var digits = v.replace(/\D/g, "");
    var mask = __specialMasks[psf];
    if (psf == 1 && digits.length <= 5) mask = "99999";
    if (psf == 2 && digits.length <= 7) mask = "999-9999";
    event.value = util.printx(mask, digits);
}
function AFSpecial_KeystrokeEx(mask) {
    if (!event.willCommit || String(event.value) == "") return;
    var need = mask.replace(/[^9XA?]/g, "").length;
    var have = String(event.value).replace(/[^0-9A-Za-z]/g, "").length;
    if (have != need) {
        event.rc = false;
        app.alert("The value entered does not match the format of the field [ " + event.targetName + " ]");
    }
}
function AFSpecial_Keystroke(psf) {
    if (!event.willCommit || String(event.value) == "") return;
    var n = String(event.value).replace(/\D/g, "").length;
    var ok = psf == 0 ? n == 5 : psf == 1 ? (n == 5 || n == 9) : psf == 2 ? (n == 7 || n == 10) : n == 9;
    if (!ok) {
        event.rc = false;
        app.alert("The value entered does not match the format of the field [ " + event.targetName + " ]");
    }
}
function AFRange_Validate(bGreater, nGreater, bLess, nLess) {
    var v = AFMakeNumber(event.value);
    if (v === null) return;
    if ((bGreater && v < nGreater) || (bLess && v > nLess)) {
        event.rc = false;
        var msg = "Invalid value: must be";
        if (bGreater) msg += " greater than or equal to " + nGreater;
        if (bGreater && bLess) msg += " and";
        if (bLess) msg += " less than or equal to " + nLess;
        app.alert(msg + ".");
    }
}
"#;

/// Static facts about the document that scripts can query.
#[derive(Clone, Default)]
pub struct DocFacts {
    pub page_count: usize,
    pub file_name: String,
    /// Document information dictionary entries (Title, Author, …).
    pub info: Vec<(String, String)>,
    pub fields: Vec<forms::Field>,
    /// The document itself, for the API outside forms.
    pub doc: Option<Document>,
}

impl DocFacts {
    pub fn of(doc: &Document) -> DocFacts {
        let mut info = Vec::new();
        for k in ["Title", "Author", "Subject", "Keywords", "Creator", "Producer", "CreationDate", "ModDate"] {
            if let Some(v) = doc.info_string(k) {
                info.push((k.to_string(), v));
            }
        }
        DocFacts { page_count: doc.page_count(), file_name: String::new(), info, fields: forms::fields(doc), doc: Some(doc.clone()) }
    }
}

/// Runs form scripts against a set of field values.
pub struct FormScripts {
    pub interp: Interp,
    values: Rc<RefCell<HashMap<String, String>>>,
    doc_obj: Value,
    event: Value,
    /// What scripts did to the document (annotations, pages, …).
    pub model: Option<Rc<acrobat::Model>>,
}

fn field_value_js(s: &str) -> Value {
    let t = s.trim();
    if !t.is_empty() && !t.starts_with('0') || t == "0" || t.starts_with("0.") {
        if let Ok(n) = t.parse::<f64>() {
            if t.chars().all(|c| c.is_ascii_digit() || matches!(c, '.' | '-' | '+' | 'e' | 'E')) {
                return Value::Num(n);
            }
        }
    }
    Value::str(s)
}

fn field_type(f: &forms::Field) -> &'static str {
    match f.kind.as_str() {
        "Tx" => "text",
        "Btn" if f.flags & (1 << 16) != 0 => "button",
        "Btn" if f.flags & (1 << 15) != 0 => "radiobutton",
        "Btn" => "checkbox",
        "Ch" if f.flags & (1 << 17) != 0 => "combobox",
        "Ch" => "listbox",
        "Sig" => "signature",
        _ => "text",
    }
}

fn str_arr(v: &[String]) -> Value {
    new_obj("Array", Kind::Array(v.iter().map(|s| Value::str(s)).collect()))
}

fn color_val(c: &[f64], space: &str) -> Value {
    let mut v = vec![Value::str(space)];
    v.extend(c.iter().map(|&x| Value::Num(x)));
    new_obj("Array", Kind::Array(v))
}

impl FormScripts {
    pub fn new(facts: DocFacts, values: HashMap<String, String>) -> FormScripts {
        let values = Rc::new(RefCell::new(values));
        let facts = Rc::new(facts);
        let mut interp = Interp::new();
        let doc_obj = new_obj("Doc", Kind::Plain);
        let cache: Rc<RefCell<HashMap<String, Value>>> = Rc::new(RefCell::new(HashMap::new()));

        // Field objects (one per name, so properties set by scripts persist).
        let make_field: Rc<dyn Fn(&mut Interp, &str) -> Value> = {
            let (values, facts, cache) = (values.clone(), facts.clone(), cache.clone());
            Rc::new(move |it: &mut Interp, name: &str| -> Value {
                if let Some(f) = cache.borrow().get(name) {
                    return f.clone();
                }
                let meta = facts.fields.iter().find(|f| f.name == name).cloned();
                let (g, s) = (values.clone(), values.clone());
                let (n1, n2) = (name.to_string(), name.to_string());
                let m1 = meta.clone();
                let obj = new_obj(
                    "Field",
                    Kind::Host(
                        Rc::new(move |k: &str| {
                            let cur = || g.borrow().get(&n1).cloned().unwrap_or_default();
                            Some(match k {
                                "value" => field_value_js(&cur()),
                                "valueAsString" => Value::str(&cur()),
                                "name" => Value::str(&n1),
                                "type" => Value::str(m1.as_ref().map(field_type).unwrap_or("text")),
                                "readonly" => Value::Bool(m1.as_ref().map(|f| f.flags & 1 != 0).unwrap_or(false)),
                                "required" => Value::Bool(m1.as_ref().map(|f| f.flags & 2 != 0).unwrap_or(false)),
                                "multiline" => Value::Bool(m1.as_ref().map(|f| f.kind == "Tx" && f.flags & (1 << 12) != 0).unwrap_or(false)),
                                "numItems" => Value::Num(m1.as_ref().map(|f| f.options.len()).unwrap_or(0) as f64),
                                "exportValues" => str_arr(&m1.as_ref().map(|f| f.options.clone()).unwrap_or_default()),
                                "currentValueIndices" => {
                                    let v = cur();
                                    Value::Num(m1.as_ref().and_then(|f| f.options.iter().position(|o| *o == v)).map(|i| i as f64).unwrap_or(-1.0))
                                }
                                _ => return None,
                            })
                        }),
                        Rc::new(move |k: &str, v: Value| match k {
                            "value" => {
                                s.borrow_mut().insert(n2.clone(), v.to_str());
                                true
                            }
                            _ => false,
                        }),
                    ),
                );
                let opts = meta.as_ref().map(|f| f.options.clone()).unwrap_or_default();
                let o1 = opts.clone();
                it.put(&obj, "getItemAt", native(move |_, _, a| Ok(o1.get(a.first().map(|v| v.to_num() as usize).unwrap_or(0)).map(|s| Value::str(s)).unwrap_or(Value::Undef))));
                let (vals, nm) = (values.clone(), name.to_string());
                let o2 = opts.clone();
                it.put(&obj, "isBoxChecked", native(move |_, _, a| {
                    let i = a.first().map(|v| v.to_num() as usize).unwrap_or(0);
                    let cur = vals.borrow().get(&nm).cloned().unwrap_or_default();
                    Ok(Value::Bool(cur != "Off" && !cur.is_empty() && o2.get(i).map(|o| *o == cur).unwrap_or(i == 0)))
                }));
                let (vals, nm) = (values.clone(), name.to_string());
                let o3 = opts.clone();
                it.put(&obj, "checkThisBox", native(move |_, _, a| {
                    let i = a.first().map(|v| v.to_num() as usize).unwrap_or(0);
                    let on = a.get(1).map(|v| v.truthy()).unwrap_or(true);
                    let v = if on { o3.get(i).cloned().unwrap_or_else(|| "Yes".into()) } else { "Off".into() };
                    vals.borrow_mut().insert(nm.clone(), v);
                    Ok(Value::Undef)
                }));
                let (facts2, nm) = (facts.clone(), name.to_string());
                it.put(&obj, "getArray", native(move |it, _, _| {
                    let prefix = format!("{nm}.");
                    let kids: Vec<String> = facts2.fields.iter().filter(|f| f.name.starts_with(&prefix)).map(|f| f.name.clone()).collect();
                    let mut out = Vec::new();
                    for k in kids {
                        let d = it.global_get("__doc");
                        let gf = it.get(&d, "getField");
                        out.push(it.call(&gf, d, vec![Value::str(&k)])?);
                    }
                    Ok(new_obj("Array", Kind::Array(out)))
                }));
                for noop in ["setAction", "setFocus", "setItems", "clearItems", "insertItemAt", "deleteItemAt", "buttonSetCaption", "buttonImportIcon", "signatureSign"] {
                    it.put(&obj, noop, native(|_, _, _| Ok(Value::Undef)));
                }
                it.put(&obj, "buttonGetCaption", native(|_, _, _| Ok(Value::str(""))));
                it.put(&obj, "display", Value::Num(0.0));
                it.put(&obj, "hidden", Value::Bool(false));
                it.put(&obj, "textSize", Value::Num(0.0));
                it.put(&obj, "textColor", color_val(&[0.0], "G"));
                it.put(&obj, "defaultValue", Value::str(""));
                cache.borrow_mut().insert(name.to_string(), obj.clone());
                obj
            })
        };

        let (vals, mf) = (values.clone(), make_field.clone());
        let facts_f = facts.clone();
        interp.put(&doc_obj, "getField", native(move |it, _, a| {
            let n = a.first().map(|v| v.to_str()).unwrap_or_default();
            let exists = vals.borrow().contains_key(&n) || facts_f.fields.iter().any(|f| f.name == n || f.name.starts_with(&format!("{n}.")));
            Ok(if exists { mf(it, &n) } else { Value::Null })
        }));
        let names: Vec<String> = facts.fields.iter().map(|f| f.name.clone()).collect();
        interp.put(&doc_obj, "numFields", Value::Num(names.len() as f64));
        interp.put(&doc_obj, "getNthFieldName", native(move |_, _, a| {
            Ok(names.get(a.first().map(|v| v.to_num() as usize).unwrap_or(usize::MAX)).map(|s| Value::str(s)).unwrap_or(Value::Undef))
        }));
        interp.put(&doc_obj, "numPages", Value::Num(facts.page_count as f64));
        interp.put(&doc_obj, "pageNum", Value::Num(0.0));
        interp.put(&doc_obj, "documentFileName", Value::str(&facts.file_name));
        interp.put(&doc_obj, "path", Value::str(&format!("/{}", facts.file_name)));
        interp.put(&doc_obj, "dirty", Value::Bool(false));
        interp.put(&doc_obj, "external", Value::Bool(false));
        let info = new_obj("Info", Kind::Plain);
        for (k, v) in &facts.info {
            interp.put(&info, k, Value::str(v));
            interp.put(&doc_obj, &k.to_ascii_lowercase(), Value::str(v));
        }
        interp.put(&doc_obj, "info", info);
        let vals = values.clone();
        interp.put(&doc_obj, "resetForm", native(move |_, _, a| {
            let only: Option<Vec<String>> = match a.first() {
                Some(Value::Obj(o)) => match &o.borrow().kind {
                    Kind::Array(v) => Some(v.iter().map(|x| x.to_str()).collect()),
                    _ => None,
                },
                _ => None,
            };
            for (k, v) in vals.borrow_mut().iter_mut() {
                if only.as_ref().map(|o| o.iter().any(|n| k == n || k.starts_with(&format!("{n}.")))).unwrap_or(true) {
                    v.clear();
                }
            }
            Ok(Value::Undef)
        }));
        for (name, what) in [("print", "print"), ("mailDoc", "mail"), ("mailForm", "mail"), ("submitForm", "submit"), ("saveAs", "save"), ("closeDoc", "close")] {
            interp.put(&doc_obj, name, native(move |it, _, _| {
                it.output.push(format!("doc.{what}() ignored"));
                Ok(Value::Undef)
            }));
        }
        for noop in ["calculateNow", "syncAnnotScan", "gotoNamedDest", "addScript", "removeField", "getURL"] {
            interp.put(&doc_obj, noop, native(|_, _, _| Ok(Value::Undef)));
        }
        interp.put(&doc_obj, "getAnnots", native(|_, _, _| Ok(new_obj("Array", Kind::Array(vec![])))));

        let app = new_obj("App", Kind::Plain);
        interp.put(&app, "alert", native(|it, _, a| {
            let msg = match a.first() {
                Some(v @ Value::Obj(_)) => it.get(v, "cMsg").to_str(),
                Some(v) => v.to_str(),
                None => String::new(),
            };
            it.output.push(format!("alert: {msg}"));
            Ok(Value::Num(1.0))
        }));
        interp.put(&app, "response", native(|it, _, a| {
            let q = match a.first() {
                Some(v @ Value::Obj(_)) => it.get(v, "cQuestion").to_str(),
                Some(v) => v.to_str(),
                None => String::new(),
            };
            it.output.push(format!("response requested: {q}"));
            Ok(Value::Null)
        }));
        interp.put(&app, "launchURL", native(|it, _, a| {
            it.output.push(format!("launchURL ignored: {}", a.first().map(|v| v.to_str()).unwrap_or_default()));
            Ok(Value::Undef)
        }));
        for timer in ["setTimeOut", "setInterval"] {
            interp.put(&app, timer, native(|_, _, _| Ok(new_obj("Timer", Kind::Plain))));
        }
        for noop in ["beep", "clearTimeOut", "clearInterval", "execMenuItem", "focusRect"] {
            interp.put(&app, noop, native(|_, _, _| Ok(Value::Undef)));
        }
        interp.put(&app, "openDoc", native(|_, _, _| Ok(Value::Null)));
        interp.put(&app, "viewerVersion", Value::Num(11.0));
        interp.put(&app, "viewerType", Value::str("Reader"));
        interp.put(&app, "viewerVariation", Value::str("Reader"));
        interp.put(&app, "formsVersion", Value::Num(11.0));
        interp.put(&app, "platform", Value::str("UNIX"));
        interp.put(&app, "language", Value::str("ENU"));
        interp.put(&app, "activeDocs", new_obj("Array", Kind::Array(vec![doc_obj.clone()])));

        let util = new_obj("Util", Kind::Plain);
        interp.put(&util, "printf", native(|_, _, a| Ok(Value::str(&printf(a.first().map(|v| v.to_str()).unwrap_or_default().as_str(), &a[1.min(a.len())..])))));
        interp.put(&util, "printd", native(|_, _, a| {
            let fmt = match a.first() {
                Some(Value::Num(n)) => match *n as i32 {
                    0 => "D:yyyymmddHHMMss".to_string(),
                    1 => "yyyy.mm.dd HH:MM:ss".to_string(),
                    _ => "m/d/yy h:MM:ss tt".to_string(),
                },
                Some(v) => v.to_str(),
                None => String::new(),
            };
            let t = a.get(1).map(|v| v.to_num()).unwrap_or(f64::NAN);
            Ok(match date::local_parts(t) {
                Some(p) => Value::str(&printd(&fmt, &p)),
                None => Value::Null,
            })
        }));
        interp.put(&util, "scand", native(|_, _, a| {
            let fmt = a.first().map(|v| v.to_str()).unwrap_or_default();
            let src = a.get(1).map(|v| v.to_str()).unwrap_or_default();
            Ok(match scand(&fmt, &src) {
                Some(t) => crate::js::make_date(t),
                None => Value::Null,
            })
        }));
        interp.put(&util, "printx", native(|_, _, a| {
            Ok(Value::str(&printx(&a.first().map(|v| v.to_str()).unwrap_or_default(), &a.get(1).map(|v| v.to_str()).unwrap_or_default())))
        }));

        let color = new_obj("Color", Kind::Plain);
        for (n, c, sp) in [
            ("black", &[0.0][..], "G"),
            ("white", &[1.0][..], "G"),
            ("gray", &[0.5][..], "G"),
            ("ltGray", &[0.75][..], "G"),
            ("dkGray", &[0.25][..], "G"),
            ("red", &[1.0, 0.0, 0.0][..], "RGB"),
            ("green", &[0.0, 1.0, 0.0][..], "RGB"),
            ("blue", &[0.0, 0.0, 1.0][..], "RGB"),
            ("cyan", &[1.0, 0.0, 0.0, 0.0][..], "CMYK"),
            ("magenta", &[0.0, 1.0, 0.0, 0.0][..], "CMYK"),
            ("yellow", &[0.0, 0.0, 1.0, 0.0][..], "CMYK"),
        ] {
            interp.put(&color, n, color_val(c, sp));
        }
        interp.put(&color, "transparent", new_obj("Array", Kind::Array(vec![Value::str("T")])));
        interp.put(&color, "equal", native(|_, _, a| {
            let s = |v: Option<&Value>| v.map(|x| x.to_str()).unwrap_or_default();
            Ok(Value::Bool(s(a.first()) == s(a.get(1))))
        }));
        interp.put(&color, "convert", native(|_, _, a| Ok(a.first().cloned().unwrap_or(Value::Undef))));

        let event = new_obj("Event", Kind::Plain);
        let console = interp.global_get("console");
        interp.put(&console, "show", native(|_, _, _| Ok(Value::Undef)));
        interp.put(&console, "clear", native(|_, _, _| Ok(Value::Undef)));
        interp.set_global("app", app);
        interp.set_global("util", util);
        interp.set_global("color", color);
        interp.set_global("event", event.clone());
        interp.set_global("__doc", doc_obj.clone());
        let model = facts.doc.as_ref().map(acrobat::Model::new);
        if let Some(m) = &model {
            acrobat::install(&mut interp, &doc_obj, m.clone());
        }
        if let Err(e) = interp.eval(PRELUDE, Value::Undef) {
            interp.output.push(format!("prelude: {e}"));
        }
        FormScripts { interp, values, doc_obj, event, model }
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
        self.run_event_named(code, field, value, "Field", "Calculate")
    }

    fn run_event_named(&mut self, code: &str, field: &str, value: &str, typ: &str, name: &str) -> Result<Option<String>, String> {
        let ev = self.event.clone();
        self.interp.put(&ev, "value", field_value_js(value));
        self.interp.put(&ev, "rc", Value::Bool(true));
        self.interp.put(&ev, "willCommit", Value::Bool(true));
        self.interp.put(&ev, "change", Value::str(""));
        self.interp.put(&ev, "changeEx", Value::str(""));
        self.interp.put(&ev, "selStart", Value::Num(-1.0));
        self.interp.put(&ev, "selEnd", Value::Num(-1.0));
        self.interp.put(&ev, "keyDown", Value::Bool(false));
        self.interp.put(&ev, "modifier", Value::Bool(false));
        self.interp.put(&ev, "shift", Value::Bool(false));
        self.interp.put(&ev, "fieldFull", Value::Bool(false));
        self.interp.put(&ev, "type", Value::str(typ));
        self.interp.put(&ev, "name", Value::str(name));
        self.interp.put(&ev, "targetName", Value::str(field));
        let target = self.interp.eval(&format!("__doc.getField({:?})", field), Value::Undef).unwrap_or(Value::Null);
        self.interp.put(&ev, "target", target.clone());
        self.interp.put(&ev, "source", target);
        self.run(code)?;
        let rc = self.interp.get(&ev, "rc").truthy();
        Ok(if rc { Some(self.interp.get(&ev, "value").to_str()) } else { None })
    }
}

/// util.printf: `%[,sep][flags][width][.prec]conv` with conversions d, f,
/// s, x and `%%`; separator styles ,0 "1,234.56" ,1 "1234.56" ,2
/// "1.234,56" ,3 "1234,56"; flags `+`, space, `0`, `#`.
fn printf(fmt: &str, args: &[Value]) -> String {
    let mut out = String::new();
    let c: Vec<char> = fmt.chars().collect();
    let mut i = 0;
    let mut ai = 0;
    while i < c.len() {
        if c[i] != '%' {
            out.push(c[i]);
            i += 1;
            continue;
        }
        i += 1;
        if c.get(i) == Some(&'%') {
            out.push('%');
            i += 1;
            continue;
        }
        let mut sep = 1;
        if c.get(i) == Some(&',') {
            sep = c.get(i + 1).and_then(|d| d.to_digit(10)).unwrap_or(0);
            i += 2;
        }
        let (mut plus, mut space, mut zero) = (false, false, false);
        while let Some(&f) = c.get(i) {
            match f {
                '+' => plus = true,
                ' ' => space = true,
                '0' => zero = true,
                '#' => {}
                _ => break,
            }
            i += 1;
        }
        let mut width = 0usize;
        while let Some(d) = c.get(i).and_then(|d| d.to_digit(10)) {
            width = width * 10 + d as usize;
            i += 1;
        }
        let mut prec = None;
        if c.get(i) == Some(&'.') {
            i += 1;
            let mut p = 0usize;
            while let Some(d) = c.get(i).and_then(|d| d.to_digit(10)) {
                p = p * 10 + d as usize;
                i += 1;
            }
            prec = Some(p);
        }
        let conv = c.get(i).copied().unwrap_or('s');
        i += 1;
        let width = width.min(1000);
        let prec = prec.map(|p| p.min(100));
        let arg = args.get(ai).cloned().unwrap_or(Value::Undef);
        ai += 1;
        let num = arg.to_num();
        let mut s = match conv {
            'd' | 'f' => {
                let p = if conv == 'd' { 0 } else { prec.unwrap_or(6) };
                let v = if conv == 'd' { num.trunc() } else { num };
                let body = format!("{:.*}", p, v.abs());
                let (ip, fp) = body.split_once('.').map(|(a, b)| (a.to_string(), b.to_string())).unwrap_or((body.clone(), String::new()));
                let (g, d) = match sep {
                    0 => (",", "."),
                    2 => (".", ","),
                    3 => ("", ","),
                    _ => ("", "."),
                };
                let mut ip2 = String::new();
                for (k, ch) in ip.chars().enumerate() {
                    if k > 0 && (ip.len() - k) % 3 == 0 {
                        ip2.push_str(g);
                    }
                    ip2.push(ch);
                }
                let mut r = if fp.is_empty() { ip2 } else { format!("{ip2}{d}{fp}") };
                if v < 0.0 {
                    r.insert(0, '-');
                } else if plus {
                    r.insert(0, '+');
                } else if space {
                    r.insert(0, ' ');
                }
                r
            }
            'x' => format!("{:x}", num as i64),
            'X' => format!("{:X}", num as i64),
            _ => {
                let s = arg.to_str();
                match prec {
                    Some(p) => s.chars().take(p).collect(),
                    None => s,
                }
            }
        };
        let len = s.chars().count();
        if len < width {
            let pad = width - len;
            if zero && matches!(conv, 'd' | 'f') {
                let neg = s.starts_with(['-', '+', ' ']);
                let at = neg as usize;
                s.insert_str(at, &"0".repeat(pad));
            } else {
                s.insert_str(0, &" ".repeat(pad));
            }
        }
        out.push_str(&s);
    }
    out
}

const DATE_TOKENS: &[&str] = &["mmmm", "mmm", "mm", "m", "dddd", "ddd", "dd", "d", "yyyy", "yy", "HH", "H", "hh", "h", "MM", "M", "ss", "s", "tt", "t"];

/// Splits an Acrobat date format into tokens and literals (`\` escapes).
fn date_tokens(fmt: &str) -> Vec<(bool, String)> {
    let c: Vec<char> = fmt.chars().collect();
    let mut out = Vec::new();
    let mut i = 0;
    while i < c.len() {
        if c[i] == '\\' {
            if let Some(&n) = c.get(i + 1) {
                out.push((false, n.to_string()));
            }
            i += 2;
            continue;
        }
        let rest: String = c[i..].iter().take(4).collect();
        match DATE_TOKENS.iter().find(|t| rest.starts_with(**t)) {
            Some(t) => {
                out.push((true, t.to_string()));
                i += t.len();
            }
            None => {
                out.push((false, c[i].to_string()));
                i += 1;
            }
        }
    }
    out
}

/// util.printd with a custom format.
fn printd(fmt: &str, p: &date::Parts) -> String {
    let h12 = if p.hour % 12 == 0 { 12 } else { p.hour % 12 };
    date_tokens(fmt)
        .into_iter()
        .map(|(tok, s)| {
            if !tok {
                return s;
            }
            match s.as_str() {
                "mmmm" => date::MONTH_NAMES[p.month as usize].to_string(),
                "mmm" => date::MONTHS[p.month as usize].to_string(),
                "mm" => format!("{:02}", p.month + 1),
                "m" => format!("{}", p.month + 1),
                "dddd" => date::DAY_NAMES[p.wday as usize].to_string(),
                "ddd" => date::DAY_NAMES[p.wday as usize][..3].to_string(),
                "dd" => format!("{:02}", p.day),
                "d" => format!("{}", p.day),
                "yyyy" => format!("{:04}", p.year),
                "yy" => format!("{:02}", p.year.rem_euclid(100)),
                "HH" => format!("{:02}", p.hour),
                "H" => format!("{}", p.hour),
                "hh" => format!("{:02}", h12),
                "h" => format!("{}", h12),
                "MM" => format!("{:02}", p.min),
                "M" => format!("{}", p.min),
                "ss" => format!("{:02}", p.sec),
                "s" => format!("{}", p.sec),
                "tt" => (if p.hour < 12 { "am" } else { "pm" }).to_string(),
                "t" => (if p.hour < 12 { "a" } else { "p" }).to_string(),
                _ => s,
            }
        })
        .collect()
}

/// util.scand: parses `src` by `fmt`; falls back to reading the numbers
/// and month names in the order the format gives (like AFParseDateEx).
fn scand(fmt: &str, src: &str) -> Option<f64> {
    let toks = date_tokens(fmt);
    let now = date::local_parts(date::now_ms())?;
    let (mut y, mut mo, mut d, mut h, mut mi, mut s) = (now.year, 0i64, 1i64, 0i64, 0i64, 0i64);
    let mut pm: Option<bool> = None;
    let c: Vec<char> = src.trim().chars().collect();
    let mut i = 0;
    let mut strict = true;
    let num = |i: &mut usize, max: usize| -> Option<i64> {
        let st = *i;
        while *i < c.len() && c[*i].is_ascii_digit() && *i - st < max {
            *i += 1;
        }
        if *i == st {
            None
        } else {
            c[st..*i].iter().collect::<String>().parse().ok()
        }
    };
    for (tok, t) in &toks {
        if !tok {
            if i < c.len() && c[i].to_string() == *t {
                i += 1;
            } else if t.trim().is_empty() {
                while i < c.len() && c[i].is_whitespace() {
                    i += 1;
                }
            } else {
                strict = false;
                break;
            }
            continue;
        }
        let ok = match t.as_str() {
            "mmmm" | "mmm" => {
                let st = i;
                while i < c.len() && c[i].is_alphabetic() {
                    i += 1;
                }
                let w: String = c[st..i].iter().collect();
                date::month_index(&w).map(|m| mo = m).is_some()
            }
            "mm" | "m" => num(&mut i, 2).map(|v| mo = v - 1).is_some(),
            "dddd" | "ddd" => {
                while i < c.len() && c[i].is_alphabetic() {
                    i += 1;
                }
                true
            }
            "dd" | "d" => num(&mut i, 2).map(|v| d = v).is_some(),
            "yyyy" => num(&mut i, 4).map(|v| y = v).is_some(),
            "yy" => num(&mut i, 2).map(|v| y = if v < 50 { 2000 + v } else { 1900 + v }).is_some(),
            "HH" | "H" | "hh" | "h" => num(&mut i, 2).map(|v| h = v).is_some(),
            "MM" | "M" => num(&mut i, 2).map(|v| mi = v).is_some(),
            "ss" | "s" => num(&mut i, 2).map(|v| s = v).is_some(),
            "tt" | "t" => {
                let st = i;
                while i < c.len() && c[i].is_alphabetic() {
                    i += 1;
                }
                let w: String = c[st..i].iter().collect::<String>().to_ascii_lowercase();
                if w.starts_with('a') {
                    pm = Some(false);
                } else if w.starts_with('p') {
                    pm = Some(true);
                }
                true
            }
            _ => true,
        };
        if !ok {
            strict = false;
            break;
        }
    }
    if strict && i < c.len() {
        strict = false;
    }
    if !strict {
        // Flexible: numbers in the format's d/m/y order; month names anywhere.
        let mut order: Vec<char> = Vec::new();
        for (tok, t) in &toks {
            if *tok {
                let k = match t.chars().next().unwrap() {
                    'm' => 'm',
                    'd' if t.len() <= 2 => 'd',
                    'y' => 'y',
                    'H' | 'h' => 'H',
                    'M' => 'M',
                    's' => 's',
                    _ => continue,
                };
                if !order.contains(&k) {
                    order.push(k);
                }
            }
        }
        let text: String = c.iter().collect();
        let mut nums: Vec<i64> = Vec::new();
        let mut month_name = None;
        for w in text.split(|ch: char| !ch.is_alphanumeric()) {
            if w.is_empty() {
                continue;
            }
            if let Ok(n) = w.parse::<i64>() {
                nums.push(n);
            } else if let Some(m) = date::month_index(w) {
                month_name = Some(m);
            } else if w.eq_ignore_ascii_case("pm") || w.eq_ignore_ascii_case("p") {
                pm = Some(true);
            } else if w.eq_ignore_ascii_case("am") || w.eq_ignore_ascii_case("a") {
                pm = Some(false);
            }
        }
        if let Some(m) = month_name {
            order.retain(|k| *k != 'm');
            mo = m;
        }
        if nums.is_empty() {
            return None;
        }
        (h, mi, s) = (0, 0, 0);
        for (k, n) in order.iter().zip(nums) {
            match k {
                'm' => mo = n - 1,
                'd' => d = n,
                'y' => y = if n < 100 { if n < 50 { 2000 + n } else { 1900 + n } } else { n },
                'H' => h = n,
                'M' => mi = n,
                's' => s = n,
                _ => {}
            }
        }
    }
    if let Some(p) = pm {
        h = h % 12 + if p { 12 } else { 0 };
    }
    if !(0..12).contains(&mo) || !(1..=31).contains(&d) || !(0..24).contains(&h) || !(0..60).contains(&mi) || !(0..60).contains(&s) {
        return None;
    }
    let t = date::make_local(y as f64, mo as f64, d as f64, h as f64, mi as f64, s as f64, 0.0);
    // Reject dates that roll over (Feb 30).
    let back = date::local_parts(t)?;
    (back.day == d && back.month == mo).then_some(t)
}

/// util.printx: `9` digit, `A` letter, `X` letter or digit, `?` any,
/// `*` rest, `\` literal, `>`/`<`/`=` upper/lower/keep case.
fn printx(fmt: &str, src: &str) -> String {
    let f: Vec<char> = fmt.chars().collect();
    let s: Vec<char> = src.chars().collect();
    let mut out = String::new();
    let (mut i, mut j) = (0, 0);
    let mut case = 0; // 1 upper, 2 lower
    let push = |out: &mut String, ch: char, case: i32| match case {
        1 => out.extend(ch.to_uppercase()),
        2 => out.extend(ch.to_lowercase()),
        _ => out.push(ch),
    };
    while i < f.len() {
        let fc = f[i];
        i += 1;
        let pred: Option<fn(char) -> bool> = match fc {
            '9' => Some(|c: char| c.is_ascii_digit()),
            'A' => Some(|c: char| c.is_alphabetic()),
            'X' => Some(|c: char| c.is_alphanumeric()),
            '?' => Some(|_| true),
            _ => None,
        };
        match (fc, pred) {
            (_, Some(p)) => {
                while j < s.len() && !p(s[j]) {
                    j += 1;
                }
                if j < s.len() {
                    push(&mut out, s[j], case);
                    j += 1;
                }
            }
            ('*', _) => {
                while j < s.len() {
                    push(&mut out, s[j], case);
                    j += 1;
                }
            }
            ('\\', _) => {
                if let Some(&n) = f.get(i) {
                    out.push(n);
                    i += 1;
                }
            }
            ('>', _) => case = 1,
            ('<', _) => case = 2,
            ('=', _) => case = 0,
            (c, _) => out.push(c),
        }
    }
    out
}

/// Runs keystroke (commit) and validation scripts for values typed by the
/// user; returns the (possibly normalised) values, or the rejection message.
pub fn validate(doc: &Document, values: HashMap<String, String>, changed: &[String]) -> Result<HashMap<String, String>, String> {
    apart(|| validate_here(doc, values, changed))
}

fn validate_here(doc: &Document, values: HashMap<String, String>, changed: &[String]) -> Result<HashMap<String, String>, String> {
    let facts = DocFacts::of(doc);
    let fields = facts.fields.clone();
    let mut rt = FormScripts::new(facts, values);
    run_document_level(doc, &mut rt, &mut Vec::new());
    for name in changed {
        let Some(f) = fields.iter().find(|f| &f.name == name) else { continue };
        for (key, ev) in [(&b"K"[..], "Keystroke"), (&b"V"[..], "Validate")] {
            let Some(code) = field_script(doc, f, key) else { continue };
            let cur = rt.values().get(name).cloned().unwrap_or_default();
            match rt.run_event_named(&code, name, &cur, "Field", ev) {
                Ok(Some(v)) => {
                    rt.values.borrow_mut().insert(name.clone(), v);
                }
                Ok(None) => {
                    let why = rt.interp.output.iter().rev().find_map(|l| l.strip_prefix("alert: ")).map(|m| format!(": {m}")).unwrap_or_default();
                    return Err(format!("value of field {name} rejected by its {} script{why}", ev.to_ascii_lowercase()));
                }
                Err(e) => return Err(format!("field {name} {} script: {e}", ev.to_ascii_lowercase())),
            }
        }
    }
    Ok(rt.values())
}

fn field_script(doc: &Document, f: &forms::Field, key: &[u8]) -> Option<String> {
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
}

/// Document-level scripts may define helper functions used by field scripts.
fn run_document_level(doc: &Document, rt: &mut FormScripts, log: &mut Vec<String>) {
    for s in scripts(doc).iter().filter(|s| s.location.starts_with("document: ") && s.location != "document: open action") {
        if let Err(e) = rt.run(&s.code) {
            log.push(format!("{}: {e}", s.location));
        }
    }
}

/// Recomputes calculated fields (in /CO order) for the given values and
/// returns (new values, formatted display text per field, messages).
pub fn calculate(doc: &Document, values: HashMap<String, String>) -> (HashMap<String, String>, HashMap<String, String>, Vec<String>) {
    apart(|| calculate_here(doc, values))
}

fn calculate_here(doc: &Document, values: HashMap<String, String>) -> (HashMap<String, String>, HashMap<String, String>, Vec<String>) {
    let facts = DocFacts::of(doc);
    let fields = facts.fields.clone();
    let mut rt = FormScripts::new(facts, values);
    let mut log = Vec::new();
    let cat = doc.catalog();
    let co: Vec<_> = doc
        .dict_get(&cat, b"AcroForm")
        .as_dict()
        .and_then(|af| doc.dict_get(af, b"CO").as_array().map(|a| a.iter().filter_map(|x| x.as_ref()).collect()))
        .unwrap_or_default();
    run_document_level(doc, &mut rt, &mut log);
    for r in co {
        let Some(f) = fields.iter().find(|f| f.id == Some(r)) else { continue };
        let Some(code) = field_script(doc, f, b"C") else { continue };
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
        if let Some(code) = field_script(doc, f, b"F") {
            let v = values.get(&f.name).cloned().unwrap_or_default();
            match rt.run_event_named(&code, &f.name, &v, "Field", "Format") {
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

/// The result of running a document's scripts while filling fields.
pub struct FillRun {
    /// The typed values after keystroke and validation scripts.
    pub validated: HashMap<String, String>,
    /// All values after calculation scripts.
    pub values: HashMap<String, String>,
    /// Formatted display text per field.
    pub display: HashMap<String, String>,
    pub log: Vec<String>,
    /// What the scripts changed outside the fields.
    pub model: Option<Rc<acrobat::Model>>,
}

/// Runs, on one runtime, the document-level scripts, the keystroke and
/// validation scripts of the `changed` fields, then the calculation and
/// format scripts.
pub fn fill_scripts(doc: &Document, values: HashMap<String, String>, changed: &[String]) -> Result<FillRun, String> {
    let facts = DocFacts::of(doc);
    let fields = facts.fields.clone();
    let mut rt = FormScripts::new(facts, values);
    let mut log = Vec::new();
    run_document_level(doc, &mut rt, &mut log);
    for name in changed {
        let Some(f) = fields.iter().find(|f| &f.name == name) else { continue };
        for (key, ev) in [(&b"K"[..], "Keystroke"), (&b"V"[..], "Validate")] {
            let Some(code) = field_script(doc, f, key) else { continue };
            let cur = rt.values().get(name).cloned().unwrap_or_default();
            match rt.run_event_named(&code, name, &cur, "Field", ev) {
                Ok(Some(v)) => {
                    rt.values.borrow_mut().insert(name.clone(), v);
                }
                Ok(None) => {
                    let why = rt.interp.output.iter().rev().find_map(|l| l.strip_prefix("alert: ")).map(|m| format!(": {m}")).unwrap_or_default();
                    return Err(format!("value of field {name} rejected by its {} script{why}", ev.to_ascii_lowercase()));
                }
                Err(e) => return Err(format!("field {name} {} script: {e}", ev.to_ascii_lowercase())),
            }
        }
    }
    let validated = rt.values();
    let cat = doc.catalog();
    let co: Vec<_> = doc
        .dict_get(&cat, b"AcroForm")
        .as_dict()
        .and_then(|af| doc.dict_get(af, b"CO").as_array().map(|a| a.iter().filter_map(|x| x.as_ref()).collect()))
        .unwrap_or_default();
    for r in co {
        let Some(f) = fields.iter().find(|f| f.id == Some(r)) else { continue };
        let Some(code) = field_script(doc, f, b"C") else { continue };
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
        if let Some(code) = field_script(doc, f, b"F") {
            let v = values.get(&f.name).cloned().unwrap_or_default();
            match rt.run_event_named(&code, &f.name, &v, "Field", "Format") {
                Ok(Some(t)) => {
                    display.insert(f.name.clone(), t);
                }
                Ok(None) => {}
                Err(e) => log.push(format!("field {} format: {e}", f.name)),
            }
        }
    }
    log.extend(rt.interp.output.drain(..));
    Ok(FillRun { validated, values, display, log, model: rt.model.clone() })
}

/// Runs the document-level and open-action scripts and saves what they
/// changed (None when they changed nothing); returns their output too.
pub fn run_document_scripts_save(doc: &Document, mode: super::writer::SaveMode) -> (Vec<String>, Option<crate::error::Result<Vec<u8>>>) {
    let own: Vec<(String, String)> = scripts(doc).into_iter().filter(|s| s.location.starts_with("document: ")).map(|s| (s.location, s.code)).collect();
    run_scripts_save(doc, &own, mode)
}

/// The same with scripts (name and code) that the document does not have.
pub fn run_scripts_save(doc: &Document, code: &[(String, String)], mode: super::writer::SaveMode) -> (Vec<String>, Option<crate::error::Result<Vec<u8>>>) {
    apart(|| run_scripts_save_here(doc, code, mode))
}

fn run_scripts_save_here(doc: &Document, code: &[(String, String)], mode: super::writer::SaveMode) -> (Vec<String>, Option<crate::error::Result<Vec<u8>>>) {
    let facts = DocFacts::of(doc);
    let values: HashMap<String, String> = facts.fields.iter().map(|f| (f.name.clone(), f.value.clone())).collect();
    let mut rt = FormScripts::new(facts, values);
    let mut log = Vec::new();
    for (name, code) in code {
        if let Err(e) = rt.run(code) {
            log.push(format!("{name}: {e}"));
        }
    }
    log.extend(rt.interp.output.drain(..));
    let Some(m) = rt.model.clone().filter(|m| m.changed()) else { return (log, None) };
    let mut changes = HashMap::new();
    let mut next = super::writer::next_object_number(doc);
    let info = m.apply(&mut changes, &mut next);
    let mut list: Vec<_> = changes.into_iter().collect();
    list.sort_by_key(|(r, _)| r.num);
    let write = match &mode {
        super::writer::SaveMode::Rewrite(o) => *o,
        super::writer::SaveMode::Incremental => Default::default(),
    };
    let saved = super::writer::save_changes_info(doc, list, info, mode);
    let saved = match (saved, m.redaction()) {
        (Ok(bytes), Some((keep, only))) => super::redact::apply_requested(bytes, keep, only, write),
        (r, _) => r,
    };
    (log, Some(saved))
}

/// Runs document-level and open-action scripts; returns their output.
pub fn run_document_scripts(doc: &Document) -> Vec<String> {
    apart(|| run_document_scripts_here(doc))
}

fn run_document_scripts_here(doc: &Document) -> Vec<String> {
    let facts = DocFacts::of(doc);
    let values: HashMap<String, String> = facts.fields.iter().map(|f| (f.name.clone(), f.value.clone())).collect();
    let mut rt = FormScripts::new(facts, values);
    let mut log = Vec::new();
    for s in scripts(doc).iter().filter(|s| s.location.starts_with("document: ")) {
        if let Err(e) = rt.run(&s.code) {
            log.push(format!("{}: {e}", s.location));
        }
    }
    log.extend(rt.interp.output.drain(..));
    log
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn util_formatting() {
        assert_eq!(printf("%,0.2f|%05d|%+d|%.3s|%x", &[Value::Num(1234567.891), Value::Num(42.0), Value::Num(7.0), Value::str("abcdef"), Value::Num(255.0)]), "1,234,567.89|00042|+7|abc|ff");
        assert_eq!(printf("%,2.2f", &[Value::Num(-1234.5)]), "-1.234,50");
        let t = date::make(2026.0, 11.0, 4.0, 15.0, 7.0, 9.0, 0.0);
        let p = date::parts(t).unwrap();
        assert_eq!(printd("dddd, mmmm d, yyyy h:MM tt", &p), "Friday, December 4, 2026 3:07 pm");
        assert_eq!(printd("yyyy-mm-dd HH:MM:ss \\a\\t", &p), "2026-12-04 15:07:09 at");
        assert_eq!(scand("dd/mm/yyyy", "04/12/2026"), Some(date::make_local(2026.0, 11.0, 4.0, 0.0, 0.0, 0.0, 0.0)));
        assert_eq!(scand("mmm d, yyyy", "Dec 4, 2026"), Some(date::make_local(2026.0, 11.0, 4.0, 0.0, 0.0, 0.0, 0.0)));
        // Flexible fallback: other separators, same order.
        assert_eq!(scand("dd/mm/yyyy", "4.12.2026"), Some(date::make_local(2026.0, 11.0, 4.0, 0.0, 0.0, 0.0, 0.0)));
        assert_eq!(scand("h:MM tt", "3:07 pm").map(|t| date::local_parts(t).unwrap().hour), Some(15));
        assert_eq!(scand("dd/mm/yyyy", "31/02/2026"), None);
        assert_eq!(printx("(999) 999-9999", "5551234567"), "(555) 123-4567");
        assert_eq!(printx(">AAA-999", "abc123"), "ABC-123");
    }

    #[test]
    fn acrobat_functions() {
        let facts = DocFacts::default();
        let mut vals = HashMap::new();
        vals.insert("d".to_string(), "2026-12-04".to_string());
        let mut rt = FormScripts::new(facts, vals);
        assert_eq!(rt.run_event("AFDate_FormatEx('dd mmm yyyy')", "d", "12/04/2026").unwrap(), Some("12 Apr 2026".into()));
        assert_eq!(rt.run_event("AFSpecial_Format(2)", "p", "555 123 4567").unwrap(), Some("(555) 123-4567".into()));
        assert_eq!(rt.run_event("AFSpecial_Format(3)", "p", "123456789").unwrap(), Some("123-45-6789".into()));
        assert_eq!(rt.run_event("AFNumber_Format(2, 0, 0, 0, '€', false)", "n", "1234.5").unwrap(), Some("1,234.50€".into()));
        assert_eq!(rt.run_event("AFPercent_Format(1, 0)", "n", "0.256").unwrap(), Some("25.6%".into()));
        assert_eq!(rt.run_event("AFRange_Validate(true, 0, true, 120)", "a", "150").unwrap(), None);
        assert_eq!(rt.run_event("AFDate_KeystrokeEx('mm/dd/yyyy')", "d", "13/45/2026").unwrap(), None);
        assert_eq!(rt.run_event("AFNumber_Keystroke(2, 0)", "n", "12abc").unwrap(), None);
        assert_eq!(rt.run_event("event.value = String(event.value).replace(/\\s+/g, ' ').toUpperCase()", "x", "ali   valiyev").unwrap(), Some("ALI VALIYEV".into()));
    }
}
