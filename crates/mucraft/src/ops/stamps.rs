//! Text, images and pages of other files drawn over pages, and pages drawn
//! on new ones.

use super::{length, need, opt, paper, rewrite, File, Json, Kind, Op, Res, Run, Task, DROP};
use super::Effect::{Rewrites, Updates};
use crate::geom::{Matrix, Rect};
use crate::pdf::document::Document;
use crate::pdf::edit::{matrix, Edit, Guest};
use crate::pdf::object::{Dict, ObjRef, Object};
use crate::pdf::label::{self, shown, Line};
use crate::pdf::page::Page;
use crate::pdf::pages::numbers;
use crate::pdf::writer::{PdfWriter, WriteOptions};
use std::collections::HashMap;

const PAGES: super::Opt = opt("pages", Kind::Pages, "the pages to stamp (all)");
const X: super::Opt = opt("x", Kind::Number, "points from the left of the page, or to the right of the position");
const Y: super::Opt = opt("y", Kind::Number, "points from the bottom of the page, or up from the position");
const POSITION: super::Opt = opt("position", Kind::Text, "center, top-left, top, top-right, left, right, bottom-left, bottom or bottom-right");
const OPACITY: super::Opt = opt("opacity", Kind::Number, "from 0 to 1; without it, or with 0, nothing shows through");
const ROTATION: super::Opt = opt("rotation", Kind::Number, "degrees counter-clockwise");
const TILE: super::Opt = opt("tile", Kind::Flag, "again and again all over the page");
const GAP: super::Opt = opt("gap", Kind::Number, "points between tiles (40)");

pub const OPS: &[Op] = &[
    Op {
        name: "stamp-text",
        help: "draws a line of text over pages",
        effect: Updates,
        opts: &[
            need("text", Kind::Text, "the text; {page} is the number of the page, {pages} how many there are"),
            PAGES,
            X,
            Y,
            POSITION,
            opt("fontSize", Kind::Number, "points (12)"),
            opt("font", Kind::Text, "one of the 14 standard fonts (Helvetica), or the name of an installed one"),
            opt("color", Kind::Text, "#rrggbb (#000000)"),
            OPACITY,
            ROTATION,
            TILE,
            GAP,
        ],
        run: Run::Each(text),
    },
    Op {
        name: "stamp-image",
        help: "draws an image over pages",
        effect: Updates,
        opts: &[
            need("image", Kind::File, "PNG, JPEG or any other image"),
            PAGES,
            X,
            Y,
            POSITION,
            opt("width", Kind::Number, "points; with one of the two the proportions stay, without both a pixel is a point"),
            opt("height", Kind::Number, "points"),
            OPACITY,
            ROTATION,
            TILE,
            GAP,
        ],
        run: Run::Each(image),
    },
    Op {
        name: "stamp-pdf",
        help: "draws a page of another file over pages",
        effect: Updates,
        opts: &[need("source", Kind::File, "the other PDF file"), opt("sourcePage", Kind::Integer, "its page (1)"), PAGES, X, Y, POSITION, opt("scale", Kind::Number, "how large (1)"), OPACITY, ROTATION, TILE, GAP],
        run: Run::Each(page),
    },
    Op {
        name: "compose",
        help: "draws pages on new ones: several on a sheet, labels",
        effect: Rewrites,
        opts: &[
            opt("paperSize", Kind::Text, "A0 to A5, B4, B5, Letter, Legal or Tabloid"),
            opt("paperWidth", Kind::Length, "inches, or with a unit: 15cm, 152mm, 432pt, 576px, 36pc"),
            opt("paperHeight", Kind::Length, "the same"),
            opt("placements", Kind::List, "[{\"source\": \"a.pdf\", \"sourcePage\": 1, \"page\": 1, \"x\": 0, \"y\": 0, \"scale\": 1, \"rotation\": 0}, …]"),
            opt("orientation", Kind::Text, "of the paper with columns: portrait, landscape, or as the pages are"),
            opt("columns", Kind::Integer, "instead of placements: all pages in turn, so many beside each other"),
            opt("rows", Kind::Integer, "and so many below each other (1)"),
            opt("margin", Kind::Number, "points around the pages of a sheet (0)"),
            opt("gap", Kind::Number, "points between them (0)"),
            DROP,
        ],
        run: Run::All(compose),
    },
];

