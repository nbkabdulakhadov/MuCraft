//! Variable TrueType fonts: a font for one place on the axes (`fvar`,
//! `avar`), with its glyphs (`gvar`) and measures (`MVAR`) as they are there.

/// How much is computed for one font, in points moved.
const MOST: usize = 400_000_000;

fn u16_at(d: &[u8], p: usize) -> Option<u16> {
    d.get(p..p.checked_add(2)?).map(|b| u16::from_be_bytes([b[0], b[1]]))
}

fn i16_at(d: &[u8], p: usize) -> Option<i16> {
    u16_at(d, p).map(|v| v as i16)
}

fn u32_at(d: &[u8], p: usize) -> Option<usize> {
    d.get(p..p.checked_add(4)?).map(|b| u32::from_be_bytes([b[0], b[1], b[2], b[3]]) as usize)
}

fn from(d: &[u8], p: usize) -> &[u8] {
    d.get(p..).unwrap_or(&[])
}

fn round(v: f32) -> i32 {
    (v + 0.5).floor() as i32
}

/// The tables of a font file.
fn tables(d: &[u8]) -> Option<Vec<([u8; 4], &[u8])>> {
    if !matches!(d.get(..4)?, b"\0\x01\0\0" | b"true") {
        return None;
    }
    let table = |i: usize| -> Option<([u8; 4], &[u8])> {
        let r = d.get(12 + 16 * i..28 + 16 * i)?;
        let (at, len) = (u32_at(r, 8)?, u32_at(r, 12)?);
        Some((r[..4].try_into().ok()?, d.get(at..at.checked_add(len)?.min(d.len()))?))
    };
    Some((0..u16_at(d, 4)? as usize).filter_map(table).collect())
}

fn table<'a>(all: &[([u8; 4], &'a [u8])], tag: &[u8; 4]) -> Option<&'a [u8]> {
    all.iter().find(|t| t.0 == *tag).map(|t| t.1)
}

/// The axes of a variable TrueType font: name, least and greatest value.
pub fn axes(font: &[u8]) -> Option<Vec<([u8; 4], f32, f32)>> {
    let all = tables(font)?;
    let (fvar, _) = (table(&all, b"fvar")?, table(&all, b"gvar")?);
    let (at, count, size) = (u16_at(fvar, 4)? as usize, u16_at(fvar, 8)? as usize, u16_at(fvar, 10)? as usize);
    let value = |p: usize| Some(u32_at(fvar, p)? as i32 as f32 / 65536.0);
    (0..count).map(|i| at + i * size).map(|p| Some((fvar.get(p..p + 4)?.try_into().ok()?, value(p + 4)?, value(p + 12)?))).collect()
}

/// Where on the axes of a font the values asked for are, from -1 to 1 in
/// parts of 16384. Nothing for a font without axes, or where it is as the
/// file has it.
pub fn place(font: &[u8], want: &dyn Fn(&[u8; 4]) -> Option<f32>) -> Option<Vec<i16>> {
    let all = tables(font)?;
    let (fvar, _) = (table(&all, b"fvar")?, table(&all, b"gvar")?);
    let (at, count, size) = (u16_at(fvar, 4)? as usize, u16_at(fvar, 8)? as usize, u16_at(fvar, 10)? as usize);
    let mut place = Vec::with_capacity(count);
    for i in 0..count {
        let a = fvar.get(at + i * size..)?;
        let value = |p: usize| Some(u32_at(a, p)? as i32 as f32 / 65536.0);
        let (least, usual, most) = (value(4)?, value(8)?, value(12)?);
        let v = want(a.get(..4)?.try_into().ok()?).filter(|v| v.is_finite()).unwrap_or(usual);
        let v = v.max(least).min(most);
        let part = if v < usual { (v - usual) / (usual - least) } else if v > usual { (v - usual) / (most - usual) } else { 0.0 };
        place.push(round(part.clamp(-1.0, 1.0) * 16384.0) as i16);
    }
    if let Some(avar) = table(&all, b"avar") {
        bend(avar, &mut place);
    }
    place.iter().any(|v| *v != 0).then_some(place)
}

/// Moves places along the axes as `avar` says.
fn bend(avar: &[u8], place: &mut [i16]) -> Option<()> {
    let mut p = 8;
    for v in place.iter_mut().take(u16_at(avar, 6)? as usize) {
        let n = u16_at(avar, p)? as usize;
        let pair = |i: usize| Some((i16_at(avar, p + 2 + 4 * i)? as f32, i16_at(avar, p + 4 + 4 * i)? as f32));
        let x = *v as f32;
        for i in 1..n {
            let ((a, fa), (b, fb)) = (pair(i - 1)?, pair(i)?);
            if (a..=b).contains(&x) && b > a {
                *v = round(fa + (fb - fa) * (x - a) / (b - a)).clamp(-16384, 16384) as i16;
                break;
            }
        }
        p += 2 + 4 * n;
    }
    Some(())
}

