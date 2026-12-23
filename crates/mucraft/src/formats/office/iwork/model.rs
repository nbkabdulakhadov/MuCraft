//! What documents of Pages, Numbers and Keynote are made of, whatever
//! version wrote them, and how it becomes a document or slides.

use super::super::extras::note;
use super::super::deck::{paragraph, Bullet, Deck, Lines, Run};
use super::super::numfmt;
use super::super::word::{self, emu, escape, hex, Chars, Float, Frame, Line, LineHeight, Para, Spot, Word};
use crate::formats::Comment;
use std::fmt::Write;
use std::sync::Arc;

pub type Rgb = [u8; 3];

/// A colour with its opacity.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Ink(pub Rgb, pub f32);

#[derive(Clone, Default)]
pub struct Story {
    pub paras: Vec<Par>,
}

#[derive(Clone, Default)]
pub struct Par {
    pub look: Para,
    pub label: Option<Label>,
    pub bits: Vec<Bit>,
    pub end: Chars,
}

/// What is before a paragraph of a list.
#[derive(Clone)]
pub struct Label {
    pub text: String,
    pub chars: Chars,
    /// Share of the text's size.
    pub size: f32,
}

#[derive(Clone)]
pub enum Bit {
    Text(Chars, String),
    Link(String),
    EndLink,
    /// The number of the page and its kind, and how many there are.
    Page(Chars, &'static str),
    Pages(Chars),
    Note(Chars, Story, bool),
    NoteMark(Chars, bool),
    /// In the line.
    Item(Box<Item>),
    /// "page" or "column".
    Break(&'static str),
    Comment(Arc<Comment>),
}

/// Where something floats, and what the text does.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Where {
    /// Measured from the page, or else from the paragraph.
    pub page: bool,
    /// "None", "Square" or "TopAndBottom".
    pub wrap: &'static str,
    pub margin: f32,
    pub behind: bool,
    pub z: u32,
}

impl Story {
    pub fn is_empty(&self) -> bool {
        self.paras.iter().all(|p| p.bits.is_empty())
    }
}

#[derive(Clone)]
pub enum Fill {
    Color(Ink),
    /// Stops (place and colour), the direction in degrees clockwise from
    /// the right, and whether it goes around a centre.
    Gradient(Vec<(f32, Ink)>, f32, bool),
    /// A picture: its data, "tile", "stretch", "fit", "fill" or "center", and
    /// its size in points.
    Image(Arc<Vec<u8>>, &'static str, (f32, f32)),
}

#[derive(Clone, Debug)]
pub struct Pen {
    pub width: f32,
    pub ink: Ink,
    /// Lengths of dashes and gaps as shares of the width.
    pub dash: Vec<f32>,
    pub round: bool,
    /// Ends of lines, as DrawingML names them.
    pub ends: [&'static str; 2],
}

#[derive(Clone, Copy, Debug)]
pub struct Shadow {
    pub ink: Ink,
    /// Degrees counterclockwise from the right.
    pub angle: f32,
    pub offset: f32,
    pub blur: f32,
}

#[derive(Clone)]
pub struct Text {
    pub story: Story,
    /// Top, right, bottom, left.
    pub pad: [f32; 4],
    /// "t", "ctr" or "b".
    pub valign: &'static str,
    pub shrink: bool,
    /// Columns and the space between them.
    pub columns: (u32, f32),
}

#[derive(Clone)]
pub enum Kind {
    /// An outline in its own measures (see [`path`]), with their width and
    /// height; a rectangle when empty.
    Shape(String, (f32, f32), Option<Text>),
    /// A picture and what is cut off: left, top, right, bottom, as shares.
    Picture(Arc<Vec<u8>>, [f32; 4]),
    Table(Box<Grid>),
    /// A `chartSpace`.
    Chart(String),
    Group(Vec<Item>),
}

#[derive(Clone)]
pub struct Item {
    /// Left, top, width, height.
    pub at: [f32; 4],
    /// Degrees clockwise.
    pub turn: f32,
    pub flip: (bool, bool),
    pub kind: Kind,
    pub fill: Option<Fill>,
    pub pen: Option<Pen>,
    pub shadow: Option<Shadow>,
    pub alpha: f32,
    pub link: Option<String>,
    pub comments: Vec<Comment>,
}

impl Item {
    pub fn new(at: [f32; 4], kind: Kind) -> Item {
        Item { at, turn: 0.0, flip: (false, false), kind, fill: None, pen: None, shadow: None, alpha: 1.0, link: None, comments: Vec::new() }
    }
}

#[derive(Clone, Default)]
pub struct Grid {
    /// The title above it, when it is shown.
    pub name: Option<(String, Chars, &'static str)>,
    pub cols: Vec<f32>,
    /// Heights, and whether they are at least that.
    pub rows: Vec<f32>,
    pub head: (usize, usize),
    pub cells: std::collections::BTreeMap<(u32, u32), Cell>,
    /// Those that have no cell of their own.
    pub usual: Cell,
}

#[derive(Clone, Default)]
pub struct Cell {
    pub story: Story,
    pub fill: Option<Fill>,
    /// Top, right, bottom, left.
    pub borders: [Option<(f32, Ink, bool)>; 4],
    pub pad: [f32; 4],
    pub valign: &'static str,
    /// Rows and columns it covers; (0, 0) when another covers it.
    pub span: Option<(u32, u32)>,
    pub comments: Vec<Comment>,
}

/// What may be shown in a cell.
#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    Text(String),
    Number(f64),
    Bool(bool),
    /// Seconds since 1 January 2001.
    Date(f64),
    /// Seconds.
    Duration(f64),
    Error,
}

impl Value {
    /// Shown with a format code of Excel, or dates with a Unicode pattern.
    pub fn show(&self, format: &str) -> String {
        match self {
            Value::Text(t) => t.clone(),
            Value::Bool(b) => if *b { "TRUE" } else { "FALSE" }.into(),
            Value::Error => "⚠".into(),
            Value::Number(v) if format.is_empty() => plain_number(*v),
            Value::Number(v) => {
                // Without a point where nothing is behind it.
                let share = if format.contains('%') { 100.0 } else { 1.0 };
                let mut code = String::new();
                for (i, part) in format.split(".#").enumerate() {
                    if i == 0 {
                        code.push_str(part);
                        continue;
                    }
                    // As many places as there are, at most so many.
                    let most = 1 + part.chars().take_while(|c| *c == '#').count();
                    let s = plain_number((v * share * 10f64.powi(most as i32)).round() / 10f64.powi(most as i32));
                    let places = if s.contains('E') { 0 } else { s.split_once('.').map_or(0, |d| d.1.len()).min(most) };
                    if places > 0 {
                        code.push('.');
                        code.extend(std::iter::repeat_n('0', places));
                    }
                    code.push_str(&part[most - 1..]);
                }
                let shown = numfmt::format(&code, *v, false).text;
                // Less than half of the last place is no negative zero.
                let nothing = *v < 0.0 && !shown.contains('E') && !shown.chars().any(|c| ('1'..='9').contains(&c));
                if nothing { numfmt::format(&code, 0.0, false).text } else { shown }
            }
            Value::Date(v) => date_text(if format.is_empty() { "d MMM yyyy" } else { format }, *v, false),
            Value::Duration(v) => duration(*v),
        }
    }
}

fn plain_number(v: f64) -> String {
    let s = format!("{:.10}", v);
    let t = s.trim_end_matches('0').trim_end_matches('.');
    if t.len() > 17 || v != 0.0 && v.abs() < 1e-9 { format!("{v:e}").replace('e', "E") } else { t.to_string() }
}

/// As `1w 2d 3h 4m 5s`.
fn duration(v: f64) -> String {
    let mut out = String::new();
    let mut left = v.abs().min(1e15);
    for (n, u) in [(604_800.0, "w"), (86_400.0, "d"), (3600.0, "h"), (60.0, "m"), (1.0, "s")] {
        let k = if u == "s" { (left * 1000.0).round() / 1000.0 } else { (left / n + 1e-9).floor() };
        left -= k * n;
        if k > 0.0 {
            let _ = write!(out, "{}{k}{u}", if out.is_empty() { "" } else { " " });
        }
    }
    if out.is_empty() { "0s".into() } else if v < 0.0 { format!("-{out}") } else { out }
}

/// A time, in seconds since 2001, by a pattern of the Unicode kind
/// (`d. MMMM yyyy`); `low` writes `am` instead of `AM`.
pub fn date_text(pattern: &str, v: f64, low: bool) -> String {
    const MONTHS: [&str; 12] = ["January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November", "December"];
    const DAYS: [&str; 7] = ["Sunday", "Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday"];
    let v = v.clamp(-6e10, 2.5e11);
    let day = (v / 86400.0).floor();
    let second = v - day * 86400.0;
    // Days since 1 January 1970, which was a Thursday.
    let n = day as i64 + 11323;
    let (y, m, d) = numfmt::civil(n);
    let week = (n + 4).rem_euclid(7) as usize;
    let of_year = n - (0..370).map(|k| n - k).take_while(|k| numfmt::civil(*k).0 == y).last().unwrap_or(n) + 1;
    let (h, min, s) = ((second / 3600.0) as u32, (second / 60.0) as u32 % 60, second as u32 % 60);
    // Weeks start on Sundays; the first of a year or a month is the one
    // that its first day is in.
    let weeks = |day: i64| (day + 6 - week as i64 + 6) / 7;
    let c: Vec<char> = pattern.chars().collect();
    let mut out = String::new();
    let mut i = 0;
    while i < c.len() {
        if c[i] == '\'' {
            if c.get(i + 1) == Some(&'\'') {
                out.push('\'');
                i += 2;
                continue;
            }
            i += 1;
            while i < c.len() {
                if c[i] == '\'' {
                    if c.get(i + 1) != Some(&'\'') {
                        break;
                    }
                    i += 1;
                }
                out.push(c[i]);
                i += 1;
            }
            i += 1;
            continue;
        }
        let k = c[i..].iter().take_while(|x| **x == c[i]).count();
        let mut num = |v: i64, n: usize| out.push_str(&format!("{v:0n$}"));
        match c[i] {
            'y' | 'Y' | 'u' if k == 2 => num(y.rem_euclid(100), 2),
            'y' | 'Y' | 'u' => num(y, k),
            'M' | 'L' => match k {
                1 | 2 => num(m as i64, k),
                3 => out.push_str(&MONTHS[(m as usize - 1) % 12][..3]),
                4 => out.push_str(MONTHS[(m as usize - 1) % 12]),
                _ => out.push_str(&MONTHS[(m as usize - 1) % 12][..1]),
            },
            'd' => num(d as i64, k),
            'D' => num(of_year, k),
            'E' | 'c' | 'e' => match k {
                1..=3 => out.push_str(&DAYS[week][..3]),
                4 => out.push_str(DAYS[week]),
                _ => out.push_str(&DAYS[week][..1]),
            },
            'F' => num((d as i64 - 1) / 7 + 1, k),
            'w' => num(weeks(of_year), k),
            'W' => num(weeks(d as i64), k),
            'Q' | 'q' => match ((m as usize - 1) / 3 % 4, k) {
                (q, 1 | 2) => num(q as i64 + 1, k),
                (q, 3) => out.push_str(["Q1", "Q2", "Q3", "Q4"][q]),
                (q, _) => out.push_str(["1st quarter", "2nd quarter", "3rd quarter", "4th quarter"][q]),
            },
            'a' => out.push_str(match (h < 12, low) { (true, false) => "AM", (false, false) => "PM", (true, true) => "am", (false, true) => "pm" }),
            'H' => num(h as i64, k),
            'k' => num(if h == 0 { 24 } else { h as i64 }, k),
            'K' => num(h as i64 % 12, k),
            'h' => num((h as i64 + 11) % 12 + 1, k),
            'm' => num(min as i64, k),
            's' => num(s as i64, k),
            'S' => {
                let part = format!("{:.9}", second.fract().min(0.999_999_999));
                out.extend(part.chars().skip(2).chain(std::iter::repeat('0')).take(k));
            }
            'G' => out.push_str("AD"),
            x if x.is_ascii_alphabetic() => {}
            x => out.extend(std::iter::repeat_n(x, k)),
        }
        i += k;
    }
    out
}

/// How a format that a document names itself shows numbers.
pub struct Custom<'a> {
    /// Text in quotes around one place for the number: `#,##0.00`.
    pub code: &'a str,
    pub currency: &'a str,
    pub scale: f64,
    /// Digits before and after the point that are filled up with spaces
    /// instead of zeros.
    pub blank: (bool, bool),
}

/// A number in such a format.
pub fn custom_text(c: &Custom, v: f64) -> String {
    // What is in quotes and what is not.
    let mut parts: Vec<(bool, String)> = Vec::new();
    let mut quoted = false;
    let x: Vec<char> = c.code.chars().collect();
    let mut i = 0;
    while i < x.len() {
        let q = x[i] == '\'';
        if q && x.get(i + 1) == Some(&'\'') {
            i += 1;
        } else if q {
            quoted = !quoted;
            i += 1;
            continue;
        }
        match parts.last_mut() {
            Some(p) if p.0 == quoted => p.1.push(x[i]),
            _ => parts.push((quoted, x[i].to_string())),
        }
        i += 1;
    }
    let number = |p: &str| -> Option<(usize, usize)> {
        let a = p.find(['#', '0', '.', ','])?;
        let mut b = a + p[a..].find(|k| !matches!(k, '#' | '0' | '.' | ',')).unwrap_or(p.len() - a);
        if let Some(e) = p[b..].strip_prefix("E+") {
            b += 2 + e.find(|k| k != '0').unwrap_or(e.len());
        }
        Some((a, b))
    };
    let mut out = String::new();
    let mut done = false;
    let percent = parts.iter().any(|p| !p.0 && p.1.contains('%'));
    for (quoted, p) in &parts {
        if *quoted {
            out.push_str(p);
            continue;
        }
        let p = p.replace('\u{A4}', c.currency);
        match number(&p).filter(|_| !done) {
            Some((a, b)) => {
                done = true;
                out.push_str(&p[..a]);
                let k = if percent && c.scale == 1.0 { 100.0 } else { c.scale };
                out.push_str(&placed(v * k, &p[a..b], c.blank));
                out.push_str(&p[b..]);
            }
            None => out.push_str(&p),
        }
    }
    let nothing = !out.contains(|k: char| ('1'..='9').contains(&k));
    if v < 0.0 && !nothing { format!("-{out}") } else { out }
}

/// The digits of a number (without its sign) by a pattern such as `#,##0.0#`.
fn placed(v: f64, pattern: &str, blank: (bool, bool)) -> String {
    let v = v.abs().min(1e20);
    if let Some((m, e)) = pattern.split_once("E+") {
        let mut exp = if v > 0.0 { v.log10().floor() as i32 } else { 0 };
        let digits = m.split_once('.').map_or(0, |d| d.1.len());
        if (v / 10f64.powi(exp) * 10f64.powi(digits as i32)).round() >= 10f64.powi(digits as i32 + 1) {
            exp += 1;
        }
        return format!("{}E{}{:0w$}", placed(v / 10f64.powi(exp), m, blank), if exp < 0 { '-' } else { '+' }, exp.abs(), w = e.len());
    }
    let (whole, part) = pattern.split_once('.').unwrap_or((pattern, ""));
    let (least, most) = (part.matches('0').count(), part.len().min(17));
    let s = format!("{v:.most$}");
    let (w, d) = s.split_once('.').unwrap_or((&s, ""));
    let mut d = d.to_string();
    while d.len() > least && d.ends_with('0') {
        d.pop();
    }
    if blank.1 {
        // What has nothing stays empty.
        let n = d.trim_end_matches('0').len();
        d = format!("{}{}", &d[..n], "\u{2007}".repeat(d.len() - n));
    }
    let want = whole.matches('0').count();
    // With spaces, not even a zero is before the point.
    let w = if blank.0 && w == "0" { "" } else { w };
    let filled = format!("{w:0>want$}");
    let mut out = String::new();
    for (i, k) in filled.chars().enumerate() {
        let left = filled.len() - i;
        let empty = blank.0 && left > w.len();
        if whole.contains(',') && i > 0 && left % 3 == 0 {
            out.push(if blank.0 && left >= w.len() { '\u{2008}' } else { ',' });
        }
        out.push(if empty { '\u{2007}' } else { k });
    }
    if !d.is_empty() {
        out.push(if d.starts_with('\u{2007}') { '\u{2008}' } else { '.' });
        out.push_str(&d);
    }
    out
}

/// A number as a whole and a fraction. `kind`: the denominator, or below
/// zero the most digits that it may have.
pub fn fraction_text(v: f64, kind: i32) -> String {
    let x = v.abs().min(1e15);
    let (mut whole, part) = (x.floor(), x.fract());
    let (mut n, mut d) = (0.0, 1.0);
    if kind > 0 {
        (n, d) = ((part * kind as f64).round(), kind as f64);
    } else {
        // The nearest of those with small denominators.
        let mut best = part;
        for q in 1..10i32.pow((-kind).clamp(1, 3) as u32) {
            let p = (part * q as f64).round();
            let off = (part - p / q as f64).abs();
            if off < best - 1e-12 {
                (n, d, best) = (p, q as f64, off);
            }
        }
    }
    if n == d {
        (whole, n) = (whole + 1.0, 0.0);
    }
    let s = match (whole > 0.0, n > 0.0) {
        (true, true) => format!("{whole} {n}/{d}"),
        (false, true) => format!("{n}/{d}"),
        _ => format!("{whole}"),
    };
    if v < 0.0 && (whole > 0.0 || n > 0.0) { format!("-{s}") } else { s }
}

/// A length of time in units from weeks (1) over days, hours, minutes and
/// seconds to milliseconds (32), as `1:05`, `1h 5m` or `1 hour 5 minutes`.
pub fn duration_text(v: f64, style: u64, largest: u64, smallest: u64) -> String {
    const UNITS: [(f64, &str, &str); 6] = [(604_800_000.0, "w", "week"), (86_400_000.0, "d", "day"), (3_600_000.0, "h", "hour"), (60_000.0, "m", "minute"), (1000.0, "s", "second"), (1.0, "ms", "millisecond")];
    let place = |u: u64| u.max(1).trailing_zeros().min(5) as usize;
    let (a, b) = (place(largest), place(smallest));
    let (a, b) = (a.min(b), a.max(b));
    let mut left = (v.abs().min(1e15) * 1000.0).round();
    let mut out = String::new();
    for (k, (size, short, long)) in UNITS.iter().enumerate().take(b + 1).skip(a) {
        let n = (left / size).floor();
        left -= n * size;
        match style {
            0 => {
                if k > a {
                    out.push(if k == 5 { '.' } else { ':' });
                }
                // The first has no zeros before it, unless less follows.
                let width = match k { 5 => 3, 3 | 4 if k > a || a >= 3 && b > a => 2, _ => 1 };
                let _ = write!(out, "{n:0width$}");
            }
            _ => {
                let gap = if k > a { " " } else { "" };
                let _ = if style == 1 { write!(out, "{gap}{n}{short}") } else { write!(out, "{gap}{n} {long}{}", if n == 1.0 { "" } else { "s" }) };
            }
        }
    }
    if v < 0.0 { format!("-{out}") } else { out }
}

/// The units that are needed for a length of time: largest and smallest.
pub fn duration_units(v: f64) -> (u64, u64) {
    let ms = (v.abs().min(1e15) * 1000.0).round() as u64;
    let sizes = [604_800_000u64, 86_400_000, 3_600_000, 60_000, 1000, 1];
    let first = sizes.iter().position(|s| ms >= *s).unwrap_or(4).min(5);
    let last = sizes.iter().position(|s| ms % s == 0).unwrap_or(5).max(first);
    (1 << first, 1 << last)
}

// --- text --------------------------------------------------------------------

/// The family, weight and slant that a PostScript name says.
pub fn font_name(ps: &str) -> (String, bool, bool) {
    let (base, rest) = ps.split_once('-').unwrap_or((ps, ""));
    let low = rest.to_ascii_lowercase();
    let bold = ["bold", "black", "heavy", "semibold", "demi"].iter().any(|b| low.contains(b)) && !low.contains("demicond");
    let italic = ["italic", "oblique", "ital"].iter().any(|b| low.contains(b)) || matches!(low.as_str(), "it" | "boldit" | "lightit");
    let base = base.strip_suffix("PSMT").or_else(|| base.strip_suffix("PS")).or_else(|| base.strip_suffix("MT")).unwrap_or(base);
    let mut name = String::new();
    let c: Vec<char> = base.chars().collect();
    for (i, x) in c.iter().enumerate() {
        if i > 0 && x.is_ascii_uppercase() && c[i - 1].is_ascii_lowercase() {
            name.push(' ');
        }
        name.push(*x);
    }
    // Names in Adobe's short form.
    let name = match name.as_str() {
        "Gill Sans" if low.contains("light") => "Gill Sans Light".into(),
        "Helvetica Neue" if low.contains("light") => "Helvetica Neue Light".into(),
        "" => "Helvetica".into(),
        _ => name,
    };
    (name, bold, italic)
}

/// Something that takes pictures and charts in.
pub trait Media {
    /// Returns the attribute value that refers to the picture.
    fn picture(&mut self, data: &Arc<Vec<u8>>) -> String;
    fn chart(&mut self, xml: &str) -> String;
    fn link(&mut self, to: &str) -> Option<String>;
    /// The text of a shape, with the element around it, and its body
    /// properties after it.
    fn words(&mut self, t: &Text, body: &str, out: &mut String);
    /// The name of the element of a shape.
    fn names(&self) -> (&'static str, &'static str);
    fn table(&mut self, g: &Grid, at: [f32; 4], out: &mut String);
}

pub struct Slides {
    pub deck: Deck,
    known: Vec<(Arc<Vec<u8>>, String)>,
}

impl Slides {
    pub fn new(size: (f32, f32)) -> Slides {
        Slides { deck: Deck::new(size.0, size.1), known: Vec::new() }
    }

