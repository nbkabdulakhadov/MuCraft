//! Pages chosen, joined, turned and cut.

use super::{asset, need, opt, pages_of, rewrite, File, Json, Kind, Op, Res, Run, Task, DROP};
use super::Effect::{Rewrites, Updates};
use crate::geom::Rect;
use crate::pdf::document::Document;
use crate::pdf::edit::Edit;
use crate::pdf::object::Object;
use crate::pdf::pages::{gather, numbers, Leaf};
use crate::render::{render_page, RenderOptions};

pub const OPS: &[Op] = &[
    Op {
        name: "merge",
        help: "appends files into one",
        effect: Rewrites,
        opts: &[opt("fileBookmarks", Kind::Object, "a bookmark for each file with its own below; {\"label\": [\"title\", \"filename\"], \"labels\": {\"a.pdf\": \"A\"}}"), DROP],
        run: Run::All(merge),
    },
    Op {
        name: "split",
        help: "cuts a file into several",
        effect: Rewrites,
        opts: &[opt("every", Kind::Integer, "cut after so many pages"), opt("ranges", Kind::List, "a file for each of these selections of pages"), DROP],
        run: Run::Each(split),
    },
    Op { name: "select", help: "keeps pages, in the order given", effect: Rewrites, opts: &[need("pages", Kind::Pages, "the pages to keep"), DROP], run: Run::Each(select) },
    Op { name: "delete", help: "takes pages out", effect: Rewrites, opts: &[need("pages", Kind::Pages, "the pages to take out"), DROP], run: Run::Each(delete) },
    Op {
        name: "insert",
        help: "puts pages of another file in",
        effect: Rewrites,
        opts: &[need("source", Kind::File, "the other PDF file"), opt("at", Kind::Integer, "after this page; 0 (as without it) before the first"), opt("sourcePages", Kind::Pages, "its pages (all)"), DROP],
        run: Run::Each(insert),
    },
    Op {
        name: "rotate",
        help: "sets how pages are turned",
        effect: Updates,
        opts: &[need("angle", Kind::Integer, "degrees clockwise, a multiple of 90"), opt("pages", Kind::Pages, "the pages to turn (all)")],
        run: Run::Each(rotate),
    },
    Op {
        name: "crop",
        help: "cuts the edges of pages off",
        effect: Updates,
        opts: &[
            opt("margins", Kind::List, "what to cut off in points: one number, or top, right, bottom, left"),
            opt("box", Kind::List, "what to keep in points as the page is seen: left, bottom, width, height"),
            opt("auto", Kind::Flag, "cut the empty edges off"),
            opt("padding", Kind::Number, "points of the empty edges that stay (0)"),
            opt("pages", Kind::Pages, "the pages to cut (all)"),
        ],
        run: Run::Each(crop),
    },
];

fn merge(all: &[Task]) -> Res<File> {
    let docs: Vec<&Document> = all.iter().map(|t| &t.doc).collect();
    let leaves: Vec<Leaf> = docs.iter().enumerate().flat_map(|(doc, d)| (0..d.page_count()).map(move |p| Leaf { doc, ..Leaf::copy(p) })).collect();
    let marks = all[0].options.get("fileBookmarks").filter(|v| **v != Json::Null);
    let titles = marks.map(|m| titles(all, m)).transpose()?;
    let e = gather(&docs, &leaves, titles.as_deref()).map_err(|e| e.to_string())?;
    Ok(File::new(all[0].file.name.clone(), rewrite(e)?))
}

/// The bookmark of each file: what is said for it, or its title, or its name.
fn titles(all: &[Task], how: &Json) -> Res<Vec<String>> {
    let labels = how.get("labels").cloned().unwrap_or_default();
    if let Json::Obj(l) = &labels {
        let files: Vec<File> = all.iter().map(|t| t.file.clone()).collect();
        l.iter().try_for_each(|(n, _)| asset(&files, "labels", n).map(|_| ()))?;
    }
    let by_name = how.get("label").and_then(|l| l.as_arr()).is_some_and(|l| l.first().and_then(|v| v.as_str()) == Some("filename"));
    Ok(all
        .iter()
        .map(|t| {
            let given = labels.get(&t.file.name).and_then(|v| v.as_str()).map(|s| s.to_string());
            let title = || t.doc.info_string("Title").filter(|s| !by_name && !s.trim().is_empty());
            given.or_else(title).unwrap_or_else(|| t.file.stem().to_string())
        })
        .collect())
}

