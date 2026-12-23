//! Documents of Apple Pages, Numbers and Keynote: those of 2003 (Keynote
//! 1), of iWork '05 to '09 and of the versions since 2013.

mod iwa;
mod keynote1;
mod model;
mod new;
mod shapes;
mod xml;

use super::super::zip::Zip;
use super::super::{Flow, PagedDocument};
use super::dom::Dom;
use super::{abw, docx, slides};
use crate::error::{Error, Result};
use model::*;
use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::Arc;

/// The files of a document, which may be in a folder of the archive.
pub struct Files {
    zip: Zip,
    folder: String,
    known: RefCell<HashMap<String, Option<Arc<Vec<u8>>>>>,
    /// Whether comments were asked for.
    comments: bool,
}

impl Files {
    fn get(&self, name: &str) -> Option<Arc<Vec<u8>>> {
        if let Some(d) = self.known.borrow().get(name) {
            return d.clone();
        }
        let full = format!("{}{name}", self.folder);
        let d = self.zip.find(&full).or_else(|| self.zip.find(name)).and_then(|e| self.zip.read(e)).filter(|d| !d.is_empty()).map(Arc::new);
        self.known.borrow_mut().insert(name.into(), d.clone());
        d
    }
}

/// The main files of the older formats.
const MAIN: [&str; 6] = ["index.apxl", "index.apxl.gz", "index.xml", "index.xml.gz", "presentation.apxl", "presentation.apxl.gz"];

/// The folder in the archive that has the document.
fn folder(z: &Zip) -> Option<String> {
    let mut names: Vec<&str> = z.entries.iter().map(|e| e.name.as_str()).filter(|n| !n.starts_with("__MACOSX")).collect();
    names.sort_by_key(|n| n.len());
    names.iter().find_map(|n| {
        let low = n.to_ascii_lowercase();
        let main = MAIN.iter().copied().chain(["index.zip", "index/document.iwa"]).find(|m| low == *m || low.ends_with(&format!("/{m}")))?;
        Some(n[..n.len() - main.len()].to_string())
    })
}

pub fn is_iwork(z: &Zip) -> bool {
    folder(z).is_some()
}

pub fn open(z: Zip, flow: &Flow) -> Result<Box<dyn PagedDocument>> {
    let folder = folder(&z).unwrap_or_default();
    let files = Files { zip: z, folder, known: RefCell::default(), comments: flow.comments || flow.margin_comments };
    let bad = |what: &str| Error::Unsupported(format!("this document of Apple iWork: {what}"));
    if let Some(d) = MAIN.iter().find_map(|m| files.get(m)) {
        let data = abw::gunzip(&d).unwrap_or_else(|| d.to_vec());
        let dom = Dom::parse(data);
        let root = dom.root();
        return match root.name() {
            "presentation" if root.child("slide-list").is_some_and(|s| s.find("bullets").is_some()) && root.child("size").is_none() => show(keynote1::read(&dom, &files).ok_or_else(|| bad("no slides"))?, "KEY", flow),
            "presentation" => show(xml::keynote(&dom, &files).ok_or_else(|| bad("no slides"))?, "KEY", flow),
            _ if root.find("workspace-array").is_some() => show(sheets(xml::numbers(&dom, &files).ok_or_else(|| bad("no sheets"))?), "NUMBERS", flow),
            "document" => {
                let (p, s) = xml::pages(&dom, &files).ok_or_else(|| bad("no text"))?;
                Ok(Box::new(docx::open_made(p.word.finish(&s), "PAGES", flow)?))
            }
            _ => Err(bad("its index cannot be read")),
        };
    }
    let o = iwa::Objects::read(&files.zip, &files.folder);
    match new::kind(&o) {
        Some("KEY") => show(new::keynote(&o, &files).ok_or_else(|| bad("no slides"))?, "KEY", flow),
        Some("NUMBERS") => show(sheets(new::numbers(&o, &files).ok_or_else(|| bad("no sheets"))?), "NUMBERS", flow),
        Some(_) => {
            let (p, s) = new::pages(&o, &files).ok_or_else(|| bad("no text"))?;
            Ok(Box::new(docx::open_made(p.word.finish(&s), "PAGES", flow)?))
        }
        // Encrypted ones have nothing that can be read.
        None => Err(bad(if files.zip.find(&format!("{}.iwpv2", files.folder)).is_some() { "it has a password" } else { "it has no index" })),
    }
}

fn show(s: Slides, kind: &'static str, flow: &Flow) -> Result<Box<dyn PagedDocument>> {
    Ok(Box::new(slides::open(s.deck.finish(), "ppt/presentation.xml", kind, flow)?))
}

/// The smallest box around things: left, top, width, height.
fn bounds(items: &[Item]) -> [f32; 4] {
    let mut b = [f32::MAX, f32::MAX, f32::MIN, f32::MIN];
    for i in items {
        let [x, y, w, h] = i.at;
        b = [b[0].min(x), b[1].min(y), b[2].max(x + w), b[3].max(y + h)];
    }
    if items.is_empty() { [0.0; 4] } else { [b[0], b[1], b[2] - b[0], b[3] - b[1]] }
}

