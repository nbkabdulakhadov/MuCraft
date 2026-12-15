//! Values, formulas, conditions and number formats of spreadsheets, in the
//! notation of SpreadsheetML.

use super::super::dom::El;
use super::super::word::{escape, hex};
use super::{color, Odf};
use std::fmt::Write;

/// Days from 30 December 1899 to a date such as `2021-05-03T12:30:00`.
pub fn date(v: &str) -> Option<f64> {
    let v = v.trim().trim_end_matches('Z');
    let (d, t) = v.split_once('T').unwrap_or((v, ""));
    let (minus, d) = d.strip_prefix('-').map_or((false, d), |d| (true, d));
    let mut p = d.split('-').map(|n| n.parse::<i64>().ok());
    let (y, m, d) = (p.next()??, p.next()??, p.next()??);
    let y = if minus { -y } else { y };
    if !(1..=12).contains(&m) || !(1..=31).contains(&d) || y.abs() > 200_000 {
        return None;
    }
    // Years that start in March have their odd day last.
    let (y, m) = if m > 2 { (y, m - 3) } else { (y - 1, m + 9) };
    let days = 365 * y + y.div_euclid(4) - y.div_euclid(100) + y.div_euclid(400) + (153 * m + 2) / 5 + d - 1;
    let mut part = 0.0;
    for (n, k) in t.split(':').filter(|n| !n.is_empty()).zip([24.0, 1440.0, 86_400.0]) {
        part += n.parse::<f64>().ok()? / k;
    }
    Some((days - 693_899) as f64 + part)
}

/// A duration such as `PT12H30M5S` in days.
pub fn time(v: &str) -> Option<f64> {
    let (minus, v) = v.trim().strip_prefix('-').map_or((false, v.trim()), |v| (true, v));
    let v = v.strip_prefix('P')?;
    let (mut out, mut n, mut clock) = (0.0, String::new(), false);
    for c in v.chars() {
        match c {
            '0'..='9' | '.' => n.push(c),
            ',' => n.push('.'),
            'T' => clock = true,
            _ => {
                let x: f64 = n.parse().ok()?;
                n.clear();
                out += x * match (c, clock) {
                    ('Y', _) => 365.0,
                    ('M', false) => 30.0,
                    ('D', _) => 1.0,
                    ('H', _) => 1.0 / 24.0,
                    ('M', true) => 1.0 / 1440.0,
                    ('S', _) => 1.0 / 86_400.0,
                    _ => return None,
                };
            }
        }
    }
    Some(if minus { -out } else { out })
}

/// Splits where `at` says so outside quotes.
pub fn split(s: &str, at: impl Fn(char) -> bool) -> Vec<&str> {
    let (mut v, mut from, mut quote) = (Vec::new(), 0, false);
    for (i, c) in s.char_indices() {
        if c == '\'' {
            quote = !quote;
        } else if !quote && at(c) {
            v.push(&s[from..i]);
            from = i + c.len_utf8();
        }
    }
    v.push(&s[from..]);
    v
}

/// Sheet, and cell, of an address such as `$'A b'.$C$5`.
pub fn address(s: &str) -> (Option<&str>, &str) {
    let mut quote = false;
    let mut dot = None;
    for (i, c) in s.char_indices() {
        match c {
            '\'' => quote = !quote,
            '.' if !quote => dot = Some(i),
            _ => {}
        }
    }
    match dot {
        Some(i) => (Some(s[..i].trim_start_matches('$')).filter(|s| !s.is_empty()), &s[i + 1..]),
        None => (None, s),
    }
}

/// Row and column (from 0) of `$C$5`.
fn cell(s: &str) -> Option<(u32, u32)> {
    let s = s.replace('$', "");
    let at = s.find(|c: char| c.is_ascii_digit())?;
    let mut col = 0u32;
    for c in s[..at].bytes() {
        col = col.checked_mul(26)?.checked_add((c.to_ascii_uppercase().checked_sub(b'A').filter(|c| *c < 26)? + 1) as u32)?;
    }
    Some((s[at..].parse::<u32>().ok()?.checked_sub(1)?, col.checked_sub(1)?))
}

