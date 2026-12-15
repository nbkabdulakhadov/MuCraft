//! WordPerfect 4, whose files have no header: text with codes that count
//! columns and lines. Those of the Macintosh have similar codes.

use super::super::escher::u16_at;
use super::super::package::Package;
use super::super::word::{LineHeight, TabStop};
use super::flow::Flow;
use super::wp::{attribute, date, page, set_look, Heads};
use super::wpchars;
use crate::util::codepage;

/// Lengths of the codes from C0; 0 for those that end with their own
/// code anywhere.
const SIZES: [u8; 64] = [
    6, 4, 3, 5, 5, 6, 4, 6, 8, 42, 3, 6, 4, 3, 4, 3, //
    6, 0, 0, 4, 4, 4, 6, 0, 4, 4, 4, 4, 0, 24, 4, 0, //
    4, 3, 0, 150, 6, 23, 11, 3, 3, 0, 0, 32, 4, 0, 44, 18, //
    6, 106, 0, 100, 4, 0, 5, 0, 0, 0, 0, 0, 0, 0, 0, 0,
];

/// The same of version 1 for the Macintosh, as far as they differ.
const MAC: [(u8, u8); 4] = [(0xC0, 10), (0xCB, 6), (0xCE, 6), (0xD0, 6)];

/// The code at a place with all its data, when it ends where it must.
fn code(d: &[u8], p: usize, mac: bool) -> Option<&[u8]> {
    let c = d[p];
    let size = MAC.iter().find(|m| mac && m.0 == c).map_or(SIZES[c as usize - 0xC0], |m| m.1) as usize;
    let n = if size > 0 { size } else { d[p + 1..].iter().take(1 << 16).position(|b| *b == c)? + 2 };
    d.get(p..p + n).filter(|b| b[n - 1] == c)
}

/// Codes that end as they must, and those that do not.
fn check(d: &[u8], mac: bool) -> (usize, usize) {
    let (mut good, mut bad, mut p) = (0, 0, 0);
    while p < d.len() {
        match d[p] {
            0xC0.. => match code(d, p, mac) {
                Some(b) => {
                    good += 1;
                    p += b.len();
                }
                None => {
                    bad += 1;
                    p += 1;
                }
            },
            0..=8 | 0x0E..=0x1F => {
                // Merge codes are rare, zeros are not text.
                bad += 1;
                p += 1;
            }
            _ => p += 1,
        }
    }
    (good, bad)
}

fn kind(d: &[u8]) -> Option<bool> {
    let d = &d[..d.len().min(1 << 16)];
    let v = [false, true].map(|mac| (mac, check(d, mac)));
    v.into_iter().filter(|(_, (good, bad))| *good >= 2 && bad * 20 < *good).min_by_key(|v| v.1 .1).map(|v| v.0)
}

pub fn is_wp4(d: &[u8]) -> bool {
    d.len() > 16 && kind(d).is_some()
}

struct Reader {
    f: Flow,
    attrs: u32,
    mac: bool,
    heads: Heads,
    note: Option<bool>,
    depth: u32,
}

/// Width of a column and height of a line.
const COLUMN: f32 = 7.2;
const LINE: f32 = 12.0;

pub fn read(d: &[u8]) -> Package {
    let mac = kind(d).unwrap_or(false);
    let mut f = Flow::new(page());
    if !mac {
        f.look.chars.font = "Courier New".into();
    }
    f.look.align = if mac { "left" } else { "both" };
    let mut r = Reader { f, attrs: 0, mac, heads: Heads::default(), note: None, depth: 0 };
    r.walk(d);
    r.f.finish()
}

impl Reader {
    fn restyle(&mut self) {
        set_look(&mut self.f.look, self.attrs);
    }

