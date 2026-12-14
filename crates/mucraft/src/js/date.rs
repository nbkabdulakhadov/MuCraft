//! Date arithmetic for the JavaScript `Date` object (ES5 §15.9), in UTC
//! and in the local time zone (`tz`).

const DAY_MS: f64 = 86_400_000.0;
const DAYS: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
pub const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
pub const MONTH_NAMES: [&str; 12] =
    ["January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November", "December"];
pub const DAY_NAMES: [&str; 7] = ["Sunday", "Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday"];

pub fn now_ms() -> f64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as f64).unwrap_or(0.0)
}

fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    era * 146097 + yoe * 365 + yoe / 4 - yoe / 100 + doy - 719468
}

/// Broken-down time: (year, month 0-11, day 1-31, hour, minute, second, ms, weekday 0-6).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Parts {
    pub year: i64,
    pub month: i64,
    pub day: i64,
    pub hour: i64,
    pub min: i64,
    pub sec: i64,
    pub ms: i64,
    pub wday: i64,
}

pub fn parts(t: f64) -> Option<Parts> {
    if !t.is_finite() {
        return None;
    }
    let t = t as i64;
    let days = t.div_euclid(86_400_000);
    let rem = t.rem_euclid(86_400_000);
    let z = days + 719468;
    let era = z.div_euclid(146097);
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + (m <= 2) as i64;
    Some(Parts {
        year: y,
        month: m - 1,
        day: d,
        hour: rem / 3_600_000,
        min: rem / 60_000 % 60,
        sec: rem / 1000 % 60,
        ms: rem % 1000,
        wday: (days + 4).rem_euclid(7),
    })
}

/// MakeDate(MakeDay(y, m, d), MakeTime(h, mi, s, ms)) with month overflow.
pub fn make(y: f64, m: f64, d: f64, h: f64, mi: f64, s: f64, ms: f64) -> f64 {
    if ![y, m, d, h, mi, s, ms].iter().all(|v| v.is_finite() && v.abs() < 1e12) || y.abs() > 400_000.0 {
        return f64::NAN;
    }
    let ym = y.trunc() + (m.trunc() / 12.0).floor();
    let mn = m.trunc().rem_euclid(12.0);
    let days = days_from_civil(ym as i64, mn as i64 + 1, 1) as f64 + d.trunc() - 1.0;
    let t = days * DAY_MS + h.trunc() * 3_600_000.0 + mi.trunc() * 60_000.0 + s.trunc() * 1000.0 + ms.trunc();
    if t.abs() > 8.64e15 {
        f64::NAN
    } else {
        t
    }
}

/// Local-time offset from UTC (ms) at UTC time `t` (ms).
pub fn local_offset(t: f64) -> f64 {
    if !t.is_finite() {
        return 0.0;
    }
    super::tz::local().offset_at((t / 1000.0).floor() as i64).0 as f64 * 1000.0
}

/// Broken-down local time.
pub fn local_parts(t: f64) -> Option<Parts> {
    parts(t + local_offset(t))
}

/// MakeDate in local time (ES5 §15.9.1.9 UTC(t)).
pub fn make_local(y: f64, m: f64, d: f64, h: f64, mi: f64, s: f64, ms: f64) -> f64 {
    let local = make(y, m, d, h, mi, s, ms);
    if !local.is_finite() {
        return local;
    }
    local - super::tz::local().offset_for_local((local / 1000.0).floor() as i64) as f64 * 1000.0
}

fn zone_text(t: f64) -> String {
    let (off, name) = super::tz::local().offset_at((t / 1000.0).floor() as i64);
    let (sign, a) = if off < 0 { ('-', -off) } else { ('+', off) };
    format!("GMT{sign}{:02}{:02} ({name})", a / 3600, a / 60 % 60)
}

pub fn to_string(t: f64) -> String {
    match local_parts(t) {
        None => "Invalid Date".into(),
        Some(p) => format!(
            "{} {} {:02} {} {:02}:{:02}:{:02} {}",
            DAYS[p.wday as usize], MONTHS[p.month as usize], p.day, p.year, p.hour, p.min, p.sec, zone_text(t)
        ),
    }
}

pub fn to_date_string(t: f64) -> String {
    match local_parts(t) {
        None => "Invalid Date".into(),
        Some(p) => format!("{} {} {:02} {}", DAYS[p.wday as usize], MONTHS[p.month as usize], p.day, p.year),
    }
}

