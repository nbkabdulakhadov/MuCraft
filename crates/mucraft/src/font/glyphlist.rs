//! Glyph name <-> Unicode mapping following the Adobe Glyph List
//! Specification: AGL lookup, `uniXXXX...` and `uXXXX[XX]` names, suffixes
//! after `.` dropped and `_` ligature components concatenated.
//!
//! Data: Adobe Glyph List 2.0 and the ITC Zapf Dingbats glyph list
//! (BSD-3-Clause, see the headers of the embedded files).

use std::collections::HashMap;
use std::sync::OnceLock;

static AGL_DATA: &str = include_str!("../../data/glyphlist.txt");
static ZAPF_DATA: &str = include_str!("../../data/zapfdingbats.txt");

/// Iterates `(name, value)` pairs of a `name;HHHH[ HHHH...]` list.
fn entries(data: &'static str) -> impl Iterator<Item = (&'static str, &'static str)> {
    data.lines()
        .filter(|l| !l.starts_with('#'))
        .filter_map(|l| l.trim().split_once(';'))
}

/// Glyph name -> the hex field of its AGL entry.
fn agl() -> &'static HashMap<&'static str, &'static str> {
    static MAP: OnceLock<HashMap<&'static str, &'static str>> = OnceLock::new();
    MAP.get_or_init(|| entries(AGL_DATA).collect())
}

fn zapf() -> &'static HashMap<&'static str, char> {
    static MAP: OnceLock<HashMap<&'static str, char>> = OnceLock::new();
    MAP.get_or_init(|| {
        entries(ZAPF_DATA)
            .filter_map(|(n, v)| Some((n, char::from_u32(u32::from_str_radix(v.trim(), 16).ok()?)?)))
            .collect()
    })
}

fn is_hex(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_hexdigit())
}

/// Maps one ligature component per the AGL specification.
fn component(comp: &str, out: &mut String) -> bool {
    if let Some(hex) = agl().get(comp) {
        let start = out.len();
        for h in hex.split_whitespace() {
            match u32::from_str_radix(h, 16).ok().and_then(char::from_u32) {
                Some(c) => out.push(c),
                None => {
                    out.truncate(start);
                    return false;
                }
            }
        }
        return true;
    }
    // "uni" followed by groups of four hex digits. The AGL spec requires
    // uppercase digits; lowercase ones are accepted for robustness.
    if let Some(hex) = comp.strip_prefix("uni") {
        if hex.len() % 4 == 0 && is_hex(hex) {
            let mut s = String::new();
            for i in (0..hex.len()).step_by(4) {
                match u32::from_str_radix(&hex[i..i + 4], 16).ok().and_then(char::from_u32) {
                    Some(c) => s.push(c),
                    None => return false,
                }
            }
            out.push_str(&s);
            return true;
        }
    }
    // "u" followed by four to six hex digits.
    if let Some(hex) = comp.strip_prefix('u') {
        if (4..=6).contains(&hex.len()) && is_hex(hex) {
            if let Some(c) = u32::from_str_radix(hex, 16).ok().and_then(char::from_u32) {
                out.push(c);
                return true;
            }
        }
    }
    false
}

/// Maps a glyph name to its Unicode string, or `None` when the name carries
/// no Unicode meaning (e.g. `.notdef`, `g123`, `cid456`, `a12`).
///
/// Follows the AGL specification: everything from the first `.` is dropped
/// (`A.sc` -> "A"), the rest is split at `_` into components (`f_f_i` ->
/// "ffi") and each component is mapped through the AGL, then as
/// `uniXXXX[XXXX...]`, then as `uXXXX[XX]`; unknown components map to
/// nothing.
pub fn name_to_unicode(name: &str) -> Option<String> {
    let base = match name.find('.') {
        Some(i) => &name[..i],
        None => name,
    };
    if base.is_empty() {
        return None;
    }
    let mut out = String::new();
    if !base.contains('_') {
        component(base, &mut out);
    } else {
        for comp in base.split('_') {
            component(comp, &mut out);
        }
    }
    if out.is_empty() {
        None
    } else {
        Some(out)
    }
}

/// Maps a ZapfDingbats glyph name (`a1`..`a191`, and `space`, which the
/// font's built-in encoding uses but the list omits) to Unicode.
pub fn zapf_name_to_unicode(name: &str) -> Option<char> {
    if name == "space" {
        return Some(' ');
    }
    zapf().get(name).copied()
}

/// Maps a character to a glyph name from the AGL.
///
/// When several AGL names share a code point the canonical one is chosen:
/// first a name used by the standard PDF encodings (`space` rather than
/// `spacehackarabic`, `Omega` rather than `Ohm`), then an `afii` name (the
/// AGLFN convention for Cyrillic, Hebrew and Arabic), then the shortest name.
pub fn unicode_to_name(c: char) -> Option<&'static str> {
    static MAP: OnceLock<HashMap<char, &'static str>> = OnceLock::new();
    MAP.get_or_init(build_reverse).get(&c).copied()
}