    fn walk(&mut self, d: &[u8]) {
        if self.depth > 4 {
            return;
        }
        self.depth += 1;
        let mut p = 0;
        while p < d.len() {
            let c = d[p];
            match c {
                0x20..0x7F => {
                    let n = d[p..].iter().position(|c| !(0x20..0x7F).contains(c)).unwrap_or(d.len() - p);
                    self.f.text(std::str::from_utf8(&d[p..p + n]).unwrap_or(""));
                    p += n;
                }
                0xC0.. => match code(d, p, self.mac) {
                    Some(b) => {
                        self.code(b);
                        p += b.len();
                    }
                    None => p += 1,
                },
                _ => {
                    self.single(c);
                    p += 1;
                }
            }
        }
        self.depth -= 1;
    }

    fn single(&mut self, c: u8) {
        let mut switch = |n: u8, on: bool| attribute(&mut self.attrs, n, on);
        match c {
            2 => return self.f.field("PAGE", "1"),
            9 => return self.f.tab(None, "left", ""),
            0x0A | 0x8C => {
                self.f.enter();
                // Raised and lowered characters end with the line.
                attribute(&mut self.attrs, 5, false);
                attribute(&mut self.attrs, 6, false);
            }
            0x0B | 0x0D => return self.f.push(' '),
            0x0C => return self.f.page_break(),
            0x81 => self.f.look.align = "both",
            0x82 => self.f.look.align = "left",
            0x88 | 0xAF | 0xB0 => return self.f.columns(Vec::new()),
            0x8D => {
                if let Some(end) = self.note {
                    self.f.note_mark(end);
                }
            }
            0x90 | 0x91 => switch(10, c == 0x90),
            0x92 | 0x93 => switch(13, c == 0x92),
            0x94 | 0x95 => switch(14, c == 0x94),
            0x9C | 0x9D => switch(12, c == 0x9D),
            0xB2 | 0xB3 => switch(8, c == 0xB2),
            0xA0 => return self.f.push('\u{A0}'),
            0xA9..=0xAB => return self.f.push('-'),
            0xAC..=0xAE => return self.f.push('\u{1F}'),
            0xBC => switch(5, true),
            0xBD => switch(6, true),
            // Half a line up, or back down again.
            0xBE if self.attrs & 1 << 6 != 0 => attribute(&mut self.attrs, 6, false),
            0xBE => attribute(&mut self.attrs, 5, true),
            0xBF if self.attrs & 1 << 5 != 0 => attribute(&mut self.attrs, 5, false),
            0xBF => attribute(&mut self.attrs, 6, true),
            _ => return,
        }
        self.restyle();
    }

    fn story(&mut self, d: &[u8]) -> String {
        // After FF come the margins that the text has.
        let at = d.iter().position(|b| *b == 0xFF).map_or(0, |p| p + 3);
        let attrs = std::mem::take(&mut self.attrs);
        self.f.enter_story();
        self.restyle();
        self.walk(d.get(at..).unwrap_or(&[]));
        self.attrs = attrs;
        let t = self.f.leave_story();
        self.restyle();
        t
    }

