//! Documents of Keynote, Pages and Numbers since 2013.

use super::super::word::{self, Chars, LineHeight, Para, Section, TabStop};
use super::iwa::{Field, Msg, Objects};
use super::model::*;
use super::Files;
use crate::formats::Comment;
use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

pub struct Doc<'a> {
    o: &'a Objects,
    files: &'a Files,
    /// The names of files by the identifiers of data.
    data: HashMap<u64, String>,
    made: RefCell<HashMap<u64, (Para, Chars, Option<u64>)>>,
    /// Half days in small letters, as in Britain.
    low: bool,
    /// The formats that the document names itself, by their identifiers.
    formats: HashMap<(u64, u64), Msg<'a>>,
}

/// A row of a table with categories.
enum Line {
    Row(usize),
    /// How deep it is, and its name.
    Category(usize, String),
}

fn color(m: Msg) -> Option<Ink> {
    let f = |n: u32| m.float(n).unwrap_or(0.0).clamp(0.0, 1.0);
    let b = |v: f32| (v * 255.0).round() as u8;
    let a = m.float(6).unwrap_or(1.0).clamp(0.0, 1.0);
    Some(match m.num(1)? {
        2 => {
            let k = 1.0 - f(10);
            Ink([b((1.0 - f(7)) * k), b((1.0 - f(8)) * k), b((1.0 - f(9)) * k)], a)
        }
        3 => Ink([b(f(11)); 3], a),
        _ => Ink([b(f(3)), b(f(4)), b(f(5))], a),
    })
}

/// A `TSP.Path` as text.
fn path_text(m: Msg) -> String {
    let mut s = String::new();
    for e in m.list(1) {
        let p: Vec<(f32, f32)> = e.list(2).map(|p| (p.float(1).unwrap_or(0.0), p.float(2).unwrap_or(0.0))).collect();
        let (op, n) = match e.num(1) { Some(1) => ("M", 1), Some(2) => ("L", 1), Some(3) => ("Q", 2), Some(4) => ("C", 3), _ => ("Z", 0) };
        if p.len() < n {
            continue;
        }
        s.push_str(op);
        p[..n].iter().for_each(|p| s.push_str(&format!(" {} {}", p.0, p.1)));
        s.push(' ');
    }
    s
}

fn valign(v: u64) -> &'static str {
    match v {
        1 => "ctr",
        2 => "b",
        _ => "t",
    }
}

