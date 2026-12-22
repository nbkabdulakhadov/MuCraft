//! Filling forms, taking content out, text, and signatures.

use super::{need, opt, File, Json, Kind, Op, Res, Run, Task, DROP};
use super::Effect::{Reads, Rewrites, Updates};
use crate::crypt::keys::load_identity;
use crate::geom::Rect;
use crate::pdf::label::shown;
use crate::pdf::redact::{redact as take_out, rect_quad, Area, ImageMode, LineArt, RedactOptions};
use crate::pdf::sign::{sign as sign_document, timestamp as stamp_document, SignOptions};
use crate::pdf::writer::SaveMode;
use crate::pdf::forms;
use crate::text::markdown::Which;
use crate::text::{arrange_text, TextDevice};

pub const OPS: &[Op] = &[
    Op {
        name: "set-form",
        help: "fills the fields of a form",
        effect: Updates,
        opts: &[need("fields", Kind::Object, "{\"name\": \"value\"}; of a list that selects several also [\"a\", \"b\"]")],
        run: Run::Each(set_form),
    },
    Op {
        name: "redact",
        help: "takes what is under rectangles out of the file",
        effect: Rewrites,
        opts: &[need("regions", Kind::List, "[{\"page\": 1, \"x\": 72, \"y\": 72, \"width\": 100, \"height\": 20}, …]"), DROP],
        run: Run::Each(redact),
    },
    Op {
        name: "extract-text",
        help: "writes the text of pages",
        effect: Reads,
        opts: &[
            opt("pages", Kind::Pages, "the pages to read (all)"),
            opt("format", Kind::Text, "text or markdown (text)"),
            opt("invisible", Kind::Flag, "also text that does not show, as under scans"),
            opt("artifacts", Kind::Flag, "also headers, footers and stamps that the file marks as such"),
            opt("annotations", Kind::Flag, "also the text of annotations"),
        ],
        run: Run::Each(extract_text),
    },
    Op {
        name: "sign",
        help: "signs a file with a certificate",
        effect: Updates,
        opts: &[
            need("certificate", Kind::File, "a PKCS#12 file, or a certificate as PEM"),
            opt("key", Kind::File, "the private key that goes with a PEM certificate"),
            opt("certificatePassword", Kind::Text, "the password of the certificate or the key"),
            opt("reason", Kind::Text, "why it is signed"),
            opt("location", Kind::Text, "where"),
            opt("contactInfo", Kind::Text, "how to reach who signs"),
            opt("name", Kind::Text, "who signs"),
            opt("pades", Kind::Flag, "as eIDAS wants it"),
            opt("timestampUrl", Kind::Text, "an authority for time stamps"),
            opt("image", Kind::File, "an image that shows as the signature"),
            opt("page", Kind::Integer, "the page that it shows on (1)"),
            opt("x", Kind::Number, "points from the left of the page"),
            opt("y", Kind::Number, "points from the bottom of the page"),
            opt("width", Kind::Number, "points; without it nothing shows"),
            opt("height", Kind::Number, "points"),
        ],
        run: Run::Each(sign),
    },
    Op { name: "timestamp", help: "adds a time stamp for the whole document", effect: Updates, opts: &[need("timestampUrl", Kind::Text, "the authority's address")], run: Run::Each(timestamp) },
];

