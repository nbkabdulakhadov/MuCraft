//! The containers of iWork since 2013: archives of Protocol Buffers
//! messages, packed with Snappy without its frames' checksums.

use super::super::super::zip::Zip;
use std::collections::HashMap;

/// Unpacks the frames of an archive.
fn unpack(d: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(d.len() * 3);
    let mut p = 0;
    while p + 4 <= d.len() {
        if d[p] != 0 {
            return None;
        }
        let n = u32::from_le_bytes([d[p + 1], d[p + 2], d[p + 3], 0]) as usize;
        snappy(d.get(p + 4..p + 4 + n)?, &mut out)?;
        p += 4 + n;
    }
    Some(out)
}

/// One block of Snappy, appended to `out`.
fn snappy(d: &[u8], out: &mut Vec<u8>) -> Option<()> {
    let mut p = 0;
    let want = varint(d, &mut p)? as usize;
    let from = out.len();
    if want > 1 << 28 {
        return None;
    }
    while p < d.len() {
        let tag = d[p];
        p += 1;
        let little = |p: usize, n: usize| d.get(p..p + n).map(|b| b.iter().rev().fold(0usize, |v, b| v << 8 | *b as usize));
        let (len, back) = match tag & 3 {
            0 => {
                let mut n = (tag >> 2) as usize;
                if n >= 60 {
                    let k = n - 59;
                    n = little(p, k)?;
                    p += k;
                }
                out.extend_from_slice(d.get(p..p.checked_add(n + 1)?)?);
                p += n + 1;
                continue;
            }
            1 => {
                let b = *d.get(p)? as usize;
                p += 1;
                ((tag >> 2 & 7) as usize + 4, (tag as usize >> 5) << 8 | b)
            }
            2 => {
                p += 2;
                ((tag >> 2) as usize + 1, little(p - 2, 2)?)
            }
            _ => {
                p += 4;
                ((tag >> 2) as usize + 1, little(p - 4, 4)?)
            }
        };
        if back == 0 || back > out.len() - from || out.len() - from + len > want {
            return None;
        }
        for _ in 0..len {
            out.push(out[out.len() - back]);
        }
    }
    (out.len() - from == want).then_some(())
}

fn varint(d: &[u8], p: &mut usize) -> Option<u64> {
    let mut v = 0u64;
    for shift in (0..64).step_by(7) {
        let b = *d.get(*p)?;
        *p += 1;
        v |= ((b & 0x7F) as u64) << shift;
        if b & 0x80 == 0 {
            return Some(v);
        }
    }
    None
}

/// A message: its fields are looked up as they are asked for.
#[derive(Clone, Copy, Default)]
pub struct Msg<'a>(pub &'a [u8]);

#[derive(Clone, Copy)]
pub enum Field<'a> {
    Number(u64),
    Bits(u64),
    Half(u32),
    Bytes(&'a [u8]),
}

impl<'a> Msg<'a> {
    pub fn fields(self) -> impl Iterator<Item = (u32, Field<'a>)> {
        let d = self.0;
        let mut p = 0;
        std::iter::from_fn(move || {
            let key = varint(d, &mut p)?;
            let f = match key & 7 {
                0 => Field::Number(varint(d, &mut p)?),
                1 => {
                    p += 8;
                    Field::Bits(u64::from_le_bytes(d.get(p - 8..p)?.try_into().ok()?))
                }
                2 => {
                    let n = varint(d, &mut p)? as usize;
                    let b = d.get(p..p.checked_add(n)?)?;
                    p += n;
                    Field::Bytes(b)
                }
                5 => {
                    p += 4;
                    Field::Half(u32::from_le_bytes(d.get(p - 4..p)?.try_into().ok()?))
                }
                _ => return None,
            };
            Some(((key >> 3) as u32, f))
        })
    }

