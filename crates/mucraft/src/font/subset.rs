//! Font programs to embed: the glyphs a document uses, renumbered.

use super::cff::cff_from_outlines;
use super::sfnt::SfntFont;
use crate::raster::path::Path;
use crate::render::font::FontProgram;
use std::collections::{HashMap, HashSet};

/// A font program for a PDF's CIDFont, in which CIDs are glyph indices.
pub enum FontFile {
    /// For `FontFile2` and a CIDFontType2.
    TrueType(Vec<u8>),
    /// For `FontFile3` (CIDFontType0C) and a CIDFontType0.
    Cff(Vec<u8>),
}

/// A font whose glyph `i` is the glyph `gids[i]` of `prog` (none: an empty
/// glyph). The first should be the font's glyph 0.
pub fn subset(prog: &FontProgram, name: &str, gids: &[Option<u32>]) -> FontFile {
    let bbox = match prog {
        FontProgram::Sfnt(s) | FontProgram::OpenTypeCff(s, _) => s.bbox().map(|v| v as f32),
        _ => [0.0; 4],
    };
    let small: Vec<Option<u16>> = gids.iter().map(|g| g.and_then(|g| u16::try_from(g).ok())).collect();
    match prog {
        FontProgram::Sfnt(s) if s.has_glyf() => {
            if let Some(d) = truetype(s, &small) {
                return FontFile::TrueType(d);
            }
        }
        FontProgram::OpenTypeCff(_, c) | FontProgram::Cff(c) => {
            if let Some(d) = c.subset(name, &small, bbox) {
                return FontFile::Cff(d);
            }
        }
        _ => {}
    }
    let glyphs: Vec<(f32, Path)> = gids
        .iter()
        .map(|g| {
            let mut p = Path::new();
            let Some(g) = g else { return (0.0, p) };
            prog.glyph_outline(*g, &mut p);
            (prog.advance(*g).unwrap_or(0.0), p)
        })
        .collect();
    let m = prog.matrix();
    FontFile::Cff(cff_from_outlines(name, [m.a, m.b, m.c, m.d, m.e, m.f], bbox, &glyphs))
}

/// The font with the glyphs that are used only; all keep their numbers.
/// Nothing when it has no others, or is of a kind that stays as it is.
pub fn thin(prog: &FontProgram, used: &HashSet<u32>) -> Option<Vec<u8>> {
    match prog {
        FontProgram::Sfnt(s) if s.has_glyf() => thin_truetype(s, used),
        FontProgram::Cff(c) => c.thin(used),
        _ => None,
    }
}

fn thin_truetype(s: &SfntFont, used: &HashSet<u32>) -> Option<Vec<u8>> {
    let (glyf, loca, head, hhea, maxp) = (s.table(b"glyf")?, s.table(b"loca")?, s.table(b"head")?, s.table(b"hhea")?, s.table(b"maxp")?);
    let long = u16_at(head, 50)? != 0;
    let count = u16_at(maxp, 4)? as usize;
    let glyph = |g: usize| -> &[u8] {
        let r = if long { u32_at(loca, g * 4).zip(u32_at(loca, g * 4 + 4)) } else { u16_at(loca, g * 2).zip(u16_at(loca, g * 2 + 2)).map(|(a, b)| (a as usize * 2, b as usize * 2)) };
        r.and_then(|(a, b)| glyf.get(a..b.min(glyf.len()))).unwrap_or(&[])
    };
    let mut keep = vec![false; count];
    let mut next: Vec<usize> = used.iter().map(|g| *g as usize).chain([0]).collect();
    while let Some(g) = next.pop() {
        match keep.get_mut(g) {
            Some(k) if !*k => *k = true,
            _ => continue,
        }
        let d = glyph(g);
        if d.len() <= 10 || d[0] & 0x80 == 0 {
            continue;
        }
        // The parts of a composite glyph.
        let mut p = 10;
        while let (Some(flags), Some(part)) = (u16_at(d, p), u16_at(d, p + 2)) {
            next.push(part as usize);
            p += 4 + if flags & 1 != 0 { 4 } else { 2 };
            p += if flags & 8 != 0 { 2 } else if flags & 0x40 != 0 { 4 } else if flags & 0x80 != 0 { 8 } else { 0 };
            if flags & 0x20 == 0 {
                break;
            }
        }
    }
    let (mut out, mut offs) = (Vec::new(), vec![0u32]);
    for (g, k) in keep.iter().enumerate() {
        if *k {
            out.extend_from_slice(glyph(g));
            out.resize(out.len().next_multiple_of(4), 0);
        }
        offs.push(out.len() as u32);
    }
    let mut metrics = s.table(b"hmtx").unwrap_or(&[]).to_vec();
    let full = u16_at(hhea, 34)?.max(1) as usize;
    for (g, _) in keep.iter().enumerate().filter(|(_, k)| !**k) {
        // The last full one counts for all that follow.
        let r = if g + 1 < full { g * 4..g * 4 + 4 } else if g >= full { full * 4 + (g - full) * 2..full * 4 + (g - full) * 2 + 2 } else { continue };
        if let Some(d) = metrics.get_mut(r) {
            d.fill(0);
        }
    }
    let short = out.len() < 0x2_0000;
    let mut h = head.get(..54)?.to_vec();
    h[8..12].fill(0);
    h[50..52].copy_from_slice(&[0, !short as u8]);
    let loca = if short { offs.iter().flat_map(|o| ((o / 2) as u16).to_be_bytes()).collect() } else { offs.iter().flat_map(|o| o.to_be_bytes()).collect() };
    let mut tables: Vec<(&[u8; 4], Vec<u8>)> = vec![(b"glyf", out), (b"head", h), (b"hmtx", metrics), (b"loca", loca)];
    // What readers of PDF look at.
    for t in [b"OS/2", b"cmap", b"cvt ", b"fpgm", b"hhea", b"maxp", b"post", b"prep"] {
        if let Some(d) = s.table(t) {
            tables.push((t, d.to_vec()));
        }
    }
    tables.sort_by_key(|t| *t.0);
    Some(sfnt(&tables))
}

