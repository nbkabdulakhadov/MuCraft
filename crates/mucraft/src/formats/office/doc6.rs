//! Word 6 and Word 95 documents: their formatting is rewritten with the
//! property codes of Word 97, and [`super::doc`] does the rest.

use super::doc::{fkp, Font, Parts, Piece, Span, Style, HEADERS};
use super::escher::{u16_at, u32_at};
use crate::error::{Error, Result};

/// Size of a property's operand: with its length in the first byte, or in
/// the first two.
enum Size {
    Fixed(usize),
    Byte,
    Word,
}

/// The size of a property, and what Word 97 calls it.
fn known(op: u8) -> Option<(Size, u16)> {
    use Size::*;
    Some(match op {
        2 => (Fixed(2), 0),
        3 => (Byte, 0),
        4 => (Fixed(1), 0),
        5 => (Fixed(1), 0x2403),
        6 => (Fixed(1), 0),
        7 => (Fixed(1), 0x2405),
        8 => (Fixed(1), 0x2406),
        9 => (Fixed(1), 0x2407),
        10 | 11 => (Fixed(1), 0),
        12 => (Byte, 0xC63E),
        13 => (Fixed(1), 0x2602),
        14 => (Fixed(1), 0),
        15 => (Byte, 0xC60D),
        16 => (Fixed(2), 0x840E),
        17 => (Fixed(2), 0x840F),
        18 => (Fixed(2), 0x4610),
        19 => (Fixed(2), 0x8411),
        20 => (Fixed(4), 0x6412),
        21 => (Fixed(2), 0xA413),
        22 => (Fixed(2), 0xA414),
        23 => (Byte, 0xC615),
        24 => (Fixed(1), 0x2416),
        25 => (Fixed(1), 0x2417),
        26 => (Fixed(2), 0x8418),
        27 => (Fixed(2), 0x8419),
        28 => (Fixed(2), 0x841A),
        29 => (Fixed(1), 0x261B),
        30..=36 => (Fixed(2), 0),
        37 => (Fixed(1), 0x2423),
        // Borders, in an older form.
        38..=42 => (Fixed(2), 0x6424 + op as u16 - 38),
        43 => (Fixed(2), 0),
        44 => (Fixed(1), 0),
        45 => (Fixed(2), 0x442B),
        46 => (Fixed(2), 0x442C),
        47 => (Fixed(2), 0x442D),
        48 => (Fixed(2), 0x842E),
        49 => (Fixed(2), 0x842F),
        50 => (Fixed(1), 0),
        51 => (Fixed(1), 0x2431),
        52 => (Byte, 0),
        65 => (Fixed(1), 0x0800),
        66 => (Fixed(1), 0x0801),
        67 => (Fixed(1), 0),
        68 => (Byte, 0x6A03),
        69 => (Fixed(2), 0),
        70 => (Fixed(4), 0),
        71 => (Fixed(1), 0x0806),
        72 => (Fixed(2), 0),
        73 => (Fixed(3), 0),
        74 => (Byte, 0x6A09),
        75 => (Fixed(1), 0x080A),
        80 => (Fixed(2), 0x4A30),
        81 | 82 => (Byte, 0),
        83 => (Fixed(0), 0x2A33),
        85..=92 => (Fixed(1), 0x0835 + op as u16 - 85),
        93 => (Fixed(2), 0x4A4F),
        94 => (Fixed(1), 0x2A3E),
        95 => (Fixed(3), 0),
        96 => (Fixed(2), 0x8840),
        97 => (Fixed(2), 0),
        98 => (Fixed(1), 0x2A42),
        99 => (Fixed(2), 0x4A43),
        100 => (Fixed(1), 0),
        101 => (Fixed(2), 0x4845),
        102 => (Fixed(1), 0),
        103 | 105 | 106 | 108 => (Byte, 0),
        104 => (Fixed(1), 0x2A48),
        107 | 109 | 110 => (Fixed(2), 0),
        117 => (Fixed(1), 0x0855),
        118 => (Fixed(1), 0),
        119 => (Fixed(1), 0),
        120 => (Byte, 0),
        121..=124 => (Fixed(2), 0),
        131 | 132 => (Fixed(1), 0),
        133 => (Byte, 0),
        136 => (Fixed(3), 0xF203),
        137 => (Fixed(3), 0xF204),
        138 => (Fixed(1), 0x3005),
        139 => (Fixed(1), 0),
        140 | 141 => (Fixed(2), 0),
        142 => (Fixed(1), 0x3009),
        143 => (Fixed(1), 0x300A),
        144 => (Fixed(2), 0x500B),
        145 => (Fixed(2), 0x900C),
        146 => (Fixed(1), 0),
        147 => (Fixed(1), 0x300E),
        148 | 149 => (Fixed(2), 0),
        150 => (Fixed(1), 0x3011),
        151 | 152 => (Fixed(1), 0),
        153 => (Fixed(1), HEADERS),
        154 | 155 => (Fixed(2), 0),
        156 => (Fixed(2), 0xB017),
        157 => (Fixed(2), 0xB018),
        158 => (Fixed(1), 0x3019),
        159 => (Fixed(1), 0x301A),
        160 => (Fixed(2), 0),
        161 => (Fixed(2), 0x501C),
        162 => (Fixed(1), 0),
        164..=167 => (Fixed(2), 0xB01F + op as u16 - 164),
        168 => (Fixed(2), 0x9023),
        169 => (Fixed(2), 0x9024),
        170 => (Fixed(2), 0xB025),
        171 => (Fixed(2), 0),
        182 => (Fixed(2), 0x5400),
        183 => (Fixed(2), 0x9601),
        184 => (Fixed(2), 0x9602),
        185 => (Fixed(1), 0x3403),
        186 => (Fixed(1), 0x3404),
        187 => (Fixed(12), 0xD605),
        188 => (Word, 0),
        189 => (Fixed(2), 0x9407),
        190 => (Word, 0xD608),
        191 => (Byte, 0xD609),
        192 => (Fixed(4), 0),
        193 => (Fixed(5), 0xD620),
        194 => (Fixed(4), 0x7621),
        195 => (Fixed(2), 0x5622),
        196 => (Fixed(4), 0x7623),
        197 => (Fixed(2), 0x5624),
        198 => (Fixed(2), 0),
        199 => (Fixed(5), 0),
        200 => (Fixed(4), 0),
        _ => return None,
    })
}

