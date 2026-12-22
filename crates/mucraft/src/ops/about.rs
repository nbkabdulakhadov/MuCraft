//! What a file says about itself: metadata, bookmarks, attached files; and
//! who may open it.

use super::{need, opt, rewrite, File, Json, Kind, Op, Res, Run, Task, DROP};
use super::Effect::{Reads, Rewrites, Updates};
use crate::pdf::acrobat::{parse_pdf_date, pdf_text};
use crate::pdf::edit::{packed, Edit};
use crate::pdf::files;
use crate::pdf::flatten;
use crate::pdf::object::{Dict, Object};
use crate::pdf::pages::{numbers, set_outline, Entry};
use crate::pdf::protect::{self, Algorithm, Seal};
use crate::text::page::escaped;

/// Our name of an entry, that in the file, and that in XMP.
const FIELDS: [(&str, &str, &str); 8] = [
    ("title", "Title", "dc:title"),
    ("author", "Author", "dc:creator"),
    ("subject", "Subject", "dc:description"),
    ("keywords", "Keywords", "pdf:Keywords"),
    ("creator", "Creator", "xmp:CreatorTool"),
    ("producer", "Producer", "pdf:Producer"),
    ("creationDate", "CreationDate", "xmp:CreateDate"),
    ("modDate", "ModDate", "xmp:ModifyDate"),
];

pub const OPS: &[Op] = &[
    Op {
        name: "set-metadata",
        help: "writes title, author, dates and the like",
        effect: Updates,
        opts: &[
            opt("title", Kind::Text, "what is not given stays as it is"),
            opt("author", Kind::Text, ""),
            opt("subject", Kind::Text, ""),
            opt("keywords", Kind::Text, ""),
            opt("creator", Kind::Text, "the program that the document was written with"),
            opt("producer", Kind::Text, "the program that made the PDF file"),
            opt("creationDate", Kind::Text, "D:20260101120000Z"),
            opt("modDate", Kind::Text, "the same"),
        ],
        run: Run::Each(set_metadata),
    },
    Op { name: "clear-metadata", help: "takes title, author, dates and the like away for good", effect: Rewrites, opts: &[DROP], run: Run::Each(clear_metadata) },
    Op {
        name: "set-bookmarks",
        help: "replaces the bookmarks",
        effect: Updates,
        opts: &[need("bookmarks", Kind::List, "[{\"title\": \"One\", \"pageNumber\": 1, \"children\": […]}, …]")],
        run: Run::Each(set_bookmarks),
    },
    Op {
        name: "attach",
        help: "puts a file into a document",
        effect: Updates,
        opts: &[
            need("file", Kind::File, "the file"),
            opt("name", Kind::Text, "the name that the document lists it under (its own)"),
            opt("mimeType", Kind::Text, "its media type (by its name)"),
            opt("relationship", Kind::Text, "Source, Data, Alternative, Supplement or Unspecified"),
        ],
        run: Run::Each(attach),
    },
    Op { name: "detach", help: "takes an attached file out", effect: Updates, opts: &[need("name", Kind::Text, "the name that the document lists it under")], run: Run::Each(detach) },
    Op { name: "extract-attachments", help: "writes the attached files", effect: Reads, opts: &[opt("name", Kind::Text, "one of them only")], run: Run::Each(extract) },
    Op {
        name: "encrypt",
        help: "protects a file with passwords",
        effect: Rewrites,
        opts: &[
            opt("userPassword", Kind::Text, "the password to open it"),
            opt("ownerPassword", Kind::Text, "the password to lift the permissions"),
            opt("algorithm", Kind::Text, "aes256 (as without it), aes128, rc4-128 or rc4-40"),
            opt("permissions", Kind::Object, "{\"print\": false}: also printHighQuality, modifyContent, extractText, modifyAnnotations, fillForms, assemble"),
            DROP,
        ],
        run: Run::Each(encrypt),
    },
    Op { name: "decrypt", help: "ends the encryption of a file", effect: Rewrites, opts: &[opt("password", Kind::Text, "the password that opens it"), DROP], run: Run::Each(decrypt) },
];

