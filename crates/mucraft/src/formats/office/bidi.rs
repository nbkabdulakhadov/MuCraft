//! Right-to-left text: the order of characters in a line (the implicit part
//! of the Unicode bidirectional algorithm, UAX #9) and the joining forms of
//! Arabic letters.

#[derive(Clone, Copy, PartialEq, Debug)]
enum Class {
    L,
    R,
    Al,
    En,
    An,
    /// Separators and terminators of numbers.
    Es,
    Cs,
    Et,
    Nsm,
    Ws,
    On,
}

fn class(c: char) -> Class {
    use Class::*;
    match c as u32 {
        0x30..=0x39 | 0xB2 | 0xB3 | 0xB9 | 0x6F0..=0x6F9 | 0x2070..=0x2079 => En,
        0x2B | 0x2D | 0x2212 => Es,
        0x2C | 0x2E | 0x2F | 0x3A | 0xA0 | 0x60C => Cs,
        0x23..=0x25 | 0xA2..=0xA5 | 0xB0 | 0xB1 | 0x66A | 0x2030..=0x2034 | 0x20A0..=0x20CF => Et,
        0x660..=0x669 | 0x66B | 0x66C | 0x600..=0x605 => An,
        0x591..=0x5BD | 0x5BF | 0x5C1 | 0x5C2 | 0x5C4 | 0x5C5 | 0x610..=0x61A | 0x64B..=0x65F | 0x670 | 0x6D6..=0x6DC | 0x300..=0x36F => Nsm,
        0x590..=0x5FF | 0x7C0..=0x85F | 0xFB1D..=0xFB4F | 0x200F => R,
        0x600..=0x7BF | 0x860..=0x8FF | 0xFB50..=0xFDFF | 0xFE70..=0xFEFE => Al,
        0x20 | 0x9 | 0x2000..=0x200A | 0x2028 | 0x3000 => Ws,
        0x21..=0x22 | 0x26..=0x2A | 0x3B..=0x40 | 0x5B..=0x60 | 0x7B..=0x7E | 0xA1 | 0xA6..=0xA9 | 0xAB..=0xAE | 0xB4 | 0xB6..=0xB8 | 0xBB..=0xBF | 0xD7 | 0xF7 | 0x2010..=0x2029 | 0x2035..=0x205E
        | 0x2190..=0x2BFF | 0x3001..=0x3004 | 0x3008..=0x3020 | 0xFF01..=0xFF0F => On,
        _ => L,
    }
}

/// Whether text has characters written from right to left.
pub fn has_rtl(s: &str) -> bool {
    s.chars().any(|c| c as u32 >= 0x590 && matches!(class(c), Class::R | Class::Al | Class::An))
}

