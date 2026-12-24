//! Interactive forms (AcroForm, ISO 32000-1 §12.7): listing fields and
//! filling them, with regenerated appearance streams for text and choice
//! fields and state switching for check boxes and radio buttons.

use super::document::Document;
use super::object::{Bytes, Dict, ObjRef, Object, Stream};
use super::writer::{next_object_number, save_changes_info, SaveMode};
use crate::error::{Error, Result};
use crate::font::encodings::decode_pdf_text_string;
use crate::util::deep::apart;
use std::collections::HashSet;
use std::sync::Arc;

#[derive(Debug, Clone)]
pub struct Field {
    /// Fully qualified name (parent names joined with '.').
    pub name: String,
    /// /FT: Tx, Btn, Ch or Sig.
    pub kind: String,
    pub value: String,
    /// Field flags (/Ff).
    pub flags: i64,
    /// Possible "on" states (buttons) or options (choice fields).
    pub options: Vec<String>,
    pub id: Option<ObjRef>,
    /// Widget annotations of this field.
    pub widgets: Vec<ObjRef>,
}

fn text(doc: &Document, o: &Object) -> String {
    match doc.resolve(o) {
        Object::String(s) => decode_pdf_text_string(&s),
        Object::Name(n) => n.as_str().into_owned(),
        Object::Array(a) => a.iter().map(|x| text(doc, x)).collect::<Vec<_>>().join(", "),
        _ => String::new(),
    }
}

/// Lists terminal fields of the document's AcroForm.
pub fn fields(doc: &Document) -> Vec<Field> {
    let mut out = Vec::new();
    let cat = doc.catalog();
    let af = doc.dict_get(&cat, b"AcroForm");
    let Some(af) = af.as_dict() else { return out };
    let Some(roots) = doc.dict_get(af, b"Fields").as_array().map(|a| a.to_vec()) else { return out };
    let mut seen = HashSet::new();
    for r in roots {
        walk(doc, &r, "", None, 0, &mut seen, &mut out);
    }
    out
}

fn walk(doc: &Document, o: &Object, prefix: &str, inherited_ft: Option<String>, depth: u32, seen: &mut HashSet<ObjRef>, out: &mut Vec<Field>) {
    if depth > 32 {
        return;
    }
    let id = o.as_ref();
    if let Some(r) = id {
        if !seen.insert(r) {
            return;
        }
    }
    let obj = doc.resolve(o);
    let Some(d) = obj.as_dict() else { return };
    let partial = d.get(b"T").map(|t| text(doc, t));
    let name = match (&partial, prefix.is_empty()) {
        (Some(p), true) => p.clone(),
        (Some(p), false) => format!("{prefix}.{p}"),
        (None, _) => prefix.to_string(),
    };
    let ft = d.get_name(b"FT").map(|n| String::from_utf8_lossy(n).into_owned()).or(inherited_ft);
    let kids = doc.dict_get(d, b"Kids");
    // Kids that are fields (have /T) vs. widgets only.
    let mut widget_kids = Vec::new();
    let mut field_kids = Vec::new();
    if let Some(k) = kids.as_array() {
        for kid in k.iter() {
            let ko = doc.resolve(kid);
            if ko.as_dict().map(|kd| kd.contains(b"T")).unwrap_or(false) {
                field_kids.push(kid.clone());
            } else if let Some(r) = kid.as_ref() {
                widget_kids.push(r);
            }
        }
    }
    for fk in &field_kids {
        walk(doc, fk, &name, ft.clone(), depth + 1, seen, out);
    }
    if !field_kids.is_empty() && widget_kids.is_empty() {
        return;
    }
    let mut widgets = widget_kids;
    if d.get_name(b"Subtype") == Some(b"Widget") {
        if let Some(r) = id {
            widgets.push(r);
        }
    }
    let mut options = Vec::new();
    let kind = ft.clone().unwrap_or_default();
    if kind == "Btn" {
        for w in &widgets {
            let wo = doc.get(*w);
            if let Some(n) = wo.as_dict().and_then(|wd| doc.dict_get(wd, b"AP").as_dict().map(|ap| doc.dict_get(ap, b"N"))) {
                if let Some(nd) = n.as_dict() {
                    for (k, _) in nd.iter() {
                        let s = k.as_str().into_owned();
                        if s != "Off" && !options.contains(&s) {
                            options.push(s);
                        }
                    }
                }
            }
        }
    } else if kind == "Ch" {
        if let Some(opt) = doc.dict_get(d, b"Opt").as_array() {
            for o in opt.iter() {
                let v = doc.resolve(o);
                match v.as_array() {
                    Some(pair) if pair.len() == 2 => options.push(text(doc, &pair[1])),
                    _ => options.push(text(doc, &v)),
                }
            }
        }
    }
    out.push(Field {
        name,
        kind,
        value: d.get(b"V").map(|v| text(doc, v)).unwrap_or_default(),
        flags: doc.dict_get_int(d, b"Ff").unwrap_or(0),
        options,
        id,
        widgets,
    });
}