fn set_metadata(t: &Task) -> Res<Vec<File>> {
    let given: Vec<(&str, &str, &str)> = FIELDS.iter().filter_map(|f| t.text(f.0).map(|v| (f.1, f.2, v))).collect();
    if given.is_empty() {
        return Err("there is nothing to set".into());
    }
    if let Some((k, _, v)) = given.iter().find(|(k, _, v)| k.ends_with("Date") && !v.is_empty() && parse_pdf_date(v).is_none()) {
        return Err(format!("{k} must be a date such as D:20260101120000Z, got \"{v}\""));
    }
    let mut e = Edit::new(&t.doc);
    let at = t.doc.trailer().get(b"Info").and_then(|o| o.as_ref());
    let mut info = t.doc.info().map(|i| (*i).clone()).unwrap_or_default();
    for (k, _, v) in &given {
        if v.is_empty() {
            info.remove(k.as_bytes());
        } else {
            info.set(k.as_bytes(), pdf_text(v));
        }
    }
    match at {
        Some(r) => e.set(r, Object::from(info)),
        None => e.info = Some(e.add(Object::from(info))),
    }
    // The same in XMP, if there is any: readers may believe it more.
    let mut catalog = e.catalog();
    if let Some(s) = catalog.get(b"Metadata").and_then(|o| e.stream_of(o)) {
        let old = t.doc.decode_stream(&s).map_err(|e| e.to_string())?;
        if let Some(new) = xmp(&String::from_utf8_lossy(&old), &given) {
            let mut d = Dict::new();
            d.set(b"Type", Object::name(b"Metadata"));
            d.set(b"Subtype", Object::name(b"XML"));
            d.set(b"Length", Object::Int(new.len() as i64));
            let new = Object::Stream(std::sync::Arc::new(crate::pdf::object::Stream { dict: d, raw: crate::pdf::object::Bytes::from_vec(new.into_bytes()), id: None }));
            match catalog.get(b"Metadata").and_then(|o| o.as_ref()) {
                Some(r) => e.set(r, new),
                None => {
                    let r = e.add(new);
                    catalog.set(b"Metadata", Object::Ref(r));
                    let root = e.root();
                    e.set(root, Object::from(catalog));
                }
            }
        }
    }
    t.updated(e)
}

/// XMP with other values: the old ones are cut out, wherever they are, and
/// the new ones put into a description of their own.
fn xmp(old: &str, given: &[(&str, &str, &str)]) -> Option<String> {
    let mut s = old.to_string();
    for (_, name, _) in given {
        while let Some(from) = s.find(&format!("<{name}")).filter(|i| s[i + 1 + name.len()..].starts_with([' ', '>', '/', '\n', '\r', '\t'])) {
            let open = from + s[from..].find('>')?;
            let end = if s[..open].ends_with('/') { open + 1 } else { open + s[open..].find(&format!("</{name}>"))? + name.len() + 3 };
            s.replace_range(from..end, "");
        }
        for quote in ['"', '\''] {
            while let Some(from) = s.find(&format!(" {name}={quote}")) {
                let value = from + name.len() + 3;
                let end = value + s[value..].find(quote)? + 1;
                s.replace_range(from..end, "");
            }
        }
    }
    let new: String = given
        .iter()
        .filter(|(_, _, v)| !v.is_empty())
        .map(|(k, name, v)| {
            let v = if k.ends_with("Date") { iso(v) } else { escaped(v) };
            let v = match *name {
                "dc:title" | "dc:description" => format!("<rdf:Alt><rdf:li xml:lang=\"x-default\">{v}</rdf:li></rdf:Alt>"),
                "dc:creator" => format!("<rdf:Seq><rdf:li>{v}</rdf:li></rdf:Seq>"),
                _ => v,
            };
            format!("<{name}>{v}</{name}>")
        })
        .collect();
    let at = s.rfind("</rdf:RDF>")?;
    s.insert_str(
        at,
        &format!("<rdf:Description rdf:about=\"\" xmlns:dc=\"http://purl.org/dc/elements/1.1/\" xmlns:pdf=\"http://ns.adobe.com/pdf/1.3/\" xmlns:xmp=\"http://ns.adobe.com/xap/1.0/\">{new}</rdf:Description>"),
    );
    Some(s)
}