fn set_form(t: &Task) -> Res<Vec<File>> {
    let Some(Json::Obj(given)) = t.options.get("fields") else { return Err("\"fields\" must be an object".into()) };
    let all = forms::fields(&t.doc);
    let mut values = Vec::new();
    for (name, v) in given {
        let Some(f) = all.iter().find(|f| f.name == *name) else {
            let names: Vec<&str> = all.iter().map(|f| f.name.as_str()).collect();
            return Err(if names.is_empty() { "the document has no form".into() } else { format!("there is no field \"{name}\"; the fields are {}", names.join(", ")) });
        };
        let text = match v {
            Json::Str(s) => s.clone(),
            Json::Bool(b) => (if *b { f.options.first().map_or("Yes", |o| o.as_str()) } else { "Off" }).to_string(),
            Json::Num(_) => v.to_string(),
            Json::Arr(a) if f.kind == "Ch" => a.iter().filter_map(|v| v.as_str()).collect::<Vec<_>>().join(", "),
            _ => return Err(format!("the value of \"{name}\" must be a string")),
        };
        // A combo that can be written in takes anything.
        let free = f.kind == "Ch" && f.flags & (1 << 18) != 0;
        let one_of = f.kind == "Ch" && !free || f.kind == "Btn" && text != "Off";
        let parts: Vec<&str> = if matches!(v, Json::Arr(_)) { text.split(", ").collect() } else { vec![&text] };
        if one_of && !f.options.is_empty() {
            if let Some(p) = parts.iter().find(|p| !p.is_empty() && !f.options.iter().any(|o| o == *p)) {
                return Err(format!("value the form field cannot hold: \"{p}\" for field \"{name}\": \"{p}\" is none of its options: {}", f.options.join(", ")));
            }
        }
        values.push((name.clone(), text));
    }
    Ok(t.same(forms::fill(&t.doc, &values, SaveMode::Incremental).map_err(|e| e.to_string())?))
}

fn redact(t: &Task) -> Res<Vec<File>> {
    let mut areas = Vec::new();
    for (i, r) in t.options.get("regions").and_then(|r| r.as_arr()).unwrap_or(&[]).iter().enumerate() {
        let get = |n: &str| r.get(n).and_then(|v| v.as_num()).map(|v| v as f32).ok_or_else(|| format!("regions[{i}].{n} must be a number"));
        let page = get("page")?;
        if page < 1.0 || page as usize > t.doc.page_count() {
            return Err(format!("regions[{i}].page {page} is not a page of the document"));
        }
        let (x, y, w, h) = (get("x")?, get("y")?, get("width")?, get("height")?);
        if w <= 0.0 || h <= 0.0 {
            return Err(format!("regions[{i}] must have a width and a height greater than 0"));
        }
        let p = t.doc.page(page as usize - 1).map_err(|e| e.to_string())?;
        let back = shown(&p).invert().ok_or("an empty page")?;
        areas.push(Area { page: page as usize - 1, quads: vec![rect_quad(back.transform_rect(&Rect::new(x, y, x + w, y + h)))], ..Default::default() });
    }
    if areas.is_empty() {
        return Err("\"regions\" is empty".into());
    }
    let opts = RedactOptions { boxes: false, images: ImageMode::Pixels, line_art: LineArt::Touched, ..Default::default() };
    Ok(t.same(take_out(&t.doc, &areas, &opts).map_err(|e| e.to_string())?))
}

fn extract_text(t: &Task) -> Res<Vec<File>> {
    let (invisible, artifacts, notes) = (t.flag("invisible"), t.flag("artifacts"), t.flag("annotations"));
    let pages = t.pages("pages")?;
    match t.text("format").unwrap_or("text") {
        "text" | "" => {}
        "markdown" => {
            let text = crate::text::markdown::of_pdf(&t.doc, &pages, 0, Which { invisible, artifacts, annotations: notes });
            return Ok(vec![File::new(format!("{}.md", t.file.stem()), text.into_bytes())]);
        }
        f => return Err(format!("\"format\" must be text or markdown, got \"{f}\"")),
    }
    let texts = crate::codec::par_map(&pages, |p| {
        let Ok(page) = t.doc.page(*p) else { return String::new() };
        let mut dev = TextDevice::default();
        (dev.visible_only, dev.no_artifacts) = (!invisible, !artifacts);
        crate::render::run_page(&page, &mut dev, page.base_transform(), notes);
        arrange_text(&dev.chars)
    });
    let all: String = texts.iter().map(|t| format!("{}\n\u{c}", t.trim_end_matches('\n'))).collect();
    Ok(vec![File::new(format!("{}.txt", t.file.stem()), all.into_bytes())])
}