/// Something to be drawn.
struct Stamp {
    form: ObjRef,
    /// From the space of the form to one where the stamp lies upright, with
    /// the point at its origin that `x` and `y` are about.
    to: Matrix,
    /// What it covers there.
    covers: Rect,
}

/// The most that is drawn on a page.
const MOST: usize = 20_000;

/// Draws a stamp over pages; `which` tells the one of each page.
fn put(t: &Task, e: &mut Edit, pages: &[usize], which: impl Fn(usize) -> Stamp) -> Res<()> {
    let get = |n: &str| t.number(n).unwrap_or(0.0);
    let (x, y, tile, gap) = (get("x"), get("y"), t.flag("tile"), t.number("gap").unwrap_or(40.0).max(0.0));
    let position = t.text("position").filter(|p| !p.is_empty());
    // Where in the room that is left, from the lower left.
    let at = match position {
        None => None,
        Some(p) => Some(match p {
            "center" => (0.5, 0.5),
            "top-left" => (0.0, 1.0),
            "top" => (0.5, 1.0),
            "top-right" => (1.0, 1.0),
            "left" => (0.0, 0.5),
            "right" => (1.0, 0.5),
            "bottom-left" => (0.0, 0.0),
            "bottom" => (0.5, 0.0),
            "bottom-right" => (1.0, 0.0),
            _ => return Err(format!("\"position\" must be center, top-left, top, top-right, left, right, bottom-left, bottom or bottom-right, got \"{p}\"")),
        }),
    };
    let opacity = get("opacity");
    if !(0.0..=1.0).contains(&opacity) {
        return Err("\"opacity\" must be from 0 to 1".into());
    }
    let seen = (opacity > 0.0 && opacity < 1.0).then(|| {
        let mut d = Dict::new();
        d.set(b"ca", Object::Real(opacity as f64));
        d.set(b"CA", Object::Real(opacity as f64));
        Object::Ref(e.add(Object::from(d)))
    });
    let turn = Matrix::rotate(get("rotation"));
    for &p in pages {
        let page = t.doc.page(p).map_err(|e| e.to_string())?;
        let (w, h) = page.size();
        let Some(back) = shown(&page).invert() else { continue };
        let s = which(p);
        let r = turn.transform_rect(&s.covers);
        let (dx, dy) = at.map_or((x, y), |(a, b)| (x + a * (w - r.width()) - r.x0, y + b * (h - r.height()) - r.y0));
        let one = turn.concat(&Matrix::translate(dx, dy));
        let mut places = vec![one];
        if tile {
            // The page in the space of the first stamp tells how many go
            // to each side of it.
            let (across, down) = (s.covers.width() + gap, s.covers.height() + gap);
            let room = one.invert().ok_or("nothing to draw")?.transform_rect(&Rect::new(0.0, 0.0, w, h));
            let range = |from: f32, to: f32, a: f32, b: f32, step: f32| (((from - b) / step).ceil() as i64, ((to - a) / step).floor() as i64);
            let (i0, i1) = range(room.x0, room.x1, s.covers.x0, s.covers.x1, across.max(0.1));
            let (j0, j1) = range(room.y0, room.y1, s.covers.y0, s.covers.y1, down.max(0.1));
            if (i1 - i0 + 1).max(0).saturating_mul((j1 - j0 + 1).max(0)) > MOST as i64 {
                return Err("the tiles are too small".into());
            }
            places = (j0..=j1).rev().flat_map(|j| (i0..=i1).map(move |i| (i, j))).map(|(i, j)| Matrix::translate(i as f32 * across, j as f32 * down).concat(&one)).collect();
            places.retain(|m| {
                let r = m.transform_rect(&s.covers);
                r.x1 > 0.0 && r.x0 < w && r.y1 > 0.0 && r.y0 < h
            });
        }
        let mut things = vec![(&b"XObject"[..], Object::Ref(s.form))];
        things.extend(seen.clone().map(|g| (&b"ExtGState"[..], g)));
        e.draw(p, false, &things, |n| {
            let state = n.get(1).map_or(String::new(), |g| format!("/{g} gs "));
            let all: String = places.iter().map(|m| format!("q {state}{} cm /{} Do Q\n", matrix(&s.to.concat(m).concat(&back)), n[0])).collect();
            // It is not what the page says.
            format!("/Artifact BMC\n{all}EMC\n")
        });
    }
    Ok(())
}

