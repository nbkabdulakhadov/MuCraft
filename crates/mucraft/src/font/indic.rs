//! The scripts of India and South East Asia: syllables, whose vowel signs
//! and half letters are shown in another order than they are written in.
//! After the algorithms of HarfBuzz (MIT licence) and the OpenType
//! specifications for these scripts.

use super::otl::Glyph;
use super::shape::Tag;

// Kinds of characters.
const X: u8 = 0;
const C: u8 = 1;
const RA: u8 = 2;
/// Vowels that stand by themselves, and what stands in for a letter.
const V: u8 = 3;
const N: u8 = 4;
const H: u8 = 5;
const ZWNJ: u8 = 6;
const ZWJ: u8 = 7;
/// Vowel signs.
const M: u8 = 8;
/// Signs over the syllable.
const SM: u8 = 9;
const VD: u8 = 10;
/// The dot that is a reph already (Malayalam).
const REPHA: u8 = 11;
const CM: u8 = 12;
const SYMBOL: u8 = 13;

// Places in a syllable, in their order.
const START: u8 = 0;
const REPH: u8 = 1;
const PRE_M: u8 = 2;
const PRE_C: u8 = 3;
const BASE_C: u8 = 4;
const AFTER_MAIN: u8 = 5;
const BEFORE_SUB: u8 = 7;
const BELOW_C: u8 = 8;
const AFTER_SUB: u8 = 9;
const BEFORE_POST: u8 = 10;
const POST_C: u8 = 11;
const AFTER_POST: u8 = 12;
const SMVD: u8 = 13;
const END: u8 = 14;

// Scripts, by how their numbers follow in the table of scripts.
const DEVA: u32 = 0x900;
const BENG: u32 = 0x980;
const GURU: u32 = 0xA00;
const GUJR: u32 = 0xA80;
const ORYA: u32 = 0xB00;
const TAML: u32 = 0xB80;
const TELU: u32 = 0xC00;
const KNDA: u32 = 0xC80;
const MLYM: u32 = 0xD00;
const SINH: u32 = 0xD80;
const BLOCKS: [u32; 10] = [DEVA, BENG, GURU, GUJR, ORYA, TAML, TELU, KNDA, MLYM, SINH];
/// The number of the first of them in the table of scripts.
const FIRST: u8 = 9;

/// Where the parts of a vowel sign go.
enum Side {
    Left,
    Right,
    Above,
    Below,
}

fn side(c: u32) -> Side {
    match c {
        0x93F | 0x94E | 0x9BF | 0x9C7..=0x9C8 | 0xA3F | 0xABF | 0xB47 | 0xBC6..=0xBC8 | 0xD46..=0xD48 | 0xDD9 | 0xDDB => Side::Left,
        0x93A | 0x945..=0x948 | 0x955 | 0xA47..=0xA4C | 0xAC5 | 0xAC7..=0xAC8 | 0xB3F | 0xB56 | 0xBC0 | 0xC3E..=0xC40 | 0xC46..=0xC4C | 0xC55 | 0xCBF | 0xCC6 | 0xCCC | 0xDD2..=0xDD3 => Side::Above,
        0x941..=0x944 | 0x956..=0x957 | 0x962..=0x963 | 0x9C1..=0x9C4 | 0x9E2..=0x9E3 | 0xA41..=0xA42 | 0xAC1..=0xAC4 | 0xAE2..=0xAE3 | 0xB41..=0xB44 | 0xB62..=0xB63 | 0xC56 | 0xC62..=0xC63 | 0xCE2..=0xCE3 | 0xD62..=0xD63
        | 0xDD4..=0xDD6 => Side::Below,
        _ => Side::Right,
    }
}