pub fn to_time_string(t: f64) -> String {
    match local_parts(t) {
        None => "Invalid Date".into(),
        Some(p) => format!("{:02}:{:02}:{:02} {}", p.hour, p.min, p.sec, zone_text(t)),
    }
}

pub fn to_iso(t: f64) -> Option<String> {
    let p = parts(t)?;
    Some(format!("{:04}-{:02}-{:02}T{:02}:{:02}:{:02}.{:03}Z", p.year, p.month + 1, p.day, p.hour, p.min, p.sec, p.ms))
}

pub fn to_utc_string(t: f64) -> String {
    match parts(t) {
        None => "Invalid Date".into(),
        Some(p) => format!(
            "{}, {:02} {} {} {:02}:{:02}:{:02} GMT",
            DAYS[p.wday as usize], p.day, MONTHS[p.month as usize], p.year, p.hour, p.min, p.sec
        ),
    }
}

pub fn month_index(name: &str) -> Option<i64> {
    let l = name.to_ascii_lowercase();
    if l.len() < 3 {
        return None;
    }
    MONTH_NAMES.iter().position(|m| m.to_ascii_lowercase().starts_with(&l[..3]) && m.to_ascii_lowercase().starts_with(&l)).map(|i| i as i64)
}

/// Parses ISO 8601 dates and common English forms ("Dec 14, 2026",
/// "14 December 2026 10:30", "12/14/2026", `Date.prototype.toString` output).
pub fn parse(s: &str) -> f64 {
    let s = s.trim();
    if let Some(t) = parse_iso(s) {
        return t;
    }
    // Tokenise into words, numbers and times.
    let mut month = None;
    let mut nums: Vec<i64> = Vec::new();
    let mut time = (0i64, 0i64, 0i64);
    let mut pm = None;
    let mut offset_min: Option<i64> = None;
    let mut slash_date = None;
    for tok in s.split(|c: char| c.is_whitespace() || c == ',') {
        if tok.is_empty() {
            continue;
        }
        if let Some(rest) = tok.strip_prefix("GMT").or_else(|| tok.strip_prefix("UTC")) {
            if let Some(o) = parse_offset(rest) {
                offset_min = Some(o);
            }
            continue;
        }
        if tok.starts_with('(') {
            break;
        }
        if tok.contains(':') {
            let v: Vec<i64> = tok.split(':').map(|x| x.trim_end_matches(|c: char| !c.is_ascii_digit()).parse().unwrap_or(0)).collect();
            time = (v[0], *v.get(1).unwrap_or(&0), *v.get(2).unwrap_or(&0));
            continue;
        }
        if tok.contains('/') || (tok.matches('-').count() == 2 && tok.chars().next().map(|c| c.is_ascii_digit()).unwrap_or(false)) {
            let v: Vec<i64> = tok.split(['/', '-']).filter_map(|x| x.parse().ok()).collect();
            if v.len() == 3 {
                slash_date = Some((v[0], v[1], v[2]));
            }
            continue;
        }
        match tok.to_ascii_lowercase().as_str() {
            "am" | "a.m." => pm = Some(false),
            "pm" | "p.m." => pm = Some(true),
            "z" => offset_min = Some(0),
            w => {
                if let Ok(n) = w.parse::<i64>() {
                    nums.push(n);
                } else if let Some(m) = month_index(w.trim_end_matches('.')) {
                    month = Some(m);
                }
            }
        }
    }
    if let Some(p) = pm {
        time.0 = time.0 % 12 + if p { 12 } else { 0 };
    }
    let (y, m, d) = if let Some((a, b, c)) = slash_date {
        if a > 31 {
            (a, b - 1, c)
        } else {
            (if c < 100 { c + if c < 50 { 2000 } else { 1900 } } else { c }, a - 1, b)
        }
    } else if let Some(m) = month {
        let (day, year) = match nums.as_slice() {
            [a, b, ..] if *a > 31 => (*b, *a),
            [a, b, ..] => (*a, *b),
            [a] if *a > 31 => (1, *a),
            _ => return f64::NAN,
        };
        (year, m, day)
    } else {
        return f64::NAN;
    };
    match offset_min {
        Some(o) => make(y as f64, m as f64, d as f64, time.0 as f64, time.1 as f64, time.2 as f64, 0.0) - o as f64 * 60_000.0,
        None => make_local(y as f64, m as f64, d as f64, time.0 as f64, time.1 as f64, time.2 as f64, 0.0),
    }
}

