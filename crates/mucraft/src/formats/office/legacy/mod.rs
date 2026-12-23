//! Documents of word processors that are no longer made. Each is read into
//! a Word document (see [`super::word`]), which is then laid out.

pub mod equation;
mod flow;
mod lwp;
mod macwrite;
mod pocketword;
mod t602;
pub mod works;
mod wp;
mod wp4;
mod wp5;
mod wp6;
pub mod wpchars;
mod write;

pub use macwrite::font as mac_font;

use super::escher::{dib, placeable, u16_at, u32_at};
use super::package::Package;
use crate::error::{Error, Result};

/// The document that the bytes are, when it is of one of these kinds.
pub fn read(d: &[u8], ext: &str) -> Option<(&'static str, Result<Package>)> {
    // Graphics have a header like this, too.
    if d.starts_with(b"\xFFWPC") && d.len() > 16 && d[9] != 0x16 {
        return Some(("WPD", wordperfect(d)));
    }
    if write::is_write(d) {
        return Some(("WRI", Ok(write::read(d))));
    }
    if d.starts_with(pocketword::HEAD) {
        return Some(("PSW", Ok(pocketword::read(d))));
    }
    if works::is_works(d) {
        return Some(("WPS", Ok(works::read(d))));
    }
    if lwp::is_lwp(d) {
        return Some(("LWP", Ok(lwp::read(d))));
    }
    if t602::is_t602(d, ext) {
        return Some(("T602", Ok(t602::read(d))));
    }
    if macwrite::is_macwrite(d, ext) {
        return Some(("MWRT", macwrite::read(d)));
    }
    if matches!(ext, "wpd" | "wp" | "wp4" | "wp5" | "doc" | "") && wp4::is_wp4(d) {
        return Some(("WPD", Ok(wp4::read(d))));
    }
    None
}

/// The file header tells the kind of file and the version.
fn wordperfect(d: &[u8]) -> Result<Package> {
    if u16_at(d, 12) != 0 {
        return Err(Error::Unsupported("encrypted WordPerfect document".into()));
    }
    match (d[8], d[9], d[10]) {
        (1, 10, 2..) => wp6::read(d),
        (1, 10, _) => wp5::read(d),
        (1, 44, _) => Ok(wp4::read_mac(d)),
        _ => Err(Error::Unsupported("this kind of WordPerfect file".into())),
    }
}

/// Bytes of a font that numbers its glyphs itself.
fn own_codes(family: &str) -> bool {
    matches!(family.to_ascii_lowercase().as_str(), "symbol" | "wingdings" | "wingdings 2" | "wingdings 3" | "webdings" | "zapfdingbats")
}

/// Text of a font in a code page.
fn text_in(family: &str, page: u16, d: &[u8]) -> String {
    if own_codes(family) {
        return d.iter().map(|&b| if b >= 0x20 { char::from_u32(0xF000 + b as u32).unwrap() } else { b as char }).collect();
    }
    crate::util::codepage::decode(page, d)
}

