//! Writing CID-keyed CFF fonts: a subset of a font's glyphs with their
//! charstrings as they are, or fonts made of outlines.

use super::{CffFont, NullSink, Private, T2};
use crate::raster::path::{Path, Verb};
use std::collections::BTreeSet;

/// The subroutines that glyphs of one Private DICT call.
#[derive(Default)]
pub(super) struct Uses {
    local: BTreeSet<u32>,
    global: BTreeSet<u32>,
    pub seac: bool,
}

impl Uses {
    pub fn subr(&mut self, local: bool, i: u32) {
        if local { &mut self.local } else { &mut self.global }.insert(i);
    }
}

fn int5(out: &mut Vec<u8>, v: usize) {
    out.push(29);
    out.extend_from_slice(&(v as u32).to_be_bytes());
}

fn int(out: &mut Vec<u8>, v: i32) {
    match v {
        -107..=107 => out.push((v + 139) as u8),
        108..=1131 => out.extend_from_slice(&[((v - 108) >> 8) as u8 + 247, (v - 108) as u8]),
        -1131..=-108 => out.extend_from_slice(&[((-v - 108) >> 8) as u8 + 251, (-v - 108) as u8]),
        _ => {
            out.push(29);
            out.extend_from_slice(&v.to_be_bytes());
        }
    }
}

/// A DICT operand, an integer where it is one.
fn real(out: &mut Vec<u8>, v: f32) {
    if v.fract() == 0.0 && v.abs() < 1e6 {
        return int(out, v as i32);
    }
    out.push(30);
    let mut nibbles: Vec<u8> = format!("{v}").bytes().map(|b| match b {
        b'.' => 10,
        b'-' => 14,
        b => b - b'0',
    }).collect();
    nibbles.push(15);
    if nibbles.len() % 2 == 1 {
        nibbles.push(15);
    }
    out.extend(nibbles.chunks(2).map(|n| n[0] << 4 | n[1]));
}

fn index(out: &mut Vec<u8>, items: &[&[u8]]) {
    out.extend_from_slice(&(items.len() as u16).to_be_bytes());
    if items.is_empty() {
        return;
    }
    let total: usize = items.iter().map(|i| i.len()).sum::<usize>() + 1;
    let size = (4 - (total as u32).leading_zeros() / 8).max(1) as usize;
    out.push(size as u8);
    let mut off = 1u32;
    out.extend_from_slice(&off.to_be_bytes()[4 - size..]);
    for i in items {
        off += i.len() as u32;
        out.extend_from_slice(&off.to_be_bytes()[4 - size..]);
    }
    items.iter().for_each(|i| out.extend_from_slice(i));
}

/// One font of the FDArray.
struct Fd {
    /// The Private DICT without its Subrs operator.
    private: Vec<u8>,
    subrs: Vec<u8>,
}

/// Puts a CID-keyed font together, in which CIDs are glyph indices.
fn assemble(name: &str, matrix: [f32; 6], bbox: [f32; 4], gsubrs: &[u8], glyphs: &[&[u8]], fds: &[Fd], select: &[u8]) -> Vec<u8> {
    let n = glyphs.len();
    let mut out = vec![1, 0, 4, 4];
    index(&mut out, &[name.as_bytes()]);
    let top = |charset: usize, sel: usize, chars: usize, fda: usize| {
        let mut t = Vec::new();
        int(&mut t, 391);
        int(&mut t, 392);
        int(&mut t, 0);
        t.extend_from_slice(&[12, 30]);
        if matrix != super::DEFAULT_FONT_MATRIX {
            matrix.iter().for_each(|&v| real(&mut t, v));
            t.extend_from_slice(&[12, 7]);
        }
        bbox.iter().for_each(|&v| int(&mut t, v as i32));
        t.push(5);
        int5(&mut t, n);
        t.extend_from_slice(&[12, 34]);
        int5(&mut t, charset);
        t.push(15);
        int5(&mut t, sel);
        t.extend_from_slice(&[12, 37]);
        int5(&mut t, chars);
        t.push(17);
        int5(&mut t, fda);
        t.extend_from_slice(&[12, 36]);
        t
    };
    // The strings and global subroutines follow the top DICT, whose size
    // does not depend on the offsets in it.
    let mut rest = Vec::new();
    index(&mut rest, &[b"Adobe", b"Identity"]);
    rest.extend_from_slice(gsubrs);
    let mut probe = Vec::new();
    index(&mut probe, &[&top(0, 0, 0, 0)]);
    let base = out.len() + probe.len();
    let charset = base + rest.len();
    // Glyphs 1.. have the CIDs 1..
    if n > 1 {
        rest.push(2);
        rest.extend_from_slice(&1u16.to_be_bytes());
        rest.extend_from_slice(&(n as u16 - 2).to_be_bytes());
    } else {
        rest.push(0);
    }
    let sel = base + rest.len();
    let mut ranges: Vec<(u16, u8)> = Vec::new();
    for (g, &fd) in select.iter().enumerate() {
        if ranges.last().map_or(true, |r| r.1 != fd) {
            ranges.push((g as u16, fd));
        }
    }
    rest.push(3);
    rest.extend_from_slice(&(ranges.len() as u16).to_be_bytes());
    for (g, fd) in ranges {
        rest.extend_from_slice(&g.to_be_bytes());
        rest.push(fd);
    }
    rest.extend_from_slice(&(n as u16).to_be_bytes());
    let chars = base + rest.len();
    index(&mut rest, glyphs);
    let mut dicts = Vec::new();
    for fd in fds {
        let at = base + rest.len();
        let mut p = fd.private.clone();
        if !fd.subrs.is_empty() {
            let size = p.len() + 6;
            int5(&mut p, size);
            p.push(19);
        }
        rest.extend_from_slice(&p);
        rest.extend_from_slice(&fd.subrs);
        let mut d = Vec::new();
        int5(&mut d, p.len());
        int5(&mut d, at);
        d.push(18);
        dicts.push(d);
    }
    let fda = base + rest.len();
    index(&mut rest, &dicts.iter().map(|d| &d[..]).collect::<Vec<_>>());
    index(&mut out, &[&top(charset, sel, chars, fda)]);
    out.extend_from_slice(&rest);
    out
}