/// `D:20260101120000+05'00'` as `2026-01-01T12:00:00+05:00`.
fn iso(s: &str) -> String {
    let s = s.trim().trim_start_matches("D:");
    let n = s.chars().take_while(|c| c.is_ascii_digit()).count();
    let part = |a: usize, usual: &str| s[..n].get(a..a + 2).unwrap_or(usual).to_string();
    let zone: Vec<char> = s[n..].chars().filter(|c| c.is_ascii_digit() || matches!(c, '+' | '-')).collect();
    let zone = if zone.len() >= 3 { format!("{}{}{}:{}{}", zone[0], zone[1], zone[2], zone.get(3).unwrap_or(&'0'), zone.get(4).unwrap_or(&'0')) } else if s[n..].starts_with(['Z', 'z']) { "Z".into() } else { String::new() };
    format!("{}-{}-{}T{}:{}:{}{zone}", s.get(..4).unwrap_or("1970"), part(4, "01"), part(6, "01"), part(8, "00"), part(10, "00"), part(12, "00"))
}

fn clear_metadata(t: &Task) -> Res<Vec<File>> {
    let mut e = Edit::new(&t.doc);
    if let Some(r) = t.doc.trailer().get(b"Info").and_then(|o| o.as_ref()) {
        e.set(r, Object::Null);
    }
    let mut c = e.catalog();
    c.remove(b"Metadata");
    let root = e.root();
    e.set(root, Object::from(c));
    t.rewritten(e)
}

fn set_bookmarks(t: &Task) -> Res<Vec<File>> {
    fn read(t: &Task, list: &[Json], path: &str, depth: u32) -> Res<Vec<Entry>> {
        let count = t.doc.page_count();
        list.iter()
            .enumerate()
            .map(|(i, m)| {
                let path = format!("{path}[{i}]");
                if depth > 60 {
                    return Err(format!("{path} is too deep"));
                }
                let title = m.get("title").and_then(|v| v.as_str()).filter(|s| !s.is_empty()).ok_or_else(|| format!("{path}.title is required"))?;
                let n = m.get("pageNumber").and_then(|v| v.as_num()).filter(|n| n.fract() == 0.0).ok_or_else(|| format!("{path}.pageNumber is required"))?;
                if n < 1.0 {
                    return Err(format!("{path}.pageNumber counts from 1"));
                }
                if n as usize > count {
                    return Err(format!("{path}.pageNumber {n} is past the last page {count}"));
                }
                let page = t.doc.page(n as usize - 1).map_err(|e| e.to_string())?;
                let id = t.doc.page_node(n as usize - 1).ok().and_then(|p| p.id).ok_or("the page is no object of its own")?;
                // To its top as it is seen, as large as the reader has it.
                let place = if page.rotation() == 0 {
                    let b = page.crop_box();
                    let mut v = vec![Object::Ref(id), Object::name(b"XYZ")];
                    v.extend(numbers(&[b.x0, b.y1]).as_array().into_iter().flatten().cloned());
                    v.push(Object::Null);
                    v
                } else {
                    vec![Object::Ref(id), Object::name(b"Fit")]
                };
                let below = read(t, m.get("children").and_then(|c| c.as_arr()).unwrap_or(&[]), &format!("{path}.children"), depth + 1)?;
                Ok(Entry { title: title.to_string(), place: Object::from(place), below })
            })
            .collect()
    }
    let list = read(t, t.options.get("bookmarks").and_then(|b| b.as_arr()).unwrap_or(&[]), "bookmarks", 0)?;
    if list.is_empty() {
        return Err("\"bookmarks\" is empty".into());
    }
    let mut e = Edit::new(&t.doc);
    set_outline(&mut e, list);
    t.updated(e)
}