/// A page of another document as a form that is drawn as one.
fn form(e: &mut Edit, g: &mut Guest, p: &Page) -> ObjRef {
    let r = g.form(e, p);
    if let Object::Stream(s) = e.get(r) {
        if !s.dict.contains(b"Group") {
            let mut s = (*s).clone();
            let mut group = Dict::new();
            group.set(b"S", Object::name(b"Transparency"));
            s.dict.set(b"Group", Object::from(group));
            e.set(r, Object::Stream(std::sync::Arc::new(s)));
        }
    }
    r
}

// ---------------------------------------------------------------------------
// Text

fn text(t: &Task) -> Res<Vec<File>> {
    let size = t.number("fontSize").unwrap_or(12.0);
    if !(0.1..=2000.0).contains(&size) {
        return Err("\"fontSize\" must be from 0.1 to 2000".into());
    }
    let text = t.text("text").unwrap_or("").replace(['\r', '\n', '\t'], " ");
    if text.trim().is_empty() {
        return Err("\"text\" is empty".into());
    }
    let color = color(t.text("color").unwrap_or("#000000"))?;
    let font = t.text("font").filter(|f| !f.is_empty()).unwrap_or("Helvetica");
    let pages = t.pages("pages")?;
    let count = t.doc.page_count().to_string();
    // Each text once, however many pages have it.
    let mut texts: Vec<String> = Vec::new();
    let mut of: HashMap<usize, usize> = HashMap::new();
    let mut known: HashMap<String, usize> = HashMap::new();
    for &p in &pages {
        let s = text.replace("{page}", &(p + 1).to_string()).replace("{pages}", &count);
        let n = *known.entry(s.clone()).or_insert_with(|| {
            texts.push(s);
            texts.len() - 1
        });
        of.insert(p, n);
    }
    let (doc, lines) = label::lines(&texts, font, size, color)?;
    // All of them as high as the highest, so that numbers stand on one line.
    let edge = |f: fn(f32, f32) -> f32, of: fn(&Line) -> f32| lines.iter().map(of).reduce(f).unwrap_or(0.0);
    let (low, high) = (edge(f32::min, |i| i.low), edge(f32::max, |i| i.high));
    let mut e = Edit::new(&t.doc);
    let mut g = Guest::new(&doc);
    let forms: Vec<(ObjRef, Matrix, f32)> = lines.iter().map(|l| (g.form(&mut e, &l.page), l.to, l.width)).collect();
    put(t, &mut e, &pages, |p| {
        let (form, to, width) = forms[of[&p]];
        Stamp { form, to, covers: Rect::new(0.0, low, width, high) }
    })?;
    t.updated(e)
}

pub(super) fn color(s: &str) -> Res<[u8; 3]> {
    let d = s.trim().strip_prefix('#').filter(|h| h.len() == 6 && h.is_ascii()).and_then(|h| u32::from_str_radix(h, 16).ok());
    d.map(|v| [(v >> 16) as u8, (v >> 8) as u8, v as u8]).ok_or_else(|| format!("\"color\" must be #rrggbb, got \"{s}\""))
}

// ---------------------------------------------------------------------------
// Images and pages

/// A page of a document as a stamp of some size.
fn stamp(e: &mut Edit, doc: &Document, n: usize, size: impl Fn(&Page) -> (f32, f32)) -> Res<Stamp> {
    let p = doc.page(n).map_err(|_| format!("page {} is past the last page {}", n + 1, doc.page_count()))?;
    let form = form(e, &mut Guest::new(doc), &p);
    let ((w, h), (nw, nh)) = (p.size(), size(&p));
    if !(w > 0.0 && h > 0.0 && nw > 0.0 && nh > 0.0) {
        return Err("there is nothing to draw".into());
    }
    Ok(Stamp { form, to: shown(&p).concat(&Matrix::scale(nw / w, nh / h)), covers: Rect::new(0.0, 0.0, nw, nh) })
}

