//! WOFF 2.0 files: sfnt fonts whose tables are packed together with
//! Brotli, their outlines and widths in a form that packs better.

const TAGS: [&[u8; 4]; 63] = [
    b"cmap", b"head", b"hhea", b"hmtx", b"maxp", b"name", b"OS/2", b"post", b"cvt ", b"fpgm", b"glyf", b"loca", b"prep", b"CFF ", b"VORG", b"EBDT", b"EBLC", b"gasp", b"hdmx", b"kern", b"LTSH", b"PCLT", b"VDMX", b"vhea",
    b"vmtx", b"BASE", b"GDEF", b"GPOS", b"GSUB", b"EBSC", b"JSTF", b"MATH", b"CBDT", b"CBLC", b"COLR", b"CPAL", b"SVG ", b"sbix", b"acnt", b"avar", b"bdat", b"bloc", b"bsln", b"cvar", b"fdsc", b"feat", b"fmtx", b"fvar",
    b"gvar", b"hsty", b"just", b"lcar", b"mort", b"morx", b"opbd", b"prop", b"trak", b"Zapf", b"Silf", b"Glat", b"Gloc", b"Feat", b"Sill",
];

/// Reads from the start of some bytes on.
#[derive(Clone, Copy)]
struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        if n > self.0.len() {
            return None;
        }
        let (a, b) = self.0.split_at(n);
        self.0 = b;
        Some(a)
    }

    fn u8(&mut self) -> Option<u8> {
        self.take(1).map(|b| b[0])
    }

    fn u16(&mut self) -> Option<u16> {
        self.take(2).map(|b| u16::from_be_bytes([b[0], b[1]]))
    }

    fn u32(&mut self) -> Option<u32> {
        self.take(4).map(|b| u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
    }

    /// Seven bits to a byte.
    fn base128(&mut self) -> Option<usize> {
        let mut v = 0usize;
        for _ in 0..5 {
            let b = self.u8()?;
            v = v << 7 | (b & 0x7F) as usize;
            if b & 0x80 == 0 {
                return Some(v);
            }
        }
        None
    }

    /// Mostly one byte.
    fn short(&mut self) -> Option<u16> {
        Some(match self.u8()? {
            253 => self.u16()?,
            255 => self.u8()? as u16 + 253,
            254 => self.u8()? as u16 + 506,
            b => b as u16,
        })
    }
}

struct Table {
    tag: [u8; 4],
    transformed: bool,
    data: Vec<u8>,
}

/// The sfnt font in a WOFF2 file.
pub fn unpack(d: &[u8]) -> Option<Vec<u8>> {
    let mut r = Reader(d);
    if r.take(4)? != b"wOF2" {
        return None;
    }
    let mut flavor = r.u32()?;
    r.u32()?;
    let count = r.u16()? as usize;
    r.take(2)?;
    r.u32()?;
    let packed = r.u32()? as usize;
    r.take(24)?;
    let mut tables: Vec<(Table, usize)> = Vec::with_capacity(count);
    let mut total = 0usize;
    for _ in 0..count {
        let f = r.u8()?;
        let tag = match f & 63 {
            63 => r.take(4)?.try_into().ok()?,
            i => *TAGS[i as usize],
        };
        let full = r.base128()?;
        let outlines = matches!(&tag, b"glyf" | b"loca");
        let transformed = if outlines { f >> 6 != 3 } else { f >> 6 != 0 };
        let len = if transformed { r.base128()? } else { full };
        total = total.checked_add(len)?;
        tables.push((Table { tag, transformed, data: Vec::new() }, len));
    }
    // Of a collection, the first font.
    let mut first: Option<Vec<usize>> = None;
    if flavor == u32::from_be_bytes(*b"ttcf") {
        r.u32()?;
        let fonts = r.short()?;
        for i in 0..fonts {
            let n = r.short()?;
            let own = r.u32()?;
            let list = (0..n).map(|_| r.short().map(|v| v as usize)).collect::<Option<Vec<_>>>()?;
            if i == 0 {
                (flavor, first) = (own, Some(list));
            }
        }
    }
    if total > 1 << 28 {
        return None;
    }
    let (all, _) = crate::filter::brotli::decode(r.0.get(..packed).unwrap_or(r.0), total);
    let mut at = 0;
    for (t, len) in &mut tables {
        t.data = all.get(at..at + *len)?.to_vec();
        at += *len;
    }
    let mut tables: Vec<Table> = match first {
        Some(l) => {
            let mut all: Vec<Option<Table>> = tables.into_iter().map(|t| Some(t.0)).collect();
            l.into_iter().filter_map(|i| all.get_mut(i)?.take()).collect()
        }
        None => tables.into_iter().map(|t| t.0).collect(),
    };
    let find = |t: &[Table], tag: &[u8; 4]| t.iter().position(|t| t.tag == *tag);
    let mut lefts = Vec::new();
    if let (Some(g), Some(l)) = (find(&tables, b"glyf"), find(&tables, b"loca")) {
        if tables[g].transformed {
            let (glyf, loca, x) = outlines(&tables[g].data)?;
            tables[g].data = glyf;
            tables[l].data = loca;
            lefts = x;
        }
    }
    if let Some(m) = find(&tables, b"hmtx").filter(|&m| tables[m].transformed) {
        let count = find(&tables, b"hhea").and_then(|h| Some(u16::from_be_bytes(tables[h].data.get(34..36)?.try_into().ok()?) as usize))?;
        let mut r = Reader(&tables[m].data);
        let flags = r.u8()?;
        let widths = r.take(2 * count)?;
        let side = |r: &mut Reader, given: bool, i: usize| -> Option<[u8; 2]> {
            if given { r.take(2)?.try_into().ok() } else { Some(lefts.get(i).copied().unwrap_or(0i16).to_be_bytes()) }
        };
        let mut out = Vec::with_capacity(4 * count);
        for (i, w) in widths.chunks_exact(2).enumerate() {
            out.extend_from_slice(w);
            out.extend(side(&mut r, flags & 1 == 0, i)?);
        }
        for i in count..lefts.len().max(count) {
            out.extend(side(&mut r, flags & 2 == 0, i)?);
        }
        tables[m].data = out;
    }
    Some(super::woff::sfnt(flavor, tables.into_iter().map(|t| (t.tag, t.data)).collect()))
}