/// The areas of a list of addresses: first row and column, last row and
/// column.
pub fn ranges(s: &str) -> Vec<[u32; 4]> {
    split(s, |c| c.is_whitespace())
        .into_iter()
        .filter_map(|r| {
            let p = split(r, |c| c == ':');
            let a = cell(address(p.first()?).1)?;
            let b = p.get(1).map_or(Some(a), |b| cell(address(b).1))?;
            Some([a.0.min(b.0), a.1.min(b.1), a.0.max(b.0), a.1.max(b.1)])
        })
        .collect()
}

/// A link with addresses within the document as workbooks have them.
pub fn target(l: &str) -> String {
    match l.strip_prefix('#') {
        Some(a) => match address(a) {
            (Some(s), c) => format!("#{s}!{c}"),
            (None, c) => format!("#{c}"),
        },
        None => l.to_string(),
    }
}

/// A formula in A1 notation.
pub fn formula(f: &str) -> String {
    moved(f, (0, 0))
}

/// The same, with its relative references moved.
fn moved(f: &str, by: (i64, i64)) -> String {
    let f = match f.split_once(":=") {
        Some((p, r)) if p.chars().all(|c| c.is_ascii_alphanumeric()) => r,
        _ => f.strip_prefix('=').unwrap_or(f),
    };
    let mut out = String::with_capacity(f.len());
    let mut it = f.chars().peekable();
    let mut array = 0;
    while let Some(c) = it.next() {
        match c {
            '"' => {
                out.push(c);
                while let Some(c) = it.next() {
                    out.push(c);
                    if c == '"' {
                        break;
                    }
                }
            }
            '[' => {
                let mut r = String::new();
                let mut quote = false;
                for c in it.by_ref() {
                    match c {
                        '\'' => quote = !quote,
                        ']' if !quote => break,
                        _ => {}
                    }
                    r.push(c);
                }
                reference(&mut out, &r, by);
            }
            '{' => {
                array += 1;
                out.push(c);
            }
            '}' => {
                array -= 1;
                out.push(c);
            }
            ';' => out.push(','),
            '|' if array > 0 => out.push(';'),
            '~' => out.push(','),
            '!' => out.push(' '),
            _ => out.push(c),
        }
    }
    out
}

fn reference(out: &mut String, r: &str, by: (i64, i64)) {
    // Files beside this one are not read.
    let r = split(r, |c| c == '#').pop().unwrap_or("");
    for (i, p) in split(r, |c| c == ':').into_iter().enumerate() {
        let (sheet, c) = address(p);
        if i > 0 {
            out.push(':');
        } else if let Some(s) = sheet {
            let _ = write!(out, "{s}!");
        }
        match cell(c).filter(|_| by != (0, 0)) {
            Some((row, col)) => {
                let fixed = (c.starts_with('$'), c.trim_start_matches('$').contains('$'));
                let col = if fixed.0 { col as i64 } else { col as i64 + by.1 };
                let row = if fixed.1 { row as i64 } else { row as i64 + by.0 };
                if col < 0 || row < 0 {
                    out.push_str("#REF!");
                    continue;
                }
                let _ = write!(out, "{}{}{}{}", if fixed.0 { "$" } else { "" }, super::super::book::column(col as u32), if fixed.1 { "$" } else { "" }, row + 1);
            }
            None => out.push_str(c),
        }
    }
}

/// The arguments of `name(…)`.
fn call<'s>(s: &'s str, name: &str) -> Option<&'s str> {
    s.strip_prefix(name)?.trim_start().strip_prefix('(')?.trim_end().strip_suffix(')')
}

/// Arguments at the outermost level.
fn arguments(s: &str) -> Vec<&str> {
    let (mut v, mut from, mut depth, mut quote) = (Vec::new(), 0, 0, false);
    for (i, c) in s.char_indices() {
        match c {
            '"' => quote = !quote,
            '(' | '[' | '{' if !quote => depth += 1,
            ')' | ']' | '}' if !quote => depth -= 1,
            ',' | ';' if !quote && depth == 0 => {
                v.push(s[from..i].trim());
                from = i + 1;
            }
            _ => {}
        }
    }
    v.push(s[from..].trim());
    v
}