/// A new file with some pages.
fn part(t: &Task, pages: &[usize]) -> Res<Vec<u8>> {
    let leaves: Vec<Leaf> = pages.iter().map(|p| Leaf::copy(*p)).collect();
    rewrite(gather(&[&t.doc], &leaves, None).map_err(|e| e.to_string())?)
}

fn split(t: &Task) -> Res<Vec<File>> {
    let count = t.doc.page_count();
    let parts: Vec<Vec<usize>> = match (t.number("every"), t.options.get("ranges").and_then(|v| v.as_arr())) {
        (Some(n), None) if n >= 1.0 => (0..count).collect::<Vec<_>>().chunks(n as usize).map(|c| c.to_vec()).collect(),
        (Some(_), None) => return Err("\"every\" must be at least 1".into()),
        (None, Some(r)) if !r.is_empty() => r.iter().map(|r| pages_of(Some(r), count, "ranges")).collect::<Res<_>>()?,
        _ => return Err("one of \"every\" and \"ranges\" is needed".into()),
    };
    parts.iter().enumerate().map(|(i, p)| Ok(File::new(format!("{}_{i}.pdf", t.file.stem()), part(t, p)?))).collect()
}

fn select(t: &Task) -> Res<Vec<File>> {
    Ok(t.same(part(t, &t.pages("pages")?)?))
}

fn delete(t: &Task) -> Res<Vec<File>> {
    let out = t.pages("pages")?;
    let left: Vec<usize> = (0..t.doc.page_count()).filter(|p| !out.contains(p)).collect();
    if left.is_empty() {
        return Err("no page would be left".into());
    }
    Ok(t.same(part(t, &left)?))
}

fn insert(t: &Task) -> Res<Vec<File>> {
    let other = t.other("source")?;
    let at = t.number("at").unwrap_or(0.0);
    let count = t.doc.page_count();
    if at < 0.0 || at as usize > count {
        return Err(format!("\"at\" must be from 0 to {count}"));
    }
    let new = pages_of(t.options.get("sourcePages"), other.page_count(), "sourcePages")?;
    let mut leaves: Vec<Leaf> = (0..count).map(Leaf::copy).collect();
    leaves.splice(at as usize..at as usize, new.into_iter().map(|p| Leaf { doc: 1, ..Leaf::copy(p) }));
    t.rewritten(gather(&[&t.doc, &other], &leaves, None).map_err(|e| e.to_string())?)
}

fn rotate(t: &Task) -> Res<Vec<File>> {
    let angle = t.number("angle").unwrap_or(0.0) as i64;
    if angle % 90 != 0 {
        return Err("\"angle\" must be a multiple of 90".into());
    }
    let mut e = Edit::new(&t.doc);
    for p in t.pages("pages")? {
        let (r, mut d) = e.page(p).ok_or("the page cannot be changed")?;
        d.set(b"Rotate", Object::Int(angle.rem_euclid(360)));
        e.set(r, Object::from(d));
    }
    t.updated(e)
}

