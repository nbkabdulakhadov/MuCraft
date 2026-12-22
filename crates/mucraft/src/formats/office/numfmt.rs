//! Number formats as spreadsheets write them (`#,##0.00;[Red]-0`, dates,
//! fractions, …), ECMA-376 part 1, 18.8.30.

use super::locale::Locale;

/// A formatted value: the text, a colour the format asks for, and where a
/// `*` wants the cell filled (position in the text and the character).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Shown {
    pub text: String,
    pub color: Option<[u8; 3]>,
    pub fill: Option<(usize, char)>,
}

#[derive(Debug, Clone, PartialEq)]
enum Tok {
    /// Digit places.
    Digit(char),
    Point,
    Comma,
    Percent,
    /// `E+` or `E-`.
    Exp(bool),
    Slash,
    Lit(String),
    /// Year, month, day, hour, minute, second and their number of letters.
    Date(char, usize),
    AmPm(String),
    /// `[h]`, `[mm]`, `[ss]`.
    Elapsed(char, usize),
    /// Digits of a second.
    Fraction(usize),
    Text,
    General,
    Fill(char),
}

struct Section {
    /// It is in a language of its own.
    own: bool,
    toks: Vec<Tok>,
    color: Option<[u8; 3]>,
    cond: Option<(char, f64)>,
}

fn color_name(n: &str) -> Option<[u8; 3]> {
    Some(match n.to_ascii_lowercase().as_str() {
        "black" => [0; 3],
        "white" => [255; 3],
        "red" => [255, 0, 0],
        "green" => [0, 255, 0],
        "blue" => [0, 0, 255],
        "yellow" => [255, 255, 0],
        "magenta" => [255, 0, 255],
        "cyan" => [0, 255, 255],
        _ => return None,
    })
}