fn u16_at(d: &[u8], p: usize) -> Option<u16> {
    d.get(p..p + 2).map(|b| u16::from_be_bytes([b[0], b[1]]))
}

fn u32_at(d: &[u8], p: usize) -> Option<usize> {
    d.get(p..p + 4).map(|b| u32::from_be_bytes([b[0], b[1], b[2], b[3]]) as usize)
}

fn truetype(s: &SfntFont, gids: &[Option<u16>]) -> Option<Vec<u8>> {
    let (glyf, loca, head, hhea, maxp) = (s.table(b"glyf")?, s.table(b"loca")?, s.table(b"head")?, s.table(b"hhea")?, s.table(b"maxp")?);
    let hmtx = s.table(b"hmtx").unwrap_or(&[]);
    let long = u16_at(head, 50)? != 0;
    let glyph = |g: u16| -> &[u8] {
        let g = g as usize;
        let r = if long { u32_at(loca, g * 4).zip(u32_at(loca, g * 4 + 4)) } else { u16_at(loca, g * 2).zip(u16_at(loca, g * 2 + 2)).map(|(a, b)| (a as usize * 2, b as usize * 2)) };
        r.and_then(|(a, b)| glyf.get(a..b.min(glyf.len()))).unwrap_or(&[])
    };
    let metrics = u16_at(hhea, 34)?.max(1) as usize;
    let metric = |g: u16| -> [u8; 4] {
        let g = g as usize;
        let adv = hmtx.get(g.min(metrics - 1) * 4..).and_then(|d| d.get(..2)).unwrap_or(&[0, 0]);
        let lsb = if g < metrics { hmtx.get(g * 4 + 2..g * 4 + 4) } else { hmtx.get(metrics * 4 + (g - metrics) * 2..).and_then(|d| d.get(..2)) }.unwrap_or(&[0, 0]);
        [adv[0], adv[1], lsb[0], lsb[1]]
    };
    let mut all = gids.to_vec();
    // Parts of composite glyphs come after the ones asked for.
    let mut index: HashMap<u16, u16> = HashMap::new();
    for (i, g) in gids.iter().enumerate() {
        if let Some(g) = g {
            index.entry(*g).or_insert(i as u16);
        }
    }
    let (mut out, mut offs) = (Vec::new(), vec![0u32]);
    let mut i = 0;
    while i < all.len() {
        if let Some(g) = all[i] {
            let start = out.len();
            out.extend_from_slice(glyph(g));
            let d = &mut out[start..];
            if d.len() > 10 && d[0] & 0x80 != 0 {
                let mut p = 10;
                while let (Some(flags), Some(part)) = (u16_at(d, p), u16_at(d, p + 2)) {
                    let n = *index.entry(part).or_insert_with(|| {
                        all.push(Some(part));
                        (all.len() - 1) as u16
                    });
                    d[p + 2..p + 4].copy_from_slice(&n.to_be_bytes());
                    p += 4 + if flags & 1 != 0 { 4 } else { 2 };
                    p += match flags {
                        f if f & 8 != 0 => 2,
                        f if f & 0x40 != 0 => 4,
                        f if f & 0x80 != 0 => 8,
                        _ => 0,
                    };
                    if flags & 0x20 == 0 {
                        break;
                    }
                }
            }
            while out.len() % 4 != 0 {
                out.push(0);
            }
        }
        offs.push(out.len() as u32);
        i += 1;
        if all.len() > 0xFFFE {
            return None;
        }
    }
    let n = all.len() as u16;
    let mut tables: Vec<(&[u8; 4], Vec<u8>)> = Vec::new();
    for t in [b"cvt ", b"fpgm"] {
        if let Some(d) = s.table(t) {
            tables.push((t, d.to_vec()));
        }
    }
    let short = out.len() < 0x2_0000;
    tables.push((b"glyf", out));
    let mut h = head.get(..54)?.to_vec();
    h[8..12].fill(0);
    h[50..52].copy_from_slice(&[0, !short as u8]);
    tables.push((b"head", h));
    let mut h = hhea.get(..36)?.to_vec();
    h[34..36].copy_from_slice(&n.to_be_bytes());
    tables.push((b"hhea", h));
    tables.push((b"hmtx", all.iter().flat_map(|g| g.map_or([0; 4], metric)).collect()));
    tables.push((b"loca", if short { offs.iter().flat_map(|o| ((o / 2) as u16).to_be_bytes()).collect() } else { offs.iter().flat_map(|o| o.to_be_bytes()).collect() }));
    let mut m = maxp.to_vec();
    m.get_mut(4..6)?.copy_from_slice(&n.to_be_bytes());
    tables.push((b"maxp", m));
    if let Some(d) = s.table(b"prep") {
        tables.push((b"prep", d.to_vec()));
    }
    Some(sfnt(&tables))
}

