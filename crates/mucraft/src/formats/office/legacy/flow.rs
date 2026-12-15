//! Builds a Word document from the text of word processors whose files are
//! a stream of characters and codes: "bold from here", "tab", "margins from
//! here on".

use super::super::package::Package;
use super::super::word::{Cell, Chars, Line, LineHeight, Para, Row, Section, TabStop, Table, Word};

/// What text and paragraphs look like at a place of the stream.
#[derive(Clone)]
pub struct Look {
    pub chars: Chars,
    /// Size without the changes by relative attributes.
    pub size: f32,
    /// The font itself is bold or italic.
    pub heavy: bool,
    pub slant: bool,
    pub align: &'static str,
    /// Margins from the left edge of the paper.
    pub left: f32,
    pub right: f32,
    /// What paragraphs add to them, and to their first line.
    pub add_left: f32,
    pub add_right: f32,
    pub first: f32,
    pub line: LineHeight,
    pub after: f32,
    /// Where tab stops are, from the left edge of the paper.
    pub tabs: Vec<TabStop>,
    /// The margin that indents are measured from.
    origin: f32,
    /// The margins of the column or the cell.
    area: (f32, f32),
}

/// The paragraph that is being made.
#[derive(Clone, Default)]
struct Open {
    /// Where its first line and its others start, when an indent said so.
    start: Option<f32>,
    hang: Option<f32>,
    right: f32,
    stops: Vec<TabStop>,
    /// Tabs without a known place.
    loose: usize,
    /// It is centred or set to the right as a whole.
    whole: &'static str,
    page_break: bool,
}

struct Grid {
    table: Table,
    /// Left edge of each column.
    edges: Vec<f32>,
    row: Row,
    /// Columns that the row has so far.
    at: usize,
    cell: Option<Cell>,
    outside: (Look, Open),
}

pub struct Flow {
    pub w: Word,
    pub look: Look,
    open: Open,
    stack: Vec<(Look, Open, usize)>,
    grids: Vec<Grid>,
    /// The section that text goes to, and the one that starts next.
    sect: Section,
    next: Option<Section>,
    /// There is text on a page.
    started: bool,
    break_page: bool,
    break_column: bool,
    pub keep: bool,
    /// Boxes as wide as the text, which follow the open paragraph: their
    /// left edge, size and drawing.
    blocks: Vec<(f32, f32, f32, String)>,
}

/// A line that surrounds cells.
pub fn border(width: f32) -> Line {
    Line::single(width, [0; 3])
}

impl Flow {
    pub fn new(sect: Section) -> Flow {
        let (left, right) = (sect.margin[3], sect.width - sect.margin[1]);
        Flow {
            w: Word::new(),
            look: Look {
                chars: Chars { font: "Times New Roman".into(), size: 12.0, ..Chars::default() },
                size: 12.0,
                heavy: false,
                slant: false,
                align: "left",
                left,
                right,
                add_left: 0.0,
                add_right: 0.0,
                first: 0.0,
                line: LineHeight::Times(1.0),
                after: 0.0,
                tabs: Vec::new(),
                origin: left,
                area: (left, right),
            },
            open: Open::default(),
            stack: Vec::new(),
            grids: Vec::new(),
            sect,
            next: None,
            started: false,
            break_page: false,
            break_column: false,
            keep: false,
            blocks: Vec::new(),
        }
    }

    /// Whether this is the text of the document itself.
    fn main(&self) -> bool {
        self.stack.is_empty() && self.grids.is_empty()
    }

    /// Changes the pages from here on.
    pub fn pages(&mut self, f: impl FnOnce(&mut Section)) {
        if !self.main() {
            return;
        }
        if !self.started && !self.w.in_para() {
            f(&mut self.sect);
            return;
        }
        let mut s = self.next.take().unwrap_or_else(|| {
            // What was said of its first page only does not go on.
            let mut s = Section { title: false, first_number: None, ..self.sect.clone() };
            (s.headers[0], s.footers[0]) = (None, None);
            s
        });
        f(&mut s);
        if s != self.sect {
            self.next = Some(s);
        }
    }

    /// Whether the next text starts a page.
    pub fn at_top(&self) -> bool {
        self.main() && !self.w.in_para() && (!self.started || self.break_page)
    }