/// How much of a change is there for one axis: all of it at the peak, none
/// from the start and the end on.
fn part(v: i16, start: i16, peak: i16, end: i16) -> f32 {
    if peak == 0 || v == peak || start > peak || peak > end || start < 0 && end > 0 {
        return 1.0;
    }
    if v <= start || v >= end {
        return 0.0;
    }
    let (v, start, peak, end) = (v as f32, start as f32, peak as f32, end as f32);
    if v < peak { (v - start) / (peak - start) } else { (end - v) / (end - peak) }
}

/// How much counts of each region of an `ItemVariationStore`.
pub fn regions(store: &[u8], place: &[i16]) -> Vec<f32> {
    let list = from(store, u32_at(store, 2).unwrap_or(usize::MAX));
    let (axes, count) = (u16_at(list, 0).unwrap_or(0) as usize, u16_at(list, 2).unwrap_or(0) as usize);
    let region = |r: usize| -> Option<f32> {
        let mut all = 1.0;
        for a in 0..axes {
            let p = 4 + 6 * (r * axes + a);
            all *= part(place.get(a).copied().unwrap_or(0), i16_at(list, p)?, i16_at(list, p + 2)?, i16_at(list, p + 4)?);
        }
        Some(all)
    };
    (0..count).map_while(region).collect()
}

/// A change in an `ItemVariationStore`, by its two numbers.
pub fn delta(store: &[u8], regions: &[f32], (outer, inner): (usize, usize)) -> Option<f32> {
    if outer >= u16_at(store, 6)? as usize {
        return None;
    }
    let d = store.get(u32_at(store, 8 + 4 * outer)?..)?;
    let (rows, words, n) = (u16_at(d, 0)? as usize, u16_at(d, 2)? as usize, u16_at(d, 4)? as usize);
    let (long, words) = (words & 0x8000 != 0, words & 0x7FFF);
    let (big, small) = if long { (4, 2) } else { (2, 1) };
    if inner >= rows || words > n {
        return None;
    }
    let mut p = 6 + 2 * n + inner * (words * big + (n - words) * small);
    let mut sum = 0.0;
    for i in 0..n {
        let size = if i < words { big } else { small };
        let v = match size {
            4 => u32_at(d, p)? as i32 as f32,
            2 => i16_at(d, p)? as f32,
            _ => *d.get(p)? as i8 as f32,
        };
        p += size;
        sum += v * regions.get(u16_at(d, 6 + 2 * i)? as usize)?;
    }
    Some(sum)
}

/// A font as it is at a place on its axes, and what of the changes in its
/// `GDEF` counts there.
pub struct Fixed {
    pub data: Vec<u8>,
    pub regions: Vec<f32>,
}