    pub fn slide(&mut self, background: Option<&Fill>, items: &[Item], shown: bool) {
        let size = self.deck.size;
        let mut s = String::new();
        // Deck backgrounds do not know pictures in their own size.
        let mut bg = String::new();
        match background {
            Some(Fill::Image(..)) => {
                let mut i = Item::new([0.0, 0.0, size.0, size.1], Kind::Shape(String::new(), size, None));
                i.fill = background.cloned();
                write_item(&i, self, &mut s);
            }
            Some(f) => write_fill(f, 1.0, size, self, &mut bg),
            None => {}
        }
        for i in items {
            write_item(i, self, &mut s);
        }
        self.deck.page(&bg, &s, None, shown);
    }

    /// A slide of a size of its own.
    pub fn page(&mut self, size: (f32, f32), items: &[Item]) {
        let mut s = String::new();
        for i in items {
            write_item(i, self, &mut s);
        }
        self.deck.page("", &s, Some(size), true);
    }

    /// Paragraphs of slides.
    fn story(&mut self, t: &Story, out: &mut String) {
        for p in &t.paras {
            let mut runs: Vec<(Run, String)> = Vec::new();
            let mut address = None;
            for b in &p.bits {
                match b {
                    Bit::Text(c, t) => {
                        let mut r = run(c);
                        r.link.clone_from(&address);
                        let t = t.replace('\u{2028}', "\n");
                        runs.push((r, if c.caps || c.small_caps { t.to_uppercase() } else { t }));
                    }
                    Bit::Link(to) => address = Some(self.deck.link(to)),
                    Bit::EndLink => address = None,
                    Bit::Page(c, kind) => runs.push((run(c), super::count(kind, self.deck.len() as u32 + 1))),
                    _ => {}
                }
            }
            paragraph(out, &lines(p), &runs, &run(&p.end));
        }
        if t.paras.is_empty() {
            out.push_str("<p/>");
        }
    }
}

fn run(c: &Chars) -> Run {
    Run {
        font: c.font.clone(),
        east: c.east.clone(),
        size: c.size,
        bold: c.bold,
        italic: c.italic,
        underline: !c.underline.is_empty(),
        strike: c.strike,
        color: c.color,
        rise: if c.vert != 0 { c.vert as f32 * 0.33 } else { c.rise / c.size.max(1.0) },
        spacing: c.spacing,
        back: c.back,
        link: None,
    }
}

fn lines(p: &Par) -> Lines {
    let k = &p.look;
    Lines {
        align: match k.align {
            "center" => "ctr",
            "right" => "r",
            "both" => "just",
            _ => "l",
        },
        left: k.left,
        right: k.right,
        first: k.first,
        line: match k.line {
            LineHeight::Times(v) => v,
            LineHeight::Exactly(v) => -v,
            LineHeight::AtLeast(v) => if v > p.end.size * 1.2 { -v } else { 1.0 },
        },
        before: -k.before,
        after: -k.after,
        bullet: p.label.as_ref().map(|l| Bullet { text: l.text.clone(), number: None, font: l.chars.font.clone(), color: l.chars.color, size: l.size }),
        tabs: k.tabs.iter().map(|t| (t.at, match t.align { "center" => "ctr", "right" => "r", "decimal" => "dec", _ => "l" })).collect(),
        tab: 36.0,
        rtl: k.rtl,
    }
}

impl Media for Slides {
    fn picture(&mut self, data: &Arc<Vec<u8>>) -> String {
        if let Some(k) = self.known.iter().find(|k| Arc::ptr_eq(&k.0, data)) {
            return k.1.clone();
        }
        let id = self.deck.media(data.to_vec());
        self.known.push((data.clone(), id.clone()));
        id
    }