fn image(t: &Task) -> Res<Vec<File>> {
    let file = t.asset("image")?;
    let doc = label::document(file.data.clone(), &file.name)?;
    let (width, height) = (t.number("width"), t.number("height"));
    if [width, height].into_iter().flatten().any(|v| v <= 0.0) {
        return Err("\"width\" and \"height\" must be greater than 0".into());
    }
    let mut e = Edit::new(&t.doc);
    let s = stamp(&mut e, &doc, 0, |p| {
        let (w, h) = p.size();
        match (width, height) {
            (Some(a), Some(b)) => (a, b),
            (Some(a), None) => (a, a * h / w),
            (None, Some(b)) => (b * w / h, b),
            _ => pixels(&doc, p).unwrap_or((w, h)),
        }
    })?;
    let (form, to, covers) = (s.form, s.to, s.covers);
    put(t, &mut e, &t.pages("pages")?, |_| Stamp { form, to, covers })?;
    t.updated(e)
}

/// How many pixels the image has that makes up a page.
fn pixels(doc: &Document, p: &Page) -> Option<(f32, f32)> {
    let things = doc.dict_get(p.resources()?.as_ref(), b"XObject");
    let mut all = things.as_dict()?.iter();
    let (one, None) = (all.next()?, all.next()) else { return None };
    let image = doc.resolve(one.1);
    let d = &image.as_stream()?.dict;
    let (w, h) = (doc.dict_get_f32(d, b"Width")?, doc.dict_get_f32(d, b"Height")?);
    // The page may show it turned.
    let (pw, ph) = p.size();
    Some(if (w > h) == (pw > ph) { (w, h) } else { (h, w) })
}

fn page(t: &Task) -> Res<Vec<File>> {
    let other = t.other("source")?;
    let scale = t.number("scale").unwrap_or(1.0);
    if scale <= 0.0 {
        return Err("\"scale\" must be greater than 0".into());
    }
    let n = t.number("sourcePage").unwrap_or(1.0);
    if n < 1.0 {
        return Err("\"sourcePage\" counts from 1".into());
    }
    let mut e = Edit::new(&t.doc);
    let s = stamp(&mut e, &other, n as usize - 1, |p| (p.size().0 * scale, p.size().1 * scale))?;
    let (form, to, covers) = (s.form, s.to, s.covers);
    put(t, &mut e, &t.pages("pages")?, |_| Stamp { form, to, covers })?;
    t.updated(e)
}

// ---------------------------------------------------------------------------
// Pages on new ones

/// Where a page goes: its file and number, the new page, and how.
struct Place {
    doc: usize,
    page: usize,
    on: usize,
    how: Matrix,
}

fn compose(all: &[Task]) -> Res<File> {
    let t = &all[0];
    let mut size = t.text("paperSize").map(paper).transpose()?;
    for (k, name) in ["paperWidth", "paperHeight"].into_iter().enumerate() {
        if let Some(v) = t.options.get(name).filter(|v| **v != Json::Null) {
            let v = length(v).ok_or_else(|| format!("\"{name}\" must be a length such as 6in, 15cm or 432pt"))?;
            let s = size.get_or_insert((0.0, 0.0));
            *(if k == 0 { &mut s.0 } else { &mut s.1 }) = v;
        }
    }
    let (sizes, places) = match (t.options.get("placements").and_then(|v| v.as_arr()), t.has("columns") || t.has("rows")) {
        (Some(list), false) => {
            let size = size.ok_or("\"paperSize\", or \"paperWidth\" and \"paperHeight\", is needed")?;
            let places = placed(all, list)?;
            (vec![size; places.iter().map(|p| p.on + 1).max().unwrap_or(0)], places)
        }
        (None, true) => sheets(all, size)?,
        _ => return Err("one of \"placements\" and \"columns\" with \"rows\" is needed".into()),
    };
    if !sizes.iter().flat_map(|s| [s.0, s.1]).all(|v| (3.0..=14_400.0).contains(&v)) {
        return Err("a page has from 3 to 14400 points each way".into());
    }
    // An empty document, for the pages to be put in.
    let mut w = PdfWriter::new(Vec::new(), WriteOptions::default());
    let mut c = Dict::new();
    c.set(b"Type", Object::name(b"Catalog"));
    let root = w.add(Object::from(c));
    let empty = Document::from_bytes(w.write(root, None)).map_err(|e| e.to_string())?;
    let mut e = Edit::new(&empty);
    let mut guests: Vec<Guest> = all.iter().map(|t| Guest::new(&t.doc)).collect();
    let mut forms: HashMap<(usize, usize), ObjRef> = HashMap::new();
    let tree = e.alloc();
    let mut kids = Vec::new();
    for (n, size) in sizes.iter().enumerate() {
        let (mut things, mut content) = (Dict::new(), String::new());
        for p in places.iter().filter(|p| p.on == n) {
            let from = all[p.doc].doc.page(p.page).map_err(|_| format!("{} has no page {}", all[p.doc].file.name, p.page + 1))?;
            let id = *forms.entry((p.doc, p.page)).or_insert_with(|| form(&mut e, &mut guests[p.doc], &from));
            let name = format!("P{}", id.num);
            content += &format!("q {} cm /{name} Do Q\n", matrix(&shown(&from).concat(&p.how)));
            things.set(name.as_bytes(), Object::Ref(id));
        }
        let mut res = Dict::new();
        if !things.is_empty() {
            res.set(b"XObject", Object::from(things));
        }
        let content = e.stream(Dict::new(), content.into_bytes());
        let mut d = Dict::new();
        d.set(b"Type", Object::name(b"Page"));
        d.set(b"Parent", Object::Ref(tree));
        d.set(b"MediaBox", numbers(&[0.0, 0.0, size.0, size.1].map(|v| (v * 1000.0).round() / 1000.0)));
        d.set(b"Resources", Object::from(res));
        d.set(b"Contents", Object::Ref(content));
        kids.push(Object::Ref(e.add(Object::from(d))));
    }
    let mut p = Dict::new();
    p.set(b"Type", Object::name(b"Pages"));
    p.set(b"Count", Object::Int(kids.len() as i64));
    p.set(b"Kids", Object::from(kids));
    e.set(tree, Object::from(p));
    let mut c = e.catalog();
    c.set(b"Pages", Object::Ref(tree));
    let root = e.root();
    e.set(root, Object::from(c));
    Ok(File::new(t.file.name.clone(), rewrite(e)?))
}