fn crop(t: &Task) -> Res<Vec<File>> {
    let list = |name: &str| -> Option<Vec<f32>> { Some(t.options.get(name)?.as_arr()?.iter().filter_map(|v| v.as_num().map(|v| v as f32)).collect()) };
    let margins = match list("margins").as_deref() {
        None => None,
        Some([m]) => Some([*m; 4]),
        Some([a, b, c, d]) => Some([*a, *b, *c, *d]),
        Some(_) => return Err("\"margins\" has one number or four".into()),
    };
    let keep = match list("box").as_deref() {
        None => None,
        Some([x, y, w, h]) => Some([*x, *y, *w, *h]),
        Some(_) => return Err("\"box\" has four numbers".into()),
    };
    let auto = t.flag("auto");
    if margins.is_some() as u8 + keep.is_some() as u8 + auto as u8 != 1 {
        return Err("one of \"margins\", \"box\" and \"auto\" is needed".into());
    }
    let mut e = Edit::new(&t.doc);
    for p in t.pages("pages")? {
        let page = t.doc.page(p).map_err(|e| e.to_string())?;
        // As the page is seen: from its upper left, in points.
        let (w, h) = page.size();
        let r = match (margins, keep) {
            (Some([top, right, bottom, left]), _) => Rect::new(left, top, w - right, h - bottom),
            (_, Some([x, y, bw, bh])) => Rect::new(x, h - y - bh, x + bw, h - y),
            _ => match drawn(&page, t.number("padding").unwrap_or(0.0))? {
                Some(r) => r,
                // An empty page stays as it is.
                None => continue,
            },
        };
        let r = Rect::new(r.x0.max(0.0), r.y0.max(0.0), r.x1.min(w), r.y1.min(h));
        if r.width() < 1.0 || r.height() < 1.0 {
            return Err(format!("nothing would be left of page {}", p + 1));
        }
        let back = page.base_transform().invert().ok_or("an empty page")?;
        let r = back.transform_rect(&r);
        let (id, mut d) = e.page(p).ok_or("the page cannot be changed")?;
        d.set(b"CropBox", numbers(&[r.x0, r.y0, r.x1, r.y1].map(|v| (v * 100.0).round() / 100.0)));
        e.set(id, Object::from(d));
    }
    t.updated(e)
}

/// The part of a page that something is drawn on.
fn drawn(page: &crate::pdf::page::Page, padding: f32) -> Res<Option<Rect>> {
    let (w, h) = page.size();
    // Two pixels to a point, fewer for very large pages.
    let zoom = 2f32.min(3000.0 / w.max(h));
    let pix = render_page(page, &RenderOptions { zoom, ..Default::default() }).map_err(|e| e.to_string())?;
    let rgb = pix.to_rgb();
    let (mut x0, mut x1, mut y0, mut y1) = (usize::MAX, 0, usize::MAX, 0);
    for (y, row) in rgb.chunks_exact(pix.w.max(1) as usize * 3).enumerate() {
        let shows = |c: &&[u8]| c.iter().any(|v| *v < 250);
        let mut cells = row.chunks_exact(3);
        if let Some(a) = cells.position(|c| shows(&c)) {
            let b = row.chunks_exact(3).rposition(|c| shows(&c)).unwrap_or(a);
            (x0, x1, y0, y1) = (x0.min(a), x1.max(b + 1), y0.min(y), y + 1);
        }
    }
    let at = |v: usize| v as f32 / zoom;
    Ok((x0 < x1).then(|| Rect::new(at(x0) - padding, at(y0) - padding, at(x1) + padding, at(y1) + padding)))
}

#[cfg(test)]
mod tests {
    use super::super::tests::{one, sample, shape};
    use super::super::{run, File, Json, Stage};
    use super::*;
    use crate::pdf::forms::fields;

    fn names(d: &Document) -> Vec<String> {
        fields(d).into_iter().map(|f| f.name).collect()
    }

    fn marks(d: &Document) -> Vec<String> {
        crate::pdf::show::outline(d).lines().map(|l| l.to_string()).collect()
    }

