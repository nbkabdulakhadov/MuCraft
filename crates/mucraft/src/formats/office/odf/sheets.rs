//! Spreadsheets.

use super::super::book::{self, Book, Column, Exact, Font, Look, Sheet, Value};
use super::super::dom::El;
use super::super::fonts;
use super::super::package::Package;
use super::super::word::{emu, Chars, Line};
use super::body::{self, Runs};
use super::formats;
use super::inline::{is_shape, walk};
use super::shapes::{self, Style, Target};
use super::text::gather;
use super::{attr_in, border, color, degrees, get2, is_dark, len, percent, prop, Odf, Scope};
use std::collections::HashMap;
use std::fmt::Write;

/// The last column and row that sheets can have here.
const COLS: u32 = 16_384;
const ROWS: u32 = 1 << 20;

struct Reader<'r, 'a> {
    o: &'r Odf<'a>,
    book: Book,
    /// The looks of cell styles, with whether they can be seen on cells
    /// without contents.
    looks: HashMap<(Scope, &'a str), (u32, bool)>,
    images: HashMap<String, Option<String>>,
    title: String,
}

pub fn read<'a>(o: &Odf<'a>, body: El<'a>, info: (String, String)) -> Package {
    let (title, author) = info;
    let first = chars(o, 0, "Default");
    let mut r = Reader { o, book: Book::new(look(o, 0, "Default", &first).0), looks: HashMap::new(), images: HashMap::new(), title: title.clone() };
    (r.book.title, r.book.author) = (title, author);
    r.book.package.put("fonts.xml", fonts::table(&o.font_kinds()));
    for n in body.elements().filter(|e| e.name() == "named-expressions").flat_map(|e| e.elements()) {
        let (Some(name), Some(v)) = (n.attr_text("name"), n.attr_text("cell-range-address").or(n.attr_text("expression"))) else { continue };
        r.book.names.push((name.into_owned(), formats::formula(&if n.name() == "named-range" { format!("[{v}]") } else { v.into_owned() })));
    }
    let tables: Vec<El> = body.elements().filter(|t| t.name() == "table").collect();
    // Sheets that are not to be printed are left out when any other is.
    let whole = |t: &El| t.attr("print") != Some("false") || t.attr("print-ranges").is_some_and(|p| !p.is_empty());
    let some = tables.iter().any(whole);
    for t in tables {
        let mut s = r.table(t);
        s.hidden |= some && !whole(&t);
        r.book.sheets.push(s);
    }
    r.book.finish()
}

fn chars(o: &Odf, scope: Scope, name: &str) -> Chars {
    let start = Chars { font: "Liberation Sans".into(), size: 10.0, ..Chars::default() };
    // The chain borrows names of the document only.
    let name = o.styles.keys().chain(o.auto[scope].keys()).find(|k| k.0 == "table-cell" && k.1 == name).map_or("", |k| k.1);
    o.chars(&start, &o.chain(scope, "table-cell", name))
}

fn font(c: &Chars, fill: Option<[u8; 3]>) -> Font {
    Font {
        name: c.font.clone(),
        size: c.size,
        bold: c.bold,
        italic: c.italic,
        underline: !c.underline.is_empty(),
        double_underline: c.underline == "double",
        strike: c.strike || c.double_strike,
        color: c.color.or_else(|| fill.filter(|f| is_dark(*f)).map(|_| [255; 3])),
        script: c.vert,
    }
}

/// What a border is called in workbooks.
fn kind(l: &Line) -> &'static str {
    match l.kind {
        "double" => "double",
        "dotted" => "dotted",
        "dashed" => "dashed",
        "dotDash" | "dotDotDash" => "dashDot",
        _ => "thin",
    }
}

