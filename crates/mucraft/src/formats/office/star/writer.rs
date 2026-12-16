//! Texts of StarWriter: records with a letter and a length of three bytes,
//! nested as paragraphs, sections and tables are.

use super::super::package::Package;
use super::super::word::{Cell, Chars, LineHeight, Para, Row, Section, TabStop, Table, Word};
use super::pool::{bytes_at, text, u16_at, u32_at, Pool};

const TWIPS: f32 = 1.0 / 20.0;

/// The records in some bytes: their letter and what is in them.
struct Records<'a>(&'a [u8]);

impl<'a> Iterator for Records<'a> {
    type Item = (u8, &'a [u8]);

    fn next(&mut self) -> Option<Self::Item> {
        let n = (u32_at(self.0, 0) >> 8) as usize;
        let body = self.0.get(4..n)?;
        let k = self.0[0];
        self.0 = &self.0[n..];
        Some((k, body))
    }
}

/// The records at the end of some bytes that start with other things.
fn inner(d: &[u8], from: usize) -> Records<'_> {
    let fits = |d: &[u8]| {
        let mut r = Records(d);
        let mut n = 0;
        while let Some((k, _)) = r.next() {
            if !(k.is_ascii_graphic()) {
                return false;
            }
            n += 1;
        }
        n > 0 && r.0.is_empty()
    };
    let at = (from..d.len().min(from + 400)).find(|p| fits(&d[*p..])).unwrap_or(d.len());
    Records(&d[at.min(d.len())..])
}

/// An attribute in a record: its number, its stretch of the text, and its
/// data.
fn attr(b: &[u8]) -> (u16, Option<(usize, usize)>, &[u8]) {
    let fixed = (b.first().copied().unwrap_or(0) & 15) as usize;
    let begin = (fixed >= 6).then(|| u16_at(b, 5) as usize);
    let end = if fixed >= 8 { u16_at(b, 7) as usize } else { begin.map_or(0, |b| b + 1) };
    (u16_at(b, 1), begin.map(|b| (b, end)), b.get(1 + fixed..).unwrap_or(&[]))
}

/// The kinds of attributes that the numbers in a text stand for.
fn kind(which: u16) -> u16 {
    const CHARS: [u16; 17] = [10019, 0, 10017, 10012, 10013, 10021, 10007, 10015, 10018, 10020, 10008, 10016, 10010, 10014, 10009, 10011, 0];
    match which {
        0x1000..=0x1010 => CHARS[which as usize - 0x1000],
        0x1014 => 10001,
        0x4000 => 10028,
        0x4001 => 10027,
        0x4002 => 10035,
        0x4005 => 10002,
        0x5003 => 10048,
        0x5004 => 10049,
        0x5006 => 10050,
        0x5011 => 10001,
        w => w,
    }
}

fn color(b: &[u8], at: usize) -> Option<[u8; 3]> {
    const NAMED: [[u8; 3]; 16] = [
        [0, 0, 0], [0, 0, 128], [0, 128, 0], [0, 128, 128], [128, 0, 0], [128, 0, 128], [128, 128, 0], [128, 128, 128], //
        [192, 192, 192], [0, 0, 255], [0, 255, 0], [0, 255, 255], [255, 0, 0], [255, 0, 255], [255, 255, 0], [255, 255, 255],
    ];
    let n = u16_at(b, at);
    if n & 0x8000 != 0 {
        return (b.len() >= at + 8).then(|| [1, 2, 3].map(|i| (u16_at(b, at + 2 * i) >> 8) as u8));
    }
    NAMED.get(n as usize).copied()
}

/// A level of a list.
#[derive(Clone)]
struct Level {
    before: String,
    after: String,
    kind: u8,
    bullet: u8,
    start: u16,
    left: f32,
    first: f32,
}

struct Reader<'a> {
    pool: Pool<'a>,
    set: u16,
    names: Vec<String>,
    levels: Vec<Option<Level>>,
    counts: [u32; 10],
    depth: u32,
}