fn parse_section(s: &str) -> Section {
    let c: Vec<char> = s.chars().collect();
    let mut out = Section { own: false, toks: Vec::new(), color: None, cond: None };
    let mut i = 0;
    let lit = |t: &mut Vec<Tok>, s: &str| match t.last_mut() {
        Some(Tok::Lit(l)) => l.push_str(s),
        _ => t.push(Tok::Lit(s.to_string())),
    };
    while i < c.len() {
        let ch = c[i];
        match ch {
            '"' => {
                let end = c[i + 1..].iter().position(|x| *x == '"').map_or(c.len(), |e| i + 1 + e);
                lit(&mut out.toks, &c[i + 1..end].iter().collect::<String>());
                i = end + 1;
                continue;
            }
            '\\' | '!' => {
                if let Some(n) = c.get(i + 1) {
                    lit(&mut out.toks, &n.to_string());
                }
                i += 2;
                continue;
            }
            '_' => {
                lit(&mut out.toks, " ");
                i += 2;
                continue;
            }
            '*' => {
                if let Some(n) = c.get(i + 1) {
                    out.toks.push(Tok::Fill(*n));
                }
                i += 2;
                continue;
            }
            '[' => {
                let end = c[i..].iter().position(|x| *x == ']').map_or(c.len(), |e| i + e);
                let body: String = c[(i + 1).min(end)..end].iter().collect();
                i = end + 1;
                let low = body.to_ascii_lowercase();
                if let Some(col) = color_name(&body) {
                    out.color = Some(col);
                } else if let Some(op) = body.chars().next().filter(|c| matches!(c, '<' | '>' | '=')) {
                    let rest = body.trim_start_matches(['<', '>', '=']);
                    let two: String = body.chars().take(2).collect();
                    let k = match two.as_str() {
                        "<=" => 'l',
                        ">=" => 'g',
                        "<>" => 'n',
                        _ => op,
                    };
                    out.cond = rest.trim().parse().ok().map(|v| (k, v));
                } else if let Some(r) = body.strip_prefix('$') {
                    // A currency sign, then the language.
                    let mut r = r.split('-');
                    lit(&mut out.toks, r.next().unwrap_or(""));
                    out.own |= r.next().is_some();
                } else if !low.is_empty() && (low.chars().all(|x| x == 'h') || low.chars().all(|x| x == 'm') || low.chars().all(|x| x == 's')) {
                    out.toks.push(Tok::Elapsed(low.chars().next().unwrap(), low.len()));
                }
                continue;
            }
            '0' | '#' | '?' => out.toks.push(Tok::Digit(ch)),
            '.' => {
                // Parts of a second follow seconds.
                let n = c[i + 1..].iter().take_while(|x| **x == '0').count();
                let after_s = matches!(out.toks.last(), Some(Tok::Date('s', _) | Tok::Elapsed('s', _)));
                if n > 0 && after_s {
                    out.toks.push(Tok::Fraction(n));
                    i += 1 + n;
                    continue;
                }
                out.toks.push(Tok::Point);
            }
            ',' => out.toks.push(Tok::Comma),
            '%' => out.toks.push(Tok::Percent),
            '/' => out.toks.push(Tok::Slash),
            '@' => out.toks.push(Tok::Text),
            'E' | 'e' if matches!(c.get(i + 1), Some('+' | '-')) => {
                out.toks.push(Tok::Exp(c[i + 1] == '+'));
                i += 2;
                continue;
            }
            'G' | 'g' if s[s.char_indices().nth(i).map_or(0, |x| x.0)..].to_ascii_lowercase().starts_with("general") => {
                out.toks.push(Tok::General);
                i += 7;
                continue;
            }
            'A' | 'a' => {
                let rest: String = c[i..].iter().collect();
                let up = rest.to_ascii_uppercase();
                if up.starts_with("AM/PM") {
                    out.toks.push(Tok::AmPm("AM/PM".into()));
                    i += 5;
                    continue;
                }
                if up.starts_with("A/P") {
                    out.toks.push(Tok::AmPm(rest.chars().take(3).collect()));
                    i += 3;
                    continue;
                }
                lit(&mut out.toks, &ch.to_string());
            }
            'y' | 'Y' | 'm' | 'M' | 'd' | 'D' | 'h' | 'H' | 's' | 'S' => {
                let k = ch.to_ascii_lowercase();
                let n = c[i..].iter().take_while(|x| x.to_ascii_lowercase() == k).count();
                out.toks.push(Tok::Date(k, n));
                i += n;
                continue;
            }
            _ => lit(&mut out.toks, &ch.to_string()),
        }
        i += 1;
    }
    // "m" is minutes beside hours or seconds.
    let units: Vec<(usize, char)> = out.toks.iter().enumerate().filter_map(|(i, t)| if let Tok::Date(k, _) | Tok::Elapsed(k, _) = t { Some((i, *k)) } else { None }).collect();
    for (n, (i, k)) in units.iter().enumerate() {
        if *k == 'm' && (n > 0 && units[n - 1].1 == 'h' || units.get(n + 1).is_some_and(|u| u.1 == 's')) {
            if let Tok::Date(k, _) = &mut out.toks[*i] {
                *k = 'n';
            }
        }
    }
    out
}

fn sections(code: &str) -> Vec<Section> {
    let mut v = Vec::new();
    let (mut quoted, mut escaped, mut bracket) = (false, false, false);
    let mut cur = String::new();
    for c in code.chars() {
        if escaped {
            escaped = false;
        } else {
            match c {
                '"' => quoted = !quoted,
                '\\' if !quoted => escaped = true,
                '[' if !quoted => bracket = true,
                ']' if !quoted => bracket = false,
                ';' if !quoted && !bracket => {
                    v.push(parse_section(&cur));
                    cur.clear();
                    continue;
                }
                _ => {}
            }
        }
        cur.push(c);
    }
    v.push(parse_section(&cur));
    v
}