/// The place of a vowel sign.
fn sign(block: u32, c: u32) -> u8 {
    match (side(c), block) {
        (Side::Left, _) => PRE_M,
        (Side::Right, DEVA | SINH) => AFTER_SUB,
        (Side::Right, TELU) => if c <= 0xC42 { BEFORE_SUB } else { AFTER_SUB },
        (Side::Right, KNDA) => if !(0xCC3..=0xCD6).contains(&c) { BEFORE_SUB } else { AFTER_SUB },
        (Side::Right, _) => AFTER_POST,
        (Side::Above, GURU) => AFTER_POST,
        (Side::Above, ORYA) => AFTER_MAIN,
        (Side::Above | Side::Below, TELU | KNDA) => BEFORE_SUB,
        (Side::Above, _) => AFTER_SUB,
        (Side::Below, GURU | GUJR | TAML | MLYM) => AFTER_POST,
        (Side::Below, _) => AFTER_SUB,
    }
}

/// The kind of a character and its place.
fn kind(c: u32) -> (u8, u8) {
    let block = c & !0x7F;
    if c == 0x200C {
        return (ZWNJ, END);
    }
    if c == 0x200D {
        return (ZWJ, END);
    }
    if matches!(c, 0xA0 | 0xD7 | 0x2010..=0x2014 | 0x25CC | 0x25FB..=0x25FE) {
        return (V, BASE_C);
    }
    if !(DEVA..=0xDFF).contains(&c) {
        return match c {
            0x1CD0..=0x1CF9 | 0xA8E0..=0xA8F1 => (VD, SMVD),
            _ => (X, END),
        };
    }
    if block == SINH {
        return match c {
            0xD81..=0xD83 => (SM, SMVD),
            0xD85..=0xD96 => (V, BASE_C),
            0xDBB => (RA, BASE_C),
            0xD9A..=0xDC6 => (C, BASE_C),
            0xDCA => (H, BELOW_C),
            0xDCF..=0xDDF | 0xDF2..=0xDF3 => (M, sign(block, c)),
            _ => (X, END),
        };
    }
    match (c, c & 0x7F) {
        (0xA70..=0xA71, _) => (SM, SMVD),
        (0xA72..=0xA73, _) => (V, BASE_C),
        (0xA75, _) => (CM, AFTER_SUB),
        (0x9F0, _) => (RA, BASE_C),
        (0x9F1 | 0x9CE, _) => (C, BASE_C),
        (0x9FE, _) => (SM, SMVD),
        (0xD4E, _) => (REPHA, REPH),
        (0xD54..=0xD56 | 0xD7A..=0xD7F, _) => (C, BASE_C),
        (0xD5F..=0xD61, _) => (V, BASE_C),
        (0xD3B..=0xD3C, _) => (H, BELOW_C),
        (0xC3C | 0xAFA..=0xAFF, _) => (N, AFTER_SUB),
        (0xCF1..=0xCF2, _) => (C, BASE_C),
        (0x93A..=0x93B | 0x94E..=0x94F | 0x955..=0x957 | 0xA51 | 0xB55..=0xB57 | 0xBD7 | 0xC55..=0xC56 | 0xCD5..=0xCD6 | 0xD57 | 0x9D7, _) => (if c == 0xA51 { M } else { M }, sign(block, c)),
        (0x951..=0x954, _) => (VD, SMVD),
        (0x971 | 0xB70 | 0xD79, _) => (SYMBOL, END),
        (0x972..=0x977 | 0x960..=0x961, _) => (V, BASE_C),
        (0x978..=0x97F | 0xB71, _) => (C, BASE_C),
        (0xB01, _) => (SM, BEFORE_SUB),
        (0xB82, _) | (_, 0x00..=0x03) => (SM, SMVD),
        (_, 0x04) if block == DEVA => (V, BASE_C),
        (_, 0x04) => (SM, SMVD),
        (_, 0x05..=0x14) => (V, BASE_C),
        (_, 0x30) => (RA, BASE_C),
        (_, 0x15..=0x39) => (C, BASE_C),
        (_, 0x3C) => (N, BELOW_C),
        (_, 0x3D) => (SYMBOL, END),
        (_, 0x3E..=0x4C) => (M, sign(block, c)),
        (_, 0x4D) => (H, BELOW_C),
        (_, 0x50) if block == DEVA => (SYMBOL, END),
        (_, 0x58..=0x5F) => (C, BASE_C),
        (_, 0x60..=0x61) => (V, BASE_C),
        (_, 0x62..=0x63) => (M, sign(block, c)),
        (_, 0x66..=0x6F) => (V, BASE_C),
        _ => (X, END),
    }
}