/// The places that are listed.
fn placed(all: &[Task], list: &[Json]) -> Res<Vec<Place>> {
    let mut out = Vec::new();
    for (i, p) in list.iter().enumerate() {
        let Json::Obj(given) = p else { return Err(format!("placements[{i}] must be an object")) };
        if let Some((k, _)) = given.iter().find(|(k, _)| !matches!(k.as_str(), "source" | "sourcePage" | "page" | "x" | "y" | "scale" | "rotation")) {
            return Err(format!("placements[{i}]: unknown option \"{k}\""));
        }
        let number = |name: &str, usual: f32| match p.get(name) {
            None | Some(Json::Null) => Ok(usual),
            Some(v) => v.as_num().map(|v| v as f32).ok_or_else(|| format!("placements[{i}].{name} must be a number")),
        };
        let page = |name: &str| number(name, 1.0).and_then(|n| if n >= 1.0 && n.fract() == 0.0 && n <= 100_000.0 { Ok(n as usize - 1) } else { Err(format!("placements[{i}].{name} must be a number of a page")) });
        let doc = match p.get("source").and_then(|s| s.as_str()) {
            None if all.len() == 1 => 0,
            None => return Err(format!("placements[{i}].source is needed when there are several files")),
            Some(n) => all.iter().position(|t| t.file.is(n)).ok_or_else(|| {
                let names: Vec<&str> = all.iter().map(|t| t.file.name.as_str()).collect();
                format!("\"source\" must name one of the files, got \"{n}\"; the files are {}", names.join(", "))
            })?,
        };
        let scale = number("scale", 1.0)?;
        if scale <= 0.0 {
            return Err(format!("placements[{i}].scale must be greater than 0"));
        }
        let how = Matrix::scale(scale, scale).concat(&Matrix::rotate(number("rotation", 0.0)?)).concat(&Matrix::translate(number("x", 0.0)?, number("y", 0.0)?));
        out.push(Place { doc, page: page("sourcePage")?, on: page("page")?, how });
    }
    match (0..all.len()).find(|d| !out.iter().any(|p| p.doc == *d)) {
        Some(d) => Err(format!("\"placements\" must place every file: \"{}\" is not placed", all[d].file.name)),
        None => Ok(out),
    }
}