    /// The last field with this number, which is the one that counts.
    pub fn get(self, n: u32) -> Option<Field<'a>> {
        self.fields().filter(|f| f.0 == n).last().map(|f| f.1)
    }

    pub fn has(self, n: u32) -> bool {
        self.get(n).is_some()
    }

    pub fn msg(self, n: u32) -> Option<Msg<'a>> {
        match self.get(n)? {
            Field::Bytes(b) => Some(Msg(b)),
            _ => None,
        }
    }

    /// The message reached by field numbers.
    pub fn at(self, path: &[u32]) -> Option<Msg<'a>> {
        path.iter().try_fold(self, |m, n| m.msg(*n))
    }

    pub fn list(self, n: u32) -> impl Iterator<Item = Msg<'a>> {
        self.fields().filter_map(move |f| match f {
            (k, Field::Bytes(b)) if k == n => Some(Msg(b)),
            _ => None,
        })
    }

    pub fn num(self, n: u32) -> Option<u64> {
        match self.get(n)? {
            Field::Number(v) | Field::Bits(v) => Some(v),
            Field::Half(v) => Some(v as u64),
            Field::Bytes(_) => None,
        }
    }

    pub fn flag(self, n: u32) -> bool {
        self.num(n).is_some_and(|v| v != 0)
    }

    pub fn float(self, n: u32) -> Option<f32> {
        match self.get(n)? {
            Field::Half(v) => Some(f32::from_bits(v)),
            Field::Bits(v) => Some(f64::from_bits(v) as f32),
            _ => None,
        }
        .filter(|v| v.is_finite())
    }

    pub fn double(self, n: u32) -> Option<f64> {
        match self.get(n)? {
            Field::Bits(v) => Some(f64::from_bits(v)),
            Field::Half(v) => Some(f32::from_bits(v) as f64),
            _ => None,
        }
        .filter(|v| v.is_finite())
    }

    pub fn text(self, n: u32) -> Option<String> {
        self.msg(n).map(|m| String::from_utf8_lossy(m.0).into_owned())
    }

    /// The identifier in a reference (to an object or to data).
    pub fn id(self, n: u32) -> Option<u64> {
        self.msg(n)?.num(1).filter(|v| *v != 0)
    }

    pub fn ids(self, n: u32) -> Vec<u64> {
        self.list(n).filter_map(|m| m.num(1)).filter(|v| *v != 0).collect()
    }

    /// Numbers of a repeated field, packed or one by one.
    pub fn nums(self, n: u32) -> Vec<u64> {
        let mut v = Vec::new();
        for f in self.fields().filter(|f| f.0 == n) {
            match f.1 {
                Field::Number(x) => v.push(x),
                Field::Bytes(b) => {
                    let mut p = 0;
                    while let Some(x) = varint(b, &mut p) {
                        v.push(x);
                    }
                }
                _ => {}
            }
        }
        v
    }

    pub fn floats(self, n: u32) -> Vec<f32> {
        let mut v = Vec::new();
        for f in self.fields().filter(|f| f.0 == n) {
            match f.1 {
                Field::Half(x) => v.push(f32::from_bits(x)),
                Field::Bytes(b) => v.extend(b.chunks_exact(4).map(|c| f32::from_le_bytes(c.try_into().unwrap()))),
                _ => {}
            }
        }
        v.iter_mut().filter(|x| !x.is_finite()).for_each(|x| *x = 0.0);
        v
    }

    /// Two floats of a message such as a point or a size.
    pub fn pair(self, n: u32) -> Option<(f32, f32)> {
        let m = self.msg(n)?;
        Some((m.float(1).unwrap_or(0.0), m.float(2).unwrap_or(0.0)))
    }
}

/// All objects of a document: their types and messages by identifier.
#[derive(Default)]
pub struct Objects {
    data: Vec<Vec<u8>>,
    known: HashMap<u64, (u32, usize, usize, usize)>,
}

impl Objects {
    /// Reads every archive of a package (or of the archive in it).
    pub fn read(zip: &Zip, folder: &str) -> Objects {
        let mut o = Objects::default();
        let inner = zip.find(&format!("{folder}Index.zip")).and_then(|e| zip.read(e)).and_then(|d| Zip::open(d.into()));
        for z in [Some(zip), inner.as_ref()].into_iter().flatten() {
            for e in z.entries.iter().filter(|e| e.name.ends_with(".iwa")) {
                if let Some(d) = z.read(e).and_then(|d| unpack(&d)) {
                    o.add(d);
                }
            }
        }
        o
    }

    fn add(&mut self, d: Vec<u8>) {
        let k = self.data.len();
        let mut p = 0;
        'all: while p < d.len() {
            let Some(n) = varint(&d, &mut p) else { break };
            let Some(head) = p.checked_add(n as usize).and_then(|e| d.get(p..e)) else { break };
            p += n as usize;
            let info = Msg(head);
            let id = info.num(1).unwrap_or(0);
            for (i, m) in info.list(2).enumerate() {
                let len = m.num(3).unwrap_or(0) as usize;
                let Some(end) = p.checked_add(len).filter(|e| *e <= d.len()) else { break 'all };
                // Those after the first are changes for older programs.
                if i == 0 {
                    self.known.insert(id, (m.num(1).unwrap_or(0) as u32, k, p, end));
                }
                p = end;
            }
        }
        self.data.push(d);
    }

    pub fn get(&self, id: u64) -> Option<(u32, Msg<'_>)> {
        let &(kind, k, a, b) = self.known.get(&id)?;
        Some((kind, Msg(self.data.get(k)?.get(a..b)?)))
    }

    pub fn msg(&self, id: Option<u64>) -> Option<Msg<'_>> {
        self.get(id?).map(|o| o.1)
    }

    /// The objects of a type, in the order of their identifiers.
    pub fn of(&self, kind: u32) -> Vec<u64> {
        let mut v: Vec<u64> = self.known.iter().filter(|o| o.1 .0 == kind).map(|o| *o.0).collect();
        v.sort_unstable();
        v
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snappy_blocks() {
        let mut out = Vec::new();
        // "abcd", then twelve bytes from four back, then "!".
        snappy(&[17, 3 << 2, b'a', b'b', b'c', b'd', (11 << 2) | 2, 4, 0, 0, b'!'], &mut out).unwrap();
        assert_eq!(out, b"abcdabcdabcdabcd!");
        assert!(snappy(&[4, 1, 9], &mut Vec::new()).is_none() && snappy(&[200, 200], &mut Vec::new()).is_none());
        assert_eq!(unpack(&[0, 3, 0, 0, 1, 0, b'x']), Some(b"x".to_vec()));
    }

    #[test]
    fn messages() {
        // 1: 300, 2: "hi", 3: 1.5, 4: packed 1 2 3
        let m = Msg(&[0x08, 0xAC, 0x02, 0x12, 2, b'h', b'i', 0x1D, 0, 0, 0xC0, 0x3F, 0x22, 3, 1, 2, 3]);
        assert_eq!((m.num(1), m.text(2), m.float(3), m.nums(4)), (Some(300), Some("hi".into()), Some(1.5), vec![1, 2, 3]));
        assert!(!m.has(5) && Msg(&[0xFF; 20]).fields().count() == 0);
    }
}