    fn chart(&mut self, xml: &str) -> String {
        self.deck.chart(xml.into())
    }

    fn link(&mut self, to: &str) -> Option<String> {
        Some(self.deck.link(to))
    }

    fn words(&mut self, t: &Text, body: &str, out: &mut String) {
        let _ = write!(out, "<txBody>{body}");
        self.story(&t.story, out);
        out.push_str("</txBody>");
    }

    fn names(&self) -> (&'static str, &'static str) {
        ("sp", "grpSp")
    }

    fn table(&mut self, g: &Grid, [x, y, w, _]: [f32; 4], out: &mut String) {
        // The title is above the place of the table.
        if let Some((name, chars, align)) = &g.name {
            let h = chars.size * 1.6;
            let look = Para { align, ..Para::default() };
            let story = Story { paras: vec![Par { look, label: None, bits: vec![Bit::Text(chars.clone(), name.clone())], end: chars.clone() }] };
            let text = Text { story, pad: [0.0; 4], valign: "b", shrink: false, columns: (1, 0.0) };
            write_item(&Item::new([x, y - h, w.max(g.cols.iter().sum()), h], Kind::Shape(String::new(), (w, h), Some(text))), self, out);
        }
        let total: f32 = g.cols.iter().sum();
        let _ = write!(out, "<graphicFrame><xfrm><off x=\"{}\" y=\"{}\"/><ext cx=\"{}\" cy=\"{}\"/></xfrm><graphic><graphicData><tbl><tblPr/><tblGrid>", emu(x), emu(y), emu(total), emu(g.rows.iter().sum()));
        for c in &g.cols {
            let _ = write!(out, "<gridCol w=\"{}\"/>", emu(*c));
        }
        out.push_str("</tblGrid>");
        let none = Cell { borders: [None; 4], ..g.usual.clone() };
        for (r, h) in g.rows.iter().enumerate() {
            let _ = write!(out, "<tr h=\"{}\">", emu(*h));
            for c in 0..g.cols.len() {
                let cell = g.cells.get(&(r as u32, c as u32)).unwrap_or(&none);
                let (rows, cols) = cell.span.unwrap_or((1, 1));
                if rows == 0 || cols == 0 {
                    // Covered: from above or from the left.
                    let left = c > 0 && (0..c).rev().find_map(|k| g.cells.get(&(r as u32, k as u32)).and_then(|o| o.span).filter(|o| o.1 > 0)).is_some_and(|o| o.1 > 1);
                    out.push_str(if left { "<tc hMerge=\"1\"/>" } else { "<tc vMerge=\"1\"/>" });
                    continue;
                }
                let _ = write!(out, "<tc gridSpan=\"{cols}\" rowSpan=\"{rows}\"><txBody><bodyPr/>");
                self.story(&cell.story, out);
                let p = cell.pad.map(emu);
                let _ = write!(out, "</txBody><tcPr marT=\"{}\" marR=\"{}\" marB=\"{}\" marL=\"{}\" anchor=\"{}\">", p[0], p[1], p[2], p[3], if cell.valign.is_empty() { "t" } else { cell.valign });
                for (n, b) in ["lnT", "lnR", "lnB", "lnL"].iter().zip(&cell.borders) {
                    match b.filter(|b| b.0 > 0.0 && b.1 .1 > 0.02) {
                        Some((w, k, dashed)) => {
                            let _ = write!(out, "<{n} w=\"{}\">{}{}</{n}>", emu(w), solid(k, 1.0), if dashed { "<prstDash val=\"sysDot\"/>" } else { "" });
                        }
                        None => drop(write!(out, "<{n}><noFill/></{n}>")),
                    }
                }
                match &cell.fill {
                    Some(f) => write_fill(f, 1.0, (g.cols[c..(c + cols as usize).min(g.cols.len())].iter().sum(), *h), self, out),
                    None => out.push_str("<noFill/>"),
                }
                out.push_str("</tcPr></tc>");
            }
            out.push_str("</tr>");
        }
        out.push_str("</tbl></graphicData></graphic></graphicFrame>");
        // Comments are at the upper right corners of their cells.
        for ((r, c), cell) in g.cells.iter().filter(|c| !c.1.comments.is_empty()) {
            let sum = |v: &[f32], n: usize| v[..n.min(v.len())].iter().sum::<f32>();
            let at = (x + sum(&g.cols, *c as usize + cell.span.map_or(1, |s| s.1.max(1)) as usize), y + sum(&g.rows, *r as usize));
            cell.comments.iter().for_each(|n| out.push_str(&note(n, at)));
        }
    }
}

// --- drawings ----------------------------------------------------------------

fn solid(k: Ink, alpha: f32) -> String {
    let a = (k.1 * alpha).clamp(0.0, 1.0);
    format!("<solidFill><srgbClr val=\"{}\"><alpha val=\"{}\"/></srgbClr></solidFill>", hex(k.0), (a * 100_000.0) as i32)
}

fn write_fill(f: &Fill, alpha: f32, (w, h): (f32, f32), m: &mut dyn Media, out: &mut String) {
    match f {
        Fill::Color(k) => out.push_str(&solid(*k, alpha)),
        Fill::Gradient(stops, angle, round) => {
            out.push_str("<gradFill rotWithShape=\"1\"><gsLst>");
            for (at, k) in stops {
                let a = (k.1 * alpha).clamp(0.0, 1.0);
                let _ = write!(out, "<gs pos=\"{}\"><srgbClr val=\"{}\"><alpha val=\"{}\"/></srgbClr></gs>", (at.clamp(0.0, 1.0) * 100_000.0) as i32, hex(k.0), (a * 100_000.0) as i32);
            }
            out.push_str("</gsLst>");
            if *round {
                out.push_str("<path path=\"circle\"><fillToRect l=\"50000\" t=\"50000\" r=\"50000\" b=\"50000\"/></path>");
            } else {
                let _ = write!(out, "<lin ang=\"{}\" scaled=\"0\"/>", (angle.rem_euclid(360.0) * 60_000.0) as i64);
            }
            out.push_str("</gradFill>");
        }
        Fill::Image(d, how, (iw, ih)) => {
            let id = m.picture(d);
            let _ = write!(out, "<blipFill><blip r:embed=\"{id}\"><alphaModFix amt=\"{}\"/></blip>", (alpha.clamp(0.0, 1.0) * 100_000.0) as i32);
            let (rw, rh) = ((w / iw.max(0.1)).max(1e-3), (h / ih.max(0.1)).max(1e-3));
            match *how {
                "tile" => out.push_str("<tile tx=\"0\" ty=\"0\" sx=\"100000\" sy=\"100000\" algn=\"tl\"/>"),
                "fill" | "fit" | "center" => {
                    // The share of the shape that the picture covers.
                    let k = match *how { "fill" => rw.max(rh), "fit" => rw.min(rh), _ => 1.0 };
                    let (x, y) = ((1.0 - k / rw) / 2.0 * 100_000.0, (1.0 - k / rh) / 2.0 * 100_000.0);
                    let _ = write!(out, "<stretch><fillRect l=\"{0}\" t=\"{1}\" r=\"{0}\" b=\"{1}\"/></stretch>", x as i32, y as i32);
                }
                _ => out.push_str("<stretch><fillRect/></stretch>"),
            }
            out.push_str("</blipFill>");
        }
    }
}

fn write_pen(p: Option<&Pen>, alpha: f32, out: &mut String) {
    let Some(p) = p.filter(|p| p.width > 0.0) else {
        out.push_str("<ln><noFill/></ln>");
        return;
    };
    let _ = write!(out, "<ln w=\"{}\" cap=\"{}\">{}", emu(p.width), if p.round { "rnd" } else { "flat" }, solid(p.ink, alpha));
    if p.dash.len() >= 2 {
        out.push_str("<custDash>");
        for d in p.dash.chunks_exact(2) {
            let _ = write!(out, "<ds d=\"{}\" sp=\"{}\"/>", (d[0].max(0.05) * 100_000.0) as i64, (d[1].max(0.05) * 100_000.0) as i64);
        }
        out.push_str("</custDash>");
    }
    out.push_str(if p.round { "<round/>" } else { "<miter lim=\"400000\"/>" });
    for (n, e) in ["headEnd", "tailEnd"].iter().zip(p.ends) {
        if !e.is_empty() {
            let _ = write!(out, "<{n} type=\"{e}\"/>");
        }
    }
    out.push_str("</ln>");
}

/// An outline such as `M 0 0 L 10 0 C … Z` as a `custGeom`.
pub fn path(d: &str, (w, h): (f32, f32), open: bool) -> String {
    let k = 1000.0;
    let mut s = format!("<custGeom><pathLst><path w=\"{}\" h=\"{}\"{}>", (w.max(0.001) * k) as i64, (h.max(0.001) * k) as i64, if open { " fill=\"none\"" } else { "" });
    let mut t = d.split_ascii_whitespace().peekable();
    let mut last = ' ';
    let point = |t: &mut std::iter::Peekable<std::str::SplitAsciiWhitespace>| -> Option<(i64, i64)> {
        let mut n = || t.next()?.parse::<f32>().ok().filter(|v| v.is_finite() && v.abs() < 1e7).map(|v| (v * k) as i64);
        Some((n()?, n()?))
    };
    while let Some(c) = t.peek().copied() {
        let op = if c.len() == 1 && c.as_bytes()[0].is_ascii_alphabetic() {
            t.next();
            c.as_bytes()[0] as char
        } else {
            last
        };
        last = op;
        let (tag, n) = match op.to_ascii_uppercase() {
            'M' => ("moveTo", 1),
            'L' => ("lnTo", 1),
            'C' => ("cubicBezTo", 3),
            'Q' => ("quadBezTo", 2),
            'Z' => {
                s.push_str("<close/>");
                last = ' ';
                continue;
            }
            _ => break,
        };
        let mut pts = String::new();
        for _ in 0..n {
            let Some((x, y)) = point(&mut t) else { break };
            let _ = write!(pts, "<pt x=\"{x}\" y=\"{y}\"/>");
        }
        if pts.matches("<pt").count() < n {
            break;
        }
        // A move at the end, as Apple writes it, starts nothing.
        if op != 'M' || t.peek().is_some() {
            let _ = write!(s, "<{tag}>{pts}</{tag}>");
        }
    }
    s.push_str("</path></pathLst></custGeom>");
    s
}

fn write_item(i: &Item, m: &mut dyn Media, out: &mut String) {
    let [x, y, w, h] = i.at;
    if !(x + y + w + h).is_finite() || w < 0.0 || h < 0.0 {
        return;
    }
    let place = format!(
        "<xfrm rot=\"{}\" flipH=\"{}\" flipV=\"{}\"><off x=\"{}\" y=\"{}\"/><ext cx=\"{}\" cy=\"{}\"/>",
        (i.turn.rem_euclid(360.0) * 60_000.0) as i64,
        i.flip.0 as u8,
        i.flip.1 as u8,
        emu(x),
        emu(y),
        emu(w),
        emu(h)
    );
    let shade = |out: &mut String| {
        if let Some(s) = &i.shadow {
            let _ = write!(
                out,
                "<effectLst><outerShdw blurRad=\"{}\" dist=\"{}\" dir=\"{}\" rotWithShape=\"0\"><srgbClr val=\"{}\"><alpha val=\"{}\"/></srgbClr></outerShdw></effectLst>",
                emu(s.blur * 2.0),
                emu(s.offset),
                ((-s.angle).rem_euclid(360.0) * 60_000.0) as i64,
                hex(s.ink.0),
                ((s.ink.1 * i.alpha).clamp(0.0, 1.0) * 100_000.0) as i32
            );
        }
    };
    let (shape, group) = m.names();
    match &i.kind {
        Kind::Shape(d, size, text) => {
            let _ = write!(out, "<{shape}>");
            if let Some(id) = i.link.as_ref().and_then(|l| m.link(l)) {
                let _ = write!(out, "<nvSpPr><cNvPr id=\"1\"><hlinkClick r:id=\"{id}\"/></cNvPr></nvSpPr>");
            }
            let _ = write!(out, "<spPr>{place}</xfrm>");
            let open = !d.contains(['Z', 'z']);
            if d.is_empty() {
                out.push_str("<prstGeom prst=\"rect\"/>");
            } else {
                out.push_str(&path(d, *size, open && i.fill.is_none()));
            }
            match &i.fill {
                Some(f) => write_fill(f, i.alpha, (w, h), m, out),
                None => out.push_str("<noFill/>"),
            }
            write_pen(i.pen.as_ref(), i.alpha, out);
            shade(out);
            out.push_str("</spPr>");
            if let Some(t) = text {
                let p = t.pad.map(emu);
                let mut body = format!("<bodyPr tIns=\"{}\" rIns=\"{}\" bIns=\"{}\" lIns=\"{}\" anchor=\"{}\"", p[0], p[1], p[2], p[3], t.valign);
                if t.columns.0 > 1 {
                    let _ = write!(body, " numCol=\"{}\" spcCol=\"{}\"", t.columns.0, emu(t.columns.1));
                }
                body.push_str(if t.shrink { "><normAutofit/></bodyPr>" } else { "/>" });
                m.words(t, &body, out);
            }
            let _ = write!(out, "</{shape}>");
            // Slides have the comments beside what they are on.
            for b in text.iter().filter(|_| shape == "sp").flat_map(|t| &t.story.paras).flat_map(|p| &p.bits) {
                if let Bit::Comment(c) = b {
                    out.push_str(&note(c, (x + w, y)));
                }
            }
        }
        Kind::Picture(data, crop) => {
            let id = m.picture(data);
            let c = crop.map(|c| (c * 100_000.0) as i64);
            let _ = write!(
                out,
                "<pic><blipFill><blip r:embed=\"{id}\"><alphaModFix amt=\"{}\"/></blip><srcRect l=\"{}\" t=\"{}\" r=\"{}\" b=\"{}\"/><stretch><fillRect/></stretch></blipFill><spPr>{place}</xfrm><prstGeom prst=\"rect\"/>",
                (i.alpha * 100_000.0) as i32,
                c[0],
                c[1],
                c[2],
                c[3]
            );
            write_pen(i.pen.as_ref(), i.alpha, out);
            shade(out);
            out.push_str("</spPr></pic>");
        }
        Kind::Table(g) => m.table(g, i.at, out),
        Kind::Chart(xml) => {
            let id = m.chart(xml);
            let _ = write!(out, "<graphicFrame>{place}</xfrm><graphic><graphicData><chart r:id=\"{id}\"/></graphicData></graphic></graphicFrame>");
        }
        Kind::Group(items) => {
            // What is in it is measured from its corner.
            let _ = write!(out, "<{group}><grpSpPr>{place}<chOff x=\"0\" y=\"0\"/><chExt cx=\"{}\" cy=\"{}\"/></xfrm></grpSpPr>", emu(w), emu(h));
            for k in items {
                write_item(k, m, out);
            }
            let _ = write!(out, "</{group}>");
        }
    }
    if shape == "sp" {
        i.comments.iter().for_each(|c| out.push_str(&note(c, (x + w, y))));
    }
}

// --- documents ---------------------------------------------------------------

pub struct Pages {
    pub word: Word,
    known: Vec<(Arc<Vec<u8>>, u32)>,
}

impl Pages {
    pub fn new() -> Pages {
        Pages { word: Word::new(), known: Vec::new() }
    }