impl<'a> Doc<'a> {
    pub fn new(o: &'a Objects, files: &'a Files) -> Doc<'a> {
        let mut d = Doc { o, files, data: HashMap::new(), made: RefCell::default(), low: false, formats: HashMap::new() };
        // The document's locale, in the base of each kind of document.
        for (kind, field) in [(1, 8), (1, 3), (10000, 15)] {
            for m in o.of(kind).into_iter().filter_map(|id| o.msg(Some(id))) {
                if let Some(l) = m.at(&[field, 1]).and_then(|t| t.text(4)) {
                    d.low = !l.contains("US") && !l.contains("CA") && l.contains('_');
                }
            }
        }
        for id in o.of(11006) {
            for i in d.o.msg(Some(id)).into_iter().flat_map(|m| m.list(4)) {
                if let (Some(k), Some(n)) = (i.num(1), i.text(4).filter(|n| !n.is_empty()).or_else(|| i.text(3))) {
                    d.data.insert(k, n);
                }
            }
        }
        for list in o.of(222).into_iter().filter_map(|id| o.msg(Some(id))) {
            for (k, f) in list.list(1).zip(list.list(2)) {
                d.formats.insert((k.num(1).unwrap_or(0), k.num(2).unwrap_or(0)), f);
            }
        }
        d
    }

    fn file(&self, id: Option<u64>) -> Option<Arc<Vec<u8>>> {
        let name = self.data.get(&id?)?;
        self.files.get(&format!("Data/{name}")).or_else(|| self.files.get(name))
    }

    /// A property of a style or of the one it comes from: the path to it, and
    /// the path to the `TSS.StyleArchive`. `null` says in the same message
    /// that there is none.
    fn prop(&self, style: Option<u64>, base: &[u32], path: &[u32], field: u32, null: u32) -> Option<Field<'a>> {
        self.prop_at(style, base, path, field, null).map(|p| p.0)
    }

    /// The same, and how many styles up it is.
    fn prop_at(&self, style: Option<u64>, base: &[u32], path: &[u32], field: u32, null: u32) -> Option<(Field<'a>, usize)> {
        let mut at = style;
        for k in 0..32 {
            let m = self.o.msg(at)?;
            if let Some(p) = m.at(path) {
                if null > 0 && p.flag(null) {
                    return None;
                }
                if let Some(f) = p.get(field) {
                    return Some((f, k));
                }
            }
            at = m.at(base)?.id(3);
        }
        None
    }

    /// What someone wrote about a thing, and the answers to it.
    fn comments(&self, id: Option<u64>) -> Vec<Comment> {
        let mut out = Vec::new();
        if self.files.comments {
            self.comment(id, 0, &mut out);
        }
        out
    }

    fn comment(&self, id: Option<u64>, depth: u32, out: &mut Vec<Comment>) {
        let Some(m) = self.o.msg(id).filter(|_| depth < 20 && out.len() < 1000) else { return };
        let author = self.o.msg(m.id(3)).and_then(|a| a.text(1)).unwrap_or_default();
        let date = m.msg(2).and_then(|d| d.double(1)).map_or(String::new(), |v| date_text("yyyy-MM-dd'T'HH:mm:ss'Z'", v, false));
        out.push(Comment { author, date, text: m.text(1).unwrap_or_default().trim_end().into() });
        m.ids(4).into_iter().for_each(|r| self.comment(Some(r), depth + 1, out));
    }

    // --- texts -----------------------------------------------------------

    fn chars(&self, style: Option<u64>, c: &mut Chars, whole: bool) {
        let get = |f: u32, null: u32| self.prop(style, &[1], &[11], f, null);
        let num = |f: u32| get(f, 0).map(|v| match v { Field::Number(n) => n as f32, Field::Half(b) => f32::from_bits(b), _ => 0.0 });
        let msg = |f: u32, null: u32| get(f, null).and_then(|v| match v { Field::Bytes(b) => Some(Msg(b)), _ => None });
        if let Some(v) = num(3).filter(|v| *v > 0.0 && *v < 5000.0) {
            c.size = v;
        } else if whole {
            c.size = 12.0;
        }
        match msg(5, 4) {
            Some(n) => (c.font, c.bold, c.italic) = font_name(&String::from_utf8_lossy(n.0)),
            None if whole => c.font = "Helvetica".into(),
            None => {}
        }
        // A style may take back what the name of its base's font says.
        let name = self.prop_at(style, &[1], &[11], 5, 4).map(|p| p.1);
        for (f, on) in [(1, &mut c.bold), (2, &mut c.italic)] {
            if let Some((Field::Number(v), k)) = self.prop_at(style, &[1], &[11], f, 0) {
                *on = v != 0 || *on && name.is_some_and(|n| n <= k);
            }
        }
        // The colour, or a fill of it.
        let ink = msg(7, 6).and_then(color).or_else(|| msg(46, 45).and_then(|f| f.msg(1)).and_then(color));
        match ink {
            Some(k) => (c.color, c.alpha) = (Some(k.0), k.1),
            None if whole => c.color = Some([0; 3]),
            None => {}
        }
        if let Some(k) = msg(26, 25).and_then(color) {
            c.back = Some(k.0).filter(|_| k.1 > 0.05);
        }
        if let Some(v) = num(11) {
            c.underline = match v as i32 { 0 => "", 2 => "double", 3 => "wave", _ => "single" };
        }
        if let Some(v) = num(12) {
            (c.strike, c.double_strike) = (v == 1.0 || v == 3.0, v == 2.0);
        }
        if let Some(v) = num(10) {
            c.vert = match v as i32 { 1 => 1, 2 => -1, _ => 0 };
        }
        if let Some(v) = num(13) {
            (c.caps, c.small_caps) = (v == 1.0, v == 2.0);
        }
        if let Some(v) = num(14) {
            c.rise = v.clamp(-500.0, 500.0);
        }
        if let Some(v) = num(27) {
            c.spacing = (v * c.size).clamp(-100.0, 500.0);
        }
    }

    /// The formatting of a paragraph's style, and its list's.
    fn para(&self, style: Option<u64>) -> (Para, Chars, Option<u64>) {
        let key = style.unwrap_or(0);
        if let Some(p) = self.made.borrow().get(&key) {
            return p.clone();
        }
        let (mut p, mut c) = (Para::default(), Chars::default());
        self.chars(style, &mut c, true);
        let get = |f: u32, null: u32| self.prop(style, &[1], &[12], f, null);
        let num = |f: u32| get(f, 0).map_or(0.0, |v| match v { Field::Number(n) => n as f32, Field::Half(b) => f32::from_bits(b), _ => 0.0 }).clamp(-5000.0, 5000.0);
        let msg = |f: u32, null: u32| get(f, null).and_then(|v| match v { Field::Bytes(b) => Some(Msg(b)), _ => None });
        p.align = match num(1) as i32 { 1 => "right", 2 => "center", 3 => "both", 4 => "auto", _ => "left" };
        (p.left, p.right) = (num(11), num(19).max(0.0));
        p.first = num(7) - p.left;
        (p.before, p.after) = (num(21).max(0.0), num(20).max(0.0));
        if let Some(l) = msg(13, 12) {
            let v = l.float(2).unwrap_or(1.0).clamp(0.1, 1000.0);
            p.line = match l.num(1).unwrap_or(0) {
                1 => LineHeight::AtLeast(v),
                2 | 3 => LineHeight::Exactly(v),
                4 => LineHeight::Exactly(v + c.size * 1.15),
                _ => LineHeight::Times(v.min(20.0)),
            };
        }
        (p.keep_lines, p.keep_next, p.page_break_before, p.widow) = (num(9) != 0.0, num(10) != 0.0, num(14) != 0.0, num(26) != 0.0);
        p.rtl = num(38) == 1.0;
        p.shade = msg(6, 5).and_then(color).filter(|k| k.1 > 0.05).map(|k| k.0);
        for t in msg(25, 24).into_iter().flat_map(|t| t.list(1)) {
            let at = t.float(1).unwrap_or(0.0);
            if at > 0.0 {
                let leader = t.text(3).unwrap_or_default();
                p.tabs.push(TabStop { at, align: ["left", "center", "right", "decimal"][t.num(2).unwrap_or(0).min(3) as usize], leader: match leader.trim() { "." => "dot", "-" => "hyphen", "_" => "underscore", _ => "" } });
            }
        }
        if let Some(pen) = msg(32, 31).and_then(|s| self.pen(s)) {
            let line = word::Line { space: msg(17, 16).and_then(|o| o.float(2)).unwrap_or(0.0).clamp(0.0, 30.0), ..word::Line::single(pen.width, pen.ink.0) };
            // Positions as bits: above, below, at the sides.
            let at = if get(45, 0).is_some() { num(45) as i32 } else { match num(15) as i32 { 1 => 1, 2 => 2, 3 => 3, 4 => 15, _ => 0 } };
            for (bit, k) in [(1, 0), (2, 2), (4, 3), (8, 1)] {
                if at & bit != 0 {
                    p.borders[k] = Some(line);
                }
            }
        }
        p.style = key.to_string();
        let list = msg(40, 39).and_then(|m| m.num(1));
        self.made.borrow_mut().insert(key, (p.clone(), c.clone(), list));
        (p, c, list)
    }

    /// The entry of a list's style for a level.
    fn list(&self, style: Option<u64>, field: u32, level: usize) -> Option<(Msg<'a>, usize)> {
        let mut at = style;
        for _ in 0..32 {
            let m = self.o.msg(at)?;
            if m.has(field) {
                return Some((m, level));
            }
            at = m.msg(1)?.id(3);
        }
        None
    }

    /// A `TSWP.StorageArchive`.
    pub fn story(&self, id: Option<u64>) -> Story {
        self.story_to(id, 0).0
    }

    /// The same, with the section that starts at each paragraph.
    fn story_to(&self, id: Option<u64>, depth: u32) -> (Story, Vec<(usize, u64)>) {
        let mut out = Story::default();
        let mut sections = Vec::new();
        let Some(m) = self.o.msg(id).filter(|_| depth < 6) else { return (out, sections) };
        let text: Vec<u16> = m.list(3).flat_map(|t| String::from_utf8_lossy(t.0).encode_utf16().collect::<Vec<_>>()).collect();
        // Runs of references, from the characters where they start.
        let table = |f: u32| -> Vec<(usize, Option<u64>)> { m.msg(f).into_iter().flat_map(|t| t.list(1)).map(|e| (e.num(1).unwrap_or(0) as usize, e.id(2))).collect() };
        let at = |t: &[(usize, Option<u64>)], i: usize| t[..t.partition_point(|e| e.0 <= i)].last().and_then(|e| e.1);
        let exact = |t: &[(usize, Option<u64>)], i: usize| t.binary_search_by_key(&i, |e| e.0).ok().and_then(|k| t[k].1);
        // Paragraphs without a style have that of the one before.
        let carried = |f: u32| {
            let mut t = table(f);
            let mut last = None;
            t.iter_mut().for_each(|e| {
                e.1 = e.1.or(last);
                last = e.1;
            });
            t
        };
        let (paras, lists, runs, things, fields, notes, secs) = (carried(5), carried(7), table(8), table(9), table(11), table(16), table(17));
        // Comments are on what is highlighted, in newer versions also where
        // that overlaps.
        let mut marks: Vec<(usize, u64)> = Vec::new();
        if self.files.comments {
            marks = table(23).into_iter().filter_map(|m| Some((m.0, m.1?))).collect();
            marks.extend(m.msg(25).into_iter().flat_map(|t| t.list(1)).filter_map(|e| Some((e.msg(1)?.num(1).unwrap_or(0) as usize, e.id(2)?))));
            marks.sort_unstable();
            marks.dedup();
        }
        let numbers = |f: u32| -> Vec<(usize, u32, u32)> { m.msg(f).into_iter().flat_map(|t| t.list(1)).map(|e| (e.num(1).unwrap_or(0) as usize, e.num(2).unwrap_or(0) as u32, e.num(3).unwrap_or(0) as u32)).collect() };
        let (levels, starts) = (numbers(6), numbers(14));
        let mut counts: Vec<u32> = Vec::new();
        let mut i = 0;
        while i <= text.len() {
            let end = text[i..].iter().position(|c| matches!(c, 10 | 13 | 0x2029)).map_or(text.len(), |n| i + n);
            if i == text.len() && i > 0 && !text.is_empty() && text[i - 1] != 10 {
                break;
            }
            let (look, chars, own) = self.para(at(&paras, i));
            let mut p = Par { look, end: chars.clone(), ..Par::default() };
            if p.look.align == "auto" {
                p.look.align = "left";
            }
            if let Some(s) = exact(&secs, i) {
                sections.push((out.paras.len(), s));
            }
            let level = levels[..levels.partition_point(|e| e.0 <= i)].last().map_or(0, |e| e.1 as usize).min(8);
            let list = at(&lists, i).or(own);
            let start = starts.iter().find(|s| s.0 == i).map(|s| s.1).filter(|s| *s > 0);
            let blank = end == i;
            self.label(list, level, start, blank, &chars, &mut counts, &mut p);
            let mut k = i;
            let mut link = false;
            while k < end {
                // As far as nothing changes.
                let next = [&runs, &fields].iter().filter_map(|t| t.get(t.partition_point(|e| e.0 <= k))).map(|e| e.0).chain(marks.iter().map(|m| m.0).find(|m| *m > k)).min().unwrap_or(end).min(end);
                for m in marks.iter().filter(|m| m.0 == k) {
                    let id = self.o.msg(Some(m.1)).and_then(|h| h.id(1));
                    p.bits.extend(self.comments(id).into_iter().map(|c| Bit::Comment(Arc::new(c))));
                }
                if k == i || fields.binary_search_by_key(&k, |e| e.0).is_ok() {
                    if link {
                        p.bits.push(Bit::EndLink);
                        link = false;
                    }
                    if let Some(to) = at(&fields, k).and_then(|f| self.o.get(f)).filter(|f| f.0 == 2032).and_then(|f| f.1.text(2)).filter(|t| !t.is_empty()) {
                        p.bits.push(Bit::Link(to));
                        link = true;
                    }
                }
                let mut c = chars.clone();
                if let Some(s) = at(&runs, k) {
                    self.chars(Some(s), &mut c, false);
                }
                let mut from = k;
                let flush = |p: &mut Par, a: usize, b: usize| {
                    if b > a {
                        p.bits.push(Bit::Text(c.clone(), String::from_utf16_lossy(&text[a..b])));
                    }
                };
                for q in k..next {
                    let special = matches!(text[q], 4..=6 | 12 | 14 | 0xFFFC);
                    if !special {
                        continue;
                    }
                    flush(&mut p, from, q);
                    from = q + 1;
                    match text[q] {
                        4 | 5 => p.bits.push(Bit::Break("page")),
                        6 | 12 => p.bits.push(Bit::Break("column")),
                        _ => self.attached(exact(&notes, q).or_else(|| exact(&things, q)), &c, depth, &mut p),
                    }
                }
                flush(&mut p, from, next);
                k = next.max(k + 1);
            }
            if link {
                p.bits.push(Bit::EndLink);
            }
            out.paras.push(p);
            if end >= text.len() {
                break;
            }
            i = end + 1;
        }
        (out, sections)
    }

    /// What stands for a character: a drawing, a note, a page number.
    fn attached(&self, id: Option<u64>, c: &Chars, depth: u32, p: &mut Par) {
        let Some((kind, m)) = id.and_then(|i| self.o.get(i)) else { return };
        match kind {
            2003 => {
                if let Some(i) = m.id(1).and_then(|i| self.item(i, depth + 1)) {
                    // Beside the text when it has a place of its own there.
                    p.bits.push(Bit::Item(Box::new(i)));
                }
            }
            2008 => p.bits.push(Bit::Note(c.clone(), self.story_to(m.id(2), depth + 1).0, false)),
            2043 | 2004 | 2007 | 2010 | 14 | 22 => {
                let base = if kind == 2043 || kind == 22 { m.msg(1).unwrap_or(m) } else { m };
                let shape = super::number_kind(match m.num(2).filter(|_| kind == 2043) { Some(1) => "lower-roman", Some(2) => "upper-roman", Some(3) => "lower-alpha", Some(4) => "upper-alpha", _ => "" });
                p.bits.push(match base.num(2) {
                    Some(1) => Bit::Pages(c.clone()),
                    Some(2) => Bit::NoteMark(c.clone(), false),
                    _ => Bit::Page(c.clone(), shape),
                });
            }
            _ => {}
        }
    }

    /// Indents and label of a paragraph in a list.
    #[allow(clippy::too_many_arguments)]
    fn label(&self, list: Option<u64>, level: usize, start: Option<u32>, blank: bool, chars: &Chars, counts: &mut Vec<u32>, p: &mut Par) {
        let floats = |f: u32| self.list(list, f, level).and_then(|(m, l)| m.floats(f).get(l).copied());
        let kind = self.list(list, 11, level).and_then(|(m, l)| m.nums(11).get(l).copied()).unwrap_or(0);
        if kind == 0 && level == 0 {
            counts.clear();
            return;
        }
        let (text, indent) = (floats(12).unwrap_or(0.0), floats(13).unwrap_or(0.0));
        // Small ones count in the size of the text.
        let text = if text.abs() <= 6.0 { text * chars.size } else { text };
        let mut label = None;
        match kind {
            1 => label = Some("•".to_string()),
            2 => label = self.list(list, 16, level).and_then(|(m, l)| m.list(16).nth(l)).map(|t| String::from_utf8_lossy(t.0).into_owned()),
            3 => {
                let how = self.list(list, 15, level).and_then(|(m, l)| m.nums(15).get(l).copied()).unwrap_or(0);
                counts.resize(level + 1, 0);
                counts[level] = start.unwrap_or(counts[level] + 1);
                let format = ["%L.", "(%L)", "%L)"][(how % 3) as usize];
                let tiered = self.list(list, 25, level).and_then(|(m, l)| m.nums(25).get(l).copied()).unwrap_or(0) != 0;
                let name = match how / 3 { 1 => "upper-roman", 2 => "lower-roman", 3 => "upper-alpha", 4 => "lower-alpha", _ => "decimal" };
                label = Some(super::label(name, &format!("{}{format}", if tiered { "%P" } else { "" }), counts));
            }
            _ => {}
        }
        if kind != 3 {
            counts.truncate(level);
        }
        p.look.left += indent + text;
        if let Some(t) = label.filter(|t| !t.trim().is_empty() && !blank) {
            p.look.first = -text;
            let geo = self.list(list, 14, level).and_then(|(m, l)| m.list(14).nth(l));
            let mut c = chars.clone();
            (c.underline, c.strike) = ("", false);
            if let Some(k) = self.list(list, 21, 0).filter(|(m, _)| !m.flag(20)).and_then(|(m, _)| m.msg(21)).and_then(color) {
                c.color = Some(k.0);
            }
            if let Some(n) = self.list(list, 23, 0).filter(|(m, _)| !m.flag(22)).and_then(|(m, _)| m.text(23)) {
                (c.font, c.bold, c.italic) = font_name(&n);
            }
            p.label = Some(Label { text: t, chars: c, size: geo.and_then(|g| g.float(1)).unwrap_or(1.0).clamp(0.1, 4.0) });
        }
    }

    // --- drawings --------------------------------------------------------

    fn pen(&self, m: Msg<'a>) -> Option<Pen> {
        let width = m.float(2).unwrap_or(1.0);
        let pattern = m.msg(6);
        let kind = pattern.and_then(|p| p.num(1)).unwrap_or(1);
        let ink = m.msg(1).and_then(color).unwrap_or(Ink([0; 3], 1.0));
        if kind == 2 || width <= 0.0 || ink.1 <= 0.0 {
            return None;
        }
        let mut dash = Vec::new();
        if kind == 0 {
            let n = pattern.and_then(|p| p.num(3)).unwrap_or(2) as usize;
            dash = pattern.map(|p| p.floats(4)).unwrap_or_default();
            dash.truncate(n.max(2));
            if dash.len() < 2 || dash.iter().sum::<f32>() <= 0.0 {
                dash = vec![2.0, 2.0];
            }
        }
        Some(Pen { width, ink, dash, round: m.num(3) == Some(1), ends: ["", ""] })
    }

    fn fill(&self, m: Msg<'a>) -> Option<Fill> {
        if let Some(g) = m.msg(2) {
            let a = g.float(3).unwrap_or(1.0);
            let mut v: Vec<(f32, Ink)> = g.list(2).filter_map(|s| Some((s.float(2).unwrap_or(0.0), s.msg(1).and_then(color)?))).map(|(f, k)| (f, Ink(k.0, k.1 * a))).collect();
            v.sort_by(|a, b| a.0.total_cmp(&b.0));
            if v.is_empty() {
                return None;
            }
            let angle = match (g.msg(5), g.msg(6)) {
                (Some(a), _) => -a.float(2).unwrap_or(0.0).to_degrees(),
                // From one point to another.
                (_, Some(t)) => {
                    let (a, b) = (t.pair(1).unwrap_or_default(), t.pair(2).unwrap_or((0.0, 1.0)));
                    (b.1 - a.1).atan2(b.0 - a.0).to_degrees()
                }
                _ => 90.0,
            };
            return Some(Fill::Gradient(v, angle, g.num(1) == Some(1)));
        }
        if let Some(i) = m.msg(3) {
            let how = match i.num(2).unwrap_or(0) { 0 => "center", 1 => "stretch", 2 => "tile", 4 => "fit", _ => "fill" };
            if let Some(d) = self.file(i.id(6)).or_else(|| self.file(i.id(7))) {
                return Some(Fill::Image(d, how, i.pair(4).filter(|s| s.0 > 0.0 && s.1 > 0.0).unwrap_or((100.0, 100.0))));
            }
            return i.msg(9).and_then(color).map(Fill::Color);
        }
        m.msg(1).and_then(color).filter(|k| k.1 > 0.0).map(Fill::Color)
    }

    fn shadow(&self, m: Msg) -> Option<Shadow> {
        if m.num(6) == Some(0) {
            return None;
        }
        let mut ink = m.msg(1).and_then(color).unwrap_or(Ink([0; 3], 1.0));
        ink.1 *= m.float(5).unwrap_or(1.0);
        (ink.1 > 0.0).then_some(Shadow { ink, angle: m.float(2).unwrap_or(315.0), offset: m.float(3).unwrap_or(5.0), blur: m.num(4).unwrap_or(1).min(200) as f32 })
    }

    /// The place of a `TSD.DrawableArchive`.
    fn place(&self, m: Msg, i: &mut Item) {
        let Some(g) = m.msg(1) else { return };
        let (p, s) = (g.pair(1).unwrap_or_default(), g.pair(2).unwrap_or_default());
        i.at = [p.0, p.1, s.0.max(0.0), s.1.max(0.0)];
        let flags = g.num(3).unwrap_or(3);
        i.flip = (flags & 4 != 0, flags & 8 != 0);
        i.turn = -g.float(4).unwrap_or(0.0);
        i.link = m.text(4).filter(|t| !t.is_empty());
        i.comments = self.comments(m.id(6));
    }

    /// A line or a fill of a `TSWP.ShapeStyleArchive` (or of its base).
    fn look(&self, style: Option<u64>, i: &mut Item) {
        let text = self.o.get(style.unwrap_or(0)).is_some_and(|s| s.0 == 2025);
        let (base, path): (&[u32], &[u32]) = if text { (&[1, 1], &[1, 11]) } else { (&[1], &[11]) };
        let msg = |f: u32| self.prop(style, base, path, f, 0).and_then(|v| match v { Field::Bytes(b) => Some(Msg(b)), _ => None });
        i.fill = msg(1).and_then(|f| self.fill(f));
        i.pen = msg(2).and_then(|p| self.pen(p));
        i.shadow = msg(4).and_then(|s| self.shadow(s));
        if let Some(Field::Half(v)) = self.prop(style, base, path, 3, 0) {
            i.alpha = f32::from_bits(v).clamp(0.0, 1.0);
        }
        self.ends(msg(6), msg(7), i);
    }

    /// The ends of a line: at the head, where its path ends, and the tail.
    fn ends(&self, head: Option<Msg>, tail: Option<Msg>, i: &mut Item) {
        let name = |m: Option<Msg>| match m.and_then(|m| m.text(5)).as_deref() {
            None | Some("" | "none" | "line" | "no line end") => "",
            Some(n) if n.contains("circle") => "oval",
            Some(n) if n.contains("square") || n.contains("diamond") => "diamond",
            Some(n) if n.contains("inverted") => "stealth",
            Some(n) if n.contains("simple") || n.contains("open") => "arrow",
            _ => "triangle",
        };
        if let Some(p) = &mut i.pen {
            for (k, e) in [name(tail), name(head)].into_iter().enumerate() {
                if !e.is_empty() {
                    p.ends[k] = e;
                }
            }
        }
    }

    /// An outline in a box of its own size, with that.
    fn outline(&self, p: Msg, (w, h): (f32, f32)) -> Option<(String, (f32, f32))> {
        let sized = |m: Msg, f: u32| m.pair(f).filter(|s| s.0 > 0.0 || s.1 > 0.0).unwrap_or((w, h));
        if let Some(b) = p.msg(5).or_else(|| p.at(&[7, 1])) {
            let d = b.msg(3).map(path_text).filter(|d| !d.is_empty()).or_else(|| b.text(1))?;
            return Some((d, sized(b, 2)));
        }
        if let Some(e) = p.msg(8) {
            let mut d = String::new();
            for s in e.list(1) {
                let n: Vec<[(f32, f32); 3]> = s.list(1).map(|n| [1, 2, 3].map(|k| n.pair(k).unwrap_or_default())).collect();
                let Some(first) = n.first() else { continue };
                d.push_str(&format!("M {} {} ", first[1].0, first[1].1));
                let closed = s.flag(2);
                for k in 1..n.len() + closed as usize {
                    let (a, b) = (n[k - 1], n[k % n.len()]);
                    if a[2] == a[1] && b[0] == b[1] {
                        d.push_str(&format!("L {} {} ", b[1].0, b[1].1));
                    } else {
                        d.push_str(&format!("C {} {} {} {} {} {} ", a[2].0, a[2].1, b[0].0, b[0].1, b[1].0, b[1].1));
                    }
                }
                if closed {
                    d.push_str("Z ");
                }
            }
            return Some((d, sized(e, 2)));
        }
        if let Some(s) = p.msg(4) {
            let (w, h) = sized(s, 3);
            let v = s.float(2).unwrap_or(0.0);
            let d = match s.num(1).unwrap_or(0) { 1 => super::shapes::polygon(w, h, v as usize), 2 => super::shapes::chevron(w, h, v), _ => super::shapes::rounded(w, h, v) };
            return Some((d, (w, h)));
        }
        if let Some(a) = p.msg(3) {
            let (w, h) = sized(a, 3);
            let q = a.pair(2).unwrap_or_default();
            let d = match a.num(1).unwrap_or(0) {
                100 => super::shapes::star(w, h, q.0 as usize, q.1),
                200 => super::shapes::plus(w, h, q.0, q.1),
                // How long the head is, and where the shaft's top is as a share.
                k => super::shapes::arrow(w, h, if k == 10 { q.0 } else { w - q.0 }, if q.1 <= 1.0 { q.1 * h / 2.0 } else { q.1 }, k == 10, k == 0),
            };
            return Some((d, (w, h)));
        }
        let c = p.msg(6)?;
        let (w, h) = sized(c, 1);
        Some((super::shapes::callout(w, h, c.float(4).unwrap_or(0.0), c.pair(2).unwrap_or((w / 2.0, h / 2.0)), c.float(3).unwrap_or(10.0)), (w, h)))
    }

    /// The text of a shape as its style places it.
    fn words(&self, story: Story, style: Option<u64>) -> Text {
        let get = |f: u32, null: u32| self.prop(style, &[1, 1], &[11], f, null);
        let msg = |f: u32, null: u32| get(f, null).and_then(|v| match v { Field::Bytes(b) => Some(Msg(b)), _ => None });
        let num = |f: u32| get(f, 0).map_or(0, |v| match v { Field::Number(n) => n, _ => 0 });
        let pad = msg(6, 5).map_or([0.0; 4], |p| [2, 3, 4, 1].map(|k| p.float(k).unwrap_or(0.0).clamp(0.0, 500.0)));
        let columns = msg(4, 3).and_then(|c| c.msg(1)).map_or((1, 0.0), |e| (e.num(1).unwrap_or(1).clamp(1, 16) as u32, e.float(2).unwrap_or(0.0)));
        Text { story, pad, valign: valign(num(2)), shrink: num(1) != 0, columns }
    }

    pub fn item(&self, id: u64, depth: u32) -> Option<Item> {
        let (kind, m) = self.o.get(id).filter(|_| depth < 12)?;
        let mut i = Item::new([0.0; 4], Kind::Group(Vec::new()));
        match kind {
            3005 | 3007 => {
                self.place(m.msg(1)?, &mut i);
                let style = m.id(if kind == 3005 { 3 } else { 19 });
                let msg = |f: u32| self.prop(style, &[1], &[11], f, 0).and_then(|v| match v { Field::Bytes(b) => Some(Msg(b)), _ => None });
                i.pen = msg(1).and_then(|p| self.pen(p));
                i.shadow = msg(3).and_then(|s| self.shadow(s));
                if let Some(Field::Half(v)) = self.prop(style, &[1], &[11], 2, 0) {
                    i.alpha = f32::from_bits(v).clamp(0.0, 1.0);
                }
                let files: &[u32] = if kind == 3005 { &[11, 15, 17, 13, 12] } else { &[15, 16] };
                let d = files.iter().find_map(|f| self.file(m.id(*f)))?;
                let mut crop = [0.0; 4];
                if let Some((_, k)) = m.id(5).filter(|_| kind == 3005).and_then(|k| self.o.get(k)) {
                    // What shows, measured from the picture's corner.
                    let mut part = i.clone();
                    self.place(k.msg(1)?, &mut part);
                    let ([x, y, w, h], [a, b, cw, ch]) = (i.at, part.at);
                    if w > 0.0 && h > 0.0 && cw > 0.0 && ch > 0.0 {
                        crop = [a / w, b / h, (w - a - cw) / w, (h - b - ch) / h].map(|v| v.clamp(-0.9, 0.98));
                        i.at = [x + a, y + b, cw, ch];
                    }
                }
                i.kind = Kind::Picture(d, crop);
            }
            3008 => {
                self.place(m.msg(1)?, &mut i);
                let items: Vec<Item> = m.ids(2).into_iter().filter_map(|k| self.item(k, depth + 1)).collect();
                if items.is_empty() {
                    return None;
                }
                i.kind = Kind::Group(items);
            }
            6000 | 6007 => {
                let t = if kind == 6007 { m.msg(1)? } else { m };
                self.place(t.msg(1)?, &mut i);
                let m = self.o.msg(t.id(2))?;
                let g = self.table(m, t.id(5))?;
                if g.name.is_some() {
                    // The title is within the place of the table.
                    let h = m.double(33).filter(|h| *h > 0.0).map_or(super::table_size(&g).0, |h| h as f32);
                    i.at[1] += h.clamp(0.0, 500.0);
                }
                i.kind = Kind::Table(Box::new(g));
            }
            5021 | 5000 => {
                self.place(m.msg(1)?, &mut i);
                i.kind = Kind::Chart(self.chart(m.msg(10000)?, &mut i.at)?.xml());
            }
            2014 => {
                self.place(m.at(&[1, 1, 1])?, &mut i);
                i.comments = self.comments(m.id(2));
                if i.comments.is_empty() {
                    return None;
                }
                (i.at[2], i.at[3]) = (1.0, 1.0);
            }
            _ => return self.shape(kind, m, i, depth),
        }
        Some(i)
    }

    /// Shapes of every kind: text boxes, placeholders, connection lines.
    fn shape(&self, kind: u32, m: Msg<'a>, mut i: Item, depth: u32) -> Option<Item> {
        // The `TSWP.ShapeInfoArchive`, and the `TSD.ShapeArchive` in it.
        let info = match kind {
            7 | 12 | 10016 | 10017 => Some(m.msg(1)?),
            2011 => Some(m),
            3009 | 3004 => None,
            _ => return None,
        };
        let s = match (info, kind) {
            (Some(i), _) => i.msg(1)?,
            (None, 3009) => m.msg(1)?,
            _ => m,
        };
        self.place(s.msg(1)?, &mut i);
        let style = s.id(2);
        self.look(style, &mut i);
        self.ends(s.msg(4), s.msg(5), &mut i);
        let source = s.msg(3);
        if let Some(p) = source {
            i.flip = (i.flip.0 ^ p.flag(1), i.flip.1 ^ p.flag(2));
        }
        let size = (i.at[2], i.at[3]);
        let (d, natural) = source.and_then(|p| self.outline(p, size)).unwrap_or((String::new(), size));
        let text = info.and_then(|f| f.id(4).or_else(|| f.id(2)).or_else(|| self.o.msg(f.id(3)).and_then(|w| w.id(1)))).map(|id| self.words(self.story_to(Some(id), depth + 1).0, style));
        // Boxes as wide or as high as their text are placed by their middle
        // or their end, as the text is aligned.
        let flags = s.at(&[1, 1]).and_then(|g| g.num(3)).unwrap_or(3);
        if let Some(t) = text.as_ref().filter(|_| flags & 3 != 3) {
            let across = t.story.paras.first().map_or("left", |p| p.look.align);
            i.at[0] -= if flags & 1 != 0 { 0.0 } else { i.at[2] * match across { "center" => 0.5, "right" => 1.0, _ => 0.0 } };
            i.at[1] -= if flags & 2 != 0 { 0.0 } else { i.at[3] * match t.valign { "ctr" => 0.5, "b" => 1.0, _ => 0.0 } };
        }
        let text = text.filter(|t| !t.story.is_empty()).map(|t| super::xml::within(t, &d, size));
        let d = if super::xml::rectangle(&d, natural) { String::new() } else { d };
        i.kind = Kind::Shape(d, natural, text);
        Some(i)
    }

    /// How text goes around something.
    fn wrap(&self, id: u64, page: bool) -> Where {
        let mut base = self.o.msg(Some(id));
        // Down to the `TSD.DrawableArchive`.
        while let Some(m) = base.and_then(|m| m.msg(1)).filter(|m| m.msg(1).is_some()) {
            base = Some(m);
        }
        let w = base.and_then(|m| m.msg(3));
        let kind = w.and_then(|w| w.num(1)).unwrap_or(0);
        Where { page, wrap: if kind == 0 { "None" } else { "Square" }, margin: w.and_then(|w| w.float(4)).unwrap_or(0.0).clamp(0.0, 200.0), behind: false, z: 0 }
    }

    // --- tables ----------------------------------------------------------

    /// The entries of a `TST.TableDataList` by their keys.
    fn entries(&self, id: Option<u64>) -> HashMap<u32, Msg<'a>> {
        let Some(m) = self.o.msg(id) else { return HashMap::new() };
        let more: Vec<Msg<'a>> = m.ids(4).into_iter().filter_map(|s| self.o.msg(Some(s))).collect();
        let own = m.list(3).chain(more.into_iter().flat_map(|s| s.list(3).chain(s.list(1))));
        own.filter_map(|e| Some((e.num(1)? as u32, e))).collect()
    }

    /// The rows of a table in the order that its categories give them, with a
    /// row before each category: rows by their numbers, or what a category
    /// is called and how deep it is. `order` is a `TST.CategoryOrderArchive`.
    fn categories(&self, m: Msg<'a>, order: Option<u64>) -> Option<Vec<Line>> {
        let by = self.o.msg(self.o.msg(m.id(86))?.id(1)).filter(|b| b.flag(6))?;
        let uid = |m: Msg| (m.num(1).unwrap_or(0), m.num(2).unwrap_or(0));
        let mut names: HashMap<(u64, u64), (usize, String)> = HashMap::new();
        let mut open: Vec<(Msg<'a>, usize)> = by.msg(3).or_else(|| self.o.msg(by.id(18))).into_iter().map(|r| (r, 0)).collect();
        while let Some((node, level)) = open.pop() {
            for k in node.list(3).chain(node.ids(10).into_iter().filter_map(|k| self.o.msg(Some(k)))) {
                let v = k.msg(7);
                let part = |f: u32| v.and_then(|v| v.msg(f));
                let (value, format) = match v.and_then(|v| v.num(1)) {
                    Some(2) => (Value::Bool(part(2)?.flag(1)), part(2)?.msg(2)),
                    Some(3) => (Value::Date(part(3)?.double(1)?), part(3)?.msg(2)),
                    Some(4) => (Value::Number(part(4)?.double(1).unwrap_or(0.0)), part(4)?.msg(3)),
                    Some(5) => (Value::Text(part(5)?.text(1)?), None),
                    _ => (Value::Text(String::new()), None),
                };
                names.insert(uid(k.msg(1)?), (level, format.and_then(|f| self.shown(&value, f)).unwrap_or_else(|| value.show(""))));
                if level < 20 && names.len() < 200_000 {
                    open.push((k, level + 1));
                }
            }
        }
        let rows: HashMap<(u64, u64), usize> = by.msg(15)?.list(1).enumerate().map(|(i, u)| (uid(u), i)).collect();
        let map = self.o.msg(self.o.msg(order)?.id(2))?;
        let all: Vec<(u64, u64)> = map.list(4).map(uid).collect();
        map.nums(6).into_iter().map(|i| all.get(i as usize)).map(|u| match (names.get(u?), rows.get(u?)) {
            (Some((level, name)), _) => Some(Line::Category(*level, name.clone())),
            (_, Some(r)) => Some(Line::Row(*r)),
            _ => None,
        }).collect()
    }

    fn table(&self, m: Msg<'a>, order: Option<u64>) -> Option<Grid> {
        let (nr, nc) = (m.num(6)? as usize, m.num(7)? as usize);
        if nr == 0 || nc == 0 || nr > 200_000 || nc > 2000 {
            return None;
        }
        let store = m.msg(4)?;
        let count = |f: u32, n: usize| (m.num(f).unwrap_or(0) as usize).min(n);
        let (hr, hc, foot) = (count(9, nr), count(10, nc), nr - count(11, nr));
        let mut g = Grid { head: (hr, hc), ..Grid::default() };
        // Sizes; those without one have the usual.
        let sizes = |buckets: Vec<u64>, n: usize, usual: f32| -> Vec<(f32, bool)> {
            let mut v = vec![(usual, true); n];
            for h in buckets.into_iter().filter_map(|b| self.o.msg(Some(b))).flat_map(|b| b.list(2)) {
                if let Some(x) = v.get_mut(h.num(1).unwrap_or(0) as usize) {
                    let s = h.float(2).unwrap_or(0.0);
                    *x = (if s > 0.0 { s.min(5000.0) } else { usual }, h.num(3).unwrap_or(0) == 0);
                }
            }
            v
        };
        let rows = sizes(store.msg(1).map(|h| h.ids(2)).unwrap_or_default(), nr, m.float(16).unwrap_or(20.0).clamp(1.0, 1000.0));
        let cols = sizes(store.id(2).into_iter().collect(), nc, m.float(17).unwrap_or(98.0).clamp(1.0, 2000.0));
        if m.flag(22) {
            let (p, c, _) = self.para(m.id(30));
            g.name = m.text(8).map(|t| (t, c, if p.align == "auto" { "left" } else { p.align }));
        }
        // Styles by area: header rows, footer rows, header columns, the rest.
        let area = |r: usize, c: usize| if r < hr { 1 } else if r >= foot { 3 } else if c < hc { 2 } else { 0 };
        let looks = [(m.id(18), m.id(24)), (m.id(19), m.id(25)), (m.id(20), m.id(26)), (m.id(21), m.id(27))];
        let style = m.id(3);
        let tp = |f: u32| self.prop(style, &[1], &[11], f, 0);
        let on = |f: u32, usual: bool| tp(f).map_or(usual, |v| matches!(v, Field::Number(n) if n != 0));
        let stroke = |f: u32| match tp(f) { Some(Field::Bytes(b)) => self.pen(Msg(b)).map(|p| (p.width, p.ink, !p.dash.is_empty())), _ => None };
        let band = if on(1, false) { match tp(2) { Some(Field::Bytes(b)) => self.fill(Msg(b)), _ => None } } else { None };
        // Lines by place and direction: 46 to 61 as header rows, header
        // columns, footer rows, body.
        let (v_on, h_on) = (on(33, true), on(34, true));
        let keep = |l: Option<(f32, Ink, bool)>, yes: bool| l.filter(|_| yes);
        let border = on(38, true);
        let set = Lines {
            head: [keep(stroke(46), on(35, true)), keep(stroke(47), border && on(39, true)), keep(stroke(48), on(43, h_on)), keep(stroke(49), on(43, true))],
            side: [keep(stroke(51), on(36, true)), keep(stroke(50), border), keep(stroke(52), on(42, h_on)), keep(stroke(53), on(42, v_on))],
            foot: [keep(stroke(54), on(37, true)), keep(stroke(55), border), keep(stroke(56), on(44, h_on)), keep(stroke(57), on(44, true))],
            body: [None, keep(stroke(58), border), keep(stroke(60), h_on), keep(stroke(61), v_on)],
            edge: keep(stroke(59), border),
        };
        let (own_v, own_h) = self.strokes(m.id(49));
        // What cells refer to.
        let strings = self.entries(store.id(4));
        let styles = self.entries(store.id(5));
        let rich = self.entries(store.id(17));
        let formats = self.entries(store.id(22).or_else(|| store.id(11)));
        let choices = self.entries(store.id(16));
        let notes = if self.files.comments { self.entries(store.id(19)) } else { HashMap::new() };
        let mut cells: HashMap<(usize, usize), Packed> = HashMap::new();
        if let Some(t) = store.msg(3) {
            let size = t.num(2).filter(|s| *s > 0).unwrap_or(256) as usize;
            for e in t.list(1) {
                let top = e.num(1).unwrap_or(0) as usize * size;
                for row in self.o.msg(e.id(2)).into_iter().flat_map(|t| t.list(5)) {
                    let r = top + row.num(1).unwrap_or(0) as usize;
                    let new = row.msg(7).is_some_and(|o| !o.0.is_empty());
                    let (data, offsets) = if new { (row.msg(6), row.msg(7)) } else { (row.msg(3), row.msg(4)) };
                    let (Some(data), Some(offsets)) = (data, offsets) else { continue };
                    let wide = if new && row.flag(8) { 4 } else { 1 };
                    for (c, o) in offsets.0.chunks_exact(2).enumerate().take(nc) {
                        let o = u16::from_le_bytes([o[0], o[1]]);
                        if o != 0xFFFF && r < nr {
                            if let Some(d) = data.0.get(o as usize * wide..) {
                                cells.extend(Packed::read(d).map(|p| ((r, c), p)));
                            }
                        }
                    }
                }
            }
        }
        let merges = self.merges(m, store);
        let mut covered: HashMap<(usize, usize), (u32, u32)> = HashMap::new();
        for &(r0, c0, r1, c1) in &merges {
            let (r1, c1) = (r1.min(nr - 1), c1.min(nc - 1));
            if r0 > r1 || c0 > c1 || (r1 - r0) * (c1 - c0) > 1_000_000 {
                continue;
            }
            for r in r0..=r1 {
                for c in c0..=c1 {
                    covered.insert((r, c), (0, 0));
                }
            }
            let shown = |v: &[(f32, bool)]| v.iter().filter(|s| s.1).count().max(1) as u32;
            covered.insert((r0, c0), (shown(&rows[r0..=r1]), shown(&cols[c0..=c1])));
        }
        let place = |v: &[(f32, bool)]| -> Vec<Option<u32>> {
            let mut n = 0;
            v.iter().map(|x| x.1.then(|| { n += 1; n - 1 })).collect()
        };
        let (cx, rx) = (place(&cols), place(&rows));
        g.cols = cols.iter().filter(|c| c.1).map(|c| c.0.max(1.0)).collect();
        g.rows = rows.iter().filter(|c| c.1).map(|c| c.0).collect();
        // Stripes count from the start of a category.
        let lines = self.categories(m, order);
        let mut nth: Vec<usize> = (0..nr).map(|r| r.saturating_sub(hr)).collect();
        let mut n = 0;
        for l in lines.iter().flatten() {
            match l {
                Line::Category(..) => n = 0,
                Line::Row(r) if *r >= hr && *r < nr => {
                    nth[*r] = n;
                    n += 1;
                }
                _ => {}
            }
        }
        let mut made: HashMap<(Option<u64>, Option<u64>), Cell> = HashMap::new();
        for r in 0..nr {
            let Some(y) = rx[r] else { continue };
            for c in 0..nc {
                let Some(x) = cx[c] else { continue };
                let k = area(r, c);
                let p = cells.get(&(r, c));
                let by = |key: Option<u32>| key.and_then(|k| styles.get(&k)).and_then(|e| e.id(4));
                let (look, text) = (p.and_then(|p| by(p.cell_style)).or(looks[k].0), p.and_then(|p| by(p.text_style)).or(looks[k].1));
                let mut cell = made.entry((look, text)).or_insert_with(|| self.cell_look(look, text)).clone();
                // Stripes go over the fill of all, not over a cell's own.
                let own = || p.and_then(|p| by(p.cell_style)).and_then(|s| self.prop_at(Some(s), &[1], &[11], 1, 0)).is_some_and(|f| f.1 == 0);
                if band.is_some() && k == 0 && nth[r] % 2 == 1 && !own() {
                    cell.fill = band.clone();
                }
                cell.span = covered.get(&(r, c)).copied();
                if cell.span == Some((0, 0)) {
                    g.cells.insert((y, x), cell);
                    continue;
                }
                if let Some(p) = p {
                    self.cell_text(p, &strings, &rich, &formats, &choices, &mut cell);
                    cell.comments = p.comment.and_then(|k| notes.get(&k)).map_or(Vec::new(), |e| self.comments(e.id(10)));
                }
                if cell.story.paras.first().is_some_and(|p| p.look.align == "auto") {
                    cell.story.paras.iter_mut().for_each(|p| p.look.align = "left");
                }
                let (re, ce) = match cell.span {
                    Some(_) => merges.iter().find(|m| (m.0, m.1) == (r, c)).map_or((r, c), |m| (m.2.min(nr - 1), m.3.min(nc - 1))),
                    None => (r, c),
                };
                // Lines of one's own go over those of the table's style.
                let line = |upright: bool, i: usize, k: usize, usual: Option<(f32, Ink, bool)>| if upright { &own_v } else { &own_h }.get(&(i, k)).copied().unwrap_or(usual);
                cell.borders = [
                    line(false, r, c, set.across(r, c, nr, hr, hc, foot)),
                    line(true, ce + 1, r, set.upright(ce + 1, r, nc, hr, hc, foot)),
                    line(false, re + 1, c, set.across(re + 1, c, nr, hr, hc, foot)),
                    line(true, c, r, set.upright(c, r, nc, hr, hc, foot)),
                ];
                g.cells.insert((y, x), cell);
            }
        }
        if let Some(lines) = lines {
            self.sort(&mut g, m, &lines, &rx);
        }
        Some(g)
    }

    /// Puts the rows in the order of the categories (`at` tells where they
    /// are so far), which get rows of their own.
    fn sort(&self, g: &mut Grid, m: Msg<'a>, lines: &[Line], at: &[Option<u32>]) {
        let old = std::mem::take(&mut g.cells);
        let heights = std::mem::take(&mut g.rows);
        let mut rows: Vec<Vec<Cell>> = Vec::new();
        for ((r, c), cell) in old {
            rows.resize_with(rows.len().max(r as usize + 1), Vec::new);
            let row = &mut rows[r as usize];
            row.resize_with(row.len().max(c as usize), Cell::default);
            row.push(cell);
        }
        for l in lines {
            let y = g.rows.len() as u32;
            match l {
                Line::Row(r) => {
                    let Some(o) = at.get(*r).copied().flatten() else { continue };
                    let Some(h) = heights.get(o as usize) else { continue };
                    g.rows.push(*h);
                    let cells = rows.get_mut(o as usize).map(std::mem::take).unwrap_or_default();
                    g.cells.extend(cells.into_iter().enumerate().map(|(x, c)| ((y, x as u32), c)));
                }
                Line::Category(level, name) => {
                    let k = (*level as u32).min(4);
                    let mut cell = self.cell_look(m.id(60 + k), m.id(65 + k));
                    let first = cell.story.paras.first().cloned().unwrap_or_default();
                    let mut look = first.look;
                    (look.align, look.left) = ("left", 9.0 * *level as f32);
                    cell.story.paras = vec![Par { look, label: None, bits: vec![Bit::Text(first.end.clone(), format!("▼ {name}"))], end: first.end }];
                    let n = g.cols.len() as u32;
                    for x in 1..n {
                        g.cells.insert((y, x), Cell { span: Some((0, 0)), ..Cell::default() });
                    }
                    cell.span = (n > 1).then_some((1, n));
                    g.cells.insert((y, 0), cell);
                    g.rows.push(m.float(16).unwrap_or(20.0).clamp(1.0, 1000.0));
                }
            }
        }
    }

    /// Lines that were set apart from the style: upright ones by column and
    /// row, then those across by row and column.
    #[allow(clippy::type_complexity)]
    fn strokes(&self, id: Option<u64>) -> (HashMap<(usize, usize), Option<(f32, Ink, bool)>>, HashMap<(usize, usize), Option<(f32, Ink, bool)>>) {
        let mut out = (HashMap::new(), HashMap::new());
        let Some(m) = self.o.msg(id) else { return out };
        let mut runs: Vec<(u64, bool, usize, usize, usize, Option<(f32, Ink, bool)>)> = Vec::new();
        for (f, upright, next) in [(4, true, 0), (5, true, 1), (6, false, 0), (7, false, 1)] {
            for l in m.ids(f).into_iter().filter_map(|l| self.o.msg(Some(l))) {
                let i = l.num(1).unwrap_or(0) as usize + next;
                for r in l.list(2) {
                    let (from, n) = (r.num(1).unwrap_or(0) as i32, r.num(2).unwrap_or(0) as usize);
                    let pen = r.msg(3).and_then(|s| self.pen(s)).map(|p| (p.width, p.ink, !p.dash.is_empty()));
                    if from >= 0 && n <= 200_000 {
                        runs.push((r.num(4).unwrap_or(0), upright, i, from as usize, n, pen));
                    }
                }
            }
        }
        // The later ones count.
        runs.sort_by_key(|r| r.0);
        for (_, upright, i, from, n, pen) in runs {
            for k in from..from + n.min(20_000) {
                if upright { &mut out.0 } else { &mut out.1 }.insert((i, k), pen);
            }
        }
        out
    }

    /// Merged cells: first row and column, last row and column.
    fn merges(&self, m: Msg<'a>, store: Msg<'a>) -> Vec<(usize, usize, usize, usize)> {
        let mut out = Vec::new();
        for f in m.at(&[47, 2]).into_iter().flat_map(|s| s.list(3)) {
            // A range without an operation.
            let Some(n) = f.at(&[2, 1]).and_then(|a| a.list(1).next()).filter(|n| n.num(1) == Some(67)).and_then(|n| n.msg(40)) else { continue };
            let range = |k: u32| n.list(k).next().map(|r| { let a = r.num(1).unwrap_or(0) as usize; (a, r.num(2).map_or(a, |v| v as usize)) });
            if let (Some(c), Some(r)) = (range(3), range(4)) {
                out.push((r.0, c.0, r.1, c.1));
            }
        }
        if out.is_empty() {
            for c in self.o.msg(store.id(13)).into_iter().flat_map(|m| m.list(1)) {
                let part = |k: u32| c.msg(k).and_then(|p| p.num(1)).map_or((0, 0), |v| ((v & 0xFFFF) as usize, (v >> 16 & 0xFFFF) as usize));
                let ((r, col), (nr, nc)) = (part(1), part(2));
                if nr > 0 && nc > 0 {
                    out.push((r, col, r + nr - 1, col + nc - 1));
                }
            }
        }
        out
    }

    fn cell_look(&self, style: Option<u64>, text: Option<u64>) -> Cell {
        let get = |f: u32| self.prop(style, &[1], &[11], f, 0);
        let mut c = Cell { pad: [4.0; 4], valign: "t", ..Cell::default() };
        if let Some(Field::Bytes(b)) = get(1) {
            c.fill = self.fill(Msg(b));
        }
        if let Some(Field::Bytes(b)) = get(9) {
            c.pad = [2, 3, 4, 1].map(|k| Msg(b).float(k).unwrap_or(0.0).clamp(0.0, 200.0));
        }
        if let Some(Field::Number(v)) = get(8) {
            c.valign = valign(v);
        }
        let (look, chars, _) = self.para(text);
        c.story.paras.push(Par { look, end: chars, ..Par::default() });
        c
    }

    #[allow(clippy::too_many_arguments)]
    fn cell_text(&self, p: &Packed, strings: &HashMap<u32, Msg<'a>>, rich: &HashMap<u32, Msg<'a>>, formats: &HashMap<u32, Msg<'a>>, choices: &HashMap<u32, Msg<'a>>, cell: &mut Cell) {
        let f = p.formats.iter().flatten().find_map(|k| formats.get(k)).and_then(|e| e.msg(6));
        // A number may be that of an entry in a menu.
        let chosen = f.filter(|f| f.num(1) == Some(266) && p.kind == 2).and_then(|f| {
            let m = self.o.msg(choices.get(&(f.num(39)? as u32))?.id(4))?;
            let v = m.list(2).nth(p.number? as usize)?;
            Some(match v.num(1)? {
                2 => Value::Bool(v.msg(2)?.flag(1)),
                3 => Value::Date(v.msg(3)?.double(1)?),
                4 => Value::Number(v.msg(4)?.double(1)?),
                5 => Value::Text(v.msg(5)?.text(1)?),
                _ => Value::Text(String::new()),
            })
        });
        let value = match p.kind {
            _ if chosen.is_some() => chosen.unwrap_or(Value::Error),
            2 | 10 => Value::Number(p.number.unwrap_or(0.0)),
            3 => Value::Text(p.string.and_then(|s| strings.get(&s)).and_then(|e| e.text(3)).unwrap_or_default()),
            5 => Value::Date(p.date.unwrap_or(0.0)),
            6 => Value::Bool(p.number.unwrap_or(0.0) > 0.0),
            7 => Value::Duration(p.number.unwrap_or(0.0)),
            8 => Value::Error,
            9 => {
                let s = p.rich.and_then(|r| rich.get(&r)).and_then(|e| self.o.msg(e.id(9).or_else(|| e.id(4)))).and_then(|m| m.id(1));
                let align = cell.story.paras.first().map(|p| p.look.align);
                cell.story = self.story_to(s, 2).0;
                if let Some(a) = align.filter(|a| *a != "auto") {
                    cell.story.paras.iter_mut().filter(|p| p.look.align == "left").for_each(|p| p.look.align = a);
                }
                return;
            }
            _ => return,
        };
        let shown = f.and_then(|f| self.shown(&value, f)).unwrap_or_else(|| value.show(""));
        let first = cell.story.paras[0].clone();
        let mut look = first.look;
        if look.align == "auto" {
            look.align = match value {
                Value::Text(_) => "left",
                Value::Bool(_) | Value::Error => "center",
                _ => "right",
            };
        }
        cell.story.paras = shown.split(['\n', '\r', '\u{2028}', '\u{2029}']).map(|t| Par { look: look.clone(), label: None, bits: if t.is_empty() { Vec::new() } else { vec![Bit::Text(first.end.clone(), t.into())] }, end: first.end.clone() }).collect();
    }

    /// A value as a `TSK.FormatStructArchive` shows it.
    fn shown(&self, v: &Value, f: Msg<'a>) -> Option<String> {
        let custom = f.msg(41).and_then(|u| self.formats.get(&(u.num(1).unwrap_or(0), u.num(2).unwrap_or(0)))).copied().or_else(|| f.msg(42));
        if let Some(c) = custom {
            return self.custom(v, c);
        }
        let kind = f.num(1).unwrap_or(0);
        let code = match (v, kind) {
            (Value::Date(v), _) => return Some(date_text(&f.text(14)?, *v, self.low)),
            (Value::Duration(v), _) => {
                let (a, b) = if f.flag(40) { duration_units(*v) } else { (f.num(15).unwrap_or(1), f.num(16).unwrap_or(16)) };
                return Some(duration_text(*v, f.num(7).unwrap_or(0), a, b));
            }
            (Value::Bool(b), 263) => return Some(if *b { "☑" } else { "☐" }.into()),
            (Value::Number(n), 262) => return Some(fraction_text(*n, f.num(11).unwrap_or(0xFFFF_FFFF) as u32 as i32)),
            (Value::Number(n), 267) => return Some("★".repeat(n.clamp(0.0, 5.0) as usize)),
            (Value::Number(n), 269) => return Some(base(*n, f.num(8).unwrap_or(10), f.num(9).unwrap_or(0) as usize)),
            (Value::Number(_), _) => {
                let places = f.num(2).unwrap_or(253);
                super::number_code(&super::NumberFormat {
                    kind: match kind { 257 => super::NumberKind::Currency, 258 => super::NumberKind::Percent, 259 => super::NumberKind::Scientific, 262 => super::NumberKind::Fraction, _ => super::NumberKind::Decimal },
                    places: (places < 100).then_some(places as usize),
                    currency: f.text(3).unwrap_or_default(),
                    negative: f.num(4).unwrap_or(0) as i32,
                    thousands: f.flag(5),
                    accounting: f.flag(6),
                    fraction: f.num(11).unwrap_or(0xFFFF_FFFF) as u32 as i32,
                    plain: kind == 260,
                })
            }
            _ => return None,
        };
        Some(v.show(&code))
    }

    /// The same by a `TSK.CustomFormatArchive`.
    fn custom(&self, v: &Value, c: Msg<'a>) -> Option<String> {
        let mut f = c.msg(3)?;
        let mut rule = false;
        if let Value::Number(n) = v {
            for k in c.list(4) {
                let x = k.double(4).or_else(|| k.float(2).map(f64::from)).unwrap_or(0.0);
                let holds = match k.num(1).unwrap_or(0) { 0 => *n == x, 1 => *n < x, 2 => *n <= x, 3 => *n > x, 4 => *n >= x, 5 => *n != x, _ => false };
                if holds {
                    f = k.msg(3).unwrap_or(f);
                    rule = true;
                    break;
                }
            }
        }
        match v {
            Value::Date(t) => Some(date_text(&f.text(14).or_else(|| f.text(18))?, *t, self.low)),
            Value::Text(t) => Some(f.text(18)?.replace('\u{E421}', t)),
            Value::Number(n) => {
                let code = f.text(18)?;
                if let Some(k) = f.num(11).filter(|_| code.contains('\u{E420}')) {
                    return Some(fraction_text(*n, k as u32 as i32));
                }
                let count = |k: u32| f.num(k).unwrap_or(0);
                let currency = f.text(3).map(|c| super::currency(&c)).unwrap_or_default();
                let blank = (count(28) > 0 && count(29) == 0, count(27) > 0 && count(30) == 0);
                let code = if f.num(5) == Some(0) && !rule { code.replace("0,0", "00").replace("0,0", "00") } else { code };
                // A rule says itself what is below zero.
                let n = if rule { n.abs() } else { *n };
                Some(custom_text(&Custom { code: &code, currency: &currency, scale: f.double(19).filter(|s| *s != 0.0).unwrap_or(1.0), blank }, n))
            }
            _ => None,
        }
    }

    // --- charts ----------------------------------------------------------

    fn chart(&self, m: Msg<'a>, at: &mut [f32; 4]) -> Option<Chart> {
        let mut c = Chart::default();
        let kind = m.num(1).unwrap_or(1);
        (c.kind, c.dir, c.group) = match kind {
            2 | 13 | 21 => ("barChart", "bar", "clustered"),
            3 | 14 => ("lineChart", "", "standard"),
            4 | 15 => ("areaChart", "", "standard"),
            5 | 16 => ("pieChart", "", ""),
            6 | 17 => ("barChart", "col", "stacked"),
            7 | 18 => ("barChart", "bar", "stacked"),
            8 | 19 => ("areaChart", "", "stacked"),
            9 | 22..=24 => ("scatterChart", "", ""),
            25 | 26 => ("doughnutChart", "", ""),
            27 => ("radarChart", "", ""),
            _ => ("barChart", "col", "clustered"),
        };
        let grid = m.msg(7)?;
        let names = |f: u32| -> Vec<String> { grid.list(f).map(|t| String::from_utf8_lossy(t.0).into_owned()).collect() };
        let (rows, cols) = (names(1), names(2));
        let mut table: Vec<Vec<Option<f64>>> = grid.list(3).map(|r| r.list(1).map(|v| v.double(1).or_else(|| v.double(4)).or_else(|| v.double(3)).or_else(|| v.double(2))).collect()).collect();
        let (mut series, mut cats) = (rows, cols);
        if m.num(5) == Some(2) {
            // Each column is a series.
            let n = table.iter().map(|r| r.len()).max().unwrap_or(0);
            table = (0..n).map(|k| table.iter().map(|r| r.get(k).copied().flatten()).collect()).collect();
            std::mem::swap(&mut series, &mut cats);
        }
        if table.is_empty() {
            return None;
        }
        let theme = m.ids(17);
        let own: HashMap<u64, u64> = m.msg(18).into_iter().flat_map(|s| s.list(2)).filter_map(|e| Some((e.num(1)?, e.id(2)?))).collect();
        let ink = |i: usize| {
            let style = own.get(&(i as u64)).copied().or_else(|| theme.get(i % theme.len().max(1)).copied());
            // In the extension of the style.
            let msg = |f: u32| match self.prop(style, &[1], &[10000], f, 0) { Some(Field::Bytes(b)) => Some(Msg(b)), _ => None };
            let kinds: &[u32] = match c.kind { "pieChart" | "doughnutChart" => &[17, 14], "areaChart" => &[11, 14], "lineChart" => &[], "barChart" if c.dir == "bar" => &[12, 14], _ => &[13, 14] };
            if c.kind == "lineChart" {
                if let Some(p) = msg(48).and_then(|s| self.pen(s)) {
                    return Some(p.ink);
                }
            }
            kinds.iter().find_map(|f| msg(*f)).and_then(|f| self.fill(f)).and_then(plain)
        };
        if matches!(c.kind, "pieChart" | "doughnutChart") && table.len() > 1 {
            c.points = (0..table.len()).map(ink).collect();
            let v = table.iter().map(|r| r.first().copied().flatten().map(f64::abs)).collect();
            (c.cats, c.series) = (series, vec![(String::new(), v, None)]);
        } else if c.kind == "scatterChart" && table.len() > 1 {
            // Pairs of x and y.
            c.cats = table[0].iter().map(|v| v.map_or(String::new(), |v| v.to_string())).collect();
            c.series = table.into_iter().enumerate().skip(1).step_by(2).map(|(i, v)| (series.get(i).cloned().unwrap_or_default(), v, ink(i / 2))).collect();
        } else {
            c.cats = cats;
            c.series = table.into_iter().enumerate().map(|(i, v)| (series.get(i).cloned().unwrap_or_default(), v, ink(i))).collect();
        }
        let set = |f: u32| self.prop(m.id(10), &[1], &[10000], f, 0);
        if matches!(set(21), Some(Field::Number(n)) if n != 0) {
            c.title = match set(23) { Some(Field::Bytes(b)) => String::from_utf8_lossy(b).into_owned(), _ => String::new() };
        }
        let first = m.ids(20).first().copied();
        c.size = first.map_or(10.0, |s| self.para(Some(s)).1.size).clamp(4.0, 100.0);
        let body = *at;
        if !c.title.is_empty() {
            // It is above the chart's place.
            let h = c.size * 2.4;
            (at[1], at[3]) = (at[1] - h, at[3] + h);
        }
        if matches!(set(20), Some(Field::Number(n)) if n != 0) {
            c.legend = Some("b");
            if let Some((p, s)) = m.msg(3).and_then(|f| Some((f.pair(1)?, f.pair(2)?))) {
                // Measured from the middle of the chart.
                let (x, y) = (body[0] + body[2] / 2.0 + p.0, body[1] + body[3] / 2.0 + p.1);
                c.legend = Some(if x >= body[0] + body[2] * 0.9 { "r" } else if x + s.0 <= body[0] + body[2] * 0.1 { "l" } else if y < body[1] + body[3] / 2.0 { "t" } else { "b" });
                let (x1, y1) = ((at[0] + at[2]).max(x + s.0), (at[1] + at[3]).max(y + s.1));
                (at[0], at[1]) = (at[0].min(x), at[1].min(y));
                (at[2], at[3]) = (x1 - at[0], y1 - at[1]);
            }
        }
        Some(c)
    }
}