/// A bitmap of Windows 2 and 3 (`BITMAP`: type, width, height, bytes of a
/// row, planes and bits per pixel, then its rows) as a BMP file.
fn bitmap(head: &[u8], bits: &[u8]) -> Option<Vec<u8>> {
    let (w, h, stride) = (u16_at(head, 2) as usize, u16_at(head, 4) as usize, u16_at(head, 6) as usize);
    let (planes, depth) = (*head.get(8)? as usize, *head.get(9)? as usize);
    if w == 0 || h == 0 || stride * 8 < w * depth || !matches!((planes, depth), (1, 1 | 4 | 8 | 24) | (4, 1)) {
        return None;
    }
    let out_depth = if planes == 4 { 4 } else { depth };
    let row = (w * out_depth).div_ceil(32) * 4;
    if w * h > 1 << 26 || row * h > bits.len().saturating_mul(4) + 4096 {
        return None;
    }
    let colors: Vec<[u8; 3]> = match out_depth {
        1 => vec![[0; 3], [255; 3]],
        4 | 8 => {
            let mut c: Vec<[u8; 3]> = (0..16u8)
                .map(|i| {
                    let v = if i > 8 { 255 } else { 128 };
                    if i == 7 { [192; 3] } else if i == 8 { [128; 3] } else { [i & 1, i >> 1 & 1, i >> 2 & 1].map(|b| b * v) }
                })
                .collect();
            if out_depth == 8 {
                // The system keeps ten colours at each end of the palette.
                let bright = c.split_off(8);
                c.extend([[0xC0, 0xDC, 0xC0], [0xA6, 0xCA, 0xF0]]);
                c.extend((0..236u32).map(|i| [i / 36 % 6, i / 6 % 6, i % 6].map(|v| (v * 51) as u8)));
                c.extend([[0xFF, 0xFB, 0xF0], [0xA0, 0xA0, 0xA4]]);
                c.extend(bright);
            }
            c
        }
        _ => Vec::new(),
    };
    let mut px = vec![0u8; row * h];
    for y in 0..h {
        let to = &mut px[(h - 1 - y) * row..][..row];
        if planes == 4 {
            for x in 0..w {
                let bit = |p: usize| bits.get((y * 4 + p) * stride + x / 8).map_or(0, |b| b >> (7 - x % 8) & 1);
                let v = (0..4).fold(0, |v, p| v | bit(p) << p);
                to[x / 2] |= if x % 2 == 0 { v << 4 } else { v };
            }
        } else {
            let from = bits.get(y * stride..).unwrap_or(&[]);
            let n = (w * depth).div_ceil(8).min(from.len());
            to[..n].copy_from_slice(&from[..n]);
        }
    }
    let at = 54 + colors.len() * 4;
    let mut f = b"BM".to_vec();
    for v in [(at + px.len()) as u32, 0, at as u32, 40, w as u32, h as u32, 1 | (out_depth as u32) << 16, 0, 0, 0, 0, 0, 0] {
        f.extend(v.to_le_bytes());
    }
    for c in colors {
        f.extend([c[2], c[1], c[0], 0]);
    }
    f.extend(px);
    Some(f)
}

/// The picture of an object as OLE 1 stores it: an image file, and the
/// size in points when it has one.
fn ole1(d: &[u8]) -> Option<(Vec<u8>, Option<(f32, f32)>)> {
    let mut p = 0;
    let text = |p: &mut usize| -> Option<Vec<u8>> {
        let n = u32_at(d, *p) as usize;
        let t = d.get(*p + 4..(*p + 4).checked_add(n)?)?;
        *p += 4 + n;
        Some(t.strip_suffix(b"\0").unwrap_or(t).to_vec())
    };
    let mut native = None;
    for _ in 0..2 {
        if u32_at(d, p) != 0x501 {
            break;
        }
        let kind = u32_at(d, p + 4);
        p += 8;
        if kind == 0 {
            break;
        }
        let class = text(&mut p)?;
        if matches!(kind, 1 | 2) {
            // A link or an embedded object: the picture comes after it.
            text(&mut p)?;
            text(&mut p)?;
            if kind == 2 {
                let n = u32_at(d, p) as usize;
                native = d.get(p + 4..(p + 4).checked_add(n)?);
                p += 4 + n;
            } else {
                text(&mut p)?;
                p += 8;
            }
            continue;
        }
        let side = |p: usize| (u32_at(d, p) as i32).unsigned_abs() as f32 * 72.0 / 2540.0;
        let size = Some((side(p), side(p + 4))).filter(|s| s.0 > 0.0 && s.1 > 0.0);
        let n = u32_at(d, p + 8) as usize;
        let data = d.get(p + 12..(p + 12).checked_add(n)?.min(d.len()))?;
        let made = match &class[..] {
            b"METAFILEPICT" => data.get(8..).map(|m| {
                let (w, h) = size.unwrap_or((u16_at(data, 2) as f32 * 72.0 / 2540.0, u16_at(data, 4) as f32 * 72.0 / 2540.0));
                placeable(m.to_vec(), w, h)
            }),
            b"DIB" => dib(data),
            b"BITMAP" => bitmap(data, data.get(10..)?),
            _ => None,
        };
        if let Some(m) = made {
            return Some((m, size));
        }
        break;
    }
    // Without a picture, an image that is the object itself.
    native.filter(|n| n.starts_with(b"BM")).map(|n| (n.to_vec(), None))
}