    pub fn story(&mut self, t: &Story) {
        for p in &t.paras {
            let mut look = p.look.clone();
            if let Some(l) = &p.label {
                let chars = Chars { size: l.chars.size * l.size, ..l.chars.clone() };
                self.word.text(&chars, &l.text);
                self.word.text(&p.end, "\t");
                look.tabs.push(word::TabStop { at: look.left, align: "left", leader: "" });
            }
            for b in &p.bits {
                self.bit(b);
            }
            self.word.para(&look, &p.end);
        }
    }

    fn apart(&mut self, t: &Story) -> String {
        self.word.open();
        self.story(t);
        if t.paras.is_empty() {
            self.word.para(&Para::default(), &Chars::default());
        }
        self.word.close()
    }

    pub fn header(&mut self, t: &Story, footer: bool) -> u32 {
        let s = self.apart(t);
        self.word.header(&s, footer)
    }

    fn bit(&mut self, b: &Bit) {
        match b {
            Bit::Text(c, t) => self.word.text(c, &t.replace('\u{2028}', "\n")),
            Bit::Link(to) => self.word.link(to),
            Bit::EndLink => self.word.end_link(),
            Bit::Page(c, kind) => {
                let code = match *kind {
                    "upperRoman" => "PAGE \\* ROMAN",
                    "lowerRoman" => "PAGE \\* roman",
                    "upperLetter" => "PAGE \\* ALPHABETIC",
                    "lowerLetter" => "PAGE \\* alphabetic",
                    _ => "PAGE",
                };
                self.word.field(c, code, "1");
            }
            Bit::Pages(c) => self.word.field(c, "NUMPAGES", "1"),
            Bit::Note(c, s, end) => {
                let s = self.apart(s);
                self.word.note(c, &s, *end);
            }
            Bit::NoteMark(c, end) => self.word.note_mark(c, *end),
            Bit::Break(kind) => self.word.break_to(kind),
            Bit::Comment(c) => self.word.comment(c),
            Bit::Item(i) => {
                i.comments.iter().for_each(|c| self.word.comment(c));
                self.inline(i);
            }
        }
    }

