//! What the tools of MuPDF (mutool extract, poster, show, verify and the
//! like) do to a file, as operations.

use super::read::object;
use super::{opt, File, Json, Kind, Op, Res, Run, Task};
use super::Effect::{Reads, Rewrites, Updates};
use crate::crypt::x509::{format_time, system_anchors, Trust};
use crate::pdf::show;
use crate::pdf::signature::{verify_with, Status, VerifyOptions};

pub const OPS: &[Op] = &[
    Op { name: "extract-images", help: "writes the images of the pages as files of their own", effect: Reads, opts: &[opt("pages", Kind::Pages, "only of these pages")], run: Run::Each(images) },
    Op { name: "extract-fonts", help: "writes the fonts that the file has in it as files of their own", effect: Reads, opts: &[opt("pages", Kind::Pages, "only of these pages")], run: Run::Each(fonts) },
    Op {
        name: "poster",
        help: "cuts each page into pieces that are pages of their own, to be printed and put together",
        effect: Rewrites,
        opts: &[
            opt("across", Kind::Integer, "pieces side by side (2)"),
            opt("down", Kind::Integer, "pieces one above the other (2)"),
            opt("overlap", Kind::Number, "points that pieces have of the next one (0)"),
            opt("pages", Kind::Pages, "only these pages"),
        ],
        run: Run::Each(poster),
    },
    Op { name: "verify", help: "checks the signatures: a JSON file of what each says and whether it holds", effect: Reads, opts: &[], run: Run::Each(verify) },
    Op { name: "ltv", help: "adds what checks the signatures later on: the certificates and their revocation answers", effect: Updates, opts: &[], run: Run::Each(ltv) },
    Op {
        name: "show",
        help: "the objects of the file as text, as mutool show has them",
        effect: Reads,
        opts: &[opt("what", Kind::Text, "trailer (as without it), xref, pages, outline, grep, an object's number or a path such as pages/1/Resources")],
        run: Run::Each(show_objects),
    },
];

fn taken(t: &Task, kind: &str) -> Res<Vec<File>> {
    let all = t.pages("pages")?;
    let pages = (all.len() < t.doc.page_count()).then_some(all);
    let found = std::sync::Mutex::new(Vec::new());
    crate::pdf::extract::extract(&t.doc, pages.as_deref(), &|i| {
        if i.kind == kind {
            found.lock().unwrap_or_else(|e| e.into_inner()).push(i);
        }
    });
    let mut found = found.into_inner().unwrap_or_else(|e| e.into_inner());
    found.sort_by_key(|i| (i.object, i.inline));
    if found.is_empty() {
        return Err(format!("the file has no {kind}s{}", if pages.is_some() { " on these pages" } else { "" }));
    }
    Ok(found.into_iter().map(|i| File::new(format!("{}_{}", t.file.stem(), i.name()), i.data)).collect())
}

fn images(t: &Task) -> Res<Vec<File>> {
    taken(t, "image")
}

fn fonts(t: &Task) -> Res<Vec<File>> {
    taken(t, "font")
}

fn poster(t: &Task) -> Res<Vec<File>> {
    let count = |name: &str| match t.number(name) {
        None => Ok(2),
        Some(n) if (1.0..=100.0).contains(&n) && n.fract() == 0.0 => Ok(n as usize),
        Some(_) => Err(format!("\"{name}\" must be a whole number from 1 to 100")),
    };
    let (across, down) = (count("across")?, count("down")?);
    let overlap = t.number("overlap").unwrap_or(0.0);
    if !(0.0..=1000.0).contains(&overlap) {
        return Err("\"overlap\" must be from 0 to 1000 points".into());
    }
    let pages = t.pages("pages")?;
    let leaves = crate::pdf::pages::poster(&t.doc, &pages, across, down, overlap).map_err(|e| e.to_string())?;
    let out = crate::pdf::pages::arrange(&t.doc, &leaves, Default::default()).map_err(|e| e.to_string())?;
    Ok(t.same(out.into_vec()))
}

