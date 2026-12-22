//! Text shaping: characters of one script become the glyphs of a font, in
//! the order and at the places that the script and the font ask for. The
//! rules for the scripts follow the OpenType specifications of Microsoft,
//! and HarfBuzz (MIT licence) where those leave questions open.

use super::otl::{Digest, Glyph, Tables, Use, MARK};
use super::sfnt::SfntFont;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

pub type Tag = [u8; 4];

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
enum Kind {
    Plain,
    Hebrew,
    Joined,
    Indic,
    Khmer,
    Myanmar,
    Thai,
    Hangul,
    /// Scripts with vowels before their letters, and stacks.
    Stacked,
}

/// A script: its characters, its names in fonts (best first), and how it
/// is shaped.
struct Script {
    ranges: &'static [(u32, u32)],
    tags: &'static [Tag],
    kind: Kind,
}

macro_rules! scripts {
    ($($kind:ident [$($tag:literal)+] $($a:literal..$b:literal)+;)+) => {
        &[$(Script { ranges: &[$(($a, $b)),+], tags: &[$(*$tag),+], kind: Kind::$kind }),+]
    };
}

#[rustfmt::skip]
const SCRIPTS: &[Script] = scripts! {
    Plain [b"latn"] 0x41..0x5A 0x61..0x7A 0xAA..0xAA 0xBA..0xBA 0xC0..0xD6 0xD8..0xF6 0xF8..0x2B8 0x2E0..0x2E4 0x1D00..0x1D25 0x1D2C..0x1D5C 0x1D62..0x1D65 0x1D6B..0x1DBE 0x1E00..0x1EFF 0x2071..0x209C 0x2C60..0x2C7F 0xA722..0xA7FF 0xAB30..0xAB64 0xFB00..0xFB06 0xFF21..0xFF5A;
    Plain [b"grek"] 0x370..0x3FF 0x1F00..0x1FFF;
    Plain [b"cyrl"] 0x400..0x52F 0x1C80..0x1C8F 0x1D2B..0x1D2B 0x2DE0..0x2DFF 0xA640..0xA69F;
    Plain [b"armn"] 0x530..0x58F 0xFB13..0xFB17;
    Hebrew [b"hebr"] 0x590..0x5FF 0xFB1D..0xFB4F;
    Joined [b"arab"] 0x600..0x60B 0x60D..0x61A 0x61C..0x61E 0x620..0x63F 0x641..0x64A 0x656..0x66F 0x671..0x6DC 0x6DE..0x6FF 0x750..0x77F 0x8A0..0x8FF 0xFB50..0xFDFF 0xFE70..0xFEFC;
    Joined [b"syrc"] 0x700..0x74F 0x860..0x86F;
    Plain [b"thaa"] 0x780..0x7BF;
    Joined [b"nko "] 0x7C0..0x7FF;
    Indic [b"dev2" b"deva"] 0x900..0x950 0x955..0x963 0x966..0x97F 0xA8E0..0xA8FF;
    Indic [b"bng2" b"beng"] 0x980..0x9FF;
    Indic [b"gur2" b"guru"] 0xA00..0xA7F;
    Indic [b"gjr2" b"gujr"] 0xA80..0xAFF;
    Indic [b"ory2" b"orya"] 0xB00..0xB7F;
    Indic [b"tml2" b"taml"] 0xB80..0xBFF;
    Indic [b"tel2" b"telu"] 0xC00..0xC7F;
    Indic [b"knd2" b"knda"] 0xC80..0xCFF;
    Indic [b"mlm2" b"mlym"] 0xD00..0xD7F;
    Indic [b"sinh"] 0xD80..0xDFF;
    Thai [b"thai"] 0xE00..0xE3E 0xE40..0xE7F;
    Thai [b"lao "] 0xE80..0xEFF;
    Stacked [b"tibt"] 0xF00..0xFFF;
    Myanmar [b"mym2" b"mymr"] 0x1000..0x109F 0xA9E0..0xA9FF 0xAA60..0xAA7F;
    Plain [b"geor"] 0x10A0..0x10FF 0x1C90..0x1CBF 0x2D00..0x2D2F;
    Hangul [b"hang"] 0x1100..0x11FF 0x3131..0x318E 0xA960..0xA97F 0xAC00..0xD7FF;
    Plain [b"ethi"] 0x1200..0x139F 0x2D80..0x2DDF 0xAB00..0xAB2F;
    Plain [b"cher"] 0x13A0..0x13FF 0xAB70..0xABBF;
    Plain [b"cans"] 0x1400..0x167F 0x18B0..0x18FF;
    Plain [b"ogam"] 0x1680..0x169F;
    Plain [b"runr"] 0x16A0..0x16FF;
    Stacked [b"tglg"] 0x1700..0x171F;
    Khmer [b"khmr"] 0x1780..0x17FF 0x19E0..0x19FF;
    Joined [b"mong"] 0x1800..0x18AF;
    Stacked [b"limb"] 0x1900..0x194F;
    Plain [b"talu"] 0x1980..0x19DF;
    Stacked [b"bugi"] 0x1A00..0x1A1F;
    Stacked [b"lana"] 0x1A20..0x1AAF;
    Stacked [b"bali"] 0x1B00..0x1B7F;
    Stacked [b"sund"] 0x1B80..0x1BBF 0x1CC0..0x1CCF;
    Stacked [b"batk"] 0x1BC0..0x1BFF;
    Stacked [b"lepc"] 0x1C00..0x1C4F;
    Plain [b"olck"] 0x1C50..0x1C7F;
    Plain [b"copt"] 0x2C80..0x2CFF;
    Plain [b"tfng"] 0x2D30..0x2D7F;
    Plain [b"hani"] 0x2E80..0x2FDF 0x3005..0x3007 0x3021..0x3029 0x3400..0x4DBF 0x4E00..0x9FFF 0xF900..0xFAFF 0x20000..0x3FFFF;
    Plain [b"kana"] 0x3041..0x3096 0x309D..0x309F 0x30A1..0x30FA 0x30FD..0x30FF 0x31F0..0x31FF 0xFF66..0xFF9D;
    Plain [b"bopo"] 0x3105..0x312F 0x31A0..0x31BF;
    Plain [b"yi  "] 0xA000..0xA4CF;
    Plain [b"lisu"] 0xA4D0..0xA4FF;
    Stacked [b"saur"] 0xA880..0xA8DF;
    Stacked [b"java"] 0xA980..0xA9DF;
    Stacked [b"cham"] 0xAA00..0xAA5F;
    Stacked [b"mtei"] 0xABC0..0xABFF;
    Joined [b"adlm"] 0x1E900..0x1E95F;
};