    fn code(&mut self, b: &[u8]) {
        let v = |i: usize| b.get(i).copied().unwrap_or(0);
        let width = self.f.section().width;
        if self.mac {
            // Margins are in points.
            let be = |i: usize| u16::from_be_bytes([v(i), v(i + 1)]) as f32;
            match b[0] {
                0xC0 => self.f.margins(Some(be(5).min(400.0)), Some(be(3).min(400.0)).filter(|r| *r > 0.0 && width - r > 100.0).map(|_| self.f.section().margin[1])),
                0xF4 => {
                    self.f.look.size = v(2).max(4) as f32;
                    self.restyle();
                }
                0xE1 => self.f.push(codepage::char_of(10000, v(1))),
                _ => {}
            }
            return;
        }
        match b[0] {
            0xC0 => self.f.margins(Some(v(3) as f32 * COLUMN), Some((width - (v(4) as f32 + 1.0) * COLUMN).max(0.0))),
            0xC1 => self.f.look.line = LineHeight::Times((v(2) as f32 / 2.0).clamp(0.5, 10.0)),
            0xC2 => self.f.release(None),
            0xC3 if v(1) == 0 => self.f.align("center", ""),
            0xC3 => self.f.tab(Some(v(2) as f32 * COLUMN), "center", ""),
            0xC4 => {
                let leader = if v(1) & 0x80 != 0 { "dot" } else { "" };
                match v(1) & 0x7F {
                    0x0A | 0x0C => self.f.align("right", leader),
                    _ => self.f.tab(Some(v(2) as f32 * COLUMN), "decimal", leader),
                }
            }
            0xC6 => {
                let chars = self.f.look.chars.clone();
                self.heads.numbers(&mut self.f, v(2), chars);
            }
            0xC7 if self.f.at_top() => {
                let n = u16::from_be_bytes([v(3), v(4)]);
                self.f.pages(|s| {
                    s.first_number = Some((n & 0x7FFF) as i32);
                    s.number_format = if n & 0x8000 != 0 { "lowerRoman" } else { "decimal" };
                });
            }
            0xC9 => self.tabs(&b[21..41], &[]),
            0xCC => self.f.indent(Some(v(2) as f32 * COLUMN), false),
            0xCE => self.heads.margin(&mut self.f, false, v(2) as f32 * LINE / 2.0),
            0xCF => {
                let s = v(1);
                let hidden = |bit: u8| s >> bit & 1 != 0 || s & 1 != 0;
                let headers = s & 8 != 0;
                self.heads.suppress(&mut self.f, [hidden(4) || headers, hidden(5) || headers, hidden(6), hidden(7), hidden(1)]);
            }
            0xD0 => {
                // The form is this long, and has so much text.
                let (form, text) = (v(3) as f32 * LINE, v(4) as f32 * LINE / 2.0);
                if form > 100.0 {
                    let top = self.f.section().margin[0];
                    self.f.pages(|s| s.height = form);
                    self.heads.margin(&mut self.f, true, (form - top - text).max(18.0));
                }
            }
            0xD1 => {
                let t = b[1..b.len() - 1].split(|c| *c == 0xFF).nth(1).unwrap_or(&[]);
                let def = b[b.len() - 2];
                let pages = match def >> 2 {
                    0 => 0,
                    2 => 1,
                    4 => 2,
                    _ => 3,
                };
                // Its margins come before the text.
                let mut body = vec![0xFF];
                body.extend_from_slice(t);
                let t = if pages == 0 { String::new() } else { self.story(&body) };
                self.heads.set(&mut self.f, (def & 3) as usize, pages, t);
            }
            0xD2 | 0xE2 if self.note.is_none() => {
                let end = b[0] == 0xE2 && v(1) & 2 != 0;
                self.note = Some(end);
                let t = self.story(&b[1..b.len() - 1]);
                self.note = None;
                self.f.note(&t, end);
            }
            0xDD | 0xF3 => {
                let n = (b.len() - 2) / 2 + 1;
                let count = (v(n) & 0x7F) as usize;
                let at = |i: usize| v(n + 1 + i) as f32 * COLUMN;
                if count > 1 && count <= 24 {
                    self.f.columns((0..count).map(|i| ((at(i * 2 + 1) - at(i * 2) + COLUMN).max(20.0), if i + 1 < count { (at(i * 2 + 2) - at(i * 2 + 1) - COLUMN).max(0.0) } else { 0.0 })).collect());
                }
            }
            0xE0 => {
                // How much further in, on both sides.
                let left = self.f.look.left;
                self.f.indent(Some(left + v(2) as f32 * COLUMN).filter(|_| v(2) > 0), v(1) == 0 && b.len() == 4);
            }
            0xE1 => self.f.push(codepage::char_of(437, v(1))),
            0xEB => self.f.text(&date(&b[1..31])),
            0xF1 => self.tabs(&b[53..85], &b[85..105]),
            0xF4 => {
                self.f.look.size = v(2).clamp(4, 120) as f32;
                self.restyle();
            }
            _ => {}
        }
    }

