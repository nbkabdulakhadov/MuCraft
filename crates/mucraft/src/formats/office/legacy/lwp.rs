//! Lotus Word Pro (`.lwp`): a file of numbered objects that refer to each
//! other. Stories are lists of paragraphs, layouts show stories (a page, its
//! header and footer, a cell, a frame), and objects of their own say how
//! paragraphs look where they differ from their style.

use super::super::package::Package;
use super::super::props;
use super::super::word::{Cell, Chars, Float, Line, LineHeight, Para, Row, Section, Spot, TabStop, Table, Word};
use crate::util::codepage;
use std::collections::hash_map::Entry;
use std::collections::{HashMap, HashSet};

pub fn is_lwp(d: &[u8]) -> bool {
    d.starts_with(b"WordPro\0") && d.get(16..19) == Some(b"LWP") && d.len() > FIRST
}

/// Where the objects start.
const FIRST: usize = 0x5C;

/// The kinds of objects that are read.
mod tag {
    pub const PARA: u16 = 0x00;
    pub const DOCUMENT: u16 = 0x05;
    pub const STORY: u16 = 0x0D;
    pub const TABLE: u16 = 0x11;
    pub const CELL: u16 = 0x12;
    pub const STYLE: u16 = 0x17;
    pub const TABLE_LAYOUT: u16 = 0x1F;
    pub const ROW: u16 = 0x20;
    pub const COLUMN: u16 = 0x23;
    pub const TABS: u16 = 0x26;
    pub const PICTURE: u16 = 0x29;
    pub const TABLE_FRAME: u16 = 0x6D;
    pub const BULLET: u16 = 0x7F;
    pub const HEADER: u16 = 0x8B;
    pub const FOOTER: u16 = 0x8C;
    pub const FRAME: u16 = 0x8D;
    pub const PAGE: u16 = 0x8F;
    /// Columns side by side: a table without lines.
    pub const COLUMNS_FRAME: u16 = 0xAE;
    pub const SIZE: u16 = 0xB9;
    pub const MARGINS: u16 = 0xBB;
    pub const ALIGN: u16 = 0xC4;
    pub const INDENT: u16 = 0xC5;
    pub const BORDER: u16 = 0xC6;
    pub const SPACING: u16 = 0xC7;
    pub const NUMBER: u16 = 0xC9;
    pub const TAB_STOPS: u16 = 0xCC;
    pub const BACK: u16 = 0xDA;
}

/// The number of an object (0 for none).
type Id = u64;

struct Input<'a> {
    d: &'a [u8],
    p: usize,
}

impl<'a> Input<'a> {
    fn at(d: &'a [u8], p: usize) -> Input<'a> {
        Input { d, p }
    }

    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        let b = self.d.get(self.p..self.p.checked_add(n)?)?;
        self.p += n;
        Some(b)
    }

    fn u8(&mut self) -> Option<u8> {
        self.take(1).map(|b| b[0])
    }

    fn u16(&mut self) -> Option<u16> {
        self.take(2).map(|b| u16::from_le_bytes([b[0], b[1]]))
    }

    fn u32(&mut self) -> Option<u32> {
        self.take(4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }

    /// A length in points.
    fn points(&mut self) -> Option<f32> {
        self.u32().map(|v| v as i32 as f32 / 65536.0)
    }

    /// Numbers come as a place in a table and what to add to it, or in full.
    fn id(&mut self) -> Option<Id> {
        match self.u8()? {
            0 => {
                let (a, b) = (self.u32()? as Id, self.u16()? as Id);
                Some(if a | b == 0 { 0 } else { 1 << 56 | a << 16 | b })
            }
            n => Some((n as Id) << 16 | self.u16()? as Id),
        }
    }

    /// Skips what the object is linked with, before and after it.
    fn links(&mut self) -> Option<()> {
        self.id()?;
        self.id()?;
        Some(())
    }
}

/// Runs of zeros are packed.
fn unpack(d: &[u8], limit: usize) -> Vec<u8> {
    let mut o = Vec::with_capacity(d.len() * 2);
    let mut p = 0;
    while let Some(&c) = d.get(p).filter(|_| o.len() < limit) {
        p += 1;
        let (zeros, own) = match c {
            0..=0x3F => (c as usize + 1, 0),
            0x40..=0x7F => ((c >> 3 & 7) as usize + 1, (c & 7) as usize + 1),
            0x80..=0xBF => (1, (c & 0x3F) as usize + 1),
            _ => (0, (c & 0x3F) as usize + 1),
        };
        o.resize(o.len() + zeros, 0);
        o.extend(&d[p..(p + own).min(d.len())]);
        p += own;
    }
    o
}

struct Object {
    tag: u16,
    body: Vec<u8>,
}

/// The head of an object: its kind and number, whether it is packed, and
/// its bytes.
fn object<'a>(r: &mut Input<'a>) -> Option<(u16, Id, bool, &'a [u8])> {
    let (tag, flags) = (r.u16()?, r.u8()?);
    if flags & 0x0C == 0 || flags & 3 > 1 {
        return None;
    }
    // Columns are made of the same parts as tables.
    let tag = match tag {
        0xCE => tag::TABLE_LAYOUT,
        0xA3 => tag::TABLE,
        0xCF => tag::CELL,
        t => t,
    };
    let id = r.id()?;
    r.take([0, 1, 2, 4][(flags >> 2 & 3) as usize])?;
    let n = match flags >> 4 & 3 {
        0 => 0,
        1 => r.u8()? as usize,
        2 => r.u16()? as usize,
        _ => r.u32()? as usize,
    };
    Some((tag, id, flags & 0x80 != 0, r.take(n)?))
}