/// A DICT without the given one-byte operator.
fn without(d: &[u8], drop: u8) -> Vec<u8> {
    let mut out = Vec::with_capacity(d.len());
    let (mut start, mut i) = (0, 0);
    while i < d.len() {
        match d[i] {
            28 => i += 3,
            29 => i += 5,
            30 => {
                i += 1;
                while i < d.len() && d[i] & 15 != 15 && d[i] >> 4 != 15 {
                    i += 1;
                }
                i += 1;
            }
            247..=254 => i += 2,
            32..=246 => i += 1,
            op => {
                i += if op == 12 { 2 } else { 1 };
                if op != drop {
                    out.extend_from_slice(d.get(start..i).unwrap_or(&[]));
                }
                start = i;
            }
        }
    }
    out
}

impl CffFont {
    /// A CID-keyed font whose glyph `i` is this font's glyph `gids[i]`
    /// (none: an empty glyph). `None` when its charstrings cannot be taken
    /// over as they are.
    pub(crate) fn subset(&self, name: &str, gids: &[Option<u16>], bbox: [f32; 4]) -> Option<Vec<u8>> {
        if self.charstring_type != 2 || self.privates.iter().any(|p| p.xform.is_some()) {
            return None;
        }
        let d: &[u8] = &self.data;
        let fd_of = |g: u16| (self.fd_select.get(g as usize).copied().unwrap_or(0) as usize).min(self.privates.len() - 1);
        // FDs in use, in the order they come.
        let mut fds: Vec<usize> = Vec::new();
        let mut uses: Vec<Uses> = Vec::new();
        let mut select = Vec::with_capacity(gids.len());
        let mut glyphs: Vec<&[u8]> = Vec::with_capacity(gids.len());
        for g in gids {
            let Some(g) = g else {
                glyphs.push(&[14]);
                select.push(select.last().copied().unwrap_or(0));
                continue;
            };
            let fd = fd_of(*g);
            let k = fds.iter().position(|&f| f == fd).unwrap_or_else(|| {
                fds.push(fd);
                uses.push(Uses::default());
                fds.len() - 1
            });
            select.push(k as u8);
            glyphs.push(self.charstrings.get(d, *g as u32)?);
            let mut sink = NullSink;
            let mut t = T2::new(self, &mut sink, false);
            t.uses = Some(&mut uses[k]);
            t.glyph(*g, 0.0, 0.0).ok()?;
        }
        if uses.iter().any(|u| u.seac) {
            return None;
        }
        if fds.is_empty() {
            fds.push(0);
            uses.push(Uses::default());
        }
        // Subroutines keep their numbers; those not called become empty.
        let subrs = |idx: &super::Index, used: &dyn Fn(u32) -> bool| {
            let items: Vec<&[u8]> = (0..idx.count).map(|i| if used(i) { idx.get(d, i).unwrap_or(&[11]) } else { &[11] }).collect();
            let mut v = Vec::new();
            index(&mut v, &items);
            v
        };
        let gsubrs = if uses.iter().all(|u| u.global.is_empty()) { vec![0, 0] } else { subrs(&self.gsubrs, &|i| uses.iter().any(|u| u.global.contains(&i))) };
        let fonts: Vec<Fd> = fds
            .iter()
            .zip(&uses)
            .map(|(&f, u)| {
                let p: &Private = &self.privates[f];
                Fd {
                    private: without(d.get(p.dict.0..p.dict.1).unwrap_or(&[]), 19),
                    subrs: if u.local.is_empty() { Vec::new() } else { subrs(&p.subrs, &|i| u.local.contains(&i)) },
                }
            })
            .collect();
        Some(assemble(name, self.font_matrix, bbox, &gsubrs, &glyphs, &fonts, &select))
    }
}

