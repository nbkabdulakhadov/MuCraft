//! Documents as Markdown: headings, paragraphs, lists, tables, code and
//! links are told from where the text stands and how it looks.

use super::page::{Look, Reader};
use super::TextChar;
use crate::error::{Error, Result};
use crate::formats::{AnyDocument, PagedDocument, Target};
use crate::geom::{Matrix, Rect};
use crate::pdf::document::Document;
use crate::pdf::object::{Dict, Object};
use crate::util::FxHashMap;
use std::collections::HashSet;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::OnceLock;

/// Text of one look.
#[derive(Clone, Debug, PartialEq, Default)]
struct Run {
    text: String,
    bold: bool,
    italic: bool,
    mono: bool,
    /// The address that it leads to, by its number on the page, from 1.
    link: usize,
}

/// Characters of a line without a wide gap between them.
#[derive(Clone, Debug)]
struct Bit {
    x0: f32,
    x1: f32,
    /// The base line.
    y: f32,
    size: f32,
    runs: Vec<Run>,
}

/// A table with lines around its cells.
#[derive(Clone, Debug)]
struct Grid {
    area: Rect,
    cols: usize,
    /// Row by row.
    cells: Vec<Vec<Bit>>,
}

/// What is on a page.
#[derive(Default)]
struct Sheet {
    height: f32,
    bits: Vec<Bit>,
    grids: Vec<Grid>,
    links: Vec<String>,
}

/// What is beside or below each other on a page.
#[derive(Clone)]
enum Item {
    Bit(Bit),
    Grid(Grid),
}

/// Bits on one line.
#[derive(Clone)]
struct Row {
    x0: f32,
    x1: f32,
    y: f32,
    size: f32,
    bits: Vec<Bit>,
}

#[derive(Debug, PartialEq, Clone)]
enum Kind {
    Text,
    Heading(usize),
    /// The mark of an item of a list, and how deep it is.
    Item(String, usize),
    Code,
    Table(Vec<Vec<String>>),
}

#[derive(Debug)]
struct Block {
    kind: Kind,
    runs: Vec<Run>,
    /// For the lines of code.
    lines: Vec<String>,
}

/// How the text of the whole document looks.
#[derive(Default)]
struct Usual {
    size: f32,
    bold: bool,
    mono: bool,
    /// Sizes of headings and their levels.
    sizes: Vec<(f32, usize)>,
    /// Headings that the document itself names.
    known: FxHashMap<String, usize>,
    /// Heads and feet of pages, by their text and height.
    running: HashSet<(String, i32)>,
}

/// What text is read.
#[derive(Clone, Copy, Debug)]
pub struct Which {
    /// Also what does not show, as under scans.
    pub invisible: bool,
    /// Also what is marked as belonging to the page only.
    pub artifacts: bool,
    pub annotations: bool,
}

impl Default for Which {
    fn default() -> Self {
        Which { invisible: true, artifacts: false, annotations: true }
    }
}

/// Pages (from 0) of a document as Markdown, read on that many threads
/// (0: all cores).
pub fn markdown(doc: &AnyDocument, pages: &[usize], threads: usize) -> String {
    let doc = match doc {
        AnyDocument::Pdf(d) => Source::Pdf(d),
        AnyDocument::Other(d) => Source::Other(&**d),
    };
    all(&doc, pages, threads, Which::default())
}

/// The same for a PDF.
pub fn of_pdf(doc: &Document, pages: &[usize], threads: usize, which: Which) -> String {
    all(&Source::Pdf(doc), pages, threads, which)
}

