//! Paragraph layout: styled text, tabs, inline objects and breaks become
//! positioned lines.

use super::bidi;
use super::draw::Draw;
use super::extras::{CROSSED, EMPTY};
use super::fonts::{symbol_char, Face, Fonts};
use crate::font::shape::{is_complex, is_ignored, is_mark, script_of};
use std::sync::Arc;

#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub enum Caps {
    #[default]
    None,
    All,
    Small,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Underline {
    Single,
    Double,
    Thick,
    Dotted,
    Dashed,
    Wave,
}

/// Formatting of characters, ready to draw.
#[derive(Clone)]
pub struct CharStyle {
    pub face: Arc<Face>,
    /// For East Asian and for right-to-left characters.
    pub east: Arc<Face>,
    pub complex: Arc<Face>,
    /// The family is a symbol font with its own character codes.
    pub symbol: Option<Arc<str>>,
    pub serif: bool,
    pub size: f32,
    pub color: [u8; 3],
    /// Opacity.
    pub alpha: f32,
    pub underline: Option<Underline>,
    pub underline_color: Option<[u8; 3]>,
    /// Number of strike-through lines.
    pub strike: u8,
    pub caps: Caps,
    /// Highlight or shading behind the text.
    pub back: Option<[u8; 3]>,
    /// Raised above the baseline by this much.
    pub rise: f32,
    pub spacing: f32,
    /// Horizontal scale.
    pub stretch: f32,
    /// Where it leads: an address, or `#` and the name of a [`Spot`].
    pub link: Option<Arc<str>>,
    /// The form field that it is the value of.
    pub field: Option<Arc<super::extras::Control>>,
    /// Changed since the last version.
    pub changed: bool,
}

/// A place that links or the outline refer to.
#[derive(Clone, Debug, PartialEq)]
pub enum Spot {
    Name(Arc<str>),
    /// A heading of a level (from 1).
    Heading(u8, Arc<str>),
}

impl CharStyle {
    pub fn plain(fonts: &Fonts, family: &str, size: f32) -> CharStyle {
        let face = fonts.face(family, false, false);
        CharStyle {
            east: face.clone(),
            complex: face.clone(),
            face,
            symbol: None,
            serif: false,
            size,
            color: [0; 3],
            alpha: 1.0,
            underline: None,
            underline_color: None,
            strike: 0,
            caps: Caps::None,
            back: None,
            rise: 0.0,
            spacing: 0.0,
            stretch: 1.0,
            link: None,
            field: None,
            changed: false,
        }
    }
}

/// What a paragraph consists of.
#[derive(Clone)]
pub enum Piece {
    Text(Arc<CharStyle>, String),
    Tab(Arc<CharStyle>),
    /// A line break; what comes after goes on.
    Break(Arc<CharStyle>),
    /// Something that takes room in the line, standing on the baseline (or
    /// reaching `depth` below it).
    Object { w: f32, h: f32, depth: f32, draws: Arc<Vec<Draw>> },
    /// A place to remember: where an anchored object or a note belongs.
    Mark(u32),
}