/// The size of a paper by a name such as `na-letter` or `iso-a4`.
pub fn paper(name: &str) -> (f32, f32) {
    let low = name.to_ascii_lowercase();
    let is = |n: &str| low.split(|c: char| !c.is_ascii_alphanumeric()).any(|p| p == n);
    let series = |letter: char| low.split(|c: char| !c.is_ascii_alphanumeric()).find_map(|p| p.strip_prefix(letter)?.parse::<i32>().ok().filter(|n| (0..=10).contains(n)));
    let halved = |w: f32, h: f32, n: i32| (0..n).fold((w, h), |s, _| ((s.1 / 2.0).floor(), s.0));
    let mm = |s: (f32, f32)| ((s.0 * 72.0 / 25.4).round(), (s.1 * 72.0 / 25.4).round());
    if is("letter") {
        (612.0, 792.0)
    } else if is("legal") {
        (612.0, 1008.0)
    } else if is("tabloid") || is("ledger") {
        (792.0, 1224.0)
    } else if is("executive") {
        (522.0, 756.0)
    } else if let Some(n) = series('a') {
        mm(halved(841.0, 1189.0, n))
    } else if let Some(n) = series('b') {
        mm(if is("jis") { halved(1030.0, 1456.0, n) } else { halved(1000.0, 1414.0, n) })
    } else {
        (595.0, 842.0)
    }
}

// --- numbers -------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq)]
pub enum NumberKind {
    Decimal,
    Currency,
    Percent,
    Scientific,
    Fraction,
}

pub struct NumberFormat {
    pub kind: NumberKind,
    /// `None`: as many as there are.
    pub places: Option<usize>,
    pub currency: String,
    /// 0 minus, 1 red, 2 in parentheses, 3 both.
    pub negative: i32,
    pub thousands: bool,
    pub accounting: bool,
    /// Denominators: digits below zero, or one to count in.
    pub fraction: i32,
    /// Nobody chose a format.
    pub plain: bool,
}

/// Stands in a format code for as many decimal places as there are.
pub const OPEN: &str = ".##########";

/// The sign of a currency by its code.
pub fn currency(code: &str) -> String {
    let sign = match code {
        "USD" | "" => "$",
        "EUR" => "€",
        "GBP" => "£",
        "JPY" => "JP¥",
        "CNY" => "CN¥",
        "INR" => "₹",
        "KRW" => "₩",
        "RUB" => "₽",
        "CAD" => "CA$",
        "AUD" => "A$",
        // Codes keep away from the number.
        c => return format!("{c}\u{A0}"),
    };
    sign.into()
}

/// The same as a format code of Excel.
pub fn number_code(f: &NumberFormat) -> String {
    let whole = if f.thousands && !f.plain { "#,##0" } else { "0" };
    let places = match f.places {
        None => OPEN.into(),
        Some(0) => String::new(),
        Some(n) => format!(".{}", "0".repeat(n.min(30))),
    };
    if f.plain {
        return String::new();
    }
    let number = match f.kind {
        NumberKind::Percent => format!("{whole}{places}%"),
        NumberKind::Scientific => format!("0{places}E+00"),
        NumberKind::Fraction => match f.fraction {
            n if n > 0 => format!("# ?/{n}"),
            n => format!("# {0}/{0}", "?".repeat((-n).clamp(1, 3) as usize)),
        },
        NumberKind::Currency => {
            format!("\"{}\"{whole}{places}", currency(&f.currency))
        }
        NumberKind::Decimal => format!("{whole}{places}"),
    };
    if let Some((sign, rest)) = number.strip_prefix('"').and_then(|n| n.split_once('"')).filter(|_| f.accounting) {
        // The sign at the left edge, the number at the right one.
        return format!("\"{sign}\u{A0}\"{rest};\"{sign}\u{A0}(\"{rest}\")\"");
    }
    match f.negative {
        1 => format!("{number};[Red]{number}"),
        2 => format!("{number};({number})"),
        3 => format!("{number};[Red]({number})"),
        _ => format!("{number};-{number}"),
    }
}

/// The label of a list's entry: its number by kind (`upper-roman`) in a
/// format where `%L` stands for it and `%P` for those of the levels above.
pub fn label(kind: &str, format: &str, counts: &[u32]) -> String {
    let n = counts.last().copied().unwrap_or(1).max(1);
    let above: String = counts[..counts.len().saturating_sub(1)].iter().filter(|n| **n > 0).map(|n| format!("{n}.")).collect();
    format.replace("%P", &above).replace("%L", &count(number_kind(kind), n))
}

/// How a page or an entry is numbered: "decimal", "upperRoman" and so on.
pub fn number_kind(kind: &str) -> &'static str {
    let upper = kind.contains("upper");
    match kind {
        k if k.contains("roman") => if upper { "upperRoman" } else { "lowerRoman" },
        k if k.contains("alpha") => if upper { "upperLetter" } else { "lowerLetter" },
        _ => "decimal",
    }
}