enum Source<'a> {
    Pdf(&'a Document),
    Other(&'a dyn PagedDocument),
}

fn all(doc: &Source, pages: &[usize], threads: usize, which: Which) -> String {
    let sheets: Vec<Sheet> = on_all(pages.len(), threads, |i| gather(doc, pages[i], which).unwrap_or_default());
    let usual = Usual::of(doc, &sheets);
    let blocks = on_all(sheets.len(), threads, |i| read(&sheets[i], &usual));
    let mut all: Vec<(Block, usize)> = Vec::new();
    // Links are numbered by the page until here.
    let mut links: Vec<String> = Vec::new();
    for (i, page) in blocks.into_iter().enumerate() {
        for (n, mut b) in page.into_iter().enumerate() {
            b.runs.iter_mut().filter(|r| r.link > 0).for_each(|r| r.link += links.len());
            match all.last_mut().filter(|l| n == 0 && l.1 + 1 == i && goes_on(&l.0, &b)) {
                Some((last, at)) => {
                    *at = i;
                    join(&mut last.runs, b.runs);
                }
                None => all.push((b, i)),
            }
        }
        links.extend(sheets[i].links.iter().cloned());
    }
    let mut out = String::new();
    let mut before: Option<&Kind> = None;
    for (b, _) in &all {
        let text = write(b, &links, &usual);
        if text.is_empty() {
            continue;
        }
        if let Some(k) = before {
            out.push_str(if matches!((k, &b.kind), (Kind::Item(..), Kind::Item(..))) { "\n" } else { "\n\n" });
            // Two lists after each other, or one and code, are kept apart.
            if matches!(k, Kind::Item(m, _) if matches!(&b.kind, Kind::Item(n, 0) if n.ends_with(['.', ')']) != m.ends_with(['.', ')']))) {
                out.push('\n');
            }
        }
        out.push_str(&text);
        before = Some(&b.kind);
    }
    if !out.is_empty() {
        out.push('\n');
    }
    out
}

/// Makes `n` things on threads.
fn on_all<T: Send + Sync>(n: usize, threads: usize, make: impl Fn(usize) -> T + Sync) -> Vec<T> {
    let total = if threads > 0 { threads } else { std::thread::available_parallelism().map_or(1, |n| n.get()) };
    let made: Vec<OnceLock<T>> = (0..n).map(|_| OnceLock::new()).collect();
    let next = AtomicUsize::new(0);
    let work = || loop {
        let i = next.fetch_add(1, Ordering::Relaxed);
        let Some(cell) = made.get(i) else { break };
        let _ = cell.set(make(i));
    };
    std::thread::scope(|s| {
        for _ in 1..total.min(n) {
            s.spawn(work);
        }
        work();
    });
    made.into_iter().filter_map(|c| c.into_inner()).collect()
}

// ---------------------------------------------------------------------------
// What is on a page

/// Lines across and down: where, from, to.
type Rules = Vec<(f32, f32, f32)>;

fn gather(doc: &Source, page: usize, which: Which) -> Result<Sheet> {
    let mut dev = Reader::with_rules(which.invisible, which.artifacts);
    let (width, height) = match doc {
        Source::Pdf(d) => {
            let p = d.page(page)?;
            let (m, area) = crate::render::page_transform(&p, 1.0, 0);
            crate::render::run_page(&p, &mut dev, m, which.annotations);
            (area.width() as f32, area.height() as f32)
        }
        Source::Other(d) if page < d.page_count() => {
            d.run_page(page, &mut dev, &Matrix::IDENTITY);
            d.page_size(page)
        }
        Source::Other(_) => return Err(Error::PageRange(page)),
    };
    let mut sheet = Sheet { height, ..Default::default() };
    let mut places: Vec<(Rect, usize)> = Vec::new();
    for (r, uri) in addresses(doc, page) {
        sheet.links.push(uri);
        places.push((r, sheet.links.len()));
    }
    let mut chars = std::mem::take(&mut dev.chars);
    let mut rules = dev.rules.take().unwrap_or_default();
    // A page that is turned is read as it is held.
    let mut ways = [0usize; 4];
    for c in &chars {
        let (dx, dy) = (c.x1 - c.x, c.y1 - c.y);
        ways[if dx.abs() >= dy.abs() { (dx < 0.0) as usize } else { 2 + (dy < 0.0) as usize }] += 1;
    }
    let most = (0..4).max_by_key(|i| (ways[*i], 4 - i)).unwrap_or(0);
    let vertical = dev.more.iter().filter(|m| m.2).count() * 2 > dev.more.len();
    if most > 0 && !vertical {
        let turn = |x: f32, y: f32| match most {
            1 => (width - x, height - y),
            2 => (y, width - x),
            _ => (height - y, x),
        };
        for c in &mut chars {
            (c.x, c.y) = turn(c.x, c.y);
            (c.x1, c.y1) = turn(c.x1, c.y1);
        }
        let area = |r: &Rect| {
            let (a, b) = (turn(r.x0, r.y0), turn(r.x1, r.y1));
            Rect::from_corners(a.0, a.1, b.0, b.1)
        };
        rules.iter_mut().for_each(|r| *r = area(r));
        dev.dots.iter_mut().for_each(|r| *r = area(r));
        places.iter_mut().for_each(|p| p.0 = area(&p.0));
        if most > 1 {
            sheet.height = width;
        }
    }
    // The same character twice makes it look bold.
    let mut twice = vec![false; chars.len()];
    for i in 1..chars.len() {
        let c = &chars[i];
        twice[i] = (i.saturating_sub(3)..i).any(|j| {
            let p = &chars[j];
            p.text == c.text && !twice[j] && (p.x - c.x).abs() < c.size * 0.12 && (p.y - c.y).abs() < c.size * 0.12
        });
    }
    let level = |c: &TextChar| (c.y1 - c.y).abs() <= (c.x1 - c.x).abs() * 0.1 + 0.01;
    let usable: Vec<usize> = (0..chars.len()).filter(|&i| !twice[i] && !chars[i].text.is_empty() && chars[i].size > 0.5).collect();
    let make = Maker { dev: &dev, chars: &chars, places: &places };
    let mut rest = usable.clone();
    if !vertical {
        for (xs, ys) in grids(&rules) {
            let area = Rect::new(xs[0], ys[0], xs[xs.len() - 1], ys[ys.len() - 1]);
            let mut cells = vec![Vec::new(); (xs.len() - 1) * (ys.len() - 1)];
            let cols = xs.len() - 1;
            // A word is in one cell.
            let mut of = vec![None; rest.len()];
            let mut from = 0;
            for n in 1..=rest.len() {
                let (p, c) = (&chars[rest[n - 1]], rest.get(n).map(|i| &chars[*i]));
                if c.is_some_and(|c| (c.y - p.y).abs() < 0.5 && (c.x - p.x1).abs() < c.size * 0.12 && !p.text.trim().is_empty() && !c.text.trim().is_empty()) {
                    continue;
                }
                let (x, y) = ((chars[rest[from]].x + p.x1) / 2.0, p.y - p.size * 0.3);
                if level(p) && x > area.x0 && x < area.x1 && y > area.y0 && y < area.y1 {
                    let cell = (ys.partition_point(|v| *v < y) - 1) * cols + xs.partition_point(|v| *v < x) - 1;
                    of[from..n].fill(Some(cell));
                    cells[cell].extend_from_slice(&rest[from..n]);
                }
                from = n;
            }
            let shows = |c: &Vec<usize>| c.iter().any(|i| !chars[*i].text.trim().is_empty());
            let full = cells.iter().filter(|c| shows(c)).count();
            // Lines of a drawing are not a table.
            let wide = (0..cols).filter(|c| cells.iter().skip(*c).step_by(cols).any(shows)).count();
            let high = cells.chunks(cols).filter(|r| r.iter().any(shows)).count();
            if full * 4 < cells.len().min(wide * high) || wide < 2 || high < 2 || full < 3 {
                continue;
            }
            // What runs over a border that is not there belongs to one cell.
            let joined = merged(&rules, &xs, &ys);
            for n in 0..cells.len() {
                if joined[n] != n {
                    let more = std::mem::take(&mut cells[n]);
                    cells[joined[n]].extend(more);
                }
            }
            let mut of = of.into_iter();
            rest.retain(|_| of.next().flatten().is_none());
            let cells = cells.into_iter().map(|mut c| {
                c.sort_unstable();
                make.bits(&c)
            });
            sheet.grids.push(Grid { area, cols, cells: cells.collect() });
        }
    }
    let (flat, aside): (Vec<usize>, Vec<usize>) = if vertical { (Vec::new(), rest) } else { rest.into_iter().partition(|&i| level(&chars[i])) };
    sheet.bits = make.bits(&flat);
    dotted(&mut sheet.bits, &dev.dots);
    if !aside.is_empty() {
        // Text in other directions comes after the rest, as it was written.
        let mut y = sheet.height * 2.0;
        let (mut run, mut last): (Vec<usize>, Option<usize>) = (Vec::new(), None);
        for i in aside.into_iter().map(Some).chain([None]) {
            let same = i.zip(last).is_some_and(|(i, l)| (chars[i].x - chars[l].x1).hypot(chars[i].y - chars[l].y1) < chars[i].size * 1.2);
            if !same && !run.is_empty() {
                let mut runs = Vec::new();
                run.drain(..).for_each(|i: usize| make.put(&mut runs, i, false));
                let long = runs.iter().map(|r: &Run| r.text.chars().count()).sum::<usize>() as f32;
                sheet.bits.push(Bit { x0: 0.0, x1: long * 5.0, y, size: chars[last.unwrap_or(0)].size, runs });
                y += 30.0;
            }
            run.extend(i);
            last = i;
        }
    }
    Ok(sheet)
}

/// Marks of lists that are drawn, not written, as text before their lines.
fn dotted(bits: &mut Vec<Bit>, dots: &[Rect]) {
    let mut found = Vec::new();
    for d in dots.iter().take(2000) {
        let y = (d.y0 + d.y1) / 2.0;
        let line = bits.iter().filter(|b| y < b.y && y > b.y - b.size * 0.75 && b.x0 >= d.x0 && b.x0 - d.x1 < b.size * 2.5 && d.height() < b.size * 0.7);
        let Some(b) = line.min_by(|a, b| a.x0.total_cmp(&b.x0)) else { continue };
        // Nothing else may be on its left side.
        if !bits.iter().any(|o| (o.y - b.y).abs() < b.size * 0.5 && o.x1 <= d.x0 + 1.0 && o.x1 > d.x0 - b.size * 3.0) {
            found.push(Bit { x0: d.x0, x1: d.x1, y: b.y, size: b.size, runs: vec![Run { text: "•".into(), ..Default::default() }] });
        }
    }
    found.dedup_by(|a, b| (a.y - b.y).abs() < 1.0 && (a.x0 - b.x0).abs() < 4.0);
    bits.extend(found);
}

/// Makes bits of characters.
struct Maker<'a> {
    dev: &'a Reader,
    chars: &'a [TextChar],
    places: &'a [(Rect, usize)],
}

impl Maker<'_> {
    fn put(&self, runs: &mut Vec<Run>, i: usize, space: bool) {
        let c = &self.chars[i];
        let look: &Look = &self.dev.looks[self.dev.more[i].0 as usize];
        let (x, y) = ((c.x + c.x1) / 2.0, c.y - c.size * 0.3);
        let link = self.places.iter().find(|p| p.0.x0 <= x && x <= p.0.x1 && p.0.y0 <= y && y <= p.0.y1).map_or(0, |p| p.1);
        if let Some(l) = runs.last_mut().filter(|_| space) {
            l.text.push(' ');
        }
        let blank = c.text.trim().is_empty();
        match runs.last_mut() {
            Some(l) if blank || (l.bold, l.italic, l.mono, l.link) == (look.bold, look.italic, look.mono, link) => l.text.push_str(&c.text),
            _ => runs.push(Run { text: c.text.to_string(), bold: look.bold, italic: look.italic, mono: look.mono, link }),
        }
    }

    /// Puts characters, in the order that they were written, into bits: first
    /// those that follow each other, then those that stand beside each other.
    fn bits(&self, of: &[usize]) -> Vec<Bit> {
        let mut parts: Vec<Vec<usize>> = Vec::new();
        let mut last: Option<&TextChar> = None;
        for &i in of {
            let c = &self.chars[i];
            let follows = last.is_some_and(|p| {
                let size = p.size.max(c.size);
                let along = c.x - p.x1;
                let back = if c.text.chars().any(rtl) { -2.5 } else { -0.7 };
                (c.y - p.y).abs() < size * 0.5 && along > size * back && along < size * if p.text.trim().is_empty() || c.text.trim().is_empty() { 0.8 } else { 1.0 }
            });
            if follows {
                parts.last_mut().unwrap().push(i);
            } else {
                parts.push(vec![i]);
            }
            last = Some(c);
        }
        // Spaces around do not count.
        let blank = |i: &usize| self.chars[*i].text.trim().is_empty();
        let mut bits: Vec<(Rect, f32, Vec<usize>)> = Vec::new();
        for mut p in parts {
            while p.last().is_some_and(blank) {
                p.pop();
            }
            let lead = p.iter().take_while(|i| blank(i)).count();
            p.drain(..lead);
            if p.is_empty() {
                continue;
            }
            let area = p.iter().fold(Rect::EMPTY, |a, i| a.union(&self.chars[*i].bbox()));
            // The base line of most of it, and the size, that of the capitals
            // when small ones stand for the other letters.
            let mut sizes: Vec<(f32, f32)> = p.iter().map(|i| (self.chars[*i].size, self.chars[*i].y)).collect();
            sizes.sort_by(|a, b| a.0.total_cmp(&b.0));
            let (size, y) = (sizes[sizes.len() * 85 / 100].0, sizes[sizes.len() / 2].1);
            bits.push((Rect::new(area.x0, y, area.x1, y), size, p));
        }
        // Beside each other, close.
        bits.sort_by(|a, b| a.0.y0.total_cmp(&b.0.y0).then(a.0.x0.total_cmp(&b.0.x0)));
        let mut out: Vec<(Rect, f32, Vec<usize>)> = Vec::new();
        let mut open = 0;
        for b in bits {
            while open < out.len() && out[open].0.y0 < b.0.y0 - 60.0 {
                open += 1;
            }
            let near = (open..out.len()).rev().take(64).find(|&i| {
                let (o, size) = (&out[i], out[i].1.max(b.1));
                let small = out[i].1.min(b.1) < size * 0.8;
                let gap = (b.0.x0 - o.0.x1).max(o.0.x0 - b.0.x1);
                (o.0.y0 - b.0.y0).abs() < size * if small { 0.45 } else { 0.2 } && gap < size * if small { 0.3 } else { 0.75 } && gap > -size * 0.5
            });
            match near {
                Some(i) => {
                    let o = &mut out[i];
                    let back = o.2.iter().chain(&b.2).filter(|i| self.chars[**i].text.chars().any(rtl)).count() * 2 > o.2.len() + b.2.len();
                    if (b.0.x0 >= o.0.x0) != back {
                        o.2.extend(b.2);
                    } else {
                        o.2.splice(0..0, b.2);
                    }
                    if b.1 > o.1 {
                        (o.0.y0, o.0.y1, o.1) = (b.0.y0, b.0.y0, b.1);
                    }
                    (o.0.x0, o.0.x1) = (o.0.x0.min(b.0.x0), o.0.x1.max(b.0.x1));
                }
                None => out.push(b),
            }
        }
        out.into_iter()
            .map(|(r, size, p)| {
                let mut runs: Vec<Run> = Vec::new();
                for (n, &i) in p.iter().enumerate() {
                    let c = &self.chars[i];
                    let space = n > 0 && {
                        let l = &self.chars[p[n - 1]];
                        let gap = (c.x - l.x1).max(l.x.min(l.x1) - c.x1.max(c.x));
                        gap > c.size.max(l.size) * 0.15 && !l.text.ends_with(char::is_whitespace) && !c.text.starts_with(char::is_whitespace)
                    };
                    self.put(&mut runs, i, space);
                }
                Bit { x0: r.x0, x1: r.x1, y: r.y0, size, runs }
            })
            .collect()
    }
}