/// All pages in turn in columns and rows, each as large as fits.
fn sheets(all: &[Task], size: Option<(f32, f32)>) -> Res<(Vec<(f32, f32)>, Vec<Place>)> {
    let t = &all[0];
    let get = |n: &str| t.number(n).unwrap_or(1.0);
    let (columns, rows) = (get("columns"), get("rows"));
    if !(1.0..=100.0).contains(&columns) || !(1.0..=100.0).contains(&rows) {
        return Err("\"columns\" and \"rows\" must be from 1 to 100".into());
    }
    let (margin, gap) = (t.number("margin").unwrap_or(0.0).max(0.0), t.number("gap").unwrap_or(0.0).max(0.0));
    let cell = |(w, h): (f32, f32)| ((w - 2.0 * margin - gap * (columns - 1.0)) / columns, (h - 2.0 * margin - gap * (rows - 1.0)) / rows);
    let fit = |s: (f32, f32), (w, h): (f32, f32)| (cell(s).0 / w).min(cell(s).1 / h);
    let each = (columns * rows) as usize;
    let mut pages = Vec::new();
    for (doc, t) in all.iter().enumerate() {
        for page in 0..t.doc.page_count() {
            pages.push((doc, page, t.doc.page(page).map_err(|e| e.to_string())?.size()));
        }
    }
    let paper = |first: (f32, f32)| -> Res<(f32, f32)> {
        // Without paper that is given, that of the first page; alone on a
        // sheet, a page has as much as it needs.
        let own = if each == 1 { (first.0 + 2.0 * margin, first.1 + 2.0 * margin) } else { first };
        let s = size.unwrap_or(own);
        let (low, high) = (s.0.min(s.1), s.0.max(s.1));
        Ok(match t.text("orientation").unwrap_or("auto") {
            "portrait" => (low, high),
            "landscape" => (high, low),
            // The way that makes the pages larger.
            "auto" | "" => if fit((s.1, s.0), first) > fit(s, first) * 1.001 { (s.1, s.0) } else { s },
            o => return Err(format!("\"orientation\" must be portrait, landscape or auto, got \"{o}\"")),
        })
    };
    let (mut sizes, mut out) = (Vec::new(), Vec::new());
    for (on, sheet) in pages.chunks(each).enumerate() {
        let size = if on > 0 && each > 1 { sizes[0] } else { paper(sheet[0].2)? };
        let (cw, ch) = cell(size);
        if cw <= 1.0 || ch <= 1.0 {
            return Err("there is no room between the margins".into());
        }
        for (n, &(doc, page, (w, h))) in sheet.iter().enumerate() {
            let (i, j) = ((n % columns as usize) as f32, (n / columns as usize) as f32);
            let k = (cw / w).min(ch / h);
            let x = margin + i * (cw + gap) + (cw - k * w) / 2.0;
            let y = size.1 - margin - j * (ch + gap) - ch + (ch - k * h) / 2.0;
            out.push(Place { doc, page, on, how: Matrix::new(k, 0.0, 0.0, k, x, y) });
        }
        sizes.push(size);
    }
    Ok((sizes, out))
}

#[cfg(test)]
mod tests {
    use super::super::tests::{one, sample};
    use super::super::{run, Stage};
    use super::*;
    use crate::render::{render_page, RenderOptions};

    fn open(f: &File) -> Document {
        Document::from_shared(f.data.clone()).unwrap()
    }

    /// The part of a page that has a colour, in points from the upper left.
    fn part(d: &Document, page: usize, shows: impl Fn(&[u8]) -> bool) -> Option<Rect> {
        let p = render_page(&d.page(page).unwrap(), &RenderOptions { zoom: 4.0, ..Default::default() }).unwrap();
        let rgb = p.to_rgb();
        let mut r = Rect::EMPTY;
        for (i, _) in rgb.chunks_exact(3).enumerate().filter(|(_, c)| shows(c)) {
            let (x, y) = ((i % p.w as usize) as f32 / 4.0, (i / p.w as usize) as f32 / 4.0);
            r = if r.is_empty() { Rect::new(x, y, x + 0.25, y + 0.25) } else { r.union(&Rect::new(x, y, x + 0.25, y + 0.25)) };
        }
        (!r.is_empty()).then_some(r)
    }

    fn red(c: &[u8]) -> bool {
        c[0] > 200 && c[1] < 90 && c[2] < 90
    }

    fn turned() -> Vec<u8> {
        one(Stage::new("rotate").with("angle", 90), &sample(2, "")).data.to_vec()
    }