/// The left part and the rest of vowel signs that surround a letter, where
/// Unicode does not say it.
pub fn split(c: char) -> Option<(char, char)> {
    let rest = match c as u32 {
        0x17BE | 0x17BF | 0x17C0 | 0x17C4 | 0x17C5 => c,
        _ => return None,
    };
    Some(('\u{17C1}', rest))
}

/// Signs that their decomposition takes apart.
pub fn is_split(c: char) -> bool {
    matches!(c as u32, 0x9CB..=0x9CC | 0xB48 | 0xB4B..=0xB4C | 0xBCA..=0xBCC | 0xC48 | 0xCC0 | 0xCC7..=0xCCB | 0xD4A..=0xD4C | 0xDDA | 0xDDC..=0xDDE | 0x1B06..=0x1B43 | 0xF73 | 0xF75..=0xF78 | 0xF81)
}

/// Finds the syllables: each gets a number.
pub fn prepare(g: &mut [Glyph]) {
    for g in g.iter_mut() {
        (g.kind, g.place) = kind(g.c);
    }
    let k: Vec<u8> = g.iter().map(|g| g.kind).collect();
    let is = |i: usize, set: &[u8]| k.get(i).is_some_and(|k| set.contains(k));
    let (mut i, mut n) = (0, 0);
    while i < k.len() {
        let start = i;
        n += 1;
        // A reph at the start, then letters tied by halants.
        if is(i, &[REPHA]) && is(i + 1, &[C, RA, V]) {
            i += 1;
        }
        if is(i, &[C, RA, V]) || is(i, &[N, H, M, SM, VD, CM]) {
            let broken = !is(i, &[C, RA, V]);
            let mut letter = !broken;
            loop {
                if letter {
                    i += 1;
                }
                if is(i, &[ZWJ]) && is(i + 1, &[N]) {
                    i += 1;
                }
                while is(i, &[N, CM]) {
                    i += 1;
                }
                // What ties the next letter.
                let mut j = i;
                if is(j, &[ZWJ, ZWNJ]) && is(j + 1, &[H]) {
                    j += 1;
                }
                if is(j, &[H]) {
                    j += 1;
                    while is(j, &[ZWJ, ZWNJ]) && j - i < 4 {
                        j += 1;
                    }
                    let ends = is(j - 1, &[ZWNJ]);
                    i = j;
                    if !ends && is(i, &[C, RA, V]) && !(is(i, &[V])) {
                        letter = true;
                        continue;
                    }
                }
                break;
            }
            // Vowel signs, and the signs over all.
            for _ in 0..6 {
                let mut j = i;
                while is(j, &[ZWJ, ZWNJ]) && j - i < 3 {
                    j += 1;
                }
                if !is(j, &[M]) {
                    break;
                }
                i = j + 1;
                while is(i, &[N]) {
                    i += 1;
                }
                if is(i, &[H]) {
                    i += 1;
                }
            }
            if is(i, &[ZWJ, ZWNJ]) && is(i + 1, &[SM]) {
                i += 1;
            }
            while is(i, &[SM, VD, N]) {
                i += 1;
            }
        }
        i = i.max(start + 1);
        // Joiners at the end are of no use to the next one.
        while start + 1 < i && i < k.len() && is(i, &[ZWJ, ZWNJ]) && !is(i + 1, &[H, M]) {
            i += 1;
        }
        g[start..i].iter_mut().for_each(|g| g.syllable = n);
    }
}