    fn inline(&mut self, i: &Item) {
            match &i.kind {
                Kind::Table(g) => {
                    let open = self.word.in_para();
                    if open {
                        self.word.para(&Para::default(), &Chars::default());
                    }
                    self.grid(g, None);
                }
                _ => {
                    let mut s = String::new();
                    let mut own = i.clone();
                    (own.at[0], own.at[1]) = (0.0, 0.0);
                    write_item(&own, self, &mut s);
                    self.word.inline(i.at[2], i.at[3], &s);
                }
            }
    }

    pub fn float(&mut self, i: &Item, w: &Where) {
        let [x, y, iw, ih] = i.at;
        let (across, down) = if w.page { ("page", "page") } else { ("text", "text") };
        if let Kind::Table(g) = &i.kind {
            self.grid(g, Some(Frame { x, y, across, down, dist: (w.margin, w.margin), ..Frame::default() }));
            return;
        }
        i.comments.iter().for_each(|c| self.word.comment(c));
        let mut s = String::new();
        let mut own = i.clone();
        (own.at[0], own.at[1]) = (0.0, 0.0);
        write_item(&own, self, &mut s);
        let from = |n| if w.page { "page" } else { n };
        let f = Float { across: (from("column"), Spot::At(x)), down: (from("paragraph"), Spot::At(y)), wrap: w.wrap, dist: [w.margin; 4], behind: w.behind, z: w.z };
        self.word.float(iw, ih, &f, &s);
    }