#[cfg(test)]
mod tests {
    use crate::AnyDocument;

    fn pages(d: &[u8], ext: &str) -> Vec<String> {
        let d = AnyDocument::from_bytes(d.to_vec(), ext).unwrap();
        (0..d.page_count()).map(|i| d.text(i)).collect()
    }

    /// A code of variable length of WordPerfect 5.
    fn code5(c: u8, sub: u8, data: &[u8]) -> Vec<u8> {
        let n = (data.len() as u16 + 4).to_le_bytes();
        [&[c, sub][..], &n, data, &n, &[sub, c]].concat()
    }

    #[test]
    fn wordperfect_5() {
        let mut d = b"\xFFWPC\x4C\0\0\0\x01\x0A\0\x01\0\0\0\0\xFB\xFF\x05\0\x32\0\0\0\0\0".to_vec();
        d.resize(0x4C, 0);
        // A header, bold text, a line end for a space, a letter of another
        // set, a note and a hard page.
        d.extend(code5(0xD5, 0, &[&[0, 0, 0, 0, 0, 0, 0, 1][..], &[0; 10], b"Top"].concat()));
        d.extend(b"one\x0Dtwo \xC3\x0C\xC3bold\xC4\x0C\xC4 \xC0\x1B\x01\xC0");
        d.extend(code5(0xD6, 0, &[&[0, 1, 0, 0][..], &[0; 11], b"\x8Dthe note"].concat()));
        d.extend(b"\x0A\x0Cnext\x0A");
        let p = pages(&d, "wpd");
        assert_eq!(p.len(), 2, "{p:?}");
        assert!(p[0].starts_with("Top") && p[0].contains("one two bold á") && p[0].contains("the note"), "{}", p[0]);
        assert!(p[1].starts_with("Top") && p[1].contains("next"), "{}", p[1]);
    }

    #[test]
    fn wordperfect_6() {
        let code = |c: u8, sub: u8, ids: &[u8], data: &[u8], more: &[u8]| {
            let n = data.len() + more.len() + 10 + if ids.is_empty() { 0 } else { 1 + ids.len() };
            let mut v = vec![c, sub];
            v.extend((n as u16).to_le_bytes());
            v.push(if ids.is_empty() { 0 } else { 0x80 });
            if !ids.is_empty() {
                v.push(ids.len() as u8 / 2);
                v.extend(ids);
            }
            v.extend((data.len() as u16).to_le_bytes());
            v.extend(data);
            v.extend(more);
            v.extend((n as u16).to_le_bytes());
            v.push(c);
            v
        };
        // One packet: the text of a footnote.
        let note = b"\xF2\x08\xF2a\x80note\xF3\x08\xF3";
        let mut d = b"\xFFWPC\0\0\0\0\x01\x0A\x02\x01\0\0\x10\0".to_vec();
        d.extend([2, 0, 2, 0]);
        d.resize(30, 0);
        d.extend([0, 8, 1, 0, 0, 0]);
        d.extend((note.len() as u32 + 10).to_le_bytes());
        d.extend(44u32.to_le_bytes());
        d.extend([1, 0, 10, 0, 0, 0]);
        d.extend((note.len() as u32).to_le_bytes());
        d.extend(note);
        let at = (d.len() as u32).to_le_bytes();
        d[4..8].copy_from_slice(&at);
        d.extend(b"co\x0Effici\x0Ent");
        d.extend(code(0xD7, 0, &[1, 0], &[], &[]));
        d.extend(b"9");
        d.extend(code(0xD7, 1, &[], &[], &[]));
        // Deleted text is still there.
        d.extend(b"\x80\xF1\0\x01\0\xF1gone\xF1\x01\x01\0\xF1kept\xCC");
        // A table of two columns and one row.
        d.extend(code(0xD4, 0x2A, &[], &[0; 12], &[]));
        for _ in 0..2 {
            d.extend(code(0xD4, 0x2C, &[], &[0, 0xB0, 4, 100, 0, 100, 0, 0, 0, 0, 0, 0x20, 0, 0, 0, 0, 0], &[]));
        }
        d.extend(code(0xD4, 0x2B, &[], &[], &[]));
        d.extend(b"\xC5left\xC6right\xBF\xCC");
        let p = pages(&d, "");
        assert_eq!(p.len(), 1);
        assert!(p[0].contains("coëfficiënt") && p[0].contains("kept") && !p[0].contains("gone") && !p[0].contains('9') && p[0].contains("a note"), "{}", p[0]);
        assert!(p[0].contains("left") && p[0].contains("right"), "{}", p[0]);
    }