fn plain(f: Fill) -> Option<Ink> {
    match f {
        Fill::Color(k) => Some(k),
        Fill::Gradient(v, ..) => v.first().map(|s| s.1),
        Fill::Image(..) => None,
    }
}

/// A number in another base.
fn base(v: f64, base: u64, places: usize) -> String {
    let b = base.clamp(2, 36);
    let mut n = v.abs().min(1e18).round() as u64;
    let mut s = Vec::new();
    while n > 0 || s.len() < places.clamp(1, 64) {
        s.push(char::from_digit((n % b) as u32, b as u32).unwrap_or('0').to_ascii_uppercase());
        n /= b;
    }
    if v < 0.0 {
        s.push('-');
    }
    s.iter().rev().collect()
}

/// The lines that a table's style gives, for each area: what separates it
/// from the body, its border, and those between its rows and its columns.
struct Lines {
    head: [Option<(f32, Ink, bool)>; 4],
    side: [Option<(f32, Ink, bool)>; 4],
    foot: [Option<(f32, Ink, bool)>; 4],
    body: [Option<(f32, Ink, bool)>; 4],
    /// The body's border at the sides.
    edge: Option<(f32, Ink, bool)>,
}

impl Lines {
    /// The line above row `i` at column `c`.
    fn across(&self, i: usize, c: usize, rows: usize, head: usize, side: usize, foot: usize) -> Option<(f32, Ink, bool)> {
        if i == head && head > 0 && i < rows {
            return self.head[0];
        }
        if i == foot && foot < rows && i > 0 {
            return self.foot[0];
        }
        let area = if i < head { &self.head } else if i > foot { &self.foot } else if c < side { &self.side } else { &self.body };
        area[if i == 0 || i == rows { 1 } else { 2 }]
    }

