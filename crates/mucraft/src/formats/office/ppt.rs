//! PowerPoint 97 to 2003 presentations ([MS-PPT]), read into a presentation
//! of today: the slides with what their masters show, the text with the
//! formatting of the master's levels.

use super::cfb::Cfb;
use super::deck::{self, Bullet, Deck, Lines, Run};
use super::escher::{self, i16_at, i32_at, records, u16_at, u32_at, Look, Props, Record, Shape};
use super::package::Package;
use crate::error::{Error, Result};
use std::cell::RefCell;
use std::collections::HashMap;
use std::fmt::Write;

/// Master units in a point.
const UNIT: f32 = 8.0;

/// Formatting of text: values of paragraphs and characters by the bits that
/// tell of them in masks.
#[derive(Clone, Default)]
struct Format {
    p: [Option<i32>; 24],
    c: [Option<i32>; 28],
    tabs: Option<Vec<(i32, u16)>>,
}

impl Format {
    fn over(&mut self, o: &Format) {
        for (a, b) in self.p.iter_mut().zip(&o.p).chain(self.c.iter_mut().zip(&o.c)) {
            if b.is_some() {
                *a = *b;
            }
        }
        if o.tabs.is_some() {
            self.tabs.clone_from(&o.tabs);
        }
    }
}

struct Cursor<'a> {
    d: &'a [u8],
    at: usize,
}

impl<'a> Cursor<'a> {
    fn new(d: &'a [u8]) -> Cursor<'a> {
        Cursor { d, at: 0 }
    }

    fn u16(&mut self) -> Option<u16> {
        let b = self.d.get(self.at..self.at + 2)?;
        self.at += 2;
        Some(u16::from_le_bytes([b[0], b[1]]))
    }

    fn u32(&mut self) -> Option<u32> {
        Some(self.u16()? as u32 | (self.u16()? as u32) << 16)
    }

    fn i16(&mut self) -> Option<i32> {
        Some(self.u16()? as i16 as i32)
    }

    fn tabs(&mut self) -> Option<Vec<(i32, u16)>> {
        let n = self.u16()?;
        let mut v = Vec::new();
        for _ in 0..n {
            let t = (self.i16()?, self.u16()?);
            if v.len() < 64 {
                v.push(t);
            }
        }
        Some(v)
    }

    /// Reads exceptions for paragraphs.
    fn para(&mut self, f: &mut Format) -> Option<()> {
        let m = self.u32()?;
        let on = |b: u32| m >> b & 1 == 1;
        if m & 0xF != 0 {
            let v = self.u16()?;
            for b in (0..4).filter(|b| on(*b)) {
                f.p[b as usize] = Some((v >> b & 1) as i32);
            }
        }
        for b in [7, 4, 6] {
            if on(b) {
                f.p[b as usize] = Some(self.i16()?);
            }
        }
        if on(5) {
            f.p[5] = Some(self.u32()? as i32);
        }
        for b in [11, 12, 13, 14, 8, 10, 15] {
            if on(b) {
                f.p[b as usize] = Some(self.i16()?);
            }
        }
        if on(20) {
            f.tabs = Some(self.tabs()?);
        }
        if on(16) {
            f.p[16] = Some(self.i16()?);
        }
        if m >> 17 & 7 != 0 {
            self.u16()?;
        }
        if on(21) {
            f.p[21] = Some(self.i16()?);
        }
        Some(())
    }

    /// Reads exceptions for characters.
    fn chars(&mut self, f: &mut Format) -> Option<()> {
        let m = self.u32()?;
        let on = |b: u32| m >> b & 1 == 1;
        if m & 0x3EB7 != 0 {
            let v = self.u16()?;
            for b in (0..10).filter(|b| on(*b)) {
                f.c[b as usize] = Some((v >> b & 1) as i32);
            }
            if m & 0x3C00 != 0 {
                f.c[10] = Some((v >> 10 & 15) as i32);
            }
        }
        for b in [16, 21, 22, 23, 17] {
            if on(b) {
                f.c[b as usize] = Some(self.i16()?);
            }
        }
        if on(18) {
            f.c[18] = Some(self.u32()? as i32);
        }
        if on(19) {
            f.c[19] = Some(self.i16()?);
        }
        if on(20) {
            self.u32()?;
        }
        for b in [24, 25] {
            if on(b) {
                f.c[b as usize] = Some(self.i16()?);
            }
        }
        if on(26) {
            self.u32()?;
        }
        Some(())
    }

    /// Reads numbering (the exceptions of PowerPoint 2000) with what
    /// follows it.
    fn numbering(&mut self) -> Option<Option<(u16, i32)>> {
        let m = self.u32()?;
        if m >> 23 & 1 == 1 {
            self.u16()?;
        }
        let has = if m >> 25 & 1 == 1 { self.u16()? != 0 } else { false };
        let scheme = if m >> 24 & 1 == 1 { Some((self.u16()?, self.i16()?)) } else { None };
        if m >> 26 & 1 == 1 {
            self.u32()?;
        }
        self.chars(&mut Format::default())?;
        let m = self.u32()?;
        for b in [0, 1, 2, 6] {
            if m >> b & 1 == 1 {
                self.u16()?;
            }
        }
        if m >> 5 & 1 == 1 {
            self.u32()?;
        }
        if m >> 9 & 1 == 1 {
            for _ in 0..self.u32()? {
                self.u32()?;
            }
        }
        Some(has.then(|| scheme.unwrap_or((3, 1))))
    }
}

/// The formatting of the five levels of each kind of text.
type Styles = Vec<[Format; 5]>;

/// Reads the styles of a master over those it starts from.
fn styles(r: &[Record], base: &Styles) -> Styles {
    let mut own: Vec<Option<[Format; 5]>> = vec![None; 9];
    for r in r.iter().filter(|r| r.kind == 0x0FA3 && r.instance < 9) {
        let mut v: [Format; 5] = Default::default();
        let mut c = Cursor::new(r.body);
        for i in 0..c.u16().unwrap_or(0).min(5) as usize {
            let level = if r.instance >= 5 { c.u16().unwrap_or(0) as usize } else { i };
            let mut f = Format::default();
            if c.para(&mut f).is_none() || c.chars(&mut f).is_none() {
                break;
            }
            if let Some(l) = v.get_mut(level) {
                *l = f;
            }
        }
        own[r.instance as usize] = Some(v);
    }
    let mut out: Styles = Vec::new();
    for kind in 0..9 {
        // Centred titles start from titles, the other bodies from the body.
        let mut v = match kind {
            5 | 7 | 8 => out[1].clone(),
            6 => out[0].clone(),
            _ => base[kind].clone(),
        };
        if let Some(o) = &own[kind] {
            let mut sum = Format::default();
            for (l, f) in v.iter_mut().zip(o) {
                sum.over(f);
                l.over(&sum);
            }
        }
        out.push(v);
    }
    out
}

/// Something in a text that stands for other text.
#[derive(Clone, Copy, PartialEq)]
enum Field {
    Number,
    Date,
    Header,
    Footer,
}

/// A text with its formatting, as the records hold it.
#[derive(Clone, Default)]
struct Text<'a> {
    kind: u32,
    chars: Vec<u16>,
    style: &'a [u8],
    ruler: &'a [u8],
    /// Levels of the paragraphs of masters.
    levels: &'a [u8],
    fields: Vec<(u32, Field)>,
    links: Vec<(u32, u32, u32)>,
    /// This is the text of the slide with this number in its outline.
    outline: Option<u32>,
}