/// The font at a place that [`place`] has found; `weight` is what it is
/// called.
pub fn fix(font: &[u8], place: &[i16], weight: u16) -> Option<Fixed> {
    let all = tables(font)?;
    let get = |t: &[u8; 4]| table(&all, t);
    let (glyf, loca, gvar) = (get(b"glyf")?, get(b"loca")?, get(b"gvar")?);
    let (mut head, mut hhea, maxp) = (get(b"head")?.get(..54)?.to_vec(), get(b"hhea")?.get(..36)?.to_vec(), get(b"maxp")?);
    let (long, count, full) = (i16_at(&head, 50)? != 0, u16_at(maxp, 4)? as usize, u16_at(&hhea, 34)?.max(1) as usize);
    let hmtx = get(b"hmtx")?;
    let metric = |g: usize| -> (i32, i32) {
        let adv = u16_at(hmtx, 4 * g.min(full - 1)).unwrap_or(0) as i32;
        (adv, if g < full { i16_at(hmtx, 4 * g + 2) } else { i16_at(hmtx, 4 * full + 2 * (g - full)) }.unwrap_or(0) as i32)
    };
    let shapes = Changes::new(gvar, place)?;
    let mut work = Work { left: MOST, ..Work::default() };
    let (mut out, mut offs, mut metrics) = (Vec::with_capacity(glyf.len()), vec![0u32], Vec::with_capacity(4 * count));
    let (mut spans, mut mixed) = (vec![None; count], Vec::new());
    for g in 0..count {
        let r = if long { u32_at(loca, 4 * g).zip(u32_at(loca, 4 * g + 4)) } else { u16_at(loca, 2 * g).zip(u16_at(loca, 2 * g + 2)).map(|(a, b)| (a as usize * 2, b as usize * 2)) };
        let d = r.and_then(|(a, b)| glyf.get(a..b.min(glyf.len()))).unwrap_or(&[]);
        let (adv, lsb) = metric(g);
        let start = out.len();
        work.span = None;
        let wide = shape(d, shapes.of(g), &mut work, &mut out);
        if work.left == 0 {
            return None;
        }
        if wide.is_none() {
            // One that is broken stays as it is.
            out.truncate(start);
            out.extend_from_slice(d);
        }
        spans[g] = work.span;
        let first = work.span.map_or(0, |b| b[0] - i16_at(d, 2).unwrap_or(0) as i32);
        if d.len() > 10 && d[0] & 0x80 != 0 {
            mixed.push(g);
        }
        metrics.extend((adv + round(wide.unwrap_or(0.0))).clamp(0, 65535).to_be_bytes()[2..].iter());
        metrics.extend(((lsb + first) as i16).to_be_bytes());
        out.resize(out.len().next_multiple_of(4), 0);
        offs.push(u32::try_from(out.len()).ok()?);
    }
    // Glyphs of others reach as far as these do now.
    for g in mixed {
        let at = offs[g] as usize;
        let Some(b) = reach(&out, &offs, &spans, g, 0) else { continue };
        let old = i16_at(&out, at + 2)? as i32;
        for (i, v) in b.iter().enumerate() {
            out[at + 2 + 2 * i..at + 4 + 2 * i].copy_from_slice(&(*v as i16).to_be_bytes());
        }
        let lsb = i16_at(&metrics, 4 * g + 2)? as i32 + b[0] - old;
        metrics[4 * g + 2..4 * g + 4].copy_from_slice(&(lsb as i16).to_be_bytes());
    }
    let widest = metrics.chunks_exact(4).map(|m| u16::from_be_bytes([m[0], m[1]])).max().unwrap_or(0);
    hhea[10..12].copy_from_slice(&widest.to_be_bytes());
    hhea[34..36].copy_from_slice(&(count as u16).to_be_bytes());
    head[50..52].copy_from_slice(&[0, 1]);
    head[45] = head[45] & !1 | (weight >= 600) as u8;
    let mut os2 = get(b"OS/2").unwrap_or(&[]).to_vec();
    if let Some(w) = os2.get_mut(4..6) {
        w.copy_from_slice(&weight.to_be_bytes());
    }
    let mut post = get(b"post").unwrap_or(&[]).to_vec();
    if let Some(m) = get(b"MVAR") {
        measures(m, place, &mut os2, &mut post);
    }
    let mut made = vec![(*b"glyf", out), (*b"loca", offs.iter().flat_map(|o| o.to_be_bytes()).collect()), (*b"head", head), (*b"hhea", hhea), (*b"hmtx", metrics)];
    made.extend([(*b"OS/2", os2), (*b"post", post)].into_iter().filter(|t| !t.1.is_empty()));
    for (tag, d) in &all {
        // Hints are for the glyphs as they were.
        let gone = matches!(tag, b"fvar" | b"avar" | b"gvar" | b"cvar" | b"HVAR" | b"VVAR" | b"MVAR" | b"STAT" | b"cvt " | b"fpgm" | b"prep" | b"gasp" | b"hdmx" | b"LTSH" | b"VDMX" | b"DSIG");
        if !gone && made.iter().all(|m| m.0 != *tag) {
            made.push((*tag, d.to_vec()));
        }
    }
    let regions = get(b"GDEF").and_then(store).map(|s| regions(s, place)).unwrap_or_default();
    Some(Fixed { data: super::woff::sfnt(0x10000, made), regions })
}

/// The changes that `GDEF` holds for `GPOS`.
pub fn store(gdef: &[u8]) -> Option<&[u8]> {
    if u16_at(gdef, 0)? != 1 || u16_at(gdef, 2)? < 3 {
        return None;
    }
    gdef.get(u32_at(gdef, 14).filter(|o| *o != 0)?..)
}

/// Measures of the whole font.
fn measures(mvar: &[u8], place: &[i16], os2: &mut [u8], post: &mut [u8]) -> Option<()> {
    let store = mvar.get(u16_at(mvar, 10).filter(|o| *o != 0)? as usize..)?;
    let parts = regions(store, place);
    let size = u16_at(mvar, 6)? as usize;
    for i in 0..u16_at(mvar, 8)? as usize {
        let r = mvar.get(12 + i * size..20 + i * size)?;
        let (d, at): (&mut [u8], usize) = match &r[..4] {
            b"hasc" => (os2, 68),
            b"hdsc" => (os2, 70),
            b"hlgp" => (os2, 72),
            b"hcla" => (os2, 74),
            b"hcld" => (os2, 76),
            b"xhgt" => (os2, 86),
            b"cpht" => (os2, 88),
            b"strs" => (os2, 26),
            b"stro" => (os2, 28),
            b"undo" => (post, 8),
            b"unds" => (post, 10),
            _ => continue,
        };
        let by = delta(store, &parts, (u16_at(r, 4)? as usize, u16_at(r, 6)? as usize)).unwrap_or(0.0);
        if let Some(old) = i16_at(d, at) {
            d[at..at + 2].copy_from_slice(&((old as i32 + round(by)) as i16).to_be_bytes());
        }
    }
    Some(())
}