fn letter(g: &Glyph) -> bool {
    !g.ligated && matches!(g.kind, C | RA | V | CM)
}

fn halant(g: &Glyph) -> bool {
    !g.ligated && g.kind == H
}

fn joiner(g: &Glyph) -> bool {
    !g.ligated && matches!(g.kind, ZWJ | ZWNJ)
}

fn syllables(g: &[Glyph]) -> Vec<(usize, usize)> {
    let mut v = Vec::new();
    let mut s = 0;
    while s < g.len() {
        let e = s + g[s..].iter().take_while(|x| x.syllable == g[s].syllable).count();
        v.push((s, e));
        s = e;
    }
    v
}

fn block(script: u8) -> u32 {
    BLOCKS[(script.wrapping_sub(FIRST) as usize).min(9)]
}

/// The first reordering, before the features for the parts of syllables.
pub fn reorder(g: &mut [Glyph], script: u8, old: bool, bit: &dyn Fn(&Tag) -> u32, tries: &dyn Fn(&Tag, &[u32]) -> bool, glyph: &dyn Fn(u32) -> u32) {
    let b = block(script);
    let virama = glyph(if b == SINH { 0xDCA } else { b + 0x4D });
    // Which letters go below or after others with a halant.
    let mut known: std::collections::HashMap<u32, u8> = Default::default();
    if virama != 0 {
        for g in g.iter_mut().filter(|g| g.place == BASE_C && matches!(g.kind, C | RA)) {
            g.place = *known.entry(g.gid).or_insert_with(|| {
                let any = |t: &Tag| tries(t, &[virama, g.gid]) || tries(t, &[g.gid, virama]);
                if any(b"blwf") || any(b"vatu") {
                    BELOW_C
                } else if any(b"pstf") || any(b"pref") {
                    POST_C
                } else {
                    BASE_C
                }
            });
        }
    }
    for (s, e) in syllables(g) {
        if g[s..e].iter().any(|x| matches!(x.kind, C | RA | V | CM)) {
            syllable(g, s, e, b, old, bit, tries);
        }
    }
}

