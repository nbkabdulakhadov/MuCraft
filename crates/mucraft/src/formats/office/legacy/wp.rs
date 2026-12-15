//! What the versions of WordPerfect have in common.

use super::super::word::{Chars, Line, LineHeight, Para, Row, Section};
use super::flow::{Flow, Look};

/// A length in 1200ths of an inch.
pub fn pt(v: u16) -> f32 {
    v as f32 * 0.06
}

pub fn page() -> Section {
    Section { header: 72.0, footer: 72.0, ..Section::default() }
}

/// Switches an attribute by its number.
pub fn attribute(attrs: &mut u32, n: u8, on: bool) {
    if n < 32 {
        *attrs = if on { *attrs | 1 << n } else { *attrs & !(1 << n) };
    }
}

/// Gives characters the attributes that are on.
pub fn set_look(l: &mut Look, attrs: u32) {
    let on = |n: u32| attrs >> n & 1 != 0;
    let c = &mut l.chars;
    let factor = [2.0, 1.5, 1.2, 0.8, 0.6].into_iter().enumerate().find(|f| on(f.0 as u32)).map_or(1.0, |f| f.1);
    c.size = l.size * factor;
    c.vert = if on(5) { 1 } else if on(6) { -1 } else { 0 };
    c.italic = on(8) || l.slant;
    c.bold = on(12) || l.heavy;
    c.strike = on(13);
    c.underline = if on(11) { "double" } else if on(14) { "single" } else { "" };
    c.small_caps = on(15);
    if on(10) {
        c.color = Some([0xC0, 0, 0]);
    } else if c.color == Some([0xC0, 0, 0]) {
        c.color = None;
    }
}

/// Sets the font by the name that a printer has for it.
pub fn font_name(f: &mut Flow, name: &str) {
    let name = name.split(['(', '[']).next().unwrap_or("").trim();
    let mut words: Vec<&str> = name.split_whitespace().collect();
    let (mut heavy, mut slant) = (false, false);
    while words.len() > 1 {
        match words[words.len() - 1].to_ascii_lowercase().as_str() {
            "bold" => heavy = true,
            "italic" | "oblique" => slant = true,
            "regular" | "standaard" | "standard" | "normal" | "medium" | "scalable" | "pitch" | "pt" | "cpi" | "port" | "land" => {}
            w if w.starts_with(|c: char| c.is_ascii_digit()) => {}
            _ => break,
        }
        words.pop();
    }
    let name = words.join(" ");
    let known = match name.to_ascii_lowercase().as_str() {
        "cg times" | "dutch" | "dutch 801" | "times" | "times roman" | "tms rmn" | "roman-ws" | "dutch roman" => "Times New Roman",
        "univers" | "swiss" | "swiss 721" | "swiss roman" | "helv" | "helvetica" | "sans serif" | "letter gothic" if name != "Letter Gothic" => "Arial",
        "courier" | "line printer" | "letter gothic" | "prestige" | "prestige elite" | "pica" | "elite" | "lineprinter" => "Courier New",
        _ => "",
    };
    f.look.chars.font = if known.is_empty() { name } else { known.into() };
    (f.look.heavy, f.look.slant) = (heavy, slant);
}

/// Today, in the format that a code for the date has: digits stand for its
/// parts, other characters for themselves.
pub fn date(format: &[u8]) -> String {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64);
    moment(format, now)
}

fn moment(format: &[u8], now: i64) -> String {
    const MONTHS: [&str; 12] = ["January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November", "December"];
    const DAYS: [&str; 7] = ["Thursday", "Friday", "Saturday", "Sunday", "Monday", "Tuesday", "Wednesday"];
    let (days, secs) = (now.div_euclid(86_400), now.rem_euclid(86_400));
    // Years that start in March, in groups of four hundred.
    let z = days + 719_468;
    let n = z.rem_euclid(146_097);
    let y = (n - n / 1460 + n / 36_524 - n / 146_096) / 365;
    let yday = n - (365 * y + y / 4 - y / 100);
    let m = (5 * yday + 2) / 153;
    let (day, month) = (yday - (153 * m + 2) / 5 + 1, (m + 2) % 12 + 1);
    let year = y + z.div_euclid(146_097) * 400 + (month <= 2) as i64;
    let (hour, minute) = (secs / 3600, secs / 60 % 60);
    let mut out = String::new();
    // Pad to two digits, or shorten a name.
    let mut pad = None;
    for &c in format.iter().take_while(|c| **c != 0) {
        let mut number = |v: i64| match pad {
            Some('0') => out.push_str(&format!("{v:02}")),
            Some(_) => out.push_str(&format!("{v:2}")),
            None => out.push_str(&v.to_string()),
        };
        match c {
            b'1' => number(day),
            b'2' => number(month),
            b'4' => number(year),
            b'5' => out.push_str(&format!("{:02}", year % 100)),
            b'7' => number(hour),
            b'8' => number((hour + 11) % 12 + 1),
            b'9' => out.push_str(&format!("{minute:02}")),
            b'0' => out.push_str(if hour < 12 { "am" } else { "pm" }),
            b'3' | b'6' => {
                let name = if c == b'3' { MONTHS[(month - 1) as usize] } else { DAYS[days.rem_euclid(7) as usize] };
                out.push_str(if pad.is_some() { &name[..3] } else { name });
            }
            b'%' | b'$' => {
                pad = Some(if c == b'%' { '0' } else { ' ' });
                continue;
            }
            0x20..0x7F => out.push(c as char),
            _ => {}
        }
        pad = None;
    }
    out
}