/// The signatures of a document and whether they hold, as JSON.
pub fn signatures(d: &crate::pdf::document::Document) -> Json {
    let opts = VerifyOptions { anchors: system_anchors(), online: false };
    let status = |s: &Status| match s {
        Status::Valid => "valid".to_string(),
        Status::DigestMismatch => "changed after signing".to_string(),
        Status::BadSignature => "the signature does not hold".to_string(),
        Status::Unsupported(w) => format!("cannot be checked: {w}"),
        Status::Invalid(w) => format!("broken: {w}"),
    };
    let trust = |t: &Trust| match t {
        Trust::Trusted { anchor } => object(vec![("trusted", true.into()), ("anchor", anchor.clone().into())]),
        Trust::Untrusted(why) => object(vec![("trusted", false.into()), ("why", why.clone().into())]),
    };
    let text = |v: &Option<String>| v.clone().map_or(Json::Null, Json::from);
    Json::Arr(
        verify_with(d, &opts)
            .iter()
            .map(|s| {
                let mut v = object(vec![
                    ("field", s.field.clone().into()),
                    ("kind", s.kind.clone().into()),
                    ("subFilter", s.sub_filter.clone().into()),
                    ("signer", s.signer.clone().into()),
                    ("issuer", s.issuer.clone().into()),
                    ("signingTime", text(&s.signing_time)),
                    ("reason", text(&s.reason)),
                    ("location", text(&s.location)),
                    ("digest", s.digest_algorithm.clone().into()),
                    ("key", s.key.clone().into()),
                    ("status", status(&s.status).into()),
                    ("valid", (s.status == Status::Valid).into()),
                    ("coversWholeFile", s.covers_whole_file.into()),
                    ("certificate", trust(&s.trust)),
                ]);
                if let Some(ts) = &s.timestamp {
                    v.set("timestamp", object(vec![("status", status(&ts.status).into()), ("time", text(&ts.time)), ("authority", ts.tsa.clone().into()), ("certificate", trust(&ts.trust))]));
                }
                let revoked = |r: &crate::crypt::revocation::RevStatus| {
                    use crate::crypt::revocation::RevStatus::*;
                    match r {
                        Good { source, at } => object(vec![("status", "good".into()), ("source", (*source).into()), ("at", format_time(*at).into())]),
                        Revoked { source, at } => object(vec![("status", "revoked".into()), ("source", (*source).into()), ("at", format_time(*at).into())]),
                        Unknown(why) => object(vec![("status", "unknown".into()), ("why", why.clone().into())]),
                    }
                };
                v.set("revocation", Json::Arr(s.revocation.iter().map(|(who, r)| object(vec![("certificate", who.clone().into()), ("answer", revoked(r))])).collect()));
                if let Some(level) = s.certification {
                    v.set("certification", Json::Num(level as f64));
                }
                let c = &s.changes;
                v.set(
                    "changesAfter",
                    object(vec![("formFields", c.form_fields.into()), ("signatures", c.signatures.into()), ("annotations", c.annotations.into()), ("validationData", c.dss.into()), ("other", Json::Arr(c.other.iter().map(|o| o.clone().into()).collect()))]),
                );
                if let Some(p) = s.changes_permitted {
                    v.set("changesPermitted", p.into());
                }
                v
            })
            .collect(),
    )
}

/// The size, boxes and turn of each page, as JSON.
pub fn pages(d: &crate::pdf::document::Document) -> Json {
    let rect = |r: crate::geom::Rect| Json::Arr([r.x0, r.y0, r.x1, r.y1].map(|v| Json::Num((v as f64 * 1000.0).round() / 1000.0)).to_vec());
    Json::Arr(
        (0..d.page_count())
            .map(|i| match d.page(i) {
                Ok(p) => {
                    let (w, h) = p.size();
                    let num = |v: f32| Json::Num((v as f64 * 1000.0).round() / 1000.0);
                    object(vec![("page", (i + 1).into()), ("width", num(w)), ("height", num(h)), ("rotation", Json::Num(p.rotation() as f64)), ("mediaBox", rect(p.media_box())), ("cropBox", rect(p.crop_box())), ("userUnit", num(p.user_unit()))])
                }
                Err(e) => object(vec![("page", (i + 1).into()), ("error", e.to_string().into())]),
            })
            .collect(),
    )
}

fn verify(t: &Task) -> Res<Vec<File>> {
    Ok(vec![File::new(format!("{}_signatures.json", t.file.stem()), signatures(&t.doc).to_string().into_bytes())])
}

fn ltv(t: &Task) -> Res<Vec<File>> {
    Ok(t.same(crate::pdf::sign::add_validation_data(&t.doc, &system_anchors()).map_err(|e| e.to_string())?))
}

fn show_objects(t: &Task) -> Res<Vec<File>> {
    let d = &t.doc;
    let what = t.text("what").filter(|w| !w.is_empty()).unwrap_or("trailer");
    let text = match what {
        "xref" => show::table(d),
        "outline" => show::outline(d),
        "grep" => show::lines(d),
        "pages" => (0..d.page_count()).map(|i| show::boxes(d, i)).collect(),
        path => {
            let o = show::find(d, path).map(|o| d.resolve(&o)).filter(|o| !o.is_null()).ok_or_else(|| format!("the file has no {path}"))?;
            let mut s = show::pretty(&o) + "\n";
            if let Some(st) = o.as_stream() {
                let data = d.decode_stream(st).map_err(|e| format!("{path}: {e}"))?;
                s.push_str("stream\n");
                s.push_str(&String::from_utf8_lossy(&data));
                s.push_str("\nendstream\n");
            }
            s
        }
    };
    let name = what.replace(['/', '\\'], "_");
    Ok(vec![File::new(format!("{}_{name}.txt", t.file.stem()), text.into_bytes())])
}

#[cfg(test)]
mod tests {
    use super::super::tests::{one, sample};
    use super::super::{run, File, Json, Stage};
    use crate::pdf::document::Document;