    /// The line before column `i` at row `r`.
    fn upright(&self, i: usize, r: usize, cols: usize, head: usize, side: usize, foot: usize) -> Option<(f32, Ink, bool)> {
        let edge = i == 0 || i == cols;
        let area = if r < head { &self.head } else if r >= foot { &self.foot } else if i == side && side > 0 && !edge { return self.side[0] } else if i < side || i == 0 && side > 0 { &self.side } else { &self.body };
        if edge && std::ptr::eq(area, &self.body) {
            return self.edge;
        }
        area[if edge { 1 } else { 3 }]
    }
}

/// A cell as it is packed in a row.
#[derive(Default, Debug, Clone)]
struct Packed {
    kind: u8,
    number: Option<f64>,
    date: Option<f64>,
    string: Option<u32>,
    rich: Option<u32>,
    cell_style: Option<u32>,
    text_style: Option<u32>,
    comment: Option<u32>,
    /// For numbers, currency, dates, durations, text and checkboxes.
    formats: [Option<u32>; 6],
}

impl Packed {
    fn read(d: &[u8]) -> Option<Packed> {
        let u32_at = |p: usize| d.get(p..p + 4).map(|b| u32::from_le_bytes(b.try_into().unwrap()));
        let f64_at = |p: usize| d.get(p..p + 8).map(|b| f64::from_le_bytes(b.try_into().unwrap())).filter(|v| v.is_finite());
        let version = *d.first()?;
        if version < 5 {
            return Packed::read_old(d, version);
        }
        let mut c = Packed { kind: *d.get(1)?, ..Packed::default() };
        let flags = u32_at(8)?;
        let mut p = 12;
        if flags & 1 != 0 {
            c.number = decimal(d.get(p..p + 16)?);
            p += 16;
        }
        if flags & 2 != 0 {
            c.number = f64_at(p).or(c.number);
            p += 8;
        }
        if flags & 4 != 0 {
            c.date = f64_at(p);
            p += 8;
        }
        for bit in 3..20 {
            if flags >> bit & 1 == 0 {
                continue;
            }
            let v = u32_at(p);
            p += 4;
            match bit {
                3 => c.string = v,
                4 => c.rich = v,
                5 => c.cell_style = v,
                6 => c.text_style = v,
                13..=18 => c.formats[bit - 13] = v,
                19 => c.comment = v,
                _ => {}
            }
        }
        // The formats of other kinds may be there, too.
        let own = match c.kind { 2 => [0, 1], 10 => [1, 0], 5 => [2, 2], 7 => [3, 3], 6 => [5, 5], _ => [4, 4] };
        let keep = own.map(|k| c.formats[k]);
        c.formats = [keep[0].or(keep[1]), None, None, None, None, None];
        Some(c)
    }