/// A number of such a kind.
pub fn count(kind: &str, n: u32) -> String {
    match kind {
        "upperRoman" | "lowerRoman" => roman(n, kind == "upperRoman"),
        "upperLetter" | "lowerLetter" => letters(n, kind == "upperLetter"),
        _ => n.to_string(),
    }
}

fn letters(n: u32, upper: bool) -> String {
    let mut s = Vec::new();
    let mut n = n;
    while n > 0 {
        s.push((if upper { b'A' } else { b'a' } + ((n - 1) % 26) as u8) as char);
        n = (n - 1) / 26;
    }
    s.iter().rev().collect()
}

fn roman(mut n: u32, upper: bool) -> String {
    let mut s = String::new();
    n = n.min(5000);
    for (v, t) in [(1000, "m"), (900, "cm"), (500, "d"), (400, "cd"), (100, "c"), (90, "xc"), (50, "l"), (40, "xl"), (10, "x"), (9, "ix"), (5, "v"), (4, "iv"), (1, "i")] {
        while n >= v {
            s.push_str(t);
            n -= v;
        }
    }
    if upper { s.to_uppercase() } else { s }
}

// --- sheets --------------------------------------------------------------------

/// The sheets of a spreadsheet as they are printed: each is a canvas that is
/// cut into pages, tables between their rows and columns.
fn sheets(list: Vec<Canvas>) -> Slides {
    let size = list.first().map_or((595.0, 842.0), |c| c.paper);
    let mut out = Slides::new(size);
    for c in &list {
        canvas(c, &mut out);
    }
    if out.deck.len() == 0 {
        out.slide(None, &[], true);
    }
    out
}

/// The height of a table's title, and its whole size.
fn table_size(g: &Grid) -> (f32, (f32, f32)) {
    let title = g.name.as_ref().map_or(0.0, |n| n.1.size * 1.6);
    (title, (g.cols.iter().sum(), title + g.rows.iter().sum::<f32>()))
}

/// Where a length is cut so that each piece has room. Each span tells where
/// something starts and ends, where it may be cut, and what it repeats.
fn cuts(total: f32, room: f32, spans: &[(f32, f32, Vec<f32>, f32)], rows: bool) -> Vec<f32> {
    let mut v = vec![0.0];
    let mut at = 0.0;
    while v.len() < 4000 {
        let again = spans.iter().filter(|s| s.0 < at - 0.5 && s.1 > at + 0.5).map(|s| s.3).fold(0.0, f32::max);
        let full = at + (room - again).max(room * 0.2);
        if total <= full + 0.5 {
            break;
        }
        let mut cut = full;
        let mut first = None;
        loop {
            let mut next = cut;
            for (a, b, breaks, _) in spans.iter().filter(|s| s.0 < cut - 0.01 && s.1 > cut + 0.5) {
                let best = breaks.iter().copied().filter(|k| *k <= cut + 0.01 && *k > at + 0.5).fold(f32::MIN, f32::max);
                if best > f32::MIN {
                    next = next.min(best);
                } else if breaks.is_empty() && *a > at + 1.0 && b - a <= room {
                    next = next.min(*a);
                }
            }
            if next >= cut - 0.01 {
                break;
            }
            cut = next;
            // Rows of tables side by side may never end together: then a
            // few of them reach into the margin.
            let near = *first.get_or_insert(next);
            if rows && cut < full - room * 0.15 && near >= full - room * 0.15 {
                cut = near;
                break;
            }
        }
        at = if cut > at + 1.0 { cut } else { full };
        v.push(at);
    }
    v
}