impl Reader<'_> {
    fn apply(&self, k: u16, b: &[u8], c: &mut Chars, p: &mut Para) {
        let byte = |i: usize| b.get(i).copied().unwrap_or(0);
        let tw = |i: usize| u16_at(b, i) as f32 * TWIPS;
        match k {
            10007 => {
                if let Some((n, _)) = bytes_at(b, 3) {
                    c.font = text(n, self.set).split(';').next().unwrap_or("").into();
                }
            }
            10015 if u16_at(b, 0) > 0 => c.size = tw(0),
            10009 => c.bold = byte(0) >= 7,
            10008 => c.italic = byte(0) != 0,
            10014 => c.underline = ["", "single", "double", "dotted"].get(byte(0) as usize).copied().unwrap_or("single"),
            10013 => (c.strike, c.double_strike) = (byte(0) == 1, byte(0) == 2),
            10017 => c.color = color(b, 0).filter(|c| *c != [0; 3]),
            10018 => c.spacing = u16_at(b, 0) as i16 as f32 * TWIPS,
            10019 => (c.caps, c.small_caps) = (byte(0) == 1, byte(0) == 4),
            10021 => c.vert = (u16_at(b, 1) as i16).signum() as i8,
            10027 => p.align = ["left", "right", "both", "center"].get(byte(0) as usize).copied().unwrap_or("left"),
            10028 => {
                let (times, height) = (byte(0), tw(3));
                p.line = match (byte(5), byte(6)) {
                    (2, _) if height > 0.0 => LineHeight::Exactly(height),
                    (1, _) if height > 0.0 => LineHeight::AtLeast(height),
                    (_, 1) if times > 0 => LineHeight::Times(times as f32 / 100.0),
                    _ => LineHeight::Times(1.0),
                };
            }
            10048 if b.len() >= 12 => {
                (p.left, p.right, p.first) = (tw(0), tw(4), u16_at(b, 8) as i16 as f32 * TWIPS);
            }
            10049 if b.len() >= 8 => (p.before, p.after) = (tw(0), tw(4)),
            10002 => {
                p.tabs = b.get(1..).unwrap_or(&[]).chunks_exact(7).take(byte(0) as usize).filter(|t| t[4] < 4).map(|t| TabStop { at: u32_at(t, 0) as i32 as f32 * TWIPS, align: ["left", "right", "decimal", "center"][t[4] as usize], leader: if t[6] == b'.' { "dot" } else { "" } }).collect();
            }
            10050 => p.page_break_before = matches!(byte(0), 4 | 6),
            // Another sheet from here on.
            0x5005 => p.page_break_before = true,
            _ => {}
        }
    }

    /// The number of a paragraph, and its level where the list says it.
    fn number(&self, level: usize) -> (String, Option<Level>) {
        let n = self.counts[level];
        let Some(l) = self.levels[level].clone() else { return (n.to_string(), None) };
        let letters = |base: u8| {
            let (n, i) = (n.max(1) - 1, (n.max(1) - 1) % 26);
            String::from((base + i as u8) as char).repeat((n / 26 + 1).min(20) as usize)
        };
        let shown = match l.kind {
            0 => letters(b'A'),
            1 => letters(b'a'),
            2 => roman(n),
            3 => roman(n).to_lowercase(),
            4 => n.to_string(),
            6 if l.bullet.is_ascii_graphic() => return ((l.bullet as char).into(), Some(l)),
            6 => return ("•".into(), Some(l)),
            _ => return (String::new(), Some(l)),
        };
        (format!("{}{shown}{}", l.before, l.after), Some(l))
    }

    /// The levels of a list that starts here.
    fn rules(&mut self, b: &[u8]) {
        let mut at = Vec::new();
        for (k, n) in inner(b, 2) {
            if k != b'n' {
                continue;
            }
            let one = || -> Option<Level> {
                let (before, q) = bytes_at(n, 0)?;
                let (after, q) = bytes_at(n, q)?;
                let (_, q) = bytes_at(n, q)?;
                // Its look, then the numbers.
                let q = q + 4;
                let twips = |i: usize| u32_at(n, n.len().saturating_sub(i)) as i32 as f32 * TWIPS;
                Some(Level { before: text(before, self.set), after: text(after, self.set), kind: *n.get(q)?, bullet: *n.get(q + 1)?, start: u16_at(n, q + 3), left: twips(12), first: twips(8) })
            };
            at.push(one());
        }
        let count = b.get(1).copied().unwrap_or(0) as usize;
        for (i, l) in at.into_iter().enumerate().take(10) {
            // The numbers of the levels are before them.
            let level = b.get(2 + i).copied().filter(|_| count > 0).unwrap_or(i as u8) as usize;
            if let (Some(place), Some(l)) = (self.levels.get_mut(level), l) {
                self.counts[level] = (l.start as u32).saturating_sub(1);
                *place = Some(l);
            }
        }
    }

    fn paragraph(&mut self, b: &[u8], w: &mut Word) {
        let fixed = (b.first().copied().unwrap_or(0) & 15) as usize;
        let style = self.names.get(u16_at(b, 1) as usize).cloned().unwrap_or_else(|| "Standard".into());
        let Some((t, after)) = bytes_at(b, 1 + fixed) else { return };
        let mut c = Chars { font: "Times New Roman".into(), size: 12.0, ..Chars::default() };
        let mut p = Para { align: "left", style: style.clone(), ..Para::default() };
        for k in [10007, 10015] {
            if let Some(d) = self.pool.usual.get(&k) {
                self.apply(k, d, &mut c, &mut p);
            }
        }
        for (k, d) in self.pool.whole(&style, 2) {
            self.apply(k, d, &mut c, &mut p);
        }
        // What is said of the paragraph, then of parts of its text.
        let mut runs: Vec<(usize, usize, u16, &[u8])> = Vec::new();
        for (k, r) in Records(b.get(after..).unwrap_or(&[])) {
            match k {
                b'S' => {
                    for (_, a) in Records(r).filter(|r| r.0 == b'A') {
                        let (which, _, d) = attr(a);
                        if which == 0x5006 && matches!(d.first(), Some(1 | 3)) {
                            w.break_to("column");
                        }
                        self.apply(kind(which), d, &mut c, &mut p);
                    }
                }
                b'A' => {
                    if let (which, Some((from, to)), d) = attr(r) {
                        runs.push((from, to, kind(which), d));
                    }
                }
                b'R' => self.rules(r),
                _ => {}
            }
        }
        let level = if fixed == 3 && b[0] & 0x10 != 0 { b.get(3).copied().unwrap_or(200) as usize } else { 200 };
        let from = |l: &Option<Level>| l.as_ref().map_or(0, |l| (l.start as u32).saturating_sub(1));
        if level < 10 {
            self.counts[level] += 1;
            for l in level + 1..10 {
                self.counts[l] = from(&self.levels[l]);
            }
            let (n, l) = self.number(level);
            if let Some(l) = l {
                (p.left, p.first) = (l.left.max(-l.first), l.first);
            }
            // A number that is wider than its place stands before the text.
            if n.len() as f32 * c.size * 0.45 < -p.first {
                p.tabs.insert(0, TabStop { at: p.left, align: "left", leader: "" });
                w.text(&c, &format!("{n}\t"));
            } else {
                w.text(&c, &n);
            }
        } else {
            // A paragraph without a number ends the list.
            self.counts = std::array::from_fn(|i| from(&self.levels[i]));
        }
        let mut cuts: Vec<usize> = runs.iter().flat_map(|r| [r.0, r.1]).chain([0, t.len()]).filter(|c| *c <= t.len()).collect();
        cuts.sort_unstable();
        cuts.dedup();
        for s in cuts.windows(2) {
            let mut own = c.clone();
            for r in runs.iter().filter(|r| r.0 <= s[0] && r.1 >= s[1]) {
                self.apply(r.2, r.3, &mut own, &mut Para::default());
            }
            let shown = text(&t[s[0]..s[1]], self.set);
            for (i, line) in shown.split('\n').enumerate() {
                if i > 0 {
                    w.break_to("textWrapping");
                }
                w.text(&own, &line.chars().filter(|c| *c == '\t' || *c >= ' ').collect::<String>());
            }
        }
        w.para(&p, &c);
    }

    /// Paragraphs, sections and tables.
    fn nodes(&mut self, r: Records, w: &mut Word, width: f32) {
        if self.depth > 30 {
            return;
        }
        self.depth += 1;
        for (k, b) in r {
            match k {
                b'T' => self.paragraph(b, w),
                b'N' => self.nodes(inner(b, 5), w, width),
                b'I' => {
                    // Its name and its condition come first.
                    let at = bytes_at(b, 0).and_then(|n| bytes_at(b, n.1)).map_or(2, |n| n.1);
                    self.nodes(inner(b, at), w, width);
                }
                b'E' => self.table(b, w, width),
                // What is in a frame or a header is an attribute of it.
                b'r' | b'l' => {
                    for (_, set) in inner(b, 1).filter(|r| r.0 == b'S') {
                        for (_, a) in Records(set) {
                            if let (0x5007, _, d) = attr(a) {
                                self.nodes(Records(d), w, width);
                            }
                        }
                    }
                }
                _ => {}
            }
        }
        self.depth -= 1;
    }

    fn table(&mut self, b: &[u8], w: &mut Word, width: f32) {
        let mut t = Table { pad: [2.0, 2.75, 2.0, 2.75], ..Table::default() };
        for (_, line) in inner(b, 1).filter(|r| r.0 == b'L') {
            let boxes: Vec<&[u8]> = inner(line, 1).filter(|r| r.0 == b't').map(|r| r.1).collect();
            let each = width / boxes.len().max(1) as f32;
            let cells = boxes.into_iter().take(60).map(|b| {
                w.open();
                self.nodes(inner(b, 1), w, each);
                Cell { width: each, content: w.close(), ..Cell::default() }
            });
            let cells: Vec<Cell> = cells.collect();
            if cells.len() > t.grid.len() {
                t.grid = vec![each; cells.len()];
            }
            t.rows.push(Row { cells, ..Row::default() });
        }
        if !t.rows.is_empty() {
            w.table(&t);
        }
    }
}