/// The look of a cell style, and whether empty cells show it.
fn look<'a>(o: &Odf<'a>, scope: Scope, name: &str, c: &Chars) -> (Look, bool) {
    let name = o.styles.keys().chain(o.auto[scope].keys()).find(|k| k.0 == "table-cell" && k.1 == name).map_or("", |k| k.1);
    let chain = o.chain(scope, "table-cell", name);
    let cell = |n: &str| prop(&chain, "table-cell-properties", n);
    let para = |n: &str| prop(&chain, "paragraph-properties", n);
    let fill = cell("background-color").and_then(color);
    let mut e = Exact { margin: para("margin-left").and_then(len).unwrap_or(0.0).max(0.0), ..Exact::default() };
    let mut borders = [None; 4];
    for (i, side) in ["top", "right", "bottom", "left"].into_iter().enumerate() {
        e.pad[i] = get2(&chain, "table-cell-properties", &format!("padding-{side}"), "padding").and_then(len).unwrap_or(1.0).clamp(0.0, 500.0);
        if let Some(l) = get2(&chain, "table-cell-properties", &format!("border-{side}"), "border").and_then(border) {
            (borders[i], e.widths[i]) = (Some((kind(&l), l.color)), if l.kind == "double" { l.width / 3.0 } else { l.width });
        }
    }
    for (i, n) in ["diagonal-tl-br", "diagonal-bl-tr"].into_iter().enumerate() {
        e.diagonal[i] = cell(n).and_then(border).map(|l| (kind(&l), l.color, l.width));
    }
    let across = match (cell("text-align-source"), para("text-align")) {
        // Numbers to the right, text to the left.
        (Some("value-type"), _) => "",
        _ if cell("repeat-content") == Some("true") => "fill",
        (_, Some("start" | "left")) => "left",
        (_, Some("center")) => "center",
        (_, Some("end" | "right")) => "right",
        (_, Some("justify")) => "justify",
        _ => "",
    };
    let down = match cell("vertical-align") {
        Some("top") => "top",
        Some("middle") => "center",
        Some("justify") => "justify",
        _ => "",
    };
    let angle = cell("rotation-angle").and_then(|v| degrees(v, 1.0)).unwrap_or(0.0).rem_euclid(360.0).round() as u32;
    let turn = match angle {
        _ if cell("direction") == Some("ttb") => 255,
        a @ 0..=90 => a as u8,
        a @ 270..=359 => (90 + 360 - a) as u8,
        a @ 91..=180 => (90 + 180 - a) as u8,
        a => (a - 180) as u8,
    };
    let format = chain.iter().find_map(|s| s.attr("data-style-name")).map(|n| formats::code(o, n, 0)).unwrap_or_default();
    let seen = fill.is_some() || borders.iter().any(|b| b.is_some()) || e.diagonal.iter().any(|d| d.is_some());
    let l = Look {
        font: font(c, fill),
        fill,
        borders,
        format,
        across,
        down,
        wrap: cell("wrap-option") == Some("wrap"),
        shrink: cell("shrink-to-fit") == Some("true"),
        indent: 0,
        turn,
        exact: Some(e),
    };
    (l, seen)
}

/// A cell with how often it stands in its row.
struct Cell<'a> {
    e: El<'a>,
    col: u32,
    times: u32,
}