#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub enum Align {
    #[default]
    Left,
    Center,
    Right,
    Justify,
    /// Justified, the last line too.
    Distribute,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Spacing {
    /// Times the height of the fonts.
    Times(f32),
    AtLeast(f32),
    Exactly(f32),
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum TabAlign {
    Left,
    Center,
    Right,
    Decimal,
    Bar,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Tab {
    pub at: f32,
    pub align: TabAlign,
    pub leader: Option<char>,
}

/// The part of a paragraph's formatting that decides where its lines go.
#[derive(Clone, Debug)]
pub struct LineStyle {
    pub align: Align,
    /// Indents; `first` is added to the first line's.
    pub left: f32,
    pub right: f32,
    pub first: f32,
    pub line: Spacing,
    pub tabs: Vec<Tab>,
    /// Distance of the default tab stops.
    pub tab: f32,
    pub rtl: bool,
    /// No line breaks except those in the text.
    pub nowrap: bool,
    /// The room fonts ask for between lines is above each line, as in Word,
    /// not below it.
    pub gap_above: bool,
}

impl LineStyle {
    /// The tab stop after `x`; the end of a hanging indent is one, too.
    fn stop(&self, x: f32) -> Option<Tab> {
        let stop = self.tabs.iter().filter(|t| t.align != TabAlign::Bar && t.at > x + 0.01).min_by(|a, b| a.at.total_cmp(&b.at)).copied();
        let hang = (self.first < 0.0 && self.left > x + 0.01).then_some(Tab { at: self.left, align: TabAlign::Left, leader: None });
        match (stop, hang) {
            (Some(t), Some(h)) => Some(if h.at < t.at { h } else { t }),
            (t, h) => t.or(h),
        }
    }
}

impl Default for LineStyle {
    fn default() -> Self {
        LineStyle { align: Align::Left, left: 0.0, right: 0.0, first: 0.0, line: Spacing::Times(1.0), tabs: Vec::new(), tab: 36.0, rtl: false, nowrap: false, gap_above: false }
    }
}

/// A glyph, how far it is to the right of where its text starts and above
/// the baseline, and the code that the font has for what it shows.
pub type Glyph = (u32, f32, f32, u32);

/// Glyphs of one style in a line.
#[derive(Clone)]
pub struct Frag {
    /// From the line's left edge, and the baseline's rise.
    pub x: f32,
    pub width: f32,
    pub face: Arc<Face>,
    pub style: Arc<CharStyle>,
    pub size: f32,
    pub glyphs: Vec<Glyph>,
    pub text: String,
}

#[derive(Clone, Default)]
pub struct Line {
    /// Left edge and right edge it was set between.
    pub x0: f32,
    pub x1: f32,
    pub height: f32,
    /// Baseline below the top.
    pub base: f32,
    /// How much of the height is only room before the next line, which need
    /// not fit on the page.
    pub spare: f32,
    /// Where what is in the line starts, and how wide it is.
    pub left: f32,
    #[cfg_attr(not(test), allow(dead_code))]
    pub width: f32,
    pub frags: Vec<Frag>,
    /// Objects: offset of the bottom-left corner from the line's left edge
    /// and baseline (down).
    pub objects: Vec<(f32, f32, Arc<Vec<Draw>>)>,
    pub marks: Vec<u32>,
    /// Ends with a line break or the paragraph.
    pub hard: bool,
    /// Where the next line starts.
    pub end: usize,
}

/// One character, object or mark while a paragraph is laid out.
#[derive(Clone)]
struct Cell {
    c: char,
    kind: Kind,
    face: u16,
    style: u16,
    gid: u32,
    adv: f32,
    size: f32,
    level: u8,
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Glyph,
    Space,
    Tab,
    Break,
    Object(u32),
    Mark(u32),
}

/// A paragraph measured and ready to be broken into lines, again and again
/// if need be.
pub struct Shaped {
    cells: Vec<Cell>,
    /// Whether a line may end after the cell.
    breaks: Vec<bool>,
    faces: Vec<Arc<Face>>,
    styles: Vec<Arc<CharStyle>>,
    objects: Vec<(f32, f32, f32, Arc<Vec<Draw>>)>,
    /// The style of the paragraph's end, which gives an empty line its height.
    end: Arc<CharStyle>,
    bidi: bool,
    /// The glyphs of letters that depend on those around them.
    clusters: Vec<Vec<Glyph>>,
}

/// In the place of a cell's glyph: the rest is the number of a cluster.
const CLUSTER: u32 = 1 << 31;

fn cjk(c: char) -> bool {
    matches!(c as u32, 0x2E80..=0x9FFF | 0xAC00..=0xD7AF | 0xF900..=0xFAFF | 0xFE30..=0xFE4F | 0xFF00..=0xFFEF | 0x20000..=0x3FFFF)
}

/// Characters that do not start a line, and that do not end one, in East
/// Asian text.
fn no_start(c: char) -> bool {
    "、。，．・：；？！゛゜ヽヾゝゞ々ー）］｝〕〉》」』】°′″℃￠％‰ぁぃぅぇぉっゃゅょゎァィゥェォッャュョヮヵヶ,.:;?!)]}%’”»".contains(c)
}

fn no_end(c: char) -> bool {
    "（［｛〔〈《「『【￥＄([{‘“«".contains(c)
}

impl Shaped {
    pub fn new(fonts: &Fonts, pieces: &[Piece], end: &Arc<CharStyle>, rtl: bool) -> Shaped {
        let count = pieces.iter().map(|p| if let Piece::Text(_, t) = p { t.len() } else { 1 }).sum();
        let mut s = Shaped { cells: Vec::with_capacity(count), breaks: Vec::new(), faces: Vec::new(), styles: Vec::new(), objects: Vec::new(), end: end.clone(), bidi: rtl, clusters: Vec::new() };
        s.bidi |= pieces.iter().any(|p| matches!(p, Piece::Text(_, t) if !t.is_ascii() && bidi::has_rtl(t)));
        for p in pieces {
            match p {
                Piece::Text(st, t) => s.add_text(fonts, st, t),
                Piece::Tab(st) => s.add(st, Kind::Tab, '\t'),
                Piece::Break(st) => s.add(st, Kind::Break, '\n'),
                Piece::Object { w, h, depth, draws } => {
                    s.objects.push((*w, *h, *depth, draws.clone()));
                    let k = Kind::Object(s.objects.len() as u32 - 1);
                    let end = s.end.clone();
                    s.add(&end, k, '\u{FFFC}');
                    s.cells.last_mut().unwrap().adv = *w;
                }
                Piece::Mark(id) => {
                    let end = s.end.clone();
                    s.add(&end, Kind::Mark(*id), '\u{200B}');
                }
            }
        }
        if s.bidi {
            let text: Vec<char> = s.cells.iter().map(|c| c.c).collect();
            for (c, l) in s.cells.iter_mut().zip(bidi::levels(&text, rtl)) {
                c.level = l;
                if l & 1 == 1 && c.kind == Kind::Glyph {
                    let m = bidi::mirrored(c.c);
                    if m != c.c {
                        if let Some((g, a)) = s.faces[c.face as usize].glyph(m) {
                            (c.gid, c.adv) = (g, a * c.size);
                        }
                    }
                }
            }
        }
        s.join();
        s.find_breaks();
        s
    }

    /// Finds letters that depend on those around them (of Arabic, of the
    /// scripts of India and the like), to be shaped together.
    fn join(&mut self) {
        // The stroke that makes Arabic words longer joins, too.
        let joins = |c: char| is_complex(c) || c == '\u{640}';
        let mut i = 0;
        while i < self.cells.len() {
            let a = self.cells[i].clone();
            i += 1;
            if a.kind != Kind::Glyph || (a.c as u32) < 0x590 || !joins(a.c) {
                continue;
            }
            let from = i - 1;
            let mut script = script_of(a.c);
            while let Some(c) = self.cells.get_mut(i).filter(|c| c.kind == Kind::Glyph && c.style == a.style && c.size == a.size) {
                if matches!(c.c, '\u{200C}' | '\u{200D}') {
                    c.level = a.level;
                } else if c.face != a.face || c.level != a.level || !is_mark(c.c as u32) && !(joins(c.c) && (script.is_none() || c.c == '\u{640}' || script_of(c.c) == script)) {
                    break;
                }
                script = script.or(script_of(c.c));
                i += 1;
            }
            self.shape(from..i);
        }
    }

    fn shape(&mut self, r: std::ops::Range<usize>) {
        let cells = &mut self.cells[r];
        let (face, st) = (&self.faces[cells[0].face as usize], &self.styles[cells[0].style as usize]);
        let (size, rtl) = (cells[0].size, cells[0].level & 1 == 1);
        let text: Vec<char> = cells.iter().map(|c| c.c).collect();
        let features: &[_] = if st.spacing != 0.0 { &[(*b"liga", 0), (*b"clig", 0)] } else { &[] };
        let mut g = face.shape(&text, rtl, *b"dflt", features);
        if rtl {
            g.sort_by_key(|g| g.cluster);
        }
        if g.len() == text.len() && g.iter().zip(cells.iter()).all(|(g, c)| g.gid == c.gid && g.dx == 0.0 && g.dy == 0.0) {
            // The font does not know how to join them, but may have the
            // joined forms as characters.
            let mut forms = text.clone();
            bidi::shape_arabic(&mut forms);
            let mut last = false;
            for (c, f) in cells.iter_mut().zip(forms).filter(|(c, f)| c.c != *f) {
                if f == '\u{200D}' {
                    // The alef that is in the lam before it.
                    if last {
                        (c.c, c.gid, c.adv) = (f, 0, 0.0);
                    }
                    continue;
                }
                let found = face.glyph(f);
                last = found.is_some();
                if let Some((g, a)) = found {
                    (c.c, c.gid, c.adv) = (f, g, a * size * st.stretch + st.spacing);
                }
            }
            return;
        }
        let wide = size * st.stretch;
        let (mut i, mut first) = (0, 0);
        while first < text.len() {
            // The glyphs of the characters from here to the next with some.
            let n = g[i..].iter().take_while(|g| g.cluster as usize <= first).count();
            let next = g.get(i + n).map_or(text.len(), |g| g.cluster as usize).clamp(first + 1, text.len());
            let source: Vec<char> = text[first..next].iter().filter(|c| !is_ignored(**c as u32)).copied().collect();
            let mut put = Vec::with_capacity(n);
            let mut x = 0.0;
            let mut one = |k: usize| {
                let q = &g[i + k];
                // Each glyph stands for a character, the last for all that
                // are left.
                let rest = source.get(k..if k + 1 == n { source.len().max(k) } else { k + 1 }).unwrap_or(&[]);
                if q.gid != u32::MAX && q.gid != 0 {
                    let code = if rest.is_empty() { 0 } else { face.font.cluster(&rest.iter().collect::<String>()) };
                    put.push((q.gid, x + q.dx * wide, q.dy * size, code));
                }
                x += q.adv * wide;
            };
            // Marks come before their letter from right to left.
            if rtl { (0..n).rev().for_each(&mut one) } else { (0..n).for_each(&mut one) }
            for c in &mut cells[first..next] {
                (c.gid, c.adv) = (0, 0.0);
            }
            cells[first].adv = if source.is_empty() { x } else { x + st.spacing };
            if !put.is_empty() {
                cells[first].gid = CLUSTER | self.clusters.len() as u32;
                self.clusters.push(put);
            }
            (i, first) = (i + n, next);
        }
    }

    fn style_index(&mut self, st: &Arc<CharStyle>) -> u16 {
        if let Some(i) = self.styles.iter().rposition(|s| Arc::ptr_eq(s, st)) {
            return i as u16;
        }
        self.styles.push(st.clone());
        (self.styles.len() - 1).min(65535) as u16
    }

    fn face_index(&mut self, f: &Arc<Face>) -> u16 {
        if let Some(i) = self.faces.iter().rposition(|s| Arc::ptr_eq(s, f)) {
            return i as u16;
        }
        self.faces.push(f.clone());
        (self.faces.len() - 1).min(65535) as u16
    }

    fn add(&mut self, st: &Arc<CharStyle>, kind: Kind, c: char) {
        let style = self.style_index(st);
        let face = self.face_index(&st.face);
        self.cells.push(Cell { c, kind, face, style, gid: 0, adv: 0.0, size: st.size, level: 0 });
    }

    fn add_text(&mut self, fonts: &Fonts, st: &Arc<CharStyle>, text: &str) {
        let style = self.style_index(st);
        let main = self.face_index(&st.face);
        let mut chars: Vec<char>;
        // Plain text goes straight to the font's table.
        if st.symbol.is_none() && st.caps == Caps::None {
            self.cells.reserve(text.len());
            for c in text.chars() {
                self.push_char(fonts, st, style, main, c, st.size);
            }
            return;
        }
        chars = text.chars().collect();
        if let Some(f) = &st.symbol {
            for c in chars.iter_mut() {
                *c = symbol_char(f, *c).unwrap_or(*c);
            }
        }
        for c in chars {
            match st.caps {
                Caps::None => self.push_char(fonts, st, style, main, c, st.size),
                caps => {
                    let small = caps == Caps::Small && c.is_lowercase();
                    for u in c.to_uppercase() {
                        self.push_char(fonts, st, style, main, u, if small { st.size * 0.8 } else { st.size });
                    }
                }
            }
        }
    }

    fn push_char(&mut self, fonts: &Fonts, st: &Arc<CharStyle>, style: u16, main: u16, c: char, size: f32) {
        let mut cell = Cell { c, kind: Kind::Glyph, face: main, style, gid: 0, adv: 0.0, size, level: 0 };
        match c {
            ' ' | '\u{2002}'..='\u{2006}' | '\u{2008}'..='\u{200A}' => cell.kind = Kind::Space,
            '\t' => cell.kind = Kind::Tab,
            '\n' | '\u{B}' | '\u{2028}' => cell.kind = Kind::Break,
            '\r' => return,
            // Invisible: joiners, marks, variation selectors, soft hyphens.
            '\u{200B}'..='\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2060}'..='\u{2064}' | '\u{FE00}'..='\u{FE0F}' | '\u{FEFF}' | '\u{AD}' | '\0'..='\u{1F}' => {
                self.cells.push(cell);
                return;
            }
            _ => {}
        }
        if matches!(cell.kind, Kind::Tab | Kind::Break) {
            self.cells.push(cell);
            return;
        }
        let pick = match c as u32 {
            0..=0x58F => &st.face,
            0x590..=0x8FF | 0xFB1D..=0xFDFF | 0xFE70..=0xFEFC => &st.complex,
            _ if cjk(c) => &st.east,
            _ => &st.face,
        };
        let shown = if c == '\u{A0}' || c == '\u{202F}' { ' ' } else if c == '\u{2011}' { '-' } else { c };
        let found = match pick.glyph(shown) {
            Some((g, a)) => Some((if Arc::ptr_eq(pick, &st.face) { main } else { self.face_index(pick) }, g, a)),
            None => {
                let alt = bidi::unshaped(shown).unwrap_or(shown);
                fonts.glyph(pick, shown, st.serif).or_else(|| fonts.glyph(pick, alt, st.serif)).map(|(f, g, a)| (self.face_index(&f), g, a))
            }
        };
        match found {
            Some((f, g, a)) => {
                cell.face = f;
                cell.gid = g;
                cell.adv = a * size * st.stretch + st.spacing;
            }
            None if cell.kind == Kind::Space => cell.adv = size * 0.25,
            None => cell.adv = size * 0.5,
        }
        self.cells.push(cell);
    }

    fn find_breaks(&mut self) {
        let n = self.cells.len();
        self.breaks = vec![false; n];
        for i in 0..n {
            let (c, k) = (self.cells[i].c, self.cells[i].kind);
            let next = self.cells[i + 1..].iter().find(|c| !matches!(c.kind, Kind::Mark(_)));
            self.breaks[i] = match k {
                Kind::Space | Kind::Tab | Kind::Break => true,
                Kind::Object(_) => next.is_none_or(|n| !no_start(n.c) && n.c != '\u{A0}'),
                Kind::Mark(_) => false,
                Kind::Glyph => {
                    let Some(next) = next else { continue };
                    match c {
                        '\u{200B}' | '\u{AD}' => true,
                        '-' | '‐' | '–' | '—' => next.kind == Kind::Glyph && (i > 0 && self.cells[i - 1].kind == Kind::Glyph) && !next.c.is_ascii_digit() && !no_start(next.c) && next.c != c,
                        _ if cjk(c) || cjk(next.c) && next.kind == Kind::Glyph => !no_end(c) && !no_start(next.c) && c != '\u{A0}' && next.c != '\u{A0}' && (cjk(c) || !no_start(c) || c.is_ascii()),
                        _ => matches!(next.kind, Kind::Object(_)) && c != '\u{A0}' && !no_end(c),
                    }
                }
            };
        }
    }

    /// Lets lines end only between Korean words, not within them.
    pub fn keep_words(mut self) -> Shaped {
        let hangul = |c: char| matches!(c as u32, 0x1100..=0x11FF | 0x3131..=0x318E | 0xAC00..=0xD7AF);
        for i in 1..self.cells.len() {
            let (a, b) = (&self.cells[i - 1], &self.cells[i]);
            if self.breaks[i - 1] && a.kind == Kind::Glyph && b.kind == Kind::Glyph && (hangul(a.c) && (hangul(b.c) || b.c.is_ascii()) || hangul(b.c) && a.c.is_ascii_alphanumeric()) {
                self.breaks[i - 1] = false;
            }
        }
        self
    }

    pub fn is_empty(&self) -> bool {
        self.cells.iter().all(|c| matches!(c.kind, Kind::Mark(_)))
    }

    /// Widest unbreakable part, and the width without wrapping.
    pub fn widths(&self) -> (f32, f32) {
        let (mut min, mut max, mut word, mut line) = (0f32, 0f32, 0f32, 0f32);
        for (c, &b) in self.cells.iter().zip(&self.breaks) {
            match c.kind {
                Kind::Break => {
                    max = max.max(line);
                    (line, word) = (0.0, 0.0);
                    continue;
                }
                Kind::Tab => line += 36.0,
                _ => line += c.adv,
            }
            if c.kind != Kind::Space {
                word += c.adv;
            }
            min = min.max(word);
            max = max.max(line);
            if b {
                word = 0.0;
            }
        }
        (min, max)
    }

    /// Breaks into lines. `edges(y, height)` gives the left and right edge of
    /// a line at `y` below the paragraph's top, and may move it down.
    pub fn lines(&self, ls: &LineStyle, edges: &mut dyn FnMut(f32, f32) -> (f32, f32, f32)) -> Vec<Line> {
        self.lines_from(ls, 0, edges)
    }

    /// The lines after one that ended at `from` ([`Line::end`]).
    pub fn lines_from(&self, ls: &LineStyle, from: usize, edges: &mut dyn FnMut(f32, f32) -> (f32, f32, f32)) -> Vec<Line> {
        let mut out: Vec<Line> = Vec::new();
        let mut i = from;
        let mut y = 0.0;
        let n = self.cells.len();
        loop {
            let first = out.is_empty() && from == 0;
            let guess = self.line_height(ls, i, (i + 1).min(n)).0;
            let (x0, x1, down) = edges(y, guess);
            y += down;
            let (mut l0, mut l1) = (x0 + ls.left, x1 - ls.right);
            let indent = if first { ls.first } else { 0.0 };
            if ls.rtl {
                (l0, l1) = (x0 + ls.right, x1 - ls.left - indent);
            } else {
                l0 += indent;
            }
            let avail = (l1 - l0).max(1.0);
            let (end, tabs) = self.fill_line(ls, i, avail, if ls.rtl { 0.0 } else { l0 - x0 }, x1 - x0);
            let hard = end >= n || self.cells[end - 1].kind == Kind::Break;
            let mut line = self.place(ls, i..end, &tabs, l0, avail, hard && end >= n || hard);
            (line.x0, line.x1, line.end) = (x0, x1, end);
            if down > 0.0 {
                // The line was pushed below something.
                line.height += down;
                line.base += down;
            }
            y += line.height - down;
            out.push(line);
            i = end;
            if i >= n {
                // A break at the very end opens one more line.
                if n > 0 && self.cells[n - 1].kind == Kind::Break {
                    let (h, base, spare) = self.line_height(ls, n, n);
                    out.push(Line { x0, x1, left: x0 + ls.left, height: h, base, spare, hard: true, end: n, ..Line::default() });
                }
                return out;
            }
        }
    }

    /// Where the line from cell `i` ends, and the width of every tab in it.
    /// `at` is the distance of its start from where tab stops are counted.
    fn fill_line(&self, ls: &LineStyle, i: usize, avail: f32, at: f32, full: f32) -> (usize, Vec<f32>) {
        let n = self.cells.len();
        let mut tabs = Vec::new();
        let (mut x, mut k) = (0f32, i);
        // Last place to break: the end, and the number of tabs up to there.
        let mut last: Option<(usize, usize)> = None;
        while k < n {
            let c = &self.cells[k];
            match c.kind {
                Kind::Break => return (k + 1, tabs),
                Kind::Tab => {
                    let w = self.tab_width(ls, k, at + x, at + avail, full);
                    let Some(w) = w.filter(|w| x + w <= avail + 0.01 || k == i) else {
                        // No stop left in this line: the tab starts the next.
                        return (if k > i { k } else { k + 1 }, tabs);
                    };
                    tabs.push(w);
                    x += w;
                }
                Kind::Space => x += c.adv,
                _ => {
                    if x + c.adv > avail + 0.01 && x > 0.0 && !ls.nowrap {
                        if let Some((e, t)) = last {
                            tabs.truncate(t);
                            return (e, tabs);
                        }
                        // Nothing to break at: a long word is cut.
                        if c.adv > 0.0 {
                            return (k, tabs);
                        }
                    }
                    x += c.adv;
                }
            }
            k += 1;
            if self.breaks[k - 1] {
                last = Some((k, tabs.len()));
            }
        }
        (n, tabs)
    }

    /// Width of the tab at cell `k`, which starts at `x`; `None` when there
    /// is no stop before the right edge.
    fn tab_width(&self, ls: &LineStyle, k: usize, x: f32, right: f32, full: f32) -> Option<f32> {
        let (at, align) = match ls.stop(x) {
            Some(t) => (t.at, t.align),
            None => {
                let d = ls.tab.max(1.0);
                let after = ls.tabs.iter().map(|t| t.at).fold(0.0, f32::max).max(x);
                let mut at = ((after / d + 1e-3).floor() + 1.0) * d;
                if at <= x + 0.01 {
                    at += d;
                }
                if at > right + 0.01 {
                    return None;
                }
                (at, TabAlign::Left)
            }
        };
        let at = if align == TabAlign::Left { at } else { at.min(full.max(right)) };
        if align == TabAlign::Left {
            return Some(at - x);
        }
        // The text up to the next tab is placed at the stop.
        let (mut w, mut to_point) = (0.0, None);
        let mut last = 0.0;
        for c in &self.cells[k + 1..] {
            if matches!(c.kind, Kind::Tab | Kind::Break) {
                break;
            }
            if to_point.is_none() && align == TabAlign::Decimal && (c.c == '.' || c.c == ',') {
                to_point = Some(w);
            }
            w += c.adv;
            if c.kind != Kind::Space {
                last = w;
            }
        }
        let back = match align {
            TabAlign::Center => last / 2.0,
            TabAlign::Decimal => to_point.unwrap_or(last),
            _ => last,
        };
        Some((at - back - x).max(0.0))
    }

    /// Height of a line with these cells, its baseline and what of the height
    /// only keeps the next line away.
    fn line_height(&self, ls: &LineStyle, from: usize, to: usize) -> (f32, f32, f32) {
        let (mut up, mut down, mut gap) = (0f32, 0f32, 0f32);
        let (mut obj_up, mut obj_down) = (0f32, 0f32);
        let mut seen: Option<(u16, u16, f32)> = None;
        let mut any = false;
        let mut alone = false;
        let mut take = |f: &Face, st: &CharStyle, size: f32| {
            // Raised text counts, in its full size, with the line it is in.
            up = up.max(f.ascent * size + st.rise.max(0.0));
            down = down.max(f.descent * size - st.rise.min(0.0));
            gap = gap.max(f.gap * size);
        };
        for c in &self.cells[from..to] {
            match c.kind {
                Kind::Object(o) => {
                    let (_, h, d, _) = &self.objects[o as usize];
                    obj_up = obj_up.max(*h);
                    obj_down = obj_down.max(*d);
                }
                Kind::Mark(_) => {}
                _ => {
                    any = true;
                    let key = (c.face, c.style, c.size);
                    if seen != Some(key) {
                        seen = Some(key);
                        // Boxes to tick and symbols are as high as the font
                        // asked for, whatever font they come from.
                        let st = &self.styles[c.style as usize];
                        take(if matches!(c.c, EMPTY | CROSSED) || st.symbol.is_some() { &st.face } else { &self.faces[c.face as usize] }, st, c.size);
                    }
                }
            }
        }
        // The mark at the end of a paragraph counts, too.
        if any && to == self.cells.len() {
            take(&self.end.face, &self.end, self.end.size);
        }
        if !any && (obj_up == 0.0 || from == to) {
            take(&self.end.face, &self.end, self.end.size);
        } else if !any {
            // Objects only: of their text just its share of the spacing counts.
            alone = true;
            take(&self.end.face, &self.end, self.end.size);
        }
        let h = up + down + gap;
        match ls.line {
            Spacing::Times(f) => {
                // More room goes below the text, less is taken from above.
                let extra = h * (f - 1.0);
                let room = extra.max(0.0);
                if alone {
                    // Objects stand on the line and nothing is below them.
                    return (obj_up + obj_down + room, obj_up, room);
                }
                let (above, below) = if ls.gap_above { (up + gap, down) } else { (up, down + gap) };
                let base = (above + extra.min(0.0)).max(obj_up);
                (base + below.max(obj_down) + room, base, room)
            }
            Spacing::AtLeast(v) => {
                let up = (up + gap).max(obj_up);
                let h = up + down.max(obj_down);
                (h.max(v), up + (v - h).max(0.0), 0.0)
            }
            Spacing::Exactly(v) => (v, v * 0.8, 0.0),
        }
    }

    fn place(&self, ls: &LineStyle, r: std::ops::Range<usize>, tabs: &[f32], x: f32, avail: f32, hard: bool) -> Line {
        let (height, base, spare) = self.line_height(ls, r.start, r.end);
        let cells = &self.cells[r.clone()];
        // Spaces at the end do not count.
        let used = cells.iter().rposition(|c| !matches!(c.kind, Kind::Space | Kind::Break | Kind::Mark(_))).map_or(0, |i| i + 1);
        let mut tab = tabs.iter();
        let mut width = 0.0;
        let adv: Vec<f32> = cells
            .iter()
            .enumerate()
            .map(|(i, c)| {
                let a = if c.kind == Kind::Tab { tab.next().copied().unwrap_or(0.0) } else { c.adv };
                if i < used {
                    width += a;
                }
                a
            })
            .collect();
        let slack = avail - width;
        let mut stretch = 0.0;
        let mut off = 0.0;
        let align = match (ls.align, ls.rtl) {
            // The sides swap in right-to-left paragraphs.
            (Align::Left, true) => Align::Right,
            (Align::Right, true) => Align::Left,
            (a, _) => a,
        };
        match align {
            Align::Center => off = slack / 2.0,
            Align::Right => off = slack,
            Align::Justify | Align::Distribute if slack > 0.0 && (align == Align::Distribute || !hard) => {
                // Spaces after the last tab are widened.
                let from = cells[..used].iter().rposition(|c| c.kind == Kind::Tab).map_or(0, |i| i + 1);
                let gaps = cells[from..used].iter().filter(|c| c.kind == Kind::Space).count();
                if gaps > 0 {
                    stretch = slack / gaps as f32;
                    width = avail;
                } else if ls.rtl {
                    off = slack;
                }
                return self.frags(cells, adv, used, (from, stretch), Line { height, base, spare, left: x + off, width, hard, ..Line::default() }, ls);
            }
            Align::Justify | Align::Distribute if ls.rtl => off = slack,
            _ => {}
        }
        self.frags(cells, adv, used, (0, 0.0), Line { height, base, spare, left: x + off, width, hard, ..Line::default() }, ls)
    }

    fn frags(&self, cells: &[Cell], mut adv: Vec<f32>, used: usize, (from, stretch): (usize, f32), mut line: Line, ls: &LineStyle) -> Line {
        if stretch != 0.0 {
            for i in from..used {
                if cells[i].kind == Kind::Space {
                    adv[i] += stretch;
                }
            }
        }
        for c in cells {
            if let Kind::Mark(id) = c.kind {
                line.marks.push(id);
            }
        }
        let mut pen = line.left;
        let mut cur: Option<(u16, u16, f32)> = None;
        let mut put = |i: usize, line: &mut Line| {
            let c = &cells[i];
            match c.kind {
                Kind::Glyph | Kind::Space => {
                    let key = (c.face, c.style, c.size);
                    if cur != Some(key) {
                        cur = Some(key);
                        line.frags.push(Frag {
                            x: pen,
                            width: 0.0,
                            face: self.faces[c.face as usize].clone(),
                            style: self.styles[c.style as usize].clone(),
                            size: c.size,
                            glyphs: Vec::new(),
                            text: String::new(),
                        });
                    }
                    let f = line.frags.last_mut().unwrap();
                    if c.gid & CLUSTER != 0 {
                        f.glyphs.extend(self.clusters[(c.gid ^ CLUSTER) as usize].iter().map(|g| (g.0, pen - f.x + g.1, g.2, g.3)));
                    } else if c.gid != 0 {
                        f.glyphs.push((c.gid, pen - f.x + f.face.inset(c.c) * c.size, 0.0, c.c as u32));
                    }
                    if c.c != '\u{200D}' {
                        f.text.push(c.c);
                    }
                    f.width = pen + adv[i] - f.x;
                }
                Kind::Tab => {
                    cur = None;
                    self.leader(ls, &cells[i], pen, adv[i], line);
                }
                Kind::Object(o) => {
                    cur = None;
                    let (_, _, depth, draws) = &self.objects[o as usize];
                    line.objects.push((pen, *depth, draws.clone()));
                }
                Kind::Break | Kind::Mark(_) => return,
            }
            pen += adv[i];
        };
        if self.bidi {
            let mut levels: Vec<u8> = cells[..used].iter().map(|c| c.level).collect();
            // Tabs keep the paragraph's direction.
            for (l, c) in levels.iter_mut().zip(cells) {
                if c.kind == Kind::Tab {
                    *l = ls.rtl as u8;
                }
            }
            for i in bidi::visual_order(&levels) {
                put(i, &mut line);
            }
        } else {
            for i in 0..used {
                put(i, &mut line);
            }
        }
        // A line broken at a soft hyphen shows it.
        if let Some(c) = cells[..used].last().filter(|c| c.c == '\u{AD}' && !line.hard) {
            if let (Some(f), Some((g, _))) = (line.frags.last_mut(), self.faces[c.face as usize].glyph('-')) {
                f.glyphs.push((g, f.width, 0.0, '-' as u32));
                f.text.push('-');
            }
        }
        line
    }

    /// A tab: its leader characters and, when underlined, its line.
    fn leader(&self, ls: &LineStyle, c: &Cell, x: f32, w: f32, line: &mut Line) {
        let style = &self.styles[c.style as usize];
        let leader = ls.stop(x - line.x0).and_then(|t| t.leader);
        let mut frag = Frag { x, width: w, face: style.face.clone(), style: style.clone(), size: style.size, glyphs: Vec::new(), text: "\t".into() };
        if let Some((l, (g, a))) = leader.and_then(|l| Some((l, style.face.glyph(l)?))) {
            let a = (a * style.size).max(0.5);
            // At multiples of their width, so that they line up.
            let mut p = (x / a).ceil() * a;
            while p + a <= x + w {
                frag.glyphs.push((g, p - x, 0.0, l as u32));
                p += a;
            }
        }
        line.frags.push(frag);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lines(text: &str, ls: &LineStyle, width: f32) -> Vec<Line> {
        let fonts = Fonts::new();
        let st = Arc::new(CharStyle::plain(&fonts, "Arial", 10.0));
        Shaped::new(&fonts, &[Piece::Text(st.clone(), text.into())], &st, ls.rtl).lines(ls, &mut |_, _| (0.0, width, 0.0))
    }

    fn text(l: &Line) -> String {
        l.frags.iter().map(|f| f.text.as_str()).collect()
    }

    /// Letters that depend on others: as many glyphs as the font makes of
    /// them, all of the text still there.
    #[test]
    fn joined_letters() {
        let one = |t: &str, rtl: bool| {
            let l = lines(t, &LineStyle { rtl, ..LineStyle::default() }, 500.0).remove(0);
            (l.frags.iter().map(|f| f.glyphs.len()).sum::<usize>(), l.width, text(&l), l.frags.iter().flat_map(|f| f.glyphs.iter().map(|g| g.0)).collect::<Vec<_>>())
        };
        // Alone and joined, also over a stroke, letters look different.
        let (alone, pair, long) = (one("ب", true), one("بب", true), one("بـب", true));
        if alone.0 == 0 {
            // No font here has them.
            return;
        }
        assert_eq!((alone.0, pair.0, long.0), (1, 2, 3));
        assert!(!pair.3.contains(&alone.3[0]) && pair.3.iter().all(|g| long.3.contains(g)), "{alone:?} {pair:?} {long:?}");
        assert_eq!(one("abc", false).0, 3);
        // Every line is as wide as its parts, wherever it is cut.
        for t in ["क्षत्रिय हिन्दी", "ที่นี่ น้ำ", "ក្មែរ", "السلام عليكم", "x\u{301}ـ\u{200D}\u{200C}"] {
            for w in [5.0, 20.0, 60.0] {
                let l = lines(t, &LineStyle::default(), w);
                assert_eq!(l.last().unwrap().end, t.chars().count(), "{t}");
            }
        }
    }

    #[test]
    fn wraps_at_spaces_and_cuts_long_words() {
        let l = lines("one two three four five six seven", &LineStyle::default(), 60.0);
        assert!(l.len() >= 3);
        assert!(l.iter().all(|l| l.width <= 60.1 && !text(l).ends_with(' ')));
        assert_eq!(l.iter().map(text).collect::<Vec<_>>().join(" "), "one two three four five six seven");
        let l = lines(&"w".repeat(40), &LineStyle::default(), 50.0);
        assert!(l.len() > 3 && l.iter().all(|l| l.width <= 50.1));
        assert_eq!(lines("", &LineStyle::default(), 50.0).len(), 1);
        assert_eq!(lines("a\nb\n", &LineStyle::default(), 50.0).len(), 3);
    }

    #[test]
    fn room_of_lines_as_in_word() {
        let wide = LineStyle { line: Spacing::Times(1.5), ..Default::default() };
        let (one, more) = (&lines("a", &LineStyle::default(), 50.0)[0], &lines("a", &wide, 50.0)[0]);
        assert!((more.height - 1.5 * one.height).abs() < 0.01 && more.base == one.base && one.spare == 0.0);
        assert!((more.spare - 0.5 * one.height).abs() < 0.01);
        // Nothing but a share of the spacing is below a picture.
        let fonts = Fonts::new();
        let st = Arc::new(CharStyle::plain(&fonts, "Arial", 10.0));
        let picture = [Piece::Object { w: 20.0, h: 100.0, depth: 0.0, draws: Arc::default() }];
        let height = |ls: &LineStyle| Shaped::new(&fonts, &picture, &st, false).lines(ls, &mut |_, _| (0.0, 50.0, 0.0))[0].height;
        assert_eq!(height(&LineStyle::default()), 100.0);
        assert!((height(&wide) - 100.0 - more.spare).abs() < 0.01);
    }

    #[test]
    fn alignment() {
        let w = lines("word", &LineStyle::default(), 100.0)[0].width;
        let at = |align| lines("word", &LineStyle { align, ..Default::default() }, 100.0)[0].left;
        assert_eq!(at(Align::Left), 0.0);
        assert!((at(Align::Right) - (100.0 - w)).abs() < 0.01);
        assert!((at(Align::Center) - (100.0 - w) / 2.0).abs() < 0.01);
        let l = lines("aaa bbb ccc ddd eee fff", &LineStyle { align: Align::Justify, ..Default::default() }, 60.0);
        let last = l[0].frags.last().unwrap();
        assert!((last.x + last.width - 60.0).abs() < 0.01);
        assert!(l.last().unwrap().width < 60.0);
    }

    #[test]
    fn tab_stops() {
        let tabs = vec![Tab { at: 50.0, align: TabAlign::Left, leader: None }, Tab { at: 90.0, align: TabAlign::Right, leader: Some('.') }];
        let l = lines("a\tb\tcc", &LineStyle { tabs, ..Default::default() }, 100.0);
        assert_eq!(l.len(), 1);
        let f = |s: &str| l[0].frags.iter().find(|f| f.text == s).unwrap();
        assert!((f("b").x - 50.0).abs() < 0.01);
        assert!((f("cc").x + f("cc").width - 90.0).abs() < 0.01);
        assert!(l[0].frags.iter().any(|f| f.text == "\t" && f.glyphs.len() > 3));
        // A hanging indent is a stop.
        let l = lines("1.\tx", &LineStyle { left: 20.0, first: -20.0, ..Default::default() }, 100.0);
        assert!((l[0].frags.last().unwrap().x - 20.0).abs() < 0.01);
    }

    #[test]
    fn line_spacing() {
        let h = |line| lines("x", &LineStyle { line, ..Default::default() }, 100.0)[0].height;
        let one = h(Spacing::Times(1.0));
        assert!((h(Spacing::Times(1.5)) - one * 1.5).abs() < 0.01);
        assert_eq!(h(Spacing::Exactly(7.0)), 7.0);
        assert_eq!(h(Spacing::AtLeast(30.0)), 30.0);
        assert!((h(Spacing::AtLeast(2.0)) - one).abs() < 0.01);
    }
}
