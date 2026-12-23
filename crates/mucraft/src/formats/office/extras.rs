//! What a document has besides its text: form fields that can be filled and
//! comments, taken from the laid-out pages.

use super::dom::{is_on, El};
use super::draw::{draw_line, Draw, Page, Pen};
use super::fonts::Fonts;
use super::text::{CharStyle, LineStyle, Piece, Shaped};
use crate::formats::{Comment, Field, FieldKind, Flow};
use crate::geom::{Matrix, Rect};
use crate::raster::path::Path;
use std::sync::Arc;

/// A form field while it is part of the text or of a drawing.
#[derive(Debug, PartialEq, Default)]
pub struct Control {
    pub name: String,
    pub kind: FieldKind,
    pub value: String,
    pub options: Vec<String>,
    /// What stands there until it is filled.
    pub hint: String,
    pub most: Option<u32>,
}

/// Boxes to tick.
pub const EMPTY: char = '\u{2610}';
pub const CROSSED: char = '\u{2612}';

impl Control {
    /// The character that shows a box to tick.
    pub fn mark(&self) -> char {
        if self.value.is_empty() { EMPTY } else { CROSSED }
    }

    /// A content control; `None` for those that are no fields.
    pub fn of_content(sdt: El) -> Option<Control> {
        let p = sdt.child("sdtPr")?;
        let mut f = Control { name: ["alias", "tag"].iter().find_map(|n| p.val(n)).unwrap_or("").into(), ..Default::default() };
        for e in p.elements() {
            match e.name() {
                "checkbox" => {
                    f.kind = FieldKind::Check;
                    f.value = if e.val("checked").is_some_and(is_on) { "Yes".into() } else { String::new() };
                }
                "dropDownList" | "comboBox" => {
                    f.kind = FieldKind::Choice { edit: e.name() == "comboBox" };
                    f.options = e.elements().filter(|i| i.name() == "listItem").filter_map(|i| i.attr_text("displayText").or_else(|| i.attr_text("value"))).map(|t| t.into_owned()).filter(|t| !t.is_empty()).collect();
                }
                "docPartObj" | "docPartList" | "picture" | "equation" | "citation" | "bibliography" | "group" | "repeatingSection" | "repeatingSectionItem" => return None,
                "lock" if matches!(e.attr("val"), Some("contentLocked" | "sdtContentLocked")) => return None,
                _ => {}
            }
        }
        let text = sdt.child("sdtContent").map(|c| c.text()).unwrap_or_default();
        match f.kind {
            FieldKind::Check => {}
            _ if p.child("showingPlcHdr").is_some() => f.hint = text,
            _ => f.value = text,
        }
        Some(f)
    }

    /// A field of older forms, from its data.
    pub fn of_old(d: El) -> Option<Control> {
        let mut f = Control { name: d.val("name").unwrap_or("").into(), hint: d.val("statusText").unwrap_or("").into(), ..Default::default() };
        if d.child("enabled").is_some_and(|e| e.attr("val").is_some_and(|v| !is_on(v))) {
            return None;
        }
        if let Some(c) = d.child("checkBox") {
            f.kind = FieldKind::Check;
            let on = |n: &str| c.child(n).map(|e| e.attr("val").is_none_or(is_on));
            if on("checked").or(on("default")).unwrap_or(false) {
                f.value = "Yes".into();
            }
        } else if let Some(l) = d.child("ddList") {
            f.kind = FieldKind::Choice { edit: false };
            f.options = l.elements().filter(|i| i.name() == "listEntry").filter_map(|i| i.attr_text("val")).map(|t| t.into_owned()).collect();
            let i: usize = l.val("result").or(l.val("default")).and_then(|v| v.parse().ok()).unwrap_or(0);
            f.value = f.options.get(i).cloned().unwrap_or_default();
        } else {
            f.most = d.child("textInput")?.val("maxLength").and_then(|v| v.parse().ok()).filter(|n| *n > 0);
        }
        Some(f)
    }

    /// One that another format wrote with [`write`](Self::write).
    pub fn read(e: El) -> Control {
        let get = |n: &str| e.attr_text(n).unwrap_or_default().into_owned();
        let kind = match e.attr("kind") {
            Some("check") => FieldKind::Check,
            Some("list") => FieldKind::Choice { edit: false },
            Some("combo") => FieldKind::Choice { edit: true },
            Some("lines") => FieldKind::Text { lines: true },
            _ => FieldKind::Text { lines: false },
        };
        Control { name: get("name"), kind, value: get("value"), options: e.elements().map(|o| o.text()).collect(), hint: get("hint"), most: e.num("most") }
    }

