//! Windows Write, and Word for DOS, whose files are nearly the same: text,
//! then 128-byte pages that say how its characters and paragraphs look.

use super::super::escher::{i16_at, u16_at, u32_at};
use super::super::package::Package;
use super::super::word::{Chars, LineHeight, Para, Section, TabStop, Word};
use crate::util::codepage;
use std::collections::HashMap;

pub fn is_write(d: &[u8]) -> bool {
    matches!(d.get(..6), Some([0x31 | 0x32, 0xBE, 0, 0, 0, 0xAB])) && d.len() >= 256
}

/// Where formatting ends, and its bytes.
type Run<'a> = (usize, &'a [u8]);

struct Reader<'a> {
    d: &'a [u8],
    w: Word,
    /// Written by Word for DOS.
    dos: bool,
    page: u16,
    fonts: Vec<String>,
    chars: Vec<Run<'a>>,
    paras: Vec<Run<'a>>,
    cache: HashMap<&'a [u8], Chars>,
}

fn twips(d: &[u8], p: usize) -> f32 {
    i16_at(d, p) as f32 / 20.0
}

/// The formatting of text that pages `from..to` describe.
fn runs(d: &[u8], from: usize, to: usize) -> Vec<Run<'_>> {
    let mut v: Vec<Run> = Vec::new();
    for page in (from..to).map_while(|n| d.get(n * 128..n * 128 + 128)) {
        for i in 0..(page[127] as usize).min(20) {
            let end = u32_at(page, 4 + i * 6) as usize;
            let at = u16_at(page, 8 + i * 6) as usize + 4;
            let n = if at < 127 { page[at] as usize } else { 0 };
            if v.last().is_none_or(|l| l.0 < end) {
                v.push((end, page.get(at + 1..at + 1 + n).unwrap_or(&[])));
            }
        }
    }
    v
}

pub fn read(d: &[u8]) -> Package {
    let dos = u16_at(d, 96) == 0;
    let end = (u32_at(d, 14) as usize).clamp(128, d.len());
    let at = |p: usize| u16_at(d, p) as usize;
    let mut r = Reader { d, w: Word::new(), dos, page: if dos { 850 } else { 1252 }, fonts: Vec::new(), chars: runs(d, end.div_ceil(128), at(18)), paras: runs(d, at(18), at(20)), cache: HashMap::new() };
    if !dos && at(28) < at(96) {
        r.read_fonts(at(28) * 128);
    }
    let section = r.section(at(22), at(24));
    r.body(end, section)
}

impl<'a> Reader<'a> {
    fn read_fonts(&mut self, from: usize) {
        let count = u16_at(self.d, from) as usize;
        let mut p = from + 2;
        while self.fonts.len() < count.min(512) && p + 2 < self.d.len() {
            let n = u16_at(self.d, p) as usize;
            if n == 0xFFFF {
                p = (p / 128 + 1) * 128;
                continue;
            }
            let Some(f) = self.d.get(p + 2..p + 2 + n).filter(|f| !f.is_empty()) else { break };
            let name = codepage::decode(1252, f[1..].split(|b| *b == 0).next().unwrap_or(&[]));
            match f[0] & 0x70 {
                0x10 => self.w.fonts.push((name.clone(), "roman")),
                0x20 => self.w.fonts.push((name.clone(), "swiss")),
                0x30 => self.w.fonts.push((name.clone(), "modern")),
                _ => {}
            }
            self.fonts.push(name);
            p += 2 + n;
        }
    }

    /// The page, with the places of its header and footer.
    fn section(&self, sep: usize, table: usize) -> Section {
        let mut b = [0u8; 40];
        for (at, v) in [(3, 15840u16), (5, 12240), (7, 0xFFFF), (9, 1440), (11, 12960), (13, 1800), (15, 8640), (19, 1080), (21, 14760)] {
            b[at..at + 2].copy_from_slice(&v.to_le_bytes());
        }
        if sep < table {
            let s = self.d.get(sep * 128..).unwrap_or(&[]);
            let n = s.first().map_or(0, |n| *n as usize).min(39);
            if let Some(s) = s.get(1..1 + n) {
                b[1..1 + n].copy_from_slice(s);
            }
        }
        let v = |p: usize| u16_at(&b, p) as f32 / 20.0;
        let mut s = Section { height: v(3).max(72.0), width: v(5).max(72.0), ..Section::default() };
        s.margin = [v(9), (s.width - v(13) - v(15)).max(0.0), (s.height - v(9) - v(11)).max(0.0), v(13)];
        s.header = v(19).min(s.height);
        s.footer = (s.height - v(21)).max(0.0);
        let first = u16_at(&b, 7);
        s.first_number = (first != 0xFFFF).then_some(first as i32);
        s
    }