fn rtl(c: char) -> bool {
    matches!(c as u32, 0x590..=0x8ff | 0xfb1d..=0xfdff | 0xfe70..=0xfeff)
}

/// Links on a page to other places than its own document.
fn addresses(doc: &Source, page: usize) -> Vec<(Rect, String)> {
    match doc {
        Source::Other(d) => d.links(page).into_iter().filter_map(|l| if let Target::Uri(u) = l.target { Some((l.rect, u)) } else { None }).collect(),
        Source::Pdf(d) => {
            let Ok(p) = d.page(page) else { return Vec::new() };
            let (m, _) = crate::render::page_transform(&p, 1.0, 0);
            let uri = |a: &Dict| {
                let Object::String(u) = d.dict_get(d.dict_get(a, b"A").as_dict()?, b"URI") else { return None };
                let r = d.rect(a.get(b"Rect")?)?;
                Some((m.transform_rect(&r), String::from_utf8_lossy(&u).into_owned()))
            };
            p.annotations().iter().filter(|a| d.dict_get(a, b"Subtype").as_name() == Some(b"Link")).filter_map(|a| uri(a)).collect()
        }
    }
}

// ---------------------------------------------------------------------------
// Tables with lines

/// How far lines that belong together may be apart.
const NEAR: f32 = 3.0;

/// Lines across and down among the thin areas, those that continue each
/// other being one.
fn lines(rules: &[Rect]) -> (Rules, Rules) {
    let mut across: Rules = rules.iter().filter(|r| r.height() <= NEAR && r.width() > NEAR).map(|r| ((r.y0 + r.y1) / 2.0, r.x0, r.x1)).collect();
    let mut down: Rules = rules.iter().filter(|r| r.width() <= NEAR && r.height() > NEAR).map(|r| ((r.x0 + r.x1) / 2.0, r.y0, r.y1)).collect();
    for v in [&mut across, &mut down] {
        v.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.total_cmp(&b.1)));
        let mut one: Rules = Vec::with_capacity(v.len());
        for r in v.drain(..) {
            match one.iter_mut().rev().take_while(|o| r.0 - o.0 < 1.5).find(|o| r.1 <= o.2 + NEAR && r.2 >= o.1 - NEAR) {
                Some(o) => (o.1, o.2) = (o.1.min(r.1), o.2.max(r.2)),
                None => one.push(r),
            }
        }
        *v = one;
    }
    (across, down)
}

/// The places of the columns and rows of tables.
fn grids(rules: &[Rect]) -> Vec<(Vec<f32>, Vec<f32>)> {
    let (across, down) = lines(rules);
    if across.len() < 2 || down.len() < 2 || across.len() * down.len() > 4_000_000 {
        return Vec::new();
    }
    // Lines that meet are of one table.
    let mut of: Vec<usize> = (0..across.len() + down.len()).collect();
    fn root(of: &mut [usize], mut i: usize) -> usize {
        while of[i] != i {
            of[i] = of[of[i]];
            i = of[i];
        }
        i
    }
    for (i, a) in across.iter().enumerate() {
        for (j, d) in down.iter().enumerate() {
            if d.0 > a.1 - NEAR && d.0 < a.2 + NEAR && a.0 > d.1 - NEAR && a.0 < d.2 + NEAR {
                let (p, q) = (root(&mut of, i), root(&mut of, across.len() + j));
                of[p] = q;
            }
        }
    }
    let mut groups: FxHashMap<usize, (Vec<f32>, Vec<f32>)> = FxHashMap::default();
    for i in 0..of.len() {
        let r = root(&mut of, i);
        let g = groups.entry(r).or_default();
        if i < across.len() {
            g.1.push(across[i].0);
        } else {
            g.0.push(down[i - across.len()].0);
        }
    }
    let one = |v: &mut Vec<f32>| {
        v.sort_by(f32::total_cmp);
        v.dedup_by(|b, a| *b - *a < NEAR * 1.5);
    };
    let mut found: Vec<_> = groups.into_values().collect();
    found.iter_mut().for_each(|g| {
        one(&mut g.0);
        one(&mut g.1);
    });
    found.retain(|g| g.0.len() > 2 && g.1.len() > 2);
    found.sort_by(|a, b| a.1[0].total_cmp(&b.1[0]).then(a.0[0].total_cmp(&b.0[0])));
    found
}

/// For each cell the one that it is joined with: there is no line between.
fn merged(rules: &[Rect], xs: &[f32], ys: &[f32]) -> Vec<usize> {
    let (across, down) = lines(rules);
    let cols = xs.len() - 1;
    let between = |v: &Rules, at: f32, mid: f32| v.iter().any(|r| (r.0 - at).abs() < NEAR * 1.5 && r.1 <= mid && r.2 >= mid);
    let mut of: Vec<usize> = (0..cols * (ys.len() - 1)).collect();
    for r in 0..ys.len() - 1 {
        for c in 0..cols {
            let (n, x, y) = (r * cols + c, (xs[c] + xs[c + 1]) / 2.0, (ys[r] + ys[r + 1]) / 2.0);
            if c > 0 && !between(&down, xs[c], y) {
                of[n] = of[n - 1];
            } else if r > 0 && !between(&across, ys[r], x) {
                of[n] = of[n - cols];
            }
        }
    }
    of
}

// ---------------------------------------------------------------------------
// What the document looks like