/// The objects of the file. After one that makes no sense they go on where
/// several follow each other.
fn objects(d: &[u8]) -> (HashMap<Id, Object>, Vec<Id>) {
    let (mut all, mut order) = (HashMap::new(), Vec::new());
    let mut r = Input::at(d, FIRST);
    let mut left = 1usize << 28;
    loop {
        let at = r.p;
        let Some((tag, id, packed, raw)) = object(&mut r) else {
            let good = |p: &usize| {
                let mut r = Input::at(d, *p);
                (0..4).all(|_| object(&mut r).is_some_and(|o| o.0 < 0x100 && o.1 >> 56 == 0))
            };
            let Some(p) = (at + 1..d.len()).find(good) else { break };
            r.p = p;
            continue;
        };
        let body = if packed { unpack(raw, left) } else { raw.to_vec() };
        let Some(n) = left.checked_sub(body.len() + 64) else { break };
        left = n;
        if let Entry::Vacant(e) = all.entry(id) {
            e.insert(Object { tag, body });
            order.push(id);
        }
    }
    (all, order)
}

/// The streams behind the objects, by their names: pictures among them. The
/// file is a Bento container, whose table of contents is named at its end.
fn streams(d: &[u8]) -> Vec<(String, &[u8])> {
    let mut named: HashMap<u32, String> = HashMap::new();
    let mut values: Vec<(u32, &[u8])> = Vec::new();
    let mut read = || -> Option<()> {
        let mut end = Input::at(d, d.len().checked_sub(24)?);
        if end.take(8)? != b"\xA4CM\xA5Hdr\xD7" {
            return None;
        }
        end.take(8)?;
        let (at, n) = (end.u32()? as usize, end.u32()? as usize);
        let mut r = Input::at(d.get(..at.checked_add(n)?)?, at);
        let (mut object, mut property) = (0, 0);
        loop {
            match r.u8()? {
                1 => (object, property, _) = (r.u32()?, r.u32()?, r.u32()?),
                2 => (property, _) = (r.u32()?, r.u32()?),
                3 | 4 | 10..=15 => drop(r.u32()?),
                5 | 6 => {
                    let (at, n) = (r.u32()? as usize, r.u32()? as usize);
                    let v = d.get(at..at.checked_add(n)?).unwrap_or(&[]);
                    if property == 0x18 {
                        named.insert(object, codepage::decode(1252, v));
                    } else if object >= 0x10000 && !v.is_empty() {
                        values.push((property, v));
                    }
                }
                7 | 8 => drop(r.take(12)?),
                9 => {}
                _ => return None,
            }
        }
    };
    read();
    values.into_iter().filter_map(|(p, v)| Some((named.get(&p)?.trim_end_matches('\0').to_string(), v))).collect()
}

/// What a font says; bits of the mask tell which parts count.
#[derive(Clone)]
struct Font {
    mask: u16,
    size: f32,
    color: [u8; 3],
    face: usize,
}

#[derive(Clone, Copy, Default)]
struct Attributes {
    on: u16,
    mask: u16,
    under: u8,
    under_mask: u8,
}

#[derive(Default)]
struct Fonts {
    fonts: Vec<Font>,
    faces: Vec<String>,
    attributes: Vec<Attributes>,
}

fn color(r: &mut Input) -> Option<[u8; 3]> {
    Some([(r.u16()? >> 8) as u8, (r.u16()? >> 8) as u8, (r.u16()? >> 8) as u8])
}

/// The tables of fonts are somewhere in the document's object: they are
/// where all their counts and lengths fit together.
fn fonts(b: &[u8]) -> Option<Fonts> {
    let read = |at: usize| -> Option<Fonts> {
        let mut r = Input::at(b, at);
        let mut f = Fonts::default();
        let n = r.u16().filter(|n| (1..=5000).contains(n))?;
        for _ in 0..n {
            let mut c = Input::at(r.take(34)?, 0);
            let (mask, size) = (c.u16()?, c.points()?);
            c.p = 10;
            let color = color(&mut c)?;
            c.p = 28;
            let face = c.u16()? as usize;
            if !(0.0..=2000.0).contains(&size) || face > 5000 {
                return None;
            }
            f.fonts.push(Font { mask, size, color, face });
        }
        let n = r.u16().filter(|n| (1..=5000).contains(n))?;
        for _ in 0..n {
            let (all, own) = (r.u16()?, r.u16()?);
            if all != own.checked_add(2)? || own > 200 {
                return None;
            }
            f.faces.push(codepage::decode(1252, r.take(own as usize)?));
            r.take(12)?;
        }
        if r.u32()? != 0 {
            return None;
        }
        for _ in 0..r.u16()? {
            let c = r.take(12)?;
            f.attributes.push(Attributes { on: u16::from_le_bytes([c[0], c[1]]), mask: u16::from_le_bytes([c[2], c[3]]), under_mask: c[6], under: c[9] });
        }
        Some(f)
    };
    (0..b.len()).find_map(read)
}

impl Fonts {
    /// Text as attributes and a font (numbers from 1, 0 for none) change it.
    fn apply(&self, c: &mut Chars, attributes: usize, font: usize) {
        if let Some(f) = font.checked_sub(1).and_then(|n| self.fonts.get(n)) {
            if f.mask & 1 != 0 && f.size >= 1.0 {
                c.size = f.size;
            }
            if f.mask & 2 != 0 {
                c.color = Some(f.color);
            }
            if let Some(n) = f.face.checked_sub(1).and_then(|n| self.faces.get(n)).filter(|n| f.mask & 0x10 != 0 && !n.is_empty()) {
                c.font = n.clone();
            }
        }
        if let Some(a) = attributes.checked_sub(1).and_then(|n| self.attributes.get(n)) {
            let set = |bit: u16, v: &mut bool| {
                if a.mask & bit != 0 {
                    *v = a.on & bit != 0;
                }
            };
            set(1, &mut c.bold);
            set(2, &mut c.italic);
            set(4, &mut c.strike);
            if a.mask & 0x300 != 0 {
                c.vert = match a.on & 0x300 {
                    0x100 => 1,
                    0x200 => -1,
                    _ => 0,
                };
            }
            if a.under_mask & 2 != 0 {
                c.underline = if a.under > 1 { "single" } else { "" };
            }
        }
    }
}

/// A piece of a paragraph.
struct Piece<'a> {
    kind: u8,
    attributes: usize,
    font: usize,
    /// Levels of an outline that do not show it.
    hidden: u16,
    data: &'a [u8],
}