    #[test]
    fn choosing() {
        let s = sample(5, "");
        assert_eq!(shape(&one(Stage::new("select").with("pages", "3,1,1"), &s)), [2, 0, 0]);
        assert_eq!(shape(&one(Stage::new("delete").with("pages", "2-4"), &s)), [0, 4]);
        let parts = run(&[Stage::new("split").with("every", 2)], &[File::new("x/a.pdf", s.clone())]).unwrap();
        assert_eq!(parts.iter().map(|f| (f.name.as_str(), shape(f))).collect::<Vec<_>>(), [("a_0.pdf", vec![0, 1]), ("a_1.pdf", vec![2, 3]), ("a_2.pdf", vec![4])]);
        let parts = run(&[Stage::new("split").with("ranges", Json::parse(r#"["1",[],"odd"]"#).unwrap())], &[File::new("a.pdf", s.clone())]);
        assert!(parts.is_err());
        let ranges = Json::parse(r#"["1","odd"]"#).unwrap();
        let parts = run(&[Stage::new("split").with("ranges", ranges), Stage::new("rotate").with("angle", Json::Num(-90.0))], &[File::new("a.pdf", s)]).unwrap();
        assert_eq!(parts.iter().map(shape).collect::<Vec<_>>(), [vec![0], vec![0, 2, 4]]);
        assert_eq!(Document::from_shared(parts[1].data.clone()).unwrap().page(2).unwrap().rotation(), 270);
    }

    /// Bookmarks lead to the pages where they are now, and fields with the
    /// same name are told apart.
    #[test]
    fn joining() {
        let files = [File::new("a.pdf", sample(2, "/PageLabels << /Nums [0 << /S /r >>] >>")), File::new("b.pdf", sample(3, ""))];
        let out = run(&[Stage::new("merge")], &files).unwrap();
        assert_eq!((out.len(), out[0].name.as_str(), shape(&out[0])), (1, "a.pdf", vec![0, 1, 0, 1, 2]));
        let d = Document::from_shared(out[0].data.clone()).unwrap();
        assert_eq!(names(&d), ["field0", "field1", "field0+1", "field1+1", "field2"]);
        assert_eq!(marks(&d).len(), 5);
        let last = &fields(&d)[4];
        assert_eq!((last.value.as_str(), d.get(last.widgets[0]).as_dict().unwrap().get(b"P").and_then(|o| o.as_ref())), ("v2", d.page_node(4).unwrap().id));
        let out = run(&[Stage::new("merge").with("fileBookmarks", Json::parse(r#"{"labels":{"b.pdf":"Second"}}"#).unwrap())], &files).unwrap();
        let d = Document::from_shared(out[0].data.clone()).unwrap();
        let m = marks(&d);
        assert_eq!(m.len(), 7);
        assert!(m[0].contains("a") && m[3].contains("Second"), "{m:?}");
        assert!(d.page(0).unwrap().contents() == Document::from_bytes(sample(2, "")).unwrap().page(0).unwrap().contents());

        let out = run(&[Stage::new("insert").with("source", "b.pdf").with("at", 1).with("sourcePages", "3,1")], &files).unwrap();
        let d = Document::from_shared(out[0].data.clone()).unwrap();
        assert_eq!(shape(&out[0]), [0, 2, 0, 1]);
        assert_eq!(names(&d), ["field0", "field1", "field0+1", "field2"]);
        assert_eq!(marks(&d).len(), 4);
        assert!(run(&[Stage::new("insert").with("source", "c.pdf")], &files).unwrap_err().contains("a.pdf, b.pdf"));
        // Into a file without pages.
        let none = File::new("a.pdf", b"%PDF-1.7\n1 0 obj\n<</Type/Catalog/Pages 2 0 R>>\nendobj\n2 0 obj\n<</Type/Pages/Kids[]/Count 0>>\nendobj\ntrailer\n<</Size 3/Root 1 0 R>>\n".to_vec());
        let files = [none, files[1].clone()];
        assert_eq!(shape(&run(&[Stage::new("insert").with("source", "b.pdf")], &files).unwrap()[0]).len(), shape(&files[1]).len());
        assert!(run(&[Stage::new("rotate").with("angle", 90)], &files).unwrap_err().contains("has no pages"));
    }

    #[test]
    fn cutting() {
        let s = sample(1, "/X 1");
        let boxed = |st: Stage| Document::from_shared(one(st, &s).data).unwrap().page(0).unwrap().crop_box();
        assert_eq!(boxed(Stage::new("crop").with("margins", Json::parse("[10,20,30,40]").unwrap())), Rect::new(40.0, 30.0, 80.0, 190.0));
        assert_eq!(boxed(Stage::new("crop").with("box", Json::parse("[5,6,50,60]").unwrap())), Rect::new(5.0, 6.0, 55.0, 66.0));
        // The text begins at 10, 100; the field has nothing to show.
        let b = boxed(Stage::new("crop").with("auto", true).with("padding", 1));
        assert!((b.x0 - 9.5).abs() < 1.5 && b.y0 > 95.0 && b.y1 < 113.0 && b.x1 < 60.0, "{b:?}");
        assert!(run(&[Stage::new("crop")], &[File::new("a.pdf", s)]).is_err());
    }
}