    #[test]
    fn wordperfect_4() {
        // Margins, a centred bold title, an indent and a hard page.
        let d = b"\xC0\x0A\x4A\x0A\x4A\xC0\xC3\0\x29\x17\xC3\x9DTitle\x9C\x83\x0A\xCC\0\x10\xCCtext\x0Dof it \xE1\x82\xE1\x0A\x0Clast\x0A";
        let p = pages(d, "wpd");
        assert_eq!(p.len(), 2);
        assert!(p[0].contains("Title") && p[0].contains("text of it é"), "{}", p[0]);
    }

    #[test]
    fn windows_write() {
        let text = b"Bold\r\nplain\r\n";
        let end = 128 + text.len() as u32;
        let mut d = vec![0x31, 0xBE, 0, 0, 0, 0xAB];
        d.resize(128, 0);
        d[14..18].copy_from_slice(&end.to_le_bytes());
        for (at, v) in [(18, 3u16), (20, 4), (22, 4), (24, 4), (26, 4), (28, 4), (96, 5)] {
            d[at..at + 2].copy_from_slice(&v.to_le_bytes());
        }
        d.extend(text);
        d.resize(256, 0);
        // A page for characters, one for paragraphs, and one with the fonts.
        for (first, n) in [(132u32, 2u8), (end, 1)] {
            let mut p = vec![0u8; 128];
            p[0..4].copy_from_slice(&128u32.to_le_bytes());
            p[4..8].copy_from_slice(&first.to_le_bytes());
            p[8..10].copy_from_slice(&(if n == 2 { 100u16 } else { 0xFFFF }).to_le_bytes());
            p[10..14].copy_from_slice(&end.to_le_bytes());
            p[14..16].copy_from_slice(&0xFFFFu16.to_le_bytes());
            p[104..107].copy_from_slice(&[2, 0, 1]);
            p[127] = n;
            d.extend(p);
        }
        d.extend(b"\x01\0\x07\0\x20Arial\0\0\0");
        d.resize(640, 0);
        let p = pages(&d, "wri");
        assert_eq!(p, ["Bold\nplain\n"]);
    }

    #[test]
    fn text602() {
        // Two pages of Czech in the code page of the brothers Kamenický,
        // with a soft hyphen, an end of the text and what is after it.
        let d = b"@CT 0\r\n@PL 60\r\n@HE  list #\r\n\x02Z\x8Fkon\x02 \xAD 1 o do\xAD\x8D\nprav\x88\r\n.PA\r\n\xA7 end\r\n.ENDTEXT\r\nnot this\x1A";
        let p = pages(d, "602");
        assert_eq!(p.len(), 2);
        assert!(p[0].contains("ZÁkon § 1 o do-\npravě") && p[0].contains("list 1") && p[1].contains("Ô end") && !p[1].contains("not"), "{p:?}");
        // Without a header, the letters tell the code page.
        let p = pages("Příliš žluťoučký kůň".chars().map(|c| if c.is_ascii() { c as u8 } else { (0x80..=255).find(|b| crate::util::codepage::char_of(852, *b) == c).unwrap() }).collect::<Vec<u8>>().as_slice(), "602");
        assert_eq!(p[0].trim(), "Příliš žluťoučký kůň");
    }

    #[test]
    fn pocket_word() {
        let mut d = b"{\\pwi".to_vec();
        d.resize(0x100, 0);
        d.extend(b"\xFF\xFF\x22\0");
        d.extend([0; 14]);
        d.extend(b"\xE5\x01\0\xE6\x0A\0one\ntwo\xC4\x04caf\xC1\xE9\xC4\0junk");
        assert_eq!(pages(&d, "psw"), ["one\ntwo\tcafé\n"]);
    }
}