/// A name that files can have on every system.
fn safe(name: &str) -> String {
    let s: String = name.chars().map(|c| if c < ' ' || matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|') { '_' } else { c }).collect();
    if s.trim_matches(['.', ' ']).is_empty() { "file".into() } else { s }
}

fn media_type(name: &str) -> &'static str {
    match name.rsplit('.').next().unwrap_or("").to_ascii_lowercase().as_str() {
        "xml" => "text/xml",
        "txt" | "log" => "text/plain",
        "csv" => "text/csv",
        "html" | "htm" => "text/html",
        "md" => "text/markdown",
        "json" => "application/json",
        "pdf" => "application/pdf",
        "zip" => "application/zip",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "svg" => "image/svg+xml",
        "docx" => "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
        "xlsx" => "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
        "pptx" => "application/vnd.openxmlformats-officedocument.presentationml.presentation",
        "doc" => "application/msword",
        "xls" => "application/vnd.ms-excel",
        "ppt" => "application/vnd.ms-powerpoint",
        "ods" => "application/vnd.oasis.opendocument.spreadsheet",
        "odt" => "application/vnd.oasis.opendocument.text",
        _ => "application/octet-stream",
    }
}

fn attach(t: &Task) -> Res<Vec<File>> {
    let file = t.asset("file")?;
    let own = file.name.rsplit(['/', '\\']).next().unwrap_or("file");
    let there = files::list(&t.doc);
    let name = files::unused(&safe(t.text("name").filter(|n| !n.is_empty()).unwrap_or(own)), |n| there.iter().any(|f| f.name == n));
    let relationship = t.text("relationship").filter(|r| !r.is_empty());
    if let Some(r) = relationship.filter(|r| !matches!(*r, "Source" | "Data" | "Alternative" | "Supplement" | "Unspecified")) {
        return Err(format!("\"relationship\" must be Source, Data, Alternative, Supplement or Unspecified, got \"{r}\""));
    }
    let mut e = Edit::new(&t.doc);
    let now = pdf_text(&crate::pdf::acrobat::format_pdf_date(crate::js::date::now_ms()));
    let mut params = Dict::new();
    params.set(b"Size", Object::Int(file.data.len() as i64));
    params.set(b"ModDate", now);
    params.set(b"CheckSum", Object::string(&crate::crypt::md5(&file.data)));
    let mut d = Dict::new();
    d.set(b"Type", Object::name(b"EmbeddedFile"));
    d.set(b"Subtype", Object::name(t.text("mimeType").filter(|m| !m.is_empty()).unwrap_or_else(|| media_type(&name)).as_bytes()));
    d.set(b"Params", Object::from(params));
    let data = e.add(packed(d, file.data.to_vec()));
    let mut ef = Dict::new();
    ef.set(b"F", Object::Ref(data));
    ef.set(b"UF", Object::Ref(data));
    let mut spec = Dict::new();
    spec.set(b"Type", Object::name(b"Filespec"));
    spec.set(b"F", pdf_text(&name));
    spec.set(b"UF", pdf_text(&name));
    spec.set(b"EF", Object::from(ef));
    if let Some(r) = relationship {
        spec.set(b"AFRelationship", Object::name(r.as_bytes()));
    }
    let spec = Object::Ref(e.add(Object::from(spec)));
    let mut catalog = e.catalog();
    if relationship.is_some() {
        let mut all = e.resolve(catalog.get(b"AF").unwrap_or(&Object::Null)).as_array().map(|a| a.to_vec()).unwrap_or_default();
        all.push(spec.clone());
        catalog.set(b"AF", Object::from(all));
    }
    files::store(&mut e, &mut catalog, there.into_iter().map(|f| (f.name, f.spec)).chain([(name, spec)]).collect());
    let root = e.root();
    e.set(root, Object::from(catalog));
    t.updated(e)
}

fn listed<'a>(all: &'a [files::Attached], name: &str) -> Res<&'a files::Attached> {
    all.iter().find(|f| f.name == name).ok_or_else(|| {
        let names: Vec<String> = all.iter().map(|f| format!("\"{}\"", f.name)).collect();
        format!("no file \"{name}\" is attached; there {}", if names.is_empty() { "are none".into() } else { format!("is {}", names.join(", ")) })
    })
}