    fn grid(&mut self, g: &Grid, place: Option<Frame>) {
        let line = |b: &Option<(f32, Ink, bool)>| b.filter(|b| b.0 > 0.0 && b.1 .1 > 0.02).map(|(w, k, dashed)| Line { kind: if dashed { "dotted" } else { "single" }, ..Line::single(w, k.0) });
        let mut rows = Vec::new();
        let none = Cell { borders: [None; 4], ..g.usual.clone() };
        for (r, h) in g.rows.iter().enumerate() {
            let mut cells = Vec::new();
            let mut c = 0;
            while c < g.cols.len() {
                let at = (r as u32, c as u32);
                let mut cell = g.cells.get(&at).unwrap_or(&none);
                let (mut rs, mut cs) = cell.span.unwrap_or((1, 1));
                let mut merge = (rs > 1).then_some(true);
                if rs == 0 || cs == 0 {
                    // Below the start of a cell over several rows.
                    let up = (0..r).rev().find_map(|k| g.cells.get(&(k as u32, at.1)).filter(|o| o.span.is_some_and(|s| s.0 > 1 && s.1 > 0)));
                    match up {
                        Some(o) => {
                            cell = o;
                            (rs, cs) = (0, o.span.unwrap().1);
                            merge = Some(false);
                        }
                        None => (rs, cs) = (1, 1),
                    }
                }
                let cs = (cs as usize).clamp(1, g.cols.len() - c);
                let mut fill = String::new();
                if let Some(f @ (Fill::Gradient(..) | Fill::Image(..))) = &cell.fill {
                    write_fill(f, 1.0, (g.cols[c..c + cs].iter().sum(), *h), self, &mut fill);
                }
                let content = if rs == 0 {
                    self.apart(&Story::default())
                } else if cell.comments.is_empty() {
                    self.apart(&cell.story)
                } else {
                    let mut story = cell.story.clone();
                    if story.paras.is_empty() {
                        story.paras.push(Par::default());
                    }
                    story.paras[0].bits.splice(0..0, cell.comments.iter().map(|c| Bit::Comment(Arc::new(c.clone()))));
                    self.apart(&story)
                };
                cells.push(word::Cell {
                    width: g.cols[c..c + cs].iter().sum(),
                    span: cs,
                    merge,
                    borders: [0, 1, 2, 3].map(|k| line(&cell.borders[k])),
                    shade: match &cell.fill { Some(Fill::Color(k)) => Some(k.0), _ => None },
                    fill,
                    pad: Some(cell.pad),
                    valign: match cell.valign { "ctr" => "center", "b" => "bottom", _ => "" },
                    content,
                    ..word::Cell::default()
                });
                c += cs;
            }
            rows.push(word::Row { cells, height: Some((*h, false)), header: r < g.head.0, cant_split: false });
        }
        if let Some((name, chars, align)) = &g.name {
            self.word.text(chars, name);
            self.word.para(&Para { align, keep_next: true, ..Para::default() }, chars);
        }
        self.word.table(&word::Table { rows, grid: g.cols.clone(), place, ..word::Table::default() });
    }
}

impl Media for Pages {
    fn picture(&mut self, data: &Arc<Vec<u8>>) -> String {
        let id = match self.known.iter().find(|k| Arc::ptr_eq(&k.0, data)) {
            Some(k) => k.1,
            None => {
                let id = self.word.media(data.to_vec());
                self.known.push((data.clone(), id));
                id
            }
        };
        format!("r{id}")
    }