/// A border of two bytes as one of four.
fn border(v: u16) -> [u8; 4] {
    let (width, kind) = ((v & 7) as u8, v >> 3 & 3);
    let ico = (v >> 6 & 31) as u8;
    let kind = match (kind, width) {
        (0, _) => return [0; 4],
        (_, 6) => 6,
        (_, 7) => 7,
        (3, _) => 3,
        _ => 1,
    };
    [if width >= 6 { 4 } else { (width * 6).max(2) }, kind, ico, (v >> 11) as u8]
}

/// A list of properties in the codes of Word 97.
fn translate(g: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(g.len() * 2);
    let mut p = 0;
    while let Some(&op) = g.get(p) {
        p += 1;
        if op == 0 {
            continue;
        }
        let Some((size, new)) = known(op) else { break };
        let n = match size {
            Size::Fixed(n) => n,
            // Tabs with more than a byte can count say so.
            Size::Byte if op == 23 && g.get(p) == Some(&255) => {
                let del = g.get(p + 1).map_or(0, |n| *n as usize);
                3 + 4 * del + 3 * g.get(p + 2 + 4 * del).map_or(0, |n| *n as usize)
            }
            Size::Byte => 1 + g.get(p).map_or(0, |n| *n as usize),
            Size::Word => 1 + u16_at(g, p) as usize,
        };
        let Some(v) = g.get(p..p + n) else { break };
        p += n;
        if new == 0 {
            continue;
        }
        out.extend_from_slice(&new.to_le_bytes());
        match op {
            38..=42 => out.extend(border(u16_at(v, 0))),
            68 => out.extend(v.get(1..5).unwrap_or(&[0; 4])),
            74 => {
                // Font and character, the latter in a byte or two.
                out.extend([v.get(1).copied().unwrap_or(0), v.get(2).copied().unwrap_or(0), v.get(3).copied().unwrap_or(0), v.get(4).copied().unwrap_or(0)]);
            }
            83 => out.push(0),
            187 => {
                out.push(24);
                (0..6).for_each(|i| out.extend(border(u16_at(v, 2 * i))));
            }
            190 => {
                let cells = v.get(2).map_or(0, |n| *n as usize);
                let edges = 2 * (cells + 1);
                let mut t = vec![cells as u8];
                t.extend_from_slice(v.get(3..3 + edges).unwrap_or(&[]));
                t.resize(1 + edges, 0);
                for i in 0..cells {
                    let c = v.get(3 + edges + 10 * i..).filter(|c| c.len() >= 10).unwrap_or(&[0; 10]);
                    t.extend([c[0] & 3, 0, 0, 0]);
                    (0..4).for_each(|k| t.extend(border(u16_at(c, 2 + 2 * k))));
                }
                out.extend_from_slice(&(t.len() as u16 + 1).to_le_bytes());
                out.extend(t);
            }
            193 => {
                out.extend([7, v[0], v[1], v[2]]);
                out.extend(border(u16_at(v, 3)));
            }
            _ => out.extend_from_slice(v),
        }
    }
    out
}