fn detach(t: &Task) -> Res<Vec<File>> {
    let all = files::list(&t.doc);
    let gone = listed(&all, t.text("name").unwrap_or(""))?;
    let mut e = Edit::new(&t.doc);
    let mut catalog = e.catalog();
    if let Object::Array(a) = e.resolve(catalog.get(b"AF").unwrap_or(&Object::Null)) {
        let left: Vec<Object> = a.iter().filter(|o| o.as_ref().is_none() || o.as_ref() != gone.spec.as_ref()).cloned().collect();
        if left.is_empty() {
            catalog.remove(b"AF");
        } else {
            catalog.set(b"AF", Object::from(left));
        }
    }
    files::store(&mut e, &mut catalog, all.iter().filter(|f| f.name != gone.name).map(|f| (f.name.clone(), f.spec.clone())).collect());
    let root = e.root();
    e.set(root, Object::from(catalog));
    t.updated(e)
}

fn extract(t: &Task) -> Res<Vec<File>> {
    let all = files::list(&t.doc);
    let which: Vec<&files::Attached> = match t.text("name").filter(|n| !n.is_empty()) {
        Some(n) => vec![listed(&all, n)?],
        None => all.iter().collect(),
    };
    if which.is_empty() {
        return Err("no files are attached".into());
    }
    let mut out: Vec<File> = Vec::new();
    for f in which {
        let data = files::data(&t.doc, &f.spec).ok_or_else(|| format!("\"{}\" cannot be read", f.name))?;
        let name = files::unused(&format!("{}_{}", t.file.stem(), safe(&f.name)), |n| out.iter().any(|o| o.name == n));
        out.push(File::new(name, data));
    }
    Ok(out)
}

fn encrypt(t: &Task) -> Res<Vec<File>> {
    let word = |n: &str| t.text(n).filter(|w| !w.is_empty());
    let (user, owner) = (word("userPassword"), word("ownerPassword"));
    if user.is_none() && owner.is_none() {
        return Err("\"userPassword\", \"ownerPassword\" or both are needed".into());
    }
    let algorithm = match t.text("algorithm").unwrap_or("aes256") {
        "aes256" | "" => Algorithm::Aes256,
        "aes128" => Algorithm::Aes128,
        "rc4-128" => Algorithm::Rc4,
        "rc4-40" => Algorithm::Rc4Short,
        a => return Err(format!("\"algorithm\" must be aes256, aes128, rc4-128 or rc4-40, got \"{a}\"")),
    };
    let mut may = protect::ALL;
    if let Some(Json::Obj(p)) = t.options.get("permissions") {
        for (k, v) in p {
            let bit = match k.as_str() {
                "print" => protect::PRINT,
                "printHighQuality" => protect::PRINT_WELL,
                "modifyContent" => protect::MODIFY,
                "extractText" => protect::COPY,
                "modifyAnnotations" => protect::ANNOTATE,
                "fillForms" => protect::FILL,
                "assemble" => protect::ASSEMBLE,
                _ => return Err(format!("\"permissions\" has print, printHighQuality, modifyContent, extractText, modifyAnnotations, fillForms and assemble, not \"{k}\"")),
            };
            match v.as_bool() {
                Some(true) => {}
                Some(false) => may &= !bit,
                None => return Err(format!("\"permissions\": \"{k}\" must be true or false")),
            }
        }
    }
    let mut e = Edit::new(&t.doc);
    if algorithm == Algorithm::Aes256 {
        // What says that PDF 1.7 has this kind of encryption.
        let mut c = e.catalog();
        let (at, mut all) = e.sub(&c, b"Extensions");
        let mut adbe = Dict::new();
        adbe.set(b"BaseVersion", Object::name(b"1.7"));
        adbe.set(b"ExtensionLevel", Object::Int(8));
        all.set(b"ADBE", Object::from(adbe));
        e.put(&mut c, b"Extensions", at, all);
        let root = e.root();
        e.set(root, Object::from(c));
    }
    let file = rewrite(e)?;
    Ok(t.same(Seal::new(user.unwrap_or(""), owner, algorithm, may).close(file).map_err(|e| e.to_string())?))
}

