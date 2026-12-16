//! The pool of attributes and the style sheets of StarOffice documents:
//! records in records, each with a tag and its length.

use std::collections::HashMap;

pub fn u16_at(d: &[u8], p: usize) -> u16 {
    d.get(p..p + 2).map_or(0, |b| u16::from_le_bytes([b[0], b[1]]))
}

pub fn u32_at(d: &[u8], p: usize) -> u32 {
    d.get(p..p + 4).map_or(0, |b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
}

/// Bytes with their length before them; the place after them.
pub fn bytes_at(d: &[u8], p: usize) -> Option<(&[u8], usize)> {
    let n = u16_at(d, p) as usize;
    let b = d.get(p + 2..p + 2 + n)?;
    Some((b, p + 2 + n))
}

/// Text in one of the encodings that StarOffice numbers.
pub fn text(b: &[u8], set: u16) -> String {
    let page = match set {
        2 => return crate::util::codepage::decode(10000, b),
        3 => 437,
        4 => 850,
        23 => 737,
        24 => 775,
        25 => 852,
        26 => 855,
        27 => 857,
        30 => 866,
        32 => 874,
        33..=40 => [1250, 1251, 1253, 1254, 1255, 1256, 1257, 1258][set as usize - 33],
        _ => 1252,
    };
    crate::util::codepage::decode(page, b)
}

/// A colour: one of sixteen, or its parts.
pub fn color(b: &[u8], at: usize) -> Option<[u8; 3]> {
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

/// Attributes by the number of their kind, which all programs of the
/// suite share.
pub type Set<'a> = Vec<(u16, &'a [u8])>;

#[derive(Default)]
pub struct Style<'a> {
    pub name: String,
    pub parent: String,
    /// 1 characters, 2 paragraphs (or cells), 4 frames, 8 pages.
    pub family: u16,
    pub set: Set<'a>,
}

#[derive(Default)]
pub struct Pool<'a> {
    /// By the number in the file and the place in its list: the kind, the
    /// version and the data.
    pub items: HashMap<(u16, u16), (u16, u16, &'a [u8])>,
    /// Those that hold where nothing is said, by kind.
    pub usual: HashMap<u16, &'a [u8]>,
    pub styles: Vec<Style<'a>>,
    pub set: u16,
}

/// The parts of a record with several, and its tag.
fn parts(d: &[u8], at: usize) -> Option<(u16, Vec<&[u8]>, usize)> {
    let len = (u32_at(d, at) >> 8) as usize;
    let body = at + 4;
    let end = body.checked_add(len).filter(|e| *e <= d.len() && len > 0)?;
    let tag = u16_at(d, body + 1);
    if d[body] < 4 {
        return Some((tag, vec![d.get(body + 4..end)?], end));
    }
    let count = u16_at(d, body + 4) as usize;
    let table = end.checked_sub(4 * count).filter(|t| *t >= body + 10)?;
    let at_of = |i: usize| if i < count { at + (u32_at(d, table + 4 * i) >> 8) as usize } else { table };
    let v = (0..count).map(|i| d.get(at_of(i)..at_of(i + 1)).unwrap_or(&[])).collect();
    Some((tag, v, end))
}

impl<'a> Pool<'a> {
    /// Reads the stream of the style sheets.
    pub fn read(d: &'a [u8]) -> Pool<'a> {
        let mut p = Pool::default();
        let head = |q: usize| matches!(u16_at(d, q), 0xBBBB | 0x1111);
        let mut at = (0..d.len().min(64)).find(|q| head(*q)).unwrap_or(d.len());
        // Only the first has a head; pools that it hands on to come after it.
        at += 10;
        while d.get(at) == Some(&1) && d.get(at + 4) == Some(&0x10) {
            let end = at + 4 + (u32_at(d, at) >> 8) as usize;
            let mut q = at + 4;
            // Its name comes first.
            q += 4 + (u32_at(d, q) >> 8) as usize;
            while q < end.min(d.len()) {
                let Some((tag, list, next)) = parts(d, q) else { break };
                for c in list {
                    let (slot, which, version) = (u16_at(c, 0), u16_at(c, 2), u16_at(c, 4));
                    match tag {
                        0x3000 => {
                            for i in parts(c, 8).map(|p| p.1).unwrap_or_default() {
                                p.items.insert((which, u16_at(i, 0)), (if slot == 0 { which } else { slot }, version, i.get(4..).unwrap_or(&[])));
                            }
                        }
                        0x5000 => {
                            p.usual.insert(slot, c.get(6..).unwrap_or(&[]));
                        }
                        _ => {}
                    }
                }
                q = next;
            }
            at = end;
        }
        // Spreadsheets have a few numbers around the styles.
        let Some(at) = (at..d.len().min(at + 32)).find(|q| d[*q] == 3 && parts(d, q + 4).is_some_and(|p| p.0 == 0x1032)) else { return p };
        let mut q = at + 4;
        while let Some((tag, list, next)) = parts(d, q) {
            for c in list {
                match tag {
                    0x1032 => p.set = u16_at(c, 0),
                    0x2000 => p.styles.extend(p.style(c)),
                    _ => {}
                }
            }
            q = next;
        }
        p
    }

    fn style(&self, c: &'a [u8]) -> Option<Style<'a>> {
        let (name, q) = bytes_at(c, 0)?;
        let (parent, q) = bytes_at(c, q)?;
        let (_, q) = bytes_at(c, q)?;
        let family = u16_at(c, q);
        let (_, q) = bytes_at(c, q + 4)?;
        Some(Style { name: text(name, self.set), parent: text(parent, self.set), family, set: self.refs(c, q + 4).0 })
    }

    /// A list of attributes that are in the pool, and the place after it.
    pub fn refs(&self, c: &[u8], at: usize) -> (Set<'a>, usize) {
        let n = u16_at(c, at) as usize;
        let v = (0..n.min(c.len() / 6)).filter_map(|i| self.items.get(&(u16_at(c, at + 2 + 6 * i), u16_at(c, at + 6 + 6 * i))).map(|i| (i.0, i.2))).collect();
        (v, at + 2 + 6 * n)
    }

    /// The attributes of a style with those of its parents, the nearest
    /// last; `family` 0 is any.
    pub fn whole(&self, name: &str, family: u16) -> Set<'a> {
        let mut chain = Vec::new();
        let mut n = name;
        while let Some(s) = self.styles.iter().find(|s| s.name == n && (family == 0 || s.family == family)) {
            chain.push(s);
            n = &s.parent;
            if n.is_empty() || chain.len() > 20 {
                break;
            }
        }
        chain.into_iter().rev().flat_map(|s| s.set.iter().copied()).collect()
    }
}