/// The codes of the built-in formats.
pub fn builtin(id: u32) -> &'static str {
    match id {
        1 => "0",
        2 => "0.00",
        3 => "#,##0",
        4 => "#,##0.00",
        5 | 6 => "$#,##0;-$#,##0",
        7 | 8 => "$#,##0.00;-$#,##0.00",
        9 => "0%",
        10 => "0.00%",
        11 => "0.00E+00",
        12 => "# ?/?",
        13 => "# ??/??",
        14 => "m/d/yyyy",
        15 => "d-mmm-yy",
        16 => "d-mmm",
        17 => "mmm-yy",
        18 => "h:mm AM/PM",
        19 => "h:mm:ss AM/PM",
        20 => "h:mm",
        21 => "h:mm:ss",
        22 => "m/d/yyyy h:mm",
        37 | 38 => "#,##0;-#,##0",
        39 | 40 => "#,##0.00;-#,##0.00",
        41 => "_-* #,##0_-;-* #,##0_-;_-* \"-\"_-;_-@_-",
        42 => "_-$* #,##0_-;-$* #,##0_-;_-$* \"-\"_-;_-@_-",
        43 => "_-* #,##0.00_-;-* #,##0.00_-;_-* \"-\"??_-;_-@_-",
        44 => "_-$* #,##0.00_-;-$* #,##0.00_-;_-$* \"-\"??_-;_-@_-",
        45 => "mm:ss",
        46 => "[h]:mm:ss",
        47 => "mm:ss.0",
        48 => "##0.0E+0",
        49 => "@",
        _ => "General",
    }
}

/// A number without a format: up to 11 characters.
pub fn general(v: f64) -> String {
    if v == 0.0 {
        return "0".into();
    }
    if !v.is_finite() {
        return "#NUM!".into();
    }
    let a = v.abs();
    if !(1e-9..1e11).contains(&a) {
        let s = format!("{v:.5e}");
        let (m, e) = s.split_once('e').unwrap();
        let m = if m.contains('.') { m.trim_end_matches('0').trim_end_matches('.') } else { m };
        let e: i32 = e.parse().unwrap_or(0);
        return format!("{m}E{}{:02}", if e < 0 { '-' } else { '+' }, e.abs());
    }
    let int = if a >= 1.0 { a.log10().floor() as i32 + 1 } else { 1 };
    let places = (10 - int).clamp(0, 9) as usize;
    let s = format!("{v:.places$}");
    let s = if s.contains('.') { s.trim_end_matches('0').trim_end_matches('.').to_string() } else { s };
    if s == "-0" { "0".into() } else { s }
}

/// A number in the General format in no more than `room` characters: with
/// fewer decimal places, or with an exponent when it is very small or large.
pub fn general_in(v: f64, room: usize) -> Option<String> {
    let trim = |t: String| if t.contains('.') { t.trim_end_matches('0').trim_end_matches('.').to_string() } else { t };
    if v == 0.0 || v.abs() >= 1e-4 && v.abs() < 1e15 {
        for places in (0..10).rev() {
            let t = trim(format!("{v:.places$}"));
            if t.len() <= room {
                return Some(t);
            }
        }
    }
    for places in (0..=9).rev() {
        let t = format!("{v:.places$E}");
        let (m, e) = t.split_once('E')?;
        let e: i32 = e.parse().ok()?;
        let t = format!("{}E{}{:02}", trim(m.to_string()), if e < 0 { '-' } else { '+' }, e.abs());
        if t.len() <= room {
            return Some(t);
        }
    }
    None
}

/// Shows a number by a format code. `base1904`: how dates count.
pub fn format(code: &str, v: f64, base1904: bool) -> Shown {
    format_in(code, v, base1904, None)
}

/// A number as [`general`] shows it, with the sign for decimals of a place.
pub fn local(t: String, place: Option<&Locale>) -> String {
    match place {
        Some(l) if l.point != '.' => t.replace('.', &l.point.to_string()),
        _ => t,
    }
}

/// The same by the habits of a place.
pub fn format_in(code: &str, v: f64, base1904: bool, place: Option<&Locale>) -> Shown {
    if code.is_empty() || code.eq_ignore_ascii_case("general") {
        return Shown { text: local(general(v), place), ..Shown::default() };
    }
    let secs = sections(code);
    let test = |c: (char, f64)| match c.0 {
        '<' => v < c.1,
        '>' => v > c.1,
        '=' => v == c.1,
        'l' => v <= c.1,
        'g' => v >= c.1,
        _ => v != c.1,
    };
    let numeric = if secs.len() > 3 { 3 } else { secs.len() };
    let (mut pick, mut minus) = (0usize, v < 0.0);
    if secs[..numeric].iter().any(|s| s.cond.is_some()) {
        pick = secs[..numeric].iter().position(|s| s.cond.is_none_or(test)).unwrap_or(numeric - 1);
    } else if v < 0.0 && numeric > 1 {
        pick = 1;
        minus = false;
    } else if v == 0.0 && numeric > 2 {
        pick = 2;
    }
    let s = &secs[pick];
    let mut out = number(s, v.abs(), v, base1904, place.filter(|_| !s.own));
    if minus && !s.toks.iter().any(|t| matches!(t, Tok::Date(..) | Tok::Elapsed(..))) && out.text.chars().any(|c| matches!(c, '1'..='9') || c == '#') {
        out.text.insert(0, '-');
        if let Some(f) = &mut out.fill {
            f.0 += 1;
        }
    }
    out.color = s.color;
    out
}