fn canvas(c: &Canvas, out: &mut Slides) {
    let k = c.scale;
    let (pw, ph) = c.paper;
    let room = (((pw - c.margin[1] - c.margin[3]) / k).max(20.0), ((ph - c.margin[0] - c.margin[2]) / k).max(20.0));
    let mut spans = (Vec::new(), Vec::new());
    let mut end = (1.0f32, 1.0f32);
    for i in &c.items {
        let [x, y, w, h] = i.at;
        if let Kind::Table(g) = &i.kind {
            // Its title is above it.
            let (title, (w, h)) = table_size(g);
            let y = y - title;
            let sum = |from: f32, v: &[f32]| -> Vec<f32> { std::iter::once(from).chain(v.iter().scan(from, |a, b| { *a += b; Some(*a) })).collect() };
            spans.0.push((x, x + w, sum(x, &g.cols), g.cols[..g.head.1].iter().sum()));
            let mut rows = sum(y + title, &g.rows);
            // The title stays with the first rows.
            rows[0] = y;
            rows.drain(1..(1 + g.head.0).min(rows.len()));
            spans.1.push((y, y + h, rows, g.rows[..g.head.0].iter().sum()));
            end = (end.0.max(x + w), end.1.max(y + h));
        } else {
            spans.0.push((x, x + w, Vec::new(), 0.0));
            spans.1.push((y, y + h, Vec::new(), 0.0));
            end = (end.0.max(x + w), end.1.max(y + h));
        }
    }
    let (xs, ys) = (cuts(end.0, room.0, &spans.0, false), cuts(end.1, room.1, &spans.1, true));
    for (yi, &y0) in ys.iter().enumerate() {
        let y1 = ys.get(yi + 1).copied().unwrap_or(f32::MAX);
        for (xi, &x0) in xs.iter().enumerate() {
            let x1 = xs.get(xi + 1).copied().unwrap_or(f32::MAX);
            let mut items = Vec::new();
            for i in &c.items {
                let [x, y, w, h] = i.at;
                let mut own = match &i.kind {
                    Kind::Table(g) => {
                        // Counted from the first row.
                        let Some((g, dx, dy)) = part(g, (x0 - x, x1 - x), (y0 - y, y1 - y)) else { continue };
                        Item::new([x + dx, y + dy, g.cols.iter().sum(), g.rows.iter().sum()], Kind::Table(Box::new(g)))
                    }
                    _ if x < x1 - 0.5 && x + w >= x0 - 0.01 && y < y1 - 0.5 && y + h >= y0 - 0.01 && (w > 0.0 || h > 0.0) && (x + w > x0 + 0.5 || w < 0.5) && (y + h > y0 + 0.5 || h < 0.5) => i.clone(),
                    _ => continue,
                };
                (own.at[0], own.at[1]) = (own.at[0] - x0, own.at[1] - y0);
                let mut own = scaled(&own, k);
                (own.at[0], own.at[1]) = (own.at[0] + c.margin[3], own.at[1] + c.margin[0]);
                items.push(own);
            }
            if items.is_empty() && (xi > 0 || yi > 0) {
                continue;
            }
            for (s, top) in [(&c.header, true), (&c.footer, false)] {
                if !s.is_empty() {
                    let h = 60.0;
                    let at = [c.margin[3], if top { c.insets.0 } else { ph - c.insets.1 - h }, pw - c.margin[1] - c.margin[3], h];
                    let text = Text { story: s.clone(), pad: [0.0; 4], valign: if top { "t" } else { "b" }, shrink: false, columns: (1, 0.0) };
                    items.push(Item::new(at, Kind::Shape(String::new(), (at[2], h), Some(text))));
                }
            }
            out.page(c.paper, &items);
        }
    }
}

/// The rows and columns of a table that begin in a range, with the headers
/// once more when it began before; and where that part is, from the table's
/// own corner.
fn part(g: &Grid, (x0, x1): (f32, f32), (y0, y1): (f32, f32)) -> Option<(Grid, f32, f32)> {
    let title = table_size(g).0;
    let pick = |v: &[f32], from: f32, a: f32, b: f32, head: usize| -> (Vec<usize>, f32) {
        let mut at = from;
        let mut out = Vec::new();
        let mut start = None;
        for (i, w) in v.iter().enumerate() {
            if at >= a - 0.5 && at < b - 0.5 {
                start.get_or_insert(at);
                out.push(i);
            }
            at += w;
        }
        // Headers again.
        let first = out.first().copied().unwrap_or(0);
        if first > head && head > 0 {
            out.splice(0..0, 0..head);
        }
        (out, start.unwrap_or(0.0))
    };
    let (cols, dx) = pick(&g.cols, 0.0, x0, x1, g.head.1);
    // The title goes with the first row.
    let (rows, dy) = pick(&g.rows, 0.0, if y0 <= 0.0 { f32::MIN } else { y0 }, y1, g.head.0);
    if cols.is_empty() || rows.is_empty() {
        return None;
    }
    let first = rows[0] == 0 && dy <= 0.5 && y0 <= 0.5 - title;
    if cols.len() == g.cols.len() && rows.len() == g.rows.len() {
        return Some((g.clone(), 0.0, 0.0));
    }
    let mut p = Grid { name: g.name.clone().filter(|_| first && cols[0] == 0 && dx < 0.5), cols: cols.iter().map(|c| g.cols[*c]).collect(), rows: rows.iter().map(|r| g.rows[*r]).collect(), head: g.head, cells: Default::default(), usual: g.usual.clone() };
    for (y, r) in rows.iter().enumerate() {
        for (x, c) in cols.iter().enumerate() {
            if let Some(cell) = g.cells.get(&(*r as u32, *c as u32)) {
                let mut cell = cell.clone();
                if x == 0 && cell.span == Some((0, 0)) {
                    // A cell over several columns that began on another page
                    // goes on without its text.
                    let left = (0..*c).rev().find_map(|k| g.cells.get(&(*r as u32, k as u32)).filter(|o| o.span.is_some_and(|s| s.0 == 1 && k + s.1 as usize > *c)).map(|o| (k, o)));
                    if let Some((k, o)) = left {
                        cell = Cell { story: Story::default(), comments: Vec::new(), span: Some((1, (k as u32 + o.span.unwrap().1) - *c as u32)), ..o.clone() };
                    }
                }
                if let Some(s) = &mut cell.span {
                    *s = (s.0.min((rows.len() - y) as u32), s.1.min((cols.len() - x) as u32));
                }
                p.cells.insert((y as u32, x as u32), cell);
            }
        }
    }
    Some((p, dx, dy))
}