/// The script of a character, by its number; `None` for what all share.
pub fn script_of(c: char) -> Option<u8> {
    let c = c as u32;
    if c < 0x250 {
        let letter = (c as u8 as char).is_ascii_alphabetic() && c < 0x80 || matches!(c, 0xAA | 0xBA | 0xC0..=0xD6 | 0xD8..=0xF6) || c >= 0xF8;
        return letter.then_some(0);
    }
    SCRIPTS.iter().position(|s| s.ranges.iter().any(|r| (r.0..=r.1).contains(&c))).map(|i| i as u8)
}

/// Scripts whose letters do not just follow one another.
pub fn is_complex(c: char) -> bool {
    c as u32 >= 0x590 && script_of(c).is_some_and(|s| !matches!(SCRIPTS[s as usize].kind, Kind::Plain | Kind::Hangul))
}

/// Marks that go on the letter before them.
pub fn is_mark(c: u32) -> bool {
    matches!(c,
        0x300..=0x36F | 0x483..=0x489 | 0x591..=0x5BD | 0x5BF | 0x5C1..=0x5C2 | 0x5C4..=0x5C5 | 0x5C7 | 0x610..=0x61A | 0x64B..=0x65F | 0x670 | 0x6D6..=0x6DC
        | 0x6DF..=0x6E4 | 0x6E7..=0x6E8 | 0x6EA..=0x6ED | 0x711 | 0x730..=0x74A | 0x7A6..=0x7B0 | 0x7EB..=0x7F3 | 0x859..=0x85B | 0x8D3..=0x8E1 | 0x8E3..=0x902 | 0x93A | 0x93C
        | 0x941..=0x948 | 0x94D | 0x951..=0x957 | 0x962..=0x963 | 0x981 | 0x9BC | 0x9C1..=0x9C4 | 0x9CD | 0x9E2..=0x9E3 | 0x9FE | 0xA01..=0xA02 | 0xA3C | 0xA41..=0xA51
        | 0xA70..=0xA71 | 0xA75 | 0xA81..=0xA82 | 0xABC | 0xAC1..=0xAC8 | 0xACD | 0xAE2..=0xAE3 | 0xAFA..=0xAFF | 0xB01 | 0xB3C | 0xB3F | 0xB41..=0xB44 | 0xB4D..=0xB56 | 0xB62..=0xB63
        | 0xB82 | 0xBC0 | 0xBCD | 0xC00 | 0xC04 | 0xC3E..=0xC40 | 0xC46..=0xC56 | 0xC62..=0xC63 | 0xC81 | 0xCBC | 0xCBF | 0xCC6 | 0xCCC..=0xCCD | 0xCE2..=0xCE3 | 0xD00..=0xD01
        | 0xD3B..=0xD3C | 0xD41..=0xD44 | 0xD4D | 0xD62..=0xD63 | 0xDCA | 0xDD2..=0xDD6 | 0xE31 | 0xE34..=0xE3A | 0xE47..=0xE4E | 0xEB1 | 0xEB4..=0xEBC | 0xEC8..=0xECD
        | 0xF18..=0xF19 | 0xF35 | 0xF37 | 0xF39 | 0xF71..=0xF7E | 0xF80..=0xF84 | 0xF86..=0xF87 | 0xF8D..=0xFBC | 0xFC6 | 0x102D..=0x1030 | 0x1032..=0x1037 | 0x1039..=0x103A
        | 0x103D..=0x103E | 0x1058..=0x1059 | 0x105E..=0x1060 | 0x1071..=0x1074 | 0x1082 | 0x1085..=0x1086 | 0x108D | 0x109D | 0x135D..=0x135F | 0x1712..=0x1714 | 0x17B4..=0x17B5
        | 0x17B7..=0x17BD | 0x17C6 | 0x17C9..=0x17D3 | 0x17DD | 0x180B..=0x180D | 0x18A9 | 0x1920..=0x1922 | 0x1927..=0x1928 | 0x1932 | 0x1939..=0x193B | 0x1A17..=0x1A18 | 0x1A1B
        | 0x1A56 | 0x1A58..=0x1A60 | 0x1A62 | 0x1A65..=0x1A6C | 0x1A73..=0x1A7F | 0x1AB0..=0x1ACE | 0x1B00..=0x1B03 | 0x1B34 | 0x1B36..=0x1B3A | 0x1B3C | 0x1B42 | 0x1B6B..=0x1B73
        | 0x1B80..=0x1B81 | 0x1BA2..=0x1BA5 | 0x1BA8..=0x1BAD | 0x1DC0..=0x1DFF | 0x20D0..=0x20F0 | 0x2CEF..=0x2CF1 | 0x2DE0..=0x2DFF | 0x302A..=0x302F | 0x3099..=0x309A | 0xA66F..=0xA67D
        | 0xA69E..=0xA69F | 0xA6F0..=0xA6F1 | 0xA980..=0xA982 | 0xA9B3 | 0xA9B6..=0xA9B9 | 0xA9BC..=0xA9BD | 0xABE5 | 0xABE8 | 0xABED | 0xFB1E | 0xFE00..=0xFE0F | 0xFE20..=0xFE2F | 0x1E944..=0x1E94A)
}