/// The `gvar` table at one place.
struct Changes<'a> {
    d: &'a [u8],
    place: &'a [i16],
    /// Peaks that several glyphs share.
    peaks: &'a [u8],
    data: &'a [u8],
}

impl<'a> Changes<'a> {
    fn new(d: &'a [u8], place: &'a [i16]) -> Option<Changes<'a>> {
        if u16_at(d, 4)? as usize != place.len() {
            return None;
        }
        Some(Changes { d, place, peaks: from(d, u32_at(d, 8)?), data: d.get(u32_at(d, 16)?..)? })
    }

    /// The changes of one glyph.
    fn of(&self, g: usize) -> Option<(&Changes<'a>, &'a [u8])> {
        if g >= u16_at(self.d, 12)? as usize {
            return None;
        }
        let long = u16_at(self.d, 14)? & 1 != 0;
        let at = |i: usize| if long { u32_at(self.d, 20 + 4 * i) } else { Some(u16_at(self.d, 20 + 2 * i)? as usize * 2) };
        self.data.get(at(g)?..at(g + 1)?).filter(|d| d.len() >= 4).map(|d| (self, d))
    }
}

/// Kept from glyph to glyph.
#[derive(Default)]
struct Work {
    left: usize,
    /// Points as they are in the file, with the ends of their contours.
    pts: Vec<(i32, i32)>,
    flags: Vec<u8>,
    ends: Vec<usize>,
    /// How far each is moved, and what one of the changes says.
    moved: Vec<(f32, f32)>,
    one: Vec<(f32, f32)>,
    touched: Vec<bool>,
    /// The box around the last simple glyph.
    span: Option<[i32; 4]>,
}

/// The numbers of points, packed; `None` for all of them.
fn points(d: &[u8], p: &mut usize) -> Option<Option<Vec<u16>>> {
    let mut n = *d.get(*p)? as usize;
    *p += 1;
    if n & 0x80 != 0 {
        n = (n & 0x7F) << 8 | *d.get(*p)? as usize;
        *p += 1;
    }
    if n == 0 {
        return Some(None);
    }
    let (mut v, mut last) = (Vec::with_capacity(n), 0u16);
    while v.len() < n {
        let c = *d.get(*p)?;
        *p += 1;
        for _ in 0..(c as usize & 0x7F) + 1 {
            let by = if c & 0x80 != 0 { u16_at(d, *p)? } else { *d.get(*p)? as u16 };
            *p += if c & 0x80 != 0 { 2 } else { 1 };
            last = last.wrapping_add(by);
            v.push(last);
        }
    }
    v.truncate(n);
    Some(Some(v))
}

/// Packed changes for `n` points, each put where it belongs.
fn changes(d: &[u8], p: &mut usize, n: usize, put: &mut dyn FnMut(usize, f32)) -> Option<()> {
    let mut i = 0;
    while i < n {
        let c = *d.get(*p)?;
        *p += 1;
        for _ in 0..(c as usize & 0x3F) + 1 {
            let (v, size) = match c & 0xC0 {
                0x80 => (0.0, 0),
                0x40 => (i16_at(d, *p)? as f32, 2),
                0xC0 => (u32_at(d, *p)? as i32 as f32, 4),
                _ => (*d.get(*p)? as i8 as f32, 1),
            };
            *p += size;
            if i < n {
                put(i, v);
            }
            i += 1;
        }
    }
    Some(())
}

/// Finds how far each point of a glyph is moved; the last four are its
/// edges.
fn moves((c, d): (&Changes, &[u8]), w: &mut Work, simple: bool) -> Option<()> {
    let n = w.moved.len();
    let axes = c.place.len();
    let (count, mut p) = (u16_at(d, 0)?, u16_at(d, 2)? as usize);
    let mut head = 4;
    let shared = if count & 0x8000 != 0 { Some(points(d, &mut p)?) } else { None };
    for _ in 0..count & 0xFFF {
        let (size, index) = (u16_at(d, head)? as usize, u16_at(d, head + 2)? as usize);
        head += 4;
        let peak = if index & 0x8000 != 0 {
            head += 2 * axes;
            d.get(head - 2 * axes..head)?
        } else {
            let k = (index & 0xFFF) * 2 * axes;
            c.peaks.get(k..k + 2 * axes)?
        };
        let within = if index & 0x4000 != 0 {
            head += 4 * axes;
            Some(d.get(head - 4 * axes..head)?)
        } else {
            None
        };
        let mut much = 1.0;
        for (a, &v) in c.place.iter().enumerate() {
            let peak = i16_at(peak, 2 * a)?;
            let (start, end) = match within {
                Some(r) => (i16_at(r, 2 * a)?, i16_at(r, 2 * (axes + a))?),
                None => (peak.min(0), peak.max(0)),
            };
            much *= part(v, start, peak, end);
        }
        let mut q = p;
        p += size;
        if much == 0.0 {
            continue;
        }
        w.left = w.left.saturating_sub(n + 16);
        if w.left == 0 {
            return None;
        }
        let own = if index & 0x2000 != 0 { Some(points(d, &mut q)?) } else { None };
        let which = own.as_ref().or(shared.as_ref())?;
        let one = &mut w.one;
        one.clear();
        one.resize(n, (0.0, 0.0));
        let given = which.as_ref().map_or(n, |v| v.len());
        let at = |i: usize| which.as_ref().map_or(i, |v| v[i] as usize);
        changes(d, &mut q, given, &mut |i, v| if let Some(o) = one.get_mut(at(i)) { o.0 = v })?;
        changes(d, &mut q, given, &mut |i, v| if let Some(o) = one.get_mut(at(i)) { o.1 = v })?;
        if let (Some(v), true) = (which, simple) {
            w.touched.clear();
            w.touched.resize(n, false);
            v.iter().for_each(|&i| if let Some(t) = w.touched.get_mut(i as usize) { *t = true });
            let mut start = 0;
            for &end in &w.ends {
                between(&w.pts[start..end], &w.touched[start..end], &mut one[start..end]);
                start = end;
            }
        }
        for (m, o) in w.moved.iter_mut().zip(one.iter()) {
            *m = (m.0 + o.0 * much, m.1 + o.1 * much);
        }
    }
    Some(())
}