fn sign(t: &Task) -> Res<Vec<File>> {
    let cert = t.asset("certificate")?;
    let key = if t.has("key") { Some(t.asset("key")?) } else { None };
    let id = load_identity(&cert.data, key.map(|k| &k.data[..]), t.text("certificatePassword"))?;
    let text = |n: &str| t.text(n).filter(|v| !v.is_empty()).map(|v| v.to_string());
    let page = t.number("page").unwrap_or(1.0);
    if page < 1.0 || page as usize > t.doc.page_count() {
        return Err(format!("there is no page {page}"));
    }
    let rect = match (t.number("width"), t.number("height")) {
        (Some(w), Some(h)) if w > 0.0 && h > 0.0 => {
            let (x, y) = (t.number("x").unwrap_or(0.0), t.number("y").unwrap_or(0.0));
            let p = t.doc.page(page as usize - 1).map_err(|e| e.to_string())?;
            Some(shown(&p).invert().ok_or("an empty page")?.transform_rect(&Rect::new(x, y, x + w, y + h)))
        }
        _ => None,
    };
    let opts = SignOptions {
        page: page as usize - 1,
        rect,
        reason: text("reason"),
        location: text("location"),
        contact: text("contactInfo"),
        name: text("name"),
        pades: t.flag("pades"),
        tsa: text("timestampUrl"),
        image: if t.has("image") { Some(t.asset("image")?.data.clone()) } else { None },
        ..Default::default()
    };
    Ok(t.same(sign_document(&t.doc, &id, &opts).map_err(|e| e.to_string())?))
}

fn timestamp(t: &Task) -> Res<Vec<File>> {
    let opts = SignOptions { tsa: t.text("timestampUrl").map(|s| s.to_string()), ..Default::default() };
    Ok(t.same(stamp_document(&t.doc, &opts).map_err(|e| e.to_string())?))
}

#[cfg(test)]
mod tests {
    use super::super::tests::{one, sample};
    use super::super::{run, Stage};
    use super::*;
    use crate::pdf::document::Document;

    #[test]
    fn filled_taken_out_and_read() {
        let data = sample(2, "");
        let f = one(Stage::new("set-form").with("fields", Json::parse(r#"{"field1":"Янги","field0":"b"}"#).unwrap()), &data);
        let d = Document::from_shared(f.data.clone()).unwrap();
        assert_eq!(forms::fields(&d).iter().map(|f| f.value.clone()).collect::<Vec<_>>(), ["b", "Янги"]);
        let e = run(&[Stage::new("set-form").with("fields", Json::parse(r#"{"x":"b"}"#).unwrap())], &[File::new("a.pdf", data.clone())]).unwrap_err();
        assert!(e.contains("field0, field1"), "{e}");

        let text = |s: Stage, data: &[u8]| String::from_utf8(one(s, data).data.to_vec()).unwrap();
        assert_eq!(text(Stage::new("extract-text"), &data), "page 0\n\u{c}page 1\n\u{c}");
        assert_eq!(text(Stage::new("extract-text").with("format", "markdown"), &data), "# page 0\n\n# page 1\n");
        assert_eq!(text(Stage::new("extract-text").with("pages", "2,1"), &data), "page 1\n\u{c}page 0\n\u{c}");
        let stamped = one(Stage::new("stamp-text").with("text", "SEAL").with("y", 50), &data);
        assert!(!text(Stage::new("extract-text"), &stamped.data).contains("SEAL"));
        assert!(text(Stage::new("extract-text").with("artifacts", true), &stamped.data).contains("SEAL"));

        let gone = one(Stage::new("redact").with("regions", Json::parse(r#"[{"page":2,"x":5,"y":95,"width":90,"height":20}]"#).unwrap()), &data);
        assert_eq!(text(Stage::new("extract-text"), &gone.data).trim_end(), "page 0");
    }
}