/// The embedding level of every character of a paragraph.
pub fn levels(text: &[char], rtl: bool) -> Vec<u8> {
    use Class::*;
    let base = rtl as u8;
    let sor = if rtl { R } else { L };
    let mut t: Vec<Class> = text.iter().map(|&c| class(c)).collect();
    let n = t.len();
    // Numbers and marks.
    let (mut prev, mut strong) = (sor, sor);
    for i in 0..n {
        if t[i] == Nsm {
            t[i] = prev;
        }
        match t[i] {
            L | R | Al => strong = t[i],
            En if strong == Al => t[i] = An,
            _ => {}
        }
        prev = t[i];
    }
    for i in 1..n.saturating_sub(1) {
        if t[i - 1] == t[i + 1] && (t[i] == Es && t[i - 1] == En || t[i] == Cs && matches!(t[i - 1], En | An)) {
            t[i] = t[i - 1];
        }
    }
    let mut i = 0;
    while i < n {
        if t[i] != Et {
            i += 1;
            continue;
        }
        let s = i;
        while i < n && t[i] == Et {
            i += 1;
        }
        let by_number = s > 0 && t[s - 1] == En || i < n && t[i] == En;
        t[s..i].fill(if by_number { En } else { On });
    }
    strong = sor;
    for c in t.iter_mut() {
        match *c {
            L | R => strong = *c,
            Al => {
                *c = R;
                strong = R;
            }
            En if strong == L => *c = L,
            Es | Cs => *c = On,
            _ => {}
        }
    }
    let side = |c: Class| if c == L { L } else { R };
    // A pair of brackets goes with what is in it: the direction of the
    // paragraph if that occurs there, else that of the text before it.
    let mut open: Vec<(char, usize)> = Vec::new();
    let mut pairs: Vec<(usize, usize)> = Vec::new();
    for (i, &c) in text.iter().enumerate().filter(|(i, _)| t[*i] == On) {
        match c {
            '(' | '[' | '{' => open.push((mirrored(c), i)),
            ')' | ']' | '}' => {
                if let Some(k) = open.iter().rposition(|o| o.0 == c) {
                    pairs.push((open[k].1, i));
                    open.truncate(k);
                }
            }
            _ => {}
        }
    }
    pairs.sort_unstable();
    for (a, b) in pairs {
        let inside = |want: Class| t[a + 1..b].iter().any(|c| !matches!(c, Ws | On) && side(*c) == want);
        let d = if inside(sor) {
            sor
        } else if inside(if rtl { L } else { R }) {
            t[..a].iter().rev().find(|c| !matches!(c, Ws | On)).map_or(sor, |c| side(*c))
        } else {
            continue;
        };
        (t[a], t[b]) = (d, d);
    }
    // Neutrals take the direction around them if both sides agree.
    let mut i = 0;
    while i < n {
        if !matches!(t[i], Ws | On) {
            i += 1;
            continue;
        }
        let s = i;
        while i < n && matches!(t[i], Ws | On) {
            i += 1;
        }
        let a = if s > 0 { side(t[s - 1]) } else { sor };
        let b = if i < n { side(t[i]) } else { sor };
        t[s..i].fill(if a == b { a } else { sor });
    }
    t.iter()
        .map(|c| match (base, c) {
            (0, L) => 0,
            (0, R) => 1,
            (0, _) => 2,
            (_, R) => 1,
            _ => 2,
        })
        .collect()
}

/// The order to draw `levels` in, from the left.
pub fn visual_order(levels: &[u8]) -> Vec<usize> {
    let mut order: Vec<usize> = (0..levels.len()).collect();
    let max = levels.iter().copied().max().unwrap_or(0);
    for l in (1..=max).rev() {
        let mut i = 0;
        while i < order.len() {
            if levels[order[i]] < l {
                i += 1;
                continue;
            }
            let s = i;
            while i < order.len() && levels[order[i]] >= l {
                i += 1;
            }
            order[s..i].reverse();
        }
    }
    order
}

/// The mirror image of a bracket.
pub fn mirrored(c: char) -> char {
    const PAIRS: &str = "()[]{}<>«»‹›≤≥⟨⟩";
    let mut p = PAIRS.chars();
    while let (Some(a), Some(b)) = (p.next(), p.next()) {
        if c == a {
            return b;
        }
        if c == b {
            return a;
        }
    }
    c
}

/// First presentation form of an Arabic letter (isolated, final, then
/// initial and medial ones for letters that join on both sides).
fn forms(c: char) -> Option<(u32, bool)> {
    // Letters from U+0621 on: whether they join on both sides.
    const DUAL: [bool; 26] =
        [false, false, false, false, false, true, false, true, false, true, true, true, true, true, false, false, false, false, true, true, true, true, true, true, true, true];
    let u = c as u32;
    let run = |from: u32, first: u32, dual: &[bool]| {
        let i = (u - from) as usize;
        let at = dual[..i].iter().map(|&d| if d { 4 } else { 2 }).sum::<u32>();
        (first + at, dual[i])
    };
    Some(match u {
        // Hamza has only an isolated form, one code before the others.
        0x621 => (0xFE80, false),
        0x622..=0x63A => run(0x622, 0xFE81, &DUAL[1..]),
        0x641..=0x64A => run(0x641, 0xFED1, &[true, true, true, true, true, true, true, false, false, true]),
        0x67E => (0xFB56, true),
        0x686 => (0xFB7A, true),
        0x698 => (0xFB8A, false),
        0x6A9 => (0xFB8E, true),
        0x6AF => (0xFB92, true),
        0x6CC => (0xFBFC, true),
        _ => return None,
    })
}

