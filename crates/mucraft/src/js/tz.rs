//! Local time zone for the JavaScript `Date` object: the `TZ` variable or
//! `/etc/localtime`, read as a TZif file (RFC 8536) with its POSIX TZ
//! footer rule for times past the last transition, or a POSIX TZ string.

use std::sync::OnceLock;

/// A POSIX TZ rule: standard offset, optional DST offset and start/end.
#[derive(Debug, Clone)]
struct Rule {
    std_off: i64,
    std_name: String,
    dst: Option<(i64, String, DateRule, i64, DateRule, i64)>,
}

/// A transition date: Mm.w.d (month, week 1-5, weekday), Jn or n.
#[derive(Debug, Clone, Copy)]
enum DateRule {
    MonthWeekDay(i64, i64, i64),
    Julian1(i64),
    Julian0(i64),
}

#[derive(Debug, Clone)]
pub struct Zone {
    /// (transition time, offset seconds, abbreviation)
    transitions: Vec<(i64, i64, String)>,
    /// Offset before the first transition.
    initial: (i64, String),
    rule: Option<Rule>,
}

fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    era * 146097 + yoe * 365 + yoe / 4 - yoe / 100 + doy - 719468
}

fn is_leap(y: i64) -> bool {
    (y % 4 == 0 && y % 100 != 0) || y % 400 == 0
}

impl DateRule {
    /// Day number (days since 1970) of the rule in year `y`.
    fn day(self, y: i64) -> i64 {
        match self {
            DateRule::Julian1(n) => {
                let mut d = n - 1;
                if is_leap(y) && n >= 60 {
                    d += 1;
                }
                days_from_civil(y, 1, 1) + d
            }
            DateRule::Julian0(n) => days_from_civil(y, 1, 1) + n,
            DateRule::MonthWeekDay(m, w, wd) => {
                let first = days_from_civil(y, m, 1);
                let first_wd = (first + 4).rem_euclid(7);
                let mut d = first + (wd - first_wd).rem_euclid(7) + (w - 1) * 7;
                let next_month = if m == 12 { days_from_civil(y + 1, 1, 1) } else { days_from_civil(y, m + 1, 1) };
                while d >= next_month {
                    d -= 7;
                }
                d
            }
        }
    }
}

fn parse_name(s: &str) -> Option<(String, &str)> {
    if let Some(rest) = s.strip_prefix('<') {
        let end = rest.find('>')?;
        return Some((rest[..end].to_string(), &rest[end + 1..]));
    }
    let end = s.find(|c: char| !c.is_ascii_alphabetic()).unwrap_or(s.len());
    (end >= 3).then(|| (s[..end].to_string(), &s[end..]))
}

/// "[+-]hh[:mm[:ss]]" in seconds; returns the rest.
fn parse_hms(s: &str) -> Option<(i64, &str)> {
    let (sign, s) = match s.as_bytes().first() {
        Some(b'-') => (-1, &s[1..]),
        Some(b'+') => (1, &s[1..]),
        _ => (1, s),
    };
    let end = s.find(|c: char| !c.is_ascii_digit() && c != ':').unwrap_or(s.len());
    let parts: Vec<i64> = s[..end].split(':').map(|p| p.parse().unwrap_or(0)).collect();
    if parts.is_empty() || s[..end].is_empty() {
        return None;
    }
    let v = parts[0] * 3600 + parts.get(1).unwrap_or(&0) * 60 + parts.get(2).unwrap_or(&0);
    Some((sign * v, &s[end..]))
}

fn parse_date_rule(s: &str) -> Option<(DateRule, i64, &str)> {
    let (rule, rest) = if let Some(r) = s.strip_prefix('M') {
        let end = r.find(|c: char| c == ',' || c == '/').unwrap_or(r.len());
        let v: Vec<i64> = r[..end].split('.').filter_map(|x| x.parse().ok()).collect();
        if v.len() != 3 {
            return None;
        }
        (DateRule::MonthWeekDay(v[0], v[1], v[2]), &r[end..])
    } else if let Some(r) = s.strip_prefix('J') {
        let end = r.find(|c: char| !c.is_ascii_digit()).unwrap_or(r.len());
        (DateRule::Julian1(r[..end].parse().ok()?), &r[end..])
    } else {
        let end = s.find(|c: char| !c.is_ascii_digit()).unwrap_or(s.len());
        (DateRule::Julian0(s[..end].parse().ok()?), &s[end..])
    };
    let (time, rest) = match rest.strip_prefix('/') {
        Some(t) => parse_hms(t)?,
        None => (7200, rest),
    };
    Some((rule, time, rest))
}