/// An sfnt file of the given tables, which are in the order of their tags.
fn sfnt(tables: &[(&[u8; 4], Vec<u8>)]) -> Vec<u8> {
    let sum = |d: &[u8]| d.chunks(4).fold(0u32, |s, c| s.wrapping_add(c.iter().enumerate().fold(0, |v, (i, &b)| v | (b as u32) << (24 - 8 * i))));
    let n = tables.len() as u16;
    let log = 15 - n.leading_zeros() as u16;
    let mut out = vec![0, 1, 0, 0];
    for v in [n, 16 << log, log, n * 16 - (16 << log)] {
        out.extend_from_slice(&v.to_be_bytes());
    }
    let mut at = 12 + 16 * tables.len();
    for (tag, d) in tables {
        out.extend_from_slice(*tag);
        for v in [sum(d), at as u32, d.len() as u32] {
            out.extend_from_slice(&v.to_be_bytes());
        }
        at += d.len().next_multiple_of(4);
    }
    let mut head = 0;
    for (tag, d) in tables {
        if *tag == b"head" {
            head = out.len();
        }
        out.extend_from_slice(d);
        out.resize(out.len().next_multiple_of(4), 0);
    }
    let adjust = 0xB1B0_AFBAu32.wrapping_sub(sum(&out));
    if let Some(d) = out.get_mut(head + 8..head + 12) {
        d.copy_from_slice(&adjust.to_be_bytes());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::font::cff::CffFont;

    fn shapes() -> Vec<(f32, Path)> {
        let mut a = Path::new();
        a.move_to(10.0, 0.0);
        a.line_to(510.5, 0.0);
        a.curve_to(600.0, 100.0, 1500.0, 2200.0, 10.0, 700.0);
        a.close();
        vec![(500.0, Path::new()), (612.25, a)]
    }

    #[test]
    fn outlines_become_a_font_that_can_be_subset_again() {
        let m = [0.001, 0.0, 0.0, 0.001, 0.0, 0.0];
        let d = cff_from_outlines("Test", m, [0.0; 4], &shapes());
        let f = CffFont::parse(d.into()).unwrap();
        assert!(f.is_cid());
        let check = |f: &CffFont, g: u16| {
            assert_eq!(f.advance_width(g), Some(612.25));
            let mut p = Path::new();
            assert!(f.glyph_outline(g, &mut p));
            assert_eq!(p.pts[..4], shapes()[1].1.pts[..4]);
        };
        check(&f, 1);
        let d = f.subset("Again", &[Some(0), None, Some(1), Some(1)], [0.0; 4]).unwrap();
        let f = CffFont::parse(d.into()).unwrap();
        assert_eq!(f.num_glyphs(), 4);
        check(&f, 2);
        check(&f, 3);
        assert_eq!(f.gid_for_cid(3), Some(3));
    }

    #[test]
    fn system_fonts_keep_their_glyphs() {
        for prog in ["LiberationSans-Regular.ttf", "DejaVuSans.ttf", "C059-Roman.otf", "C059-Roman.t1", "NimbusSans-Regular.t1"] {
            let Some(d) = crate::render::fontsub::find_file(prog).and_then(|p| std::fs::read(p).ok()) else { continue };
            let Some(f) = FontProgram::from_file_bytes(d) else { continue };
            let chars = "Aé€ЖÄ";
            let gids: Vec<Option<u32>> = std::iter::once(Some(0)).chain(chars.chars().map(|c| f.lookup_unicode(c as u32))).collect();
            let new = match subset(&f, "AAAAAA+Test", &gids) {
                FontFile::TrueType(d) => FontProgram::from_file_bytes(d).unwrap(),
                FontFile::Cff(d) => FontProgram::Cff(CffFont::parse(d.into()).unwrap()),
            };
            for (i, g) in gids.iter().enumerate() {
                let Some(g) = g else { continue };
                assert_eq!(new.advance(i as u32).unwrap(), f.advance(*g).unwrap(), "{prog} {i}");
                let (mut a, mut b) = (Path::new(), Path::new());
                f.glyph_outline(*g, &mut a);
                new.glyph_outline(i as u32, &mut b);
                // Made from outlines, closing lines may be left out.
                if matches!(f, FontProgram::Type1(_)) {
                    assert_eq!(a.bounds(), b.bounds(), "{prog} {i}");
                } else {
                    assert_eq!(a.pts, b.pts, "{prog} {i}");
                }
            }
        }
    }
}