impl<'a> Reader<'_, 'a> {
    fn look(&mut self, name: &'a str) -> (u32, bool) {
        if let Some(l) = self.looks.get(&(0, name)) {
            return *l;
        }
        let c = chars(self.o, 0, name);
        let (l, seen) = look(self.o, 0, name, &c);
        let l = (self.book.look(&l), seen);
        self.looks.insert((0, name), l);
        l
    }

    fn table(&mut self, t: El<'a>) -> Sheet {
        let o = self.o;
        let name = t.attr_text("name").unwrap_or_default().into_owned();
        let mut s = Sheet::new(&name);
        let chain = o.chain(0, "table", t.attr("style-name").unwrap_or(""));
        s.hidden = prop(&chain, "table-properties", "display") == Some("false");
        self.page(&mut s, chain.iter().find_map(|c| c.attr("master-page-name")).filter(|n| !n.is_empty()));

        // Columns: their widths and what cells without a style look like.
        let usual_w = o.defaults.get("table-column").and_then(|d| attr_in(*d, "table-column-properties", "column-width")).and_then(len).unwrap_or(64.0);
        let usual_h = o.defaults.get("table-row").and_then(|d| attr_in(*d, "table-row-properties", "row-height")).and_then(len).unwrap_or(12.8);
        s.usual = (Some(-usual_w), Some(usual_h));
        let mut columns: Vec<(u32, u32, f32, &'a str)> = Vec::new();
        let (mut col, mut head): (u32, Option<(u32, u32)>) = (0, None);
        let mut rows: Vec<(El<'a>, bool)> = Vec::new();
        gather(t, false, &mut |e, h| {
            if e.name() == "table-row" {
                return rows.push((e, h));
            }
            let n = e.num::<u32>("number-columns-repeated").unwrap_or(1).clamp(1, COLS);
            let last = (col + n).min(COLS);
            if last > col {
                let style = e.attr("style-name").unwrap_or("");
                let c = o.chain(0, "table-column", style);
                let hidden = matches!(e.attr("visibility"), Some("collapse" | "filter"));
                let w = prop(&c, "table-column-properties", "column-width").and_then(len).unwrap_or(usual_w).clamp(0.0, 5000.0);
                if prop(&c, "table-column-properties", "break-before") == Some("page") && col > 0 {
                    s.col_breaks.push(col);
                }
                columns.push((col, last, if hidden { 0.0 } else { w }, e.attr("default-cell-style-name").unwrap_or("Default")));
            }
            col = last;
        });
        for h in t.elements().filter(|e| e.name() == "table-header-columns") {
            // Where they are, counted again.
            let mut at = 0;
            count_columns(t, h, &mut at, &mut head);
        }
        s.titles.1 = head;
        for &(a, b, w, style) in &columns {
            let (l, seen) = self.look(style);
            // A style of all columns there are is not printed.
            let style = if seen && b - a < 1000 { l } else { 0 };
            s.columns.push(Column { first: a, last: b - 1, width: Some(-w), hidden: w <= 0.0, style });
        }
        let column = |c: u32| columns.partition_point(|x| x.1 <= c);
        let usual_style = |c: u32| columns.get(column(c)).map_or("Default", |x| x.3);
        let xs = |c: u32| -> f32 {
            let k = column(c);
            columns[..k].iter().map(|x| (x.1 - x.0) as f32 * x.2).sum::<f32>() + columns.get(k).map_or(0.0, |x| (c - x.0) as f32 * x.2)
        };

        let mut drawing = String::new();
        for e in t.elements().filter(|e| e.name() == "shapes").flat_map(|e| e.elements()) {
            self.shape(e, (0.0, 0.0), &mut drawing);
        }
        let (mut row, mut y) = (0u32, 0f32);
        let mut heads: Option<(u32, u32)> = None;
        for (e, is_head) in rows {
            let n = e.num::<u32>("number-rows-repeated").unwrap_or(1).max(1);
            if row >= ROWS {
                break;
            }
            let c = o.chain(0, "table-row", e.attr("style-name").unwrap_or(""));
            let h = prop(&c, "table-row-properties", "row-height").and_then(len).unwrap_or(usual_h).clamp(0.0, 5000.0);
            let hidden = matches!(e.attr("visibility"), Some("collapse" | "filter"));
            if prop(&c, "table-row-properties", "break-before") == Some("page") && row > 0 {
                s.row_breaks.push(row);
            }
            if is_head {
                heads = Some((heads.map_or(row, |h| h.0), row + n - 1));
            }
            let own = e.attr("default-cell-style-name");
            let mut cells: Vec<Cell> = Vec::new();
            let mut at = 0;
            let mut full = false;
            for k in e.elements().filter(|k| matches!(k.name(), "table-cell" | "covered-table-cell")) {
                let times = k.num::<u32>("number-columns-repeated").unwrap_or(1).clamp(1, COLS);
                full |= k.elements().next().is_some() || k.attr("value-type").is_some() || k.attr("formula").is_some() || k.attr("value").is_some();
                cells.push(Cell { e: k, col: at, times });
                at = (at + times).min(COLS);
            }
            // Rows at the end of the sheet that repeat are there for show.
            let repeats = if row + n >= 65_536 || n > 5000 { if full { n.min(5000) } else { 0 } } else { n };
            for i in 0..repeats {
                let r = row + i;
                let top = y + i as f32 * if hidden { 0.0 } else { h };
                if (h - usual_h).abs() > 0.01 || hidden {
                    let to = s.rows.entry(r).or_default();
                    (to.height, to.hidden) = (Some(h), hidden);
                }
                for k in &cells {
                    self.cell(&mut s, r, k, own, &usual_style, &xs, top, i == 0, &mut drawing);
                }
            }
            y += n as f32 * if hidden { 0.0 } else { h };
            row = row.saturating_add(n);
        }
        s.titles.0 = heads;
        if let Some(p) = t.attr_text("print-ranges") {
            s.print = formats::ranges(&p);
        }
        s.drawing = drawing;
        self.conditions(t, &mut s);
        s
    }

    #[allow(clippy::too_many_arguments)]
    fn cell(&mut self, s: &mut Sheet, r: u32, k: &Cell<'a>, row_style: Option<&'a str>, usual: &dyn Fn(u32) -> &'a str, xs: &dyn Fn(u32) -> f32, y: f32, first: bool, drawing: &mut String) {
        let e = k.e;
        let name = e.attr("style-name").or(row_style).unwrap_or_else(|| usual(k.col));
        let (style, seen) = self.look(name);
        if first {
            if self.o.asked.comments {
                s.comments.extend(e.elements().filter(|a| a.name() == "annotation").map(|a| ((r, k.col), self.o.comment(a))));
            }
            for x in e.elements().filter(|x| is_shape(x.name()) || x.name() == "a" && x.elements().any(|y| is_shape(y.name()))) {
                // In a cell places are measured from its corner.
                self.shape(x, (xs(k.col), y), drawing);
            }
            // Notes that are always shown are printed too.
            for a in e.elements().filter(|a| a.name() == "annotation" && a.attr("display") == Some("true")) {
                let (x, top) = (xs(k.col + 1), y);
                self.note(a, (x, top), drawing);
            }
        }
        if e.name() == "covered-table-cell" {
            if seen {
                for c in k.col..(k.col + k.times.min(500)).min(COLS) {
                    s.set(r, c, Value::Blank, style);
                }
            }
            return;
        }
        let (across, down) = (e.num::<u32>("number-columns-spanned").unwrap_or(1).clamp(1, COLS), e.num::<u32>("number-rows-spanned").unwrap_or(1).clamp(1, ROWS));
        if across > 1 || down > 1 {
            for i in 0..k.times.min(1000) {
                let c = k.col + i * across;
                s.merges.push([r, c, r + down - 1, (c + across - 1).min(COLS - 1)]);
            }
        }
        let (value, links) = self.value(e, name);
        if value == Value::Blank {
            // Colours to the end of the sheet are not printed.
            if seen && k.times < 1000 || across > 1 || down > 1 {
                for c in k.col..(k.col + k.times).min(COLS) {
                    s.set(r, c, Value::Blank, style);
                }
            }
            return;
        }
        for c in k.col..(k.col + k.times).min(COLS) {
            s.set(r, c, value.clone(), style);
            if let Some(l) = &links {
                s.links.push(([r, c, r, c], formats::target(l)));
            }
        }
    }

    /// What is in a cell, and where its text leads.
    fn value(&mut self, e: El<'a>, name: &'a str) -> (Value, Option<String>) {
        let o = self.o;
        let mut text = Runs::default();
        let base = chars(o, 0, name);
        let mut any = false;
        for p in e.elements().filter(|p| matches!(p.name(), "p" | "h")) {
            if any {
                super::inline::Sink::text(&mut text, &base, "\n");
            }
            any = true;
            let own: Vec<El> = p.attr("style-name").map(|n| o.chain(0, "paragraph", n)).iter().flat_map(|c| c.iter()).filter(|s| s.name() != "default-style").copied().collect();
            let c = if own.is_empty() { base.clone() } else { o.chars(&base, &own) };
            let mut space = true;
            walk(o, 0, p, &c, &mut space, &mut text);
        }
        let shown: String = text.list.iter().map(|r| r.1.as_str()).collect();
        let link = text.list.iter().find_map(|r| r.2.clone());
        let kind = e.attr("value-type").unwrap_or("");
        let number = |v: f64| if !shown.is_empty() { Value::Shown(v, shown.clone()) } else { Value::Num(v) };
        let v = match kind {
            "float" | "percentage" | "currency" => e.num::<f64>("value").map(number),
            "date" => e.attr("date-value").and_then(formats::date).map(number),
            "time" => e.attr("time-value").and_then(formats::time).map(number),
            "boolean" => Some(Value::Shown(if e.attr("boolean-value") == Some("true") { 1.0 } else { 0.0 }, if any { shown.clone() } else { e.attr("boolean-value").unwrap_or("").to_uppercase() })),
            _ => None,
        };
        let v = match v {
            Some(v) => v,
            None if any && !shown.is_empty() => {
                if text.list.iter().all(|r| r.0 == base) {
                    Value::Text(shown)
                } else {
                    Value::Rich(text.list.iter().map(|r| ((r.0 != base).then(|| font(&r.0, None)), r.1.clone())).collect())
                }
            }
            None => match (e.attr_text("string-value"), e.attr_text("formula")) {
                (Some(t), _) if !t.is_empty() => Value::Text(t.into_owned()),
                // Worked out here when nobody has before.
                (None, Some(f)) if kind.is_empty() && !any => Value::Formula(formats::formula(&f)),
                _ => Value::Blank,
            },
        };
        (v, link)
    }

    /// A shape on the sheet; `at` is the corner that its place counts from.
    fn shape(&mut self, e: El<'a>, at: (f32, f32), out: &mut String) {
        let p = shapes::place(if e.name() == "a" { e.elements().find(|c| is_shape(c.name())).unwrap_or(e) } else { e });
        let q = shapes::Place { x: p.x + at.0, y: p.y + at.1, ..p };
        let mut s = String::new();
        shapes::draw_at(self.o, 0, e, q, self, 0, &mut s);
        if s.is_empty() {
            return;
        }
        let b = q.bounds();
        // A group that changes nothing holds it, so that it keeps its turn.
        let (x, y, w, h) = (b[0], b[1], (b[2] - b[0]).max(0.1), (b[3] - b[1]).max(0.1));
        let m = [x, y, w, h].map(emu);
        let g = format!("<grpSp><grpSpPr><xfrm><off x=\"{0}\" y=\"{1}\"/><ext cx=\"{2}\" cy=\"{3}\"/><chOff x=\"{0}\" y=\"{1}\"/><chExt cx=\"{2}\" cy=\"{3}\"/></xfrm></grpSpPr>{s}</grpSp>", m[0], m[1], m[2], m[3]);
        out.push_str(&book::place(x, y, w, h, &g));
    }

    /// A note beside the corner `at` of its cell.
    fn note(&mut self, a: El<'a>, at: (f32, f32), out: &mut String) {
        let style = Style::of(self.o, 0, a);
        let start = Chars { font: "Liberation Sans".into(), size: 10.0, ..Chars::default() };
        let text = body::write(self.o, a, &style, &start, self);
        if text.is_empty() {
            return;
        }
        let size = |n: &str| a.attr(n).and_then(len);
        let lines = a.elements().filter(|p| p.name() == "p").count().max(1) as f32;
        let (w, h) = (size("width").unwrap_or(82.0), size("height").unwrap_or(lines * 12.0 + 8.0));
        let (x, y) = (size("x").unwrap_or(at.0 + 14.0), size("y").unwrap_or((at.1 - h - 4.0).max(2.0)));
        let fill = style.get("fill-color").and_then(color).unwrap_or([255, 255, 192]);
        let (dx, dy) = (at.0 - x, at.1 + 2.0 - y);
        let m = [w, h, dx, dy].map(|v| (v * 100.0).round() as i64);
        let s = format!(
            "<sp><spPr><xfrm><off x=\"{5}\" y=\"{6}\"/><ext cx=\"{7}\" cy=\"{8}\"/></xfrm><custGeom><pathLst><path w=\"{0}\" h=\"{1}\"><moveTo><pt x=\"0\" y=\"0\"/></moveTo><lnTo><pt x=\"{0}\" y=\"0\"/></lnTo><lnTo><pt x=\"{0}\" y=\"{1}\"/></lnTo><lnTo><pt x=\"0\" y=\"{1}\"/></lnTo><close/></path><path w=\"{0}\" h=\"{1}\" fill=\"none\"><moveTo><pt x=\"0\" y=\"0\"/></moveTo><lnTo><pt x=\"{2}\" y=\"{3}\"/></lnTo></path></pathLst></custGeom><solidFill><srgbClr val=\"{4}\"/></solidFill><ln w=\"3175\"><solidFill><srgbClr val=\"000000\"/></solidFill></ln></spPr>{text}</sp>",
            m[0], m[1], m[2], m[3], super::super::word::hex(fill), emu(x), emu(y), emu(w), emu(h)
        );
        out.push_str(&book::place(x, y, w, h, &s));
    }

    /// The page that a sheet is printed on.
    fn page(&mut self, s: &mut Sheet, master: Option<&str>) {
        let o = self.o;
        let Some(m) = master.and_then(|n| o.master(n)).or_else(|| o.master("Default")).or(o.masters.first().copied()) else { return };
        let Some(l) = o.layout(m) else { return };
        let get = |n: &str| attr_in(l, "page-layout-properties", n);
        let size = |n: &str| get(n).and_then(len);
        let g = &mut s.page;
        let (w, h) = (size("page-width").unwrap_or(595.3).clamp(20.0, 20_000.0), size("page-height").unwrap_or(841.9).clamp(20.0, 20_000.0));
        g.size = Some((w, h));
        let side = |n: &str| size(n).or_else(|| size("margin")).unwrap_or(56.7).max(0.0);
        let [top, right, bottom, left] = ["margin-top", "margin-right", "margin-bottom", "margin-left"].map(side);
        g.margin = [top, right, bottom, left, top, bottom];
        let print = get("print").unwrap_or("charts drawings objects zero-values");
        (g.grid, g.headings, s.zeros) = (print.contains("grid"), print.contains("headers"), print.contains("zero-values"));
        g.across_first = get("print-page-order") == Some("ltr");
        g.first_number = get("first-page-number").and_then(|n| n.parse().ok()).filter(|n| *n > 0);
        g.center = (matches!(get("table-centering"), Some("horizontal" | "both")), matches!(get("table-centering"), Some("vertical" | "both")));
        g.scale = get("scale-to").and_then(percent).map_or(100, |k| (k * 100.0).round() as u32).clamp(10, 400);
        let n = |a: &str| get(a).and_then(|v| v.parse::<u32>().ok()).filter(|n| *n > 0);
        // So many pages in all are as many down as are needed for that.
        g.fit = match (n("scale-to-X"), n("scale-to-Y"), n("scale-to-pages")) {
            (None, None, None) => None,
            (None, None, Some(p)) => Some(if p == 1 { (1, 1) } else { (1, p) }),
            (x, y, _) => Some((x.unwrap_or(0), y.unwrap_or(0))),
        };
        for (i, (kind, parts)) in [("header-style", ["header", "header-left", "header-first"]), ("footer-style", ["footer", "footer-left", "footer-first"])].into_iter().enumerate() {
            let part = |n: &str| m.child(n).filter(|e| e.attr("display") != Some("false"));
            let Some(main) = part(parts[0]) else { continue };
            let props = l.child(kind);
            let get = |n: &str| props.and_then(|p| attr_in(p, "header-footer-properties", n)).and_then(len);
            let gap = get(if i == 0 { "margin-bottom" } else { "margin-top" }).unwrap_or(0.0);
            let height = get("height").or(get("min-height")).unwrap_or(21.3).max(0.0);
            let mut code = |e: El<'a>| header(o, e, &self.title);
            let text = code(main);
            let (first, even) = (part(parts[2]).map(&mut code), part(parts[1]).map(&mut code));
            let lines = 1 + text.matches('\n').count();
            if i == 0 {
                g.margin[0] = top + height;
                g.header = text;
            } else {
                g.margin[2] = bottom + height;
                // Its text starts at the top of the footer.
                g.margin[5] = bottom + (height - gap - 11.5 * lines as f32).max(0.0);
                g.footer = text;
            }
            for (slot, t) in [(&mut g.first, first), (&mut g.even, even)] {
                if let Some(t) = t {
                    let v = slot.get_or_insert_with(Default::default);
                    if i == 0 { v.0 = t } else { v.1 = t }
                }
            }
        }
        // What only one of the two has is the same as elsewhere.
        for (n, slot) in [("first", &mut g.first), ("left", &mut g.even)] {
            if let Some(v) = slot {
                if m.child(&format!("header-{n}")).is_none() {
                    v.0 = g.header.clone();
                }
                if m.child(&format!("footer-{n}")).is_none() {
                    v.1 = g.footer.clone();
                }
            }
        }
    }

    /// Formats that depend on what is in the cells: those of styles, and
    /// those of the sheet.
    fn conditions(&mut self, t: El<'a>, s: &mut Sheet) {
        let mut out = String::new();
        let mut order = 0;
        let mut rule = |out: &mut String, areas: &str, body: &str| {
            order += 1;
            let _ = write!(out, "<conditionalFormatting sqref=\"{areas}\">{}</conditionalFormatting>", body.replace("<cfRule", &format!("<cfRule priority=\"{order}\"")));
        };
        let mut seen = false;
        for f in t.elements().filter(|e| e.name() == "conditional-formats").flat_map(|e| e.elements()) {
            let Some(areas) = f.attr_text("target-range-address").map(|a| formats::ranges(&a)).filter(|a| !a.is_empty()) else { continue };
            seen = true;
            let list: Vec<String> = areas.iter().map(book::area).collect();
            let list = list.join(" ");
            for c in f.elements() {
                let body = match c.name() {
                    "condition" => {
                        let change = c.attr("apply-style-name").map(|n| self.change(n));
                        let base = c.attr("base-cell-address").and_then(|b| formats::ranges(b).first().copied());
                        formats::condition(c.attr_text("value").as_deref().unwrap_or(""), change, base, &areas[0])
                    }
                    "date-is" => None,
                    _ => formats::scale(c),
                };
                if let Some(b) = body {
                    rule(&mut out, &list, &b);
                }
            }
        }
        if !seen {
            // Cells by the styles that they have, in rectangles.
            let mut by_style: HashMap<&'a str, Vec<[u32; 4]>> = HashMap::new();
            let (mut row, o) = (0u32, self.o);
            gather(t, false, &mut |e, _| {
                if e.name() != "table-row" {
                    return;
                }
                let n = e.num::<u32>("number-rows-repeated").unwrap_or(1).max(1);
                let mut col = 0u32;
                for k in e.elements().filter(|k| matches!(k.name(), "table-cell" | "covered-table-cell")) {
                    let times = k.num::<u32>("number-columns-repeated").unwrap_or(1).clamp(1, COLS);
                    if let Some(name) = k.attr("style-name").filter(|n| o.style(0, "table-cell", n).is_some_and(|s| s.child("map").is_some())) {
                        let a = [row, col, row.saturating_add(n - 1), col + times - 1];
                        let v = by_style.entry(name).or_default();
                        // One that goes on from the row above.
                        match v.iter_mut().rev().take(64).find(|b| b[2] + 1 == a[0] && b[1] == a[1] && b[3] == a[3]) {
                            Some(b) => b[2] = a[2],
                            None => v.push(a),
                        }
                    }
                    col = (col + times).min(COLS);
                }
                row = row.saturating_add(n);
            });
            let mut names: Vec<_> = by_style.into_iter().collect();
            names.sort_by_key(|n| n.1[0]);
            for (name, areas) in names {
                let list: Vec<String> = areas.iter().map(book::area).collect();
                let maps: Vec<El> = o.style(0, "table-cell", name).into_iter().flat_map(|s| s.elements()).filter(|m| m.name() == "map").collect();
                for m in maps {
                    let change = m.attr("apply-style-name").map(|n| self.change(n));
                    let base = m.attr("base-cell-address").and_then(|b| formats::ranges(b).first().copied());
                    if let Some(b) = formats::condition(m.attr_text("condition").as_deref().unwrap_or(""), change, base, &areas[0]) {
                        rule(&mut out, &list.join(" "), &b);
                    }
                }
            }
        }
        s.conditional = out;
    }

    fn change(&mut self, name: &str) -> usize {
        let c = chars(self.o, 0, name);
        let (l, _) = look(self.o, 0, name, &c);
        self.book.change(&l)
    }
}

/// Finds the columns in a group of header columns.
fn count_columns(t: El, head: El, at: &mut u32, out: &mut Option<(u32, u32)>) {
    for c in t.elements() {
        match c.name() {
            "table-column" => *at = at.saturating_add(c.num::<u32>("number-columns-repeated").unwrap_or(1).max(1)).min(COLS),
            "table-header-columns" => {
                let from = *at;
                count_columns(c, head, at, out);
                if c == head && *at > from {
                    *out = Some((out.map_or(from, |o| o.0), *at - 1));
                }
            }
            "table-columns" | "table-column-group" => count_columns(c, head, at, out),
            _ => {}
        }
    }
}

/// A header or footer in the codes of workbooks.
fn header<'a>(o: &Odf<'a>, e: El<'a>, title: &str) -> String {
    let mut s = String::new();
    let start = Chars { font: "Liberation Sans".into(), size: 10.0, ..Chars::default() };
    let regions: Vec<(char, El)> = e.elements().filter_map(|r| Some((match r.name() {
        "region-left" => 'L',
        "region-center" => 'C',
        "region-right" => 'R',
        _ => return None,
    }, r))).collect();
    // Without regions it is all in the middle, or where it says.
    let list = if regions.is_empty() { vec![('C', e)] } else { regions };
    for (side, r) in list {
        let mut runs = Runs { fields: true, ..Runs::default() };
        let mut side = side;
        for (i, p) in r.elements().filter(|p| matches!(p.name(), "p" | "h")).enumerate() {
            let chain = o.chain(1, "paragraph", p.attr("style-name").unwrap_or(""));
            if side == 'C' && r == e {
                match prop(&chain, "paragraph-properties", "text-align") {
                    Some("start" | "left") => side = 'L',
                    Some("end" | "right") => side = 'R',
                    _ => {}
                }
            }
            let c = o.chars(&start, &chain);
            if i > 0 {
                super::inline::Sink::text(&mut runs, &c, "\n");
            }
            let mut space = true;
            let mut codes = Codes(&mut runs);
            walk(o, 1, p, &c, &mut space, &mut codes);
        }
        if runs.list.iter().all(|r| r.1.trim().is_empty()) {
            continue;
        }
        s.push('&');
        s.push(side);
        for (c, t, _) in &runs.list {
            let face = match (c.bold, c.italic) {
                (true, true) => "Bold Italic",
                (true, false) => "Bold",
                (false, true) => "Italic",
                _ => "Regular",
            };
            let _ = write!(s, "&\"{},{face}\"&{}", c.font.replace('"', ""), c.size.round().max(1.0) as u32);
            let _ = write!(s, "&K{}", super::super::word::hex(c.color.unwrap_or([0; 3])));
            for (on, k) in [(!c.underline.is_empty(), "&U"), (c.strike, "&S"), (c.vert > 0, "&X"), (c.vert < 0, "&Y")] {
                if on {
                    s.push_str(k);
                }
            }
            if t.starts_with('\u{1}') {
                s.push_str(match t.as_str() {
                    "\u{1}N" => "&N",
                    "\u{1}A" => "&A",
                    _ => "&P",
                });
            } else {
                let t = if t.contains("???") { t.replace("???", title) } else { t.clone() };
                s.push_str(&t.replace('&', "&&"));
            }
            for (on, k) in [(!c.underline.is_empty(), "&U"), (c.strike, "&S"), (c.vert > 0, "&X"), (c.vert < 0, "&Y")] {
                if on {
                    s.push_str(k);
                }
            }
        }
    }
    s
}