/// The texts in a sequence of records.
fn texts<'a>(r: impl Iterator<Item = Record<'a>>) -> Vec<Text<'a>> {
    let mut out: Vec<Text> = Vec::new();
    let mut link = 0;
    for r in r {
        if matches!(r.kind, 0x0F9F | 0x0F9E) {
            out.push(Text { kind: u32_at(r.body, 0), outline: (r.kind == 0x0F9E).then(|| u32_at(r.body, 0)), ..Default::default() });
            continue;
        }
        let Some(t) = out.last_mut() else { continue };
        match r.kind {
            0x0FA0 => t.chars = r.body.chunks_exact(2).map(|b| u16::from_le_bytes([b[0], b[1]])).collect(),
            0x0FA8 => t.chars = r.body.iter().map(|b| *b as u16).collect(),
            0x0FA1 => t.style = r.body,
            0x0FA2 => t.levels = r.body,
            0x0FA6 => t.ruler = r.body,
            0x0FD8 => t.fields.push((u32_at(r.body, 0), Field::Number)),
            0x0FF7 | 0x0FF8 | 0x1015 => t.fields.push((u32_at(r.body, 0), Field::Date)),
            0x0FF9 => t.fields.push((u32_at(r.body, 0), Field::Header)),
            0x0FFA => t.fields.push((u32_at(r.body, 0), Field::Footer)),
            0x0FF2 => link = r.child(0x0FF3).map_or(0, |a| u32_at(a.body, 4)),
            0x0FDF if link > 0 => t.links.push((u32_at(r.body, 0), u32_at(r.body, 4), link)),
            _ => {}
        }
    }
    out
}

/// What slides and masters have in common.
struct Sheet<'a> {
    rec: Vec<Record<'a>>,
    shapes: Vec<Shape<'a>>,
    background: Option<Shape<'a>>,
    /// The atom: its layout, master and flags.
    atom: &'a [u8],
    scheme: Option<[[u8; 3]; 8]>,
}

impl<'a> Sheet<'a> {
    fn read(r: &Record<'a>) -> Sheet<'a> {
        let rec: Vec<Record> = records(r.body).collect();
        let mut s = Sheet { atom: &[], shapes: Vec::new(), background: None, scheme: None, rec };
        for r in &s.rec {
            match r.kind {
                0x03EF => s.atom = r.body,
                0x040C => {
                    for x in records(r.body).filter(|d| d.kind == 0xF002).flat_map(|d| escher::shapes(&d, 0)) {
                        if x.flags & 0x400 != 0 {
                            s.background = Some(x);
                        } else if x.flags & 8 == 0 {
                            s.shapes.push(x);
                        }
                    }
                }
                0x07F0 if r.instance == 1 => {
                    let mut c = [[0; 3]; 8];
                    for (i, c) in c.iter_mut().enumerate() {
                        let v = u32_at(r.body, 4 * i);
                        *c = [v as u8, (v >> 8) as u8, (v >> 16) as u8];
                    }
                    s.scheme = Some(c);
                }
                _ => {}
            }
        }
        s
    }

    fn master(&self) -> u32 {
        u32_at(self.atom, 12)
    }

    /// Whether it shows the objects (0), colours (1) or background (2) of
    /// its master.
    fn follows(&self, bit: u16) -> bool {
        u16_at(self.atom, 20) >> bit & 1 == 1
    }
}

struct Reader<'a> {
    deck: RefCell<Deck>,
    fonts: Vec<String>,
    pictures: Vec<Option<String>>,
    /// Properties that all shapes start from.
    defaults: Props<'a>,
    base: Styles,
    /// Masters by their ids, with their styles.
    masters: HashMap<u32, (Sheet<'a>, Styles)>,
    links: HashMap<u32, String>,
    /// Numbering of the texts on slides.
    outline_numbers: HashMap<(u32, u32), &'a [u8]>,
    ruler: &'a [u8],
}

/// The text of a page with notes, as paragraphs of a shape.
fn notes(d: &[u8], depth: u32) -> String {
    let mut out = String::new();
    let mut kind = 0;
    for r in records(d) {
        match r.kind {
            0x0F9F => kind = u32_at(r.body, 0),
            0x0FA0 | 0x0FA8 if kind == 2 => {
                let chars: Vec<u16> = if r.kind == 0x0FA0 { r.body.chunks_exact(2).map(|b| u16::from_le_bytes([b[0], b[1]])).collect() } else { r.body.iter().map(|b| *b as u16).collect() };
                for p in String::from_utf16_lossy(&chars).split(['\r', '\u{B}']) {
                    out.push_str("<p><r><rPr sz=\"1200\"/><t>");
                    super::word::escape(&mut out, p);
                    out.push_str("</t></r></p>");
                }
            }
            // What is made of other records.
            0x040C | 0xF000..=0xF00D if depth < 30 => out += &notes(r.body, depth + 1),
            _ => {}
        }
    }
    out
}

/// The transition to a slide in the words of presentations of today.
fn motion(d: &[u8]) -> String {
    let (dir, kind, flags) = (d.get(8).copied().unwrap_or(0), d.get(9).copied().unwrap_or(0), u16_at(d, 10));
    let side = ["l", "u", "r", "d"][dir as usize % 4];
    let lines = if dir == 0 { "vert" } else { "horz" };
    let e = match kind {
        2 | 8 | 21 => format!("<blinds dir=\"{lines}\"/>"),
        3 | 5 | 22 => "<dissolve/>".into(),
        4 => format!("<cover dir=\"{side}\"/>"),
        6 | 23 => "<fade/>".into(),
        7 => format!("<pull dir=\"{side}\"/>"),
        9 | 10 => format!("<wipe dir=\"{side}\"/>"),
        11 | 17 | 18 | 19 | 26 | 27 => format!("<zoom dir=\"{}\"/>", if dir == 1 { "in" } else { "out" }),
        13 => format!("<split orient=\"{}\" dir=\"{}\"/>", if dir < 2 { "horz" } else { "vert" }, if dir % 2 == 1 { "in" } else { "out" }),
        20 => format!("<push dir=\"{side}\"/>"),
        _ => String::new(),
    };
    let wait = if flags & 0x400 != 0 { format!(" advTm=\"{}\"", i32_at(d, 0).max(0)) } else { String::new() };
    if e.is_empty() && wait.is_empty() {
        return String::new();
    }
    let speed = ["slow", "med", "fast"][d.get(12).map_or(2, |s| (*s as usize).min(2))];
    format!("<transition spd=\"{speed}\"{wait}>{e}</transition>")
}

/// What a page shows around its shapes.
struct Page<'r, 'a> {
    scheme: [[u8; 3]; 8],
    styles: &'r Styles,
    /// The texts of the outline.
    texts: &'r [Text<'a>],
    number: i32,
    id: u32,
    date: String,
    header: String,
    footer: String,
    background: Option<Props<'a>>,
    /// How many slides there are, and which this is.
    place: (usize, usize),
}

