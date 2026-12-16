//! Where lines may end in text: the rules of UAX #14, and between ASCII
//! characters the shorter ones of browsers.

use std::sync::OnceLock;

/// What a character is for the ends of lines.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u8)]
#[rustfmt::skip]
enum C {
    AL, B2, BA, BB, BK, CB, CJ, CL, CM, CP, CR, EB, EM, EX, GL, H3, HL, HY, ID, IN, IS, JL, JT, JV, LF, NL, NS, NU, OP, PO, PR,
    QU, QI, QF, RI, SA, SP, SY, WJ, ZW, ZWJ, EP,
}
use C::*;

#[rustfmt::skip]
const ALL: [C; 42] = [
    AL, B2, BA, BB, BK, CB, CJ, CL, CM, CP, CR, EB, EM, EX, GL, H3, HL, HY, ID, IN, IS, JL, JT, JV, LF, NL, NS, NU, OP, PO, PR,
    QU, QI, QF, RI, SA, SP, SY, WJ, ZW, ZWJ, EP,
];

/// What stands for the tags in a text, which are not seen here.
pub const TAG: char = '\u{2060}';

/// The class of a character, and whether it is as wide as East Asian ones.
fn class(c: char) -> (C, bool) {
    static T: OnceLock<Vec<(u32, u8)>> = OnceLock::new();
    // Differences to the place before, seven bits to a byte, and the class.
    let t = T.get_or_init(|| {
        let d = crate::filter::inflate::inflate_raw(include_bytes!("breaks.bin"), 4096).0;
        let (mut v, mut at, mut step, mut bits) = (Vec::with_capacity(1908), 0u32, 0u32, 0);
        let mut i = 0;
        while i + 1 < d.len() {
            step |= ((d[i] & 0x7F) as u32) << bits;
            bits += 7;
            if d[i] & 0x80 == 0 {
                at += step;
                v.push((at, d[i + 1]));
                (step, bits) = (0, 0);
                i += 1;
            }
            i += 1;
        }
        v
    });
    let v = t[t.partition_point(|e| e.0 <= c as u32).max(1) - 1].1;
    (ALL[(v & 63) as usize % 42], v & 64 != 0)
}

/// Whether a line may end before the character at `i`, when there is no
/// space there.
pub fn may_break(text: &[char], i: usize) -> bool {
    let b = text[i];
    let mut before = text[..i].iter().rev().copied().filter(|c| *c != TAG);
    let Some(a) = before.next() else { return false };
    if a.is_ascii_graphic() && b.is_ascii_graphic() {
        return match a {
            // After a letter it is no minus.
            '-' if b.is_ascii_digit() => before.next().is_some_and(|c| c.is_ascii_alphanumeric()),
            '-' => !matches!(b, '!' | '$' | ')' | ',' | '.' | '/' | ':' | ';' | '?' | ']' | '}'),
            '?' => !matches!(b, '!' | '"' | '\'' | ')' | ',' | '.' | '/' | ':' | ';' | '?' | ']' | '}'),
            '$' | '\'' | '(' | '/' | '<' | '@' | '[' | '^' | '_' | '`' | '{' => false,
            _ => !a.is_ascii_alphanumeric() && matches!(b, '(' | '<' | '[' | '{'),
        };
    }
    if a.is_ascii() && b.is_ascii() || b == '\u{A0}' && a.is_ascii() || a == '\u{A0}' && b.is_ascii() {
        return false;
    }
    // Most of the pairs in Chinese text.
    let plain = |c: char| matches!(c, '\u{4E00}'..='\u{9FFF}');
    plain(a) && plain(b) || rules(text, i)
}

/// The characters of a text as the rules see them: marks go with what is
/// before them.
struct View<'a> {
    text: &'a [char],
}

impl View<'_> {
    /// The one before a place, with the place where it starts.
    fn back(&self, mut i: usize) -> Option<(usize, C, bool)> {
        let mut mark = None;
        while i > 0 {
            i -= 1;
            if self.text[i] == TAG {
                continue;
            }
            let (c, wide) = class(self.text[i]);
            match c {
                CM | ZWJ => mark = Some((i, AL, false)),
                // Marks after these are letters by themselves.
                BK | CR | LF | NL | SP | ZW if mark.is_some() => return mark,
                _ => return Some((i, known(c), wide)),
            }
        }
        mark
    }

    /// The one from a place on, and the place after its marks.
    fn ahead(&self, mut i: usize) -> Option<(usize, C, bool)> {
        while i < self.text.len() && self.text[i] == TAG {
            i += 1;
        }
        let (c, wide) = class(*self.text.get(i)?);
        i += 1;
        if !matches!(c, BK | CR | LF | NL | SP | ZW) {
            while i < self.text.len() && (self.text[i] == TAG || matches!(class(self.text[i]).0, CM | ZWJ)) {
                i += 1;
            }
        }
        Some((i, if matches!(c, CM | ZWJ) { AL } else { known(c) }, wide))
    }
}

fn known(c: C) -> C {
    match c {
        SA => AL,
        CJ => ID,
        c => c,
    }
}