/// Runs in which all fields are codes.
struct Codes<'r>(&'r mut Runs);

impl<'a> super::inline::Sink<'a> for Codes<'_> {
    fn text(&mut self, c: &Chars, t: &str) {
        super::inline::Sink::text(self.0, c, t);
    }
    fn field(&mut self, c: &Chars, code: &'static str, _: &str) {
        let t = match code {
            "NUMPAGES" => "\u{1}N",
            "SHEET" => "\u{1}A",
            _ => body::PAGE,
        };
        self.0.list.push((c.clone(), t.into(), None));
    }
    fn link(&mut self, _: Option<&str>) {}
    fn other(&mut self, _: El<'a>, _: &Chars) {}
}

impl<'a> Target<'a> for Reader<'_, 'a> {
    fn word(&self) -> bool {
        false
    }

    fn image(&mut self, key: &str, data: &mut dyn FnMut() -> Option<Vec<u8>>) -> Option<String> {
        if !self.images.contains_key(key) {
            let id = data().map(|d| self.book.media(d));
            self.images.insert(key.to_string(), id);
        }
        self.images[key].clone()
    }

    fn chart(&mut self, xml: String) -> String {
        self.book.chart(xml)
    }

    fn text(&mut self, e: El<'a>, style: &Style<'a>) -> String {
        let start = Chars { font: "Liberation Sans".into(), size: 10.0, ..Chars::default() };
        body::write(self.o, e, style, &start, self)
    }
}