pub fn read(c: &Cfb, hidden_too: bool, key: &str) -> Result<Package> {
    let user = c.stream("Current User").unwrap_or_default();
    let d = c.stream("PowerPoint Document").ok_or_else(|| Error::Syntax("no presentation in the file".into()))?;
    let mut delay = c.stream("Pictures").unwrap_or_default();
    let at = |p: usize| records(d.get(p..).unwrap_or(&[])).next();
    // Where the objects are: the latest edit counts.
    let mut place: HashMap<u32, usize> = HashMap::new();
    let mut edit = u32_at(&user, 16) as usize;
    if at(edit).map_or(true, |r| r.kind != 0x0FF5) {
        let (mut p, mut last) = (0, 0);
        for r in records(&d) {
            if r.kind == 0x0FF5 {
                last = p;
            }
            p += 8 + r.body.len();
        }
        edit = last;
    }
    let (mut main, mut lock) = (0, None);
    for _ in 0..10_000 {
        let Some(e) = at(edit).filter(|r| r.kind == 0x0FF5) else { break };
        if main == 0 {
            main = u32_at(e.body, 16);
            lock = Some(u32_at(e.body, 28)).filter(|_| e.body.len() >= 32 && u32_at(&user, 12) == 0xF3D1_C4DF);
        }
        if let Some(t) = at(u32_at(e.body, 12) as usize).filter(|r| r.kind == 0x1772) {
            let mut p = 0;
            while p + 4 <= t.body.len() {
                let h = u32_at(t.body, p);
                p += 4;
                for i in 0..h >> 20 {
                    if p + 4 > t.body.len() {
                        break;
                    }
                    place.entry((h & 0xF_FFFF) + i).or_insert(u32_at(t.body, p) as usize);
                    p += 4;
                }
            }
        }
        let before = u32_at(e.body, 8) as usize;
        if before == 0 || before >= edit {
            break;
        }
        edit = before;
    }
    // In files that lost the directory: masters and slides as they come.
    if place.is_empty() {
        let found: Vec<(u16, usize)> = records(&d).scan(0, |p, r| {
            let at = *p;
            *p += 8 + r.body.len();
            Some((r.kind, at))
        }).collect();
        if let Some(doc) = records(&d).find(|r| r.kind == 0x03E8) {
            for (list, kind) in [(1, 0x03F8), (0, 0x03EE)] {
                let ids = records(doc.body).filter(|r| r.kind == 0x0FF0 && r.instance == list).flat_map(|l| records(l.body)).filter(|r| r.kind == 0x03F3).map(|r| u32_at(r.body, 0));
                place.extend(ids.zip(found.iter().filter(|f| f.0 == kind).map(|f| f.1)));
            }
        }
    }
    let d = match lock {
        Some(id) => {
            let info = place.get(&id).and_then(|p| at(*p)).filter(|r| r.kind == 0x2F14).map_or(&[][..], |r| r.body);
            let s = super::locked::Stream::new(info, key)?;
            let mut open = d.clone();
            for (n, p) in place.iter().filter(|p| *p.0 != id) {
                // Every object has a key of its own; its size is within.
                let mut c = s.block(*n);
                let Some(head) = open.get_mut(*p..*p + 8) else { continue };
                c.apply(head);
                let end = (*p + 8).saturating_add(u32_at(head, 4) as usize).min(open.len());
                c.apply(&mut open[*p + 8..end]);
            }
            // Pictures are protected piece by piece.
            delay.clear();
            open
        }
        None => d,
    };
    let at = |p: usize| records(d.get(p..).unwrap_or(&[])).next();
    let object = |id: u32| place.get(&id).and_then(|p| at(*p));
    let doc = object(main).filter(|r| r.kind == 0x03E8).or_else(|| records(&d).find(|r| r.kind == 0x03E8)).ok_or_else(|| Error::Syntax("no presentation in the file".into()))?;
    let atom = doc.child(0x03E9).map_or(&[][..], |r| r.body);
    let size = |p: usize, d: f32| Some(i32_at(atom, p) as f32 / UNIT).filter(|v| *v >= 10.0 && *v < 10_000.0).unwrap_or(d);
    let mut deck = Deck::new(size(0, 720.0), size(4, 540.0));
    (deck.title, deck.author) = c.summary();
    let art = doc.child(0x040B).and_then(|g| g.child(0xF000));
    let pictures = art.and_then(|a| a.child(0xF001)).map(|s| escher::blips(&s, &delay)).unwrap_or_default().into_iter().map(|b| b.map(|b| deck.media(b))).collect();
    let mut defaults = Props::default();
    for r in art.iter().flat_map(|a| records(a.body)).filter(|r| matches!(r.kind, 0xF00B | 0xF122)) {
        defaults.add(&r);
    }
    // Fonts and the formatting that all text starts from.
    let env: Vec<Record> = doc.child(0x03F2).map(|r| records(r.body).collect()).unwrap_or_default();
    let mut fonts = Vec::new();
    for f in env.iter().filter(|r| r.kind == 0x07D5).flat_map(|r| records(r.body)).filter(|r| r.kind == 0x0FB7) {
        let i = f.instance as usize;
        if fonts.len() <= i {
            fonts.resize(i + 1, String::new());
        }
        let name: Vec<u16> = f.body.chunks_exact(2).take(32).map(|b| u16::from_le_bytes([b[0], b[1]])).take_while(|c| *c != 0).collect();
        fonts[i] = String::from_utf16_lossy(&name);
    }
    let mut first = Format::default();
    for r in &env {
        match r.kind {
            0x0FA5 => drop(Cursor::new(r.body.get(2..).unwrap_or(&[])).para(&mut first)),
            0x0FA4 => drop(Cursor::new(r.body).chars(&mut first)),
            _ => {}
        }
    }
    let base = styles(&env, &vec![std::array::from_fn(|_| first.clone()); 9]);
    // The slides in order, with their texts in the outline.
    let mut slides: Vec<(u32, u32, Vec<Text>)> = Vec::new();
    let mut masters: Vec<(u32, u32)> = Vec::new();
    for l in records(doc.body).filter(|r| r.kind == 0x0FF0 && r.instance < 2) {
        let mut own: Vec<Record> = Vec::new();
        let list: Vec<Record> = records(l.body).collect();
        for r in list.iter().rev() {
            if r.kind != 0x03F3 {
                own.push(*r);
                continue;
            }
            let (place, id) = (u32_at(r.body, 0), u32_at(r.body, 12));
            if l.instance == 1 {
                masters.push((place, id));
            } else {
                slides.push((place, id, texts(own.drain(..).rev())));
            }
            own.clear();
        }
    }
    slides.reverse();
    let mut r = Reader {
        deck: RefCell::new(deck),
        fonts,
        pictures,
        defaults,
        masters: HashMap::new(),
        links: HashMap::new(),
        outline_numbers: numbers(&doc),
        ruler: env.iter().find(|r| r.kind == 0x0FAB).map_or(&[][..], |r| r.body),
        base,
    };
    for (p, id) in masters {
        if let Some(o) = object(p).filter(|o| matches!(o.kind, 0x03F8 | 0x03EE)) {
            let s = Sheet::read(&o);
            let st = styles(&s.rec, &r.base);
            r.masters.insert(id, (s, st));
        }
    }
    let read: Vec<(u32, Sheet, Vec<Text>)> = slides.into_iter().filter_map(|(p, id, t)| Some((id, Sheet::read(&object(p).filter(|o| o.kind == 0x03EE)?), t))).collect();
    let hidden = |s: &Sheet| s.rec.iter().any(|r| r.kind == 0x03F9 && u16_at(r.body, 10) & 4 != 0);
    let all = hidden_too || read.iter().all(|s| hidden(&s.1));
    let shown: Vec<&(u32, Sheet, Vec<Text>)> = read.iter().filter(|s| all || !hidden(&s.1)).collect();
    // Pages with notes, by their numbers.
    let noted: HashMap<u32, u32> = records(doc.body).filter(|r| r.kind == 0x0FF0 && r.instance == 2).flat_map(|l| records(l.body)).filter(|r| r.kind == 0x03F3).map(|r| (u32_at(r.body, 12), u32_at(r.body, 0))).collect();
    // Links by their numbers.
    for l in doc.child(0x0409).into_iter().flat_map(|l| records(l.body)).filter(|r| r.kind == 0x0FD7) {
        let Some(id) = l.child(0x0FD3).map(|a| u32_at(a.body, 0)) else { continue };
        let part = |n: u16| records(l.body).find(|r| r.kind == 0x0FBA && r.instance == n).map(|r| string(r.body)).filter(|s| !s.is_empty());
        let (url, inner) = (part(1), part(3));
        let to = match (url, inner) {
            (Some(u), Some(i)) if !u.contains('#') => Some(format!("{u}#{i}")),
            (Some(u), _) => Some(u),
            (None, Some(i)) => {
                let slide: u32 = i.split(',').next().and_then(|n| n.trim().parse().ok()).unwrap_or(0);
                shown.iter().position(|s| s.0 == slide).map(|n| format!("#{n}"))
            }
            _ => None,
        };
        if let Some(t) = to {
            let rel = r.deck.borrow_mut().link(&t);
            r.links.insert(id, rel);
        }
    }
    let common = records(doc.body).find(|r| r.kind == 0x0FD9 && r.instance == 3);
    let start = if atom.len() >= 34 { u16_at(atom, 32) as i32 } else { 1 };
    for (i, (id, s, t)) in shown.iter().enumerate() {
        let foot = s.rec.iter().find(|r| r.kind == 0x0FD9).copied().or(common);
        let skip = atom.get(37) == Some(&1) && u32_at(s.atom, 0) == 0;
        if let Some(o) = noted.get(&u32_at(s.atom, 16)).and_then(|p| object(*p)).filter(|_| u32_at(s.atom, 16) != 0) {
            r.deck.borrow_mut().notes = notes(o.body, 0);
        }
        if let Some(m) = s.rec.iter().find(|r| r.kind == 0x03F9) {
            r.deck.borrow_mut().motion = motion(m.body);
        }
        r.slide(s, t, *id, i, shown.len(), start + read.iter().position(|x| x.0 == *id).unwrap_or(i) as i32, foot.filter(|_| !skip));
    }
    let deck = r.deck.into_inner();
    if deck.len() == 0 {
        return Err(Error::Syntax("presentation without slides".into()));
    }
    Ok(deck.finish())
}