struct Paragraph<'a> {
    next: Id,
    style: Id,
    pieces: Vec<Piece<'a>>,
    /// Where it differs from its style.
    own: Vec<(&'a [u8], &'a [u8])>,
}

fn paragraph(b: &[u8]) -> Option<Paragraph<'_>> {
    let mut r = Input::at(b, 0);
    let next = r.id()?;
    r.id()?;
    let flags = r.u16()?;
    let style;
    if flags & 1 != 0 {
        r.u8()?;
        style = r.id()?;
        r.id()?;
    } else {
        r.take(3)?;
        if flags & 2 != 0 {
            for _ in 0..2 {
                r.id()?;
                r.u16()?;
            }
        }
        r.take(2)?;
        style = r.id()?;
        r.take(8)?;
        r.id()?;
        r.take(2)?;
    }
    let mut p = Paragraph { next, style, pieces: Vec::new(), own: Vec::new() };
    let mut rest = || -> Option<()> {
        loop {
            let kind = r.u8()?;
            if kind == 0 {
                break;
            }
            r.u8()?;
            let mut f = Piece { kind: kind & 0x7F, attributes: 0, font: 0, hidden: 0, data: &[] };
            if kind & 0x80 != 0 {
                loop {
                    let k = r.u8()?;
                    if k == 0 {
                        break;
                    }
                    let n = r.u8()? as usize;
                    let mut m = Input::at(r.take(n)?, 0);
                    match k {
                        1 => (f.attributes, f.font) = (m.u16()? as usize, m.u16()? as usize),
                        4 => {
                            m.p = 10;
                            f.hidden = m.u16()?;
                        }
                        _ => {}
                    }
                }
            }
            let n = r.u16()? as usize;
            f.data = r.take(n)?;
            p.pieces.push(f);
        }
        loop {
            let k = r.take(4)?;
            if k == b"SEnd" {
                return Some(());
            }
            let n = r.u16()? as usize;
            p.own.push((k, r.take(n)?));
        }
    };
    rest();
    Some(p)
}

/// Text is in the code page of Windows; what is not in it is between a zero
/// byte and a zero character, in UTF-16.
fn text(d: &[u8]) -> String {
    let mut s = String::new();
    let mut p = 0;
    while p < d.len() {
        if d[p] != 0 {
            let n = d[p..].iter().position(|b| *b == 0).unwrap_or(d.len() - p);
            s += &codepage::decode(1252, &d[p..p + n]);
            p += n;
            continue;
        }
        let all = d[p + 1..].chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]]));
        let wide: Vec<u16> = all.clone().take_while(|c| *c != 0).collect();
        if wide.len() == all.len() && wide.len() > 2 {
            // It does not end: the byte is not what it seems.
            p += 1;
            continue;
        }
        s.extend(char::decode_utf16(wide.iter().copied()).filter_map(|c| c.ok()));
        p += 3 + wide.len() * 2;
    }
    s
}

/// Space between lines or paragraphs: its kind (3 for none), points and
/// lines.
#[derive(Clone, Copy)]
struct Space {
    kind: u16,
    points: f32,
    lines: f32,
}

impl Space {
    fn of(&self, size: f32) -> f32 {
        match self {
            Space { kind: 3, .. } => 0.0,
            s if s.points > 0.0 => s.points,
            s => s.lines * size * 1.15,
        }
        .clamp(0.0, 500.0)
    }
}

/// How a paragraph looks.
#[derive(Clone)]
struct Look {
    chars: Chars,
    align: u8,
    /// Of the paragraph, its first line, the others, and at the right.
    indent: [f32; 4],
    /// Of the lines, between, before and after.
    space: [Space; 4],
    border: bool,
    back: Option<[u8; 3]>,
    tabs: bool,
    level: usize,
    bullet: Id,
    /// It has the place of a number, but none.
    skip: bool,
}

struct Reader<'a> {
    streams: Vec<(String, &'a [u8])>,
    all: HashMap<Id, Object>,
    order: Vec<Id>,
    /// The layouts that are parts of another one.
    parts: HashMap<Id, Vec<Id>>,
    fonts: Fonts,
    styles: HashMap<Id, Look>,
    w: Word,
    /// Paragraphs that have been shown.
    seen: HashSet<Id>,
    /// Numbers of the levels of each outline.
    counts: HashMap<Id, [u32; 17]>,
    depth: usize,
    in_note: bool,
    /// The next paragraph starts with the number of the note.
    mark: bool,
    /// The next paragraph starts a page.
    break_page: bool,
}

pub fn read(d: &[u8]) -> Package {
    let (all, order) = objects(d);
    let mut parts: HashMap<Id, Vec<Id>> = HashMap::new();
    for id in &order {
        let o = &all[id];
        if matches!(o.tag, tag::CELL | tag::ROW | tag::COLUMN | tag::HEADER | tag::FOOTER) {
            if let Some(p) = parent(&o.body) {
                parts.entry(p).or_default().push(*id);
            }
        }
    }
    let fonts = order.iter().map(|id| &all[id]).filter(|o| o.tag == tag::DOCUMENT).find_map(|o| fonts(&o.body)).unwrap_or_default();
    let mut r = Reader { streams: streams(d), all, order, parts, fonts, styles: HashMap::new(), w: Word::new(), seen: HashSet::new(), counts: HashMap::new(), depth: 0, in_note: false, mark: false, break_page: false };
    let last = r.pages();
    r.w.finish(&last)
}

/// Layouts say what they follow, what follows them, what is first and last
/// in them, if there is anything, and what they are in.
fn parent(b: &[u8]) -> Option<Id> {
    let mut r = Input::at(b, 0);
    r.links()?;
    if r.id()? != 0 {
        r.id()?;
    }
    r.id().filter(|p| *p != 0)
}