/// A condition as a rule; `base` is the cell its formulas are for, and
/// `area` the first that it applies to.
pub fn condition(v: &str, change: Option<usize>, base: Option<[u32; 4]>, area: &[u32; 4]) -> Option<String> {
    let by = base.map_or((0, 0), |b| (area[0] as i64 - b[0] as i64, area[1] as i64 - b[1] as i64));
    let v = v.trim();
    let rule = |attrs: &str, formulas: &[&str]| {
        let mut s = format!("<cfRule dxfId=\"{}\" {attrs}>", change?);
        for f in formulas {
            s.push_str("<formula>");
            escape(&mut s, &moved(f, by));
            s.push_str("</formula>");
        }
        s.push_str("</cfRule>");
        Some(s)
    };
    let quoted = |s: &str| {
        let mut t = String::new();
        escape(&mut t, s.trim().trim_matches('"'));
        t
    };
    // Those of styles name the cell that they look at.
    let v = v.strip_prefix("cell-content()").unwrap_or(v).trim();
    for (k, n) in [("cell-content-is-between", "between"), ("between", "between"), ("cell-content-is-not-between", "notBetween"), ("not-between", "notBetween")] {
        if let Some(a) = call(v, k) {
            return rule(&format!("type=\"cellIs\" operator=\"{n}\""), &arguments(a));
        }
    }
    for k in ["is-true-formula", "formula-is"] {
        if let Some(a) = call(v, k) {
            return rule("type=\"expression\"", &[a]);
        }
    }
    for (k, n) in [("contains-text", "containsText"), ("not-contains-text", "notContainsText"), ("begins-with", "beginsWith"), ("ends-with", "endsWith")] {
        if let Some(a) = call(v, k) {
            return rule(&format!("type=\"{n}\" text=\"{}\"", quoted(a)), &[]);
        }
    }
    for (k, n) in [("top-elements", ""), ("bottom-elements", "bottom=\"1\""), ("top-percent", "percent=\"1\""), ("bottom-percent", "percent=\"1\" bottom=\"1\"")] {
        if let Some(a) = call(v, k) {
            return rule(&format!("type=\"top10\" rank=\"{}\" {n}", quoted(a)), &[]);
        }
    }
    let simple = match v {
        "duplicate" => "type=\"duplicateValues\"",
        "unique" => "type=\"uniqueValues\"",
        "above-average" => "type=\"aboveAverage\"",
        "below-average" => "type=\"aboveAverage\" aboveAverage=\"0\"",
        "above-equal-average" => "type=\"aboveAverage\" equalAverage=\"1\"",
        "below-equal-average" => "type=\"aboveAverage\" aboveAverage=\"0\" equalAverage=\"1\"",
        "is-error" => "type=\"containsErrors\"",
        "is-no-error" => "type=\"notContainsErrors\"",
        _ => "",
    };
    if !simple.is_empty() {
        return rule(simple, &[]);
    }
    for (k, n) in [(">=", "greaterThanOrEqual"), ("<=", "lessThanOrEqual"), ("!=", "notEqual"), ("<>", "notEqual"), (">", "greaterThan"), ("<", "lessThan"), ("=", "equal")] {
        if let Some(a) = v.strip_prefix(k) {
            return rule(&format!("type=\"cellIs\" operator=\"{n}\""), &[a.trim()]);
        }
    }
    None
}