fn string(d: &[u8]) -> String {
    let u: Vec<u16> = d.chunks_exact(2).map(|b| u16::from_le_bytes([b[0], b[1]])).take_while(|c| *c != 0).collect();
    String::from_utf16_lossy(&u)
}

/// The data that PowerPoint 2000 added to an object.
fn extra<'a>(tags: &Record<'a>) -> impl Iterator<Item = Record<'a>> {
    let v: Vec<Record<'a>> = records(tags.body).filter(|r| r.kind == 0x138A && r.child(0x0FBA).is_some_and(|n| string(n.body) == "___PPT9")).filter_map(|r| r.child(0x138B)).flat_map(|d| records(d.body)).collect();
    v.into_iter()
}

/// Numbering of the texts in outlines, by slide and kind of text.
fn numbers<'a>(doc: &Record<'a>) -> HashMap<(u32, u32), &'a [u8]> {
    let mut out = HashMap::new();
    let lists = records(doc.body).filter(|r| r.kind == 0x07D0).flat_map(|r| records(r.body)).filter(|r| r.kind == 0x1388).collect::<Vec<_>>();
    for t in lists.iter().flat_map(extra).filter(|r| r.kind == 0x0FAE) {
        let mut key = None;
        for r in records(t.body) {
            match r.kind {
                0x0FAF => key = Some((u32_at(r.body, 0), u32_at(r.body, 4))),
                0x0FAC => drop(key.take().map(|k| out.insert(k, r.body))),
                _ => {}
            }
        }
    }
    out
}