fn syllable(g: &mut [Glyph], start: usize, end: usize, b: u32, old: bool, bit: &dyn Fn(&Tag) -> u32, tries: &dyn Fn(&Tag, &[u32]) -> bool) {
    let explicit = matches!(b, TELU | SINH);
    // Old fonts for Kannada form the reph over a letter by itself.
    if b == KNDA && start + 3 <= end && g[start].kind == RA && g[start + 1].kind == H && g[start + 2].kind == ZWJ {
        g[start + 1..start + 3].rotate_left(1);
    }
    let mut base = end;
    let mut reph = false;
    let mut limit = start;
    if bit(b"rphf") != 0 && start + 3 <= end && g[start].kind == RA && g[start + 1].kind == H && if explicit { g[start + 2].kind == ZWJ } else { !joiner(&g[start + 2]) } {
        let gids = [g[start].gid, g[start + 1].gid, g[start + 2].gid];
        if tries(b"rphf", &gids[..2]) || explicit && tries(b"rphf", &gids) {
            limit += 2;
            while limit < end && joiner(&g[limit]) {
                limit += 1;
            }
            base = start;
            reph = true;
        }
    } else if b == MLYM && g[start].kind == REPHA {
        limit += 1;
        while limit < end && joiner(&g[limit]) {
            limit += 1;
        }
        base = start;
        reph = true;
    }
    if b == SINH {
        // The last letter that is not asked to join.
        if !reph {
            base = limit;
        }
        let mut i = base;
        while i < end {
            if letter(&g[i]) {
                if limit < i && g[i - 1].kind == ZWJ {
                    break;
                }
                base = i;
            }
            i += 1;
        }
        for x in &mut g[(base + 1).min(end)..end] {
            if matches!(x.kind, C | RA) {
                x.place = BELOW_C;
            }
        }
    } else {
        let mut below = false;
        let mut i = end;
        while i > limit {
            i -= 1;
            if letter(&g[i]) {
                if g[i].place != BELOW_C && (g[i].place != POST_C || below) {
                    base = i;
                    break;
                }
                below |= g[i].place == BELOW_C;
                base = i;
            } else if start < i && g[i].kind == ZWJ && g[i - 1].kind == H {
                // This letter keeps its half form.
                break;
            }
        }
    }
    if reph && base == start && limit - base <= 2 {
        reph = false;
    }
    g[start..base].iter_mut().for_each(|x| x.place = x.place.min(PRE_C));
    if base < end {
        g[base].place = BASE_C;
    }
    if reph {
        g[start].place = REPH;
    }
    if old {
        // Older fonts want the halant after the letters below.
        if let Some(i) = (base + 1..end).find(|&i| g[i].kind == H) {
            let j = (i + 1..end).rev().find(|&j| letter(&g[j]) || b == KNDA && g[j].kind == H).unwrap_or(i);
            if g[j].kind != H && j > i {
                g[i..=j].rotate_left(1);
            }
        }
    }
    // Signs go with what is before them.
    let mut last = START;
    for i in start..end {
        if matches!(g[i].kind, ZWJ | ZWNJ | N | CM | H) {
            g[i].place = last;
            if g[i].kind == H && g[i].place == PRE_M {
                if let Some(p) = g[start..i].iter().rev().map(|x| x.place).find(|p| *p != PRE_M) {
                    g[i].place = p;
                }
            }
        } else if g[i].place != SMVD {
            last = g[i].place;
        }
    }
    // Letters after the base take what is before them along.
    let mut owner = base;
    for i in (base + 1).min(end)..end {
        if letter(&g[i]) {
            let p = g[i].place;
            g[owner + 1..i].iter_mut().filter(|x| x.place < SMVD).for_each(|x| x.place = p);
            owner = i;
        } else if g[i].kind == M {
            owner = i;
        }
    }
    g[start..end].sort_by_key(|x| x.place);
    // Several signs before the letter are in the order they are written in
    // from right to left.
    let first = g[start..end].iter().position(|x| x.place == PRE_M).map(|i| i + start);
    if let Some(f) = first {
        let l = f + g[f..end].iter().take_while(|x| x.place == PRE_M).count();
        if l - f > 1 {
            g[f..l].reverse();
            // But each keeps its own marks after it.
            let mut i = f;
            for j in i..l {
                if g[j].kind == M {
                    g[i..=j].reverse();
                    i = j + 1;
                }
            }
        }
    }
    let base = (start..end).find(|&i| g[i].place == BASE_C).unwrap_or(end);
    // Which features go where.
    for x in g[start..end].iter_mut().take_while(|x| x.place == REPH) {
        x.mask |= bit(b"rphf");
    }
    let pre = bit(b"half") | if !old && !matches!(b, TELU | KNDA) { bit(b"blwf") } else { 0 };
    g[start..base].iter_mut().for_each(|x| x.mask |= pre);
    let post = bit(b"blwf") | bit(b"abvf") | bit(b"pstf");
    g[(base + 1).min(end)..end].iter_mut().for_each(|x| x.mask |= post);
    if old && b == DEVA {
        // Ra after the base, below it, unless a joiner says not to.
        for i in start..base.saturating_sub(1) {
            if g[i].kind == RA && g[i + 1].kind == H && (i + 2 == base || g[i + 2].kind != ZWJ) {
                g[i].mask |= bit(b"blwf");
                g[i + 1].mask |= bit(b"blwf");
            }
        }
    }
    if bit(b"pref") != 0 {
        for i in base..end.saturating_sub(2) {
            let i = i + 1;
            if tries(b"pref", &[g[i].gid, g[i + 1].gid]) {
                g[i].mask |= bit(b"pref");
                g[i + 1].mask |= bit(b"pref");
                break;
            }
        }
    }
    // Joiners after letters: one that keeps their half form away.
    for i in start + 1..end {
        if g[i].kind == ZWNJ {
            let mut j = i;
            while j > start {
                j -= 1;
                g[j].mask &= !bit(b"half");
                if letter(&g[j]) {
                    break;
                }
            }
        }
    }
}