    fn chart(&mut self, xml: &str) -> String {
        format!("r{}", self.word.chart(xml.into()))
    }

    fn link(&mut self, _: &str) -> Option<String> {
        None
    }

    fn words(&mut self, t: &Text, body: &str, out: &mut String) {
        let s = self.apart(&t.story);
        let _ = write!(out, "<txbx><txbxContent>{s}</txbxContent></txbx>{body}");
    }

    fn names(&self) -> (&'static str, &'static str) {
        ("wsp", "wgp")
    }

    fn table(&mut self, _: &Grid, _: [f32; 4], _: &mut String) {}
}

/// A chart's parts: the kind as DrawingML names it, "col" or "bar", the
/// grouping, the title, names of the categories, the series with their names,
/// values and colours.
#[derive(Default)]
pub struct Chart {
    pub kind: &'static str,
    pub dir: &'static str,
    pub group: &'static str,
    pub title: String,
    pub cats: Vec<String>,
    pub series: Vec<(String, Vec<Option<f64>>, Option<Ink>)>,
    /// Colours of the pieces of a pie.
    pub points: Vec<Option<Ink>>,
    pub legend: Option<&'static str>,
    /// Of the text.
    pub size: f32,
}

impl Chart {
    pub fn xml(&self) -> String {
        let size = (if self.size > 0.0 { self.size } else { 10.0 } * 100.0) as i32;
        let mut x = format!("<chartSpace><txPr><bodyPr/><p><pPr><defRPr sz=\"{size}\"/></pPr></p></txPr><chart>");
        if self.title.is_empty() {
            x.push_str("<autoTitleDeleted val=\"1\"/>");
        } else {
            let _ = write!(x, "<title><tx><rich><p><r><rPr sz=\"{}\" b=\"0\"/><t>", size * 6 / 5);
            escape(&mut x, &self.title);
            x.push_str("</t></r></p></rich></tx></title>");
        }
        let round = matches!(self.kind, "pieChart" | "doughnutChart");
        let xy = self.kind == "scatterChart";
        let _ = write!(x, "<plotArea><{}>", self.kind);
        if self.kind == "barChart" {
            let _ = write!(x, "<barDir val=\"{}\"/>", self.dir);
        }
        if !round && !xy && !self.group.is_empty() {
            let _ = write!(x, "<grouping val=\"{}\"/>", self.group);
        }
        if round {
            x.push_str("<varyColors val=\"1\"/>");
        }
        let list = |x: &mut String, tag: &str, v: &[String], number: bool| {
            let (r, c) = if number { ("numRef", "numCache") } else { ("strRef", "strCache") };
            let _ = write!(x, "<{tag}><{r}><{c}><ptCount val=\"{}\"/>", v.len());
            for (i, t) in v.iter().enumerate().filter(|t| !t.1.is_empty()) {
                let _ = write!(x, "<pt idx=\"{i}\"><v>");
                escape(x, t);
                x.push_str("</v></pt>");
            }
            let _ = write!(x, "</{c}></{r}></{tag}>");
        };
        for (i, (name, values, ink)) in self.series.iter().enumerate() {
            let _ = write!(x, "<ser><idx val=\"{i}\"/><order val=\"{i}\"/>");
            list(&mut x, "tx", std::slice::from_ref(name), false);
            if let Some(k) = ink.filter(|_| !round) {
                let _ = match self.kind {
                    "lineChart" | "scatterChart" => write!(x, "<spPr><ln w=\"25400\">{}</ln></spPr>", solid(k, 1.0)),
                    _ => write!(x, "<spPr>{}</spPr>", solid(k, 1.0)),
                };
            }
            for (k, ink) in self.points.iter().enumerate() {
                if let Some(k2) = ink {
                    let _ = write!(x, "<dPt><idx val=\"{k}\"/><spPr>{}</spPr></dPt>", solid(*k2, 1.0));
                }
            }
            list(&mut x, if xy { "xVal" } else { "cat" }, &self.cats, xy);
            let v: Vec<String> = values.iter().map(|v| v.map_or(String::new(), |v| v.to_string())).collect();
            list(&mut x, if xy { "yVal" } else { "val" }, &v, true);
            x.push_str("</ser>");
        }
        if self.kind == "barChart" {
            let _ = write!(x, "<gapWidth val=\"60\"/><overlap val=\"{}\"/>", if self.group == "clustered" { 0 } else { 100 });
        }
        if round {
            let _ = write!(x, "<dLbls><showPercent val=\"1\"/></dLbls></{}>", self.kind);
        } else {
            let (a, b) = if self.dir == "bar" { ("l", "b") } else { ("b", "l") };
            let first = if xy { "valAx" } else { "catAx" };
            let _ = write!(x, "<axId val=\"1\"/><axId val=\"2\"/></{}><{first}><axId val=\"1\"/><scaling/><delete val=\"0\"/><axPos val=\"{a}\"/><crossAx val=\"2\"/></{first}><valAx><axId val=\"2\"/><scaling/><delete val=\"0\"/><axPos val=\"{b}\"/><majorGridlines/><crossAx val=\"1\"/></valAx>", self.kind);
        }
        x.push_str("</plotArea>");
        if let Some(p) = self.legend {
            let _ = write!(x, "<legend><legendPos val=\"{p}\"/></legend>");
        }
        x.push_str("</chart></chartSpace>");
        x
    }
}

/// A sheet of a spreadsheet: its name, its tables and other things, and how
/// it is printed.
pub struct Canvas {
    pub items: Vec<Item>,
    pub paper: (f32, f32),
    /// Top, right, bottom, left.
    pub margin: [f32; 4],
    pub scale: f32,
    pub header: Story,
    pub footer: Story,
    /// Distances of those from the edges.
    pub insets: (f32, f32),
}
