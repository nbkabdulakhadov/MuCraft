//! Puts paragraphs and tables of a Word document below each other, in table
//! cells and text boxes as well as in the columns of pages, with floating
//! objects and footnotes.

use super::draw::{draw_line, Draw, Fill, Pen};
use super::props::{Border, BorderKind};
use super::text::{Line, LineStyle, Shaped, Spot};
use crate::geom::{Matrix, Rect};
use crate::raster::path::Path;
use std::sync::Arc;

/// A paragraph ready to be placed.
pub struct Para {
    pub style: Arc<str>,
    pub ls: LineStyle,
    pub before: f32,
    pub after: f32,
    pub auto: (bool, bool),
    pub contextual: bool,
    pub keep_next: bool,
    pub keep_lines: bool,
    pub page_break_before: bool,
    pub widow: bool,
    pub borders: [Option<Border>; 5],
    pub shade: Option<[u8; 3]>,
    pub shaped: Shaped,
    /// Broken at `width`.
    pub lines: Vec<Line>,
    pub width: f32,
    pub anchors: Vec<Arc<Anchor>>,
    /// Marks of note references, with the notes' numbers.
    pub notes: Vec<(u32, usize)>,
    /// Marks of places.
    pub spots: Vec<(u32, Spot)>,
    /// A break right after it, and whether it goes on after such a break.
    pub then: Option<Break>,
    pub continued: bool,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Break {
    Page,
    Column,
}

pub enum Block {
    Para(Box<Para>),
    Table(Box<Table>),
    /// The end of this section.
    SectionEnd(usize),
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Rel {
    Page,
    Margin,
    Column,
    Paragraph,
    /// The margins themselves: left or top, right or bottom.
    Before,
    After,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Place {
    Offset(f32),
    /// Share of the free room before it: 0 start, 0.5 centre, 1 end.
    Align(f32),
    /// Share of the area's size.
    Part(f32),
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Wrap {
    None,
    /// Text beside it.
    Square,
    TopBottom,
}

/// A floating object.
pub struct Anchor {
    pub mark: u32,
    pub w: f32,
    pub h: f32,
    pub draws: Arc<Vec<Draw>>,
    pub across: (Rel, Place),
    pub down: (Rel, Place),
    pub wrap: Wrap,
    /// Kept free around it: top, right, bottom, left.
    pub dist: [f32; 4],
    pub behind: bool,
    pub z: i64,
}

/// A table with its cells laid out.
pub struct Table {
    /// Left edge from the column's, unless aligned (0.5 centre, 1 right).
    pub x: f32,
    pub align: Option<f32>,
    pub width: f32,
    pub rows: Vec<Row>,
    /// Number of rows repeated on every page.
    pub headers: usize,
    /// A table placed like a floating object.
    pub float: Option<Arc<Anchor>>,
}

pub struct Row {
    pub h: f32,
    pub cells: Vec<Cell>,
    pub cant_split: bool,
    pub keep_next: bool,
    /// Lines above the row, and below it when nothing follows: from, to.
    pub top: Vec<(f32, f32, Border)>,
    pub bottom: Vec<(f32, f32, Border)>,
    pub sides: Vec<(f32, Border)>,
}

pub struct Cell {
    pub x: f32,
    pub w: f32,
    pub pad: [f32; 4],
    pub shade: Option<[u8; 3]>,
    /// A background of more than one colour.
    pub fill: Option<Fill>,
    /// 0 top, 0.5 centre, 1 bottom.
    pub valign: f32,
    /// What is in it; nothing for a cell that goes on from above.
    pub flow: Flow,
    /// Height of all rows a merged cell covers.
    pub full: Option<f32>,
}

/// Laid-out content of some width.
#[derive(Default)]
pub struct Flow {
    pub parts: Vec<Part>,
    pub h: f32,
    /// Floating objects with the top of their paragraph.
    pub floats: Vec<(Arc<Anchor>, f32)>,
}

/// What cannot be divided: a line of text or a table row.
pub struct Part {
    pub top: f32,
    pub bottom: f32,
    pub draws: Vec<Draw>,
}

impl Flow {
    /// Everything in one list, floating objects included when they were
    /// placed within a box of this size.
    pub fn into_draws(self, w: f32, h: f32) -> Vec<Draw> {
        let area = Area { page: (w, h), margin: [0.0; 4], column: (0.0, w) };
        let (mut behind, mut front) = (Vec::new(), Vec::new());
        for (a, top) in &self.floats {
            let (x, y) = area.place(a, *top);
            if a.behind { &mut behind } else { &mut front }.push(Draw::at(&a.draws, x, y));
        }
        behind.extend(self.parts.into_iter().flat_map(|p| p.draws));
        behind.append(&mut front);
        behind
    }
}

/// What positions of floating objects refer to.
#[derive(Clone, Copy, Debug)]
pub struct Area {
    pub page: (f32, f32),
    /// Top, right, bottom, left.
    pub margin: [f32; 4],
    pub column: (f32, f32),
}

impl Area {
    pub fn place(&self, a: &Anchor, para_top: f32) -> (f32, f32) {
        let [mt, mr, mb, ml] = self.margin;
        let (pw, ph) = self.page;
        let one = |(rel, place): (Rel, Place), size: f32, page: f32, m0: f32, m1: f32, own: (f32, f32)| {
            let (from, to) = match rel {
                Rel::Page => (0.0, page),
                Rel::Margin => (m0, page - m1),
                Rel::Before => (0.0, m0),
                Rel::After => (page - m1, page),
                Rel::Column | Rel::Paragraph => own,
            };
            match place {
                Place::Offset(v) => from + v,
                Place::Align(k) => from + (to - from - size) * k,
                Place::Part(k) => from + (to - from) * k,
            }
        };
        (one(a.across, a.w, pw, ml, mr, self.column), one(a.down, a.h, ph, mt, mb, (para_top, ph - mb)))
    }
}

/// Page layout of a section.
pub struct Section {
    pub size: (f32, f32),
    /// Top, right, bottom, left.
    pub margin: [f32; 4],
    /// The top and the bottom margin with headers and footers allowed for: of
    /// a first page of its own, of even pages and of others.
    pub room: [(f32, f32); 3],
    /// The first page is of its own kind.
    pub title: bool,
    /// Left edges from the left margin, and widths.
    pub cols: Vec<(f32, f32)>,
    pub col_line: bool,
    pub start: SectionStart,
    /// Number of its first page, when counted anew.
    pub first_number: Option<i32>,
    /// 0 top, 0.5 centre, 1 bottom.
    pub valign: f32,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum SectionStart {
    Continuous,
    Page,
    Even,
    Odd,
    Column,
}

/// A page of the body.
pub struct RawPage {
    pub section: usize,
    /// The first page of its section.
    pub first: bool,
    pub number: i32,
    /// Put in so that the next one is on the right side.
    pub blank: bool,
    pub parts: Vec<Draw>,
    pub behind: Vec<(i64, Draw)>,
    pub front: Vec<(i64, Draw)>,
}

/// An area that lines keep clear of.
#[derive(Clone, Copy)]
struct Hole {
    r: Rect,
    /// Nothing beside it.
    full: bool,
}

/// The last paragraph placed, for the spacing and borders of the next.
struct Prev {
    after: f32,
    auto: bool,
    contextual: bool,
    style: Arc<str>,
    borders: [Option<Border>; 5],
    sides: (f32, f32),
}

/// Pages being filled.
struct Pager<'a> {
    sections: &'a [Section],
    section: usize,
    col: usize,
    pages: Vec<RawPage>,
    /// Where the columns of the section start on this page, and the lowest
    /// point they reached.
    col_top: f32,
    reach: f32,
    /// Parts of the section's columns on this page.
    cols: Vec<Vec<Part>>,
}

impl Pager<'_> {
    /// The top and the bottom margin of the page being filled.
    fn room(&self) -> (f32, f32) {
        let s = &self.sections[self.section];
        self.pages.last().map_or(s.room[2], |p| s.room[s.kind(p.first, p.number % 2 == 0)])
    }
}

impl Section {
    /// Which of its headers and footers a page has: 0 for a first page of its
    /// own, 1 for even pages, 2 for others.
    pub fn kind(&self, first: bool, even: bool) -> usize {
        if first && self.title { 0 } else if even { 1 } else { 2 }
    }
}

pub struct Filler<'a> {
    area: Area,
    x0: f32,
    x1: f32,
    y: f32,
    bottom: f32,
    parts: Vec<Part>,
    floats: Vec<(Arc<Anchor>, f32)>,
    holes: Vec<Hole>,
    prev: Option<Prev>,
    /// Nothing is in this column yet; and whether a break that the author
    /// made led here.
    empty: bool,
    hard: bool,
    notes: &'a [Flow],
    /// Notes on this page, from which of their lines to which, and the room
    /// they take.
    page_notes: Vec<(usize, usize, usize)>,
    notes_h: f32,
    /// Notes that go on on the next page, with their first lines there.
    late_notes: Vec<(usize, usize)>,
    pager: Option<Pager<'a>>,
    add_spaces: bool,
    over: bool,
}

/// What the layout of a document has in common.
#[derive(Clone, Copy, Default)]
pub struct Rules<'a> {
    pub notes: &'a [Flow],
    /// Spaces after and before paragraphs add up.
    pub add_spaces: bool,
    /// Text goes over objects, not around them.
    pub over: bool,
}

/// Room for the line above the notes.
const NOTE_GAP: f32 = 9.0;
const AUTO_SPACE: f32 = 14.0;

/// Lays blocks out in a box of a width, however high it gets.
pub fn fill(blocks: &[Block], width: f32, rules: Rules) -> Flow {
    let mut f = Filler::new(width, rules);
    f.blocks(blocks);
    let h = f.y + f.prev.as_ref().map_or(0.0, |p| if p.auto { 0.0 } else { p.after });
    Flow { parts: f.parts, h, floats: f.floats }
}

/// Lays a document's body out on pages.
pub fn paginate(blocks: &[Block], sections: &[Section], rules: Rules) -> Vec<RawPage> {
    let mut f = Filler::new(0.0, rules);
    f.pager = Some(Pager { sections, section: 0, col: 0, pages: Vec::new(), col_top: 0.0, reach: 0.0, cols: Vec::new() });
    f.start_page(true);
    f.blocks(blocks);
    while !f.late_notes.is_empty() {
        f.next_page(false);
    }
    f.end_page();
    f.pager.unwrap().pages
}

impl<'a> Filler<'a> {
    fn new(width: f32, rules: Rules<'a>) -> Filler<'a> {
        Filler {
            area: Area { page: (width, f32::MAX), margin: [0.0; 4], column: (0.0, width) },
            x0: 0.0,
            x1: width,
            y: 0.0,
            bottom: f32::INFINITY,
            parts: Vec::new(),
            floats: Vec::new(),
            holes: Vec::new(),
            prev: None,
            empty: true,
            hard: true,
            notes: rules.notes,
            page_notes: Vec::new(),
            notes_h: 0.0,
            late_notes: Vec::new(),
            pager: None,
            add_spaces: rules.add_spaces,
            over: rules.over,
        }
    }

    fn blocks(&mut self, blocks: &[Block]) {
        for (i, b) in blocks.iter().enumerate() {
            match b {
                Block::Para(p) => self.para(p, &blocks[i + 1..]),
                Block::Table(t) => self.table(t),
                Block::SectionEnd(s) => self.end_section(*s),
            }
        }
    }

    // --- pages -----------------------------------------------------------

    fn start_page(&mut self, first: bool) {
        let p = self.pager.as_mut().unwrap();
        let s = &p.sections[p.section];
        let number = match (first, s.first_number, p.pages.last()) {
            (true, Some(n), _) => n,
            (_, _, Some(l)) => l.number + 1,
            _ => 1,
        };
        p.pages.push(RawPage { section: p.section, first, number, blank: false, parts: Vec::new(), behind: Vec::new(), front: Vec::new() });
        p.col = 0;
        p.col_top = p.room().0;
        p.reach = p.col_top;
        self.holes.clear();
        self.start_column();
        for (n, from) in std::mem::take(&mut self.late_notes) {
            self.note(n, from, self.y + 36.0);
        }
    }

    /// Puts a note on this page, or as many of its lines as there is room for
    /// below `y`; the rest goes to the next.
    fn note(&mut self, n: usize, from: usize, y: f32) {
        let Some(f) = self.notes.get(n) else { return };
        if !self.late_notes.is_empty() {
            return self.late_notes.push((n, from));
        }
        let gap = if self.page_notes.is_empty() { NOTE_GAP } else { 0.0 };
        let top = f.parts.get(from).map_or(0.0, |p| p.top);
        let room = self.bottom - self.notes_h - gap - y + 0.05;
        if f.h - top <= room || self.pager.is_none() {
            self.page_notes.push((n, from, f.parts.len()));
            self.notes_h += gap + f.h - top;
            return;
        }
        let fit = f.parts[from..].iter().take_while(|p| p.bottom - top <= room).count().max(1);
        let to = (from + fit).min(f.parts.len());
        self.page_notes.push((n, from, to));
        self.notes_h += gap + f.parts[..to].last().map_or(0.0, |p| p.bottom) - top;
        if to < f.parts.len() {
            self.late_notes.push((n, to));
        }
    }

    fn start_column(&mut self) {
        let p = self.pager.as_ref().unwrap();
        let s = &p.sections[p.section];
        let (x, w) = s.cols[p.col.min(s.cols.len() - 1)];
        self.x0 = s.margin[3] + x;
        self.x1 = self.x0 + w;
        self.y = p.col_top;
        // Headers as high as the page leave some room all the same.
        let (top, bottom) = p.room();
        self.bottom = (s.size.1 - bottom).max(top + 36.0);
        self.area = Area { page: s.size, margin: [top, s.margin[1], bottom, s.margin[3]], column: (self.x0, self.x1) };
        self.empty = true;
        self.prev = None;
    }

    fn end_column(&mut self) {
        let p = self.pager.as_mut().unwrap();
        p.reach = p.reach.max(self.parts.iter().map(|q| q.bottom).fold(self.y, f32::max));
        p.cols.push(std::mem::take(&mut self.parts));
    }

    /// Puts the section's columns on the page.
    fn flush_columns(&mut self, balance: bool) {
        let p = self.pager.as_mut().unwrap();
        let s = &p.sections[p.section];
        let mut cols = std::mem::take(&mut p.cols);
        if balance && s.cols.len() > 1 {
            let (c, reach) = balanced(cols, s.cols.len(), p.col_top, &s.cols);
            (cols, p.reach) = (c, reach);
        }
        let page = p.pages.last_mut().unwrap();
        if s.col_line && s.cols.len() > 1 {
            for w in s.cols.windows(2).take(cols.len().saturating_sub(1)) {
                let x = s.margin[3] + (w[0].0 + w[0].1 + w[1].0) / 2.0;
                page.parts.push(Draw::Rect { r: Rect::new(x, p.col_top, x + 0.5, p.reach), color: [0; 3], alpha: 1.0 });
            }
        }
        page.parts.extend(cols.into_iter().flatten().flat_map(|q| q.draws));
    }

    fn end_page(&mut self) {
        self.end_column();
        self.flush_columns(false);
        let notes = std::mem::take(&mut self.page_notes);
        let p = self.pager.as_mut().unwrap();
        let s = &p.sections[p.section];
        let bottom = s.size.1 - p.room().1;
        let page = p.pages.last_mut().unwrap();
        let room = bottom - p.reach - self.notes_h;
        if s.valign > 0.0 && room > 0.0 {
            let parts = std::mem::take(&mut page.parts);
            page.parts.push(Draw::group(Matrix::translate(0.0, room * s.valign), parts));
        }
        for (a, top) in std::mem::take(&mut self.floats) {
            let (x, y) = self.area.place(&a, top);
            if a.behind { &mut page.behind } else { &mut page.front }.push((a.z, Draw::at(&a.draws, x, y)));
        }
        if !notes.is_empty() {
            let x = s.margin[3];
            let mut y = bottom - self.notes_h + NOTE_GAP;
            // A longer line above what goes on from the page before.
            let w = if notes[0].1 > 0 { s.size.0 - x - s.margin[1] } else { 144.0 };
            page.parts.push(Draw::Rect { r: Rect::new(x, y - 4.0, x + w, y - 3.5), color: [0; 3], alpha: 1.0 });
            for (n, from, to) in notes {
                let f = &self.notes[n];
                let top = if from > 0 { f.parts[from].top } else { 0.0 };
                page.parts.push(Draw::group(Matrix::translate(x, y - top), f.parts[from..to].iter().flat_map(|q| q.draws.iter().cloned()).collect()));
                y += if to == f.parts.len() { f.h } else { f.parts[to - 1].bottom } - top;
            }
        }
        self.notes_h = 0.0;
        page.behind.sort_by_key(|d| d.0);
        page.front.sort_by_key(|d| d.0);
    }

    /// Goes on in the next column or page; false where there is none.
    fn next_column(&mut self, hard: bool) -> bool {
        let Some(p) = &self.pager else { return false };
        let last = p.col + 1 >= p.sections[p.section].cols.len();
        if last {
            self.next_page(hard);
        } else {
            self.end_column();
            self.pager.as_mut().unwrap().col += 1;
            self.start_column();
        }
        self.hard = hard;
        true
    }

    fn next_page(&mut self, hard: bool) {
        self.end_page();
        self.start_page(false);
        self.hard = hard;
    }

    fn end_section(&mut self, ended: usize) {
        let Some(p) = &self.pager else { return };
        let next = ended + 1;
        if next >= p.sections.len() {
            return;
        }
        let s = &p.sections[next];
        let same = s.size == p.sections[ended].size;
        if s.start == SectionStart::Continuous && same {
            self.end_column();
            self.flush_columns(true);
            let after = self.prev.take().map_or(0.0, |p| if p.auto { 0.0 } else { p.after });
            let p = self.pager.as_mut().unwrap();
            p.section = next;
            p.col = 0;
            p.col_top = p.reach + after;
            p.reach = p.col_top;
            let fresh = self.empty && p.pages.last().is_some_and(|g| g.parts.is_empty());
            if fresh {
                p.pages.last_mut().unwrap().section = next;
            }
            self.start_column();
            self.empty = fresh;
            return;
        }
        self.end_page();
        let p = self.pager.as_mut().unwrap();
        let start = p.sections[next].start;
        let number = p.sections[next].first_number.unwrap_or(p.pages.last().unwrap().number + 1);
        p.section = next;
        if matches!((start, number % 2), (SectionStart::Even, 1) | (SectionStart::Odd, 0)) && p.sections[next].first_number.is_none() {
            // A blank page in between.
            p.pages.push(RawPage { section: ended, first: false, number, blank: true, parts: Vec::new(), behind: Vec::new(), front: Vec::new() });
        }
        self.start_page(true);
        self.hard = true;
    }

    // --- paragraphs ------------------------------------------------------

    /// Space between the last paragraph and `p`.
    fn gap(&self, p: &Para) -> f32 {
        let before = if p.auto.0 { AUTO_SPACE } else { p.before };
        if p.continued {
            return 0.0;
        }
        match &self.prev {
            None if self.empty && !self.hard && self.pager.is_some() => 0.0,
            // Web spacing is not used at the start of a box.
            None => if p.auto.0 && self.empty { 0.0 } else { before },
            Some(v) => {
                let same = v.style == p.style;
                let a = if v.contextual && same { 0.0 } else { v.after };
                let b = if p.contextual && same { 0.0 } else { before };
                // The larger of the two counts, as in web pages; only old
                // documents add them up.
                if self.add_spaces && !v.auto && !p.auto.0 { a + b } else { a.max(b) }
            }
        }
    }

    /// The left and right edges of a line `h` high at `y`, and how far down it
    /// has to go. `own` is what the paragraph takes of the column: an object
    /// with nothing beside it that is all in its indent is not in the way.
    fn edges(&self, y: f32, h: f32, own: (f32, f32)) -> (f32, f32, f32) {
        let (mut x0, mut x1) = (self.x0, self.x1);
        let mut down = 0.0;
        for _ in 0..self.holes.len() * 2 {
            let top = y + down;
            (x0, x1) = (self.x0, self.x1);
            let mut blocked: Option<f32> = None;
            for o in &self.holes {
                let r = &o.r;
                let (from, to) = if o.full { own } else { (x0, x1) };
                if r.y1 <= top + 0.01 || r.y0 >= top + h - 0.01 || r.x1 <= from || r.x0 >= to {
                    continue;
                }
                // The wider side of it.
                if !o.full && r.x0 - x0 >= x1 - r.x1 {
                    x1 = r.x0;
                } else if !o.full {
                    x0 = r.x1;
                }
                if o.full || x1 - x0 < 36.0 {
                    blocked = Some(blocked.map_or(r.y1, |b| b.min(r.y1)));
                }
            }
            match blocked {
                Some(b) => down = b - y,
                None => break,
            }
        }
        (x0, x1, down)
    }

    /// The height of the notes of a line, and the least of it that has to be
    /// on the page of the line: all but the last note, and the start of that.
    fn note_height(&self, p: &Para, l: &Line) -> (f32, f32) {
        let (mut h, mut least) = (0.0, 0.0);
        for (_, n) in p.notes.iter().filter(|(m, _)| l.marks.contains(m)) {
            if let Some(f) = self.notes.get(*n) {
                let gap = if self.page_notes.is_empty() && h == 0.0 { NOTE_GAP } else { 0.0 };
                least = h + gap + if self.late_notes.is_empty() { f.parts.first().map_or(f.h, |p| p.bottom) } else { f.h };
                h += f.h + gap;
            }
        }
        (h, least)
    }

    /// Least height that has to be below a paragraph kept with the next.
    fn follow_height(&self, rest: &[Block]) -> f32 {
        let mut h = 0.0;
        for b in rest.iter().take(24) {
            match b {
                Block::Para(p) => {
                    h += p.before;
                    if p.keep_next {
                        h += p.lines.iter().map(|l| l.height).sum::<f32>() + p.after;
                        continue;
                    }
                    let l = &p.lines[..least(p).min(p.lines.len())];
                    return h + l.iter().map(|l| l.height).sum::<f32>() - l.last().map_or(0.0, |l| l.spare);
                }
                Block::Table(t) => return h + t.rows.first().map_or(0.0, |r| if r.cant_split { r.h } else { r.h.min(30.0) }),
                Block::SectionEnd(_) => return h,
            }
        }
        h
    }

    fn para(&mut self, p: &Para, rest: &[Block]) {
        crate::util::stop::check();
        if p.page_break_before && !p.continued && self.pager.is_some() && !(self.empty && self.pager.as_ref().unwrap().col == 0) {
            self.next_page(true);
        }
        if p.lines.is_empty() && p.then == Some(Break::Page) && self.pager.is_some() {
            return self.next_page(true);
        }
        // Borders of paragraphs alike in a row are drawn around all of them.
        let sides = (p.ls.left + p.ls.first.min(0.0), p.ls.right);
        let joined = self.prev.as_ref().is_some_and(|v| v.borders == p.borders && v.sides == sides && p.borders.iter().any(|b| b.is_some()));
        let top_edge = if joined { p.borders[4] } else { p.borders[0] };
        let edge = |b: Option<Border>| b.map_or(0.0, |b| b.space + b.width);
        let goes_on = matches!(rest.first(), Some(Block::Para(n)) if n.borders == p.borders && (n.ls.left + n.ls.first.min(0.0), n.ls.right) == sides);
        let end_edge = if goes_on { None } else { p.borders[2] };

        let mut gap = self.gap(p);
        let n = p.lines.len();
        let height = |l: &[Line]| l.iter().map(|l| l.height).sum::<f32>() - l.last().map_or(0.0, |l| l.spare);
        if self.bottom.is_finite() && !self.empty {
            let all = height(&p.lines);
            let mut need = if p.keep_lines { all } else { height(&p.lines[..least(p).min(n)]) };
            if p.keep_next && p.then.is_none() {
                let with_next = all + p.after + self.follow_height(rest);
                // Unless they fill a page between them.
                if with_next < (self.bottom - self.area.margin[0]) * 0.8 {
                    need = with_next;
                }
            }
            let notes: f32 = p.lines.first().map_or(0.0, |l| self.note_height(p, l).1);
            if self.y + gap + edge(top_edge) + need + notes > self.bottom - self.notes_h + 0.05 {
                self.next_column(false);
                gap = self.gap(p);
            }
        }
        // An object that would push its own text to the next page goes there
        // with it.
        let (left, right) = (self.x0 + sides.0, self.x1 - sides.1);
        let line = p.lines.first().map_or(0.0, |l| l.height - l.spare);
        let own = |a: &Anchor, top: f32| {
            let (x, y) = self.area.place(a, top);
            a.wrap == Wrap::TopBottom && a.down.0 == Rel::Paragraph && x < right && x + a.w > left && y + a.h + line > self.bottom - self.notes_h + 0.05
        };
        if self.bottom.is_finite() && !self.empty && p.anchors.iter().any(|a| own(a, self.y + gap)) {
            self.next_column(false);
            gap = self.gap(p);
        }
        self.y += gap;
        let mut para_top = self.y;
        // Objects that text wraps around take their place first.
        for a in p.anchors.iter().filter(|a| a.wrap != Wrap::None) {
            let (x, y) = self.area.place(a, para_top);
            let [t, r, b, l] = a.dist;
            if !self.over {
                self.holes.push(Hole { r: Rect::new(x - l, y - t, x + a.w + r, y + a.h + b), full: a.wrap == Wrap::TopBottom });
            }
            self.floats.push((a.clone(), para_top));
        }
        self.y += edge(top_edge);
        let mut from = 0;
        let mut first = true;
        // The next of the lines made beforehand, while those are in step.
        let mut made = Some(0);
        loop {
            // The lines made beforehand serve unless something is in the way.
            let own: Vec<Line>;
            let clear = self.holes.iter().all(|h| h.r.y1 <= self.y);
            let width = self.x1 - self.x0;
            let ready = clear && made.is_some() && (width - p.width).abs() < 0.01;
            let lines: &[Line] = if ready {
                &p.lines[made.unwrap_or(0).min(p.lines.len())..]
            } else {
                let top = self.y;
                let span = (self.x0 + sides.0, self.x1 - sides.1);
                own = p.shaped.lines_from(&p.ls, from, &mut |y, h| self.edges(top + y, h, span));
                &own
            };
            let dx = if ready { self.x0 } else { 0.0 };
            let n = lines.len();
            let mut k = 0;
            let mut y = self.y;
            let mut notes = 0.0;
            for l in lines {
                let (all, more) = self.note_height(p, l);
                let last = if k + 1 == n { edge(end_edge) } else { 0.0 };
                if y + l.height - l.spare + last > self.bottom - self.notes_h - notes - more + 0.05 {
                    break;
                }
                notes += all;
                y += l.height;
                k += 1;
            }
            if k < n && p.widow && n > 1 {
                if n - k == 1 {
                    k = k.saturating_sub(1);
                }
                if k == 1 && first {
                    k = 0;
                }
            }
            if k < n && p.keep_lines && first && !self.empty {
                k = 0;
            }
            if k == 0 && (self.empty || self.pager.is_none()) {
                // Not even one line fits an empty page: it goes over its edge.
                k = 1;
            }
            for (i, l) in lines[..k].iter().enumerate() {
                let at = (first && i == 0, i + 1 == n);
                self.line(p, l, dx, sides, (at.0.then_some(top_edge).flatten(), at.1.then_some(end_edge).flatten()), para_top);
            }
            if k > 0 {
                first = false;
                from = lines[k - 1].end;
                made = if ready { made.map(|m| m + k) } else { p.lines.iter().position(|l| l.end == from).map(|i| i + 1) };
            }
            if k == n {
                break;
            }
            if !self.next_column(false) {
                break;
            }
            para_top = self.y;
        }
        self.y += edge(end_edge);
        if n > 0 {
            self.empty = false;
        }
        self.prev = Some(Prev { after: if p.auto.1 { AUTO_SPACE } else if p.then.is_some() { 0.0 } else { p.after }, auto: p.auto.1, contextual: p.contextual, style: p.style.clone(), borders: p.borders, sides });
        match p.then {
            Some(Break::Page) if self.pager.is_some() => self.next_page(true),
            Some(Break::Column) => {
                self.next_column(true);
            }
            _ => {}
        }
    }

    /// Places one line with its share of the paragraph's shading and borders.
    fn line(&mut self, p: &Para, l: &Line, dx: f32, (left, right): (f32, f32), (top, bottom): (Option<Border>, Option<Border>), para_top: f32) {
        let y0 = self.y;
        let y1 = y0 + l.height;
        let mut draws = Vec::with_capacity(l.frags.len() + 2);
        let space = |b: Option<Border>| b.map_or(0.0, |b| b.space);
        if p.shade.is_some() || p.borders.iter().any(|b| b.is_some()) {
            let r = Rect::new(
                dx + l.x0 + left - space(p.borders[3]),
                y0 - space(top),
                dx + l.x1 - right + space(p.borders[1]),
                y1 + space(bottom),
            );
            if let Some(c) = p.shade {
                draws.push(Draw::Rect { r, color: c, alpha: 1.0 });
            }
            let (x0, x1) = (r.x0 - p.borders[3].map_or(0.0, |b| b.width / 2.0), r.x1 + p.borders[1].map_or(0.0, |b| b.width / 2.0));
            if let Some(b) = top {
                draw_border(&mut draws, &b, x0, r.y0 - b.width / 2.0, x1, r.y0 - b.width / 2.0);
            }
            if let Some(b) = bottom {
                draw_border(&mut draws, &b, x0, r.y1 + b.width / 2.0, x1, r.y1 + b.width / 2.0);
            }
            if let Some(b) = p.borders[3] {
                draw_border(&mut draws, &b, x0, r.y0, x0, r.y1);
            }
            if let Some(b) = p.borders[1] {
                draw_border(&mut draws, &b, x1, r.y0, x1, r.y1);
            }
        }
        for (_, s) in p.spots.iter().filter(|(k, _)| l.marks.contains(k)) {
            draws.push(Draw::Spot { y: y0, spot: s.clone() });
        }
        draw_line(&mut draws, l.clone(), dx, y0);
        self.parts.push(Part { top: y0, bottom: y1, draws });
        for m in &l.marks {
            for (_, n) in p.notes.iter().filter(|(k, _)| k == m) {
                self.note(*n, 0, y1);
            }
            for a in p.anchors.iter().filter(|a| a.mark == *m && a.wrap == Wrap::None) {
                self.floats.push((a.clone(), para_top));
            }
        }
        self.y = y1;
        self.empty = false;
    }

    // --- tables ----------------------------------------------------------

    fn table(&mut self, t: &Table) {
        crate::util::stop::check();
        if let Some(a) = &t.float {
            let top = self.y;
            let (x, y) = self.area.place(a, top);
            let [dt, dr, db, dl] = a.dist;
            if !self.over {
                self.holes.push(Hole { r: Rect::new(x - dl, y - dt, x + a.w + dr, y + a.h + db), full: false });
            }
            self.floats.push((a.clone(), top));
            return;
        }
        let after = self.prev.take().map_or(0.0, |p| if p.auto { AUTO_SPACE } else { p.after });
        if !self.empty {
            self.y += after;
        }
        let x = match t.align {
            Some(k) => self.x0 + (self.x1 - self.x0 - t.width) * k,
            None => self.x0 + t.x,
        };
        // What is left of cells that go over several rows and a page's end.
        let mut carry: Vec<(f32, Vec<Part>)> = Vec::new();
        let n = t.rows.len();
        let mut first = true;
        for (i, row) in t.rows.iter().enumerate() {
            let together = row.h + if row.keep_next && i + 1 < n || i + 1 == t.headers && i + 1 < n { t.rows[i + 1].h.min(200.0) } else { 0.0 };
            let room = self.bottom - self.notes_h - self.y;
            let next = t.rows.get(i + 1);
            if row.h > room + 0.05 && !self.empty || together > room + 0.05 && first && !self.empty && together < self.bottom - self.area.margin[0] {
                // Part of the row may still go here.
                let split = !row.cant_split && row.h > room && i >= t.headers && room > 24.0 && self.split_row(t, i, x, room, first);
                if split {
                    first = false;
                    continue;
                }
                if !first {
                    self.close_table(t, i, x);
                }
                if self.next_column(false) {
                    self.repeat_headers(t, i, x);
                    self.take_carry(&mut carry);
                }
                first = true;
            }
            let room = self.bottom - self.notes_h - self.y;
            if row.h > room + 0.05 && self.pager.is_some() && !row.cant_split && self.split_row(t, i, x, room, first) {
                first = false;
                continue;
            }
            let y = self.y;
            let mut draws = Vec::new();
            self.draw_row(row, x, y, row.h, &mut draws, &mut |c, cell| {
                let full = cell.full.unwrap_or(row.h);
                let inner = full - cell.pad[0] - cell.pad[2];
                let dy = y + cell.pad[0] + (inner - cell.flow.h).max(0.0) * cell.valign;
                let dx = x + cell.x + cell.pad[3];
                let mut over = Vec::new();
                for p in &cell.flow.parts {
                    if cell.full.is_some() && dy + p.bottom > self.bottom && self.pager.is_some() {
                        over.push(Part { top: p.top, bottom: p.bottom, draws: p.draws.clone() });
                    } else {
                        c.extend(p.draws.iter().cloned());
                    }
                }
                if !over.is_empty() {
                    carry.push((dx, over));
                }
                (dx, dy)
            });
            for (a, cell, dx, dy) in cell_floats(row, x, y) {
                // Objects in cells are placed within them.
                let area = Area { page: (cell.w, cell.full.unwrap_or(row.h)), margin: [0.0; 4], column: (0.0, cell.w - cell.pad[1] - cell.pad[3]) };
                let (ax, ay) = area.place(&a.0, a.1);
                draws.push(Draw::at(&a.0.draws, dx + ax, dy + ay));
            }
            borders(&mut draws, &row.top, &row.sides, x, y, y + row.h);
            if next.is_none() {
                borders(&mut draws, &row.bottom, &[], x, y + row.h, 0.0);
            }
            self.parts.push(Part { top: y, bottom: y + row.h, draws });
            self.y += row.h;
            self.empty = false;
            first = false;
        }
        while !carry.is_empty() && self.next_column(false) {
            self.take_carry(&mut carry);
        }
    }

    /// Content left over from merged cells, at the top of the next page.
    fn take_carry(&mut self, carry: &mut Vec<(f32, Vec<Part>)>) {
        let mut rest = Vec::new();
        for (x, parts) in carry.drain(..) {
            let top = parts[0].top;
            let dy = self.y - top;
            let mut left = Vec::new();
            for p in parts {
                if dy + p.bottom > self.bottom && p.top > top {
                    left.push(p);
                } else {
                    self.parts.push(Part { top: dy + p.top, bottom: dy + p.bottom, draws: vec![Draw::group(Matrix::translate(x, dy), p.draws)] });
                }
            }
            if !left.is_empty() {
                rest.push((x, left));
            }
        }
        *carry = rest;
    }

    fn repeat_headers(&mut self, t: &Table, at: usize, x: f32) {
        if at < t.headers {
            return;
        }
        for row in &t.rows[..t.headers] {
            if self.y + row.h > self.bottom {
                return;
            }
            let y = self.y;
            let mut draws = Vec::new();
            self.draw_row(row, x, y, row.h, &mut draws, &mut |c, cell| {
                c.extend(cell.flow.parts.iter().flat_map(|p| p.draws.iter().cloned()));
                let inner = cell.full.unwrap_or(row.h) - cell.pad[0] - cell.pad[2];
                (x + cell.x + cell.pad[3], y + cell.pad[0] + (inner - cell.flow.h).max(0.0) * cell.valign)
            });
            borders(&mut draws, &row.top, &row.sides, x, y, y + row.h);
            self.parts.push(Part { top: y, bottom: y + row.h, draws });
            self.y += row.h;
        }
    }

    /// The line below the last row on a page.
    fn close_table(&mut self, t: &Table, next: usize, x: f32) {
        let Some(row) = next.checked_sub(1).map(|i| &t.rows[i]) else { return };
        let mut draws = Vec::new();
        borders(&mut draws, &row.bottom, &[], x, self.y, 0.0);
        self.parts.push(Part { top: self.y, bottom: self.y, draws });
    }

    /// Backgrounds and contents of a row; `content` gives a cell's drawings
    /// and where they go.
    fn draw_row(&self, row: &Row, x: f32, y: f32, h: f32, out: &mut Vec<Draw>, content: &mut dyn FnMut(&mut Vec<Draw>, &Cell) -> (f32, f32)) {
        for c in &row.cells {
            if let Some(s) = c.shade {
                out.push(Draw::Rect { r: Rect::new(x + c.x, y, x + c.x + c.w, y + h), color: s, alpha: 1.0 });
            }
            if let Some(f) = &c.fill {
                let mut p = Path::new();
                p.rect(0.0, 0.0, c.w, c.full.unwrap_or(h).max(h));
                out.push(Draw::group(Matrix::translate(x + c.x, y), vec![Draw::Path { path: Arc::new(p), even_odd: false, fill: Some(f.clone()), pen: None, m: Matrix::IDENTITY }]));
            }
        }
        for c in &row.cells {
            let mut d = Vec::new();
            let (dx, dy) = content(&mut d, c);
            if !d.is_empty() {
                out.push(Draw::group(Matrix::translate(dx, dy), d));
            }
        }
    }

    /// Divides a row over pages, starting with `room` on this one. False
    /// when nothing of it fits here.
    fn split_row(&mut self, t: &Table, i: usize, x: f32, room: f32, top: bool) -> bool {
        let row = &t.rows[i];
        let mut at: Vec<usize> = vec![0; row.cells.len()];
        let mut room = room;
        let mut started = false;
        let _ = top;
        loop {
            // How much of every cell fits.
            let mut ends = at.clone();
            let mut used = 0f32;
            let mut done = true;
            for (c, (cell, end)) in row.cells.iter().zip(ends.iter_mut()).enumerate() {
                let parts = &cell.flow.parts;
                let Some(first) = parts.get(at[c]) else { continue };
                let pads = cell.pad[0] + cell.pad[2];
                while *end < parts.len() && parts[*end].bottom - first.top + pads <= room + 0.05 {
                    *end += 1;
                }
                if *end == at[c] && started && self.empty {
                    // Higher than a page: it goes over the edge.
                    *end += 1;
                }
                if *end > at[c] {
                    used = used.max(parts[*end - 1].bottom - first.top + pads);
                }
                done &= *end == parts.len();
            }
            // Every cell with something left has to get some of it in.
            let stuck = row.cells.iter().enumerate().any(|(c, cell)| at[c] < cell.flow.parts.len() && ends[c] == at[c]);
            if !started && (stuck || ends == at) {
                return false;
            }
            started = true;
            let h = if done { used } else { room };
            let h = h.min(if self.bottom.is_finite() { room.max(used) } else { used });
            let y = self.y;
            let mut draws = Vec::new();
            let mut k = 0;
            self.draw_row(row, x, y, h, &mut draws, &mut |d, cell| {
                let parts = &cell.flow.parts[at[k]..ends[k]];
                let top = parts.first().map_or(0.0, |p| p.top);
                k += 1;
                d.extend(parts.iter().flat_map(|p| p.draws.iter().cloned()));
                (x + cell.x + cell.pad[3], y + cell.pad[0] - top)
            });
            borders(&mut draws, &row.top, &row.sides, x, y, y + h);
            if !done || i + 1 == t.rows.len() {
                borders(&mut draws, &row.bottom, &[], x, y + h, 0.0);
            }
            self.parts.push(Part { top: y, bottom: y + h, draws });
            self.y += h;
            self.empty = false;
            at = ends;
            if done || !self.next_column(false) {
                return true;
            }
            self.repeat_headers(t, i, x);
            room = self.bottom - self.notes_h - self.y;
        }
    }
}

/// Lines of a paragraph that have to stay together at its start.
fn least(p: &Para) -> usize {
    match p.lines.len() {
        n if p.keep_lines => n,
        _ if !p.widow => 1,
        3 => 3,
        _ => 2,
    }
}

type FloatIn<'r> = (&'r (Arc<Anchor>, f32), &'r Cell, f32, f32);

fn cell_floats(row: &Row, x: f32, y: f32) -> impl Iterator<Item = FloatIn<'_>> {
    row.cells.iter().flat_map(move |c| {
        let full = c.full.unwrap_or(row.h) - c.pad[0] - c.pad[2];
        let dy = y + c.pad[0] + (full - c.flow.h).max(0.0) * c.valign;
        c.flow.floats.iter().map(move |f| (f, c, x + c.x + c.pad[3], dy))
    })
}

fn borders(out: &mut Vec<Draw>, across: &[(f32, f32, Border)], sides: &[(f32, Border)], x: f32, y: f32, y1: f32) {
    for (a, b, l) in across {
        let half = l.width / 2.0;
        draw_border(out, l, x + a - half, y, x + b + half, y);
    }
    for (a, l) in sides {
        draw_border(out, l, x + a, y, x + a, y1);
    }
}

/// A straight border line, upright or level, centred on its position.
pub fn draw_border(out: &mut Vec<Draw>, b: &Border, x0: f32, y0: f32, x1: f32, y1: f32) {
    let level = y0 == y1;
    let mut bar = |off: f32, w: f32| {
        let r = if level { Rect::new(x0, y0 + off - w / 2.0, x1, y0 + off + w / 2.0) } else { Rect::new(x0 + off - w / 2.0, y0, x0 + off + w / 2.0, y1) };
        out.push(Draw::Rect { r, color: b.color, alpha: 1.0 });
    };
    match b.kind {
        BorderKind::Single => bar(0.0, b.width),
        BorderKind::Double => {
            bar(-b.width, b.width);
            bar(b.width, b.width);
        }
        BorderKind::Dotted | BorderKind::Dashed => {
            let mut p = Path::new();
            p.move_to(x0, y0);
            p.line_to(x1, y1);
            let mut pen = Pen::new(b.color, b.width);
            pen.dash = if b.kind == BorderKind::Dotted { vec![1.0, 1.0] } else { vec![4.0, 3.0] };
            out.push(Draw::Path { path: Arc::new(p), even_odd: false, fill: None, pen: Some(pen), m: Matrix::IDENTITY });
        }
    }
}

/// Divides what is in columns evenly among them.
fn balanced(cols: Vec<Vec<Part>>, n: usize, top: f32, at: &[(f32, f32)]) -> (Vec<Vec<Part>>, f32) {
    // Parts in order, with the space before each within its column.
    let mut all: Vec<(usize, f32, Part)> = Vec::new();
    for (c, parts) in cols.into_iter().enumerate() {
        let mut y = top;
        for p in parts {
            let gap = (p.top - y).max(0.0);
            y = p.bottom;
            all.push((c, gap, p));
        }
    }
    let height = |p: &Part| p.bottom - p.top;
    let total: f32 = all.iter().map(|(_, g, p)| g + height(p)).sum();
    // The least height for which the columns suffice.
    let fits = |max: f32| {
        let (mut c, mut h) = (1, 0f32);
        for (_, g, p) in &all {
            if h > 0.0 && h + g + height(p) > max {
                c += 1;
                h = 0.0;
            }
            h += if h > 0.0 { *g } else { 0.0 } + height(p);
        }
        c <= n
    };
    let (mut lo, mut hi) = (total / n as f32, total + 1.0);
    for _ in 0..20 {
        let mid = (lo + hi) / 2.0;
        if fits(mid) { hi = mid } else { lo = mid }
    }
    let mut out: Vec<Vec<Part>> = vec![Vec::new()];
    let (mut h, mut reach) = (0f32, top);
    for (c, g, p) in all {
        if h > 0.0 && h + g + height(&p) > hi {
            out.push(Vec::new());
            h = 0.0;
        }
        let y = top + h + if h > 0.0 { g } else { 0.0 };
        let k = out.len() - 1;
        let dx = at[k.min(at.len() - 1)].0 - at[c.min(at.len() - 1)].0;
        let ph = height(&p);
        let draws = vec![Draw::group(Matrix::translate(dx, y - p.top), p.draws)];
        out[k].push(Part { top: y, bottom: y + ph, draws });
        h = y + ph - top;
        reach = reach.max(y + ph);
    }
    (out, reach)
}