    #[test]
    fn text_where_it_is_wanted() {
        let s = |t: &str| Stage::new("stamp-text").with("text", t).with("color", "#ff0000").with("fontSize", 20);
        // Shown 200 wide and 100 high.
        for data in [turned()] {
            let d = open(&one(s("HEH").with("position", "center"), &data));
            let r = part(&d, 0, red).unwrap();
            assert!(((r.x0 + r.x1) / 2.0 - 100.0).abs() < 1.0 && ((r.y0 + r.y1) / 2.0 - 50.0).abs() < 0.5, "{r:?}");
            assert!((r.height() - 14.4).abs() < 1.0 && r.width() > 38.0, "{r:?}");
            let d = open(&one(s("HEH").with("position", "bottom-right").with("x", Json::Num(-10.0)).with("y", 5).with("rotation", 90), &data));
            let r = part(&d, 0, red).unwrap();
            assert!((r.x1 - 190.0).abs() < 0.5 && (r.y1 - 95.0).abs() < 2.0 && r.height() > r.width(), "{r:?}");
            let d = open(&one(s("HEH").with("x", 30).with("y", 40).with("pages", "2"), &data));
            assert!(part(&d, 0, red).is_none());
            let r = part(&d, 1, red).unwrap();
            assert!((r.x0 - 31.5).abs() < 1.0 && (r.y1 - (101.0 - 40.0)).abs() < 0.5, "{r:?}");
        }
        let d = open(&one(s("Page {page} of {pages}").with("position", "top"), &sample(3, "")));
        for i in 0..3 {
            let t = crate::text::extract_text(&d.page(i).unwrap());
            assert!(t.contains(&format!("Page {} of 3", i + 1)), "{t}");
        }
        // As it was before, with something after it.
        let data = sample(1, "");
        let f = one(s("Привет, 你好"), &data);
        assert!(crate::text::extract_text(&open(&f).page(0).unwrap()).contains("Привет, 你好"));
        for bad in [s("").with("x", 1), s("a").with("position", "middle"), s("a").with("color", "red"), s("a").with("opacity", 2)] {
            assert!(run(&[bad], &[File::new("a.pdf", data.clone())]).is_err());
        }
    }

    #[test]
    fn again_and_again() {
        let s = Stage::new("stamp-text").with("text", "HH").with("color", "#ff0000").with("tile", true).with("gap", 20).with("rotation", 45).with("position", "center");
        let d = open(&one(s, &sample(1, "")));
        let r = part(&d, 0, red).unwrap();
        assert!(r.x0 < 12.0 && r.y0 < 12.0 && r.x1 > 88.0 && r.y1 > 188.0, "{r:?}");
        assert!(crate::text::extract_text(&d.page(0).unwrap()).matches("HH").count() > 10);
        let tiny = Stage::new("stamp-text").with("text", ".").with("fontSize", Json::Num(0.1)).with("tile", true).with("gap", 0);
        assert!(run(&[tiny], &[File::new("a.pdf", sample(1, ""))]).unwrap_err().contains("too small"));
    }

    #[test]
    fn images_and_pages() {
        let red_image = crate::codec::png::encode_png(20, 10, 3, &[255, 0, 0].repeat(200), 6);
        let files = |more: File| [File::new("a.pdf", turned()), more];
        let place = |s: Stage, more: File| {
            let out = run(&[s], &files(more)).unwrap();
            assert_eq!(out.len(), 1);
            part(&open(&out[0]), 0, red).unwrap()
        };
        let image = |s: Stage| place(s.with("image", "i.png"), File::new("i.png", red_image.clone()));
        let is = |r: Rect, want: [f32; 4]| assert!([r.x0, r.y0, r.x1, r.y1].iter().zip(want).all(|(a, b)| (a - b).abs() < 0.6), "{r:?} {want:?}");
        is(image(Stage::new("stamp-image").with("x", 5).with("y", 6)), [5.0, 84.0, 25.0, 94.0]);
        is(image(Stage::new("stamp-image").with("width", 60).with("position", "top-right")), [140.0, 0.0, 200.0, 30.0]);
        is(image(Stage::new("stamp-image").with("width", 60).with("height", 40).with("position", "center").with("rotation", 90)), [80.0, 20.0, 120.0, 80.0]);
        // Half of it shows, over white.
        let out = run(&[Stage::new("stamp-image").with("image", "i.png").with("opacity", Json::Num(0.5))], &files(File::new("i.png", red_image.clone()))).unwrap();
        assert!(part(&open(&out[0]), 0, |c| c[0] == 255 && c[1].abs_diff(128) < 3).is_some());
        // The second page of the other file, which is 101 by 200.
        let r = run(&[Stage::new("stamp-pdf").with("source", "b.pdf").with("sourcePage", 2).with("scale", Json::Num(0.5)).with("position", "left")], &files(File::new("b.pdf", sample(2, "")))).unwrap();
        assert!(crate::text::extract_text(&open(&r[0]).page(0).unwrap()).contains("page 1"));
    }