type Outlines = (Vec<u8>, Vec<u8>, Vec<i16>);

/// The tables `glyf` and `loca`, and the left edge of each glyph.
fn outlines(d: &[u8]) -> Option<Outlines> {
    let mut r = Reader(d);
    r.u16()?;
    let options = r.u16()?;
    let count = r.u16()? as usize;
    let long = r.u16()? != 0;
    let sizes: Vec<usize> = (0..7).map(|_| r.u32().map(|v| v as usize)).collect::<Option<_>>()?;
    let mut s: Vec<Reader> = sizes.iter().map(|n| r.take(*n).map(Reader)).collect::<Option<_>>()?;
    let overlap = if options & 1 != 0 { r.take(count.div_ceil(8))? } else { &[] };
    let boxes = s[5].take(4 * count.div_ceil(32))?;
    let bit = |d: &[u8], i: usize| d.get(i / 8).is_some_and(|b| b & 0x80 >> (i % 8) != 0);
    let mut glyf: Vec<u8> = Vec::with_capacity(d.len() * 2);
    let (mut places, mut lefts) = (Vec::with_capacity(count + 1), Vec::with_capacity(count));
    let [contours, points, flags, glyphs, parts, edges, code] = &mut s[..] else { return None };
    for i in 0..count {
        places.push(glyf.len());
        let n = contours.u16()? as i16;
        let given = if bit(boxes, i) { Some(edges.take(8)?) } else { None };
        if n == 0 {
            lefts.push(0);
            continue;
        }
        if n < 0 {
            // Made of others: copied as it is, with its own edges.
            let start = parts.0;
            let mut more = true;
            let mut programs = false;
            while more {
                let f = parts.u16()?;
                programs |= f & 0x100 != 0;
                more = f & 0x20 != 0;
                let mut len = 2 + if f & 1 != 0 { 4 } else { 2 };
                len += if f & 8 != 0 { 2 } else if f & 0x40 != 0 { 4 } else if f & 0x80 != 0 { 8 } else { 0 };
                parts.take(len)?;
            }
            let b = given?;
            glyf.extend_from_slice(&n.to_be_bytes());
            glyf.extend_from_slice(b);
            glyf.extend_from_slice(&start[..start.len() - parts.0.len()]);
            if programs {
                let len = glyphs.short()?;
                glyf.extend_from_slice(&len.to_be_bytes());
                glyf.extend_from_slice(code.take(len as usize)?);
            }
            lefts.push(i16::from_be_bytes([b[0], b[1]]));
        } else {
            let mut ends = Vec::with_capacity(n as usize);
            let mut total = 0usize;
            for _ in 0..n {
                total += points.short()? as usize;
                ends.push((total.max(1) - 1) as u16);
            }
            let (mut x, mut y) = (0i32, 0i32);
            let mut at: Vec<(i32, i32, bool)> = Vec::with_capacity(total.min(1 << 16));
            for _ in 0..total {
                let f = flags.u8()?;
                let (dx, dy) = step(f & 0x7F, glyphs)?;
                (x, y) = (x + dx, y + dy);
                at.push((x, y, f & 0x80 == 0));
            }
            let len = glyphs.short()?;
            let edge = |f: &dyn Fn(&(i32, i32, bool)) -> i32, most: bool| at.iter().map(f).reduce(|a, b| if most { a.max(b) } else { a.min(b) }).unwrap_or(0) as i16;
            let own = [edge(&|p| p.0, false), edge(&|p| p.1, false), edge(&|p| p.0, true), edge(&|p| p.1, true)];
            glyf.extend_from_slice(&n.to_be_bytes());
            match given {
                Some(b) => {
                    glyf.extend_from_slice(b);
                    lefts.push(i16::from_be_bytes([b[0], b[1]]));
                }
                None => {
                    own.iter().for_each(|v| glyf.extend(v.to_be_bytes()));
                    lefts.push(own[0]);
                }
            }
            ends.iter().for_each(|e| glyf.extend(e.to_be_bytes()));
            glyf.extend_from_slice(&len.to_be_bytes());
            glyf.extend_from_slice(code.take(len as usize)?);
            let (mut xs, mut ys) = (Vec::new(), Vec::new());
            let (mut px, mut py) = (0, 0);
            let mut last: Option<(u8, u8)> = None;
            let put = |glyf: &mut Vec<u8>, (f, n): (u8, u8)| {
                if n > 0 { glyf.extend([f | 8, n]) } else { glyf.push(f) }
            };
            for (k, &(x, y, on)) in at.iter().enumerate() {
                let mut f = on as u8 | if k == 0 && bit(overlap, i) { 0x40 } else { 0 };
                f |= delta(x - px, 2, 16, &mut xs) | delta(y - py, 4, 32, &mut ys);
                (px, py) = (x, y);
                last = match last {
                    Some((o, n)) if o == f && n < 255 => Some((o, n + 1)),
                    o => {
                        if let Some(o) = o {
                            put(&mut glyf, o);
                        }
                        Some((f, 0))
                    }
                };
            }
            if let Some(l) = last {
                put(&mut glyf, l);
            }
            glyf.append(&mut xs);
            glyf.append(&mut ys);
        }
        while glyf.len() % 4 != 0 {
            glyf.push(0);
        }
    }
    places.push(glyf.len());
    let loca = places.iter().flat_map(|p| if long { (*p as u32).to_be_bytes().to_vec() } else { ((*p / 2) as u16).to_be_bytes().to_vec() }).collect();
    Some((glyf, loca, lefts))
}