fn decrypt(t: &Task) -> Res<Vec<File>> {
    if !t.doc.is_encrypted() {
        return Ok(vec![t.file.clone()]);
    }
    if t.doc.needs_password() && !t.doc.authenticate(t.text("password").unwrap_or("")) {
        return Err(if t.has("password") { "the password is wrong".into() } else { "a \"password\" is needed".into() });
    }
    let mut e = Edit::new(&t.doc);
    if flatten::is_signed(&t.doc) {
        if !t.flag("dropSignatures") {
            return Err(super::SIGNED.into());
        }
        flatten::unsign(&mut e);
    }
    t.rewritten(e)
}

#[cfg(test)]
mod tests {
    use super::super::tests::{one, sample, shape};
    use super::super::{run, Stage};
    use super::*;
    use crate::pdf::document::Document;

    fn open(f: &File) -> Document {
        Document::from_shared(f.data.clone()).unwrap()
    }

    fn list(s: &str) -> Json {
        Json::parse(s).unwrap()
    }

    #[test]
    fn metadata() {
        let packet = "<x:xmpmeta xmlns:x='adobe:ns:meta/'><rdf:RDF xmlns:rdf='http://www.w3.org/1999/02/22-rdf-syntax-ns#'><rdf:Description pdf:Producer=\"Old\" xmp:CreatorTool='Old'><dc:title><rdf:Alt><rdf:li>Old</rdf:li></rdf:Alt></dc:title><dc:titles/></rdf:Description></rdf:RDF></x:xmpmeta>";
        let mut data = sample(1, "/Metadata 600 0 R");
        let at = data.len() - "trailer << /Root 1 0 R /Size 500 >>\n".len();
        data.truncate(at);
        data.extend(format!("600 0 obj\n<< /Type /Metadata /Subtype /XML /Length {} >>\nstream\n{packet}\nendstream\nendobj\ntrailer << /Root 1 0 R /Size 601 >>\n", packet.len()).into_bytes());
        let f = one(Stage::new("set-metadata").with("title", "Ҳисобот & co").with("producer", "New").with("creationDate", "D:20260102030405+05'00'"), &data);
        let d = open(&f);
        assert_eq!((d.info_string("Title").as_deref(), d.info_string("Producer").as_deref()), (Some("Ҳисобот & co"), Some("New")));
        let x = String::from_utf8(d.stream_data(&d.dict_get(&d.catalog(), b"Metadata")).unwrap()).unwrap();
        assert!(!x.contains(">Old<") && !x.contains("\"Old\"") && x.contains("'Old'") && x.contains("<dc:titles/>"), "{x}");
        assert!(x.contains("Ҳисобот &amp; co") && x.contains("<pdf:Producer>New<") && x.contains("2026-01-02T03:04:05+05:00"), "{x}");
        let f = one(Stage::new("clear-metadata"), &f.data);
        assert!(open(&f).info_string("Title").is_none() && !open(&f).catalog().contains(b"Metadata"));
        assert!(!f.data.windows(6).any(|w| w == b"xmpmet"));
        assert!(run(&[Stage::new("set-metadata").with("modDate", "yesterday")], &[File::new("a.pdf", data)]).is_err());
    }