fn parse_offset(s: &str) -> Option<i64> {
    let s = s.trim();
    if s.is_empty() || s == "Z" {
        return Some(0);
    }
    let sign = match s.as_bytes()[0] {
        b'+' => 1,
        b'-' => -1,
        _ => return None,
    };
    let digits: String = s[1..].chars().filter(|c| c.is_ascii_digit()).collect();
    let (h, m): (i64, i64) = match digits.len() {
        2 => (digits.parse().ok()?, 0),
        4 => (digits[..2].parse().ok()?, digits[2..].parse().ok()?),
        _ => return None,
    };
    Some(sign * (h * 60 + m))
}

fn parse_iso(s: &str) -> Option<f64> {
    let b = s.as_bytes();
    if b.len() < 4 || !b[..4].iter().all(|c| c.is_ascii_digit()) {
        return None;
    }
    let num = |a: usize, n: usize| -> Option<i64> {
        let t = s.get(a..a + n)?;
        if t.bytes().all(|c| c.is_ascii_digit()) {
            t.parse().ok()
        } else {
            None
        }
    };
    let y = num(0, 4)?;
    let (mut m, mut d) = (1, 1);
    let mut p = 4;
    if b.get(p) == Some(&b'-') {
        m = num(p + 1, 2)?;
        p += 3;
        if b.get(p) == Some(&b'-') {
            d = num(p + 1, 2)?;
            p += 3;
        }
    } else if b.len() > 4 {
        return None;
    }
    let (mut h, mut mi, mut sec, mut ms) = (0, 0, 0, 0);
    let mut offset = Some(0);
    if matches!(b.get(p), Some(b'T') | Some(b' ')) {
        h = num(p + 1, 2)?;
        if b.get(p + 3) != Some(&b':') {
            return None;
        }
        mi = num(p + 4, 2)?;
        p += 6;
        if b.get(p) == Some(&b':') {
            sec = num(p + 1, 2)?;
            p += 3;
            if b.get(p) == Some(&b'.') {
                let s2: String = s[p + 1..].chars().take_while(|c| c.is_ascii_digit()).collect();
                p += 1 + s2.len();
                ms = format!("{:0<3}", &s2[..s2.len().min(3)]).parse().unwrap_or(0);
            }
        }
        offset = if s[p..].trim().is_empty() { None } else { Some(parse_offset(&s[p..])?) };
    } else if p != b.len() {
        return None;
    }
    if !(1..=12).contains(&m) || !(1..=31).contains(&d) {
        return None;
    }
    Some(match offset {
        Some(o) => make(y as f64, (m - 1) as f64, d as f64, h as f64, mi as f64, sec as f64, ms as f64) - o as f64 * 60_000.0,
        None => make_local(y as f64, (m - 1) as f64, d as f64, h as f64, mi as f64, sec as f64, ms as f64),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips() {
        let t = make(2026.0, 11.0, 14.0, 10.0, 9.0, 45.0, 123.0);
        let p = parts(t).unwrap();
        assert_eq!((p.year, p.month, p.day, p.hour, p.min, p.sec, p.ms), (2026, 11, 14, 10, 9, 45, 123));
        assert_eq!(p.wday, 1); // Monday
        assert_eq!(to_iso(t).unwrap(), "2026-12-14T10:09:45.123Z");
        assert_eq!(parse("2026-12-14T10:09:45.123Z"), t);
        assert_eq!(parse(&to_string(t)), t - 123.0);
        let lt = make_local(2026.0, 11.0, 14.0, 10.0, 9.0, 45.0, 0.0);
        assert_eq!(parse("Dec 14, 2026 10:09:45"), lt);
        assert_eq!(local_parts(lt).unwrap().hour, 10);
        assert_eq!(parse("14 December 2026"), make_local(2026.0, 11.0, 14.0, 0.0, 0.0, 0.0, 0.0));
        assert_eq!(parse("12/14/2026"), make_local(2026.0, 11.0, 14.0, 0.0, 0.0, 0.0, 0.0));
        assert_eq!(parse("2026-12-14"), make(2026.0, 11.0, 14.0, 0.0, 0.0, 0.0, 0.0));
        assert_eq!(parse("2026-12-14T12:00+02:00"), make(2026.0, 11.0, 14.0, 10.0, 0.0, 0.0, 0.0));
        assert!(parse("nonsense").is_nan());
        // Month overflow: Jan 31 + 1 month = Mar 3 (2026 is not a leap year).
        assert_eq!(parts(make(2026.0, 1.0, 31.0, 0.0, 0.0, 0.0, 0.0)).unwrap().month, 2);
    }
}