/// Characters that show nothing themselves.
pub fn is_ignored(c: u32) -> bool {
    matches!(c, 0xAD | 0x34F | 0x61C | 0x115F | 0x1160 | 0x17B4 | 0x17B5 | 0x180B..=0x180E | 0x200B..=0x200F | 0x202A..=0x202E | 0x2060..=0x206F | 0xFE00..=0xFE0F | 0xFEFF | 0xE0000..=0xE0FFF)
}

/// The letter with a mark as one character.
pub fn compose(a: char, b: char) -> Option<char> {
    type Map = HashMap<(char, char), char>;
    static M: std::sync::OnceLock<Map> = std::sync::OnceLock::new();
    M.get_or_init(|| triples().map(|[a, b, c]| ((a, b), c)).collect()).get(&(a, b)).copied()
}

pub(crate) fn decompose(c: char) -> Option<(char, char)> {
    type Map = HashMap<char, (char, char)>;
    static M: std::sync::OnceLock<Map> = std::sync::OnceLock::new();
    M.get_or_init(|| triples().map(|[a, b, c]| (c, (a, b))).collect()).get(&c).copied()
}

fn triples() -> impl Iterator<Item = [char; 3]> {
    let mut c = super::compose::PAIRS.chars();
    std::iter::from_fn(move || Some([c.next()?, c.next()?, c.next()?]))
}

