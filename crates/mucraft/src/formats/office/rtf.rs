//! Rich Text Format (version 1.9.1 of Microsoft's specification), read into
//! a Word document.

use super::package::Package;
use super::word::{Cell, Chars, EdgeRow, Float, Line, LineHeight, Para, Section, Spot, TabStop, Table, Word};
use crate::util::codepage;
use std::collections::HashMap;

const TW: f32 = 0.05;
const MAX_DEPTH: usize = 400;

#[derive(Clone, Default)]
struct Font {
    name: String,
    page: u16,
    symbol: bool,
}

/// Formatting in force, which groups save and restore.
#[derive(Clone)]
struct State {
    c: Chars,
    p: Para,
    font: i32,
    /// Tables the paragraph is in.
    level: usize,
    /// Bytes that stand in for a Unicode character.
    skip: usize,
    /// The next tab stop's kind and leader.
    tab: (&'static str, &'static str),
}

#[derive(Clone, Default)]
struct CellDef {
    right: f32,
    cell: Cell,
    /// Part of a horizontally merged cell that is not its first.
    joined: bool,
}

#[derive(Clone, Default)]
struct RowDef {
    left: f32,
    gap: f32,
    pad: [Option<f32>; 4],
    cells: Vec<CellDef>,
    /// The cell being described.
    next: CellDef,
    /// Top, right, bottom, left, between rows, between columns.
    borders: [Option<Line>; 6],
    height: Option<(f32, bool)>,
    header: bool,
    align: &'static str,
    rtl: bool,
    cant_split: bool,
}

#[derive(Default)]
struct Open {
    rows: Vec<(RowDef, Vec<String>)>,
    cells: Vec<String>,
    /// Whether a cell's story is open.
    inside: bool,
    /// Of the first row.
    def: RowDef,
}

#[derive(Clone, Copy)]
enum Edge {
    None,
    Para(usize),
    AllPara,
    Cell(usize),
    Row(usize),
}

struct Reader<'a> {
    d: &'a [u8],
    p: usize,
    word: Word,
    fonts: HashMap<i32, Font>,
    colors: Vec<Option<[u8; 3]>>,
    page: u16,
    deff: i32,
    /// Of the document, then of the section.
    paper: Section,
    section: Section,
    columns: (usize, f32, Vec<(f32, f32)>),
    col: usize,
    tables: Vec<Open>,
    row: RowDef,
    edge: Edge,
    /// Bytes of text in the code page, waiting for the rest.
    raw: Vec<u8>,
    raw_page: u16,
    /// First half of a character beyond U+FFFF.
    high: u32,
    /// Characters still to skip after a Unicode one.
    owe: usize,
    note: Option<bool>,
}

pub fn is_rtf(d: &[u8]) -> bool {
    let d = d.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(d);
    d.iter().position(|b| !b.is_ascii_whitespace()).is_some_and(|i| d[i..].starts_with(b"{\\rt"))
}

pub fn read(d: &[u8]) -> Package {
    let paper = Section { margin: [72.0, 90.0, 72.0, 90.0], ..Section::default() };
    let mut r = Reader {
        d,
        p: 0,
        word: Word::new(),
        fonts: HashMap::new(),
        colors: vec![None],
        page: 1252,
        deff: 0,
        paper: paper.clone(),
        section: paper,
        columns: (1, 36.0, Vec::new()),
        col: 0,
        tables: Vec::new(),
        row: RowDef::default(),
        edge: Edge::None,
        raw: Vec::new(),
        raw_page: 1252,
        high: 0,
        owe: 0,
        note: None,
    };
    let st = State { c: Chars::default(), p: Para { widow: false, ..Para::default() }, font: -1, level: 0, skip: 1, tab: ("left", "") };
    while r.p < r.d.len() && r.d[r.p] != b'{' {
        r.p += 1;
    }
    r.p += 1;
    let mut s = st.clone();
    r.group(&mut s, 0);
    r.flush(&s);
    if r.word.in_para() {
        r.end_para(&s);
    }
    r.leave(0);
    r.finish_section();
    let last = r.section.clone();
    r.word.finish(&last)
}

/// The fonts of pictures and shapes are whole points elsewhere.
fn shape_name(n: i32) -> Option<&'static str> {
    Some(match n {
        1 | 202 => "rect",
        2 => "roundRect",
        3 => "ellipse",
        4 => "diamond",
        5 => "triangle",
        6 => "rtTriangle",
        7 => "parallelogram",
        8 => "trapezoid",
        9 => "hexagon",
        10 => "octagon",
        11 => "plus",
        12 => "star5",
        13 => "rightArrow",
        15 => "homePlate",
        16 => "cube",
        20 | 32 => "line",
        22 => "can",
        23 => "donut",
        55 => "chevron",
        56 => "pentagon",
        61 => "wedgeRectCallout",
        62 => "wedgeRoundRectCallout",
        63 => "wedgeEllipseCallout",
        66 => "leftArrow",
        67 => "downArrow",
        68 => "upArrow",
        69 => "leftRightArrow",
        70 => "upDownArrow",
        74 => "heart",
        85 => "leftBracket",
        86 => "rightBracket",
        87 => "leftBrace",
        88 => "rightBrace",
        _ => return None,
    })
}

impl<'a> Reader<'a> {
    // --- tokens ----------------------------------------------------------

    /// A control word and its number, after the backslash.
    fn control(&mut self) -> (&'a str, Option<i32>) {
        let s = self.p;
        while self.d.get(self.p).is_some_and(|c| c.is_ascii_alphabetic()) {
            self.p += 1;
        }
        let w = std::str::from_utf8(&self.d[s..self.p]).unwrap_or("");
        let n = self.p;
        if self.d.get(self.p) == Some(&b'-') && self.d.get(self.p + 1).is_some_and(|c| c.is_ascii_digit()) {
            self.p += 1;
        }
        while self.d.get(self.p).is_some_and(|c| c.is_ascii_digit()) {
            self.p += 1;
        }
        let v = std::str::from_utf8(&self.d[n..self.p]).ok().and_then(|v| v.parse::<i64>().ok()).map(|v| v.clamp(i32::MIN as i64, i32::MAX as i64) as i32);
        if self.d.get(self.p) == Some(&b' ') {
            self.p += 1;
        }
        (w, v)
    }

    fn hex_byte(&mut self) -> u8 {
        let h = self.d.get(self.p..self.p + 2).and_then(|h| std::str::from_utf8(h).ok()).and_then(|h| u8::from_str_radix(h, 16).ok());
        self.p = (self.p + 2).min(self.d.len());
        h.unwrap_or(b'?')
    }

    /// Moves to the end of the group, before its closing brace.
    fn skip_group(&mut self) {
        let mut depth = 0usize;
        while let Some(&c) = self.d.get(self.p) {
            match c {
                b'{' => depth += 1,
                b'}' if depth == 0 => return,
                b'}' => depth -= 1,
                b'\\' => {
                    self.p += 1;
                    if self.d.get(self.p).is_some_and(|c| c.is_ascii_alphabetic()) {
                        let (w, n) = self.control();
                        if w == "bin" {
                            self.p = (self.p + n.unwrap_or(0).max(0) as usize).min(self.d.len());
                        }
                        continue;
                    }
                }
                _ => {}
            }
            self.p += 1;
        }
    }