/// Shows text by the text section of a format.
pub fn format_text(code: &str, t: &str) -> String {
    let secs = sections(code);
    let last = secs.last().unwrap();
    if secs.len() < 4 && !last.toks.contains(&Tok::Text) {
        return t.to_string();
    }
    let mut s = String::new();
    for k in &last.toks {
        match k {
            Tok::Text | Tok::General => s.push_str(t),
            Tok::Lit(l) => s.push_str(l),
            _ => {}
        }
    }
    s
}

pub fn is_date(code: &str) -> bool {
    sections(code).first().is_some_and(|s| s.toks.iter().any(|t| matches!(t, Tok::Date(..) | Tok::Elapsed(..))))
}

fn number(s: &Section, a: f64, signed: f64, base1904: bool, place: Option<&Locale>) -> Shown {
    let (dot, comma) = place.map_or(('.', ','), |l| (l.point, l.group));
    if s.toks.iter().any(|t| matches!(t, Tok::Date(..) | Tok::Elapsed(..) | Tok::AmPm(_))) {
        return Shown { text: date(s, signed, base1904, place), ..Shown::default() };
    }
    let mut out = Shown::default();
    let digits = s.toks.iter().filter(|t| matches!(t, Tok::Digit(_))).count();
    if digits == 0 {
        for t in &s.toks {
            match t {
                Tok::Lit(l) => out.text.push_str(l),
                Tok::General | Tok::Text => out.text.push_str(&local(general(a), place)),
                Tok::Percent => out.text.push('%'),
                Tok::Fill(c) => out.fill = Some((out.text.len(), *c)),
                Tok::Comma => out.text.push(comma),
                Tok::Point => out.text.push(dot),
                Tok::Slash => out.text.push('/'),
                _ => {}
            }
        }
        return out;
    }
    if s.toks.contains(&Tok::Slash) {
        return fraction(s, a);
    }
    let mut v = a;
    for t in &s.toks {
        if *t == Tok::Percent {
            v *= 100.0;
        }
    }
    let exp = s.toks.iter().position(|t| matches!(t, Tok::Exp(_)));
    let mantissa = &s.toks[..exp.unwrap_or(s.toks.len())];
    let point = mantissa.iter().position(|t| *t == Tok::Point).unwrap_or(mantissa.len());
    // Commas after the last digit divide by a thousand, others group.
    let last_digit = mantissa.iter().rposition(|t| matches!(t, Tok::Digit(_))).unwrap_or(0);
    let first_digit = mantissa.iter().position(|t| matches!(t, Tok::Digit(_))).unwrap_or(0);
    let last_int = mantissa[..point].iter().rposition(|t| matches!(t, Tok::Digit(_)));
    let group = last_int.is_some_and(|l| mantissa[first_digit..l].contains(&Tok::Comma));
    for t in &mantissa[last_digit..] {
        if *t == Tok::Comma {
            v /= 1000.0;
        }
    }
    let int_places: Vec<char> = mantissa[..point].iter().filter_map(|t| if let Tok::Digit(c) = t { Some(*c) } else { None }).collect();
    let dec_places: Vec<char> = mantissa[point..].iter().filter_map(|t| if let Tok::Digit(c) = t { Some(*c) } else { None }).collect();
    let mut e = 0i32;
    if exp.is_some() && v > 0.0 {
        let step = int_places.len().max(1) as i32;
        e = v.log10().floor() as i32;
        e = if step > 1 { e.div_euclid(step) * step } else { e };
        v /= 10f64.powi(e);
        if format!("{v:.*}", dec_places.len()).parse::<f64>().unwrap_or(0.0) >= 10f64.powi(step) {
            v /= 10f64.powi(step);
            e += step;
        }
    }
    let r = format!("{:.*}", dec_places.len().min(30), round_half_up(v, dec_places.len()));
    let (int, dec) = r.split_once('.').unwrap_or((&r, ""));
    let int = int.trim_start_matches('0');
    // The integer digits, from the right, on the places.
    let mut digits: Vec<String> = vec![String::new(); int_places.len()];
    let n = int.len();
    let m = int_places.len();
    for (k, place) in int_places.iter().enumerate() {
        let from_right = m - 1 - k;
        let d = if from_right < n { int.chars().nth(n - 1 - from_right) } else { None };
        digits[k] = match (d, place) {
            (Some(d), _) => d.to_string(),
            (None, '0') => "0".into(),
            (None, '?') => " ".into(),
            _ => String::new(),
        };
    }
    if n > m && m > 0 {
        digits[0] = format!("{}{}", &int[..n - m], digits[0]);
    }
    if group {
        // Thousands from the right, over all places.
        let mut count = 0;
        for d in digits.iter_mut().rev() {
            let mut t = String::new();
            for c in d.chars().rev() {
                if count > 0 && count % 3 == 0 && c != ' ' {
                    t.push(comma);
                }
                t.push(c);
                count += 1;
            }
            *d = t.chars().rev().collect();
        }
    }
    let mut shown_dec: Vec<char> = dec.chars().collect();
    // "#" drops zeros at the end, "?" keeps their room.
    let mut k = shown_dec.len();
    while k > 0 && shown_dec[k - 1] == '0' && dec_places[k - 1] != '0' {
        shown_dec[k - 1] = if dec_places[k - 1] == '?' { ' ' } else { '\0' };
        k -= 1;
    }
    let (mut ki, mut kd) = (0, 0);
    let mut after = false;
    for (i, t) in s.toks.iter().enumerate() {
        let in_exp = exp.is_some_and(|x| i > x);
        match t {
            Tok::Digit(_) if in_exp => {
                if exp == Some(i - 1) {
                    let w = s.toks[i..].iter().filter(|t| matches!(t, Tok::Digit(_))).count();
                    out.text.push_str(&format!("{:0w$}", e.abs()));
                }
            }
            Tok::Digit(_) if !after => {
                out.text.push_str(&digits[ki]);
                ki += 1;
            }
            Tok::Digit(_) => {
                if let Some(c) = shown_dec.get(kd).filter(|c| **c != '\0') {
                    out.text.push(*c);
                }
                kd += 1;
            }
            Tok::Point => {
                if !after {
                    out.text.push(dot);
                }
                after = true;
            }
            Tok::Exp(plus) => {
                out.text.push('E');
                if e < 0 {
                    out.text.push('-');
                } else if *plus {
                    out.text.push('+');
                }
            }
            Tok::Percent => out.text.push('%'),
            Tok::Lit(l) => out.text.push_str(l),
            Tok::Fill(c) => out.fill = Some((out.text.len(), *c)),
            _ => {}
        }
    }
    out
}