/// Writes a distance the shortest way, and tells its flags.
fn delta(v: i32, short: u8, same: u8, out: &mut Vec<u8>) -> u8 {
    match v {
        0 => same,
        1..=255 => {
            out.push(v as u8);
            short | same
        }
        -255..=-1 => {
            out.push(-v as u8);
            short
        }
        _ => {
            out.extend((v as i16).to_be_bytes());
            0
        }
    }
}

/// The distance from one point to the next: its flag tells how many bytes
/// it has and what they mean.
fn step(f: u8, r: &mut Reader) -> Option<(i32, i32)> {
    let f = f as i32;
    let sign = |bit: i32, v: i32| if bit & 1 != 0 { v } else { -v };
    let mut b = || r.u8().map(|v| v as i32);
    Some(match f {
        0..=9 => (0, sign(f, ((f & 14) << 7) + b()?)),
        10..=19 => (sign(f, (((f - 10) & 14) << 7) + b()?), 0),
        20..=83 => {
            let (k, v) = (f - 20, b()?);
            (sign(f, 1 + (k & 0x30) + (v >> 4)), sign(f >> 1, 1 + ((k & 12) << 2) + (v & 15)))
        }
        84..=119 => {
            let k = f - 84;
            (sign(f, 1 + ((k / 12) << 8) + b()?), sign(f >> 1, 1 + (((k % 12) >> 2) << 8) + b()?))
        }
        120..=123 => {
            let (p, q, s) = (b()?, b()?, b()?);
            (sign(f, (p << 4) + (q >> 4)), sign(f >> 1, ((q & 15) << 8) + s))
        }
        _ => {
            let (p, q, s, t) = (b()?, b()?, b()?, b()?);
            (sign(f, (p << 8) + q), sign(f >> 1, (s << 8) + t))
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn points() {
        let one = |f: u8, d: &[u8]| step(f, &mut Reader(d)).unwrap();
        assert_eq!(one(1, &[5]), (0, 5));
        assert_eq!(one(12, &[1]), (-257, 0));
        assert_eq!(one(23, &[0x21]), (3, 2));
        assert_eq!(one(127, &[1, 0, 0, 2]), (256, 2));
        assert_eq!(Reader(&[0x81, 0x00]).base128(), Some(128));
        assert_eq!((Reader(&[255, 3]).short(), Reader(&[254, 3]).short(), Reader(&[253, 1, 0]).short()), (Some(256), Some(509), Some(256)));
        assert!(unpack(b"wOF2").is_none());
    }
}