/// Moves a glyph to another place, and those between along.
fn shift(g: &mut [Glyph], from: usize, to: usize) {
    if from < to {
        g[from..=to].rotate_left(1);
    } else {
        g[to..=from].rotate_right(1);
    }
}

/// The last reordering, after the parts of syllables have their shapes.
pub fn reorder_again(g: &mut [Glyph], script: u8, bit: &dyn Fn(&Tag) -> u32) {
    let b = block(script);
    let mut before = false;
    for (start, end) in syllables(g) {
        let mut word = before;
        before = g[start..end].iter().any(|x| x.kind != X && x.kind != SYMBOL);
        let mut pref = bit(b"pref");
        let mut base = start;
        while base < end {
            if g[base].place >= BASE_C {
                if pref != 0 && base + 1 < end {
                    if let Some(i) = (base + 1..end).find(|&i| g[i].mask & pref != 0) {
                        if !(g[i].substituted && g[i].ligated && !g[i].multiplied) {
                            base = i;
                            while base < end && halant(&g[base]) {
                                base += 1;
                            }
                            if base < end {
                                g[base].place = BASE_C;
                            }
                            pref = 0;
                        }
                    }
                }
                if b == MLYM && base < end {
                    let mut i = base + 1;
                    while i < end {
                        while i < end && joiner(&g[i]) {
                            i += 1;
                        }
                        if i == end || !halant(&g[i]) {
                            break;
                        }
                        i += 1;
                        while i < end && joiner(&g[i]) {
                            i += 1;
                        }
                        if i < end && letter(&g[i]) && g[i].place == BELOW_C {
                            base = i;
                            g[base].place = BASE_C;
                        }
                        i += 1;
                    }
                }
                if start < base && base < end && g[base].place > BASE_C {
                    base -= 1;
                }
                break;
            }
            base += 1;
        }
        if base == end && start < base && g[base - 1].kind == ZWJ && !g[base - 1].ligated {
            base -= 1;
        }
        if base < end {
            while start < base && (g[base].kind == N && !g[base].ligated || halant(&g[base])) {
                base -= 1;
            }
        }
        // Vowel signs before the letter: to the last halant before it that
        // is still seen.
        if start + 1 < end && start < base {
            let mut to = if base == end { base.saturating_sub(2).max(start) } else { base - 1 };
            if !matches!(b, MLYM | TAML) {
                loop {
                    while to > start && !(!g[to].ligated && matches!(g[to].kind, M | H)) {
                        to -= 1;
                    }
                    if halant(&g[to]) && g[to].place != PRE_M {
                        if to + 1 < end && g[to + 1].kind == ZWJ && !g[to + 1].ligated && to > start {
                            to -= 1;
                            continue;
                        }
                    } else {
                        to = start;
                    }
                    break;
                }
            }
            if start < to && g[to].place != PRE_M {
                let mut i = to;
                while i > start {
                    if g[i - 1].place == PRE_M {
                        let from = i - 1;
                        if from < base && base <= to {
                            base -= 1;
                        }
                        shift(g, from, to);
                        to -= 1;
                    }
                    i -= 1;
                }
            }
        }
        // The reph goes to where the script has it.
        if start + 1 < end && g[start].place == REPH && (g[start].kind == REPHA) != (g[start].ligated && !g[start].multiplied) {
            let place = match b {
                DEVA | GUJR => BEFORE_POST,
                BENG => AFTER_SUB,
                GURU => BEFORE_SUB,
                ORYA | MLYM => AFTER_MAIN,
                _ => AFTER_POST,
            };
            let mut to = None;
            let after_halant = |g: &[Glyph]| -> Option<usize> {
                let i = (start + 1..base).find(|&i| halant(&g[i]))?;
                Some(if i + 1 < base && joiner(&g[i + 1]) { i + 1 } else { i })
            };
            if place != AFTER_POST {
                to = after_halant(g);
            }
            if to.is_none() && place == AFTER_MAIN && base < end {
                let mut i = base;
                while i + 1 < end && g[i + 1].place <= AFTER_MAIN {
                    i += 1;
                }
                to = Some(i);
            }
            if to.is_none() && place == AFTER_SUB && base < end {
                let mut i = base;
                while i + 1 < end && !matches!(g[i + 1].place, POST_C | AFTER_POST | SMVD) {
                    i += 1;
                }
                to = Some(i);
            }
            let to = to.or_else(|| after_halant(g)).unwrap_or_else(|| {
                let mut i = end - 1;
                while i > start && g[i].place == SMVD {
                    i -= 1;
                }
                // Not between a vowel sign and its halant.
                if halant(&g[i]) && (base + 1..i).any(|k| g[k].kind == M && !g[k].ligated) {
                    i -= 1;
                }
                i
            });
            shift(g, start, to);
            if start < base && base <= to {
                base -= 1;
            }
        }
        // So does a letter that is shown before the others.
        if pref != 0 && base + 1 < end {
            if let Some(from) = (base + 1..end).find(|&i| g[i].mask & pref != 0) {
                if g[from].ligated && !g[from].multiplied {
                    let mut to = base;
                    if !matches!(b, MLYM | TAML) {
                        while to > start && !(!g[to - 1].ligated && matches!(g[to - 1].kind, M | H)) {
                            to -= 1;
                        }
                    }
                    if to > start && halant(&g[to - 1]) && to < end && joiner(&g[to]) {
                        to += 1;
                    }
                    shift(g, from, to);
                }
            }
        }
        // A vowel sign at the start of a word.
        if g[start].place == PRE_M && !std::mem::take(&mut word) {
            g[start].mask |= bit(b"init");
        }
    }
}