    /// The plain text of the rest of the group, groups in it included.
    fn plain(&mut self) -> String {
        let mut raw: Vec<u8> = Vec::new();
        let mut out = String::new();
        let mut depth = 0usize;
        let mut owe = 0usize;
        let page = self.page;
        while let Some(&c) = self.d.get(self.p) {
            match c {
                b'}' if depth == 0 => break,
                b'{' | b'}' => {
                    depth = if c == b'{' { depth + 1 } else { depth - 1 };
                    self.p += 1;
                }
                b'\\' => {
                    self.p += 1;
                    match self.d.get(self.p) {
                        Some(b'\'') => {
                            self.p += 1;
                            let b = self.hex_byte();
                            if owe > 0 { owe -= 1 } else { raw.push(b) }
                        }
                        Some(c) if c.is_ascii_alphabetic() => {
                            let (w, n) = self.control();
                            match (w, n) {
                                ("u", Some(n)) => {
                                    out.push_str(&codepage::decode(page, &std::mem::take(&mut raw)));
                                    out.push(char::from_u32((n & 0xFFFF) as u32).unwrap_or('\u{FFFD}'));
                                    owe = 1;
                                }
                                ("bin", Some(n)) => self.p = (self.p + n.max(0) as usize).min(self.d.len()),
                                ("par" | "tab" | "line", _) => raw.push(b' '),
                                ("ldblquote" | "rdblquote", _) => raw.push(b'"'),
                                _ => {}
                            }
                        }
                        Some(&c) => {
                            if matches!(c, b'\\' | b'{' | b'}') {
                                raw.push(c);
                            }
                            self.p += 1;
                        }
                        None => break,
                    }
                }
                b'\r' | b'\n' => self.p += 1,
                _ => {
                    if owe > 0 { owe -= 1 } else { raw.push(c) }
                    self.p += 1;
                }
            }
        }
        out.push_str(&codepage::decode(page, &raw));
        out
    }

    // --- text ------------------------------------------------------------

    fn flush(&mut self, st: &State) {
        if self.raw.is_empty() {
            return;
        }
        let raw = std::mem::take(&mut self.raw);
        let symbol = self.fonts.get(&st.font).is_some_and(|f| f.symbol);
        let t = if symbol { raw.iter().map(|&b| if b >= 0x20 { char::from_u32(0xF000 + b as u32).unwrap() } else { b as char }).collect() } else { codepage::decode(self.raw_page, &raw) };
        self.enter(st.level);
        self.word.text(&st.c, &t);
    }

    fn byte(&mut self, st: &State, b: u8) {
        if self.owe > 0 {
            self.owe -= 1;
            return;
        }
        let page = self.fonts.get(&st.font).map_or(self.page, |f| if f.page == 0 { self.page } else { f.page });
        if page != self.raw_page {
            self.flush(st);
            self.raw_page = page;
        }
        self.raw.push(b);
    }

    fn string(&mut self, st: &State, t: &str) {
        self.flush(st);
        self.enter(st.level);
        self.word.text(&st.c, t);
    }

    fn unicode(&mut self, st: &State, n: i32) {
        let u = (n & 0xFFFF) as u32;
        self.owe = st.skip;
        if (0xD800..0xDC00).contains(&u) {
            self.high = u;
            return;
        }
        let c = if (0xDC00..0xE000).contains(&u) && self.high > 0 { 0x10000 + ((self.high - 0xD800) << 10) + (u - 0xDC00) } else { u };
        self.high = 0;
        if let Some(c) = char::from_u32(c).filter(|c| *c >= ' ') {
            let mut b = [0; 4];
            let owe = std::mem::take(&mut self.owe);
            self.string(st, c.encode_utf8(&mut b));
            self.owe = owe;
        }
    }

    fn end_para(&mut self, st: &State) {
        self.flush(st);
        self.enter(st.level);
        self.word.para(&st.p, &st.c);
    }

    // --- tables ----------------------------------------------------------

    /// Opens and closes tables until the text is in `level` of them.
    fn enter(&mut self, level: usize) {
        let level = level.min(32);
        if self.tables.len() > level {
            self.leave(level);
        }
        while self.tables.len() < level {
            if let Some(t) = self.tables.last_mut() {
                if !t.inside {
                    t.inside = true;
                    self.word.open();
                }
            }
            self.tables.push(Open::default());
        }
        if let Some(t) = self.tables.last_mut().filter(|t| !t.inside) {
            t.inside = true;
            self.word.open();
        }
    }

    fn end_cell(&mut self, st: &State, level: usize) {
        self.flush(st);
        // Text of rows that do not say it is in a table.
        let before = if st.level == 0 && self.tables.is_empty() { self.word.take_runs() } else { String::new() };
        self.enter(level.max(1));
        self.word.raw(&before);
        self.word.para(&st.p, &st.c);
        let s = self.word.close();
        let t = self.tables.last_mut().unwrap();
        t.inside = false;
        t.cells.push(s);
    }

    fn end_row(&mut self, level: usize) {
        if self.tables.len() > level {
            self.leave(level);
        }
        let Some(t) = self.tables.last_mut().filter(|_| level > 0) else { return };
        if t.inside {
            t.inside = false;
            let s = self.word.close();
            if !s.is_empty() {
                self.tables.last_mut().unwrap().cells.push(s);
            }
        }
        let t = self.tables.last_mut().unwrap();
        let cells = std::mem::take(&mut t.cells);
        if cells.is_empty() {
            return;
        }
        if t.rows.is_empty() {
            t.def = self.row.clone();
        }
        t.rows.push((self.row.clone(), cells));
    }

    /// Ends the tables beyond `level`.
    fn leave(&mut self, level: usize) {
        while self.tables.len() > level {
            if self.tables.last().is_some_and(|t| t.inside || !t.cells.is_empty()) {
                let n = self.tables.len();
                // Cells of a row that never ended.
                let t = self.tables.last_mut().unwrap();
                if t.inside {
                    t.inside = false;
                    let s = self.word.close();
                    if !s.is_empty() {
                        self.tables[n - 1].cells.push(s);
                    }
                }
                let t = self.tables.last_mut().unwrap();
                let cells = std::mem::take(&mut t.cells);
                if !cells.is_empty() {
                    t.rows.push((self.row.clone(), cells));
                }
            }
            let t = self.tables.pop().unwrap();
            let def = t.def;
            let rows: Vec<EdgeRow> = t.rows.into_iter().map(|(d, cells)| edge_row(d, cells)).collect();
            if rows.is_empty() {
                continue;
            }
            let side = |i: usize| def.pad[i].unwrap_or(if i % 2 == 1 { def.gap } else { 0.0 });
            let table = Table { align: def.align, pad: [side(0), side(1), side(2), side(3)], rtl: def.rtl, ..Table::from_edges(rows) };
            self.word.table(&table);
        }
    }

    // --- groups ----------------------------------------------------------