    /// A page with an image of 2 x 2 gray pixels.
    fn with_image() -> Vec<u8> {
        let mut s = String::from("%PDF-1.7\n");
        for o in [
            "1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n",
            "2 0 obj\n<< /Type /Pages /Kids [3 0 R] /Count 1 >>\nendobj\n",
            "3 0 obj\n<< /Type /Page /Parent 2 0 R /MediaBox [0 0 100 100] /Resources << /XObject << /I 4 0 R >> >> /Contents 5 0 R >>\nendobj\n",
            "4 0 obj\n<< /Type /XObject /Subtype /Image /Width 2 /Height 2 /ColorSpace /DeviceGray /BitsPerComponent 8 /Length 4 >>\nstream\n\x10\x30\x50\x70\nendstream\nendobj\n",
            "5 0 obj\n<< /Length 25 >>\nstream\nq 80 0 0 80 10 10 cm /I Do Q\nendstream\nendobj\n",
        ] {
            s += o;
        }
        s += "trailer << /Root 1 0 R /Size 6 >>\n";
        s.into_bytes()
    }

    fn pdf(f: &File) -> Document {
        Document::from_shared(f.data.clone()).unwrap()
    }

    #[test]
    fn images_and_fonts_taken_out() {
        let got = run(&[Stage::new("extract-images")], &[File::new("a.pdf", with_image())]).unwrap();
        assert_eq!(got.len(), 1);
        assert!(got[0].name.starts_with("a_") && got[0].data.len() > 4, "{}", got[0].name);
        // Helvetica is not in the file.
        assert!(run(&[Stage::new("extract-fonts")], &[File::new("a.pdf", sample(2, ""))]).unwrap_err().contains("no fonts"));
        assert!(run(&[Stage::new("extract-images").with("pages", "2")], &[File::new("a.pdf", sample(2, ""))]).unwrap_err().contains("on these pages"));
    }

    #[test]
    fn posters() {
        let d = pdf(&one(Stage::new("poster").with("across", Json::Num(2.0)).with("down", Json::Num(3.0)), &sample(2, "")));
        assert_eq!(d.page_count(), 12);
        let (w, h) = d.page(0).unwrap().size();
        assert!((w - 50.0).abs() < 0.01 && (h - 200.0 / 3.0).abs() < 0.01, "{w} x {h}");
        assert!(run(&[Stage::new("poster").with("across", Json::Num(0.5))], &[File::new("a.pdf", sample(1, ""))]).unwrap_err().contains("whole number"));
    }

    #[test]
    fn signatures_objects_and_validation_data() {
        let v = one(Stage::new("verify"), &sample(1, ""));
        assert_eq!((v.name.as_str(), &v.data[..]), ("a_signatures.json", &b"[]"[..]));
        let d = Document::from_shared(sample(2, "").into()).unwrap();
        assert_eq!(super::pages(&d).to_string(), r#"[{"page":1,"width":100,"height":200,"rotation":0,"mediaBox":[0,0,100,200],"cropBox":[0,0,100,200],"userUnit":1},{"page":2,"width":101,"height":200,"rotation":0,"mediaBox":[0,0,101,200],"cropBox":[0,0,101,200],"userUnit":1}]"#);
        let text = |what: &str| String::from_utf8(one(Stage::new("show").with("what", what), &sample(2, "")).data.to_vec()).unwrap();
        assert!(text("trailer").contains("/Root"));
        assert!(text("1").contains("/Catalog"));
        assert!(text("pages/1/Contents").contains("(page 0) Tj"));
        assert!(text("pages").contains("page 2:"));
        assert!(run(&[Stage::new("show").with("what", "77")], &[File::new("a.pdf", sample(1, ""))]).unwrap_err().contains("no 77"));
        assert_eq!(pdf(&one(Stage::new("ltv"), &sample(2, ""))).page_count(), 2);
    }

    #[test]
    fn pages_in_all_formats() {
        let data = sample(2, "");
        let all = |format: &str| run(&[Stage::new("render").with("format", format).with("dpi", Json::Num(36.0))], &[File::new("a.pdf", data.clone())]).unwrap();
        for (format, starts) in [("webp", &b"RIFF"[..]), ("ppm", b"P6"), ("pgm", b"P5"), ("pbm", b"P4"), ("pam", b"P7")] {
            let got = all(format);
            assert_eq!(got.len(), 2, "{format}");
            assert!(got[0].data.starts_with(starts) && got[1].name == format!("a_2.{format}"), "{format}: {}", got[1].name);
        }
        let svg = all("svg");
        assert!(svg.len() == 2 && String::from_utf8_lossy(&svg[0].data).contains("<svg"));
        for format in ["html", "xhtml", "stext", "stext.json"] {
            let got = all(format);
            let text = String::from_utf8_lossy(&got[0].data);
            assert!(got.len() == 1 && got[0].name == format!("a.{format}") && text.contains("page 0") && text.contains("page 1"), "{format}: {text}");
        }
        assert!(run(&[Stage::new("render").with("format", "png").with("quality", Json::Num(50.0))], &[File::new("a.pdf", data)]).unwrap_err().contains("jpeg and webp only"));
    }
}