impl CffFont {
    /// This font with the glyphs and subroutines that are not used made
    /// empty. All stays in its place; what is empty takes no room once it
    /// is compressed.
    pub(crate) fn thin(&self, used: &std::collections::HashSet<u32>) -> Option<Vec<u8>> {
        if self.charstring_type != 2 {
            return None;
        }
        let d: &[u8] = &self.data;
        let mut uses: Vec<Uses> = (0..self.privates.len()).map(|_| Uses::default()).collect();
        let kept = |g: u32| g == 0 || used.contains(&g);
        for g in (0..self.charstrings.count).filter(|g| kept(*g)) {
            let fd = (self.fd_select.get(g as usize).copied().unwrap_or(0) as usize).min(self.privates.len() - 1);
            let mut sink = NullSink;
            let mut t = T2::new(self, &mut sink, false);
            t.uses = Some(&mut uses[fd]);
            t.glyph(g as u16, 0.0, 0.0).ok()?;
        }
        // Accents and their letters are named by another number.
        if uses.iter().any(|u| u.seac) {
            return None;
        }
        let mut out = d.to_vec();
        let mut empty = |idx: &super::Index, used: &dyn Fn(u32) -> bool, with: u8| {
            for i in (0..idx.count).filter(|i| !used(*i)) {
                if let Some(s) = idx.get(d, i) {
                    let at = s.as_ptr() as usize - d.as_ptr() as usize;
                    out[at..at + s.len()].fill(with);
                }
            }
        };
        empty(&self.charstrings, &kept, 14);
        empty(&self.gsubrs, &|i| uses.iter().any(|u| u.global.contains(&i)), 11);
        for p in &self.privates {
            // Those that other parts of the font share stay.
            let shared = |i: u32| self.privates.iter().zip(&uses).any(|(q, u)| q.subrs.offsets == p.subrs.offsets && u.local.contains(&i));
            empty(&p.subrs, &shared, 11);
        }
        Some(out)
    }
}

/// A CID-keyed font of glyphs given by their advances and outlines, in
/// units that `matrix` maps to the em.
pub(crate) fn cff_from_outlines(name: &str, matrix: [f32; 6], bbox: [f32; 4], glyphs: &[(f32, Path)]) -> Vec<u8> {
    let chars: Vec<Vec<u8>> = glyphs.iter().map(|(w, p)| charstring(*w, p)).collect();
    let refs: Vec<&[u8]> = chars.iter().map(|c| &c[..]).collect();
    // A Private DICT that only says that widths are given in full.
    let fd = Fd { private: vec![139, 20, 139, 21], subrs: Vec::new() };
    assemble(name, matrix, bbox, &[0, 0], &refs, &[fd], &vec![0; glyphs.len()])
}

fn num(out: &mut Vec<u8>, v: i32) {
    // In 1/65536 units.
    if v & 0xFFFF == 0 {
        let i = v >> 16;
        match i {
            -1131..=1131 => int(out, i),
            _ => {
                out.push(28);
                out.extend_from_slice(&(i as i16).to_be_bytes());
            }
        }
    } else {
        out.push(255);
        out.extend_from_slice(&v.to_be_bytes());
    }
}

fn charstring(width: f32, p: &Path) -> Vec<u8> {
    let fix = |v: f32| ((v as f64 * 8.0).round() as i64 * 8192).clamp(i32::MIN as i64, i32::MAX as i64) as i32;
    let mut out = Vec::new();
    num(&mut out, fix(width));
    let (mut x, mut y) = (0i32, 0i32);
    let mut i = 0;
    for v in &p.verbs {
        let mut to = |out: &mut Vec<u8>, px: f32, py: f32| {
            let (nx, ny) = (fix(px), fix(py));
            num(out, nx.wrapping_sub(x));
            num(out, ny.wrapping_sub(y));
            (x, y) = (nx, ny);
        };
        match v {
            Verb::Move => {
                to(&mut out, p.pts[i].x, p.pts[i].y);
                out.push(21);
                i += 1;
            }
            Verb::Line => {
                to(&mut out, p.pts[i].x, p.pts[i].y);
                out.push(5);
                i += 1;
            }
            Verb::Quad => {
                let (a, b, c) = (p.pts[i - 1], p.pts[i], p.pts[i + 1]);
                to(&mut out, a.x + (b.x - a.x) * 2.0 / 3.0, a.y + (b.y - a.y) * 2.0 / 3.0);
                to(&mut out, c.x + (b.x - c.x) * 2.0 / 3.0, c.y + (b.y - c.y) * 2.0 / 3.0);
                to(&mut out, c.x, c.y);
                out.push(8);
                i += 2;
            }
            Verb::Cubic => {
                for k in 0..3 {
                    to(&mut out, p.pts[i + k].x, p.pts[i + k].y);
                }
                out.push(8);
                i += 3;
            }
            Verb::Close => {}
        }
    }
    out.push(14);
    out
}