/// Scales of colours, bars and icons as rules.
pub fn scale(e: El) -> Option<String> {
    let entry = |s: &mut String, c: El| {
        let kind = match c.attr("type").unwrap_or("number") {
            "minimum" => "min",
            "maximum" => "max",
            "auto-minimum" => "autoMin",
            "auto-maximum" => "autoMax",
            "percent" => "percent",
            "percentile" => "percentile",
            "formula" => "formula",
            _ => "num",
        };
        let _ = write!(s, "<cfvo type=\"{kind}\" val=\"");
        escape(s, &formula(&c.attr_text("value").unwrap_or_default()));
        s.push_str("\"/>");
    };
    let paint = |s: &mut String, c: Option<&str>| {
        let _ = write!(s, "<color rgb=\"FF{}\"/>", hex(c.and_then(color).unwrap_or([0; 3])));
    };
    let mut s = String::new();
    match e.name() {
        "color-scale" => {
            s.push_str("<cfRule type=\"colorScale\"><colorScale>");
            let list: Vec<El> = e.elements().collect();
            list.iter().for_each(|c| entry(&mut s, *c));
            list.iter().for_each(|c| paint(&mut s, c.attr("color")));
            s.push_str("</colorScale></cfRule>");
        }
        "data-bar" => {
            let _ = write!(s, "<cfRule type=\"dataBar\"><dataBar showValue=\"{}\">", (e.attr("show-value") != Some("false")) as u8);
            e.elements().for_each(|c| entry(&mut s, c));
            paint(&mut s, e.attr("positive-color"));
            s.push_str("</dataBar></cfRule>");
        }
        "icon-set" => {
            let _ = write!(s, "<cfRule type=\"iconSet\"><iconSet iconSet=\"{}\" showValue=\"{}\">", e.attr("icon-set-type").unwrap_or("3TrafficLights1"), (e.attr("show-value") != Some("false")) as u8);
            e.elements().for_each(|c| entry(&mut s, c));
            s.push_str("</iconSet></cfRule>");
        }
        _ => return None,
    }
    Some(s)
}