fn rules(text: &[char], i: usize) -> bool {
    let v = View { text };
    let last = text[..i].iter().rev().find(|c| **c != TAG).copied().unwrap_or(' ');
    let raw = class(text[i]).0;
    let was = class(last).0;
    let Some((p, a, aw)) = v.back(i) else { return false };
    let Some((q, b, bw)) = v.ahead(i) else { return false };
    let hard = |c: C| matches!(c, BK | CR | LF | NL);
    if hard(was) {
        return !(was == CR && raw == LF);
    }
    if hard(raw) || matches!(raw, SP | ZW) {
        return false;
    }
    // What was before the spaces.
    let mut x = Some((p, a, aw));
    while let Some((k, SP, _)) = x {
        x = v.back(k);
    }
    let x = x.map_or((0, BK, false), |x| x);
    if x.1 == ZW {
        return true;
    }
    if was == ZWJ {
        return false;
    }
    if matches!(raw, CM | ZWJ) && !matches!(was, SP | ZW) {
        return false;
    }
    if a == WJ || b == WJ || a == GL || b == GL && !matches!(a, SP | BA | HY) {
        return false;
    }
    if matches!(b, CL | CP | EX | SY) || x.1 == OP {
        return false;
    }
    let quote = |c: C| matches!(c, QU | QI | QF);
    let two = v.back(p);
    if x.1 == QI && v.back(x.0).is_none_or(|y| hard(y.1) || quote(y.1) || matches!(y.1, OP | GL | SP | ZW)) {
        return false;
    }
    let next = v.ahead(q);
    if b == QF && next.is_none_or(|n| hard(n.1) || quote(n.1) || matches!(n.1, SP | GL | WJ | CL | CP | EX | IS | SY | ZW)) {
        return false;
    }
    if b == IS {
        return a == SP && next.is_some_and(|n| n.1 == NU);
    }
    if matches!(x.1, CL | CP) && b == NS || x.1 == B2 && b == B2 {
        return false;
    }
    if a == SP {
        return true;
    }
    if matches!(b, QU | QF) || matches!(a, QU | QI) {
        return false;
    }
    if quote(b) && (!aw || next.is_none_or(|n| !n.2)) || quote(a) && (!bw || two.is_none_or(|t| !t.2)) {
        return false;
    }
    if a == CB || b == CB {
        return true;
    }
    let letter = |c: C| matches!(c, AL | HL);
    if (a == HY || last == '\u{2010}') && letter(b) && two.is_none_or(|t| hard(t.1) || matches!(t.1, SP | ZW | CB | GL)) {
        return false;
    }
    if matches!(b, BA | HY | NS | IN) || a == BB || a == SY && b == HL {
        return false;
    }
    if (a == HY || a == BA && !aw) && b != HL && two.is_some_and(|t| t.1 == HL) {
        return false;
    }
    if letter(a) && b == NU || a == NU && letter(b) {
        return false;
    }
    let picture = |c: C| matches!(c, ID | EB | EM | EP);
    if a == PR && picture(b) || picture(a) && b == PO {
        return false;
    }
    let sign = |c: C| matches!(c, PR | PO);
    if sign(a) && letter(b) || letter(a) && sign(b) {
        return false;
    }
    // Numbers, with what is in and around them.
    let number = |mut t: Option<(usize, C, bool)>, closed: bool| {
        if closed && t.is_some_and(|t| matches!(t.1, CL | CP)) {
            t = v.back(t.unwrap().0);
        }
        while let Some((k, SY | IS, _)) = t {
            t = v.back(k);
        }
        t.is_some_and(|t| t.1 == NU)
    };
    if sign(b) && number(Some((p, a, aw)), true) || b == NU && (matches!(a, PO | PR | HY | IS) || number(Some((p, a, aw)), false)) {
        return false;
    }
    if sign(a) && b == OP && next.is_some_and(|n| n.1 == NU || n.1 == IS && v.ahead(n.0).is_some_and(|m| m.1 == NU)) {
        return false;
    }
    // Korean syllables.
    let open = |c: char| (c as u32).wrapping_sub(0xAC00) % 28 == 0;
    let korean = |c: C| matches!(c, JL | JV | JT | H3);
    match (a, b) {
        (JL, JL | JV | H3) | (JV, JV | JT) | (JT, JT) | (H3, JT) => return false,
        (H3, JV) if open(text[p]) => return false,
        _ => {}
    }
    if korean(a) && b == PO || a == PR && korean(b) || letter(a) && letter(b) || a == IS && letter(b) {
        return false;
    }
    if (letter(a) || a == NU) && b == OP && !bw || a == CP && !aw && (letter(b) || b == NU) {
        return false;
    }
    if a == RI && b == RI {
        let mut count = 0;
        let mut k = i;
        while let Some((j, RI, _)) = v.back(k) {
            (count, k) = (count + 1, j);
        }
        return count % 2 == 0;
    }
    !(matches!(a, EB | EP) && b == EM)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shown(t: &str) -> String {
        let v: Vec<char> = t.chars().collect();
        v.iter().enumerate().flat_map(|(i, c)| [if i > 0 && may_break(&v, i) { '|' } else { '\0' }, *c]).filter(|c| *c != '\0').collect()
    }

    #[test]
    fn rules_of_unicode() {
        for s in ["pass-|1.9", "a -1", "f.|(x)", "x?|b", "(«a»)", "日|本|語、|中", "价|格|￥100", "100％|は", "a|\u{2014}|b", "a\u{FEFF}-|b", "한|국|어", "🇺🇿|🇺🇸", "👩\u{200D}👧|👍🏽", "e\u{301}x", "שלום-|עולם", "10\u{A0}km", "a\u{200B}|b", "5,000€"] {
            assert_eq!(shown(&s.replace('|', "")), s);
        }
    }
}
