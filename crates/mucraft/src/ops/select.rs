//! Selections of pages.

use super::Res;

/// The pages (from 0) that a selection names, in its order: a page (`3`), a
/// range (`2-5`, `3-` to the last, `-3` from the first, `5-2` backwards),
/// `odd`, `even`, `last` (also `N`), `all`; `!` before a part takes its
/// pages out. Without any but such parts all others are meant.
pub fn pages(spec: &str, count: usize) -> Res<Vec<usize>> {
    let bad = |p: &str| format!("\"{p}\" is no selection of pages");
    let number = |s: &str| -> Res<usize> {
        let n = match s.trim() {
            "last" | "N" => count,
            s => s.parse::<usize>().map_err(|_| bad(spec))?,
        };
        match n {
            0 => Err("pages count from 1".into()),
            n if n > count => Err(format!("page {n} is past the last page {count}")),
            n => Ok(n),
        }
    };
    let part = |p: &str| -> Res<Vec<usize>> {
        Ok(match p {
            "all" => (0..count).collect(),
            "odd" => (0..count).step_by(2).collect(),
            "even" => (1..count).step_by(2).collect(),
            _ => match p.split_once('-') {
                None => vec![number(p)? - 1],
                Some(("", "")) => return Err(bad(p)),
                Some((a, b)) => {
                    let a = if a.trim().is_empty() { 1 } else { number(a)? };
                    let b = if b.trim().is_empty() { count } else { number(b)? };
                    if a <= b { (a - 1..b).collect() } else { (b - 1..a).rev().collect() }
                }
            },
        })
    };
    let (mut with, mut without, mut named) = (Vec::new(), Vec::new(), false);
    for p in spec.split(',').map(|p| p.trim()) {
        match p.strip_prefix('!') {
            Some(p) => without.extend(part(p.trim())?),
            None => {
                with.extend(part(p)?);
                named = true;
            }
        }
    }
    if !named {
        with = (0..count).collect();
    }
    with.retain(|p| !without.contains(p));
    if with.is_empty() { Err(format!("\"{spec}\" leaves no page")) } else { Ok(with) }
}

#[cfg(test)]
mod tests {
    use super::pages;

    #[test]
    fn selections() {
        for (s, want) in [
            ("3,1", &[2, 0][..]),
            ("2-3,1,1", &[1, 2, 0, 0]),
            ("4-", &[3, 4]),
            ("-2", &[0, 1]),
            ("N-4", &[4, 3]),
            ("odd,!1", &[2, 4]),
            ("even", &[1, 3]),
            ("!last", &[0, 1, 2, 3]),
            ("all", &[0, 1, 2, 3, 4]),
        ] {
            assert_eq!(pages(s, 5).unwrap(), want, "{s}");
        }
        for s in ["", "0", "6", "2-9", "x", "-", "1,,2", "1,!1"] {
            assert!(pages(s, 5).is_err(), "{s}");
        }
    }
}