/// The code page of a language.
fn page_of(lid: u16) -> u16 {
    match lid & 0x3FF {
        0x1A => if matches!(lid, 0x0C1A | 0x1C1A) { 1251 } else { 1250 },
        0x02 | 0x19 | 0x22 | 0x23 | 0x2F | 0x3F | 0x40 | 0x44 | 0x50 => 1251,
        0x05 | 0x0E | 0x15 | 0x18 | 0x1B | 0x1C | 0x24 => 1250,
        0x08 => 1253,
        0x1F => 1254,
        0x0D => 1255,
        0x01 | 0x20 | 0x29 => 1256,
        0x25..=0x27 => 1257,
        0x2A => 1258,
        0x1E => 874,
        0x11 => 932,
        0x12 => 949,
        0x04 => if matches!(lid, 0x0804 | 0x1004) { 936 } else { 950 },
        _ => 1252,
    }
}

pub fn parts(main: Vec<u8>) -> Result<Parts> {
    let magic = u16_at(&main, 0);
    let version = u16_at(&main, 2);
    if !(matches!(magic, 0xA5DC | 0xA5EC | 0xA697..=0xA699) && (100..=105).contains(&version) || magic == 0xA5DC) || main.len() < 0x200 {
        return Err(Error::Unsupported("this version of Word".into()));
    }
    let flags = u16_at(&main, 10);
    if flags & 0x100 != 0 {
        return Err(Error::Unsupported("this Word document is encrypted".into()));
    }
    let places: Vec<(usize, usize)> = (0..80).map(|i| (u32_at(&main, 0x58 + 8 * i) as usize, u32_at(&main, 0x5C + 8 * i) as usize)).collect();
    let counts = std::array::from_fn(|i| u32_at(&main, 0x34 + 4 * i).min(1 << 28));
    let wide = flags & 0x1000 != 0;
    let mac = u16_at(&main, 0x14) == 0x100;
    let mut p = Parts { counts, places, old: true, page: if mac { 10000 } else { page_of(u16_at(&main, 6)) }, ..Parts::default() };
    let fc_min = u32_at(&main, 24) as usize;
    let at = |i: usize| {
        let (a, n) = p.places[i];
        main.get(a..a.saturating_add(n).min(main.len())).unwrap_or(&[])
    };
    p.facing = at(31).first().is_some_and(|b| b & 1 != 0);
    p.add_spaces = true;
    p.split_breaks = true;
    // Fast-saved files have their text in pieces.
    let clx = at(33);
    let mut pieces: Vec<Piece> = Vec::new();
    if flags & 4 != 0 {
        let mut q = 0;
        while clx.get(q) == Some(&1) {
            q += 3 + u16_at(clx, q + 1) as usize;
        }
        if clx.get(q) == Some(&2) {
            let d = clx.get(q + 5..).unwrap_or(&[]);
            let d = &d[..(u32_at(clx, q + 1) as usize).min(d.len())];
            let n = d.len().saturating_sub(4) / 12;
            for i in 0..n {
                pieces.push(Piece { cp: u32_at(d, 4 * i), end: u32_at(d, 4 * i + 4), fc: u32_at(d, 4 * (n + 1) + 8 * i + 2) as usize, wide, prm: Vec::new() });
            }
            pieces.retain(|p| p.end > p.cp);
        }
    }
    if pieces.is_empty() {
        pieces.push(Piece { cp: 0, end: counts.iter().sum::<u32>() + 1, fc: fc_min, wide, prm: Vec::new() });
    }
    // Formatting pages: the table of them may leave out the last ones.
    let spans = |place: usize, para: bool| -> Vec<Span> {
        let d = at(place);
        let n = d.len().saturating_sub(4) / 6;
        let mut pages: Vec<usize> = (0..n).map(|i| u16_at(d, 4 * (n + 1) + 2 * i) as usize).collect();
        let all = u16_at(&main, if para { 0x190 } else { 0x18E }) as usize;
        if let (Some(&first), true) = (pages.first(), all > n && all < 10_000) {
            pages.extend((pages.len()..all).map(|i| first + i));
        }
        let mut out = Vec::new();
        for n in pages {
            if let Some(f) = main.get(n * 512..n * 512 + 512) {
                fkp(f, para, 7, &mut out);
            }
        }
        out.iter_mut().for_each(|s| s.grpprl = translate(&s.grpprl));
        out.sort_by_key(|s| s.from);
        out
    };
    let (chars, paras) = (spans(12, false), spans(13, true));
    let styles = styles(at(1));
    let fonts = fonts(at(15));
    let sections = {
        let d = at(6);
        let n = d.len().saturating_sub(4) / 16;
        (0..n)
            .map(|i| {
                let a = u32_at(d, 4 * (n + 1) + 12 * i + 2) as usize;
                let g = if a >= main.len() { &[][..] } else { main.get(a + 2..a + 2 + u16_at(&main, a) as usize).unwrap_or(&[]) };
                (u32_at(d, 4 * i + 4), translate(g))
            })
            .collect()
    };
    (p.pieces, p.char_spans, p.para_spans, p.styles, p.fonts, p.sections) = (pieces, chars, paras, styles, fonts, sections);
    p.table = main.clone();
    p.main = main;
    Ok(p)
}