/// How a font shapes a script: what to apply, step by step.
struct Plan {
    stages: Vec<Vec<Use>>,
    places: Vec<Use>,
    kern: bool,
    marks: bool,
    /// Bits of the features that only some glyphs get.
    bits: HashMap<Tag, u32>,
    /// The lookups of those that are tried out.
    tests: HashMap<Tag, Vec<Use>>,
    /// The font follows the older rules for scripts of India.
    old: bool,
    kind: Kind,
}

/// The shaping tables of one font, and the plans made for it so far.
#[derive(Default)]
pub struct Shaper {
    plans: Mutex<HashMap<Key, Arc<Plan>>>,
}

type Key = (u8, Tag, Vec<(Tag, u32)>);

const ALL: u32 = 1;

impl Shaper {
    /// Shapes characters of one script and direction. `glyph` gives those
    /// of the font; `features` are switched on (or off with 0). The glyphs
    /// are in the order of the text; those of a right-to-left text are to
    /// be shown from the last to the first.
    pub fn shape(&self, font: &SfntFont, glyph: &dyn Fn(char) -> u32, text: &[char], rtl: bool, lang: Tag, features: &[(Tag, u32)]) -> Vec<Glyph> {
        let script = text.iter().find_map(|c| script_of(*c));
        let t = Tables::new(font);
        let key = (script.unwrap_or(u8::MAX), lang, features.to_vec());
        let known = self.plans.lock().unwrap().get(&key).cloned();
        let plan = known.unwrap_or_else(|| {
            let p = Arc::new(Plan::new(&t, script, lang, features));
            self.plans.lock().unwrap().insert(key, p.clone());
            p
        });
        let mut g = characters(text, glyph, plan.kind);
        // Marks in the order that fonts expect, whatever the order typed.
        for i in 1..g.len() {
            let pair = (g[i - 1].c, g[i].c);
            if matches!(pair, (0x103A, 0x1037) | (0x64B..=0x650 | 0x670, 0x651)) {
                g.swap(i - 1, i);
            }
        }
        for g in &mut g {
            t.classify(g, is_mark(g.c));
            g.mask = ALL;
        }
        match plan.kind {
            Kind::Joined => joining(&mut g, &plan),
            Kind::Indic => super::indic::prepare(&mut g),
            Kind::Khmer => super::indic::prepare_khmer(&mut g, &|t| plan.bit(t)),
            Kind::Myanmar => super::indic::prepare_myanmar(&mut g),
            Kind::Stacked => super::indic::prepare_stacked(&mut g),
            _ => {}
        }
        let indic = plan.kind == Kind::Indic;
        for (i, s) in plan.stages.iter().enumerate() {
            t.apply(false, s, &mut g, rtl);
            if indic && i == 0 {
                let tries = |tag: &Tag, gids: &[u32]| -> bool {
                    let Some(uses) = plan.tests.get(tag) else { return false };
                    let mut g: Vec<Glyph> = gids.iter().map(|&gid| Glyph { mask: u32::MAX, ..Glyph::new(gid, 1, 0) }).collect();
                    g.iter_mut().for_each(|g| t.classify(g, false));
                    t.apply(false, uses, &mut g, false);
                    g.len() != gids.len() || g.iter().zip(gids).any(|(g, i)| g.gid != *i)
                };
                let halant = |c: u32| glyph(char::from_u32(c).unwrap_or('\0'));
                super::indic::reorder(&mut g, script.unwrap_or(9), plan.old, &|t| plan.bit(t), &tries, &halant);
            }
            if indic && i == plan.stages.len() - 2 {
                super::indic::reorder_again(&mut g, script.unwrap_or(9), &|t| plan.bit(t));
            }
        }
        let early = matches!(plan.kind, Kind::Myanmar | Kind::Stacked);
        for g in &mut g {
            // Marks take no room of their own, where scripts do not say else.
            g.adv = if early && g.class == MARK { 0.0 } else { t.advance(g.gid) };
        }
        t.apply(true, &plan.places, &mut g, rtl);
        if plan.kern && !t.kern.is_empty() {
            t.kern_pairs(&mut g, ALL);
        }
        if !early && !matches!(plan.kind, Kind::Indic | Kind::Khmer) {
            g.iter_mut().filter(|g| g.class == MARK).for_each(|g| {
                if !plan.marks {
                    // Without places for marks in the font, they go back
                    // over the letter.
                    g.dx -= if rtl { 0.0 } else { g.adv };
                }
                g.adv = 0.0;
            });
        }
        Tables::attach(&mut g, rtl);
        // Glyphs that changed places belong to the same characters.
        let mut least = u32::MAX;
        for g in g.iter_mut().rev() {
            least = least.min(g.cluster);
            g.cluster = least;
        }
        for g in &mut g {
            if !g.substituted && is_ignored(g.c) {
                (g.gid, g.adv, g.dx, g.dy) = (u32::MAX, 0.0, 0.0, 0.0);
            }
        }
        g
    }
}