/// Moves the points of a contour of which nothing is said with those before
/// and after them.
fn between(pts: &[(i32, i32)], touched: &[bool], by: &mut [(f32, f32)]) {
    let n = pts.len();
    let Some(first) = touched.iter().position(|t| *t) else { return };
    let mut a = first;
    loop {
        let mut b = (a + 1) % n;
        while !touched[b] {
            b = (b + 1) % n;
        }
        let one = |c: i32, (ca, da): (i32, f32), (cb, db): (i32, f32)| -> f32 {
            let ((lo, dl), (hi, dh)) = if ca <= cb { ((ca, da), (cb, db)) } else { ((cb, db), (ca, da)) };
            if lo == hi {
                return if dl == dh { dl } else { 0.0 };
            }
            if c <= lo {
                dl
            } else if c >= hi {
                dh
            } else {
                dl + (dh - dl) * (c - lo) as f32 / (hi - lo) as f32
            }
        };
        let mut i = (a + 1) % n;
        while i != b {
            by[i] = (one(pts[i].0, (pts[a].0, by[a].0), (pts[b].0, by[b].0)), one(pts[i].1, (pts[a].1, by[a].1), (pts[b].1, by[b].1)));
            i = (i + 1) % n;
        }
        if b == first {
            return;
        }
        a = b;
    }
}

/// Writes a glyph with its points moved; returns how much wider it is.
fn shape(d: &[u8], c: Option<(&Changes, &[u8])>, w: &mut Work, out: &mut Vec<u8>) -> Option<f32> {
    let n = if d.len() > 10 { i16_at(d, 0)? } else { 0 };
    if n < 0 {
        return mixture(d, c, w, out);
    }
    (w.pts.clear(), w.flags.clear(), w.ends.clear());
    if n > 0 {
        read(d, n as usize, w)?;
    }
    w.moved.clear();
    w.moved.resize(w.pts.len() + 4, (0.0, 0.0));
    w.left = w.left.saturating_sub(w.moved.len());
    if let Some(c) = c {
        moves(c, w, true)?;
    }
    let n = w.pts.len();
    // From its left edge.
    let (left, right) = (w.moved[n].0, w.moved[n + 1].0);
    if n == 0 {
        return Some(right - left);
    }
    let mut b = [i32::MAX, i32::MAX, i32::MIN, i32::MIN];
    for (p, m) in w.pts.iter_mut().zip(&w.moved) {
        *p = (round(p.0 as f32 + m.0 - left).clamp(-32768, 32767), round(p.1 as f32 + m.1).clamp(-32768, 32767));
        b = [b[0].min(p.0), b[1].min(p.1), b[2].max(p.0), b[3].max(p.1)];
    }
    out.extend_from_slice(&d[..2]);
    b.iter().for_each(|v| out.extend((*v as i16).to_be_bytes()));
    w.ends.iter().for_each(|e| out.extend((*e as u16 - 1).to_be_bytes()));
    out.extend([0, 0]);
    let (mut xs, mut ys) = (Vec::with_capacity(2 * n), Vec::with_capacity(2 * n));
    let (mut last, mut before, mut again) = ((0, 0), None, 0u8);
    for (p, f) in w.pts.iter().zip(&w.flags) {
        // On the curve or not, and whether contours lie on others.
        let mut f = f & 0x41;
        for (v, to, short, same) in [(p.0 - last.0, &mut xs, 2u8, 16u8), (p.1 - last.1, &mut ys, 4, 32)] {
            match v {
                0 => f |= same,
                -255..=255 => {
                    f |= short | if v > 0 { same } else { 0 };
                    to.push(v.unsigned_abs() as u8);
                }
                _ => to.extend((v as i16).to_be_bytes()),
            }
        }
        last = *p;
        if before == Some(f) && again < 255 {
            if again == 0 {
                *out.last_mut()? |= 8;
                out.push(0);
            }
            again += 1;
            *out.last_mut()? = again;
        } else {
            out.push(f);
            (before, again) = (Some(f), 0);
        }
    }
    out.append(&mut xs);
    out.append(&mut ys);
    w.span = Some(b);
    Some(right - left)
}