/// Rounds halves away from zero, as seen in decimal.
fn round_half_up(v: f64, places: usize) -> f64 {
    let k = 10f64.powi(places.min(15) as i32);
    let x = v * k;
    if x.abs() < 1e15 { (x * (1.0 + f64::EPSILON * 2.0)).round() / k } else { v }
}

fn fraction(s: &Section, a: f64) -> Shown {
    let slash = s.toks.iter().position(|t| *t == Tok::Slash).unwrap();
    let digits = |t: &[Tok]| t.iter().filter(|t| matches!(t, Tok::Digit(_))).count();
    // Digits before the numerator are the whole part.
    let run = s.toks[..slash].iter().rev().take_while(|t| matches!(t, Tok::Digit(_))).count();
    let whole = digits(&s.toks[..slash - run]) > 0;
    let fixed = match s.toks.get(slash + 1) {
        Some(Tok::Lit(l)) => l.trim().parse::<u64>().ok(),
        _ => None,
    };
    let den_len = digits(&s.toks[slash + 1..]).clamp(1, 5);
    let (int, mut f) = if whole { (a.trunc(), a.fract()) } else { (0.0, a) };
    let max = 10u64.pow(den_len as u32) - 1;
    let (mut n, mut d) = (0u64, 1u64);
    if let Some(x) = fixed.filter(|x| *x > 0) {
        (n, d) = ((f * x as f64).round() as u64, x);
    } else {
        let mut best = f64::MAX;
        for q in 1..=max {
            let p = (f * q as f64).round();
            let e = (f - p / q as f64).abs();
            if e < best - 1e-12 {
                (best, n, d) = (e, p as u64, q);
            }
            if e < 1e-12 {
                break;
            }
        }
    }
    let mut int = int;
    if whole && n == d {
        int += 1.0;
        n = 0;
        f = 0.0;
    }
    let _ = f;
    let mut t = String::new();
    if whole && (int > 0.0 || n == 0) {
        t.push_str(&format!("{int:.0}"));
    }
    if n > 0 || !whole {
        if !t.is_empty() {
            t.push(' ');
        }
        t.push_str(&format!("{n}/{d}"));
    }
    Shown { text: t, ..Shown::default() }
}