/// The glyphs of characters: letters with marks as one when the font has
/// that, or apart when it has not.
fn characters(text: &[char], glyph: &dyn Fn(char) -> u32, kind: Kind) -> Vec<Glyph> {
    let mut v: Vec<(char, u32, u32)> = Vec::with_capacity(text.len());
    let composes = matches!(kind, Kind::Plain | Kind::Hebrew | Kind::Joined | Kind::Hangul);
    for (i, &c) in text.iter().enumerate() {
        let i = i as u32;
        let push = |v: &mut Vec<(char, u32, u32)>, c: char| v.push((c, glyph(c), i));
        match c {
            // Sara am is a ring over the letter (before its tone) and an aa.
            '\u{E33}' | '\u{EB3}' if kind == Kind::Thai => {
                let mut at = v.len();
                while at > 0 && matches!(v[at - 1].0, '\u{E31}' | '\u{E34}'..='\u{E37}' | '\u{E47}'..='\u{E4E}' | '\u{EB1}' | '\u{EB4}'..='\u{EB7}' | '\u{EBB}' | '\u{EC8}'..='\u{ECD}') {
                    at -= 1;
                }
                let ring = char::from_u32(c as u32 + 0x1A).unwrap();
                v.insert(at, (ring, glyph(ring), i));
                push(&mut v, char::from_u32(c as u32 - 1).unwrap());
                continue;
            }
            _ => {}
        }
        // Vowel signs with parts on two sides of the letter.
        if matches!(kind, Kind::Indic | Kind::Khmer | Kind::Stacked) {
            let mut parts = vec![c];
            while let Some((a, b)) = super::indic::split(parts[0]).or_else(|| decompose(parts[0]).filter(|_| super::indic::is_split(parts[0]))) {
                parts.splice(0..1, [a, b]);
            }
            if parts.len() > 1 {
                // Sinhala has glyphs for them that the font takes apart.
                parts.into_iter().for_each(|c| push(&mut v, c));
                continue;
            }
        }
        if composes && is_mark(c as u32) {
            if let Some(last) = v.last_mut() {
                if let Some(whole) = compose(last.0, c) {
                    let g = glyph(whole);
                    // Hebrew has them only for fonts that cannot place marks.
                    if g != 0 && (kind != Kind::Hebrew || glyph(c) == 0) {
                        (last.0, last.1) = (whole, g);
                        continue;
                    }
                }
            }
        }
        let g = glyph(c);
        if g == 0 {
            if let Some((a, b)) = decompose(c).filter(|(a, b)| glyph(*a) != 0 && glyph(*b) != 0) {
                push(&mut v, a);
                push(&mut v, b);
                continue;
            }
            // Hyphens and spaces that other characters can stand for.
            let other = match c {
                '\u{2010}' | '\u{2011}' => '-',
                '\u{A0}' | '\u{2000}'..='\u{200A}' | '\u{202F}' | '\u{205F}' | '\u{3000}' => ' ',
                _ => c,
            };
            if other != c {
                v.push((c, glyph(other), i));
                continue;
            }
        }
        v.push((c, g, i));
    }
    v.into_iter().map(|(c, gid, cluster)| Glyph::new(gid, c as u32, cluster)).collect()
}