/// Reads the points of a simple glyph.
fn read(d: &[u8], contours: usize, w: &mut Work) -> Option<()> {
    let mut last = 0;
    for i in 0..contours {
        let e = u16_at(d, 10 + 2 * i)? as usize + 1;
        if e <= last {
            return None;
        }
        w.ends.push(e);
        last = e;
    }
    let mut p = 10 + 2 * contours;
    p += 2 + u16_at(d, p)? as usize;
    while w.flags.len() < last {
        let f = *d.get(p)?;
        p += 1;
        let mut n = 1;
        if f & 8 != 0 {
            n += *d.get(p)? as usize;
            p += 1;
        }
        w.flags.resize((w.flags.len() + n).min(last), f);
    }
    w.pts.resize(last, (0, 0));
    for (short, same, y) in [(2, 16, false), (4, 32, true)] {
        let mut v = 0i32;
        for (q, f) in w.pts.iter_mut().zip(&w.flags) {
            if f & short != 0 {
                let by = *d.get(p)? as i32;
                p += 1;
                v += if f & same != 0 { by } else { -by };
            } else if f & same == 0 {
                v += i16_at(d, p)? as i32;
                p += 2;
            }
            if y { q.1 = v } else { q.0 = v }
        }
    }
    Some(())
}

/// The parts of a glyph made of others: where each starts, its flags, its
/// number and how far it is moved.
fn parts(d: &[u8]) -> Option<Vec<(usize, u16, u16, (i32, i32))>> {
    let mut v = Vec::new();
    let mut p = 10;
    loop {
        let (f, g) = (u16_at(d, p)?, u16_at(d, p + 2)?);
        let by = if f & 1 != 0 { (i16_at(d, p + 4)? as i32, i16_at(d, p + 6)? as i32) } else { (*d.get(p + 4)? as i8 as i32, *d.get(p + 5)? as i8 as i32) };
        v.push((p, f, g, by));
        p += turn(f) + if f & 8 != 0 { 2 } else if f & 0x40 != 0 { 4 } else if f & 0x80 != 0 { 8 } else { 0 };
        if f & 0x20 == 0 {
            // Up to the end of it.
            v.push((p, 0, 0, (0, 0)));
            return Some(v);
        }
    }
}

/// How far after the start of a part its scale is.
fn turn(flags: u16) -> usize {
    if flags & 1 != 0 { 8 } else { 6 }
}

/// Writes a glyph made of others with these moved.
fn mixture(d: &[u8], c: Option<(&Changes, &[u8])>, w: &mut Work, out: &mut Vec<u8>) -> Option<f32> {
    let parts = parts(d)?;
    let n = parts.len() - 1;
    w.moved.clear();
    w.moved.resize(n + 4, (0.0, 0.0));
    if let Some(c) = c {
        moves(c, w, false)?;
    }
    let (left, right) = (w.moved[n].0, w.moved[n + 1].0);
    out.extend_from_slice(&d[..10]);
    for (i, &(p, f, g, by)) in parts[..n].iter().enumerate() {
        let end = parts[i + 1].0;
        // Without instructions; numbers of points are not places.
        let mut flags = f & !0x100;
        let mut at = by;
        if f & 2 != 0 {
            at = (round(by.0 as f32 + w.moved[i].0 - left), round(by.1 as f32 + w.moved[i].1));
            if at.0 != at.0 as i8 as i32 || at.1 != at.1 as i8 as i32 {
                flags |= 1;
            }
        }
        out.extend(flags.to_be_bytes());
        out.extend(g.to_be_bytes());
        if flags & 1 != 0 {
            out.extend((at.0 as i16).to_be_bytes());
            out.extend((at.1 as i16).to_be_bytes());
        } else {
            out.extend([at.0 as u8, at.1 as u8]);
        }
        out.extend_from_slice(d.get(p + turn(f)..end)?);
    }
    Some(right - left)
}