    /// The same in its place on a page.
    pub fn draw(e: El, x: &super::drawing::Xfrm) -> Draw {
        Draw::group(x.matrix(), vec![Draw::Field { r: Rect::new(0.0, 0.0, x.w, x.h), field: Arc::new(Control::read(e)) }])
    }

    pub fn write(&self) -> String {
        let kind = match self.kind {
            FieldKind::Check => "check",
            FieldKind::Choice { edit: false } => "list",
            FieldKind::Choice { edit: true } => "combo",
            FieldKind::Text { lines } => if lines { "lines" } else { "text" },
        };
        let mut s = format!("<formField kind=\"{kind}\"");
        for (n, v) in [("name", &self.name), ("value", &self.value), ("hint", &self.hint)] {
            s += &format!(" {n}=\"");
            super::word::escape(&mut s, v);
            s.push('"');
        }
        s.push('>');
        for o in &self.options {
            s.push_str("<o>");
            super::word::escape(&mut s, o);
            s.push_str("</o>");
        }
        s + "</formField>"
    }
}

/// A comment as [`note_of`] reads it, for a place in points.
pub fn note(c: &Comment, at: (f32, f32)) -> String {
    let mut s = format!("<madeNote x=\"{}\" y=\"{}\" author=\"", at.0, at.1);
    super::word::escape(&mut s, &c.author);
    s.push_str("\" date=\"");
    super::word::escape(&mut s, &c.date);
    s.push_str("\">");
    for l in c.text.split('\n') {
        s.push_str("<p>");
        super::word::escape(&mut s, l);
        s.push_str("</p>");
    }
    s + "</madeNote>"
}

/// A comment that another format wrote with [`note`].
pub fn note_of(e: El) -> Draw {
    let get = |n: &str| e.attr_text(n).unwrap_or_default().into_owned();
    let note = Comment { author: get("author"), date: get("date"), text: words(e) };
    Draw::Note { x: e.num("x").unwrap_or(0.0), y: e.num("y").unwrap_or(0.0), note: Arc::new(note) }
}

/// Takes the fields out of the drawings of a page; what shows them in the
/// text goes with them.
pub fn take(page: &mut Page) {
    fn has(items: &[Draw]) -> bool {
        items.iter().any(|d| match d {
            Draw::Group { items, .. } | Draw::Clip { items, .. } => has(items),
            Draw::Text { frag, .. } => frag.style.field.is_some(),
            Draw::Field { .. } => true,
            _ => false,
        })
    }
    type Found = Vec<(Arc<Control>, Rect, f32, f32, bool)>;
    fn walk(items: &mut Vec<Draw>, m: &Matrix, out: &mut Found) {
        items.retain_mut(|d| match d {
            Draw::Group { m: g, items, .. } => {
                if has(items) {
                    walk(Arc::make_mut(items), &g.concat(m), out);
                }
                true
            }
            Draw::Clip { items, .. } => {
                if has(items) {
                    walk(Arc::make_mut(items), m, out);
                }
                true
            }
            Draw::Field { r, field } => {
                out.push((field.clone(), m.transform_rect(r), 10.0, r.y1, false));
                false
            }
            Draw::Text { x, y, frag } => {
                let Some(f) = &frag.style.field else { return true };
                let (up, down) = if f.kind == FieldKind::Check { (0.75, 0.12) } else { (frag.face.ascent, frag.face.descent) };
                let r = m.transform_rect(&Rect::new(*x, *y - up * frag.size, *x + frag.width, *y + down * frag.size));
                let size = frag.size * m.d.abs().max(m.b.abs());
                match out.iter_mut().rev().find(|o| Arc::ptr_eq(&o.0, f)) {
                    Some(o) => {
                        o.4 |= (o.3 - r.y1).abs() > size * 0.5;
                        (o.1, o.2, o.3) = (o.1.union(&r), o.2.max(size), r.y1);
                    }
                    None => out.push((f.clone(), r, size, r.y1, false)),
                }
                false
            }
            _ => true,
        });
    }
    let mut out = Vec::new();
    walk(&mut page.items, &Matrix::IDENTITY, &mut out);
    page.fields = out
        .into_iter()
        .map(|(c, mut r, size, _, lines)| {
            // Room to write in, and a little around the text.
            if c.kind != FieldKind::Check {
                r = Rect::new(r.x0 - 1.0, r.y0, r.x1.max(r.x0 + size * 3.0) + 1.0, r.y1.max(r.y0 + size));
            }
            let kind = if lines && matches!(c.kind, FieldKind::Text { .. }) { FieldKind::Text { lines: true } } else { c.kind };
            Field { rect: r, name: c.name.clone(), kind, value: c.value.clone(), options: c.options.clone(), hint: c.hint.clone(), most: c.most, size }
        })
        .collect();
}