fn scaled(i: &Item, k: f32) -> Item {
    if (k - 1.0).abs() < 1e-3 {
        return i.clone();
    }
    let story = |s: &Story| {
        let mut s = s.clone();
        for p in &mut s.paras {
            let l = &mut p.look;
            for v in [&mut l.left, &mut l.right, &mut l.first, &mut l.before, &mut l.after] {
                *v *= k;
            }
            l.tabs.iter_mut().for_each(|t| t.at *= k);
            p.end.size *= k;
            if let Some(l) = &mut p.label {
                l.chars.size *= k;
            }
            for b in &mut p.bits {
                if let Bit::Text(c, _) | Bit::Page(c, _) | Bit::Pages(c) = b {
                    c.size *= k;
                }
            }
        }
        s
    };
    let mut o = i.clone();
    o.at = o.at.map(|v| v * k);
    if let Some(p) = &mut o.pen {
        p.width *= k;
    }
    match &mut o.kind {
        Kind::Shape(_, _, Some(t)) => {
            t.story = story(&t.story);
            t.pad = t.pad.map(|v| v * k);
        }
        Kind::Table(g) => {
            g.cols.iter_mut().chain(&mut g.rows).for_each(|v| *v *= k);
            if let Some(n) = &mut g.name {
                n.1.size *= k;
            }
            for c in g.cells.values_mut() {
                c.story = story(&c.story);
                c.pad = c.pad.map(|v| v * k);
                c.borders.iter_mut().flatten().for_each(|b| b.0 *= k);
            }
        }
        Kind::Group(v) => v.iter_mut().for_each(|i| *i = scaled(i, k)),
        _ => {}
    }
    o
}

#[cfg(test)]
mod tests {
    use super::super::super::AnyDocument;
    use super::super::tests::zip;
    use super::*;

    const NS: &str = "xmlns:sfa='a' xmlns:sf='f' xmlns:sl='l' xmlns:ls='s' xmlns:key='k' xmlns:xsi='x'";

    #[test]
    fn texts_of_pages_09() {
        let style = "<sl:stylesheet><sf:styles><sf:paragraphstyle sf:ident='p' sf:name='P'><sf:property-map><sf:fontSize><sf:number sfa:number='20' sfa:type='f'/></sf:fontSize><sf:alignment><sf:number sfa:number='2' sfa:type='i'/></sf:alignment></sf:property-map></sf:paragraphstyle><sf:sectionstyle sf:ident='s'><sf:property-map/></sf:sectionstyle></sf:styles></sl:stylesheet>";
        let body = format!("<sl:document {NS}><sl:slprint-info sf:page-width='420' sf:page-height='595'><sf:page-margins sf:top='50' sf:left='50' sf:bottom='50' sf:right='50' sf:header='20' sf:footer='20'/></sl:slprint-info>{style}<sf:headers><sf:header sf:name='SFWPDefaultOddHeaderIdentifier'><sf:text-storage sf:kind='header'><sf:text-body><sf:p sf:style='p'>page <sf:page-number sf:format='upper-roman'/></sf:p></sf:text-body></sf:text-storage></sf:header></sf:headers><sf:text-storage sf:kind='body'><sf:text-body><sf:section sf:style='s'><sf:layout><sf:p sf:style='p'>First &amp; only<sf:br/></sf:p></sf:layout><sf:page-start sf:page-index='1'/><sf:p sf:style='p'>second<sf:tab/>page</sf:p></sf:section></sf:text-body></sf:text-storage></sl:document>");
        let d = open(zip(&[("index.xml", &body)]), &Default::default()).unwrap();
        assert_eq!((d.page_count(), d.page_size(0)), (2, (420.0, 595.0)));
        let (a, b) = (d.page_text(0), d.page_text(1));
        assert!(a.contains("page I") && a.contains("First & only") && b.contains("page II") && b.contains("second"), "{a}|{b}");
    }