    fn look(&mut self, f: &'a [u8]) -> Chars {
        if let Some(c) = self.cache.get(f) {
            return c.clone();
        }
        let b = |i: usize| f.get(i).copied().unwrap_or(0);
        let mut c = Chars { size: if b(2) == 0 { 12.0 } else { b(2) as f32 / 2.0 }, bold: b(1) & 1 != 0, italic: b(1) & 2 != 0, ..Chars::default() };
        let font = (b(1) >> 2) as usize | ((b(4) & 7) as usize) << 6;
        if self.dos {
            c.font = match font {
                0..=15 => "Courier New",
                16..=31 => "Times New Roman",
                32..=47 => "Arial",
                48..=55 => "Courier New",
                _ => "Times New Roman",
            }
            .into();
            c.strike = b(3) & 2 != 0;
            c.underline = match b(3) & 5 {
                0 => "",
                1 => "single",
                _ => "double",
            };
            c.caps = b(3) & 0x10 != 0;
            c.small_caps = b(3) & 0x20 != 0;
            c.hidden = b(3) & 0x80 != 0;
        } else {
            c.font = self.fonts.get(font).cloned().unwrap_or_else(|| "Arial".into());
            if b(3) & 1 != 0 {
                c.underline = "single";
            }
        }
        // The size is that of the text around it.
        c.vert = match b(5) {
            0 => 0,
            1..=127 => 1,
            _ => -1,
        };
        self.cache.insert(f, c.clone());
        c
    }

    fn para(&self, f: &[u8]) -> Para {
        let b = |i: usize| f.get(i).copied().unwrap_or(0);
        let line = if f.len() >= 12 { i16_at(f, 10) } else { 240 };
        let mut p = Para {
            align: ["left", "center", "right", "both"][(b(1) & 3) as usize],
            right: twips(f, 4),
            left: twips(f, 6),
            first: twips(f, 8),
            line: match line {
                i16::MIN..0 => LineHeight::Exactly(-line as f32 / 20.0),
                0 | 240 => LineHeight::Times(1.0),
                n if self.dos => LineHeight::AtLeast(n as f32 / 20.0),
                n => LineHeight::Times(n as f32 / 240.0),
            },
            before: twips(f, 12),
            after: twips(f, 14),
            widow: self.dos,
            ..Para::default()
        };
        if self.dos {
            p.keep_lines = b(1) & 4 != 0;
            p.keep_next = b(1) & 8 != 0;
        }
        for t in f.get(22..).unwrap_or(&[]).chunks_exact(4).take_while(|t| t[..2] != [0, 0]) {
            p.tabs.push(TabStop { at: twips(t, 0), align: ["left", "center", "right", "decimal"][(t[2] & 3) as usize], leader: ["", "dot", "hyphen", "underscore"][(t[2] >> 3 & 3) as usize] });
        }
        p
    }

    /// The characters from `from` to `to`.
    fn text(&mut self, from: usize, to: usize) -> Chars {
        let mut k = self.chars.partition_point(|r| r.0 <= from);
        let mut p = from;
        let mut c = Chars { size: 12.0, ..Chars::default() };
        while p < to {
            let (end, f) = self.chars.get(k).copied().unwrap_or((to, &[]));
            k += 1;
            let end = end.min(to);
            if end <= p {
                continue;
            }
            c = self.look(f);
            let special = f.get(3).is_some_and(|b| b & 0x40 != 0);
            for part in self.d[p..end].split_inclusive(|b| matches!(*b, 1..=5 | 0x0B | 0x0C)) {
                let (plain, mark) = match part.split_last() {
                    Some((m @ (1..=5 | 0x0B | 0x0C), t)) => (t, *m),
                    _ => (part, 0),
                };
                let plain: Vec<u8> = plain.iter().copied().filter(|b| *b >= 32 || *b == 9 || *b == 31).collect();
                self.w.text(&c, &super::text_in(&c.font, self.page, &plain));
                match mark {
                    1 if special || !self.dos => self.w.field(&c, "PAGE", "1"),
                    0x0B => self.w.text(&c, "\n"),
                    0x0C => self.w.break_to("page"),
                    _ => {}
                }
            }
            p = end;
        }
        c
    }