    #[test]
    fn bookmarks() {
        let data = sample(3, "");
        let f = one(Stage::new("set-bookmarks").with("bookmarks", list(r#"[{"title":"Бир","pageNumber":1,"children":[{"title":"Below","pageNumber":3}]},{"title":"Two","pageNumber":2}]"#)), &data);
        let o = crate::pdf::show::outline(&open(&f));
        assert_eq!(o.lines().count(), 3, "{o}");
        assert!(o.contains("Бир") && o.contains("Below") && !o.contains("Page 1"), "{o}");
        for (bad, want) in [("[]", "empty"), (r#"[{"pageNumber":1}]"#, "bookmarks[0].title"), (r#"[{"title":"a","pageNumber":1,"children":[{"title":"b","pageNumber":9}]}]"#, "bookmarks[0].children[0].pageNumber 9 is past the last page 3")] {
            let e = run(&[Stage::new("set-bookmarks").with("bookmarks", list(bad))], &[File::new("a.pdf", data.clone())]).unwrap_err();
            assert!(e.contains(want), "{e}");
        }
    }

    #[test]
    fn attached() {
        let whole = one(Stage::new("select").with("pages", "all"), &sample(1, "")).data;
        let files = [File::new("dir/a.pdf", whole), File::new("x/invoice.xml", *b"<a/>"), File::new("b.txt", *b"text")];
        let stages = [Stage::new("attach").with("file", "x/invoice.xml").with("relationship", "Data"), Stage::new("attach").with("file", "b.txt").with("name", "a:b.txt"), Stage::new("attach").with("file", "x/invoice.xml")];
        let out = run(&stages, &files).unwrap();
        assert!(out[0].data.starts_with(&files[0].data));
        let l = files::list(&open(&out[0]));
        assert_eq!(l.iter().map(|f| (f.name.as_str(), f.mime.as_str(), f.relationship.as_str())).collect::<Vec<_>>(), [("a_b.txt", "text/plain", ""), ("invoice-1.xml", "text/xml", ""), ("invoice.xml", "text/xml", "Data")]);
        let got = run(&[Stage::new("extract-attachments")], &out).unwrap();
        assert_eq!(got.iter().map(|f| (f.name.as_str(), &f.data[..])).collect::<Vec<_>>(), [("a_a_b.txt", &b"text"[..]), ("a_invoice-1.xml", b"<a/>"), ("a_invoice.xml", b"<a/>")]);
        // After another stage the document comes along.
        let left = run(&[Stage::new("detach").with("name", "invoice.xml"), Stage::new("extract-attachments").with("name", "a_b.txt")], &out).unwrap();
        assert_eq!(left.iter().map(|f| f.name.as_str()).collect::<Vec<_>>(), ["dir/a.pdf", "a_a_b.txt"]);
        assert!(!open(&left[0]).catalog().contains(b"AF") && files::list(&open(&left[0])).len() == 2);
        assert!(run(&[Stage::new("detach").with("name", "z")], &out).unwrap_err().contains("\"a_b.txt\""));
        // Merging keeps them all.
        let two = run(&[Stage::new("merge")], &[File::new("1.pdf", out[0].data.clone()), File::new("2.pdf", left[0].data.clone())]).unwrap();
        assert_eq!(files::list(&open(&two[0])).len(), 5);
    }

    #[test]
    fn passwords() {
        let data = sample(2, "");
        let lock = |s: &str| Stage::new("encrypt").with("userPassword", "u").with("ownerPassword", "o").with("algorithm", s).with("permissions", list(r#"{"print":false}"#));
        for a in ["aes256", "aes128", "rc4-128", "rc4-40"] {
            let f = one(lock(a), &data);
            assert!(open(&f).needs_password());
            assert!(run(&[Stage::new("rotate").with("angle", 90)], &[f.clone()]).unwrap_err().contains("encrypted"));
            assert!(run(&[Stage::new("decrypt").with("password", "x")], &[f.clone()]).unwrap_err().contains("wrong"));
            let out = run(&[Stage::new("decrypt").with("password", "u"), Stage::new("select").with("pages", "2")], &[f]).unwrap();
            assert!(!open(&out[0]).is_encrypted() && shape(&out[0]) == [1]);
        }
        // Without a password to open it; an update stays encrypted, writing
        // it anew has to be asked for.
        let f = one(Stage::new("encrypt").with("ownerPassword", "o"), &data);
        assert!(open(&f).is_encrypted() && !open(&f).needs_password());
        let r = one(Stage::new("rotate").with("angle", 90), &f.data);
        assert!(open(&r).is_encrypted() && open(&r).page(0).unwrap().rotation() == 90);
        assert!(run(&[Stage::new("select").with("pages", "1")], &[f]).unwrap_err().contains("decrypt"));
        assert!(run(&[Stage::new("encrypt")], &[File::new("a.pdf", data.clone())]).is_err());
        assert!(run(&[lock("aes256"), Stage::new("rotate").with("angle", 90)], &[File::new("a.pdf", data)]).unwrap_err().contains("cannot follow encrypt"));
    }
}