    #[test]
    fn sheets_of_numbers_09() {
        let cells = "<sf:t sf:ct='0'><sf:ct sfa:s='Sum'/></sf:t><sf:n sf:v='1234.5'><sf:cf><sf:number-format sf:format-type='1' sf:format-string='x' sf:format-decimal-places='2' sf:format-currency-code='EUR' sf:format-negative-style='2' sf:format-show-thousands-separator='true'/></sf:cf></sf:n><sf:d sf:ct='255' sf:cell-date='276048000'><sf:cf><sf:date-format sf:fmt='EEEE, d MMMM y'/></sf:cf></sf:d><sf:f><sf:fo sf:fs='=B1'/><sf:r><sf:rn sf:v='0.5'><sf:cf><sf:number-format sf:format-type='2' sf:format-string='x' sf:format-decimal-places='0'/></sf:cf></sf:rn></sf:r></sf:f>";
        let table = format!("<sf:tabular-info><sf:geometry><sf:size sfa:w='200' sfa:h='40'/><sf:position sfa:x='0' sfa:y='20'/></sf:geometry><sf:tabular-model sf:name='Budget' sf:name-is-visible='true'><sf:grid><sf:columns><sf:grid-column sf:width='160'/><sf:grid-column sf:width='140'/></sf:columns><sf:rows><sf:grid-row sf:height='20'/><sf:grid-row sf:height='20'/></sf:rows><sf:datasource>{cells}</sf:datasource></sf:grid></sf:tabular-model></sf:tabular-info>");
        let body = format!("<ls:document {NS}><ls:workspace-array><ls:workspace ls:workspace-name='One'><ls:page-info><sf:layers><sf:layer><sf:drawables>{table}</sf:drawables></sf:layer></sf:layers></ls:page-info></ls:workspace></ls:workspace-array><ls:doc-info><ls:LSFormattingPaperIDProperty><ls:string sfa:string='na-letter'/></ls:LSFormattingPaperIDProperty></ls:doc-info></ls:document>");
        let d = open(zip(&[("My.numbers/index.xml", &body)]), &Default::default()).unwrap();
        assert_eq!((d.page_count(), d.page_size(0)), (1, (612.0, 792.0)));
        let t = d.page_text(0);
        assert!(["Budget", "Sum", "€1,234.50", "Thursday, 1 October 2009", "50%"].iter().all(|s| t.contains(s)), "{t}");
    }

    /// A field with bytes, or a number when there are none.
    fn f(n: u32, b: &[u8]) -> Vec<u8> {
        let mut v = varint((n << 3 | 2) as u64);
        v.extend(varint(b.len() as u64));
        v.extend(b);
        v
    }

    fn n(k: u32, v: u64) -> Vec<u8> {
        [varint((k << 3) as u64), varint(v)].concat()
    }

    fn pair(a: f32, b: f32) -> Vec<u8> {
        [&[0x0D][..], &a.to_le_bytes(), &[0x15], &b.to_le_bytes()].concat()
    }

    fn varint(mut v: u64) -> Vec<u8> {
        let mut out = Vec::new();
        while v > 127 {
            out.push(v as u8 | 128);
            v >>= 7;
        }
        out.push(v as u8);
        out
    }

    /// A file of objects: their numbers, kinds and messages.
    fn file(objects: Vec<(u64, u32, Vec<u8>)>) -> Vec<u8> {
        let mut d = Vec::new();
        for (id, kind, m) in objects {
            let head = [n(1, id), f(2, &[n(1, kind as u64), n(3, m.len() as u64)].concat())].concat();
            d.extend([varint(head.len() as u64), head, m].concat());
        }
        // One literal of Snappy.
        let block = [varint(d.len() as u64), vec![61 << 2], ((d.len() - 1) as u16).to_le_bytes().to_vec(), d].concat();
        let iwa = [&[0u8][..], &(block.len() as u32).to_le_bytes()[..3], &block].concat();
        super::super::tests::zip_of(&[("Index/Document.iwa", &iwa)])
    }

    /// Comments by their place, author and text.
    fn noted(d: &dyn PagedDocument, page: usize) -> Vec<(i32, i32, String)> {
        d.comments(page).iter().map(|((x, y), c)| (x.round() as i32, y.round() as i32, format!("{}{}: {}", c.author, c.date, c.text))).collect()
    }

    fn asked() -> Flow {
        Flow { comments: true, ..Default::default() }
    }

    #[test]
    fn comments_since_2013() {
        let to = |id: u64| n(1, id);
        let place = |x: f32| f(1, &f(1, &[f(1, &pair(x, 40.0)), f(2, &pair(100.0, 80.0))].concat()));
        let day = [&[0x09][..], &86400f64.to_le_bytes()].concat();
        let objects = vec![
            (1, 1, f(2, &to(2))),
            (2, 2, [f(3, &f(2, &to(3))), f(4, &pair(400.0, 300.0))].concat()),
            (3, 4, f(2, &to(4))),
            (4, 5, [f(7, &to(5)), f(7, &to(6)), f(1, &to(99))].concat()),
            // A text with a comment on some of it, and one of its own.
            (5, 2011, [f(1, &place(50.0)), f(4, &to(7))].concat()),
            (6, 2014, [f(1, &f(1, &place(200.0))), f(2, &to(9))].concat()),
            (7, 2001, [f(3, b"Hello there"), f(23, &f(1, &[n(1, 6), f(2, &to(8))].concat()))].concat()),
            (8, 2013, f(1, &to(10))),
            (9, 3056, [f(1, b"Look"), f(3, &to(11)), f(4, &to(10))].concat()),
            (10, 3056, [f(1, "At\nthis\n".as_bytes()), f(2, &day)].concat()),
            (11, 212, f(1, b"Eve")),
        ];
        let z = file(objects);
        let show = |flow: &Flow| open(Zip::open(z.clone().into()).unwrap(), flow).unwrap();
        assert!(show(&Flow::default()).comments(0).is_empty());
        let dated = "2001-01-02T00:00:00Z: At\nthis";
        assert_eq!(noted(&*show(&asked()), 0), [(150, 40, dated.into()), (201, 40, "Eve: Look".into()), (201, 40, dated.into())]);
    }