impl Usual {
    fn of(doc: &Source, sheets: &[Sheet]) -> Usual {
        let mut u = Usual { size: 10.0, ..Default::default() };
        let mut count: FxHashMap<i32, usize> = FxHashMap::default();
        let (mut all, mut bold, mut mono) = (0, 0, 0);
        let bits = || sheets.iter().flat_map(|s| s.bits.iter().chain(s.grids.iter().flat_map(|g| g.cells.iter().flatten())));
        for b in bits() {
            for r in &b.runs {
                let n = r.text.chars().filter(|c| !c.is_whitespace()).count();
                *count.entry((b.size * 4.0).round() as i32).or_default() += n;
                all += n;
                bold += n * r.bold as usize;
                mono += n * r.mono as usize;
            }
        }
        if let Some((s, _)) = count.iter().max_by_key(|c| (*c.1, *c.0)) {
            u.size = *s as f32 / 4.0;
        }
        (u.bold, u.mono) = (bold * 2 > all, mono * 2 > all);
        match doc {
            Source::Pdf(d) => {
                if let Object::Dict(o) = d.dict_get(&d.catalog(), b"Outlines") {
                    titles(d, &o, &mut u.known, &mut HashSet::new(), 1);
                }
            }
            Source::Other(d) => d.headings().iter().for_each(|h| {
                u.known.entry(plain(&h.title)).or_insert(h.level as usize);
            }),
        }
        u.known.remove("");
        // Sizes of headings: as the document names them, then by order.
        let mut sizes: FxHashMap<i32, FxHashMap<usize, usize>> = FxHashMap::default();
        for b in sheets.iter().flat_map(|s| &s.bits) {
            let text = b.text();
            if b.size > u.size * 1.12 && text.chars().filter(|c| c.is_alphabetic()).count() > 1 {
                let level = u.known(&text).unwrap_or(0);
                *sizes.entry((b.size * 2.0).round() as i32).or_default().entry(level).or_default() += 1;
            }
        }
        let mut sizes: Vec<(f32, usize)> = sizes.into_iter().map(|(s, v)| (s as f32 / 2.0, v.into_iter().filter(|v| v.0 > 0).max_by_key(|v| (v.1, 9 - v.0.min(9))).map_or(0, |v| v.0))).collect();
        sizes.sort_by(|a, b| b.0.total_cmp(&a.0));
        let mut level = 0;
        let mut last = f32::MAX;
        for s in sizes {
            if s.1 > 0 {
                level = s.1;
            } else if s.0 < last * 0.96 {
                level += 1;
            }
            last = s.0;
            u.sizes.push((s.0, level.clamp(1, 6)));
        }
        // What stands at the same place of three pages.
        let mut seen: FxHashMap<(String, i32), usize> = FxHashMap::default();
        for s in sheets {
            let on: HashSet<_> = s.bits.iter().filter_map(|b| b.running(s.height)).collect();
            on.into_iter().for_each(|k| *seen.entry(k).or_default() += 1);
        }
        u.running = seen.into_iter().filter(|s| s.1 > 2).map(|s| s.0).collect();
        u
    }

    fn known(&self, text: &str) -> Option<usize> {
        if self.known.is_empty() {
            return None;
        }
        let p = plain(text);
        self.known.get(&p).or_else(|| self.known.get(p.trim_start_matches(|c: char| c.is_ascii_digit()))).copied()
    }
}

/// Only letters and digits, small.
fn plain(s: &str) -> String {
    s.chars().filter(|c| c.is_alphanumeric()).flat_map(char::to_lowercase).collect()
}

fn titles(doc: &Document, of: &Dict, into: &mut FxHashMap<String, usize>, seen: &mut HashSet<crate::pdf::object::ObjRef>, level: usize) {
    let mut next = of.get(b"First").and_then(|o| o.as_ref());
    while let Some(r) = next.filter(|r| seen.insert(*r) && level < 64) {
        let Object::Dict(d) = doc.get(r) else { break };
        if let Some(t) = doc.dict_get(&d, b"Title").as_string() {
            into.entry(plain(&crate::font::encodings::decode_pdf_text_string(t))).or_insert(level.min(6));
        }
        titles(doc, &d, into, seen, level + 1);
        next = d.get(b"Next").and_then(|o| o.as_ref());
    }
}

impl Bit {
    fn text(&self) -> String {
        self.runs.iter().map(|r| r.text.as_str()).collect()
    }

    /// What it is as a head or a foot of the page: its text without its
    /// numbers, and its height.
    fn running(&self, height: f32) -> Option<(String, i32)> {
        if self.y > height * 0.12 && self.y < height * 0.88 || self.y > height {
            return None;
        }
        let mut s = String::new();
        for c in self.text().chars().filter(|c| !c.is_whitespace()) {
            let c = if c.is_numeric() { '#' } else { c };
            if c != '#' || !s.ends_with('#') {
                s.push(c);
            }
        }
        Some((s, (self.y / 2.0).round() as i32))
    }
}

// ---------------------------------------------------------------------------
// What belongs together

impl Item {
    fn area(&self) -> Rect {
        match self {
            Item::Bit(b) => Rect::new(b.x0, b.y - b.size * 0.8, b.x1, b.y + b.size * 0.2),
            Item::Grid(g) => g.area,
        }
    }
}

fn read(s: &Sheet, u: &Usual) -> Vec<Block> {
    // The heads and feet of pages, whole lines of them.
    let runs = |b: &Bit| b.running(s.height).is_some_and(|k| u.running.contains(&k));
    let bits = s.bits.iter().filter(|b| !runs(b) || s.bits.iter().any(|o| (o.y - b.y).abs() < 2.0 && !runs(o)));
    let items: Vec<Item> = bits.cloned().map(Item::Bit).chain(s.grids.iter().cloned().map(Item::Grid)).collect();
    let mut groups = Vec::new();
    columns(items, &mut groups, 0);
    let mut out = Vec::new();
    for g in groups {
        let mut more = Vec::new();
        blocks(g, u, &mut more);
        // A paragraph that goes on in the next column.
        if let Some(last) = out.last_mut().filter(|l| more.first().is_some_and(|m| goes_on(l, m))) {
            join(&mut last.runs, more.remove(0).runs);
        }
        out.extend(more);
    }
    out
}

/// Puts what is on a page in the order of reading: columns of text one after
/// the other, between what goes over all of them.
fn columns(mut items: Vec<Item>, out: &mut Vec<Vec<Item>>, depth: usize) {
    items.sort_by(|a, b| a.area().y0.total_cmp(&b.area().y0));
    let gutter = if depth < 6 { gutter(&items) } else { None };
    let Some(x) = gutter else {
        if !items.is_empty() {
            out.push(items);
        }
        return;
    };
    let mut over = Vec::new();
    for b in bands(&items, x) {
        let part = items[b.from..b.to].to_vec();
        if b.good == 0.0 {
            over.extend(part);
            continue;
        }
        if !over.is_empty() {
            out.push(std::mem::take(&mut over));
        }
        let (left, right) = part.into_iter().partition(|i| i.area().x1 <= x);
        columns(left, out, depth + 1);
        columns(right, out, depth + 1);
    }
    if !over.is_empty() {
        out.push(over);
    }
}

struct Band {
    from: usize,
    to: usize,
    /// How many lines are on the side with fewer; nothing when these are no
    /// columns of text.
    good: f32,
}

/// What is between the lines that go over a place.
fn bands(items: &[Item], x: f32) -> Vec<Band> {
    let mut v = Vec::new();
    let mut from = 0;
    let mut sides = [(0usize, 0usize, f32::MAX, f32::MIN, 0.0f32); 2];
    for i in 0..=items.len() {
        let r = items.get(i).map(|i| i.area());
        if let Some(side) = r.filter(|r| r.x1 <= x || r.x0 >= x).map(|r| (r.x0 >= x) as usize) {
            let (s, r) = (&mut sides[side], r.unwrap());
            s.0 += 1;
            s.1 += match &items[i] {
                Item::Bit(b) => b.runs.iter().map(|r| r.text.chars().filter(|c| c.is_alphanumeric()).count()).sum::<usize>(),
                Item::Grid(_) => 100,
            };
            (s.2, s.3) = (s.2.min(r.x0), s.3.max(r.x1));
            s.4 += r.width();
            continue;
        }
        // Both are text, or one is without doubt.
        let is = |s: &(usize, usize, f32, f32, f32), chars: usize, wide: f32| s.0 > 2 && s.1 >= s.0 * chars && s.4 / s.0 as f32 > (s.3 - s.2) * wide;
        // Few lines, each beside one of the text, are the terms of a table.
        let terms = |a: usize, b: usize| {
            let part = items[from..i].iter().map(|i| i.area());
            let (left, right): (Vec<Rect>, Vec<Rect>) = part.partition(|r| r.x1 <= x);
            let (few, many) = if a < b { (left, right) } else { (right, left) };
            let beside = few.iter().filter(|f| many.iter().any(|m| (m.y1 - f.y1).abs() < 1.0)).count();
            beside * 10 > few.len() * 9 && few.len() * 5 < many.len() * 4
        };
        let good = sides.iter().all(|s| is(s, 12, 0.45)) || sides.iter().any(|s| s.0 > 5 && is(s, 22, 0.75)) && sides.iter().all(|s| is(s, 7, 0.0)) && !terms(sides[0].0, sides[1].0);
        if i > from {
            v.push(Band { from, to: i, good: if good { sides[0].0.min(sides[1].0) as f32 } else { 0.0 } });
        }
        if i < items.len() {
            v.push(Band { from: i, to: i + 1, good: 0.0 });
        }
        from = i + 1;
        sides = [(0, 0, f32::MAX, f32::MIN, 0.0); 2];
    }
    v
}