/// Khmer: signs before the letter, and the ro below that is shown there.
pub fn prepare_khmer(g: &mut [Glyph], bit: &dyn Fn(&Tag) -> u32) {
    let letter = |c: u32| matches!(c, 0x1780..=0x17B3 | 0x25CC | 0xA0);
    cut(g, |c| letter(c) || !matches!(c, 0x17B6..=0x17D3 | 0x17DD | 0x200C..=0x200D), |c| c == 0x17D2);
    let post = bit(b"blwf") | bit(b"abvf") | bit(b"pstf");
    for (start, end) in syllables(g) {
        g[start + 1..end].iter_mut().for_each(|x| x.mask |= post);
        let (mut coengs, mut i) = (0, start + 1);
        while i < end {
            if g[i].c == 0x17D2 && coengs <= 2 && i + 1 < end {
                coengs += 1;
                if g[i + 1].c == 0x179A {
                    g[i].mask |= bit(b"pref");
                    g[i + 1].mask |= bit(b"pref");
                    g[start..i + 2].rotate_right(2);
                    g[i + 2..end].iter_mut().for_each(|x| x.mask |= bit(b"cfar"));
                    coengs = 2;
                    i += 1;
                }
            } else if matches!(g[i].c, 0x17C1..=0x17C3) {
                shift(g, i, start);
            }
            i += 1;
        }
    }
}

/// Numbers syllables: each starts with a letter that nothing ties to the
/// one before.
fn cut(g: &mut [Glyph], starts: impl Fn(u32) -> bool, ties: impl Fn(u32) -> bool) {
    let mut n = 1;
    for i in 0..g.len() {
        if i > 0 && starts(g[i].c) && !ties(g[i - 1].c) {
            n += 1;
        }
        g[i].syllable = n;
    }
}

