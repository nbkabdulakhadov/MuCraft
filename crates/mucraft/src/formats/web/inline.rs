//! Lines: text and what stands in it, broken where it may be, in the
//! order it is read, set on baselines.

use super::fonts::{Fonts, Set};
use super::layout::{Engine, Floats, Frag, Kid, What};
use super::style::*;
use super::tree::{Kind, Node};
use super::value::Size;
use crate::font::shape::{is_ignored, is_mark, script_of, Tag};
use crate::formats::office::bidi;
use crate::formats::office::fonts::Face;
use std::rc::Rc;
use std::sync::Arc;

/// Glyphs of one face and style, ready to be drawn.
#[derive(Clone)]
pub struct Run {
    pub face: Arc<Face>,
    pub size: f32,
    /// Glyph, place from the run's start and above its baseline, and what it
    /// stands for.
    pub glyphs: Vec<(u32, f32, f32, u32)>,
    /// How far the baseline is below the top of the line.
    pub base: f32,
    pub width: f32,
    pub text: String,
    pub set: Rc<Set>,
    /// Spaces at the end, which lines under the text leave out.
    pub tail: f32,
}

enum Piece<'n> {
    Text(Rc<Style>),
    Open(&'n Node),
    Close(&'n Node),
    Atom(&'n Node),
    /// Floats, and what is placed elsewhere.
    Out(&'n Node),
    Break(&'n Node),
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum End {
    /// A line does not end here, unless it must, or it may, or it does.
    No,
    Maybe,
    Yes,
    Hard,
}

#[derive(Clone)]
struct Cell {
    piece: u32,
    /// Its first character, and the glyphs.
    c: char,
    at: u32,
    glyphs: (u32, u32),
    adv: f32,
    end: End,
    space: bool,
    level: u8,
    face: u16,
    size: f32,
}

/// Text made ready for lines, whatever their width.
pub struct Content<'n> {
    pieces: Vec<Piece<'n>>,
    cells: Vec<Cell>,
    glyphs: Vec<(u32, f32, f32, f32, u32)>,
    faces: Vec<Arc<Face>>,
    chars: Vec<char>,
    style: Rc<Style>,
    bidi: bool,
}

const OBJECT: char = '\u{FFFC}';

fn cjk(c: char) -> bool {
    matches!(c as u32, 0x2E80..=0x9FFF | 0xA000..=0xA4CF | 0xAC00..=0xD7AF | 0xF900..=0xFAFF | 0xFE30..=0xFE4F | 0xFF00..=0xFFEF | 0x1F000..=0x1FAFF | 0x20000..=0x3FFFF)
}

/// Scripts without spaces between words.
fn unspaced(c: char) -> bool {
    matches!(c as u32, 0xE00..=0xEFF | 0x1000..=0x109F | 0x1780..=0x17FF | 0x1950..=0x19DF | 0x1A20..=0x1AAF)
}

fn no_start(c: char) -> bool {
    "、。，．・：；？！゛゜ヽヾゝゞ々ー）］｝〕〉》」』】°′″℃￠％‰ぁぃぅぇぉっゃゅょゎァィゥェォッャュョヮヵヶ,.:;?!)]}%’”»…‥".contains(c)
}

fn no_end(c: char) -> bool {
    "（［｛〔〈《「『【￥＄([{‘“«".contains(c)
}

/// Whether a line may end between two characters.
fn may_end(a: char, b: char, keep: bool) -> bool {
    if matches!(a, '\u{A0}' | '\u{2060}' | '\u{202F}' | '\u{200D}') || matches!(b, '\u{A0}' | '\u{2060}' | '\u{202F}' | '\u{200D}') || is_mark(b as u32) {
        return false;
    }
    if a == '\u{200B}' {
        return true;
    }
    if b == '\u{200B}' {
        return false;
    }
    if a == '\u{AD}' {
        return true;
    }
    if a == OBJECT || b == OBJECT {
        return !(a == OBJECT && no_start(b) && b != '…') && !(b == OBJECT && no_end(a));
    }
    match a {
        '-' | '\u{2010}' | '\u{2012}' | '\u{2013}' => return !b.is_ascii_digit() && !b.is_whitespace() && !no_start(b) && b != '-' && b != a,
        '\u{2014}' => return !no_start(b) && b != a,
        '?' => return b.is_alphanumeric(),
        _ => {}
    }
    if b == '\u{2014}' && a != b {
        return !no_end(a);
    }
    if cjk(a) || cjk(b) {
        if keep && cjk(a) && cjk(b) {
            return false;
        }
        return !no_end(a) && !no_start(b);
    }
    false
}

/// Spaces that other characters than the usual one are.
fn is_space(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\u{1680}' | '\u{2000}'..='\u{2006}' | '\u{2008}'..='\u{200A}' | '\u{205F}' | '\u{3000}')
}

struct Collector<'n> {
    pieces: Vec<Piece<'n>>,
    chars: Vec<(char, u32)>,
    /// The last one was a space that others go into.
    space: bool,
}

impl<'n> Collector<'n> {
    fn push(&mut self, p: Piece<'n>, c: char) {
        self.pieces.push(p);
        self.chars.push((c, self.pieces.len() as u32 - 1));
    }

    fn add(&mut self, kids: &'n [Node], depth: u32) {
        for n in kids {
            match &n.kind {
                Kind::Text(t) => self.text(t, &n.style),
                Kind::Break => {
                    self.push(Piece::Break(n), '\n');
                    self.space = true;
                }
                Kind::Chance => self.push(Piece::Text(n.style.clone()), '\u{200B}'),
                Kind::Marker => self.push(Piece::Out(n), OBJECT),
                _ if n.is_out() => self.push(Piece::Out(n), OBJECT),
                Kind::Picture(_) | Kind::Check(..) | Kind::Dot(_) => {
                    self.push(Piece::Atom(n), OBJECT);
                    self.space = false;
                }
                Kind::Box if matches!(n.style.own.display, Display::Inline | Display::Ruby | Display::RubyText) && depth < 200 => {
                    if n.style.own.display == Display::Ruby && n.kids.iter().any(|k| k.style.own.display == Display::RubyText) {
                        self.push(Piece::Atom(n), OBJECT);
                        self.space = false;
                        continue;
                    }
                    self.push(Piece::Open(n), '\u{2060}');
                    self.add(&n.kids, depth + 1);
                    self.push(Piece::Close(n), '\u{2060}');
                }
                Kind::Box | Kind::Legend => {
                    self.push(Piece::Atom(n), OBJECT);
                    self.space = n.is_block();
                }
            }
        }
    }

    fn text(&mut self, t: &str, style: &Rc<Style>) {
        let s = &style.text;
        self.pieces.push(Piece::Text(style.clone()));
        let p = self.pieces.len() as u32 - 1;
        let start = self.chars.len();
        let mut word = !self.chars.iter().rev().find(|c| c.0 != '\u{2060}').is_some_and(|c| c.0.is_alphanumeric());
        for c in t.chars() {
            let c = match c {
                '\r' => continue,
                '\n' if s.newlines => {
                    if s.collapse {
                        // Spaces around line breaks go away.
                        while self.chars.len() > start && self.chars.last().is_some_and(|c| c.0 == ' ') {
                            self.chars.pop();
                        }
                    }
                    self.chars.push(('\n', p));
                    self.space = s.collapse;
                    word = true;
                    continue;
                }
                '\n' | '\t' | '\u{C}' if s.collapse => ' ',
                '\n' => ' ',
                c => c,
            };
            if c == ' ' && s.collapse {
                if !self.space {
                    self.chars.push((' ', p));
                }
                self.space = true;
                word = true;
                continue;
            }
            if !is_ignored(c as u32) {
                self.space = false;
            }
            match s.case {
                Case::None => self.chars.push((c, p)),
                Case::Upper => self.chars.extend(c.to_uppercase().map(|c| (c, p))),
                Case::Lower => self.chars.extend(c.to_lowercase().map(|c| (c, p))),
                Case::Title => {
                    if word && c.is_alphabetic() { self.chars.extend(c.to_uppercase().map(|c| (c, p))) } else { self.chars.push((c, p)) }
                }
            }
            word = !(c.is_alphanumeric() || is_mark(c as u32) || matches!(c, '\'' | '’'));
        }
    }
}

impl<'n> Content<'n> {
    pub fn new(fonts: &Fonts, kids: &'n [Node], style: &Rc<Style>) -> Content<'n> {
        let mut c = Collector { pieces: Vec::new(), chars: Vec::new(), space: true };
        c.add(kids, 0);
        // A space at the end of the text shows nothing.
        if let Some(i) = c.chars.iter().rposition(|x| x.0 != '\u{2060}') {
            if c.chars[i].0 == ' ' && matches!(&c.pieces[c.chars[i].1 as usize], Piece::Text(s) if s.text.collapse) {
                c.chars.remove(i);
            }
        }
        let chars: Vec<char> = c.chars.iter().map(|c| c.0).collect();
        let rtl = style.text.rtl;
        let turned = c.pieces.iter().any(|p| matches!(p, Piece::Open(n) if n.style.text.rtl != rtl) || matches!(p, Piece::Text(s) if s.text.rtl != rtl));
        let bidi = rtl || turned || chars.iter().any(|c| matches!(*c as u32, 0x590..=0x8FF | 0xFB1D..=0xFDFF | 0xFE70..=0xFEFC | 0x1E800..=0x1EFFF));
        let mut levels = if bidi { bidi::levels(&chars, rtl) } else { Vec::new() };
        if turned {
            // Parts with a direction of their own are read by themselves.
            let mut i = 0;
            while i < chars.len() {
                if let Piece::Open(n) = &c.pieces[c.chars[i].1 as usize] {
                    if n.style.text.rtl != rtl {
                        let end = (i + 1..chars.len()).find(|&k| matches!(&c.pieces[c.chars[k].1 as usize], Piece::Close(m) if std::ptr::eq(*m, *n))).unwrap_or(chars.len());
                        let inner = bidi::levels(&chars[i + 1..end], n.style.text.rtl);
                        let up = if n.style.text.rtl { 0 } else { 2 };
                        for (l, v) in levels[i + 1..end].iter_mut().zip(inner) {
                            *l = v + up;
                        }
                        levels[i] = n.style.text.rtl as u8 + up;
                        if end < levels.len() {
                            levels[end] = levels[i];
                        }
                        i = end;
                    }
                }
                i += 1;
            }
        }
        let mut t = Content { pieces: c.pieces, cells: Vec::with_capacity(chars.len()), glyphs: Vec::with_capacity(chars.len()), faces: Vec::new(), chars, style: style.clone(), bidi };
        t.shape(fonts, &c.chars, &levels);
        t.ends();
        t
    }

    fn face(&mut self, f: &Arc<Face>) -> u16 {
        match self.faces.iter().rposition(|x| Arc::ptr_eq(x, f)) {
            Some(i) => i as u16,
            None => {
                self.faces.push(f.clone());
                (self.faces.len() - 1) as u16
            }
        }
    }

    fn cell(&mut self, piece: u32, c: char, at: usize, level: u8) -> Cell {
        Cell { piece, c, at: at as u32, glyphs: (0, 0), adv: 0.0, end: End::No, space: false, level, face: 0, size: 0.0 }
    }

    /// Turns the characters into cells with their glyphs.
    fn shape(&mut self, fonts: &Fonts, chars: &[(char, u32)], levels: &[u8]) {
        let level = |i: usize| levels.get(i).copied().unwrap_or(0);
        let mut i = 0;
        while i < chars.len() {
            let (c, p) = chars[i];
            let style = match &self.pieces[p as usize] {
                Piece::Text(s) => s.clone(),
                other => {
                    let hard = matches!(other, Piece::Break(_));
                    let mut x = self.cell(p, c, i, level(i));
                    if hard {
                        x.end = End::Hard;
                    }
                    self.cells.push(x);
                    i += 1;
                    continue;
                }
            };
            if c == '\n' || c == '\t' || c == '\u{200B}' {
                let mut x = self.cell(p, c, i, level(i));
                x.end = match c {
                    '\n' => End::Hard,
                    '\t' => End::No,
                    _ => End::Yes,
                };
                x.space = c == '\t';
                self.cells.push(x);
                i += 1;
                continue;
            }
            let set = fonts.set(&style.text.font);
            // Characters of one style, face, script and direction.
            let small = |c: char| style.text.small_caps && c.is_lowercase();
            let (face, sm) = (fonts.face(&set, c), small(c));
            let mut script = script_of(c);
            let mut j = i + 1;
            while j < chars.len() && chars[j].1 == p && level(j) == level(i) && !matches!(chars[j].0, '\n' | '\t' | '\u{200B}') && small(chars[j].0) == sm && j - i < 4000 {
                let d = chars[j].0;
                if !is_mark(d as u32) && !is_ignored(d as u32) {
                    if d != ' ' && !Arc::ptr_eq(&fonts.face(&set, d), &face) || d == ' ' && face.glyph(' ').is_none() {
                        break;
                    }
                    match (script_of(d), script) {
                        (Some(a), Some(b)) if a != b => break,
                        (a, None) => script = a,
                        _ => {}
                    }
                }
                j += 1;
            }
            let text: Vec<char> = chars[i..j].iter().map(|c| c.0).collect();
            let size = style.text.font.size * if sm { 0.8 } else { 1.0 };
            self.run(&face, &text, &style, size, p, i, level(i), sm);
            i = j;
        }
    }

    /// Adds the cells of characters that are shaped together.
    #[allow(clippy::too_many_arguments)]
    fn run(&mut self, face: &Arc<Face>, text: &[char], style: &Rc<Style>, size: f32, piece: u32, at: usize, level: u8, small: bool) {
        let t = &style.text;
        let rtl = level & 1 == 1;
        let mut text: Vec<char> = text.to_vec();
        if small {
            text.iter_mut().for_each(|c| {
                let mut u = c.to_uppercase();
                if let (Some(a), None) = (u.next(), u.next()) {
                    *c = a;
                }
            });
        }
        if rtl {
            text.iter_mut().for_each(|c| *c = bidi::mirrored(*c));
        }
        let mut features: Vec<(Tag, u32)> = t.features.to_vec();
        if t.letter != 0.0 {
            features.extend([(*b"liga", 0), (*b"clig", 0)]);
        }
        let lang: Tag = match &t.lang.split('-').next().unwrap_or("")[..] {
            "tr" => *b"TRK ",
            "az" => *b"AZE ",
            "ro" => *b"ROM ",
            "sr" => *b"SRB ",
            "bg" => *b"BGR ",
            "ur" => *b"URD ",
            "mr" => *b"MAR ",
            "nl" => *b"NLD ",
            "pl" => *b"PLK ",
            _ => *b"dflt",
        };
        let mut g = face.shape(&text, rtl, lang, &features);
        if rtl {
            g.sort_by_key(|g| g.cluster);
        }
        let f = self.face(face);
        let mut i = 0;
        let mut first = 0;
        while first < text.len() {
            // Glyphs of the characters from here to the next that has some.
            let mut j = i;
            while j < g.len() && g[j].cluster as usize <= first {
                j += 1;
            }
            let next = g.get(j).map_or(text.len(), |g| g.cluster as usize).max(first + 1);
            let c = text[first];
            let start = self.glyphs.len() as u32;
            let mut adv = 0.0;
            let source: Vec<char> = self.chars[at + first..at + next].iter().filter(|c| !is_ignored(**c as u32)).copied().collect();
            for (k, x) in g[i..j].iter().enumerate() {
                // Each glyph stands for a character, the last for all that
                // are left.
                let rest = source.get(k..if k + 1 == j - i { source.len().max(k) } else { k + 1 }).unwrap_or(&[]);
                let code = if rest.is_empty() { 0 } else { face.font.cluster(&rest.iter().collect::<String>()) };
                if x.gid != u32::MAX {
                    self.glyphs.push((x.gid, x.dx * size, x.dy * size, x.adv * size, code));
                }
                adv += x.adv * size;
            }
            let space = is_space(c) || c == '\u{A0}';
            if !source.is_empty() {
                adv += t.letter;
            }
            if c == ' ' || c == '\u{A0}' {
                adv += t.word;
            }
            let cell = Cell { piece, c, at: (at + first) as u32, glyphs: (start, self.glyphs.len() as u32), adv, end: End::No, space, level, face: f, size };
            self.cells.push(cell);
            i = j;
            first = next;
        }
    }

    /// Finds where lines may end.
    fn ends(&mut self) {
        let n = self.cells.len();
        let tag = |t: &Content, i: usize| matches!(t.pieces[t.cells[i].piece as usize], Piece::Open(_) | Piece::Close(_)) || matches!(t.pieces[t.cells[i].piece as usize], Piece::Out(_));
        // The last character before each cell that is not a tag.
        let mut last: Option<usize> = None;
        for i in 0..n {
            if self.cells[i].end == End::Hard {
                last = None;
                continue;
            }
            let open = matches!(self.pieces[self.cells[i].piece as usize], Piece::Open(_));
            if !tag(self, i) {
                last = Some(i);
            }
            let Some(a) = last else { continue };
            // Before what closes, lines do not end; after it they do.
            if open || i + 1 < n && matches!(self.pieces[self.cells[i + 1].piece as usize], Piece::Close(_)) {
                continue;
            }
            let Some(b) = (i + 1..n).find(|&k| !tag(self, k)) else { continue };
            let (ca, cb) = (&self.cells[a], &self.cells[b]);
            let style = |c: &Cell| match &self.pieces[c.piece as usize] {
                Piece::Text(s) => s.clone(),
                Piece::Atom(x) => x.style.clone(),
                _ => self.style.clone(),
            };
            let (sa, sb) = (style(ca), style(cb));
            if !sa.text.wrap && !sb.text.wrap || !sa.text.wrap && !ca.space && ca.c != OBJECT {
                continue;
            }
            if cb.end == End::Hard {
                continue;
            }
            let next = cb.at as usize;
            let ea = self.chars[..next].iter().rev().find(|c| **c != '\u{2060}').copied().unwrap_or(ca.c);
            let spaced = ca.space && ca.c != '\u{A0}' || ca.end == End::Yes;
            if spaced {
                // All spaces stay together at the end.
                let more = cb.space && cb.c != '\u{A0}';
                if !more || !sa.text.collapse {
                    self.cells[i].end = End::Yes;
                }
                continue;
            }
            if cb.space {
                continue;
            }
            self.cells[i].end = if may_end(ea, cb.c, sa.text.keep_all) || sa.text.break_all && ca.c != '\u{A0}' && cb.c != '\u{A0}' && !is_mark(cb.c as u32) && !no_start(cb.c) {
                End::Yes
            } else if sa.text.break_long || unspaced(ca.c) && unspaced(cb.c) {
                End::Maybe
            } else {
                End::No
            };
        }
    }

    fn wraps(&self) -> bool {
        self.style.text.wrap
    }

    /// The width of the longest part without a break, and of the longest
    /// line without any but the forced ones.
    pub fn widths(&self, e: &mut Engine<'n>) -> (f32, f32) {
        let (mut min, mut max, mut word, mut line, mut tail) = (0f32, 0f32, 0f32, 0f32, 0f32);
        let mut floats = (0f32, 0f32);
        for c in &self.cells {
            let (least, most) = match &self.pieces[c.piece as usize] {
                Piece::Text(s) if c.c == '\t' => {
                    let w = tab(s, e.fonts);
                    (w, w)
                }
                Piece::Text(_) | Piece::Break(_) => (c.adv, c.adv),
                Piece::Open(n) | Piece::Close(n) => {
                    let w = side(n, matches!(self.pieces[c.piece as usize], Piece::Open(_)), 0.0);
                    (w, w)
                }
                Piece::Atom(n) => {
                    let (a, b) = e.outer_widths(n);
                    if n.is_block() {
                        max = max.max(line - tail).max(b);
                        min = min.max(word).max(a);
                        (word, line, tail) = (0.0, 0.0, 0.0);
                        continue;
                    }
                    (a, b)
                }
                Piece::Out(n) => {
                    if !n.is_placed() && !matches!(n.kind, Kind::Marker) {
                        let (a, b) = e.outer_widths(n);
                        min = min.max(a);
                        floats.0 = floats.0.max(a);
                        floats.1 += b;
                    }
                    continue;
                }
            };
            line += most;
            let hangs = c.space && c.c != '\u{A0}' && matches!(&self.pieces[c.piece as usize], Piece::Text(s) if s.text.collapse);
            if hangs {
                tail += most;
            } else {
                tail = 0.0;
                word += least;
            }
            min = min.max(word);
            match c.end {
                End::Hard => {
                    max = max.max(line - tail);
                    (line, word, tail) = (0.0, 0.0, 0.0);
                }
                End::Yes => word = 0.0,
                _ => {}
            }
        }
        let max = max.max(line - tail) + floats.1;
        (if self.wraps() { min } else { min.max(0.0) }.min(max.max(min)), max.max(min))
    }

    pub fn is_empty(&self) -> bool {
        self.cells.iter().all(|c| match &self.pieces[c.piece as usize] {
            Piece::Out(_) => true,
            // Tags that take no room.
            Piece::Open(n) | Piece::Close(n) => side(n, true, 0.0) == 0.0 && side(n, false, 0.0) == 0.0,
            Piece::Text(s) => c.space && s.text.collapse && c.c != '\u{A0}',
            _ => false,
        })
    }
}

/// The room that an inline box takes at its start or end.
fn side(n: &Node, open: bool, base: f32) -> f32 {
    let o = &n.style.own;
    let i = if open != n.style.text.rtl { 3 } else { 1 };
    let m = if let Size::Len(l) = &o.margin[i] { l.of(base) } else { 0.0 };
    m + o.border[i] + o.padding[i].of(base)
}

/// The width of a tab.
fn tab(s: &Style, fonts: &Fonts) -> f32 {
    let (n, px) = s.text.tab;
    if px {
        return n;
    }
    let set = fonts.set(&s.text.font);
    let space = fonts.face(&set, ' ').glyph(' ').map_or(0.25, |g| g.1) * s.text.font.size;
    n * (space + s.text.letter + s.text.word)
}

/// How far something reaches over and under its baseline, and how far that
/// is from the line's.
#[derive(Clone, Copy)]
struct Level {
    shift: f32,
    /// It goes to the top (1) or the bottom (2) of the line, with all that
    /// is in it.
    edge: u8,
}

/// A part of a line as it is put together.
struct Put {
    cell: usize,
    level: Level,
    over: f32,
    under: f32,
}

/// What lines make of text.
pub struct Lines<'n> {
    pub kids: Vec<Kid>,
    pub height: f32,
    pub first: Option<f32>,
    pub last: Option<f32>,
    /// What is placed elsewhere, and where it would have been.
    pub placed: Vec<(f32, f32, &'n Node)>,
    pub width: f32,
}

impl<'n> Engine<'n> {
    /// Breaks text into lines between the edges of a block at `(x, y)` in
    /// the space of its floats.
    pub fn lines(&mut self, t: &Content<'n>, width: f32, height: Option<f32>, floats: &mut Floats, at: (f32, f32), clamp: Option<u32>) -> Lines<'n> {
        let style = t.style.clone();
        let strut = self.height_of(&style);
        let mut out = Lines { kids: Vec::new(), height: 0.0, first: None, last: None, placed: Vec::new(), width: 0.0 };
        let mut y = 0.0;
        let mut i = 0;
        // The boxes that are open where the line starts.
        let mut open: Vec<&'n Node> = Vec::new();
        let mut first = true;
        let mut advs: Vec<f32> = t.cells.iter().map(|c| c.adv).collect();
        let mut atoms: std::collections::HashMap<usize, (Rc<Frag>, [f32; 4])> = Default::default();
        let n = t.cells.len();
        let mut count = 0;
        while i < n {
            let indent = if first { style.text.indent.of(width) } else { 0.0 };
            let lh = strut.0 + strut.1;
            let (mut x0, mut x1) = floats.edges(at.1 + y, lh, at.0, at.0 + width);
            let mut later: Vec<&'n Node> = Vec::new();
            let mut used = indent;
            let mut tail = 0.0;
            let mut best: Option<usize> = None;
            let mut must: Option<usize> = None;
            let mut j = i;
            let mut solid = false;
            let mut hard = false;
            while j < n {
                let c = &t.cells[j];
                match &t.pieces[c.piece as usize] {
                    Piece::Out(k) => {
                        if matches!(k.kind, Kind::Marker) {
                            let f = self.layout_marker(k);
                            let b = f.baselines.0.unwrap_or(f.h);
                            let x = if style.text.rtl { width } else { -f.w };
                            out.kids.push(Kid { x: x + x0 - at.0, y: y + strut.0 - b, frag: f });
                        } else if k.is_placed() {
                            let x = if solid { x0 - at.0 + used } else { x0 - at.0 + indent };
                            out.placed.push((x, if solid && k.is_block() { y + lh } else { y }, *k));
                        } else {
                            let f = self.layout_float(k, width);
                            let m = self.margins(k, width);
                            let w = f.w + m[1] + m[3];
                            if solid && used - tail + w > x1 - x0 + 0.01 {
                                later.push(k);
                            } else {
                                let (fx, fy) = floats.place(k.style.own.float == Side::Left, w, f.h + m[0] + m[2], at.1 + y, at.0, at.0 + width, self.clearance(k, floats));
                                out.kids.push(Kid { x: fx - at.0 + m[3], y: fy - at.1 + m[0], frag: f });
                                (x0, x1) = floats.edges(at.1 + y, lh, at.0, at.0 + width);
                            }
                        }
                        j += 1;
                        continue;
                    }
                    Piece::Open(k) => advs[j] = side(k, true, width),
                    Piece::Close(k) => advs[j] = side(k, false, width),
                    Piece::Atom(k) => {
                        if k.is_block() {
                            // A block within a line is a line by itself.
                            if j > i && (solid || t.cells[i..j].iter().any(|c| !matches!(t.pieces[c.piece as usize], Piece::Open(_) | Piece::Out(_)))) {
                                hard = true;
                                break;
                            }
                            let m = self.margins(k, width);
                            let f = self.layout_inner(k, width, height);
                            atoms.insert(j, (f, m));
                            advs[j] = width;
                            j += 1;
                            hard = true;
                            break;
                        }
                        if !atoms.contains_key(&j) {
                            let f = self.layout_atom(k, width, height);
                            let m = self.margins(k, width);
                            advs[j] = f.w + m[1] + m[3];
                            atoms.insert(j, (f, m));
                        }
                    }
                    Piece::Text(s) if c.c == '\t' => {
                        let w = tab(s, self.fonts);
                        advs[j] = if w > 0.0 { w - (used - indent).rem_euclid(w) } else { 0.0 };
                    }
                    _ => {}
                }
                let space = c.space && c.c != '\u{A0}' && c.c != '\t';
                if c.end == End::Hard {
                    j += 1;
                    hard = true;
                    break;
                }
                let w = advs[j];
                let hangs = space && matches!(&t.pieces[c.piece as usize], Piece::Text(s) if s.text.wrap);
                let room = x1 - x0;
                if !hangs && used + w > room + 0.02 && (solid || best.is_some()) {
                    // No more room: back to the last place to end at.
                    let wraps = match &t.pieces[c.piece as usize] {
                        Piece::Text(s) => s.text.wrap || best.is_some(),
                        _ => style.text.wrap,
                    };
                    if let Some(b) = best.filter(|_| wraps).or(must) {
                        j = b;
                        break;
                    }
                }
                if !solid && !hangs && used + w > room + 0.02 && matches!(t.pieces[c.piece as usize], Piece::Atom(_) | Piece::Text(_)) {
                    // Beside a float there may be no room at all.
                    if let Some(next) = floats.below(at.1 + y, lh, at.0, at.0 + width) {
                        // The whole first word counts.
                        let word: f32 = (j..n).map(|k| (advs[k], t.cells[k].end)).scan(false, |done, (a, e)| {
                            if *done {
                                return None;
                            }
                            *done = e != End::No;
                            Some(a)
                        }).sum();
                        if used + word > room {
                            y = next - at.1;
                            (x0, x1) = floats.edges(at.1 + y, lh, at.0, at.0 + width);
                            continue;
                        }
                    }
                }
                used += w;
                if hangs {
                    tail += w;
                } else if !matches!(t.pieces[c.piece as usize], Piece::Open(_) | Piece::Close(_)) {
                    tail = 0.0;
                    solid = true;
                }
                j += 1;
                match t.cells[j - 1].end {
                    End::Yes => best = Some(j),
                    End::Maybe => must = Some(j),
                    _ => {}
                }
                if used - tail > x1 - x0 + 0.02 {
                    // The word did not fit into a line by itself.
                    if let Some(b) = must.filter(|b| *b > i && *b < j) {
                        if best.is_none() {
                            j = b;
                            break;
                        }
                    }
                    if best == Some(j) {
                        break;
                    }
                }
            }
            if j == i {
                j = i + 1;
            }
            count += 1;
            let last_one = j >= n || hard;
            let cut = clamp.is_some_and(|c| count >= c) && j < n;
            let line = self.line(t, i, j, &advs, &atoms, &mut open, &style, (x0 - at.0, x1 - at.0), indent, last_one && !cut, cut);
            // Lines of nothing but tags and floats have no height.
            let empty = !t.cells[i..j].iter().any(|c| match &t.pieces[c.piece as usize] {
                Piece::Out(_) => false,
                Piece::Open(k) | Piece::Close(k) => side(k, true, width) != 0.0 || side(k, false, width) != 0.0,
                Piece::Text(s) => !(s.text.collapse && c.space && c.c != '\u{A0}'),
                _ => true,
            });
            let (frag, base) = line;
            if !empty {
                out.width = out.width.max(frag.w);
                out.first = out.first.or(Some(y + base));
                out.last = Some(y + base);
                let h = frag.h;
                out.kids.push(Kid { x: 0.0, y, frag: Rc::new(frag) });
                y += h;
                first = false;
            }
            for k in later {
                let f = self.layout_float(k, width);
                let m = self.margins(k, width);
                let (fx, fy) = floats.place(k.style.own.float == Side::Left, f.w + m[1] + m[3], f.h + m[0] + m[2], at.1 + y, at.0, at.0 + width, self.clearance(k, floats));
                out.kids.push(Kid { x: fx - at.0 + m[3], y: fy - at.1 + m[0], frag: f });
            }
            // A break that asks for the floats to end.
            if let (true, Piece::Break(n)) = (hard, &t.pieces[t.cells[j - 1].piece as usize]) {
                y = y.max(self.clearance(n, floats) - at.1);
            }
            i = j;
            if cut {
                break;
            }
        }
        out.height = y;
        out
    }

    /// Room over and under the baseline that text of a style takes in a
    /// line.
    pub fn height_of(&mut self, s: &Style) -> (f32, f32) {
        let set = self.fonts.set(&s.text.font);
        let h = match s.text.line_height {
            LineHeight::Normal => set.line,
            _ => s.line_height(1.0),
        };
        let lead = h - (set.ascent + set.descent);
        let over = set.ascent + (lead / 2.0).floor();
        (over, h - over)
    }

    /// The level of a box in the one that it is in.
    fn raise(&mut self, v: &VAlign, up: Level, parent: &Style, over: f32, under: f32, own: &Style) -> Level {
        let set = self.fonts.set(&parent.text.font);
        let size = parent.text.font.size;
        let shift = match v {
            VAlign::Baseline => 0.0,
            VAlign::Sub => (size / 5.0).floor() + 1.0,
            VAlign::Super => -((size / 3.0).floor() + 1.0),
            VAlign::Middle => (over - under) / 2.0 - set.x_height / 2.0,
            VAlign::TextTop => over - set.ascent,
            VAlign::TextBottom => set.descent - under,
            VAlign::Raise(l) => -l.of(own.line_height(self.fonts.set(&own.text.font).line / own.text.font.size.max(0.01))),
            VAlign::Top => return Level { shift: 0.0, edge: 1 },
            VAlign::Bottom => return Level { shift: 0.0, edge: 2 },
        };
        Level { shift: up.shift + shift, edge: up.edge }
    }

    /// Puts the cells of one line in their places.
    #[allow(clippy::too_many_arguments)]
    fn line(
        &mut self, t: &Content<'n>, i: usize, j: usize, advs: &[f32], atoms: &std::collections::HashMap<usize, (Rc<Frag>, [f32; 4])>, open: &mut Vec<&'n Node>, style: &Rc<Style>, edges: (f32, f32), indent: f32, last: bool,
        cut: bool,
    ) -> (Frag, f32) {
        // Spaces at the end do not count; nor does the break.
        let mut end = j;
        while end > i {
            let c = &t.cells[end - 1];
            let gone = match &t.pieces[c.piece as usize] {
                Piece::Text(s) => c.c == '\n' || c.space && c.c != '\u{A0}' && s.text.collapse,
                Piece::Break(_) => true,
                Piece::Close(_) | Piece::Out(_) => {
                    // Seen through, when a space comes before them.
                    let k = (i..end - 1).rev().find(|&k| !matches!(t.pieces[t.cells[k].piece as usize], Piece::Close(_) | Piece::Out(_)));
                    if k.is_some_and(|k| t.cells[k].space && matches!(&t.pieces[t.cells[k].piece as usize], Piece::Text(s) if s.text.collapse)) {
                        // The space is drawn, but takes no room.
                        break;
                    }
                    break;
                }
                _ => false,
            };
            if !gone {
                break;
            }
            end -= 1;
        }
        // --- Heights
        // Old pages: only what has text in it makes a line high.
        let direct = |i: usize| match &t.pieces[t.cells[i].piece as usize] {
            Piece::Break(_) => true,
            Piece::Text(s) => !(s.text.collapse && t.cells[i].space && t.cells[i].c != '\u{A0}'),
            _ => false,
        };
        let mut depth = open.len();
        let bare = self.quirks
            && !(i..j).any(|k| {
                match &t.pieces[t.cells[k].piece as usize] {
                    Piece::Open(_) => depth += 1,
                    Piece::Close(_) => depth = depth.saturating_sub(1),
                    _ => return depth == 0 && direct(k),
                }
                false
            });
        let strut = if bare { (0.0, 0.0) } else { self.height_of(style) };
        let (mut over, mut under) = strut;
        let mut puts: Vec<Put> = Vec::with_capacity(j - i);
        let root = Level { shift: 0.0, edge: 0 };
        let mut stack: Vec<(Level, &'n Node)> = Vec::new();
        for n in open.iter() {
            let (up, parent) = stack.last().map_or((root, &**style), |s| (s.0, &*s.1.style));
            let (a, b) = self.height_of(&n.style);
            let l = self.raise(&n.style.own.valign, up, parent, a, b, &n.style);
            stack.push((l, n));
        }
        // Boxes that started in lines before are on this one from the start.
        let before = stack.len();
        let mut spans: Vec<(usize, &'n Node, Level, bool, bool, usize)> = stack.iter().map(|s| (i, s.1, s.0, false, false, j)).collect();
        let mut which: Vec<usize> = (0..before).collect();
        let mut tall: [f32; 3] = [0.0; 3];
        for k in i..j {
            let c = &t.cells[k];
            let level = stack.last().map_or(root, |s| s.0);
            let parent = stack.last().map_or(&**style, |s| &*s.1.style);
            let (level, a, b) = match &t.pieces[c.piece as usize] {
                Piece::Text(_) | Piece::Break(_) => {
                    let (mut a, mut b) = self.height_of(parent);
                    // Other fonts make lines higher, where their height is
                    // not said.
                    if let (LineHeight::Normal, Some(f), true) = (parent.text.line_height, t.faces.get(c.face as usize), c.glyphs.0 < c.glyphs.1) {
                        if let Some((x, y)) = self.fonts.other(&parent.text.font, f, c.size) {
                            (a, b) = (a.max(x), b.max(y));
                        }
                    }
                    (level, a, b)
                }
                Piece::Open(n) => {
                    let (a, b) = self.height_of(&n.style);
                    let l = self.raise(&n.style.own.valign, level, parent, a, b, &n.style);
                    which.push(spans.len());
                    spans.push((k, n, l, true, false, j));
                    stack.push((l, n));
                    open.push(n);
                    (l, a, b)
                }
                Piece::Close(_) => {
                    let (a, b) = self.height_of(parent);
                    if let Some(w) = which.pop() {
                        spans[w].4 = true;
                        spans[w].5 = k + 1;
                    }
                    stack.pop();
                    open.pop();
                    (level, a, b)
                }
                Piece::Atom(n) => {
                    let Some((f, m)) = atoms.get(&k) else { continue };
                    let h = f.h + m[0] + m[2];
                    let (a, b) = match f.baselines.1 {
                        Some(b) if !n.is_block() => (m[0] + b, h - m[0] - b),
                        _ => (h, 0.0),
                    };
                    if n.is_block() {
                        // It is alone, and the line as high as it.
                        (over, under) = (h, 0.0);
                        puts.push(Put { cell: k, level: root, over: h, under: 0.0 });
                        continue;
                    }
                    let l = self.raise(&n.style.own.valign, level, parent, a, b, &n.style);
                    (l, a, b)
                }
                Piece::Out(_) => continue,
            };
            if self.quirks && !matches!(t.pieces[c.piece as usize], Piece::Atom(_)) && !direct(k) {
                puts.push(Put { cell: k, level, over: a, under: b });
                continue;
            }
            if level.edge == 0 {
                over = over.max(a - level.shift);
                under = under.max(b + level.shift);
            } else {
                tall[level.edge as usize] = tall[level.edge as usize].max(a + b);
            }
            puts.push(Put { cell: k, level, over: a, under: b });
        }
        let block = puts.iter().any(|p| matches!(&t.pieces[t.cells[p.cell].piece as usize], Piece::Atom(n) if n.is_block()));
        if tall[1] > over + under {
            under = tall[1] - over;
        }
        if tall[2] > over + under {
            over = tall[2] - under;
        }
        let (base, height) = (over, over + under);
        let baseline = |p: &Put| match p.level.edge {
            1 => p.over,
            2 => height - p.under,
            _ => base + p.level.shift,
        };
        // --- Across
        let shown = |k: usize| k < end || matches!(t.pieces[t.cells[k].piece as usize], Piece::Close(_) | Piece::Open(_));
        let mut order: Vec<usize> = (0..puts.len()).filter(|&p| shown(puts[p].cell)).collect();
        let mut advs: Vec<f32> = order.iter().map(|&p| advs[puts[p].cell]).collect();
        // Spaces at the end, before what closes.
        if let Some(k) = order.iter().rposition(|&p| !matches!(t.pieces[t.cells[puts[p].cell].piece as usize], Piece::Close(_))) {
            let c = &t.cells[puts[order[k]].cell];
            if c.space && c.c != '\u{A0}' && matches!(&t.pieces[c.piece as usize], Piece::Text(s) if s.text.collapse) {
                advs[k] = 0.0;
            }
        }
        let room = edges.1 - edges.0 - indent;
        let mut total: f32 = advs.iter().sum();
        // Text that does not fit ends in dots, where that is asked for.
        let clip = style.own.ellipsis && style.own.hidden && total > room + 0.5;
        let mut dots: Option<(f32, Rc<Style>)> = None;
        if clip || cut {
            let set = self.fonts.set(&style.text.font);
            let w = self.fonts.face(&set, '…').glyph('…').map_or(1.0, |g| g.1) * style.text.font.size;
            while total + w > room && !advs.is_empty() {
                total -= advs.pop().unwrap();
                order.pop();
            }
            dots = Some((w, style.clone()));
            total += w;
        }
        let rtl = style.text.rtl;
        let align = if last { style.text.align_last.unwrap_or(if style.text.align == Align::Justify { Align::Start } else { style.text.align }) } else { style.text.align };
        let mut x = edges.0 + if rtl { 0.0 } else { indent };
        if !block {
            match align {
                Align::Center => x += ((room - total) / 2.0).max(0.0),
                Align::Right | Align::End if align == Align::Right || !rtl => x += (room - total).max(0.0),
                Align::Start | Align::Justify if rtl => x += room - total,
                _ => {}
            }
            if align == Align::Justify && dots.is_none() {
                let gaps: Vec<usize> = (0..order.len())
                    .filter(|&k| {
                        let c = &t.cells[puts[order[k]].cell];
                        advs[k] > 0.0 && matches!(c.c, ' ' | '\u{A0}')
                    })
                    .collect();
                let free = room - total;
                if free > 0.0 && !gaps.is_empty() {
                    gaps.iter().for_each(|&g| advs[g] += free / gaps.len() as f32);
                    if rtl {
                        x = edges.0;
                    }
                } else if free > 0.0 && gaps.is_empty() {
                    // East Asian text is set apart between its letters.
                    let wide: Vec<usize> = (0..order.len().saturating_sub(1)).filter(|&k| cjk(t.cells[puts[order[k]].cell].c)).collect();
                    if wide.len() > 4 {
                        wide.iter().for_each(|&g| advs[g] += free / wide.len() as f32);
                    }
                }
            }
        }
        // The order in which it is seen.
        let mut seen: Vec<usize> = (0..order.len()).collect();
        if t.bidi {
            let levels: Vec<u8> = order.iter().map(|&p| t.cells[puts[p].cell].level).collect();
            seen = bidi::visual_order(&levels);
        }
        let start = x;
        let mut places = vec![0.0; order.len()];
        for &k in &seen {
            places[k] = x;
            x += advs[k];
        }
        let mut kids: Vec<Kid> = Vec::new();
        // --- The boxes around text
        for &(from, n, level, first, close, to) in &spans {
            let o = &n.style.own;
            let drawn = o.back[3] > 0 || !o.layers.is_empty() || o.border.iter().any(|b| *b > 0.0) || !o.shadows.is_empty() || o.outline.0 > 0.0;
            if !drawn && n.names.is_empty() {
                continue;
            }
            let inside: Vec<usize> = (0..order.len()).filter(|&k| (from..to).contains(&puts[order[k]].cell)).collect();
            if inside.is_empty() {
                continue;
            }
            let a = inside.iter().map(|&k| places[k]).fold(f32::INFINITY, f32::min);
            let b = inside.iter().map(|&k| places[k] + advs[k]).fold(f32::NEG_INFINITY, f32::max);
            let set = self.fonts.set(&n.style.text.font);
            let (pad_top, pad_bottom) = (o.padding[0].of(0.0) + o.border[0], o.padding[2].of(0.0) + o.border[2]);
            let (a1, _) = self.height_of(&n.style);
            let by = match level.edge {
                1 => a1,
                2 => height - (self.height_of(&n.style).1),
                _ => base + level.shift,
            };
            let (left, right) = if n.style.text.rtl { (close, first) } else { (first, close) };
            let m = |i: usize| if let Size::Len(l) = &o.margin[i] { l.of(edges.1 - edges.0) } else { 0.0 };
            let (a, b) = (a + if left { m(3) } else { 0.0 }, b - if right { m(1) } else { 0.0 });
            let h = set.ascent + set.descent + pad_top + pad_bottom;
            let mut f = Frag::new(b - a, h, n.style.clone(), What::Span(left, right));
            if first {
                f.names = n.names.clone();
            }
            kids.push(Kid { x: a, y: by - set.ascent - pad_top, frag: Rc::new(f) });
        }
        // --- Text
        let mut k = 0;
        while k < seen.len() {
            let p = seen[k];
            let put = &puts[order[p]];
            let c = &t.cells[put.cell];
            match &t.pieces[c.piece as usize] {
                Piece::Text(s) => {
                    let mut m = k;
                    let mut run = Run { face: t.faces.get(c.face as usize).cloned().unwrap_or_else(|| self.fonts.face(&self.fonts.set(&s.text.font), ' ')), size: c.size, glyphs: Vec::new(), base: baseline(put), width: 0.0, text: String::new(), set: self.fonts.set(&s.text.font), tail: 0.0 };
                    let mut tail = 0.0;
                    while m < seen.len() {
                        let d = &t.cells[puts[order[seen[m]]].cell];
                        if d.piece != c.piece || d.face != c.face || d.size != c.size || d.level != c.level {
                            break;
                        }
                        let mut gx = run.width;
                        let cluster = &t.glyphs[d.glyphs.0 as usize..d.glyphs.1 as usize];
                        let mut put_glyph = |g: &(u32, f32, f32, f32, u32)| {
                            run.glyphs.push((g.0, gx + g.1, g.2, g.4));
                            gx += g.3;
                        };
                        // Marks come before their letter from right to left.
                        if d.level & 1 == 1 { cluster.iter().rev().for_each(&mut put_glyph) } else { cluster.iter().for_each(&mut put_glyph) }
                        run.width += advs[seen[m]];
                        tail = if d.space { tail + advs[seen[m]] } else { 0.0 };
                        run.text.extend(&t.chars[d.at as usize..t.cells.get(puts[order[seen[m]]].cell + 1).map_or(d.at as usize + 1, |n| n.at as usize).max(d.at as usize + 1).min(t.chars.len())]);
                        m += 1;
                    }
                    // A word cut at a soft hyphen shows it.
                    let soft = !last && put.cell < j && j > 0 && t.chars.get(t.cells[j - 1].at as usize..t.cells.get(j).map_or(t.chars.len(), |c| c.at as usize)).is_some_and(|c| c.contains(&'\u{AD}')) && m == seen.len();
                    if soft {
                        if let Some((g, a)) = run.face.glyph('-') {
                            run.glyphs.push((g, run.width, 0.0, '-' as u32));
                            run.width += a * run.size;
                        }
                    }
                    if m == seen.len() && !last {
                        run.tail = tail;
                    }
                    if !run.glyphs.is_empty() || run.width > 0.0 {
                        let mut f = Frag::new(run.width, height, s.clone(), What::Text(Box::new(run)));
                        f.baselines = (Some(0.0), Some(0.0));
                        kids.push(Kid { x: places[p], y: 0.0, frag: Rc::new(f) });
                    }
                    k = m;
                    continue;
                }
                Piece::Atom(_) => {
                    if let Some((f, m)) = atoms.get(&put.cell) {
                        kids.push(Kid { x: places[p] + m[3], y: baseline(put) - put.over + m[0], frag: f.clone() });
                    }
                }
                _ => {}
            }
            k += 1;
        }
        if let Some((w, s)) = dots {
            let set = self.fonts.set(&s.text.font);
            let face = self.fonts.face(&set, '…');
            if let Some((g, _)) = face.glyph('…') {
                let run = Run { face, size: s.text.font.size, glyphs: vec![(g, 0.0, 0.0, '…' as u32)], base, width: w, text: "…".into(), set, tail: 0.0 };
                let at = if rtl { start - w } else { start + total - w };
                kids.push(Kid { x: at, y: 0.0, frag: Rc::new(Frag::new(w, height, s, What::Text(Box::new(run)))) });
            }
        }
        let mut f = Frag::new(total.max(0.0), height, style.clone(), What::Line);
        f.baselines = (Some(base), Some(base));
        f.kids = kids;
        (f, base)
    }
}