/// Year, month, day of a day number.
pub fn civil(days: i64) -> (i64, u32, u32) {
    // Days from 1970-01-01, by the usual arithmetic on 400-year eras.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (yoe + era * 400 + (m <= 2) as i64, m, d)
}

fn date(s: &Section, v: f64, base1904: bool, place: Option<&Locale>) -> String {
    const MONTHS: [&str; 12] = ["January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November", "December"];
    const DAYS: [&str; 7] = ["Sunday", "Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday"];
    if !(0.0..2_958_466.0).contains(&v) {
        return "########".into();
    }
    // Rounded to what is shown.
    let frac = s.toks.iter().find_map(|t| if let Tok::Fraction(n) = t { Some(*n) } else { None }).unwrap_or(0);
    let unit = 86_400.0 * 10f64.powi(frac as i32);
    let ticks = (v * unit + 1e-6).round();
    let per = unit as u64;
    let t = ticks as u64;
    let (day, rest) = (t / per, t % per);
    let k = 10u64.pow(frac as u32);
    let (secs, part) = (rest / k, rest % k);
    let (h, mi, sec) = (secs / 3600, secs / 60 % 60, secs % 60);
    let serial = day as i64 + if base1904 { 1462 } else { 0 };
    // The first two months of 1900 are off by a day, and there is a 29
    // February in that year.
    let (y, m, d) = if serial == 60 && !base1904 { (1900, 2, 29) } else { civil(serial - 25_569 + (serial < 60 && !base1904) as i64) };
    let week = ((serial + 6).rem_euclid(7)) as usize;
    let half = s.toks.iter().any(|t| matches!(t, Tok::AmPm(_)));
    let mut o = String::new();
    for t in &s.toks {
        if let (Some(l), Tok::Date(k @ ('m' | 'd'), n @ 3..)) = (place, t) {
            let name = l.name(if *k == 'm' { m as usize } else { 13 + week }, *n == 3);
            o.extend(name.chars().take(if *k == 'm' && *n == 5 { 1 } else { usize::MAX }));
            continue;
        }
        match t {
            Tok::Date('y', n) => o.push_str(&if *n <= 2 { format!("{:02}", y % 100) } else { format!("{y:04}") }),
            Tok::Date('m', n) => match n {
                1 => o.push_str(&m.to_string()),
                2 => o.push_str(&format!("{m:02}")),
                3 => o.push_str(&MONTHS[m as usize - 1][..3]),
                5 => o.push_str(&MONTHS[m as usize - 1][..1]),
                _ => o.push_str(MONTHS[m as usize - 1]),
            },
            Tok::Date('d', n) => match n {
                1 => o.push_str(&d.to_string()),
                2 => o.push_str(&format!("{d:02}")),
                3 => o.push_str(&DAYS[week][..3]),
                _ => o.push_str(DAYS[week]),
            },
            Tok::Date('h', n) => {
                let h = if half { (h + 11) % 12 + 1 } else { h };
                o.push_str(&if *n > 1 { format!("{h:02}") } else { h.to_string() });
            }
            Tok::Date('n', n) => o.push_str(&if *n > 1 { format!("{mi:02}") } else { mi.to_string() }),
            Tok::Date('s', n) => o.push_str(&if *n > 1 { format!("{sec:02}") } else { sec.to_string() }),
            Tok::Fraction(n) => o.push_str(&format!(".{part:0w$}", w = *n)),
            Tok::Elapsed(u, n) => {
                let total = day * 86_400 + secs;
                let v = match u {
                    'h' => total / 3600,
                    'm' => total / 60,
                    _ => total,
                };
                o.push_str(&format!("{v:0w$}", w = *n));
            }
            Tok::AmPm(p) => {
                let (a, b) = p.split_once('/').unwrap_or(("AM", "PM"));
                o.push_str(if h < 12 { a } else { b });
            }
            Tok::Lit(l) => o.push_str(l),
            Tok::Slash => o.push('/'),
            Tok::Comma => o.push(','),
            Tok::Point => o.push('.'),
            Tok::Digit(c) => o.push(*c),
            _ => {}
        }
    }
    o
}