/// Myanmar: the vowel e and the medial ra before the letter, and a nga over
/// the next letter after it.
pub fn prepare_myanmar(g: &mut [Glyph]) {
    let letter = |c: u32| matches!(c, 0x1000..=0x102A | 0x103F..=0x1049 | 0x104E | 0x1050..=0x1055 | 0x105A..=0x105D | 0x1061 | 0x1065..=0x1066 | 0x106E..=0x1070 | 0x1075..=0x1081 | 0x108E | 0x1090..=0x1099 | 0xA9E0..=0xA9E4 | 0xA9E6..=0xA9FE | 0xAA60..=0xAA7A | 0xAA7E..=0xAA7F);
    let other = |c: u32| !matches!(c, 0x102B..=0x103E | 0x1056..=0x1059 | 0x105E..=0x1060 | 0x1062..=0x1064 | 0x1067..=0x106D | 0x1071..=0x1074 | 0x1082..=0x108D | 0x108F | 0x109A..=0x109D | 0xA9E5 | 0xAA7B..=0xAA7D | 0x200C..=0x200D);
    cut(g, |c| letter(c) || other(c), |c| c == 0x1039);
    for (start, end) in syllables(g) {
        let kinzi = end - start > 3 && matches!(g[start].c, 0x1004 | 0x101B | 0x105A) && g[start + 1].c == 0x103A && g[start + 2].c == 0x1039;
        let base = if kinzi { start + 3 } else { start };
        if !letter(g[base].c) {
            continue;
        }
        for x in &mut g[start..base] {
            x.place = BASE_C + 1;
        }
        g[base].place = BASE_C;
        let mut p = AFTER_MAIN;
        for i in base + 1..end {
            let c = g[i].c;
            g[i].place = match c {
                0x103C => PRE_C,
                0x1031 | 0x1084 => PRE_M,
                0xFE00..=0xFE0F => g[i - 1].place,
                0x102F..=0x1030 | 0x1058..=0x1059 if p <= BELOW_C => {
                    p = BELOW_C;
                    p
                }
                0x1032 | 0x1036 if p == BELOW_C => BEFORE_SUB,
                _ => {
                    if p == BELOW_C {
                        p = AFTER_SUB;
                    }
                    p
                }
            };
        }
        g[start..end].sort_by_key(|x| x.place);
    }
}

/// Other scripts with vowel signs before the letters.
pub fn prepare_stacked(g: &mut [Glyph]) {
    let sign = |c: u32| super::shape::is_mark(c) || matches!(c, 0xF3E..=0xF3F | 0x1923..=0x192B | 0x1930..=0x1938 | 0x1A19..=0x1A1A | 0x1A55..=0x1A7C | 0x1B04 | 0x1B35..=0x1B44 | 0x1B82 | 0x1BA1..=0x1BAD | 0x1BE7..=0x1BF3 | 0x1C24..=0x1C37 | 0xA880..=0xA881 | 0xA8B4..=0xA8C4 | 0xA983 | 0xA9B4..=0xA9C0 | 0xAA29..=0xAA36 | 0xAA43 | 0xAA4C..=0xAA4D | 0xABE3..=0xABED | 0x200C..=0x200D);
    cut(g, |c| !sign(c), |c| matches!(c, 0x1A60 | 0x1B44 | 0x1BAB | 0xA9C0));
    for (start, end) in syllables(g) {
        for i in start + 1..end {
            // Signs to the left of the letter, with those that are theirs.
            if matches!(g[i].c, 0x1A19 | 0x1A6E..=0x1A72 | 0x1B3E..=0x1B3F | 0x1BA6 | 0x1C27..=0x1C29 | 0xA9BA..=0xA9BB | 0xAA2F..=0xAA30 | 0x1A55) {
                shift(g, i, start);
            }
        }
    }
}