    /// Reads up to and past the closing brace.
    fn group(&mut self, st: &mut State, depth: usize) {
        let mut star = false;
        let mut first = true;
        while let Some(&c) = self.d.get(self.p) {
            match c {
                b'{' => {
                    self.p += 1;
                    if depth >= MAX_DEPTH {
                        self.skip_group();
                        self.p += 1;
                        continue;
                    }
                    self.flush(st);
                    let mut inner = st.clone();
                    self.group(&mut inner, depth + 1);
                    self.flush(&inner);
                }
                b'}' => {
                    self.p += 1;
                    self.owe = 0;
                    return self.flush(st);
                }
                b'\\' => {
                    self.p += 1;
                    match self.d.get(self.p) {
                        Some(c) if c.is_ascii_alphabetic() => {
                            let (w, n) = self.control();
                            if first || star {
                                if self.destination(st, w, n, star, depth) {
                                    self.owe = 0;
                                    (first, star) = (false, false);
                                    continue;
                                }
                            }
                            (first, star) = (false, false);
                            self.word(st, w, n, depth);
                        }
                        Some(b'*') => {
                            self.p += 1;
                            star = true;
                        }
                        Some(b'\'') => {
                            self.p += 1;
                            let b = self.hex_byte();
                            self.byte(st, b);
                            first = false;
                        }
                        Some(&c) => {
                            self.p += 1;
                            first = false;
                            match c {
                                b'~' => self.string(st, "\u{A0}"),
                                b'-' => self.string(st, "\u{1F}"),
                                b'_' => self.string(st, "\u{1E}"),
                                b'\r' | b'\n' => self.end_para(st),
                                b'\t' => self.string(st, "\t"),
                                b'\\' | b'{' | b'}' => self.byte(st, c),
                                _ => {}
                            }
                        }
                        None => return,
                    }
                }
                b'\r' | b'\n' | 0 => self.p += 1,
                b'\t' => {
                    self.p += 1;
                    self.string(st, "\t");
                }
                _ => {
                    self.p += 1;
                    first = false;
                    self.byte(st, c);
                }
            }
        }
    }

    /// Handles a group that is not part of the text; `false` when the word
    /// does not start one. The closing brace is left.
    fn destination(&mut self, st: &mut State, w: &str, n: Option<i32>, star: bool, depth: usize) -> bool {
        match w {
            "fonttbl" => self.font_table(),
            "colortbl" => self.color_table(),
            "info" => self.info(),
            "stylesheet" | "listtable" | "listoverridetable" | "revtbl" | "rsidtbl" | "generator" | "xmlnstbl" | "themedata" | "colorschememapping" | "latentstyles" | "datastore" | "filetbl" | "fontemb" | "nonshppict" | "nonesttables"
            | "pgdsctbl" | "ftnsep" | "ftnsepc" | "ftncn" | "aftnsep" | "aftnsepc" | "aftncn" | "mmathPr" | "xe" | "tc" | "objdata" | "atnid" | "atnauthor" | "annotation" | "bkmkend" | "template" | "background" | "userprops" | "docvar"
            | "operator" | "pnseclvl" | "comment" | "private" | "falt" | "panose" | "listname" => self.skip_group(),
            "bkmkstart" => {
                let name = self.plain();
                self.flush(st);
                self.enter(st.level);
                self.word.bookmark(name.trim());
            }
            "header" | "headerr" | "headerl" | "headerf" | "footer" | "footerr" | "footerl" | "footerf" => {
                let s = self.story(st, depth);
                let footer = w.starts_with('f');
                let id = self.word.header(&s, footer);
                let k = match w.as_bytes().get(6) {
                    Some(b'f') => 0,
                    Some(b'l') => 1,
                    _ => 2,
                };
                *(if footer { &mut self.section.footers[k] } else { &mut self.section.headers[k] }) = Some(id);
            }
            "footnote" => {
                self.flush(st);
                let end = self.d[self.p..].starts_with(b"\\ftnalt");
                self.note = Some(end);
                let s = self.story(st, depth);
                self.note = None;
                self.enter(st.level);
                let c = Chars { vert: 0, ..st.c.clone() };
                self.word.note(&c, &s, end);
            }
            "mmath" | "moMath" | "moMathPara" => {
                self.flush(st);
                let mut x = String::new();
                self.math(&mut x, false, 0);
                self.enter(st.level);
                self.word.raw(&format!("<oMath>{x}</oMath>"));
            }
            "field" => self.field(st, depth),
            "fldinst" => {
                self.skip_group();
            }
            "pict" => self.pict(st),
            "shp" => self.shape(st, depth),
            "shppict" | "shpinst" | "upr" | "pntext" | "listtext" | "fldrslt" | "result" | "object" | "objclass" | "ud" | "shprslt" | "do" | "dptxbxtext" | "sp" | "nesttableprops" | "pn" => {
                match w {
                    // The Unicode form of a destination follows the plain one.
                    "upr" => {
                        while self.d.get(self.p).is_some_and(|c| *c != b'{') {
                            self.p += 1;
                        }
                        self.p += 1;
                        self.skip_group();
                        self.p += 1;
                    }
                    "objclass" | "shprslt" | "do" | "sp" | "pn" => self.skip_group(),
                    _ => {}
                }
                return true;
            }
            _ if star => self.skip_group(),
            _ => {
                let _ = n;
                return false;
            }
        }
        true
    }

    /// The rest of the group as a story of its own; the brace is left.
    fn story(&mut self, st: &State, depth: usize) -> String {
        self.flush(st);
        let tables = std::mem::take(&mut self.tables);
        let row = self.row.clone();
        self.word.open();
        let mut s = State { c: self.default_chars(), p: Para { widow: false, ..Para::default() }, level: 0, font: self.deff, ..st.clone() };
        self.set_font(&mut s, self.deff);
        self.group(&mut s, depth + 1);
        self.p -= 1;
        self.flush(&s);
        if self.word.in_para() {
            self.end_para(&s);
        }
        self.leave(0);
        self.tables = tables;
        self.row = row;
        self.word.close()
    }

    fn default_chars(&self) -> Chars {
        Chars { font: self.fonts.get(&self.deff).map_or_else(|| "Times New Roman".into(), |f| f.name.clone()), ..Chars::default() }
    }

    fn font_table(&mut self) {
        let mut depth = 0usize;
        let mut id = 0;
        let mut f = Font::default();
        let mut name: Vec<u8> = Vec::new();
        let mut kind = "";
        while let Some(&c) = self.d.get(self.p) {
            match c {
                b'}' if depth == 0 => break,
                b'{' => {
                    depth += 1;
                    self.p += 1;
                }
                b'}' => {
                    depth -= 1;
                    self.p += 1;
                }
                b'\\' => {
                    self.p += 1;
                    match self.d.get(self.p) {
                        Some(b'*') => {
                            // Alternative names and embedded files.
                            self.p += 1;
                            self.skip_group();
                        }
                        Some(b'\'') => {
                            self.p += 1;
                            let b = self.hex_byte();
                            name.push(b);
                        }
                        Some(c) if c.is_ascii_alphabetic() => {
                            let (w, n) = self.control();
                            match w {
                                "f" => id = n.unwrap_or(0),
                                "fcharset" => {
                                    let n = n.unwrap_or(0) as u8;
                                    f.symbol = n == 2;
                                    f.page = if n <= 1 { 0 } else { codepage::of_charset(n) };
                                }
                                "froman" => kind = "roman",
                                "fswiss" => kind = "swiss",
                                "fmodern" => kind = "modern",
                                "cpg" => f.page = n.unwrap_or(0) as u16,
                                "u" => {
                                    let c = char::from_u32((n.unwrap_or(0) & 0xFFFF) as u32).unwrap_or('?');
                                    f.name.push_str(&codepage::decode(if f.page == 0 { self.page } else { f.page }, &std::mem::take(&mut name)));
                                    f.name.push(c);
                                    if self.d.get(self.p) == Some(&b'?') {
                                        self.p += 1;
                                    }
                                }
                                _ => {}
                            }
                        }
                        _ => self.p += 1,
                    }
                }
                b';' => {
                    self.p += 1;
                    f.name.push_str(&codepage::decode(if f.page == 0 || f.symbol { self.page } else { f.page }, &std::mem::take(&mut name)));
                    f.name = f.name.trim().to_string();
                    if !kind.is_empty() {
                        self.word.fonts.push((f.name.clone(), std::mem::take(&mut kind)));
                    }
                    self.fonts.insert(id, std::mem::take(&mut f));
                }
                b'\r' | b'\n' => self.p += 1,
                _ => {
                    name.push(c);
                    self.p += 1;
                }
            }
        }
    }