/// Encodes text for a literal string in an appearance stream (WinAnsi-ish).
fn encode_text(s: &str) -> Vec<u8> {
    s.chars()
        .map(|c| {
            let u = c as u32;
            if u < 256 {
                u as u8
            } else {
                b'?'
            }
        })
        .collect()
}

fn escape(out: &mut Vec<u8>, s: &[u8]) {
    out.push(b'(');
    for &c in s {
        if matches!(c, b'(' | b')' | b'\\') {
            out.push(b'\\');
        }
        out.push(c);
    }
    out.push(b')');
}

/// Parses a default appearance string: (font name, size, colour operator text).
fn parse_da(da: &str) -> (String, f32, String) {
    let toks: Vec<&str> = da.split_whitespace().collect();
    let mut font = "Helv".to_string();
    let mut size = 0f32;
    let mut color = "0 g".to_string();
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
                    color = format!("{} {}", toks[i - n..i].join(" "), t);
                }
            }
            _ => {}
        }
    }
    (font, size, color)
}

/// Builds an appearance stream for a text/choice widget.
pub(crate) fn text_appearance(doc: &Document, widget: &Dict, field: &Dict, af: &Dict, value: &str) -> Option<Object> {
    let rect = widget.get(b"Rect").and_then(|r| doc.rect(r))?;
    let (w, h) = (rect.width(), rect.height());
    let da = field
        .get(b"DA")
        .or_else(|| widget.get(b"DA"))
        .or_else(|| af.get(b"DA"))
        .map(|d| text(doc, d))
        .unwrap_or_else(|| "/Helv 0 Tf 0 g".into());
    let (font, mut size, color) = parse_da(&da);
    if size <= 0.0 {
        size = (h * 0.66).clamp(4.0, 12.0);
    }
    let q = doc.dict_get_int(field, b"Q").or_else(|| doc.dict_get_int(af, b"Q")).unwrap_or(0);
    // Approximate text width with Helvetica-like average advance.
    let tw = value.chars().count() as f32 * size * 0.5;
    let x = match q {
        1 => ((w - tw) / 2.0).max(2.0),
        2 => (w - tw - 2.0).max(2.0),
        _ => 2.0,
    };
    let y = ((h - size) / 2.0 + size * 0.22).max(1.0);
    let mut c: Vec<u8> = Vec::new();
    // Background and border colours from the widget's /MK dictionary.
    let mk = doc.dict_get(widget, b"MK");
    let colour_op = |key: &[u8], stroke: bool| -> Option<String> {
        let a = doc.dict_get(mk.as_dict()?, key);
        let v: Vec<String> = a.as_array()?.iter().filter_map(|x| doc.resolve(x).as_f32()).map(|f| format!("{f}")).collect();
        let op = match (v.len(), stroke) {
            (1, false) => "g",
            (1, true) => "G",
            (3, false) => "rg",
            (3, true) => "RG",
            (4, false) => "k",
            (4, true) => "K",
            _ => return None,
        };
        Some(format!("{} {}", v.join(" "), op))
    };
    if let Some(bg) = colour_op(b"BG", false) {
        c.extend_from_slice(format!("q {bg} 0 0 {w} {h} re f Q ").as_bytes());
    }
    if let Some(bc) = colour_op(b"BC", true) {
        c.extend_from_slice(format!("q {bc} 1 w 0.5 0.5 {} {} re S Q ", w - 1.0, h - 1.0).as_bytes());
    }
    c.extend_from_slice(format!("/Tx BMC q 1 1 {} {} re W n BT /{} {} Tf {} {} {} Td ", w - 2.0, h - 2.0, font, size, color, x, y).as_bytes());
    escape(&mut c, &encode_text(value));
    c.extend_from_slice(b" Tj ET Q EMC");
    // Other scripts in installed fonts.
    let mut other = None;
    if !value.chars().all(|c| super::label::western(c).is_some() || matches!(c, '\n' | '\r' | '\t')) {
        let rgb = {
            let v: Vec<f32> = color.split_whitespace().filter_map(|t| t.parse().ok()).collect();
            let c = match v.len() {
                1 => [v[0]; 3],
                3 => [v[0], v[1], v[2]],
                4 => crate::render::colorspace::cmyk_to_rgb(v[0], v[1], v[2], v[3]),
                _ => [0.0; 3],
            };
            c.map(|v| (v.clamp(0.0, 1.0) * 255.0 + 0.5) as u8)
        };
        let text = [value.replace(['\n', '\r', '\t'], " ")];
        if let Some(l) = super::label::lines(&text, "Helvetica", size, rgb).ok().and_then(|(_, l)| l.into_iter().next()) {
            let x = match q {
                1 => ((w - l.width) / 2.0).max(2.0),
                2 => (w - l.width - 2.0).max(2.0),
                _ => 2.0,
            };
            let at = c.windows(3).position(|t| t == b"BT ").unwrap_or(0);
            c.truncate(at);
            let m = l.to.concat(&crate::geom::Matrix::translate(x, y));
            c.extend(format!("{} cm /In Do Q EMC", super::edit::matrix(&m)).bytes());
            other = Some(super::label::nested(&l.page));
        }
    }
    let mut sd = Dict::new();
    sd.set(b"Type", Object::name(b"XObject"));
    sd.set(b"Subtype", Object::name(b"Form"));
    sd.set(b"BBox", Object::from(vec![Object::Real(0.0), Object::Real(0.0), Object::Real(w as f64), Object::Real(h as f64)]));
    // Font resources: field /DR, else AcroForm /DR, else a Helvetica fallback.
    let dr = af.get(b"DR").cloned();
    let font_obj = dr.as_ref().map(|d| doc.resolve(d)).and_then(|d| d.as_dict().map(|dd| doc.dict_get(dd, b"Font"))).and_then(|f| f.as_dict().and_then(|fd| fd.get(font.as_bytes()).cloned()));
    let font_obj = font_obj.unwrap_or_else(|| {
        let mut f = Dict::new();
        f.set(b"Type", Object::name(b"Font"));
        f.set(b"Subtype", Object::name(b"Type1"));
        f.set(b"BaseFont", Object::name(b"Helvetica"));
        f.set(b"Encoding", Object::name(b"WinAnsiEncoding"));
        Object::from(f)
    });
    let mut fonts = Dict::new();
    fonts.set(font.as_bytes(), font_obj);
    let mut res = Dict::new();
    res.set(b"Font", Object::from(fonts));
    if let Some(o) = other {
        let mut things = Dict::new();
        things.set(b"In", o);
        res.set(b"XObject", Object::from(things));
    }
    sd.set(b"Resources", Object::from(res));
    sd.set(b"Length", Object::Int(c.len() as i64));
    Some(Object::Stream(Arc::new(Stream { dict: sd, raw: Bytes::from_vec(c), id: None })))
}