/// The format code of a style of numbers, dates or text.
pub fn code(o: &Odf, name: &str, depth: u8) -> String {
    let Some(e) = o.data.get(name).copied() else { return String::new() };
    let mut s = String::new();
    // Other styles for some values come first.
    if depth == 0 {
        for m in e.elements().filter(|m| m.name() == "map") {
            let (Some(c), Some(n)) = (m.attr_text("condition"), m.attr("apply-style-name")) else { continue };
            let c = c.trim_start_matches("value()").trim().replace("!=", "<>");
            let _ = write!(s, "[{c}]{};", code(o, n, 1));
        }
    }
    if let Some(c) = e.elements().find(|p| matches!(p.name(), "text-properties" | "properties")).and_then(|p| p.attr("color")).and_then(color) {
        s.push_str(match c {
            [0, 0, 0] => "[Black]",
            [0, 0, 255] => "[Blue]",
            [0, 255, 0] => "[Green]",
            [0, 255, 255] => "[Cyan]",
            [255, 0, 0] => "[Red]",
            [255, 0, 255] => "[Magenta]",
            [255, 255, 0] => "[Yellow]",
            [255, 255, 255] => "[White]",
            _ => "",
        });
    }
    let parts = s.len();
    let long = e.attr("truncate-on-overflow") == Some("false");
    for k in e.elements() {
        let n = |a: &str, d: usize| k.num::<usize>(a).unwrap_or(d).min(30);
        let wide = k.attr("style") == Some("long");
        match k.name() {
            "text" | "currency-symbol" => {
                let t = k.text();
                if t == "%" && e.name() == "percentage-style" {
                    s.push('%');
                } else if !t.is_empty() {
                    let _ = write!(s, "\"{}\"", t.replace('"', ""));
                }
            }
            "fill-character" => {
                let _ = write!(s, "*{}", k.text().chars().next().unwrap_or(' '));
            }
            "number" => {
                let (places, whole) = (k.num::<usize>("decimal-places"), n("min-integer-digits", 1));
                let grouped = k.attr("grouping") == Some("true");
                if places.is_none() && !grouped && whole <= 1 && k.attr("display-factor").is_none() && e.elements().count() == 1 {
                    s.push_str("General");
                    continue;
                }
                let digits = "0".repeat(whole);
                if grouped {
                    let d = format!("{}{digits}", "#".repeat(4usize.saturating_sub(whole)));
                    let at = d.len() - 3;
                    let _ = write!(s, "{},{}", &d[..at], &d[at..]);
                } else if whole == 0 {
                    s.push('#');
                } else {
                    s.push_str(&digits);
                }
                if let Some(p) = places.map(|p| p.min(30)).filter(|p| *p > 0) {
                    let least = n("min-decimal-places", p).min(p);
                    let _ = write!(s, ".{}{}", "0".repeat(least), "#".repeat(p - least));
                }
                // Each thousand that it is divided by is a comma.
                let mut f = k.num::<f64>("display-factor").unwrap_or(1.0);
                while f >= 1000.0 {
                    s.push(',');
                    f /= 1000.0;
                }
            }
            "scientific-number" => {
                let _ = write!(s, "{}", "0".repeat(n("min-integer-digits", 1).max(1)));
                if n("decimal-places", 0) > 0 {
                    let _ = write!(s, ".{}", "0".repeat(n("decimal-places", 0)));
                }
                let _ = write!(s, "E+{}", "0".repeat(n("min-exponent-digits", 2).max(1)));
            }
            "fraction" => {
                if k.attr("min-integer-digits").is_some() {
                    s.push_str("# ");
                }
                s.push_str(&"?".repeat(n("min-numerator-digits", 1).max(1)));
                match k.num::<u32>("denominator-value") {
                    Some(d) => drop(write!(s, "/{d}")),
                    None => drop(write!(s, "/{}", "?".repeat(n("min-denominator-digits", 1).max(1)))),
                }
            }
            "day" => s.push_str(if wide { "dd" } else { "d" }),
            "month" => s.push_str(match (k.attr("textual") == Some("true"), wide) {
                (true, true) => "mmmm",
                (true, false) => "mmm",
                (false, true) => "mm",
                _ => "m",
            }),
            "year" => s.push_str(if wide { "yyyy" } else { "yy" }),
            "day-of-week" => s.push_str(if wide { "dddd" } else { "ddd" }),
            "hours" => s.push_str(match (long && s.len() == parts, wide) {
                (true, true) => "[hh]",
                (true, false) => "[h]",
                (false, true) => "hh",
                _ => "h",
            }),
            "minutes" => s.push_str(match (long && s.len() == parts, wide) {
                (true, _) => "[mm]",
                (false, true) => "mm",
                _ => "m",
            }),
            "seconds" => {
                s.push_str(if wide { "ss" } else { "s" });
                let d = n("decimal-places", 0);
                if d > 0 {
                    let _ = write!(s, ".{}", "0".repeat(d));
                }
            }
            "am-pm" => s.push_str("AM/PM"),
            "text-content" => s.push('@'),
            _ => {}
        }
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn values() {
        assert_eq!((date("1899-12-30"), date("2021-05-03T12:00:00"), date("1900-03-01")), (Some(0.0), Some(44319.5), Some(61.0)));
        assert_eq!((time("PT12H30M00S"), time("-P1DT6H")), (Some(12.5 / 24.0), Some(-1.25)));
        assert_eq!(date("x"), None);
    }

    #[test]
    fn addresses() {
        assert_eq!(ranges("$'a b'.$A$1:.C3 Tab.B2"), [[0, 0, 2, 2], [1, 1, 1, 1]]);
        assert_eq!(formula("of:=SUM([.A1:.B$2];[$'x.y'.C3])&\"a;b\""), "SUM(A1:B$2,'x.y'!C3)&\"a;b\"");
        assert_eq!(moved("[.A1]+[.$B2]", (1, 2)), "C2+$B3");
        assert_eq!(formula("of:={1;2|3;4}"), "{1,2;3,4}");
        assert_eq!(target("#Tab.A1"), "#Tab!A1");
    }

    #[test]
    fn conditions() {
        let c = condition("cell-content()>=[.B1]", Some(3), Some([0, 0, 0, 0]), &[1, 0, 5, 0]).unwrap();
        assert_eq!(c, "<cfRule dxfId=\"3\" type=\"cellIs\" operator=\"greaterThanOrEqual\"><formula>B2</formula></cfRule>");
        assert!(condition("between(1,max([.A1:.A3],2))", Some(0), None, &[0; 4]).unwrap().contains("<formula>1</formula><formula>max(A1:A3,2)</formula>"));
    }
}
