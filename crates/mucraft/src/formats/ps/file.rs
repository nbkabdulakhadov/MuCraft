//! Files and filters. A filter decodes all of its data when the first byte
//! is wanted, and leaves what it reads from at the end of that data.

use super::object::{FileRef, Obj};
use crate::codec::ccitt::CcittParams;
use crate::filter;
use std::cell::{Cell, RefCell};
use std::rc::Rc;

pub struct File {
    pub data: RefCell<Rc<[u8]>>,
    pub at: Cell<usize>,
    pub open: Cell<bool>,
    /// What has yet to be decoded, and from where.
    pub todo: RefCell<Option<(Filter, Obj)>>,
    /// For decrypted data: the file below and where it is after each byte.
    pub below: RefCell<Option<(FileRef, Places)>>,
    /// A picture as it was before it was decoded.
    pub raw: RefCell<Option<Vec<u8>>>,
}

pub enum Places {
    /// One byte each, from here on.
    From(usize),
    List(Vec<u32>),
}

#[derive(Clone)]
pub enum Filter {
    Hex,
    Base85,
    Lzw(bool, Predict),
    Flate(Predict),
    Runs,
    Fax(Rc<CcittParams>),
    Jpeg(Option<bool>),
    /// Up to a text that comes so many times; none of those bytes counts.
    Until(Rc<[u8]>, usize),
    Plain,
}

#[derive(Clone, Copy, Default)]
pub struct Predict {
    pub kind: i32,
    pub colors: i32,
    pub bits: i32,
    pub columns: i32,
}

impl File {
    pub fn new(data: Rc<[u8]>) -> File {
        File { data: RefCell::new(data), at: Cell::new(0), open: Cell::new(true), todo: RefCell::new(None), below: RefCell::new(None), raw: RefCell::new(None) }
    }

    pub fn filter(f: Filter, from: Obj) -> File {
        let n = File::new(Rc::from([]));
        *n.todo.borrow_mut() = Some((f, from));
        n
    }

    pub fn left(&self) -> usize {
        self.data.borrow().len().saturating_sub(self.at.get())
    }

    pub fn byte(&self) -> Option<u8> {
        let b = self.data.borrow().get(self.at.get()).copied();
        if b.is_some() {
            self.at.set(self.at.get() + 1);
        }
        b
    }

    /// Puts the file below to where this one has been read to.
    pub fn sync(&self) {
        if let Some((f, p)) = &*self.below.borrow() {
            f.at.set(match p {
                Places::From(n) => n + self.at.get(),
                Places::List(l) => l.get(self.at.get()).or(l.last()).map_or(f.at.get(), |v| *v as usize),
            });
        }
    }
}

/// Data decoded, how much of the source that took, and whether its end was
/// seen.
pub fn decode(f: &Filter, d: &[u8]) -> (Vec<u8>, usize, bool) {
    match f {
        Filter::Hex => {
            let end = d.iter().position(|c| *c == b'>');
            let n = end.unwrap_or(d.len());
            (filter::ascii::ascii_hex_decode(&d[..n]).0, end.map_or(n, |n| n + 1), end.is_some())
        }
        Filter::Base85 => {
            let from = if d.trim_ascii_start().starts_with(b"<~") { d.iter().position(|c| *c == b'<').unwrap_or(0) + 2 } else { 0 };
            let end = d[from..].iter().position(|c| *c == b'~').map(|n| n + from);
            let n = end.unwrap_or(d.len());
            let out = filter::ascii::ascii85_decode(&d[from..n]).0;
            // The end is "~>", with space between them sometimes.
            let after = end.map_or(n, |n| d[n..].iter().take(8).position(|c| *c == b'>').map_or(n + 1, |k| n + k + 1));
            (out, after, end.is_some())
        }
        Filter::Runs => {
            let (mut out, mut i) = (Vec::new(), 0);
            while let Some(&n) = d.get(i) {
                i += 1;
                match n {
                    128 => return (out, i, true),
                    0..=127 => {
                        let e = (i + n as usize + 1).min(d.len());
                        out.extend_from_slice(&d[i..e]);
                        i = e;
                    }
                    _ => {
                        let Some(v) = d.get(i) else { break };
                        out.resize(out.len() + 257 - n as usize, *v);
                        i += 1;
                    }
                }
                if out.len() > 1 << 30 {
                    break;
                }
            }
            (out, d.len(), false)
        }
        Filter::Lzw(early, p) => {
            let (out, n, done) = lzw(d, *early);
            (predicted(out, p), n, done)
        }
        Filter::Flate(p) => {
            let (out, n, done) = filter::inflate::zlib_decode_used(d);
            (predicted(out, p), n, done)
        }
        Filter::Fax(p) => {
            let (out, e) = crate::codec::ccitt::decode(d, p);
            (out, d.len(), e.is_none())
        }
        Filter::Jpeg(_) => (Vec::new(), jpeg_end(d), true),
        Filter::Until(t, n) => {
            if t.is_empty() && *n == 0 {
                return (d.to_vec(), d.len(), false);
            }
            if t.is_empty() {
                let k = (*n).min(d.len());
                return (d[..k].to_vec(), k, k == *n);
            }
            let mut at = 0;
            let mut left = *n;
            while let Some(i) = d[at..].windows(t.len()).position(|w| w == &t[..]) {
                at += i;
                if left == 0 {
                    return (d[..at].to_vec(), at + t.len(), true);
                }
                at += t.len();
                left -= 1;
                // After the last of them the data ends, and they belong to it.
                if left == 0 {
                    return (d[..at].to_vec(), at, true);
                }
            }
            (d.to_vec(), d.len(), false)
        }
        Filter::Plain => (d.to_vec(), d.len(), false),
    }
}