#[cfg(test)]
mod tests {
    #[test]
    fn dates() {
        // 1984-12-25 22:55:00, a Tuesday.
        let t = 472_863_300;
        assert_eq!(super::moment(b"3 1, 4", t), "December 25, 1984");
        assert_eq!(super::moment(b"%6 %3 1, 4\0x", t), "Tue Dec 25, 1984");
        assert_eq!(super::moment(b"%2/%1/5 (6) 8:90", 946_684_800), "01/01/00 (Saturday) 12:00am");
    }
}

/// A colour of which a share of hundred parts is printed.
pub fn shade(c: [u8; 3], percent: u8) -> [u8; 3] {
    let p = percent.min(100) as u32;
    c.map(|v| (255 - (255 - v as u32) * p / 100) as u8)
}

/// Gives the outer sides of a table (top, right, bottom, left) other lines.
pub fn frame(rows: &mut [Row], outer: &[Option<Line>; 4]) {
    let last = rows.len().saturating_sub(1);
    for (i, r) in rows.iter_mut().enumerate() {
        let end = r.cells.len().saturating_sub(1);
        for (k, c) in r.cells.iter_mut().enumerate() {
            for (side, at) in [(0, i == 0), (1, k == end), (2, i == last), (3, k == 0)] {
                if at && outer[side].is_some() {
                    c.borders[side] = outer[side];
                }
            }
        }
    }
}

/// Headers, footers and page numbers, which codes in the text set for the
/// pages that follow.
#[derive(Default)]
pub struct Heads {
    /// Headers A and B, footers A and B: on which pages (1 odd, 2 even)
    /// they are, and their paragraphs.
    parts: [(u8, String); 4],
    /// Page numbers at the bottom, where on odd and on even pages.
    number: Option<(bool, [&'static str; 2], Chars)>,
}

impl Heads {
    pub fn margin(&mut self, f: &mut Flow, bottom: bool, v: f32) {
        f.pages(|s| {
            if bottom {
                (s.margin[2], s.footer) = (v, v);
            } else {
                (s.margin[0], s.header) = (v, v);
            }
        });
    }

    pub fn set(&mut self, f: &mut Flow, which: usize, pages: u8, text: String) {
        self.parts[which] = (pages, text);
        self.rebuild(f);
    }

    /// Page numbers at a place: 1 to 3 at the top, left to right, 4 at the
    /// outer side there, 5 to 8 the same at the bottom.
    pub fn numbers(&mut self, f: &mut Flow, place: u8, chars: Chars) {
        let sides = match (place + 3) % 4 {
            0 => ["left"; 2],
            1 => ["center"; 2],
            2 => ["right"; 2],
            _ => ["right", "left"],
        };
        self.number = (1..=8).contains(&place).then_some((place > 4, sides, chars));
        self.rebuild(f);
    }

    /// The paragraphs at the top or the bottom of odd or even pages.
    fn text(&self, f: &mut Flow, bottom: bool, even: bool, hidden: [bool; 5]) -> String {
        let from = if bottom { 2 } else { 0 };
        let mut t: String = (from..from + 2).filter(|i| !hidden[*i] && self.parts[*i].0 >> even as u8 & 1 != 0).map(|i| self.parts[i].1.as_str()).collect();
        if let Some((at, sides, chars)) = self.number.as_ref().filter(|n| n.0 == bottom && !hidden[4]) {
            f.w.open();
            f.w.field(chars, "PAGE", "1");
            f.w.para(&Para { align: sides[even as usize], ..Para::default() }, chars);
            let n = f.w.close();
            if *at {
                t.push_str(&n);
            } else {
                t.insert_str(0, &n);
            }
        }
        if !t.is_empty() {
            // Some space to the text.
            f.w.open();
            f.w.para(&Para { line: LineHeight::Exactly(12.0), ..Para::default() }, &Chars::default());
            let gap = f.w.close();
            t = if bottom { gap + &t } else { t + &gap };
        }
        t
    }

    fn rebuild(&self, f: &mut Flow) {
        for bottom in [false, true] {
            let t = [false, true].map(|even| self.text(f, bottom, even, [false; 5]));
            let mut ids = [None; 3];
            if t.iter().any(|t| !t.is_empty()) {
                let odd = f.w.header(&t[0], bottom);
                ids[2] = Some(odd);
                ids[1] = if t[0] == t[1] { Some(odd) } else { Some(f.w.header(&t[1], bottom)) };
                f.w.even_odd |= t[0] != t[1];
            }
            f.pages(|s| if bottom { s.footers = ids } else { s.headers = ids });
        }
    }

    /// Leaves some of them out on this page: headers A and B, footers A and
    /// B, numbers.
    pub fn suppress(&mut self, f: &mut Flow, hidden: [bool; 5]) {
        if !f.at_top() {
            return;
        }
        for bottom in [false, true] {
            let t = self.text(f, bottom, false, hidden);
            let id = if t.is_empty() { None } else { Some(f.w.header(&t, bottom)) };
            f.pages(|s| {
                s.title = true;
                if bottom {
                    s.footers[0] = id;
                } else {
                    s.headers[0] = id;
                }
            });
        }
    }
}