    /// As Numbers 3 (2013) to 2018 packed them.
    fn read_old(d: &[u8], version: u8) -> Option<Packed> {
        let u32_at = |p: usize| d.get(p..p + 4).map(|b| u32::from_le_bytes(b.try_into().unwrap()));
        let f64_at = |p: usize| d.get(p..p + 8).map(|b| f64::from_le_bytes(b.try_into().unwrap())).filter(|v| v.is_finite());
        let mut c = Packed { kind: *d.get(if version > 3 { 1 } else { 2 })?, ..Packed::default() };
        let flags = u32_at(4)?;
        let mut p = if version > 1 { 12 } else { 8 };
        // Styles and formats first, then what is in the cell.
        let first: &[u32] = if version > 1 { &[0x2, 0x80, 0x400, 0x800, 0x4, 0x8, 0x100] } else { &[0x2, 0x80, 0x4, 0x8, 0x100] };
        for bit in first {
            if flags & bit != 0 {
                match bit {
                    0x2 => c.cell_style = u32_at(p),
                    0x80 => c.text_style = u32_at(p),
                    0x4 => c.formats[0] = u32_at(p),
                    _ => {}
                }
                p += 4;
            }
        }
        if flags & 0x200 != 0 {
            c.rich = u32_at(p);
            p += 4;
        }
        for bit in if version > 1 { &[0x1000u32, 0x2000][..] } else { &[0x1000][..] } {
            if flags & bit != 0 {
                c.comment = if *bit == 0x1000 { u32_at(p) } else { c.comment };
                p += 4;
            }
        }
        if flags & 0x10 != 0 {
            c.string = u32_at(p);
            p += 4;
        }
        if flags & 0x20 != 0 {
            c.number = f64_at(p);
            p += 8;
        }
        if flags & 0x40 != 0 {
            c.date = f64_at(p);
        }
        Some(c)
    }
}