/// Replaces Arabic letters by the forms they take beside their neighbours.
/// A lam-alef pair becomes one character, the other is left as U+200D.
pub fn shape_arabic(text: &mut [char]) {
    let mark = |c: char| class(c) == Class::Nsm;
    let joins_next = |c: char| c == '\u{640}' || c == '\u{200D}' || forms(c).is_some_and(|f| f.1);
    let joins_prev = |c: char| c == '\u{640}' || c == '\u{200D}' || c != '\u{621}' && forms(c).is_some();
    let src = text.to_vec();
    let near = |mut i: usize, back: bool| loop {
        if back && i == 0 || !back && i + 1 >= src.len() {
            return None;
        }
        i = if back { i - 1 } else { i + 1 };
        if !mark(src[i]) {
            return Some(i);
        }
    };
    let mut i = 0;
    while i < src.len() {
        if let Some((first, dual)) = forms(src[i]) {
            let before = src[i] != '\u{621}' && near(i, true).is_some_and(|p| joins_next(src[p]));
            let next = near(i, false);
            let alef = match next.map(|n| src[n]) {
                Some('\u{622}') => 0xFEF5,
                Some('\u{623}') => 0xFEF7,
                Some('\u{625}') => 0xFEF9,
                Some('\u{627}') => 0xFEFB,
                _ => 0,
            };
            if src[i] == '\u{644}' && alef != 0 {
                text[i] = char::from_u32(alef + before as u32).unwrap_or(src[i]);
                let n = next.unwrap();
                text[n] = '\u{200D}';
                i = n + 1;
                continue;
            }
            let after = dual && next.is_some_and(|n| joins_prev(src[n]));
            text[i] = char::from_u32(first + before as u32 + 2 * after as u32).unwrap_or(src[i]);
        }
        i += 1;
    }
}

/// The plain letter of a joining form, for fonts without the form.
pub fn unshaped(c: char) -> Option<char> {
    if !matches!(c as u32, 0xFB50..=0xFEFC) {
        return None;
    }
    (0x621..=0x6CC).filter_map(char::from_u32).find(|&b| forms(b).is_some_and(|(f, dual)| (f..f + if dual { 4 } else { 2 }).contains(&(c as u32))))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn show(s: &str, rtl: bool) -> String {
        let c: Vec<char> = s.chars().collect();
        visual_order(&levels(&c, rtl)).into_iter().map(|i| c[i]).collect()
    }

    #[test]
    fn order() {
        assert_eq!(show("abc", false), "abc");
        assert_eq!(show("ab אבג cd", false), "ab גבא cd");
        assert_eq!(show("אב 12 גד", true), "דג 12 בא");
        assert_eq!(show("HE: אב.", true), ".בא :HE");
        assert_eq!(show("אב (x) 3.5%", true), "3.5% (x) בא".replace('(', "\u{1}").replace(')', "(").replace('\u{1}', ")"));
    }

    #[test]
    fn arabic_forms() {
        let mut t: Vec<char> = "مرحبا سلام".chars().collect();
        shape_arabic(&mut t);
        let u: Vec<u32> = t.iter().map(|&c| c as u32).collect();
        // meem initial, reh final, hah initial, beh medial, alef final; space;
        // seen initial, lam-alef final, (joined), meem isolated.
        assert_eq!(u, [0xFEE3, 0xFEAE, 0xFEA3, 0xFE92, 0xFE8E, 0x20, 0xFEB3, 0xFEFC, 0x200D, 0xFEE1]);
        assert_eq!(unshaped('\u{FEE3}'), Some('م'));
        assert_eq!(unshaped('\u{FE8E}'), Some('ا'));
        assert_eq!(forms('ي'), Some((0xFEF1, true)));
        assert_eq!(forms('غ'), Some((0xFECD, true)));
    }
}