fn build_reverse() -> HashMap<char, &'static str> {
    use super::encodings::{MAC_EXPERT, MAC_ROMAN, STANDARD, SYMBOL, WIN_ANSI};
    let mut encoded: std::collections::HashSet<&str> = std::collections::HashSet::new();
    for table in [&STANDARD, &WIN_ANSI, &MAC_ROMAN, &MAC_EXPERT, &SYMBOL] {
        encoded.extend(table.iter().flatten().copied());
    }
    let rank = |n: &'static str| (!encoded.contains(n), !n.starts_with("afii"), n.len(), n);
    let mut map: HashMap<char, &'static str> = HashMap::new();
    for (name, hex) in entries(AGL_DATA) {
        // Only single-code-point names take part in the reverse mapping.
        if hex.contains(' ') {
            continue;
        }
        let Some(c) = u32::from_str_radix(hex.trim(), 16).ok().and_then(char::from_u32) else { continue };
        match map.get(&c) {
            Some(&old) if rank(old) <= rank(name) => {}
            _ => {
                map.insert(c, name);
            }
        }
    }
    map
}

#[cfg(test)]
mod tests {
    use super::*;

    fn u(name: &str) -> Option<String> {
        name_to_unicode(name)
    }

    #[test]
    fn agl_lookups() {
        assert_eq!(u("Aacute").as_deref(), Some("\u{C1}"));
        assert_eq!(u("A").as_deref(), Some("A"));
        assert_eq!(u("space").as_deref(), Some(" "));
        assert_eq!(u("afii10024").as_deref(), Some("\u{416}"));
        assert_eq!(u("Euro").as_deref(), Some("\u{20AC}"));
        assert_eq!(u("fi").as_deref(), Some("\u{FB01}"));
        // Multi-code-point AGL entry.
        assert_eq!(u("dalethatafpatah").as_deref(), Some("\u{5D3}\u{5B2}"));
    }

    #[test]
    fn uni_and_u_forms() {
        assert_eq!(u("uni0416").as_deref(), Some("Ж"));
        assert_eq!(u("uni20AC0308").as_deref(), Some("\u{20AC}\u{308}"));
        assert_eq!(u("uni00e9").as_deref(), Some("é"));
        assert_eq!(u("u1F600").as_deref(), Some("😀"));
        assert_eq!(u("u0041").as_deref(), Some("A"));
        assert_eq!(u("uD800"), None);
        assert_eq!(u("uniD800"), None);
        assert_eq!(u("uni004"), None);
        assert_eq!(u("u110000"), None);
        assert_eq!(u("u12"), None);
        assert_eq!(u("u1234567"), None);
    }

    #[test]
    fn suffixes_and_ligatures() {
        assert_eq!(u("A.sc").as_deref(), Some("A"));
        assert_eq!(u("f_f_i").as_deref(), Some("ffi"));
        assert_eq!(u("f_f_i.liga").as_deref(), Some("ffi"));
        assert_eq!(u("uni0041_uni0042.alt").as_deref(), Some("AB"));
        assert_eq!(u("Lcommaaccent_foo_u0041").as_deref(), Some("\u{13B}A"));
        assert_eq!(u(".notdef"), None);
        assert_eq!(u(".null"), None);
        assert_eq!(u(""), None);
        assert_eq!(u("_"), None);
    }

    #[test]
    fn non_agl_names() {
        assert_eq!(u("g12"), None);
        assert_eq!(u("cid1234"), None);
        assert_eq!(u("a123"), None);
        assert_eq!(u("glyph42"), None);
        assert_eq!(u("Gfoo"), None);
    }

    #[test]
    fn zapf() {
        assert_eq!(zapf_name_to_unicode("a1"), Some('\u{2701}'));
        assert_eq!(zapf_name_to_unicode("a100"), Some('\u{275E}'));
        assert_eq!(zapf_name_to_unicode("a191"), Some('\u{27BE}'));
        assert_eq!(zapf_name_to_unicode("space"), Some(' '));
        assert_eq!(zapf_name_to_unicode("A"), None);
        // Every name of the ZapfDingbats built-in encoding is in the list.
        for name in super::super::encodings::ZAPF_DINGBATS.iter().flatten() {
            assert!(zapf_name_to_unicode(name).is_some(), "{name}");
        }
    }

    #[test]
    fn reverse() {
        assert_eq!(unicode_to_name(' '), Some("space"));
        assert_eq!(unicode_to_name('A'), Some("A"));
        assert_eq!(unicode_to_name('\u{C1}'), Some("Aacute"));
        assert_eq!(unicode_to_name('\u{2126}'), Some("Omega"));
        assert_eq!(unicode_to_name('\u{2206}'), Some("Delta"));
        assert_eq!(unicode_to_name('\u{B5}'), Some("mu"));
        assert_eq!(unicode_to_name('\u{B7}'), Some("periodcentered"));
        assert_eq!(unicode_to_name('-'), Some("hyphen"));
        assert_eq!(unicode_to_name('\u{416}'), Some("afii10024"));
        assert_eq!(unicode_to_name('\u{20AC}'), Some("Euro"));
        assert_eq!(unicode_to_name('\u{10FFFF}'), None);
        // Every name of the Latin encodings maps back to itself or to an
        // equivalent name for the same character.
        for table in [&super::super::encodings::STANDARD, &super::super::encodings::WIN_ANSI] {
            for name in table.iter().flatten() {
                let s = name_to_unicode(name).unwrap();
                let c = s.chars().next().unwrap();
                let back = unicode_to_name(c).unwrap();
                assert_eq!(name_to_unicode(back).unwrap(), s, "{name} -> {back}");
            }
        }
    }
}