/// The place after a name, with its length before it.
fn after_name(b: &[u8], name: &[u8]) -> Option<usize> {
    let n = name.len() as u16;
    let mut key = (n + 2).to_le_bytes().to_vec();
    key.extend(n.to_le_bytes());
    key.extend(name);
    b.windows(key.len()).position(|w| w == key).map(|p| p + key.len())
}

impl Reader<'_> {
    fn body(&self, id: Id, tag: u16) -> Option<&[u8]> {
        self.all.get(&id).filter(|o| o.tag == tag).map(|o| &o.body[..])
    }

    /// The first object of a kind that some bytes refer to.
    fn refers(&self, b: &[u8], tag: u16) -> Option<Id> {
        (0..b.len()).find_map(|p| b[p..].first().filter(|n| **n != 0).and_then(|_| Input::at(b, p).id()).filter(|id| self.all.get(id).is_some_and(|o| o.tag == tag)))
    }

    /// What a layout says after its story.
    fn after_story<'a>(&self, b: &'a [u8]) -> (Option<Id>, &'a [u8]) {
        let from = after_name(b, b"Page").or_else(|| after_name(b, b"Header")).or_else(|| after_name(b, b"Footer")).unwrap_or(0);
        for p in from..b.len() {
            let mut r = Input::at(b, p);
            if let Some(id) = r.id().filter(|id| self.body(*id, tag::STORY).is_some()) {
                return (Some(id), &b[r.p..]);
            }
        }
        (None, b)
    }

    /// Lengths of the first object of a kind that a layout refers to.
    fn lengths(&self, layout: &[u8], tag: u16) -> Option<[f32; 4]> {
        let mut r = Input::at(self.body(self.refers(layout, tag)?, tag)?, 0);
        r.links()?;
        Some([r.points()?, r.points()?, r.points()?, r.points()?])
    }

    /// Shows the stories of all pages; returns the last section.
    fn pages(&mut self) -> Section {
        let mut last: Option<Section> = None;
        for id in self.order.clone() {
            let Some(b) = self.body(id, tag::PAGE) else { continue };
            let (Some(story), _) = self.after_story(b) else { continue };
            if !self.first(story).is_some_and(|p| !self.seen.contains(&p)) {
                continue;
            }
            if let Some(s) = last.take() {
                self.w.section(&s);
            }
            let s = self.section(id);
            self.break_page = false;
            self.story(story, s.width - s.margin[1] - s.margin[3]);
            last = Some(s);
        }
        if self.seen.is_empty() {
            // Without a page the text is still in the stories.
            for id in self.order.clone() {
                if self.body(id, tag::STORY).is_some() {
                    self.story(id, 468.0);
                }
            }
        }
        last.unwrap_or_else(|| page(0.0, 0.0))
    }

    fn section(&mut self, id: Id) -> Section {
        let (_, b) = self.after_story(self.body(id, tag::PAGE).unwrap_or(&[]));
        let size = self.lengths(b, tag::SIZE).unwrap_or([0.0; 4]);
        let margin = self.lengths(b, tag::MARGINS).filter(|m| m.iter().any(|v| *v > 0.0));
        let mut edges: [Option<(Id, [f32; 4], [f32; 4])>; 2] = [None, None];
        for part in self.parts.get(&id).into_iter().flatten() {
            for (n, t) in [tag::HEADER, tag::FOOTER].into_iter().enumerate() {
                if let Some(b) = self.body(*part, t) {
                    let (Some(story), b) = self.after_story(b) else { continue };
                    let inner = self.lengths(b, tag::MARGINS).unwrap_or([72.0, if n == 0 { 32.4 } else { 3.6 }, 72.0, if n == 0 { 3.6 } else { 32.4 }]);
                    edges[n] = Some((story, self.lengths(b, tag::SIZE).unwrap_or([0.0; 4]), inner));
                }
            }
        }
        // The footer is as wide as the page and ends where it ends.
        let foot = edges[1].map(|e| (e.1[0], e.1[3] + e.1[1])).filter(|f| size[0] == 0.0 && f.0 > 72.0 && f.1 > 72.0);
        let (width, height) = foot.unwrap_or((size[0], size[1]));
        let mut s = page(width, height);
        if let Some([left, top, right, bottom]) = margin {
            s.margin = [top, right, bottom, left].map(|v| v.clamp(0.0, 1000.0));
        } else {
            for (n, at) in [(0, 0), (1, 2)] {
                if let Some(h) = edges[n].map(|e| e.1[1]).filter(|h| (1.0..s.height / 2.0).contains(h)) {
                    s.margin[at] = h;
                }
            }
        }
        if s.margin[1] + s.margin[3] > s.width - 36.0 {
            (s.margin[1], s.margin[3]) = (0.0, 0.0);
        }
        if s.margin[0] + s.margin[2] > s.height - 36.0 {
            (s.margin[0], s.margin[2]) = (0.0, 0.0);
        }
        for (n, e) in edges.into_iter().enumerate() {
            let Some((story, _, inner)) = e else { continue };
            self.w.open();
            self.story(story, s.width - s.margin[1] - s.margin[3]);
            let content = self.w.close();
            if n == 0 {
                s.header = inner[1].clamp(0.0, s.height / 2.0);
                s.headers[2] = Some(self.w.header(&content, false));
            } else {
                s.footer = inner[3].clamp(0.0, s.height / 2.0);
                s.footers[2] = Some(self.w.header(&content, true));
            }
        }
        s
    }

    /// The first paragraph of a story.
    fn first(&self, story: Id) -> Option<Id> {
        let b = self.body(story, tag::STORY)?;
        let mut r = Input::at(b, after_name(b, b"Story")?);
        r.links()?;
        r.take(2)?;
        // A byte more is there in some versions.
        let at = r.p;
        (at..at + 3).find_map(|p| Input::at(b, p).id().filter(|id| self.all.get(id).is_some_and(|o| o.tag == tag::PARA)))
    }

    fn story(&mut self, story: Id, width: f32) {
        if self.depth > 12 {
            return;
        }
        self.depth += 1;
        let mut at = self.first(story);
        while let Some(id) = at.filter(|id| self.seen.insert(*id)) {
            // The paragraph's bytes stay while the document changes.
            let Some(b) = self.all.get_mut(&id).filter(|o| o.tag == tag::PARA).map(|o| std::mem::take(&mut o.body)) else { break };
            let Some(p) = paragraph(&b) else { break };
            self.paragraph(&p, width);
            at = Some(p.next).filter(|id| *id != 0);
        }
        self.depth -= 1;
    }

    fn style(&mut self, id: Id) -> Look {
        if let Some(l) = self.styles.get(&id) {
            return l.clone();
        }
        let none = Space { kind: 3, points: 0.0, lines: 1.0 };
        let mut l = Look {
            chars: Chars { font: "Times New Roman".into(), size: 12.0, ..Chars::default() },
            align: 0,
            indent: [0.0; 4],
            space: [none; 4],
            border: false,
            back: None,
            tabs: false,
            level: 1,
            bullet: 0,
            skip: false,
        };
        if let Some(b) = self.body(id, tag::STYLE) {
            // The first length that fits is that of the name.
            let name = (0..b.len().saturating_sub(4)).find_map(|p| {
                let n = u16::from_le_bytes([b[p + 2], b[p + 3]]) as usize;
                (n > 0 && u16::from_le_bytes([b[p], b[p + 1]]) as usize == n + 2 && b.get(p + 4..p + 4 + n)?.iter().all(|c| *c >= 32)).then_some(p + 4 + n)
            });
            let from = name.unwrap_or(0);
            let mut r = Input::at(b, from + 7);
            if let (Some(a), Some(f)) = (r.u16(), r.u16()) {
                self.fonts.apply(&mut l.chars, a as usize, f as usize);
            }
            let rest = &b[from..];
            for t in [tag::ALIGN, tag::INDENT, tag::BORDER, tag::SPACING, tag::NUMBER, tag::TAB_STOPS, tag::BACK] {
                if let Some(id) = self.refers(rest, t) {
                    self.change(&mut l, id, true);
                }
            }
            l.bullet = self.refers(rest, tag::BULLET).unwrap_or(0);
        }
        self.styles.insert(id, l.clone());
        l
    }

    /// Takes what an object says of paragraphs: all of it, or what it says
    /// that it changes.
    fn change(&self, l: &mut Look, id: Id, all: bool) -> Option<()> {
        let o = self.all.get(&id)?;
        let mut r = Input::at(&o.body, 0);
        r.links()?;
        let mask = |r: &mut Input| -> Option<u16> {
            r.take(4)?;
            let m = r.u16()?;
            r.take(4)?;
            Some(if all { 0xFFFF } else { m })
        };
        let m = mask(&mut r)?;
        match o.tag {
            tag::ALIGN => l.align = r.u8()?,
            tag::INDENT => {
                for (n, v) in l.indent.iter_mut().enumerate() {
                    let p = r.points()?;
                    if m & 1 << n != 0 {
                        *v = p.clamp(-1000.0, 1000.0);
                    }
                }
            }
            tag::SPACING => {
                // The second is not in older files.
                let old = o.body.len() - r.p < 88;
                for (n, s) in l.space.iter_mut().enumerate() {
                    if n == 1 && old {
                        r.take(4)?;
                        continue;
                    }
                    let m = mask(&mut r)?;
                    let v = Space { kind: r.u16()?, points: r.points()?, lines: r.points()? };
                    r.take(2)?;
                    if m & 1 != 0 {
                        s.kind = v.kind;
                    }
                    if m & 2 != 0 {
                        s.points = v.points;
                    }
                    if m & 4 != 0 {
                        s.lines = v.lines;
                    }
                }
            }
            tag::BORDER => l.border = r.u16()? & 0xF != 0,
            tag::BACK => {
                let kind = r.u16()?;
                l.back = Some(color(&mut r)?).filter(|_| kind != 0);
            }
            tag::NUMBER => {
                r.take(2)?;
                l.level = (r.u16()? as usize).clamp(1, 15);
            }
            tag::TAB_STOPS => {
                let list = self.body(self.refers(&o.body[r.p..], tag::TABS)?, tag::TABS)?;
                l.tabs = list.len() > 11;
            }
            _ => {}
        }
        Some(())
    }

    fn paragraph(&mut self, p: &Paragraph, width: f32) {
        let mut l = self.style(p.style);
        for (k, d) in &p.own {
            if *k == b"PBlt" {
                let mut r = Input::at(d, 2);
                l.skip = r.u16().unwrap_or(0) & 0x10 != 0;
                r.p = 10;
                l.bullet = r.id().unwrap_or(0);
            } else if let Some(id) = Input::at(d, 0).id() {
                self.change(&mut l, id, false);
            }
        }
        let plain: String = p.pieces.iter().filter(|p| p.kind == 2).map(|p| text(p.data)).collect();
        let [all, first, rest, right] = l.indent;
        let mut para = Para {
            align: match l.align {
                1 => "right",
                2 => "center",
                3 | 4 => "both",
                // Numbers end at the right, text starts at the left.
                6 if !plain.trim().is_empty() && plain.chars().any(|c| c.is_ascii_digit()) && plain.chars().all(|c| c.is_ascii_digit() || " \u{A0}.,-+%()€$£".contains(c)) => "right",
                _ => "left",
            },
            left: all + rest,
            right,
            first: first - rest,
            before: l.space[2].of(l.chars.size),
            after: l.space[3].of(l.chars.size),
            line: match l.space[0] {
                s if s.points > 0.0 && s.kind != 3 => LineHeight::AtLeast(s.points),
                s if s.lines > 0.1 && s.lines < 20.0 => LineHeight::Times(s.lines),
                _ => LineHeight::Times(1.0),
            },
            shade: l.back,
            page_break_before: std::mem::take(&mut self.break_page),
            ..Para::default()
        };
        if l.border {
            (para.left, para.right) = (para.left + 8.0, para.right + 8.0);
            for b in &mut para.borders[..4] {
                *b = Some(Line { space: 7.0, ..Line::single(1.0, [0; 3]) });
            }
        }
        if l.tabs {
            para.tabs = vec![TabStop { at: width / 2.0, align: "center", leader: "" }, TabStop { at: width, align: "right", leader: "" }];
        }
        let mark = std::mem::take(&mut self.mark);
        if mark || self.all.get(&l.bullet).is_some_and(|o| o.tag == tag::BULLET) {
            if !l.skip {
                if mark {
                    self.w.note_mark(&l.chars, false);
                } else {
                    self.number(l.bullet, l.level, &l.chars);
                }
                self.w.text(&l.chars, if first > 0.0 { "\t" } else { " " });
                para.first = -rest;
                if (first - rest).abs() > 0.5 {
                    para.tabs.push(TabStop { at: all + first, align: "left", leader: "" });
                }
            }
        }
        let (mut tables, mut frames) = (Vec::new(), Vec::new());
        let last = |n: usize| p.pieces[n + 1..].iter().all(|f| matches!(f.kind, 1 | 4));
        for (n, f) in p.pieces.iter().enumerate() {
            let mut c = l.chars.clone();
            self.fonts.apply(&mut c, f.attributes, f.font);
            match f.kind {
                2 => self.w.text(&c, &text(f.data)),
                3 => tables.extend(Input::at(f.data, 0).id()),
                6 => frames.extend(Input::at(f.data, 0).id()),
                // A place to hyphenate.
                11 => self.w.text(&c, "\u{AD}"),
                // Tabs at the end do not start a line.
                4 if c.underline.is_empty() && last(n) => {}
                4 => self.w.text(&c, "\t"),
                5 if last(n) => self.break_page = true,
                5 => self.w.break_to("page"),
                7 => self.note(f.data, &c),
                0x14 => self.w.field(&c, "PAGE", "1"),
                0x16 if f.data.first() == Some(&9) => self.w.field(&c, "NUMPAGES", "1"),
                0x42 => self.w.text(&c, &super::text_in(&c.font, 1252, f.data)),
                _ => {}
            }
        }
        for id in frames {
            if !self.picture(id, width) {
                tables.push(id);
            }
        }
        // A paragraph that is there for a table only takes no line.
        if tables.is_empty() || !plain.trim().is_empty() {
            self.w.para(&para, &l.chars);
        }
        for t in tables {
            self.layout(t, width);
        }
    }

    /// The text of a note.
    fn note(&mut self, d: &[u8], c: &Chars) {
        let Some(id) = Input::at(d, 0).id() else { return };
        let Some(b) = self.all.get(&id).map(|o| &o.body[..]) else { return };
        let Some(story) = self.refers(b, tag::STORY) else { return };
        if std::mem::replace(&mut self.in_note, true) {
            return;
        }
        self.w.open();
        self.mark = true;
        self.story(story, 400.0);
        let content = self.w.close();
        (self.in_note, self.mark) = (false, false);
        self.w.note(c, &content, false);
    }

    /// The number or the sign of a paragraph.
    fn number(&mut self, bullet: Id, level: usize, c: &Chars) {
        let counts = self.counts.entry(bullet).or_insert([0; 17]);
        counts[level] += 1;
        counts[level + 1..].fill(0);
        let counts = *counts;
        let Some(first) = self.body(bullet, tag::BULLET).and_then(|b| self.refers(b, tag::STORY)).and_then(|s| self.first(s)) else { return };
        let Some(b) = self.body(first, tag::PARA).map(|b| b.to_vec()) else { return };
        for f in paragraph(&b).into_iter().flat_map(|p| p.pieces).filter(|f| f.hidden & 1 << level == 0) {
            let mut c = c.clone();
            self.fonts.apply(&mut c, f.attributes, f.font);
            let mut r = Input::at(f.data, 0);
            let shown = match f.kind {
                2 => text(f.data),
                0x42 => super::text_in(&c.font, 1252, f.data),
                0x0C => {
                    let (kind, of) = (r.u32().unwrap_or(1), r.u32().unwrap_or(1) as usize);
                    let n = counts.get(of).map_or(1, |n| *n).max(1);
                    let kinds = ["decimal", "decimal", "upperLetter", "lowerLetter", "upperRoman", "lowerRoman"];
                    props::number(n as i32, kinds.get(kind as usize).unwrap_or(&"decimal"))
                }
                _ => continue,
            };
            self.w.text(&c, &shown);
        }
    }

    /// Shows a frame with a picture; its data is in a stream with the number
    /// of the picture in its name.
    fn picture(&mut self, frame: Id, width: f32) -> bool {
        let Some(b) = self.body(frame, tag::FRAME) else { return false };
        let b = &b[after_name(b, b"Frame").unwrap_or(0)..];
        let Some(id) = self.refers(b, tag::PICTURE) else { return false };
        let name = format!("Gr{:X},", id & 0xFFFF);
        let Some(data) = self.streams.iter().find(|s| s.0.starts_with(&name) && s.0.ends_with("-D")).map(|s| s.1.to_vec()) else { return true };
        let [mut w, mut h, x, y] = self.lengths(b, tag::SIZE).unwrap_or([0.0; 4]);
        if !(1.0..=2000.0).contains(&w) || !(1.0..=2000.0).contains(&h) {
            return true;
        }
        if w > width {
            (w, h) = (width, h * width / w);
        }
        let drawing = Word::picture(self.w.media(data), w, h, [0.0; 4], 0.0);
        if x == 0.0 && y == 0.0 {
            self.w.inline(w, h, &drawing);
        } else {
            let place = Float { across: ("page", Spot::At(x)), down: ("page", Spot::At(y)), ..Float::default() };
            self.w.float(w, h, &place, &drawing);
        }
        true
    }

    /// A table or a frame that a paragraph holds.
    fn layout(&mut self, id: Id, width: f32) {
        let Some(o) = self.all.get(&id) else { return };
        if o.tag == tag::FRAME {
            if let Some(story) = after_name(&o.body, b"Frame").and_then(|p| self.refers(&o.body[p..], tag::STORY)) {
                self.story(story, width);
            }
            return;
        }
        let lines = o.tag == tag::TABLE_FRAME;
        if !lines && o.tag != tag::COLUMNS_FRAME || self.depth > 8 {
            return;
        }
        let Some(at) = self.refers(&o.body, tag::TABLE_LAYOUT) else { return };
        let Some(b) = self.body(at, tag::TABLE_LAYOUT) else { return };
        let shape = self.refers(b, tag::TABLE).and_then(|t| {
            let b = self.body(t, tag::TABLE)?;
            let mut r = Input::at(b, after_name(b, b"Table")?);
            r.links()?;
            r.take(5)?;
            Some((r.u16()? as usize, r.points()?, r.points()?))
        });
        let Some((columns, height, usual)) = shape.filter(|s| (1..=256).contains(&s.0)) else { return };
        let mut widths = vec![usual.clamp(2.0, 2000.0); columns];
        let mut rows = Vec::new();
        for part in self.parts.get(&at).into_iter().flatten() {
            if let Some(b) = self.body(*part, tag::COLUMN) {
                let Some(mut r) = b.len().checked_sub(8).map(|p| Input::at(b, p)) else { continue };
                let (n, _, w) = (r.u8(), r.u8(), r.points().unwrap_or(0.0));
                // Columns without a width share what is left.
                if let Some(v) = n.and_then(|n| widths.get_mut(n as usize)) {
                    *v = if w >= 1.0 { w.min(2000.0) } else { 0.0 };
                }
            } else if let Some(b) = self.body(*part, tag::ROW) {
                let mut r = Input::at(b, after_name(b, b"Row").unwrap_or(b.len()));
                if let (Some(_), Some(n), Some(h)) = (r.u16(), r.u16(), r.points()) {
                    rows.push((n, h, *part));
                }
            }
        }
        let free = widths.iter().filter(|w| **w == 0.0).count();
        if free > 0 {
            let left = ((width - widths.iter().sum::<f32>()) / free as f32).max(20.0);
            widths.iter_mut().filter(|w| **w == 0.0).for_each(|w| *w = left);
        }
        let sum: f32 = widths.iter().sum();
        if sum > width + 12.0 {
            widths.iter_mut().for_each(|w| *w *= width / sum);
        }
        let pad = if lines { [0.3, 5.4, 0.3, 5.4] } else { [0.0, 10.8, 0.0, 0.0] };
        rows.sort_by_key(|r| r.0);
        rows.dedup_by_key(|r| r.0);
        let mut t = Table { grid: widths.clone(), pad, ..Table::default() };
        let line = lines.then(|| Line::single(0.5, [0; 3]));
        for (n, h, row) in rows {
            let mut cells: Vec<Option<Id>> = vec![None; columns];
            for (order, part) in self.parts.get(&row).into_iter().flatten().enumerate() {
                let Some(b) = self.body(*part, tag::CELL) else { continue };
                let place = self.cell_column(b, n).unwrap_or(order);
                if let Some(c) = cells.get_mut(place) {
                    *c = after_name(b, b"Cell").and_then(|p| self.refers(&b[p..], tag::STORY));
                }
            }
            let mut r = Row { height: Some((if h > 1.0 { h } else { height }.clamp(1.0, 2000.0), false)), ..Row::default() };
            for (story, w) in cells.into_iter().zip(&widths) {
                self.w.open();
                match story {
                    Some(s) => self.story(s, w - pad[1] - pad[3]),
                    None => self.w.para(&Para::default(), &Chars { size: 8.0, ..Chars::default() }),
                }
                let content = self.w.close();
                r.cells.push(Cell { width: *w, span: 1, borders: [line, line, line, line], content, ..Cell::default() });
            }
            t.rows.push(r);
        }
        if !t.rows.is_empty() {
            self.w.table(&t);
        }
    }

    /// The column of a cell: it follows the number of its row, before three
    /// more objects that the cell refers to.
    fn cell_column(&self, b: &[u8], row: u16) -> Option<usize> {
        [24usize, 22, 20, 18, 16, 14, 12].into_iter().filter_map(|n| b.len().checked_sub(n)).find_map(|p| {
            let mut r = Input::at(b, p);
            let (n, column) = (r.u16()?, r.u8()?);
            for _ in 0..3 {
                let id = r.id()?;
                if id != 0 && !self.all.contains_key(&id) {
                    return None;
                }
            }
            (n == row && b.len() - r.p <= 2).then_some(column as usize)
        })
    }
}