fn styles(d: &[u8]) -> Vec<Style> {
    let (head, count, base) = (u16_at(d, 0) as usize, u16_at(d, 2) as usize, u16_at(d, 4) as usize);
    let mut p = 2 + head;
    let mut out = Vec::new();
    for _ in 0..count.min(4096) {
        if p + 2 > d.len() {
            break;
        }
        let n = u16_at(d, p) as usize;
        let s = d.get(p + 2..(p + 2 + n).min(d.len())).unwrap_or(&[]);
        p += 2 + n;
        let mut st = Style { base: 0xFFF, ..Style::default() };
        if s.len() > base {
            let v = u16_at(s, 2);
            (st.kind, st.base) = ((v & 15) as u8, v >> 4);
            let mut q = base + 1 + s[base] as usize + 1;
            let mut next = || {
                q += q & 1;
                let n = u16_at(s, q) as usize;
                let g = s.get(q + 2..(q + 2 + n).min(s.len())).unwrap_or(&[]);
                q += 2 + n;
                g
            };
            if st.kind == 1 {
                st.para = translate(next().get(2..).unwrap_or(&[]));
            }
            st.chars = translate(next());
        }
        out.push(st);
    }
    out
}

fn fonts(d: &[u8]) -> Vec<Font> {
    let mut out = Vec::new();
    let mut p = 2;
    while let Some(&n) = d.get(p) {
        let f = d.get(p + 1..(p + 1 + n as usize).min(d.len())).unwrap_or(&[]);
        let name = f.get(5..).unwrap_or(&[]);
        let name = &name[..name.iter().position(|b| *b == 0).unwrap_or(name.len())];
        out.push(Font { name: crate::util::codepage::decode(1252, name), charset: f.get(3).copied().unwrap_or(0), kind: f.first().map_or(0, |b| b >> 4 & 7) });
        p += 1 + n as usize;
    }
    out
}