    /// Text goes to columns from here on: their widths and the space after
    /// each; none for the whole width.
    pub fn columns(&mut self, c: Vec<(f32, f32)>) {
        if !self.main() {
            return;
        }
        let (l, s) = (&self.look, self.section());
        let full = (l.origin, s.width - s.margin[1]);
        self.look.area = (full.0, c.first().map_or(full.1, |c| full.0 + c.0));
        (self.look.left, self.look.right) = self.look.area;
        if self.w.in_para() {
            self.enter();
        }
        self.pages(|s| s.columns = c);
    }

    pub fn section(&self) -> &Section {
        self.next.as_ref().unwrap_or(&self.sect)
    }

    /// The margins from here on, from the edges of the paper. At the start
    /// they are those of the pages.
    pub fn margins(&mut self, left: Option<f32>, right: Option<f32>) {
        let width = self.section().width;
        if let Some(l) = left {
            self.look.left = l.clamp(0.0, width - 20.0);
        }
        if let Some(r) = right {
            self.look.right = (width - r).clamp(20.0, width);
        }
        if self.look.right < self.look.left + 20.0 {
            self.look.right = self.look.left + 20.0;
        }
        if self.main() && !self.started && !self.w.in_para() {
            self.sect.margin[3] = self.look.left;
            self.sect.margin[1] = width - self.look.right;
            self.look.origin = self.look.left;
            self.look.area = (self.look.left, self.look.right);
        }
    }

    /// Starts what the codes before asked for.
    pub fn begin(&mut self) {
        if !self.main() || self.w.in_para() {
            return;
        }
        if let Some(mut s) = self.next.take() {
            if self.started {
                s.start = if self.break_page {
                    "nextPage"
                } else if self.break_column {
                    "nextColumn"
                } else {
                    "continuous"
                };
                (self.break_page, self.break_column) = (false, false);
                let old = std::mem::replace(&mut self.sect, s);
                self.w.section(&old);
            } else {
                self.sect = s;
            }
        }
        if std::mem::take(&mut self.break_page) {
            self.open.page_break = true;
        }
        if std::mem::take(&mut self.break_column) {
            self.w.break_to("column");
        }
    }

    pub fn text(&mut self, t: &str) {
        if !t.is_empty() {
            self.begin();
            self.w.text(&self.look.chars, t);
        }
    }

    pub fn push(&mut self, c: char) {
        self.text(c.encode_utf8(&mut [0; 4]));
    }

    pub fn field(&mut self, code: &str, shown: &str) {
        self.begin();
        self.w.field(&self.look.chars, code, shown);
    }

    /// A note with the given paragraphs.
    pub fn note(&mut self, content: &str, end: bool) {
        self.begin();
        self.w.note(&self.look.chars, content, end);
    }

    /// Within a note: its number.
    pub fn note_mark(&mut self, end: bool) {
        self.w.note_mark(&self.look.chars, end);
    }

    /// The line got another place with a given alignment, so it is no
    /// longer aligned as a whole.
    fn split(&mut self) {
        let whole = std::mem::take(&mut self.open.whole);
        if whole.is_empty() {
            return;
        }
        let runs = self.w.take_runs();
        self.open.stops.push(self.edge_stop(whole, ""));
        self.w.text(&self.look.chars, "\t");
        self.w.raw(&runs);
    }

    fn edge_stop(&self, align: &'static str, leader: &'static str) -> TabStop {
        let l = &self.look;
        let at = if align == "center" { (l.left + l.right) / 2.0 } else { l.right };
        TabStop { at: at - l.origin, align, leader }
    }

    /// What follows is in the middle between the margins, or ends at the
    /// right one.
    pub fn align(&mut self, align: &'static str, leader: &'static str) {
        self.begin();
        if !self.w.in_para() && self.open.whole.is_empty() && leader.is_empty() && self.open.hang.is_none() {
            self.open.whole = align;
            return;
        }
        self.split();
        let stop = self.edge_stop(align, leader);
        self.open.stops.push(stop);
        self.w.text(&self.look.chars, "\t");
    }

    /// A tab to a place from the left edge of the paper, or to the next
    /// stop.
    pub fn tab(&mut self, at: Option<f32>, align: &'static str, leader: &'static str) {
        self.begin();
        self.split();
        match at {
            Some(at) => self.open.stops.push(TabStop { at: at - self.look.origin, align, leader }),
            None => self.open.loose += 1,
        }
        self.w.text(&self.look.chars, "\t");
    }

