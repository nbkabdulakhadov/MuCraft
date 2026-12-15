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
    if let Ok(i) = TEX.binary_search_by(|t| t.0.cmp(comp)) {
        out.push(TEX[i].1);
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

/// Names of the fonts of TeX that Adobe's list does not have, sorted.
static TEX: &[(&str, char)] = &[
    ("Finv", '\u{2132}'), ("Germandbls", '\u{1E9E}'), ("Gmir", '\u{2141}'), ("Ifractur", '\u{2111}'), ("Rfractur", '\u{211C}'), ("SS", '\u{1E9E}'),
    ("angbracketleft", '\u{27E8}'), ("angbracketleftBig", '\u{27E8}'), ("angbracketleftBigg", '\u{27E8}'), ("angbracketleftbig", '\u{27E8}'),
    ("angbracketleftbigg", '\u{27E8}'), ("angbracketright", '\u{27E9}'), ("angbracketrightBig", '\u{27E9}'), ("angbracketrightBigg", '\u{27E9}'),
    ("angbracketrightbig", '\u{27E9}'), ("angbracketrightbigg", '\u{27E9}'), ("angle", '\u{2220}'), ("approxequal", '\u{2248}'),
    ("arrowbothv", '\u{2195}'), ("arrowdblbothv", '\u{21D5}'), ("arrowhookleft", '\u{21AA}'), ("arrowhookright", '\u{21A9}'),
    ("arrownortheast", '\u{2197}'), ("arrownorthwest", '\u{2196}'), ("arrowparrleft", '\u{21B0}'), ("arrowparrright", '\u{21B1}'),
    ("arrowsoutheast", '\u{2198}'), ("arrowsouthwest", '\u{2199}'), ("asteriskmath", '\u{2217}'), ("backslashBig", '\u{005C}'),
    ("backslashBigg", '\u{005C}'), ("backslashbig", '\u{005C}'), ("backslashbigg", '\u{005C}'), ("bardbl", '\u{2225}'), ("because", '\u{2235}'),
    ("beth", '\u{2136}'), ("braceleftBig", '\u{007B}'), ("braceleftBigg", '\u{007B}'), ("braceleftbig", '\u{007B}'), ("braceleftbigg", '\u{007B}'),
    ("bracerightBig", '\u{007D}'), ("bracerightBigg", '\u{007D}'), ("bracerightbig", '\u{007D}'), ("bracerightbigg", '\u{007D}'),
    ("bracketleftBig", '\u{005B}'), ("bracketleftBigg", '\u{005B}'), ("bracketleftbig", '\u{005B}'), ("bracketleftbigg", '\u{005B}'),
    ("bracketrightBig", '\u{005D}'), ("bracketrightBigg", '\u{005D}'), ("bracketrightbig", '\u{005D}'), ("bracketrightbigg", '\u{005D}'),
    ("ceilingleft", '\u{2308}'), ("ceilingleftBig", '\u{2308}'), ("ceilingleftBigg", '\u{2308}'), ("ceilingleftbig", '\u{2308}'),
    ("ceilingleftbigg", '\u{2308}'), ("ceilingright", '\u{2309}'), ("ceilingrightBig", '\u{2309}'), ("ceilingrightBigg", '\u{2309}'),
    ("ceilingrightbig", '\u{2309}'), ("ceilingrightbigg", '\u{2309}'), ("check", '\u{2713}'), ("checkmark", '\u{2713}'), ("circleR", '\u{00AE}'),
    ("circleS", '\u{24C8}'), ("circledivide", '\u{2298}'), ("circledot", '\u{2299}'), ("circledotdisplay", '\u{2A00}'), ("circledottext", '\u{2A00}'),
    ("circleminus", '\u{2296}'), ("circlemultiplydisplay", '\u{2A02}'), ("circlemultiplytext", '\u{2A02}'), ("circleplusdisplay", '\u{2A01}'),
    ("circleplustext", '\u{2A01}'), ("complement", '\u{2201}'), ("congruent", '\u{2245}'), ("contintegral", '\u{222E}'),
    ("contintegraldisplay", '\u{222E}'), ("contintegraltext", '\u{222E}'), ("coproduct", '\u{2210}'), ("coproductdisplay", '\u{2210}'),
    ("coproducttext", '\u{2210}'), ("daleth", '\u{2138}'), ("dblverticalbar", '\u{2225}'), ("definesequal", '\u{225C}'),
    ("diamondmath", '\u{22C4}'), ("diamondsolid", '\u{25C6}'), ("digamma", '\u{03DD}'), ("dotlessj", '\u{0237}'), ("dotplus", '\u{2214}'),
    ("emptyset", '\u{2205}'), ("emptysetalt", '\u{2205}'), ("epsilon1", '\u{03F5}'), ("equaldots", '\u{2251}'), ("equalorfollows", '\u{22DF}'),
    ("equalorprecedes", '\u{22DE}'), ("equivasymptotic", '\u{224D}'), ("eth", '\u{00F0}'), ("existential", '\u{2203}'), ("ffsmall", '\u{FB00}'),
    ("flat", '\u{266D}'), ("floorleft", '\u{230A}'), ("floorleftBig", '\u{230A}'), ("floorleftBigg", '\u{230A}'), ("floorleftbig", '\u{230A}'),
    ("floorleftbigg", '\u{230A}'), ("floorright", '\u{230B}'), ("floorrightBig", '\u{230B}'), ("floorrightBigg", '\u{230B}'),
    ("floorrightbig", '\u{230B}'), ("floorrightbigg", '\u{230B}'), ("follows", '\u{227B}'), ("followsequal", '\u{2AB0}'), ("forces", '\u{22A9}'),
    ("fractur", '\u{211C}'), ("gimel", '\u{2137}'), ("greaterdblequal", '\u{2267}'), ("greaterequalslant", '\u{2A7E}'), ("greatermuch", '\u{226B}'),
    ("greaterorapproxeql", '\u{2A86}'), ("greaterorequalless", '\u{22DB}'), ("greaterorequalslant", '\u{2A7E}'), ("greaterorless", '\u{2277}'),
    ("greaterorsimilar", '\u{2273}'), ("harpoondownleft", '\u{21C3}'), ("harpoondownright", '\u{21C2}'), ("harpoonleftdown", '\u{21BD}'),
    ("harpoonleftup", '\u{21BC}'), ("harpoonrightdown", '\u{21C1}'), ("harpoonrightup", '\u{21C0}'), ("harpoonupleft", '\u{21BF}'),
    ("harpoonupright", '\u{21BE}'), ("hatwide", '\u{0302}'), ("hatwider", '\u{0302}'), ("hatwidest", '\u{0302}'), ("hslash", '\u{210F}'),
    ("integraldisplay", '\u{222B}'), ("integraltext", '\u{222B}'), ("interrobang", '\u{203D}'), ("interrobangdown", '\u{2E18}'),
    ("intersectiondisplay", '\u{22C2}'), ("intersectionsq", '\u{2293}'), ("intersectiontext", '\u{22C2}'), ("kappa1", '\u{03F0}'),
    ("latticetop", '\u{22A4}'), ("lefttackdbl", '\u{22A9}'), ("lessdblequal", '\u{2266}'), ("lessequalslant", '\u{2A7D}'), ("lessmuch", '\u{226A}'),
    ("lessorapproxeql", '\u{2A85}'), ("lessorequalgreater", '\u{22DA}'), ("lessorequalslant", '\u{2A7D}'), ("lessorgreater", '\u{2276}'),
    ("lessorsimilar", '\u{2272}'), ("logicaland", '\u{2227}'), ("logicalanddisplay", '\u{22C0}'), ("logicalandtext", '\u{22C0}'),
    ("logicalor", '\u{2228}'), ("logicalordisplay", '\u{22C1}'), ("logicalortext", '\u{22C1}'), ("lozenge", '\u{25CA}'), ("lscript", '\u{2113}'),
    ("maltesecross", '\u{2720}'), ("mapsto", '\u{21A6}'), ("measuredangle", '\u{2221}'), ("mho", '\u{2127}'), ("minusplus", '\u{2213}'),
    ("nabla", '\u{2207}'), ("natural", '\u{266E}'), ("negationslash", '\u{0338}'), ("notexistential", '\u{2204}'), ("notgreaterequal", '\u{2271}'),
    ("notlessequal", '\u{2270}'), ("omega1", '\u{03D6}'), ("openbullet", '\u{25E6}'), ("ornamentaltilde", '\u{223C}'), ("owner", '\u{220B}'),
    ("parenleftBig", '\u{0028}'), ("parenleftBigg", '\u{0028}'), ("parenleftbig", '\u{0028}'), ("parenleftbigg", '\u{0028}'),
    ("parenrightBig", '\u{0029}'), ("parenrightBigg", '\u{0029}'), ("parenrightbig", '\u{0029}'), ("parenrightbigg", '\u{0029}'),
    ("partialdiff", '\u{2202}'), ("periodcentered", '\u{00B7}'), ("perthousandzero", '\u{2030}'), ("phi1", '\u{03D5}'), ("pi1", '\u{03D6}'),
    ("planckover2pi", '\u{210F}'), ("planckover2pi1", '\u{210F}'), ("plusminus", '\u{00B1}'), ("precedes", '\u{227A}'), ("precedesequal", '\u{2AAF}'),
    ("prime", '\u{2032}'), ("primereverse", '\u{2035}'), ("productdisplay", '\u{220F}'), ("producttext", '\u{220F}'), ("proportional", '\u{221D}'),
    ("radicalBig", '\u{221A}'), ("radicalBigg", '\u{221A}'), ("radicalbig", '\u{221A}'), ("radicalbigg", '\u{221A}'), ("radicalbt", '\u{23B7}'),
    ("reflexsubset", '\u{2286}'), ("reflexsuperset", '\u{2287}'), ("registered", '\u{00AE}'), ("rho1", '\u{03F1}'), ("satisfies", '\u{22A8}'),
    ("setdif", '\u{2216}'), ("sharp", '\u{266F}'), ("sigma1", '\u{03C2}'), ("similar", '\u{223C}'), ("similarequal", '\u{2243}'),
    ("similarequalaltr", '\u{2243}'), ("slashBig", '\u{002F}'), ("slashBigg", '\u{002F}'), ("slashbig", '\u{002F}'), ("slashbigg", '\u{002F}'),
    ("slurabove", '\u{2322}'), ("slurbelow", '\u{2323}'), ("sphericalangle", '\u{2222}'), ("square", '\u{25A1}'), ("squaredot", '\u{22A1}'),
    ("squareminus", '\u{229F}'), ("squaremultiply", '\u{22A0}'), ("squareplus", '\u{229E}'), ("squaresolid", '\u{25A0}'), ("star", '\u{22C6}'),
    ("starsolid", '\u{2605}'), ("subsetsq", '\u{228F}'), ("subsetsqequal", '\u{2291}'), ("summationdisplay", '\u{2211}'),
    ("summationtext", '\u{2211}'), ("supersetsq", '\u{2290}'), ("supersetsqequal", '\u{2292}'), ("suppress", '\u{0337}'), ("therefore", '\u{2234}'),
    ("theta1", '\u{03D1}'), ("tie", '\u{2040}'), ("tildewide", '\u{0303}'), ("tildewider", '\u{0303}'), ("tildewidest", '\u{0303}'),
    ("triangle", '\u{25B3}'), ("triangleinv", '\u{25BD}'), ("triangleleft", '\u{25C1}'), ("triangleright", '\u{25B7}'), ("trianglesolid", '\u{25B2}'),
    ("turnstileleft", '\u{22A2}'), ("turnstileright", '\u{22A3}'), ("uniondisplay", '\u{22C3}'), ("unionmulti", '\u{228E}'),
    ("unionmultidisplay", '\u{2A04}'), ("unionmultitext", '\u{2A04}'), ("unionsq", '\u{2294}'), ("unionsqdisplay", '\u{2A06}'),
    ("unionsqtext", '\u{2A06}'), ("uniontext", '\u{22C3}'), ("vector", '\u{20D7}'), ("visiblespace", '\u{2423}'), ("weierstrass", '\u{2118}'),
    ("wreathproduct", '\u{2240}'), ("yen", '\u{00A5}'), ("zeroinferiorfake", '\u{0030}'),
];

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
    fn names_of_tex() {
        assert!(TEX.windows(2).all(|w| w[0].0 < w[1].0));
        assert_eq!(name_to_unicode("circledot").as_deref(), Some("⊙"));
        assert_eq!(name_to_unicode("summationdisplay").as_deref(), Some("∑"));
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