    fn color_table(&mut self) {
        self.colors.clear();
        let (mut c, mut set) = ([0u8; 3], false);
        while let Some(&b) = self.d.get(self.p) {
            match b {
                b'}' => break,
                b';' => {
                    self.p += 1;
                    self.colors.push(set.then_some(c));
                    (c, set) = ([0; 3], false);
                }
                b'\\' => {
                    self.p += 1;
                    let (w, n) = self.control();
                    let i = match w {
                        "red" => 0,
                        "green" => 1,
                        "blue" => 2,
                        _ => continue,
                    };
                    c[i] = n.unwrap_or(0).clamp(0, 255) as u8;
                    set = true;
                }
                _ => self.p += 1,
            }
        }
    }

    fn info(&mut self) {
        let mut depth = 0usize;
        while let Some(&c) = self.d.get(self.p) {
            match c {
                b'}' if depth == 0 => break,
                b'{' => {
                    self.p += 1;
                    if self.d.get(self.p) == Some(&b'\\') {
                        self.p += 1;
                        let (w, _) = self.control();
                        match w {
                            "title" => self.word.title = self.plain(),
                            "author" => self.word.author = self.plain(),
                            _ => self.skip_group(),
                        }
                    }
                    depth += 1;
                }
                b'}' => {
                    depth -= 1;
                    self.p += 1;
                }
                _ => self.p += 1,
            }
        }
    }

    /// A formula: the groups have the names of Office Math's elements with
    /// an `m` before them.
    fn math(&mut self, out: &mut String, props: bool, depth: usize) {
        while let Some(&c) = self.d.get(self.p) {
            match c {
                b'}' => return,
                b'{' => {
                    self.p += 1;
                    if self.d[self.p..].starts_with(b"\\*") {
                        self.p += 2;
                    }
                    let at = self.p;
                    let w = if self.d.get(self.p) == Some(&b'\\') {
                        self.p += 1;
                        self.control().0
                    } else {
                        ""
                    };
                    match w.strip_prefix('m').filter(|n| !n.is_empty()) {
                        _ if depth > 100 => self.skip_group(),
                        Some("ctrlPr") => self.skip_group(),
                        Some("oMath" | "oMathPara") => self.math(out, false, depth + 1),
                        Some("r") => {
                            let from = self.p;
                            let t = self.plain();
                            let plain = self.d[from..self.p].windows(6).any(|w| w == b"\\msty0" || w == b"\\mnor}" || w == b"\\mnor ");
                            out.push_str(if plain { "<r><rPr><sty val=\"p\"/></rPr><t>" } else { "<r><t>" });
                            super::word::escape(out, &t);
                            out.push_str("</t></r>");
                        }
                        Some(n) if props => {
                            let v = self.plain();
                            out.push_str(&format!("<{n} val=\""));
                            super::word::escape(out, v.trim());
                            out.push_str("\"/>");
                        }
                        Some(n) => {
                            out.push_str(&format!("<{n}>"));
                            self.math(out, n.ends_with("Pr"), depth + 1);
                            out.push_str(&format!("</{n}>"));
                        }
                        None => {
                            self.p = at;
                            self.math(out, props, depth + 1);
                        }
                    }
                    self.p += 1;
                }
                b'\\' => {
                    self.p += 1;
                    if self.d.get(self.p).is_some_and(|c| c.is_ascii_alphabetic()) {
                        self.control();
                    } else {
                        self.p += 1;
                    }
                }
                _ => self.p += 1,
            }
        }
    }

    fn field(&mut self, st: &State, depth: usize) {
        self.flush(st);
        // The code comes in a group, then the result in another.
        let mut code = String::new();
        let mut linked = false;
        let mut shown = false;
        while let Some(&c) = self.d.get(self.p) {
            match c {
                b'}' => break,
                b'{' => {
                    self.p += 1;
                    let at = self.p;
                    if self.d[self.p..].starts_with(b"\\*") {
                        self.p += 2;
                    }
                    let w = if self.d.get(self.p) == Some(&b'\\') {
                        self.p += 1;
                        self.control().0
                    } else {
                        ""
                    };
                    match w {
                        "fldinst" => {
                            code = self.plain();
                            self.p += 1;
                            if let Some(to) = super::docx::link_in(&code) {
                                self.enter(st.level);
                                self.word.link(&to);
                                linked = true;
                            }
                        }
                        "fldrslt" => {
                            let name = code.split_whitespace().next().unwrap_or("").to_ascii_uppercase();
                            if matches!(name.as_str(), "PAGE" | "NUMPAGES" | "SECTIONPAGES") {
                                let mut s = st.clone();
                                self.peek_format(&mut s);
                                let t = self.plain();
                                self.p += 1;
                                self.enter(st.level);
                                self.word.field(&s.c, &code, &t);
                            } else {
                                let mut s = st.clone();
                                self.group(&mut s, depth + 1);
                                self.flush(&s);
                            }
                            shown = true;
                        }
                        _ => {
                            self.p = at;
                            self.skip_group();
                            self.p += 1;
                        }
                    }
                }
                _ => self.p += 1,
            }
        }
        if !shown {
            let name = code.split_whitespace().next().unwrap_or("").to_ascii_uppercase();
            if matches!(name.as_str(), "PAGE" | "NUMPAGES") {
                self.enter(st.level);
                self.word.field(&st.c, &code, "");
            }
        }
        if linked {
            self.word.end_link();
        }
    }

    /// The formatting a field's result starts with.
    fn peek_format(&mut self, s: &mut State) {
        let at = self.p;
        while let Some(&c) = self.d.get(self.p) {
            match c {
                b'{' | b' ' | b'\r' | b'\n' => self.p += 1,
                b'\\' if self.d.get(self.p + 1).is_some_and(|c| c.is_ascii_alphabetic()) => {
                    self.p += 1;
                    let (w, n) = self.control();
                    if !self.char_word(s, w, n) && matches!(w, "par" | "tab") {
                        break;
                    }
                }
                _ => break,
            }
        }
        self.p = at;
    }

    // --- pictures and shapes ---------------------------------------------