/// A decimal number of 128 bits.
fn decimal(d: &[u8]) -> Option<f64> {
    let exp = ((d[15] as i32 & 0x7F) << 7 | d[14] as i32 >> 1) - 0x1820;
    let mut m = (d[14] & 1) as u128;
    for b in d[..14].iter().rev() {
        m = m << 8 | *b as u128;
    }
    // As text, which rounds only once.
    let v: f64 = format!("{m}e{exp}").parse().ok()?;
    Some(if d[15] & 0x80 != 0 { -v } else { v }).filter(|v| v.is_finite())
}

// --- the three kinds -------------------------------------------------------------

/// What kind of document the objects make: "KEY", "NUMBERS" or "PAGES".
pub fn kind(o: &Objects) -> Option<&'static str> {
    if !o.of(10000).is_empty() {
        return Some("PAGES");
    }
    let m = o.of(1).into_iter().find_map(|id| o.msg(Some(id)))?;
    Some(if m.ids(1).is_empty() && m.id(2).is_some() { "KEY" } else { "NUMBERS" })
}

pub fn keynote(o: &Objects, files: &Files) -> Option<Slides> {
    let d = Doc::new(o, files);
    let show = o.of(1).into_iter().find_map(|id| o.msg(o.msg(Some(id))?.id(2)))?;
    let size = show.pair(4).unwrap_or((1024.0, 768.0));
    let mut out = Slides::new((size.0.clamp(10.0, 10_000.0), size.1.clamp(10.0, 10_000.0)));
    let tree = show.msg(3)?;
    let mut nodes = tree.ids(2);
    if nodes.is_empty() {
        // A tree of them.
        fn walk(o: &Objects, id: u64, out: &mut Vec<u64>, depth: u32) {
            let Some(m) = o.msg(Some(id)).filter(|_| depth < 40) else { return };
            if m.id(2).is_some() {
                out.push(id);
            }
            m.ids(1).into_iter().for_each(|k| walk(o, k, out, depth + 1));
        }
        nodes = Vec::new();
        walk(o, tree.id(1)?, &mut nodes, 0);
    }
    for n in nodes.into_iter().take(5000) {
        let Some(node) = o.msg(Some(n)) else { continue };
        let Some(s) = o.msg(node.id(2)) else { continue };
        let master = o.msg(s.id(17));
        let fill = match d.prop(s.id(1), &[1], &[11], 1, 0) { Some(Field::Bytes(b)) => d.fill(Msg(b)), _ => None };
        let mut items = Vec::new();
        if let Some(m) = master {
            let skip = [5, 6, 20, 30].map(|f| m.id(f));
            for k in drawn(m) {
                if !skip.contains(&Some(k)) {
                    items.extend(d.item(k, 0));
                }
            }
        }
        let (title, body, number) = (s.id(5), s.id(6), s.id(20));
        let mut order = drawn(s);
        for k in [title, body].into_iter().flatten() {
            if !order.contains(&k) {
                order.insert(0, k);
            }
        }
        for k in order {
            if Some(k) == s.id(30) || Some(k) == number {
                continue;
            }
            if let Some(mut i) = d.item(k, 0) {
                // Empty placeholders only ask for text.
                if o.get(k).is_some_and(|k| matches!(k.0, 7 | 12)) {
                    if matches!(&i.kind, Kind::Shape(_, _, None)) && i.fill.is_none() && i.pen.is_none() {
                        continue;
                    }
                    if i.at[2] <= 0.0 {
                        // In the first versions its place is in the slide.
                        let f = if Some(k) == title { 11 } else { 14 };
                        if let Some(g) = s.msg(f).or_else(|| master.and_then(|m| m.msg(f))) {
                            let (p, z) = (g.pair(1).unwrap_or_default(), g.pair(2).unwrap_or_default());
                            i.at = [p.0, p.1, z.0, z.1];
                        }
                    }
                    if let Kind::Shape(_, _, Some(t)) = &mut i.kind {
                        t.shrink = true;
                    }
                }
                items.push(i);
            }
        }
        if let Some(i) = number.filter(|_| node.flag(18) || show.flag(6)).and_then(|n| d.item(n, 0)) {
            items.push(i);
        }
        out.slide(fill.as_ref(), &items, !node.flag(4));
    }
    (out.deck.len() > 0).then_some(out)
}