/// The middle of the space between two columns.
fn gutter(items: &[Item]) -> Option<f32> {
    if items.len() < 6 {
        return None;
    }
    let area = items.iter().fold(Rect::EMPTY, |a, i| a.union(&i.area()));
    let steps = ((area.width() / 2.0) as usize).min(2000);
    let mut best = (0.0, 0.0, 0.0);
    for n in 4..steps.saturating_sub(4) {
        let x = area.x0 + n as f32 * 2.0;
        let good: f32 = bands(items, x).iter().map(|b| b.good).sum();
        if good > best.0 {
            best = (good, x, x);
        } else if good == best.0 && x - best.2 < 3.0 {
            best.2 = x;
        }
    }
    (best.0 > 0.0).then_some((best.1 + best.2) / 2.0)
}

/// Bits as rows, tables between them.
enum Part {
    Row(Row),
    Table(Vec<Vec<String>>),
}

fn rows(bits: Vec<Bit>) -> Vec<Row> {
    let mut v: Vec<Row> = Vec::new();
    for b in bits {
        match v.last_mut().filter(|r| (r.y - b.y).abs() < r.size.max(b.size) * 0.4 && r.bits.iter().all(|o| b.x0 >= o.x1 - 1.0 || b.x1 <= o.x0 + 1.0)) {
            Some(r) => {
                if b.size > r.size {
                    (r.y, r.size) = (b.y, b.size);
                }
                (r.x0, r.x1) = (r.x0.min(b.x0), r.x1.max(b.x1));
                r.bits.push(b);
            }
            None => v.push(Row { x0: b.x0, x1: b.x1, y: b.y, size: b.size, bits: vec![b] }),
        }
    }
    for r in &mut v {
        r.bits.sort_by(|a, b| a.x0.total_cmp(&b.x0));
        if r.bits.iter().filter(|b| b.text().chars().any(rtl)).count() * 2 > r.bits.len() {
            r.bits.reverse();
        }
    }
    v
}

/// The mark that a line of a list begins with, and what is after it.
fn mark(s: &str) -> Option<(String, usize)> {
    let t = s.trim_start();
    let skip = s.len() - t.len();
    let c = t.chars().next()?;
    let after = &t[c.len_utf8()..];
    let bullet = matches!(c, '•' | '◦' | '▪' | '▫' | '‣' | '●' | '○' | '■' | '□' | '◆' | '◇' | '➢' | '➤' | '►' | '▶' | '✓' | '✔' | '❖' | '⁃' | '∙' | '⚫' | '\u{b7}' | '\u{f0b7}' | '\u{f0a7}' | '\u{f0d8}' | '\u{f0fc}' | '\u{f076}' | '\u{f0a8}');
    if bullet && !after.trim().is_empty() || bullet && after.is_empty() {
        return Some(("-".into(), skip + c.len_utf8()));
    }
    if matches!(c, '-' | '–' | '—' | '*' | 'o' | '+' | '\u{ad}') && after.starts_with(char::is_whitespace) && !after.trim().is_empty() {
        return Some(("-".into(), skip + c.len_utf8()));
    }
    // 1. 1) (1) a) iv.
    let inner = t.strip_prefix('(').unwrap_or(t);
    let n = inner.find(|c: char| !c.is_ascii_alphanumeric())?;
    let (word, tail) = inner.split_at(n);
    let end = tail.chars().next()?;
    let digits = !word.is_empty() && word.len() < 4 && word.bytes().all(|b| b.is_ascii_digit());
    let letter = word.len() == 1 && word.bytes().all(|b| b.is_ascii_alphabetic());
    let roman = !word.is_empty() && word.len() < 6 && word.bytes().all(|b| matches!(b, b'i' | b'v' | b'x'));
    let closed = end == ')' || end == '.' && inner.len() == t.len();
    if !closed || !(digits || (letter || roman) && (end == ')' || word.bytes().all(|b| b.is_ascii_lowercase()))) || !tail[1..].starts_with(char::is_whitespace) && tail.len() > 1 {
        return None;
    }
    let number = if digits { format!("{}.", word.parse::<u32>().ok()?) } else { "-".into() };
    // Letters stay in the text: Markdown has only numbers.
    Some((number, if digits { skip + (t.len() - inner.len()) + n + 1 } else { skip }))
}

/// Text without the dots that lead to what is at the end of its line.
fn led(s: &str) -> String {
    let mut o = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(i) = rest.find("..").into_iter().chain(rest.find(". .")).min() {
        let dots = rest[i..].find(|c: char| c != '.' && c != ' ').unwrap_or(rest.len() - i);
        let count = rest[i..i + dots].bytes().filter(|b| *b == b'.').count();
        if count > 4 {
            o.push_str(rest[..i].trim_end());
            if i + dots < rest.len() {
                o.push_str(" … ");
            }
        } else {
            o.push_str(&rest[..i + dots]);
        }
        rest = &rest[i + dots..];
    }
    o + rest
}

/// Whether a line leads to a number at its end, as those of a table of
/// contents.
fn leads(s: &str) -> bool {
    let word = |s: &str| s.trim_end_matches(|c: char| c.is_alphanumeric()).len();
    let s = s.trim_end();
    // The number may be in two parts, as in 2-14.
    let mut n = word(s);
    if s[..n].ends_with('-') && s[..n - 1].ends_with(char::is_alphanumeric) {
        n = word(&s[..n - 1]);
    }
    s.len() - n < 7 && ["....", ". . .", "----", "____", "…"].iter().any(|d| s[..n].trim_end().ends_with(d))
}

/// Rows that have their parts below each other as a table: how many of them
/// there are, and their cells.
fn aligned(rows: &[Row], u: &Usual) -> Option<(usize, Vec<Vec<String>>)> {
    let many = |r: &Row| r.bits.len() > 1 && !(r.bits.len() < 4 && leads(&r.text())) && !(r.bits.len() == 2 && mark(&(r.bits[0].text() + " x")).is_some_and(|m| m.1 >= r.bits[0].text().trim_end().len()));
    if !many(&rows[0]) {
        return None;
    }
    let mut n = 1;
    while let Some(r) = rows.get(n) {
        let near = r.y - rows[n - 1].y < rows[n - 1].size.max(r.size) * 4.5 && (r.size - rows[0].size).abs() < rows[0].size * 0.3;
        // A cell of more than one line.
        let below = near && r.bits.len() == 1 && r.y - rows[n - 1].y < r.size * 1.6 && (r.x0 > rows[0].x0 + r.size || r.x1 < rows[0].bits[1].x0);
        if !(near && many(r) || below) {
            break;
        }
        n += 1;
    }
    let rows = &rows[..n];
    let full = rows.iter().filter(|r| many(r)).count();
    if full < 3 && !(full == 2 && rows.iter().all(|r| r.bits.len() > 2)) {
        return None;
    }
    // Where hardly anything stands is between two columns.
    let mut edges: Vec<(f32, i32)> = rows.iter().flat_map(|r| r.bits.iter().flat_map(|b| [(b.x0, 1), (b.x1, -1)])).collect();
    edges.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
    let few = (rows.len() / 12) as i32;
    let mut cols: Vec<f32> = Vec::new();
    let (mut open, mut free) = (0, f32::MIN);
    for (x, d) in edges {
        let before = open;
        open += d;
        if before <= few && open > few {
            if cols.is_empty() || x - free > rows[0].size * 0.5 {
                cols.push(if cols.is_empty() { f32::MIN } else { (x + free) / 2.0 });
            }
        } else if before > few && open <= few {
            free = x;
        }
    }
    if cols.len() < 2 {
        return None;
    }
    let mut cells: Vec<Vec<Vec<Run>>> = Vec::new();
    for r in rows {
        let mut line = vec![Vec::new(); cols.len()];
        for b in &r.bits {
            let mut c = cols.partition_point(|x| *x <= (b.x0 + 1.0).min((b.x0 + b.x1) / 2.0)).max(1) - 1;
            let text = b.text();
            let wide = (b.x1 - b.x0) / text.chars().count().max(1) as f32;
            let few = text.split(' ').count() < 4;
            let mut n = 0;
            for run in &b.runs {
                for word in run.text.split_inclusive(' ') {
                    // A short head that is close to the next one is in two columns.
                    let x = b.x0 + n as f32 * wide;
                    let free = |from: f32| !r.bits.iter().any(|o| o.x0 > b.x1 && o.x0 < cols.get(c + 2).copied().unwrap_or(f32::MAX) && o.x1 > from);
                    if n > 0 && few && cols.get(c + 1).is_some_and(|next| x > next - b.size * 0.8 && free(*next)) {
                        c += 1;
                    }
                    n += word.chars().count();
                    line[c].push(Run { text: word.into(), link: 0, ..run.clone() });
                }
            }
            if let Some(l) = line[c].last_mut() {
                l.text.push(' ');
            }
        }
        match cells.last_mut().filter(|_| r.bits.len() == 1) {
            Some(l) => line.into_iter().zip(l).for_each(|(a, b)| b.extend(a)),
            None => cells.push(line),
        }
    }
    let cells: Vec<Vec<String>> = cells.iter().map(|r| r.iter().map(|c| inline(c, &[], u, true)).collect()).collect();
    // Most of the cells are there, and they are short.
    let filled = cells.iter().flatten().filter(|c| !c.is_empty()).count();
    let long = cells.iter().flatten().map(|c| c.chars().count()).sum::<usize>() / filled.max(1);
    (filled * 2 >= cells.len() * cols.len() && long < 200).then_some((n, cells))
}