    #[test]
    fn comments_of_pages_09() {
        let note = |id: &str, t: &str| format!("<sf:annotation sf:target='{id}'><sf:text><sf:text-storage><sf:text-body><sf:p>{t}</sf:p><sf:p>more</sf:p></sf:text-body></sf:text-storage></sf:text></sf:annotation>");
        let body = format!("<sl:document {NS}><sl:slprint-info sf:page-width='420' sf:page-height='595'/><sf:annotations>{}{}</sf:annotations><sf:text-storage sf:kind='body'><sf:text-body><sf:section><sf:layout><sf:p>on <sf:annotation-field sfa:ID='a1'>this</sf:annotation-field></sf:p></sf:layout></sf:section></sf:text-body></sf:text-storage></sl:document>", note("a0", "none"), note("a1", "yes"));
        let d = open(zip(&[("index.xml", &body)]), &asked()).unwrap();
        assert_eq!(d.comments(0).iter().map(|c| c.1.text.clone()).collect::<Vec<_>>(), ["yes\nmore"]);
        assert!(d.page_text(0).contains("on this"));
    }

    #[test]
    fn categories_of_tables() {
        let to = |id: u64| n(1, id);
        let uid = |a: u64| [n(1, a), n(2, 7)].concat();
        let text = |key: u64, t: &str| f(3, &[n(1, key), f(3, t.as_bytes())].concat());
        // A cell with the number of its text, and of its comment.
        let cell = |k: u8, note: u32| [&[5, 3, 0, 0, 0, 0, 0, 0][..], &(8u32 | (note > 0) as u32 * 0x8_0000).to_le_bytes(), &(k as u32).to_le_bytes(), &note.to_le_bytes()].concat();
        let row = |r: u64, v: &[u8], note: u32| {
            let cells: Vec<Vec<u8>> = v.iter().map(|k| cell(*k, note)).collect();
            let places: Vec<u8> = (0..v.len() as u16).flat_map(|i| (i * 20).to_le_bytes()).collect();
            f(5, &[n(1, r), f(6, &cells.concat()), f(7, &places)].concat())
        };
        let string = |t: &str| [n(1, 5), f(5, &f(1, t.as_bytes()))].concat();
        // Quarters of a year, by a date in the second.
        let date = [n(1, 3), f(3, &[&[0x09][..], &(100.0 * 86400f64).to_le_bytes(), &f(2, &[n(1, 261), f(14, b"QQQ yyyy")].concat())].concat())].concat();
        let node = |id: u64, value: &[u8], inner: &[u8]| f(3, &[f(1, &uid(id)), inner.to_vec(), f(7, value)].concat());
        let store = [f(3, &[f(1, &[n(1, 0), f(2, &to(5))].concat()), n(2, 256)].concat()), f(4, &to(6)), f(19, &to(7))].concat();
        let order = [4u64, 5, 0, 6, 2, 1, 3];
        let objects = vec![
            (1, 1, f(1, &to(2))),
            (2, 2, f(2, &to(3))),
            (3, 6000, [f(1, &f(1, &[f(1, &pair(0.0, 0.0)), f(2, &pair(200.0, 100.0))].concat())), f(2, &to(4)), f(5, &to(10))].concat()),
            (4, 6001, [n(6, 4), n(7, 2), n(9, 1), f(4, &store), f(86, &to(8))].concat()),
            (5, 6002, [row(0, &[1, 2], 0), row(1, &[3, 4], 0), row(2, &[5, 6], 9), row(3, &[7, 8], 0)].concat()),
            (6, 6005, (1..=8).flat_map(|k| text(k, ["head", "er", "one", "1", "two", "2", "three", "3"][k as usize - 1])).collect()),
            (7, 6005, f(3, &[n(1, 9), f(10, &to(12))].concat())),
            (8, 6372, f(1, &to(9))),
            (9, 6373, [f(3, &[node(104, &string("Even"), &node(106, &date, &[])), node(105, &string("Odd"), &[])].concat()), n(6, 1), f(15, &(0..4).flat_map(|r| f(1, &uid(100 + r))).collect::<Vec<_>>())].concat()),
            (10, 6318, [f(1, &to(3)), f(2, &to(11))].concat()),
            (11, 6267, [(100..107).flat_map(|r| f(4, &uid(r))).collect::<Vec<_>>(), f(6, &[order[2], order[0], order[3], order[4], order[1], order[5], order[6]].iter().flat_map(|v| varint(*v)).collect::<Vec<_>>())].concat()),
            (12, 3056, f(1, b"even")),
        ];
        let d = open(Zip::open(file(objects).into()).unwrap(), &asked()).unwrap();
        let t: Vec<String> = d.page_text(0).lines().map(|l| l.replace('\t', " ")).filter(|l| !l.trim().is_empty()).collect();
        assert_eq!(t, ["head er", "▼ Even", "▼ Q2 2001", "two 2", "▼ Odd", "one 1", "three 3"]);
        let c = noted(&*d, 0);
        assert_eq!((c.len(), c[0].2.as_str()), (2, ": even"));
        // Its row is the fourth now.
        assert!((c[0].1 - (54 + 3 * 20)).abs() <= 1, "{c:?}");
    }