/// The drawings of a slide, from the back.
fn drawn(s: Msg) -> Vec<u64> {
    let z = s.ids(42);
    if z.is_empty() { s.ids(7) } else { z }
}

pub fn numbers(o: &Objects, files: &Files) -> Option<Vec<Canvas>> {
    let d = Doc::new(o, files);
    let doc = o.of(1).into_iter().find_map(|id| o.msg(Some(id)))?;
    let paper = doc.pair(12).filter(|s| s.0 > 50.0 && s.1 > 50.0).unwrap_or_else(|| super::paper(&doc.text(11).unwrap_or_default()));
    let mut out = Vec::new();
    for s in doc.ids(1).into_iter().filter_map(|s| o.get(s)).map(|(k, m)| if k == 3 { m.msg(1).unwrap_or(m) } else { m }) {
        if s.flag(25) {
            continue;
        }
        let items: Vec<Item> = s.ids(2).into_iter().filter_map(|i| d.item(i, 0)).collect();
        let upright = s.num(3) != Some(0);
        let (a, b) = (paper.0.min(paper.1), paper.0.max(paper.1));
        let m = s.msg(10);
        let side = |f: u32, v: f32| m.and_then(|m| m.float(f)).unwrap_or(v).clamp(0.0, 1000.0);
        let mut c = Canvas {
            items,
            paper: if upright { (a, b) } else { (b, a) },
            margin: [side(1, 54.0), side(4, 36.0), side(3, 54.0), side(2, 36.0)],
            scale: s.float(7).unwrap_or(1.0).clamp(0.05, 4.0),
            header: Story::default(),
            footer: Story::default(),
            insets: (s.float(13).unwrap_or(20.0), s.float(14).unwrap_or(20.0)),
        };
        let wide = c.paper.0 - c.margin[1] - c.margin[3];
        c.header = d.heads(&s.ids(18), wide);
        c.footer = d.heads(&s.ids(19), wide);
        if s.flag(6) {
            // Made to fit the width of a page.
            let end = c.items.iter().map(|i| i.at[0] + match &i.kind { Kind::Table(g) => g.cols.iter().sum(), _ => i.at[2] }).fold(1.0, f32::max);
            c.scale = (wide / end).clamp(0.05, 1.0);
        }
        out.push(c);
    }
    Some(out)
}