/// Today, as a date of one of PowerPoint's formats.
pub fn today(format: u16) -> String {
    let s = crate::util::local_time() as i64;
    let days = s.div_euclid(86_400);
    // From the first of March of the year 0.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let e = z.rem_euclid(146_097);
    let y = (e - e / 1460 + e / 36_524 - e / 146_096) / 365;
    let n = e - (365 * y + y / 4 - y / 100);
    let m = (5 * n + 2) / 153;
    let (day, month) = (n - (153 * m + 2) / 5 + 1, if m < 10 { m + 3 } else { m - 9 });
    let year = y + era * 400 + (month <= 2) as i64;
    let name = ["January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November", "December"][(month - 1) as usize];
    let week = ["Thursday", "Friday", "Saturday", "Sunday", "Monday", "Tuesday", "Wednesday"][(days % 7) as usize];
    let (h, min) = (s / 3600 % 24, s / 60 % 60);
    let half = format!("{}:{min:02} {}", (h + 11) % 12 + 1, if h < 12 { "AM" } else { "PM" });
    match format {
        1 => format!("{week}, {name} {day:02}, {year}"),
        2 => format!("{day} {name} {year}"),
        3 => format!("{name} {day:02}, {year}"),
        4 => format!("{day:02}-{}-{:02}", &name[..3], year % 100),
        5 => format!("{name} {:02}", year % 100),
        6 => format!("{}-{:02}", &name[..3], year % 100),
        7 => format!("{month}/{day}/{year} {half}"),
        8 => format!("{month}/{day}/{year} {half}"),
        9 => format!("{h}:{min:02}"),
        10 => format!("{h}:{min:02}:{:02}", s % 60),
        11 | 12 => half,
        _ => format!("{month}/{day}/{year}"),
    }
}

/// DrawingML's names of the ways of numbering.
fn scheme_name(n: u16) -> &'static str {
    ["alphaLcPeriod", "alphaUcPeriod", "arabicParenR", "arabicPeriod", "romanLcParenBoth", "romanLcParenR", "romanLcPeriod", "romanUcPeriod", "alphaLcParenBoth", "alphaLcParenR", "alphaUcParenBoth", "alphaUcParenR", "arabicParenBoth", "arabicPlain", "romanUcParenBoth", "romanUcParenR", "ea1ChsPlain", "ea1ChsPeriod", "circleNumDbPlain"]
        .get(n as usize)
        .copied()
        .unwrap_or("arabicPeriod")
}

fn rgb(v: i32, scheme: &[[u8; 3]; 8]) -> Option<[u8; 3]> {
    let v = v as u32;
    match v >> 24 {
        0xFE => Some([v as u8, (v >> 8) as u8, (v >> 16) as u8]),
        i => scheme.get(i as usize).copied(),
    }
}

/// The kind of placeholder a shape is.
fn holder(x: &Shape) -> u8 {
    x.data.and_then(|d| records(d).find(|r| r.kind == 0x0BC3)).and_then(|r| r.body.get(4).copied()).unwrap_or(0)
}