impl Plan {
    fn bit(&self, t: &Tag) -> u32 {
        self.bits.get(t).copied().unwrap_or(0)
    }

    fn new(t: &Tables, script: Option<u8>, lang: Tag, user: &[(Tag, u32)]) -> Plan {
        let s = script.map(|i| &SCRIPTS[i as usize]);
        let kind = s.map_or(Kind::Plain, |s| s.kind);
        let mut tags: Vec<Tag> = s.map_or(Vec::new(), |s| s.tags.to_vec());
        tags.extend([*b"DFLT", *b"dflt", *b"latn"]);
        let old = kind == Kind::Indic && tags.len() == 5 && !Tables::has_script(t.gsub, &tags[0]) && Tables::has_script(t.gsub, &tags[1]);
        let all = Tables::features(t.gsub, &tags, &lang);
        // Features of a font without those of the script come from its
        // general ones, but not the rules of the script.
        let off = |tag: &Tag| user.iter().any(|u| u.0 == *tag && u.1 == 0);
        let mut bits: HashMap<Tag, u32> = HashMap::new();
        let mut stages = Vec::new();
        let manual = !matches!(kind, Kind::Plain | Kind::Hebrew | Kind::Thai | Kind::Hangul);
        let mut stage = |list: &[&Tag], own: &[&Tag], syllables: bool| {
            let mut uses: Vec<Use> = Vec::new();
            for (tag, lookups) in &all {
                let value = user.iter().find(|u| u.0 == *tag && u.1 > 0).map(|u| u.1);
                let last = list.contains(&b"liga") || list.contains(&b"calt");
                if off(tag) && !own.contains(&tag) || !(list.contains(&tag) || own.contains(&tag) || last && value.is_some()) {
                    continue;
                }
                let mask = if own.contains(&tag) {
                    let next = 2u32 << bits.len();
                    *bits.entry(*tag).or_insert(next)
                } else {
                    ALL
                };
                for &l in lookups {
                    // Those that any script may have look beyond syllables.
                    let general = [b"calt", b"clig", b"liga", b"rclt", b"rlig"].contains(&tag);
                    match uses.iter_mut().find(|u| u.lookup == l) {
                        Some(u) => u.mask |= mask,
                        None => uses.push(Use { lookup: l, mask, value: value.unwrap_or(1) as u16, digest: Digest::default(), syllables: syllables && !general, joiners: manual && !general }),
                    }
                }
            }
            uses.sort_by_key(|u| u.lookup);
            uses.iter_mut().for_each(|u| u.digest = t.digest(false, u.lookup));
            stages.push(uses);
        };
        const COMMON: [&Tag; 8] = [b"ccmp", b"locl", b"rlig", b"calt", b"clig", b"liga", b"rclt", b"rtla"];
        match kind {
            Kind::Plain | Kind::Hebrew | Kind::Thai => {
                stage(&[b"rvrn"], &[], false);
                stage(&COMMON, &[], false);
            }
            Kind::Hangul => {
                stage(&[b"ccmp", b"locl", b"rlig", b"clig", b"liga", b"rclt", b"ljmo", b"vjmo", b"tjmo"], &[], false);
            }
            Kind::Joined => {
                stage(&[b"stch"], &[], false);
                stage(&[b"ccmp", b"locl", b"rtla"], &[], false);
                for f in JOIN {
                    stage(&[], &[f], false);
                }
                stage(&[b"rlig"], &[], false);
                stage(&[b"calt", b"rclt", b"liga", b"clig", b"mset"], &[], false);
            }
            Kind::Indic => {
                stage(&[b"locl", b"ccmp"], &[], false);
                stage(&[b"nukt"], &[], true);
                stage(&[b"akhn"], &[], true);
                stage(&[], &[b"rphf"], true);
                stage(&[b"rkrf"], &[], true);
                for f in [b"pref", b"blwf", b"abvf", b"half", b"pstf"] {
                    stage(&[], &[f], true);
                }
                stage(&[b"vatu"], &[], true);
                stage(&[b"cjct"], &[], true);
                stage(&[b"pres", b"abvs", b"blws", b"psts", b"haln", b"calt", b"clig", b"rclt", b"rlig"], &[b"init"], true);
            }
            Kind::Khmer => {
                stage(&[b"locl", b"ccmp"], &[], true);
                stage(&[], &[b"pref", b"blwf", b"abvf", b"pstf", b"cfar"], true);
                stage(&[b"pres", b"abvs", b"blws", b"psts", b"calt", b"clig", b"rclt", b"rlig"], &[], false);
            }
            Kind::Myanmar => {
                stage(&[b"locl", b"ccmp"], &[], true);
                for f in [b"rphf", b"pref", b"blwf", b"pstf"] {
                    stage(&[f], &[], true);
                }
                stage(&[b"pres", b"abvs", b"blws", b"psts", b"calt", b"clig", b"liga", b"rclt", b"rlig"], &[], false);
            }
            Kind::Stacked => {
                stage(&[b"locl", b"ccmp", b"nukt", b"akhn"], &[], true);
                stage(&[b"rphf"], &[], true);
                stage(&[b"pref"], &[], true);
                stage(&[b"rkrf", b"abvf", b"blwf", b"half", b"pstf", b"vatu", b"cjct"], &[], true);
                stage(&[b"abvs", b"blws", b"haln", b"pres", b"psts", b"calt", b"clig", b"liga", b"rclt", b"rlig"], &[], false);
            }
        }
        // What the rules of India try out on pairs of glyphs.
        let tests = all
            .iter()
            .filter(|f| kind == Kind::Indic && [b"rphf", b"blwf", b"pstf", b"pref", b"vatu"].contains(&&f.0))
            .map(|(tag, l)| (*tag, l.iter().map(|&l| Use { lookup: l, mask: u32::MAX, value: 1, digest: t.digest(false, l), syllables: false, joiners: true }).collect()))
            .collect();
        let pos = Tables::features(t.gpos, &tags, &lang);
        let mut places: Vec<Use> = Vec::new();
        for (tag, lookups) in &pos {
            let value = user.iter().find(|u| u.0 == *tag).map(|u| u.1);
            let usual = [b"abvm", b"blwm", b"mark", b"mkmk", b"curs", b"dist", b"kern"].contains(&tag);
            if value == Some(0) || !usual && value.is_none() {
                continue;
            }
            for &l in lookups {
                if places.iter().all(|u| u.lookup != l) {
                    places.push(Use { lookup: l, mask: ALL, value: 1, digest: t.digest(true, l), syllables: false, joiners: false });
                }
            }
        }
        places.sort_by_key(|u| u.lookup);
        Plan {
            stages,
            places,
            kern: !off(b"kern") && pos.iter().all(|f| f.0 != *b"kern"),
            marks: pos.iter().any(|f| matches!(&f.0, b"mark" | b"abvm" | b"blwm")),
            bits,
            tests,
            old,
            kind,
        }
    }
}