impl<'a> Doc<'a> {
    /// A header or a footer of three parts as one text with tabs.
    fn heads(&self, ids: &[u64], width: f32) -> Story {
        let parts: Vec<Story> = ids.iter().map(|id| self.story(Some(*id))).collect();
        let n = parts.iter().filter(|p| !p.is_empty()).count();
        if n == 0 {
            return Story::default();
        }
        // One alone keeps its own alignment, which its place gives.
        let place = ["left", "center", "right"];
        if n == 1 {
            let (k, mut s) = parts.into_iter().enumerate().find(|p| !p.1.is_empty()).unwrap();
            if ids.len() == 3 {
                s.paras.iter_mut().filter(|p| p.look.align == "left").for_each(|p| p.look.align = place[k]);
            }
            return s;
        }
        let lines = parts.iter().map(|p| p.paras.len()).max().unwrap_or(0);
        let mut out = Story::default();
        for l in 0..lines {
            let first = parts.iter().find_map(|p| p.paras.get(l)).cloned().unwrap_or_default();
            let mut p = Par { look: Para { align: "left", ..first.look }, label: None, bits: Vec::new(), end: first.end.clone() };
            p.look.tabs = vec![TabStop { at: width / 2.0, align: "center", leader: "" }, TabStop { at: width - 0.5, align: "right", leader: "" }];
            for (k, s) in parts.iter().enumerate() {
                if k > 0 {
                    p.bits.push(Bit::Text(first.end.clone(), "\t".into()));
                }
                p.bits.extend(s.paras.get(l).into_iter().flat_map(|p| p.bits.iter().cloned()));
            }
            out.paras.push(p);
        }
        out
    }
}

pub fn pages(o: &Objects, files: &Files) -> Option<(Pages, Section)> {
    let d = Doc::new(o, files);
    let doc = o.of(10000).into_iter().find_map(|id| o.msg(Some(id)))?;
    let mut out = Pages::new();
    let n = |f: u32, v: f32| doc.float(f).unwrap_or(v).clamp(0.0, 10_000.0);
    let mut base = Section { width: n(30, 612.0).max(36.0), height: n(31, 792.0).max(36.0), margin: [n(34, 72.0), n(33, 72.0), n(35, 72.0), n(32, 72.0)], header: n(36, 36.0), footer: n(37, 36.0), ..Section::default() };
    if doc.num(42) == Some(1) && base.width < base.height {
        std::mem::swap(&mut base.width, &mut base.height);
    }
    let wide = base.width - base.margin[1] - base.margin[3];
    let mut floats: BTreeMap<usize, Vec<(u64, bool)>> = BTreeMap::new();
    for g in o.msg(doc.id(3)).into_iter().flat_map(|f| f.list(1)) {
        let page = g.num(1).unwrap_or(0) as usize + 1;
        for (f, behind) in [(2, true), (4, false), (3, false)] {
            floats.entry(page.min(5000)).or_default().extend(g.list(f).filter_map(|e| e.id(1)).map(|i| (i, behind)));
        }
    }
    let last_page = floats.iter().filter(|f| !f.1.is_empty()).map(|f| *f.0).max().unwrap_or(0);
    let (story, starts) = d.story_to(doc.id(4), 0);
    let mut known: HashMap<u64, Option<u32>> = HashMap::new();
    let mut section = |out: &mut Pages, id: Option<u64>| {
        let mut s = base.clone();
        let Some(m) = o.msg(id) else { return s };
        let mut heads = [[None; 3]; 2];
        for (k, f) in [23, 24, 25].into_iter().enumerate() {
            let Some(page) = o.msg(m.id(f)) else { continue };
            for (w, g) in [1, 2].into_iter().enumerate() {
                let ids = page.ids(g);
                let key = ids.first().copied().unwrap_or(0);
                heads[w][k] = *known.entry(key).or_insert_with(|| {
                    let t = d.heads(&ids, wide);
                    (!t.is_empty()).then(|| out.header(&t, w == 1))
                });
            }
        }
        [s.headers, s.footers] = heads;
        s.title = m.flag(18);
        if m.flag(28) {
            (s.headers[0], s.footers[0]) = (None, None);
        }
        out.word.even_odd |= m.flag(19);
        s.number_format = ["decimal", "lowerRoman", "upperRoman", "lowerLetter", "upperLetter"][m.num(21).unwrap_or(0).min(4) as usize];
        s.first_number = m.num(22).filter(|n| *n > 1).map(|n| n as i32);
        s
    };
    let mut z = 0;
    let mut put = |out: &mut Pages, page: usize| {
        for (id, behind) in floats.remove(&page).unwrap_or_default() {
            if let Some(i) = d.item(id, 0) {
                z += 1;
                out.float(&i, &Where { z, behind, ..d.wrap(id, true) });
            }
        }
    };
    let first = starts.first().map(|s| s.1).or_else(|| doc.id(5));
    let mut sec = section(&mut out, first);
    let body = o.msg(doc.id(7)).is_none_or(|s| s.num(1) != Some(0));
    if story.is_empty() && (last_page > 0 || !body) {
        for p in 1..=last_page.max(1) {
            put(&mut out, p);
            if p < last_page {
                out.word.break_to("page");
            }
            out.word.para(&Para::default(), &Chars { size: 1.0, ..Chars::default() });
        }
        return Some((out, sec));
    }
    let mut page = 1;
    put(&mut out, 1);
    for (k, p) in story.paras.iter().enumerate() {
        if let Some(s) = starts.iter().find(|s| s.0 == k && k > 0) {
            out.word.section(&sec);
            sec = section(&mut out, Some(s.1));
            page += 1;
        }
        let mut p = p.clone();
        // A section's end is told by the section itself.
        if starts.iter().any(|s| s.0 == k + 1) && matches!(p.bits.last(), Some(Bit::Break(_))) {
            p.bits.pop();
        }
        page += p.look.page_break_before as usize + p.bits.iter().filter(|b| matches!(b, Bit::Break("page"))).count();
        out.story(&Story { paras: vec![p] });
        put(&mut out, page);
    }
    for p in 2..=last_page {
        put(&mut out, p);
    }
    Some((out, sec))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packed_cells() {
        // 12.5 as a decimal, with a style and a format.
        let mut d = vec![5, 2, 0, 0, 0, 0, 0, 0];
        d.extend((1u32 | 1 << 5 | 1 << 13).to_le_bytes());
        let mut n = [0u8; 16];
        (n[0], n[14], n[15]) = (125, ((0x1820 - 1) << 1) as u8, ((0x1820 - 1) >> 7) as u8);
        d.extend(n);
        d.extend([7, 0, 0, 0, 9, 0, 0, 0]);
        let c = Packed::read(&d).unwrap();
        assert_eq!((c.kind, c.number, c.cell_style, c.formats[0]), (2, Some(12.5), Some(7), Some(9)));
        assert!(Packed::read(&d[..20]).is_none() && Packed::read(&[]).is_none());
        assert_eq!((base(255.0, 16, 4), base(-5.0, 2, 0)), ("00FF".into(), "-101".into()));
    }
}