impl<'a> Reader<'a> {
    #[allow(clippy::too_many_arguments)]
    fn slide(&self, s: &Sheet<'a>, texts: &[Text<'a>], id: u32, place: usize, count: usize, number: i32, foot: Option<Record>) {
        let master = self.masters.get(&s.master()).or_else(|| self.masters.values().next());
        // A title master hands down the styles of the main one.
        let top = master.and_then(|m| self.masters.get(&m.0.master())).or(master);
        let scheme = [Some(s).filter(|s| !s.follows(1)), master.map(|m| &m.0).filter(|m| !m.follows(1)), top.map(|m| &m.0), master.map(|m| &m.0), Some(s)].into_iter().flatten().find_map(|s| s.scheme).unwrap_or([[255; 3], [0; 3], [128; 3], [0; 3], [0, 204, 153], [51, 51, 204], [204, 204, 255], [178; 3]]);
        let back = [Some(s).filter(|s| !s.follows(2)), master.map(|m| &m.0).filter(|m| !m.follows(2)), top.map(|m| &m.0), master.map(|m| &m.0)].into_iter().flatten().find_map(|s| s.background.as_ref());
        let flags = foot.and_then(|f| f.child(0x0FDA)).map_or((0, 0), |a| (u16_at(a.body, 0), u16_at(a.body, 2)));
        let words = |n: u16| foot.and_then(|f| records(f.body).find(|r| r.kind == 0x0FBA && r.instance == n)).map(|r| string(r.body)).unwrap_or_default();
        let page = Page {
            scheme,
            styles: top.map_or(&self.base, |m| &m.1),
            texts,
            number,
            id,
            date: if flags.1 & 2 != 0 { today(flags.0) } else { words(0) },
            header: words(1),
            footer: words(2),
            background: back.map(|b| b.props.clone()),
            place: (count, place),
        };
        let mut bg = String::new();
        if let Some(b) = &page.background {
            let x = Shape { props: b.clone(), ..Default::default() };
            let plain = x.props.get(0x181).is_none();
            self.look(&page, |look| {
                // The colour of backgrounds, when they have no other.
                let color = |v: u32| if plain && v == 0xFF_FFFF { page.scheme[0] } else { (look.color)(v) };
                escher::paint(&mut bg, &x, &Look { color: &color, picture: look.picture }, true, false)
            });
        }
        let mut out = String::new();
        if s.follows(0) {
            let sheets = [master.filter(|m| m.0.follows(0)).and(top).filter(|t| master.is_some_and(|m| !std::ptr::eq(*t, m))), master];
            for m in sheets.into_iter().flatten() {
                for x in &m.0.shapes {
                    let shown = match holder(x) {
                        0 => true,
                        7 => flags.1 & 1 != 0,
                        8 => flags.1 & 8 != 0,
                        9 => flags.1 & 32 != 0,
                        _ => false,
                    };
                    // Those of the title master are in place of the main one's.
                    if shown && !(holder(x) != 0 && master.is_some_and(|n| !std::ptr::eq(n, m))) {
                        self.shape(x, &page, &mut out);
                    }
                }
            }
        }
        for x in &s.shapes {
            self.shape(x, &page, &mut out);
        }
        self.deck.borrow_mut().slide(&bg, &out);
    }

    fn look(&self, page: &Page, f: impl FnOnce(&Look)) {
        let color = |v: u32| if v >> 24 & 8 != 0 { page.scheme[(v & 7) as usize] } else { [v as u8, (v >> 8) as u8, (v >> 16) as u8] };
        let picture = |n: usize| self.pictures.get(n - 1).cloned().flatten();
        f(&Look { color: &color, picture: &picture });
    }

    /// Gives a shape what it has from its master and from all shapes.
    fn complete(&self, x: &mut Shape<'a>, page: &Page<'_, 'a>, depth: u8) {
        let mut from = x.props.get(0x301);
        for _ in 0..4 {
            let Some(id) = from else { break };
            let Some(m) = self.masters.values().flat_map(|m| &m.0.shapes).find(|s| s.id == id) else { break };
            x.props.inherit(&m.props);
            from = m.props.get(0x301);
        }
        // Pictures have no fill or line that they do not name.
        let own = x.picture().is_some().then(|| x.props.clone());
        x.props.inherit(&self.defaults);
        if let Some(o) = own {
            x.props.replace(&o, 0x180..=0x1FF);
        }
        if x.props.get(0x180) == Some(9) {
            if let Some(b) = &page.background {
                x.props.replace(b, 0x180..=0x1BE);
            }
        }
        if let Some((_, v)) = &mut x.group {
            if depth < 16 {
                v.iter_mut().for_each(|x| self.complete(x, page, depth + 1));
            }
        }
    }

    fn shape(&self, x: &Shape<'a>, page: &Page<'_, 'a>, out: &mut String) {
        let Some(a) = x.anchor else { return };
        let at = if a.len() >= 16 { [4, 0, 8, 12].map(|p| i32_at(a, p) as f32 / UNIT) } else { [2, 0, 4, 6].map(|p| i16_at(a, p) as f32 / UNIT) };
        let mut x = x.clone();
        self.complete(&mut x, page, 0);
        if x.hidden() {
            return;
        }
        let mut body = |x: &Shape<'_>| self.body(x, page);
        self.look(page, |look| {
            let d = escher::plain_drawing(&x, at, look, &mut body, &mut |_| None);
            let Some(p) = d.find('>') else { return };
            let title = matches!(holder(&x), 0x0D | 0x0F | 0x11);
            let link = x.data.and_then(|d| records(d).find(|r| r.kind == 0x0FF2)).and_then(|i| i.child(0x0FF3)).and_then(|a| self.action(a.body, page));
            if !title && link.is_none() {
                out.push_str(&d);
                return;
            }
            // What says that it is the title, and where it leads.
            out.push_str(&d[..=p]);
            out.push_str("<nvSpPr><cNvPr>");
            if let Some(l) = link {
                let _ = write!(out, "<hlinkClick r:id=\"{l}\"/>");
            }
            out.push_str("</cNvPr><nvPr>");
            if title {
                out.push_str("<ph type=\"title\"/>");
            }
            out.push_str("</nvPr></nvSpPr>");
            out.push_str(&d[p + 1..]);
        });
    }

    /// Where a click leads, as a relationship.
    fn action(&self, d: &[u8], page: &Page) -> Option<String> {
        let (count, place) = page.place;
        match d.get(8)? {
            3 => {
                let to = match d.get(10)? {
                    1 => place + 1,
                    2 => place.checked_sub(1)?,
                    3 => 0,
                    4 => count - 1,
                    _ => return None,
                };
                (to < count).then(|| self.deck.borrow_mut().link(&format!("#{to}")))
            }
            4 => self.links.get(&u32_at(d, 4)).cloned(),
            _ => None,
        }
    }

    /// The text in a shape as a `txBody`.
    fn body(&self, x: &Shape, page: &Page) -> Option<String> {
        let mut s = String::from("<txBody>");
        s.push_str(&escher::body_props(x));
        if let Some((t, font, size, bold, italic)) = escher::art_text(x) {
            let r = Run { font, size, bold, italic, color: x.props.get(0x181).map(|c| if c >> 24 & 8 != 0 { page.scheme[(c & 7) as usize] } else { [c as u8, (c >> 8) as u8, (c >> 16) as u8] }), ..Default::default() };
            let p = Lines { align: "ctr", ..Default::default() };
            for l in t.split(['\r', '\n']) {
                deck::paragraph(&mut s, &p, &[(r.clone(), l.to_string())], &r);
            }
            s.push_str("</txBody>");
            return Some(s);
        }
        let own = texts(records(x.text?));
        let t = own.first()?;
        let (t, outline) = match t.outline {
            Some(n) => (page.texts.get(n as usize)?, true),
            None => (t, false),
        };
        if t.chars.is_empty() {
            return None;
        }
        let tags = x.data.and_then(|d| records(d).find(|r| r.kind == 0x1388));
        let nine = tags.and_then(|t| extra(&t).find(|r| r.kind == 0x0FAC)).map(|r| r.body).or_else(|| self.outline_numbers.get(&(page.id, t.kind)).copied().filter(|_| outline)).unwrap_or(&[]);
        self.paragraphs(&mut s, t, nine, page);
        s.push_str("</txBody>");
        Some(s)
    }

    fn paragraphs(&self, s: &mut String, t: &Text, nine: &[u8], page: &Page) {
        let styles = &page.styles[(t.kind as usize).min(8)];
        let total = t.chars.len() as u32 + 1;
        // Runs of paragraphs and of characters, by where they end.
        let (mut paras, mut chars): (Vec<(u32, usize, Format)>, Vec<(u32, Format)>) = (Vec::new(), Vec::new());
        let mut c = Cursor::new(t.style);
        let mut end = 0u32;
        while end < total {
            let mut f = Format::default();
            let (Some(n), Some(level)) = (c.u32(), c.u16()) else { break };
            let ok = c.para(&mut f);
            end = end.saturating_add(n.max(1));
            paras.push((end, (level as usize).min(4), f));
            if ok.is_none() {
                break;
            }
        }
        end = 0;
        while end < total {
            let mut f = Format::default();
            let Some(n) = c.u32() else { break };
            let ok = c.chars(&mut f);
            end = end.saturating_add(n.max(1));
            chars.push((end, f));
            if ok.is_none() {
                break;
            }
        }
        if t.style.is_empty() {
            let mut c = Cursor::new(t.levels);
            while let (Some(n), Some(level)) = (c.u32(), c.u16()) {
                end = end.saturating_add(n.max(1));
                paras.push((end, (level as usize).min(4), Format::default()));
            }
        }
        let rulers = [ruler(self.ruler), ruler(t.ruler)];
        let mut numbers = Vec::new();
        let mut c = Cursor::new(nine);
        while c.at < nine.len() && numbers.len() < 16 {
            let Some(n) = c.numbering() else { break };
            numbers.push(n);
        }
        let none = Format::default();
        let mut start = 0;
        for line in t.chars.split(|c| *c == 13) {
            let stop = start + line.len() as u32;
            let i = paras.partition_point(|p| p.0 <= start);
            let (level, own) = paras.get(i).map_or((0, &none), |p| (p.1, &p.2));
            let mut f = styles[level].clone();
            for r in &rulers {
                f.p[8] = r.0[level].0.or(f.p[8]);
                f.p[10] = r.0[level].1.or(f.p[10]);
                f.p[15] = r.2.or(f.p[15]);
                if let Some(t) = &r.1 {
                    f.tabs = Some(t.clone());
                }
            }
            f.over(own);
            // Text in pieces of the same formatting.
            let mut runs: Vec<(Run, String)> = Vec::new();
            let mut at = start;
            let mut k = chars.partition_point(|p| p.0 <= start);
            let format = |k: usize| {
                let mut f = f.clone();
                f.over(chars.get(k).map_or(&none, |c| &c.1));
                f
            };
            let first = format(k);
            while at < stop {
                let mut to = chars.get(k).map_or(stop, |c| c.0.min(stop));
                let link = t.links.iter().find(|l| l.0 <= at && at < l.1);
                to = to.min(link.map_or(u32::MAX, |l| l.1));
                for l in &t.links {
                    if l.0 > at {
                        to = to.min(l.0);
                    }
                }
                let f = format(k);
                let mut r = self.run(&f, page);
                if let Some(id) = link.and_then(|l| self.links.get(&l.2)) {
                    r.link = Some(id.clone());
                    r.color = Some(page.scheme[6]);
                }
                let piece = &line[(at - start) as usize..(to - start) as usize];
                let mut text = String::new();
                for (i, c) in char::decode_utf16(piece.iter().copied()).scan(at, |p, c| {
                    let q = *p;
                    *p += c.as_ref().map_or(1, |c| c.len_utf16() as u32);
                    Some((q, c.unwrap_or('\u{FFFD}')))
                }) {
                    match t.fields.iter().find(|f| f.0 == i) {
                        Some((_, Field::Number)) => drop(write!(text, "{}", page.number)),
                        Some((_, Field::Date)) => text.push_str(&page.date),
                        Some((_, Field::Header)) => text.push_str(&page.header),
                        Some((_, Field::Footer)) => text.push_str(&page.footer),
                        None if c == '\u{B}' => text.push('\n'),
                        None => text.push(c),
                    }
                }
                runs.push((r, text));
                at = to;
                if chars.get(k).is_some_and(|c| c.0 <= at) {
                    k += 1;
                }
            }
            let end = self.run(&first, page);
            let number = first.c[10].and_then(|i| numbers.get(i as usize).copied().flatten());
            deck::paragraph(s, &self.lines(&f, &end, number, page), &runs, &end);
            start = stop + 1;
        }
    }

    fn font(&self, i: Option<i32>) -> Option<String> {
        self.fonts.get(usize::try_from(i?).ok()?).filter(|f| !f.is_empty()).cloned()
    }

    fn run(&self, f: &Format, page: &Page) -> Run {
        let on = |b: usize| f.c[b] == Some(1);
        let size = f.c[17].unwrap_or(18).clamp(1, 4000) as f32;
        Run {
            font: self.font(f.c[16]).unwrap_or_else(|| "Arial".into()),
            east: self.font(f.c[21]).unwrap_or_default(),
            size,
            bold: on(0),
            italic: on(1),
            underline: on(2),
            strike: false,
            color: f.c[18].and_then(|c| rgb(c, &page.scheme)).or(Some(page.scheme[1])),
            rise: f.c[19].unwrap_or(0).clamp(-100, 100) as f32 / 100.0,
            back: None,
            spacing: 0.0,
            link: None,
        }
    }

    fn lines(&self, f: &Format, r: &Run, number: Option<(u16, i32)>, page: &Page) -> Lines {
        let pt = |i: usize| f.p[i].unwrap_or(0) as f32 / UNIT;
        let space = |i: usize, d: f32| f.p[i].map_or(d, |v| if v >= 0 { v as f32 / 100.0 } else { v as f32 / UNIT });
        let on = |i: usize| f.p[i] == Some(1);
        let bullet = (on(0) || number.is_some()).then(|| Bullet {
            text: char::from_u32(f.p[7].unwrap_or(0x2022) as u16 as u32).filter(|c| *c >= ' ').unwrap_or('•').to_string(),
            number: number.map(|(s, n)| (scheme_name(s), n)),
            font: if on(1) { self.font(f.p[4]) } else { None }.filter(|_| number.is_none()).unwrap_or_else(|| r.font.clone()),
            color: if on(2) { f.p[5].and_then(|c| rgb(c, &page.scheme)) } else { None },
            size: match f.p[6].filter(|_| on(3)) {
                Some(v @ 1..) => v as f32 / 100.0,
                Some(v @ ..=-1) => -v as f32 / r.size,
                _ => 1.0,
            },
        });
        let mut left = pt(8);
        let mut first = pt(10) - left;
        if bullet.is_none() && left > 0.0 && left + first < 0.0 {
            (left, first) = (0.0, 0.0);
        }
        Lines {
            align: ["l", "ctr", "r", "just", "dist", "thaiDist", "justLow"].get(f.p[11].unwrap_or(0) as usize).copied().unwrap_or("l"),
            left,
            right: 0.0,
            first,
            line: space(12, 1.0),
            before: space(13, 0.0),
            after: space(14, 0.0),
            bullet,
            tabs: f.tabs.iter().flatten().map(|(at, a)| (*at as f32 / UNIT, ["l", "ctr", "r", "dec"][(*a as usize).min(3)])).collect(),
            tab: f.p[15].filter(|t| *t > 0).map_or(72.0, |t| t as f32 / UNIT),
            rtl: f.p[21] == Some(1),
        }
    }
}