fn predicted(d: Vec<u8>, p: &Predict) -> Vec<u8> {
    if p.kind < 2 {
        return d;
    }
    filter::apply_predictor(&d, p.kind, p.colors.clamp(1, 32) as usize, p.bits.clamp(1, 16) as usize, p.columns.max(1) as usize).unwrap_or(d)
}

fn lzw(d: &[u8], early: bool) -> (Vec<u8>, usize, bool) {
    let mut out: Vec<u8> = Vec::new();
    // Where each code's bytes are in the output, and how many.
    let mut table: Vec<(u32, u32)> = Vec::with_capacity(4096);
    let (mut bits, mut n, mut at, mut width) = (0u32, 0u32, 0usize, 9u32);
    let mut last: Option<(u32, u32)> = None;
    loop {
        while n < width {
            let Some(b) = d.get(at) else { return (out, d.len(), false) };
            bits = bits << 8 | *b as u32;
            at += 1;
            n += 8;
        }
        let code = bits >> (n - width) & ((1 << width) - 1);
        n -= width;
        if code == 256 {
            table.clear();
            width = 9;
            last = None;
            continue;
        }
        if code == 257 {
            return (out, at, true);
        }
        let from = out.len() as u32;
        if code < 256 {
            out.push(code as u8);
        } else if let Some(&(a, l)) = table.get(code as usize - 258) {
            for i in a..a + l {
                out.push(out[i as usize]);
            }
        } else if let (Some((a, l)), true) = (last, code as usize - 258 == table.len()) {
            for i in a..a + l {
                out.push(out[i as usize]);
            }
            out.push(out[a as usize]);
        } else {
            return (out, at, false);
        }
        if let Some((a, l)) = last {
            if table.len() < 4096 - 258 {
                // The one before with the first byte of this, which follows it.
                table.push((a, l + 1));
            }
        }
        last = Some((from, out.len() as u32 - from));
        let next = table.len() as u32 + 258 + early as u32;
        width = match next {
            0..=511 => 9,
            512..=1023 => 10,
            1024..=2047 => 11,
            _ => 12,
        };
        if out.len() > 1 << 30 {
            return (out, at, false);
        }
    }
}

/// Where a JPEG picture ends.
fn jpeg_end(d: &[u8]) -> usize {
    let mut i = 2;
    while i + 4 <= d.len() {
        if d[i] != 0xFF {
            i += 1;
            continue;
        }
        match d[i + 1] {
            0xD9 => return i + 2,
            0xFF => i += 1,
            0 | 1 | 0xD0..=0xD8 => i += 2,
            0xDA => {
                // The scan goes on to the next real marker.
                i += 2 + u16::from_be_bytes([d[i + 2], d[i + 3]]) as usize;
                while i + 1 < d.len() && !(d[i] == 0xFF && !matches!(d[i + 1], 0 | 0xD0..=0xD7 | 0xFF)) {
                    i += 1;
                }
            }
            _ => i += 2 + u16::from_be_bytes([d[i + 2], d[i + 3]]) as usize,
        }
    }
    d.len()
}

/// Undoes the encryption of fonts: the data, and where the source is after
/// each byte. Text is hexadecimal when its first four characters are.
pub fn eexec(d: &[u8], start: usize) -> (Vec<u8>, Places) {
    let skip = d.iter().take_while(|c| matches!(c, b' ' | b'\t' | b'\r' | b'\n')).count();
    let body = &d[skip..];
    let hex = body.len() >= 4 && body[..4].iter().all(|c| c.is_ascii_hexdigit() || c.is_ascii_whitespace());
    let mut r = 55665u16;
    let mut plain = |c: u8| {
        let p = c ^ (r >> 8) as u8;
        r = (c as u16).wrapping_add(r).wrapping_mul(52845).wrapping_add(22719);
        p
    };
    if !hex {
        let v: Vec<u8> = body.iter().map(|c| plain(*c)).skip(4).collect();
        return (v, Places::From(start + skip + 4));
    }
    let (mut v, mut places) = (Vec::with_capacity(body.len() / 2), Vec::with_capacity(body.len() / 2 + 1));
    let mut high = None;
    let mut n = 0;
    for (i, c) in body.iter().enumerate() {
        let Some(h) = (*c as char).to_digit(16) else {
            if c.is_ascii_whitespace() {
                continue;
            }
            break;
        };
        match high.take() {
            None => high = Some(h),
            Some(g) => {
                let p = plain((g << 4 | h) as u8);
                n += 1;
                if n == 4 {
                    places.push((start + skip + i + 1) as u32);
                } else if n > 4 {
                    v.push(p);
                    places.push((start + skip + i + 1) as u32);
                }
            }
        }
    }
    (v, Places::List(places))
}