/// Fills fields (`name=value` pairs) and returns the saved file.
pub fn fill(doc: &Document, values: &[(String, String)], mode: SaveMode) -> Result<Vec<u8>> {
    let (changes, info, redaction) = fill_changes(doc, values)?;
    let write = match &mode {
        SaveMode::Rewrite(o) => *o,
        SaveMode::Incremental => Default::default(),
    };
    let bytes = save_changes_info(doc, changes, info, mode)?;
    match redaction {
        // Scripts asked to apply redactions: the file is rewritten.
        Some((keep, only)) => super::redact::apply_requested(bytes, keep, only, write),
        None => Ok(bytes),
    }
}

/// What scripts asked to redact: (keep the marks, only these marks).
pub type Redaction = Option<(bool, Option<Vec<String>>)>;

/// The objects that change (or are added) when filling fields, a new
/// document information dictionary if scripts made one, and the redaction
/// scripts asked for (to apply after saving).
pub fn fill_changes(doc: &Document, values: &[(String, String)]) -> Result<Changes> {
    // Scripts run.
    apart(|| changes(doc, values))
}

type Changes = (Vec<(ObjRef, Object)>, Option<ObjRef>, Redaction);

fn changes(doc: &Document, values: &[(String, String)]) -> Result<Changes> {
    let list = fields(doc);
    let cat = doc.catalog();
    let af_obj = doc.dict_get(&cat, b"AcroForm");
    let af = af_obj.as_dict().cloned().ok_or_else(|| Error::Other("document has no form".into()))?;
    let mut changes: std::collections::HashMap<ObjRef, Object> = std::collections::HashMap::new();
    for (name, _) in values {
        if !list.iter().any(|f| &f.name == name) {
            return Err(Error::Other(format!("no such field: {name}")));
        }
    }
    // Current values + user input, then run calculation/format scripts.
    let mut current: std::collections::HashMap<String, String> = list.iter().map(|f| (f.name.clone(), f.value.clone())).collect();
    for (k, v) in values {
        current.insert(k.clone(), v.clone());
    }
    // Keystroke (commit) and validation scripts may normalise or reject input.
    let changed: Vec<String> = values.iter().map(|(k, _)| k.clone()).collect();
    let run = super::javascript::fill_scripts(doc, current, &changed).map_err(Error::Other)?;
    let current = run.validated;
    let values: Vec<(String, String)> = values.iter().map(|(k, _)| (k.clone(), current.get(k).cloned().unwrap_or_default())).collect();
    let values = &values[..];
    let before = current.clone();
    let (after, display) = (run.values, run.display);
    let mut updates: Vec<(String, String)> = values.to_vec();
    for f in &list {
        if let Some(v) = after.get(&f.name) {
            if before.get(&f.name) != Some(v) && !updates.iter().any(|(n, _)| n == &f.name) {
                updates.push((f.name.clone(), v.clone()));
            }
        }
    }
    for (name, value) in &updates {
        let value = after.get(name).unwrap_or(value);
        let shown = display.get(name).cloned().unwrap_or_else(|| value.clone());
        let Some(f) = list.iter().find(|f| &f.name == name) else { continue };
        let Some(fid) = f.id else { continue };
        let fobj = doc.get(fid);
        let Some(fd) = fobj.as_dict() else { continue };
        let mut nf = fd.clone();
        match f.kind.as_str() {
            "Btn" => {
                let on = if value.eq_ignore_ascii_case("off") || value == "0" || value.eq_ignore_ascii_case("false") {
                    "Off".to_string()
                } else if f.options.iter().any(|o| o == value) {
                    value.clone()
                } else {
                    f.options.first().cloned().unwrap_or_else(|| "Yes".into())
                };
                nf.set(b"V", Object::name(on.as_bytes()));
                for wid in &f.widgets {
                    let wo = if *wid == fid { Object::from(nf.clone()) } else { doc.get(*wid) };
                    let Some(wd) = wo.as_dict() else { continue };
                    let mut nw = wd.clone();
                    let has_state = doc
                        .dict_get(wd, b"AP")
                        .as_dict()
                        .map(|ap| doc.dict_get(ap, b"N"))
                        .and_then(|n| n.as_dict().map(|nd| nd.contains(on.as_bytes())))
                        .unwrap_or(false);
                    nw.set(b"AS", Object::name(if has_state { on.as_bytes() } else { b"Off" }));
                    if *wid == fid {
                        nf = nw;
                    } else {
                        changes.insert(*wid, Object::from(nw));
                    }
                }
            }
            "Tx" | "Ch" | "" => {
                nf.set(b"V", super::acrobat::pdf_text(value));
                for wid in &f.widgets {
                    let wo = if *wid == fid { Object::from(nf.clone()) } else { doc.get(*wid) };
                    let Some(wd) = wo.as_dict() else { continue };
                    let mut nw = wd.clone();
                    if let Some(ap) = text_appearance(doc, wd, &nf, &af, &shown) {
                        let mut apd = Dict::new();
                        apd.set(b"N", ap);
                        nw.set(b"AP", Object::from(apd));
                    }
                    if *wid == fid {
                        nf = nw;
                    } else {
                        changes.insert(*wid, Object::from(nw));
                    }
                }
            }
            other => return Err(Error::Unsupported(format!("filling {other} fields"))),
        }
        changes.insert(fid, Object::from(nf));
    }
    // Viewers should regenerate appearances anyway, except in signed
    // documents, whose catalog and form dictionary must stay unchanged.
    let signed = list.iter().any(|f| f.kind == "Sig" && f.id.map(|r| !doc.dict_get(doc.get(r).as_dict().unwrap_or(&Dict::new()), b"V").is_null()).unwrap_or(false));
    let mut naf = af.clone();
    naf.set(b"NeedAppearances", Object::Bool(true));
    if signed {
    } else if let Some(r) = cat.get(b"AcroForm").and_then(|o| o.as_ref()) {
        changes.insert(r, Object::from(naf));
    } else {
        let mut ncat = (*cat).clone();
        ncat.set(b"AcroForm", Object::from(naf));
        if let Some(r) = doc.trailer().get(b"Root").and_then(|o| o.as_ref()) {
            changes.insert(r, Object::from(ncat));
        }
    }
    // Changes scripts made outside the fields (annotations, pages, …).
    let mut info = None;
    let mut redaction = None;
    if let Some(m) = run.model.filter(|m| m.changed()) {
        let mut next = next_object_number(doc);
        info = m.apply(&mut changes, &mut next);
        redaction = m.redaction();
    }
    let mut list: Vec<(ObjRef, Object)> = changes.into_iter().collect();
    list.sort_by_key(|(r, _)| r.num);
    Ok((list, info, redaction))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_appearance_parsing() {
        assert_eq!(parse_da("/Helv 12 Tf 0 0 1 rg"), ("Helv".to_string(), 12.0, "0 0 1 rg".to_string()));
        assert_eq!(parse_da("0 g /TiRo 0 Tf"), ("TiRo".to_string(), 0.0, "0 g".to_string()));
    }

    #[test]
    fn text_escaping() {
        let mut out = Vec::new();
        escape(&mut out, &encode_text("a(b)\\c"));
        assert_eq!(out, b"(a\\(b\\)\\\\c)".to_vec());
    }
}