/// A page, of the usual size when it says none.
fn page(width: f32, height: f32) -> Section {
    let known = |v: f32, usual: f32| if v > 72.0 && v < 5000.0 { v } else { usual };
    Section { width: known(width, 612.0), height: known(height, 792.0), margin: [72.0; 4], header: 32.4, footer: 32.4, ..Section::default() }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NONE: [u8; 7] = [0; 7];

    fn id(n: u16) -> [u8; 3] {
        [1, n as u8, (n >> 8) as u8]
    }

    fn name(t: &str) -> Vec<u8> {
        let n = t.len() as u8;
        [&[n + 2, 0, n, 0], t.as_bytes()].concat()
    }

    fn points(v: f32) -> [u8; 4] {
        ((v * 65536.0) as i32).to_le_bytes()
    }

    /// Writes an object with its bytes as they are.
    fn put(f: &mut Vec<u8>, n: u16, tag: u16, body: &[&[u8]]) {
        let b = body.concat();
        f.extend(tag.to_le_bytes());
        f.push(0x24);
        f.extend(id(n));
        f.push(1);
        f.extend((b.len() as u16).to_le_bytes());
        f.extend(b);
    }

    fn para(f: &mut Vec<u8>, n: u16, next: &[u8], story: u16, pieces: &[&[u8]], own: &[&[u8]]) {
        put(f, n, tag::PARA, &[next, &NONE, &[0; 5], &[0; 2], &id(90), &[0; 8], &id(story), &[1, 0], &pieces.concat(), &[0], &own.concat(), b"SEnd"]);
    }

    fn piece(kind: u8, look: Option<[u8; 4]>, d: &[u8]) -> Vec<u8> {
        let look = look.map_or(Vec::new(), |l| [&[1, 4], &l[..], &[0]].concat());
        [&[kind | if look.is_empty() { 0 } else { 0x80 }, 1], &look[..], &[d.len() as u8, 0], d].concat()
    }

    fn story(f: &mut Vec<u8>, n: u16, first: u16) {
        put(f, n, tag::STORY, &[&NONE, &name("Story"), &NONE, &NONE, &[0; 2], &id(first), &id(first)]);
    }

    #[test]
    fn packed() {
        assert_eq!(unpack(&[0x02, 0x49, 7, 8, 0x80, 9, 0xC1, 5, 6], 100), [0, 0, 0, 0, 0, 7, 8, 0, 9, 5, 6]);
        assert_eq!(text(b"\0\x19\x20\0\0" as &[u8]), "\u{2019}");
        assert_eq!(text(b"a\0\x18\x20\0\0b"), "a\u{2018}b");
    }

    #[test]
    fn page_with_list_and_table() {
        let mut f = b"WordPro\0\0\0\0\0\0\0\0\0LWP7".to_vec();
        f.resize(FIRST, 0);
        // Fonts: 12 points, and 20 points in red; bold.
        let font = |mask: u8, size: f32, red: u8| {
            let mut b = [0u8; 34];
            b[0] = mask;
            b[2..6].copy_from_slice(&points(size));
            b[11] = red;
            b[28] = 1;
            b
        };
        let face = [&name("Arial")[..], &[0; 12]].concat();
        put(&mut f, 99, tag::DOCUMENT, &[&[0; 9], &[2, 0], &font(0x11, 12.0, 0), &font(3, 20.0, 255), &[1, 0], &face, &[0; 4], &[1, 0], &[1, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0]]);
        put(&mut f, 90, tag::STYLE, &[&[0; 14], &name("Default Text"), &[0; 3], &[0, 0, 1, 0, 0, 0, 1, 0], &[0; 5]]);
        // A page of 400 by 500 points.
        put(&mut f, 1, tag::PAGE, &[&NONE, &NONE, &NONE, &NONE, &name("Page"), &NONE, &id(2), &id(3), &id(4), &[0; 8]]);
        put(&mut f, 3, tag::SIZE, &[&NONE, &NONE, &points(400.0), &points(500.0), &[0; 12]]);
        put(&mut f, 4, tag::MARGINS, &[&NONE, &NONE, &points(50.0), &points(40.0), &points(50.0), &points(40.0), &[0; 8]]);
        story(&mut f, 2, 10);
        para(&mut f, 10, &id(11), 2, &[&piece(2, None, b"Hello "), &piece(2, Some([1, 0, 2, 0]), b"red"), &piece(1, None, b"")], &[]);
        let (bullet, number) = ([&b"PBlt"[..], &[15, 0, 1, 0, 1, 0, 1, 0, 1, 0, 0, 0], &id(20), &[0; 2]].concat(), [&b"PNum"[..], &[3, 0], &id(22)].concat());
        para(&mut f, 11, &id(12), 2, &[&piece(2, None, b"one"), &piece(1, None, b"")], &[&bullet, &number]);
        para(&mut f, 12, &id(13), 2, &[&piece(2, None, b"two"), &piece(1, None, b"")], &[&bullet, &number]);
        para(&mut f, 13, &NONE, 2, &[&piece(3, None, &id(30)), &piece(1, None, b"")], &[]);
        // Letters in brackets.
        put(&mut f, 20, tag::BULLET, &[&NONE, &NONE, &name("Outline"), &id(21), &[0; 9]]);
        put(&mut f, 22, tag::NUMBER, &[&NONE, &NONE, &[1, 0, 2, 0, 2, 0, 3, 0, 0, 0], &[2, 0, 4, 0], &[0; 4]]);
        story(&mut f, 21, 23);
        para(&mut f, 23, &NONE, 21, &[&piece(0x0C, None, &[3, 0, 0, 0, 4, 0, 0, 0]), &piece(2, None, b")")], &[]);
        // One row with two cells, the second of which comes first.
        put(&mut f, 30, tag::TABLE_FRAME, &[&NONE, &NONE, &id(31), &id(31), &id(1), &[0; 9]]);
        put(&mut f, 31, tag::TABLE_LAYOUT, &[&NONE, &NONE, &id(33), &id(33), &id(30), &id(32), &[0; 9]]);
        put(&mut f, 32, tag::TABLE, &[&NONE, &name("Table"), &id(41), &id(30), &[0; 3], &[1, 0, 2, 0], &points(14.0), &points(150.0), &[0; 9]]);
        put(&mut f, 33, tag::ROW, &[&NONE, &NONE, &id(34), &id(35), &id(31), &name("Row"), &[0; 4], &points(20.0), &[0; 5]]);
        for (cell, column) in [(35u16, 1u8), (34, 0)] {
            put(&mut f, cell, tag::CELL, &[&NONE, &NONE, &NONE, &id(33), &[0; 9], &name("Cell"), &[0; 2], &id(cell + 6), &NONE, &NONE, &[0, 0, column], &NONE, &NONE, &NONE]);
            story(&mut f, cell + 6, cell + 16);
            para(&mut f, cell + 16, &NONE, cell + 6, &[&piece(2, None, if column == 0 { b"left" } else { b"right" }), &piece(1, None, b"")], &[]);
        }
        f.extend([0; 3]);
        assert!(is_lwp(&f));
        let p = read(&f);
        let x = String::from_utf8_lossy(&p.part("word/document.xml").unwrap()).into_owned();
        let shown: String = x.split("<t").skip(1).filter_map(|t| Some(t.split_once('>')?.1.split_once("</t>")?.0)).collect();
        assert_eq!(shown, "Hello reda) oneb) twoleftright", "{x}");
        assert!(x.contains("FF0000") && x.contains("Arial"), "{x}");
        // Files that end early are read as far as they go.
        for n in (0..f.len()).step_by(7) {
            read(&f[..n]);
        }
    }
}