#[cfg(test)]
mod tests {
    use super::*;

    fn f(code: &str, v: f64) -> String {
        format(code, v, false).text
    }

    #[test]
    fn plain_numbers() {
        assert_eq!(f("General", 1234.5), "1234.5");
        assert_eq!(f("General", 0.1 + 0.2), "0.3");
        assert_eq!(f("General", 123456789012.0), "1.23457E+11");
        assert_eq!(f("General", 1.0 / 3.0), "0.333333333");
        assert_eq!(f("0.00", 2.675), "2.68");
        assert_eq!(f("#,##0", 1234567.8), "1,234,568");
        assert_eq!(f("#,##0.00", -1234.5), "-1,234.50");
        assert_eq!(f("000", 7.0), "007");
        assert_eq!(f("#.##", 0.5), ".5");
        assert_eq!(f("0.0#", 1.25), "1.25");
        assert_eq!(f("0.0#", 1.0), "1.0");
        assert_eq!(f("#,##0,", 1234567.0), "1,235");
        assert_eq!(f("0%", 0.256), "26%");
        assert_eq!(f("0.00E+00", 12345.0), "1.23E+04");
        assert_eq!(f("##0.0E+0", 12345.0), "12.3E+3");
        assert_eq!(f("# ?/?", 1.25), "1 1/4");
        assert_eq!(f("\"$\"#,##0.00_);(\"$\"#,##0.00)", -5.0), "($5.00)");
        assert_eq!(f("000-0000", 5551234.0), "555-1234");
        assert_eq!(f("0", -0.2), "0");
    }

    #[test]
    fn sections_conditions_and_text() {
        assert_eq!(f("0;-0;\"zero\"", 0.0), "zero");
        assert_eq!(format("[Red]0;[Blue]-0", -3.0, false), Shown { text: "-3".into(), color: Some([0, 0, 255]), fill: None });
        assert_eq!(f("[>=1000]#,##0,\"K\";0", 2500.0), "3K");
        assert_eq!(f("[>=1000]#,##0,\"K\";0", 25.0), "25");
        assert_eq!(format_text("@\" !\"", "a"), "a !");
        assert_eq!(format_text("0.00", "a"), "a");
        assert_eq!(f("[$€-407]#,##0.00", 3.0), "€3.00");
        assert_eq!(format("_-* #,##0_-", 5.0, false).fill, Some((1, ' ')));
    }

    #[test]
    fn dates() {
        assert_eq!(f("yyyy-mm-dd", 45000.0), "2023-03-15");
        assert_eq!(f("dddd, d mmmm yyyy", 45000.0), "Wednesday, 15 March 2023");
        assert_eq!(f("d/m/yy h:mm AM/PM", 45000.75), "15/3/23 6:00 PM");
        assert_eq!(f("hh:mm:ss", 0.999_988_5), "23:59:59");
        assert_eq!(f("[h]:mm", 1.5), "36:00");
        assert_eq!(f("mm:ss.0", 0.000_012), "00:01.0");
        assert_eq!(f("yyyy-mm-dd", 60.0), "1900-02-29");
        assert_eq!(f("yyyy-mm-dd", 1.0), "1900-01-01");
        assert_eq!(format("yyyy-mm-dd", 0.0, true).text, "1904-01-01");
        assert!(is_date("d.m.yyyy") && !is_date("0.00") && !is_date("\"d\"0"));
    }
}