/// Margins of levels, tab stops and their usual distance.
type Ruler = ([(Option<i32>, Option<i32>); 5], Option<Vec<(i32, u16)>>, Option<i32>);

fn ruler(d: &[u8]) -> Ruler {
    let mut out: Ruler = Default::default();
    let mut read = || {
        let mut c = Cursor::new(d);
        let m = c.u32()?;
        let on = |b: usize| m >> b & 1 == 1;
        if on(1) {
            c.u16()?;
        }
        if on(0) {
            out.2 = Some(c.i16()?);
        }
        if on(2) {
            out.1 = Some(c.tabs()?);
        }
        for l in 0..5 {
            if on(3 + l) {
                out.0[l].0 = Some(c.i16()?);
            }
            if on(8 + l) {
                out.0[l].1 = Some(c.i16()?);
            }
        }
        Some(())
    };
    let _ = read();
    out
}

#[cfg(test)]
mod tests {
    use crate::formats::office::{cfb, open_old};

    fn rec(kind: u16, instance: u16, body: &[u8]) -> Vec<u8> {
        let mut v = (instance << 4 | 15).to_le_bytes().to_vec();
        v.extend(kind.to_le_bytes());
        v.extend((body.len() as u32).to_le_bytes());
        v.extend(body);
        v
    }