/// Parses a POSIX TZ string such as "EST5EDT,M3.2.0,M11.1.0" or "<+05>-5".
fn parse_rule(s: &str) -> Option<Rule> {
    let (std_name, rest) = parse_name(s.trim())?;
    let (off, rest) = parse_hms(rest)?;
    let std_off = -off;
    if rest.is_empty() {
        return Some(Rule { std_off, std_name, dst: None });
    }
    let (dst_name, rest) = parse_name(rest)?;
    let (dst_off, rest) = match parse_hms(rest) {
        Some((o, r)) if !rest.starts_with(',') => (-o, r),
        _ => (std_off + 3600, rest),
    };
    let rest = rest.strip_prefix(',')?;
    let (start, st, rest) = parse_date_rule(rest)?;
    let rest = rest.strip_prefix(',')?;
    let (end, et, _) = parse_date_rule(rest)?;
    Some(Rule { std_off, std_name, dst: Some((dst_off, dst_name, start, st, end, et)) })
}

impl Rule {
    fn offset(&self, t: i64) -> (i64, String) {
        let Some((dst_off, dst_name, start, st, end, et)) = &self.dst else { return (self.std_off, self.std_name.clone()) };
        let y = crate::crypt::x509::civil(t + self.std_off).0;
        // Transition instants in UTC: start in standard time, end in daylight time.
        let s = start.day(y) * 86400 + st - self.std_off;
        let e = end.day(y) * 86400 + et - dst_off;
        let in_dst = if s < e { t >= s && t < e } else { t >= s || t < e };
        if in_dst {
            (*dst_off, dst_name.clone())
        } else {
            (self.std_off, self.std_name.clone())
        }
    }
}

fn be32(d: &[u8], p: usize) -> Option<i64> {
    Some(i32::from_be_bytes(d.get(p..p + 4)?.try_into().ok()?) as i64)
}

/// Parses a TZif file (version 1, 2 or 3).
pub fn parse_tzif(d: &[u8]) -> Option<Zone> {
    if !d.starts_with(b"TZif") {
        return None;
    }
    let version = d[4];
    let counts = |base: usize| -> Option<[usize; 6]> {
        let mut c = [0usize; 6];
        for (i, v) in c.iter_mut().enumerate() {
            *v = be32(d, base + 20 + 4 * i)? as usize;
        }
        Some(c)
    };
    let c1 = counts(0)?;
    let [isutc, isstd, leap, timecnt, typecnt, charcnt] = c1;
    let v1_len = 44 + timecnt * 5 + typecnt * 6 + charcnt + leap * 8 + isstd + isutc;
    // Version 2+: a second header with 64-bit times follows.
    let (base, tsize, c) = if version >= b'2' { (v1_len, 8, counts(v1_len)?) } else { (0, 4, c1) };
    let [isutc, isstd, leap, timecnt, typecnt, charcnt] = c;
    let mut p = base + 44;
    let mut times = Vec::with_capacity(timecnt);
    for _ in 0..timecnt {
        let t = if tsize == 8 { i64::from_be_bytes(d.get(p..p + 8)?.try_into().ok()?) } else { be32(d, p)? };
        times.push(t);
        p += tsize;
    }
    let idx: Vec<usize> = d.get(p..p + timecnt)?.iter().map(|&b| b as usize).collect();
    p += timecnt;
    let mut types = Vec::with_capacity(typecnt);
    for _ in 0..typecnt {
        types.push((be32(d, p)?, *d.get(p + 5)? as usize));
        p += 6;
    }
    let chars = d.get(p..p + charcnt)?;
    p += charcnt + leap * (tsize + 4) + isstd + isutc;
    let abbr = |i: usize| -> String {
        let s = chars.get(i..).unwrap_or(&[]);
        String::from_utf8_lossy(&s[..s.iter().position(|&b| b == 0).unwrap_or(s.len())]).into_owned()
    };
    let transitions = times.iter().zip(&idx).filter_map(|(&t, &i)| types.get(i).map(|&(o, a)| (t, o, abbr(a)))).collect();
    let initial = types.first().map(|&(o, a)| (o, abbr(a))).unwrap_or((0, "UTC".into()));
    let rule = if version >= b'2' {
        let footer = d.get(p..).unwrap_or(&[]);
        let s = String::from_utf8_lossy(footer);
        s.trim_matches('\n').lines().next().and_then(parse_rule)
    } else {
        None
    };
    Some(Zone { transitions, initial, rule })
}