const JOIN: [&Tag; 7] = [b"isol", b"fina", b"fin2", b"fin3", b"medi", b"med2", b"init"];

#[derive(Clone, Copy, PartialEq, Debug)]
enum Join {
    No,
    Right,
    Dual,
    /// Seen through.
    Through,
    /// The letters of Syriac that end in their own ways.
    Alaph,
    Dalath,
}

fn join_of(c: u32) -> Join {
    match c {
        0x200D | 0x640 | 0x7FA | 0x180A => Join::Dual,
        0x200C => Join::No,
        _ if is_mark(c) || is_ignored(c) || matches!(c, 0x1E944..=0x1E94A) => Join::Through,
        0x622..=0x625 | 0x627 | 0x629 | 0x62F..=0x632 | 0x648 | 0x671..=0x673 | 0x675..=0x677 | 0x688..=0x699 | 0x6C0 | 0x6C3..=0x6CB | 0x6CD | 0x6CF | 0x6D2..=0x6D3 | 0x6D5 | 0x6EE..=0x6EF => Join::Right,
        0x759..=0x75B | 0x76B..=0x76C | 0x771 | 0x773..=0x774 | 0x778..=0x779 | 0x8AA..=0x8AC | 0x8AE | 0x8B1..=0x8B2 | 0x8B9 => Join::Right,
        0x620..=0x64A | 0x66E..=0x66F | 0x678..=0x6D3 | 0x6FA..=0x6FC | 0x6FF | 0x750..=0x77F | 0x8A0..=0x8C7 => if c == 0x621 || c == 0x674 || c == 0x8AD { Join::No } else { Join::Dual },
        0x710 => Join::Alaph,
        0x715..=0x716 | 0x72A => Join::Dalath,
        0x717..=0x719 | 0x71E | 0x728 | 0x72C | 0x72F | 0x74D => Join::Right,
        0x712..=0x74F => Join::Dual,
        0x7CA..=0x7EA | 0x1820..=0x1878 | 0x1887..=0x18A8 | 0x18AA | 0x1E900..=0x1E943 => Join::Dual,
        _ => Join::No,
    }
}