/// A block that is being read.
struct Open {
    rows: Vec<Row>,
    /// The mark, and where the text after it starts.
    item: Option<(String, f32)>,
}

fn blocks(items: Vec<Item>, u: &Usual, out: &mut Vec<Block>) {
    let mut parts: Vec<Part> = Vec::new();
    let mut bits: Vec<Bit> = Vec::new();
    let flush = |bits: &mut Vec<Bit>, parts: &mut Vec<Part>| {
        bits.sort_by(|a, b| a.y.total_cmp(&b.y));
        let rows = rows(std::mem::take(bits));
        let mut i = 0;
        while i < rows.len() {
            match aligned(&rows[i..], u) {
                Some((n, cells)) => {
                    parts.push(Part::Table(cells));
                    i += n;
                }
                None => {
                    parts.push(Part::Row(rows[i].clone()));
                    i += 1;
                }
            }
        }
    };
    for i in items {
        match i {
            Item::Bit(b) => bits.push(b),
            Item::Grid(g) => {
                flush(&mut bits, &mut parts);
                parts.push(Part::Table(g.table(u)));
            }
        }
    }
    flush(&mut bits, &mut parts);
    // The usual distance of the lines, and where they start and end.
    let all: Vec<&Row> = parts.iter().filter_map(|p| if let Part::Row(r) = p { Some(r) } else { None }).collect();
    let mut gaps: Vec<f32> = all.windows(2).filter(|w| (w[0].size - w[1].size).abs() < 0.6 && w[1].y - w[0].y < w[0].size * 2.6 && w[1].y - w[0].y > w[0].size * 0.7).map(|w| (w[1].y - w[0].y) / w[0].size).collect();
    gaps.sort_by(f32::total_cmp);
    // The smaller ones are within paragraphs.
    let lead = gaps.get(gaps.len() / 3).copied().unwrap_or(1.25).clamp(1.0, 2.4);
    let left = all.iter().map(|r| r.x0).fold(f32::MAX, f32::min);
    let right = all.iter().map(|r| r.x1).fold(f32::MIN, f32::max);
    // Where lines end: where those of the same piece of text do, when these
    // are lines that were broken, or else where any does.
    let mut ends = vec![right; all.len()];
    let mut from = 0;
    for n in 1..=all.len() {
        if all.get(n).is_some_and(|r| r.y - all[n - 1].y < r.size * (lead * 1.22).max(1.2) && r.y > all[n - 1].y && (r.size - all[n - 1].size).abs() < r.size * 0.1) {
            continue;
        }
        let part = &all[from..n];
        let end = part.iter().map(|r| r.x1).fold(f32::MIN, f32::max);
        let start = part.iter().map(|r| r.x0).fold(f32::MAX, f32::min);
        let size = part[0].size;
        if part.len() > 2 && end - start > size * 12.0 && part.iter().filter(|r| r.x1 > end - size * 4.0).count() * 2 >= part.len() {
            ends[from..n].fill(end);
        }
        from = n;
    }
    let mut ends = ends.into_iter();
    let mut open: Option<Open> = None;
    let mut depths: Vec<f32> = Vec::new();
    let mut close = |open: &mut Option<Open>, out: &mut Vec<Block>| {
        if let Some(o) = open.take() {
            finish(o, u, left, &mut depths, out);
        }
    };
    for p in parts {
        match p {
            Part::Table(t) => {
                close(&mut open, out);
                if t.len() > 1 || t.iter().flatten().filter(|c| !c.is_empty()).count() > 1 {
                    out.push(Block { kind: Kind::Table(t), runs: Vec::new(), lines: Vec::new() });
                }
            }
            Part::Row(r) => {
                let right = ends.next().unwrap_or(right);
                let text = r.text();
                let marked = mark(&text);
                let new = match &open {
                    None => true,
                    Some(o) => begins(o, &r, &text, marked.is_some(), lead, left, right, u),
                };
                if new {
                    close(&mut open, out);
                    let item = marked.map(|(m, n)| {
                        // Where the text is after the mark.
                        let bits = &r.bits;
                        let x = if bits.len() > 1 && bits[0].text().trim_end().len() <= n { bits[1].x0 } else { r.x0 + (bits[0].x1 - bits[0].x0) * n as f32 / bits[0].text().len().max(1) as f32 };
                        (m, x)
                    });
                    open = Some(Open { rows: vec![r], item });
                } else if let Some(o) = &mut open {
                    o.rows.push(r);
                }
            }
        }
    }
    close(&mut open, out);
}

impl Row {
    fn text(&self) -> String {
        self.bits.iter().map(|b| b.text()).collect::<Vec<_>>().join(" ")
    }

    fn runs(&self) -> impl Iterator<Item = &Run> {
        self.bits.iter().flat_map(|b| &b.runs)
    }

    fn all(&self, f: impl Fn(&Run) -> bool) -> bool {
        // Signs count when there is nothing else.
        let words = self.runs().any(|r| r.text.chars().any(char::is_alphanumeric));
        self.runs().filter(|r| if words { r.text.chars().any(char::is_alphanumeric) } else { !r.text.trim().is_empty() }).all(f)
    }
}

/// Whether a row begins a new block.
#[allow(clippy::too_many_arguments)]
fn begins(o: &Open, r: &Row, text: &str, marked: bool, lead: f32, left: f32, right: f32, u: &Usual) -> bool {
    let p = o.rows.last().unwrap();
    if leads(&p.text()) {
        return true;
    }
    let size = p.size.max(r.size);
    let gap = r.y - p.y;
    let head = p.size > u.size * 1.12;
    // Large text has its lines closer.
    let most = if head { 1.7 } else { (lead * 1.22).max(1.2) };
    if gap > size * most || gap < 0.0 || (p.size - r.size).abs() > size * 0.1 {
        return true;
    }
    let mono = |r: &Row| r.all(|x| x.mono) && !u.mono;
    if mono(p) != mono(r) {
        return true;
    }
    if mono(p) {
        return false;
    }
    let bold = |r: &Row| r.all(|x| x.bold) && !u.bold;
    let first = |r: &Row| r.runs().find(|r| !r.text.trim().is_empty()).is_some_and(|r| r.bold);
    let last = |r: &Row| r.runs().filter(|r| !r.text.trim().is_empty()).last().is_some_and(|r| r.bold);
    if bold(p) && !first(r) || bold(r) && !last(p) && !u.bold {
        return true;
    }
    let centred = ((r.x0 + r.x1) - (p.x0 + p.x1)).abs() < size * 0.8 && (r.x0 - p.x0).abs() > size * 0.3;
    if head || centred {
        return false;
    }
    if marked && (o.item.is_some() || r.x0 > p.x0 + size * 0.5 || p.text().trim_end().ends_with([':', '.', ';', '?', '!'])) {
        return true;
    }
    // Whether the first word would have been on the line before.
    let word = text.split_whitespace().next().map_or(0, |w| w.chars().count()) as f32 * (r.x1 - r.x0) / text.chars().count().max(1) as f32;
    let full = p.x1 + word + size >= right - size * 0.5;
    match o.item.as_ref().map(|i| i.1) {
        // An item goes on under its text, or where its other lines are; the
        // first may be alone in being to the right.
        Some(x) if r.x0 < x - size => {
            if o.rows.len() > 1 && (r.x0 - p.x0).abs() > size * 0.5 || o.rows.len() == 1 && !full {
                return true;
            }
        }
        Some(_) => {}
        None => {
            // The first line of a paragraph is a little to the right.
            if r.x0 > p.x0 + size * 0.7 && r.x0 < left + size * 5.0 && (o.rows.len() > 1 || p.x0 < left + size * 0.5) {
                return true;
            }
        }
    }
    !full
}