fn roman(mut n: u32) -> String {
    const R: [(u32, &str); 13] = [(1000, "M"), (900, "CM"), (500, "D"), (400, "CD"), (100, "C"), (90, "XC"), (50, "L"), (40, "XL"), (10, "X"), (9, "IX"), (5, "V"), (4, "IV"), (1, "I")];
    let mut s = String::new();
    n = n.min(5000);
    for (v, t) in R {
        while n >= v {
            s.push_str(t);
            n -= v;
        }
    }
    s
}

/// The records after the header of a stream, and its encoding.
fn open(d: &[u8]) -> Option<(Records<'_>, u16)> {
    if !d.starts_with(b"SW") || d.get(3..6)? != b"HDR" {
        return None;
    }
    Some((Records(d.get(8 + *d.get(7)? as usize..)?), d.get(0x2C).copied()? as u16))
}

/// The names that numbers in the records stand for.
fn names(b: &[u8], set: u16) -> Vec<String> {
    let mut q = 3;
    let mut v = Vec::new();
    for _ in 0..u16_at(b, 1) {
        let Some((n, next)) = bytes_at(b, q + 2) else { break };
        v.push(text(n, set));
        q = next;
    }
    v
}

pub fn read(d: &[u8], styles: &[u8], pages: &[u8]) -> Option<Package> {
    let (body, set) = open(d)?;
    let pool = Pool::read(styles);
    let mut r = Reader { pool, set, names: Vec::new(), levels: vec![None; 10], counts: [0; 10], depth: 0 };
    let mut s = Section { width: 612.0, height: 792.0, margin: [72.0; 4], header: 36.0, footer: 36.0, ..Section::default() };
    // The first kind of sheet, and of that what holds for right pages.
    let sheet = open(pages).and_then(|(mut l, _)| l.find(|r| r.0 == b'P')).map_or(&[][..], |r| r.1);
    let mut w = Word::new();
    let mut extra: Vec<(bool, &[u8])> = Vec::new();
    let first = inner(sheet, 1).find(|r| matches!(r.0, b'p' | b'S'));
    let set_of = first.and_then(|(k, b)| if k == b'p' { inner(b, 1).find(|r| r.0 == b'S').map(|r| r.1) } else { Some(b) });
    if let Some(set) = set_of {
        for (_, a) in Records(set).filter(|r| r.0 == b'A') {
            let (which, _, d) = attr(a);
            let tw = |i: usize| u16_at(d, i) as f32 * TWIPS;
            match which {
                0x5001 if d.len() >= 9 => {
                    let (x, y) = (u32_at(d, 1) as f32 * TWIPS, u32_at(d, 5) as f32 * TWIPS);
                    if (36.0..4000.0).contains(&x) && (36.0..4000.0).contains(&y) {
                        (s.width, s.height) = (x, y);
                    }
                }
                0x5003 => (s.margin[3], s.margin[1]) = (tw(0), tw(4)),
                0x5004 => (s.margin[0], s.margin[2]) = (tw(0), tw(4)),
                0x5008 | 0x5009 => extra.push((which == 0x5009, d)),
                0x5015 => {
                    let n = u16_at(d, 16) as usize;
                    let col = |i: usize, k: usize| tw(18 + 10 * i + 2 * k);
                    if (2..=20).contains(&n) && d.len() >= 18 + 10 * n {
                        // Wide as they wish, and the space is at their sides.
                        let all: f32 = (0..n).map(|i| col(i, 0)).sum();
                        let room = s.width - s.margin[1] - s.margin[3];
                        let k = if all > 0.0 { room / all } else { 1.0 };
                        s.columns = (0..n).map(|i| (col(i, 0) * k - col(i, 1) - col(i, 3), if i + 1 < n { col(i, 3) + col(i + 1, 1) } else { 0.0 })).collect();
                    }
                }
                _ => {}
            }
        }
    }
    let width = (s.width - s.margin[1] - s.margin[3]).max(36.0);
    for (k, b) in body {
        match k {
            b'!' => r.names = names(b, set),
            b'N' => {
                for (footer, d) in std::mem::take(&mut extra) {
                    w.open();
                    r.nodes(inner(d, 1), &mut w, width);
                    let t = w.close();
                    if t.is_empty() {
                        continue;
                    }
                    // It stands at the margin, and the text after it.
                    let mut high = 0.0;
                    for (_, a) in inner(d, 1).flat_map(|r| inner(r.1, 1)).filter(|r| r.0 == b'S').flat_map(|r| Records(r.1)) {
                        match attr(a) {
                            (0x5001, _, d) => high += u32_at(d, 5) as f32 * TWIPS,
                            _ => {}
                        }
                    }
                    let id = w.header(&t, footer);
                    let side = if footer { 2 } else { 0 };
                    if footer { (s.footers[2], s.footer) = (Some(id), s.margin[2]) } else { (s.headers[2], s.header) = (Some(id), s.margin[0]) }
                    s.margin[side] += high.clamp(0.0, 200.0);
                }
                r.nodes(inner(b, 1), &mut w, width);
            }
            _ => {}
        }
    }
    Some(w.finish(&s))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(k: u8, b: &[u8]) -> Vec<u8> {
        let n = (b.len() as u32 + 4).to_le_bytes();
        [&[k, n[0], n[1], n[2]], b].concat()
    }

    #[test]
    fn paragraphs_and_attributes() {
        let names = record(b'!', &[1, 1, 0, 3, 0, 8, 0, b'S', b't', b'a', b'n', b'd', b'a', b'r', b'd']);
        // Bold, from the second letter to the third.
        let bold = record(b'A', &[0x38, 14, 0x10, 0, 0, 1, 0, 3, 0, 8]);
        let text = record(b'T', &[&[4, 0, 0, 0xFE, 0xFF, 3, 0, b'a', b'b', b'c'][..], &bold].concat());
        let body = record(b'N', &[&[4, 1, 0, 0, 0][..], &text].concat());
        let mut d = b"SW5HDR\0\x2E".to_vec();
        d.resize(0x36, 0);
        d[0x2C] = 1;
        d.extend([names, body, record(b'Z', &[])].concat());
        let p = read(&d, &[], &[]).unwrap();
        let doc = super::super::super::docx::open_made(p, "SDW").unwrap();
        assert_eq!(crate::formats::PagedDocument::page_text(&doc, 0).trim(), "abc");
        assert_eq!(attr(&bold[4..]), (0x100E, Some((1, 3)), &[8][..]));
        (0..d.len()).for_each(|n| drop(read(&d[..n], &d[n..], &d)));
        assert_eq!(roman(1994), "MCMXCIV");
    }
}