    /// Reads a picture's group: the file, its size and cropping.
    fn read_pict(&mut self) -> Option<(Vec<u8>, f32, f32, [f32; 4])> {
        let (mut data, mut digits) = (Vec::new(), None::<u8>);
        let (mut w, mut h, mut gw, mut gh, mut sx, mut sy) = (0f32, 0f32, 0f32, 0f32, 100f32, 100f32);
        let mut crop = [0f32; 4];
        let mut kind = "";
        while let Some(&c) = self.d.get(self.p) {
            match c {
                b'}' => break,
                b'{' => {
                    self.p += 1;
                    self.skip_group();
                    self.p += 1;
                }
                b'\\' => {
                    self.p += 1;
                    if !self.d.get(self.p).is_some_and(|c| c.is_ascii_alphabetic()) {
                        self.p += 1;
                        continue;
                    }
                    let (word, n) = self.control();
                    let v = n.unwrap_or(0) as f32;
                    match word {
                        "picw" => w = v,
                        "pich" => h = v,
                        "picwgoal" => gw = v * TW,
                        "pichgoal" => gh = v * TW,
                        "picscalex" => sx = v,
                        "picscaley" => sy = v,
                        "piccropl" => crop[0] = v * TW,
                        "piccropt" => crop[1] = v * TW,
                        "piccropr" => crop[2] = v * TW,
                        "piccropb" => crop[3] = v * TW,
                        "pngblip" | "jpegblip" | "emfblip" | "wmetafile" | "macpict" | "dibitmap" | "wbitmap" | "pmmetafile" => kind = word,
                        "bin" => {
                            let e = (self.p + v.max(0.0) as usize).min(self.d.len());
                            data.extend_from_slice(&self.d[self.p..e]);
                            self.p = e;
                        }
                        _ => {}
                    }
                }
                _ => {
                    self.p += 1;
                    if let Some(x) = (c as char).to_digit(16) {
                        digits = match digits {
                            Some(h) => {
                                data.push(h << 4 | x as u8);
                                None
                            }
                            None => Some(x as u8),
                        };
                    }
                }
            }
        }
        if data.is_empty() {
            return None;
        }
        if kind == "dibitmap" {
            // Without the header that files have.
            let at = |p: usize| data.get(p..p + 4).map_or(0, |b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]));
            let depth = at(14) & 0xFFFF;
            let used = if at(32) > 0 { at(32) } else if depth <= 8 { 1 << depth } else { 0 };
            let bits = 14 + at(0) + used.min(256) * 4 + if at(16) == 3 && at(0) == 40 { 12 } else { 0 };
            let mut f = b"BM".to_vec();
            f.extend_from_slice(&(14 + data.len() as u32).to_le_bytes());
            f.extend_from_slice(&[0; 4]);
            f.extend_from_slice(&bits.to_le_bytes());
            f.append(&mut data);
            data = f;
        }
        // Metafiles give their size in hundredths of a millimetre, images
        // in pixels.
        let unit = if kind.ends_with("metafile") || kind == "emfblip" { 72.0 / 2540.0 } else { 0.75 };
        let (gw, gh) = (if gw > 0.0 { gw } else { w * unit }, if gh > 0.0 { gh } else { h * unit });
        let cut = [crop[0] / gw.max(1.0), crop[1] / gh.max(1.0), crop[2] / gw.max(1.0), crop[3] / gh.max(1.0)];
        let (fw, fh) = ((gw - crop[0] - crop[2]) * sx / 100.0, (gh - crop[1] - crop[3]) * sy / 100.0);
        (fw > 0.0 && fh > 0.0).then_some((data, fw, fh, cut))
    }

    fn pict(&mut self, st: &State) {
        self.flush(st);
        if let Some((data, w, h, crop)) = self.read_pict() {
            self.enter(st.level);
            let id = self.word.media(data);
            self.word.inline(w, h, &Word::picture(id, w, h, crop, 0.0));
        }
    }

    fn shape(&mut self, st: &State, depth: usize) {
        self.flush(st);
        let mut b = [0f32; 4];
        let mut f = Float { wrap: "None", dist: [0.0; 4], ..Float::default() };
        let mut props: HashMap<String, String> = HashMap::new();
        let mut picture = None;
        let mut text = None;
        let mut level = 0usize;
        let mut below = false;
        while let Some(&c) = self.d.get(self.p) {
            match c {
                b'}' if level == 0 => break,
                b'}' => {
                    level -= 1;
                    self.p += 1;
                }
                b'{' => {
                    level += 1;
                    self.p += 1;
                }
                b'\\' => {
                    self.p += 1;
                    if !self.d.get(self.p).is_some_and(|c| c.is_ascii_alphabetic()) {
                        self.p += 1;
                        continue;
                    }
                    let (w, n) = self.control();
                    let v = n.unwrap_or(0) as f32 * TW;
                    match w {
                        "shpleft" => b[0] = v,
                        "shptop" => b[1] = v,
                        "shpright" => b[2] = v,
                        "shpbottom" => b[3] = v,
                        "shpbxpage" => f.across.0 = "page",
                        "shpbxmargin" => f.across.0 = "margin",
                        "shpbxcolumn" => f.across.0 = "column",
                        "shpbypage" => f.down.0 = "page",
                        "shpbymargin" => f.down.0 = "margin",
                        "shpbypara" => f.down.0 = "paragraph",
                        "shpwr" => f.wrap = match n { Some(1) => "TopAndBottom", Some(2 | 4) => "Square", _ => "None" },
                        "shpfblwtxt" => below = n == Some(1),
                        "shpz" => f.z = n.unwrap_or(0).max(0) as u32,
                        "shprslt" => self.skip_group(),
                        "sp" => {
                            let (name, value) = self.property(&mut picture);
                            props.insert(name, value);
                        }
                        "shptxt" => text = Some(self.story(st, depth)),
                        _ => {}
                    }
                }
                _ => self.p += 1,
            }
        }
        f.behind = below && f.wrap == "None";
        let (w, h) = (b[2] - b[0], b[3] - b[1]);
        f.across.1 = Spot::At(b[0]);
        f.down.1 = Spot::At(b[1]);
        let num = |n: &str| props.get(n).and_then(|v| v.trim().parse::<i64>().ok());
        for (p, r, axis) in [("posh", "posrelh", 0), ("posv", "posrelv", 1)] {
            let (names, froms) = if axis == 0 { (["", "left", "center", "right", "inside", "outside"], ["margin", "page", "column", "character"]) } else { (["", "top", "center", "bottom", "top", "bottom"], ["margin", "page", "paragraph", "line"]) };
            let t = if axis == 0 { &mut f.across } else { &mut f.down };
            if let Some(n) = num(r).and_then(|n| froms.get(n as usize)) {
                t.0 = n;
            }
            if let Some(n) = num(p).filter(|n| (1..=5).contains(n)) {
                t.1 = Spot::Align(names[n as usize]);
            }
        }
        for (i, (n, usual)) in [("dyWrapDistTop", 0.0), ("dxWrapDistRight", 9.0), ("dyWrapDistBottom", 0.0), ("dxWrapDistLeft", 9.0)].into_iter().enumerate() {
            f.dist[i] = num(n).map_or(usual, |v| v as f32 / 12700.0);
        }
        self.enter(st.level);
        if num("fHidden") == Some(1) {
            return;
        }
        if let Some((data, _, _, crop)) = picture {
            let id = self.word.media(data);
            let (w, h) = (w.max(1.0), h.max(1.0));
            return self.word.float(w, h, &f, &Word::picture(id, w, h, crop, num("rotation").unwrap_or(0) as f32 / 65536.0));
        }
        let color = |n: &str, d: [u8; 3]| num(n).map_or(d, |v| [v as u8, (v >> 8) as u8, (v >> 16) as u8]);
        let kind = num("shapeType").unwrap_or(1) as i32;
        let fill = (num("fFilled") != Some(0) && kind != 20 && kind != 32).then(|| color("fillColor", [255; 3]));
        let pen = (num("fLine") != Some(0)).then(|| (num("lineWidth").unwrap_or(9525) as f32 / 12700.0, color("lineColor", [0; 3])));
        let inset = [("dyTextTop", 3.6), ("dxTextRight", 7.2), ("dyTextBottom", 3.6), ("dxTextLeft", 7.2)].map(|(n, d)| num(n).map_or(d, |v| v as f32 / 12700.0));
        let Some(name) = shape_name(kind) else {
            if let Some(t) = text {
                self.word.float(w, h, &f, &Word::text_box(w, h, None, None, inset, false, &t));
            }
            return;
        };
        let drawing = Word::text_box(w, h, fill, pen, inset, num("fFitShapeToText") == Some(1), text.as_deref().unwrap_or(""));
        let flip = [("fFlipH", " flipH=\"1\""), ("fFlipV", " flipV=\"1\"")].iter().filter(|(n, _)| num(n) == Some(1)).map(|f| f.1).collect::<String>();
        let turn = num("rotation").map_or(String::new(), |r| format!(" rot=\"{}\"", r * 60_000 / 65_536));
        let drawing = drawing.replacen("prst=\"rect\"", &format!("prst=\"{name}\""), 1).replacen("<xfrm>", &format!("<xfrm{flip}{turn}>"), 1);
        self.word.float(w.max(0.01), h.max(0.01), &f, &drawing);
    }

    /// A property of a shape: `{\sp{\sn name}{\sv value}}`.
    #[allow(clippy::type_complexity)]
    fn property(&mut self, picture: &mut Option<(Vec<u8>, f32, f32, [f32; 4])>) -> (String, String) {
        let (mut name, mut value) = (String::new(), String::new());
        while let Some(&c) = self.d.get(self.p) {
            match c {
                b'}' => break,
                b'{' => {
                    self.p += 1;
                    if self.d.get(self.p) == Some(&b'\\') {
                        self.p += 1;
                        let (w, _) = self.control();
                        match w {
                            "sn" => name = self.plain().trim().to_string(),
                            "sv" if name == "pib" => {
                                // The picture's group within.
                                while self.d.get(self.p).is_some_and(|c| !matches!(c, b'{' | b'}')) {
                                    self.p += 1;
                                }
                                if self.d.get(self.p) == Some(&b'{') {
                                    self.p += 1;
                                    *picture = self.read_pict();
                                    self.p += 1;
                                }
                                self.skip_group();
                            }
                            "sv" => value = self.plain(),
                            _ => self.skip_group(),
                        }
                    } else {
                        self.skip_group();
                    }
                    self.p += 1;
                }
                _ => self.p += 1,
            }
        }
        (name, value)
    }

    // --- control words ---------------------------------------------------

    fn set_font(&mut self, st: &mut State, n: i32) {
        st.font = n;
        if let Some(f) = self.fonts.get(&n) {
            st.c.font = f.name.clone();
            st.c.east = String::new();
        }
    }

    fn color(&self, n: Option<i32>) -> Option<[u8; 3]> {
        self.colors.get(n.unwrap_or(0).max(0) as usize).copied().flatten()
    }

    /// Words that format characters.
    fn char_word(&mut self, st: &mut State, w: &str, n: Option<i32>) -> bool {
        let on = n != Some(0);
        let v = n.unwrap_or(0) as f32;
        let c = &mut st.c;
        match w {
            "plain" => {
                st.c = self.default_chars();
                let f = self.deff;
                self.set_font(st, f);
            }
            "f" => self.set_font(st, n.unwrap_or(0)),
            "fs" => c.size = (v / 2.0).clamp(0.5, 1638.0),
            "b" => c.bold = on,
            "i" => c.italic = on,
            "caps" => c.caps = on,
            "scaps" => c.small_caps = on,
            "strike" => c.strike = on,
            "striked" => c.double_strike = on,
            "v" => c.hidden = on,
            "deleted" | "revised" => {
                let by = c.change.take().map(|c| c.1).unwrap_or_default();
                c.change = on.then_some((w == "deleted", by));
            }
            "revauth" | "revauthdel" => {
                if let Some(c) = &mut c.change {
                    c.1 = n.unwrap_or(0).to_string();
                }
            }
            "ulnone" => c.underline = "",
            "ul" | "ulw" | "uld" | "uldash" | "uldashd" | "uldashdd" | "uldb" | "ulth" | "ulwave" | "ulhwave" | "ululdbwave" | "ulthd" | "ulthdash" | "ulldash" | "ulthldash" | "ulthdashd" | "ulthdashdd" => {
                c.underline = if !on {
                    ""
                } else {
                    match w {
                        "uld" => "dotted",
                        "uldash" | "ulldash" => "dash",
                        "uldashd" => "dotDash",
                        "uldashdd" => "dotDotDash",
                        "uldb" | "ululdbwave" => "double",
                        "ulth" => "thick",
                        "ulwave" => "wave",
                        "ulhwave" => "wavyHeavy",
                        "ulthd" => "dottedHeavy",
                        "ulthdash" | "ulthldash" => "dashedHeavy",
                        "ulthdashd" | "ulthdashdd" => "dotDashHeavy",
                        _ => "single",
                    }
                }
            }
            "ulc" => c.underline_color = self.color(n),
            "cf" => c.color = self.color(n),
            "cb" | "chcbpat" | "highlight" => c.back = self.color(n),
            "super" => c.vert = on as i8,
            "sub" => c.vert = -(on as i8),
            "nosupersub" => c.vert = 0,
            "up" => c.rise = if n.is_none() { 3.0 } else { v / 2.0 },
            "dn" => c.rise = -if n.is_none() { 3.0 } else { v / 2.0 },
            "expndtw" => c.spacing = v * TW,
            "expnd" => c.spacing = v / 4.0,
            "charscalex" => c.stretch = if v > 0.0 { (v / 100.0).clamp(0.01, 6.0) } else { 1.0 },
            "rtlch" => c.rtl = true,
            "ltrch" => c.rtl = false,
            _ => return false,
        }
        true
    }

    fn word(&mut self, st: &mut State, w: &str, n: Option<i32>, depth: usize) {
        let on = n != Some(0);
        let v = n.unwrap_or(0) as f32;
        // Text in hand belongs to the formatting up to here.
        if !matches!(w, "u" | "uc") {
            self.flush(st);
        }
        if self.char_word(st, w, n) {
            return;
        }
        match w {
            "u" => {
                self.flush(st);
                self.unicode(st, n.unwrap_or(0));
            }
            "uc" => st.skip = n.unwrap_or(1).clamp(0, 16) as usize,
            "bin" => self.p = (self.p + v.max(0.0) as usize).min(self.d.len()),
            "ansicpg" => self.page = n.unwrap_or(1252) as u16,
            "mac" => self.page = 10000,
            "pc" => self.page = 437,
            "pca" => self.page = 850,
            "deff" => self.deff = n.unwrap_or(0),
            // Text
            "par" => self.end_para(st),
            "line" | "softline" => self.string(st, "\n"),
            "tab" => self.string(st, "\t"),
            "page" => {
                self.enter(st.level);
                self.word.break_to("page");
            }
            "column" => {
                self.enter(st.level);
                self.word.break_to("column");
            }
            "emdash" => self.string(st, "—"),
            "endash" => self.string(st, "–"),
            "emspace" => self.string(st, "\u{2003}"),
            "enspace" => self.string(st, "\u{2002}"),
            "qmspace" => self.string(st, "\u{2005}"),
            "bullet" => self.string(st, "•"),
            "lquote" => self.string(st, "‘"),
            "rquote" => self.string(st, "’"),
            "ldblquote" => self.string(st, "“"),
            "rdblquote" => self.string(st, "”"),
            "zwj" => self.string(st, "\u{200D}"),
            "zwnj" => self.string(st, "\u{200C}"),
            "chpgn" => {
                self.enter(st.level);
                self.word.field(&st.c, "PAGE", "");
            }
            "chftn" => {
                if let Some(end) = self.note {
                    let c = Chars { vert: 0, ..st.c.clone() };
                    self.word.note_mark(&c, end);
                }
            }
            // Paragraphs
            "pard" => {
                st.p = Para { widow: st.p.widow, ..Para::default() };
                st.level = 0;
                st.tab = ("left", "");
            }
            "ql" => st.p.align = "left",
            "qr" => st.p.align = "right",
            "qc" => st.p.align = "center",
            "qj" => st.p.align = "both",
            "qd" => st.p.align = "distribute",
            "li" | "lin" => st.p.left = v * TW,
            "ri" | "rin" => st.p.right = v * TW,
            "fi" => st.p.first = v * TW,
            "sb" => st.p.before = v * TW,
            "sa" => st.p.after = v * TW,
            "sbauto" if on => st.p.before = 14.0,
            "saauto" if on => st.p.after = 14.0,
            "sl" => {
                st.p.line = match n.unwrap_or(0) {
                    0 | 1000 => LineHeight::Times(1.0),
                    v if v < 0 => LineHeight::Exactly(-v as f32 * TW),
                    v => LineHeight::AtLeast(v as f32 * TW),
                }
            }
            "slmult" if n == Some(1) => {
                if let LineHeight::AtLeast(v) = st.p.line {
                    st.p.line = LineHeight::Times(v / 12.0);
                }
            }
            "keep" => st.p.keep_lines = on,
            "keepn" => st.p.keep_next = on,
            "pagebb" => st.p.page_break_before = on,
            "widctlpar" | "widowctrl" => st.p.widow = true,
            "nowidctlpar" => st.p.widow = false,
            "contextualspace" => st.p.contextual = true,
            "rtlpar" => st.p.rtl = true,
            "ltrpar" => st.p.rtl = false,
            "outlinelevel" => st.p.outline = n.filter(|n| (0..9).contains(n)).map_or(0, |n| n as u8 + 1),
            "cbpat" => st.p.shade = self.color(n),
            "tqr" => st.tab.0 = "right",
            "tqc" => st.tab.0 = "center",
            "tqdec" => st.tab.0 = "decimal",
            "tldot" | "tlmdot" => st.tab.1 = "dot",
            "tlhyph" => st.tab.1 = "hyphen",
            "tlul" | "tlth" => st.tab.1 = "underscore",
            "tx" | "tb" => {
                let (align, leader) = std::mem::replace(&mut st.tab, ("left", ""));
                if w == "tx" {
                    st.p.tabs.push(TabStop { at: v * TW, align, leader });
                }
            }
            "intbl" => st.level = st.level.max(1),
            "itap" => st.level = n.unwrap_or(1).clamp(0, 32) as usize,
            // Borders
            "brdrt" => self.edge = Edge::Para(0),
            "brdrr" => self.edge = Edge::Para(1),
            "brdrb" => self.edge = Edge::Para(2),
            "brdrl" => self.edge = Edge::Para(3),
            "brdrbtw" => self.edge = Edge::Para(4),
            "box" => self.edge = Edge::AllPara,
            "clbrdrt" => self.edge = Edge::Cell(0),
            "clbrdrr" => self.edge = Edge::Cell(1),
            "clbrdrb" => self.edge = Edge::Cell(2),
            "clbrdrl" => self.edge = Edge::Cell(3),
            "trbrdrt" => self.edge = Edge::Row(0),
            "trbrdrr" => self.edge = Edge::Row(1),
            "trbrdrb" => self.edge = Edge::Row(2),
            "trbrdrl" => self.edge = Edge::Row(3),
            "trbrdrh" => self.edge = Edge::Row(4),
            "trbrdrv" => self.edge = Edge::Row(5),
            "chbrdr" | "pgbrdrt" | "pgbrdrb" | "pgbrdrl" | "pgbrdrr" => self.edge = Edge::None,
            "brdrs" | "brdrdb" | "brdrdot" | "brdrdash" | "brdrdashsm" | "brdrdashd" | "brdrdashdd" | "brdrhair" | "brdrth" | "brdrtriple" | "brdrtnthsg" | "brdrthtnsg" | "brdrtnthtnsg" | "brdrtnthmg" | "brdrthtnmg" | "brdrtnthlg"
            | "brdrthtnlg" | "brdrwavy" | "brdrwavydb" | "brdremboss" | "brdrengrave" | "brdroutset" | "brdrinset" | "brdrsh" | "brdrframe" => {
                let kind = match w {
                    "brdrdb" | "brdrwavydb" => "double",
                    "brdrtriple" | "brdrtnthtnsg" => "triple",
                    "brdrtnthsg" | "brdrtnthmg" | "brdrtnthlg" => "thinThickSmallGap",
                    "brdrthtnsg" | "brdrthtnmg" | "brdrthtnlg" => "thickThinSmallGap",
                    "brdrdot" => "dotted",
                    "brdrdash" | "brdrdashsm" | "brdrdashd" | "brdrdashdd" => "dashed",
                    _ => "single",
                };
                let width = if w == "brdrth" { 1.5 } else { 0.5 };
                self.border(st, |l| *l = Some(Line { kind, width, ..l.unwrap_or(Line::single(0.5, [0; 3])) }));
            }
            "brdrnone" | "brdrnil" => self.border(st, |l| *l = None),
            "brdrw" => self.border(st, |l| if let Some(l) = l { l.width = v * TW }),
            "brsp" => self.border(st, |l| if let Some(l) = l { l.space = v * TW }),
            "brdrcf" => {
                let c = self.color(n).unwrap_or([0; 3]);
                self.border(st, |l| if let Some(l) = l { l.color = c });
            }
            // Tables
            "trowd" => self.row = RowDef::default(),
            "trgaph" => self.row.gap = v * TW,
            "trleft" => self.row.left = v * TW,
            "trrh" => self.row.height = n.filter(|n| *n != 0).map(|n| (n.abs() as f32 * TW, n < 0)),
            "trhdr" => self.row.header = true,
            "trkeep" => self.row.cant_split = true,
            "trqc" => self.row.align = "center",
            "trqr" => self.row.align = "right",
            "rtlrow" => self.row.rtl = true,
            "trpaddt" => self.row.pad[0] = Some(v * TW),
            "trpaddr" => self.row.pad[1] = Some(v * TW),
            "trpaddb" => self.row.pad[2] = Some(v * TW),
            "trpaddl" => self.row.pad[3] = Some(v * TW),
            "clpadt" | "clpadr" | "clpadb" | "clpadl" => {
                // Left and top are each other's names here in files by Word.
                let i = match w { "clpadt" => 3, "clpadr" => 1, "clpadb" => 2, _ => 0 };
                let gap = self.row.gap;
                let pad = self.row.pad;
                let p = self.row.next.cell.pad.get_or_insert([pad[0].unwrap_or(0.0), pad[1].unwrap_or(gap), pad[2].unwrap_or(0.0), pad[3].unwrap_or(gap)]);
                p[i] = v * TW;
            }
            "clcbpat" => self.row.next.cell.shade = self.color(n),
            "clvmgf" => self.row.next.cell.merge = Some(true),
            "clvmrg" => self.row.next.cell.merge = Some(false),
            "clmrg" => self.row.next.joined = true,
            "clvertalt" => self.row.next.cell.valign = "top",
            "clvertalc" => self.row.next.cell.valign = "center",
            "clvertalb" => self.row.next.cell.valign = "bottom",
            "cltxbtlr" => self.row.next.cell.turn = "btLr",
            "cltxtbrl" | "cltxtbrlv" => self.row.next.cell.turn = "tbRl",
            "cellx" => {
                let mut c = std::mem::take(&mut self.row.next);
                c.right = v * TW;
                if self.row.cells.len() < 1000 {
                    self.row.cells.push(c);
                }
            }
            "cell" => self.end_cell(st, 1),
            "nestcell" => self.end_cell(st, st.level.max(2)),
            "row" => self.end_row(1),
            "nestrow" => self.end_row(self.tables.len().max(2)),
            // Sections
            "sect" => {
                if self.word.in_para() {
                    self.end_para(st);
                }
                self.leave(0);
                self.finish_section();
                let s = self.section.clone();
                self.word.section(&s);
                (self.section.headers, self.section.footers) = ([None; 3], [None; 3]);
            }
            "sectd" => {
                let (h, f) = (self.section.headers, self.section.footers);
                self.section = Section { headers: h, footers: f, ..self.paper.clone() };
                self.columns = (1, 36.0, Vec::new());
            }
            "paperw" => self.both(|s| s.width = v * TW),
            "paperh" => self.both(|s| s.height = v * TW),
            "margl" => self.both(|s| s.margin[3] = v * TW),
            "margr" => self.both(|s| s.margin[1] = v * TW),
            "margt" => self.both(|s| s.margin[0] = v * TW),
            "margb" => self.both(|s| s.margin[2] = v * TW),
            "gutter" => self.both(|s| s.margin[3] += v * TW),
            "facingp" => self.word.even_odd = true,
            "htmautsp" => self.word.add_spaces = false,
            "spltpgpar" => self.word.split_breaks = true,
            "pgwsxn" => self.section.width = v * TW,
            "pghsxn" => self.section.height = v * TW,
            "marglsxn" => self.section.margin[3] = v * TW,
            "margrsxn" => self.section.margin[1] = v * TW,
            "margtsxn" => self.section.margin[0] = v * TW,
            "margbsxn" => self.section.margin[2] = v * TW,
            "guttersxn" => self.section.margin[3] += v * TW,
            "headery" => self.section.header = v * TW,
            "footery" => self.section.footer = v * TW,
            "titlepg" => self.section.title = true,
            "sbknone" => self.section.start = "continuous",
            "sbkpage" => self.section.start = "nextPage",
            "sbkcol" => self.section.start = "nextColumn",
            "sbkeven" => self.section.start = "evenPage",
            "sbkodd" => self.section.start = "oddPage",
            "pgnstart" | "pgnstarts" => self.columns.0 = { self.section.first_number = n; self.columns.0 },
            "pgncont" => self.section.first_number = None,
            "pgnlcrm" => self.section.number_format = "lowerRoman",
            "pgnucrm" => self.section.number_format = "upperRoman",
            "pgnlcltr" => self.section.number_format = "lowerLetter",
            "pgnucltr" => self.section.number_format = "upperLetter",
            "vertalc" => self.section.valign = "center",
            "vertalb" => self.section.valign = "bottom",
            "cols" => self.columns.0 = n.unwrap_or(1).clamp(1, 45) as usize,
            "colsx" => self.columns.1 = v * TW,
            "colno" => self.col = n.unwrap_or(1).clamp(1, 45) as usize - 1,
            "colw" | "colsr" => {
                let i = self.col;
                if self.columns.2.len() <= i {
                    self.columns.2.resize(i + 1, (72.0, 0.0));
                }
                *(if w == "colw" { &mut self.columns.2[i].0 } else { &mut self.columns.2[i].1 }) = v * TW;
            }
            "linebetcol" => self.section.col_line = true,
            _ => {
                let _ = depth;
            }
        }
    }

    fn both(&mut self, f: impl Fn(&mut Section)) {
        f(&mut self.paper);
        f(&mut self.section);
    }

    fn finish_section(&mut self) {
        let (n, gap, own) = &self.columns;
        self.section.columns = if *n < 2 {
            Vec::new()
        } else if own.len() == *n {
            own.clone()
        } else {
            let w = (self.section.width - self.section.margin[1] - self.section.margin[3] - gap * (*n - 1) as f32) / *n as f32;
            vec![(w.max(5.0), *gap); *n]
        };
    }

    fn border(&mut self, st: &mut State, f: impl Fn(&mut Option<Line>)) {
        match self.edge {
            Edge::Para(i) => f(&mut st.p.borders[i]),
            Edge::AllPara => st.p.borders[..4].iter_mut().for_each(f),
            Edge::Cell(i) => f(&mut self.row.next.cell.borders[i]),
            Edge::Row(i) => f(&mut self.row.borders[i]),
            Edge::None => {}
        }
    }
}