impl Zone {
    pub fn utc() -> Zone {
        Zone { transitions: Vec::new(), initial: (0, "UTC".into()), rule: None }
    }

    /// Offset from UTC (seconds) and abbreviation at UTC time `t` (seconds).
    pub fn offset_at(&self, t: i64) -> (i64, String) {
        match self.transitions.iter().rposition(|tr| tr.0 <= t) {
            Some(i) if i + 1 < self.transitions.len() || self.rule.is_none() => (self.transitions[i].1, self.transitions[i].2.clone()),
            Some(i) => match &self.rule {
                Some(r) => r.offset(t),
                None => (self.transitions[i].1, self.transitions[i].2.clone()),
            },
            None => match (&self.rule, self.transitions.is_empty()) {
                (Some(r), true) => r.offset(t),
                _ => self.initial.clone(),
            },
        }
    }

    /// Offset for a local wall-clock time (seconds since 1970 as if UTC).
    pub fn offset_for_local(&self, local: i64) -> i64 {
        // Two refinements settle on the offset in force at that instant.
        let mut off = self.offset_at(local).0;
        for _ in 0..2 {
            off = self.offset_at(local - off).0;
        }
        off
    }
}

/// The process's local zone (TZ, else /etc/localtime, else UTC).
pub fn local() -> &'static Zone {
    static Z: OnceLock<Zone> = OnceLock::new();
    Z.get_or_init(|| {
        if let Ok(tz) = std::env::var("TZ") {
            let tz = tz.trim_start_matches(':');
            if tz.is_empty() || tz == "UTC" || tz == "UTC0" {
                return Zone::utc();
            }
            let path = if tz.starts_with('/') { tz.to_string() } else { format!("/usr/share/zoneinfo/{tz}") };
            if let Some(z) = std::fs::read(&path).ok().and_then(|d| parse_tzif(&d)) {
                return z;
            }
            if let Some(r) = parse_rule(tz) {
                return Zone { transitions: Vec::new(), initial: (r.std_off, r.std_name.clone()), rule: Some(r) };
            }
        }
        std::fs::read("/etc/localtime").ok().and_then(|d| parse_tzif(&d)).unwrap_or_else(Zone::utc)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn posix_rules() {
        let r = parse_rule("EST5EDT,M3.2.0,M11.1.0").unwrap();
        let z = Zone { transitions: Vec::new(), initial: (r.std_off, r.std_name.clone()), rule: Some(r) };
        // 2026-01-15 12:00 UTC: EST; 2026-07-01 12:00 UTC: EDT.
        assert_eq!(z.offset_at(days_from_civil(2026, 1, 15) * 86400 + 43200), (-5 * 3600, "EST".into()));
        assert_eq!(z.offset_at(days_from_civil(2026, 7, 1) * 86400 + 43200), (-4 * 3600, "EDT".into()));
        // DST starts 2026-03-08 at 02:00 EST = 07:00 UTC.
        let start = days_from_civil(2026, 3, 8) * 86400 + 7 * 3600;
        assert_eq!(z.offset_at(start - 1).0, -5 * 3600);
        assert_eq!(z.offset_at(start).0, -4 * 3600);
        let r = parse_rule("<+05>-5").unwrap();
        assert_eq!(r.offset(0), (5 * 3600, "+05".into()));
    }

    #[test]
    fn system_zone_files() {
        if let Ok(d) = std::fs::read("/usr/share/zoneinfo/America/New_York") {
            let z = parse_tzif(&d).unwrap();
            assert_eq!(z.offset_at(days_from_civil(2026, 7, 1) * 86400).0, -4 * 3600);
            assert_eq!(z.offset_at(days_from_civil(2040, 1, 1) * 86400).0, -5 * 3600);
            assert_eq!(z.offset_at(days_from_civil(1950, 1, 1) * 86400).0, -5 * 3600);
        }
        if let Ok(d) = std::fs::read("/usr/share/zoneinfo/Asia/Tashkent") {
            assert_eq!(parse_tzif(&d).unwrap().offset_at(days_from_civil(2026, 12, 14) * 86400).0, 5 * 3600);
        }
    }
}