    /// The paragraph from here on starts at a tab stop, and ends as far
    /// from the right margin when `both`.
    pub fn indent(&mut self, at: Option<f32>, both: bool) {
        self.begin();
        self.split();
        let from = self.open.hang.unwrap_or(self.look.left + self.look.add_left);
        let to = at.filter(|a| *a > from + 0.5).unwrap_or_else(|| self.look.tabs.iter().map(|t| t.at).find(|t| *t > from + 1.0).unwrap_or(((from - self.look.left) / 36.0 + 1.01).floor() * 36.0 + self.look.left));
        if to > self.look.right - 10.0 {
            return;
        }
        if self.w.in_para() {
            self.open.start.get_or_insert(from + self.look.first);
            self.w.text(&self.look.chars, "\t");
        } else {
            self.open.start = None;
        }
        if both {
            self.open.right += to - from;
        }
        self.open.hang = Some(to);
    }

    /// The line starts further to the left.
    pub fn release(&mut self, at: Option<f32>) {
        self.begin();
        if !self.w.in_para() {
            let from = self.look.left + self.look.add_left;
            self.open.start = Some(at.filter(|a| *a < from).unwrap_or((from - 36.0).max(0.0)));
        }
    }

    /// Ends the paragraph.
    pub fn enter(&mut self) {
        self.begin();
        let l = &self.look;
        let o = std::mem::take(&mut self.open);
        let left = o.hang.unwrap_or(l.left + l.add_left);
        let start = match (o.start, o.hang) {
            (Some(s), _) => s,
            (None, Some(h)) => h,
            _ => left + l.first,
        };
        let mut tabs = o.stops;
        if o.loose > 0 {
            tabs.extend(l.tabs.iter().map(|t| TabStop { at: t.at - l.origin, ..t.clone() }));
        }
        tabs.sort_by(|a, b| a.at.total_cmp(&b.at));
        tabs.dedup_by(|a, b| (a.at - b.at).abs() < 0.5);
        let p = Para {
            align: if o.whole.is_empty() { l.align } else { o.whole },
            left: left - l.origin,
            right: l.area.1 - l.right + l.add_right + o.right,
            first: start - left,
            after: l.after,
            line: l.line.clone(),
            tabs,
            page_break_before: o.page_break,
            keep_next: self.keep,
            ..Para::default()
        };
        self.w.para(&p, &self.look.chars);
        if self.main() {
            self.started = true;
            self.put_blocks();
        }
    }

    fn put_blocks(&mut self) {
        for (x, w, h, d) in std::mem::take(&mut self.blocks) {
            self.w.inline(w, h, &d);
            let p = Para { left: x - self.look.origin, page_break_before: std::mem::take(&mut self.open.page_break), ..Para::default() };
            self.w.para(&p, &self.look.chars);
            self.started = true;
        }
    }

    /// A box that takes lines of its own, at `x` on the paper: before the
    /// paragraph, or after it when there is some of it already.
    pub fn block(&mut self, x: f32, w: f32, h: f32, drawing: String) {
        self.begin();
        if !self.main() {
            return self.w.inline(w, h, &drawing);
        }
        self.blocks.push((x, w, h, drawing));
        if !self.w.in_para() {
            self.put_blocks();
        }
    }

    /// Goes on at the top of the next page.
    pub fn page_break(&mut self) {
        if self.w.in_para() {
            self.enter();
        }
        if !self.main() {
            return;
        }
        if self.break_page {
            // An empty page.
            self.enter();
        }
        self.break_page = true;
        self.break_column = false;
    }

    pub fn column_break(&mut self) {
        if self.w.in_para() {
            self.enter();
        }
        if self.main() {
            self.break_column = true;
        }
    }

    /// Starts text of its own: a note, a header or a box.
    pub fn enter_story(&mut self) {
        let look = Look { add_left: 0.0, add_right: 0.0, first: 0.0, ..self.look.clone() };
        self.stack.push((std::mem::replace(&mut self.look, look), std::mem::take(&mut self.open), self.grids.len()));
        self.w.open();
    }

    /// Text of its own with other margins, from the left edge of its area.
    pub fn enter_box(&mut self, width: f32) {
        self.enter_story();
        let l = &mut self.look;
        (l.left, l.right, l.origin, l.area, l.align) = (0.0, width.max(10.0), 0.0, (0.0, width.max(10.0)), "left");
        l.tabs.clear();
    }