/// A row's definition with the text of its cells.
fn edge_row(d: RowDef, texts: Vec<String>) -> EdgeRow {
    let mut cells: Vec<(f32, Cell)> = Vec::with_capacity(texts.len());
    let mut texts = texts.into_iter();
    let last = d.cells.len().saturating_sub(1);
    let mut x = d.left;
    for (i, c) in d.cells.iter().enumerate() {
        let content = texts.next().unwrap_or_default();
        if c.joined {
            if let Some(l) = cells.last_mut() {
                l.0 = c.right;
                l.1.borders[1] = c.cell.borders[1].or(l.1.borders[1]);
                x = c.right;
                continue;
            }
        }
        // What the row says for all its cells.
        let mut b = c.cell.borders;
        let usual = [d.borders[if i == 0 { 0 } else { 0 }], d.borders[if i == last { 1 } else { 5 }], d.borders[2], d.borders[if i == 0 { 3 } else { 5 }]];
        for (b, u) in b.iter_mut().zip(usual) {
            *b = b.or(u);
        }
        let right = c.right.max(x + 1.0);
        cells.push((right, Cell { content, borders: b, ..c.cell.clone() }));
        x = right;
    }
    // More cells than were described.
    for content in texts {
        x += 72.0;
        cells.push((x, Cell { content, ..Cell::default() }));
    }
    EdgeRow { left: d.left, cells, height: d.height, header: d.header, cant_split: d.cant_split }
}