/// The comments among the drawings of a page.
pub fn comments(items: &[Draw]) -> Vec<((f32, f32), Arc<Comment>)> {
    fn walk(items: &[Draw], m: &Matrix, out: &mut Vec<((f32, f32), Arc<Comment>)>) {
        for d in items {
            match d {
                Draw::Group { m: g, items, .. } => walk(items, &g.concat(m), out),
                Draw::Clip { items, .. } => walk(items, m, out),
                Draw::Note { x, y, note } => out.push((m.transform_xy(*x, *y), note.clone())),
                _ => {}
            }
        }
    }
    let mut out = Vec::new();
    walk(items, &Matrix::IDENTITY, &mut out);
    out
}

/// Makes the page smaller and writes its comments beside it.
fn beside(page: &mut Page, fonts: &Fonts) {
    let mut all = comments(&page.items);
    if all.is_empty() {
        return;
    }
    all.sort_by(|a, b| a.0.1.total_cmp(&b.0.1));
    const SHARE: f32 = 0.76;
    let (w, h) = page.size;
    let m = Matrix::new(SHARE, 0.0, 0.0, SHARE, 0.0, h * (1.0 - SHARE) / 2.0);
    let (x0, x1) = (w * SHARE + 6.0, w - 8.0);
    let mut out = vec![Draw::Rect { r: Rect::new(w * SHARE, 0.0, w, h), color: [0xF2; 3], alpha: 1.0 }];
    out.push(Draw::Group { m, clip: Some(Rect::new(0.0, 0.0, w, h)), items: Arc::new(std::mem::take(&mut page.items)) });
    let size = (w / 85.0).clamp(4.0, 12.0);
    let plain = Arc::new(CharStyle::plain(fonts, "Arial", size));
    let bold = Arc::new(CharStyle { face: fonts.face("Arial", true, false), ..(*plain).clone() });
    let mut y = 6.0f32;
    for ((px, py), c) in all {
        let (px, py) = m.transform_xy(px, py);
        let mut texts = Vec::new();
        let head = [&c.author[..], c.date.get(..16).unwrap_or(&c.date)].join("  ").replace('T', " ");
        if !head.trim().is_empty() {
            texts.push(vec![Piece::Text(bold.clone(), head)]);
        }
        texts.extend(c.text.split('\n').map(|t| vec![Piece::Text(plain.clone(), t.to_string())]));
        let mut lines = Vec::new();
        for t in &texts {
            lines.extend(Shaped::new(fonts, t, &plain, false).lines(&LineStyle::default(), &mut |_, _| (0.0, x1 - x0 - 6.0, 0.0)));
        }
        let high = lines.iter().map(|l| l.height).sum::<f32>() + 6.0;
        // At the height of its place, below the one before.
        y = y.max(py - size).min((h - high).max(y));
        let mut p = Path::new();
        p.move_to(px, py);
        p.line_to(w * SHARE, py);
        p.line_to(x0, y + size);
        out.push(Draw::Path { path: Arc::new(p), even_odd: false, fill: None, pen: Some(Pen { dash: vec![3.0, 2.0], ..Pen::new([0xC0, 0x80, 0], 0.5) }), m: Matrix::IDENTITY });
        out.push(Draw::Rect { r: Rect::new(x0, y, x1, y + high), color: [0xFF, 0xF4, 0xC2], alpha: 1.0 });
        let mut at = y + 3.0;
        for l in lines {
            let step = l.height;
            draw_line(&mut out, l, x0 + 3.0, at);
            at += step;
        }
        y += high + 4.0;
    }
    page.items = out;
    for f in &mut page.fields {
        (f.rect, f.size) = (m.transform_rect(&f.rect), f.size * SHARE);
    }
}

/// Makes of laid-out pages what is asked for.
pub fn apply(pages: &mut [Page], fonts: &Fonts, asked: &Flow) {
    for p in pages {
        if asked.fields {
            take(p);
        }
        if asked.margin_comments {
            beside(p, fonts);
        }
    }
}

/// Text of a comment: its paragraphs, a line for each.
pub fn words(e: El) -> String {
    fn walk(e: El, out: &mut Vec<String>) {
        for c in e.elements() {
            if c.name() == "p" { out.push(c.text()) } else { walk(c, out) }
        }
    }
    let mut v = Vec::new();
    walk(e, &mut v);
    if v.is_empty() { e.text() } else { v.join("\n") }
}