    pub fn leave_story(&mut self) -> String {
        let Some(grids) = self.stack.last().map(|s| s.2) else { return String::new() };
        while self.grids.len() > grids {
            self.end_table();
        }
        if self.w.in_para() {
            self.enter();
        }
        (self.look, self.open, _) = self.stack.pop().unwrap();
        self.w.close()
    }

    /// Starts a table, whose left edge is at `left` on the paper, with the
    /// widths of its columns.
    pub fn table(&mut self, left: f32, widths: Vec<f32>, pad: [f32; 4]) {
        if self.w.in_para() {
            self.enter();
        }
        self.begin();
        if std::mem::take(&mut self.open.page_break) {
            self.w.break_to("page");
        }
        let mut edges = vec![left];
        for w in &widths {
            edges.push(edges[edges.len() - 1] + w);
        }
        let table = Table { indent: left - self.look.origin, grid: widths, pad, ..Table::default() };
        let outside = (self.look.clone(), std::mem::take(&mut self.open));
        self.grids.push(Grid { table, edges, row: Row::default(), at: 0, cell: None, outside });
    }

    /// Number of the column that the next cell is in.
    pub fn column(&self) -> usize {
        self.grids.last().map_or(0, |g| g.at)
    }

    /// Fonts go on after a cell and a table.
    fn keep_font(&mut self, from: Look) {
        let l = &mut self.look;
        (l.chars, l.size, l.heavy, l.slant) = (from.chars, from.size, from.heavy, from.slant);
    }

    /// Ends the open cell, if there is one.
    pub fn end_cell(&mut self) {
        if self.grids.last().is_none_or(|g| g.cell.is_none()) {
            return;
        }
        // The text ends with the cell, not with a return.
        self.enter();
        let content = self.w.close();
        let g = self.grids.last_mut().unwrap();
        let before = std::mem::replace(&mut self.look, g.outside.0.clone());
        self.open = g.outside.1.clone();
        if let Some(mut c) = g.cell.take() {
            c.content = content;
            g.row.cells.push(c);
        }
        self.keep_font(before);
    }

    /// Starts a cell; its width is that of the columns it covers.
    pub fn cell(&mut self, mut c: Cell) {
        self.end_cell();
        let Some(g) = self.grids.last_mut() else { return };
        let n = g.table.grid.len();
        if g.at >= n {
            return;
        }
        let span = c.span.clamp(1, n - g.at);
        let (from, to) = (g.edges[g.at], g.edges[g.at + span]);
        c.span = span;
        c.width = to - from;
        let pad = c.pad.unwrap_or(g.table.pad);
        g.at += span;
        g.cell = Some(c);
        let l = &mut self.look;
        l.origin = from + pad[3];
        (l.left, l.right) = (l.origin, (to - pad[1]).max(l.origin + 5.0));
        l.area = (l.left, l.right);
        (l.add_left, l.add_right, l.first) = (0.0, 0.0, 0.0);
        self.w.open();
    }

    pub fn end_row(&mut self, height: Option<(f32, bool)>, header: bool) {
        self.end_cell();
        let Some(g) = self.grids.last_mut() else { return };
        g.at = 0;
        let mut r = std::mem::take(&mut g.row);
        if !r.cells.is_empty() {
            (r.height, r.header) = (height, header);
            g.table.rows.push(r);
        }
    }

    /// The rows of the table so far.
    pub fn rows(&mut self) -> Option<&mut Vec<Row>> {
        self.grids.last_mut().map(|g| &mut g.table.rows)
    }

    pub fn end_table(&mut self) {
        self.end_row(None, false);
        let Some(g) = self.grids.pop() else { return };
        let before = std::mem::replace(&mut self.look, g.outside.0);
        self.open = g.outside.1;
        self.keep_font(before);
        self.w.table(&g.table);
        if self.main() {
            self.started = true;
        }
    }

    /// Whether anything of the paragraph is there.
    pub fn in_para(&self) -> bool {
        self.w.in_para()
    }

    pub fn finish(mut self) -> Package {
        while !self.stack.is_empty() {
            self.leave_story();
        }
        while !self.grids.is_empty() {
            self.end_table();
        }
        if self.w.in_para() {
            self.enter();
        }
        self.w.finish(&self.sect)
    }
}