/// The box around a glyph with those that it is made of.
fn reach(glyf: &[u8], offs: &[u32], spans: &[Option<[i32; 4]>], g: usize, depth: u32) -> Option<[i32; 4]> {
    if let Some(b) = spans.get(g)? {
        return Some(*b);
    }
    let d = glyf.get(offs[g] as usize..offs[g + 1] as usize)?;
    if depth > 4 || d.len() <= 10 || d[0] & 0x80 == 0 {
        return None;
    }
    let mut all: Option<[i32; 4]> = None;
    let parts = parts(d)?;
    for &(p, f, part, by) in parts[..parts.len() - 1].iter().take(64) {
        let Some(b) = reach(glyf, offs, spans, part as usize, depth + 1) else { continue };
        let at = |i: usize| i16_at(d, p + turn(f) + 2 * i).map_or(0.0, |v| v as f32 / 16384.0);
        let m = if f & 8 != 0 { [at(0), 0.0, 0.0, at(0)] } else if f & 0x40 != 0 { [at(0), 0.0, 0.0, at(1)] } else if f & 0x80 != 0 { [at(0), at(1), at(2), at(3)] } else { [1.0, 0.0, 0.0, 1.0] };
        let by = if f & 2 != 0 { by } else { (0, 0) };
        for (x, y) in [(b[0], b[1]), (b[2], b[1]), (b[0], b[3]), (b[2], b[3])] {
            let (x, y) = (x as f32, y as f32);
            let (x, y) = (round(m[0] * x + m[2] * y) + by.0, round(m[1] * x + m[3] * y) + by.1);
            let a = all.get_or_insert([x, y, x, y]);
            *a = [a[0].min(x), a[1].min(y), a[2].max(x), a[3].max(y)];
        }
    }
    all.map(|b| b.map(|v| v.clamp(-32768, 32767)))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::font::outline::OutlineSink;
    use crate::font::shape::Shaper;
    use crate::render::font::FontProgram;

    fn words(v: &[i32]) -> Vec<u8> {
        v.iter().flat_map(|v| (*v as i16).to_be_bytes()).collect()
    }

    /// A font with one axis, `wght` from 100 to 900. The letter a is a
    /// square 100 wide with a point more on its upper edge, whose right edge
    /// is at 140 for 900; b is that one beside its place, 10 away and then
    /// 210. After an a there are 10 more, and 50 for 900.
    pub(crate) fn sample() -> Vec<u8> {
        let mut a = words(&[1, 0, 0, 100, 100, 4, 0]);
        // Points: (0, 0) (100, 0) (100, 100) (50, 100) (0, 100)
        a.extend([0x31, 0x33, 0x35, 0x23, 0x23, 100, 50, 50, 100]);
        a.push(0);
        let mut b = words(&[-1, 10, 0, 110, 100]);
        b.extend([0, 2, 0, 1, 10, 0]);
        let (one, two) = (a.len() as i32, (a.len() + b.len()) as i32);
        // Four points and the right edge are named, those in between are not.
        let mut va = words(&[1, 8]);
        va.extend(words(&[18, 0x2000]));
        va.extend([5, 4, 0, 1, 1, 2, 2]);
        va.extend([4, 0, 40, 40, 0, 20, 0x84]);
        va.resize(26, 0);
        let mut vb = words(&[1, 8]);
        vb.extend(words(&[10, 0x2000]));
        vb.extend([2, 1, 0, 2, 0x41, 0, 200, 0, 60, 0x81]);
        let mut gvar = words(&[1, 0, 1, 1, 0, 28, 3, 0, 0, 30, 0, 0, va.len() as i32 / 2, (va.len() + vb.len()) as i32 / 2, 0x4000]);
        gvar.extend(&va);
        gvar.extend(&vb);
        let mut fvar = words(&[1, 0, 16, 2, 1, 20, 0, 8]);
        fvar.extend(b"wght");
        fvar.extend(words(&[100, 0, 400, 0, 900, 0, 0, 256]));
        // One region, up to the end of the axis, and one change in it.
        let store = [words(&[1, 0, 12, 1, 0, 22, 1, 1, 0, 0x4000, 0x4000]), words(&[1, 0, 1, 0]), vec![40, 0]].concat();
        let gdef = [words(&[1, 3, 0, 0, 0, 0, 0, 0, 18]), store.clone()].concat();
        let mut mvar = words(&[1, 0, 0, 8, 1, 20]);
        mvar.extend(b"xhgt");
        mvar.extend(words(&[0, 0]));
        mvar.extend(&store);
        let mut gpos = words(&[1, 0, 10, 30, 44]);
        gpos.extend(b"\0\x01DFLT\0\x08\0\x04\0\0\0\0\xFF\xFF\0\x01\0\0");
        gpos.extend(b"\0\x01kern\0\x08\0\0\0\x01\0\0");
        gpos.extend(words(&[1, 4, 1, 0, 1, 8, 1, 10, 0x44, 10, 16, 1, 1, 1, 0, 0, 0x8000]));
        let mut head = vec![0; 54];
        head[18..20].copy_from_slice(&1000u16.to_be_bytes());
        let mut hhea = vec![0; 36];
        hhea[4..8].copy_from_slice(&[3, 0, 0xFF, 0]);
        hhea[35] = 1;
        let mut os2 = vec![0; 96];
        os2[86..88].copy_from_slice(&500u16.to_be_bytes());
        let mut cmap = words(&[0, 1, 3, 10, 0, 12, 12, 0, 0, 28, 0, 0, 0, 1]);
        cmap.extend(words(&[0, 97, 0, 98, 0, 1]));
        let tables = vec![
            (*b"glyf", [a, b].concat()),
            (*b"loca", words(&[0, 0, one / 2, two / 2])),
            (*b"gvar", gvar),
            (*b"fvar", fvar),
            (*b"avar", words(&[1, 0, 0, 1, 3, -0x4000, -0x4000, 0, 0, 0x4000, 0x4000])),
            (*b"GDEF", gdef),
            (*b"GPOS", gpos),
            (*b"MVAR", mvar),
            (*b"head", head),
            (*b"hhea", hhea),
            (*b"OS/2", os2),
            (*b"maxp", words(&[1, 0, 3])),
            (*b"hmtx", words(&[100, 0, 0, 10])),
            (*b"cmap", cmap),
            (*b"prep", vec![1]),
        ];
        crate::font::woff::sfnt(0x10000, tables)
    }

    struct Points(Vec<(f32, f32)>);

    impl OutlineSink for Points {
        fn move_to(&mut self, x: f32, y: f32) {
            self.0.push((x, y));
        }
        fn line_to(&mut self, x: f32, y: f32) {
            self.0.push((x, y));
        }
        fn quad_to(&mut self, _: f32, _: f32, x: f32, y: f32) {
            self.0.push((x, y));
        }
        fn curve_to(&mut self, _: f32, _: f32, _: f32, _: f32, x: f32, y: f32) {
            self.0.push((x, y));
        }
        fn close(&mut self) {}
    }

    fn weight(w: f32) -> impl Fn(&[u8; 4]) -> Option<f32> {
        move |t| (t == b"wght").then_some(w)
    }

    #[test]
    fn a_weight_of_a_variable_font() {
        let font = sample();
        assert_eq!(axes(&font), Some(vec![(*b"wght", 100.0, 900.0)]));
        let at = |w: f32| place(&font, &weight(w));
        assert_eq!((at(400.0), at(650.0), at(2000.0), at(250.0), at(f32::NAN)), (None, Some(vec![8192]), Some(vec![16384]), Some(vec![-8192]), None));
        let fixed = fix(&font, &[8192], 650).unwrap();
        let all = tables(&fixed.data).unwrap();
        assert!(all.iter().all(|t| !matches!(&t.0, b"fvar" | b"gvar" | b"avar" | b"MVAR" | b"prep")));
        // The point between two others goes with them.
        let p = FontProgram::from_fixed(fixed).unwrap();
        let points = |g: u32| {
            let mut s = Points(Vec::new());
            assert!(p.glyph_outline(g, &mut s));
            s.0.truncate(5);
            s.0
        };
        assert_eq!((points(1), p.advance(1)), (vec![(0.0, 0.0), (120.0, 0.0), (120.0, 100.0), (60.0, 100.0), (0.0, 100.0)], Some(110.0)));
        assert_eq!((points(2)[0], p.advance(2)), ((110.0, 0.0), Some(130.0)));
        let FontProgram::Sfnt(s) = &p else { panic!() };
        let t = |n: &[u8; 4], o: usize| i16_at(s.table(n).unwrap(), o).unwrap();
        assert_eq!((t(b"OS/2", 4), t(b"OS/2", 86), t(b"hmtx", 6), t(b"hmtx", 10), s.table(b"head").unwrap()[45] & 1), (650, 520, 0, 110, 1));
        // The box of the glyph made of another.
        let at = u32_at(s.table(b"loca").unwrap(), 8).unwrap();
        assert_eq!((0..5).map(|i| i16_at(s.table(b"glyf").unwrap(), at + 2 * i).unwrap()).collect::<Vec<_>>(), [-1, 110, 0, 230, 100]);
        // What is set apart, too: 110 of its own, 10, and half of 40.
        let glyph = |c: char| s.lookup_unicode(c as u32).unwrap_or(0) as u32;
        let g = Shaper::default().shape(s, &glyph, &['a', 'b'], false, *b"    ", &[]);
        assert_eq!(g.iter().map(|g| g.adv).collect::<Vec<_>>(), [140.0, 130.0]);
    }

    #[test]
    fn broken_variable_fonts() {
        let font = sample();
        let mut state = 7u32;
        for i in 0..20_000 {
            let mut d = font.clone();
            for _ in 0..1 + i % 4 {
                state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                let k = (state >> 8) as usize % d.len();
                d[k] = (state >> 3) as u8;
            }
            if let Some(p) = place(&d, &weight(700.0)) {
                fix(&d, &p, 700).and_then(FontProgram::from_fixed);
            }
        }
        for n in 0..font.len() {
            if let Some(p) = place(&font[..n], &weight(700.0)) {
                fix(&font[..n], &p, 700);
            }
        }
    }
}