    fn picture(&mut self, b: &[u8]) -> Option<f32> {
        let kind = u16_at(b, 0);
        let data = b.get((u16_at(b, 30) as usize).max(40)..)?;
        let scale = |p: usize| if u16_at(b, p) == 0 { 1.0 } else { u16_at(b, p) as f32 / 1000.0 };
        let mut size = (u16_at(b, 10) as f32 / 20.0, u16_at(b, 12) as f32 / 20.0);
        let file = match kind {
            0xE4 => {
                let (file, own) = super::ole1(data)?;
                if size.0 <= 0.0 || size.1 <= 0.0 {
                    size = own?;
                }
                file
            }
            0xE3 => {
                let file = super::bitmap(&b[16..], data)?;
                if size.0 <= 0.0 || size.1 <= 0.0 {
                    size = (u16_at(b, 18) as f32 * 0.75, u16_at(b, 20) as f32 * 0.75);
                }
                file
            }
            _ => {
                if size.0 <= 0.0 || size.1 <= 0.0 {
                    size = (u16_at(b, 2) as f32 * 72.0 / 2540.0, u16_at(b, 4) as f32 * 72.0 / 2540.0);
                }
                super::placeable(data.to_vec(), size.0, size.1)
            }
        };
        let (w, h) = (size.0 * scale(36), size.1 * scale(38));
        let id = self.w.media(file);
        self.w.inline(w, h, &Word::picture(id, w, h, [0.0; 4], 0.0));
        Some(u16_at(b, 8) as f32 / 20.0)
    }

    fn body(mut self, end: usize, mut s: Section) -> Package {
        // Paragraphs of headers (0) and footers (1), and whether the first
        // page has them.
        let mut heads: [(String, bool); 2] = Default::default();
        let mut at = 128;
        for (stop, f) in self.paras.clone().into_iter().chain([(end, &[][..])]) {
            let stop = stop.min(end);
            if stop <= at {
                continue;
            }
            let kind = f.get(16).copied().unwrap_or(0);
            let running = kind & 6 != 0;
            let mut p = self.para(f);
            if running {
                self.w.open();
                // They are given from the edges of the paper.
                if self.dos {
                    p.left = (p.left - s.margin[3]).max(0.0);
                }
            }
            if kind & 0x10 != 0 {
                p.first = 0.0;
                if let Some(x) = self.picture(&self.d[at..stop]) {
                    if p.align == "left" || p.align == "both" {
                        p.left += x;
                    }
                }
                self.w.para(&p, &Chars { size: 12.0, ..Chars::default() });
            } else {
                let d = self.d;
                let mut from = at;
                for line in d[at..stop].split_inclusive(|b| *b == b'\n') {
                    let c = self.text(from, from + line.len());
                    from += line.len();
                    // A break alone starts no line of its own.
                    if matches!(line, [0x0C] | [0]) {
                        continue;
                    }
                    self.w.para(&p, &c);
                }
            }
            if running {
                let t = self.w.close();
                let h = &mut heads[(kind & 1) as usize];
                h.0.push_str(&t);
                h.1 |= kind & 8 != 0;
            }
            at = stop;
        }
        for (k, (t, first)) in heads.iter().enumerate().filter(|h| !h.1 .0.is_empty()) {
            let id = self.w.header(t, k == 1);
            let to = if k == 1 { &mut s.footers } else { &mut s.headers };
            to[2] = Some(id);
            if *first {
                to[0] = Some(id);
            } else {
                s.title = true;
            }
        }
        self.w.finish(&s)
    }
}