/// Adds text to text: words that were cut are put together.
fn join(runs: &mut Vec<Run>, more: Vec<Run>) {
    let start = more.iter().flat_map(|r| r.text.chars()).find(|c| !c.is_whitespace());
    let Some(start) = start else { return };
    if let Some(l) = runs.last_mut() {
        l.text.truncate(l.text.trim_end().len());
        let before = l.text.chars().rev().take(2).collect::<Vec<_>>();
        let wide = |c: char| matches!(c as u32, 0x2e80..=0x9fff | 0xf900..=0xfaff | 0xff00..=0xffef | 0x20000..=0x3ffff);
        match before[..] {
            ['\u{ad}', ..] => {
                l.text.pop();
            }
            ['-' | '\u{2010}', c] if c.is_alphabetic() && start.is_lowercase() => {
                l.text.pop();
            }
            ['-' | '\u{2010}', c] if c.is_alphanumeric() && start.is_alphanumeric() => {}
            [c, ..] if wide(c) && wide(start) => {}
            _ => l.text.push(' '),
        }
    }
    for r in more {
        match runs.last_mut() {
            Some(l) if (l.bold, l.italic, l.mono, l.link) == (r.bold, r.italic, r.mono, r.link) => l.text.push_str(&r.text),
            _ => runs.push(r),
        }
    }
}

/// Whether a paragraph of the next page continues one.
fn goes_on(a: &Block, b: &Block) -> bool {
    let text: String = a.runs.iter().map(|r| r.text.as_str()).collect();
    matches!(a.kind, Kind::Text | Kind::Item(..)) && b.kind == Kind::Text && text.trim_end().ends_with(|c: char| c.is_alphanumeric() || matches!(c, ',' | '-')) && text.len() > 40 && b.runs.first().and_then(|r| r.text.trim_start().chars().next()).is_some_and(char::is_lowercase)
}

fn finish(o: Open, u: &Usual, left: f32, depths: &mut Vec<f32>, out: &mut Vec<Block>) {
    let size = o.rows.iter().map(|r| r.size).fold(0.0, f32::max);
    if !u.mono && o.rows.len() > 1 && o.rows.iter().all(|r| r.all(|x| x.mono)) {
        // The width of a character tells how far lines are to the right.
        let from = o.rows.iter().map(|r| r.x0).fold(f32::MAX, f32::min);
        let lines = o.rows.iter().map(|r| {
            let mut s = String::new();
            for b in &r.bits {
                let text = b.text();
                let wide = (b.x1 - b.x0) / text.chars().count().max(1) as f32;
                let at = ((b.x0 - from) / wide.max(1.0)).round().min(200.0) as usize;
                while s.chars().count() < at {
                    s.push(' ');
                }
                s.push_str(&text);
            }
            s
        });
        out.push(Block { kind: Kind::Code, runs: Vec::new(), lines: lines.collect() });
        return;
    }
    let mut runs: Vec<Run> = Vec::new();
    for r in &o.rows {
        let mut line: Vec<Run> = Vec::new();
        for b in &r.bits {
            if let Some(l) = line.last_mut() {
                l.text.push(' ');
            }
            line.extend(b.runs.iter().cloned());
        }
        join(&mut runs, line);
    }
    let text: String = runs.iter().map(|r| r.text.as_str()).collect();
    let text = text.trim();
    let letters = text.chars().filter(|c| c.is_alphabetic()).count();
    let long = text.chars().count();
    // A large letter that a paragraph begins with.
    if letters == 1 && long == 1 && size > u.size * 1.8 {
        out.push(Block { kind: Kind::Text, runs: vec![Run { text: format!("{text}\u{0}"), ..Default::default() }], lines: Vec::new() });
        return;
    }
    let level = if letters < 2 || long > 220 || o.rows.len() > 5 {
        None
    } else if let Some(l) = u.known(text) {
        Some(l)
    } else if size > u.size * 1.12 {
        u.sizes.iter().min_by(|a, b| (a.0 - size).abs().total_cmp(&(b.0 - size).abs())).map(|s| s.1)
    } else if !u.bold && size > u.size * 0.85 && o.rows.len() < 3 && long < 120 && o.item.as_ref().is_none_or(|i| i.0 != "-") && o.rows.iter().all(|r| r.all(|x| x.bold)) && !text.ends_with(['.', ',', ';', ':']) {
        Some((u.sizes.last().map_or(1, |s| s.1) + 1).min(6))
    } else {
        None
    };
    if let Some(l) = level {
        depths.clear();
        out.push(Block { kind: Kind::Heading(l.clamp(1, 6)), runs, lines: Vec::new() });
        return;
    }
    let kind = match o.item {
        Some((m, _)) => {
            let x = o.rows[0].x0;
            let near = o.rows[0].size * 0.8;
            while depths.last().is_some_and(|d| *d > x + near) {
                depths.pop();
            }
            if depths.last().is_none_or(|d| *d < x - near) {
                depths.push(x);
            }
            let mut skip = mark(&runs.iter().map(|r| r.text.as_str()).collect::<String>()).map_or(0, |m| m.1);
            for r in &mut runs {
                let n = skip.min(r.text.len());
                r.text.drain(..n);
                skip -= n;
            }
            Kind::Item(m, depths.len() - 1)
        }
        None => {
            if o.rows[0].x0 < left + size {
                depths.clear();
            }
            Kind::Text
        }
    };
    // The large letter before.
    if let Some(l) = out.last_mut().filter(|b| b.runs.len() == 1 && b.runs[0].text.ends_with('\u{0}')) {
        l.runs[0].text.pop();
        l.runs.extend(runs);
        return;
    }
    out.push(Block { kind, runs, lines: Vec::new() });
}

impl Grid {
    /// The text of the cells, without columns and rows that have none.
    fn table(&self, u: &Usual) -> Vec<Vec<String>> {
        let cell = |bits: &Vec<Bit>| {
            let mut bits = bits.clone();
            bits.sort_by(|a, b| a.y.total_cmp(&b.y));
            let rows = rows(bits);
            let right = rows.iter().map(|r| r.x1).fold(f32::MIN, f32::max);
            let mut runs: Vec<Run> = Vec::new();
            let mut last: Option<&Row> = None;
            let mut s = String::new();
            for r in &rows {
                let text = r.text();
                let word = text.split_whitespace().next().map_or(0, |w| w.chars().count()) as f32 * (r.x1 - r.x0) / text.chars().count().max(1) as f32;
                let apart = last.is_some_and(|l| l.x1 + word + l.size * 0.5 < right || r.y - l.y > l.size * 1.9 || mark(&text).is_some());
                if apart {
                    s.push_str(&inline(&runs, &[], u, true));
                    s.push_str("<br>");
                    runs.clear();
                }
                let mut line: Vec<Run> = Vec::new();
                for b in &r.bits {
                    if let Some(l) = line.last_mut() {
                        l.text.push(' ');
                    }
                    line.extend(b.runs.iter().map(|r| Run { link: 0, ..r.clone() }));
                }
                join(&mut runs, line);
                last = Some(r);
            }
            s + &inline(&runs, &[], u, true)
        };
        let mut rows: Vec<Vec<String>> = self.cells.chunks(self.cols).map(|r| r.iter().map(cell).collect()).collect();
        rows.retain(|r: &Vec<String>| r.iter().any(|c| !c.is_empty()));
        let used: Vec<bool> = (0..self.cols).map(|c| rows.iter().any(|r| !r[c].is_empty())).collect();
        rows.iter_mut().for_each(|r| {
            let mut n = used.iter();
            r.retain(|_| *n.next().unwrap());
        });
        rows
    }
}

// ---------------------------------------------------------------------------
// Writing

fn write(b: &Block, links: &[String], u: &Usual) -> String {
    match &b.kind {
        Kind::Text => {
            let s = inline(&b.runs, links, u, false);
            let first = s.chars().next().unwrap_or(' ');
            // What would begin something else.
            let digits = s.bytes().take_while(|b| b.is_ascii_digit()).count();
            if matches!(first, '#' | '>' | '=') || matches!(first, '-' | '+' | '_') && s[1..].starts_with([' ', '-', '_']) {
                format!("\\{s}")
            } else if digits > 0 && s[digits..].starts_with(['.', ')']) && s[digits + 1..].starts_with(' ') {
                format!("{}\\{}", &s[..digits], &s[digits..])
            } else {
                s
            }
        }
        Kind::Heading(l) => {
            let runs: Vec<Run> = b.runs.iter().map(|r| Run { bold: false, italic: false, ..r.clone() }).collect();
            let s = inline(&runs, links, u, false);
            if s.is_empty() { s } else { format!("{} {s}", "#".repeat(*l)) }
        }
        Kind::Item(m, depth) => {
            let s = inline(&b.runs, links, u, false);
            if s.is_empty() { s } else { format!("{:1$}{m} {s}", "", depth * 3) }
        }
        Kind::Code => {
            let most = b.lines.iter().map(|l| l.trim_start().bytes().take_while(|b| *b == b'`').count()).max().unwrap_or(0);
            let fence = "`".repeat(most.max(2) + 1);
            format!("{fence}\n{}\n{fence}", b.lines.join("\n"))
        }
        Kind::Table(rows) => {
            let cols = rows.iter().map(|r| r.len()).max().unwrap_or(0);
            let mut s = String::new();
            // The head is bold in any case.
            let inner = |c: &str| c.strip_prefix("**").and_then(|c| c.strip_suffix("**")).filter(|c| !c.contains("**") && !c.starts_with('*')).map(str::to_string);
            let bold = rows[0].iter().all(|c| c.is_empty() || inner(c).is_some());
            for (i, r) in rows.iter().enumerate() {
                s.push('|');
                for c in 0..cols {
                    s.push(' ');
                    let text = r.get(c).map_or("", |c| c.as_str());
                    s.push_str(inner(text).filter(|_| i == 0 && bold).as_deref().unwrap_or(text));
                    s.push_str(" |");
                }
                if i == 0 {
                    s.push_str("\n|");
                    s.push_str(&" --- |".repeat(cols));
                }
                if i + 1 < rows.len() {
                    s.push('\n');
                }
            }
            s
        }
    }
}