    /// Tab stops as bits for columns, and half a byte of kind for each.
    fn tabs(&mut self, bits: &[u8], kinds: &[u8]) {
        let stops = (0..bits.len() * 8).filter(|i| bits[i / 8] >> (7 - i % 8) & 1 != 0);
        self.f.look.tabs = stops
            .enumerate()
            .map(|(k, at)| {
                let kind = kinds.get(k / 2).map_or(0, |b| b >> (4 - k % 2 * 4) & 15);
                TabStop { at: at as f32 * COLUMN, align: ["left", "center", "right", "decimal"][(kind & 3) as usize], leader: if kind & 4 != 0 { "dot" } else { "" } }
            })
            .collect();
    }
}

/// WordPerfect 2 and 3 for the Macintosh: like version 5, but numbers have
/// their high byte first.
pub fn read_mac(d: &[u8]) -> Package {
    let body = (u32::from_be_bytes([d[4], d[5], d[6], d[7]]) as usize).clamp(16, d.len());
    // Some files have the place of the text in the other order.
    let body = if body == d.len() { (u16_at(d, 4) as usize).clamp(16, d.len()) } else { body };
    let mut f = Flow::new(page());
    let mut attrs = 0;
    let mut deleted = 0;
    let mut p = body;
    while let Some(&c) = d.get(p) {
        match c {
            0..0x80 => {
                let n = d[p..].iter().position(|c| !(0x20..0x7F).contains(c)).unwrap_or(d.len() - p);
                if n > 0 && deleted == 0 {
                    f.text(std::str::from_utf8(&d[p..p + n]).unwrap_or(""));
                }
                p += n.max(1);
            }
            0x80..0xC0 => {
                match c {
                    0xA0 if deleted == 0 => f.push('\u{A0}'),
                    0x80 => f.enter(),
                    _ => {}
                }
                p += 1;
            }
            0xC0..0xD0 => {
                let Some(n) = (3..=14).find(|n| d.get(p + n - 1) == Some(&c)) else {
                    p += 1;
                    continue;
                };
                let b = &d[p..p + n];
                p += n;
                match c {
                    0xC0 if deleted == 0 => {
                        let (set, code) = if n > 4 { (b[2], b[3]) } else { (b[n - 2], b[1]) };
                        f.push(wpchars::char_of(set, code).unwrap_or_else(|| codepage::char_of(10000, b[1])));
                    }
                    0xC1 if deleted == 0 => f.tab(None, "left", ""),
                    0xC2 if deleted == 0 => f.indent(None, b[1] & 1 != 0),
                    0xC3 => {
                        attribute(&mut attrs, b[1], b[2] == 1);
                        set_look(&mut f.look, attrs);
                    }
                    // Deleted text stays in the file, as in version 6.
                    0xCD if b[1] == 0 => deleted += 1,
                    0xCD if b[1] == 1 => deleted = (deleted - 1i32).max(0),
                    _ => {}
                }
            }
            _ => {
                let n = d.get(p + 2..p + 4).map_or(0, |v| u16::from_be_bytes([v[0], v[1]])) as usize + 4;
                let Some(b) = d.get(p..p + n).filter(|b| n >= 6 && b[n - 1] == c) else {
                    p += 1;
                    continue;
                };
                p += n;
                if deleted > 0 {
                    continue;
                }
                match (c, b[1]) {
                    (0xD2, 1) => {
                        let count = b.get(6).map_or(0, |n| *n as usize);
                        let width = f.look.right - f.look.left;
                        if (2..=24).contains(&count) {
                            let each = (width - 12.0 * (count - 1) as f32) / count as f32;
                            f.columns(vec![(each.max(20.0), 12.0); count]);
                        }
                    }
                    (0xDC, 0 | 1) => f.push(' '),
                    (0xDC, 2..=7) => f.enter(),
                    (0xDC, 8 | 9) => f.column_break(),
                    _ => {}
                }
            }
        }
    }
    f.finish()
}