    fn words(v: &[u32]) -> Vec<u8> {
        v.iter().flat_map(|v| v.to_le_bytes()).collect()
    }

    fn utf16(s: &str) -> Vec<u8> {
        s.encode_utf16().flat_map(|c| c.to_le_bytes()).collect()
    }

    /// A shape at the given place (top, left, right, bottom in master units).
    fn shape(id: u32, at: [u16; 4], data: &[u8], text: &[u8]) -> Vec<u8> {
        let anchor: Vec<u8> = at.iter().flat_map(|v| v.to_le_bytes()).collect();
        rec(0xF004, 0, &[rec(0xF00A, 202, &words(&[id, 0xA00])), rec(0xF010, 0, &anchor), rec(0xF011, 0, data), rec(0xF00D, 0, text)].concat())
    }

    /// Text comes from the outline, its size from the master, numbers of
    /// slides and footers from the master's placeholders.
    #[test]
    fn slides() {
        let drawing = |shapes: &[Vec<u8>]| rec(0x040C, 0, &rec(0xF002, 0, &rec(0xF003, 0, &shapes.concat())));
        let holder = |kind: u32| rec(0x0BC3, 0, &words(&[0, kind]));
        let text = |kind: u32, t: &str, rest: &[u8]| [rec(0x0F9F, 0, &words(&[kind])), rec(0x0FA0, 0, &utf16(t)), rest.to_vec()].concat();
        // Titles are 40 points: one level, no paragraph mask, size in the
        // mask of characters.
        let style = [&1u16.to_le_bytes()[..], &words(&[0, 1 << 17]), &40u16.to_le_bytes()].concat();
        let mut atom = words(&[1, 0, 0, 0x8000_0000, 0]);
        atom.extend([7, 0, 0, 0]);
        let master = rec(
            0x03F8,
            0,
            &[
                rec(0x03EF, 0, &words(&[0; 6])),
                rec(0x0FA3, 0, &style),
                drawing(&[shape(1, [4000, 100, 900, 4200], &holder(8), &text(4, "*", &rec(0x0FD8, 0, &words(&[0])))), shape(2, [4000, 1000, 3000, 4200], &holder(9), &text(4, "*", &rec(0x0FFA, 0, &words(&[0])))), shape(3, [100, 100, 3000, 400], &holder(1), &text(0, "Click", &[]))]),
            ]
            .concat(),
        );
        let slide = rec(0x03EE, 0, &[rec(0x03EF, 0, &atom), drawing(&[shape(5, [100, 100, 5000, 900], &holder(13), &rec(0x0F9E, 0, &words(&[0])))])].concat());
        let foot = rec(0x0FD9, 3, &[rec(0x0FDA, 0, &[0, 0, 0x28, 0]), rec(0x0FBA, 2, &utf16("Acme"))].concat());
        let mut size = words(&[5760, 4320, 0, 0, 0, 0, 0, 0]);
        size.extend([7, 0, 0, 0, 0, 0, 0, 0]);
        let list = |n: u16, place: u32, id: u32, rest: &[u8]| rec(0x0FF0, n, &[rec(0x03F3, 0, &words(&[place, 0, 1, id, 0])), rest.to_vec()].concat());
        let doc = rec(0x03E8, 0, &[rec(0x03E9, 0, &size), list(1, 2, 0x8000_0000, &[]), list(0, 3, 256, &text(0, "Hello\u{B}there", &[])), foot].concat());
        let mut d = [doc.clone(), master.clone(), slide.clone()].concat();
        let directory = d.len() as u32;
        d.extend(rec(0x1772, 0, &words(&[3 << 20 | 1, 0, doc.len() as u32, (doc.len() + master.len()) as u32])));
        let edit = d.len() as u32;
        d.extend(rec(0x0FF5, 0, &words(&[0, 0, 0, directory, 1, 3, 0])));
        let file = cfb::make(&[("Current User", &words(&[0, 0, 0, 0xE391_C05F, edit])), ("PowerPoint Document", &d)]);
        let doc = open_old(&file, "ppt", &Default::default()).unwrap().unwrap();
        assert_eq!((doc.format(), doc.page_count(), doc.page_size(0)), ("PPT", 1, (720.0, 540.0)));
        let words: Vec<String> = doc.page_text(0).lines().flat_map(|l| l.split_whitespace().map(|s| s.to_string()).collect::<Vec<_>>()).collect();
        assert_eq!(words, ["7", "Acme", "Hello", "there"]);
        assert_eq!(doc.headings()[0].title, "Hello there");
        // Without its directory the parts are taken as they come.
        let file = cfb::make(&[("PowerPoint Document", &d[..directory as usize])]);
        assert_eq!(open_old(&file, "ppt", &Default::default()).unwrap().unwrap().page_count(), 1);
    }
}