    #[test]
    fn several_on_a_sheet() {
        let four = one(Stage::new("compose").with("columns", 2).with("rows", 2), &sample(5, ""));
        let d = open(&four);
        assert_eq!((d.page_count(), d.page(0).unwrap().size()), (2, (100.0, 200.0)));
        let t = crate::text::extract_text(&d.page(0).unwrap());
        assert_eq!(t.split_whitespace().collect::<String>(), "page0page1page2page3", "{t}");
        // Three beside each other: the paper is turned.
        let d = open(&one(Stage::new("compose").with("columns", 3), &sample(2, "")));
        assert_eq!((d.page_count(), d.page(0).unwrap().size()), (1, (200.0, 100.0)));

        let list = Json::parse(r#"[{"source":"a.pdf","x":10,"y":20,"scale":0.5},{"source":"b.pdf","sourcePage":2,"page":3,"rotation":90,"x":150}]"#).unwrap();
        let files = [File::new("a.pdf", sample(1, "")), File::new("b.pdf", sample(2, ""))];
        let s = Stage::new("compose").with("paperWidth", "10cm").with("paperHeight", "3").with("placements", list);
        let out = run(std::slice::from_ref(&s), &files).unwrap();
        let d = open(&out[0]);
        assert_eq!((out[0].name.as_str(), d.page_count()), ("a.pdf", 3));
        let (w, h) = d.page(0).unwrap().size();
        assert!((w - 283.465).abs() < 0.01 && h == 216.0);
        let black = |c: &[u8]| c[0] < 90;
        // The text starts at 10, 100 on its own page.
        let r = part(&d, 0, black).unwrap();
        assert!((r.x0 - 15.4).abs() < 1.0 && (r.y1 - (216.0 - 70.0)).abs() < 2.0, "{r:?}");
        assert!(part(&d, 1, black).is_none());
        let r = part(&d, 2, black).unwrap();
        assert!((r.x0 - 41.0).abs() < 2.0 && (r.y1 - (216.0 - 10.7)).abs() < 1.5, "{r:?}");
        assert!(run(&[s], &[files[0].clone(), files[1].clone(), File::new("c.pdf", sample(1, ""))]).unwrap_err().contains("\"c.pdf\" is not placed"));

        // Images as pages of paper, or as large as they are with a margin.
        let image = |w: usize, h: usize| crate::codec::png::encode_png(w as u32, h as u32, 3, &[255, 0, 0].repeat(w * h), 6);
        let images = [File::new("d/wide.png", image(40, 20)), File::new("high.png", image(20, 40))];
        let sizes = |s: Stage| {
            let out = run(&[s], &images).unwrap();
            assert_eq!((out.len(), out[0].name.as_str()), (1, "d/wide.pdf"));
            let d = open(&out[0]);
            (0..d.page_count()).map(|i| d.page(i).unwrap().size()).map(|(w, h)| (w.round(), h.round())).collect::<Vec<_>>()
        };
        let own = sizes(Stage::new("merge"));
        assert_eq!(sizes(Stage::new("compose").with("columns", 1).with("margin", 10)), own.iter().map(|(w, h)| (w + 20.0, h + 20.0)).collect::<Vec<_>>());
        assert_eq!(sizes(Stage::new("compose").with("columns", 1).with("paperSize", "a4").with("margin", 20)), [(842.0, 595.0), (595.0, 842.0)]);
        assert_eq!(sizes(Stage::new("compose").with("columns", 1).with("paperSize", "A4").with("orientation", "portrait")), [(595.0, 842.0); 2]);
        assert_eq!(sizes(Stage::new("compose").with("columns", 1).with("rows", 2).with("paperSize", "A4").with("orientation", "portrait")), [(595.0, 842.0)]);
    }
}