/// Which form each letter of a joined script takes.
fn joining(g: &mut [Glyph], plan: &Plan) {
    let bit = |f: &Tag| plan.bit(f);
    let forms = JOIN.map(bit);
    let [isol, fina, fin2, fin3, medi, med2, init] = forms;
    // The last letter: its kind, where it is, and whether the one before
    // it joins it.
    let mut last: Option<(Join, usize, bool)> = None;
    for i in 0..g.len() {
        let j = join_of(g[i].c);
        match j {
            Join::Through => continue,
            Join::No => last = None,
            _ => {
                let joined = matches!(last, Some((Join::Dual, ..)));
                if let (true, Some((_, k, before))) = (joined, last) {
                    g[k].mask = g[k].mask & ALL | if before { medi } else { init };
                }
                let ends = match (j, last, joined) {
                    (Join::Alaph, _, true) => fina,
                    (Join::Alaph, Some((Join::Dalath, ..)), _) => fin3,
                    (Join::Alaph, Some(_), _) => fin2,
                    (_, _, true) => fina,
                    _ => isol,
                };
                g[i].mask |= ends;
                if let Some((Join::Alaph, k, _)) = last {
                    if g[k].mask & fin2 != 0 {
                        g[k].mask = ALL | med2;
                    }
                }
                last = Some((j, i, joined));
            }
        }
    }
    // Marks of Mongolian go with their letter.
    for i in 1..g.len() {
        if matches!(g[i].c, 0x180B..=0x180D) {
            g[i].mask = g[i - 1].mask;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scripts_and_letters() {
        assert!(SCRIPTS.iter().position(|s| s.tags[0] == *b"dev2") == Some(9));
        assert_eq!((script_of('a'), script_of('é'), script_of('1'), script_of('я')), (Some(0), Some(0), None, Some(2)));
        assert!(is_complex('क') && !is_complex('я'));
        assert_eq!(compose('e', '\u{301}'), Some('é'));
        assert_eq!(decompose('Å'), Some(('A', '\u{30A}')));
    }

    /// Words in a font of the system, where it is there.
    fn shape(file: &str, text: &str, rtl: bool) -> Option<Vec<(String, f32)>> {
        let path = crate::render::fontsub::font_index().get(file)?;
        let f = SfntFont::parse(crate::font::data::FontData::open(path).ok()?, 0).ok()?;
        let text: Vec<char> = text.chars().collect();
        let g = Shaper::default().shape(&f, &|c| f.lookup_unicode(c as u32).unwrap_or(0) as u32, &text, rtl, *b"dflt", &[]);
        Some(g.iter().map(|g| (f.glyph_name(g.gid as u16).unwrap_or_default(), g.adv)).collect())
    }

    #[test]
    fn words() {
        let names = |v: Vec<(String, f32)>| v.into_iter().map(|g| g.0).collect::<Vec<_>>().join(" ");
        if let Some(g) = shape("notosansdevanagari-regular.ttf", "अर्बे", false) {
            // The reph comes after the letter it is said before.
            assert_eq!(g.len(), 3, "{g:?}");
        }
        if let Some(g) = shape("notosansbengali-regular.ttf", "পনি", false) {
            assert_eq!(names(g), "pabeng ivowelsignbeng nabeng");
        }
        if let Some(g) = shape("notonaskharabic-regular.ttf", "بيت", true) {
            assert_eq!(names(g), "uniFE91 uniFEF4 uniFE96");
        }
        if let Some(g) = shape("lato-regular.ttf", "AV", false) {
            let apart: f32 = ["A", "V"].iter().map(|c| shape("lato-regular.ttf", c, false).unwrap()[0].1).sum();
            assert!(g.iter().map(|g| g.1).sum::<f32>() < apart);
        }
    }
}