/// Runs of text with the marks for their looks.
fn inline(runs: &[Run], links: &[String], u: &Usual, cell: bool) -> String {
    let mut v: Vec<Run> = Vec::new();
    for r in runs {
        let r = Run { bold: r.bold && !u.bold, mono: r.mono && !u.mono, ..r.clone() };
        match v.last_mut() {
            Some(l) if (l.bold, l.italic, l.mono, l.link) == (r.bold, r.italic, r.mono, r.link) || r.text.trim().is_empty() => l.text.push_str(&r.text),
            _ => v.push(r),
        }
    }
    let mut s = String::new();
    for (i, r) in v.iter().enumerate() {
        let words = led(&r.text.split_whitespace().collect::<Vec<_>>().join(" "));
        let lead = r.text.starts_with(char::is_whitespace);
        let tail = r.text.ends_with(char::is_whitespace);
        if lead && !s.is_empty() && !s.ends_with(' ') {
            s.push(' ');
        }
        if words.is_empty() {
            continue;
        }
        // Marks have to be beside a letter: signs at the ends stay outside.
        let next = v.get(i + 1).and_then(|n| n.text.chars().next());
        let sign = |c: char| !c.is_alphanumeric();
        let mut core = words.as_str();
        let (mut a, mut z) = ("", "");
        let looks = r.bold || r.italic;
        if looks && s.ends_with(char::is_alphanumeric) {
            let n = core.find(|c| !sign(c)).unwrap_or(core.len());
            (a, core) = core.split_at(n);
        }
        if looks && !tail && next.is_some_and(char::is_alphanumeric) {
            let n = core.rfind(|c| !sign(c)).map_or(0, |n| n + core[n..].chars().next().map_or(0, char::len_utf8));
            (core, z) = core.split_at(n);
        }
        let marks = match (r.bold, r.italic) {
            _ if !looks || core.chars().all(sign) => "",
            (true, true) => "***",
            (true, false) => "**",
            _ => "*",
        };
        let text = if r.mono { code(core, cell) } else { escape(core, cell) };
        let text = match r.link.checked_sub(1).and_then(|n| links.get(n)) {
            Some(uri) if *uri == words || uri.strip_prefix("mailto:") == Some(&words) => format!("<{words}>"),
            Some(uri) if uri.contains([' ', '(', ')', '<', '>']) => format!("[{text}](<{}>)", uri.replace(['<', '>'], "")),
            Some(uri) => format!("[{text}]({uri})"),
            None => text,
        };
        for p in [&escape(a, cell), marks, &text, marks, &escape(z, cell)] {
            s.push_str(p);
        }
        if tail {
            s.push(' ');
        }
    }
    s.truncate(s.trim_end().len());
    s
}

fn code(s: &str, cell: bool) -> String {
    let s = if cell { s.replace('|', "\\|") } else { s.to_string() };
    if s.contains('`') { format!("`` {s} ``") } else { format!("`{s}`") }
}

/// Text in which nothing means something in Markdown.
fn escape(s: &str, cell: bool) -> String {
    let mut o = String::with_capacity(s.len() + 8);
    let c: Vec<char> = s.chars().collect();
    let named = s.contains("](") || s.contains("][");
    for (i, &x) in c.iter().enumerate() {
        let (before, after) = (i.checked_sub(1).map(|i| c[i]), c.get(i + 1).copied());
        let word = |c: Option<char>| c.is_some_and(char::is_alphanumeric);
        let special = match x {
            '*' => !(before.is_none_or(char::is_whitespace) && after.is_none_or(char::is_whitespace)) || i == 0,
            '_' => !(word(before) && word(after)) && before != Some('_') && after != Some('_'),
            '`' => true,
            '\\' => after.is_some_and(|c| c.is_ascii_punctuation()),
            '<' => after.is_some_and(|c| c.is_ascii_alphabetic() || matches!(c, '/' | '!' | '?')),
            '&' => after.is_some_and(|c| c.is_ascii_alphabetic() || c == '#') && s.contains(';'),
            '[' | ']' => named,
            '~' => before == Some('~') || after == Some('~'),
            '|' => cell,
            _ => false,
        };
        if special {
            o.push('\\');
        }
        o.push(if x.is_control() { ' ' } else { x });
    }
    o
}

#[cfg(test)]
mod tests {
    use super::*;

    fn of(ext: &str, s: &str) -> String {
        let doc = AnyDocument::from_bytes(s.as_bytes().to_vec(), ext).unwrap();
        // As a PDF, where nothing but the places are left.
        let mut pdf = Vec::new();
        crate::output::write_pdf(&doc, &(0..doc.page_count()).collect::<Vec<_>>(), &mut pdf).unwrap();
        let pdf = AnyDocument::from_bytes(pdf, "pdf").unwrap();
        markdown(&pdf, &(0..pdf.page_count()).collect::<Vec<_>>(), 1)
    }

    /// Markdown that was made a PDF comes back.
    #[test]
    fn there_and_back() {
        let long = "text that is long enough to go on in another line of the page, which is put together again when it is read, whatever is in it";
        let s = format!(
            "# A title\n\nSome **bold** and *slanted* {long}, `code` and a [link](https://example.com/a) as well.\n\nShort.\n\n## Lists\n\n- one\n- two {long}\n   - deeper\n- three\n\n1. first\n2. second\n\n### A table\n\n| Name | Count | For |\n| --- | --- | --- |\n| Alpha | 12 | a \\| b |\n| Beta | 7 | \\*c |\n\n```\nfn main() {{\n    go();\n}}\n```\n"
        );
        assert_eq!(of("md", &s), s);
    }

    /// Two columns of text, a table without lines, and the heads of pages.
    #[test]
    fn columns_and_heads() {
        let words = |n: usize, w: &str| (0..n).map(|i| format!("{w}{}", i % 7)).collect::<Vec<_>>().join(" ");
        let (a, b) = (words(120, "left") + ".", words(120, "Right") + ".");
        let s = of("html", &format!("<body style='font: 12px serif'><div style='float: left; width: 47%'>{a}</div><div style='float: right; width: 47%'>{b}</div>"));
        assert_eq!(s, format!("{a}\n\n{b}\n"));
        let row = |a: &str, b: &str, c: &str| format!("<tr><td>{a}<td>{b}<td>{c}");
        let s = of("html", &format!("<table cellpadding=15>{}{}{}</table>", row("Year", "Sum", "Share"), row("2001", "10", "5 %"), row("2002", "20", "7 %")));
        assert_eq!(s, "| Year | Sum | Share |\n| --- | --- | --- |\n| 2001 | 10 | 5 % |\n| 2002 | 20 | 7 % |\n");
        let page = |n: usize| format!("<p style='break-before: page'>Text {}</p>", ["one", "two", "three"][n]);
        let s = of("html", &format!("<style>@page {{ @bottom-center {{ content: 'Page ' counter(page) }} }}</style>{}{}{}", page(0), page(1), page(2)));
        assert_eq!(s, "Text one\n\nText two\n\nText three\n");
    }

    #[test]
    fn signs() {
        assert_eq!(escape("a*b 2 * 3 a_b _c_ <b> 1 < 2 [x](y) \\", false), "a\\*b 2 * 3 a_b \\_c\\_ \\<b> 1 < 2 \\[x\\](y) \\");
        assert_eq!((led("Title . . . . . . 5"), led("Total......"), led("wait... no")), ("Title … 5".to_string(), "Total".to_string(), "wait... no".to_string()));
        assert_eq!((mark("• a"), mark("12. b"), mark("(3) c"), mark("a) d"), mark("e.g. f"), mark("2.5 g")), (Some(("-".into(), 3)), Some(("12.".into(), 3)), Some(("3.".into(), 3)), Some(("-".into(), 0)), None, None));
    }
}