#[cfg(test)]
mod tests {
    use crate::AnyDocument;

    fn open(s: &str) -> AnyDocument {
        AnyDocument::from_bytes(s.as_bytes().to_vec(), "rtf").unwrap()
    }

    #[test]
    fn text_in_code_pages_and_unicode() {
        let d = open(r"{\rtf1\ansi\ansicpg1251{\fonttbl{\f0\fcharset204 Arial;}{\f1\fcharset238 Arial;}}\f0\'cf\'f0\'e8\'e2\'e5\'f2 \f1\'b3 \u26085?\uc2\u-10179\'3f\'3f\u-8704\'3f\'3f.\par{\*\unknown gone}\b two\b0\line three}");
        let t = d.text(0);
        assert!(t.starts_with("Привет ł 日😀."), "{t}");
        assert!(t.contains("two\nthree") && !t.contains("gone"), "{t}");
    }

    #[test]
    fn tables_fields_notes_and_sections() {
        let d = open(
            r"{\rtf1{\header Page {\field{\*\fldinst PAGE}{\fldrslt 9}}\par}\trowd\cellx2000\cellx5000\pard\intbl a\cell b\cell\row
            \trowd\cellx5000\pard\intbl wide\par\itap2 in\nestcell{\*\nesttableprops\trowd\cellx900\nestrow}\itap1\cell\row\pard after{\super\chftn{\footnote\chftn  the note}}\sect\sectd\pgwsxn5000\pghsxn8000 next}",
        );
        assert_eq!(d.page_count(), 2);
        assert_eq!(d.page_size(1), (250.0, 400.0));
        let t = d.text(0);
        assert!(t.starts_with("Page 1\na\tb\nwide\nin\nafter1"), "{t}");
        assert!(t.trim_end().ends_with("1 the note"), "{t}");
        assert!(d.text(1).starts_with("Page 2\nnext"), "{}", d.text(1));
    }

    #[test]
    fn deleted_paragraphs() {
        let d = open(r"{\rtf1\pard one\par{\deleted gone\par}two\par}");
        assert_eq!(d.text(0).trim_end(), "one\ntwo");
    }
}