    #[test]
    fn slides_since_2013() {
        let to = |id: u64| n(1, id);
        let place = f(1, &f(1, &[f(1, &pair(50.0, 40.0)), f(2, &pair(300.0, 80.0))].concat()));
        let shape = f(1, &[place, f(2, &to(8))].concat());
        let objects: Vec<(u64, u32, Vec<u8>)> = vec![
            (1, 1, f(2, &to(2))),
            (2, 2, [f(3, &f(2, &to(3))), f(4, &pair(400.0, 300.0))].concat()),
            (3, 4, f(2, &to(4))),
            (4, 5, [f(7, &to(5)), f(1, &to(9))].concat()),
            (5, 2011, [shape, f(4, &to(6))].concat()),
            (6, 2001, [f(3, "Hello\nthere".as_bytes()), f(5, &f(1, &[n(1, 0), f(2, &to(7))].concat()))].concat()),
            (7, 2022, f(11, &[vec![0x1D], 30f32.to_le_bytes().to_vec(), f(5, b"Courier-Bold")].concat())),
        ];
        let o = iwa::Objects::default();
        assert!(new::kind(&o).is_none());
        let z = file(objects);
        let d = AnyDocument::from_bytes(z.clone(), "").unwrap();
        assert_eq!((d.page_count(), d.page_size(0)), (1, (400.0, 300.0)));
        assert_eq!(d.text(0).trim(), "Hello\nthere");
        for k in (30..z.len()).step_by(3) {
            let mut bad = z.clone();
            bad[k] ^= 0x15;
            let _ = AnyDocument::from_bytes(bad, "").map(|d| d.page_count());
        }
    }

    #[test]
    fn values_as_formats_show_them() {
        // Sunday, 10 July 2022, 8:22:11.5.
        let t = 679_134_131.5;
        assert_eq!(date_text("EEE d MMM yyyy HH:mm:ss.SS", t, false), "Sun 10 Jul 2022 08:22:11.50");
        assert_eq!(date_text("'Day #'DDD', W'ww #F h a Q yy ''", t, true), "Day #191, W29 #2 8 am 3 22 '");
        assert_eq!((duration_text(90061.001, 0, 2, 32), duration_text(3660.0, 1, 4, 8)), ("1:1:01:01.001".into(), "1h 1m".into()));
        assert_eq!(duration_text(-61.0, 2, 8, 16), "-1 minute 1 second");
        assert_eq!((duration_units(3600.0), duration_units(90.5)), ((4, 4), (8, 32)));
        assert_eq!((fraction_text(2.34, -2), fraction_text(-0.75, 8), fraction_text(0.999, -1)), ("2 17/50".into(), "-6/8".into(), "1".into()));
        let c = |code, scale, blank, v| custom_text(&Custom { code, currency: "$", scale, blank }, v);
        assert_eq!(c("'n = '#,##0.0#' ''x'''", 1.0, (false, false), -1234.5), "-n = 1,234.5 'x'");
        assert_eq!(c("#,###K", 0.001, (false, false), 5_600_000.0), "5,600K");
        assert_eq!(c("00,000.##%", 1.0, (false, false), 1.2345), "00,123.45%");
        assert_eq!(c("0.0E+00", 1.0, (false, false), 12345.0), "1.2E+04");
        assert_eq!(c("0,000.00", 1.0, (true, true), 23.5).trim_start_matches(['\u{2007}', '\u{2008}']), "23.5\u{2007}");
        let f = NumberFormat { kind: NumberKind::Currency, places: None, currency: "USD".into(), negative: 0, thousands: true, accounting: false, fraction: -1, plain: false };
        assert_eq!((Value::Number(-1234.0).show(&number_code(&f)), Value::Number(0.5).show(&number_code(&f))), ("-$1,234".into(), "$0.5".into()));
    }

    #[test]
    fn papers_and_labels() {
        assert_eq!((paper("iso-a5"), paper("na-legal"), paper("")), ((420.0, 595.0), (612.0, 1008.0), (595.0, 842.0)));
        assert_eq!((label("upper-roman", "(%L)", &[4]), label("decimal", "%P%L.", &[2, 3])), ("(IV)".into(), "2.3.".into()));
        assert_eq!((letters(28, false), roman(1994, false)), ("ab".into(), "mcmxciv".into()));
        // Two tables whose rows never end together: some may reach into the
        // margin, columns not.
        let rows = |h: f32| (0.0, h * 100.0, (0..=100).map(|k| k as f32 * h).collect::<Vec<_>>(), 0.0);
        let spans = [rows(10.0), rows(10.3)];
        assert!((cuts(1030.0, 500.0, &spans, true)[1] - 494.4).abs() < 0.1);
        assert!(cuts(1030.0, 500.0, &spans, false)[1] < 420.0);
    }
}
